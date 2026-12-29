//! 多平台 AI 网关的数据面核心。
//!
//! 本 crate 只描述协议与 Provider 无关的业务语义。HTTP、数据库、Redis、
//! 具体客户端协议和具体 Provider 都通过外层 adapter 接入。

pub mod account;
pub mod concurrency;
pub mod diagnostics;
pub mod engine;
pub mod error;
pub mod event;
pub mod health;
pub mod identity;
pub mod lifecycle;
pub mod live;
pub mod metering;
pub mod operation;
pub mod policy;
pub mod provider_ports;
pub mod request_profiles;
pub mod routing;
pub mod runtime;
pub mod task;
pub mod time;
pub mod upstream;
pub mod validation;

use std::sync::Arc;
use std::time::SystemTime;

use engine::ExecutionStore;
use engine::admission::{
    ClientAdmissionPort, ClientAdmissionRecoveryPort, restore_client_admission_startup,
};
use engine::continuation::NativeContinuationPort;
use engine::execution::{
    ClientApiKeyUsageSink, DefaultExecutionService, ExecutionService, ProviderCircuitPort,
};
use engine::probe::AccountProbe;
use engine::provider::ProviderRegistry;
use health::HealthProbe;
use routing::snapshot::{RuntimeSnapshotCompiler, SnapshotStorePort};
pub use runtime::{
    AccountConcurrencyHandle, AccountConcurrencySnapshot, RequestTuningHandle,
    RuntimeSnapshotHandle, RuntimeSnapshotPublisher, SnapshotControl, SnapshotSubscriptionPort,
};
use task::{WorkerContribution, WorkerDefinitionError};

/// Store 提供给数据面 Core 的封闭能力集合。
#[derive(Clone)]
pub struct CoreStorePorts {
    standby: bool,
    account_error_protection: Option<Arc<dyn provider_ports::ProviderCooldownPort>>,
    session_protection: Option<Arc<dyn engine::session_protection::SessionProtectionStore>>,
    client_retry: Option<Arc<dyn engine::client_retry::ClientRetryStore>>,
    execution: Arc<dyn ExecutionStore>,
    admissions: Arc<dyn ClientAdmissionPort>,
    admission_recovery: Arc<dyn ClientAdmissionRecoveryPort>,
    circuits: Arc<dyn ProviderCircuitPort>,
    continuation: Arc<dyn NativeContinuationPort>,
    snapshots: Arc<dyn SnapshotStorePort>,
    snapshot_subscriptions: Arc<dyn SnapshotSubscriptionPort>,
    client_api_key_usage: Arc<dyn ClientApiKeyUsageSink>,
    budget: Option<Arc<dyn engine::budget::ClientBudgetPort>>,
    captures: Option<Arc<dyn diagnostics::request_capture::RequestCaptureFactory>>,
}

impl CoreStorePorts {
    #[must_use]
    pub fn with_standby(mut self, standby: bool) -> Self {
        self.standby = standby;
        self
    }

    #[must_use]
    pub fn with_account_error_protection(
        mut self,
        store: Arc<dyn provider_ports::ProviderCooldownPort>,
    ) -> Self {
        self.account_error_protection = Some(store);
        self
    }

    #[must_use]
    pub fn with_session_protection(
        mut self,
        store: Arc<dyn engine::session_protection::SessionProtectionStore>,
    ) -> Self {
        self.session_protection = Some(store);
        self
    }

    #[must_use]
    pub fn with_client_retry(
        mut self,
        store: Arc<dyn engine::client_retry::ClientRetryStore>,
    ) -> Self {
        self.client_retry = Some(store);
        self
    }
    #[must_use]
    pub fn new(
        execution: Arc<dyn ExecutionStore>,
        (admissions, admission_recovery): (
            Arc<dyn ClientAdmissionPort>,
            Arc<dyn ClientAdmissionRecoveryPort>,
        ),
        circuits: Arc<dyn ProviderCircuitPort>,
        continuation: Arc<dyn NativeContinuationPort>,
        (snapshots, snapshot_subscriptions): (
            Arc<dyn SnapshotStorePort>,
            Arc<dyn SnapshotSubscriptionPort>,
        ),
        client_api_key_usage: Arc<dyn ClientApiKeyUsageSink>,
    ) -> Self {
        Self {
            execution,
            admissions,
            admission_recovery,
            circuits,
            continuation,
            snapshots,
            snapshot_subscriptions,
            client_api_key_usage,
            budget: None,
            captures: None,
            session_protection: None,
            client_retry: None,
            account_error_protection: None,
            standby: false,
        }
    }

    #[must_use]
    pub fn with_budget(mut self, budget: Arc<dyn engine::budget::ClientBudgetPort>) -> Self {
        self.budget = Some(budget);
        self
    }

    #[must_use]
    pub fn with_captures(
        mut self,
        captures: Arc<dyn diagnostics::request_capture::RequestCaptureFactory>,
    ) -> Self {
        self.captures = Some(captures);
        self
    }
}

pub struct CoreBundle {
    snapshots: RuntimeSnapshotHandle,
    execution: Arc<DefaultExecutionService>,
    snapshot_control: Arc<dyn SnapshotControl>,
    account_probe: Arc<dyn AccountProbe>,
    health_probes: Vec<Arc<dyn HealthProbe>>,
    worker_contributions: Vec<WorkerContribution>,
}

impl CoreBundle {
    #[must_use]
    pub fn snapshot_handle(&self) -> RuntimeSnapshotHandle {
        self.snapshots.clone()
    }

    #[must_use]
    pub fn execution_service(&self) -> Arc<dyn ExecutionService> {
        self.execution.clone()
    }

    pub async fn shutdown_executions(&self) {
        self.execution.shutdown_executions().await;
    }

    #[must_use]
    pub fn snapshot_control(&self) -> Arc<dyn SnapshotControl> {
        Arc::clone(&self.snapshot_control)
    }

    #[must_use]
    pub fn account_probe(&self) -> Arc<dyn AccountProbe> {
        Arc::clone(&self.account_probe)
    }

    #[must_use]
    pub fn health_probes(&self) -> Vec<Arc<dyn HealthProbe>> {
        self.health_probes.clone()
    }

    pub fn take_worker_contributions(&mut self) -> Vec<WorkerContribution> {
        std::mem::take(&mut self.worker_contributions)
    }
}

/// 首个快照与准入恢复均为监听前 fail-closed 屏障。
pub async fn initialize(
    ports: CoreStorePorts,
    providers: ProviderRegistry,
) -> Result<CoreBundle, CoreError> {
    initialize_with_request_tuning(ports, providers, RequestTuningHandle::default()).await
}

pub async fn initialize_with_request_tuning(
    ports: CoreStorePorts,
    providers: ProviderRegistry,
    request_tuning: RequestTuningHandle,
) -> Result<CoreBundle, CoreError> {
    if !ports.standby {
        restore_client_admission_startup(
            ports.execution.as_ref(),
            ports.admission_recovery.as_ref(),
            ports.admissions.as_ref(),
            SystemTime::now(),
        )
        .await
        .map_err(|_| CoreError::AdmissionRecoveryUnavailable)?;
    }
    let mut compiler =
        RuntimeSnapshotCompiler::new(Arc::clone(&ports.snapshots), Arc::new(providers.clone()));
    if let Some(privacy) = providers.privacy_compiler.clone() {
        compiler = compiler.with_privacy_compiler(privacy);
    }
    let compiler = Arc::new(compiler);
    let initial = compiler
        .compile()
        .await
        .map_err(|_| CoreError::SnapshotUnavailable)?;
    if !request_tuning
        .account_concurrency()
        .publish_snapshot(initial.account_concurrency())
    {
        return Err(CoreError::SnapshotUnavailable);
    }
    request_tuning.publish(initial.request_tuning());
    request_tuning.publish_openai_websocket_pool(initial.openai_websocket_pool());
    request_tuning.publish_openai_turn_state_policy(initial.openai_turn_state_policy().clone());
    if !ports.standby
        && let Some(store) = &ports.account_error_protection
    {
        store
            .publish_protection_policy(
                initial.account_error_protection().policy(),
                initial.revision(),
            )
            .await
            .map_err(|_| CoreError::SnapshotUnavailable)?;
    }
    let snapshots = RuntimeSnapshotHandle::new(initial);
    let publisher = RuntimeSnapshotPublisher::new_with_request_tuning(
        compiler,
        snapshots.clone(),
        request_tuning,
        Arc::clone(&ports.snapshot_subscriptions),
    )
    .with_account_error_protection(ports.account_error_protection.clone());
    let publisher = Arc::new(publisher);
    let worker_contributions = publisher.worker_contributions()?;
    let mut service = DefaultExecutionService::new(
        snapshots.clone(),
        ports.execution,
        providers,
        ports.admissions,
        ports.circuits,
        ports.continuation,
        ports.client_api_key_usage,
    );
    if let Some(budget) = ports.budget {
        service = service.with_budget(budget);
    }
    if let Some(captures) = ports.captures {
        service = service.with_captures(captures);
    }
    if let Some(store) = ports.client_retry {
        service = service.with_client_retry(store);
    }
    if let Some(store) = ports.session_protection {
        service = service.with_session_protection(store);
    }
    if let Some(store) = ports.account_error_protection {
        service = service.with_account_error_protection(store);
    }
    let service = Arc::new(service);
    let execution = Arc::clone(&service);
    let account_probe: Arc<dyn AccountProbe> = service;
    let snapshot_control: Arc<dyn SnapshotControl> = publisher;
    let health_probes: Vec<Arc<dyn HealthProbe>> = vec![Arc::new(snapshots.clone())];
    Ok(CoreBundle {
        snapshots,
        execution,
        snapshot_control,
        account_probe,
        health_probes,
        worker_contributions,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("initial runtime snapshot is unavailable")]
    SnapshotUnavailable,
    #[error("client admission startup recovery is unavailable")]
    AdmissionRecoveryUnavailable,
    #[error(transparent)]
    WorkerDefinition(#[from] WorkerDefinitionError),
}

pub mod settings;
