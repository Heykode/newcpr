use std::num::NonZeroU32;
use std::sync::Arc;

use async_trait::async_trait;
use gateway_core::engine::AttemptContext;
use gateway_core::engine::provider::{
    Provider, ProviderCatalogGeneration, ProviderModelCapabilities, ProviderRegistry,
    ProviderRequest, ProviderStream,
};
use gateway_core::error::{ProviderError, ProviderErrorKind};
use gateway_core::policy::{ClientApiKeyId, PlaintextClientApiKey, RateLimits};
use gateway_core::routing::snapshot::RuntimeSnapshotCompiler;
use gateway_core::upstream::UpstreamSendState;
use gateway_store::postgres::{
    ClientApiKeySnapshot, PgRuntimeSnapshotRepository, RuntimeSnapshotRepository,
};

use super::TestDatabase;

#[test]
fn snapshot_client_policy_contains_only_common_limits() {
    let policy = ClientApiKeySnapshot {
        name: "test".to_owned(),
        validity: Default::default(),
        peer_sharing: Default::default(),
        request_profiles: Default::default(),
        id: ClientApiKeyId::new("key-1").expect("client key ID"),
        plaintext_key: PlaintextClientApiKey::new("sk_snapshot_secret").expect("plaintext key"),
        group_ids: Vec::new(),
        limits: RateLimits {
            max_concurrency: 3,
            requests_per_minute: 60,
        },
    };
    assert_eq!(policy.limits.max_concurrency, 3);
    assert!(policy.group_ids.is_empty());
    assert!(!format!("{policy:?}").contains("sk_snapshot_secret"));
}

#[tokio::test]
async fn runtime_snapshot_loads_enabled_plaintext_key_without_debug_exposure() {
    let Some(database) = TestDatabase::create("client_snapshot").await else {
        return;
    };
    let plaintext = format!("sk_{}", "s".repeat(43));
    sqlx::query(
        "insert into client_api_keys (
           id, name, key, enabled, max_concurrency, requests_per_minute, created_at, updated_at
         ) values ('key_snapshot', 'snapshot', $1, true, 2, 60, now(), now())",
    )
    .bind(&plaintext)
    .execute(&database.pool)
    .await
    .expect("seed client API key");
    let snapshot = PgRuntimeSnapshotRepository::new(database.pool.clone())
        .load_runtime_snapshot()
        .await
        .expect("load runtime snapshot");
    assert_eq!(snapshot.client_api_keys.len(), 1);
    assert_eq!(snapshot.client_api_keys[0].name, "snapshot");
    assert!(snapshot.client_api_keys[0].group_ids.is_empty());
    assert_eq!(
        snapshot.client_api_keys[0].plaintext_key.expose_for_auth(),
        plaintext
    );
    assert!(!format!("{snapshot:?}").contains(&plaintext));
    let providers = ProviderRegistry::new([Arc::new(SnapshotTestProvider) as Arc<dyn Provider>])
        .expect("provider registry");
    let compiler = RuntimeSnapshotCompiler::new(
        Arc::new(PgRuntimeSnapshotRepository::new(database.pool.clone())),
        Arc::new(providers),
    );
    let compiled = compiler.compile().await.unwrap();
    let policy = compiled.client_policies().next().unwrap();
    assert_eq!(policy.name_snapshot(), Some("snapshot"));
    database.close().await;
}

#[tokio::test]
async fn runtime_snapshot_projects_live_account_concurrency_including_disabled_accounts() {
    let Some(database) = TestDatabase::create("snapshot_capacity").await else {
        return;
    };
    let first_revision = sqlx::query_scalar::<_, i64>(
        "update runtime_settings set config_revision = config_revision + 1,
           max_concurrent_per_account = 5 where id = 1 returning config_revision",
    )
    .fetch_one(&database.pool)
    .await
    .expect("set snapshot default");
    for (id, enabled, limit) in [
        ("acct_inherited", true, None),
        ("acct_disabled", false, Some(3_i64)),
        ("acct_maximum", true, Some(i64::from(u32::MAX))),
        ("acct_deleted", true, Some(9)),
    ] {
        sqlx::query(
            "insert into provider_accounts (
               id, provider_kind, name, authentication_kind, provider_credentials_json,
               has_refresh_token, enabled, concurrency_limit, credential_observed_at,
               created_at, updated_at
             ) values ($1, 'openai', $1, 'api_key', '{}', false, $2, $3, now(), now(), now())",
        )
        .bind(id)
        .bind(enabled)
        .bind(limit)
        .execute(&database.pool)
        .await
        .expect("seed snapshot account");
    }
    sqlx::query("delete from provider_accounts where id = 'acct_deleted'")
        .execute(&database.pool)
        .await
        .expect("delete account before snapshot");
    let repository = Arc::new(PgRuntimeSnapshotRepository::new(database.pool.clone()));
    let raw = repository
        .load_runtime_snapshot()
        .await
        .expect("load SQL projection");
    assert_eq!(raw.config_revision, raw.observed_current_revision);
    assert_eq!(
        raw.provider_accounts
            .iter()
            .map(|account| (account.id.as_str(), account.concurrency_limit))
            .collect::<Vec<_>>(),
        vec![
            ("acct_disabled", Some(3)),
            ("acct_inherited", None),
            ("acct_maximum", Some(u32::MAX))
        ],
    );

    let providers = ProviderRegistry::new([Arc::new(SnapshotTestProvider) as Arc<dyn Provider>])
        .expect("provider registry");
    let compiler = RuntimeSnapshotCompiler::new(repository, Arc::new(providers));
    let first = compiler
        .compile()
        .await
        .expect("compile real store facts")
        .account_concurrency();
    assert_eq!(
        first.revision().get(),
        u64::try_from(first_revision).expect("positive configuration revision")
    );
    assert_eq!(first.limit_for("acct_inherited"), NonZeroU32::new(5));
    assert_eq!(first.limit_for("acct_disabled"), NonZeroU32::new(3));
    assert_eq!(first.limit_for("acct_maximum"), NonZeroU32::new(u32::MAX));
    assert_eq!(first.limit_for("acct_deleted"), None);

    let mut transaction = database.pool.begin().await.expect("begin capacity update");
    sqlx::query(
        "update runtime_settings set config_revision = config_revision + 1,
           max_concurrent_per_account = 1 where id = 1",
    )
    .execute(&mut *transaction)
    .await
    .expect("lower default capacity");
    sqlx::query("update provider_accounts set concurrency_limit = null where id = 'acct_disabled'")
        .execute(&mut *transaction)
        .await
        .expect("clear disabled account override");
    sqlx::query("delete from provider_accounts where id = 'acct_maximum'")
        .execute(&mut *transaction)
        .await
        .expect("delete previously published account");
    transaction.commit().await.expect("commit capacity update");

    let updated = compiler
        .compile()
        .await
        .expect("compile updated store facts")
        .account_concurrency();
    assert_eq!(updated.revision().get(), first.revision().get() + 1);
    assert_eq!(updated.limit_for("acct_inherited"), NonZeroU32::new(1));
    assert_eq!(updated.limit_for("acct_disabled"), NonZeroU32::new(1));
    assert_eq!(updated.limit_for("acct_maximum"), None);
    assert_eq!(first.limit_for("acct_inherited"), NonZeroU32::new(5));
    database.close().await;
}

struct SnapshotTestProvider;

#[tokio::test]
async fn runtime_snapshot_compiles_account_busy_wait_defaults_overrides_and_frozen_values() {
    use gateway_admin::model::settings::RequestTuningOverrides;
    use gateway_core::routing::RequestTuning;
    use serde_json::json;

    let Some(database) = TestDatabase::create("snapshot_wait").await else {
        return;
    };
    let repository = Arc::new(PgRuntimeSnapshotRepository::new(database.pool.clone()));
    let providers = ProviderRegistry::new([Arc::new(SnapshotTestProvider) as Arc<dyn Provider>])
        .expect("provider registry");
    let compiler = RuntimeSnapshotCompiler::new(repository, Arc::new(providers));
    let initial = RequestTuning {
        max_waiting_per_key: 10,
        key_concurrency_wait_timeout_seconds: 30,
        account_busy_wait_enabled: true,
        max_waiting_per_account: 10,
        account_concurrency_wait_timeout_seconds: 30,
        ..RequestTuning::default()
    };
    let defaults = compiler.compile().await.expect("compile fresh settings");
    assert_eq!(defaults.request_tuning(), initial);
    assert_eq!(defaults.request_tuning().max_same_account_retries, 3);
    assert_eq!(defaults.request_location(), None);
    let location = gateway_core::account::RequestLocation::default();
    let expected = RequestTuning {
        openai_location_override_enabled: true,
        account_busy_wait_enabled: true,
        max_waiting_per_account: 7,
        account_concurrency_wait_timeout_seconds: 120,
        max_request_attempts: 8,
        max_same_account_retries: 31,
        stream_prefetch_bytes: 256 * 1024,
        max_retry_after_seconds: 400,
        ..RequestTuning::default()
    };
    let overrides = RequestTuningOverrides {
        openai_request_location: Some(location.clone()),
        openai_location_override_enabled: Some(true),
        account_busy_wait_enabled: Some(expected.account_busy_wait_enabled),
        switch_account_on_queue_failure: None,
        max_waiting_per_account: Some(expected.max_waiting_per_account),
        account_concurrency_wait_timeout_seconds: Some(
            expected.account_concurrency_wait_timeout_seconds,
        ),
        max_request_attempts: Some(expected.max_request_attempts),
        max_same_account_retries: Some(expected.max_same_account_retries),
        stream_prefetch_bytes: Some(expected.stream_prefetch_bytes),
        max_retry_after_seconds: Some(expected.max_retry_after_seconds),
        ..Default::default()
    };
    sqlx::query(
        "update runtime_settings set request_tuning_json = $1, config_revision = config_revision + 1 where id = 1",
    )
    .bind(sqlx::types::Json(&overrides))
    .execute(&database.pool)
    .await
    .expect("persist wait overrides");
    let enabled = compiler
        .compile()
        .await
        .expect("compile enabled wait settings");
    assert_eq!(enabled.request_tuning(), expected);
    assert_eq!(enabled.request_location(), Some(&location));

    sqlx::query(
        "update runtime_settings set request_tuning_json = $1, config_revision = config_revision + 1 where id = 1",
    )
    .bind(sqlx::types::Json(RequestTuningOverrides {
        openai_location_override_enabled: Some(false),
        account_busy_wait_enabled: Some(false),
        switch_account_on_queue_failure: None,

        stream_prefetch_bytes: Some(0),
        max_same_account_retries: Some(0),
        max_retry_after_seconds: Some(0),
        ..overrides
    }))
    .execute(&database.pool)
    .await
    .expect("disable waiting without clearing values");
    let disabled = compiler
        .compile()
        .await
        .expect("compile disabled wait settings");
    assert_eq!(
        disabled.request_tuning(),
        RequestTuning {
            openai_location_override_enabled: false,
            account_busy_wait_enabled: false,

            stream_prefetch_bytes: 0,
            max_same_account_retries: 0,
            max_retry_after_seconds: 0,
            ..expected
        }
    );
    assert_eq!(enabled.request_tuning(), expected);
    assert_eq!(disabled.request_location(), None);
    assert_eq!(enabled.request_location(), Some(&location));
    let saved: sqlx::types::Json<RequestTuningOverrides> =
        sqlx::query_scalar("select request_tuning_json from runtime_settings where id = 1")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(saved.0.openai_request_location, Some(location.clone()));
    sqlx::query("update runtime_settings set request_tuning_json = $1, config_revision = config_revision + 1 where id = 1")
        .bind(sqlx::types::Json(json!({"openaiLocationOverrideEnabled":true,"openaiRequestLocation":null})))
        .execute(&database.pool).await.unwrap();
    let legacy = compiler.compile().await.unwrap();
    assert_eq!(
        legacy.request_location(),
        Some(&gateway_core::account::RequestLocation::default())
    );
    assert_eq!(defaults.request_tuning(), initial);

    for inherited in [
        json!({}),
        json!({
            "accountBusyWaitEnabled": null,
            "maxWaitingPerAccount": null,
            "accountConcurrencyWaitTimeoutSeconds": null,
            "maxRetryAfterSeconds": null,
            "maxSameAccountRetries": null,
        }),
    ] {
        sqlx::query(
            "update runtime_settings set request_tuning_json = $1, config_revision = config_revision + 1 where id = 1",
        )
        .bind(sqlx::types::Json(inherited))
        .execute(&database.pool)
        .await
        .expect("restore inherited settings");
        assert_eq!(
            compiler
                .compile()
                .await
                .expect("compile inherited wait settings")
                .request_tuning(),
            RequestTuning::default()
        );
    }
    for invalid in [json!(-1), json!(32), json!(1.5)] {
        sqlx::query("update runtime_settings set request_tuning_json = $1, config_revision = config_revision + 1 where id = 1")
            .bind(sqlx::types::Json(json!({"maxSameAccountRetries": invalid})))
            .execute(&database.pool).await.unwrap();
        assert!(compiler.compile().await.is_err());
        assert_eq!(enabled.request_tuning(), expected);
    }
    database.close().await;
}

#[async_trait]
impl Provider for SnapshotTestProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::new(0)
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        _: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::new(
            ProviderErrorKind::Unavailable,
            UpstreamSendState::NotSent,
        ))
    }
}

async fn initial_revision(database: &TestDatabase) -> u64 {
    sqlx::query_scalar::<_, i64>("select config_revision from runtime_settings where id=1")
        .fetch_one(&database.pool)
        .await
        .unwrap()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn revision_readers_share_only_a_query_started_after_they_arrived() {
    use gateway_core::routing::snapshot::SnapshotStorePort;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let Some(database) = TestDatabase::create("revision_readers").await else {
        return;
    };
    let leases = Arc::new(AtomicUsize::new(0));
    let observed = leases.clone();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect_with(
            (*database.pool.connect_options())
                .clone()
                .options([("search_path", database.schema.as_str())]),
        )
        .await
        .unwrap();
    let base = initial_revision(&database).await;
    let repo = PgRuntimeSnapshotRepository::new(pool.clone());
    let read = || SnapshotStorePort::current_config_revision(&repo);
    assert_eq!(read().await.unwrap().get(), base);

    // 占用唯一连接，再取消最早进入的请求，后来者应选出新的读取者
    let connection = pool.acquire().await.unwrap();
    leases.store(0, Ordering::SeqCst);
    let mut first = read();
    assert!(futures::poll!(&mut first).is_pending());
    let mut waiting = futures::future::join_all((0..64).map(|_| read()));
    assert!(futures::poll!(&mut waiting).is_pending());
    sqlx::query("update runtime_settings set config_revision = config_revision + 1 where id = 1")
        .execute(&database.pool)
        .await
        .unwrap();
    drop(first);
    drop(connection);
    for result in waiting.await {
        assert_eq!(result.unwrap().get(), base + 1);
    }
    assert_eq!(leases.load(Ordering::SeqCst), 1);

    sqlx::query("update runtime_settings set config_revision = config_revision + 1 where id = 1")
        .execute(&database.pool)
        .await
        .unwrap();
    assert_eq!(read().await.unwrap().get(), base + 2);
    assert_eq!(leases.load(Ordering::SeqCst), 2);

    // 等待连接时合并的后来者仍然看到 SQL 发出前已提交的变更
    let connection = pool.acquire().await.unwrap();
    leases.store(0, Ordering::SeqCst);
    let mut first = read();
    assert!(futures::poll!(&mut first).is_pending());
    let mut second = read();
    assert!(futures::poll!(&mut second).is_pending());
    sqlx::query("update runtime_settings set config_revision = config_revision + 1 where id = 1")
        .execute(&database.pool)
        .await
        .unwrap();
    drop(connection);
    let (left, right) = futures::join!(first, second);
    assert_eq!(left.unwrap().get(), base + 3);
    assert_eq!(right.unwrap().get(), base + 3);
    assert_eq!(leases.load(Ordering::SeqCst), 1);
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn blocked_revision_readers_time_out_together_and_recheck_after_recovery() {
    use gateway_core::routing::snapshot::SnapshotStorePort;
    use std::time::Duration;

    let Some(database) = TestDatabase::create("revision_timeout").await else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_millis(500))
        .connect_with(
            (*database.pool.connect_options())
                .clone()
                .options([("search_path", database.schema.as_str())]),
        )
        .await
        .unwrap();
    let base = initial_revision(&database).await;
    let repo = PgRuntimeSnapshotRepository::new(pool.clone());
    let read = || SnapshotStorePort::current_config_revision(&repo);
    assert_eq!(read().await.unwrap().get(), base);
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("lock table runtime_settings in access exclusive mode")
        .execute(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("update runtime_settings set config_revision = config_revision + 1 where id = 1")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let blocked = futures::future::join_all((0..32).map(|_| read()));
    let results = tokio::time::timeout(Duration::from_secs(3), blocked)
        .await
        .expect("readers must not wait for the database lock to clear");
    assert!(results.iter().all(Result::is_err));
    // 一次请求负责确认恢复，其他请求不重复消耗超时预算，取消后可由后来者接管
    let mut probe = read();
    assert!(futures::poll!(&mut probe).is_pending());
    for _ in 0..32 {
        assert!(matches!(
            futures::poll!(read()),
            std::task::Poll::Ready(Err(_))
        ));
    }
    drop(probe);
    blocker.commit().await.unwrap();
    assert_eq!(read().await.unwrap().get(), base + 1);
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn full_revision_backlog_rejects_excess_and_releases_cancelled_readers() {
    use gateway_core::{concurrency::MAX_TOTAL_WAITING, routing::snapshot::SnapshotStorePort};
    let Some(database) = TestDatabase::create("revision_backlog").await else {
        return;
    };
    let base = initial_revision(&database).await;
    let mut held = Vec::new();
    for _ in 0..database.pool.options().get_max_connections() {
        held.push(database.pool.acquire().await.unwrap());
    }
    let repo = PgRuntimeSnapshotRepository::new(database.pool.clone());
    let read = || SnapshotStorePort::current_config_revision(&repo);
    let mut waiting = Vec::new();
    for _ in 0..MAX_TOTAL_WAITING {
        let mut pending = read();
        assert!(futures::poll!(&mut pending).is_pending());
        waiting.push(pending);
    }
    assert!(matches!(
        futures::poll!(read()),
        std::task::Poll::Ready(Err(_))
    ));
    drop(waiting.pop());
    let mut replacement = read();
    assert!(futures::poll!(&mut replacement).is_pending());
    drop(waiting);
    drop(held);
    assert_eq!(replacement.await.unwrap().get(), base);
    database.close().await;
}
