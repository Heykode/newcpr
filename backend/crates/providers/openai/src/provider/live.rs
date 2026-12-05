//! Codex Live 语音会话：SDP 引导 attempt、call 会话注册表与账号级 sideband 网关。
//!
//! 通话引导（`POST /v1/live`）复用 Provider HTTP 端点通道：Core 路由按客户端
//! Key 的账号范围选路，Provider 把固定端点 `codex/realtime/calls` 映射到
//! Codex backend，并把成功响应 `Location` 里的 call id 登记到进程内注册表。
//! 后续 sideband / hangup 由 [`CodexLiveGateway`] 用钉住账号的凭据直连
//! `api.openai.com`；音频不经过网关。

use gateway_protocol::openai::OPENAI_PROTOCOL;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use gateway_core::account::scope::FrozenAccountScope;
use gateway_core::engine::provider::{ProviderSelectionObservation, ProviderStream};
use gateway_core::error::{ProviderError, ProviderErrorKind};
use gateway_core::event::{
    GatewayEvent, ProtocolWireEvent, ProviderEvent, ProviderResponseHeader,
    ProviderResponseObservation, ResponseMeta,
};
use gateway_core::live::{
    LiveCallOutcome, LiveGateway, LiveGatewayError, LiveGatewayErrorKind, LiveHangupRequest,
    LiveRelay, LiveSidebandRequest, LiveSidebandStyle, call_id_from_location, is_valid_call_id,
};
use gateway_core::operation::{ProviderHttpHeader, ProviderHttpMethod, ProviderHttpRequest};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::upstream::{UpstreamSendState, UpstreamTransport};
use secrecy::{ExposeSecret, SecretString};
use url::Url;
use uuid::Uuid;

use super::*;

use crate::credential::{
    CODEX_AUTHENTICATION_KIND_OAUTH, CodexCredentialRepository,
    SelectCodexProviderEndpointCredential,
};
use crate::transport::profile::CodexWireProfile;
use crate::transport::websocket::{connect_live_sideband, into_live_relay};
use crate::transport::{CODEX_REALTIME_CALLS_PATH, CodexRequestContext};

/// realtime calls 在 [`ProviderHttpRequest::endpoint`] 中的符号名；
/// Provider 将其映射到固定上游路径 [`CODEX_REALTIME_CALLS_PATH`]。
pub(super) const LIVE_CALLS_ENDPOINT: &str = "realtime-calls";
/// sideband / hangup 的 OpenAI 公共 API 基址；与通话引导的 chatgpt.com backend 不同。
const OPENAI_API_WS_BASE: &str = "wss://api.openai.com/v1";
const OPENAI_API_HTTP_BASE: &str = "https://api.openai.com/v1";
/// call id 与创建会话的绑定寿命；过期后 sideband 无法再加入。
const LIVE_SESSION_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveClaimError {
    Missing,
    Busy,
    OwnerMismatch,
    Invalid,
}

impl LiveClaimError {
    fn kind(self) -> LiveGatewayErrorKind {
        match self {
            Self::Missing => LiveGatewayErrorKind::CallNotFound,
            Self::Busy => LiveGatewayErrorKind::CallBusy,
            Self::OwnerMismatch => LiveGatewayErrorKind::OwnerMismatch,
            Self::Invalid => LiveGatewayErrorKind::InvalidCallId,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Missing => "The voice call was not found or has expired.",
            Self::Busy => "The voice call already has an active event connection.",
            Self::OwnerMismatch => "This API key cannot access the voice call.",
            Self::Invalid => "The voice call ID is invalid.",
        }
    }
}

struct LiveRegistryEntry {
    account_id: gateway_core::account::ProviderAccountId,
    upstream_model: UpstreamModelId,
    profile: CodexWireProfile,
    client_api_key_id: ClientApiKeyId,
    expires_at: Instant,
    claimed: bool,
}

/// 进程内 call id → 创建账号注册表。
///
/// 注册表只服务本进程的 sideband 钉住与身份复验；网关重启后未完成的语音
/// 通话失去 sideband 能力，与上游会话自身的存活一致，不需要持久化。
#[derive(Default)]
pub(crate) struct CodexLiveRegistry {
    entries: Mutex<HashMap<String, LiveRegistryEntry>>,
}

impl CodexLiveRegistry {
    fn sweep_expired(entries: &mut HashMap<String, LiveRegistryEntry>, now: Instant) {
        entries.retain(|_, entry| entry.claimed || entry.expires_at > now);
    }

    /// 登记成功创建的通话；call id 非法时忽略。
    pub(crate) fn register(
        &self,
        call_id: &str,
        account_id: gateway_core::account::ProviderAccountId,
        upstream_model: UpstreamModelId,
        client_api_key_id: ClientApiKeyId,
        profile: CodexWireProfile,
    ) {
        if !is_valid_call_id(call_id) {
            return;
        }
        let mut entries = self.entries.lock().expect("codex live registry poisoned");
        Self::sweep_expired(&mut entries, Instant::now());
        entries.insert(
            call_id.to_owned(),
            LiveRegistryEntry {
                account_id,
                upstream_model,
                profile,
                client_api_key_id,
                expires_at: Instant::now() + LIVE_SESSION_TTL,
                claimed: false,
            },
        );
    }

    /// 认领 call：校验调用方并阻止并发 sideband；认领后暂停过期。
    ///
    /// 调用方必须在认领后立即构造 [`LiveCallClaim`]（两者之间没有 await 点），
    /// guard 丢弃时归还占用，覆盖拨号取消、升级失败与中继结束等全部退出路径，
    /// 不依赖显式释放调用。
    fn claim(
        &self,
        call_id: &str,
        client_api_key_id: &ClientApiKeyId,
        account_scope: &FrozenAccountScope,
    ) -> Result<
        (
            gateway_core::account::ProviderAccountId,
            UpstreamModelId,
            CodexWireProfile,
        ),
        LiveClaimError,
    > {
        if !is_valid_call_id(call_id) {
            return Err(LiveClaimError::Invalid);
        }
        let mut entries = self.entries.lock().expect("codex live registry poisoned");
        Self::sweep_expired(&mut entries, Instant::now());
        let Some(entry) = entries.get_mut(call_id) else {
            return Err(LiveClaimError::Missing);
        };
        if entry.claimed {
            return Err(LiveClaimError::Busy);
        }
        if &entry.client_api_key_id != client_api_key_id
            || !account_scope.allows_model(&entry.account_id, entry.upstream_model.as_str())
        {
            return Err(LiveClaimError::OwnerMismatch);
        }
        entry.claimed = true;
        // 认领期间暂停过期；guard 释放时恢复计时。guard 覆盖全部退出路径，
        // 不存在认领后无法回收的窗口。
        Ok((
            entry.account_id.clone(),
            entry.upstream_model.clone(),
            entry.profile.clone(),
        ))
    }

    /// 归还认领；由 [`LiveCallClaim`] 的 Drop 触发，过期计时恢复。
    fn release(&self, call_id: &str) {
        let mut entries = self.entries.lock().expect("codex live registry poisoned");
        if let Some(entry) = entries.get_mut(call_id) {
            entry.claimed = false;
            entry.expires_at = Instant::now() + LIVE_SESSION_TTL;
        }
    }

    fn complete(&self, call_id: &str) {
        let mut entries = self.entries.lock().expect("codex live registry poisoned");
        entries.remove(call_id);
    }

    /// hangup 前的身份复验；不认领，也不因 sideband 已连接而拒绝——
    /// 挂断必须随时可用，否则通话中无法主动结束。
    fn peek_owner(
        &self,
        call_id: &str,
        client_api_key_id: &ClientApiKeyId,
    ) -> Result<(gateway_core::account::ProviderAccountId, CodexWireProfile), LiveClaimError> {
        if !is_valid_call_id(call_id) {
            return Err(LiveClaimError::Invalid);
        }
        let mut entries = self.entries.lock().expect("codex live registry poisoned");
        Self::sweep_expired(&mut entries, Instant::now());
        let Some(entry) = entries.get(call_id) else {
            return Err(LiveClaimError::Missing);
        };
        if &entry.client_api_key_id != client_api_key_id {
            return Err(LiveClaimError::OwnerMismatch);
        }
        Ok((entry.account_id.clone(), entry.profile.clone()))
    }
}

/// 一次 sideband 认领的取消安全 guard；丢弃时归还占用并恢复过期计时。
///
/// guard 随 [`gateway_core::live::LiveRelay`] 存活：拨号失败、升级回调
/// 未执行或中继结束时都会触发 Drop，条目不会永久停留在 claimed 状态。
struct LiveCallClaim {
    registry: Arc<CodexLiveRegistry>,
    call_id: String,
}

impl LiveCallClaim {
    fn new(registry: Arc<CodexLiveRegistry>, call_id: String) -> Self {
        Self { registry, call_id }
    }
}

impl Drop for LiveCallClaim {
    fn drop(&mut self) {
        self.registry.release(&self.call_id);
    }
}

impl gateway_core::live::LiveRelayGuard for LiveCallClaim {}

impl CodexProvider {
    /// 引擎 arm：把受限的 realtime calls Provider HTTP 操作发往 Codex backend。
    ///
    /// 语音模型不属于 Responses 文本目录；账号授权仍使用冻结的 Key 范围。
    pub(super) async fn execute_live_call(
        &self,
        request: ProviderHttpRequest,
        upstream_model: Option<&UpstreamModelId>,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if request.method() != ProviderHttpMethod::Post || request.endpoint() != LIVE_CALLS_ENDPOINT
        {
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        }
        let upstream_model = upstream_model.cloned().ok_or_else(|| {
            provider_error(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::NotSent,
            )
        })?;
        let selection_started_at = Instant::now();
        let session_affinity = self
            .resolve_turn_affinity(
                crate::credential::derive_live_session_affinity(
                    &request,
                    context.client_api_key_ref(),
                ),
                &context,
            )
            .await?;
        let lease = self
            .selector
            .select_for_provider_endpoint(&SelectCodexProviderEndpointCredential {
                request_url: &self.live_calls_url,
                attempt: &context,
                session_affinity: session_affinity.as_ref(),
                upstream_model: Some(upstream_model.as_str()),
                image_request: false,
                search_request: false,
                // realtime calls 端点绑定 ChatGPT OAuth 身份；在候选阶段就排除
                // API Key 账号，避免混合账号池选中不支持语音的账号后必然失败。
                requires_oauth: true,
            })
            .await
            .map_err(map_selection_error)?;
        if lease.authentication().oauth().is_none() {
            // 诊断等旁路仍可能到达非 OAuth 租约；此处兜底拒绝。
            return Err(provider_error(
                ProviderErrorKind::Unsupported,
                UpstreamSendState::NotSent,
            ));
        }
        let account_selection_wait_ms =
            u64::try_from(selection_started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let lease = Arc::new(lease);
        self.execute_selected_live_call(
            context,
            request,
            upstream_model,
            lease,
            account_selection_wait_ms,
        )
        .await
    }

    async fn execute_selected_live_call(
        &self,
        context: AttemptContext,
        request: ProviderHttpRequest,
        upstream_model: UpstreamModelId,
        lease: Arc<CodexCredentialLease>,
        account_selection_wait_ms: u64,
    ) -> Result<ProviderStream, ProviderError> {
        let allows_account_state_mutation = lease.allows_account_state_mutation();
        let provider_kind = ProviderKind::new(PROVIDER_NAME)
            .map_err(|_| provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent))?;
        let metadata = ProviderCallMetadata::new(
            provider_kind,
            upstream_model.clone(),
            lease.account_id().clone(),
            UpstreamTransport::new(HTTP_JSON_TRANSPORT).map_err(|_| {
                provider_error(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)
            })?,
        )
        .with_credential_revision(lease.account().revision())
        .with_selection_observation(ProviderSelectionObservation::new(
            account_selection_wait_ms,
            lease.capacity_snapshot(),
        ));
        let content_type = request
            .headers()
            .iter()
            .find(|header| header.name().eq_ignore_ascii_case("content-type"))
            .and_then(|header| std::str::from_utf8(header.value()).ok())
            .map(str::to_owned);
        let protocol_headers = request
            .headers()
            .iter()
            .filter(|header| !header.name().eq_ignore_ascii_case("content-type"))
            .cloned()
            .collect::<Vec<_>>();
        let events = cold_live_call_stream(ColdLiveCall {
            client: lease
                .authentication()
                .model_client_for_account(&self.client_for_request(&context)?, lease.account())
                .map_err(|error| map_client_error(error, UpstreamSendState::NotSent, None).error)?,
            registry: Arc::clone(&self.live_registry),
            response_origin: self.live_calls_url.clone(),
            endpoint_query: request.query().map(str::to_owned),
            content_type,
            protocol_headers,
            upstream_model,
            body: request.payload().body().clone(),
            context,
            selector: Arc::clone(&self.selector),
            quota: Arc::clone(&self.quota),
            lease: Arc::clone(&lease),
        });
        let stream = ProviderStream::new(metadata, events, lease);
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

struct ColdLiveCall {
    client: CodexBackendClient,
    registry: Arc<CodexLiveRegistry>,
    response_origin: Url,
    endpoint_query: Option<String>,
    content_type: Option<String>,
    protocol_headers: Vec<ProviderHttpHeader>,
    upstream_model: UpstreamModelId,
    body: Bytes,
    context: AttemptContext,
    selector: Arc<CodexCredentialSelector>,
    quota: Arc<CodexCredentialQuotaService>,
    lease: Arc<CodexCredentialLease>,
}

fn cold_live_call_stream(request: ColdLiveCall) -> EventStream {
    Box::pin(async_stream::try_stream! {
        let request_started_at = SystemTime::now();
        let profile = request.client.profile_state().snapshot();
        let client = request.client.with_request_profile(CodexWireProfileState::new(profile.clone()));
        let allows_account_state_mutation = request.lease.allows_account_state_mutation();
        let failure_context = OpenAiFailureContext {
            authentication: request.lease.authentication(),
            client: &client,
            image_endpoint: false,
            selector: &request.selector,
            quota: &request.quota,
            response_origin: &request.response_origin,
            cyber_policy_scope: None,
            allows_account_state_mutation,
            upstream_model: None,
            is_diagnostic: request.context.is_diagnostic_required_account(),
        };
        let active_account = request.lease.account().clone();
        let authorization = request
            .lease
            .authentication()
            .authorization_header()
            .map_err(|_| {
                provider_error(ProviderErrorKind::Unauthorized, UpstreamSendState::NotSent)
            })?;
        let installation_id = profile.effective_installation_id(
            request.context.client_api_key_ref(),
            request.lease.account_id(),
            request.lease.installation_id(),
        );
        let request_id = request.context.request_id().as_str().to_owned();
        let trace = request.context.trace();
        let mut request_context = CodexRequestContext::auxiliary(
            authorization.expose_secret(),
            active_account.upstream_account_id(),
            &request_id,
            Some(&installation_id),
        );
        request_context.trace = Some(&trace);
        request_context.account_selection = CodexAccountSelectionTelemetry::new(
            request.lease.affinity_hit(),
            request.lease.escape_reason(),
            request.lease.account_switch(),
        );

        let deadline = request.context.deadline();
        if deadline.is_elapsed() {
            Err(provider_error(ProviderErrorKind::Timeout, UpstreamSendState::NotSent))?;
            return;
        }
        let cancellation = request.context.cancellation().clone();
        let attempt = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(CodexHandshakeAttemptError::Cancelled),
            _ = deadline.wait() => Err(CodexHandshakeAttemptError::Timeout),
            response = client.post_live_call(
                CODEX_REALTIME_CALLS_PATH,
                request.endpoint_query.as_deref(),
                request.content_type.as_deref(),
                &request.protocol_headers,
                request.body.clone(),
                request_context,
            ) => response.map_err(CodexHandshakeAttemptError::Client),
        };
        if let Err(CodexHandshakeAttemptError::Client(error)) = &attempt {
            log_client_upstream_error(
                UpstreamErrorLogContext::new(&request.context, &active_account, None),
                error,
            );
        }
        let response = match attempt.map_err(|error| map_handshake_attempt_error(error, &active_account)) {
            Ok(response) => response,
            Err(mut failure) => {
                if let Some(observation) = failure.observation.take() {
                    yield ProviderEvent::observation(observation);
                }
                apply_failure(&failure_context, &active_account, &failure).await;
                Err(failure.error)?;
                return;
            }
        };

        let observation = ProviderResponseObservation::new(
            UpstreamTransport::new(HTTP_JSON_TRANSPORT).map_err(|_| {
                provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent)
            })?,
        )
        .with_status_code(response.status)
        .with_client_headers(
            response
                .forwarded_headers
                .iter()
                .map(|(name, value)| ProviderResponseHeader::new(name.clone(), value.clone()))
                .collect(),
        );
        yield ProviderEvent::observation(observation);

        if let Some(location) = response.location.as_deref()
            && let Some(call_id) = call_id_from_location(location)
        {
            request.registry.register(
                &call_id,
                active_account.id().clone(),
                request.upstream_model.clone(),
                request.context.client_api_key_ref().clone(),
                profile,
            );
        } else {
            tracing::warn!(
                request_id = %request_id,
                model = request.upstream_model.as_str(),
                "codex live call response is missing a parseable Location header"
            );
        }

        if allows_account_state_mutation {
            if request.lease.is_diagnostic() {
                request.selector.record_diagnostic_success(&active_account, request.lease.account().revision(), request.lease.authentication(), request_started_at).await;
            } else {
                request.selector.record_success(&active_account, request.lease.account().revision(), request.lease.authentication(), request_started_at).await;
            }
        }
        let response_meta = ResponseMeta::for_provider_endpoint(&request_id);
        yield ProviderEvent::canonical(GatewayEvent::Started(response_meta.clone()));
        let wire = ProtocolWireEvent::raw_http_body(OPENAI_PROTOCOL, response.body).map_err(|_| {
            provider_error(ProviderErrorKind::Protocol, UpstreamSendState::Sent)
        })?;
        yield ProviderEvent::wire(wire);
        yield ProviderEvent::canonical(GatewayEvent::Completed(
            response_meta.with_finish_reason(FinishReason::Stop),
        ));
    })
}

/// Core [`LiveGateway`] 的 Codex 实现：call 钉住账号 + 账号级凭据拨号。
pub(crate) struct CodexLiveGateway {
    registry: Arc<CodexLiveRegistry>,
    repository: CodexCredentialRepository,
    client: CodexBackendClient,
}

impl CodexLiveGateway {
    pub(crate) fn new(
        registry: Arc<CodexLiveRegistry>,
        repository: CodexCredentialRepository,
        client: CodexBackendClient,
    ) -> Self {
        Self {
            registry,
            repository,
            client,
        }
    }

    /// 解析钉住账号的运行时凭据；非 OAuth 账号不支持 realtime 端点。
    async fn load_pinned_credential(
        &self,
        account_id: &gateway_core::account::ProviderAccountId,
    ) -> Result<(ProviderAccount, SecretString, String, bool), LiveGatewayError> {
        let credential_unavailable = |message: &'static str| {
            LiveGatewayError::new(LiveGatewayErrorKind::CredentialUnavailable, message)
        };
        let account = self
            .repository
            .store()
            .get_account(account_id)
            .await
            .map_err(|_| credential_unavailable("The account for this voice call is unavailable."))?
            .ok_or_else(|| {
                credential_unavailable("The account for this voice call is unavailable.")
            })?;
        if account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH {
            return Err(LiveGatewayError::new(
                LiveGatewayErrorKind::Unsupported,
                "Voice calls require an OpenAI OAuth account.",
            ));
        }
        let credential = self
            .repository
            .load_runtime_credential(&account)
            .await
            .map_err(|_| {
                credential_unavailable("The credentials for this voice call are unavailable.")
            })?;
        let authorization = credential
            .authentication
            .authorization_header()
            .map_err(|_| {
                credential_unavailable("The credentials for this voice call are invalid.")
            })?;
        let fedramp = credential
            .authentication
            .oauth()
            .is_some_and(|oauth| oauth.has_fedramp_routing_claim());
        Ok((account, authorization, credential.installation_id, fedramp))
    }

    fn sideband_endpoint(style: LiveSidebandStyle, call_id: &str) -> String {
        match style {
            LiveSidebandStyle::Live => format!("{OPENAI_API_WS_BASE}/live/{call_id}"),
            LiveSidebandStyle::RealtimeCalls => {
                format!("{OPENAI_API_WS_BASE}/realtime/calls/{call_id}")
            }
            LiveSidebandStyle::RealtimeQuery => {
                format!("{OPENAI_API_WS_BASE}/realtime?intent=quicksilver&call_id={call_id}")
            }
        }
    }
}

fn map_sideband_dial_error(error: CodexWebSocketExchangeError) -> LiveGatewayError {
    match error {
        CodexWebSocketExchangeError::Upstream(upstream) => {
            let body = upstream
                .client_response
                .as_ref()
                .map(|response| response.body().clone());
            LiveGatewayError::new(
                LiveGatewayErrorKind::UpstreamUnavailable,
                format!("codex live sideband handshake failed: {}", upstream.body),
            )
            .with_upstream(upstream.status_code, body)
        }
        other => local_live_error(
            CodexClientError::WebSocket(other),
            "The voice connection could not be established.",
        ),
    }
}

fn map_live_http_error(error: CodexClientError) -> LiveGatewayError {
    match error {
        CodexClientError::Upstream {
            status: _,
            client_response: Some(response),
            ..
        } => LiveGatewayError::new(
            LiveGatewayErrorKind::UpstreamUnavailable,
            format!(
                "codex live upstream call failed with status {}",
                response.status()
            ),
        )
        .with_upstream(response.status(), Some(response.body().clone())),
        CodexClientError::Upstream { status, body, .. } => LiveGatewayError::new(
            LiveGatewayErrorKind::UpstreamUnavailable,
            format!(
                "codex live upstream call failed with status {}",
                status.as_u16()
            ),
        )
        .with_upstream(status.as_u16(), Some(Bytes::from(body))),
        other => local_live_error(other, "The voice call request could not be completed."),
    }
}

fn local_live_error(error: CodexClientError, message: &'static str) -> LiveGatewayError {
    // 本地传输异常可能包含 URL 或代理上下文；客户端提示与现有安全诊断各自保留
    if let Some(diagnostic) = super::failure::client_diagnostic(&error, false) {
        tracing::warn!(
            stage = diagnostic.stage(),
            code = diagnostic.code(),
            detail = diagnostic.as_str(),
            "Codex Live request failed"
        );
    }
    LiveGatewayError::new(LiveGatewayErrorKind::UpstreamUnavailable, message)
}

impl LiveGateway for CodexLiveGateway {
    fn open_sideband<'a>(
        &'a self,
        request: LiveSidebandRequest<'a>,
    ) -> BoxFuture<'a, Result<LiveRelay, LiveGatewayError>> {
        Box::pin(async move {
            let (account_id, _upstream_model, profile) = self
                .registry
                .claim(
                    request.call_id,
                    request.client_api_key_id,
                    request.account_scope,
                )
                .map_err(|claim_error| {
                    LiveGatewayError::new(claim_error.kind(), claim_error.message())
                })?;
            // 认领与 guard 构造之间没有 await 点，取消不会留下孤儿认领。
            let claim = LiveCallClaim::new(Arc::clone(&self.registry), request.call_id.to_owned());
            let (account, authorization, installation_id, fedramp) =
                self.load_pinned_credential(&account_id).await?;
            let installation_id = profile.effective_installation_id(
                request.client_api_key_id,
                &account_id,
                &installation_id,
            );
            if !account.enabled() {
                return Err(LiveGatewayError::new(
                    LiveGatewayErrorKind::OwnerMismatch,
                    "The account for this voice call is disabled.",
                ));
            }
            let endpoint = Self::sideband_endpoint(request.style, request.call_id);
            let client = self
                .client
                .clone()
                .with_request_profile(CodexWireProfileState::new(profile))
                .with_fedramp_routing(fedramp)
                .for_account(&account)
                .map_err(map_live_http_error)?;
            let context = CodexRequestContext::auxiliary(
                authorization.expose_secret(),
                account.upstream_account_id(),
                request.call_id,
                Some(&installation_id),
            );
            let mut headers = client
                .live_request_headers(context, &request.protocol_headers, None)
                .map_err(map_live_http_error)?;
            if !request.subprotocols.is_empty() {
                headers.insert(
                    "sec-websocket-protocol",
                    reqwest::header::HeaderValue::from_str(&request.subprotocols.join(", "))
                        .map_err(|_| {
                            LiveGatewayError::new(
                                LiveGatewayErrorKind::UpstreamUnavailable,
                                "invalid live subprotocol",
                            )
                        })?,
                );
            }
            let connection = client
                .live_sideband_connection(endpoint, headers)
                .map_err(map_live_http_error)?;
            match connect_live_sideband(connection).await {
                Ok(sideband) => {
                    let mut relay = into_live_relay(sideband.stream, sideband.subprotocol);
                    // guard 随中继存活：传输中断只释放占用，绑定保留到会话 TTL，
                    // 官方 FramelessBidi 客户端会重连同一 call。
                    relay.with_guard(Box::new(claim));
                    Ok(relay)
                }
                Err(error) => {
                    if sideband_call_gone(&error) {
                        // 上游报告通话不存在（404/410，对应官方会话结束判定），
                        // 立即删除绑定，避免死条目占满 TTL。
                        self.registry.complete(request.call_id);
                    }
                    Err(map_sideband_dial_error(error))
                }
            }
        })
    }

    fn hangup<'a>(
        &'a self,
        request: LiveHangupRequest<'a>,
    ) -> BoxFuture<'a, Result<LiveCallOutcome, LiveGatewayError>> {
        Box::pin(async move {
            let (account_id, profile) = self
                .registry
                .peek_owner(request.call_id, request.client_api_key_id)
                .map_err(|claim_error| {
                    LiveGatewayError::new(claim_error.kind(), claim_error.message())
                })?;
            let (account, authorization, installation_id, fedramp) =
                self.load_pinned_credential(&account_id).await?;
            let installation_id = profile.effective_installation_id(
                request.client_api_key_id,
                &account_id,
                &installation_id,
            );
            // hangup 与引导同源：必须走钉住账号的出口代理与连接池，
            // 不能使用共享 client 直连发出。
            let client = self
                .client
                .clone()
                .with_request_profile(CodexWireProfileState::new(profile))
                .with_fedramp_routing(fedramp)
                .for_account(&account)
                .map_err(|_| {
                    LiveGatewayError::new(
                        LiveGatewayErrorKind::CredentialUnavailable,
                        "The account connection for this voice call is unavailable.",
                    )
                })?;
            let request_id = Uuid::new_v4().to_string();
            let mut context = CodexRequestContext::auxiliary(
                authorization.expose_secret(),
                account.upstream_account_id(),
                &request_id,
                Some(&installation_id),
            );
            context.account_selection = CodexAccountSelectionTelemetry::NONE;
            let url = format!(
                "{OPENAI_API_HTTP_BASE}/realtime/calls/{}/hangup",
                request.call_id
            );
            let outcome = client
                .post_live_hangup(
                    url,
                    request.content_type.as_deref(),
                    &request.protocol_headers,
                    request.body.clone(),
                    context,
                )
                .await;
            match outcome {
                Ok(response) => {
                    if (200..300).contains(&response.status) {
                        self.registry.complete(request.call_id);
                    }
                    Ok(LiveCallOutcome {
                        status: response.status,
                        headers: response
                            .forwarded_headers
                            .into_iter()
                            .map(|(name, value)| ProviderResponseHeader::new(name, value))
                            .collect(),
                        body: response.body,
                    })
                }
                Err(error) => Err(map_live_http_error(error)),
            }
        })
    }
}

/// 上游拨号失败是否等价于通话已结束；与官方 `webrtc_sideband_session_ended`
/// 一致，只把 404/410 视为会话结束信号。
fn sideband_call_gone(error: &CodexWebSocketExchangeError) -> bool {
    matches!(
        error,
        CodexWebSocketExchangeError::Upstream(upstream)
            if matches!(upstream.status_code, 404 | 410)
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use gateway_core::account::ProviderAccountId;
    use gateway_core::routing::{ClientRoutingScope, RuntimeAccount, RuntimeAccountDirectory};

    use super::*;

    const CALL: &str = "call_registry_test";

    fn fixture() -> (
        Arc<CodexLiveRegistry>,
        ClientApiKeyId,
        FrozenAccountScope,
        CodexWireProfile,
    ) {
        let registry = Arc::new(CodexLiveRegistry::default());
        let account = ProviderAccountId::new("acct_live_registry").unwrap();
        let key = ClientApiKeyId::new("key_live_registry").unwrap();
        let profile = CodexWireProfile::parse_user_agent(
            "Codex Desktop/0.153.4 (Mac OS 15.7.1; arm64) unknown (Codex Desktop; 26.901.51231)",
        )
        .unwrap();
        let scope = FrozenAccountScope::new(
            Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
                account.clone(),
                RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
            )]))),
            ClientRoutingScope::all_accounts(),
        );
        registry.register(
            CALL,
            account,
            UpstreamModelId::new("gpt-live-1-codex").unwrap(),
            key.clone(),
            profile.clone(),
        );
        (registry, key, scope, profile)
    }

    #[test]
    fn live_claim_drop_releases_occupancy_and_retains_frozen_profile() {
        let (registry, key, scope, frozen) = fixture();
        let (_, _, profile) = registry.claim(CALL, &key, &scope).unwrap();
        let guard = LiveCallClaim::new(Arc::clone(&registry), CALL.to_owned());
        assert_eq!(profile, frozen);
        assert_eq!(
            registry.claim(CALL, &key, &scope).err(),
            Some(LiveClaimError::Busy)
        );
        registry
            .entries
            .lock()
            .unwrap()
            .get_mut(CALL)
            .unwrap()
            .expires_at = Instant::now() - Duration::from_secs(1);
        assert!(
            registry.peek_owner(CALL, &key).is_ok(),
            "active claim suspends expiry and permits hangup"
        );
        drop(guard);
        let (_, _, reconnected) = registry.claim(CALL, &key, &scope).unwrap();
        let _guard = LiveCallClaim::new(Arc::clone(&registry), CALL.to_owned());
        assert_eq!(reconnected, frozen);
    }

    #[test]
    fn live_hangup_completion_while_claimed_is_not_undone_by_guard_drop() {
        let (registry, key, scope, _) = fixture();
        registry.claim(CALL, &key, &scope).unwrap();
        let guard = LiveCallClaim::new(Arc::clone(&registry), CALL.to_owned());
        assert!(registry.peek_owner(CALL, &key).is_ok());
        registry.complete(CALL);
        drop(guard);
        assert_eq!(
            registry.claim(CALL, &key, &scope).err(),
            Some(LiveClaimError::Missing)
        );
    }

    #[test]
    fn live_registry_rejects_other_client_key_without_claiming() {
        let (registry, key, scope, _) = fixture();
        let other = ClientApiKeyId::new("key_other_live_client").unwrap();
        assert_eq!(
            registry.claim(CALL, &other, &scope).err(),
            Some(LiveClaimError::OwnerMismatch)
        );
        assert_eq!(
            registry.peek_owner(CALL, &other).err(),
            Some(LiveClaimError::OwnerMismatch)
        );
        assert!(registry.claim(CALL, &key, &scope).is_ok());
        let _guard = LiveCallClaim::new(Arc::clone(&registry), CALL.to_owned());
    }
}
