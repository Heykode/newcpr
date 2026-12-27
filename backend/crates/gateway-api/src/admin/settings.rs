//! Runtime settings、旧设置页聚合投影与明文 Admin API Key wire。

use std::{collections::BTreeMap, fmt};

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use gateway_admin::model::client_distribution::{
    ClientDownloadPackage, CodexDesktopWindowsDownloads,
};
use gateway_admin::model::settings::{
    ModelMappings as DomainModelMappings, ReplaceRuntimeSettings, RequestTuningOverrides,
    RotationStrategy, RuntimeSettings,
};
use gateway_core::policy::CodexClientVersion;
use gateway_core::routing::{PublicModelId, UpstreamModelId};
use serde::{Deserialize, Serialize};

use super::{
    AdminAuth, AdminEnvelope, AdminError, AdminJson, AdminQuery, AdminResponse, AdminSessionState,
    WireValidationError, wire::map_admin_service_error,
};

/// 客户端模型到上游模型的全局精确映射。
pub type ModelMappings = BTreeMap<String, String>;

/// 运行配置投影与设置页字段的聚合响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSettingsView {
    pub provider_settings: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    pub prompt_rewrite_rules: Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>,
    pub provider_request_profiles: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    pub quota_reset_window_weights_defaults: gateway_core::account::QuotaResetConfig,
    pub config_revision: u64,
    pub turn_state_injection_enabled: bool,
    pub turn_state_models: Vec<String>,
    pub turn_state_probe_proxy_id: Option<String>,
    pub turn_state_probe_concurrency: u32,
    pub responses_max_decompressed_body_bytes: u64,
    pub codex_privacy_policy: gateway_core::settings::privacy::CodexPrivacyPolicy,
    pub account_affinity: gateway_core::account::AccountAffinity,
    pub session_affinity_ttl_hours: u32,
    pub migrate_session_on_account_loss: bool,
    pub require_codex_client: bool,
    pub session_error_protection: gateway_core::account::SessionErrorProtection,
    pub model_mappings: ModelMappings,
    pub refresh_margin_seconds: u64,
    pub refresh_concurrency: u64,
    pub max_concurrent_per_account: u64,
    pub max_rpm_per_account: u64,
    pub overload_wait_action: gateway_core::settings::OverloadWaitAction,
    pub overload_retry_delays_seconds: Vec<u32>,
    pub openai_guardian_reserved_concurrency: u64,
    pub openai_request_settings: gateway_core::settings::OpenAiRequestSettings,
    pub openai_websocket_pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
    pub account_warmup_enabled: bool,
    pub account_warmup_cron: String,
    pub account_warmup_model: Option<String>,
    pub codex_quota_overdraft_enabled: bool,
    pub codex_quota_overdraft_probe_model: String,
    pub request_interval_ms: u64,
    pub rotation_strategy: String,
    pub quota_reset_window_weights: gateway_core::account::QuotaResetConfig,
    pub min_codex_desktop_version: Option<String>,
    pub min_codex_cli_version: Option<String>,
    pub usage_retention_days: u64,
    pub ops_event_retention_days: u64,
    pub audit_retention_days: u64,
    pub request_tuning: RequestTuningOverrides,
    pub updated_at: DateTime<Utc>,
}

/// 原子替换全局运行参数的请求。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRuntimeSettingsRequest {
    #[serde(default)]
    pub provider_settings: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    pub prompt_rewrite_rules:
        Option<Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>>,
    #[serde(default)]
    pub provider_request_profiles:
        BTreeMap<String, Option<serde_json::Map<String, serde_json::Value>>>,
    pub config_revision: u64,
    pub turn_state_injection_enabled: Option<bool>,
    pub turn_state_models: Option<Vec<String>>,
    #[serde(
        default,
        rename = "excelDefaultModels",
        deserialize_with = "gateway_admin::model::relogin_templates::discard_retired_setting"
    )]
    _retired_excel_models: Option<()>,
    #[serde(default, deserialize_with = "deserialize_probe_proxy_selection")]
    pub turn_state_probe_proxy_id: Option<Option<String>>,
    pub turn_state_probe_concurrency: Option<u32>,
    pub responses_max_decompressed_body_bytes: Option<u64>,
    pub codex_privacy_policy: Option<gateway_core::settings::privacy::CodexPrivacyPolicy>,
    #[serde(
        default,
        alias = "openaiAccountAffinity",
        deserialize_with = "deserialize_account_affinity"
    )]
    pub account_affinity: Option<gateway_core::account::AccountAffinity>,
    #[serde(default, deserialize_with = "deserialize_session_binding_ttl_hours")]
    #[serde(
        alias = "openaiSessionBindingTtlHours",
        alias = "openaiSessionAffinityTtlHours"
    )]
    pub session_affinity_ttl_hours: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_supplied")]
    pub migrate_session_on_account_loss: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_supplied")]
    pub require_codex_client: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_supplied")]
    pub session_error_protection: Option<gateway_core::account::SessionErrorProtection>,
    pub model_mappings: ModelMappings,
    pub refresh_margin_seconds: u64,
    pub refresh_concurrency: u64,
    pub max_concurrent_per_account: u64,
    pub max_rpm_per_account: u64,
    pub overload_wait_action: gateway_core::settings::OverloadWaitAction,
    pub overload_retry_delays_seconds: Vec<u32>,
    pub openai_guardian_reserved_concurrency: Option<u64>,
    pub openai_request_settings: gateway_core::settings::OpenAiRequestSettings,
    pub openai_websocket_pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
    pub account_warmup_enabled: Option<bool>,
    pub account_warmup_cron: Option<String>,
    #[serde(default, deserialize_with = "deserialize_probe_proxy_selection")]
    pub account_warmup_model: Option<Option<String>>,
    pub codex_quota_overdraft_enabled: Option<bool>,
    pub codex_quota_overdraft_probe_model: Option<String>,
    pub request_interval_ms: u64,
    pub rotation_strategy: String,
    pub quota_reset_window_weights: gateway_core::account::QuotaResetConfig,
    pub min_codex_desktop_version: Option<String>,
    pub min_codex_cli_version: Option<String>,
    pub usage_retention_days: u64,
    pub ops_event_retention_days: u64,
    pub audit_retention_days: u64,
    #[serde(default)]
    pub request_tuning: RequestTuningOverrides,
}

fn deserialize_supplied<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn deserialize_account_affinity<'de, D>(
    deserializer: D,
) -> Result<Option<gateway_core::account::AccountAffinity>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    gateway_core::account::AccountAffinity::deserialize(deserializer).map(Some)
}

fn deserialize_session_binding_ttl_hours<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    u32::deserialize(deserializer).map(Some)
}

impl UpdateRuntimeSettingsRequest {
    /// 校验公共运行参数。
    pub fn validate(&self) -> Result<(), WireValidationError> {
        u32::try_from(self.max_rpm_per_account)
            .map_err(|_| WireValidationError::new("maxRpmPerAccount"))?;
        for rule in self.prompt_rewrite_rules.iter().flatten() {
            rule.validate()
                .map_err(|_| WireValidationError::new("promptRewriteRules"))?;
        }
        gateway_admin::model::Revision::new(self.config_revision)
            .map_err(|_| WireValidationError::new("configRevision"))?;
        if self.turn_state_probe_concurrency.is_some_and(|value| {
            !(1..=gateway_core::routing::MAX_TURN_STATE_PROBE_CONCURRENCY).contains(&value)
        }) {
            return Err(WireValidationError::new("turnStateProbeConcurrency"));
        }
        if let Some(Some(id)) = &self.turn_state_probe_proxy_id
            && (id.is_empty()
                || id.len() > 256
                || id.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(WireValidationError::new("turnStateProbeProxyId"));
        }
        self.openai_request_settings
            .validate()
            .map_err(|_| WireValidationError::new("openaiRequestSettings"))?;
        self.openai_websocket_pool
            .validate()
            .map_err(|_| WireValidationError::new("openaiWebsocketPool"))?;
        validate_model_mappings(&self.model_mappings)?;
        if let Some(models) = &self.turn_state_models {
            validate_turn_state_models(models)?;
        }
        if self
            .responses_max_decompressed_body_bytes
            .is_some_and(|value| {
                value == 0
                    || value
                        > gateway_admin::model::settings::MAX_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES
            })
        {
            return Err(WireValidationError::new(
                "responsesMaxDecompressedBodyBytes",
            ));
        }
        if self.session_affinity_ttl_hours.is_some_and(|hours| {
            gateway_core::account::parse_session_affinity_ttl_hours(hours).is_none()
        }) {
            return Err(WireValidationError::new("sessionAffinityTtlHours"));
        }
        for (value, field) in [
            (self.refresh_margin_seconds, "refreshMarginSeconds"),
            (self.refresh_concurrency, "refreshConcurrency"),
            (self.max_concurrent_per_account, "maxConcurrentPerAccount"),
            (self.usage_retention_days, "usageRetentionDays"),
            (self.ops_event_retention_days, "opsEventRetentionDays"),
            (self.audit_retention_days, "auditRetentionDays"),
        ] {
            require_positive_i64(value, field)?;
        }
        if i64::try_from(self.request_interval_ms).is_err() {
            return Err(WireValidationError::new("requestIntervalMs"));
        }
        if self
            .openai_guardian_reserved_concurrency
            .is_some_and(|value| value > u64::from(u32::MAX))
        {
            return Err(WireValidationError::new(
                "openaiGuardianReservedConcurrency",
            ));
        }
        if self.account_warmup_cron.as_deref().is_some_and(|value| {
            gateway_core::provider_ports::ProviderWarmupPolicy::validate_values(false, value, None)
                .is_err()
        }) || self
            .account_warmup_model
            .as_ref()
            .and_then(Option::as_deref)
            .is_some_and(|model| {
                model.is_empty()
                    || model.len() > 128
                    || model != model.trim()
                    || model.bytes().any(|byte| byte.is_ascii_control())
            })
        {
            return Err(WireValidationError::new("accountWarmup"));
        }
        if self
            .codex_quota_overdraft_probe_model
            .as_deref()
            .is_some_and(|model| {
                model.is_empty()
                    || model.len() > 128
                    || model != model.trim()
                    || model.bytes().any(|byte| byte.is_ascii_control())
            })
        {
            return Err(WireValidationError::new("codexQuotaOverdraftProbeModel"));
        }
        if RotationStrategy::parse(&self.rotation_strategy).is_none() {
            return Err(WireValidationError::new("rotationStrategy"));
        }
        validate_optional_client_version(
            self.min_codex_desktop_version.as_deref(),
            "minCodexDesktopVersion",
        )?;
        if self
            .request_tuning
            .max_same_account_retries
            .is_some_and(|value| value >= RequestTuningOverrides::MAX_REQUEST_ATTEMPTS)
        {
            return Err(WireValidationError::new(
                "requestTuning.maxSameAccountRetries",
            ));
        }
        if let Some(policy) = &self.session_error_protection {
            policy
                .validate()
                .map_err(|_| WireValidationError::new("sessionErrorProtection"))?;
        }
        if !self.request_tuning.validate() {
            return Err(WireValidationError::new("requestTuning"));
        }
        validate_optional_client_version(
            self.min_codex_cli_version.as_deref(),
            "minCodexCliVersion",
        )?;
        Ok(())
    }

    fn into_command(self) -> Result<ReplaceRuntimeSettings, WireValidationError> {
        self.validate()?;
        Ok(ReplaceRuntimeSettings {
            provider_settings: self
                .provider_settings
                .into_iter()
                .map(|(kind, value)| {
                    let kind = gateway_core::routing::ProviderKind::new(kind)
                        .map_err(|_| WireValidationError::new("providerSettings"))?;
                    Ok((kind, gateway_core::account::OpaqueProviderData::new(value)))
                })
                .collect::<Result<_, WireValidationError>>()?,
            prompt_rewrite_rules: self.prompt_rewrite_rules,
            request_profile_updates: self
                .provider_request_profiles
                .into_iter()
                .map(|(provider, profile)| {
                    let kind = gateway_core::routing::ProviderKind::new(provider)
                        .map_err(|_| WireValidationError::new("providerRequestProfiles"))?;
                    Ok((
                        kind,
                        profile.map(gateway_core::account::OpaqueProviderData::new),
                    ))
                })
                .collect::<Result<_, WireValidationError>>()?,
            openai_request_settings: self.openai_request_settings,
            openai_websocket_pool: self.openai_websocket_pool,
            expected_revision: gateway_admin::model::Revision::new(self.config_revision)
                .map_err(|_| WireValidationError::new("configRevision"))?,
            turn_state_injection_enabled: self.turn_state_injection_enabled,
            turn_state_probe_proxy_id: self.turn_state_probe_proxy_id,
            turn_state_probe_concurrency: self.turn_state_probe_concurrency,
            turn_state_models: self
                .turn_state_models
                .map(|models| {
                    models
                        .into_iter()
                        .map(UpstreamModelId::new)
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()
                .map_err(|_| WireValidationError::new("turnStateModels"))?,
            responses_max_decompressed_body_bytes: self.responses_max_decompressed_body_bytes,
            codex_privacy_policy: self.codex_privacy_policy,
            account_affinity: self.account_affinity,
            session_affinity_ttl_hours: self.session_affinity_ttl_hours,
            migrate_session_on_account_loss: self.migrate_session_on_account_loss,
            require_codex_client: self.require_codex_client,
            session_error_protection: self.session_error_protection,
            model_mappings: domain_model_mappings(self.model_mappings)?,
            refresh_margin_seconds: self.refresh_margin_seconds,
            refresh_concurrency: u32::try_from(self.refresh_concurrency)
                .map_err(|_| WireValidationError::new("settingsRefreshConcurrencyOverflow"))?,
            max_rpm_per_account: u32::try_from(self.max_rpm_per_account)
                .map_err(|_| WireValidationError::new("maxRpmPerAccount"))?,
            max_concurrent_per_account: u32::try_from(self.max_concurrent_per_account)
                .map_err(|_| WireValidationError::new("settingsMaxConcurrencyOverflow"))?,
            overload_wait_action: self.overload_wait_action,
            overload_retry_delays_seconds: self.overload_retry_delays_seconds,
            openai_guardian_reserved_concurrency: self
                .openai_guardian_reserved_concurrency
                .map(u32::try_from)
                .transpose()
                .map_err(|_| {
                    WireValidationError::new("settingsGuardianReservedConcurrencyOverflow")
                })?,
            account_warmup_enabled: self.account_warmup_enabled,
            account_warmup_cron: self.account_warmup_cron,
            account_warmup_model: self.account_warmup_model,
            codex_quota_overdraft_enabled: self.codex_quota_overdraft_enabled,
            codex_quota_overdraft_probe_model: self.codex_quota_overdraft_probe_model,
            request_interval_ms: self.request_interval_ms,
            quota_reset_window_weights: self.quota_reset_window_weights,
            rotation_strategy: RotationStrategy::parse(&self.rotation_strategy)
                .ok_or_else(|| WireValidationError::new("rotationStrategy"))?,
            min_codex_desktop_version: self.min_codex_desktop_version,
            min_codex_cli_version: self.min_codex_cli_version,
            usage_retention_days: u32::try_from(self.usage_retention_days)
                .map_err(|_| WireValidationError::new("settingsUsageRetentionOverflow"))?,
            ops_event_retention_days: u32::try_from(self.ops_event_retention_days)
                .map_err(|_| WireValidationError::new("settingsOpsRetentionOverflow"))?,
            audit_retention_days: u32::try_from(self.audit_retention_days)
                .map_err(|_| WireValidationError::new("settingsAuditRetentionOverflow"))?,
            request_tuning: self.request_tuning,
        })
    }
}

impl From<RuntimeSettings> for RuntimeSettingsView {
    fn from(settings: RuntimeSettings) -> Self {
        Self {
            config_revision: settings.config_revision.get(),
            openai_request_settings: settings.openai_request_settings,
            openai_websocket_pool: settings.openai_websocket_pool,
            turn_state_injection_enabled: settings.turn_state_injection_enabled,
            turn_state_probe_proxy_id: settings.turn_state_probe_proxy_id,
            turn_state_probe_concurrency: settings.turn_state_probe_concurrency,
            turn_state_models: settings
                .turn_state_models
                .into_iter()
                .map(|model| model.as_str().to_owned())
                .collect(),
            responses_max_decompressed_body_bytes: settings.responses_max_decompressed_body_bytes,
            provider_settings: settings
                .provider_settings
                .into_iter()
                .map(|(kind, value)| (kind.as_str().to_owned(), value.into_inner()))
                .collect(),
            provider_request_profiles: settings
                .request_profiles
                .into_iter()
                .map(|(kind, profile)| (kind.as_str().to_owned(), profile.into_inner()))
                .collect(),
            prompt_rewrite_rules: settings.prompt_rewrite_rules,
            codex_privacy_policy: settings.codex_privacy_policy,
            account_affinity: settings.account_affinity,
            session_affinity_ttl_hours: settings.session_affinity_ttl_hours,
            migrate_session_on_account_loss: settings.migrate_session_on_account_loss,
            require_codex_client: settings.require_codex_client,
            session_error_protection: settings.session_error_protection,
            model_mappings: wire_model_mappings(settings.model_mappings),
            refresh_margin_seconds: settings.refresh_margin_seconds,
            refresh_concurrency: u64::from(settings.refresh_concurrency),
            max_concurrent_per_account: u64::from(settings.max_concurrent_per_account),
            max_rpm_per_account: u64::from(settings.max_rpm_per_account),
            overload_wait_action: settings.overload_wait_action,
            overload_retry_delays_seconds: settings.overload_retry_delays_seconds,
            openai_guardian_reserved_concurrency: u64::from(
                settings.openai_guardian_reserved_concurrency,
            ),
            account_warmup_enabled: settings.account_warmup_enabled,
            account_warmup_cron: settings.account_warmup_cron,
            account_warmup_model: settings.account_warmup_model,
            codex_quota_overdraft_enabled: settings.codex_quota_overdraft_enabled,
            codex_quota_overdraft_probe_model: settings.codex_quota_overdraft_probe_model,
            request_interval_ms: settings.request_interval_ms,
            rotation_strategy: settings.rotation_strategy.as_str().to_owned(),
            quota_reset_window_weights: settings.quota_reset_window_weights,
            quota_reset_window_weights_defaults: Default::default(),
            min_codex_desktop_version: settings.min_codex_desktop_version,
            min_codex_cli_version: settings.min_codex_cli_version,
            usage_retention_days: u64::from(settings.usage_retention_days),
            ops_event_retention_days: u64::from(settings.ops_event_retention_days),
            audit_retention_days: u64::from(settings.audit_retention_days),
            request_tuning: RequestTuningOverrides {
                max_same_account_retries: Some(
                    settings.request_tuning.max_same_account_retries.unwrap_or(
                        gateway_core::routing::RequestTuning::defaults().max_same_account_retries,
                    ),
                ),
                ..settings.request_tuning
            },
            updated_at: settings.updated_at,
        }
    }
}

fn deserialize_probe_proxy_selection<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

fn validate_turn_state_models(models: &[String]) -> Result<(), WireValidationError> {
    if models.is_empty() || models.len() > 64 {
        return Err(WireValidationError::new("turnStateModels"));
    }
    let mut unique = std::collections::BTreeSet::new();
    for model in models {
        let model = model.trim();
        if model != model.to_ascii_lowercase()
            || UpstreamModelId::new(model.to_owned()).is_err()
            || !unique.insert(model)
        {
            return Err(WireValidationError::new("turnStateModels"));
        }
    }
    Ok(())
}

/// 管理 API Key 状态；状态读取不回显完整值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminApiKeyStatus {
    pub exists: bool,
}

/// 管理 API Key 重新生成响应。
#[derive(Serialize)]
pub struct RegeneratedAdminApiKey {
    pub key: String,
}

impl fmt::Debug for RegeneratedAdminApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegeneratedAdminApiKey")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// 管理 API Key 删除响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeletedAdminApiKey {
    pub message: &'static str,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ClientDownloadsQuery {
    refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClientDownloadPackageView {
    architecture: String,
    source: String,
    version: Option<String>,
    file_name: String,
    size_bytes: Option<u64>,
    download_url: String,
    expires_at: Option<DateTime<Utc>>,
}

impl From<ClientDownloadPackage> for ClientDownloadPackageView {
    fn from(package: ClientDownloadPackage) -> Self {
        Self {
            architecture: package.architecture.as_str().to_owned(),
            source: package.source.as_str().to_owned(),
            version: package.version,
            file_name: package.file_name,
            size_bytes: package.size_bytes,
            download_url: package.download_url,
            expires_at: package.expires_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexDesktopWindowsDownloadsView {
    resolved_at: DateTime<Utc>,
    cached: bool,
    warning: Option<String>,
    packages: Vec<ClientDownloadPackageView>,
}

impl From<CodexDesktopWindowsDownloads> for CodexDesktopWindowsDownloadsView {
    fn from(downloads: CodexDesktopWindowsDownloads) -> Self {
        Self {
            resolved_at: downloads.resolved_at,
            cached: downloads.cached,
            warning: downloads.warning,
            packages: downloads.packages.into_iter().map(Into::into).collect(),
        }
    }
}

impl Default for DeletedAdminApiKey {
    fn default() -> Self {
        Self {
            message: "Admin API key deleted",
        }
    }
}

/// 构造固定 GET/POST 设置路由。
pub fn router<S>() -> Router<S>
where
    S: AdminSessionState + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/admin/settings", get(settings::<S>))
        .route("/api/admin/settings/pricing", get(pricing::<S>))
        .route(
            "/api/admin/settings/pricing/update",
            post(update_pricing::<S>),
        )
        .route(
            "/api/admin/settings/pricing/sync/preview",
            post(preview_pricing_sync::<S>),
        )
        .route("/api/admin/settings/pricing/sync", post(sync_pricing::<S>))
        .route(
            "/api/admin/settings/privacy/preview",
            post(preview_privacy::<S>),
        )
        .route(
            "/api/admin/settings/client-profiles",
            get(client_profile_options::<S>),
        )
        .route(
            "/api/admin/settings/client-profiles/preview",
            post(preview_client_profile::<S>),
        )
        .route("/api/admin/settings/update", post(update_settings::<S>))
        .route(
            "/api/admin/settings/prompt-rewrite/preview",
            post(preview_prompt_rewrite::<S>),
        )
        .route(
            "/api/admin/settings/client-downloads/codex-desktop/windows",
            get(codex_desktop_windows_downloads::<S>),
        )
        .route(
            "/api/admin/settings/admin-api-key",
            get(admin_api_key_status::<S>),
        )
        .route(
            "/api/admin/settings/admin-api-key/delete",
            post(delete_admin_api_key::<S>),
        )
        .route(
            "/api/admin/settings/admin-api-key/regenerate",
            post(regenerate_admin_api_key::<S>),
        )
}

async fn codex_desktop_windows_downloads<S>(
    _auth: AdminAuth,
    State(state): State<S>,
    AdminQuery(query): AdminQuery<ClientDownloadsQuery>,
) -> impl IntoResponse
where
    S: AdminSessionState + Send + Sync,
{
    let downloads = state
        .admin_services()
        .client_distribution()
        .codex_desktop_windows(query.refresh)
        .await;
    AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(CodexDesktopWindowsDownloadsView::from(downloads)),
    )
}

async fn settings<S>(
    _auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .settings()
        .load()
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(RuntimeSettingsView::from(result)),
    ))
}

async fn update_settings<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<UpdateRuntimeSettingsRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let command = request.into_command().map_err(map_wire_error)?;
    let result = state
        .admin_services()
        .settings()
        .replace(&auth.context().mutation_context(), command)
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(RuntimeSettingsView::from(result)),
    ))
}

async fn admin_api_key_status<S>(
    _auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let exists = state
        .admin_services()
        .settings()
        .admin_api_key_exists()
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(AdminApiKeyStatus { exists }),
    ))
}

async fn regenerate_admin_api_key<S>(
    auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .settings()
        .regenerate_admin_api_key(&auth.context().mutation_context())
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(RegeneratedAdminApiKey {
            key: result.key.expose_for_response().to_owned(),
        }),
    ))
}

async fn delete_admin_api_key<S>(
    auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .settings()
        .delete_admin_api_key(&auth.context().mutation_context())
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(DeletedAdminApiKey::default()),
    ))
}

fn require_positive_i64(value: u64, field: &'static str) -> Result<(), WireValidationError> {
    if value == 0 || i64::try_from(value).is_err() {
        return Err(WireValidationError::new(field));
    }
    Ok(())
}

fn validate_model_mappings(mappings: &ModelMappings) -> Result<(), WireValidationError> {
    if mappings.len() > 512 {
        return Err(WireValidationError::new("modelMappings"));
    }
    for (requested, upstream) in mappings {
        if !valid_model_name(requested, 256) || !valid_model_name(upstream, 256) {
            return Err(WireValidationError::new("modelMappings"));
        }
    }
    Ok(())
}

fn domain_model_mappings(
    mappings: ModelMappings,
) -> Result<DomainModelMappings, WireValidationError> {
    mappings
        .into_iter()
        .map(|(requested, upstream)| {
            Ok((
                PublicModelId::new(requested)
                    .map_err(|_| WireValidationError::new("modelMappings"))?,
                UpstreamModelId::new(upstream)
                    .map_err(|_| WireValidationError::new("modelMappings"))?,
            ))
        })
        .collect()
}

fn wire_model_mappings(mappings: DomainModelMappings) -> ModelMappings {
    mappings
        .into_iter()
        .map(|(requested, upstream)| (requested.to_string(), upstream.to_string()))
        .collect()
}

fn valid_model_name(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

fn validate_optional_client_version(
    value: Option<&str>,
    field: &'static str,
) -> Result<(), WireValidationError> {
    if value.is_some_and(|value| CodexClientVersion::parse(value).is_err()) {
        return Err(WireValidationError::new(field));
    }
    Ok(())
}

fn map_wire_error(error: WireValidationError) -> AdminError {
    let message = match error.field() {
        "promptRewriteRules" => "正则表达式无效或超出编译大小限制".to_owned(),
        "settingsRefreshConcurrencyOverflow" => "刷新并发数不合法".to_owned(),
        "settingsMaxConcurrencyOverflow" => "单账号并发上限不合法".to_owned(),
        "settingsUsageRetentionOverflow" => "用量记录保留天数不合法".to_owned(),
        "settingsOpsRetentionOverflow" => "运维事件保留天数不合法".to_owned(),
        "settingsAuditRetentionOverflow" => "审计记录保留天数不合法".to_owned(),
        "minCodexDesktopVersion" => "Codex Desktop 最低版本格式不合法".to_owned(),
        "minCodexCliVersion" => "Codex CLI 最低版本格式不合法".to_owned(),
        field => format!("{field} 字段不合法"),
    };
    AdminError::bad_request(message)
}

fn map_service_error(error: gateway_admin::model::AdminError) -> AdminError {
    map_admin_service_error(error)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PricingUpdateRequest {
    provider: String,
    models: Vec<String>,
    change: PricingChangeRequest,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum PricingChangeRequest {
    Replace {
        pricing: gateway_core::metering::ModelPriceOverride,
    },
    Multiplier {
        #[serde(rename = "multiplierBps")]
        multiplier_bps: u32,
    },
    Reset {},
    Delete {},
}

async fn pricing<S>(
    _auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let pricing = state
        .admin_services()
        .settings()
        .pricing()
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(serde_json::json!({
            "supportedBands": pricing.supported_bands, "defaults": pricing.defaults, "overrides": pricing.overrides,
            "synced": pricing.synced, "syncedAt": pricing.synced_at,
            "syncedAtDisplay": pricing.synced_at.as_ref().map(|value| state.deployment_timezone().local(*value).format("%Y-%m-%d %H:%M:%S").to_string()),
        })),
    ))
}

async fn preview_pricing_sync<S>(
    _auth: AdminAuth,
    State(state): State<S>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let preview = state
        .admin_services()
        .settings()
        .preview_pricing_sync()
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(preview),
    ))
}

async fn sync_pricing<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<gateway_admin::model::pricing::SyncPricing>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .settings()
        .sync_pricing(&auth.context().mutation_context(), command)
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(serde_json::json!({"saved": true})),
    ))
}

async fn update_pricing<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<PricingUpdateRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    use gateway_admin::model::pricing::{PricingChange, UpdatePricing};
    let change = match request.change {
        PricingChangeRequest::Replace { pricing } => PricingChange::Replace(pricing),
        PricingChangeRequest::Multiplier { multiplier_bps } => {
            PricingChange::Multiplier(multiplier_bps)
        }
        PricingChangeRequest::Reset {} => PricingChange::Reset,
        PricingChangeRequest::Delete {} => PricingChange::Delete,
    };
    state
        .admin_services()
        .settings()
        .update_pricing(
            &auth.context().mutation_context(),
            UpdatePricing {
                provider: request.provider,
                models: request.models,
                change,
            },
        )
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(serde_json::json!({"saved": true})),
    ))
}

async fn preview_privacy<S>(
    State(state): State<S>,
    _auth: AdminAuth,
    AdminJson(request): AdminJson<gateway_core::settings::privacy::PrivacyPreviewRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .settings()
        .preview_privacy_policy(request)
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientProfileQuery {
    provider: String,
}

async fn client_profile_options<S>(
    _auth: AdminAuth,
    State(state): State<S>,
    AdminQuery(query): AdminQuery<ClientProfileQuery>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .settings()
        .client_profile_options(&query.provider)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result.into_inner()),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientProfilePreviewRequest {
    provider: String,
    configuration: Option<serde_json::Map<String, serde_json::Value>>,
}

async fn preview_client_profile<S>(
    _auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ClientProfilePreviewRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let configuration = request
        .configuration
        .map(gateway_core::account::OpaqueProviderData::new);
    let result = state
        .admin_services()
        .settings()
        .preview_client_profile(&request.provider, configuration.as_ref())
        .await
        .map_err(map_admin_service_error)?;
    let mut result = result.into_inner();
    for (raw, display) in [
        ("verifiedAt", "verifiedAtDisplay"),
        ("checkedAt", "checkedAtDisplay"),
    ] {
        let value = result
            .get(raw)
            .and_then(serde_json::Value::as_str)
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .map(|value| {
                state
                    .deployment_timezone()
                    .local(value.with_timezone(&chrono::Utc))
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            });
        result.insert(display.to_owned(), serde_json::json!(value));
    }
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn preview_prompt_rewrite<S>(
    State(state): State<S>,
    _auth: AdminAuth,
    AdminJson(request): AdminJson<
        gateway_core::settings::prompt_rewrite::PromptRewritePreviewRequest,
    >,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .settings()
        .preview_prompt_rewrite(request)
        .await
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}
