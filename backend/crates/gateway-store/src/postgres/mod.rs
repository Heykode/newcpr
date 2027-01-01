//! PostgreSQL 业务表的 adapters。

use async_trait::async_trait;
use gateway_admin::{
    model::client_keys::BatchUpdateClientKeys, ports::store::BatchClientKeyProfileMerger,
};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use crate::{
    POSTGRES_IDLE_TRANSACTION_TIMEOUT, POSTGRES_LOCK_TIMEOUT, POSTGRES_STATEMENT_TIMEOUT, Revision,
    StoreError, StorePoolConfig, StoreResult, postgres_unavailable,
};

mod account_groups;
pub(crate) mod account_schedules;
mod admin_security_audit;
mod admission_reads;
mod admission_recovery;
mod backup;
mod billing_snapshot;
mod changed_fields;
mod client_budget_buffer;
mod client_budget_windows;
mod client_budgets;
mod client_keys;
mod egress;
mod execution;
mod execution_buffer;
mod google_profiles;
mod handoff_charges;
mod log_cleanup;
pub(crate) mod migrations;
mod notifications;
mod observability;
mod ops_events;
mod outbound_user_agent;
mod pricing;
mod provider_accounts;
mod proxies;
mod relogin;
mod reset_credits;
mod retention;
mod runtime_settings;
mod snapshot;
mod turn_states;
mod usage_facts;

pub use account_groups::*;
pub use admin_security_audit::*;
pub use admission_recovery::*;
pub use backup::*;
pub use client_budget_buffer::{BufferedClientBudgetStore, ClientBudgetWriter};
pub use client_budgets::PgClientBudgetStore;
pub use client_keys::*;
pub use egress::*;
pub use execution::*;
pub use execution_buffer::*;
pub use google_profiles::PgGoogleProfilesStore;
pub use log_cleanup::PgLogCleanupStore;
pub use migrations::{PgMigrationStore, check_migrations, migrate_schema, verify_migrations};
pub use notifications::*;
pub use observability::*;
pub use ops_events::*;
pub use provider_accounts::*;
pub use proxies::PgProxyRepository;
pub use relogin::PgReloginStore;
pub use reset_credits::PgResetCreditsStore;
pub use retention::*;
pub use runtime_settings::*;
pub use snapshot::*;
pub use turn_states::*;
pub(crate) use usage_facts::{
    business_request_predicate, completed_usage_fact_predicate, push_business_request_filter,
    push_completed_usage_fact_filter, push_unrecovered_request_filter,
};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

pub(crate) async fn migration_pool(database_url: &str) -> StoreResult<PgPool> {
    let options = database_url.parse::<PgConnectOptions>().map_err(|error| {
        postgres_unavailable("parse PostgreSQL connection options").with_source(error)
    })?;
    PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.application_name("codex-proxy-rs:migration"))
        .await
        .map_err(|error| {
            postgres_unavailable("connect PostgreSQL for migrations").with_source(error)
        })
}

/// 建立 PostgreSQL pool 并只执行冻结的 migration 集。
pub async fn connect_and_migrate(
    database_url: &str,
    pool_config: StorePoolConfig,
) -> StoreResult<PgPool> {
    connect_standalone(database_url, pool_config, false).await
}

pub(crate) async fn connect_standalone(
    database_url: &str,
    pool_config: StorePoolConfig,
    verify_only: bool,
) -> StoreResult<PgPool> {
    if database_url.trim().is_empty() {
        return Err(postgres_unavailable("connect PostgreSQL"));
    }
    pool_config.validate()?;
    let connect_options = database_url.parse::<PgConnectOptions>().map_err(|error| {
        postgres_unavailable("parse PostgreSQL connection options").with_source(error)
    })?;
    let pool = migration_pool(database_url).await?;
    let result: StoreResult<()> = async {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| postgres_unavailable("connect for standalone migration").with_source(e))?;
        conn.close_on_drop();
        migrations::require_standalone(&mut conn).await?;
        if verify_only {
            return migrations::exact_history(&mut conn).await;
        }
        migrate_schema(&mut conn, &MIGRATOR)
            .await
            .map_err(|e| postgres_unavailable("apply PostgreSQL migrations").with_source(e))?;
        migrations::require_standalone(&mut conn).await
    }
    .await;
    pool.close().await;
    result?;

    let statement_timeout = postgres_duration_setting(POSTGRES_STATEMENT_TIMEOUT);
    let lock_timeout =
        postgres_duration_setting(POSTGRES_LOCK_TIMEOUT.min(pool_config.acquire_timeout()));
    let idle_in_transaction_session_timeout =
        postgres_duration_setting(POSTGRES_IDLE_TRANSACTION_TIMEOUT);
    let pool = PgPoolOptions::new()
        .max_connections(pool_config.max_connections)
        .acquire_timeout(std::time::Duration::from_secs(
            pool_config.acquire_timeout_seconds,
        ))
        .after_connect(move |connection, _metadata| {
            let statement_timeout = statement_timeout.clone();
            let lock_timeout = lock_timeout.clone();
            let idle_in_transaction_session_timeout = idle_in_transaction_session_timeout.clone();
            Box::pin(async move {
                sqlx::query(
                    "select set_config('statement_timeout', $1, false),
                            set_config('lock_timeout', $2, false),
                            set_config('idle_in_transaction_session_timeout', $3, false)",
                )
                .bind(statement_timeout)
                .bind(lock_timeout)
                .bind(idle_in_transaction_session_timeout)
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with(connect_options.application_name("codex-proxy-rs"))
        .await
        .map_err(|error| postgres_unavailable("connect PostgreSQL").with_source(error))?;
    Ok(pool)
}

fn postgres_duration_setting(duration: std::time::Duration) -> String {
    format!("{}ms", duration.as_millis())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlPlaneSnapshot {
    pub settings: RuntimeSettings,
}

#[derive(Debug, Clone)]
pub struct ControlPlaneReplacement {
    pub expected_revision: Revision,
    pub settings: RuntimeSettingsUpdate,
    pub audit: AdminAuditEvent,
}

#[async_trait]
pub trait ControlPlaneRepository: Send + Sync {
    async fn load_control_plane(&self) -> StoreResult<ControlPlaneSnapshot>;

    async fn replace_control_plane(
        &self,
        replacement: ControlPlaneReplacement,
    ) -> StoreResult<ControlPlaneSnapshot>;

    /// 更新 admin_api_key 字段并推进 config revision。
    async fn replace_admin_api_key(
        &self,
        admin_api_key: Option<String>,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision>;

    async fn create_client_api_key(
        &self,
        key: NewClientApiKey,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision>;

    async fn update_client_api_key(
        &self,
        key: UpdateClientApiKeyDetails,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision>;

    async fn set_client_api_key_enabled(
        &self,
        id: &str,
        enabled: bool,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision>;

    async fn delete_client_api_key(
        &self,
        id: &str,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision>;
}

#[derive(Clone)]
pub struct PgControlPlaneRepository {
    pool: PgPool,
}

impl PgControlPlaneRepository {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(crate) async fn load_admin_api_key(&self) -> StoreResult<Option<String>> {
        sqlx::query_scalar("select admin_api_key from runtime_settings where id = 1")
            .fetch_optional(&self.pool)
            .await
            .map_err(|source| postgres_unavailable("load admin API key").with_source(source))?
            .ok_or_else(|| StoreError::NotFound {
                entity: "runtime settings",
                id: "1".to_owned(),
            })
    }
}

#[async_trait]
impl ControlPlaneRepository for PgControlPlaneRepository {
    async fn load_control_plane(&self) -> StoreResult<ControlPlaneSnapshot> {
        let settings = load_runtime_settings_from_pool(&self.pool).await?;
        Ok(ControlPlaneSnapshot { settings })
    }

    async fn replace_control_plane(
        &self,
        replacement: ControlPlaneReplacement,
    ) -> StoreResult<ControlPlaneSnapshot> {
        replacement.settings.validate()?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin control plane replacement").with_source(error)
        })?;
        let result = async {
            // Check the form revision under the same row lock used by all configuration writes.
            let current = sqlx::query_scalar::<_, i64>(
                "select settings_revision from runtime_settings where id = 1 for update",
            )
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("lock control plane revision").with_source(error)
            })?;
            if u64::try_from(current).ok() != Some(replacement.expected_revision.get()) {
                return Err(StoreError::Conflict {
                    entity: "runtime settings",
                    id: "1".to_owned(),
                    kind: crate::ConflictKind::StaleRevision,
                });
            }
            let previous = load_runtime_settings_in_transaction(&mut transaction).await?;
            let (revision, profile_reset) =
                update_runtime_settings_in_transaction(&mut transaction, &replacement.settings)
                    .await?;
            let saved = load_control_plane_in_transaction(&mut transaction).await?;
            let mut audit = replacement.audit;
            audit.changed_fields =
                runtime_settings::changed_settings(&previous, &saved.settings, profile_reset);
            append_admin_audit_event_in_transaction(&mut transaction, audit, revision).await?;
            Ok(saved)
        }
        .await;
        match result {
            Ok(snapshot) => {
                transaction.commit().await.map_err(|error| {
                    postgres_unavailable("commit control plane replacement").with_source(error)
                })?;
                Ok(snapshot)
            }
            Err(error) => {
                transaction.rollback().await.map_err(|error| {
                    postgres_unavailable("rollback control plane replacement").with_source(error)
                })?;
                Err(error)
            }
        }
    }

    async fn replace_admin_api_key(
        &self,
        admin_api_key: Option<String>,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(ControlPlaneMutation::SetAdminApiKey(admin_api_key), audit)
            .await
    }

    async fn create_client_api_key(
        &self,
        key: NewClientApiKey,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(ControlPlaneMutation::CreateClientApiKey(key), audit)
            .await
    }

    async fn update_client_api_key(
        &self,
        key: UpdateClientApiKeyDetails,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(ControlPlaneMutation::UpdateClientApiKey(key), audit)
            .await
    }

    async fn set_client_api_key_enabled(
        &self,
        id: &str,
        enabled: bool,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(
            ControlPlaneMutation::SetClientApiKeyEnabled {
                id: id.to_owned(),
                enabled,
            },
            audit,
        )
        .await
    }

    async fn delete_client_api_key(
        &self,
        id: &str,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(
            ControlPlaneMutation::DeleteClientApiKey(id.to_owned()),
            audit,
        )
        .await
    }
}

enum ControlPlaneMutation {
    BatchUpdateClientKeys(BatchUpdateClientKeys, BatchClientKeyProfileMerger),
    CreateClientApiKey(NewClientApiKey),
    UpdateClientApiKey(UpdateClientApiKeyDetails),
    SetClientApiKeyEnabled { id: String, enabled: bool },
    DeleteClientApiKey(String),
    SetAdminApiKey(Option<String>),
}

impl PgControlPlaneRepository {
    pub(super) async fn batch_update_client_keys(
        &self,
        command: BatchUpdateClientKeys,
        merge_profiles: BatchClientKeyProfileMerger,
        audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        self.apply_targeted_mutation(
            ControlPlaneMutation::BatchUpdateClientKeys(command, merge_profiles),
            audit,
        )
        .await
    }

    async fn apply_targeted_mutation(
        &self,
        mutation: ControlPlaneMutation,
        mut audit: AdminAuditEvent,
    ) -> StoreResult<Revision> {
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin targeted control plane mutation").with_source(error)
        })?;
        let result = async {
            let revision = bump_config_revision_in_transaction(&mut transaction).await?;
            let key_ids: Vec<String> = match &mutation {
                ControlPlaneMutation::BatchUpdateClientKeys(command, _) => command
                    .ids
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                ControlPlaneMutation::UpdateClientApiKey(key) => vec![key.id.clone()],
                ControlPlaneMutation::SetClientApiKeyEnabled { id, .. } => vec![id.clone()],
                _ => Vec::new(),
            };
            let before = if key_ids.is_empty() {
                None
            } else {
                Some(changed_fields::EditableRows::keys(&mut transaction, &key_ids).await?)
            };
            match mutation {
                ControlPlaneMutation::BatchUpdateClientKeys(command, merge_profiles) => {
                    client_keys::batch_update_client_keys_in_transaction(
                        &mut transaction,
                        &command,
                        &merge_profiles,
                    )
                    .await?;
                }
                ControlPlaneMutation::CreateClientApiKey(key) => {
                    audit.changed_fields.push(if key.group_ids.is_empty() {
                        "routing_scope:all".to_owned()
                    } else {
                        "routing_scope:groups".to_owned()
                    });
                    insert_client_api_key_in_transaction(&mut transaction, &key).await?;
                }
                ControlPlaneMutation::UpdateClientApiKey(key) => {
                    update_client_api_key_in_transaction(&mut transaction, &key).await?;
                }
                ControlPlaneMutation::SetClientApiKeyEnabled { id, enabled } => {
                    set_client_api_key_enabled_in_transaction(&mut transaction, &id, enabled)
                        .await?;
                }
                ControlPlaneMutation::DeleteClientApiKey(id) => {
                    delete_client_api_key_in_transaction(&mut transaction, &id).await?;
                }
                ControlPlaneMutation::SetAdminApiKey(key) => {
                    update_admin_api_key_in_transaction(&mut transaction, key).await?;
                }
            }
            if let Some(before) = before {
                let saved = changed_fields::EditableRows::keys(&mut transaction, &key_ids).await?;
                audit.changed_fields = before.changes(&saved);
            }
            append_admin_audit_event_in_transaction(&mut transaction, audit, revision).await?;
            Ok(revision)
        }
        .await;
        match result {
            Ok(revision) => {
                transaction.commit().await.map_err(|error| {
                    postgres_unavailable("commit targeted control plane mutation")
                        .with_source(error)
                })?;
                Ok(revision)
            }
            Err(error) => {
                transaction.rollback().await.map_err(|_| {
                    postgres_unavailable("rollback targeted control plane mutation")
                })?;
                Err(error)
            }
        }
    }
}

async fn load_control_plane_in_transaction(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> StoreResult<ControlPlaneSnapshot> {
    let settings = load_runtime_settings_in_transaction(transaction).await?;
    Ok(ControlPlaneSnapshot { settings })
}
pub mod quality_ops;
