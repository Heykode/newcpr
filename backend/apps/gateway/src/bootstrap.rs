//! 网关唯一组合根：加载包级配置并连接各 Bundle。

use gateway_core::engine::provider::{ProviderRegistry, RegistryError};
use gateway_core::runtime::RequestTuningHandle;
use gateway_host::{ConfigError, HostConfig, LoadableConfig};
use serde::Deserialize;

const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Deserialize)]
struct MigrationJob {
    schema_version: u32,
    store: gateway_store::MigrationConfig,
}

impl LoadableConfig for MigrationJob {
    fn resolve_and_validate(&mut self, _: &std::path::Path) -> Result<(), ConfigError> {
        validate_schema(self.schema_version)
    }
}

pub fn migration_config() -> Result<gateway_store::MigrationConfig, ConfigError> {
    Ok(gateway_host::load_config::<MigrationJob>()?.store)
}

fn validate_schema(version: u32) -> Result<(), ConfigError> {
    if version != CONFIG_SCHEMA_VERSION {
        return Err(ConfigError::InvalidField("schema_version"));
    }
    Ok(())
}

/// 顶层配置只组合各包拥有的配置段，不解释任何业务字段。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    schema_version: u32,
    host: HostConfig,
    store: gateway_store::StoreConfig,
    admin: gateway_admin::AdminConfig,
    api: gateway_api::ApiConfig,
    openai: provider_openai::OpenAiConfig,
    xai: provider_xai::XaiConfig,
    antigravity: Option<provider_antigravity::AntigravityConfig>,
    #[serde(default, rename = "services")]
    _compose_services: Option<serde::de::IgnoredAny>,
}

impl LoadableConfig for GatewayConfig {
    const RETIRED_FIELDS: &'static [&'static [&'static str]] = &[
        &["openai", "tls"],
        &["openai", "fingerprint"],
        &["host", "logging", "file", "max_files"],
    ];

    fn resolve_and_validate(&mut self, source_dir: &std::path::Path) -> Result<(), ConfigError> {
        validate_schema(self.schema_version)?;
        self.api
            .resolve_and_validate(source_dir)
            .map_err(|_| ConfigError::InvalidField("api"))?;
        self.host
            .resolve_and_validate(source_dir, &self.api.asset_directory)?;
        let runtime_data_dir = self.host.runtime_data_dir().to_path_buf();
        self.store
            .resolve_and_validate(&runtime_data_dir)
            .map_err(|_| ConfigError::InvalidField("store"))?;
        self.admin
            .resolve_and_validate(source_dir)
            .map_err(|_| ConfigError::InvalidField("admin"))?;
        self.openai
            .resolve_and_validate(&runtime_data_dir)
            .map_err(|_| ConfigError::InvalidField("openai"))?;
        self.xai
            .resolve_and_validate(source_dir)
            .map_err(|_| ConfigError::InvalidField("xai"))?;
        Ok(())
    }
}

/// 按冻结顺序初始化全部 Bundle，并把进程阻塞权交给 Host。
pub async fn run() -> Result<(), BootstrapError> {
    let config = gateway_host::load_config::<GatewayConfig>()?;
    let GatewayConfig {
        schema_version: _,
        host,
        store,
        admin,
        api,
        openai,
        xai,
        antigravity,
        _compose_services: _,
    } = config;
    let timezone = host.timezone;

    let host = gateway_host::initialize_with_proxy_client_builder(
        host,
        provider_openai::build_reqwest_client_with_custom_ca,
    )
    .await?;
    host.report_startup_ready("Host");
    let mut store = gateway_store::initialize(
        store
            .with_handoff(host.handoff_state(), host.handoff_owner())
            .with_timezone(timezone)
            .with_log_files(host.log_file_maintenance()),
    )
    .await?;
    if !host.is_standby() {
        store
            .import_legacy_openai_settings(
                openai.wire_profile.residency.clone(),
                openai.wire_profile.account_routing_override.clone(),
                openai.ws_pool.runtime_settings(),
            )
            .await?;
    }
    host.report_startup_ready("Store");
    host.set_operational_diagnostics(store.operational_diagnostics());
    let request_tuning = RequestTuningHandle::default();
    let provider_ports = store
        .provider_ports()
        .with_session_proxy_pool(host.session_proxy_pool());
    host.start_proxy_warm(
        provider_ports.accounts(),
        store.admin_ports().proxies(),
        request_tuning.account_concurrency(),
    )
    .await;
    let mut openai = provider_openai::initialize_with_request_tuning(
        openai.with_timezone(timezone),
        provider_ports.clone(),
        request_tuning.clone(),
    )
    .await?;
    host.report_startup_ready("OpenAI Provider");
    let mut xai = provider_xai::initialize(xai, provider_ports.clone(), timezone).await?;
    host.report_startup_ready("xAI Provider");
    let mut antigravity = provider_antigravity::initialize(
        provider_ports,
        host.runtime_data_dir().join("antigravity"),
        antigravity,
    )
    .await?;
    host.report_startup_ready("Antigravity Provider");
    let admin_registry = gateway_admin::ports::provider::ProviderAdminRegistry::new([
        openai.admin_provider(),
        xai.admin_provider(),
        antigravity.admin.clone(),
    ])
    .map_err(|error| {
        gateway_admin::model::AdminError::internal("invalid provider registry").with_source(error)
    })?;
    let providers = ProviderRegistry::new([
        openai.core_provider(),
        xai.core_provider(),
        antigravity.core.clone(),
    ])?
    .with_privacy_compiler(admin_registry.privacy_compiler());
    let mut core =
        gateway_core::initialize_with_request_tuning(store.core_ports(), providers, request_tuning)
            .await?;
    host.report_startup_ready("Core");
    let mut admin = gateway_admin::initialize_with_timezone(
        admin,
        store.admin_ports(),
        admin_registry.clone(),
        core.snapshot_control(),
        core.snapshot_handle(),
        (
            core.account_probe(),
            host.proxy_probe(provider_openai::build_reqwest_client_with_custom_ca),
        ),
        host.client_distribution_resolver(),
        std::sync::Arc::new(gateway_host::pricing::ModelsDevPricing),
        (host.system_operations(), host.notification_delivery()?),
        timezone,
    )
    .await?;
    host.report_startup_ready("Admin");

    let mut probes = store.health_probes();
    probes.extend(core.health_probes());
    probes.push(host.logging_health_probe());
    let api = gateway_api::initialize_with_timezone(
        api,
        core.execution_service(),
        admin.services().with_mihomo(host.mihomo_management()),
        probes,
        host.worker_health(),
        host.connection_lifecycle(),
        timezone,
    )?
    .with_operational_diagnostics(store.operational_diagnostics());
    host.report_startup_ready("API");

    let mut plan = store.take_worker_contributions();
    plan.push(store.request_analytics_worker(std::sync::Arc::new(
        gateway_admin::ProviderUsageBillingProjector::new(admin_registry),
    ))?);
    plan.extend(core.take_worker_contributions());
    plan.extend(openai.take_worker_contributions());
    plan.extend(xai.take_worker_contributions());
    plan.append(&mut antigravity.workers);
    plan.extend(admin.take_worker_contributions());
    host.start_workers(plan, store.worker_leader_lease())?;
    host.report_startup_ready("Workers");
    host.with_handoff_checks(admin.services(), store.charge_handoff())
        .serve(api.router(), core.shutdown_executions())
        .await?;
    Ok(())
}

/// 组合根只保留包级错误分类，不展开内部实现或敏感配置。
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error(transparent)]
    Config(#[from] gateway_host::ConfigError),
    #[error(transparent)]
    Host(#[from] gateway_host::HostError),
    #[error(transparent)]
    Store(#[from] gateway_store::StoreError),
    #[error(transparent)]
    OpenAi(#[from] provider_openai::OpenAiInitializeError),
    #[error(transparent)]
    Xai(#[from] provider_xai::XaiInitializeError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error(transparent)]
    Antigravity(#[from] provider_antigravity::ConfigError),
    #[error(transparent)]
    Core(#[from] gateway_core::CoreError),
    #[error(transparent)]
    Admin(#[from] gateway_admin::model::AdminError),
    #[error(transparent)]
    Api(#[from] gateway_api::ApiError),
}
