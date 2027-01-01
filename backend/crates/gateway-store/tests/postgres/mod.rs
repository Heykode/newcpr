use std::{str::FromStr, time::Duration};

use gateway_store::postgres::{
    ObservabilityQueryBudget, PgAdminAccountStore, PgAdminObservabilityStore,
    PgObservabilityRepository, connect_and_migrate,
};
use sqlx::{
    ConnectOptions as _, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

mod account_groups;
mod admin_security_audit;
mod admission_recovery;
mod analytics;
mod analytics_buckets;
mod analytics_reset;
mod backup;
mod client_budget_buffer;
mod client_budget_windows;
mod client_budgets;
mod client_keys;
mod egress;
mod execution;
mod execution_buffer;
mod group_monitor_snapshots;
mod health;
mod import_email_snapshots;
mod log_cleanup;
mod native_settings;
mod notifications;
mod observability;
mod ops_events;
mod outbound_user_agent;
mod pricing;
mod provider_accounts;
mod proxies;
mod proxies_delete;
mod proxy_test_locks;
mod quality_ops;
mod query_budget;
mod quota_learning;
mod quota_overdraft;
mod relogin;
mod request_capture;
mod reset_credits;
mod retention;
mod runtime_settings;
mod schema_integrity;
mod shared_account_wait;
mod snapshot;
mod snapshots;
mod turn_state_upgrade;
mod turn_states;

static TEST_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

#[tokio::test]
async fn full_migration_refuses_history_gap_before_replaying_settings_defaults() {
    let Some(db) = TestDatabase::create("history_gap").await else {
        return;
    };
    let mut conn = db.pool.acquire().await.unwrap();
    // 0112 rewrites a former default that can now be an explicit user choice.
    sqlx::query(
        r#"update runtime_settings set openai_request_settings_json =
           openai_request_settings_json || '{"residency":"us"}'::jsonb where id = 1"#,
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query("delete from _sqlx_migrations where version = 112")
        .execute(&mut *conn)
        .await
        .unwrap();
    let result = gateway_store::postgres::migrate_schema(&mut conn, &TEST_MIGRATOR).await;
    let (residency, replayed): (Option<String>, bool) = sqlx::query_as(
        "select openai_request_settings_json->>'residency',
                exists(select 1 from _sqlx_migrations where version = 112)
         from runtime_settings where id = 1",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(residency.as_deref(), Some("us"));
    assert!(!replayed);
    assert!(result.unwrap_err().to_string().contains("migration 112"));
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn migration_preflight_checks_identity_history_and_pending_inputs_without_writes() {
    use gateway_admin::ports::store::{MigrationReadiness, MigrationStore};
    use gateway_store::postgres::PgMigrationStore;
    use serde_json::json;
    let Some(db) = TestDatabase::create("preflight").await else {
        return;
    };
    let mut steps = TEST_MIGRATOR
        .iter()
        .map(|m| {
            json!({
                "version":m.version, "checksum":hex::encode(m.checksum.as_ref()), "changes":{}
            })
        })
        .collect::<Vec<_>>();
    let identity = "a".repeat(64);
    let store = PgMigrationStore(db.pool.clone());
    let version = TEST_MIGRATOR.iter().last().unwrap().version + 1;
    let pending = steps.len();
    steps[0]["changes"] = json!({"runtime_settings": "b".repeat(64)});
    steps.push(json!({"version":version, "checksum":"0".repeat(96), "changes":{"future_table":"c".repeat(64)}}));
    let mut manifest =
        json!({"schema_version":1,"release_sha256":identity,"target":version,"steps":steps});
    let encode = |m: &serde_json::Value| serde_json::to_vec(m).unwrap();
    assert!(store.preflight("wrong", &encode(&manifest)).await.is_err());
    let mut missing = manifest.clone();
    missing["steps"].as_array_mut().unwrap().remove(1);
    assert!(store.preflight(&identity, &encode(&missing)).await.is_err());
    assert_eq!(
        store
            .preflight(&identity, &encode(&manifest))
            .await
            .unwrap(),
        MigrationReadiness::Ready { repairs: vec![] }
    );
    let future = &mut manifest["steps"][pending];
    future["changes"] = json!({"runtime_settings":"c".repeat(64)});
    assert_eq!(
        store
            .preflight(&identity, &encode(&manifest))
            .await
            .unwrap(),
        MigrationReadiness::SchemaConflict {
            version,
            object: "runtime_settings".into()
        }
    );
    let catalog: sqlx::types::Json<serde_json::Value> =
        sqlx::query_scalar(include_str!("../../src/postgres/migrations/catalog.sql"))
            .bind(vec!["runtime_settings"])
            .fetch_one(&db.pool)
            .await
            .unwrap();
    manifest["steps"][pending]["repair"] = json!({
        "object":"runtime_settings","observed":catalog.0["runtime_settings"],"expected":"b".repeat(64)
    });
    assert_eq!(
        store
            .preflight(&identity, &encode(&manifest))
            .await
            .unwrap(),
        MigrationReadiness::Ready {
            repairs: vec![version]
        }
    );
    manifest["steps"][0]["checksum"] = json!("0".repeat(96));
    assert_eq!(
        store
            .preflight(&identity, &encode(&manifest))
            .await
            .unwrap(),
        MigrationReadiness::HistoryConflict { version: 1 }
    );
    gateway_store::postgres::verify_migrations(&db.pool)
        .await
        .unwrap();
    db.close().await;
}

pub(super) struct TestDatabase {
    admin: PgPool,
    pub(super) pool: PgPool,
    schema: String,
}

pub(super) fn observability_query_budget() -> ObservabilityQueryBudget {
    ObservabilityQueryBudget::try_new(4, Duration::from_secs(1))
        .expect("valid test observability query budget")
}

pub(super) fn observability_repository(pool: &PgPool) -> PgObservabilityRepository {
    PgObservabilityRepository::new(pool.clone(), None, observability_query_budget())
}

pub(super) fn admin_observability_store(pool: &PgPool) -> PgAdminObservabilityStore {
    PgAdminObservabilityStore::new(pool.clone(), None, None, observability_query_budget())
}

pub(super) fn admin_account_store(pool: &PgPool) -> PgAdminAccountStore {
    PgAdminAccountStore::new(pool.clone(), None, observability_query_budget())
}

impl TestDatabase {
    pub(super) async fn create(label: &str) -> Option<Self> {
        Self::create_with_migrator(label, &TEST_MIGRATOR).await
    }

    async fn create_with_migrator(label: &str, migrator: &sqlx::migrate::Migrator) -> Option<Self> {
        let database_url = crate::support::test_env("CPR_TEST_DATABASE_URL")?;
        let schema = format!("cpr_store_{label}_{}", Uuid::new_v4().simple());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&database_url)
            .await
            .expect("connect test PostgreSQL");
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("create schema \"{schema}\"")))
            .execute(&admin)
            .await
            .expect("create test schema");
        let search_path = schema.clone();
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .after_connect(move |connection, _metadata| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query("select set_config('search_path', $1, false)")
                        .bind(search_path)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&database_url)
            .await
            .expect("connect isolated test schema");
        {
            let mut connection = pool.acquire().await.expect("migration connection");
            gateway_store::postgres::migrate_schema(&mut connection, migrator)
                .await
                .expect("apply test migrations");
        }
        Some(Self {
            admin,
            pool,
            schema,
        })
    }

    pub(super) async fn close(self) {
        self.pool.close().await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "drop schema \"{}\" cascade",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .expect("drop test schema");
        self.admin.close().await;
    }
}

#[tokio::test]
async fn connect_and_migrate_should_apply_all_migrations_once_and_reopen_cleanly() {
    let Some(database_url) = crate::support::test_env("CPR_TEST_DATABASE_URL") else {
        return;
    };
    let database = format!("cpr_store_migrator_{}", Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await
        .expect("connect migration test PostgreSQL");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "create database \"{database}\""
    )))
    .execute(&admin)
    .await
    .expect("create migration test database");

    let isolated_url = PgConnectOptions::from_str(&database_url)
        .expect("parse migration test PostgreSQL URL")
        .database(&database)
        .to_url_lossy()
        .to_string();
    let pool_config = gateway_store::StorePoolConfig {
        acquire_timeout_seconds: 3,
        ..Default::default()
    };
    let first = connect_and_migrate(&isolated_url, pool_config)
        .await
        .expect("apply migrations through production migrator");
    let initial: i64 =
        sqlx::query_scalar("select max_concurrent_per_account from runtime_settings where id=1")
            .fetch_one(&first)
            .await
            .unwrap();
    assert_eq!(initial, 3);
    sqlx::query("update runtime_settings set max_concurrent_per_account=7 where id=1")
        .execute(&first)
        .await
        .unwrap();
    let session_settings = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "select current_setting('application_name'),
                extract(epoch from current_setting('statement_timeout')::interval)::bigint,
                extract(epoch from current_setting('lock_timeout')::interval)::bigint,
                extract(epoch from current_setting(
                    'idle_in_transaction_session_timeout'
                )::interval)::bigint",
    )
    .fetch_one(&first)
    .await
    .expect("load runtime PostgreSQL session settings");
    let first_tables = sqlx::query_scalar::<_, String>(
        "select table_name
         from information_schema.tables
         where table_schema = 'public'
         order by table_name",
    )
    .fetch_all(&first)
    .await
    .expect("load migrated tables");
    first.close().await;

    let second = connect_and_migrate(&isolated_url, pool_config)
        .await
        .expect("reopen database through production migrator");
    let saved: i64 =
        sqlx::query_scalar("select max_concurrent_per_account from runtime_settings where id=1")
            .fetch_one(&second)
            .await
            .unwrap();
    assert_eq!(saved, 7);
    let migration_count =
        sqlx::query_scalar::<_, i64>("select count(*) from _sqlx_migrations where success")
            .fetch_one(&second)
            .await
            .expect("count successful migrations");
    let response_id_types = sqlx::query_scalar::<_, String>(
        "select data_type
         from information_schema.columns
         where table_schema = 'public'
           and table_name = 'model_requests'
           and column_name in ('client_response_id', 'upstream_response_id')
         order by column_name",
    )
    .fetch_all(&second)
    .await
    .expect("load opaque response ID column types");
    let raw_response_id_index_exists = sqlx::query_scalar::<_, bool>(
        "select exists (
           select 1
           from pg_indexes
           where schemaname = 'public'
             and indexname = 'model_requests_client_response_uq'
         )",
    )
    .fetch_one(&second)
    .await
    .expect("check removed raw response ID index");
    let legacy_key_provider_column_exists = sqlx::query_scalar::<_, bool>(
        "select exists (
           select 1 from information_schema.columns
           where table_schema = 'public'
             and table_name = 'client_api_keys'
             and column_name = 'provider_kind'
         )",
    )
    .fetch_one(&second)
    .await
    .expect("check removed client key provider column");
    let routing_history_columns = sqlx::query_scalar::<_, String>(
        "select column_name from information_schema.columns
         where table_schema = 'public'
           and table_name = 'model_requests'
           and column_name in (
             'routing_scope', 'routing_group_refs', 'routing_group_names_snapshot'
           )
         order by column_name",
    )
    .fetch_all(&second)
    .await
    .expect("load routing history columns");
    gateway_store::postgres::verify_migrations(&second)
        .await
        .unwrap();
    let error = gateway_store::postgres::check_migrations(&second)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires an initialized cluster"),
        "{error}"
    );
    sqlx::query(
        "update runtime_settings set cluster_id='test', cluster_timezone='UTC',
        coordination_generation=gen_random_uuid(), coordination_initialized=true where id=1",
    )
    .execute(&second)
    .await
    .unwrap();
    assert_eq!(
        gateway_store::postgres::check_migrations(&second)
            .await
            .unwrap(),
        gateway_store::MigrationCheck::Current {
            version: TEST_MIGRATOR.iter().last().unwrap().version,
        }
    );
    second.close().await;
    let error = connect_and_migrate(&isolated_url, pool_config)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("standalone startup refused"),
        "{error}"
    );

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "drop database \"{database}\" with (force)"
    )))
    .execute(&admin)
    .await
    .expect("drop migration test database");
    admin.close().await;

    assert_eq!(
        first_tables,
        [
            "_sqlx_migrations",
            "account_auto_reset_jobs",
            "account_auto_reset_policies",
            "account_cumulative_cost_entries",
            "account_cumulative_costs",
            "account_excel_recovery",
            "account_group_accounts",
            "account_group_alert_incidents",
            "account_group_alert_policies",
            "account_group_monitor_snapshots",
            "account_groups",
            "account_import_tasks",
            "account_purchase_bindings",
            "account_purchase_daily_usage",
            "account_purchase_identities",
            "account_relogin_entries",
            "account_relogin_history",
            "account_relogin_settings",
            "account_relogin_successes",
            "account_relogin_templates",
            "account_reset_batches",
            "account_reset_consumptions",
            "account_reset_inventories",
            "account_schedules",
            "account_token_guard_config",
            "account_token_guard_events",
            "admin_audit_events",
            "admin_users",
            "backup_records",
            "backup_settings",
            "backup_usage_hours",
            "client_api_key_groups",
            "client_api_key_pending_charges",
            "client_api_keys",
            "client_key_budget_windows",
            "client_key_charge_events",
            "codex_quota_overdraft_states",
            "excel_recovery_slots",
            "google_account_profiles",
            "log_cleanup_control",
            "model_requests",
            "monitor_account_lifecycles",
            "notification_channels",
            "notification_outbox",
            "ops_events",
            "outbound_proxies",
            "provider_account_model_catalogs",
            "provider_accounts",
            "provider_authorization_receipts",
            "provider_device_identities",
            "provider_egress_account_overrides",
            "provider_egress_addresses",
            "provider_egress_fixed_affinity",
            "provider_egress_settings",
            "provider_outbound_user_agents",
            "provider_turn_states",
            "quality_group_members",
            "quality_group_rules",
            "quality_rule_templates",
            "quality_rules",
            "quality_runs",
            "quota_learning_accounts",
            "quota_learning_plan_samples",
            "request_analytics_15m",
            "request_analytics_1d_counts",
            "request_analytics_1h",
            "request_analytics_build_state",
            "request_analytics_facts",
            "request_analytics_pending_buckets",
            "request_analytics_pending_requests",
            "request_analytics_source",
            "request_capture_config",
            "request_capture_records",
            "request_capture_tasks",
            "retired_openai_siwc_accounts",
            "runtime_settings",
            "team_contact_profiles",
            "team_mail_jobs",
            "team_mail_messages",
            "team_mail_sync",
            "team_mailboxes",
            "team_member_visits",
            "team_number_history",
            "team_number_records",
            "team_recovery_events",
            "team_seat_reviews",
            "team_task_archive",
            "team_workspace_reports",
        ]
    );
    assert_eq!(session_settings, ("codex-proxy-rs".to_owned(), 30, 3, 30));
    assert_eq!(
        migration_count,
        i64::try_from(TEST_MIGRATOR.iter().count())
            .expect("migration count fits PostgreSQL bigint")
    );
    assert_eq!(response_id_types, ["bytea", "bytea"]);
    assert!(!raw_response_id_index_exists);
    assert!(!legacy_key_provider_column_exists);
    assert_eq!(
        routing_history_columns,
        [
            "routing_group_names_snapshot",
            "routing_group_refs",
            "routing_scope",
        ]
    );
}

#[test]
fn migrations_should_leave_transaction_ownership_to_sqlx() {
    let transaction_statements = TEST_MIGRATOR
        .iter()
        .flat_map(|migration| migration.sql.as_str().lines())
        .map(str::trim)
        .filter(|line| matches!(*line, "begin;" | "commit;"))
        .count();

    assert_eq!(transaction_statements, 0);
}

pub(super) async fn drain_analytics(pool: &PgPool) {
    let worker = gateway_store::postgres::PgRequestAnalyticsRepository::new(
        pool.clone(),
        observability_query_budget(),
    )
    .with_billing_projector(std::sync::Arc::new(TestBillingProjector));
    for _ in 0..100 {
        worker
            .maintain(1000)
            .await
            .expect("maintain test analytics");
        let status = worker.status().await.expect("test analytics status");
        if !status.building && status.pending_requests == 0 && status.pending_buckets == 0 {
            return;
        }
    }
    panic!("test analytics did not converge");
}

struct TestBillingProjector;

impl gateway_admin::ports::store::UsageBillingProjector for TestBillingProjector {
    fn project(
        &self,
        fact: &gateway_admin::model::observability::UsageCalculatedBillingFact,
    ) -> Result<
        gateway_admin::model::observability::UsageBillingProjection,
        gateway_admin::model::AdminError,
    > {
        Ok(
            gateway_admin::model::observability::UsageBillingProjection {
                standard_amount: Some(fact.total.amount.clone()),
                no_cache_amount: Some(fact.total.amount.clone()),
            },
        )
    }
}

mod google_profiles;
