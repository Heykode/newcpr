//! 网关进程与操作系统能力：配置发现、日志、任务、自更新与 serve/drain。

pub mod client_distribution;
pub mod config;
mod handoff;
mod logging;
mod mihomo;
mod notifications;
pub mod pricing;
pub mod proxy_probe;
pub mod serve;
pub mod system_update;
pub mod workers;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use gateway_admin::ports::{
    client_distribution::ClientDistributionResolver, system::SystemOperations,
};
use gateway_core::health::{HealthProbe, WorkerHealthSource};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::lifecycle::ConnectionLifecycle;
use gateway_core::task::{WorkerContribution, WorkerLeaderLeasePort};

pub use config::{ConfigError, HostConfig, LoadableConfig, load_config};

use self::client_distribution::RgAdguardClientDistribution;
use self::logging::{LogGuard, initialize_logging};
use self::notifications::HostNotificationDelivery;
use self::serve::{ConnectionTracker, serve_router};
use self::system_update::ProcessSystemOperations;
use self::workers::WorkerSupervisor;

/// Host 初始化的能力集；字段全部私有，不暴露内部监督器或进程状态。
pub struct HostBundle {
    handoff: Option<handoff::Handoff>,
    config: HostConfig,
    log_guard: LogGuard,
    cancellation: CancellationToken,
    egress_cancellation: CancellationToken,
    connections: Arc<ConnectionTracker>,
    workers: WorkerSupervisor,
    system: Arc<ProcessSystemOperations>,
    client_distribution: Arc<RgAdguardClientDistribution>,
    mihomo: Arc<mihomo::ManagedMihomo>,
}

/// 在启动其他包之前初始化进程级能力。
pub async fn initialize(config: HostConfig) -> Result<HostBundle, HostError> {
    initialize_with_proxy_client_builder(config, reqwest::ClientBuilder::build).await
}

/// Compose managed-proxy probes with the same certificate trust as provider traffic.
pub async fn initialize_with_proxy_client_builder<E>(
    config: HostConfig,
    build: impl Fn(reqwest::ClientBuilder) -> Result<reqwest::Client, E> + Send + Sync + 'static,
) -> Result<HostBundle, HostError> {
    let handoff = handoff::Handoff::from_environment().map_err(HostError::Handoff)?;
    let log_guard = initialize_logging(&config.logging, config.timezone)?;
    let cancellation = CancellationToken::new();
    let mut tracker = ConnectionTracker::new(cancellation.clone());
    if let Some(slot) = &handoff {
        tracker.set_slot(&slot.slot);
        if !slot.owner.is_cancelled() {
            tracker.pause();
        }
    }
    let connections = Arc::new(tracker);
    // Keep writers and account egress alive until all admitted requests drain.
    let mut workers = WorkerSupervisor::new(CancellationToken::new());
    if let Some(slot) = &handoff {
        workers.set_owner_gate(slot.owner.clone());
    }
    let egress_cancellation = CancellationToken::new();
    let mut system =
        ProcessSystemOperations::new(cancellation.clone(), config.system_update.clone());
    system.log_metrics = log_guard.metrics_source();
    let client_distribution = Arc::new(RgAdguardClientDistribution::new());
    let mihomo = Arc::new(
        mihomo::ManagedMihomo::open(
            config.runtime_data_dir.join("mihomo"),
            egress_cancellation.clone(),
            build,
        )
        .await
        .map_err(|_| HostError::Mihomo)?,
    );
    Ok(HostBundle {
        handoff,
        config,
        log_guard,
        cancellation,
        egress_cancellation,
        connections,
        workers,
        system: Arc::new(system),
        client_distribution,
        mihomo,
    })
}

impl HostBundle {
    #[must_use]
    pub fn with_handoff_checks(
        mut self,
        services: gateway_admin::AdminServices,
        share_charges: impl Fn(bool) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        if let Some(slot) = &mut self.handoff {
            let failed = std::sync::atomic::AtomicBool::new(false);
            slot.check = Some(Box::new(move |sharing| {
                if sharing && !services.import_tasks().prepare_handoff(true) {
                    return false;
                }
                if let Err(error) = share_charges(sharing) {
                    if !failed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        tracing::error!(kind = ?error.kind(), "pending charge handoff failed");
                    }
                    return false;
                }
                failed.store(false, std::sync::atomic::Ordering::Relaxed);
                sharing || services.import_tasks().prepare_handoff(false)
            }));
        }
        self
    }

    #[must_use]
    pub fn handoff_state(&self) -> Option<&std::path::Path> {
        self.handoff.as_ref().map(|slot| slot.state.as_path())
    }

    #[must_use]
    pub fn handoff_owner(&self) -> Option<CancellationToken> {
        self.handoff.as_ref().map(|slot| slot.owner.clone())
    }

    #[must_use]
    pub fn is_standby(&self) -> bool {
        self.handoff
            .as_ref()
            .is_some_and(|slot| !slot.owner.is_cancelled())
    }

    #[must_use]
    pub fn runtime_data_dir(&self) -> &std::path::Path {
        &self.config.runtime_data_dir
    }

    #[must_use]
    pub fn log_file_maintenance(
        &self,
    ) -> Arc<dyn gateway_admin::ports::log_cleanup::LogFileMaintenance> {
        logging::file_maintenance(&self.config.logging, self.config.timezone)
    }
    #[must_use]
    pub fn mihomo_management(&self) -> Arc<dyn gateway_admin::ports::mihomo::MihomoManagement> {
        self.mihomo.clone()
    }

    #[must_use]
    pub fn session_proxy_pool(
        &self,
    ) -> Arc<dyn gateway_core::provider_ports::session_proxy::SessionProxyPool> {
        self.mihomo.pools.clone()
    }

    pub async fn start_proxy_warm(
        &self,
        accounts: Arc<dyn gateway_core::account::ProviderAccountStore>,
        proxies: Arc<dyn gateway_admin::ports::proxy::ProxyStore>,
        limits: gateway_core::runtime::AccountConcurrencyHandle,
    ) {
        self.mihomo.start_warm(accounts, proxies, limits).await;
    }

    /// 向启动控制台报告一个组装阶段已就绪。
    pub fn report_startup_ready(&self, service: &'static str) {
        tracing::info!(target: "gateway_startup", service, "服务启动正常");
    }

    #[must_use]
    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    #[must_use]
    pub fn system_operations(&self) -> Arc<dyn SystemOperations> {
        self.system.clone()
    }

    pub fn notification_delivery(
        &self,
    ) -> Result<Arc<dyn gateway_admin::ports::notification::NotificationDelivery>, HostError> {
        HostNotificationDelivery::new()
            .map(|delivery| {
                Arc::new(delivery)
                    as Arc<dyn gateway_admin::ports::notification::NotificationDelivery>
            })
            .map_err(|_| HostError::Notifications)
    }

    #[must_use]
    /// 返回惰性下载解析能力；网络请求只会在管理 API 调用时发生。
    pub fn client_distribution_resolver(&self) -> Arc<dyn ClientDistributionResolver> {
        self.client_distribution.clone()
    }

    #[must_use]
    pub fn proxy_probe<E>(
        &self,
        build_client: impl Fn(reqwest::ClientBuilder) -> Result<reqwest::Client, E>
        + Send
        + Sync
        + 'static,
    ) -> Arc<dyn gateway_admin::ports::proxy::ProxyProbe> {
        Arc::new(proxy_probe::HttpProxyProbe::default().with_client_builder(build_client))
    }

    #[must_use]
    pub fn connection_lifecycle(&self) -> Arc<dyn ConnectionLifecycle> {
        self.connections.clone()
    }

    /// 报告文件日志写入或归档失败，避免将缺失日志误报为完整。
    #[must_use]
    pub fn logging_health_probe(&self) -> Arc<dyn HealthProbe> {
        self.log_guard.health_probe()
    }

    #[must_use]
    pub fn worker_health(&self) -> Arc<dyn WorkerHealthSource> {
        self.workers.health_source()
    }

    pub fn start_workers(
        &self,
        plan: Vec<WorkerContribution>,
        lease: Arc<dyn WorkerLeaderLeasePort>,
    ) -> Result<(), HostError> {
        self.workers.start(plan, lease)?;
        Ok(())
    }

    pub fn set_operational_diagnostics(
        &self,
        diagnostics: Arc<dyn gateway_core::diagnostics::OperationalDiagnostics>,
    ) {
        self.system.set_diagnostics(Arc::clone(&diagnostics));
        self.workers.set_operational_diagnostics(diagnostics);
    }

    /// 连接等待结束后，先让剩余执行交接写入，再关闭后台任务与托管出口。
    pub async fn serve(
        self,
        router: Router,
        shutdown_executions: impl Future<Output = ()>,
    ) -> Result<(), HostError> {
        let server = serve_router(
            router,
            &self.config.listen.host,
            self.config.listen.port,
            self.cancellation.clone(),
            Arc::clone(&self.connections),
            self.config.drain_timeout(),
        );
        let result = if let Some(slot) = &self.handoff {
            tokio::pin!(server);
            tokio::select! {
                result = &mut server => result.map_err(HostError::Serve),
                Err(error) = slot.supervise(&self.connections, &self.mihomo) => {
                    self.cancellation.cancel();
                    let _ = server.await;
                    Err(HostError::Handoff(error))
                }
            }
        } else {
            server.await.map_err(HostError::Serve)
        };
        self.cancellation.cancel();
        let budget = if self.connections.finishing() {
            Duration::from_secs(30)
        } else {
            self.config.worker_shutdown_timeout()
        };
        let started = tokio::time::Instant::now();
        // 即使下游阻塞，也至少保留一半后台预算给队列落盘和租约清理。
        let handoff = (budget / 2).min(Duration::from_secs(2));
        let incomplete = tokio::time::timeout(handoff, shutdown_executions)
            .await
            .is_err();
        if incomplete {
            tracing::warn!(target: "gateway_shutdown", "请求收尾超时，继续关闭后台任务");
        }
        self.workers
            .shutdown(budget.saturating_sub(started.elapsed()))
            .await;
        self.egress_cancellation.cancel();
        self.mihomo.shutdown().await;
        result?;
        if self.connections.finishing() && (incomplete || self.workers.incomplete_shutdown()) {
            return Err(HostError::IncompleteHandoff);
        }
        Ok(())
    }
}

impl Drop for HostBundle {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.egress_cancellation.cancel();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("handoff did not confirm completion of all pending writes")]
    IncompleteHandoff,
    #[error("invalid single-host deployment state")]
    Handoff(#[source] std::io::Error),
    #[error("managed proxy initialization failed; saved configuration retained")]
    Mihomo,
    #[error("notification delivery initialization failed")]
    Notifications,
    #[error(transparent)]
    Logging(#[from] logging::LogError),
    #[error(transparent)]
    Workers(#[from] workers::WorkerStartError),
    #[error(transparent)]
    Serve(#[from] serve::ServeError),
}
