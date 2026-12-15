//! 管理控制面的语义模型、用例与外部能力端口。
//!
//! 本 crate 不包含 HTTP wire、数据库实现或具体 Provider 实现。

use std::{fmt, path::Path, sync::Arc, time::Duration};

use gateway_core::{
    engine::probe::AccountProbe,
    routing::ProviderKind,
    runtime::SnapshotControl,
    task::{
        DaemonRestartPolicy, WorkerContribution, WorkerId, WorkerKind, WorkerRegistration,
        WorkerRunnable,
    },
    time::DeploymentTimeZone,
};
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;

pub mod backup;
pub mod model;
pub use use_case::peer_link::{PeerLinkError, PeerLinkService};
pub mod ports;
mod use_case;
mod workers;

pub use use_case::account_schedules::AccountScheduleService;
pub use use_case::account_templates::AccountTemplatesService;
pub use use_case::group_monitor::GroupMonitorService;
pub use use_case::import_tasks::ImportTasksService;
pub use use_case::native_credentials::NativeCredentialService;
pub use use_case::notifications::NotificationsService;
pub use use_case::quality_ops::next_run as next_quality_run;
pub use use_case::relogin::{ReloginBatchResult, ReloginList, ReloginService, ReloginView};
pub use use_case::request_capture::RequestCaptureService;
pub use use_case::user_agent::OutboundUserAgentService;
pub use use_case::{
    account_groups::AccountGroupService, accounts::AccountsService, auth::AuthService,
    backup::BackupService, client_distribution::ClientDistributionService,
    client_keys::ClientKeyService, egress::ProviderEgressService,
    observability::ObservabilityService, openai::OpenAiService, proxies::ProxiesService,
    settings::SettingsService, system::SystemService, xai::XaiService,
};

use model::{AdminError, AdminErrorKind};
use ports::{
    client_distribution::ClientDistributionResolver,
    provider::{ProviderAdmin, ProviderAdminError, ProviderAdminErrorKind, ProviderAdminRegistry},
    store::AdminStorePorts,
    system::SystemOperations,
};
use use_case::{
    account_groups::DefaultAccountGroupService, accounts::DefaultAccountsService,
    auth::DefaultAuthService, backup::DefaultBackupService,
    client_distribution::DefaultClientDistributionService, client_keys::DefaultClientKeyService,
    egress::DefaultProviderEgressService, observability::DefaultObservabilityService,
    openai::DefaultOpenAiService, settings::DefaultSettingsService, system::DefaultSystemService,
    xai::DefaultXaiService,
};

const OPENAI_PROVIDER_KIND: &str = "openai";
const XAI_PROVIDER_KIND: &str = "xai";
const MINIMUM_INITIAL_PASSWORD_BYTES: usize = 12;
const WEAK_INITIAL_PASSWORDS: &[&str] = &[
    "",
    "admin",
    "123456",
    "password",
    "changeme",
    "change-me",
    "replace-me",
    "codex-proxy-rs",
];

const BACKUP_WORKER_OWNER: &str = "backup";

/// 只用于首次幂等创建默认管理员的启动密码。
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct InitialAdminPassword(SecretString);

impl InitialAdminPassword {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(SecretString::from(value.into()))
    }

    fn expose(&self) -> &str {
        self.0.expose_secret()
    }
}

impl PartialEq for InitialAdminPassword {
    fn eq(&self, other: &Self) -> bool {
        self.expose() == other.expose()
    }
}

impl Eq for InitialAdminPassword {}

impl fmt::Debug for InitialAdminPassword {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("InitialAdminPassword([REDACTED])")
    }
}

/// 管理控制面的启动配置。
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdminConfig {
    pub session_ttl_minutes: u64,
    #[serde(default = "default_absolute_session_ttl_minutes")]
    pub session_absolute_ttl_minutes: u64,
    pub default_username: String,
    pub default_password: InitialAdminPassword,
}

fn default_absolute_session_ttl_minutes() -> u64 {
    30 * 24 * 60
}

impl AdminConfig {
    /// 校验 Admin-owned 字段；当前配置不含相对路径。
    ///
    /// # Errors
    ///
    /// 用户名、会话有效期或初始密码不满足安全约束时返回错误。
    pub fn resolve_and_validate(&mut self, _source_dir: &Path) -> Result<(), AdminConfigError> {
        if self.default_username.trim().is_empty()
            || self.default_username.chars().any(char::is_control)
        {
            return Err(AdminConfigError::InvalidField("admin.default_username"));
        }
        if self.session_ttl_minutes == 0 || i64::try_from(self.session_ttl_minutes).is_err() {
            return Err(AdminConfigError::InvalidField("admin.session_ttl_minutes"));
        }
        let password = self.default_password.expose().trim();
        if self.session_absolute_ttl_minutes == 0
            || i64::try_from(self.session_absolute_ttl_minutes).is_err()
        {
            return Err(AdminConfigError::InvalidField(
                "admin.session_absolute_ttl_minutes",
            ));
        }
        if password.len() < MINIMUM_INITIAL_PASSWORD_BYTES
            || password.contains('$')
            || WEAK_INITIAL_PASSWORDS.contains(&password.to_ascii_lowercase().as_str())
        {
            return Err(AdminConfigError::WeakInitialPassword);
        }
        Ok(())
    }
}

impl fmt::Debug for AdminConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminConfig")
            .field("session_ttl_minutes", &self.session_ttl_minutes)
            .field(
                "session_absolute_ttl_minutes",
                &self.session_absolute_ttl_minutes,
            )
            .field("default_username", &self.default_username)
            .field("default_password", &"[REDACTED]")
            .finish()
    }
}

/// Admin-owned 启动配置错误；不回显任何配置值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdminConfigError {
    #[error("配置字段 `{0}` 不合法")]
    InvalidField(&'static str),
    #[error("admin.default_password 不符合初始密码策略")]
    WeakInitialPassword,
}

/// API 持有的管理资源能力集合。
///
/// 字段全部私有；调用方经 accessor 直接调用能力，不需要命名内部 `use_case` 模块。
#[derive(Clone)]
pub struct AdminServices {
    peer_link: Arc<dyn PeerLinkService>,
    mihomo: Option<Arc<dyn ports::mihomo::MihomoManagement>>,
    quality_ops: Arc<use_case::quality_ops::QualityOpsService>,
    account_templates: Arc<dyn AccountTemplatesService>,
    group_monitor: Arc<dyn GroupMonitorService>,
    google_profiles: Arc<use_case::google_profiles::GoogleProfilesService>,
    relogin: Arc<dyn ReloginService>,
    request_capture: Arc<dyn RequestCaptureService>,
    log_cleanup: Arc<use_case::log_cleanup::LogCleanupService>,
    reset_credits: Arc<use_case::reset_credits::ResetCreditsService>,
    outbound_user_agent: Arc<dyn OutboundUserAgentService>,
    proxies: Arc<dyn ProxiesService>,
    egress: Arc<dyn ProviderEgressService>,
    auth: Arc<dyn AuthService>,
    accounts: Arc<dyn AccountsService>,
    account_groups: Arc<dyn AccountGroupService>,
    account_schedules: Arc<AccountScheduleService>,
    client_keys: Arc<dyn ClientKeyService>,
    client_distribution: Arc<dyn ClientDistributionService>,
    observability: Arc<dyn ObservabilityService>,
    settings: Arc<dyn SettingsService>,
    system: Arc<dyn SystemService>,
    openai: Arc<dyn OpenAiService>,
    xai: Arc<dyn XaiService>,
    antigravity: Option<Arc<dyn NativeCredentialService>>,
    import_tasks: Arc<dyn ImportTasksService>,
    backups: Arc<dyn BackupService>,
    notifications: Arc<dyn NotificationsService>,
}

impl AdminServices {
    pub fn peer_link(&self) -> &dyn PeerLinkService {
        self.peer_link.as_ref()
    }
    #[must_use]
    pub fn reset_credits(&self) -> &use_case::reset_credits::ResetCreditsService {
        &self.reset_credits
    }
    #[must_use]
    pub fn google_profiles(&self) -> &use_case::google_profiles::GoogleProfilesService {
        &self.google_profiles
    }

    #[must_use]
    pub fn log_cleanup(&self) -> &use_case::log_cleanup::LogCleanupService {
        &self.log_cleanup
    }
    #[must_use]
    pub fn mihomo(&self) -> Option<&dyn ports::mihomo::MihomoManagement> {
        self.mihomo.as_deref()
    }

    #[must_use]
    pub fn with_mihomo(mut self, mihomo: Arc<dyn ports::mihomo::MihomoManagement>) -> Self {
        self.mihomo = Some(mihomo);
        self
    }

    #[must_use]
    pub fn quality_ops(&self) -> &use_case::quality_ops::QualityOpsService {
        self.quality_ops.as_ref()
    }
    #[must_use]
    pub fn request_capture(&self) -> &dyn RequestCaptureService {
        self.request_capture.as_ref()
    }

    #[must_use]
    pub fn account_templates(&self) -> &dyn AccountTemplatesService {
        self.account_templates.as_ref()
    }

    #[must_use]
    pub fn import_tasks(&self) -> &dyn ImportTasksService {
        self.import_tasks.as_ref()
    }

    #[must_use]
    pub fn group_monitor(&self) -> &dyn GroupMonitorService {
        self.group_monitor.as_ref()
    }

    #[must_use]
    pub fn relogin(&self) -> &dyn ReloginService {
        self.relogin.as_ref()
    }
    #[must_use]
    pub fn outbound_user_agent(&self) -> &dyn OutboundUserAgentService {
        self.outbound_user_agent.as_ref()
    }

    #[must_use]
    pub fn egress(&self) -> &dyn ProviderEgressService {
        self.egress.as_ref()
    }

    #[must_use]
    pub fn proxies(&self) -> &dyn ProxiesService {
        self.proxies.as_ref()
    }

    #[must_use]
    pub fn auth(&self) -> &dyn AuthService {
        self.auth.as_ref()
    }

    #[must_use]
    pub fn accounts(&self) -> &dyn AccountsService {
        self.accounts.as_ref()
    }

    #[must_use]
    pub fn account_schedules(&self) -> &AccountScheduleService {
        self.account_schedules.as_ref()
    }

    #[must_use]
    pub fn account_groups(&self) -> &dyn AccountGroupService {
        self.account_groups.as_ref()
    }

    #[must_use]
    pub fn client_keys(&self) -> &dyn ClientKeyService {
        self.client_keys.as_ref()
    }

    #[must_use]
    pub fn client_distribution(&self) -> &dyn ClientDistributionService {
        self.client_distribution.as_ref()
    }

    #[must_use]
    pub fn observability(&self) -> &dyn ObservabilityService {
        self.observability.as_ref()
    }

    #[must_use]
    pub fn settings(&self) -> &dyn SettingsService {
        self.settings.as_ref()
    }

    #[must_use]
    pub fn system(&self) -> &dyn SystemService {
        self.system.as_ref()
    }

    #[must_use]
    pub fn openai(&self) -> &dyn OpenAiService {
        self.openai.as_ref()
    }

    #[must_use]
    pub fn xai(&self) -> &dyn XaiService {
        self.xai.as_ref()
    }

    pub fn antigravity(&self) -> Result<&dyn NativeCredentialService, AdminError> {
        self.antigravity
            .as_deref()
            .ok_or_else(|| AdminError::invalid("Antigravity provider is unavailable"))
    }

    #[must_use]
    pub fn backups(&self) -> &dyn BackupService {
        self.backups.as_ref()
    }

    #[must_use]
    pub fn notifications(&self) -> &dyn NotificationsService {
        self.notifications.as_ref()
    }
}

/// Admin 初始化完成后的封闭能力包。
pub struct AdminBundle {
    services: AdminServices,
    worker_contributions: Vec<WorkerContribution>,
}

impl AdminBundle {
    #[must_use]
    pub fn services(&self) -> AdminServices {
        self.services.clone()
    }

    /// 取出 Admin Worker 贡献；只能调用一次，与其它 Bundle 的贡献一并交给 Host。
    pub fn take_worker_contributions(&mut self) -> Vec<WorkerContribution> {
        std::mem::take(&mut self.worker_contributions)
    }
}

/// 校验配置、建立动态 Provider 注册表并完成默认管理员幂等初始化。
///
/// # Errors
///
/// 配置非法、Provider 注册冲突/缺失或默认管理员初始化失败时返回错误。
#[expect(clippy::too_many_arguments)]
pub async fn initialize(
    config: AdminConfig,
    store: AdminStorePorts,
    providers: Vec<Arc<dyn ProviderAdmin>>,
    snapshot: Arc<dyn SnapshotControl>,
    published_snapshot: gateway_core::runtime::RuntimeSnapshotHandle,
    probes: (Arc<dyn AccountProbe>, Arc<dyn ports::proxy::ProxyProbe>),
    client_distribution: Arc<dyn ClientDistributionResolver>,
    pricing_source: Arc<dyn ports::pricing::PricingSource>,
    host_operations: (
        Arc<dyn SystemOperations>,
        Arc<dyn ports::notification::NotificationDelivery>,
    ),
) -> Result<AdminBundle, AdminError> {
    initialize_with_timezone(
        config,
        store,
        providers,
        snapshot,
        published_snapshot,
        probes,
        client_distribution,
        pricing_source,
        host_operations,
        DeploymentTimeZone::default(),
    )
    .await
}

/// 使用部署时区初始化管理控制面；绝对时间字段仍由各 Store 按 UTC 保存。
#[expect(clippy::too_many_arguments)]
pub async fn initialize_with_timezone(
    mut config: AdminConfig,
    store: AdminStorePorts,
    providers: Vec<Arc<dyn ProviderAdmin>>,
    snapshot: Arc<dyn SnapshotControl>,
    published_snapshot: gateway_core::runtime::RuntimeSnapshotHandle,
    probes: (Arc<dyn AccountProbe>, Arc<dyn ports::proxy::ProxyProbe>),
    client_distribution: Arc<dyn ClientDistributionResolver>,
    pricing_source: Arc<dyn ports::pricing::PricingSource>,
    host_operations: (
        Arc<dyn SystemOperations>,
        Arc<dyn ports::notification::NotificationDelivery>,
    ),
    timezone: DeploymentTimeZone,
) -> Result<AdminBundle, AdminError> {
    let (system, notification_delivery) = host_operations;
    let (probe, proxy_probe) = probes;
    config
        .resolve_and_validate(Path::new("."))
        .map_err(|error| AdminError::invalid(error.to_string()))?;
    let provider_kinds = providers
        .iter()
        .map(|provider| provider.provider_kind().clone())
        .collect();
    let registry = ProviderAdminRegistry::new(providers).map_err(map_provider_registry_error)?;
    let openai = registry
        .require(&provider_kind(OPENAI_PROVIDER_KIND)?)
        .map_err(map_provider_registry_error)?;
    let openai_quota_overdraft = openai.clone();
    let xai = registry
        .require(&provider_kind(XAI_PROVIDER_KIND)?)
        .map_err(map_provider_registry_error)?;

    let auth = Arc::new(DefaultAuthService::new(
        config.default_username,
        config.session_ttl_minutes,
        config.session_absolute_ttl_minutes,
        store.auth(),
    ));
    auth.ensure_default_admin(config.default_password.expose())
        .await?;
    let quality_ops = Arc::new(use_case::quality_ops::QualityOpsService::new(
        store.quality_ops(),
        store.accounts(),
        store.account_groups(),
        store.account_runtime(),
        registry.clone(),
        probe.clone(),
    ));

    let accounts = Arc::new(
        DefaultAccountsService::new(
            store.accounts(),
            store.account_runtime(),
            store.settings(),
            registry.clone(),
            snapshot.clone(),
            probe.clone(),
        )
        .with_timezone(timezone)
        .with_published(published_snapshot.clone())
        .with_reset_store(store.reset_credits())
        .with_relogin_store(store.relogin()),
    );
    let reset_credits = Arc::new(use_case::reset_credits::ResetCreditsService {
        accounts: accounts.clone(),
        store: store.reset_credits(),
    });
    let backup_ports = store.backup();
    let backups = Arc::new(DefaultBackupService::new(
        backup_ports.repository(),
        backup_ports.object_store(),
        store.auth(),
        snapshot.clone(),
    ));
    let backup_task = backup::task::BackupTask::new(
        backup_ports.repository(),
        backup_ports.dump(),
        backup_ports.object_store(),
    );
    let outbound_user_agent = Arc::new(use_case::user_agent::DefaultOutboundUserAgentService::new(
        store.settings(),
        registry.clone(),
        snapshot.clone(),
    ));
    let notifications = Arc::new(use_case::notifications::DefaultNotificationsService::new(
        store.settings(),
        store.account_groups(),
        notification_delivery,
    ));
    let group_monitor = Arc::new(use_case::group_monitor::DefaultGroupMonitorService::new(
        store.account_groups(),
        store.account_runtime(),
        accounts.clone(),
        notifications.clone(),
    ));
    let openai_service = Arc::new(DefaultOpenAiService::new(
        openai.clone(),
        store.accounts(),
        store.proxies(),
        snapshot.clone(),
    ));
    let account_templates = Arc::new(
        use_case::account_templates::DefaultAccountTemplatesService::new(
            store.relogin(),
            accounts.clone(),
        ),
    );
    let relogin = Arc::new(
        use_case::relogin::DefaultReloginService::new(
            &store,
            openai,
            openai_service.clone(),
            snapshot.clone(),
            account_templates.clone(),
        )
        .with_quality_ops(quality_ops.clone()),
    );
    let xai_service = Arc::new(DefaultXaiService::new(
        xai,
        store.accounts(),
        store.proxies(),
        snapshot.clone(),
    ));
    let antigravity_service =
        registry
            .require(&provider_kind("antigravity")?)
            .ok()
            .map(|provider| {
                Arc::new(
                    use_case::native_credentials::DefaultNativeCredentialService::new(
                        provider,
                        store.accounts(),
                        store.proxies(),
                        snapshot.clone(),
                    ),
                ) as Arc<dyn NativeCredentialService>
            });
    let import_tasks = use_case::import_tasks::DefaultImportTasksService::new_with_quality_ops(
        openai_service.clone(),
        xai_service.clone(),
        antigravity_service.clone(),
        Some(quality_ops.clone()),
    );
    let import_task = use_case::import_tasks::ImportTaskWorker(import_tasks.clone());
    let error_protection = Arc::new(use_case::error_protection::ErrorProtectionRecoveryService {
        accounts: store.accounts(),
        runtime: store.account_runtime(),
        settings: store.settings(),
        providers: registry.clone(),
        probe: probe.clone(),
    });
    let codex_quota_overdraft = Arc::new(
        use_case::codex_quota_overdraft::CodexQuotaOverdraftService {
            accounts: store.accounts(),
            provider: openai_quota_overdraft,
            probe,
        },
    );
    let services = AdminServices {
        account_schedules: Arc::new(AccountScheduleService {
            timezone,
            providers: registry.clone(),
            store: store.schedules(),
            snapshot: snapshot.clone(),
        }),
        mihomo: None,
        quality_ops: quality_ops.clone(),
        account_templates,
        group_monitor: group_monitor.clone(),
        google_profiles: Arc::new(use_case::google_profiles::GoogleProfilesService(
            store.google_profiles(),
        )),
        relogin: relogin.clone(),
        request_capture: Arc::new(use_case::request_capture::DefaultRequestCaptureService(
            store.request_capture(),
        )),
        log_cleanup: Arc::new(use_case::log_cleanup::LogCleanupService(
            store.log_cleanup(),
        )),
        reset_credits: reset_credits.clone(),
        outbound_user_agent: outbound_user_agent.clone(),
        egress: Arc::new(DefaultProviderEgressService::new(
            store.egress(),
            registry.clone(),
            snapshot.clone(),
        )),
        proxies: Arc::new(use_case::proxies::DefaultProxiesService::new(
            store.proxies(),
            proxy_probe,
            snapshot.clone(),
            registry.clone(),
        )),
        auth,
        accounts,
        account_groups: Arc::new(DefaultAccountGroupService::new(
            store.account_groups(),
            store.account_runtime(),
            snapshot.clone(),
            published_snapshot,
        )),
        client_keys: Arc::new(DefaultClientKeyService::new(
            store.client_keys(),
            snapshot.clone(),
            registry.clone(),
        )),
        peer_link: Arc::new(use_case::peer_link::DefaultPeerLinkService::new(
            store.client_keys(),
            store.accounts(),
            store.account_runtime(),
            registry.clone(),
        )),
        client_distribution: Arc::new(DefaultClientDistributionService::new(client_distribution)),
        observability: Arc::new(DefaultObservabilityService::new_with_timezone(
            store.observability(),
            store.accounts(),
            store.settings(),
            registry.clone(),
            timezone,
        )),
        settings: Arc::new(DefaultSettingsService::new(
            store.settings(),
            snapshot.clone(),
            registry,
            pricing_source,
        )),
        system: Arc::new(DefaultSystemService::new(system)),
        openai: openai_service,
        xai: xai_service,
        antigravity: antigravity_service,
        import_tasks,
        backups,
        notifications: notifications.clone(),
    };
    let mut worker_contributions = backup_worker_contribution(backup_task)?;
    let id = WorkerId::try_new(WorkerKind::AccountImport, "admin")
        .map_err(|_| AdminError::internal("Import worker ID is invalid"))?;
    let restart = DaemonRestartPolicy::try_new(Duration::from_secs(1), Duration::from_secs(60))
        .map_err(|_| AdminError::internal("Import worker restart policy is invalid"))?;
    let registration = WorkerRegistration::try_new(
        id,
        WorkerRunnable::Daemon {
            restart,
            task: Box::new(import_task),
        },
    )
    .map_err(|_| AdminError::internal("Import worker registration is invalid"))?;
    worker_contributions.push(WorkerContribution::Registration(registration));
    if store.relogin().is_some() {
        worker_contributions.push(use_case::relogin::mail_worker::contribution(
            relogin.clone(),
        )?);
        worker_contributions.push(use_case::relogin::contribution(relogin)?);
    }
    worker_contributions.push(workers::user_agent_reconciliation(
        outbound_user_agent,
        provider_kinds,
    )?);
    worker_contributions.push(workers::group_monitor::contribution(group_monitor)?);
    worker_contributions.push(workers::quality_ops::contribution(quality_ops)?);
    worker_contributions.push(workers::codex_quota_overdraft::contribution(
        codex_quota_overdraft,
    )?);
    worker_contributions.push(workers::error_protection::contribution(error_protection)?);
    worker_contributions.push(workers::reset_credits::contribution(reset_credits)?);
    worker_contributions.push(workers::notifications::contribution(notifications)?);
    Ok(AdminBundle {
        services,
        worker_contributions,
    })
}

/// Backup Worker 注册：单个可取消 Daemon，owner 固定为 `backup`。
fn backup_worker_contribution(
    task: backup::task::BackupTask,
) -> Result<Vec<WorkerContribution>, AdminError> {
    let id = WorkerId::try_new(WorkerKind::Backup, BACKUP_WORKER_OWNER)
        .map_err(|_| AdminError::internal("备份 Worker ID 不合法"))?;
    let restart = DaemonRestartPolicy::try_new(Duration::from_secs(1), Duration::from_secs(60))
        .map_err(|_| AdminError::internal("备份 Worker 重启策略不合法"))?;
    let registration = WorkerRegistration::try_new(
        id,
        WorkerRunnable::Daemon {
            restart,
            task: Box::new(task),
        },
    )
    .map_err(|_| AdminError::internal("备份 Worker 注册信息不合法"))?;
    Ok(vec![WorkerContribution::Registration(registration)])
}

fn provider_kind(value: &'static str) -> Result<ProviderKind, AdminError> {
    ProviderKind::new(value).map_err(|_| AdminError::internal("内置 Provider 类型不合法"))
}

fn map_provider_registry_error(error: ProviderAdminError) -> AdminError {
    let kind = match error.kind() {
        ProviderAdminErrorKind::Invalid | ProviderAdminErrorKind::Unsupported => {
            AdminErrorKind::Invalid
        }
        ProviderAdminErrorKind::NotFound => AdminErrorKind::NotFound,
        ProviderAdminErrorKind::Conflict => AdminErrorKind::Conflict,
        ProviderAdminErrorKind::Ambiguous => AdminErrorKind::UpstreamResultUnknown,
        ProviderAdminErrorKind::Unavailable | ProviderAdminErrorKind::CredentialRefreshRequired => {
            AdminErrorKind::Unavailable
        }
        ProviderAdminErrorKind::BadGateway => AdminErrorKind::BadGateway,
        ProviderAdminErrorKind::Internal => AdminErrorKind::Internal,
    };
    AdminError::new(kind, "Provider 注册表初始化失败")
}

pub use use_case::observability::ProviderUsageBillingProjector;
