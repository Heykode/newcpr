//! Codex 的 `gateway-core` Provider adapter。

use gateway_protocol::openai::{CodexGuardianRole, OPENAI_PROTOCOL, codex_guardian_role};
use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, future::BoxFuture};
use gateway_core::account::{AccountFeedbackStats, ProviderAccount};
use gateway_core::engine::continuation::{ContinuationBinding, NativeContinuationScope};
use gateway_core::engine::provider::{
    ContinuationRequestObservation, EventStream, Provider, ProviderCallMetadata, ProviderRequest,
    ProviderRequestObservation, ProviderSelectionObservation, ProviderStream,
};
use gateway_core::engine::{
    AttemptContext, AttemptTransport, ClientReplayTrigger, ContinuationAttempt,
};
use gateway_core::error::{
    ClientVisibleUpstreamError, ClientVisibleUpstreamResponse, ContinuationFailure,
    ContinuationRecoveryDisposition, OpaqueUpstreamValue, ProviderConnectionObservation,
    ProviderDiagnostic, ProviderError, ProviderErrorKind, RawUpstreamError,
};
use gateway_core::event::{
    FinishReason, GatewayEvent, ProtocolWireEvent, ProviderEvent, ProviderResponseHeader,
    ProviderResponseMetadata, ProviderResponseObservation, ProviderResponseTimings, ResponseMeta,
    UpstreamHttpVersion, WebSocketPoolKind,
};
use gateway_core::lifecycle::{CancellationToken, Deadline};
use gateway_core::operation::{
    GenerateRequest, ImageRequest, ImageRequestKind, Operation, OperationKind,
    ProviderSessionState, StandaloneSearchRequest,
};
use gateway_core::provider_ports::ProviderSessionAffinityKey;
use gateway_core::routing::{
    ModelCapabilities, ModelPresentation, ProviderCandidate, ProviderCatalogGeneration,
    ProviderKind, ProviderModelCapabilities, UpstreamModelId,
};
use gateway_core::task::{
    DaemonRestartPolicy, DaemonTask, ScheduledTask, WorkerContribution, WorkerCycleContext,
    WorkerDefinitionError, WorkerId, WorkerKind, WorkerLeaseRequest, WorkerRegistration,
    WorkerRunnable, WorkerSchedule, WorkerTaskError,
};
use gateway_core::time::DeploymentTimeZone;
use gateway_core::upstream::{UpstreamSendState, UpstreamTransport};
use gateway_protocol::openai::events::rate_limits_to_header_pairs;
use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;
use uuid::Uuid;

use crate::credential::{
    CodexAccountFailure, CodexCredentialCatalogService, CodexCredentialLease,
    CodexCredentialQuotaService, CodexCredentialRefreshOutcome, CodexCredentialRefreshService,
    CodexCredentialRepository, CodexCredentialSelector, CodexCyberPolicyScope,
    CodexQuotaRefreshPolicy, CodexSessionAffinity, CredentialSelectionError, ResponsesEligibility,
    RuntimeCodexCookie, SelectCodexCredential, SelectCodexProviderEndpointCredential,
    derive_cache_preference, derive_codex_cyber_policy_session_key,
    derive_codex_endpoint_session_affinity, derive_codex_session_affinity,
    derive_codex_transport_key, derive_turn_alias,
};
use crate::session_transport::CodexSessionTransportRecovery;
use crate::transport::canonical::{
    CodexCanonicalDecoder, CodexCanonicalError, CodexCanonicalOutcome,
};
use crate::transport::catalog::{
    CodexCatalogCapabilityEvidence, CodexCatalogModel, CodexCatalogVisibility,
};
use crate::transport::diagnostics::{
    CodexFailureCategory, CodexUpstreamFailure, CodexUpstreamSendPhase,
};
use crate::transport::profile::{
    APPCAST_POLL_INTERVAL, CodexDesktopReleaseService, CodexWireProfileState,
};
use crate::transport::protocol::responses::{
    CodexResponsesRequest, HistoryProtocol, PREVIOUS_RESPONSE_NOT_FOUND_CODE,
    PREVIOUS_RESPONSE_NOT_FOUND_MESSAGE, PreviousResponseScope, ResponseEventSignals,
    TransportRequirement, transport_requirement,
};
use crate::transport::protocol::websocket::WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE;
use crate::transport::request::{
    CodexRequestEncodeError, RequestAccountScope,
    encode_generate_request_with_location as encode_generate_request, scope_request_to_account,
};
use crate::transport::session::CodexSessionIdentity;
use crate::transport::usage::normalize_service_tier;
use crate::transport::websocket::{CodexWebSocketExchangeError, PreviousResponseUnavailableReason};
use crate::transport::{
    CODEX_ALPHA_SEARCH_PATH, CODEX_IMAGE_EDITS_PATH, CODEX_IMAGE_GENERATIONS_PATH,
    CODEX_REALTIME_CALLS_PATH, CODEX_RESPONSES_PATH, CodexAccountSelectionTelemetry,
    CodexBackendClient, CodexBackendStreamingResponse, CodexBackendTransport, CodexClientError,
    CodexRateLimitUpdates, CodexRequestContext, CodexResponseMetadata,
    CodexResponseMetadataUpdates, CodexTransportMetrics, CodexUpstreamDiagnostics,
    CodexWebSocketPool, endpoint_url,
};

mod chat;
mod compact;
mod count;
mod encrypted_history;
mod execution;
mod failure;
mod guardian;
mod images;
mod live;
mod media;
mod observation;
mod quality_probe;
mod request_proxy;
mod resources;
mod workers;
pub(crate) use live::CodexLiveGateway;
use resources::ResourceBindings;

use execution::*;
#[doc(hidden)]
pub use failure::openai_failure_affects_account_score;
use failure::*;
use observation::*;
pub(crate) use workers::{ClientReleaseServices, worker_contributions};

const PROVIDER_NAME: &str = "openai";
const HTTP_SSE_TRANSPORT: &str = "http_sse";
const HTTP_JSON_TRANSPORT: &str = "http_json";
const WEBSOCKET_TRANSPORT: &str = "websocket";
const MAX_COOKIE_HEADER_BYTES: usize = 16 * 1024;
const QUOTA_FAILURE_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);
pub const OFFICIAL_CODEX_BASE_PATH: &str = "/backend-api";
pub const OFFICIAL_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexProviderTransport {
    HttpOnly,
    PreferWebSocket,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodexProviderConfigError {
    #[error("Codex provider URL is invalid")]
    InvalidBaseUrl,
}

#[derive(Clone)]
pub struct CodexProvider {
    selector: Arc<CodexCredentialSelector>,
    catalog: Arc<CodexCredentialCatalogService>,
    quota: Arc<CodexCredentialQuotaService>,
    account_feedback: Arc<AccountFeedbackStats>,
    client: CodexBackendClient,
    responses_url: Url,
    compact_url: Url,
    image_generations_url: Url,
    image_edits_url: Url,
    search_url: Url,
    live_calls_url: Url,
    session_identity: Option<CodexSessionIdentity>,
    session_transport_recovery: CodexSessionTransportRecovery,
    guardian_routing: guardian::GuardianRouting,
    encrypted_history: encrypted_history::InvalidEncryptedHistory,
    stream_max_retries: u32,
    request_tuning: Option<gateway_core::runtime::RequestTuningHandle>,
    session_proxy_pool:
        Option<Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyPool>>,
    resources: ResourceBindings,
    live_gateway: Option<Arc<CodexLiveGateway>>,
}

impl CodexProvider {
    async fn select_generate_credential(
        &self,
        request: &SelectCodexCredential<'_>,
        cyber_policy_key: Option<&ProviderSessionAffinityKey>,
        affinity: Option<&CodexSessionAffinity>,
        eligibility: ResponsesEligibility,
        daybreak: Option<gateway_protocol::request::Daybreak>,
    ) -> Result<CodexCredentialLease, ProviderError> {
        let selection = self.selector.select_with_cyber_policy(
            request,
            cyber_policy_key,
            affinity,
            eligibility,
            daybreak,
        );
        // Only re-selection after an opening shares its deadline. In particular,
        // neither the initial account queue nor the response stream is shortened.
        let Some(remaining) = request.attempt.connection_budget().startup_remaining() else {
            return selection.await.map_err(map_selection_error);
        };
        let exhausted = || {
            map_client_error(
                CodexClientError::ConnectionBudgetExhausted,
                UpstreamSendState::NotSent,
                None,
            )
            .error
        };
        if remaining.is_zero() {
            return Err(exhausted());
        }
        tokio::select! {
            biased;
            () = tokio::time::sleep(remaining) => Err(exhausted()),
            result = selection => result.map_err(map_selection_error),
        }
    }

    pub(crate) fn with_session_proxy_pool(
        mut self,
        pool: Option<Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyPool>>,
    ) -> Self {
        self.session_proxy_pool = pool;
        self
    }
    pub(super) fn client_for_request(
        &self,
        context: &AttemptContext,
    ) -> Result<CodexBackendClient, ProviderError> {
        let profile = match context.request_profile() {
            Some(snapshot) => CodexWireProfileState::from_request_snapshot(snapshot)
                .map(|state| state.snapshot())
                .map_err(|_| {
                    provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)
                })?,
            None => self.client.profile_state().snapshot(),
        };
        Ok(self.client.with_request_profile(CodexWireProfileState::new(
            profile.with_request_settings(context.openai_request_settings()),
        )))
    }

    #[must_use]
    pub fn with_egress_runtime(
        mut self,
        runtime: Arc<crate::transport::egress::CodexEgressRuntime>,
    ) -> Self {
        self.client = self.client.with_egress_runtime(runtime);
        self
    }

    pub(crate) fn with_request_tuning(
        mut self,
        request_tuning: gateway_core::runtime::RequestTuningHandle,
    ) -> Self {
        self.client = self.client.with_request_tuning(request_tuning.clone());
        self.request_tuning = Some(request_tuning);
        self
    }

    // Provider 构造集中装配独立领域服务和透明传输依赖，拆分参数会模糊所有权。
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        selector: Arc<CodexCredentialSelector>,
        catalog: Arc<CodexCredentialCatalogService>,
        quota: Arc<CodexCredentialQuotaService>,
        account_feedback: Arc<AccountFeedbackStats>,
        http: Client,
        profile: CodexWireProfileState,
        base_url: String,
        websocket_pool: Arc<CodexWebSocketPool>,
        _stream_max_retries: u32,
        timezone: DeploymentTimeZone,
    ) -> Result<Self, CodexProviderConfigError> {
        let responses_url = Url::parse(&endpoint_url(&base_url, CODEX_RESPONSES_PATH))
            .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let compact_url = Url::parse(&endpoint_url(
            &base_url,
            crate::transport::endpoints::CODEX_RESPONSES_COMPACT_PATH,
        ))
        .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let image_generations_url =
            Url::parse(&endpoint_url(&base_url, CODEX_IMAGE_GENERATIONS_PATH))
                .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let image_edits_url = Url::parse(&endpoint_url(&base_url, CODEX_IMAGE_EDITS_PATH))
            .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let search_url = Url::parse(&endpoint_url(&base_url, CODEX_ALPHA_SEARCH_PATH))
            .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let live_calls_url = Url::parse(&endpoint_url(&base_url, CODEX_REALTIME_CALLS_PATH))
            .map_err(|_| CodexProviderConfigError::InvalidBaseUrl)?;
        let client = CodexBackendClient::new(http, base_url, profile)
            .with_websocket_pool(websocket_pool)
            .with_timezone(timezone);
        Ok(Self {
            session_proxy_pool: None,
            resources: ResourceBindings::new(&selector),
            selector,
            catalog,
            quota,
            account_feedback,
            client,
            responses_url,
            compact_url,
            image_generations_url,
            image_edits_url,
            search_url,
            live_calls_url,
            session_identity: None,
            session_transport_recovery: CodexSessionTransportRecovery::default(),
            guardian_routing: guardian::GuardianRouting::default(),
            encrypted_history: encrypted_history::InvalidEncryptedHistory::default(),
            stream_max_retries: _stream_max_retries,
            request_tuning: None,
            live_gateway: None,
        })
    }

    pub(crate) fn with_default_http_client(mut self) -> Self {
        self.client = self.client.with_default_http_client();
        self
    }

    pub(crate) fn with_session_identity(mut self, identity: CodexSessionIdentity) -> Self {
        self.session_identity = Some(identity);
        self
    }

    /// 绑定 Live 语音的共享归属与账号级 sideband 网关
    /// 需要凭据仓库句柄；未绑定时不暴露 sideband 与 hangup 能力。
    pub(crate) fn with_live_support(mut self, repository: CodexCredentialRepository) -> Self {
        let gateway = Arc::new(CodexLiveGateway::new(
            self.resources.clone(),
            repository,
            self.client.clone(),
            self.session_proxy_pool.clone(),
        ));
        self.live_gateway = Some(gateway);
        self
    }
}

impl fmt::Debug for CodexProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexProvider")
            .field("selector", &"<account-selector>")
            .field("catalog", &"<ttl-catalog>")
            .finish()
    }
}

#[async_trait]
impl Provider for CodexProvider {
    fn direct_account_model(
        &self,
        model: &gateway_core::routing::PublicModelId,
        operation: &Operation,
        previous: Option<&ProviderSessionState>,
        snapshot: &gateway_core::routing::RuntimeSnapshot,
    ) -> Option<UpstreamModelId> {
        guardian::review_model(
            snapshot.oauth_guardian_review_model(),
            model,
            operation,
            previous,
        )
    }

    async fn allows_direct_model_scope(
        &self,
        operation: &Operation,
        client_key: &gateway_core::policy::ClientApiKeyId,
        scope: &gateway_core::routing::FrozenAccountScope,
        policy: gateway_core::account::AccountSelectionPolicy,
    ) -> Result<bool, ProviderError> {
        let Operation::Generate(generate) = operation else {
            return Ok(true);
        };
        if !scope.allowed_account_ids().any(|id| {
            scope.directory().account(id).is_some_and(|account| {
                account.provider_kind().as_str() == PROVIDER_NAME
                    && account.authentication_kind()
                        == crate::credential::CODEX_AUTHENTICATION_KIND_OAUTH
            })
        }) {
            return Ok(false);
        }
        let payload = generate.protocol_payload();
        if policy.account_affinity() != gateway_core::account::AccountAffinity::Strict {
            return Ok(true);
        }
        let session =
            gateway_protocol::openai::codex_account_session_id(payload.body(), payload.context());
        let thread =
            gateway_protocol::openai::codex_account_thread_id(payload.body(), payload.context());
        let follows_root = match session.as_ref().zip(thread.as_ref()) {
            Some((session, thread)) => session != thread,
            None => gateway_protocol::openai::codex::turn_subagent_kind(
                payload.body(),
                gateway_protocol::openai::codex::context_turn_metadata(
                    payload.body(),
                    payload.context(),
                ),
            )
            .is_some(),
        };
        if !follows_root {
            return Ok(true);
        }
        let Some(affinity) =
            crate::credential::root_session_affinity(session.as_deref(), client_key)
        else {
            return Ok(true);
        };
        let Some(key) = affinity.key() else {
            return Ok(true);
        };
        self.selector
            .allows_bound_account_scope(key, scope)
            .await
            .map_err(map_selection_error)
    }

    fn resolve_key_request_profile(
        &self,
        profile: Option<&gateway_core::account::OpaqueProviderData>,
    ) -> Result<Option<gateway_core::account::OpaqueProviderData>, ProviderError> {
        match profile {
            Some(profile) => self
                .client
                .profile_state()
                .key_request_snapshot(profile)
                .map(Some)
                .map_err(|error| {
                    provider_error(
                        ProviderErrorKind::InvalidRequest,
                        UpstreamSendState::NotSent,
                    )
                    .with_diagnostic(failure::profile_diagnostic(&error))
                    .with_source(error)
                }),
            None => self.resolve_request_profile(),
        }
    }

    fn resolve_request_profile(
        &self,
    ) -> Result<Option<gateway_core::account::OpaqueProviderData>, ProviderError> {
        self.client
            .request_profile()
            .map(Some)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))
    }

    fn name(&self) -> &'static str {
        PROVIDER_NAME
    }

    fn live_gateway(&self) -> Option<Arc<dyn gateway_core::live::LiveGateway>> {
        self.live_gateway
            .clone()
            .map(|gateway| gateway as Arc<dyn gateway_core::live::LiveGateway>)
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        self.catalog.catalog_generation()
    }

    fn model_catalog_is_exhaustive(&self) -> bool {
        false
    }

    fn recovered_session_transport(
        &self,
        transport: &UpstreamTransport,
    ) -> Option<UpstreamTransport> {
        match transport.as_str() {
            HTTP_SSE_TRANSPORT => UpstreamTransport::new(WEBSOCKET_TRANSPORT).ok(),
            _ => None,
        }
    }

    fn request_observation(
        &self,
        operation: &Operation,
        client_api_key_id: &gateway_core::policy::ClientApiKeyId,
    ) -> ProviderRequestObservation {
        let Operation::Generate(request) = operation else {
            let affinity = match operation {
                Operation::Compact(request) => {
                    crate::credential::derive_codex_compact_session_affinity(
                        request.payload(),
                        client_api_key_id,
                    )
                }
                Operation::Search(request) => derive_codex_endpoint_session_affinity(
                    request.payload(),
                    client_api_key_id,
                    "id",
                ),
                Operation::GenerateImage(request) => derive_codex_endpoint_session_affinity(
                    request.payload(),
                    client_api_key_id,
                    "session_id",
                ),
                _ => None,
            };
            return ProviderRequestObservation {
                requested_model: match operation {
                    Operation::Search(request) => {
                        observation::endpoint_requested_model(request.payload())
                    }
                    Operation::GenerateImage(request) => {
                        observation::endpoint_requested_model(request.payload())
                    }
                    _ => None,
                },
                continuation: ContinuationRequestObservation {
                    affinity_hash: affinity
                        .and_then(|affinity| affinity.persistence_hash().map(ToOwned::to_owned)),
                    ..Default::default()
                },
                ..Default::default()
            };
        };
        if request.protocol_payload().protocol()
            == gateway_protocol::chat_completions::CHAT_PROTOCOL
        {
            return ProviderRequestObservation {
                continuation: ContinuationRequestObservation {
                    affinity_hash: crate::credential::derive_chat_session_affinity(
                        request.protocol_payload(),
                        client_api_key_id,
                        true,
                    )
                    .and_then(|affinity| affinity.persistence_hash().map(ToOwned::to_owned)),
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        if request.protocol_payload().protocol() == gateway_protocol::anthropic::ANTHROPIC_PROTOCOL
        {
            return ProviderRequestObservation {
                continuation: ContinuationRequestObservation {
                    affinity_hash: crate::credential::derive_messages_session_affinity(
                        request.protocol_payload(),
                        client_api_key_id,
                    )
                    .and_then(|affinity| affinity.persistence_hash().map(ToOwned::to_owned)),
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        let payload = request.protocol_payload();
        if payload.protocol() != OPENAI_PROTOCOL {
            return ProviderRequestObservation::default();
        }
        let previous_reasoning_effort_override = decode_openai_session_state(request)
            .and_then(|state| state.reasoning_effort_override)
            .as_ref()
            .and_then(gateway_protocol::openai::codex::reasoning_effort_text);
        let previous_response_id = payload
            .body()
            .get("previous_response_id")
            .and_then(Value::as_str);
        let continuation = ContinuationRequestObservation {
            affinity_hash: crate::credential::observed_codex_affinity(
                payload.body(),
                payload.context(),
                client_api_key_id,
            ),
            turn_hash: gateway_protocol::openai::codex_turn_id(
                request.protocol_payload().body(),
                request.protocol_payload().context(),
            )
            .and_then(|turn| derive_turn_alias(&turn, client_api_key_id))
            .map(|key| key.expose_to_store().to_owned()),
            previous_response_id_hash: previous_response_id.map(|response_id| {
                gateway_core::diagnostics::response_id_hash(
                    response_id.as_bytes(),
                    client_api_key_id.as_str(),
                )
            }),
            requested: previous_response_id.is_some(),
        };
        ProviderRequestObservation {
            requested_model: None,
            previous_reasoning_effort_override,
            continuation,
        }
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        // 能力发现读取已发布事实；冷启动和配置失效由 Provider 后台任务重建目录
        let snapshot = self
            .catalog
            .cached()
            .map_err(|_| {
                provider_error(ProviderErrorKind::Unavailable, UpstreamSendState::NotSent)
            })?
            .ok_or_else(|| {
                provider_error(ProviderErrorKind::Unavailable, UpstreamSendState::NotSent)
            })?;
        let mut accounts = snapshot.model_catalog_accounts();
        let mut daybreak = snapshot.daybreak_tiers();
        Ok(snapshot
            .models()
            .iter()
            .map(|model| {
                let tiers = daybreak
                    .remove(model.request_model().as_str())
                    .unwrap_or_default();
                compile_model_capabilities(model, tiers).with_catalog_accounts(
                    accounts
                        .remove(model.request_model().as_str())
                        .unwrap_or_default(),
                )
            })
            .collect())
    }

    async fn query_client_model_catalog(
        &self,
        _client_api_key_id: &gateway_core::policy::ClientApiKeyId,
        scope: &gateway_core::account::scope::FrozenAccountScope,
        protocol: &str,
        _client_version: &str,
    ) -> Result<
        Option<Vec<gateway_core::routing::ProviderModelDescriptor>>,
        gateway_core::routing::ProviderCatalogUnavailable,
    > {
        if protocol != "codex" {
            return Ok(None);
        }
        self.catalog
            .client_model_catalog(scope)
            .await
            .map(Some)
            .map_err(|_| gateway_core::routing::ProviderCatalogUnavailable)
    }

    async fn execute(
        &self,
        request: ProviderRequest,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if request.candidate().provider().as_str() != PROVIDER_NAME {
            return Err(provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            ));
        }
        let candidate = request.candidate();
        if context.cancellation().is_cancelled() {
            return Err(provider_error(
                ProviderErrorKind::Cancelled,
                UpstreamSendState::NotSent,
            ));
        }
        if context.deadline().is_elapsed() {
            return Err(provider_error(
                ProviderErrorKind::Timeout,
                UpstreamSendState::NotSent,
            ));
        }
        if let Operation::CountTokens(count) = request.operation() {
            return self.execute_count_tokens(count, candidate, context).await;
        }
        if let Operation::GenerateImage(image) = request.operation() {
            return self.execute_image(image, candidate, context).await;
        }
        if let Operation::Search(search) = request.operation() {
            return self.execute_search(search, candidate, context).await;
        }
        if let Operation::Compact(compact) = request.operation() {
            return self.execute_compact(compact, candidate, context).await;
        }
        if let Operation::ProviderHttp(request) = request.operation() {
            if request.endpoint() == "transcribe" {
                return self.execute_transcription(request, context).await;
            }
            if matches!(
                request.endpoint(),
                "video-files" | "video-uploaded" | "video-mcp"
            ) {
                return self.execute_media(request, context).await;
            }
            return self
                .execute_live_call(request.clone(), candidate.upstream_model(), context)
                .await;
        }
        let Operation::Generate(generate) = request.operation() else {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        };
        let upstream_model = candidate.upstream_model().ok_or_else(chat::request_error)?;
        let is_chat = generate.protocol_payload().protocol()
            == gateway_protocol::chat_completions::CHAT_PROTOCOL;
        // Chat messages change shape during conversion. Top-level instructions pass
        // through unchanged and must stay original until the session ID is derived.
        let rewrite_chat_message = is_chat
            && generate
                .protocol_payload()
                .body()
                .get("instructions")
                .is_none_or(Value::is_null);
        let direct_model = candidate.requires_direct_authentication();
        let allow_preference = context.continuation_attempt() == ContinuationAttempt::None
            && !context.is_diagnostic_required_account()
            && context.required_account().is_none()
            && !direct_model;
        let chat_affinity = crate::credential::derive_chat_session_affinity(
            generate.protocol_payload(),
            context.client_api_key_ref(),
            allow_preference,
        )
        .map(|affinity| {
            affinity.with_policy(context.account_selection_policy().account_affinity())
        });
        let mut selected_chat = None;
        let mut translator = None;
        let translated;
        let generate = if is_chat {
            if context.continuation().is_some()
                || generate.provider_session_state(PROVIDER_NAME).is_some()
            {
                return Err(chat::request_error());
            }
            let started = Instant::now();
            let lease = self
                .select_generate_credential(
                    &SelectCodexCredential {
                        upstream_model: upstream_model.as_str(),
                        request_url: &self.responses_url,
                        attempt: &context,
                        session_affinity_key: chat_affinity
                            .as_ref()
                            .and_then(CodexSessionAffinity::key),
                        guardian: false,
                    },
                    None,
                    chat_affinity.as_ref(),
                    ResponsesEligibility::FullInput,
                    generate.daybreak(),
                )
                .await?;
            selected_chat = Some((
                lease,
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            ));
            let mut operation = Operation::Generate(generate.clone());
            if rewrite_chat_message {
                context.rewrite_generation_prompt(&mut operation);
            }
            let Operation::Generate(rewritten) = &operation else {
                unreachable!()
            };
            let (operation, encoder) = chat::prepare(rewritten, upstream_model, &context)?;
            translator = Some(encoder);
            translated = operation;
            let Operation::Generate(generate) = &translated else {
                unreachable!()
            };
            generate
        } else if generate.protocol_payload().protocol() == OPENAI_PROTOCOL {
            generate
        } else {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        };
        let quota_overdraft_probe = generate.codex_quota_overdraft_probe();
        let previous_session = decode_openai_session_state(generate);
        // Retired Excel conversations cannot continue on the native backend. Reject
        // before account selection can wait, acquire capacity or replace affinity.
        if generate.native_continuation_requested()
            && previous_session.as_ref().is_some_and(|state| {
                state.responses_upstream == gateway_core::account::ResponsesUpstream::Excel
            })
        {
            return Err(continuation_replay_required_error("upstream_changed"));
        }
        // Validate replay before account selection can mutate the shared binding.
        let native_scope = if let Some(continuation) =
            context.continuation().and_then(ContinuationBinding::pinned)
        {
            let native_scope = match previous_session
                .as_ref()
                .map(|state| state.continuation_scope)
            {
                Some(OpenAiContinuationScope::Persisted) => PreviousResponseScope::Persisted,
                Some(OpenAiContinuationScope::ConnectionLocal) => {
                    PreviousResponseScope::ConnectionLocal
                }
                Some(OpenAiContinuationScope::ReplayRequired) => {
                    PreviousResponseScope::ExternalUnknown
                }
                None => match continuation.scope() {
                    NativeContinuationScope::Persisted => PreviousResponseScope::Persisted,
                    NativeContinuationScope::ConnectionLocal => {
                        PreviousResponseScope::ConnectionLocal
                    }
                },
            };
            if matches!(
                context.continuation_attempt(),
                ContinuationAttempt::ReplayOwner | ContinuationAttempt::ReplayAny
            ) && native_scope == PreviousResponseScope::ConnectionLocal
            {
                tracing::warn!(
                    request_id = context.request_id().as_str(),
                    attempt_index = context.attempt_index().get(),
                    continuation_scope = "connection_local",
                    continuation_attempt = context.continuation_attempt().as_str(),
                    continuation_recovery_disposition = "client_replay_required",
                    continuation_recovery_action = "stop_proxy_recovery",
                    "OpenAI connection-local continuation replay was rejected before send"
                );
                return Err(continuation_replay_required_error("scope_unavailable"));
            }
            native_scope
        } else {
            PreviousResponseScope::ExternalUnknown
        };
        let continuation_requested = generate.native_continuation_requested();
        if continuation_requested
            && !guardian::continuation_model_matches(
                previous_session
                    .as_ref()
                    .and_then(|state| state.reviewer_model.as_deref()),
                upstream_model.as_str(),
                direct_model,
            )
        {
            return Err(continuation_replay_required_error("review_model_changed"));
        }
        let reviewer_model = (direct_model
            || guardian::is_reviewer(generate)
            || previous_session
                .as_ref()
                .is_some_and(|state| state.reviewer_model.is_some()))
        .then(|| upstream_model.as_str().to_owned());
        crate::transport::evidence::record_input(&context.trace(), generate);
        let mut upstream_request = encode_generate_request(generate, upstream_model.as_str(), None)
            .map_err(map_request_error)?;
        upstream_request.fresh_http_history = context.history_unavailable();
        if is_chat {
            upstream_request.history_protocol = HistoryProtocol::Chat;
            upstream_request.apply_response_exclusion_defaults();
        }
        upstream_request.quality_probe = generate.quality_probe().cloned();
        quality_probe::initialize(
            &mut upstream_request,
            context.is_quality_check(),
            context.request_id().as_str(),
        )?;
        let quota_overdraft_eligible = !is_chat
            && context.codex_quota_overdraft_enabled()
            && crate::transport::request::quota_overdraft::eligible(&upstream_request);
        let quota_overdraft_turn = quota_overdraft_eligible.then(|| {
            crate::transport::request::quota_overdraft::CodexQuotaOverdraftTurn::for_request(
                context.request_id().as_str(),
                upstream_request.client_turn_id.as_deref(),
            )
        });
        let context = context.with_codex_quota_overdraft_eligibility(quota_overdraft_eligible);
        let client_key_id = context.client_api_key_ref().as_str();
        if previous_session
            .as_ref()
            .and_then(|state| state.client_api_key_id.as_deref())
            .is_some_and(|owner| owner != client_key_id)
        {
            return Err(provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            ));
        }
        // This value is authoritative even if a protocol adapter carried a client-supplied alias.
        upstream_request.client_api_key_id = Some(client_key_id.to_owned());
        upstream_request.correlation_scope = context.openai_request_settings().correlation_scope;
        upstream_request.identity_seed =
            (!crate::transport::qx_application::has_explicit_identity(&upstream_request))
                .then(|| {
                    previous_session
                        .as_ref()
                        .and_then(|state| state.identity_seed.clone())
                })
                .flatten()
                .or_else(|| {
                    Some(crate::transport::qx_application::identity_seed(
                        &upstream_request,
                        context.request_id().as_str(),
                    ))
                });
        let guardian = direct_model || upstream_request.guardian_parent_thread_id().is_some();
        let header_preference = upstream_request
            .scheduling_session_hint
            .as_ref()
            .is_some_and(|hint| hint.is_generation_preference());
        if previous_session.is_some()
            || context.continuation_attempt() != ContinuationAttempt::None
            || continuation_requested
            || (header_preference
                && (!allow_preference || guardian || upstream_request.client_account_follow_only))
        {
            // Ordinary retries acquire an account_state_owner too; retain their routing key.
            // Only restored/native continuation identity takes precedence over local hints.
            upstream_request.scheduling_session_hint = None;
        }
        if let Some(conversation_id) = previous_session
            .as_ref()
            .and_then(|state| state.conversation_id.as_ref())
        {
            upstream_request.local_conversation_id = Some(conversation_id.clone());
        }
        let needs_local =
            self.session_identity.is_some() && upstream_request.local_conversation_id.is_none();
        let anchor = (needs_local
            || upstream_request
                .client_thread_id
                .as_deref()
                .is_none_or(|s| s.trim().is_empty()))
        .then(|| crate::transport::request::derive_conversation_anchor(&upstream_request))
        .flatten();
        if needs_local && let (Some(identity), Some((_, value))) = (&self.session_identity, &anchor)
        {
            upstream_request.local_conversation_id = Some(identity.local_conversation_id(value));
        }
        let session_affinity = (!is_chat)
            .then(|| derive_codex_session_affinity(&upstream_request, context.client_api_key_ref()))
            .flatten()
            .map(|affinity| {
                let turn_alias = affinity
                    .key()
                    .filter(|_| !header_preference || affinity.session_id_present())
                    .and_then(|_| {
                        gateway_protocol::openai::codex_turn_id(
                            generate.protocol_payload().body(),
                            generate.protocol_payload().context(),
                        )
                        .and_then(|turn| derive_turn_alias(&turn, context.client_api_key_ref()))
                    });
                affinity
                    .with_turn_alias(turn_alias)
                    .with_policy(context.account_selection_policy().account_affinity())
            });
        // Restored and native owners take precedence over a client turn alias.
        let session_affinity = if previous_session.is_some()
            || continuation_requested
            || context.continuation_attempt() != ContinuationAttempt::None
        {
            session_affinity.map(CodexSessionAffinity::with_advisory_turn_alias)
        } else {
            self.resolve_turn_affinity(session_affinity, &context)
                .await?
        };
        let cyber_policy_session_key =
            derive_codex_cyber_policy_session_key(&upstream_request, context.client_api_key_ref());
        let cache_preference = (!is_chat
            && session_affinity
                .as_ref()
                .and_then(CodexSessionAffinity::key)
                .is_none()
            && previous_session.is_none()
            && allow_preference
            && !continuation_requested
            && !guardian)
            .then(|| derive_cache_preference(&upstream_request, context.client_api_key_ref()))
            .flatten()
            .map(|preference| preference.with_guardian_record_from(session_affinity.as_ref()));
        let account_affinity = session_affinity
            .as_ref()
            .filter(|affinity| affinity.key().is_some() || guardian)
            .or(cache_preference.as_ref())
            .or(chat_affinity.as_ref())
            .or(session_affinity.as_ref());
        if let ContinuationAttempt::RotateForClientReplay(trigger) = context.continuation_attempt()
            && (account_affinity
                .and_then(CodexSessionAffinity::key)
                .is_none()
                || (trigger == ClientReplayTrigger::AccountQueueTimeout
                    && !context.freeze_provider_route(
                        gateway_core::account::ResponsesUpstream::Codex.as_str(),
                    )))
        {
            return Err(provider_error(
                ProviderErrorKind::NoEligibleAccount,
                UpstreamSendState::NotSent,
            ));
        }
        let transport_affinity_key = derive_codex_transport_key(
            upstream_request.client_thread_id.as_deref(),
            anchor,
            context.client_api_key_ref(),
        );

        let (lease, account_selection_wait_ms) = if let Some(selected) = selected_chat {
            selected
        } else {
            let selection_started_at = Instant::now();
            let eligibility = if transport_requirement(&upstream_request).requires_websocket()
                || (context.continuation_attempt() == ContinuationAttempt::Native
                    && native_scope == PreviousResponseScope::ConnectionLocal)
            {
                ResponsesEligibility::WebSocket
            } else {
                ResponsesEligibility::FullInput
            };
            let lease = self
                .select_generate_credential(
                    &SelectCodexCredential {
                        upstream_model: upstream_model.as_str(),
                        request_url: &self.responses_url,
                        attempt: &context,
                        session_affinity_key: account_affinity.and_then(CodexSessionAffinity::key),
                        guardian,
                    },
                    cyber_policy_session_key.as_ref(),
                    account_affinity,
                    eligibility,
                    generate.daybreak(),
                )
                .await
                .map_err(|error| {
                    // Native owner waits carry PinnedAccount. Classify the mapped queue error
                    // so the wrapper cannot hide a timeout or lose a retry prohibition.
                    let can_request_replay = error.kind()
                        == ProviderErrorKind::ConcurrencyQueueTimeout
                        && !error.retry_is_prohibited()
                        && context.required_account().is_none()
                        && context.continuation_attempt() == ContinuationAttempt::Native
                        && previous_session.as_ref().is_some_and(|state| {
                            state.responses_upstream
                                == gateway_core::account::ResponsesUpstream::Codex
                        })
                        && session_affinity.as_ref().is_some_and(|affinity| {
                            affinity.key().is_some() && !affinity.follow_only()
                        });
                    if can_request_replay {
                        error.with_continuation_recovery_disposition(
                            ContinuationRecoveryDisposition::ClientReplayRequired,
                        )
                    } else {
                        error
                    }
                })?;
            let account_selection_wait_ms =
                u64::try_from(selection_started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            (lease, account_selection_wait_ms)
        };
        if matches!(
            context.continuation_attempt(),
            ContinuationAttempt::RotateForClientReplay(_)
        ) {
            // Core 已确认允许换号；选号器迁移共享绑定后，完整历史仍须由客户端提供
            // 不将旧账号的 previous_response_id 或增量输入发送给替代账号
            lease.release().await.map_err(map_selection_error)?;
            return Err(continuation_replay_required_error("account_rotated"));
        }
        let lease = Arc::new(lease);
        let payload = generate.protocol_payload();
        if !rewrite_chat_message
            && let Some(edit) = context.prompt_rewrite_edit(payload.protocol(), payload.body())
        {
            edit.apply(upstream_request.body_mut());
        }
        if codex_guardian_role(payload.body(), payload.context())
            != Some(CodexGuardianRole::Housekeeper)
            && let Some(tier) = crate::transport::protocol::responses::fast_policy_tier(
                candidate
                    .account_scope()
                    .fast_mode_for_account(lease.account().id(), upstream_model.as_str()),
                upstream_request.body().get("service_tier"),
                is_chat,
                |tier| lease.advertises_tier(upstream_model, tier),
            )
        {
            upstream_request
                .body_mut()
                .insert("service_tier".into(), Value::String(tier.into()));
        }

        let provider_kind = ProviderKind::new(PROVIDER_NAME)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        let oauth_identity = matches!(
            lease.authentication(),
            crate::credential::CodexRuntimeAuthentication::OAuth(_)
        )
        .then(|| crate::credential::oauth_identity_key(lease.account()));
        let native_owner = context.continuation().and_then(ContinuationBinding::pinned);
        let state_owner_cross_account = native_owner
            .is_some_and(|owner| !owner.matches(&provider_kind, lease.account_id()))
            || context
                .account_state_owner()
                .is_some_and(|owner| !owner.matches(&provider_kind, lease.account_id()))
            || previous_session.as_ref().is_some_and(|state| {
                state.account_id != lease.account_id().as_str()
                    || state
                        .oauth_identity
                        .as_ref()
                        .is_some_and(|identity| Some(identity) != oauth_identity.as_ref())
            });
        let has_explicit_state_owner = context.account_state_owner().is_some()
            || previous_session.is_some()
            || native_owner.is_some();
        let account_scope =
            if state_owner_cross_account || (!has_explicit_state_owner && lease.account_switch()) {
                RequestAccountScope::Different
            } else if has_explicit_state_owner {
                RequestAccountScope::Same
            } else {
                RequestAccountScope::Unknown
            };
        if context.continuation_attempt() != ContinuationAttempt::None
            && let Some(continuation) = context.continuation()
        {
            match continuation {
                ContinuationBinding::Pinned(continuation) => {
                    let previous_response_scope = match context.continuation_attempt() {
                        ContinuationAttempt::Native => native_scope,
                        ContinuationAttempt::ReplayOwner | ContinuationAttempt::ReplayAny => {
                            PreviousResponseScope::ExternalUnknown
                        }
                        ContinuationAttempt::None
                        | ContinuationAttempt::RotateForClientReplay(_) => {
                            PreviousResponseScope::ExternalUnknown
                        }
                    };
                    upstream_request.set_previous_response_id(Some(
                        continuation.upstream_response_id().as_str().to_owned(),
                    ));
                    upstream_request.previous_response_scope = Some(previous_response_scope);
                }
                ContinuationBinding::External(previous_response_id) => {
                    upstream_request
                        .set_previous_response_id(Some(previous_response_id.as_str().to_owned()));
                    upstream_request.previous_response_scope =
                        Some(PreviousResponseScope::ExternalUnknown);
                }
            }
        }
        if upstream_request.previous_response_id().is_some()
            && !account_scope.can_reuse_account_state()
        {
            return Err(continuation_replay_required_error("scope_unavailable"));
        }
        if upstream_request.previous_response_id().is_some()
            && upstream_request.generate()
            && previous_session.as_ref().is_some_and(|state| {
                state.continuation_scope == OpenAiContinuationScope::ReplayRequired
            })
        {
            return Err(continuation_replay_required_error("scope_unavailable"));
        }
        let trace = context.trace();
        let before = trace
            .is_enabled()
            .then(|| crate::transport::evidence::request_state(&upstream_request));
        let guardian_role = upstream_request.oauth_guardian_role();
        let guardian_parent = (!state_owner_cross_account
            && matches!(
                guardian_role,
                Some(CodexGuardianRole::Reviewer | CodexGuardianRole::Classifier)
            ))
        .then(|| {
            upstream_request
                .client_metadata()?
                .get("parent_response_id")?
                .as_str()
        })
        .flatten()
        .and_then(|response_id| {
            self.guardian_routing
                .get(context.client_api_key_ref(), lease.account(), response_id)
                .map(|affinity| (response_id.to_owned(), affinity))
        });
        let installation_id = self
            .client_for_request(&context)?
            .profile_state()
            .effective_installation_id(
                context.client_api_key_ref(),
                lease.account_id(),
                lease.installation_id(),
            );
        if upstream_request.generate()
            && !upstream_request.body().contains_key("access_programs")
            && lease.advertises_standard_cyber(upstream_model)
        {
            upstream_request.body_mut().insert(
                "access_programs".to_owned(),
                serde_json::json!({"cyber": "standard"}),
            );
        }
        scope_request_to_account(&mut upstream_request, &installation_id, account_scope);
        if guardian_role.is_some()
            && let Some(Value::Object(metadata)) =
                upstream_request.body_mut().get_mut("client_metadata")
        {
            metadata.remove("guardian_credits_requested");
            if let Some((response_id, _)) = &guardian_parent {
                metadata.insert(
                    "parent_response_id".to_owned(),
                    Value::String(response_id.clone()),
                );
            } else {
                metadata.remove("parent_response_id");
            }
        }
        if matches!(
            guardian_role,
            Some(CodexGuardianRole::Reviewer | CodexGuardianRole::Classifier)
        ) {
            upstream_request.body_mut().shift_remove("service_tier");
        }
        if let Some(before) = before {
            trace.record_evidence(
                "provider.request.account_scope",
                serde_json::json!({
                    "scope": match account_scope {
                        RequestAccountScope::Same => "same",
                        RequestAccountScope::Different => "different",
                        RequestAccountScope::Unknown => "unknown",
                    },
                    "accountStateReusable": account_scope.can_reuse_account_state(),
                    "before": before,
                    "after": crate::transport::evidence::request_state(&upstream_request),
                }),
            );
        }
        if matches!(
            lease.authentication(),
            crate::credential::CodexRuntimeAuthentication::OAuth(_)
        ) {
            crate::compat::default_missing_format_name(upstream_request.body_mut());
            crate::compat::normalize_custom_history_ids(upstream_request.body_mut());
            crate::compat::normalize_reasoning_replay(upstream_request.body_mut());
            {
                crate::compat::normalize_codex_oauth_options(upstream_request.body_mut());
                crate::compat::normalize_search_history(
                    &mut upstream_request,
                    context.request_id().as_str(),
                );
                // Evaluate explicit none before the local minimal -> none alias.
                crate::compat::normalize_none_effort(upstream_request.body_mut(), || {
                    lease.should_replace_none_with_low(upstream_model)
                });
                crate::compat::normalize_minimal_effort(&mut upstream_request);
                crate::transport::request::apply_request_country(
                    upstream_request.body_mut(),
                    lease
                        .account()
                        .request_location()
                        .or(context.request_location()),
                    context.request_country(),
                );
            }
        }
        if let Some(location) = lease
            .account()
            .request_location()
            .or(context.request_location())
        {
            crate::transport::request::align_structured_location_fields(
                upstream_request.body_mut(),
                location,
            );
        }
        quality_probe::prepare(&mut upstream_request, &context, lease.account())?;
        if lease.account().authentication_kind() == "oauth"
            && let Some(turn) = quota_overdraft_turn.as_ref()
        {
            crate::transport::request::quota_overdraft::inject(&mut upstream_request, turn);
            if quota_overdraft_probe
                || (lease.account().quota().is_exhausted()
                    && lease.account().codex_quota_overdraft_passed())
            {
                upstream_request.mark_quota_overdraft_active();
            }
        }
        if quota_overdraft_probe {
            upstream_request.force_http_sse = true;
            upstream_request.use_websocket = false;
        }
        let previous_effort = previous_session
            .as_ref()
            .and_then(|state| state.reasoning_effort_override.as_ref());
        crate::compat::normalize_responses_options(upstream_request.body_mut());
        let (semantics, effort_override) = upstream_request.stream_semantics(previous_effort);
        let reasoning_effort_override = effort_override.cloned();
        let requested_transport = selected_transport(&upstream_request, guardian_role, &semantics);
        if context.account_eligibility()
            == gateway_core::account::AccountEligibilityPolicy::FreezeRecovery
            && let Some(effort) = lease.lowest_reasoning_effort(upstream_model)
        {
            upstream_request
                .body_mut()
                .insert("reasoning".to_owned(), serde_json::json!({"effort":effort}));
        }
        let requirement = transport_requirement(&upstream_request);
        if lease.transport == crate::credential::ResponsesTransport::Http
            && requirement.requires_websocket()
        {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        }
        let session_http_fallback = lease.transport != crate::credential::ResponsesTransport::Http
            && requested_transport == CodexProviderTransport::PreferWebSocket
            && requirement.allows_pre_send_http_fallback()
            && transport_affinity_key.as_ref().is_some_and(|key| {
                self.session_transport_recovery.uses_http(
                    key,
                    context.attempt_index().get() == 1
                        && context.transport() == AttemptTransport::Default,
                )
            });
        let transport = if lease.transport == crate::credential::ResponsesTransport::Http {
            CodexProviderTransport::HttpOnly
        } else if requirement.requires_websocket() {
            CodexProviderTransport::PreferWebSocket
        } else if context.transport() == AttemptTransport::Fallback || session_http_fallback {
            CodexProviderTransport::HttpOnly
        } else {
            requested_transport
        };
        apply_transport(&mut upstream_request, transport);
        let metadata = ProviderCallMetadata::new(
            provider_kind,
            upstream_model.clone(),
            lease.account_id().clone(),
            UpstreamTransport::new(transport_name(transport)).map_err(|_| {
                provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)
            })?,
        )
        .with_credential_revision(lease.account().revision())
        .with_selection_observation(ProviderSelectionObservation::new(
            account_selection_wait_ms,
            lease.capacity_snapshot(),
        ));
        let response_store = upstream_request.store();
        let session_capture = (upstream_request.quality_probe.is_none()
            && (!continuation_requested || previous_session.is_some()))
        .then(|| OpenAiSessionCapture {
            reviewer_model,
            responses_upstream: gateway_core::account::ResponsesUpstream::Codex,
            account_id: lease.account_id().as_str().to_owned(),
            oauth_identity,
            conversation_id: upstream_request.local_conversation_id.clone(),
            reasoning_effort_override,
            response_store,
            oversized_http: false,
            continuation_scope: None,
            client_api_key_id: upstream_request.client_api_key_id.clone(),
            identity_seed: upstream_request.identity_seed.clone(),
        });
        let allows_account_state_mutation = lease.allows_account_state_mutation();
        let session_affinity_key_hash = session_affinity
            .as_ref()
            .map(|affinity| affinity.key_hash().to_owned());
        let request_tuning = context.request_tuning();
        let websocket_retry_count = match context.transport() {
            AttemptTransport::Retry(retry_index) => retry_index.get(),
            AttemptTransport::Default | AttemptTransport::Fallback => 0,
        };
        let session = upstream_request
            .local_conversation_id
            .as_deref()
            .or_else(|| gateway_protocol::request::prompt_cache_key(upstream_request.body()))
            .or_else(|| {
                upstream_request
                    .body()
                    .get("session_id")
                    .and_then(Value::as_str)
            });
        let client =
            self.account_exit_client(&context, lease.account(), session)?
                .with_account_privacy(
                    context.privacy(),
                    context.cancellation().clone(),
                    lease.account(),
                    session_affinity_key_hash.as_deref(),
                )
                .with_fedramp_routing(
                    lease.authentication().oauth().is_some_and(
                        crate::credential::CodexOAuthSecret::has_fedramp_routing_claim,
                    ),
                )
                .with_routing_affinity(
                    guardian_parent
                        .filter(|_| guardian_role == Some(CodexGuardianRole::Reviewer))
                        .and_then(|(_, parent)| parent.affinity),
                );
        let client = if context.continuation_attempt() == ContinuationAttempt::None {
            client.with_connection_budget(context.connection_budget().clone())
        } else {
            client
        };
        let response = ColdResponse {
            semantics,
            encrypted_history: self.encrypted_history.clone(),
            installation_id,
            client,
            response_origin: self.responses_url.clone(),
            upstream_model: upstream_model.clone(),
            transport_policy: transport,
            context,
            selector: Arc::clone(&self.selector),
            quota: Arc::clone(&self.quota),
            catalog: Arc::clone(&self.catalog),
            lease: Arc::clone(&lease),
            session_affinity_key_hash,
            transport_affinity_key,
            session_transport_recovery: self.session_transport_recovery.clone(),
            guardian_routing: self.guardian_routing.clone(),
            websocket_retry_count,
            stream_max_retries: if self.request_tuning.is_some() {
                request_tuning.websocket_max_retries
            } else {
                self.stream_max_retries
            },
            session_capture,
        };
        let events = cold_response_stream(response, upstream_request);
        let stream = ProviderStream::new(metadata, events, lease);
        let stream = if let Some(translator) = translator {
            stream.with_native_response_translator(translator)
        } else {
            stream
        };
        Ok(if allows_account_state_mutation {
            stream.with_filtered_account_feedback(
                Arc::clone(&self.account_feedback),
                openai_failure_affects_account_score,
            )
        } else {
            stream
        })
    }
}
