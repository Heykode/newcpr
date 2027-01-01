//! 完成连接、迁移与 hydration 的 Store 能力集合与启动屏障。

use gateway_core::account::ProviderAccountStore;
use gateway_core::provider_ports::ProviderCooldownPort;

use super::*;

/// 已完成连接、迁移与 hydration 的 Store 能力集合。
pub struct StoreBundle {
    budget: Arc<postgres::BufferedClientBudgetStore>,
    runtime_settings: postgres::PgRuntimeSettingsRepository,
    request_analytics: postgres::PgRequestAnalyticsRepository,
    admin_ports: AdminStorePorts,
    core_ports: CoreStorePorts,
    operational_diagnostics: Arc<dyn gateway_core::diagnostics::OperationalDiagnostics>,
    provider_ports: ProviderStorePorts,
    worker_leader_lease: Arc<dyn WorkerLeaderLeasePort>,
    health_probes: Vec<Arc<dyn HealthProbe>>,
    worker_contributions: Vec<WorkerContribution>,
}

impl StoreBundle {
    pub fn charge_handoff(&self) -> impl Fn(bool) -> std::io::Result<()> + Send + Sync + use<> {
        let budget = Arc::clone(&self.budget);
        move |sharing| budget.share_pending(sharing)
    }

    pub async fn import_legacy_openai_settings(
        &self,
        residency: Option<String>,
        routing: Option<String>,
        pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
    ) -> StoreResult<()> {
        self.runtime_settings
            .import_legacy_openai_settings(residency, routing, pool)
            .await
    }

    pub fn request_analytics_worker(
        &self,
        projector: Arc<dyn gateway_admin::ports::store::UsageBillingProjector>,
    ) -> StoreResult<WorkerContribution> {
        workers::request_analytics_worker(
            self.request_analytics
                .clone()
                .with_billing_projector(projector),
        )
    }

    pub fn operational_diagnostics(
        &self,
    ) -> Arc<dyn gateway_core::diagnostics::OperationalDiagnostics> {
        self.operational_diagnostics.clone()
    }

    #[must_use]
    pub fn admin_ports(&self) -> AdminStorePorts {
        self.admin_ports.clone()
    }

    #[must_use]
    pub fn core_ports(&self) -> CoreStorePorts {
        self.core_ports.clone()
    }

    #[must_use]
    pub fn provider_ports(&self) -> ProviderStorePorts {
        self.provider_ports.clone()
    }

    #[must_use]
    pub fn worker_leader_lease(&self) -> Arc<dyn WorkerLeaderLeasePort> {
        Arc::clone(&self.worker_leader_lease)
    }

    #[must_use]
    pub fn health_probes(&self) -> Vec<Arc<dyn HealthProbe>> {
        self.health_probes.clone()
    }

    pub fn take_worker_contributions(&mut self) -> Vec<WorkerContribution> {
        std::mem::take(&mut self.worker_contributions)
    }
}

/// 在返回 Bundle 前完成全部 Store 启动屏障。
pub async fn initialize(mut config: StoreConfig) -> StoreResult<StoreBundle> {
    const REDIS_NAMESPACE: &str = "codex-proxy-rs";

    config.validate_resolved()?;
    if optional_environment_value("CPR_CLUSTER_ID")?.is_some() {
        return Err(StoreError::InvalidData {
            entity: "deployment",
            message: "standalone mode cannot use CPR_CLUSTER_ID".to_owned(),
        });
    }
    let pool = postgres::connect_standalone(
        &config.database_url()?,
        config.pool,
        config.handoff.is_some(),
    )
    .await?;
    let observability_query_budget = postgres::ObservabilityQueryBudget::for_store(config.pool)?;
    let request_analytics = postgres::PgRequestAnalyticsRepository::new(
        pool.clone(),
        observability_query_budget.clone(),
    )
    .with_projection_work_mem_mb(config.pool.analytics_projection_work_mem_mb);
    let redis_client = ::redis::Client::open(config.redis_url()?)
        .map_err(|error| redis_unavailable("create Redis client").with_source(error))?;
    let redis_connection = redis_client
        .get_connection_manager()
        .await
        .map_err(|error| redis_unavailable("connect Redis manager").with_source(error))?;

    let cooldowns = Arc::new(redis::RedisCredentialCooldownRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?);
    let provider_accounts = Arc::new(
        postgres::PgProviderAccountRepository::new(pool.clone())
            .with_standby(config.standby)
            .with_error_protection(cooldowns.clone()),
    );
    let account_store: Arc<dyn ProviderAccountStore> = provider_accounts.clone();

    let credential_leases =
        redis::RedisCredentialLeaseRepository::new(redis_connection.clone(), REDIS_NAMESPACE)?;
    let client_admissions =
        redis::RedisClientAdmissionRepository::new(redis_connection.clone(), REDIS_NAMESPACE)?;
    let admin_account_runtime = Arc::new(redis::RedisAdminAccountRuntimeStore::new(
        cooldowns.as_ref().clone(),
        credential_leases.clone(),
        client_admissions.clone(),
    ));
    let (provider_leases, capacity_wait_cleanup_writer) =
        redis::RedisProviderLeaseCoordinator::new(credential_leases.clone());
    let provider_leases = Arc::new(provider_leases);
    let provider_session_affinity = Arc::new(redis::RedisProviderSessionAffinityRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?);
    let credential_state = Arc::new(redis::RedisCredentialStateRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?);
    let artifact_profiles = Arc::new(redis::RedisProviderArtifactProfileRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?);
    let runtime_policy = Arc::new(postgres::PgRuntimeSettingsRepository::new(pool.clone()));
    let oauth_pending = Arc::new(redis::RedisOAuthPendingFlowRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?);

    let capture = request_capture::CaptureManager::open_for_deployment(
        pool.clone(),
        config
            .backup_staging_dir()
            .with_file_name("request-captures"),
        config.owner.clone(),
    )
    .await;
    let capture = match capture {
        Ok(capture) => Some(capture),
        Err(_) if config.handoff.is_some() => {
            return Err(postgres_unavailable("handoff request capture"));
        }
        Err(_) => {
            tracing::warn!("request capture unavailable; ordinary gateway remains enabled");
            None
        }
    };

    let log_cleanup = Arc::new(
        postgres::PgLogCleanupStore::new(
            pool.clone(),
            config.log_files.clone(),
            capture.as_ref().map(|(manager, _)| manager.clone()),
        )
        .with_query_budget(observability_query_budget.clone()),
    );
    let mut admin_ports = AdminStorePorts::new(
        AdminAccountStorePorts::new(
            Arc::new(postgres::PgAdminAccountStore::with_repository(
                pool.clone(),
                (*provider_accounts).clone(),
                Some(Arc::clone(&cooldowns) as Arc<dyn ProviderCooldownPort>),
                observability_query_budget.clone(),
            )),
            admin_account_runtime,
            Arc::new(
                postgres::PgAccountGroupRepository::new(pool.clone())
                    .with_query_budget(observability_query_budget.clone()),
            ),
            Arc::new(postgres::PgProxyRepository::new(pool.clone())),
        ),
        Arc::new(AdminAuthStoreAdapter {
            standby: config.standby,
            security: postgres::PgAdminSecurityAuditRepository::new(pool.clone()),
            control_plane: postgres::PgControlPlaneRepository::new(pool.clone()),
            state: redis::RedisAdminAuthStateRepository::new(
                redis_connection.clone(),
                REDIS_NAMESPACE,
            )?,
        }),
        Arc::new(postgres::PgAdminClientKeyStore::new(pool.clone())),
        Arc::new(redis::RedisQueueStore::new(
            credential_leases.clone(),
            client_admissions.clone(),
        )),
        Arc::new(
            postgres::PgAdminObservabilityStore::new(
                pool.clone(),
                Some(credential_leases.clone()),
                Some(Arc::clone(&cooldowns) as Arc<dyn ProviderCooldownPort>),
                observability_query_budget.clone(),
            )
            .with_timezone(config.timezone),
        ),
        Arc::new(AdminSettingsStoreAdapter {
            control_plane: postgres::PgControlPlaneRepository::new(pool.clone()),
            notifications: postgres::PgNotificationRepository::new(pool.clone()),
        }),
        backup_ports(pool.clone(), &config, observability_query_budget.clone())?,
        Arc::new(postgres::PgMigrationStore(pool.clone())),
    )
    .with_schedules(Arc::new(postgres::account_schedules::PgScheduleStore(
        pool.clone(),
    )))
    .with_log_cleanup(log_cleanup.clone())
    .with_reset_credits(Arc::new(postgres::PgResetCreditsStore(pool.clone())))
    .with_quality_ops(Arc::new(postgres::quality_ops::PgQualityOpsStore::new(
        pool.clone(),
    )))
    .with_relogin(Arc::new(postgres::PgReloginStore::new(pool.clone())))
    .with_google_profiles(Arc::new(postgres::PgGoogleProfilesStore::new(pool.clone())))
    .with_egress(Arc::new(postgres::PgProviderEgressRepository::new(
        pool.clone(),
    )));
    if let Some((captures, _)) = &capture {
        admin_ports = admin_ports.with_request_capture(captures.clone());
    }

    let execution_repository = Arc::new(
        postgres::PgExecutionStore::new(pool.clone()).with_query_budget(observability_query_budget),
    );
    let (execution, execution_writer) =
        postgres::BufferedExecutionStore::new(Arc::clone(&execution_repository));
    let execution = Arc::new(execution);
    let operational_diagnostics = Arc::new(gateway_core::diagnostics::ExecutionDiagnostics(
        execution.clone(),
    ));
    let (client_key_usage, client_key_usage_writer) =
        postgres::PgClientApiKeyUsageSink::new(pool.clone());
    let budget_store = postgres::PgClientBudgetStore::new(pool.clone());
    let (budget, budget_writer) = if let Some(state) = &config.handoff {
        postgres::BufferedClientBudgetStore::for_handoff(
            budget_store,
            operational_diagnostics.clone(),
            state,
            config.standby,
        )
        .map_err(|error| postgres_unavailable("open pending handoff charges").with_source(error))?
    } else {
        postgres::BufferedClientBudgetStore::new(budget_store, operational_diagnostics.clone())
    };
    let admissions: Arc<dyn gateway_core::engine::admission::ClientAdmissionPort> =
        Arc::new(client_admissions);
    let circuits: Arc<dyn gateway_core::engine::execution::ProviderCircuitPort> =
        Arc::new(redis::RedisProviderCircuitRepository::new(
            redis_connection.clone(),
            REDIS_NAMESPACE,
            gateway_core::engine::execution::ProviderCircuitPolicy::default(),
        )?);
    // Continuation affinity 是下一轮请求的路由事实，Core 必须直接等待 Redis 确认。
    let continuation: Arc<dyn gateway_core::engine::continuation::NativeContinuationPort> =
        Arc::new(redis::RedisNativeContinuationRepository::new(
            redis_connection.clone(),
            REDIS_NAMESPACE,
        )?);
    let (admissions, admission_release_writer) =
        redis::BufferedClientAdmissionPort::new(admissions);
    let (circuits, circuit_feedback_writer) = redis::BufferedProviderCircuitPort::new(circuits);
    let budget = Arc::new(budget);
    let mut core_ports = CoreStorePorts::new(
        execution,
        (
            Arc::new(admissions),
            Arc::new(postgres::PgClientAdmissionRecoveryRepository::new(
                pool.clone(),
            )),
        ),
        Arc::new(circuits),
        continuation,
        (
            Arc::new(
                postgres::PgRuntimeSnapshotRepository::new(pool.clone())
                    .with_timezone(config.timezone),
            ),
            Arc::new(redis::RedisRuntimeChangeRepository::new(
                redis_client,
                redis_connection.clone(),
                REDIS_NAMESPACE,
            )?),
        ),
        Arc::new(client_key_usage),
    )
    .with_account_error_protection(cooldowns.clone())
    .with_standby(config.standby)
    .with_budget(budget.clone())
    .with_session_protection(Arc::new(redis::RedisSessionProtectionRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?))
    .with_client_retry(Arc::new(redis::RedisClientRetryRepository::new(
        redis_connection.clone(),
        REDIS_NAMESPACE,
    )?));
    if let Some((captures, _)) = &capture {
        core_ports = core_ports.with_captures(captures.clone());
    }

    let provider_ports = ProviderStorePorts::new(
        account_store,
        provider_leases,
        provider_session_affinity,
        Arc::new(redis::RedisProviderSessionExclusionRepository::new(
            redis_connection.clone(),
            REDIS_NAMESPACE,
        )?),
        credential_state.clone(),
        artifact_profiles,
        credential_state,
        cooldowns,
        runtime_policy,
        oauth_pending,
    )
    .with_turn_states(Arc::new(postgres::PgProviderTurnStateRepository::new(
        pool.clone(),
    )))
    .with_egress(Arc::new(postgres::PgProviderEgressRepository::new(
        pool.clone(),
    )));
    let recent_requests = {
        let persistence = gateway_core::engine::RecentRequestPersistence::new(
            provider_ports.account_feedback(),
            Arc::new(redis::RedisRecentRequestRepository::new(
                redis_connection.clone(),
                REDIS_NAMESPACE,
            )?),
        );
        if let Err(error) = persistence.restore().await {
            tracing::warn!(%error, "近期请求统计恢复失败，将重新积累");
        }
        Some(persistence)
    };
    let worker_leader_lease = Arc::new(redis::worker_lease::RedisWorkerLeaderLeasePort::new(
        credential_leases,
    ));
    let health_probes: Vec<Arc<dyn HealthProbe>> = vec![
        Arc::new(PostgresHealthProbe::new(
            pool.clone(),
            config.pool.max_connections,
        )),
        Arc::new(RedisHealthProbe {
            connection: redis_connection,
        }),
    ];
    let mut worker_contributions = store_worker_contributions(
        execution_repository,
        execution_writer,
        (client_key_usage_writer, budget_writer),
        admission_release_writer,
        circuit_feedback_writer,
        capacity_wait_cleanup_writer,
        (log_cleanup, recent_requests),
    )?;
    if let Some((_, capture_writer)) = capture {
        worker_contributions.push(WorkerContribution::Registration(
            WorkerRegistration::try_new(
                WorkerId::try_new(WorkerKind::OpsFlush, "request_capture")
                    .map_err(worker_definition_error)?,
                WorkerRunnable::Daemon {
                    restart: DaemonRestartPolicy::try_new(
                        Duration::from_secs(1),
                        Duration::from_secs(60),
                    )
                    .map_err(worker_definition_error)?,
                    task: Box::new(capture_writer),
                },
            )
            .map_err(worker_definition_error)?,
        ));
    }
    Ok(StoreBundle {
        budget,
        runtime_settings: postgres::PgRuntimeSettingsRepository::new(pool.clone()),
        request_analytics,
        operational_diagnostics,
        admin_ports,
        core_ports,
        provider_ports,
        worker_leader_lease,
        health_probes,
        worker_contributions,
    })
}

/// 构造备份控制面的仓储、导出器与对象存储适配器。
pub(crate) fn backup_ports(
    pool: sqlx::PgPool,
    config: &StoreConfig,
    budget: postgres::ObservabilityQueryBudget,
) -> StoreResult<BackupStorePorts> {
    let staging = Arc::new(backup::staging::StagingArea::open(
        config.backup_staging_dir().to_path_buf(),
        backup::staging::DEFAULT_MAX_ARCHIVE_BYTES,
    )?);
    let repository = Arc::new(postgres::PgBackupRepository::new(pool.clone()));
    let dump = Arc::new(backup::pg_dump::PgDumpAdapter::new(
        staging,
        config.database.url.clone(),
        config.database.password.clone(),
        pool,
        budget,
    ));
    let object_store = Arc::new(backup::s3::S3ObjectStoreAdapter::new());
    Ok(BackupStorePorts::new(repository, dump, object_store))
}
