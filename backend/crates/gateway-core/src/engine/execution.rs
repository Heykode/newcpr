//! 数据面执行用例：认证、准入、路由、continuation、circuit 与会话生命周期。

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures::{FutureExt, future::BoxFuture, pin_mut, select_biased};
use futures_timer::Delay;
use uuid::Uuid;

use crate::engine::admission::{
    ClientAdmissionDecision, ClientAdmissionPort, ClientAdmissionRejection, ClientAdmissionRequest,
    KeyLimit,
};
use crate::engine::budget::{ClientBudgetCharge, ClientBudgetPort};
use crate::engine::continuation::{
    ContinuationBinding, NativeContinuationPin, NativeContinuationPort,
    NativeContinuationStoreErrorKind, PreviousResponseId,
};
use crate::engine::coordinator::ResponseExecutionSession;
use crate::engine::execution_drain::{ExecutionDrain, ExecutionGuard};
use crate::engine::probe::{
    AccountProbe, AccountProbeError, AccountProbeErrorSource, AccountProbeRequest,
    AccountProbeResult, AccountProbeUpstreamResponse,
};
use crate::engine::provider::{ProviderRegistry, ProviderRequestObservation};
pub use crate::engine::response_commit::ResponseCommit;
use crate::engine::{
    AttemptCoordinator, AttemptRecord, CoordinatedEvent, EngineError, ExecutionStore,
    GatewayEngine, IntermediateFailure, KeyLimitRejection, ModelRequestFinalization,
    ModelRequestId, NewModelRequest, ProbeFailure, ProviderAccountId, ProviderAttemptOutcome,
    RecoveryReport, UpstreamSendState,
};
use crate::error::{GatewayError, GatewayErrorKind, ProviderErrorKind, StoreError};
use crate::event::{GatewayEvent, ProviderEvent, ProviderResponseHeader};
use crate::identity::ProviderKind;
use crate::lifecycle::{CancellationToken, Deadline, LeaseGuard, REQUEST_LEASE_TTL};
use crate::operation::{Operation, ProviderSessionState};
use crate::policy::{ClientApiKeyId, ClientPolicy};
use crate::routing::{
    ConfigRevision, ProviderCatalogUnavailable, PublicModelDescriptor, PublicModelId,
    RoutingContext, RuntimeSnapshot, UpstreamModelId,
};
use crate::runtime::RuntimeSnapshotHandle;

const DIAGNOSTIC_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const COORDINATION_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientTransport {
    HttpJson,
    HttpSse,
    WebSocket,
    InternalProbe,
}

impl ClientTransport {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HttpJson => "http_json",
            Self::HttpSse => "http_sse",
            Self::WebSocket => "websocket",
            Self::InternalProbe => "internal",
        }
    }
}

/// API 解码后交给 Core 的稳定请求元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRequestMetadata {
    pub protocol: String,
    pub endpoint: String,
    pub transport: ClientTransport,
    pub stream: bool,
    pub client_ip: Option<IpAddr>,
    pub user_agent: Option<String>,
    pub previous_response_id: Option<PreviousResponseId>,
}

type ProviderAccess =
    dyn Fn(&RuntimeSnapshot) -> Option<(ProviderKind, GatewayError)> + Send + Sync;

#[derive(Clone)]
pub struct AuthenticatedClient {
    snapshot: Arc<RuntimeSnapshot>,
    policy: ClientPolicy,
    provider_denial: Option<Arc<super::ProviderDenial>>,
    provider_access: Option<Arc<ProviderAccess>>,
}

impl AuthenticatedClient {
    /// 目录和执行使用各自冻结的快照，长连接不沿用握手时的准入结果。
    #[must_use]
    pub fn with_provider_access(
        mut self,
        check: impl Fn(&RuntimeSnapshot) -> Option<(ProviderKind, GatewayError)> + Send + Sync + 'static,
    ) -> Self {
        self.set_provider_access(Arc::new(check));
        self
    }

    fn set_provider_access(&mut self, check: Arc<ProviderAccess>) {
        self.provider_denial = check(&self.snapshot)
            .map(|(provider, error)| Arc::new(super::ProviderDenial { provider, error }));
        self.provider_access = Some(check);
    }

    #[must_use]
    pub fn sole_provider_rejection(&self) -> Option<&GatewayError> {
        self.provider_denial()
            .filter(|_| self.policy.account_scope().provider_kinds().len() == 1)
            .map(|denial| &denial.error)
    }

    pub(super) fn provider_denial(&self) -> Option<&super::ProviderDenial> {
        let providers = self.policy.account_scope().provider_kinds();
        self.provider_denial
            .as_deref()
            .filter(|rule| providers.contains(&rule.provider))
    }

    /// 查询目录前先收窄来源，避免请求受限平台的原生目录或遮蔽其他平台的同名模型
    #[must_use]
    pub fn catalog_scope(&self) -> Arc<crate::routing::FrozenAccountScope> {
        let scope = self.policy.account_scope();
        match self.provider_denial() {
            Some(denial) => Arc::new(scope.excluding_provider(&denial.provider)),
            None => Arc::clone(scope),
        }
    }

    #[must_use]
    pub const fn snapshot(&self) -> &Arc<RuntimeSnapshot> {
        &self.snapshot
    }

    #[must_use]
    pub const fn policy(&self) -> &ClientPolicy {
        &self.policy
    }
}

impl fmt::Debug for AuthenticatedClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthenticatedClient")
            .field("key_id", &self.policy.key_id())
            .field("revision", &self.snapshot.revision())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClientAuthenticationError {
    #[error("Client API key is invalid.")]
    InvalidKey,
    #[error("Gateway configuration is unavailable.")]
    SnapshotUnavailable,
}

pub struct StartExecution {
    pub client: AuthenticatedClient,
    pub public_model: PublicModelId,
    pub operation: Operation,
    pub metadata: ExecutionRequestMetadata,
}

/// 启动一个由协议 adapter 明确绑定到 Provider 自有端点的请求。
pub struct StartProviderExecution {
    pub client: AuthenticatedClient,
    pub provider: ProviderKind,
    pub upstream_model: Option<UpstreamModelId>,
    pub operation: Operation,
    pub metadata: ExecutionRequestMetadata,
}

enum ExecutionTarget {
    Model(PublicModelId),
    ProviderEndpoint {
        provider: ProviderKind,
        upstream_model: Option<UpstreamModelId>,
    },
}

impl ExecutionTarget {
    fn into_public_model(self) -> Option<PublicModelId> {
        match self {
            Self::Model(model) => Some(model),
            Self::ProviderEndpoint { .. } => None,
        }
    }
}

struct PendingStartExecution {
    client: AuthenticatedClient,
    target: ExecutionTarget,
    operation: Operation,
    metadata: ExecutionRequestMetadata,
}

impl PendingStartExecution {
    fn into_observation(
        self,
        request_id: &ModelRequestId,
        started_at: SystemTime,
        deadline_at: Deadline,
        config_revision: ConfigRevision,
        admission_decision_ms: u64,
        provider_observation: ProviderRequestObservation,
    ) -> (NewModelRequest, Operation, AuthenticatedClient) {
        let Self {
            client,
            target,
            operation,
            metadata,
        } = self;
        let observation = match &operation {
            Operation::Generate(request) => {
                let payload = request.protocol_payload();
                gateway_protocol::request::request_observation(
                    payload.protocol(),
                    payload.body(),
                    payload.context(),
                    provider_observation
                        .previous_reasoning_effort_override
                        .as_deref(),
                )
            }
            _ => Default::default(),
        };
        let new_request = NewModelRequest {
            id: request_id.clone(),
            client_api_key_id: Some(client.policy.key_id().clone()),
            client_api_key_ref: client.policy.key_id().clone(),
            config_revision,
            routing: client.policy.account_scope().routing_snapshot(),
            protocol: metadata.protocol,
            operation: operation.kind(),
            endpoint: metadata.endpoint,
            client_transport: metadata.transport.as_str().to_owned(),
            requested_model: target
                .into_public_model()
                .or(provider_observation.requested_model),
            client_ip: metadata.client_ip,
            user_agent: metadata.user_agent,
            reasoning_effort: observation.reasoning_effort,
            reasoning_preset: observation.reasoning_preset,
            request_kind: observation.request_kind,
            subagent_kind: observation.subagent_kind,
            compact: observation.compact,
            continuation: provider_observation.continuation,
            image_generation_requested: operation.image_generation_requested(),
            admission_decision_ms: Some(admission_decision_ms),
            started_at,
            deadline_at,
        };
        (new_request, operation, client)
    }
}

pub struct StartedExecution {
    pub request_id: ModelRequestId,
    pub created_at: SystemTime,
    pub stream: bool,
    pub session: Box<dyn ExecutionSession>,
}

pub trait ExecutionSession: Send {
    fn response_commit(&self) -> ResponseCommit {
        ResponseCommit::default()
    }
    fn response_control(&self) -> Option<super::response_control::ResponseControl> {
        None
    }
    fn trace(&self) -> crate::diagnostics::TraceContext {
        crate::diagnostics::TraceContext::default()
    }
    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<CoordinatedEvent>, EngineError>>;
    fn collect_uncommitted(&mut self) -> BoxFuture<'_, Result<Vec<ProviderEvent>, EngineError>>;
    fn response_headers(&self) -> &[ProviderResponseHeader];
    fn response_status_code(&self) -> Option<u16> {
        None
    }
    fn defer_downstream_commit(&mut self) -> Result<(), EngineError> {
        Err(EngineError::InvalidDeliveryState)
    }
    fn commit_downstream(
        &mut self,
        client_status_code: Option<u16>,
    ) -> BoxFuture<'_, Result<(), EngineError>>;
    fn record_client_status(
        &mut self,
        client_status_code: u16,
    ) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Stop local delivery without attributing its failure to client cancellation.
    fn fail_delivery(&mut self, _error: GatewayError) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Err(EngineError::InvalidDeliveryState) })
    }
    /// 执行已终结且结算、准入释放均已返回，协议层才可以放弃清理责任。
    /// 结算失败仍由 Store 保留费用重试，释放失败仍按租约 TTL 收敛。
    fn is_finalized(&self) -> bool;
    fn cancel(&self);
    /// 将会话交给宿主持续驱动清理；取消请求事件的等待不会丢弃已开始的结算。
    fn detach_finalize(self: Box<Self>) -> BoxFuture<'static, ()>;
}

pub trait ExecutionService: Send + Sync {
    fn start_ingress_capture(
        &self,
        _request_id: &str,
        _plaintext_key: Option<&str>,
    ) -> Option<Arc<dyn crate::diagnostics::request_capture::RequestCaptureObserver>> {
        None
    }
    fn authenticate(
        &self,
        plaintext: &str,
    ) -> Result<AuthenticatedClient, ClientAuthenticationError>;
    fn public_models(&self, client: &AuthenticatedClient) -> Vec<PublicModelId>;
    fn client_model_catalog<'a>(
        &'a self,
        _client: &'a AuthenticatedClient,
        _protocol: &'a str,
        _client_version: &'a str,
    ) -> BoxFuture<'a, Result<Vec<PublicModelDescriptor>, ProviderCatalogUnavailable>> {
        Box::pin(async { Err(ProviderCatalogUnavailable) })
    }
    fn contains_public_model(&self, client: &AuthenticatedClient, model: &PublicModelId) -> bool;
    fn start(
        &self,
        request: StartExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>>;
    fn start_provider_endpoint(
        &self,
        request: StartProviderExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>>;

    /// 返回 Provider 注册表中首个声明 Live sideband 能力的网关。
    /// `None` 表示当前组合不含语音 sideband；协议 adapter 据此回退到稳定 501。
    fn live_gateway(&self) -> Option<Arc<dyn crate::live::LiveGateway>> {
        None
    }
}

/// 成功认证后的 API Key 使用事实接收器。
///
/// 认证仍是同步快照读取；实现必须自行异步、去重地持久化，不得阻塞客户端请求。
pub trait ClientApiKeyUsageSink: Send + Sync {
    fn record_used(&self, key_id: &ClientApiKeyId);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCircuitDecision {
    Allow,
    BlockedUntil(SystemTime),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("provider circuit store is unavailable")]
pub struct ProviderCircuitError;

/// Provider circuit 的可重建协调策略；由 Core 拥有并交给 Store adapter 执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCircuitPolicy {
    pub failure_threshold: NonZeroU32,
    pub open_duration: Duration,
}

impl Default for ProviderCircuitPolicy {
    fn default() -> Self {
        Self {
            failure_threshold: NonZeroU32::new(3).unwrap_or(NonZeroU32::MIN),
            open_duration: Duration::from_secs(30),
        }
    }
}

pub trait ProviderCircuitPort: Send + Sync {
    fn decision<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>>;
    fn observe_failure<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>>;
    fn observe_success<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>>;
}

pub struct DefaultExecutionService {
    drain: Arc<ExecutionDrain>,
    account_error_protection: Option<Arc<dyn crate::provider_ports::ProviderCooldownPort>>,
    session_protection: Option<Arc<dyn super::session_protection::SessionProtectionStore>>,
    client_retry: Option<Arc<dyn super::client_retry::ClientRetryStore>>,
    captures: Option<Arc<dyn crate::diagnostics::request_capture::RequestCaptureFactory>>,
    snapshots: RuntimeSnapshotHandle,
    coordinator: Arc<AttemptCoordinator<dyn ExecutionStore>>,
    probe_coordinator: Arc<AttemptCoordinator<dyn ExecutionStore>>,
    /// probe 自身走 transient store，探测失败仍写入持久 store 的 ops_events。
    observations: Arc<dyn ExecutionStore>,
    providers: ProviderRegistry,
    admissions: Arc<dyn ClientAdmissionPort>,
    admission_waiting: super::key_wait::KeyWaitQueue,
    circuits: Arc<dyn ProviderCircuitPort>,
    continuation: Arc<dyn NativeContinuationPort>,
    client_api_key_usage: Arc<dyn ClientApiKeyUsageSink>,
    budget: Option<Arc<dyn ClientBudgetPort>>,
}

impl DefaultExecutionService {
    /// 拒绝新执行并取消在途请求，写队列由 Host 在会话释放后关闭。
    pub async fn shutdown_executions(&self) {
        self.drain.shutdown().await;
    }

    #[must_use]
    pub fn with_account_error_protection(
        mut self,
        store: Arc<dyn crate::provider_ports::ProviderCooldownPort>,
    ) -> Self {
        self.account_error_protection = Some(store);
        self.rebuild_coordinator();
        self
    }

    #[must_use]
    pub fn with_session_protection(
        mut self,
        store: Arc<dyn super::session_protection::SessionProtectionStore>,
    ) -> Self {
        self.session_protection = Some(store);
        self
    }

    #[must_use]
    pub fn with_client_retry(
        mut self,
        store: Arc<dyn super::client_retry::ClientRetryStore>,
    ) -> Self {
        self.client_retry = Some(store);
        self.rebuild_coordinator();
        self
    }

    fn rebuild_coordinator(&mut self) {
        let mut engine = GatewayEngine::new(self.observations.clone(), self.providers.clone());
        if let Some(captures) = &self.captures {
            engine = engine.with_captures(captures.clone());
        }
        if let Some(store) = &self.client_retry {
            engine = engine.with_client_retry(store.clone());
        }
        if let Some(store) = &self.account_error_protection {
            engine = engine.with_account_error_protection(Arc::clone(store));
        }
        self.coordinator = Arc::new(AttemptCoordinator::new(engine));
    }
    #[must_use]
    pub fn new(
        snapshots: RuntimeSnapshotHandle,
        execution: Arc<dyn ExecutionStore>,
        providers: ProviderRegistry,
        admissions: Arc<dyn ClientAdmissionPort>,
        circuits: Arc<dyn ProviderCircuitPort>,
        continuation: Arc<dyn NativeContinuationPort>,
        client_api_key_usage: Arc<dyn ClientApiKeyUsageSink>,
    ) -> Self {
        let observations = Arc::clone(&execution);
        let engine = GatewayEngine::<dyn ExecutionStore>::new(execution, providers.clone());
        let transient: Arc<dyn ExecutionStore> = Arc::new(TransientExecutionStore);
        let probe_engine = GatewayEngine::<dyn ExecutionStore>::new(transient, providers.clone());
        Self {
            drain: Arc::default(),
            snapshots,
            coordinator: Arc::new(AttemptCoordinator::new(engine)),
            probe_coordinator: Arc::new(AttemptCoordinator::new(probe_engine)),
            observations,
            providers,
            admission_waiting: super::key_wait::KeyWaitQueue(admissions.admission_wait_queue()),
            admissions,
            circuits,
            continuation,
            client_api_key_usage,
            budget: None,
            session_protection: None,
            client_retry: None,
            account_error_protection: None,
            captures: None,
        }
    }

    #[must_use]
    pub fn with_budget(mut self, budget: Arc<dyn ClientBudgetPort>) -> Self {
        self.budget = Some(budget);
        self
    }

    #[must_use]
    pub fn with_captures(
        mut self,
        captures: Arc<dyn crate::diagnostics::request_capture::RequestCaptureFactory>,
    ) -> Self {
        self.captures = Some(captures);
        self.rebuild_coordinator();
        self
    }

    async fn start_inner(&self, request: StartExecution) -> Result<StartedExecution, GatewayError> {
        let StartExecution {
            client,
            public_model,
            operation,
            metadata,
        } = request;
        self.start_inner_with_target(PendingStartExecution {
            client,
            target: ExecutionTarget::Model(public_model),
            operation,
            metadata,
        })
        .await
    }

    async fn start_provider_endpoint_inner(
        &self,
        request: StartProviderExecution,
    ) -> Result<StartedExecution, GatewayError> {
        let StartProviderExecution {
            client,
            provider,
            upstream_model,
            operation,
            metadata,
        } = request;
        self.start_inner_with_target(PendingStartExecution {
            client,
            target: ExecutionTarget::ProviderEndpoint {
                provider,
                upstream_model,
            },
            operation,
            metadata,
        })
        .await
    }

    async fn start_inner_with_target(
        &self,
        mut request: PendingStartExecution,
    ) -> Result<StartedExecution, GatewayError> {
        // 长连接每次执行都重新鉴权并冻结当前策略，确保限额和授权变更对新请求生效。
        let provider_access = request.client.provider_access.take();
        request.client = self
            .authenticate(request.client.policy.plaintext_key().expose_for_auth())
            .map_err(|error| match error {
                ClientAuthenticationError::InvalidKey => {
                    GatewayError::new(GatewayErrorKind::Unauthorized, "Client API key is invalid.")
                }
                ClientAuthenticationError::SnapshotUnavailable => {
                    GatewayError::runtime_configuration_unavailable()
                }
            })?;
        if let Some(check) = provider_access {
            request.client.set_provider_access(check);
        }
        let started_at = SystemTime::now();
        let guard = self
            .drain
            .register(new_request_id()?)
            .ok_or_else(|| gateway_error_from_engine(&EngineError::Cancelled))?;
        let request_id = &guard.request_id;
        let mut account_scope = Arc::clone(request.client.policy.account_scope());
        if account_scope.needs_generation_filter() {
            let mut require = |feature| -> Result<(), crate::error::DeniedGroupFeature> {
                if !account_scope.common_permissions().allows(feature) {
                    account_scope = Arc::new(account_scope.for_feature(feature)?);
                }
                Ok(())
            };
            if request.operation.image_generation_requested() {
                require(crate::account::GroupFeature::ImageGeneration)?;
            }
            if let Operation::Generate(generate) = &request.operation
                && generate.protocol_payload().protocol()
                    == gateway_protocol::openai::OPENAI_PROTOCOL
                && gateway_protocol::openai::codex::collaboration_subagent_requested(
                    generate.protocol_payload().body(),
                    generate.protocol_payload().context(),
                    |_| None,
                )
            {
                require(crate::account::GroupFeature::CollaborativeSubagents)?;
            }
        }
        let session_protection = if let Some(store) = &self.session_protection {
            super::session_protection::SessionGuard::admit(
                store,
                &request.client.snapshot,
                request.client.policy.key_id(),
                &request.operation,
            )
            .await?
        } else {
            None
        };
        let routing_context = self.route_context(account_scope.provider_kinds()).await?;
        let continuation = match request.metadata.previous_response_id.as_ref() {
            Some(previous) => {
                let resolve = self
                    .continuation
                    .resolve(request.client.policy.key_id(), previous)
                    .fuse();
                let timeout = Delay::new(COORDINATION_TIMEOUT).fuse();
                pin_mut!(resolve, timeout);
                let pin = select_biased! {
                    result = resolve => match result {
                        Ok(pin) => pin,
                        Err(error)
                            if error.kind() == NativeContinuationStoreErrorKind::Unavailable =>
                        {
                            tracing::debug!(
                                request_id = request_id.as_str(),
                                %error,
                                "Continuation affinity 查询失败，退化为外部续接"
                            );
                            None
                        }
                        Err(error)
                            if error.kind()
                                == NativeContinuationStoreErrorKind::OwnershipMismatch =>
                        {
                            return Err(GatewayError::new(
                                GatewayErrorKind::PolicyDenied,
                                "Continuation does not belong to this client API key.",
                            ));
                        }
                        Err(error) => {
                            tracing::warn!(
                                request_id = request_id.as_str(),
                                %error,
                                "Continuation affinity 记录无效，已拒绝续接"
                            );
                            return Err(GatewayError::new(
                                GatewayErrorKind::Internal,
                                "Continuation state is invalid.",
                            ));
                        }
                    },
                    _ = timeout => None,
                };
                Some(match pin {
                    Some(pin) if !pin.matches_client(request.client.policy.key_id()) => {
                        return Err(GatewayError::new(
                            GatewayErrorKind::PolicyDenied,
                            "Continuation does not belong to this client API key.",
                        ));
                    }
                    Some(pin) if !account_scope.allows(pin.account()) => {
                        return Err(GatewayError::new(
                            GatewayErrorKind::PolicyDenied,
                            "Continuation account is outside the client account scope.",
                        ));
                    }
                    Some(pin) => ContinuationBinding::Pinned(pin),
                    None => ContinuationBinding::External(previous.clone()),
                })
            }
            None => None,
        };
        let plan = match &request.target {
            ExecutionTarget::ProviderEndpoint {
                provider,
                upstream_model,
            } => request.client.snapshot.plan_provider_endpoint(
                provider,
                upstream_model.as_ref(),
                &request.operation,
                account_scope,
                &routing_context,
            ),
            ExecutionTarget::Model(public_model) => {
                let pin = continuation.as_ref().and_then(ContinuationBinding::pinned);
                let direct = account_scope.provider_kinds().iter().find_map(|kind| {
                    if routing_context.blocked_providers.contains(kind) {
                        return None;
                    }
                    let provider = self.providers.get(kind)?;
                    let previous = pin
                        .filter(|pin| pin.provider() == kind)
                        .and_then(NativeContinuationPin::session_state);
                    provider
                        .direct_account_model(
                            public_model,
                            &request.operation,
                            previous,
                            &request.client.snapshot,
                        )
                        .map(|model| (kind.clone(), provider, model))
                });
                if let Some((kind, provider, model)) = direct {
                    let plan = request
                        .client
                        .snapshot
                        .plan_with_direct_account_model(
                            public_model,
                            &request.operation,
                            Arc::clone(&account_scope),
                            &routing_context,
                            &kind,
                            &model,
                            pin.map(NativeContinuationPin::account),
                        )
                        .map_err(map_routing_error)?;
                    if pin.is_none()
                        && let Some(candidate) = plan.candidates().first()
                        && candidate.requires_direct_authentication()
                        && !provider
                            .allows_direct_model_scope(
                                &request.operation,
                                request.client.policy.key_id(),
                                candidate.account_scope(),
                                plan.account_selection_policy(),
                            )
                            .await
                            .map_err(|error| GatewayError::from_provider(&error))?
                    {
                        request.client.snapshot.plan(
                            public_model,
                            &request.operation,
                            account_scope,
                            &routing_context,
                        )
                    } else {
                        Ok(plan)
                    }
                } else {
                    request.client.snapshot.plan(
                        public_model,
                        &request.operation,
                        account_scope,
                        &routing_context,
                    )
                }
            }
        }
        .map_err(map_routing_error)?;
        if let Some(pin) = continuation.as_ref().and_then(ContinuationBinding::pinned) {
            if !plan.candidates().iter().any(|candidate| {
                candidate.provider() == pin.provider()
                    && candidate.account_scope().allows(pin.account())
            }) {
                return Err(GatewayError::new(
                    GatewayErrorKind::NoAvailableProvider,
                    "Continuation provider is not available.",
                ));
            }
            attach_continuation_session_state(&mut request.operation, pin);
        }
        self.start_without_continuation(
            request,
            guard,
            started_at,
            session_protection,
            plan,
            continuation,
        )
        .await
    }

    async fn start_without_continuation(
        &self,
        request: PendingStartExecution,
        guard: ExecutionGuard,
        started_at: SystemTime,
        session_protection: Option<super::session_protection::SessionGuard>,
        plan: crate::routing::RoutingPlan,
        continuation: Option<ContinuationBinding>,
    ) -> Result<StartedExecution, GatewayError> {
        let client = &request.client;
        let deadline_at = Deadline::default();
        let admission_started_at = Instant::now();
        let request_id = guard.request_id.clone();
        let cancellation = guard.cancellation.clone();
        let wait_budget = Arc::new(super::AccountWaitBudget::new(
            deadline_at,
            plan.request_tuning(),
        ));
        let decision = cancellation
            .run_until_cancelled(self.acquire_client_admission(
                client,
                &request_id,
                deadline_at,
                plan.request_tuning(),
                cancellation.clone(),
            ))
            .await
            .ok_or_else(|| {
                GatewayError::new(
                    GatewayErrorKind::Cancelled,
                    "Request admission was cancelled.",
                )
            })?;
        let admission_decision_ms = duration_ms(admission_started_at.elapsed());
        let (admission, checked_revision) = match decision {
            Ok(grant) => grant,
            Err(error) => {
                // 只有此处的队列错误属于 Key。内部探测不产生客户端 429。
                let Some(limit) = KeyLimit::from_admission_error(error.kind()) else {
                    return Err(error);
                };
                if !matches!(
                    request.metadata.transport,
                    ClientTransport::HttpJson
                        | ClientTransport::HttpSse
                        | ClientTransport::WebSocket
                ) {
                    return Err(error);
                }
                let completed_at = SystemTime::now();
                let (snapshot, _, client) = request.into_observation(
                    &request_id,
                    started_at,
                    deadline_at,
                    plan.config_revision(),
                    admission_decision_ms,
                    Default::default(),
                );
                self.observe_key_limit(KeyLimitRejection {
                    request: snapshot,
                    name_snapshot: client.policy.name_snapshot().map(str::to_owned),
                    limit,
                    completed_at,
                })
                .await;
                return Err(error.with_observed_request(request_id));
            }
        };
        if let Some(budget) = &self.budget {
            let decision = cancellation
                .run_until_cancelled(budget.admit(client.policy.key_id().clone()))
                .await
                .unwrap_or_else(|| Err(gateway_error_from_engine(&EngineError::Cancelled)));
            if let Err(error) = decision {
                admission.release().await;
                return Err(error);
            }
        }
        if let Err(error) = self.check_admission_policy(client, checked_revision) {
            admission.release().await;
            return Err(error);
        }
        let observation_provider = match &request.target {
            ExecutionTarget::ProviderEndpoint { provider, .. } => Some(provider),
            ExecutionTarget::Model(_) => plan
                .candidates()
                .iter()
                .find(|candidate| {
                    request
                        .operation
                        .provider_session_state(candidate.provider().as_str())
                        .is_some()
                })
                .or_else(|| plan.candidates().first())
                .map(|candidate| candidate.provider()),
        };
        let provider_observation = observation_provider.map_or_else(Default::default, |provider| {
            self.providers
                .request_observation(provider, &request.operation, client.policy.key_id())
        });
        let stream = request.metadata.stream;
        let (new_request, operation, client) = request.into_observation(
            &request_id,
            started_at,
            deadline_at,
            plan.config_revision(),
            admission_decision_ms,
            provider_observation,
        );
        let core = match self
            .coordinator
            .start(
                new_request,
                operation,
                plan,
                None,
                continuation,
                cancellation,
            )
            .await
        {
            Ok(core) => core
                .with_account_wait_budget(wait_budget)
                .with_provider_denial(client.provider_denial.clone())
                .with_session_protection(session_protection),
            Err(error) => {
                if let Some(budget) = &self.budget {
                    settle_budget(
                        budget.as_ref(),
                        ClientBudgetCharge {
                            key_id: client.policy.key_id().clone(),
                            request_id: request_id.clone(),
                            amount_usd: crate::metering::Decimal::ZERO,
                            completed_at: SystemTime::now(),
                        },
                        self.observations.as_ref(),
                    )
                    .await;
                }
                admission.release().await;
                let gateway = gateway_error_from_engine(&error);
                return Err(
                    if matches!(error, EngineError::Cancelled | EngineError::Deadline) {
                        gateway.with_observed_request(request_id)
                    } else {
                        gateway
                    },
                );
            }
        };
        Ok(StartedExecution {
            request_id,
            created_at: started_at,
            stream,
            session: Box::new(DefaultExecutionSession::new(
                core,
                admission,
                guard,
                Arc::clone(&self.circuits),
                Arc::clone(&self.continuation),
                self.budget.clone(),
            )),
        })
    }

    async fn observe_key_limit(&self, rejection: KeyLimitRejection) {
        let request_id = rejection.request.id.clone();
        let write = self
            .observations
            .record_key_limit_rejection(rejection)
            .fuse();
        let timeout = Delay::new(COORDINATION_TIMEOUT).fuse();
        pin_mut!(write, timeout);
        select_biased! {
            result = write => {
                if let Err(error) = result {
                    tracing::warn!(request_id = request_id.as_str(), error_kind = ?error.kind(), "Key 限流观测写入失败");
                }
            },
            _ = timeout => tracing::warn!(request_id = request_id.as_str(), "Key 限流观测写入超时"),
        }
    }

    fn check_admission_policy(
        &self,
        client: &AuthenticatedClient,
        checked_revision: ConfigRevision,
    ) -> Result<ConfigRevision, GatewayError> {
        let snapshot = self
            .snapshots
            .acquire()
            .map_err(|_| GatewayError::runtime_configuration_unavailable())?;
        // 同一版只需核对一次授权目录；有效期仍按每次唤醒的时钟复核。
        if client.policy.authorize().is_err()
            || (snapshot.revision() != checked_revision
                && !snapshot.matches_client_policy(&client.policy))
        {
            return Err(GatewayError::runtime_configuration_unavailable());
        }
        Ok(snapshot.revision())
    }

    async fn acquire_client_admission(
        &self,
        client: &AuthenticatedClient,
        request_id: &ModelRequestId,
        deadline: Deadline,
        tuning: crate::routing::RequestTuning,
        cancellation: CancellationToken,
    ) -> Result<(AdmissionLease, ConfigRevision), GatewayError> {
        let key = client.policy.key_id();
        let limits = client.policy.limits();
        let mut checked_revision = client.snapshot.revision();
        let mut ticket: Option<super::key_wait::KeyWaitTicket> = None;
        let mut lease = AdmissionLease {
            renewal: None,
            armed: false,
            port: Arc::clone(&self.admissions),
            observations: Arc::clone(&self.observations),
            client_api_key_id: key.clone(),
            model_request_id: request_id.clone(),
        };
        loop {
            let sent_at = std::time::Instant::now();
            let remaining = deadline.bounded(REQUEST_LEASE_TTL);
            let acquire_deadline = ticket.as_ref().map_or(deadline, |t| {
                deadline.min(SystemTime::now() + t.remaining())
            });
            if acquire_deadline.is_elapsed() {
                return Err(if ticket.is_some() {
                    super::key_wait::timeout()
                } else {
                    GatewayError::new(GatewayErrorKind::Timeout, "Request deadline elapsed.")
                });
            }
            // Arm before sending, including cancellation while Redis's reply is in flight.
            lease.armed = true;
            let acquire = self
                .admissions
                .admit(ClientAdmissionRequest {
                    model_request_id: request_id.clone(),
                    client_api_key_id: key.clone(),
                    lease_ttl: remaining,
                    limits,
                    allow_concurrency_acquire: limits.max_concurrency == 0
                        || ticket.is_some()
                        || !self.admission_waiting.has_waiters(key),
                })
                .fuse();
            let timeout = acquire_deadline.wait().fuse();
            pin_mut!(acquire, timeout);
            let decision = select_biased! {
                result = acquire => result.map_err(|source| GatewayError::new(
                    GatewayErrorKind::NoAvailableProvider, "Request admission is temporarily unavailable.",
                ).with_source(source))?,
                _ = timeout => return Err(if ticket.is_some() { super::key_wait::timeout() } else {
                    GatewayError::new(GatewayErrorKind::Timeout, "Request deadline elapsed.")
                }),
            };
            match decision {
                ClientAdmissionDecision::Granted => {
                    lease.renewal = Some(self.admissions.maintain(
                        key,
                        request_id,
                        deadline,
                        Some(remaining.saturating_sub(sent_at.elapsed())),
                        cancellation.clone(),
                    ));
                    return Ok((lease, checked_revision));
                }
                ClientAdmissionDecision::Rejected(reason) => {
                    lease.armed = false;
                    match reason {
                        ClientAdmissionRejection::RateLimited => {
                            return Err(GatewayError::new(
                                GatewayErrorKind::KeyRateLimited,
                                KeyLimit::Rate.message(),
                            ));
                        }
                        ClientAdmissionRejection::ConcurrencyLimited
                            if tuning.max_waiting_per_key == 0 =>
                        {
                            return Err(GatewayError::new(
                                GatewayErrorKind::KeyConcurrencyLimited,
                                KeyLimit::Concurrency.message(),
                            ));
                        }
                        ClientAdmissionRejection::ConcurrencyLimited => {}
                    }
                    if ticket.is_none() {
                        if let Some(budget) = &self.budget {
                            budget.admit(key.clone()).await?;
                        }
                        let now = Instant::now();
                        let wait_deadline = now
                            + deadline.bounded(Duration::from_secs(
                                tuning.key_concurrency_wait_timeout_seconds,
                            ));
                        ticket = Some(self.admission_waiting.enqueue(
                            key,
                            tuning.max_waiting_per_key,
                            wait_deadline,
                        )?);
                    }
                    if let Some(ticket) = &ticket {
                        ticket.retry().await?;
                        checked_revision = self.check_admission_policy(client, checked_revision)?;
                    }
                }
            }
        }
    }

    async fn route_context(
        &self,
        provider_kinds: &BTreeSet<ProviderKind>,
    ) -> Result<RoutingContext, GatewayError> {
        let decisions = futures::future::join_all(
            provider_kinds
                .iter()
                .filter(|provider_kind| provider_uses_global_circuit(provider_kind))
                .map(|provider_kind| {
                    let circuits = Arc::clone(&self.circuits);
                    async move {
                        let decision = circuits.decision(provider_kind).fuse();
                        let timeout = Delay::new(COORDINATION_TIMEOUT).fuse();
                        pin_mut!(decision, timeout);
                        let decision = select_biased! {
                            result = decision => Some(result),
                            _ = timeout => None,
                        };
                        (provider_kind, decision)
                    }
                }),
        )
        .await;
        let mut blocked_providers = BTreeSet::new();
        for (provider_kind, decision) in decisions {
            match decision {
                Some(Ok(ProviderCircuitDecision::BlockedUntil(_))) => {
                    blocked_providers.insert(provider_kind.clone());
                }
                Some(Err(error)) => tracing::warn!(
                    provider = provider_kind.as_str(),
                    %error,
                    "Provider circuit 读取失败，按可重建协调状态 fail-open"
                ),
                None => tracing::warn!(
                    provider = provider_kind.as_str(),
                    "Provider circuit 读取超时，按可重建协调状态 fail-open"
                ),
                Some(Ok(ProviderCircuitDecision::Allow)) => {}
            }
        }
        Ok(RoutingContext {
            required_provider: None,
            blocked_providers,
        })
    }

    async fn quality_check_inner(
        &self,
        request: AccountProbeRequest,
        cancellation: CancellationToken,
        retest: bool,
        exact_upstream_model: bool,
    ) -> Result<AccountProbeResult, AccountProbeError> {
        let state_probe = matches!(&request.operation, Operation::Generate(generate) if generate.quality_probe().is_some());
        let timeout_duration = std::time::Duration::from_secs(if state_probe { 60 } else { 120 });
        let snapshot = self
            .snapshots
            .acquire()
            .map_err(|_| GatewayError::runtime_configuration_unavailable())?;
        let public_model = PublicModelId::new(request.upstream_model.as_str().to_owned())
            .map_err(|_| GatewayError::new(GatewayErrorKind::Unsupported, "invalid model"))?;
        let account_scope = Arc::new(
            snapshot
                .all_account_scope()
                .for_quality_check(request.target.account_id().clone()),
        );
        let routing_context = RoutingContext {
            required_provider: Some(request.provider_kind.clone()),
            ..RoutingContext::default()
        };
        let plan = if exact_upstream_model {
            snapshot.plan_provider_endpoint(
                &request.provider_kind,
                Some(&request.upstream_model),
                &request.operation,
                account_scope,
                &routing_context,
            )
        } else {
            snapshot.plan(
                &public_model,
                &request.operation,
                account_scope,
                &routing_context,
            )
        }
        .map_err(map_routing_error)?;
        let started_at = SystemTime::now();
        let deadline_at = started_at + timeout_duration;
        let actor = ClientApiKeyId::new("admin_quality_check")
            .map_err(|_| GatewayError::new(GatewayErrorKind::Internal, "invalid actor"))?;
        let new_request = NewModelRequest {
            id: new_request_id()?,
            client_api_key_id: None,
            client_api_key_ref: actor,
            config_revision: plan.config_revision(),
            routing: crate::routing::AccountRoutingSnapshot::all(),
            protocol: "admin_quality_check".to_owned(),
            operation: request.operation.kind(),
            endpoint: "/api/admin/quality-ops".to_owned(),
            client_transport: ClientTransport::InternalProbe.as_str().to_owned(),
            requested_model: Some(public_model),
            client_ip: None,
            user_agent: None,
            reasoning_effort: None,
            reasoning_preset: None,
            request_kind: Some("account_quality_check".to_owned()),
            subagent_kind: None,
            compact: false,
            continuation: Default::default(),
            image_generation_requested: false,
            admission_decision_ms: None,
            started_at,
            deadline_at: deadline_at.into(),
        };
        // The real coordinator owns isolated quality leases, observations and settlement.
        // A request-local token lets finalization cancel this attempt without
        // cancelling the whole quality round that owns `cancellation`.
        let attempt_cancellation = CancellationToken::new();
        let mut session = self
            .coordinator
            .start_quality(
                new_request,
                request.operation,
                plan,
                request.target.account_id().clone(),
                attempt_cancellation.clone(),
                retest,
            )
            .await
            .map_err(|error| account_probe_error_from_engine(&error))?;
        let result = {
            let collect = async {
                let mut text = Vec::new();
                let mut bytes = 0_usize;
                let mut complete = false;
                while let Some(event) = session.next_event().await? {
                    if let Some(error) = session.pending_provider_error() {
                        return Err(EngineError::Provider(error.clone()));
                    }
                    let commit = event.commit_requirement()
                        == super::CommitRequirement::CommitBeforeDelivery;
                    for event in event.into_provider_events() {
                        for fact in event.into_parts().0 {
                            match fact {
                                GatewayEvent::TextDelta(delta) => {
                                    bytes = bytes.saturating_add(delta.text.len());
                                    if bytes > 64_000 {
                                        return Err(EngineError::InvalidDeliveryState);
                                    }
                                    text.push(delta.text);
                                }
                                GatewayEvent::Completed(meta) => {
                                    complete = matches!(
                                        meta.finish_reason(),
                                        None | Some(crate::event::FinishReason::Stop)
                                    )
                                }
                                _ => {}
                            }
                        }
                    }
                    if commit {
                        session.commit_downstream(Some(200)).await?;
                    }
                }
                Ok((text, complete))
            }
            .fuse();
            let timeout = Delay::new(
                deadline_at
                    .duration_since(SystemTime::now())
                    .unwrap_or_default(),
            )
            .fuse();
            let cancelled = cancellation.cancelled().fuse();
            pin_mut!(collect, timeout, cancelled);
            futures::select! {
                result = collect => Ok(Some(result)),
                () = timeout => Ok(None),
                () = cancelled => Err(()),
            }
        };
        let result = match result {
            Ok(Some(Ok((text, true)))) => Ok(AccountProbeResult { text }),
            Ok(Some(Ok((_, false)))) => Err(GatewayError::new(
                GatewayErrorKind::UpstreamUnavailable,
                "quality response did not complete normally",
            )
            .into()),
            Ok(Some(Err(error))) => Err(account_probe_error_from_engine(&error)),
            Ok(None) => {
                Err(GatewayError::new(GatewayErrorKind::Timeout, "quality check timed out").into())
            }
            Err(()) => Err(GatewayError::new(
                GatewayErrorKind::Cancelled,
                "quality check cancelled",
            )
            .into()),
        };
        if result.is_err() {
            let _ = session.cancel_and_finalize().await;
        }
        publish_provider_attempt_outcomes(
            self.circuits.as_ref(),
            session.provider_attempt_outcomes(),
        )
        .await;
        result
    }

    async fn probe_inner(
        &self,
        request: AccountProbeRequest,
    ) -> Result<AccountProbeResult, AccountProbeError> {
        let AccountProbeRequest {
            target,
            provider_kind,
            upstream_model,
            operation,
        } = request;
        let observed = ProbeObservation {
            provider_kind: provider_kind.clone(),
            account_id: target.account_id().clone(),
            upstream_model: upstream_model.clone(),
        };
        let snapshot = self
            .snapshots
            .acquire()
            .map_err(|_| GatewayError::runtime_configuration_unavailable())?;
        let public_model =
            PublicModelId::new(upstream_model.as_str().to_owned()).map_err(|_| {
                GatewayError::new(GatewayErrorKind::Unsupported, "Requested model is invalid.")
            })?;
        let routing_context = RoutingContext {
            required_provider: Some(provider_kind),
            ..RoutingContext::default()
        };
        let plan = snapshot
            .plan_diagnostic(&public_model, &operation, &routing_context)
            .map_err(map_routing_error)?;
        let started_at = SystemTime::now();
        let deadline_at = started_at.checked_add(DIAGNOSTIC_TIMEOUT).ok_or_else(|| {
            GatewayError::new(GatewayErrorKind::Internal, "System clock is invalid.")
        })?;
        let request_id = new_request_id()?;
        let actor = ClientApiKeyId::new("admin_connection_test")
            .map_err(|_| GatewayError::new(GatewayErrorKind::Internal, "Invalid admin actor."))?;
        let new_request = NewModelRequest {
            id: request_id,
            client_api_key_id: None,
            client_api_key_ref: actor,
            config_revision: plan.config_revision(),
            routing: crate::routing::AccountRoutingSnapshot::all(),
            protocol: "admin_connection_test".to_owned(),
            operation: operation.kind(),
            endpoint: "/api/admin/accounts/connection-test".to_owned(),
            client_transport: ClientTransport::InternalProbe.as_str().to_owned(),
            requested_model: Some(public_model),
            client_ip: None,
            user_agent: None,
            reasoning_effort: None,
            reasoning_preset: None,
            request_kind: Some("account_connection_test".to_owned()),
            subagent_kind: None,
            compact: false,
            continuation: Default::default(),
            image_generation_requested: false,
            admission_decision_ms: None,
            started_at,
            deadline_at: deadline_at.into(),
        };
        let mut session = match self
            .probe_coordinator
            .start_diagnostic(
                new_request,
                operation,
                plan,
                target,
                None,
                CancellationToken::new(),
            )
            .await
        {
            Ok(session) => session,
            Err(error) => {
                return Err(self
                    .observe_probe_failure(&observed, started_at, &error)
                    .await);
            }
        };
        let events = session.collect_uncommitted().await;
        publish_provider_attempt_outcomes(
            self.circuits.as_ref(),
            session.provider_attempt_outcomes(),
        )
        .await;
        let events = match events {
            Ok(events) => events,
            Err(error) => {
                return Err(self
                    .observe_probe_failure(&observed, started_at, &error)
                    .await);
            }
        };
        if let Err(error) = session.commit_downstream(Some(200)).await {
            return Err(self
                .observe_probe_failure(&observed, started_at, &error)
                .await);
        }
        Ok(AccountProbeResult {
            text: events
                .into_iter()
                .flat_map(|event| event.into_parts().0)
                .filter_map(|fact| match fact {
                    GatewayEvent::TextDelta(delta) => Some(delta.text),
                    _ => None,
                })
                .collect(),
        })
    }

    /// 探测失败先记录脱敏分类事实，再把请求局部的原始上游响应交给认证管理端。
    async fn observe_probe_failure(
        &self,
        observed: &ProbeObservation,
        started_at: SystemTime,
        error: &EngineError,
    ) -> AccountProbeError {
        let (source, send_state, upstream_response) = match error {
            EngineError::Provider(provider_error) => {
                let upstream_response = AccountProbeUpstreamResponse::from_provider(provider_error);
                let has_upstream_facts = provider_error.send_state() != UpstreamSendState::NotSent
                    || provider_error.upstream_code().is_some()
                    || provider_error.client_visible_upstream_error().is_some()
                    || upstream_response.is_some();
                let source = if has_upstream_facts {
                    AccountProbeErrorSource::Upstream
                } else {
                    AccountProbeErrorSource::Provider
                };
                (source, Some(provider_error.send_state()), upstream_response)
            }
            _ => (AccountProbeErrorSource::Gateway, None, None),
        };
        let mut failure = AccountProbeError::new(
            gateway_error_from_engine(error),
            source,
            send_state,
            upstream_response,
        );
        if let EngineError::Provider(provider_error) = error {
            if source == AccountProbeErrorSource::Provider {
                failure.proxy_hint = provider_error
                    .diagnostic()
                    .and_then(|diagnostic| diagnostic.proxy_hint());
            }
            let latency = started_at.elapsed().unwrap_or_default();
            let latency_ms = u64::try_from(latency.as_millis()).unwrap_or(u64::MAX);
            tracing::warn!(
                target: "gateway_probe",
                provider_kind = observed.provider_kind.as_str(),
                account_id = observed.account_id.as_str(),
                upstream_model = observed.upstream_model.as_str(),
                failure_kind = provider_error.kind().as_str(),
                send_state = ?provider_error.send_state(),
                upstream_status = ?provider_error.upstream_status(),
                provider_error_code_present = provider_error.upstream_code().is_some(),
                latency_ms,
                "账号连接测试失败"
            );
            if let Err(store_error) = self
                .observations
                .record_probe_failure(ProbeFailure {
                    provider_kind: observed.provider_kind.clone(),
                    account_id: observed.account_id.clone(),
                    upstream_model_id: observed.upstream_model.clone(),
                    error: provider_error.clone(),
                    latency,
                })
                .await
            {
                tracing::warn!(
                    operation = "record_probe_failure",
                    provider_kind = observed.provider_kind.as_str(),
                    account_id = observed.account_id.as_str(),
                    error_kind = ?store_error.kind(),
                    "账号连接测试观测写入失败，测试结果不受影响"
                );
            }
        }
        failure
    }
}

struct ProbeObservation {
    provider_kind: ProviderKind,
    account_id: ProviderAccountId,
    upstream_model: UpstreamModelId,
}

struct TransientExecutionStore;

#[async_trait::async_trait]
impl ExecutionStore for TransientExecutionStore {
    async fn create_model_request(&self, _: NewModelRequest) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_attempt(&self, _: AttemptRecord) -> Result<(), StoreError> {
        Ok(())
    }

    async fn mark_send_state(
        &self,
        _: &ModelRequestId,
        _: UpstreamSendState,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    async fn mark_downstream_committed(
        &self,
        _: &ModelRequestId,
        _: SystemTime,
        _: Option<u16>,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_client_status(&self, _: &ModelRequestId, _: u16) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_intermediate_failure(&self, _: IntermediateFailure) -> Result<(), StoreError> {
        Ok(())
    }

    async fn finalize_model_request(&self, _: ModelRequestFinalization) -> Result<(), StoreError> {
        Ok(())
    }

    async fn recover_expired(&self, _: SystemTime) -> Result<RecoveryReport, StoreError> {
        Ok(RecoveryReport::default())
    }
}

impl ExecutionService for DefaultExecutionService {
    fn start_ingress_capture(
        &self,
        request_id: &str,
        plaintext_key: Option<&str>,
    ) -> Option<Arc<dyn crate::diagnostics::request_capture::RequestCaptureObserver>> {
        let factory = self.captures.as_ref()?;
        if !factory.is_active() {
            return None;
        }
        let snapshot = self.snapshots.acquire().ok();
        let policy = plaintext_key.and_then(|key| {
            snapshot
                .as_ref()?
                .client_policies()
                .find(|policy| constant_time_equal(key, policy.plaintext_key().expose_for_auth()))
        });
        let routing = policy.map(|policy| policy.account_scope().routing_snapshot());
        let groups = routing
            .as_ref()
            .map(|routing| {
                routing
                    .groups_snapshot()
                    .iter()
                    .map(|group| group.id().as_str())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        factory.start(
            request_id,
            policy.map_or("", |policy| policy.key_id().as_str()),
            &groups,
        )
    }

    fn authenticate(
        &self,
        plaintext: &str,
    ) -> Result<AuthenticatedClient, ClientAuthenticationError> {
        let snapshot = self
            .snapshots
            .acquire()
            .map_err(|_| ClientAuthenticationError::SnapshotUnavailable)?;
        let policy = snapshot
            .client_policies()
            .filter(|policy| {
                constant_time_equal(plaintext, policy.plaintext_key().expose_for_auth())
            })
            .find(|policy| policy.authorize().is_ok())
            .cloned()
            .ok_or(ClientAuthenticationError::InvalidKey)?;
        self.client_api_key_usage.record_used(policy.key_id());
        Ok(AuthenticatedClient {
            snapshot,
            policy,
            provider_denial: None,
            provider_access: None,
        })
    }

    fn public_models(&self, client: &AuthenticatedClient) -> Vec<PublicModelId> {
        let scope = client.catalog_scope();
        let snapshot = client.snapshot();
        let mut models = snapshot.public_models_for_scope(&scope);
        if let Some(denial) = client.provider_denial() {
            models.retain(|model| {
                !snapshot.contains_public_model_for_provider(model, &denial.provider)
                    || snapshot.contains_public_model_for_scope(model, &scope)
            });
        }
        models
    }

    fn client_model_catalog<'a>(
        &'a self,
        client: &'a AuthenticatedClient,
        protocol: &'a str,
        client_version: &'a str,
    ) -> BoxFuture<'a, Result<Vec<PublicModelDescriptor>, ProviderCatalogUnavailable>> {
        Box::pin(async move {
            let scope = &client.catalog_scope();
            let mut result = Vec::new();
            let mut seen = BTreeSet::new();
            for kind in scope.provider_kinds() {
                let provider = self.providers.get(kind).ok_or(ProviderCatalogUnavailable)?;
                let Some(models) = provider
                    .query_client_model_catalog(
                        client.policy.key_id(),
                        scope,
                        protocol,
                        client_version,
                    )
                    .await?
                else {
                    for profile in client.snapshot.profiles_for_provider_scope(
                        kind,
                        scope,
                        Some(if protocol == "codex" {
                            "openai"
                        } else {
                            protocol
                        }),
                    ) {
                        if !client.snapshot.catalog_model_allowed_for_scope(
                            kind,
                            profile.model(),
                            scope,
                        ) {
                            continue;
                        }
                        if seen.insert(profile.model().clone()) {
                            result.push(PublicModelDescriptor::Adapted(profile));
                        }
                    }
                    continue;
                };
                let project = |model, source: &crate::routing::ProviderModelDescriptor| {
                    source.for_public_model(model, |feature, accounts| {
                        client
                            .snapshot
                            .supports_native_feature(kind, &source.model, feature)
                            && accounts
                                .iter()
                                .any(|id| scope.allows_model(id, source.model.as_str()))
                    })
                };
                // 保留上游顺序；映射只选择完整的目标对象，不能跨账号/模型混拼字段。
                let by_id = models
                    .iter()
                    .map(|entry| (entry.model.as_str(), entry))
                    .collect::<std::collections::BTreeMap<_, _>>();
                for entry in &models {
                    let target = client.snapshot.mapped_model(entry.model.as_str());
                    if !scope.allows_provider_model(kind, &target) {
                        continue;
                    }
                    let Some(source) = by_id.get(target.as_str()) else {
                        continue;
                    };
                    let model = PublicModelId::new(entry.model.as_str().to_owned())
                        .map_err(|_| ProviderCatalogUnavailable)?;
                    // 原生目录可能比路由快照更新，不能向客户端公布当前已知不可路由的模型。
                    if !client
                        .snapshot
                        .contains_public_model_for_provider(&model, kind)
                    {
                        continue;
                    }
                    if seen.insert(model.clone()) {
                        result.push(project(model, source));
                    }
                }
                for model in client.snapshot.public_models_for_provider(kind) {
                    let target = client.snapshot.mapped_model(model.as_str());
                    if !scope.allows_provider_model(kind, &target) {
                        continue;
                    }
                    if target == model.as_str() || seen.contains(&model) {
                        continue;
                    }
                    if !client
                        .snapshot
                        .contains_public_model_for_provider(&model, kind)
                    {
                        continue;
                    }
                    if let Some(source) = by_id.get(target.as_str()) {
                        seen.insert(model.clone());
                        result.push(project(model, source));
                    }
                }
            }
            Ok(result)
        })
    }

    fn contains_public_model(&self, client: &AuthenticatedClient, model: &PublicModelId) -> bool {
        client
            .snapshot
            .contains_public_model_for_scope(model, &client.catalog_scope())
    }

    fn start(
        &self,
        request: StartExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async move { self.start_inner(request).await })
    }

    fn start_provider_endpoint(
        &self,
        request: StartProviderExecution,
    ) -> BoxFuture<'_, Result<StartedExecution, GatewayError>> {
        Box::pin(async move { self.start_provider_endpoint_inner(request).await })
    }

    fn live_gateway(&self) -> Option<Arc<dyn crate::live::LiveGateway>> {
        self.providers
            .iter()
            .find_map(|provider| provider.live_gateway())
    }
}

impl AccountProbe for DefaultExecutionService {
    fn codex_quota_overdraft(
        &self,
        mut request: AccountProbeRequest,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async move {
            let Operation::Generate(generate) = &request.operation else {
                return Err(GatewayError::new(
                    GatewayErrorKind::Unsupported,
                    "invalid Codex quota overdraft operation",
                )
                .into());
            };
            request.operation =
                Operation::Generate(generate.clone().with_codex_quota_overdraft_probe());
            self.quality_check_inner(request, cancellation, true, true)
                .await
        })
    }

    fn state_probe(
        &self,
        request: AccountProbeRequest,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, crate::operation::quality_probe::StateProbeReport> {
        use crate::operation::quality_probe::{
            QualityProbeExchange, StateProbeReason, StateProbeVerdict,
        };
        Box::pin(async move {
            let exchange = QualityProbeExchange::default();
            let Operation::Generate(generate) = &request.operation else {
                return exchange.report();
            };
            for continuation in [false, true] {
                if cancellation.is_cancelled() {
                    let mut report = exchange.report();
                    report.verdict = StateProbeVerdict::Inconclusive;
                    report.reason = StateProbeReason::Cancelled;
                    return report;
                }
                let mut shot = request.clone();
                shot.operation = Operation::Generate(
                    generate
                        .clone()
                        .with_quality_probe(exchange.step(continuation)),
                );
                if let Err(error) = self
                    .quality_check_inner(shot, cancellation.clone(), true, false)
                    .await
                {
                    let mut report = exchange.report();
                    report.verdict = StateProbeVerdict::Inconclusive;
                    if error.is_upstream_overloaded() {
                        report.reason = StateProbeReason::UpstreamOverloaded;
                    } else if matches!(
                        report.reason,
                        StateProbeReason::MissingEvidence
                            | StateProbeReason::Unchanged
                            | StateProbeReason::Changed
                    ) {
                        report.reason = StateProbeReason::RequestFailed;
                    }
                    return report;
                }
                let report = exchange.report();
                if report.shots.iter().any(|shot| shot.reason.is_some())
                    || (!continuation && report.shots.is_empty())
                {
                    return report;
                }
            }
            exchange.report()
        })
    }

    fn quality_check(
        &self,
        request: AccountProbeRequest,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async move {
            self.quality_check_inner(request, cancellation, false, false)
                .await
        })
    }

    fn quality_retest(
        &self,
        request: AccountProbeRequest,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async move {
            self.quality_check_inner(request, cancellation, true, false)
                .await
        })
    }

    fn probe(
        &self,
        request: AccountProbeRequest,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async move { self.probe_inner(request).await })
    }
}

struct AdmissionLease {
    renewal: Option<Box<dyn LeaseGuard>>,
    armed: bool,
    port: Arc<dyn ClientAdmissionPort>,
    observations: Arc<dyn ExecutionStore>,
    client_api_key_id: ClientApiKeyId,
    model_request_id: ModelRequestId,
}

async fn settle_budget(
    port: &dyn ClientBudgetPort,
    charge: ClientBudgetCharge,
    observations: &dyn ExecutionStore,
) {
    let request_id = charge.request_id.clone();
    if let Err(error) = port.settle(charge).await {
        record_resource_failure(
            observations,
            &request_id,
            "settle_client_budget",
            "Client budget settlement failed; background writer will retry",
            error,
        );
    }
}

impl AdmissionLease {
    async fn release(mut self) {
        self.renewal.take();
        if let Err(error) = self
            .port
            .release(&self.client_api_key_id, &self.model_request_id)
            .await
        {
            record_resource_failure(
                self.observations.as_ref(),
                &self.model_request_id,
                "release_client_admission",
                "Client admission release failed; lease TTL remains active",
                error,
            );
        }
        self.armed = false;
    }
}

impl Drop for AdmissionLease {
    fn drop(&mut self) {
        self.renewal.take();
        if self.armed {
            self.port
                .abandon(&self.client_api_key_id, &self.model_request_id);
        }
    }
}

struct DefaultExecutionSession {
    core: ResponseExecutionSession<dyn ExecutionStore>,
    admission: Option<AdmissionLease>,
    cleanup: Option<BoxFuture<'static, ()>>,
    circuits: Arc<dyn ProviderCircuitPort>,
    continuation: Arc<dyn NativeContinuationPort>,
    observed_provider_outcomes: usize,
    continuation_recorded: bool,
    budget: Option<Arc<dyn ClientBudgetPort>>,
    // detach 接管整个会话，最后释放登记，不能在收到终态时就关写入队列。
    _drain_guard: ExecutionGuard,
}

impl DefaultExecutionSession {
    fn new(
        core: ResponseExecutionSession<dyn ExecutionStore>,
        admission: AdmissionLease,
        guard: ExecutionGuard,
        circuits: Arc<dyn ProviderCircuitPort>,
        continuation: Arc<dyn NativeContinuationPort>,
        budget: Option<Arc<dyn ClientBudgetPort>>,
    ) -> Self {
        Self {
            core,
            admission: Some(admission),
            cleanup: None,
            circuits,
            continuation,
            observed_provider_outcomes: 0,
            continuation_recorded: false,
            budget,
            _drain_guard: guard,
        }
    }

    async fn settle_if_finalized(&mut self) {
        if self.core.is_finalized()
            && let Some(admission) = self.admission.take()
        {
            let budget = self.budget.take();
            let charge = self.core.budget_charge();
            // 在首次 await 前把完整清理责任留在会话内。事件等待被取消后，后续 poll
            // 或 detach 继续同一个 future，既不丢失费用，也不重启已完成的结算。
            self.cleanup = Some(Box::pin(async move {
                if let Some(budget) = budget {
                    settle_budget(budget.as_ref(), charge, admission.observations.as_ref()).await;
                }
                admission.release().await;
            }));
        }
        if let Some(cleanup) = self.cleanup.as_mut() {
            cleanup.await;
            self.cleanup = None;
        }
    }

    async fn observe_provider_outcomes(&mut self) {
        let outcomes = self.core.provider_attempt_outcomes();
        let new_outcomes = outcomes
            .get(self.observed_provider_outcomes..)
            .unwrap_or_default()
            .to_vec();
        self.observed_provider_outcomes = outcomes.len();
        publish_provider_attempt_outcomes(self.circuits.as_ref(), &new_outcomes).await;
    }

    async fn record_continuation(&mut self, state: Option<&ProviderSessionState>) {
        if self.continuation_recorded {
            return;
        }
        let Some(state) = state else {
            return;
        };
        let Some(pin) = self.core.native_continuation_pin(state) else {
            return;
        };
        self.continuation_recorded = true;
        record_native_continuation(self.continuation.as_ref(), pin).await;
    }

    async fn finalize_detached(&mut self) {
        if let Err(error) = self.core.cancel_and_finalize().await {
            tracing::warn!(%error, "Detached execution 终态收敛失败");
        }
        self.observe_provider_outcomes().await;
        self.settle_if_finalized().await;
    }
}

impl Drop for DefaultExecutionSession {
    fn drop(&mut self) {
        self.core.cancel();
    }
}

impl ExecutionSession for DefaultExecutionSession {
    fn response_commit(&self) -> ResponseCommit {
        self.core.response_commit()
    }
    fn response_control(&self) -> Option<super::response_control::ResponseControl> {
        Some(self.core.response_control())
    }

    fn trace(&self) -> crate::diagnostics::TraceContext {
        self.core.trace()
    }
    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<CoordinatedEvent>, EngineError>> {
        Box::pin(async move {
            let result = self.core.next_event().await;
            if let Ok(Some(event)) = result.as_ref() {
                self.record_continuation(event.session_update()).await;
            }
            self.observe_provider_outcomes().await;
            self.settle_if_finalized().await;
            result
        })
    }

    fn collect_uncommitted(&mut self) -> BoxFuture<'_, Result<Vec<ProviderEvent>, EngineError>> {
        Box::pin(async move {
            let result = self.core.collect_uncommitted().await;
            if let Ok(events) = result.as_ref() {
                let state = events.iter().find_map(ProviderEvent::session_update);
                self.record_continuation(state).await;
            }
            self.observe_provider_outcomes().await;
            self.settle_if_finalized().await;
            result
        })
    }

    fn response_headers(&self) -> &[ProviderResponseHeader] {
        self.core.response_headers()
    }

    fn response_status_code(&self) -> Option<u16> {
        self.core.response_status_code()
    }

    fn defer_downstream_commit(&mut self) -> Result<(), EngineError> {
        self.core.defer_downstream_commit()
    }

    fn commit_downstream(
        &mut self,
        client_status_code: Option<u16>,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let result = self.core.commit_downstream(client_status_code).await;
            self.observe_provider_outcomes().await;
            self.settle_if_finalized().await;
            result
        })
    }

    fn record_client_status(
        &mut self,
        client_status_code: u16,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let result = self.core.record_client_status(client_status_code).await;
            self.observe_provider_outcomes().await;
            self.settle_if_finalized().await;
            result
        })
    }

    fn fail_delivery(&mut self, error: GatewayError) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let result = self.core.fail_delivery(error).await;
            self.observe_provider_outcomes().await;
            self.settle_if_finalized().await;
            result
        })
    }

    fn is_finalized(&self) -> bool {
        self.core.is_finalized() && self.admission.is_none() && self.cleanup.is_none()
    }

    fn cancel(&self) {
        self.core.cancel();
    }

    fn detach_finalize(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move { self.finalize_detached().await })
    }
}

#[must_use]
pub const fn provider_failure_affects_circuit(error_kind: ProviderErrorKind) -> bool {
    matches!(
        error_kind,
        ProviderErrorKind::Timeout
            | ProviderErrorKind::Transport
            | ProviderErrorKind::Protocol
            | ProviderErrorKind::Unavailable
    )
}

/// OpenAI 账号池使用账号级健康反馈，不使用跨账号合并的 Provider 总熔断。
///
/// 其他 Provider 继续保留原有 Provider 级 circuit 机制。
#[must_use]
pub fn provider_uses_global_circuit(provider_kind: &ProviderKind) -> bool {
    provider_kind.as_str() != "openai"
}

async fn publish_provider_attempt_outcomes(
    circuits: &dyn ProviderCircuitPort,
    outcomes: &[ProviderAttemptOutcome],
) {
    for outcome in outcomes {
        if !provider_uses_global_circuit(outcome.provider_kind()) {
            continue;
        }
        let result = match outcome.error_kind() {
            None => circuits.observe_success(outcome.provider_kind()).await,
            Some(kind) if provider_failure_affects_circuit(kind) => {
                circuits.observe_failure(outcome.provider_kind()).await
            }
            Some(_) => continue,
        };
        if let Err(error) = result {
            tracing::warn!(
                provider = outcome.provider_kind().as_str(),
                %error,
                "Provider circuit feedback 写入失败，数据面不受影响"
            );
        }
    }
}

async fn record_native_continuation(
    continuation: &dyn NativeContinuationPort,
    pin: NativeContinuationPin,
) {
    let provider = pin.provider().as_str().to_owned();
    let account = pin.account().as_str().to_owned();
    let record = continuation.record(pin).fuse();
    let timeout = Delay::new(COORDINATION_TIMEOUT).fuse();
    pin_mut!(record, timeout);
    select_biased! {
        result = record => {
            if let Err(error) = result {
                tracing::warn!(
                    provider = %provider,
                    account = %account,
                    %error,
                    "Continuation affinity 写入失败，后续请求将退化为外部续接"
                );
            }
        },
        _ = timeout => {
            tracing::warn!(
                provider = %provider,
                account = %account,
                "Continuation affinity 后台写入超时，已丢弃本次亲和记录"
            );
        },
    }
}

fn constant_time_equal(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.as_bytes()
        .iter()
        .zip(right.as_bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn new_request_id() -> Result<ModelRequestId, GatewayError> {
    ModelRequestId::new(format!("req_{}", Uuid::now_v7().simple())).map_err(|_| {
        GatewayError::new(GatewayErrorKind::Internal, "Failed to allocate request ID.")
    })
}

fn map_routing_error(error: crate::validation::RoutingError) -> GatewayError {
    match error {
        crate::validation::RoutingError::WebSearchUnavailable => GatewayError::new(
            GatewayErrorKind::InvalidRequest,
            crate::validation::WEB_SEARCH_UNAVAILABLE_MESSAGE,
        ),
        crate::validation::RoutingError::InvalidReasoningVariant => GatewayError::new(
            GatewayErrorKind::InvalidRequest,
            "A supported reasoning effort is required for this model group.",
        ),
        crate::validation::RoutingError::GroupModelDenied => GatewayError::new(
            GatewayErrorKind::PolicyDenied,
            crate::validation::GROUP_MODEL_DENIED_MESSAGE,
        )
        .with_client_code(crate::validation::GROUP_MODEL_DENIED_CODE),
        crate::validation::RoutingError::ModelNotFound {
            model,
            mapped_model,
        } => GatewayError::new(
            GatewayErrorKind::ModelNotFound,
            if model == mapped_model {
                "Model unavailable for this API key. Check the model name."
            } else {
                "Mapped model unavailable for this API key. Check the model mapping."
            },
        ),
        crate::validation::RoutingError::NoCapableProvider { .. } => GatewayError::new(
            GatewayErrorKind::NoAvailableProvider,
            "The gateway cannot select a provider for this model and the requested capabilities.",
        ),
        crate::validation::RoutingError::NoCapableProviderEndpoint { .. } => GatewayError::new(
            GatewayErrorKind::NoAvailableProvider,
            "No eligible provider is available for the requested API endpoint.",
        ),
        crate::validation::RoutingError::UnsupportedProviderEndpoint { .. } => GatewayError::new(
            GatewayErrorKind::Unsupported,
            "The selected provider does not support this operation.",
        ),
        crate::validation::RoutingError::EmptyAccountScope => GatewayError::new(
            GatewayErrorKind::NoAvailableProvider,
            "This API key has no accounts in its scope. Add accounts or check its enabled account groups.",
        ),
        _ => GatewayError::new(
            GatewayErrorKind::Internal,
            "Runtime routing configuration is invalid.",
        ),
    }
}

fn attach_continuation_session_state(operation: &mut Operation, pin: &NativeContinuationPin) {
    let Some(state) = pin.session_state() else {
        return;
    };
    if state.provider() != pin.provider().as_str()
        || operation.provider_session_state(state.provider()).is_some()
    {
        return;
    }
    operation.set_provider_session_state(state.clone());
}

fn account_probe_error_from_engine(error: &EngineError) -> AccountProbeError {
    match error {
        EngineError::Provider(provider) => AccountProbeError::from_provider(provider),
        _ => gateway_error_from_engine(error).into(),
    }
}

pub fn gateway_error_from_engine(error: &EngineError) -> GatewayError {
    match error {
        EngineError::Cancelled => {
            GatewayError::new(GatewayErrorKind::Cancelled, "Request was cancelled.")
        }
        EngineError::Deadline => {
            GatewayError::new(GatewayErrorKind::Timeout, "Request deadline elapsed.")
        }
        EngineError::ClientAccess(error) => error.clone(),
        EngineError::Provider(provider) => GatewayError::from_provider(provider),
        EngineError::Store(source) => {
            GatewayError::new(GatewayErrorKind::Internal, "Request execution failed.")
                .with_source(source.clone())
        }
        EngineError::EmptyRoutingPlan | EngineError::ProviderNotRegistered { .. } => {
            GatewayError::new(
                GatewayErrorKind::NoAvailableProvider,
                "The gateway has no available provider for this request.",
            )
        }
        _ => GatewayError::new(GatewayErrorKind::Internal, "Request execution failed."),
    }
}

fn record_resource_failure(
    observations: &dyn ExecutionStore,
    request_id: &ModelRequestId,
    operation: &'static str,
    message: &'static str,
    source: impl Into<crate::error::ErrorSource>,
) {
    let mut failure = crate::diagnostics::OperationalFailure::new(
        "core",
        operation,
        "resource_unavailable",
        message,
    );
    failure.correlation_id = Some(request_id.as_str().to_owned());
    failure.details = crate::error::ErrorDetails::capture(Some(&source.into()), None, false);
    // The production port enqueues synchronously. A stalled diagnostics adapter must
    // not delay budget cleanup or keep admission ownership alive.
    if !matches!(
        observations
            .record_operational_failure(failure)
            .now_or_never(),
        Some(Ok(()))
    ) {
        tracing::warn!(
            request_id = request_id.as_str(),
            operation,
            "resource diagnostic could not be recorded"
        );
    }
}
