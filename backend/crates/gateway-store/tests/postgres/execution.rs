use std::time::{Duration as StdDuration, SystemTime};

use chrono::{DateTime, Duration, Utc};
use futures::TryStreamExt as _;
use gateway_admin::{
    model::{PageSize, observability as admin_observability},
    ports::store::ObservabilityStore as _,
};
use gateway_core::diagnostics::TraceContext;
use gateway_core::engine::{
    ExecutionOutcome, ExecutionStore, ModelRequestFailureObservation,
    ModelRequestFinalization as CoreModelRequestFinalization, ModelRequestId,
    ModelRequestTimings as CoreModelRequestTimings, NewModelRequest as CoreNewModelRequest,
};
use gateway_core::error::{
    GatewayError, GatewayErrorKind, ProviderConnectionObservation, StoreErrorKind,
};
use gateway_core::metering::{CalculatedCost, CostEstimate, Usage};
use gateway_core::operation::OperationKind;
use gateway_core::policy::ClientApiKeyId;
use gateway_core::routing::{AccountRoutingSnapshot, ConfigRevision, PublicModelId};
use gateway_core::upstream::UpstreamSendState;
use gateway_store::postgres::{
    AttemptMetrics, ModelRequestAttemptStart, ModelRequestRepository, NewModelRequest,
    ObservabilityPageSize, ObservabilityRange, ObservabilityRepository, OpsErrorFilter,
    OpsErrorQuery, PgExecutionStore, UsageRecordFilter, UsageRecordQuery,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{TestDatabase, admin_observability_store, observability_repository};

#[tokio::test]
async fn request_recovery_lease_renews_only_running_live_records() {
    let Some(database) = TestDatabase::create("recovery_renewal").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let mut request = accepted_request("req_recovery_renewal");
    request.deadline_at = gateway_core::lifecycle::Deadline::default();
    ExecutionStore::create_model_request(&store, request.clone())
        .await
        .unwrap();
    let guard = ExecutionStore::maintain_request(&store, &request.id, request.deadline_at);
    tokio::time::sleep(StdDuration::from_millis(20)).await;
    sqlx::query(
        "update model_requests set deadline_at = now() + interval '15 seconds' where id = $1",
    )
    .bind(request.id.as_str())
    .execute(&database.pool)
    .await
    .unwrap();
    tokio::time::pause();
    tokio::time::advance(StdDuration::from_secs(201)).await;
    tokio::time::resume();
    tokio::time::timeout(StdDuration::from_secs(2), async {
        loop {
            let renewed: bool = sqlx::query_scalar("select deadline_at > now() + interval '500 seconds' from model_requests where id = $1").bind(request.id.as_str()).fetch_one(&database.pool).await.unwrap();
            if renewed { break; }
            tokio::time::sleep(StdDuration::from_millis(5)).await;
        }
    }).await.expect("live recovery lease renewed");
    drop(guard);
    ExecutionStore::finalize_model_request(&store, early_failure(&request))
        .await
        .unwrap();
    let before: DateTime<Utc> =
        sqlx::query_scalar("select deadline_at from model_requests where id = $1")
            .bind(request.id.as_str())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let guard = ExecutionStore::maintain_request(&store, &request.id, request.deadline_at);
    tokio::time::sleep(StdDuration::from_millis(20)).await;
    let after: DateTime<Utc> =
        sqlx::query_scalar("select deadline_at from model_requests where id = $1")
            .bind(request.id.as_str())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(
        before, after,
        "finished recovery rows are immutable to renewal"
    );
    drop(guard);
    let expired = accepted_request("req_expired_renewal");
    ExecutionStore::create_model_request(&store, expired.clone())
        .await
        .unwrap();
    sqlx::query(
        "update model_requests set started_at = now() - interval '2 seconds', deadline_at = now() - interval '1 second' where id = $1",
    )
    .bind(expired.id.as_str())
    .execute(&database.pool)
    .await
    .unwrap();
    let guard = ExecutionStore::maintain_request(
        &store,
        &expired.id,
        gateway_core::lifecycle::Deadline::default(),
    );
    tokio::time::sleep(StdDuration::from_millis(20)).await;
    let still_expired: bool =
        sqlx::query_scalar("select deadline_at < now() from model_requests where id = $1")
            .bind(expired.id.as_str())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert!(still_expired, "expired recovery row cannot resurrect");
    drop(guard);
    database.close().await;
}

#[test]
fn postgres_execution_adapter_implements_core_port() {
    fn assert_port<T: ExecutionStore>() {}
    assert_port::<PgExecutionStore>();
}

#[test]
fn model_request_rejects_mismatched_client_key_live_id() {
    let started_at = Utc::now();
    let request = NewModelRequest {
        admission_decision_ms: None,
        id: "request-1".to_owned(),
        client_api_key_id: Some("key-live".to_owned()),
        client_api_key_ref: "key-history".to_owned(),
        config_revision: 1,
        protocol: "openai".to_owned(),
        operation: "responses".to_owned(),
        endpoint: "/v1/responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model_id: Some("coding".to_owned()),
        routing_scope: "all".to_owned(),
        routing_group_refs: Vec::new(),
        routing_group_names_snapshot: serde_json::json!([]),
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        reasoning_preset: None,
        request_kind: None,
        subagent_kind: None,
        compact: false,
        continuation: Default::default(),
        image_generation_requested: false,
        started_at,
        deadline_at: started_at + Duration::seconds(30),
    };
    assert!(request.validate().is_err());
}

#[tokio::test]
async fn merged_model_less_first_attempt_should_match_sequential_semantics() {
    let Some(database) = TestDatabase::create("execution_merged_insert").await else {
        return;
    };
    let repository = PgExecutionStore::new(database.pool.clone());
    let started_at = Utc::now();
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, email, upstream_user_id,
           upstream_account_id, plan_type, authentication_kind,
           provider_credentials_json, credential_revision,
           has_refresh_token, access_token_expires_at, enabled, credential_state,
           credential_observed_at, created_at, updated_at
         ) values (
           'acct_merged', 'openai', 'merged', null, 'user-merged', null, 'pro', 'oauth',
           '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', $1, $1, $1
         )",
    )
    .bind(started_at)
    .execute(&database.pool)
    .await
    .expect("seed provider account");
    let request = NewModelRequest {
        admission_decision_ms: None,
        id: "req_merged".to_owned(),
        client_api_key_id: None,
        client_api_key_ref: "key_merged".to_owned(),
        config_revision: 1,
        protocol: "openai".to_owned(),
        operation: "generate_image".to_owned(),
        endpoint: "/v1/images/generations".to_owned(),
        client_transport: "http_json".to_owned(),
        requested_model_id: None,
        routing_scope: "all".to_owned(),
        routing_group_refs: Vec::new(),
        routing_group_names_snapshot: serde_json::json!([]),
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        reasoning_preset: None,
        request_kind: None,
        subagent_kind: None,
        compact: false,
        continuation: Default::default(),
        image_generation_requested: false,
        started_at,
        deadline_at: started_at + Duration::seconds(30),
    };
    let attempt = ModelRequestAttemptStart {
        observed_plan: None,
        reasoning_effort: Some("low".into()),
        account_selection_wait_ms: None,
        capacity_used_slots: None,
        capacity_total_slots: None,
        model_request_id: "req_merged".to_owned(),
        attempt_count: 1,
        provider_kind: "openai".to_owned(),
        provider_account_id: Some("acct_merged".to_owned()),
        provider_account_ref: Some("acct_merged".to_owned()),
        upstream_model_id: None,
        upstream_transport: "http_json".to_owned(),
        http_version: None,
    };

    repository
        .insert_model_request_with_first_attempt(request, attempt)
        .await
        .expect("merged insert");

    let plan: Option<String> = sqlx::query_scalar(
        "select provider_account_plan_type_snapshot from model_requests where id='req_merged'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(plan.as_deref(), Some("pro"));

    let (attempt_count, send_state, provider_kind, outcome, requested_model, upstream_model): (
        i32,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "select attempt_count, upstream_send_state, provider_kind, outcome,
                    requested_model_id, upstream_model_id
             from model_requests where id = 'req_merged'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load merged request");
    assert_eq!(
        (
            attempt_count,
            send_state.as_str(),
            provider_kind.as_str(),
            outcome.as_str(),
            requested_model,
            upstream_model,
        ),
        (1, "not_sent", "openai", "running", None, None)
    );

    // 后续 attempt 沿用常规 CAS 递增路径；已持久化的 sent 水位不被重试重置。
    repository
        .mark_upstream_send_state(
            "req_merged",
            gateway_store::postgres::UpstreamSendState::Sent,
        )
        .await
        .expect("mark sent before retry");
    let version = || {
        sqlx::query_scalar::<_, String>(
            "select xmin::text from model_requests where id = 'req_merged'",
        )
        .fetch_one(&database.pool)
    };
    let sent_version = version().await.unwrap();
    assert!(
        repository
            .mark_upstream_send_state(
                "req_merged",
                gateway_store::postgres::UpstreamSendState::Sent,
            )
            .await
            .unwrap()
    );
    assert_eq!(version().await.unwrap(), sent_version);
    sqlx::query("update provider_accounts set plan_type='free' where id='acct_merged'")
        .execute(&database.pool)
        .await
        .unwrap();
    let second = repository
        .begin_model_request_attempt(ModelRequestAttemptStart {
            reasoning_effort: Some("high".into()),
            observed_plan: None,
            account_selection_wait_ms: None,
            capacity_used_slots: None,
            capacity_total_slots: None,
            model_request_id: "req_merged".to_owned(),
            attempt_count: 2,
            provider_kind: "openai".to_owned(),
            provider_account_id: Some("acct_merged".to_owned()),
            provider_account_ref: Some("acct_merged".to_owned()),
            upstream_model_id: None,
            upstream_transport: "http_json".to_owned(),
            http_version: None,
        })
        .await
        .expect("second attempt");
    assert_eq!(second, 2);
    let effort: Option<String> =
        sqlx::query_scalar("select reasoning_effort from model_requests where id = 'req_merged'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(effort.as_deref(), Some("high"));
    repository
        .begin_model_request_attempt(ModelRequestAttemptStart {
            reasoning_effort: None,
            model_request_id: "req_merged".into(),
            attempt_count: 3,
            provider_kind: "openai".into(),
            observed_plan: None,
            provider_account_id: Some("acct_merged".into()),
            provider_account_ref: Some("acct_merged".into()),
            upstream_model_id: None,
            upstream_transport: "http_json".into(),
            http_version: None,
            account_selection_wait_ms: None,
            capacity_used_slots: None,
            capacity_total_slots: None,
        })
        .await
        .unwrap();
    let effort: Option<String> =
        sqlx::query_scalar("select reasoning_effort from model_requests where id = 'req_merged'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(effort, None);

    let plan: Option<String> = sqlx::query_scalar(
        "select provider_account_plan_type_snapshot from model_requests where id='req_merged'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(plan.as_deref(), Some("free"));
    let send_state: String = sqlx::query_scalar(
        "select upstream_send_state from model_requests where id = 'req_merged'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load send state after retry");
    assert_eq!(send_state, "sent");
    database.close().await;
}

#[tokio::test]
async fn model_request_persists_group_routing_snapshot_without_live_group_foreign_keys() {
    let Some(database) = TestDatabase::create("execution_group_routing_history").await else {
        return;
    };
    let repository = PgExecutionStore::new(database.pool.clone());
    let started_at = Utc::now();
    repository
        .insert_model_request(NewModelRequest {
            admission_decision_ms: None,
            id: "req_group_history".to_owned(),
            client_api_key_id: None,
            client_api_key_ref: "key_group_history".to_owned(),
            config_revision: 7,
            routing_scope: "groups".to_owned(),
            routing_group_refs: vec![
                "grp_00000000000000000000000000000001".to_owned(),
                "grp_00000000000000000000000000000002".to_owned(),
            ],
            routing_group_names_snapshot: serde_json::json!(["Production Pool", "Overflow Pool"]),
            protocol: "openai".to_owned(),
            operation: "responses".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            client_transport: "http_sse".to_owned(),
            requested_model_id: Some("coding".to_owned()),
            client_ip: None,
            user_agent: None,
            reasoning_effort: None,
            reasoning_preset: None,
            request_kind: None,
            subagent_kind: None,
            compact: false,
            continuation: Default::default(),
            image_generation_requested: false,
            started_at,
            deadline_at: started_at + Duration::seconds(30),
        })
        .await
        .expect("insert grouped request history");

    let stored: (String, Vec<String>, serde_json::Value) = sqlx::query_as(
        "select routing_scope, routing_group_refs, routing_group_names_snapshot
         from model_requests where id = 'req_group_history'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load grouped request history");
    assert_eq!(stored.0, "groups");
    assert_eq!(
        stored.1,
        [
            "grp_00000000000000000000000000000001",
            "grp_00000000000000000000000000000002",
        ]
    );
    assert_eq!(
        stored.2,
        serde_json::json!(["Production Pool", "Overflow Pool"])
    );
    database.close().await;
}

#[tokio::test]
async fn downstream_commit_should_atomically_record_http_status_once() {
    let Some(database) = TestDatabase::create("execution_commit_status").await else {
        return;
    };
    seed_running_request(&database.pool, "req_commit_status")
        .await
        .expect("seed model request");
    let repository = PgExecutionStore::new(database.pool.clone());

    let committed = ModelRequestRepository::mark_downstream_committed(
        &repository,
        "req_commit_status",
        Utc::now(),
        Some(200),
    )
    .await
    .expect("commit downstream");
    let overwritten = repository
        .record_client_status_code("req_commit_status", 500)
        .await
        .expect("reject status overwrite without store failure");
    let (committed_at, status): (Option<chrono::DateTime<Utc>>, Option<i32>) = sqlx::query_as(
        "select downstream_committed_at, client_status_code
         from model_requests where id = 'req_commit_status'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load committed request");

    assert!(committed);
    assert!(!overwritten);
    assert!(committed_at.is_some());
    assert_eq!(status, Some(200));
    database.close().await;
}

#[tokio::test]
async fn terminal_failure_should_accept_exactly_one_client_status_backfill() {
    let Some(database) = TestDatabase::create("execution_terminal_status").await else {
        return;
    };
    seed_running_request(&database.pool, "req_terminal_status")
        .await
        .expect("seed model request");
    sqlx::query(
        "update model_requests
         set outcome = 'failed', completed_at = now()
         where id = 'req_terminal_status'",
    )
    .execute(&database.pool)
    .await
    .expect("finalize model request");
    let repository = PgExecutionStore::new(database.pool.clone());

    let recorded = repository
        .record_client_status_code("req_terminal_status", 429)
        .await
        .expect("record terminal client status");
    let overwritten = repository
        .record_client_status_code("req_terminal_status", 500)
        .await
        .expect("reject terminal status overwrite without store failure");
    let status: Option<i32> = sqlx::query_scalar(
        "select client_status_code from model_requests where id = 'req_terminal_status'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load terminal client status");

    assert!(recorded);
    assert!(!overwritten);
    assert_eq!(status, Some(429));
    database.close().await;
}

#[tokio::test]
async fn billing_snapshot_upgrade_preserves_legacy_request_and_cumulative_totals() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version <= 32)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(database) = TestDatabase::create_with_migrator("billing_upgrade", &old).await else {
        return;
    };
    seed_running_request(&database.pool, "req_legacy_billing")
        .await
        .unwrap();
    sqlx::query(
        "update model_requests set provider_kind = 'openai', provider_account_ref = 'acct_legacy',
        upstream_transport = 'http_sse', attempt_count = 1, upstream_send_state = 'sent',
        outcome = 'succeeded', downstream_committed_at = now(), client_status_code = 200,
        cost_source = 'calculated', cost_amount = 1.23, cost_currency = 'USD', completed_at = now()
        where id = 'req_legacy_billing'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let before: Value = sqlx::query_scalar("select to_jsonb(mr) from model_requests mr")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    let costs_before: Value =
        sqlx::query_scalar("select to_jsonb(c) from account_cumulative_costs c")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
    let after: Value = sqlx::query_scalar(
        "select to_jsonb(mr) - 'billing_snapshot_json' - 'purchase_identity_id'
                               - 'client_api_key_name_snapshot'
                               - 'provider_account_plan_type_snapshot'
                               - 'provider_account_plan_type_display_snapshot'
         from model_requests mr",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    let purchase_identity_id: Option<i64> =
        sqlx::query_scalar("select purchase_identity_id from model_requests")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let snapshot: Option<Value> =
        sqlx::query_scalar("select billing_snapshot_json from model_requests")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let key_name_snapshot: Option<String> =
        sqlx::query_scalar("select client_api_key_name_snapshot from model_requests")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let plan_display: Option<String> = sqlx::query_scalar(
        "select provider_account_plan_type_display_snapshot from model_requests",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert!(
        plan_display.is_none(),
        "legacy requests must not fabricate a historical subscription description"
    );
    let costs_after: Value =
        sqlx::query_scalar("select to_jsonb(c) from account_cumulative_costs c")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(costs_before, costs_after);
    assert!(
        purchase_identity_id.is_none(),
        "legacy records without an account identity must not gain a purchase identity"
    );
    assert!(
        snapshot.is_none(),
        "legacy records must not fabricate a pricing flag"
    );
    assert!(
        key_name_snapshot.is_none(),
        "legacy records without a surviving key must not fabricate a key name"
    );
    assert!(
        old.run(&database.pool).await.is_err(),
        "old binary cannot safely roll back across migration"
    );
    database.close().await;
}

#[tokio::test]
async fn billing_snapshot_survives_finalization_without_repricing_or_duplicate_charges() {
    use gateway_core::metering::{
        CalculatedCostAmounts, CalculatedCostBreakdown, CalculatedCostRates, CurrencyCode, Decimal,
        Money,
    };
    let Some(database) = TestDatabase::create("billing_snapshot").await else {
        return;
    };
    let money = |ticks| {
        Money::new(
            Decimal::from_scaled(ticks).unwrap(),
            CurrencyCode::new("USD").unwrap(),
        )
    };
    let snapshot = CalculatedCostBreakdown::new(
        CalculatedCostAmounts::new(
            money(100),
            money(200),
            money(30),
            money(0),
            money(330),
            money(330),
        ),
        CalculatedCostRates::new(money(1000), money(2000), money(300), money(0)),
        Some("priority".to_owned()),
        100,
    )
    .with_long_context_billing(true)
    .with_image(gateway_core::metering::ImageCostBreakdown {
        input_tokens: 20,
        cached_input_tokens: 5,
        input_amount: money(40),
        cache_read_amount: money(5),
        input_price_per_million: money(3000),
        cache_read_price_per_million: money(500),
    });
    seed_running_request(&database.pool, "req_snapshot")
        .await
        .unwrap();
    sqlx::query("update model_requests set provider_kind = 'openai', provider_account_ref = 'acct_snapshot', upstream_model_id = 'future-model', upstream_transport = 'http_sse', attempt_count = 1 where id = 'req_snapshot'")
        .execute(&database.pool).await.unwrap();
    let repository = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_snapshot");
    finalization.downstream_committed_at = Some(SystemTime::now());
    finalization.cost = snapshot.calculated_cost().into_estimate();
    ExecutionStore::finalize_model_request(&repository, finalization)
        .await
        .unwrap();
    let mut duplicate = successful_core_finalization("req_snapshot");
    duplicate.cost = CalculatedCost::from_usd_ticks(999).unwrap().into_estimate();
    assert!(
        ExecutionStore::finalize_model_request(&repository, duplicate)
            .await
            .is_err()
    );
    let row: (String, Value) = sqlx::query_as("select cost_amount::text, billing_snapshot_json from model_requests where id = 'req_snapshot'")
        .fetch_one(&database.pool).await.unwrap();
    assert_eq!(row.0, "0.0000000330");
    assert_eq!(row.1["longContextBillingApplied"], true);
    assert_eq!(row.1["inputPrice"], "0.0000001000");
    let detail = admin_observability_store(&database.pool)
        .usage_record_detail("req_snapshot")
        .await
        .unwrap();
    let Some(admin_observability::UsageBilling::Calculated(saved)) = detail.request.billing else {
        panic!("request-time details must not require a current model price");
    };
    assert!(saved.long_context_billing_applied);
    assert_eq!(saved.total_amount.amount, row.0.parse().unwrap());
    assert_eq!(saved.custom_multiplier_bps, 10_000);
    let image = saved.image.expect("persist image token pricing");
    assert_eq!(image.input_tokens, 20);
    assert_eq!(image.cached_input_tokens, 5);
    assert_eq!(
        image.input_amount.amount.as_str(),
        money(40).amount().canonical()
    );
    assert_eq!(
        image.cache_read_price_per_million.amount.as_str(),
        money(500).amount().canonical()
    );
    let mut legacy = row.1.clone();
    legacy.as_object_mut().unwrap().remove("image");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("customMultiplierBps");
    sqlx::query("update model_requests set billing_snapshot_json=$1 where id='req_snapshot'")
        .bind(legacy)
        .execute(&database.pool)
        .await
        .unwrap();
    let detail = admin_observability_store(&database.pool)
        .usage_record_detail("req_snapshot")
        .await
        .unwrap();
    let Some(admin_observability::UsageBilling::Calculated(saved)) = detail.request.billing else {
        panic!("legacy snapshot remains readable");
    };
    assert!(saved.image.is_none());
    assert_eq!(saved.custom_multiplier_bps, 10_000);
    assert_eq!(saved.total_amount.amount, row.0.parse().unwrap());
    let charges: (i64, String) = sqlx::query_as("select count(*), sum(amount)::text from account_cumulative_cost_entries where provider_account_ref = 'acct_snapshot'")
        .fetch_one(&database.pool).await.unwrap();
    assert_eq!(charges, (1, "0.0000000330".to_owned()));
    // Malformed/inconsistent optional metadata must never replace authoritative totals.
    for invalid in [json!({"version": 99}), json!({"version": 1, "total": "9"})] {
        sqlx::query(
            "update model_requests set billing_snapshot_json = $1 where id = 'req_snapshot'",
        )
        .bind(invalid)
        .execute(&database.pool)
        .await
        .unwrap();
        let detail = admin_observability_store(&database.pool)
            .usage_record_detail("req_snapshot")
            .await
            .unwrap();
        assert!(matches!(
            detail.request.billing,
            Some(admin_observability::UsageBilling::Total { .. })
        ));
    }
    database.close().await;
}

#[tokio::test]
async fn request_cost_is_recorded_once_when_the_only_slot_returns_before_deadline() {
    use gateway_store::postgres::ObservabilityQueryBudget;

    let Some(db) = TestDatabase::create("cost_shared_slot").await else {
        return;
    };
    let id = "req_cost_shared_slot";
    seed_running_request(&db.pool, id).await.unwrap();
    sqlx::query("update model_requests set upstream_model_id = 'test', upstream_transport = 'http_sse', attempt_count = 1 where id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    let budget = ObservabilityQueryBudget::try_new(1, StdDuration::from_secs(1)).unwrap();
    let store = PgExecutionStore::new(db.pool.clone()).with_query_budget(budget.clone());
    let mut report = budget.run_stream(&db.pool, "slow report", |connection| {
        async_stream::stream! {
            yield Ok(());
            drop(connection);
        }
    });
    report.try_next().await.unwrap().unwrap();
    let mut result = successful_core_finalization(id);
    result.downstream_committed_at = Some(SystemTime::now());
    result.cost = CalculatedCost::from_usd_ticks(12_345)
        .unwrap()
        .into_estimate();
    let mut write = Box::pin(ExecutionStore::finalize_model_request(&store, result));
    assert!(
        tokio::time::timeout(StdDuration::from_millis(350), &mut write)
            .await
            .is_err()
    );
    drop(report);
    tokio::time::timeout(StdDuration::from_secs(2), write)
        .await
        .unwrap()
        .unwrap();
    let total: (i64, String) = sqlx::query_as(
        "select request_count, amount::text from account_cumulative_costs
         where provider_account_ref = 'acct_status' and currency = 'USD'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(total, (1, "0.0000012345".to_owned()));
    db.close().await;
}

#[tokio::test]
async fn core_adapter_should_persist_calculated_cost_exactly() {
    let Some(database) = TestDatabase::create("execution_calculated_cost").await else {
        return;
    };
    seed_running_request(&database.pool, "req_calculated_cost")
        .await
        .expect("seed model request");
    sqlx::query(
        "update model_requests
         set provider_kind = 'xai', provider_account_ref = 'acct_xai',
             upstream_model_id = 'grok-4.5', upstream_transport = 'http_sse', attempt_count = 1
         where id = 'req_calculated_cost'",
    )
    .execute(&database.pool)
    .await
    .expect("seed model request attempt");
    let repository = PgExecutionStore::new(database.pool.clone());

    let mut finalization = successful_core_finalization("req_calculated_cost");
    finalization.downstream_committed_at = Some(std::time::SystemTime::now());
    finalization.websocket_pool = Some("reuse".to_owned());
    finalization.service_tier = Some("priority".to_owned());
    finalization.cost = CalculatedCost::from_usd_ticks(12_345)
        .expect("calculated cost")
        .into_estimate();
    ExecutionStore::finalize_model_request(&repository, finalization)
        .await
        .expect("persist calculated cost");
    let persisted: (
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
    ) = sqlx::query_as(
        "select cost_source, cost_amount::text, cost_currency, upstream_transport, http_version,
                websocket_pool, service_tier
         from model_requests where id = 'req_calculated_cost'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load calculated cost");

    assert_eq!(
        persisted,
        (
            "calculated".to_owned(),
            "0.0000012345".to_owned(),
            "USD".to_owned(),
            "websocket".to_owned(),
            "HTTP/2".to_owned(),
            "reuse".to_owned(),
            Some("priority".to_owned()),
        )
    );
    let observation = observability_repository(&database.pool);
    let detail = observation
        .usage_record_detail("req_calculated_cost")
        .await
        .expect("request detail");
    assert_eq!(
        detail.request.upstream_model_id.as_deref(),
        Some("grok-4.5")
    );
    let page = observation
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range: ObservabilityRange::new(
                Utc::now() - Duration::hours(1),
                Utc::now() + Duration::hours(1),
            )
            .unwrap(),
            filter: UsageRecordFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).unwrap(),
        })
        .await
        .expect("request list");
    assert_eq!(page.items.len(), 1);
    database.close().await;
}

#[tokio::test]
async fn core_adapter_should_persist_image_result_and_new_websocket_pool() {
    let Some(database) = TestDatabase::create("execution_image_usage").await else {
        return;
    };
    seed_running_request(&database.pool, "req_image_usage")
        .await
        .expect("seed image request");
    sqlx::query(
        "update model_requests
         set image_generation_requested = true, provider_kind = 'openai',
             provider_account_ref = 'acct_openai', upstream_model_id = 'gpt-image',
             upstream_transport = 'websocket', attempt_count = 1
         where id = 'req_image_usage'",
    )
    .execute(&database.pool)
    .await
    .expect("seed image attempt");
    let repository = PgExecutionStore::new(database.pool.clone());
    let mut usage = Usage::new();
    usage.image_input_tokens = Some(31);
    usage.image_output_tokens = Some(9);
    let mut finalization = successful_core_finalization("req_image_usage");
    finalization.usage = usage;
    finalization.image_generation_succeeded = Some(true);
    finalization.websocket_pool = Some("new".to_owned());

    ExecutionStore::finalize_model_request(&repository, finalization)
        .await
        .expect("persist image usage");
    let persisted: (bool, Option<i64>, Option<i64>, Option<bool>, Option<String>) = sqlx::query_as(
        "select image_generation_requested, image_input_tokens, image_output_tokens,
                    image_generation_succeeded, websocket_pool
             from model_requests where id = 'req_image_usage'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load image usage");

    assert_eq!(
        persisted,
        (true, Some(31), Some(9), Some(true), Some("new".to_owned()))
    );
    database.close().await;
}

#[tokio::test]
async fn expired_image_request_should_be_recovered_as_failed() {
    let Some(database) = TestDatabase::create("execution_expired_image").await else {
        return;
    };
    seed_running_request(&database.pool, "req_expired_image")
        .await
        .expect("seed image request");
    sqlx::query(
        "update model_requests
         set image_generation_requested = true,
             started_at = now() - interval '2 seconds',
             deadline_at = now() - interval '1 second'
         where id = 'req_expired_image'",
    )
    .execute(&database.pool)
    .await
    .expect("expire image request");
    let repository = PgExecutionStore::new(database.pool.clone());

    repository
        .recover_expired_model_requests(Utc::now())
        .await
        .expect("recover expired image request");
    let persisted: (String, Option<bool>) = sqlx::query_as(
        "select outcome, image_generation_succeeded
         from model_requests where id = 'req_expired_image'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load recovered image request");

    assert_eq!(persisted, ("incomplete".to_owned(), Some(false)));
    database.close().await;
}

fn successful_core_finalization(id: &str) -> CoreModelRequestFinalization {
    CoreModelRequestFinalization {
        diagnostic_trace_json: None,
        request_id: ModelRequestId::new(id).expect("request id"),
        outcome: ExecutionOutcome::Succeeded,
        send_state: UpstreamSendState::Sent,
        attempt_count: 1,
        downstream_committed_at: None,
        client_status_code: Some(200),
        client_response_id: None,
        upstream_status_code: Some(200),
        upstream_request_id: None,
        upstream_response_id: None,
        upstream_transport: Some("websocket".to_owned()),
        session_transport_recovery: None,
        http_version: Some("HTTP/2".to_owned()),
        websocket_pool: None,
        service_tier: None,
        provider_metadata_json: None,
        error: None,
        provider_error_code: None,
        raw_upstream_error: None,
        error_details: None,
        failure_observation: Default::default(),
        retry_after_ms: None,
        usage: Usage::new(),
        image_generation_succeeded: None,
        cost: CostEstimate::unavailable(),
        timings: CoreModelRequestTimings::default(),
        completed_at: std::time::SystemTime::now(),
    }
}

#[tokio::test]
async fn finalization_clamps_rolled_back_clock_without_reopening_request() {
    let Some(database) = TestDatabase::create("execution_clock_rollback").await else {
        return;
    };
    seed_running_request(&database.pool, "req_clock_rollback")
        .await
        .unwrap();
    let store = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_clock_rollback");
    finalization.completed_at =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .unwrap();
    let valid: bool = sqlx::query_scalar(
        "select completed_at = started_at and outcome = 'succeeded' from model_requests where id = 'req_clock_rollback'"
    ).fetch_one(&database.pool).await.unwrap();
    assert!(valid);
    assert!(
        ExecutionStore::finalize_model_request(
            &store,
            successful_core_finalization("req_clock_rollback")
        )
        .await
        .is_err()
    );
    database.close().await;
}

#[tokio::test]
async fn core_adapter_persists_opaque_response_ids_as_bytes() {
    let Some(database) = TestDatabase::create("execution_opaque_response_id").await else {
        return;
    };
    seed_running_request(&database.pool, "req_opaque_response_id")
        .await
        .expect("seed model request");
    let store = PgExecutionStore::new(database.pool.clone());
    let response_id = format!("resp_{}\0opaque", "x".repeat(4_096));
    let mut finalization = successful_core_finalization("req_opaque_response_id");
    finalization.client_response_id = Some(response_id.clone());
    finalization.upstream_response_id = Some(response_id.clone());

    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("persist opaque response IDs");

    let persisted: (Option<Vec<u8>>, Option<Vec<u8>>) = sqlx::query_as(
        "select client_response_id, upstream_response_id
         from model_requests where id = 'req_opaque_response_id'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load opaque response IDs");
    assert_eq!(persisted.0.as_deref(), Some(response_id.as_bytes()));
    assert_eq!(persisted.1.as_deref(), Some(response_id.as_bytes()));

    database.close().await;
}

#[tokio::test]
async fn core_adapter_persists_raw_upstream_error_verbatim() {
    let Some(database) = TestDatabase::create("execution_raw_upstream_error").await else {
        return;
    };
    seed_running_request(&database.pool, "req_raw_upstream_error")
        .await
        .expect("seed model request");
    let store = PgExecutionStore::new(database.pool.clone());
    let raw = r#"{"error":{"message":"raw upstream body","opaque":"\u0000"}}"#;
    let mut finalization = successful_core_finalization("req_raw_upstream_error");
    finalization.outcome = ExecutionOutcome::Failed;
    finalization.client_status_code = Some(502);
    finalization.upstream_status_code = Some(500);
    finalization.error = Some(GatewayError::new(
        GatewayErrorKind::UpstreamUnavailable,
        "Upstream service is unavailable.",
    ));
    finalization.raw_upstream_error = Some(raw.to_owned());

    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("persist raw upstream error");

    let persisted: Option<String> = sqlx::query_scalar(
        "select raw_upstream_error from model_requests where id = 'req_raw_upstream_error'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load raw upstream error");
    assert_eq!(persisted.as_deref(), Some(raw));

    database.close().await;
}

#[tokio::test]
async fn core_adapter_should_persist_only_object_provider_observation() {
    let Some(database) = TestDatabase::create("execution_provider_observation").await else {
        return;
    };
    seed_running_request(&database.pool, "req_provider_observation")
        .await
        .expect("seed model request");
    let store = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_provider_observation");
    finalization.downstream_committed_at = Some(std::time::SystemTime::now());
    let raw = format!("synthetic-{}-state", "a".repeat(300));
    let summary = json!({
        "injected": true, "preview": "syntheti...-state", "chars": raw.len(),
        "returnedChars": 356, "returnedSame": false, "transport": "http_sse"
    });
    finalization.provider_metadata_json = Some(
        json!({
            "effectiveModel": "gpt-test",
            "turnState": {"injectedState": raw, "summary": summary}
        })
        .to_string(),
    );

    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("persist provider observation");
    let persisted: serde_json::Value = sqlx::query_scalar(
        "select provider_observation_json from model_requests where id = 'req_provider_observation'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load provider observation");
    assert_eq!(persisted["effectiveModel"], "gpt-test");
    assert_eq!(persisted["turnState"]["injectedState"], raw);
    let observation = observability_repository(&database.pool);
    let detail = observation
        .usage_record_detail("req_provider_observation")
        .await
        .unwrap();
    assert!(
        detail
            .request
            .provider_metadata_json
            .unwrap()
            .contains(&raw)
    );
    let page = observation
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range: ObservabilityRange::new(
                Utc::now() - Duration::hours(1),
                Utc::now() + Duration::hours(1),
            )
            .unwrap(),
            filter: UsageRecordFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let listed = &page.items[0];
    assert_eq!(
        serde_json::from_str::<Value>(listed.turn_state_summary_json.as_deref().unwrap()).unwrap(),
        summary
    );
    assert!(!format!("{listed:?}").contains(&raw));

    database.close().await;
}

#[tokio::test]
async fn core_adapter_should_reject_non_object_provider_observation() {
    let Some(database) = TestDatabase::create("execution_invalid_provider_observation").await
    else {
        return;
    };
    seed_running_request(&database.pool, "req_invalid_provider_observation")
        .await
        .expect("seed model request");
    let store = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_invalid_provider_observation");
    finalization.provider_metadata_json = Some("[]".to_owned());

    assert!(
        ExecutionStore::finalize_model_request(&store, finalization)
            .await
            .is_err()
    );

    database.close().await;
}

#[tokio::test]
async fn core_adapter_persists_continuation_connection_failure_observation() {
    let Some(database) = TestDatabase::create("execution_continuation_observation").await else {
        return;
    };
    seed_running_request(&database.pool, "req_continuation_observation")
        .await
        .expect("seed model request");
    let store = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_continuation_observation");
    finalization.outcome = ExecutionOutcome::Failed;
    finalization.client_status_code = Some(400);
    finalization.error = Some(GatewayError::new(
        GatewayErrorKind::InvalidRequest,
        "Previous response unavailable. Resend the full conversation history.",
    ));
    finalization.failure_observation = ModelRequestFailureObservation {
        continuation_unavailable_reason: Some("reused_connection_lost".to_owned()),
        upstream_connection: Some(ProviderConnectionObservation::new(
            "connection-observed",
            "tcp_reset",
            12_000,
            4_000,
        )),
    };

    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("persist continuation failure observation");

    type PersistedContinuationObservation = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
    );
    let persisted: PersistedContinuationObservation = sqlx::query_as(
        "select error_kind, continuation_unavailable_reason,
                upstream_connection_id, upstream_connection_exit_reason,
                upstream_connection_age_ms, upstream_connection_idle_ms
           from model_requests where id = 'req_continuation_observation'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load continuation failure observation");
    assert_eq!(
        persisted.0.as_deref(),
        Some("continuation_recovery_required")
    );
    assert_eq!(persisted.1.as_deref(), Some("reused_connection_lost"));
    assert_eq!(persisted.2.as_deref(), Some("connection-observed"));
    assert_eq!(persisted.3.as_deref(), Some("tcp_reset"));
    assert_eq!(persisted.4, Some(12_000));
    assert_eq!(persisted.5, Some(4_000));

    database.close().await;
}

#[tokio::test]
async fn successful_new_chain_should_mark_recent_continuation_failure_recovered() {
    let Some(database) = TestDatabase::create("execution_continuation_recovered").await else {
        return;
    };
    let affinity_hash = "a".repeat(64);
    let failure_completed_at = Utc::now() - Duration::seconds(8);
    seed_continuation_failure(
        &database.pool,
        "req_continuation_failed",
        &affinity_hash,
        failure_completed_at,
    )
    .await;
    seed_recovery_request(
        &database.pool,
        "req_continuation_recovery",
        &affinity_hash,
        failure_completed_at + Duration::seconds(4),
    )
    .await;

    let store = PgExecutionStore::new(database.pool.clone());
    ExecutionStore::finalize_model_request(
        &store,
        successful_core_finalization("req_continuation_recovery"),
    )
    .await
    .expect("finalize successful recovery request");

    type PersistedRecoveryObservation = (
        Option<String>,
        Option<chrono::DateTime<Utc>>,
        i32,
        Option<i64>,
        Option<i64>,
    );
    let recovered: PersistedRecoveryObservation = sqlx::query_as(
        "select recovery_request_id, recovered_at, recovery_attempt_count,
                recovery_retry_delay_ms, recovery_total_latency_ms
           from model_requests where id = 'req_continuation_failed'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load recovered continuation failure");

    assert_eq!(recovered.0.as_deref(), Some("req_continuation_recovery"));
    assert!(recovered.1.is_some());
    assert_eq!(recovered.2, 1);
    assert_eq!(recovered.3, Some(4_000));
    assert!(recovered.4.is_some_and(|latency| latency >= 4_000));
    let candidate = observability_repository(&database.pool)
        .usage_record_detail("req_continuation_failed")
        .await
        .unwrap()
        .replay
        .unwrap();
    assert!(candidate.first.is_none());
    assert!(candidate.before.is_none());
    assert_eq!(recovered.3, Some(4_000));
    assert!(recovered.4.is_some_and(|latency| latency >= 4_000));
    database.close().await;
}

#[tokio::test]
async fn successful_http_downgrade_should_mark_pending_websocket_failures_recovered() {
    let Some(database) = TestDatabase::create("execution_transport_downgrade_recovered").await
    else {
        return;
    };
    let affinity_hash = "d".repeat(64);
    let first_failure_at = Utc::now() - Duration::seconds(8);
    let second_failure_at = first_failure_at + Duration::seconds(1);
    seed_websocket_transport_failure(
        &database.pool,
        "req_websocket_failed_first",
        &affinity_hash,
        first_failure_at,
    )
    .await;
    seed_websocket_transport_failure(
        &database.pool,
        "req_websocket_failed_second",
        &affinity_hash,
        second_failure_at,
    )
    .await;
    seed_websocket_transport_failure(
        &database.pool,
        "req_websocket_failed_after_delivery",
        &affinity_hash,
        second_failure_at,
    )
    .await;
    sqlx::query(
        "update model_requests
            set downstream_committed_at = completed_at
          where id = 'req_websocket_failed_after_delivery'",
    )
    .execute(&database.pool)
    .await
    .expect("mark control failure delivered downstream");

    let recovery_started_at = first_failure_at + Duration::seconds(4);
    seed_transport_recovery_request(
        &database.pool,
        "req_http_fallback_succeeded",
        &affinity_hash,
        recovery_started_at,
    )
    .await;
    let store = PgExecutionStore::new(database.pool.clone());
    let mut recovery = http_transport_recovery("req_http_fallback_succeeded");
    recovery.downstream_committed_at = Some(std::time::SystemTime::now());
    ExecutionStore::finalize_model_request(&store, recovery)
        .await
        .expect("finalize successful HTTP fallback");

    type PersistedRecovery = (
        String,
        Option<String>,
        Option<chrono::DateTime<Utc>>,
        i32,
        Option<i64>,
        Option<i64>,
    );
    let recovered: Vec<PersistedRecovery> = sqlx::query_as(
        "select id, recovery_request_id, recovered_at, recovery_attempt_count,
                recovery_retry_delay_ms, recovery_total_latency_ms
           from model_requests
          where id like 'req_websocket_failed_%'
          order by id",
    )
    .fetch_all(&database.pool)
    .await
    .expect("load WebSocket recovery observations");

    assert_eq!(recovered.len(), 3);
    let delivered = &recovered[0];
    assert_eq!(delivered.0, "req_websocket_failed_after_delivery");
    assert_eq!((&delivered.1, delivered.2, delivered.3), (&None, None, 0));
    for (row, expected_delay_ms) in recovered[1..].iter().zip([4_000, 3_000]) {
        assert_eq!(row.1.as_deref(), Some("req_http_fallback_succeeded"));
        assert!(row.2.is_some());
        assert_eq!(row.3, 1);
        assert_eq!(row.4, Some(expected_delay_ms));
        assert!(row.5.is_some_and(|latency| latency >= expected_delay_ms));
    }
    let repository = super::observability_repository(&database.pool);
    let failed_detail = repository
        .usage_record_detail("req_websocket_failed_first")
        .await
        .unwrap();
    assert_eq!(
        failed_detail.related_requests[0]["requestId"],
        "req_http_fallback_succeeded"
    );
    assert_eq!(
        failed_detail.related_requests[0]["relation"],
        "recovered_by"
    );
    let recovered_detail = repository
        .usage_record_detail("req_http_fallback_succeeded")
        .await
        .unwrap();
    assert_eq!(recovered_detail.related_requests.len(), 2);
    assert!(
        recovered_detail
            .related_requests
            .iter()
            .all(|related| related["relation"] == "recovers")
    );
    database.close().await;
}

#[tokio::test]
async fn transport_recovery_is_inclusive_and_requires_same_key_and_undelivered_session() {
    let Some(database) = TestDatabase::create("recovery_boundary").await else {
        return;
    };
    let at = Utc::now() - Duration::seconds(60);
    let affinity = "b".repeat(64);
    for id in [
        "req_at_boundary",
        "req_delivered",
        "req_other_key",
        "req_other_session",
        "req_outside",
    ] {
        seed_websocket_transport_failure(&database.pool, id, &affinity, at).await;
    }
    sqlx::query(
        "update model_requests set downstream_committed_at=started_at where id='req_delivered'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    sqlx::query("update model_requests set client_api_key_ref='other' where id='req_other_key'")
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query(
        "update model_requests set continuation_affinity_hash=repeat('a',64) where id='req_other_session'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    sqlx::query(
        "update model_requests set completed_at=completed_at - interval '1 microsecond' where id='req_outside'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let success_id = "req_http_success";
    seed_transport_recovery_request(
        &database.pool,
        success_id,
        &affinity,
        at + Duration::seconds(30),
    )
    .await;
    let store = PgExecutionStore::new(database.pool.clone());
    ExecutionStore::finalize_model_request(&store, http_transport_recovery(success_id))
        .await
        .unwrap();
    let recovered: Vec<(String, String, String, i64)> = sqlx::query_as(
        "select id,outcome,error_kind,recovery_retry_delay_ms from model_requests where recovery_request_id=$1",
    )
    .bind(success_id)
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(
        recovered,
        vec![(
            "req_at_boundary".into(),
            "failed".into(),
            "upstream_unavailable".into(),
            30_000
        )]
    );
    database.close().await;
}

#[tokio::test]
async fn websocket_success_or_late_http_success_should_not_hide_transport_failure() {
    let Some(database) = TestDatabase::create("execution_transport_downgrade_unresolved").await
    else {
        return;
    };
    let failure_at = Utc::now() - Duration::seconds(60);
    let store = PgExecutionStore::new(database.pool.clone());

    let websocket_affinity = "e".repeat(64);
    seed_websocket_transport_failure(
        &database.pool,
        "req_websocket_control_failure",
        &websocket_affinity,
        failure_at,
    )
    .await;
    seed_transport_recovery_request(
        &database.pool,
        "req_websocket_control_success",
        &websocket_affinity,
        failure_at + Duration::seconds(4),
    )
    .await;
    ExecutionStore::finalize_model_request(
        &store,
        successful_core_finalization("req_websocket_control_success"),
    )
    .await
    .expect("finalize successful WebSocket control request");

    for id in ["req_http_without_signal", "req_http_other_provider"] {
        seed_transport_recovery_request(
            &database.pool,
            id,
            &websocket_affinity,
            failure_at + Duration::seconds(5),
        )
        .await;
        let mut request = http_transport_recovery(id);
        if id == "req_http_without_signal" {
            request.session_transport_recovery = None;
        } else {
            sqlx::query("update model_requests set provider_kind = 'other' where id = $1")
                .bind(id)
                .execute(&database.pool)
                .await
                .unwrap();
        }
        ExecutionStore::finalize_model_request(&store, request)
            .await
            .unwrap();
    }
    let late_affinity = "f".repeat(64);
    seed_websocket_transport_failure(
        &database.pool,
        "req_websocket_late_failure",
        &late_affinity,
        failure_at,
    )
    .await;
    seed_transport_recovery_request(
        &database.pool,
        "req_http_late_success",
        &late_affinity,
        failure_at + Duration::seconds(31),
    )
    .await;
    let late_recovery = http_transport_recovery("req_http_late_success");
    ExecutionStore::finalize_model_request(&store, late_recovery)
        .await
        .expect("finalize late HTTP request");

    type UnresolvedTransportFailure = (String, Option<String>, Option<chrono::DateTime<Utc>>, i32);
    let unresolved: Vec<UnresolvedTransportFailure> = sqlx::query_as(
        "select id, recovery_request_id, recovered_at, recovery_attempt_count
               from model_requests
              where id in ('req_websocket_control_failure', 'req_websocket_late_failure')
              order by id",
    )
    .fetch_all(&database.pool)
    .await
    .expect("load unresolved transport failures");
    assert_eq!(unresolved.len(), 2);
    assert!(
        unresolved
            .iter()
            .all(|row| row.1.is_none() && row.2.is_none() && row.3 == 0)
    );
    database.close().await;
}

#[tokio::test]
async fn failed_or_late_new_chain_should_leave_continuation_failure_unresolved() {
    let Some(database) = TestDatabase::create("execution_continuation_unresolved").await else {
        return;
    };
    let affinity_hash = "c".repeat(64);
    let failure_completed_at = Utc::now() - Duration::seconds(60);
    seed_continuation_failure(
        &database.pool,
        "req_continuation_unresolved",
        &affinity_hash,
        failure_completed_at,
    )
    .await;
    seed_recovery_request(
        &database.pool,
        "req_continuation_retry_failed",
        &affinity_hash,
        failure_completed_at + Duration::seconds(3),
    )
    .await;

    let store = PgExecutionStore::new(database.pool.clone());
    let mut failed = successful_core_finalization("req_continuation_retry_failed");
    failed.outcome = ExecutionOutcome::Failed;
    failed.client_status_code = Some(502);
    failed.upstream_status_code = Some(500);
    failed.error = Some(GatewayError::new(
        GatewayErrorKind::UpstreamUnavailable,
        "recovery request failed",
    ));
    ExecutionStore::finalize_model_request(&store, failed)
        .await
        .expect("finalize failed recovery request");

    let after_failed: (Option<String>, Option<chrono::DateTime<Utc>>, i32) = sqlx::query_as(
        "select recovery_request_id, recovered_at, recovery_attempt_count
           from model_requests where id = 'req_continuation_unresolved'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load unresolved continuation failure");
    assert_eq!(after_failed, (None, None, 1));

    seed_recovery_request(
        &database.pool,
        "req_continuation_retry_late",
        &affinity_hash,
        failure_completed_at + Duration::seconds(31),
    )
    .await;
    ExecutionStore::finalize_model_request(
        &store,
        successful_core_finalization("req_continuation_retry_late"),
    )
    .await
    .expect("finalize late recovery request");

    let after_late: (Option<String>, Option<chrono::DateTime<Utc>>, i32) = sqlx::query_as(
        "select recovery_request_id, recovered_at, recovery_attempt_count
           from model_requests where id = 'req_continuation_unresolved'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load late unresolved continuation failure");
    assert_eq!(after_late, (None, None, 1));
    database.close().await;
}

#[tokio::test]
async fn ambiguous_continuation_failures_do_not_claim_the_next_request() {
    let Some(database) = TestDatabase::create("ambiguous_replay").await else {
        return;
    };
    let pool = &database.pool;
    let affinity = "a".repeat(64);
    let start = Utc::now() - Duration::seconds(5);
    seed_continuation_failure(pool, "req_a", &affinity, start).await;
    seed_recovery_request(pool, "req_warm", &affinity, start + Duration::seconds(1)).await;
    sqlx::query("update model_requests set request_kind='prewarm' where id='req_warm'")
        .execute(pool)
        .await
        .unwrap();
    let store = PgExecutionStore::new(pool.clone());
    ExecutionStore::finalize_model_request(&store, successful_core_finalization("req_warm"))
        .await
        .unwrap();
    seed_continuation_failure(pool, "req_b", &affinity, start + Duration::seconds(2)).await;
    seed_recovery_request(pool, "req_replay", &affinity, start + Duration::seconds(3)).await;
    ExecutionStore::finalize_model_request(&store, successful_core_finalization("req_replay"))
        .await
        .unwrap();
    let unclaimed: i64 = sqlx::query_scalar(
        "select count(*) from model_requests where id in ('req_a', 'req_b')
           and recovery_request_id is null and recovery_attempt_count = 0",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(unclaimed, 2);
    database.close().await;
}

#[tokio::test]
async fn replay_uses_the_turn_and_response_chain_across_parallel_branches() {
    use gateway_core::diagnostics::response_id_hash;
    let Some(database) = TestDatabase::create("replay_chain").await else {
        return;
    };
    let pool = &database.pool;
    let store = PgExecutionStore::new(pool.clone());
    let repository = observability_repository(pool);
    let affinity = "a".repeat(64);
    let start = Utc::now() - Duration::seconds(20);
    let at = |offset| start + Duration::seconds(offset);
    let hash = |response: &str| response_id_hash(response.as_bytes(), "key_continuation");
    for (id, offset) in [("req_failed_a", 6), ("req_failed_b", 7)] {
        seed_continuation_failure(pool, id, &affinity, at(offset)).await;
        sqlx::query(
            "update model_requests set diagnostic_trace_json=$2,
            continuation_unavailable_reason='quota_exhausted',
            continuation_previous_response_id_hash=$3 where id=$1",
        )
        .bind(id)
        .bind(json!({"turnHash":if id=="req_failed_a" {"a".repeat(64)} else {"b".repeat(64)}}))
        .bind(hash("req_parent"))
        .execute(pool)
        .await
        .unwrap();
    }
    for (id, offset, previous) in [
        ("req_parent", 0, None),
        ("req_unrelated", 2, None),
        ("req_first", 8, None),
        ("req_success", 10, None),
        ("req_sibling", 12, Some("req_unrelated")),
        ("req_next", 14, Some("req_success")),
        ("req_fork", 16, Some("req_success")),
    ] {
        seed_recovery_request(pool, id, &affinity, at(offset)).await;
        sqlx::query(
            "update model_requests set continuation_requested = ($2::text is not null),
            continuation_previous_response_id_hash=$2, provider_kind='openai',
            provider_account_ref=$3 where id=$1",
        )
        .bind(id)
        .bind(previous.map(hash))
        .bind(if offset < 8 {
            "acct_status"
        } else {
            "acct_new"
        })
        .execute(pool)
        .await
        .unwrap();
        let mut end = successful_core_finalization(id);
        end.completed_at = at(offset + 1).into();
        end.client_response_id = Some(id.to_owned());
        end.usage.input_tokens = Some(123);
        end.usage.cached_tokens = Some(if id == "req_next" { 0 } else { 99 });
        if id == "req_first" {
            end.outcome = ExecutionOutcome::Failed;
            end.error = Some(GatewayError::new(
                GatewayErrorKind::UpstreamUnavailable,
                "replay failed",
            ));
            end.usage = Usage::new();
            end.client_status_code = Some(502);
            end.client_response_id = None;
        }
        let trace = TraceContext::new(id);
        trace
            .attempt(1)
            .record_evidence("test.evidence", json!({"id":id}));
        let mut snapshot = trace.snapshot().unwrap();
        snapshot["turnHash"] = json!("a".repeat(64));
        end.diagnostic_trace_json = Some(snapshot.to_string());
        ExecutionStore::finalize_model_request(&store, end)
            .await
            .unwrap();
        if id == "req_next" {
            for focus in ["req_failed_a", "req_success"] {
                let evidence = repository
                    .usage_record_detail(focus)
                    .await
                    .unwrap()
                    .replay
                    .unwrap();
                assert_eq!(evidence.failure.id, "req_failed_a");
                assert_eq!(evidence.reason.as_deref(), Some("quota_exhausted"));
                assert_eq!(evidence.before.as_ref().unwrap().id, "req_parent");
                assert_eq!(evidence.first.as_ref().unwrap().id, "req_first");
                assert_eq!(
                    evidence.first.as_ref().unwrap().uncached_input_tokens(),
                    None
                );
                assert_eq!(evidence.recovery.as_ref().unwrap().id, "req_success");
                assert_eq!(evidence.next.as_ref().unwrap().id, "req_next");
                assert_eq!(
                    evidence.next.as_ref().unwrap().uncached_input_tokens(),
                    Some(123)
                );
                assert_eq!(evidence.account_changed(), Some(true));
                for sample in [evidence.before.unwrap(), evidence.first.unwrap()] {
                    let attempt = sample.sent_attempt.unwrap();
                    assert_eq!(attempt.provider_kind.as_str(), "openai");
                    assert_eq!(
                        attempt.unique_event("test.evidence").unwrap()["id"],
                        sample.id
                    );
                }
                assert!(evidence.recovery.unwrap().sent_attempt.is_none());
            }
        }
    }
    let forked = repository
        .usage_record_detail("req_failed_a")
        .await
        .unwrap()
        .replay
        .unwrap();
    assert!(forked.next.is_none());
    assert!(
        repository
            .usage_record_detail("req_failed_b")
            .await
            .unwrap()
            .replay
            .is_none()
    );
    database.close().await;
}

async fn seed_continuation_failure(
    pool: &sqlx::PgPool,
    id: &str,
    affinity_hash: &str,
    completed_at: chrono::DateTime<Utc>,
) {
    seed_running_request(pool, id)
        .await
        .expect("seed continuation failure request");
    sqlx::query(
        "update model_requests
            set client_api_key_ref = 'key_continuation', client_transport = 'websocket',
                continuation_affinity_hash = $2,
                continuation_previous_response_id_hash = $3,
                continuation_requested = true,
                outcome = 'failed', error_kind = 'continuation_recovery_required',
                continuation_unavailable_reason = 'reused_connection_lost',
                started_at = $4 - interval '1 second', deadline_at = $4,
                completed_at = $4
          where id = $1",
    )
    .bind(id)
    .bind(affinity_hash)
    .bind("b".repeat(64))
    .bind(completed_at)
    .execute(pool)
    .await
    .expect("finalize seeded continuation failure");
}

async fn seed_recovery_request(
    pool: &sqlx::PgPool,
    id: &str,
    affinity_hash: &str,
    started_at: chrono::DateTime<Utc>,
) {
    seed_running_request(pool, id)
        .await
        .expect("seed continuation recovery request");
    sqlx::query(
        "update model_requests
            set client_api_key_ref = 'key_continuation', client_transport = 'websocket',
                continuation_affinity_hash = $2, continuation_requested = false,
                started_at = $3, deadline_at = $3 + interval '1 minute'
          where id = $1",
    )
    .bind(id)
    .bind(affinity_hash)
    .bind(started_at)
    .execute(pool)
    .await
    .expect("prepare seeded recovery request");
}

fn http_transport_recovery(id: &str) -> CoreModelRequestFinalization {
    CoreModelRequestFinalization {
        upstream_transport: Some("http_sse".to_owned()),
        session_transport_recovery: Some(gateway_core::engine::SessionTransportRecovery {
            provider: gateway_core::routing::ProviderKind::new("openai").unwrap(),
            failed_transport: gateway_core::upstream::UpstreamTransport::new("websocket").unwrap(),
        }),
        ..successful_core_finalization(id)
    }
}

async fn seed_websocket_transport_failure(
    pool: &sqlx::PgPool,
    id: &str,
    affinity_hash: &str,
    completed_at: chrono::DateTime<Utc>,
) {
    seed_running_request(pool, id)
        .await
        .expect("seed WebSocket transport failure request");
    sqlx::query(
        "update model_requests
            set client_api_key_ref = 'key_transport_recovery',
                client_transport = 'http_sse',
                continuation_affinity_hash = $2,
                attempt_count = 1, upstream_send_state = 'ambiguous',
                upstream_transport = 'websocket', outcome = 'failed',
                error_kind = 'upstream_unavailable',
                provider_error_code = 'websocket_close_1000',
                started_at = $3 - interval '1 second', deadline_at = $3,
                completed_at = $3
          where id = $1",
    )
    .bind(id)
    .bind(affinity_hash)
    .bind(completed_at)
    .execute(pool)
    .await
    .expect("finalize seeded WebSocket transport failure");
}

async fn seed_transport_recovery_request(
    pool: &sqlx::PgPool,
    id: &str,
    affinity_hash: &str,
    started_at: chrono::DateTime<Utc>,
) {
    seed_running_request(pool, id)
        .await
        .expect("seed transport recovery request");
    sqlx::query(
        "update model_requests
            set client_api_key_ref = 'key_transport_recovery',
                client_transport = 'http_sse',
                continuation_affinity_hash = $2,
                started_at = $3, deadline_at = $3 + interval '1 minute'
          where id = $1",
    )
    .bind(id)
    .bind(affinity_hash)
    .bind(started_at)
    .execute(pool)
    .await
    .expect("prepare seeded transport recovery request");
}

async fn seed_running_request(pool: &sqlx::PgPool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id, provider_kind, provider_account_ref, cost_source,
           started_at, deadline_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values ($1, 'key_status', 1, 'openai_responses', 'generate', '/v1/responses',
           'http_json', 'status-model', 'openai', 'acct_status', 'unavailable', now(), now() + interval '1 minute',
           'all', '{}'::text[], '[]'::jsonb)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn diagnostic_trace_is_finalized_atomically_and_available_for_failed_request_details() {
    let Some(database) = TestDatabase::create("diagnostic_trace").await else {
        return;
    };
    seed_running_request(&database.pool, "req_diagnostic_failed")
        .await
        .unwrap();
    let store = PgExecutionStore::new(database.pool.clone());
    let mut finalization = successful_core_finalization("req_diagnostic_failed");
    finalization.outcome = ExecutionOutcome::Failed;
    finalization.client_status_code = Some(502);
    let diagnostic = gateway_core::error::ProviderDiagnostic::new(
        "OpenAI WebSocket receive idle timeout after 300s",
    )
    .with_classification("receive", "receive_idle_timeout");
    let provider_error = gateway_core::error::ProviderError::new(
        gateway_core::error::ProviderErrorKind::Timeout,
        UpstreamSendState::Ambiguous,
    )
    .with_diagnostic(diagnostic);
    finalization.error = Some(GatewayError::from_provider(&provider_error));
    let trace = serde_json::json!({"schemaVersion": 1, "requestId": "req_diagnostic_failed", "events": [
        {"attemptIndex": 1, "stage": "attempt.failed", "data": {"diagnostic": {
            "stage": "receive", "code": "receive_idle_timeout", "message": "OpenAI WebSocket receive idle timeout after 300s"
        }}},
    ]});
    finalization.diagnostic_trace_json = Some(trace.to_string());
    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .unwrap();
    let persisted: (String, serde_json::Value, String) = sqlx::query_as(
        "select outcome, diagnostic_trace_json, error_message from model_requests where id = 'req_diagnostic_failed'"
    ).fetch_one(&database.pool).await.unwrap();
    assert_eq!(
        persisted,
        (
            "failed".to_owned(),
            trace.clone(),
            "OpenAI WebSocket receive idle timeout after 300s".to_owned()
        )
    );
    let repository = super::observability_repository(&database.pool);
    let detail = repository
        .usage_record_detail("req_diagnostic_failed")
        .await
        .unwrap();
    assert_eq!(detail.trace, Some(trace));
    assert!(detail.related_requests.is_empty());
    database.close().await;
}

// 只构造已接纳的入口事实；未选择账号、未出站，也没有上游用量。
pub(super) fn accepted_request(id: &str) -> CoreNewModelRequest {
    let started_at = SystemTime::from(
        DateTime::from_timestamp_micros(Utc::now().timestamp_micros())
            .expect("PostgreSQL timestamp precision"),
    );
    CoreNewModelRequest {
        id: ModelRequestId::new(id).expect("request id"),
        client_api_key_id: None,
        client_api_key_ref: ClientApiKeyId::new("key_zero_attempt").expect("client key ref"),
        config_revision: ConfigRevision::new(1).expect("revision"),
        routing: AccountRoutingSnapshot::all(),
        protocol: "openai".to_owned(),
        operation: OperationKind::Generate,
        endpoint: "/v1/responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model: Some(PublicModelId::new("coding").expect("public model")),
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        reasoning_preset: None,
        request_kind: None,
        subagent_kind: None,
        compact: false,
        continuation: Default::default(),
        image_generation_requested: false,
        admission_decision_ms: Some(2),
        started_at,
        deadline_at: (started_at + StdDuration::from_secs(30)).into(),
    }
}

pub(super) fn early_failure(request: &CoreNewModelRequest) -> CoreModelRequestFinalization {
    let trace = TraceContext::new(request.id.as_str());
    trace.record("request.started", json!({"operation": "generate"}));
    // trace 的 index 是预备阶段关联，不证明已经拿到账号、建流或实际发送。
    let preparation = trace.attempt(1);
    preparation.record(
        "attempt.started",
        json!({"provider": "openai", "model": "coding", "pinnedAccount": null}),
    );
    preparation.record(
        "attempt.failed",
        json!({"kind": "no_eligible_account", "sendState": "NotSent"}),
    );
    trace.record(
        "request.finished",
        json!({"outcome": "failed", "errorKind": "no_available_provider", "attemptCount": 0}),
    );
    CoreModelRequestFinalization {
        request_id: request.id.clone(),
        outcome: ExecutionOutcome::Failed,
        send_state: UpstreamSendState::NotSent,
        attempt_count: 0,
        downstream_committed_at: None,
        client_status_code: Some(503),
        client_response_id: None,
        upstream_status_code: None,
        upstream_request_id: None,
        upstream_response_id: None,
        upstream_transport: None,
        session_transport_recovery: None,
        http_version: None,
        websocket_pool: None,
        service_tier: None,
        provider_metadata_json: None,
        diagnostic_trace_json: trace.snapshot().map(|value| value.to_string()),
        error: Some(GatewayError::new(
            GatewayErrorKind::NoAvailableProvider,
            "no available provider",
        )),
        provider_error_code: None,
        raw_upstream_error: None,
        error_details: None,
        failure_observation: Default::default(),
        retry_after_ms: None,
        usage: Usage::new(),
        image_generation_succeeded: None,
        cost: CostEstimate::unavailable(),
        timings: CoreModelRequestTimings {
            latency_ms: Some(1_000),
            ..Default::default()
        },
        completed_at: request.started_at + StdDuration::from_secs(1),
    }
}

async fn stored_row(pool: &PgPool, request_id: &str) -> Value {
    sqlx::query_scalar("select to_jsonb(mr) from model_requests mr where id = $1")
        .bind(request_id)
        .fetch_one(pool)
        .await
        .expect("load complete synthetic request row")
}

fn zero_attempt_range(request: &CoreNewModelRequest) -> ObservabilityRange {
    ObservabilityRange::new(
        DateTime::from(request.started_at - StdDuration::from_secs(60)),
        DateTime::from(
            request.deadline_at.at().expect("finite deadline") + StdDuration::from_secs(60),
        ),
    )
    .expect("observation range")
}

#[tokio::test]
async fn zero_attempt_failure_is_queryable_without_fabricating_upstream_facts() {
    let Some(database) = TestDatabase::create("zero_attempt_queries").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_zero_attempt_queries");
    store
        .create_model_request(request.clone())
        .await
        .expect("create accepted request without attempt");
    let finalization = early_failure(&request);
    let trace: Value = serde_json::from_str(
        finalization
            .diagnostic_trace_json
            .as_deref()
            .expect("trace snapshot"),
    )
    .expect("trace JSON");
    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("finalize zero-attempt failure with trace");

    let repository = observability_repository(&database.pool);
    let detail = repository
        .usage_record_detail(request.id.as_str())
        .await
        .expect("load failed request detail");
    assert_eq!(detail.request.outcome, "failed");
    assert_eq!(detail.request.attempt_count, 0);
    assert_eq!(detail.request.upstream_send_state, "not_sent");
    assert_eq!(detail.request.client_api_key_ref, "key_zero_attempt");
    assert_eq!(detail.request.requested_model_id.as_deref(), Some("coding"));
    assert_eq!(detail.request.admission_decision_ms, Some(2));
    assert_eq!(detail.request.latency_ms, Some(1_000));
    assert_eq!(detail.request.client_status_code, Some(503));
    assert_eq!(
        detail.request.error_kind.as_deref(),
        Some("no_available_provider")
    );
    assert_eq!(
        detail.request.error_message.as_deref(),
        Some("no available provider")
    );
    assert!(detail.attempts.is_empty());
    assert!(detail.related_requests.is_empty());
    assert_eq!(detail.trace, Some(trace.clone()));
    let row = stored_row(&database.pool, request.id.as_str()).await;
    for field in [
        "provider_kind",
        "provider_account_id",
        "provider_account_ref",
        "provider_account_name_snapshot",
        "provider_account_email_snapshot",
        "provider_account_authentication_kind_snapshot",
        "provider_account_plan_type_snapshot",
        "upstream_model_id",
        "upstream_transport",
        "http_version",
        "upstream_status_code",
        "upstream_request_id",
        "upstream_response_id",
        "client_response_id",
        "downstream_committed_at",
        "service_tier",
        "provider_observation_json",
        "raw_upstream_error",
        "input_tokens",
        "output_tokens",
        "total_tokens",
        "cost_amount",
        "cost_currency",
        "account_selection_wait_ms",
        "capacity_used_slots",
        "capacity_total_slots",
    ] {
        assert_eq!(
            row.get(field),
            Some(&Value::Null),
            "{field} must remain absent"
        );
    }
    assert_eq!(row["cost_source"], "unavailable");
    let events = trace["events"].as_array().expect("events");
    assert!(events.iter().all(|event| event["exchangeId"].is_null()));
    let prepared_attempts: Vec<_> = events
        .iter()
        .filter(|event| event["attemptIndex"] == 1)
        .map(|event| event["stage"].as_str().expect("stage"))
        .collect();
    assert_eq!(prepared_attempts, ["attempt.started", "attempt.failed"]);

    let query = OpsErrorQuery {
        range: zero_attempt_range(&request),
        filter: OpsErrorFilter {
            request_id: Some(request.id.as_str().to_owned()),
            ..Default::default()
        },
        current_page: 1,
        page_size: ObservabilityPageSize::new(10).expect("page size"),
    };
    let errors = repository
        .list_ops_errors(query.clone())
        .await
        .expect("ops errors");
    assert_eq!(errors.total, 1);
    assert_eq!(errors.items.len(), 1);
    let error = &errors.items[0];
    assert_eq!(error.source, "model_request");
    assert_eq!(error.request_id.as_deref(), Some(request.id.as_str()));
    assert_eq!(error.attempt_index, None);
    assert_eq!(error.failure_kind, "no_available_provider");
    assert_eq!(error.message, "no available provider");
    assert_eq!(error.upstream_send_state.as_deref(), Some("not_sent"));
    assert_eq!(error.provider_kind, None);
    assert_eq!(error.provider_account_ref, None);
    assert_eq!(error.upstream_transport, None);
    assert_eq!(error.upstream_status_code, None);
    assert_eq!(error.upstream_request_id, None);
    assert_eq!(error.raw_upstream_error, None);

    // 路由入口不等于已选择 Provider；没有平台事实时不能被平台/attempt 筛选命中。
    for filter in [
        OpsErrorFilter {
            provider_kind: Some("openai".to_owned()),
            ..query.filter.clone()
        },
        OpsErrorFilter {
            attempt_index: Some(1),
            ..query.filter.clone()
        },
    ] {
        let page = repository
            .list_ops_errors(OpsErrorQuery {
                filter,
                ..query.clone()
            })
            .await
            .expect("filter absent upstream facts");
        assert_eq!(page.total, 0);
        assert!(page.items.is_empty());
    }
    let admin = admin_observability_store(&database.pool);
    let admin_detail = admin
        .usage_record_detail(request.id.as_str())
        .await
        .expect("admin detail");
    assert_eq!(admin_detail.trace, Some(trace));
    assert_eq!(admin_detail.request.attempt_count, 0);
    assert!(admin_detail.attempts.is_empty());
    let admin_errors = admin
        .list_ops_errors(admin_observability::OpsErrorQuery {
            range: admin_observability::TimeRange::new(query.range.start, query.range.end)
                .expect("admin time range"),
            filter: admin_observability::OpsErrorFilter {
                request_id: Some(request.id.as_str().to_owned()),
                ..Default::default()
            },
            current_page: 1,
            page_size: PageSize::new(10).expect("page size"),
        })
        .await
        .expect("admin ops errors without provider facts");
    assert_eq!(admin_errors.total, 1);
    assert_eq!(admin_errors.items.len(), 1);
    assert_eq!(admin_errors.items[0].attempt_index, None);
    assert_eq!(admin_errors.items[0].provider_kind, None);
    database.close().await;
}

#[tokio::test]
async fn diagnostic_trace_above_legacy_limit_survives_finalization() {
    let Some(database) = TestDatabase::create("large_trace").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_large_trace");
    store
        .create_model_request(request.clone())
        .await
        .expect("create request");
    let trace = gateway_core::diagnostics::TraceContext::new(request.id.as_str());
    for _ in 0..15 {
        trace.record("upstream.synthetic", json!({"synthetic": "x".repeat(3000)}));
    }
    for _ in 0..3 {
        trace.record_evidence("attempt.failed", json!({"synthetic": "x".repeat(10000)}));
    }
    let snapshot = trace.snapshot().expect("trace");
    let encoded = snapshot.to_string();
    assert!(encoded.len() > 64 * 1024);
    assert!(encoded.len() <= gateway_core::diagnostics::MAX_TRACE_SNAPSHOT_BYTES);
    let mut finalization = early_failure(&request);
    finalization.diagnostic_trace_json = Some(encoded);
    ExecutionStore::finalize_model_request(&store, finalization)
        .await
        .expect("persist full trace");
    let stored: Value =
        sqlx::query_scalar("select diagnostic_trace_json from model_requests where id = $1")
            .bind(request.id.as_str())
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(stored, snapshot);
    database.close().await;
}

#[tokio::test]
async fn zero_attempt_finalization_rejects_sent_or_missing_attempt_facts_atomically() {
    let Some(database) = TestDatabase::create("zero_attempt_constraints").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_zero_attempt_constraints");
    store
        .create_model_request(request.clone())
        .await
        .expect("create request");
    let before = stored_row(&database.pool, request.id.as_str()).await;

    for (count, send_state) in [
        (0, UpstreamSendState::Sent),
        (0, UpstreamSendState::Ambiguous),
        (1, UpstreamSendState::NotSent),
    ] {
        let mut finalization = early_failure(&request);
        finalization.attempt_count = count;
        finalization.send_state = send_state;
        assert!(
            ExecutionStore::finalize_model_request(&store, finalization)
                .await
                .is_err()
        );
        assert_eq!(
            stored_row(&database.pool, request.id.as_str()).await,
            before
        );
    }
    for invalid_trace in [
        "not JSON".to_owned(),
        "[]".to_owned(),
        json!({"data": "x".repeat(gateway_core::diagnostics::MAX_TRACE_SNAPSHOT_BYTES)})
            .to_string(),
    ] {
        let mut finalization = early_failure(&request);
        finalization.diagnostic_trace_json = Some(invalid_trace);
        assert_eq!(
            ExecutionStore::finalize_model_request(&store, finalization)
                .await
                .expect_err("invalid trace")
                .kind(),
            StoreErrorKind::InvalidData,
        );
        assert_eq!(
            stored_row(&database.pool, request.id.as_str()).await,
            before
        );
    }
    ExecutionStore::finalize_model_request(&store, early_failure(&request))
        .await
        .expect("valid zero attempt");
    database.close().await;
}

#[tokio::test]
async fn zero_attempt_duplicate_create_and_finalization_never_overwrite_terminal_facts() {
    let Some(database) = TestDatabase::create("zero_attempt_idempotency").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_zero_attempt_idempotency");
    store
        .create_model_request(request.clone())
        .await
        .expect("create request");
    let (first, second) = tokio::join!(
        ExecutionStore::finalize_model_request(&store, early_failure(&request)),
        ExecutionStore::finalize_model_request(&store, early_failure(&request)),
    );
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert_eq!(
        first
            .err()
            .or_else(|| second.err())
            .expect("CAS loser")
            .kind(),
        StoreErrorKind::InvalidState
    );
    let terminal = stored_row(&database.pool, request.id.as_str()).await;
    assert!(store.create_model_request(request.clone()).await.is_err());
    let mut late = early_failure(&request);
    late.outcome = ExecutionOutcome::Cancelled;
    late.error = Some(GatewayError::new(
        GatewayErrorKind::Cancelled,
        "Request was cancelled.",
    ));
    late.diagnostic_trace_json = None;
    late.completed_at += StdDuration::from_secs(1);
    assert_eq!(
        ExecutionStore::finalize_model_request(&store, late)
            .await
            .expect_err("already finalized")
            .kind(),
        StoreErrorKind::InvalidState
    );
    assert_eq!(
        store
            .recover_expired(request.deadline_at.at().expect("finite deadline"))
            .await
            .expect("recover")
            .requests,
        0
    );
    assert_eq!(
        stored_row(&database.pool, request.id.as_str()).await,
        terminal
    );
    let count: i64 = sqlx::query_scalar("select count(*) from model_requests")
        .fetch_one(&database.pool)
        .await
        .expect("one request row");
    assert_eq!(count, 1);
    let ops: i64 = sqlx::query_scalar("select count(*) from ops_events")
        .fetch_one(&database.pool)
        .await
        .expect("no extra error ledger");
    assert_eq!(ops, 0);
    database.close().await;
}

#[tokio::test]
async fn zero_attempt_recovery_respects_deadline_and_does_not_invent_a_trace() {
    let Some(database) = TestDatabase::create("zero_attempt_recovery").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_zero_attempt_recovery");
    let mut active = request.clone();
    active.id = ModelRequestId::new("req_zero_attempt_still_running").expect("request id");
    active.deadline_at =
        (active.deadline_at.at().expect("finite deadline") + StdDuration::from_secs(30)).into();
    store
        .create_model_request(request.clone())
        .await
        .expect("create interrupted request");
    store
        .create_model_request(active.clone())
        .await
        .expect("create active request");
    assert_eq!(
        store
            .recover_expired(
                request.deadline_at.at().expect("finite deadline") - StdDuration::from_micros(1)
            )
            .await
            .expect("before deadline")
            .requests,
        0
    );
    assert_eq!(
        store
            .recover_expired(request.deadline_at.at().expect("finite deadline"))
            .await
            .expect("at deadline")
            .requests,
        1
    );
    let recovered = stored_row(&database.pool, request.id.as_str()).await;
    assert_eq!(
        store
            .recover_expired(request.deadline_at.at().expect("finite deadline"))
            .await
            .expect("repeat recovery")
            .requests,
        0
    );
    assert_eq!(
        ExecutionStore::finalize_model_request(&store, early_failure(&request))
            .await
            .expect_err("late finalize after recovery")
            .kind(),
        StoreErrorKind::InvalidState
    );
    assert_eq!(
        stored_row(&database.pool, request.id.as_str()).await,
        recovered
    );
    let repository = observability_repository(&database.pool);
    let detail = repository
        .usage_record_detail(request.id.as_str())
        .await
        .expect("recovered detail");
    assert_eq!(detail.request.outcome, "incomplete");
    assert_eq!(
        detail.request.error_kind.as_deref(),
        Some("process_interrupted")
    );
    assert_eq!(
        detail.request.completed_at,
        Some(DateTime::from(
            request.deadline_at.at().expect("finite deadline")
        ))
    );
    assert_eq!(detail.request.attempt_count, 0);
    assert_eq!(detail.request.upstream_send_state, "not_sent");
    assert_eq!(detail.trace, None);
    assert!(detail.attempts.is_empty());
    let errors = repository
        .list_ops_errors(OpsErrorQuery {
            range: zero_attempt_range(&request),
            filter: OpsErrorFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("recovered ops error");
    assert_eq!(errors.total, 1);
    assert_eq!(errors.items[0].failure_kind, "process_interrupted");
    assert_eq!(errors.items[0].attempt_index, None);
    assert_eq!(
        repository
            .usage_record_detail(active.id.as_str())
            .await
            .expect("active detail")
            .request
            .outcome,
        "running"
    );
    database.close().await;
}

#[tokio::test]
async fn key_limits_are_local_failures_without_execution_or_recovered_quota() {
    use gateway_core::engine::{KeyLimitRejection, admission::KeyLimit};
    use gateway_core::lifecycle::CancellationToken;
    use gateway_core::task::DaemonTask as _;
    use gateway_store::postgres::{
        BufferedExecutionStore, ClientAdmissionRecoveryRepository,
        PgClientAdmissionRecoveryRepository,
    };

    let Some(database) = TestDatabase::create("key_limit_rejection").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let (buffer, writer) = BufferedExecutionStore::new(std::sync::Arc::new(store.clone()));
    let repository = observability_repository(&database.pool);
    let request = accepted_request("req_account_timeout");
    let range = zero_attempt_range(&request);
    let limits = [
        KeyLimit::QueueTimeout,
        KeyLimit::QueueFull,
        KeyLimit::Concurrency,
        KeyLimit::Rate,
    ];
    for limit in limits {
        let mut snapshot = accepted_request(&format!("req_{}", limit.error_kind()));
        // 模拟观测写入前已被删除的 Key，不能再依赖实时外键和名称。
        snapshot.client_api_key_id = Some(snapshot.client_api_key_ref.clone());
        let completed_at = snapshot.started_at + StdDuration::from_millis(2);
        buffer
            .record_key_limit_rejection(KeyLimitRejection {
                request: snapshot,
                name_snapshot: Some("queue-test".to_owned()),
                limit,
                completed_at,
            })
            .await
            .unwrap();
    }
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    writer.run(cancellation.into()).await.unwrap();
    assert_eq!(buffer.stats().persisted_total, 4);
    assert_eq!(buffer.stats().queued_bytes, 0);
    for limit in limits {
        let id = format!("req_{}", limit.error_kind());
        let detail = repository.usage_record_detail(&id).await.unwrap();
        let row = detail.request;
        assert_eq!(row.error_kind.as_deref(), Some(limit.error_kind()));
        assert_eq!(row.error_message.as_deref(), Some(limit.message()));
        assert_eq!(row.client_api_key_name.as_deref(), Some("queue-test"));
        assert_eq!(row.client_status_code, Some(429));
        assert_eq!(row.upstream_status_code, None);
        assert_eq!(row.requested_model_id.as_deref(), Some("coding"));
        assert_eq!(row.provider_kind, None);
        assert_eq!(row.provider_account_ref, None);
        assert_eq!(row.attempt_count, 0);
        assert_eq!(row.upstream_send_state, "not_sent");
        assert_eq!(row.admission_decision_ms, Some(2));
        assert_eq!(row.latency_ms, None);
        assert_eq!(row.cost_amount, None);
        assert!(detail.attempts.is_empty());
    }
    let page_size = ObservabilityPageSize::new(10).unwrap();
    let page = repository
        .list_usage_records(UsageRecordQuery {
            range,
            current_page: 1,
            page_size,
            filter: UsageRecordFilter {
                search: Some("queue-test".to_owned()),
                status_code: Some(429),
                ..Default::default()
            },
            record_status: admin_observability::UsageRecordStatus::Error(Some(
                admin_observability::UsageErrorOrigin::Proxy,
            )),
        })
        .await
        .unwrap();
    assert_eq!(page.total, 4);
    assert_eq!(page.items.len(), 4);
    for (status_code, client_status_code, upstream_status_code, total) in [
        (Some(429), None, None, 1),
        (None, Some(429), None, 1),
        (None, None, Some(429), 0),
        (None, Some(429), Some(429), 0),
    ] {
        let page = repository
            .list_ops_errors(OpsErrorQuery {
                range,
                current_page: 1,
                page_size,
                filter: OpsErrorFilter {
                    request_id: Some("req_key_concurrency_queue_timeout".to_owned()),
                    client_api_key_ref: Some(request.client_api_key_ref.as_str().to_owned()),
                    status_code,
                    details: admin_observability::RequestSearchFilter {
                        client_status_code,
                        upstream_status_code,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(page.total, total);
    }
    let extra: bool = sqlx::query_scalar(
        "select exists(select from model_requests where outcome <> 'failed')
         or exists(select from client_key_charge_events) or exists(select from ops_events)",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert!(!extra);
    super::drain_analytics(&database.pool).await;
    let insights = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(insights.overview.requests.failure_count, 4);
    assert_eq!(insights.overview.requests.total_tokens, 0);
    assert!(!insights.concurrency.is_empty());
    assert!(
        insights
            .concurrency
            .iter()
            .all(|point| point.peak_concurrency == 0)
    );

    // 账号排队超时已通过 Key 准入，重启后仍须计入 RPM。
    store.create_model_request(request.clone()).await.unwrap();
    let mut failure = early_failure(&request);
    failure.client_status_code = Some(429);
    failure.diagnostic_trace_json = None;
    failure.error = Some(GatewayError::new(
        GatewayErrorKind::ConcurrencyQueueTimeout,
        "account timeout",
    ));
    ExecutionStore::finalize_model_request(&store, failure)
        .await
        .unwrap();
    let recovery = PgClientAdmissionRecoveryRepository::new(database.pool.clone())
        .load_client_admission_recovery(range.start)
        .await
        .unwrap();
    assert_eq!(recovery.len(), 1);
    assert_eq!(recovery[0].recent_requests.len(), 1);
    assert_eq!(
        recovery[0].recent_requests[0].model_request_id,
        request.id.as_str()
    );
    assert!(recovery[0].running_requests.is_empty());
    database.close().await;
}

#[tokio::test]
async fn zero_attempt_failure_does_not_enter_successful_usage_or_cost_aggregates() {
    let Some(database) = TestDatabase::create("zero_attempt_metrics").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let request = accepted_request("req_zero_attempt_metrics");
    seed_running_request(&database.pool, "req_zero_attempt_success_control")
        .await
        .expect("success control");
    let mut success = successful_core_finalization("req_zero_attempt_success_control");
    success.downstream_committed_at = Some(success.completed_at);
    success.usage = Usage {
        input_tokens: Some(100),
        output_tokens: Some(20),
        total_tokens: Some(120),
        ..Usage::new()
    };
    success.timings.latency_ms = Some(200);
    success.cost = gateway_core::metering::CalculatedCost::from_usd_ticks(12_500_000_000)
        .expect("calculated cost")
        .into_estimate();
    ExecutionStore::finalize_model_request(&store, success)
        .await
        .expect("finalize success control");
    let repository = observability_repository(&database.pool);
    super::drain_analytics(&database.pool).await;
    let before = repository
        .usage_summary(zero_attempt_range(&request), UsageRecordFilter::default())
        .await
        .expect("baseline usage");
    assert_eq!(before.requests.total_tokens, 120);
    assert!(!before.attempts.costs.is_empty());
    store
        .create_model_request(request.clone())
        .await
        .expect("create zero attempt");
    ExecutionStore::finalize_model_request(&store, early_failure(&request))
        .await
        .expect("finalize failure");
    super::drain_analytics(&database.pool).await;
    let after = repository
        .usage_summary(zero_attempt_range(&request), UsageRecordFilter::default())
        .await
        .expect("usage after failure");
    assert_eq!(
        after.requests.request_count,
        before.requests.request_count + 1
    );
    assert_eq!(
        after.requests.failure_count,
        before.requests.failure_count + 1
    );
    assert_eq!(after.requests.success_count, before.requests.success_count);
    assert_eq!(after.requests.total_tokens, before.requests.total_tokens);
    assert_eq!(after.requests.latency_sum, before.requests.latency_sum);
    assert_eq!(after.requests.latency_count, before.requests.latency_count);
    assert_eq!(after.attempts, before.attempts);
    let mut successes = repository
        .usage_summary(
            zero_attempt_range(&request),
            UsageRecordFilter {
                outcome: Some("succeeded".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("successful aggregation unchanged");
    // 投影推进会更新新鲜度；成功请求的全部业务指标保持不变。
    successes.analytics = before.analytics.clone();
    assert_eq!(successes, before);
    let filter = UsageRecordFilter {
        request_id: Some(request.id.as_str().to_owned()),
        ..Default::default()
    };
    let failed = repository
        .usage_summary(zero_attempt_range(&request), filter.clone())
        .await
        .expect("failed request metrics");
    assert_eq!(failed.requests.request_count, 1);
    assert_eq!(failed.requests.failure_count, 1);
    assert_eq!(failed.requests.total_tokens, 0);
    assert_eq!(failed.requests.latency_count, 0);
    assert_eq!(failed.attempts, AttemptMetrics::default());
    let page = repository
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range: zero_attempt_range(&request),
            filter: filter.clone(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("successful usage list excludes failure");
    assert_eq!(page.total, 0);
    assert!(page.items.is_empty());
    let billing: Vec<_> = repository
        .usage_calculated_billing_facts(zero_attempt_range(&request), filter)
        .try_collect()
        .await
        .expect("billing facts");
    assert!(billing.is_empty());
    let charges: i64 = sqlx::query_scalar("select count(*) from client_key_charge_events")
        .fetch_one(&database.pool)
        .await
        .expect("observations do not settle budgets");
    assert_eq!(charges, 0);
    database.close().await;
}

#[tokio::test]
async fn successful_replay_recovers_only_the_incomplete_request_that_required_it() {
    let Some(database) = TestDatabase::create("execution_incomplete_replay").await else {
        return;
    };
    let store = PgExecutionStore::new(database.pool.clone());
    let affinity_hash = "a".repeat(64);
    let replay_at = Utc::now() - Duration::seconds(1);
    for (id, seconds_before_replay, reason) in [
        ("req_rotated", 11, Some("account_rotated")),
        ("req_overloaded", 4, None),
    ] {
        let completed_at = replay_at - Duration::seconds(seconds_before_replay);
        let started_at = completed_at - Duration::seconds(1);
        seed_recovery_request(&database.pool, id, &affinity_hash, started_at).await;
        sqlx::query("update model_requests set continuation_requested=true where id=$1")
            .bind(id)
            .execute(&database.pool)
            .await
            .unwrap();
        let mut failed = successful_core_finalization(id);
        failed.outcome = ExecutionOutcome::Incomplete;
        failed.downstream_committed_at = Some(started_at.into());
        failed.completed_at = completed_at.into();
        failed.error = Some(GatewayError::new(
            GatewayErrorKind::UpstreamUnavailable,
            "capacity unavailable",
        ));
        failed.provider_error_code = Some("server_is_overloaded".to_owned());
        failed.failure_observation.continuation_unavailable_reason = reason.map(str::to_owned);
        ExecutionStore::finalize_model_request(&store, failed)
            .await
            .unwrap();
    }
    seed_recovery_request(&database.pool, "req_replay", &affinity_hash, replay_at).await;
    ExecutionStore::finalize_model_request(&store, successful_core_finalization("req_replay"))
        .await
        .unwrap();

    let requests: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "select id, outcome, provider_error_code, recovery_request_id
           from model_requests where continuation_requested order by id",
    )
    .fetch_all(&database.pool)
    .await
    .unwrap();
    assert_eq!(requests.len(), 2);
    for (id, outcome, upstream_code, recovered_by) in requests {
        assert_eq!(outcome, "incomplete");
        assert_eq!(upstream_code, "server_is_overloaded");
        assert_eq!(
            recovered_by.as_deref(),
            (id == "req_rotated").then_some("req_replay")
        );
    }
    database.close().await;
}
