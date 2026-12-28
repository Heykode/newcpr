//! 终态配置表的一致性 `RuntimeSnapshot` 输入读取。

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use async_trait::async_trait;
use gateway_admin::model::settings::RequestTuningOverrides;
use gateway_core::account::ProviderAccountId;
use gateway_core::routing::{
    AccountGroupId, ConfigRevision,
    snapshot::{
        SnapshotAccountGroupFacts, SnapshotAccountGroupMemberFacts, SnapshotClientPolicyFacts,
        SnapshotFacts, SnapshotProviderAccountFacts, SnapshotSettingsFacts, SnapshotStoreError,
        SnapshotStorePort,
    },
};
use sqlx::{PgPool, Postgres, Transaction};

use crate::{Revision, StoreError, StoreResult, postgres_unavailable};

use super::ClientApiKeySnapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRuntimeSettings {
    pub prompt_rewrite_rules: Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>,
    pub codex_privacy_policy: gateway_core::settings::privacy::CodexPrivacyPolicy,
    pub pricing: gateway_core::metering::PricingOverrides,
    pub openai_request_settings: gateway_core::settings::OpenAiRequestSettings,
    pub openai_websocket_pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
    pub request_profiles:
        BTreeMap<gateway_core::routing::ProviderKind, gateway_core::account::OpaqueProviderData>,
    pub responses_max_decompressed_body_bytes: u64,
    pub account_affinity: gateway_core::account::AccountAffinity,
    pub codex_quota_overdraft_enabled: bool,
    pub codex_quota_overdraft_probe_model: String,
    pub session_affinity_ttl_hours: u32,
    pub session_error_protection_revision: u64,
    pub migrate_session_on_account_loss: bool,
    pub require_codex_client: bool,
    pub session_error_protection: gateway_core::account::SessionErrorProtection,
    pub refresh_margin_seconds: u64,
    pub refresh_concurrency: u32,
    pub max_concurrent_per_account: u32,
    pub max_rpm_per_account: u32,
    pub request_interval_ms: u64,
    pub rotation_strategy: String,
    pub quota_reset_window_weights: gateway_core::account::QuotaResetConfig,
    pub model_mappings: BTreeMap<String, String>,
    pub min_codex_desktop_version: Option<String>,
    pub min_codex_cli_version: Option<String>,
    pub request_tuning: RequestTuningOverrides,
    pub overload_wait_action: gateway_core::settings::OverloadWaitAction,
    pub overload_retry_delays_seconds: Vec<u32>,
    pub openai_guardian_reserved_concurrency: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshotData {
    pub schedules: gateway_core::account::duty::AccountSchedules,
    pub config_revision: Revision,
    pub observed_current_revision: Revision,
    pub settings: SnapshotRuntimeSettings,
    pub client_api_keys: Vec<ClientApiKeySnapshot>,
    pub account_groups: Vec<SnapshotAccountGroupData>,
    pub provider_accounts: Vec<SnapshotProviderAccountData>,
    pub group_memberships: Vec<SnapshotGroupMembershipData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotAccountGroupData {
    pub permissions: gateway_core::account::GroupPermissions,
    pub model_access: gateway_core::account::AccountModelAccess,
    pub fast_mode: gateway_core::account::FastMode,
    pub id: AccountGroupId,
    pub name: String,
    pub enabled: bool,
    pub disable_fast: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotProviderAccountData {
    pub authentication_kind: String,
    pub excel_models: std::collections::BTreeSet<String>,
    pub id: String,
    pub provider_kind: String,
    pub concurrency_limit: Option<u32>,
    pub model_access: gateway_core::account::AccountModelAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotGroupMembershipData {
    pub group_id: AccountGroupId,
    pub account_id: String,
}

#[async_trait]
pub trait RuntimeSnapshotRepository: Send + Sync {
    async fn load_runtime_snapshot(&self) -> StoreResult<RuntimeSnapshotData>;
    async fn current_config_revision(&self) -> StoreResult<Revision>;
}

#[derive(Clone)]
struct RevisionRead {
    started: Instant,
    revision: Result<ConfigRevision, SnapshotStoreError>,
}

#[derive(Clone)]
pub struct PgRuntimeSnapshotRepository {
    reads: Arc<super::admission_reads::AdmissionReads>,
    revision_read: Arc<tokio::sync::Mutex<Option<RevisionRead>>>,
    pool: PgPool,
    timezone: gateway_core::time::DeploymentTimeZone,
}

impl PgRuntimeSnapshotRepository {
    async fn shared_revision(&self) -> Result<ConfigRevision, SnapshotStoreError> {
        // 只给查询开始前已经到达的请求共享结果，等待连接也计入可合并区间
        let requested = Instant::now();
        let mut last = self.revision_read.lock().await;
        if let Some(read) = last.as_ref()
            && read.started > requested
        {
            return read.revision.clone();
        }
        let mut connection = crate::timing::observe("pg_revision_acquire", self.pool.acquire())
            .await
            .map_err(|_| SnapshotStoreError::unavailable())?;
        let started = Instant::now();
        let revision = crate::timing::observe("pg_revision_query", read_revision(&mut *connection))
            .await
            .map_err(|_| SnapshotStoreError::unavailable())
            .and_then(core_revision);
        *last = Some(RevisionRead {
            started,
            revision: revision.clone(),
        });
        revision
    }

    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            reads: Default::default(),
            revision_read: Default::default(),
            timezone: Default::default(),
        }
    }

    #[must_use]
    pub fn with_timezone(mut self, timezone: gateway_core::time::DeploymentTimeZone) -> Self {
        self.timezone = timezone;
        self
    }
}

#[async_trait]
impl RuntimeSnapshotRepository for PgRuntimeSnapshotRepository {
    async fn load_runtime_snapshot(&self) -> StoreResult<RuntimeSnapshotData> {
        let mut transaction =
            self.pool.begin().await.map_err(|error| {
                postgres_unavailable("begin runtime snapshot").with_source(error)
            })?;
        sqlx::query("set transaction isolation level repeatable read read only")
            .execute(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("configure runtime snapshot transaction").with_source(error)
            })?;

        let (config_revision, settings) = load_settings(&mut transaction).await?;
        let client_api_keys = load_client_keys(&mut transaction).await?;
        let account_groups = load_account_groups(&mut transaction).await?;
        let provider_accounts = load_provider_accounts(&mut transaction).await?;
        let mut schedules = super::account_schedules::load_schedules(&mut transaction).await?;
        schedules.timezone = self.timezone;
        let group_memberships = load_group_memberships(&mut transaction).await?;
        transaction
            .commit()
            .await
            .map_err(|error| postgres_unavailable("commit runtime snapshot").with_source(error))?;

        let observed_current_revision =
            RuntimeSnapshotRepository::current_config_revision(self).await?;
        Ok(RuntimeSnapshotData {
            schedules,
            config_revision,
            observed_current_revision,
            settings,
            client_api_keys,
            account_groups,
            provider_accounts,
            group_memberships,
        })
    }

    async fn current_config_revision(&self) -> StoreResult<Revision> {
        read_revision(&self.pool).await
    }
}

async fn read_revision(connection: impl sqlx::postgres::PgExecutor<'_>) -> StoreResult<Revision> {
    let revision =
        sqlx::query_scalar::<_, i64>("select config_revision from runtime_settings where id = 1")
            .fetch_optional(connection)
            .await
            .map_err(|error| {
                postgres_unavailable("read current config revision").with_source(error)
            })?
            .ok_or_else(|| StoreError::NotFound {
                entity: "runtime settings",
                id: "1".to_owned(),
            })?;
    revision_from_i64(revision)
}

impl SnapshotStorePort for PgRuntimeSnapshotRepository {
    fn load_snapshot_facts(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<SnapshotFacts, SnapshotStoreError>> {
        Box::pin(async move {
            let data = self
                .load_runtime_snapshot()
                .await
                .map_err(|_| SnapshotStoreError::unavailable())?;
            let config_revision = core_revision(data.config_revision)?;
            let observed_current_revision = core_revision(data.observed_current_revision)?;
            let settings = SnapshotSettingsFacts::new(
                data.settings.max_concurrent_per_account,
                data.settings.request_interval_ms,
                data.settings.rotation_strategy,
                data.settings.model_mappings,
                data.settings.min_codex_desktop_version,
                data.settings.min_codex_cli_version,
            )
            .with_max_rpm_per_account(data.settings.max_rpm_per_account)
            .with_request_profiles(data.settings.request_profiles)
            .with_pricing(data.settings.pricing)
            .with_codex_privacy_policy(data.settings.codex_privacy_policy)
            .with_prompt_rewrite_rules(data.settings.prompt_rewrite_rules)
            .with_quota_reset_window_weights(data.settings.quota_reset_window_weights)
            .with_responses_max_decompressed_body_bytes(
                data.settings.responses_max_decompressed_body_bytes,
            )
            .with_request_location(data.settings.request_tuning.effective_request_location())
            .with_openai_runtime_settings(
                data.settings.openai_request_settings,
                data.settings.openai_websocket_pool,
            )
            .with_session_error_protection(
                data.settings.session_error_protection,
                data.settings.session_error_protection_revision,
            )
            .with_require_codex_client(data.settings.require_codex_client)
            .with_migrate_session_on_account_loss(data.settings.migrate_session_on_account_loss)
            .with_account_error_protection(
                data.settings
                    .request_tuning
                    .account_error_protection
                    .clone()
                    .unwrap_or_default(),
            )
            .with_request_tuning(to_core_request_tuning(
                data.settings.request_tuning,
                data.settings.openai_websocket_pool,
            ))
            .with_overload_retry(
                data.settings.overload_wait_action,
                data.settings.overload_retry_delays_seconds,
            )
            .with_openai_guardian_reserved_concurrency(
                data.settings.openai_guardian_reserved_concurrency,
            )
            .with_session_affinity_ttl_hours(data.settings.session_affinity_ttl_hours)
            .with_account_affinity(data.settings.account_affinity);
            let settings = settings.with_codex_quota_overdraft(
                data.settings.codex_quota_overdraft_enabled,
                data.settings.codex_quota_overdraft_probe_model,
            );
            let client_policies = data
                .client_api_keys
                .into_iter()
                .map(|key| {
                    SnapshotClientPolicyFacts::new(
                        key.id,
                        key.plaintext_key,
                        key.group_ids,
                        key.limits,
                    )
                    .with_name(key.name)
                    .with_request_profiles(key.request_profiles)
                    .with_peer_sharing(key.peer_sharing)
                    .with_validity(key.validity)
                })
                .collect();
            let account_groups = data
                .account_groups
                .into_iter()
                .map(|group| {
                    SnapshotAccountGroupFacts::new(group.id, group.name, group.enabled)
                        .with_disable_fast(group.disable_fast)
                        .with_fast_mode(group.fast_mode)
                        .with_permissions(group.permissions)
                        .with_model_access(group.model_access)
                })
                .collect();
            let provider_accounts = data
                .provider_accounts
                .into_iter()
                .map(|account| {
                    ProviderAccountId::new(account.id)
                        .map(|id| {
                            SnapshotProviderAccountFacts::new(id, account.provider_kind)
                                .with_authentication_kind(account.authentication_kind)
                                .with_excel_models(account.excel_models)
                                .with_concurrency_limit(account.concurrency_limit)
                                .with_model_access(account.model_access)
                        })
                        .map_err(|_| SnapshotStoreError::unavailable())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let group_memberships = data
                .group_memberships
                .into_iter()
                .map(|membership| {
                    ProviderAccountId::new(membership.account_id)
                        .map(|account_id| {
                            SnapshotAccountGroupMemberFacts::new(membership.group_id, account_id)
                        })
                        .map_err(|_| SnapshotStoreError::unavailable())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(SnapshotFacts::new(
                config_revision,
                observed_current_revision,
                settings,
                client_policies,
                account_groups,
                provider_accounts,
                group_memberships,
            )
            .with_schedules(data.schedules))
        })
    }

    fn current_config_revision(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<ConfigRevision, SnapshotStoreError>> {
        Box::pin(async move {
            self.reads
                .run(
                    self.pool.options().get_acquire_timeout(),
                    crate::timing::observe("pg_revision", self.shared_revision()),
                )
                .await
                .map_err(|_| SnapshotStoreError::unavailable())?
        })
    }
}

fn core_revision(revision: Revision) -> Result<ConfigRevision, SnapshotStoreError> {
    ConfigRevision::new(revision.get()).map_err(|_| SnapshotStoreError::unavailable())
}

fn to_core_request_tuning(
    overrides: RequestTuningOverrides,
    pool: gateway_core::settings::OpenAiWebSocketPoolSettings,
) -> gateway_core::routing::RequestTuning {
    let defaults = gateway_core::routing::RequestTuning::default();
    gateway_core::routing::RequestTuning {
        max_account_switches: overrides
            .max_account_switches
            .unwrap_or(defaults.max_account_switches),
        max_same_account_retries: overrides
            .max_same_account_retries
            .unwrap_or(defaults.max_same_account_retries),
        max_request_attempts: overrides
            .max_request_attempts
            .unwrap_or(defaults.max_request_attempts),
        websocket_max_retries: overrides
            .websocket_max_retries
            .unwrap_or(defaults.websocket_max_retries),
        stream_prefetch_bytes: overrides
            .stream_prefetch_bytes
            .unwrap_or(defaults.stream_prefetch_bytes),
        smart_scheduling: overrides
            .smart_scheduling
            .unwrap_or(defaults.smart_scheduling),
        websocket_max_age_ms: pool.max_age_ms,
        websocket_stream_idle_timeout_ms: pool.stream_idle_timeout_ms,
        websocket_failure_threshold: overrides
            .websocket_failure_threshold
            .unwrap_or(defaults.websocket_failure_threshold),
        websocket_failure_window_ms: overrides
            .websocket_failure_window_ms
            .unwrap_or(defaults.websocket_failure_window_ms),
        websocket_failure_open_duration_ms: overrides
            .websocket_failure_open_duration_ms
            .unwrap_or(defaults.websocket_failure_open_duration_ms),
        rate_limit_cooldown_seconds: overrides
            .rate_limit_cooldown_seconds
            .unwrap_or(defaults.rate_limit_cooldown_seconds),
        max_retry_after_seconds: overrides
            .max_retry_after_seconds
            .unwrap_or(defaults.max_retry_after_seconds),
        openai_location_override_enabled: overrides
            .openai_location_override_enabled
            .unwrap_or(defaults.openai_location_override_enabled),
        max_waiting_per_key: overrides
            .max_waiting_per_key
            .unwrap_or(defaults.max_waiting_per_key),
        key_concurrency_wait_timeout_seconds: overrides
            .key_concurrency_wait_timeout_seconds
            .unwrap_or(defaults.key_concurrency_wait_timeout_seconds),
        switch_account_on_queue_failure: overrides
            .switch_account_on_queue_failure
            .unwrap_or(defaults.switch_account_on_queue_failure),
        account_busy_wait_enabled: overrides
            .account_busy_wait_enabled
            .unwrap_or(defaults.account_busy_wait_enabled),
        max_waiting_per_account: overrides
            .max_waiting_per_account
            .unwrap_or(defaults.max_waiting_per_account),
        account_concurrency_wait_timeout_seconds: overrides
            .account_concurrency_wait_timeout_seconds
            .unwrap_or(defaults.account_concurrency_wait_timeout_seconds),
    }
}

async fn load_settings(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<(Revision, SnapshotRuntimeSettings)> {
    #[derive(sqlx::FromRow)]
    struct SettingsRow {
        prompt_rewrite_rules_json:
            sqlx::types::Json<Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule>>,
        codex_privacy_policy_json:
            sqlx::types::Json<gateway_core::settings::privacy::CodexPrivacyPolicy>,
        pricing_overrides_json: sqlx::types::Json<gateway_core::metering::PricingOverrides>,
        pricing_synced_json: sqlx::types::Json<gateway_core::metering::PricingOverrides>,
        openai_request_settings: sqlx::types::Json<gateway_core::settings::OpenAiRequestSettings>,
        openai_websocket_pool:
            sqlx::types::Json<gateway_core::settings::OpenAiWebSocketPoolSettings>,
        request_profiles:
            sqlx::types::Json<BTreeMap<String, serde_json::Map<String, serde_json::Value>>>,
        config_revision: i64,
        refresh_margin_seconds: i64,
        refresh_concurrency: i64,
        max_concurrent_per_account: i64,
        max_rpm_per_account: i64,
        request_interval_ms: i64,
        rotation_strategy: String,
        quota_reset_window_weights_json: sqlx::types::Json<gateway_core::account::QuotaResetConfig>,
        model_mappings_json: sqlx::types::Json<BTreeMap<String, String>>,
        min_codex_desktop_version: Option<String>,
        min_codex_cli_version: Option<String>,
        request_tuning_json: Option<sqlx::types::Json<RequestTuningOverrides>>,
        responses_max_decompressed_body_bytes: i64,
        overload_wait_action: String,
        overload_retry_delays_seconds: Vec<i64>,
        openai_guardian_reserved_concurrency: i64,
        session_affinity_ttl_hours: i64,
        account_affinity: String,
        migrate_session_on_account_loss: bool,
        require_codex_client: bool,
        session_error_protection_revision: i64,
        session_error_protection_json:
            sqlx::types::Json<gateway_core::account::SessionErrorProtection>,
        codex_quota_overdraft_enabled: bool,
        codex_quota_overdraft_probe_model: String,
    }
    let row = sqlx::query_as::<_, SettingsRow>(
        "select prompt_rewrite_rules_json, codex_privacy_policy_json, pricing_overrides_json, pricing_synced_json, coalesce((select jsonb_object_agg(provider_kind, configuration_json) from provider_outbound_user_agents where mode = 'configuration'), '{}'::jsonb) as request_profiles,
                openai_request_settings_json as openai_request_settings, openai_websocket_pool_json as openai_websocket_pool, config_revision, refresh_margin_seconds, refresh_concurrency,
                max_concurrent_per_account, max_rpm_per_account, request_interval_ms, rotation_strategy, quota_reset_window_weights_json,
                model_mappings_json, min_codex_desktop_version,
                min_codex_cli_version, request_tuning_json,
                responses_max_decompressed_body_bytes,
                overload_wait_action, overload_retry_delays_seconds, openai_guardian_reserved_concurrency, session_affinity_ttl_hours, account_affinity_json ->> 'mode' as account_affinity,
                migrate_session_on_account_loss, require_codex_client, session_error_protection_revision, session_error_protection_json,
                codex_quota_overdraft_enabled, codex_quota_overdraft_probe_model
         from runtime_settings where id = 1",
    )
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load snapshot settings").with_source(error))?
    .ok_or_else(|| StoreError::NotFound {
        entity: "runtime settings",
        id: "1".to_owned(),
    })?;
    Ok((
        revision_from_i64(row.config_revision)?,
        SnapshotRuntimeSettings {
            prompt_rewrite_rules: row.prompt_rewrite_rules_json.0,
            codex_privacy_policy: row.codex_privacy_policy_json.0,
            pricing: gateway_core::metering::merge_pricing(
                row.pricing_synced_json.0,
                &row.pricing_overrides_json.0,
            ),
            openai_request_settings: row.openai_request_settings.0,
            openai_websocket_pool: row.openai_websocket_pool.0,
            request_profiles: super::client_keys::decode_request_profiles(row.request_profiles.0)?,
            account_affinity: gateway_core::account::AccountAffinity::parse(&row.account_affinity)
                .ok_or_else(|| invalid("invalid account affinity"))?,
            codex_quota_overdraft_enabled: row.codex_quota_overdraft_enabled,
            codex_quota_overdraft_probe_model: row.codex_quota_overdraft_probe_model,
            session_affinity_ttl_hours: to_u32(row.session_affinity_ttl_hours)?,
            session_error_protection_revision: to_u64(row.session_error_protection_revision)?,
            migrate_session_on_account_loss: row.migrate_session_on_account_loss,
            require_codex_client: row.require_codex_client,
            session_error_protection: row.session_error_protection_json.0,
            refresh_margin_seconds: to_u64(row.refresh_margin_seconds)?,
            refresh_concurrency: to_u32(row.refresh_concurrency)?,
            max_concurrent_per_account: to_u32(row.max_concurrent_per_account)?,
            max_rpm_per_account: to_u32(row.max_rpm_per_account)?,
            request_interval_ms: to_u64(row.request_interval_ms)?,
            rotation_strategy: row.rotation_strategy,
            quota_reset_window_weights: row.quota_reset_window_weights_json.0,
            model_mappings: row.model_mappings_json.0,
            min_codex_desktop_version: row.min_codex_desktop_version,
            min_codex_cli_version: row.min_codex_cli_version,
            request_tuning: row
                .request_tuning_json
                .map_or_else(RequestTuningOverrides::default, |value| value.0),
            responses_max_decompressed_body_bytes: to_u64(
                row.responses_max_decompressed_body_bytes,
            )?,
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
        },
    ))
}

async fn load_client_keys(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<Vec<ClientApiKeySnapshot>> {
    let rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            Vec<String>,
            i64,
            i64,
            sqlx::types::Json<
                std::collections::BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
            >,
            sqlx::types::Json<gateway_core::policy::ClientPeerSharing>,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<chrono::DateTime<chrono::Utc>>,
            String,
        ),
    >(
        "select k.id, k.key,
                coalesce(array_agg(kg.account_group_id order by kg.account_group_id)
                  filter (where kg.account_group_id is not null), '{}') as group_ids,
                k.max_concurrency, k.requests_per_minute, k.provider_request_profiles_json, k.peer_sharing_json, k.starts_at, k.expires_at, k.name
         from client_api_keys k
         left join client_api_key_groups kg on kg.client_api_key_id = k.id
         where k.enabled
         group by k.id
         order by k.id",
    )
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load snapshot client policies").with_source(error))?;
    rows.into_iter()
        .map(|row| {
            let mut key =
                ClientApiKeySnapshot::from_persisted(row.0, row.9, row.1, row.2, row.3, row.4)?;
            key.peer_sharing = row.6.0;
            key.validity = gateway_core::policy::ClientKeyValidity {
                starts_at: row.7,
                expires_at: row.8,
            };
            key.request_profiles = super::client_keys::decode_request_profiles(row.5.0)?;
            Ok(key)
        })
        .collect()
}

async fn load_account_groups(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<Vec<SnapshotAccountGroupData>> {
    let rows = sqlx::query_as::<_, (String, String, bool, bool, String,sqlx::types::Json<gateway_core::account::GroupPermissions>,sqlx::types::Json<gateway_core::account::AccountModelAccess>)>(
        "select id, name, enabled, disable_fast, fast_mode, permissions_json, model_access_json from account_groups order by id",
    )
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load snapshot account groups").with_source(error))?;
    rows.into_iter()
        .map(
            |(id, name, enabled, disable_fast, fast_mode, permissions, model_access)| {
                Ok(SnapshotAccountGroupData {
                    permissions: permissions.0,
                    model_access: model_access.0,
                    fast_mode: gateway_core::account::FastMode::parse(&fast_mode)
                        .ok_or_else(|| invalid("invalid fast_mode"))?,
                    id: AccountGroupId::new(id).map_err(|_| invalid("invalid account group id"))?,
                    name,
                    enabled,
                    disable_fast,
                })
            },
        )
        .collect()
}

async fn load_provider_accounts(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<Vec<SnapshotProviderAccountData>> {
    let rows = sqlx::query_as::<_, (
        String,
        String,
        String,
        Option<i64>,
        Vec<String>,
        sqlx::types::Json<gateway_core::account::AccountModelAccess>,
    )>(
        "select id, provider_kind, authentication_kind, concurrency_limit, case when responses_upstream = 'excel' then case when excel_models_follow_global then (select excel_default_models from runtime_settings where id = 1) else excel_models end else array[]::text[] end, model_access_json from provider_accounts order by id",
    )
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load snapshot provider accounts").with_source(error))?;
    rows.into_iter()
        .map(
            |(
                id,
                provider_kind,
                authentication_kind,
                concurrency_limit,
                excel_models,
                model_access,
            )| {
                Ok(SnapshotProviderAccountData {
                    id,
                    authentication_kind,
                    excel_models: excel_models.into_iter().collect(),
                    provider_kind,
                    concurrency_limit: concurrency_limit.map(to_u32).transpose()?,
                    model_access: model_access.0,
                })
            },
        )
        .collect()
}

async fn load_group_memberships(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<Vec<SnapshotGroupMembershipData>> {
    let rows = sqlx::query_as::<_, (String, String)>(
        "select account_group_id, provider_account_id
         from account_group_accounts order by account_group_id, provider_account_id",
    )
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("load snapshot group memberships").with_source(error))?;
    rows.into_iter()
        .map(|(group_id, account_id)| {
            Ok(SnapshotGroupMembershipData {
                group_id: AccountGroupId::new(group_id)
                    .map_err(|_| invalid("invalid membership group id"))?,
                account_id,
            })
        })
        .collect()
}

fn revision_from_i64(value: i64) -> StoreResult<Revision> {
    Revision::new(to_u64(value)?)
}

fn to_u64(value: i64) -> StoreResult<u64> {
    u64::try_from(value).map_err(|_| invalid("numeric snapshot field is negative"))
}

fn to_u32(value: i64) -> StoreResult<u32> {
    u32::try_from(value).map_err(|_| invalid("numeric snapshot field is outside u32"))
}

fn invalid(message: &str) -> StoreError {
    StoreError::InvalidData {
        entity: "runtime snapshot",
        message: message.to_owned(),
    }
}
