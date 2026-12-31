mod auth;
mod compact;
mod diagnostics;
mod endpoint;
mod error;
mod genai;
mod images;
mod live;
mod messages;
mod models;
mod peer_link;
mod responses;
mod router;
mod search;
mod session;
mod transcription;
mod video;

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use futures::future::BoxFuture;
use gateway_core::account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy};
use gateway_core::engine::admission::{
    ClientAdmissionDecision, ClientAdmissionError, ClientAdmissionPort, ClientAdmissionRecovery,
    ClientAdmissionRequest, ClientAdmissionRestoreResult,
};
use gateway_core::engine::continuation::{
    NativeContinuationPin, NativeContinuationPort, NativeContinuationStoreError, PreviousResponseId,
};
use gateway_core::engine::execution::{
    AuthenticatedClient, ClientApiKeyUsageSink, DefaultExecutionService, ExecutionService,
    ProviderCircuitDecision, ProviderCircuitError, ProviderCircuitPort,
};
use gateway_core::engine::provider::ProviderRegistry;
use gateway_core::engine::{
    AttemptRecord, ExecutionStore, IntermediateFailure, ModelRequestFinalization, ModelRequestId,
    NewModelRequest, RecoveryReport,
};
use gateway_core::error::StoreError;
use gateway_core::health::{WorkerHealthSnapshot, WorkerHealthSource};
use gateway_core::lifecycle::{ConnectionDraining, ConnectionGuard, ConnectionLifecycle};
use gateway_core::policy::{
    ClientApiKeyId, ClientPolicy, CodexClientMinVersions, CodexClientVersion,
    PlaintextClientApiKey, RateLimits,
};
use gateway_core::routing::{
    ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities, ProviderKind,
    ProviderModel, RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot, UpstreamModelId,
};
use gateway_core::runtime::RuntimeSnapshotHandle;
use gateway_core::upstream::UpstreamSendState;

fn gzip_body(body: &str) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(body.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

pub(super) async fn api_router(execution: Arc<dyn ExecutionService>) -> axum::Router {
    api_router_with_origins(execution, Vec::new()).await
}

pub(super) async fn api_router_with_worker_health(
    execution: Arc<dyn ExecutionService>,
    worker_health: Arc<dyn WorkerHealthSource>,
) -> axum::Router {
    api_router_with_origins_and_worker_health(execution, Vec::new(), worker_health).await
}

pub(super) async fn api_router_with_origins(
    execution: Arc<dyn ExecutionService>,
    cors_allowed_origins: Vec<String>,
) -> axum::Router {
    api_router_with_origins_and_worker_health(
        execution,
        cors_allowed_origins,
        Arc::new(EmptyWorkerHealth),
    )
    .await
}

async fn api_router_with_origins_and_worker_health(
    execution: Arc<dyn ExecutionService>,
    cors_allowed_origins: Vec<String>,
    worker_health: Arc<dyn WorkerHealthSource>,
) -> axum::Router {
    api_router_with_lifecycle(
        execution,
        cors_allowed_origins,
        worker_health,
        Arc::new(TestLifecycle::default()),
    )
    .await
}

async fn api_router_with_lifecycle(
    execution: Arc<dyn ExecutionService>,
    cors_allowed_origins: Vec<String>,
    worker_health: Arc<dyn WorkerHealthSource>,
    lifecycle: Arc<dyn ConnectionLifecycle>,
) -> axum::Router {
    let admin = crate::admin::AdminTestFixture::new().await;
    gateway_api::initialize(
        gateway_api::ApiConfig {
            asset_directory: std::env::temp_dir(),
            cors_allowed_origins,
            request_timeout_seconds: None,
            request_id_header: "x-request-id".to_owned(),
        },
        execution,
        admin.services,
        Vec::new(),
        worker_health,
        lifecycle,
    )
    .expect("API bundle")
    .router()
}

pub(super) fn authenticated_client(plaintext: &str) -> AuthenticatedClient {
    authenticated_client_for_provider(plaintext, "openai")
}

pub(super) fn authenticated_client_for_provider(
    plaintext: &str,
    provider_name: &str,
) -> AuthenticatedClient {
    authenticated_client_from_snapshot(plaintext, snapshot(plaintext, provider_name))
}

pub(super) fn authenticated_client_from_snapshot(
    plaintext: &str,
    snapshot: RuntimeSnapshot,
) -> AuthenticatedClient {
    let source = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(UnusedExecutionStore),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(IgnoredClientApiKeyUsage),
    );
    source
        .authenticate(plaintext)
        .expect("authenticated client")
}

pub(super) fn authenticated_client_with_response_limit(
    plaintext: &str,
    provider_name: &str,
    bytes: usize,
) -> AuthenticatedClient {
    let snapshot = snapshot(plaintext, provider_name)
        .with_responses_max_decompressed_body_bytes(std::num::NonZeroUsize::new(bytes).unwrap());
    let source = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(UnusedExecutionStore),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(IgnoredClientApiKeyUsage),
    );
    source
        .authenticate(plaintext)
        .expect("authenticated client")
}

pub(super) fn authenticated_client_with_codex_policy(
    plaintext: &str,
    required: bool,
    desktop: Option<&str>,
    cli: Option<&str>,
) -> AuthenticatedClient {
    let snapshot = snapshot(plaintext, "openai")
        .with_require_codex_client(required)
        .with_min_codex_client_versions(CodexClientMinVersions::new(
            desktop.map(|version| CodexClientVersion::parse(version).expect("Desktop min version")),
            cli.map(|version| CodexClientVersion::parse(version).expect("CLI min version")),
        ));
    let source = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(UnusedExecutionStore),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(IgnoredClientApiKeyUsage),
    );
    source
        .authenticate(plaintext)
        .expect("authenticated client")
}

struct IgnoredClientApiKeyUsage;

impl ClientApiKeyUsageSink for IgnoredClientApiKeyUsage {
    fn record_used(&self, _: &ClientApiKeyId) {}
}

fn snapshot(plaintext: &str, provider_name: &str) -> RuntimeSnapshot {
    snapshot_with_accounts(plaintext, provider_name, "key_api_test", &["acct_api_test"])
}

fn assert_standalone_context(
    context: &serde_json::Value,
    expected: serde_json::Value,
    expected_headers: &[(&str, &str)],
) {
    use base64::Engine;

    let mut context = context.clone();
    let encoded = context
        .as_object_mut()
        .unwrap()
        .remove("opaque_request_headers")
        .expect("standalone business headers");
    let mut actual_headers = encoded
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry[0].as_str().unwrap().to_owned(),
                String::from_utf8(
                    base64::engine::general_purpose::STANDARD
                        .decode(entry[1].as_str().unwrap())
                        .unwrap(),
                )
                .unwrap(),
            )
        })
        .collect::<Vec<_>>();
    actual_headers.sort();
    let mut expected_headers = expected_headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect::<Vec<_>>();
    expected_headers.sort();
    assert_eq!(actual_headers, expected_headers);
    assert_eq!(context, expected);
}

fn snapshot_with_accounts(
    plaintext: &str,
    provider_name: &str,
    key_id: &str,
    accounts: &[&str],
) -> RuntimeSnapshot {
    snapshot_with_accounts_and_validity(
        plaintext,
        provider_name,
        key_id,
        accounts,
        Default::default(),
    )
}

fn snapshot_with_accounts_and_validity(
    plaintext: &str,
    provider_name: &str,
    key_id: &str,
    accounts: &[&str],
    validity: gateway_core::policy::ClientKeyValidity,
) -> RuntimeSnapshot {
    snapshot_with_permissions(
        plaintext,
        provider_name,
        key_id,
        accounts,
        validity,
        Default::default(),
    )
}

fn snapshot_with_permissions(
    plaintext: &str,
    provider_name: &str,
    key_id: &str,
    accounts: &[&str],
    validity: gateway_core::policy::ClientKeyValidity,
    permissions: gateway_core::account::GroupPermissions,
) -> RuntimeSnapshot {
    let provider = ProviderKind::new(provider_name).expect("provider");
    let account_directory = Arc::new(RuntimeAccountDirectory::new(
        accounts
            .iter()
            .map(|id| {
                (
                    ProviderAccountId::new(*id).expect("account ID"),
                    RuntimeAccount::new(provider.clone(), BTreeSet::new()),
                )
            })
            .collect(),
    ));
    let capabilities = ModelCapabilities::new(
        BTreeSet::from([gateway_core::operation::OperationKind::Generate]),
        Some(16_000),
    );
    RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).expect("concurrency"),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        ["model-a", "model-b"]
            .into_iter()
            .map(|model| {
                ProviderModel::new(
                    provider.clone(),
                    UpstreamModelId::new(model).expect("model"),
                    capabilities.clone(),
                )
            })
            .collect(),
        vec![
            ClientPolicy::new(
                ClientApiKeyId::new(key_id).expect("key ID"),
                PlaintextClientApiKey::new(plaintext).expect("plaintext key"),
                Arc::new(
                    FrozenAccountScope::new(
                        Arc::clone(&account_directory),
                        ClientRoutingScope::all_accounts(),
                    )
                    .with_permissions(permissions),
                ),
                true,
                RateLimits::unlimited(),
            )
            .with_validity(validity),
        ],
    )
    .expect("runtime snapshot")
    .with_account_directory(account_directory)
}

#[derive(Default)]
pub(crate) struct TestLifecycle {
    cancellation: gateway_core::lifecycle::CancellationToken,
}

struct TestConnectionGuard;

impl ConnectionGuard for TestConnectionGuard {}

impl ConnectionLifecycle for TestLifecycle {
    fn try_register(&self) -> Result<Box<dyn ConnectionGuard>, ConnectionDraining> {
        if self.is_draining() {
            return Err(ConnectionDraining);
        }
        Ok(Box::new(TestConnectionGuard))
    }

    fn cancellation(&self) -> gateway_core::lifecycle::CancellationToken {
        self.cancellation.clone()
    }

    fn is_draining(&self) -> bool {
        self.cancellation.is_cancelled()
    }
}

struct EmptyWorkerHealth;

impl WorkerHealthSource for EmptyWorkerHealth {
    fn snapshot(&self) -> Vec<WorkerHealthSnapshot> {
        Vec::new()
    }
}

struct UnusedExecutionStore;

#[async_trait]
impl ExecutionStore for UnusedExecutionStore {
    async fn create_model_request(&self, _: NewModelRequest) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn record_attempt(&self, _: AttemptRecord) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn mark_send_state(
        &self,
        _: &ModelRequestId,
        _: UpstreamSendState,
    ) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn mark_downstream_committed(
        &self,
        _: &ModelRequestId,
        _: SystemTime,
        _: Option<u16>,
    ) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn record_client_status(&self, _: &ModelRequestId, _: u16) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn record_intermediate_failure(&self, _: IntermediateFailure) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn finalize_model_request(&self, _: ModelRequestFinalization) -> Result<(), StoreError> {
        unreachable!("authentication fixture does not execute")
    }

    async fn recover_expired(&self, _: SystemTime) -> Result<RecoveryReport, StoreError> {
        unreachable!("authentication fixture does not execute")
    }
}

struct UnusedAdmissions;

impl ClientAdmissionPort for UnusedAdmissions {
    fn admit(
        &self,
        _: ClientAdmissionRequest,
    ) -> BoxFuture<'_, Result<ClientAdmissionDecision, ClientAdmissionError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }

    fn release<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<bool, ClientAdmissionError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }

    fn restore(
        &self,
        _: ClientAdmissionRecovery,
    ) -> BoxFuture<'_, Result<ClientAdmissionRestoreResult, ClientAdmissionError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }
}

struct UnusedCircuits;

impl ProviderCircuitPort for UnusedCircuits {
    fn decision<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }

    fn observe_failure<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }

    fn observe_success<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }
}

struct UnusedContinuation;

impl NativeContinuationPort for UnusedContinuation {
    fn resolve<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a PreviousResponseId,
    ) -> BoxFuture<'a, Result<Option<NativeContinuationPin>, NativeContinuationStoreError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }

    fn record<'a>(
        &'a self,
        _: NativeContinuationPin,
    ) -> BoxFuture<'a, Result<(), NativeContinuationStoreError>> {
        Box::pin(async { unreachable!("authentication fixture does not execute") })
    }
}
