//! `runtime_settings` 单例与 config revision 的 PostgreSQL owner。

use std::num::NonZeroU32;
use std::time::Duration;
use std::{collections::BTreeMap, fmt};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};

use gateway_core::account::RotationStrategy;
use gateway_core::policy::CodexClientVersion;
use gateway_core::provider_ports::{
    ProviderRefreshPolicy, ProviderRuntimePolicyPort, ProviderStoreError, ProviderStoreErrorKind,
    ProviderWarmupPolicy,
};

use crate::{Revision, StoreError, StoreResult, postgres_unavailable};
use gateway_admin::model::settings::RequestTuningOverrides;

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeSettings {
    pub provider_settings: gateway_admin::model::settings::ProviderSettings,
    pub prompt_rewrite_rules: Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>,
    pub request_profiles: gateway_admin::model::settings::ProviderRequestProfiles,
    pub codex_privacy_policy: gateway_core::settings::privacy::CodexPrivacyPolicy,
    pub account_affinity: gateway_core::account::AccountAffinity,
    pub session_affinity_ttl_hours: u32,
    pub migrate_session_on_account_loss: bool,
    pub require_codex_client: bool,
    pub session_error_protection: gateway_core::account::SessionErrorProtection,
    pub config_revision: Revision,
    pub settings_revision: Revision,
    pub admin_api_key: Option<String>,
    pub turn_state_injection_enabled: bool,
    pub turn_state_models: Vec<String>,
    pub excel_default_models: gateway_core::account::ExcelModels,
    pub turn_state_probe_proxy_id: Option<String>,
    pub turn_state_probe_concurrency: u32,
    pub responses_max_decompressed_body_bytes: u64,
    pub refresh_margin_seconds: u64,
    pub refresh_concurrency: u32,
    pub max_concurrent_per_account: u32,
    pub max_rpm_per_account: u32,
    pub overload_wait_action: gateway_core::settings::OverloadWaitAction,
    pub overload_retry_delays_seconds: Vec<u32>,
    pub openai_guardian_reserved_concurrency: u32,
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
    pub model_mappings: BTreeMap<String, String>,
    pub min_codex_desktop_version: Option<String>,
    pub min_codex_cli_version: Option<String>,
    pub usage_retention_days: u32,
    pub ops_event_retention_days: u32,
    pub audit_retention_days: u32,
    pub request_tuning: RequestTuningOverrides,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for RuntimeSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeSettings")
            .field("config_revision", &self.config_revision)
            .field(
                "admin_api_key",
                &self.admin_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "turn_state_injection_enabled",
                &self.turn_state_injection_enabled,
            )
            .field("turn_state_models", &self.turn_state_models)
            .field(
                "turn_state_probe_concurrency",
                &self.turn_state_probe_concurrency,
            )
            .field(
                "responses_max_decompressed_body_bytes",
                &self.responses_max_decompressed_body_bytes,
            )
            .field("refresh_margin_seconds", &self.refresh_margin_seconds)
            .field("refresh_concurrency", &self.refresh_concurrency)
            .field(
                "max_concurrent_per_account",
                &self.max_concurrent_per_account,
            )
            .field("request_interval_ms", &self.request_interval_ms)
            .field("rotation_strategy", &self.rotation_strategy)
            .field(
                "codex_quota_overdraft_enabled",
                &self.codex_quota_overdraft_enabled,
            )
            .field(
                "codex_quota_overdraft_probe_model",
                &self.codex_quota_overdraft_probe_model,
            )
            .field("model_mappings", &self.model_mappings)
            .field("min_codex_desktop_version", &self.min_codex_desktop_version)
            .field("min_codex_cli_version", &self.min_codex_cli_version)
            .field("usage_retention_days", &self.usage_retention_days)
            .field("ops_event_retention_days", &self.ops_event_retention_days)
            .field("audit_retention_days", &self.audit_retention_days)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Clone)]
pub struct RuntimeSettingsUpdate {
    pub provider_settings: gateway_admin::model::settings::ProviderSettings,
    pub prompt_rewrite_rules:
        Option<Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>>,
    pub request_profile_updates: gateway_admin::model::settings::ProviderRequestProfileUpdates,
    pub codex_privacy_policy: Option<gateway_core::settings::privacy::CodexPrivacyPolicy>,
    pub account_affinity: Option<gateway_core::account::AccountAffinity>,
    pub session_affinity_ttl_hours: Option<u32>,
    pub migrate_session_on_account_loss: Option<bool>,
    pub require_codex_client: Option<bool>,
    pub session_error_protection: Option<gateway_core::account::SessionErrorProtection>,
    pub turn_state_injection_enabled: Option<bool>,
    pub turn_state_models: Vec<String>,
    pub excel_default_models: gateway_core::account::ExcelModels,
    pub turn_state_probe_proxy_id: Option<Option<String>>,
    pub turn_state_probe_concurrency: Option<u32>,
    pub responses_max_decompressed_body_bytes: u64,
    pub refresh_margin_seconds: u64,
    pub refresh_concurrency: u32,
    pub max_concurrent_per_account: u32,
    pub max_rpm_per_account: u32,
    pub overload_wait_action: gateway_core::settings::OverloadWaitAction,
    pub overload_retry_delays_seconds: Vec<u32>,
    pub openai_guardian_reserved_concurrency: u32,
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
    pub model_mappings: BTreeMap<String, String>,
    pub min_codex_desktop_version: Option<String>,
    pub min_codex_cli_version: Option<String>,
    pub usage_retention_days: u32,
    pub ops_event_retention_days: u32,
    pub audit_retention_days: u32,
    pub request_tuning: RequestTuningOverrides,
}

impl fmt::Debug for RuntimeSettingsUpdate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeSettingsUpdate")
            .field(
                "turn_state_injection_enabled",
                &self.turn_state_injection_enabled,
            )
            .field("turn_state_models", &self.turn_state_models)
            .field(
                "turn_state_probe_concurrency",
                &self.turn_state_probe_concurrency,
            )
            .field(
                "responses_max_decompressed_body_bytes",
                &self.responses_max_decompressed_body_bytes,
            )
            .field("rotation_strategy", &self.rotation_strategy)
            .field("model_mappings", &self.model_mappings)
            .finish_non_exhaustive()
    }
}

impl RuntimeSettingsUpdate {
    pub fn validate(&self) -> StoreResult<()> {
        gateway_admin::model::settings::validate_request_profiles(
            self.request_profile_updates.values().map(Option::as_ref),
        )
        .map_err(invalid_profile)?;
        for rule in self.prompt_rewrite_rules.iter().flatten() {
            rule.validate().map_err(|_| StoreError::InvalidData {
                entity: "runtime settings",
                message: "prompt rewrite rule is invalid".to_owned(),
            })?;
        }
        if self.refresh_margin_seconds == 0
            || self.session_affinity_ttl_hours.is_some_and(|hours| {
                gateway_core::account::parse_session_affinity_ttl_hours(hours).is_none()
            })
            || self.refresh_concurrency == 0
            || self.max_concurrent_per_account == 0
            || self.turn_state_probe_concurrency.is_some_and(|value| {
                !(1..=gateway_core::routing::MAX_TURN_STATE_PROBE_CONCURRENCY).contains(&value)
            })
            || self.responses_max_decompressed_body_bytes == 0
            || self.responses_max_decompressed_body_bytes
                > gateway_admin::model::settings::MAX_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES
            || self.usage_retention_days == 0
            || self.ops_event_retention_days == 0
            || self.audit_retention_days == 0
            || !valid_model_mappings(&self.model_mappings)
            || !valid_turn_state_models(&self.turn_state_models)
            || !valid_client_version(self.min_codex_desktop_version.as_deref())
            || !valid_client_version(self.min_codex_cli_version.as_deref())
            || gateway_core::provider_ports::ProviderWarmupPolicy::validate_values(
                self.account_warmup_enabled,
                &self.account_warmup_cron,
                self.account_warmup_model.as_deref(),
            )
            .is_err()
            || !valid_required_model_name(&self.codex_quota_overdraft_probe_model)
            || RotationStrategy::parse(&self.rotation_strategy).is_none()
            || self.openai_request_settings.validate().is_err()
            || self.openai_websocket_pool.validate().is_err()
            || self
                .session_error_protection
                .as_ref()
                .is_some_and(|policy| policy.validate().is_err())
            || !self.request_tuning.validate()
        {
            return Err(StoreError::InvalidData {
                entity: "runtime settings",
                message: "settings violate the frozen runtime constraints".to_owned(),
            });
        }
        Ok(())
    }
}

#[async_trait]
pub trait RuntimeSettingsRepository: Send + Sync {
    async fn load_runtime_settings(&self) -> StoreResult<RuntimeSettings>;

    async fn update_runtime_settings(&self, update: RuntimeSettingsUpdate)
    -> StoreResult<Revision>;
}

#[derive(Clone)]
pub struct PgRuntimeSettingsRepository {
    pool: PgPool,
}

impl PgRuntimeSettingsRepository {
    pub async fn import_legacy_openai_settings(
        &self,
        residency: Option<String>,
        account_routing_override: Option<String>,
        pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
    ) -> StoreResult<()> {
        gateway_core::settings::OpenAiRequestSettings {
            residency: residency.clone(),
            account_routing_override: account_routing_override.clone(),
            ..Default::default()
        }
        .validate()
        .map_err(|field| StoreError::InvalidData {
            entity: "runtime settings",
            message: field.into(),
        })?;
        pool.validate().map_err(|field| StoreError::InvalidData {
            entity: "runtime settings",
            message: field.into(),
        })?;
        sqlx::query("update runtime_settings set
            openai_request_settings_json = openai_request_settings_json || jsonb_build_object('residency', $1::text, 'accountRoutingOverride', $2::text),
            openai_websocket_pool_json = $3::jsonb || jsonb_strip_nulls(jsonb_build_object(
                'maxAgeMs', request_tuning_json->'websocketMaxAgeMs',
                'streamIdleTimeoutMs', request_tuning_json->'websocketStreamIdleTimeoutMs')),
            request_tuning_json = request_tuning_json - 'websocketMaxAgeMs' - 'websocketStreamIdleTimeoutMs',
            openai_runtime_settings_imported = true,
            config_revision = config_revision + 1, settings_revision = config_revision + 1,
            updated_at = now()
            where id=1 and not openai_runtime_settings_imported")
            .bind(residency).bind(account_routing_override).bind(sqlx::types::Json(pool))
            .execute(&self.pool).await.map_err(|error| postgres_unavailable("import legacy OpenAI settings").with_source(error))?;
        Ok(())
    }

    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl RuntimeSettingsRepository for PgRuntimeSettingsRepository {
    async fn load_runtime_settings(&self) -> StoreResult<RuntimeSettings> {
        load_runtime_settings_from_pool(&self.pool).await
    }

    async fn update_runtime_settings(
        &self,
        update: RuntimeSettingsUpdate,
    ) -> StoreResult<Revision> {
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin runtime settings update").with_source(error)
        })?;
        let (revision, _) =
            update_runtime_settings_in_transaction(&mut transaction, &update).await?;
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit runtime settings update").with_source(error)
        })?;
        Ok(revision)
    }
}

pub(crate) async fn load_runtime_settings_from_pool(pool: &PgPool) -> StoreResult<RuntimeSettings> {
    let row = sqlx::query_as::<_, RuntimeSettingsRow>(
            "select provider_settings_json, coalesce((select jsonb_object_agg(provider_kind, configuration_json) from provider_outbound_user_agents where mode = 'configuration'), '{}'::jsonb) as request_profiles_json, prompt_rewrite_rules_json, codex_privacy_policy_json, settings_revision, config_revision, admin_api_key, turn_state_injection_enabled, excel_default_models, turn_state_models, turn_state_probe_proxy_id, responses_max_decompressed_body_bytes, refresh_margin_seconds,
                    refresh_concurrency, max_concurrent_per_account, max_rpm_per_account, request_interval_ms,
                    rotation_strategy, quota_reset_window_weights_json, model_mappings_json, usage_retention_days, ops_event_retention_days,
                    audit_retention_days, min_codex_desktop_version,
                    min_codex_cli_version, request_tuning_json, updated_at, turn_state_probe_concurrency,
                    overload_wait_action, overload_retry_delays_seconds, openai_guardian_reserved_concurrency, openai_request_settings_json, openai_websocket_pool_json,
                    account_warmup_enabled, account_warmup_cron, account_warmup_model, codex_quota_overdraft_enabled, codex_quota_overdraft_probe_model, session_affinity_ttl_hours, account_affinity_json ->> 'mode' as account_affinity, migrate_session_on_account_loss, require_codex_client, session_error_protection_json
             from runtime_settings where id = 1",
        )
    .fetch_optional(pool)
    .await
    .map_err(|error| postgres_unavailable("load runtime settings").with_source(error))?
    .ok_or_else(|| StoreError::NotFound {
        entity: "runtime settings",
        id: "1".to_owned(),
    })?;
    runtime_settings_from_row(row)
}

impl ProviderRuntimePolicyPort for PgRuntimeSettingsRepository {
    fn load_provider_settings<'a>(
        &'a self,
        provider: &'a gateway_core::routing::ProviderKind,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<gateway_core::account::OpaqueProviderData>, ProviderStoreError>,
    > {
        Box::pin(async move {
            let settings = sqlx::query_scalar::<
                _,
                Option<sqlx::types::Json<serde_json::Map<String, serde_json::Value>>>,
            >(
                "select provider_settings_json -> $1::text from runtime_settings where id = 1",
            )
            .bind(provider.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(|source| provider_unavailable("load provider settings").with_source(source))?;
            Ok(settings.map(|value| gateway_core::account::OpaqueProviderData::new(value.0)))
        })
    }

    fn load_openai_request_settings(
        &self,
    ) -> futures::future::BoxFuture<
        '_,
        Result<gateway_core::settings::OpenAiRequestSettings, ProviderStoreError>,
    > {
        Box::pin(async move {
            let value = sqlx::query_scalar::<
                _,
                sqlx::types::Json<gateway_core::settings::OpenAiRequestSettings>,
            >(
                "select openai_request_settings_json from runtime_settings where id=1"
            )
            .fetch_one(&self.pool)
            .await
            .map_err(|source| {
                provider_unavailable("load OpenAI request settings").with_source(source)
            })?;
            Ok(value.0)
        })
    }

    fn load_request_profile<'a>(
        &'a self,
        provider: &'a gateway_core::routing::ProviderKind,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<gateway_core::account::OpaqueProviderData>, ProviderStoreError>,
    > {
        Box::pin(async move {
            let document = sqlx::query_scalar::<
                _,
                Option<sqlx::types::Json<serde_json::Map<String, serde_json::Value>>>,
            >(
                "select configuration_json from provider_outbound_user_agents where provider_kind = $1 and mode = 'configuration'",
            )
            .bind(provider.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(|source| {
                provider_unavailable("load Provider request profile").with_source(source)
            })?;
            Ok(document
                .flatten()
                .map(|document| gateway_core::account::OpaqueProviderData::new(document.0)))
        })
    }

    fn load_user_agent_override<'a>(
        &'a self,
        provider_kind: &'a gateway_core::routing::ProviderKind,
    ) -> futures::future::BoxFuture<
        'a,
        Result<gateway_core::provider_ports::ProviderUserAgentOverride, ProviderStoreError>,
    > {
        Box::pin(async move {
            super::outbound_user_agent::load_user_agent_override(&self.pool, provider_kind)
                .await
                .map_err(|error| {
                    provider_unavailable("load outbound user-agent").with_source(error)
                })
        })
    }

    fn load_refresh_policy(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<ProviderRefreshPolicy, ProviderStoreError>> {
        Box::pin(async move {
            let settings = RuntimeSettingsRepository::load_runtime_settings(self)
                .await
                .map_err(|error| provider_unavailable("load refresh policy").with_source(error))?;
            let concurrency = NonZeroU32::new(settings.refresh_concurrency)
                .ok_or_else(|| provider_invalid("decode refresh policy"))?;
            ProviderRefreshPolicy::try_new(
                Duration::from_secs(settings.refresh_margin_seconds),
                concurrency,
            )
        })
    }

    fn load_warmup_policy(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<ProviderWarmupPolicy, ProviderStoreError>> {
        Box::pin(async move {
            let settings = RuntimeSettingsRepository::load_runtime_settings(self)
                .await
                .map_err(|_| provider_unavailable("load warmup policy"))?;
            ProviderWarmupPolicy::try_new(
                settings.account_warmup_enabled,
                &settings.account_warmup_cron,
                settings.account_warmup_model,
            )
        })
    }

    fn claim_warmup_slot<'a>(
        &'a self,
        timezone: gateway_core::time::DeploymentTimeZone,
        slot: chrono::NaiveDateTime,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let Some(slot) = timezone.resolve_local(slot) else {
                return Err(provider_invalid("resolve warmup slot"));
            };
            let claimed = sqlx::query_scalar::<_, bool>(
                "update runtime_settings
                 set account_warmup_cursor = $1
                 where id = 1
                   and (account_warmup_cursor is null or account_warmup_cursor < $1)
                 returning true",
            )
            .bind(slot)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| provider_unavailable("claim warmup slot"))?;
            Ok(claimed.unwrap_or(false))
        })
    }
}

pub(crate) async fn load_runtime_settings_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<RuntimeSettings> {
    let row = sqlx::query_as::<_, RuntimeSettingsRow>(
        "select provider_settings_json, coalesce((select jsonb_object_agg(provider_kind, configuration_json) from provider_outbound_user_agents where mode = 'configuration'), '{}'::jsonb) as request_profiles_json, prompt_rewrite_rules_json, codex_privacy_policy_json, settings_revision, config_revision, admin_api_key, turn_state_injection_enabled, excel_default_models, turn_state_models, turn_state_probe_proxy_id, responses_max_decompressed_body_bytes, refresh_margin_seconds,
                refresh_concurrency, max_concurrent_per_account, max_rpm_per_account, request_interval_ms,
                rotation_strategy, quota_reset_window_weights_json, model_mappings_json, usage_retention_days, ops_event_retention_days,
                audit_retention_days, min_codex_desktop_version,
                min_codex_cli_version, request_tuning_json, updated_at, turn_state_probe_concurrency,
                overload_wait_action, overload_retry_delays_seconds, openai_guardian_reserved_concurrency, openai_request_settings_json, openai_websocket_pool_json,
                account_warmup_enabled, account_warmup_cron, account_warmup_model, codex_quota_overdraft_enabled, codex_quota_overdraft_probe_model, session_affinity_ttl_hours, account_affinity_json ->> 'mode' as account_affinity, migrate_session_on_account_loss, require_codex_client, session_error_protection_json
         from runtime_settings where id = 1",
    )
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load runtime settings in transaction").with_source(error))?
    .ok_or_else(|| StoreError::NotFound {
        entity: "runtime settings",
        id: "1".to_owned(),
    })?;
    runtime_settings_from_row(row)
}

pub(crate) async fn update_runtime_settings_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    update: &RuntimeSettingsUpdate,
) -> StoreResult<(Revision, bool)> {
    update.validate()?;
    let previous: Option<sqlx::types::Json<RequestTuningOverrides>> = sqlx::query_scalar(
        "select request_tuning_json from runtime_settings where id = 1 for update",
    )
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| postgres_unavailable("lock request settings"))?;
    if !update.request_profile_updates.is_empty() {
        let replaced: Vec<_> = update
            .request_profile_updates
            .keys()
            .map(|kind| kind.as_str())
            .collect();
        let additions = update.request_profile_updates.values().flatten().count();
        check_profile_capacity(transaction, &replaced, additions).await?;
    }
    let previous = previous.map(|value| value.0).unwrap_or_default();
    let mut tuning = update.request_tuning.clone();
    tuning.websocket_max_age_ms = None;
    tuning.websocket_stream_idle_timeout_ms = None;
    tuning.account_error_protection = tuning
        .account_error_protection
        .or(previous.account_error_protection);
    // 旧管理端整表保存时不认识这个字段，显式 0 才关闭同号业务重试。
    tuning.max_same_account_retries = tuning
        .max_same_account_retries
        .or(previous.max_same_account_retries);
    if !tuning.validate() {
        return Err(StoreError::InvalidData {
            entity: "runtime settings",
            message: "request tuning settings are invalid".into(),
        });
    }
    if let Some(Some(id)) = &update.turn_state_probe_proxy_id {
        // Match proxy edits: lock runtime settings before the referenced proxy row.
        sqlx::query("select id from runtime_settings where id = 1 for update")
            .execute(&mut **transaction)
            .await
            .map_err(|_| postgres_unavailable("lock runtime settings for proxy selection"))?;
        super::proxies::resolve_proxy_selection(
            transaction,
            &gateway_admin::model::proxies::AccountProxySelection::Saved(id.clone()),
        )
        .await?;
    }
    let refresh_margin_seconds =
        i64::try_from(update.refresh_margin_seconds).map_err(|_| invalid_numeric())?;
    let next = sqlx::query_scalar::<_, i64>(
        "update runtime_settings
             set config_revision = config_revision + 1,
                     settings_revision = config_revision + 1,
	                 refresh_margin_seconds = $1,
	                 refresh_concurrency = $2,
	                 max_concurrent_per_account = $3,
	                 request_interval_ms = $4,
	                 rotation_strategy = $5,
	                 model_mappings_json = $6,
	                 usage_retention_days = $7,
	                 ops_event_retention_days = $8,
	                 audit_retention_days = $9,
	                 min_codex_desktop_version = $10,
	                 min_codex_cli_version = $11,
	                 request_tuning_json = $12,
	                 responses_max_decompressed_body_bytes = $13,
	                 turn_state_injection_enabled = coalesce($14, turn_state_injection_enabled),
	                 turn_state_models = $15,
	                 turn_state_probe_proxy_id = case when $16 then $17 else turn_state_probe_proxy_id end,
	                 turn_state_probe_concurrency = coalesce($18, turn_state_probe_concurrency),
                 excel_default_models = $19,
                 openai_guardian_reserved_concurrency = $20,
                 account_warmup_enabled = $21,
                 account_warmup_cron = $22,
                 account_warmup_model = $23,
                 codex_quota_overdraft_enabled = $24,
                 codex_quota_overdraft_probe_model = $25,
                 session_affinity_ttl_hours = coalesce($26, session_affinity_ttl_hours),
                 account_affinity_json = coalesce(jsonb_set(account_affinity_json, '{mode}', to_jsonb($27::text)), account_affinity_json),
                 quota_reset_window_weights_json = $28,
                 openai_request_settings_json = $29,
                 openai_websocket_pool_json = $30,
                 openai_runtime_settings_imported = true,
                 codex_privacy_policy_json = coalesce($31, codex_privacy_policy_json),
                 prompt_rewrite_rules_json = coalesce($32, prompt_rewrite_rules_json),
                 provider_settings_json = provider_settings_json || $33::jsonb,
                 overload_wait_action = $34,
                 overload_retry_delays_seconds = $35,
                 migrate_session_on_account_loss = coalesce($36, migrate_session_on_account_loss),
                 require_codex_client = coalesce($37, require_codex_client),
                 session_error_protection_revision = case
                    when $38::jsonb is not null and (session_error_protection_json - 'message') is distinct from ($38::jsonb - 'message')
                    then config_revision + 1 else session_error_protection_revision end,
                 session_error_protection_json = coalesce($38::jsonb, session_error_protection_json),
                 max_rpm_per_account = $39,
                 updated_at = now()
	             where id = 1
	             returning config_revision",
    )
    .bind(refresh_margin_seconds)
    .bind(i64::from(update.refresh_concurrency))
    .bind(i64::from(update.max_concurrent_per_account))
    .bind(i64::try_from(update.request_interval_ms).map_err(|_| invalid_numeric())?)
    .bind(&update.rotation_strategy)
    .bind(sqlx::types::Json(&update.model_mappings))
    .bind(i64::from(update.usage_retention_days))
    .bind(i64::from(update.ops_event_retention_days))
    .bind(i64::from(update.audit_retention_days))
    .bind(update.min_codex_desktop_version.as_deref())
    .bind(update.min_codex_cli_version.as_deref())
    .bind(sqlx::types::Json(&tuning))
    .bind(
        i64::try_from(update.responses_max_decompressed_body_bytes)
            .map_err(|_| invalid_numeric())?,
    )
    .bind(update.turn_state_injection_enabled)
    .bind(&update.turn_state_models)
    .bind(update.turn_state_probe_proxy_id.is_some())
    .bind(update.turn_state_probe_proxy_id.as_ref().and_then(Option::as_deref))
    .bind(update.turn_state_probe_concurrency.map(i64::from))
    .bind(update.excel_default_models.as_slice())
    .bind(i64::from(update.openai_guardian_reserved_concurrency))
    .bind(update.account_warmup_enabled)
    .bind(&update.account_warmup_cron)
    .bind(update.account_warmup_model.as_deref())
    .bind(update.codex_quota_overdraft_enabled)
    .bind(&update.codex_quota_overdraft_probe_model)
    .bind(update.session_affinity_ttl_hours.map(i64::from))
    .bind(update.account_affinity.map(|mode| mode.as_str()))
    .bind(sqlx::types::Json(update.quota_reset_window_weights))
    .bind(sqlx::types::Json(&update.openai_request_settings))
    .bind(sqlx::types::Json(&update.openai_websocket_pool))
    .bind(update.codex_privacy_policy.as_ref().map(sqlx::types::Json))
    .bind(update.prompt_rewrite_rules.as_ref().map(sqlx::types::Json))
    .bind(sqlx::types::Json(update.provider_settings.iter()
        .map(|(kind, value)| (kind.as_str(), value.expose_to_provider())).collect::<BTreeMap<_, _>>()))
    .bind(update.overload_wait_action.as_str())
    .bind(update.overload_retry_delays_seconds.iter().copied().map(i64::from).collect::<Vec<_>>())
    .bind(update.migrate_session_on_account_loss)
    .bind(update.require_codex_client)
    .bind(update.session_error_protection.as_ref().map(sqlx::types::Json))
    .bind(i64::from(update.max_rpm_per_account))
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("update runtime settings in transaction").with_source(error))?
    .ok_or_else(|| StoreError::NotFound {
        entity: "runtime settings",
        id: "1".to_owned(),
    })?;
    let mut profile_reset = false;
    for (provider, profile) in &update.request_profile_updates {
        match profile {
            Some(profile) => {
                sqlx::query("insert into provider_outbound_user_agents (provider_kind, mode, custom_user_agent, configuration_json) values ($1, 'configuration', null, $2) on conflict (provider_kind) do update set mode = 'configuration', custom_user_agent = null, configuration_json = excluded.configuration_json, updated_at = now()")
                    .bind(provider.as_str()).bind(sqlx::types::Json(profile.expose_to_provider()))
                    .execute(&mut **transaction).await
                    .map_err(|error| postgres_unavailable("save global client profile").with_source(error))?;
            }
            None => {
                // Preserve legacy_selection. Custom UA modes are not in the settings projection.
                let result = sqlx::query(
                    "update provider_outbound_user_agents
                     set mode = 'default', custom_user_agent = null, configuration_json = null,
                         updated_at = now()
                     where provider_kind = $1 and mode <> 'default'",
                )
                .bind(provider.as_str())
                .execute(&mut **transaction)
                .await
                .map_err(|error| {
                    postgres_unavailable("reset global client profile").with_source(error)
                })?;
                profile_reset |= result.rows_affected() > 0;
            }
        }
    }
    let revision = Revision::new(u64::try_from(next).map_err(|_| invalid_numeric())?)?;
    Ok((revision, profile_reset))
}

pub(crate) async fn bump_config_revision_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<Revision> {
    let next = sqlx::query_scalar::<_, i64>(
        "update runtime_settings
         set config_revision = config_revision + 1, updated_at = now()
         where id = 1
         returning config_revision",
    )
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| {
        postgres_unavailable("bump config revision in transaction").with_source(error)
    })?
    .ok_or_else(|| StoreError::NotFound {
        entity: "runtime settings",
        id: "1".to_owned(),
    })?;
    Revision::new(u64::try_from(next).map_err(|_| invalid_numeric())?)
}

/// 更新 admin_api_key 字段，config revision 由调用方 bump。
pub(crate) async fn update_admin_api_key_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    admin_api_key: Option<String>,
) -> StoreResult<()> {
    sqlx::query(
        "update runtime_settings
         set admin_api_key = $1,
             updated_at = now()
         where id = 1",
    )
    .bind(admin_api_key.as_deref())
    .execute(&mut **transaction)
    .await
    .map_err(|error| {
        postgres_unavailable("update admin api key in transaction").with_source(error)
    })?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct RuntimeSettingsRow {
    provider_settings_json:
        sqlx::types::Json<BTreeMap<String, serde_json::Map<String, serde_json::Value>>>,
    prompt_rewrite_rules_json:
        sqlx::types::Json<Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>>,
    request_profiles_json:
        sqlx::types::Json<BTreeMap<String, serde_json::Map<String, serde_json::Value>>>,
    codex_privacy_policy_json:
        sqlx::types::Json<gateway_core::settings::privacy::CodexPrivacyPolicy>,
    openai_request_settings_json: sqlx::types::Json<gateway_core::settings::OpenAiRequestSettings>,
    openai_websocket_pool_json:
        sqlx::types::Json<gateway_core::settings::OpenAiWebSocketPoolSettings>,
    config_revision: i64,
    settings_revision: i64,
    admin_api_key: Option<String>,
    turn_state_injection_enabled: bool,
    turn_state_models: Vec<String>,
    excel_default_models: Vec<String>,
    turn_state_probe_proxy_id: Option<String>,
    turn_state_probe_concurrency: i32,
    responses_max_decompressed_body_bytes: i64,
    refresh_margin_seconds: i64,
    refresh_concurrency: i64,
    max_concurrent_per_account: i64,
    max_rpm_per_account: i64,
    request_interval_ms: i64,
    rotation_strategy: String,
    quota_reset_window_weights_json: sqlx::types::Json<gateway_core::account::QuotaResetConfig>,
    model_mappings_json: sqlx::types::Json<BTreeMap<String, String>>,
    usage_retention_days: i64,
    ops_event_retention_days: i64,
    audit_retention_days: i64,
    require_codex_client: bool,
    min_codex_desktop_version: Option<String>,
    min_codex_cli_version: Option<String>,
    request_tuning_json: Option<sqlx::types::Json<RequestTuningOverrides>>,
    updated_at: DateTime<Utc>,
    overload_wait_action: String,
    overload_retry_delays_seconds: Vec<i64>,
    openai_guardian_reserved_concurrency: i64,
    account_warmup_enabled: bool,
    account_warmup_cron: String,
    account_warmup_model: Option<String>,
    codex_quota_overdraft_enabled: bool,
    codex_quota_overdraft_probe_model: String,
    session_affinity_ttl_hours: i64,
    account_affinity: String,
    migrate_session_on_account_loss: bool,
    session_error_protection_json: sqlx::types::Json<gateway_core::account::SessionErrorProtection>,
}

fn runtime_settings_from_row(row: RuntimeSettingsRow) -> StoreResult<RuntimeSettings> {
    Ok(RuntimeSettings {
        provider_settings: row
            .provider_settings_json
            .0
            .into_iter()
            .map(|(kind, value)| {
                let kind = gateway_core::routing::ProviderKind::new(kind).map_err(|_| {
                    StoreError::InvalidData {
                        entity: "provider settings",
                        message: "invalid provider identifier".to_owned(),
                    }
                })?;
                Ok((kind, gateway_core::account::OpaqueProviderData::new(value)))
            })
            .collect::<StoreResult<_>>()?,
        prompt_rewrite_rules: row.prompt_rewrite_rules_json.0,
        request_profiles: super::client_keys::decode_request_profiles(row.request_profiles_json.0)?,
        codex_privacy_policy: row.codex_privacy_policy_json.0,
        openai_request_settings: row.openai_request_settings_json.0,
        openai_websocket_pool: row.openai_websocket_pool_json.0,
        account_affinity: gateway_core::account::AccountAffinity::parse(&row.account_affinity)
            .ok_or_else(|| StoreError::InvalidData {
                entity: "runtime settings",
                message: "invalid account affinity".to_owned(),
            })?,
        config_revision: Revision::new(to_u64(row.config_revision)?)?,
        settings_revision: Revision::new(to_u64(row.settings_revision)?)?,
        admin_api_key: row.admin_api_key,
        turn_state_injection_enabled: row.turn_state_injection_enabled,
        turn_state_models: row.turn_state_models,
        excel_default_models: gateway_core::account::ExcelModels::try_from(
            row.excel_default_models,
        )
        .map_err(|_| invalid_numeric())?,
        turn_state_probe_proxy_id: row.turn_state_probe_proxy_id,
        turn_state_probe_concurrency: to_u32(i64::from(row.turn_state_probe_concurrency))?,
        responses_max_decompressed_body_bytes: to_u64(row.responses_max_decompressed_body_bytes)?,
        refresh_margin_seconds: to_u64(row.refresh_margin_seconds)?,
        refresh_concurrency: to_u32(row.refresh_concurrency)?,
        max_concurrent_per_account: to_u32(row.max_concurrent_per_account)?,
        max_rpm_per_account: to_u32(row.max_rpm_per_account)?,
        request_interval_ms: to_u64(row.request_interval_ms)?,
        rotation_strategy: row.rotation_strategy,
        quota_reset_window_weights: row.quota_reset_window_weights_json.0,
        model_mappings: row.model_mappings_json.0,
        usage_retention_days: to_u32(row.usage_retention_days)?,
        ops_event_retention_days: to_u32(row.ops_event_retention_days)?,
        audit_retention_days: to_u32(row.audit_retention_days)?,
        min_codex_desktop_version: row.min_codex_desktop_version,
        min_codex_cli_version: row.min_codex_cli_version,
        request_tuning: row
            .request_tuning_json
            .map_or_else(RequestTuningOverrides::default, |value| value.0),
        overload_wait_action: gateway_core::settings::OverloadWaitAction::parse(
            &row.overload_wait_action,
        )
        .ok_or_else(|| StoreError::InvalidData {
            entity: "runtime settings",
            message: "invalid overload wait action".to_owned(),
        })?,
        overload_retry_delays_seconds: row
            .overload_retry_delays_seconds
            .into_iter()
            .map(to_u32)
            .collect::<StoreResult<_>>()?,
        openai_guardian_reserved_concurrency: to_u32(row.openai_guardian_reserved_concurrency)?,
        account_warmup_enabled: row.account_warmup_enabled,
        account_warmup_cron: row.account_warmup_cron,
        account_warmup_model: row.account_warmup_model,
        codex_quota_overdraft_enabled: row.codex_quota_overdraft_enabled,
        codex_quota_overdraft_probe_model: row.codex_quota_overdraft_probe_model,
        updated_at: row.updated_at,
        session_affinity_ttl_hours: to_u32(row.session_affinity_ttl_hours)?,
        migrate_session_on_account_loss: row.migrate_session_on_account_loss,
        require_codex_client: row.require_codex_client,
        session_error_protection: row.session_error_protection_json.0,
    })
}

fn to_u64(value: i64) -> StoreResult<u64> {
    u64::try_from(value).map_err(|_| invalid_numeric())
}

fn to_u32(value: i64) -> StoreResult<u32> {
    u32::try_from(value).map_err(|_| invalid_numeric())
}

fn invalid_numeric() -> StoreError {
    StoreError::InvalidData {
        entity: "runtime settings",
        message: "numeric field is outside its supported range".to_owned(),
    }
}

fn provider_unavailable(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::Unavailable, operation)
}

fn provider_invalid(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::InvalidData, operation)
}

fn valid_model_mappings(mappings: &BTreeMap<String, String>) -> bool {
    mappings.len() <= 512
        && mappings.iter().all(|(requested, upstream)| {
            valid_model_name(requested, 256) && valid_model_name(upstream, 256)
        })
}

fn valid_turn_state_models(models: &[String]) -> bool {
    !models.is_empty()
        && models.len() <= 64
        && models.iter().all(|model| {
            model == model.trim()
                && model == &model.to_ascii_lowercase()
                && valid_model_name(model, 256)
        })
        && models
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == models.len()
}

fn valid_model_name(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

fn valid_client_version(value: Option<&str>) -> bool {
    value.is_none_or(|value| CodexClientVersion::parse(value).is_ok())
}

fn valid_required_model_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value == value.trim()
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

pub(super) fn invalid_profile(message: &'static str) -> StoreError {
    StoreError::InvalidData {
        entity: "request profiles",
        message: message.to_owned(),
    }
}

// Both writers already hold the runtime_settings lock. Exclude every replaced
// entry before counting additions, including resets and legacy UA overrides.
pub(super) async fn check_profile_capacity(
    tx: &mut Transaction<'_, Postgres>,
    replaced: &[&str],
    additions: usize,
) -> StoreResult<()> {
    let retained: i64 = sqlx::query_scalar(
        "select count(*) from provider_outbound_user_agents
        where mode='configuration' and not (provider_kind = any($1::text[]))",
    )
    .bind(replaced)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| postgres_unavailable("count retained request profiles").with_source(error))?;
    let retained = usize::try_from(retained).map_err(|_| invalid_numeric())?;
    gateway_admin::model::settings::validate_request_profile_count(
        retained.saturating_add(additions),
    )
    .map_err(invalid_profile)
}

pub(super) fn changed_settings(
    before: &RuntimeSettings,
    saved: &RuntimeSettings,
    profile_reset: bool,
) -> Vec<String> {
    [
        (
            before.provider_settings != saved.provider_settings,
            "provider_settings_json",
        ),
        (
            before.prompt_rewrite_rules != saved.prompt_rewrite_rules,
            "prompt_rewrite_rules_json",
        ),
        (
            profile_reset || before.request_profiles != saved.request_profiles,
            "provider_request_profiles_json",
        ),
        (
            before.codex_privacy_policy != saved.codex_privacy_policy,
            "codex_privacy_policy_json",
        ),
        (
            before.migrate_session_on_account_loss != saved.migrate_session_on_account_loss,
            "migrate_session_on_account_loss",
        ),
        (
            before.require_codex_client != saved.require_codex_client,
            "require_codex_client",
        ),
        (
            before.session_error_protection != saved.session_error_protection,
            "session_error_protection",
        ),
        (
            before.account_affinity != saved.account_affinity,
            "account_affinity",
        ),
        (
            before.session_affinity_ttl_hours != saved.session_affinity_ttl_hours,
            "session_affinity_ttl_hours",
        ),
        (
            before.turn_state_injection_enabled != saved.turn_state_injection_enabled,
            "turn_state_injection_enabled",
        ),
        (
            before.turn_state_models != saved.turn_state_models,
            "turn_state_models",
        ),
        (
            before.excel_default_models != saved.excel_default_models,
            "excel_default_models",
        ),
        (
            before.turn_state_probe_proxy_id != saved.turn_state_probe_proxy_id,
            "turn_state_probe_proxy_id",
        ),
        (
            before.turn_state_probe_concurrency != saved.turn_state_probe_concurrency,
            "turn_state_probe_concurrency",
        ),
        (
            before.responses_max_decompressed_body_bytes
                != saved.responses_max_decompressed_body_bytes,
            "responses_max_decompressed_body_bytes",
        ),
        (
            before.refresh_margin_seconds != saved.refresh_margin_seconds,
            "refresh_margin_seconds",
        ),
        (
            before.refresh_concurrency != saved.refresh_concurrency,
            "refresh_concurrency",
        ),
        (
            before.max_rpm_per_account != saved.max_rpm_per_account,
            "max_rpm_per_account",
        ),
        (
            before.max_concurrent_per_account != saved.max_concurrent_per_account,
            "max_concurrent_per_account",
        ),
        (
            before.overload_wait_action != saved.overload_wait_action,
            "overload_wait_action",
        ),
        (
            before.overload_retry_delays_seconds != saved.overload_retry_delays_seconds,
            "overload_retry_delays_seconds",
        ),
        (
            before.openai_guardian_reserved_concurrency
                != saved.openai_guardian_reserved_concurrency,
            "openai_guardian_reserved_concurrency",
        ),
        (
            before.openai_request_settings != saved.openai_request_settings,
            "openai_request_settings_json",
        ),
        (
            before.openai_websocket_pool != saved.openai_websocket_pool,
            "openai_websocket_pool_json",
        ),
        (
            before.account_warmup_enabled != saved.account_warmup_enabled,
            "account_warmup_enabled",
        ),
        (
            before.account_warmup_cron != saved.account_warmup_cron,
            "account_warmup_cron",
        ),
        (
            before.account_warmup_model != saved.account_warmup_model,
            "account_warmup_model",
        ),
        (
            before.codex_quota_overdraft_enabled != saved.codex_quota_overdraft_enabled,
            "codex_quota_overdraft_enabled",
        ),
        (
            before.codex_quota_overdraft_probe_model != saved.codex_quota_overdraft_probe_model,
            "codex_quota_overdraft_probe_model",
        ),
        (
            before.request_interval_ms != saved.request_interval_ms,
            "request_interval_ms",
        ),
        (
            before.rotation_strategy != saved.rotation_strategy,
            "rotation_strategy",
        ),
        (
            before.quota_reset_window_weights != saved.quota_reset_window_weights,
            "quota_reset_window_weights_json",
        ),
        (
            before.model_mappings != saved.model_mappings,
            "model_mappings_json",
        ),
        (
            before.min_codex_desktop_version != saved.min_codex_desktop_version,
            "min_codex_desktop_version",
        ),
        (
            before.min_codex_cli_version != saved.min_codex_cli_version,
            "min_codex_cli_version",
        ),
        (
            before.usage_retention_days != saved.usage_retention_days,
            "usage_retention_days",
        ),
        (
            before.ops_event_retention_days != saved.ops_event_retention_days,
            "ops_event_retention_days",
        ),
        (
            before.audit_retention_days != saved.audit_retention_days,
            "audit_retention_days",
        ),
        (
            before.request_tuning != saved.request_tuning,
            "request_tuning_json",
        ),
    ]
    .into_iter()
    .filter(|(changed, _)| *changed)
    .map(|(_, name)| name.to_owned())
    .collect()
}
