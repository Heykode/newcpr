use futures::TryStreamExt;
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime},
};

use chrono::{TimeDelta, Utc};
use futures::future::BoxFuture;
use gateway_admin::{
    model::{PageSize, observability as admin_observability},
    ports::store::{AccountStore as _, ObservabilityStore as AdminObservabilityStore},
};
use gateway_core::{
    account::{CredentialRevision, ProviderAccountId},
    provider_ports::{
        ProviderCooldown, ProviderCooldownPort, ProviderCooldownScope, ProviderScopedCooldown,
        ProviderStoreError,
    },
};
use gateway_store::postgres::{
    DiagnosticDimension, ObservabilityPageSize, ObservabilityRange, ObservabilityRepository,
    OpsErrorFilter, OpsErrorQuery, PgAdminObservabilityStore, PgObservabilityRepository,
    ProviderAccountUsageQuery, UsageRecordFilter, UsageRecordQuery,
};
use sqlx::PgPool;
mod backup_export;
mod concurrency;
mod dashboard_comparison;
mod final_error;
mod key_usage;
mod metric;
mod plan_snapshots;
mod quality_isolation;
mod search;
mod timing;
mod usage_history;

use super::{
    TestDatabase, admin_account_store, admin_observability_store, drain_analytics,
    observability_query_budget, observability_repository,
};

#[test]
fn observability_range_rejects_empty_window() {
    let now = Utc::now();
    assert!(ObservabilityRange::new(now, now).is_err());
}

#[test]
fn observability_range_accepts_full_configured_retention_window() {
    let now = Utc::now();
    let range = ObservabilityRange::new(now - TimeDelta::days(730), now)
        .expect("store range must not truncate configured retention");

    assert_eq!(range.start, now - TimeDelta::days(730));
    assert_eq!(range.end, now);
}

#[test]
fn usage_outcome_filter_should_accept_bounded_unknown_values() {
    assert!(
        UsageRecordFilter {
            outcome: Some("provider_future_state".to_owned()),
            ..UsageRecordFilter::default()
        }
        .validate()
        .is_ok()
    );
    assert!(
        UsageRecordFilter {
            outcome: Some("a".repeat(257)),
            ..UsageRecordFilter::default()
        }
        .validate()
        .is_err()
    );
}

#[tokio::test]
async fn usage_detail_preserves_upstream_error_fields_without_exporting_other_body_fields() {
    let Some(database) = TestDatabase::create("usage_upstream_error").await else {
        return;
    };
    seed_observability_facts(&database.pool, Utc::now())
        .await
        .unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let error = serde_json::json!({
        "code": "turn_rate_limit_exceeded", "type": "rate_limit_error",
        "message": "Codex is at capacity, please try again later", "param": "model",
        "unrelated": "private-diagnostic-value"
    });
    for body in [
        serde_json::json!({"type":"error", "error":error, "headers":{"Retry-After":"206", "Authorization":"private-header-value"}}),
        serde_json::json!({"type":"response.failed", "response":{"error":error}}),
    ] {
        let details =
            serde_json::json!({"upstream":body.to_string(), "redacted":false}).to_string();
        sqlx::query("update model_requests set raw_upstream_error=$1, retry_after_ms=206000 where id='req_observe_failed'")
            .bind(details).execute(&database.pool).await.unwrap();
        let detail = repository
            .usage_record_detail("req_observe_failed")
            .await
            .unwrap();
        assert_eq!(detail.request.retry_after_ms, Some(206_000));
        let upstream = detail.request.upstream_error.unwrap();
        assert_eq!(
            upstream,
            admin_observability::UsageUpstreamError {
                code: Some("turn_rate_limit_exceeded".to_owned()),
                error_type: Some("rate_limit_error".to_owned()),
                message: Some("Codex is at capacity, please try again later".to_owned()),
                param: Some("model".to_owned()),
                close_reason: None,
                last_event_type: None,
            }
        );
        assert_eq!(format!("{upstream:?}"), "UsageUpstreamError(<restricted>)");
    }
    database.close().await;
}

#[tokio::test]
async fn usage_error_facts_preserve_recovery_and_validate_saved_close_frames() {
    let Some(database) = TestDatabase::create("usage_error_facts").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let saved =
        |frame: serde_json::Value| serde_json::json!({"upstream": frame.to_string()}).to_string();
    for (details, close_code) in [
        (
            Some(saved(
                serde_json::json!({"type":"websocket.close","code":1012,"reason":"opaque reason"}),
            )),
            Some(1012),
        ),
        (
            Some(saved(serde_json::json!({"type":"error","code":1012}))),
            None,
        ),
        (
            Some(saved(
                serde_json::json!({"type":"websocket.close","code":70000}),
            )),
            None,
        ),
        (
            Some(saved(
                serde_json::json!({"type":"websocket.close","code":null}),
            )),
            None,
        ),
        (Some("legacy plain-text error".to_owned()), None),
        (None, None),
    ] {
        sqlx::query(
            "update model_requests
             set error_kind = 'continuation_recovery_required', raw_upstream_error = $1,
                 recovery_request_id = 'req_observe_success', recovered_at = $2,
                 continuation_requested = true, continuation_affinity_hash = repeat('a', 64), recovery_attempt_count = 1,
                 continuation_previous_response_id_hash = repeat('b', 64),
                 recovery_retry_delay_ms = 4000, recovery_total_latency_ms = 8000,
                 upstream_connection_id = 'conn-preview', upstream_connection_age_ms = 3300000, upstream_connection_idle_ms = 0,
                 continuation_unavailable_reason = 'reused_connection_lost', upstream_connection_exit_reason = 'max_age_expired'
             where id = 'req_observe_failed'",
        ).bind(details).bind(now).execute(&database.pool).await.unwrap();
        let page = repository
            .list_usage_records(UsageRecordQuery {
                record_status: admin_observability::UsageRecordStatus::All,
                range,
                filter: UsageRecordFilter::default(),
                current_page: 1,
                page_size: ObservabilityPageSize::new(10).unwrap(),
            })
            .await
            .expect("list with saved error facts");
        let record = page
            .items
            .iter()
            .find(|record| record.id == "req_observe_failed")
            .unwrap();
        assert_eq!(record.websocket_close_code, close_code);
        assert_eq!(
            record.error_kind.as_deref(),
            Some("continuation_recovery_required")
        );
        assert_eq!(
            record.continuation_unavailable_reason.as_deref(),
            Some("reused_connection_lost")
        );
        assert_eq!(
            record.upstream_connection_exit_reason.as_deref(),
            Some("max_age_expired")
        );
        assert!(record.recovered);
        assert_eq!(record.outcome, "failed");
        let detail = repository
            .usage_record_detail(&record.id)
            .await
            .expect("detail with saved error facts");
        assert_eq!(detail.request.websocket_close_code, close_code);
        let close_reason = detail
            .request
            .upstream_error
            .as_ref()
            .and_then(|error| error.close_reason.as_deref());
        assert_eq!(record.upstream_error_message.as_deref(), close_reason);
        assert!(detail.request.recovered);
        assert_eq!(
            detail.request.continuation_unavailable_reason,
            record.continuation_unavailable_reason
        );
        assert_eq!(
            detail.request.upstream_connection_exit_reason,
            record.upstream_connection_exit_reason
        );
    }
    database.close().await;
}

#[test]
fn postgres_observability_adapter_implements_query_port() {
    fn assert_port<T: ObservabilityRepository>() {}
    assert_port::<PgObservabilityRepository>();
}

#[test]
fn postgres_admin_observability_adapter_implements_terminal_port() {
    fn assert_port<T: AdminObservabilityStore>() {}
    assert_port::<PgAdminObservabilityStore>();
}

#[tokio::test]
async fn observability_preserves_and_filters_opaque_response_ids() {
    let Some(database) = TestDatabase::create("observability_opaque_response_id").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let response_id = format!("resp_{}\0opaque", "x".repeat(4_096));
    sqlx::query(
        "update model_requests
         set client_response_id = $1, upstream_response_id = $1
         where id = 'req_observe_success'",
    )
    .bind(response_id.as_bytes().to_vec())
    .execute(&database.pool)
    .await
    .expect("persist opaque response IDs");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);

    let records = repository
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter {
                response_id: Some(response_id.clone()),
                ..UsageRecordFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("filter opaque response ID");
    assert_eq!(records.total, 1);
    assert_eq!(records.items[0].id, "req_observe_success");
    let detail = repository
        .usage_record_detail("req_observe_success")
        .await
        .expect("usage detail with opaque response IDs");
    assert_eq!(
        detail.request.client_response_id.as_deref(),
        Some(response_id.as_str())
    );
    assert_eq!(
        detail.request.upstream_response_id.as_deref(),
        Some(response_id.as_str())
    );

    database.close().await;
}

#[tokio::test]
async fn zero_attempt_errors_remain_filterable_without_inventing_upstream_or_usage_facts() {
    let Some(database) = TestDatabase::create("observability_zero_attempt").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    sqlx::query("delete from ops_events where model_request_id = 'req_observe_failed'")
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query(
        "update model_requests set attempt_count = 0, upstream_send_state = 'not_sent',
         provider_account_id = null, provider_account_ref = null,
         provider_account_name_snapshot = null, provider_account_email_snapshot = null,
         provider_account_authentication_kind_snapshot = null,
         provider_account_plan_type_snapshot = null,
         upstream_model_id = null, upstream_transport = null, upstream_status_code = null,
         upstream_request_id = null, client_status_code = 503, error_kind = 'no_eligible_account',
         error_message = 'No eligible account', input_tokens = null, cached_tokens = null,
         image_generation_requested = false, image_generation_succeeded = null
         where id = 'req_observe_failed'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    let filter = OpsErrorFilter {
        request_id: Some("req_observe_failed".to_owned()),
        model: Some("public-model".to_owned()),
        transport: Some("http_sse".to_owned()),
        status_code: Some(503),
        ..OpsErrorFilter::default()
    };
    let errors = repository
        .list_ops_errors(OpsErrorQuery {
            range,
            filter,
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(errors.total, 1);
    assert_eq!(errors.items.len(), 1);
    let error = &errors.items[0];
    assert_eq!(error.attempt_index, None);
    assert_eq!(error.upstream_status_code, None);
    assert_eq!(error.upstream_request_id, None);
    assert_eq!(error.provider_account_ref, None);
    let detail = repository
        .usage_record_detail("req_observe_failed")
        .await
        .unwrap();
    assert_eq!(detail.request.attempt_count, 0);
    assert!(detail.attempts.is_empty());
    let usage = repository
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter {
                request_id: Some("req_observe_failed".to_owned()),
                ..UsageRecordFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(
        usage.total, 0,
        "execution failures are not completed billable usage"
    );
    assert!(usage.items.is_empty());
    database.close().await;
}

#[tokio::test]
async fn ops_errors_preserve_historical_plan_and_account_labels() {
    let Some(database) = TestDatabase::create("ops_current_plan").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    for plan in [Some("pro"), Some("plus"), None] {
        if plan == Some("plus") {
            sqlx::query("update provider_accounts set plan_type = 'plus', name = 'Renamed' where id = 'acct_observe'")
                .execute(&database.pool).await.unwrap();
        } else if plan.is_none() {
            sqlx::query("delete from provider_accounts where id = 'acct_observe'")
                .execute(&database.pool)
                .await
                .unwrap();
        }
        let errors = repository
            .list_ops_errors(OpsErrorQuery {
                range,
                filter: OpsErrorFilter::default(),
                current_page: 1,
                page_size: ObservabilityPageSize::new(10).unwrap(),
            })
            .await
            .unwrap();
        assert!(!errors.items.is_empty());
        for error in errors.items {
            assert_eq!(error.provider_account_plan_type.as_deref(), Some("pro"));
            assert_eq!(error.provider_account_name.as_deref(), Some("primary"));
            assert_eq!(
                error.provider_account_email.as_deref(),
                Some("account@example.invalid")
            );
        }
    }
    database.close().await;
}

#[tokio::test]
async fn usage_page_and_totals_count_the_first_quarter_only_once_for_precise_ranges() {
    use admin_observability::UsageRecordStatus::{All, Error, Success};

    let Some(database) = TestDatabase::create("precise_usage_range").await else {
        return;
    };
    let now = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    seed_observability_facts(&database.pool, now).await.unwrap();
    super::drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let range = ObservabilityRange::new(
        now - TimeDelta::minutes(30) + TimeDelta::nanoseconds(123),
        now,
    )
    .unwrap();
    // All keeps uncommitted business requests visible without making them billable.
    for (record_status, expected) in [
        (
            All,
            &[
                "req_observe_failed",
                "req_observe_uncommitted",
                "req_observe_success",
            ][..],
        ),
        (Success, &["req_observe_success"][..]),
        (Error(None), &["req_observe_failed"][..]),
    ] {
        let query = |current_page, size| UsageRecordQuery {
            record_status,
            range,
            filter: UsageRecordFilter::default(),
            current_page,
            page_size: ObservabilityPageSize::new(size).unwrap(),
        };
        let direct = repository.list_usage_records(query(1, 10)).await.unwrap();
        assert_eq!(direct.total, expected.len() as u64, "{record_status:?}");
        assert_eq!(
            direct
                .items
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{record_status:?}"
        );
        for index in 0..=expected.len() {
            let current_page = u32::try_from(index + 1).unwrap();
            let page = repository
                .list_usage_records(query(current_page, 1))
                .await
                .unwrap();
            assert_eq!(
                page.total, direct.total,
                "{record_status:?} page {current_page}"
            );
            assert_eq!(
                page.items.as_slice(),
                &direct.items[index..(index + 1).min(expected.len())],
                "{record_status:?} page {current_page}"
            );
        }
    }
    let observation = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(observation.overview.requests.request_count, 3);
    assert_eq!(observation.overview.requests.total_tokens, 120);
    database.close().await;
}

#[tokio::test]
async fn usage_summary_keeps_sparse_history_and_dirty_quarters_disjoint() {
    let Some(database) = TestDatabase::create("usage_sparse_history").await else {
        return;
    };
    let start = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    for minute in [0, 15, 60, 75, 90, 180, 240, 255] {
        super::analytics::seed(
            &database.pool,
            &format!("sparse_{minute}"),
            start + TimeDelta::minutes(minute),
            &[],
        )
        .await;
    }
    super::drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let edges = ObservabilityRange::new(
        start + TimeDelta::minutes(15),
        start + TimeDelta::minutes(255),
    )
    .unwrap();
    let summary = repository
        .usage_summary(edges, Default::default())
        .await
        .unwrap();
    assert_eq!(summary.requests.request_count, 6);
    sqlx::query("update request_analytics_facts set total_tokens=500 where id='sparse_75'")
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query("insert into request_analytics_pending_buckets(bucket_start,oldest_pending_at) values($1,now()),($2,now())")
        .bind(start + TimeDelta::minutes(75))
        .bind(start + TimeDelta::minutes(195))
        .execute(&database.pool)
        .await
        .unwrap();
    let history = ObservabilityRange::new(
        start - TimeDelta::days(1_000_000),
        start + TimeDelta::days(1_000_000),
    )
    .unwrap();
    let summary = repository
        .usage_summary(history, Default::default())
        .await
        .unwrap();
    assert_eq!(summary.requests.request_count, 8);
    assert_eq!(summary.requests.total_tokens, 7 * 120 + 500);
    database.close().await;
}

#[tokio::test]
async fn recent_account_usage_limits_tied_successes_by_name_then_id() {
    use gateway_store::postgres::{PgProviderAccountRepository, ProviderAccountRepository};

    let Some(database) = TestDatabase::create("recent_account_usage").await else {
        return;
    };
    let start = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let range = ObservabilityRange::new(start, start + TimeDelta::hours(1)).unwrap();
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    for (id, name, request) in [
        ("acct_idle", "idle", None),
        ("acct_before", "before", Some((-1, "succeeded"))),
        ("acct_end", "end", Some((60, "succeeded"))),
        ("acct_failed", "failed", Some((59, "failed"))),
        ("acct_a", "beta", Some((0, "succeeded"))),
        ("acct_c", "alpha", Some((0, "succeeded"))),
        ("acct_b", "alpha", Some((0, "succeeded"))),
        ("acct_latest", "zulu", Some((30, "succeeded"))),
    ] {
        let mut account = super::provider_accounts::account(id, id);
        account.name = name.to_owned();
        accounts.insert_provider_account(account).await.unwrap();
        let Some((minute, outcome)) = request else {
            continue;
        };
        super::analytics::seed(&database.pool, id, start + TimeDelta::minutes(minute), &[]).await;
        sqlx::query(
            "update model_requests set provider_kind='openai',provider_account_ref=$1,outcome=$2 where id=$1",
        )
        .bind(id)
        .bind(outcome)
        .execute(&database.pool)
        .await
        .unwrap();
    }
    super::drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let ranked = ["acct_latest", "acct_b", "acct_c", "acct_a"];
    // 在同名账号之间截断，另用足够大的上限检查无有效请求的账号不会补位
    for (limit, expected) in [(2, &ranked[..2]), (8, &ranked[..])] {
        let recent = repository
            .provider_account_usage(ProviderAccountUsageQuery::recent(range, limit).unwrap())
            .await
            .unwrap();
        assert_eq!(
            recent
                .iter()
                .map(|account| account.account_id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
    database.close().await;
}

#[tokio::test]
async fn account_usage_merges_imported_and_native_tokens_for_precise_ranges() {
    let Some(database) = TestDatabase::create("precise_usage_contribution").await else {
        return;
    };
    let now = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    seed_observability_facts(&database.pool, now).await.unwrap();
    super::drain_analytics(&database.pool).await;
    sqlx::query(
        "insert into request_analytics_1h
         (bucket_start,collection,dimensions,outcome,schema_version,histogram_version,counts,costs,distributions)
         values ($1, 'usage_contribution', array['openai','upstream-model','acct_observe','','','','import'],
                 '',0,0,'{\"total_tokens\":80}','{}','{}')",
    )
    .bind(now - TimeDelta::hours(1))
    .execute(&database.pool)
    .await
    .unwrap();
    let repository = observability_repository(&database.pool);
    for nanos in [0, 123] {
        let start = now - TimeDelta::minutes(70) + TimeDelta::nanoseconds(nanos);
        let range = ObservabilityRange::new(start, now).unwrap();
        let accounts = repository
            .provider_account_usage(
                ProviderAccountUsageQuery::for_accounts(range, vec!["acct_observe".to_owned()])
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(accounts[0].total_tokens, Some(200), "start {start}");
        assert_eq!(accounts[0].models[0].total_tokens, Some(200));
    }
    database.close().await;
}

#[tokio::test]
async fn account_window_falls_back_to_components_per_import() {
    use gateway_admin::{model::accounts::AccountUsageWindowQuery, ports::store::AccountStore};
    let Some(database) = TestDatabase::create("usage_import_tokens").await else {
        return;
    };
    let start = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    sqlx::query(
        r#"insert into request_analytics_1h
         (bucket_start,collection,dimensions,outcome,schema_version,histogram_version,counts,costs,distributions)
         values ($1, 'usage_contribution', array['openai','model','account','','','','total'],
                 '',0,0,'{"total_tokens":80,"input_tokens":10}','{}','{}'),
                ($1, 'usage_contribution', array['openai','model','account','','','','parts'],
                 '',0,0,'{"input_tokens":15,"output_tokens":5}','{}','{}')"#,
    )
    .bind(start)
    .execute(&database.pool)
    .await
    .unwrap();
    let windows = super::admin_account_store(&database.pool)
        .load_account_usage_by_windows(&[AccountUsageWindowQuery {
            models: None,
            account_id: "account".into(),
            key: "window".into(),
            range: admin_observability::TimeRange::new(start, start + TimeDelta::hours(1)).unwrap(),
        }])
        .await
        .unwrap();
    assert_eq!(windows[0].usage.total_tokens, Some(100));
    assert_eq!(windows[0].usage.models[0].total_tokens, Some(100));
    database.close().await;
}

#[tokio::test]
async fn usage_page_should_always_return_total() {
    let Some(database) = TestDatabase::create("usage_page_with_total").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    let page = observability_repository(&database.pool)
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("usage page with total");

    assert_eq!(page.total, 1);
    assert_eq!(page.current_page, 1);
    assert_eq!(page.page_size, 10);
    database.close().await;
}

#[tokio::test]
async fn usage_list_should_resolve_current_custom_names_by_account_id() {
    let Some(database) = TestDatabase::create("usage_account_custom_names").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, email, custom_name, upstream_user_id,
           upstream_account_id, plan_type, authentication_kind,
           provider_credentials_json, credential_revision, credential_observed_at,
           has_refresh_token, created_at, updated_at
         ) select 'acct_team', provider_kind, name, email, '团队工作区', upstream_user_id,
                  'team-workspace', 'team', authentication_kind,
                  provider_credentials_json, credential_revision, credential_observed_at,
                  has_refresh_token, created_at, updated_at
           from provider_accounts where id = 'acct_observe'",
    )
    .execute(&database.pool)
    .await
    .expect("seed same-email team account");
    sqlx::query(
        "update model_requests
         set provider_account_id = 'acct_team', provider_account_ref = 'acct_team',
             provider_account_plan_type_snapshot = 'team',
             downstream_committed_at = completed_at
         where id = 'req_observe_uncommitted'",
    )
    .execute(&database.pool)
    .await
    .expect("assign completed request to team account");
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
            .expect("admin observability range");
    drain_analytics(&database.pool).await;
    let store = admin_observability_store(&database.pool);

    for custom_name in [None, Some("个人主号"), Some("个人备用号"), None] {
        sqlx::query("update provider_accounts set custom_name = $1 where id = 'acct_observe'")
            .bind(custom_name)
            .execute(&database.pool)
            .await
            .expect("update current account custom name");
        let page = store
            .list_usage_records(admin_observability::UsageQuery {
                record_status: Default::default(),
                range,
                filter: admin_observability::UsageFilter::default(),
                current_page: 1,
                page_size: PageSize::new(10).expect("page size"),
            })
            .await
            .expect("usage list with current custom names");
        assert_eq!(page.total, 2);
        assert_eq!(page.items.len(), 2);
        let personal = page
            .items
            .iter()
            .find(|record| record.id == "req_observe_success")
            .expect("personal request");
        let team = page
            .items
            .iter()
            .find(|record| record.id == "req_observe_uncommitted")
            .expect("team request");
        assert_eq!(
            personal.provider_account_ref.as_deref(),
            Some("acct_observe")
        );
        assert_eq!(personal.provider_account_email, team.provider_account_email);
        assert_eq!(personal.provider_account_plan_type.as_deref(), Some("pro"));
        assert_eq!(team.provider_account_plan_type.as_deref(), Some("team"));
        assert_eq!(
            personal.provider_account_custom_name.as_deref(),
            custom_name
        );
        assert_eq!(
            team.provider_account_custom_name.as_deref(),
            Some("团队工作区")
        );
    }

    let dashboard = store
        .dashboard_summary(range, now)
        .await
        .expect("dashboard with current account custom names");
    assert_eq!(
        dashboard
            .recent_requests
            .iter()
            .find(|record| record.provider_account_ref.as_deref() == Some("acct_team"))
            .expect("team dashboard request")
            .provider_account_custom_name
            .as_deref(),
        Some("团队工作区")
    );

    sqlx::query("delete from provider_accounts where id = 'acct_team'")
        .execute(&database.pool)
        .await
        .expect("delete team account");
    let page = store
        .list_usage_records(admin_observability::UsageQuery {
            record_status: Default::default(),
            range,
            filter: admin_observability::UsageFilter {
                provider_account_ref: Some("acct_team".to_owned()),
                ..admin_observability::UsageFilter::default()
            },
            current_page: 1,
            page_size: PageSize::new(10).expect("page size"),
        })
        .await
        .expect("deleted account history");
    assert_eq!(page.total, 1);
    assert_eq!(
        page.items[0].provider_account_ref.as_deref(),
        Some("acct_team")
    );
    assert_eq!(
        page.items[0].provider_account_email.as_deref(),
        Some("account@example.invalid")
    );
    assert_eq!(page.items[0].provider_account_custom_name, None);
    assert_eq!(
        page.items[0].provider_account_plan_type.as_deref(),
        Some("team")
    );
    database.close().await;
}

#[tokio::test]
async fn diagnostics_preserve_full_total_across_limits_pages_and_currency_groups() {
    let Some(database) = TestDatabase::create("diagnostic_totals").await else {
        return;
    };
    let now = Utc::now();
    sqlx::query(
        "insert into model_requests (
            id, client_api_key_ref, config_revision, protocol, operation, endpoint,
            client_transport, requested_model_id, upstream_model_id,
            provider_kind, provider_account_ref, upstream_transport,
            attempt_count, upstream_send_state, outcome, client_status_code,
            cost_source, cost_currency, cost_amount, total_tokens,
            started_at, deadline_at, completed_at, downstream_committed_at,
            routing_scope, routing_group_refs, routing_group_names_snapshot
         ) select 'req_diag_' || g || '_' || currency, 'key_diag', 1, 'openai', 'responses', '/v1/responses',
                  'http_sse', 'model_' || g, 'model_' || g,
                  'openai', 'acct_diag', 'http_sse',
                  case when g = 1 and currency = 'USD' then 6 else 1 end,
                  'sent', 'succeeded', 200, 'calculated', currency, 1, 10,
                  $1, $1 + interval '1 minute', $1, $1, 'all', '{}'::text[], '[]'::jsonb
           from generate_series(1, 101) g cross join (values ('USD'), ('EUR')) c(currency)",
    )
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("seed 101 dimensions with two currencies");
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let top = repository
        .usage_diagnostics(
            range,
            UsageRecordFilter::default(),
            DiagnosticDimension::Model,
            None,
        )
        .await
        .unwrap();
    assert_eq!(top.total_request_count, 202);
    assert_eq!(top.items.len(), 100);
    assert!(
        top.items
            .iter()
            .all(|item| item.request_count == 2 && item.costs.len() == 2)
    );
    assert!(
        top.items
            .iter()
            .all(|item| item.account_plan_type.is_none())
    );
    let retried = top.items.iter().find(|item| item.key == "model_1").unwrap();
    assert_eq!((retried.retry_count, retried.retried_request_count), (5, 1));
    for (current_page, expected_len, has_more) in [(1, 100, true), (2, 1, false)] {
        let page = repository
            .usage_diagnostics(
                range,
                UsageRecordFilter::default(),
                DiagnosticDimension::KeyModel,
                Some(gateway_store::postgres::DiagnosticPageQuery {
                    current_page,
                    page_size: 100,
                }),
            )
            .await
            .unwrap();
        assert_eq!(page.total_request_count, 202);
        assert_eq!(page.items.len(), expected_len);
        assert_eq!(page.has_more, has_more);
    }
    let filtered = repository
        .usage_diagnostics(
            range,
            UsageRecordFilter {
                model: Some("model_1".to_owned()),
                ..Default::default()
            },
            DiagnosticDimension::Model,
            None,
        )
        .await
        .unwrap();
    assert_eq!(filtered.total_request_count, 2);
    assert_eq!(filtered.items.len(), 1);
    database.close().await;
}

#[tokio::test]
async fn usage_search_should_match_literal_substring() {
    let Some(database) = TestDatabase::create("usage_literal_prefix_search").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    let page = observability_repository(&database.pool)
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter {
                search: Some("observe_success".to_owned()),
                ..UsageRecordFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("usage substring search");

    assert_eq!(page.total, 1);
    database.close().await;
}

#[tokio::test]
async fn usage_search_should_match_account_email_and_name_substrings() {
    let Some(database) = TestDatabase::create("usage_account_prefix").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    for search in [
        "account@example.invalid",
        "account@",
        "primary",
        "pri",
        "count@example.invalid",
        "rimary",
    ] {
        assert_usage_search_ids(&database.pool, range, search, &["req_observe_success"]).await;
    }
    for search in ["missing@example.invalid"] {
        assert_usage_search_ids(&database.pool, range, search, &[]).await;
    }

    sqlx::query("update model_requests set provider_account_email_snapshot = null")
        .execute(&database.pool)
        .await
        .expect("clear account email snapshots");
    assert_usage_search_ids(&database.pool, range, "primary", &["req_observe_success"]).await;
    assert_usage_search_ids(&database.pool, range, "account@", &["req_observe_success"]).await;

    sqlx::query("update model_requests set provider_account_name_snapshot = null")
        .execute(&database.pool)
        .await
        .expect("clear account name snapshots");
    assert_usage_search_ids(
        &database.pool,
        range,
        "acct_observe",
        &["req_observe_success"],
    )
    .await;
    database.close().await;
}

#[tokio::test]
async fn usage_search_should_preserve_account_snapshots_after_account_changes() {
    let Some(database) = TestDatabase::create("usage_account_history").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    // 历史快照始终可查；账号尚在时也支持当前邮箱/名称，不改写列表快照。
    for (index, mutation) in [
        "update provider_accounts set name = 'renamed', email = 'renamed@example.invalid'
         where id = 'acct_observe'",
        "delete from provider_accounts where id = 'acct_observe'",
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(mutation)
            .execute(&database.pool)
            .await
            .expect("change current account");
        for search in ["account@example.invalid", "primary"] {
            assert_usage_search_ids(&database.pool, range, search, &["req_observe_success"]).await;
        }
        for search in ["renamed@example.invalid", "renamed"] {
            let expected: &[&str] = if index == 0 {
                &["req_observe_success"]
            } else {
                &[]
            };
            assert_usage_search_ids(&database.pool, range, search, expected).await;
        }
    }
    database.close().await;
}

#[tokio::test]
async fn usage_search_should_treat_account_snapshot_wildcards_as_literals() {
    let Some(database) = TestDatabase::create("usage_account_literals").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    sqlx::query(
        "update model_requests
         set provider_account_email_snapshot = $1, provider_account_name_snapshot = $2",
    )
    .bind("account_team%tag@example.invalid")
    .bind(r"primary\ops_100%")
    .execute(&database.pool)
    .await
    .expect("set account snapshots with literal wildcard characters");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    for search in [
        "account_team%tag@example.invalid",
        "account_",
        "account_team%",
        r"primary\",
        r"primary\ops_",
        r"primary\ops_100%",
    ] {
        assert_usage_search_ids(&database.pool, range, search, &["req_observe_success"]).await;
    }
    for search in ["account%", "account_team_", "primary_", r"primary\ops%"] {
        assert_usage_search_ids(&database.pool, range, search, &[]).await;
    }
    database.close().await;
}

async fn assert_usage_search_ids(
    pool: &PgPool,
    range: ObservabilityRange,
    search: &str,
    expected_ids: &[&str],
) {
    let page = observability_repository(pool)
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter {
                search: Some(search.to_owned()),
                ..UsageRecordFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("search usage by account snapshot");

    assert_eq!(
        page.total,
        u64::try_from(expected_ids.len()).expect("expected total"),
        "search: {search}"
    );
    assert_eq!(
        page.items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        expected_ids,
        "search: {search}"
    );
}

#[tokio::test]
async fn usage_search_should_match_client_api_key_prefix() {
    let Some(database) = TestDatabase::create("usage_client_api_key_search").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let plaintext_key = format!("sk_{}", "K".repeat(43));
    sqlx::query(
        "insert into client_api_keys (id, name, key, enabled, created_at, updated_at)
         values ('key_observe', 'usage search', $1, true, $2, $2)",
    )
    .bind(&plaintext_key)
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("seed searchable client API key");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    for search in [plaintext_key.as_str(), &plaintext_key[..10]] {
        let page = observability_repository(&database.pool)
            .list_usage_records(UsageRecordQuery {
                record_status: Default::default(),
                range,
                filter: UsageRecordFilter {
                    search: Some(search.to_owned()),
                    ..UsageRecordFilter::default()
                },
                current_page: 1,
                page_size: ObservabilityPageSize::new(10).expect("page size"),
            })
            .await
            .expect("search usage by client API key");

        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, "req_observe_success");
        assert_eq!(
            page.items[0].client_api_key_name.as_deref(),
            Some("usage search")
        );
    }
    for name in [Some("renamed key"), None] {
        if let Some(name) = name {
            sqlx::query("update client_api_keys set name = $1 where id = 'key_observe'")
                .bind(name)
                .execute(&database.pool)
                .await
                .unwrap();
        } else {
            sqlx::query("delete from client_api_keys where id = 'key_observe'")
                .execute(&database.pool)
                .await
                .unwrap();
        }
        let detail = observability_repository(&database.pool)
            .usage_record_detail("req_observe_success")
            .await
            .unwrap();
        assert_eq!(detail.request.client_api_key_name.as_deref(), name);
        assert_eq!(detail.request.client_api_key_ref, "key_observe");
        let ops = observability_repository(&database.pool)
            .list_ops_errors(OpsErrorQuery {
                range,
                filter: OpsErrorFilter::default(),
                current_page: 1,
                page_size: ObservabilityPageSize::new(100).unwrap(),
            })
            .await
            .unwrap();
        for item in ops
            .items
            .iter()
            .filter(|item| item.client_api_key_ref.as_deref() == Some("key_observe"))
        {
            assert_eq!(item.client_api_key_name.as_deref(), name);
        }
    }
    database.close().await;
}

#[tokio::test]
async fn ops_search_should_treat_sql_wildcards_as_literals() {
    let Some(database) = TestDatabase::create("ops_literal_wildcard_search").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");

    let page = observability_repository(&database.pool)
        .list_ops_errors(OpsErrorQuery {
            range,
            filter: OpsErrorFilter {
                search: Some("req%".to_owned()),
                ..OpsErrorFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("ops literal wildcard search");

    assert_eq!(page.total, 0);
    database.close().await;
}

#[tokio::test]
async fn ops_should_include_incomplete_upstream_errors() {
    let Some(database) = TestDatabase::create("ops_incomplete_error").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    let raw_error = r#"{"type":"error","status":400,"error":{"type":"invalid_request_error","message":"Invalid `previous_response_id`."}}"#;
    sqlx::query(
        "update model_requests
            set outcome = 'incomplete', error_kind = 'invalid_request',
                client_transport = 'websocket', upstream_transport = 'websocket',
                downstream_committed_at = completed_at,
                client_status_code = null, upstream_status_code = 400,
                provider_error_code = null, raw_upstream_error = $1
          where id = 'req_observe_failed'",
    )
    .bind(raw_error)
    .execute(&database.pool)
    .await
    .unwrap();
    let page = admin_observability_store(&database.pool)
        .list_ops_errors(admin_observability::OpsErrorQuery {
            range: admin_observability::TimeRange::new(
                now - TimeDelta::hours(1),
                now + TimeDelta::hours(1),
            )
            .unwrap(),
            filter: admin_observability::OpsErrorFilter {
                request_id: Some("req_observe_failed".to_owned()),
                status_code: Some(400),
                ..admin_observability::OpsErrorFilter::default()
            },
            current_page: 1,
            page_size: PageSize::new(10).unwrap(),
        })
        .await
        .expect("incomplete request must be available in admin error troubleshooting");
    database.close().await;

    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    let error = &page.items[0];
    assert_eq!(error.source, "model_request");
    assert_eq!(error.failure_kind, "invalid_request");
    assert_eq!(error.upstream_status_code, Some(400));
    assert_eq!(error.client_status_code, None);
    assert_eq!(error.raw_upstream_error.as_deref(), Some(raw_error));
}

#[tokio::test]
async fn ops_should_select_errors_independently_of_request_outcome() {
    let Some(database) = TestDatabase::create("ops_error_outcomes").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let mut results = Vec::new();
    for (outcome, error_kind, expected_count) in [
        ("incomplete", Some("upstream_unavailable"), 1),
        ("succeeded", Some("upstream_unavailable"), 1),
        ("failed", Some("upstream_unavailable"), 1),
        ("failed", None, 0),
        ("incomplete", None, 0),
        ("cancelled", Some("cancelled"), 0),
        ("incomplete", Some("cancelled"), 0),
        ("failed", Some("cancelled"), 0),
        ("succeeded", None, 0),
    ] {
        sqlx::query(
            "update model_requests set outcome = $1, error_kind = $2
              where id = 'req_observe_success'",
        )
        .bind(outcome)
        .bind(error_kind)
        .execute(&database.pool)
        .await
        .unwrap();
        let page = repository
            .list_ops_errors(OpsErrorQuery {
                range,
                filter: OpsErrorFilter {
                    request_id: Some("req_observe_success".to_owned()),
                    ..OpsErrorFilter::default()
                },
                current_page: 1,
                page_size: ObservabilityPageSize::new(10).unwrap(),
            })
            .await
            .unwrap();
        results.push((outcome, error_kind, expected_count, page));
    }
    database.close().await;

    for (outcome, error_kind, expected_count, page) in results {
        assert_eq!(
            page.total, expected_count,
            "total for outcome={outcome}, error_kind={error_kind:?}"
        );
        assert_eq!(
            page.items.len() as u64,
            expected_count,
            "items for outcome={outcome}, error_kind={error_kind:?}"
        );
        if let Some(error) = page.items.first() {
            assert_eq!(Some(error.failure_kind.as_str()), error_kind);
        }
    }
}

#[tokio::test]
async fn recovered_continuation_failure_should_be_visible_in_ops_but_hidden_from_business_metrics()
{
    let Some(database) = TestDatabase::create("observability_recovered_continuation").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    sqlx::query(
        "update model_requests
            set error_kind = 'continuation_recovery_required',
                continuation_affinity_hash = $2,
                continuation_previous_response_id_hash = $3,
                continuation_requested = true,
                continuation_unavailable_reason = 'reused_connection_lost',
                recovery_request_id = 'req_observe_success', recovered_at = $1,
                recovery_attempt_count = 1, recovery_retry_delay_ms = 4000,
                recovery_total_latency_ms = 8000
          where id = 'req_observe_failed'",
    )
    .bind(now)
    .bind("a".repeat(64))
    .bind("b".repeat(64))
    .execute(&database.pool)
    .await
    .expect("mark continuation failure recovered");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);

    drain_analytics(&database.pool).await;
    let overview = repository
        .usage_summary(range, UsageRecordFilter::default())
        .await
        .expect("usage summary without recovered intermediates");
    assert_eq!(overview.requests.request_count, 2);
    assert_eq!(overview.requests.failure_count, 0);
    assert_eq!(overview.attempts.attempt_count, 2);
    assert_eq!(overview.attempts.failure_count, 0);
    let providers = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            Default::default(),
        )
        .await
        .unwrap()
        .overview
        .providers;
    assert_eq!(providers[0].request_count, 2);
    assert_eq!(providers[0].failure_count, 0);

    drain_analytics(&database.pool).await;
    let diagnostics = repository
        .usage_diagnostics(
            range,
            UsageRecordFilter::default(),
            DiagnosticDimension::Account,
            None,
        )
        .await
        .expect("diagnostics without recovered intermediates")
        .items;
    assert_eq!(diagnostics[0].request_count, 2);
    assert_eq!(diagnostics[0].failure_count, 0);

    let errors = repository
        .list_ops_errors(OpsErrorQuery {
            range,
            filter: OpsErrorFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("ops errors retain recovered failures");
    assert_eq!(errors.total, 2);
    assert!(errors.items.iter().all(|error| {
        error.recovery_request_id.as_deref() == Some("req_observe_success")
            && error.recovered_at.is_some()
            && error.recovery_attempt_count == 1
    }));

    let retained: (String, Option<String>) = sqlx::query_as(
        "select outcome, recovery_request_id
           from model_requests where id = 'req_observe_failed'",
    )
    .fetch_one(&database.pool)
    .await
    .expect("load retained recovery audit row");
    assert_eq!(
        retained,
        ("failed".to_owned(), Some("req_observe_success".to_owned()))
    );
    database.close().await;
}

#[tokio::test]
async fn account_health_non_completion_counts_match_diagnostics_and_scope() {
    let Some(database) = TestDatabase::create("health_non_completion").await else {
        return;
    };
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-12T12:00:00Z")
        .expect("fixed observation time")
        .with_timezone(&Utc);
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range =
        ObservabilityRange::new(now - TimeDelta::minutes(30), now).expect("health timeline range");
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, upstream_user_id, authentication_kind,
           provider_credentials_json, credential_revision, has_refresh_token,
           enabled, credential_state, credential_observed_at, created_at, updated_at
         ) values (
           'acct_health_other', 'openai', 'other health account', 'user-health-other',
           'oauth', '{}'::jsonb, 1, false, true, 'ready', $1, $1, $1
         )",
    )
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("seed separate account");
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id, provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, attempt_count, upstream_send_state,
           outcome, cost_source, started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         )
         select facts.id, mr.client_api_key_ref, mr.config_revision, mr.protocol,
                mr.operation, mr.endpoint, mr.client_transport, mr.requested_model_id,
                mr.provider_kind, mr.provider_account_id, mr.provider_account_ref,
                mr.upstream_model_id, mr.upstream_transport, 1, 'sent', facts.outcome, 'unavailable',
                facts.started_at, facts.started_at + interval '1 minute',
                facts.started_at + interval '1 second',
                mr.routing_scope, mr.routing_group_refs, mr.routing_group_names_snapshot
           from model_requests mr
           cross join (values
             ('req_health_cancelled', 'cancelled', $1::timestamptz),
             ('req_health_incomplete', 'incomplete', $1::timestamptz + interval '5 minutes')
           ) as facts(id, outcome, started_at)
          where mr.id = 'req_observe_failed'",
    )
    .bind(range.start)
    .execute(&database.pool)
    .await
    .expect("seed cancelled and incomplete requests");

    let account_store = admin_account_store(&database.pool);
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let included_start = range.start + TimeDelta::minutes(5);
    for (case, started_at, account_id, recovered, expected_non_completion) in [
        ("included", included_start, "acct_observe", false, 2),
        ("recovered", included_start, "acct_observe", true, 1),
        (
            "before range",
            range.start - TimeDelta::microseconds(1),
            "acct_observe",
            false,
            1,
        ),
        ("exclusive end", range.end, "acct_observe", false, 1),
        (
            "other account",
            included_start,
            "acct_health_other",
            false,
            1,
        ),
    ] {
        let updated = sqlx::query(
            "update model_requests
                set started_at = $1, deadline_at = $1 + interval '1 minute',
                    completed_at = $1 + interval '1 second',
                    provider_account_id = $2, provider_account_ref = $2,
                    recovered_at = case when $3 then $4::timestamptz end,
                    recovery_request_id = case when $3 then 'req_observe_success' end,
                    recovery_attempt_count = case when $3 then 1 else 0 end,
                    recovery_retry_delay_ms = case when $3 then 0 end,
                    recovery_total_latency_ms = case when $3 then 1000 end
              where id = 'req_health_incomplete'",
        )
        .bind(started_at)
        .bind(account_id)
        .bind(recovered)
        .bind(now)
        .execute(&database.pool)
        .await
        .expect("set health filtering case");
        assert_eq!(updated.rows_affected(), 1, "{case}");

        let health = account_store
            .load_account_health_timeline(
                admin_observability::TimeRange::new(range.start, range.end)
                    .expect("admin health range"),
                &["acct_observe".to_owned()],
            )
            .await
            .expect("load health timeline through AccountStore");
        assert_eq!(health.len(), 1, "{case}");
        assert_eq!(health[0].account_id, "acct_observe", "{case}");
        let buckets = &health[0].request_buckets;
        assert_eq!(buckets.len(), 6, "{case}");
        let included = u64::from(expected_non_completion == 2);
        let expected = [
            (1, 0, 0, 1),
            (included, 0, 0, included),
            (1, 1, 0, 0),
            (1, 1, 0, 0),
            (1, 0, 1, 0),
            (0, 0, 0, 0),
        ];
        for (index, (bucket, counts)) in buckets.iter().zip(expected).enumerate() {
            assert_eq!(
                bucket.bucket_start,
                range.start + TimeDelta::minutes(i64::try_from(index).unwrap() * 5),
                "{case}: bucket {index}"
            );
            assert_eq!(
                (
                    bucket.request_count,
                    bucket.success_count,
                    bucket.error_count,
                    bucket.non_completion_count,
                ),
                counts,
                "{case}: bucket {index}"
            );
        }

        drain_analytics(&database.pool).await;
        let diagnostics = repository
            .usage_diagnostics(
                range,
                UsageRecordFilter {
                    provider_account_ref: Some("acct_observe".to_owned()),
                    ..UsageRecordFilter::default()
                },
                DiagnosticDimension::Account,
                None,
            )
            .await
            .expect("load account diagnostics")
            .items;
        assert_eq!(diagnostics.len(), 1, "{case}");
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.key, "acct_observe", "{case}");
        assert_eq!(diagnostic.request_count, 4 + included, "{case}");
        assert_eq!(diagnostic.success_count, 2, "{case}");
        assert_eq!(diagnostic.failure_count, 1, "{case}");
        assert_eq!(
            diagnostic.cancelled_count + diagnostic.incomplete_count,
            expected_non_completion,
            "{case}"
        );
        assert_eq!(
            buckets
                .iter()
                .map(|bucket| bucket.non_completion_count)
                .sum::<u64>(),
            diagnostic.cancelled_count + diagnostic.incomplete_count,
            "{case}"
        );
    }
    database.close().await;
}

#[tokio::test]
async fn dashboard_account_metrics_should_partition_account_statuses() {
    let Some(database) = TestDatabase::create("dashboard_account_metrics").await else {
        return;
    };
    let now = Utc::now();
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, upstream_user_id, authentication_kind,
           provider_credentials_json, credential_revision, has_refresh_token,
           access_token_expires_at, enabled, credential_state,
           quota_access_state, quota_evidence, quota_access_observed_at,
           credential_observed_at, created_at, updated_at
         ) values
           ('acct_available', 'openai', 'available', 'user-available', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_expired', 'openai', 'expired', 'user-expired', 'oauth',
            '{}'::jsonb, 1, false, $1 - interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_rate_cooldown', 'openai', 'rate-cooldown', 'user-rate-cooldown', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_usage_limit', 'xai', 'usage-limit', 'user-usage-limit', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'exhausted', 'usage_limit_reached', $1,
            $1, $1, $1),
           ('acct_banned', 'xai', 'banned', 'user-banned', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'banned', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_disabled', 'xai', 'disabled', 'user-disabled', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', false, 'ready', 'allowed', null, $1,
            $1, $1, $1)",
    )
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("seed account metric states");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("dashboard range");

    let metrics = repository
        .dashboard_summary(range, now)
        .await
        .expect("dashboard summary")
        .provider_accounts;

    assert_eq!(
        (
            metrics.total,
            metrics.normal,
            metrics.quota_exhausted,
            metrics.rate_limited,
            metrics.disabled,
            metrics.error,
        ),
        (6, 2, 1, 0, 1, 2),
    );
    assert_eq!(
        metrics.total,
        metrics.normal
            + metrics.quota_exhausted
            + metrics.rate_limited
            + metrics.disabled
            + metrics.error
    );
    database.close().await;
}

#[tokio::test]
async fn dashboard_account_metrics_with_cooldowns_should_only_reclassify_eligible_accounts() {
    let Some(database) = TestDatabase::create("dashboard_account_metrics_cooldowns").await else {
        return;
    };
    let now = Utc::now();
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, upstream_user_id, authentication_kind,
           provider_credentials_json, credential_revision, has_refresh_token,
           access_token_expires_at, enabled, credential_state,
           quota_access_state, quota_evidence, quota_access_observed_at,
           credential_observed_at, created_at, updated_at
         ) values
           ('acct_metrics_active', 'openai', 'active', 'user-active', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_metrics_active_cooling', 'openai', 'active-cooling', 'user-active-cooling', 'oauth',
            '{}'::jsonb, 2, false, $1 + interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_metrics_ready_quota', 'openai', 'ready-quota', 'user-ready-quota', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'exhausted', 'provider_denied', $1,
            $1, $1, $1),
           ('acct_metrics_cooling', 'openai', 'cooling', 'user-cooling', 'oauth',
            '{}'::jsonb, 3, false, $1 + interval '1 day', true, 'ready', 'exhausted', 'provider_denied', $1,
            $1, $1, $1),
           ('acct_metrics_stale_cooldown', 'openai', 'stale-cooldown', 'user-stale-cooldown', 'oauth',
            '{}'::jsonb, 4, false, $1 + interval '1 day', true, 'ready', 'allowed', null, $1,
            $1, $1, $1),
           ('acct_metrics_persistent_quota', 'openai', 'persistent-quota', 'user-persistent-quota', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'exhausted', 'provider_denied', $1,
            $1, $1, $1),
           ('acct_metrics_expired', 'openai', 'expired', 'user-expired', 'oauth',
            '{}'::jsonb, 5, false, $1 - interval '1 second', true, 'ready', 'exhausted', 'provider_denied', $1,
            $1, $1, $1),
           ('acct_metrics_unknown', 'openai', 'unknown', 'user-unknown', 'oauth',
            '{}'::jsonb, 6, false, $1 + interval '1 day', true, 'unknown', 'unknown', null, null,
            $1, $1, $1),
           ('acct_metrics_disabled', 'openai', 'disabled', 'user-disabled', 'oauth',
            '{}'::jsonb, 1, false, $1 + interval '1 day', false, 'ready', 'allowed', null, $1,
            $1, $1, $1)",
    )
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("seed cooldown account metric states");
    let cooldowns = StaticCooldowns::new([
        test_cooldown("acct_metrics_active_cooling", 2),
        test_cooldown("acct_metrics_cooling", 3),
        test_cooldown("acct_metrics_expired", 5),
        test_cooldown("acct_metrics_unknown", 6),
        test_cooldown("acct_metrics_stale_cooldown", 3),
    ]);
    drain_analytics(&database.pool).await;
    let repository = PgObservabilityRepository::new(
        database.pool.clone(),
        Some(Arc::new(cooldowns)),
        observability_query_budget(),
    );
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("dashboard range");

    let metrics = repository
        .dashboard_summary(range, now)
        .await
        .expect("dashboard summary")
        .provider_accounts;

    assert_eq!(
        (
            metrics.total,
            metrics.normal,
            metrics.rate_limited,
            metrics.quota_exhausted,
            metrics.disabled,
            metrics.error,
        ),
        (9, 1, 2, 3, 1, 2),
    );
    assert_eq!(
        metrics.total,
        metrics.normal
            + metrics.rate_limited
            + metrics.quota_exhausted
            + metrics.disabled
            + metrics.error
    );
    let mut protected = StaticCooldowns::new([]);
    for (id, revision) in [
        ("acct_metrics_ready_quota", 1),
        ("acct_metrics_disabled", 1),
        ("acct_metrics_expired", 5),
        ("acct_metrics_active", 99),
    ] {
        let account_id = ProviderAccountId::new(id).unwrap();
        protected.protections.insert(
            account_id.clone(),
            gateway_core::provider_ports::AccountProtectionState {
                account_id,
                credential_revision: CredentialRevision::new(revision).unwrap(),
                until: now.into(),
                generation: "synthetic".into(),
                requires_probe: true,
                duration_seconds: 300,
                probe_model: None,
                rules: vec![],
            },
        );
    }
    let protected = PgObservabilityRepository::new(
        database.pool.clone(),
        Some(Arc::new(protected)),
        observability_query_budget(),
    );
    let metrics = protected
        .dashboard_summary(range, now)
        .await
        .unwrap()
        .provider_accounts;
    assert_eq!(
        (
            metrics.normal,
            metrics.rate_limited,
            metrics.quota_exhausted,
            metrics.disabled,
            metrics.error
        ),
        (3, 1, 2, 1, 2)
    );
    database.close().await;
}

struct StaticCooldowns {
    models: Vec<ProviderScopedCooldown>,
    protections: BTreeMap<ProviderAccountId, gateway_core::provider_ports::AccountProtectionState>,
    cooldowns: BTreeMap<ProviderAccountId, ProviderCooldown>,
    reads: std::sync::atomic::AtomicUsize,
    active: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

impl StaticCooldowns {
    fn new(cooldowns: impl IntoIterator<Item = ProviderCooldown>) -> Self {
        Self {
            models: Vec::new(),
            protections: BTreeMap::new(),
            reads: Default::default(),
            active: Default::default(),
            peak: Default::default(),
            cooldowns: cooldowns
                .into_iter()
                .map(|cooldown| (cooldown.account_id().clone(), cooldown))
                .collect(),
        }
    }
}

impl ProviderCooldownPort for StaticCooldowns {
    fn list_model_cooldowns<'a>(
        &'a self,
        id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Vec<ProviderScopedCooldown>, ProviderStoreError>> {
        Box::pin(async move {
            Ok(self
                .models
                .iter()
                .filter(|model| model.account_id() == id)
                .cloned()
                .collect())
        })
    }

    fn read_protection<'a>(
        &'a self,
        account: &'a ProviderAccountId,
        revision: CredentialRevision,
    ) -> BoxFuture<
        'a,
        Result<Option<gateway_core::provider_ports::AccountProtectionState>, ProviderStoreError>,
    > {
        Box::pin(async move {
            Ok(self
                .protections
                .get(account)
                .filter(|state| state.credential_revision == revision)
                .cloned())
        })
    }
    fn put_if_later(
        &self,
        _cooldown: ProviderCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn read<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCooldown>, ProviderStoreError>> {
        Box::pin(async move {
            use std::sync::atomic::Ordering::SeqCst;
            self.reads.fetch_add(1, SeqCst);
            let active = self.active.fetch_add(1, SeqCst) + 1;
            self.peak.fetch_max(active, SeqCst);
            tokio::task::yield_now().await;
            self.active.fetch_sub(1, SeqCst);
            Ok(self.cooldowns.get(account_id).cloned())
        })
    }

    fn clear<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn put_scoped_if_later(
        &self,
        _cooldown: ProviderScopedCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn read_scoped<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _scope: &'a ProviderCooldownScope,
    ) -> BoxFuture<'a, Result<Option<ProviderScopedCooldown>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn clear_scoped<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _scope: &'a ProviderCooldownScope,
        _through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn clear_all<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }
}

#[tokio::test]
async fn dashboard_reuses_one_bounded_account_snapshot_for_counts_and_slots() {
    use std::sync::atomic::Ordering::SeqCst;
    let Some(database) = TestDatabase::create("dashboard_shared_state").await else {
        return;
    };
    let now = Utc::now();
    sqlx::query("insert into provider_accounts (id, provider_kind, name, upstream_user_id, authentication_kind, provider_credentials_json, credential_revision, has_refresh_token, access_token_expires_at, enabled, credential_state, quota_access_state, quota_access_observed_at, credential_observed_at, created_at, updated_at)
        select 'acct_batch_' || n, 'openai', 'batch_' || n, 'user_' || n, 'oauth', '{}'::jsonb, 1, false, $1 + interval '1 day', true, 'ready', 'allowed', $1, $1, $1, $1 from generate_series(1, 257) n")
        .bind(now).execute(&database.pool).await.unwrap();
    sqlx::query("update provider_accounts set provider_quota_json='{}', quota_observed_at=$1,
        quota_group_limited_until=case when id='acct_batch_4' then $1 + interval '1 hour' else $1 end
        where id in ('acct_batch_4','acct_batch_5')")
        .bind(now).execute(&database.pool).await.unwrap();
    let mut cooldowns = StaticCooldowns::new([]);
    for (id, revision, minutes) in [(1, 1, 10), (2, 2, 10), (3, 1, -10)] {
        let until = (now + TimeDelta::minutes(minutes)).into();
        cooldowns.models.push(
            ProviderScopedCooldown::new(
                ProviderAccountId::new(format!("acct_batch_{id}")).unwrap(),
                CredentialRevision::new(revision).unwrap(),
                ProviderCooldownScope::upstream_model(
                    gateway_core::routing::UpstreamModelId::new("model-a").unwrap(),
                ),
                until,
            )
            .with_rate_limited_until(Some(until)),
        );
    }
    let cooldowns = Arc::new(cooldowns);
    drain_analytics(&database.pool).await;
    let store = PgAdminObservabilityStore::new(
        database.pool.clone(),
        None,
        Some(cooldowns.clone()),
        observability_query_budget(),
    );
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
            .unwrap();
    let (observation, slots) = store
        .dashboard_with_runtime_slots(range, now)
        .await
        .unwrap();
    assert_eq!(observation.provider_accounts.normal, 255);
    assert_eq!(observation.provider_accounts.rate_limited, 2);
    assert_eq!(observation.provider_accounts.available, 257);
    assert_eq!(slots.unwrap().inherited_accounts, 257);
    assert_eq!(
        cooldowns.reads.load(SeqCst),
        257,
        "capacity must not read all accounts again"
    );
    assert!((2..=128).contains(&cooldowns.peak.load(SeqCst)));
    // 单个模型受限不扣整个账号的独立槽位；通用额度暂停仍然扣减。
    for (paused, available, overridden) in [(false, 257, 3), (true, 256, 0)] {
        sqlx::query("update provider_accounts set concurrency_limit=3, quota_paused=$1 where id='acct_batch_1'")
            .bind(paused)
            .execute(&database.pool)
            .await
            .unwrap();
        let (summary, slots) = store
            .dashboard_with_runtime_slots(range, now)
            .await
            .unwrap();
        let slots = slots.unwrap();
        assert_eq!(summary.provider_accounts.rate_limited, 2);
        assert_eq!(summary.provider_accounts.available, available);
        assert_eq!(slots.inherited_accounts, 256);
        assert_eq!(slots.overridden_slots, overridden);
    }
    database.close().await;
}

fn test_cooldown(account_id: &str, revision: u64) -> ProviderCooldown {
    ProviderCooldown::new(
        ProviderAccountId::new(account_id).expect("test account ID"),
        CredentialRevision::new(revision).expect("test revision"),
        SystemTime::now() + Duration::from_secs(60),
    )
}

#[tokio::test]
async fn calculated_usage_billing_facts_keep_only_completed_calculated_costs() {
    let Some(database) = TestDatabase::create("calculated_usage_billing_facts").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    seed_calculated_billing_facts(&database.pool, now)
        .await
        .expect("seed calculated billing facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);

    let facts = repository
        .usage_calculated_billing_facts(range, UsageRecordFilter::default())
        .try_collect::<Vec<_>>()
        .await
        .expect("calculated usage billing facts");
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].provider_kind, "openai");
    assert_eq!(facts[0].upstream_model_id, "gpt-5.5");
    assert_eq!(facts[0].input_tokens, Some(800));
    assert_eq!(facts[0].output_tokens, Some(200));
    assert_eq!(facts[0].service_tier.as_deref(), Some("priority"));
    assert_eq!(facts[0].total.amount.as_str(), "1.25");

    drain_analytics(&database.pool).await;
    let store = admin_observability_store(&database.pool);
    let facts = store
        .usage_calculated_billing_facts(
            admin_observability::TimeRange::new(range.start, range.end)
                .expect("admin observability range"),
            admin_observability::UsageFilter::default(),
        )
        .try_collect::<Vec<_>>()
        .await
        .expect("admin calculated usage billing facts");
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].service_tier.as_deref(), Some("priority"));
    assert_eq!(facts[0].total.amount.as_str(), "1.25");

    database.close().await;
}

#[tokio::test]
async fn admin_observability_adapter_preserves_utc_queries_metrics_costs_and_details() {
    let Some(database) = TestDatabase::create("admin_observability").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
            .expect("admin observability range");
    drain_analytics(&database.pool).await;
    let store = admin_observability_store(&database.pool);

    let dashboard = store
        .dashboard_summary(range, now)
        .await
        .expect("admin dashboard summary");
    assert_eq!(dashboard.range, range);
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        3
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.first_token_latency_sum_ms)
            .sum::<u64>(),
        120
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.latency_sum_ms)
            .sum::<u64>(),
        900
    );
    assert_eq!(dashboard.provider_accounts.total, 1);
    assert_eq!(dashboard.account_usage[0].request_count, 1);
    assert_eq!(dashboard.account_usage[0].request_buckets.len(), 2);
    assert_eq!(
        dashboard.account_usage[0]
            .request_buckets
            .iter()
            .map(|bucket| bucket.request_count)
            .sum::<u64>(),
        3,
    );
    assert_eq!(dashboard.recent_requests.len(), 1);
    assert_eq!(
        dashboard.recent_requests[0].service_tier.as_deref(),
        Some("priority")
    );
    assert_eq!(dashboard.recent_requests[0].id, "req_observe_success");
    assert_eq!(
        dashboard.recent_requests[0]
            .cost_amount
            .as_ref()
            .expect("dashboard request cost")
            .as_str(),
        "1.25",
    );

    let (requests, dashboard_trend) = store
        .dashboard_trend(range)
        .await
        .expect("admin dashboard trend");
    assert_eq!(requests, dashboard.requests);
    assert_eq!(
        dashboard_trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        3,
    );
    assert_eq!(
        dashboard_trend
            .iter()
            .map(|point| point.metrics.failure_count)
            .sum::<u64>(),
        1,
    );
    assert!(
        dashboard
            .trend
            .iter()
            .chain(&dashboard_trend)
            .all(|point| point.costs.is_empty()),
        "Dashboard 趋势不应触发未展示的成本聚合",
    );

    let trend = store
        .usage_trend(
            range,
            admin_observability::UsageFilter {
                outcome: Some(admin_observability::RequestOutcome::Succeeded),
                ..admin_observability::UsageFilter::default()
            },
        )
        .await
        .expect("admin usage trend");
    assert_eq!(
        trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        2,
    );
    assert_eq!(
        trend
            .iter()
            .flat_map(|point| &point.costs)
            .next()
            .expect("trend cost")
            .amount
            .as_str(),
        "1.25",
    );

    let first_page = store
        .list_usage_records(admin_observability::UsageQuery {
            record_status: Default::default(),
            range,
            filter: admin_observability::UsageFilter::default(),
            current_page: 1,
            page_size: PageSize::new(1).expect("page size"),
        })
        .await
        .expect("first usage page");
    assert_eq!(first_page.total, 1);
    assert_eq!(first_page.items.len(), 1);
    assert_eq!(first_page.current_page, 1);
    assert_eq!(first_page.page_size, 1);
    assert_eq!(
        first_page.items[0].service_tier.as_deref(),
        Some("priority")
    );

    let deep_page = store
        .list_usage_records(admin_observability::UsageQuery {
            record_status: Default::default(),
            range,
            filter: admin_observability::UsageFilter::default(),
            current_page: 129,
            page_size: PageSize::new(1).expect("page size"),
        })
        .await
        .expect("direct deep usage page");
    assert_eq!(deep_page.current_page, 129);
    assert_eq!(deep_page.page_size, 1);
    assert_eq!(deep_page.total, 1);
    assert!(deep_page.items.is_empty());

    let filtered = store
        .list_usage_records(admin_observability::UsageQuery {
            record_status: Default::default(),
            range,
            filter: admin_observability::UsageFilter {
                client_api_key_ref: Some("key_observe".to_owned()),
                request_id: Some("req_observe_success".to_owned()),
                provider_account_ref: Some("acct_observe".to_owned()),
                operation: Some("responses".to_owned()),
                provider_kind: Some("openai".to_owned()),
                model: Some("upstream-model".to_owned()),
                outcome: Some(admin_observability::RequestOutcome::Succeeded),
                status_code: Some(200),
                transport: Some("http_sse".to_owned()),
                attempt_index: Some(1),
                response_id: Some("resp_observe_success".to_owned()),
                upstream_request_id: Some("upstream_req_success".to_owned()),
                search: Some("req_observe_success".to_owned()),
                details: Default::default(),
            },
            current_page: 1,
            page_size: PageSize::new(10).expect("page size"),
        })
        .await
        .expect("fully filtered usage page");
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.items[0].id, "req_observe_success");
    assert_eq!(filtered.items[0].service_tier.as_deref(), Some("priority"));

    let other_outcome = store
        .list_usage_records(admin_observability::UsageQuery {
            record_status: Default::default(),
            range,
            filter: admin_observability::UsageFilter {
                outcome: Some(
                    admin_observability::RequestOutcome::new("provider_future_state")
                        .expect("bounded other outcome"),
                ),
                ..admin_observability::UsageFilter::default()
            },
            current_page: 1,
            page_size: PageSize::new(10).expect("page size"),
        })
        .await
        .expect("other outcome filter should reach PostgreSQL");
    assert_eq!(other_outcome.total, 0);
    assert!(other_outcome.items.is_empty());

    let detail = store
        .usage_record_detail("req_observe_success")
        .await
        .expect("admin usage detail");
    assert_eq!(
        detail.request.outcome,
        admin_observability::RequestOutcome::Succeeded
    );
    assert_eq!(detail.request.service_tier.as_deref(), Some("priority"));
    assert_eq!(detail.request.routing_scope, "groups");
    assert_eq!(detail.request.routing_group_refs, ["grp_history"]);
    assert_eq!(
        detail.request.routing_group_names_snapshot,
        ["Historical group"]
    );
    assert_eq!(
        detail.request.upstream_request_id.as_deref(),
        Some("upstream_req_success")
    );
    assert_eq!(detail.attempts.len(), 1);
    assert_eq!(
        detail.attempts[0].outcome,
        admin_observability::RequestOutcome::Succeeded
    );
    assert!(
        store
            .usage_record_detail("req_observe_failed")
            .await
            .is_ok()
    );
    assert!(
        store
            .usage_record_detail("req_observe_uncommitted")
            .await
            .is_ok()
    );

    let overview = store
        .usage_summary(range, admin_observability::UsageFilter::default())
        .await
        .expect("admin usage overview");
    assert_eq!(overview.range, range);
    let insights = store
        .usage_insights_observation(range, Default::default())
        .await
        .unwrap();
    assert_eq!(insights.overview.providers[0].provider_kind, "openai");
    assert_eq!(overview.attempts.costs[0].amount.as_str(), "1.25");

    let diagnostics = store
        .usage_diagnostics(
            range,
            admin_observability::UsageFilter::default(),
            admin_observability::DiagnosticDimension::Account,
            None,
        )
        .await
        .expect("admin diagnostics")
        .items;
    assert_eq!(diagnostics[0].key, "acct_observe");
    assert_eq!(diagnostics[0].name, "primary");
    assert_eq!(
        diagnostics[0].account_email.as_deref(),
        Some("account@example.invalid")
    );
    assert_eq!(diagnostics[0].cost_coverage.provider_reported_count, 1);
    assert_eq!(diagnostics[0].costs[0].amount.as_str(), "1.25");

    let errors = store
        .list_ops_errors(admin_observability::OpsErrorQuery {
            range,
            filter: admin_observability::OpsErrorFilter {
                request_id: Some("req_observe_failed".to_owned()),
                provider_kind: Some("openai".to_owned()),
                provider_account_ref: Some("acct_observe".to_owned()),
                operation: Some("responses".to_owned()),
                model: Some("upstream-model".to_owned()),
                status_code: Some(429),
                search: Some("req_observe_failed".to_owned()),
                ..admin_observability::OpsErrorFilter::default()
            },
            current_page: 1,
            page_size: PageSize::new(10).expect("page size"),
        })
        .await
        .expect("admin ops errors");
    assert_eq!(errors.total, 2);
    assert!(errors.items.iter().all(|item| item.occurred_at <= now));

    let deep_errors = store
        .list_ops_errors(admin_observability::OpsErrorQuery {
            range,
            filter: admin_observability::OpsErrorFilter::default(),
            current_page: 129,
            page_size: PageSize::new(1).expect("page size"),
        })
        .await
        .expect("direct deep ops page");
    assert_eq!(deep_errors.current_page, 129);
    assert_eq!(deep_errors.page_size, 1);
    assert_eq!(deep_errors.total, 2);
    assert!(deep_errors.items.is_empty());

    for filter in [
        admin_observability::OpsErrorFilter {
            client_api_key_ref: Some("missing-key".to_owned()),
            ..admin_observability::OpsErrorFilter::default()
        },
        admin_observability::OpsErrorFilter {
            operation: Some("missing-operation".to_owned()),
            ..admin_observability::OpsErrorFilter::default()
        },
        admin_observability::OpsErrorFilter {
            transport: Some("missing-transport".to_owned()),
            ..admin_observability::OpsErrorFilter::default()
        },
        admin_observability::OpsErrorFilter {
            attempt_index: Some(99),
            ..admin_observability::OpsErrorFilter::default()
        },
        admin_observability::OpsErrorFilter {
            response_id: Some("missing-response".to_owned()),
            ..admin_observability::OpsErrorFilter::default()
        },
        admin_observability::OpsErrorFilter {
            upstream_request_id: Some("missing-upstream-request".to_owned()),
            ..admin_observability::OpsErrorFilter::default()
        },
    ] {
        let page = store
            .list_ops_errors(admin_observability::OpsErrorQuery {
                range,
                filter,
                current_page: 1,
                page_size: PageSize::new(10).expect("page size"),
            })
            .await
            .expect("fully forwarded ops filter");
        assert_eq!(page.total, 0);
    }

    database.close().await;
}

#[tokio::test]
async fn average_output_tps_uses_upstream_duration_and_does_not_require_first_token() {
    let Some(database) = TestDatabase::create("average_output_tps").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);
    let range =
        ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1)).unwrap();
    for first in [Some(0_i64), Some(1000), Some(1999), Some(2000), None] {
        sqlx::query("update model_requests set output_tokens = 100, latency_ms = 2000, first_token_ms = $1, provider_observation_json = '{\"upstreamTimingMetrics\":{\"upstreamResponseMs\":400}}'::jsonb where outcome = 'succeeded'")
            .bind(first).execute(&database.pool).await.unwrap();
        drain_analytics(&database.pool).await;
        let summary = admin_observability_store(&database.pool)
            .usage_insights_observation(
                admin_observability::TimeRange::new(range.start, range.end).unwrap(),
                Default::default(),
            )
            .await
            .unwrap();
        assert_histogram_percentile(
            summary.overview.requests.output_throughput_p50.unwrap() as f64,
            250.0,
        );
        drain_analytics(&database.pool).await;
        let dashboard = repository.dashboard_summary(range, now).await.unwrap();
        assert!(dashboard.trend.iter().any(|point| {
            point
                .metrics
                .output_throughput_p50
                .is_some_and(|value| (value as f64 - 250.0).abs() <= 7.5)
        }));
        assert!(dashboard.trend.iter().all(|point| {
            point
                .metrics
                .output_throughput_p50
                .is_none_or(|value| (value as f64 - 250.0).abs() <= 7.5)
        }));
    }
    let invalid_latency =
        sqlx::query("update model_requests set first_token_ms = 3000 where outcome = 'succeeded'")
            .execute(&database.pool)
            .await
            .expect_err("first token latency cannot exceed total latency");
    assert_eq!(
        invalid_latency
            .as_database_error()
            .and_then(|error| error.constraint()),
        Some("model_requests_latency_ck")
    );
    sqlx::query("update model_requests set latency_ms = 0 where outcome = 'succeeded'")
        .execute(&database.pool)
        .await
        .unwrap();
    drain_analytics(&database.pool).await;
    let summary = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            Default::default(),
        )
        .await
        .unwrap();
    assert_histogram_percentile(
        summary.overview.requests.output_throughput_p50.unwrap() as f64,
        250.0,
    );
    database.close().await;
}

#[tokio::test]
async fn dashboard_summary_totals_include_history_outside_selected_range() {
    let Some(database) = TestDatabase::create("observability_dashboard_totals").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    sqlx::query(
        "update model_requests
         set started_at = $1 - interval '2 hours'
         where id = 'req_observe_success'",
    )
    .bind(now)
    .execute(&database.pool)
    .await
    .expect("move historical request outside selected range");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);

    drain_analytics(&database.pool).await;
    let dashboard = repository
        .dashboard_summary(range, now)
        .await
        .expect("dashboard summary");
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        2
    );
    assert!(dashboard.account_usage.is_empty());

    let explicit_account_usage = repository
        .provider_account_usage(
            ProviderAccountUsageQuery::for_accounts(range, vec!["acct_observe".to_owned()])
                .expect("account usage query"),
        )
        .await
        .expect("provider account usage");
    assert_eq!(explicit_account_usage.len(), 1);
    assert_eq!(explicit_account_usage[0].request_count, 0);

    assert_eq!(
        (
            dashboard.totals.request_count,
            dashboard.totals.input_tokens,
            dashboard.totals.cached_tokens,
            dashboard.totals.total_tokens,
        ),
        (3, 100, 40, 120),
    );
    assert_eq!(
        dashboard
            .totals
            .billing_usd
            .as_ref()
            .map(|amount| amount.as_str()),
        Some("1.25"),
    );

    database.close().await;
}

#[tokio::test]
async fn observability_queries_preserve_request_account_cost_and_diagnostic_facts() {
    let Some(database) = TestDatabase::create("observability").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now)
        .await
        .expect("seed observability facts");
    let range = ObservabilityRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
        .expect("observability range");
    drain_analytics(&database.pool).await;
    let repository = observability_repository(&database.pool);

    drain_analytics(&database.pool).await;
    let dashboard = repository
        .dashboard_summary(range, now)
        .await
        .expect("dashboard summary");
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        3
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.success_count)
            .sum::<u64>(),
        2
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.failure_count)
            .sum::<u64>(),
        1
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.caller_error_count)
            .sum::<u64>(),
        0
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.cache_eligible_request_count)
            .sum::<u64>(),
        1
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.cache_hit_request_count)
            .sum::<u64>(),
        1
    );
    assert_histogram_percentile(
        dashboard
            .trend
            .iter()
            .find_map(|point| point.metrics.latency_percentiles.p50_ms)
            .expect("latency p50")
            .as_f64(),
        900.0,
    );
    assert_histogram_percentile(
        dashboard
            .trend
            .iter()
            .find_map(|point| point.metrics.latency_percentiles.p95_ms)
            .expect("latency p95")
            .as_f64(),
        900.0,
    );
    assert_histogram_percentile(
        dashboard
            .trend
            .iter()
            .find_map(|point| point.metrics.latency_percentiles.p99_ms)
            .expect("latency p99")
            .as_f64(),
        900.0,
    );
    assert_histogram_percentile(
        dashboard
            .trend
            .iter()
            .find_map(|point| point.metrics.first_token_latency_percentiles.p50_ms)
            .expect("first token p50")
            .as_f64(),
        120.0,
    );
    assert_eq!(dashboard.provider_accounts.total, 1);
    assert_eq!(dashboard.account_usage[0].request_count, 1);
    assert_eq!(dashboard.account_usage[0].request_buckets.len(), 2);
    assert_eq!(
        dashboard.account_usage[0]
            .request_buckets
            .iter()
            .map(|bucket| bucket.request_count)
            .sum::<u64>(),
        3,
    );
    assert_eq!(dashboard.recent_requests.len(), 1);
    assert_eq!(dashboard.recent_requests[0].id, "req_observe_success");
    assert_eq!(
        dashboard.recent_requests[0].service_tier.as_deref(),
        Some("priority")
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.request_count)
            .sum::<u64>(),
        3
    );
    assert_eq!(
        dashboard
            .trend
            .iter()
            .map(|point| point.metrics.failure_count)
            .sum::<u64>(),
        1
    );

    let account_usage = repository
        .provider_account_usage(
            ProviderAccountUsageQuery::for_accounts(range, vec!["acct_observe".to_owned()])
                .expect("account usage query")
                .with_hourly_request_buckets()
                .expect("account request timeline"),
        )
        .await
        .expect("provider account usage");
    assert_eq!(account_usage[0].request_count, 1);
    assert_eq!(account_usage[0].authentication_kind, "oauth");
    assert_eq!(account_usage[0].models[0].request_count, 1);
    assert_eq!(account_usage[0].cost_coverage.provider_reported_count, 1);
    assert_eq!(account_usage[0].cost_coverage.unavailable_count, 0);
    assert_eq!(account_usage[0].costs[0].amount.as_str(), "1.25");
    assert_eq!(
        account_usage[0]
            .request_buckets
            .iter()
            .map(|bucket| bucket.request_count)
            .collect::<Vec<_>>(),
        vec![3, 0],
    );
    assert_eq!(
        (
            account_usage[0].image_input_tokens,
            account_usage[0].image_output_tokens,
            account_usage[0].image_request_count,
            account_usage[0].image_request_failed_count,
            account_usage[0].models[0].image_request_count,
            account_usage[0].models[0].image_request_failed_count,
        ),
        (Some(31), Some(9), 1, 0, 1, 0)
    );

    let usage_page = repository
        .list_usage_records(UsageRecordQuery {
            record_status: Default::default(),
            range,
            filter: UsageRecordFilter {
                provider_account_ref: Some("acct_observe".to_owned()),
                ..UsageRecordFilter::default()
            },
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("usage records");
    assert_eq!(usage_page.total, 1);
    let successful_image = usage_page
        .items
        .iter()
        .find(|record| record.id == "req_observe_success")
        .expect("successful image usage record");
    assert_eq!(
        (
            successful_image.service_tier.as_deref(),
            successful_image
                .provider_account_authentication_kind
                .as_deref(),
            successful_image.image_input_tokens,
            successful_image.image_output_tokens,
        ),
        (Some("priority"), Some("oauth"), Some(31), Some(9))
    );

    let successful_detail = repository
        .usage_record_detail("req_observe_success")
        .await
        .expect("successful usage detail");
    assert_eq!(
        (
            successful_detail.request.websocket_pool.as_deref(),
            successful_detail.request.image_generation_requested,
            successful_detail.request.image_generation_succeeded,
        ),
        (Some("reuse"), true, Some(true))
    );

    assert!(
        repository
            .usage_record_detail("req_observe_failed")
            .await
            .is_ok()
    );

    drain_analytics(&database.pool).await;
    let overview = repository
        .usage_summary(range, UsageRecordFilter::default())
        .await
        .expect("usage summary");
    assert_eq!(overview.attempts.attempt_count, 4);
    assert_eq!(overview.attempts.failure_count, 2);
    assert_eq!(overview.requests.request_count, 3);
    assert_eq!(overview.requests.failure_count, 1);
    let providers = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            Default::default(),
        )
        .await
        .unwrap()
        .overview
        .providers;
    assert_eq!(
        (
            providers[0].request_count,
            providers[0].attempt_count,
            providers[0].failure_count,
            providers[0].total_tokens,
        ),
        (3, 4, 1, 120),
    );

    let succeeded = admin_observability_store(&database.pool)
        .usage_insights_observation(
            admin_observability::TimeRange::new(range.start, range.end).unwrap(),
            admin_observability::UsageFilter {
                outcome: Some(admin_observability::RequestOutcome::Succeeded),
                ..Default::default()
            },
        )
        .await
        .expect("filtered usage insights")
        .overview;
    assert_eq!(succeeded.requests.cache_eligible_request_count, 1);
    assert_eq!(succeeded.requests.cache_hit_request_count, 1);
    assert_histogram_percentile(
        succeeded
            .requests
            .latency_percentiles
            .p50_ms
            .expect("filtered p50")
            .as_f64(),
        900.0,
    );

    drain_analytics(&database.pool).await;
    let diagnostics = repository
        .usage_diagnostics(
            range,
            UsageRecordFilter::default(),
            DiagnosticDimension::Account,
            None,
        )
        .await
        .expect("usage diagnostics")
        .items;
    assert_eq!(diagnostics[0].key, "acct_observe");
    assert_eq!(diagnostics[0].name, "primary");
    assert_eq!(
        diagnostics[0].account_email.as_deref(),
        Some("account@example.invalid")
    );
    assert_eq!(diagnostics[0].request_count, 3);
    assert_eq!(diagnostics[0].success_count, 2);
    assert_eq!(diagnostics[0].failure_count, 1);
    assert_eq!(diagnostics[0].retry_count, 1);
    assert_eq!(diagnostics[0].retried_request_count, 1);
    assert_eq!(diagnostics[0].providers, ["openai"]);
    assert_eq!(diagnostics[0].account_plan_type.as_deref(), Some("pro"));
    assert_eq!(diagnostics[0].costs[0].amount.as_str(), "1.25");

    let errors = repository
        .list_ops_errors(OpsErrorQuery {
            range,
            filter: OpsErrorFilter::default(),
            current_page: 1,
            page_size: ObservabilityPageSize::new(10).expect("page size"),
        })
        .await
        .expect("ops errors");
    assert_eq!(errors.total, 2);
    let request_error = errors
        .items
        .iter()
        .find(|error| error.source == "model_request")
        .expect("request error");
    assert_eq!(request_error.client_status_code, Some(502));
    assert_eq!(request_error.upstream_status_code, Some(429));
    assert_eq!(request_error.client_ip.as_deref(), Some("203.0.113.9"));
    assert_eq!(
        request_error.user_agent.as_deref(),
        Some("codex-cli/0.144.0")
    );
    assert_eq!(
        request_error.requested_model_id.as_deref(),
        Some("public-model")
    );
    let attempt_error = errors
        .items
        .iter()
        .find(|error| error.source == "ops_event")
        .expect("attempt error");
    assert_eq!(attempt_error.client_status_code, None);
    assert_eq!(attempt_error.upstream_status_code, Some(429));
    for (status_code, client, upstream, expected) in [
        (Some(502), None, None, 1),
        (Some(429), None, None, 2),
        (None, Some(502), Some(429), 1),
        (None, Some(429), None, 0),
        (None, None, Some(429), 2),
        (None, Some(502), Some(502), 0),
        (Some(503), Some(502), Some(429), 0),
    ] {
        let mut filter = OpsErrorFilter {
            status_code,
            ..Default::default()
        };
        filter.details.client_status_code = client;
        filter.details.upstream_status_code = upstream;
        let page = repository
            .list_ops_errors(OpsErrorQuery {
                range,
                filter,
                current_page: 1,
                page_size: ObservabilityPageSize::new(10).unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(page.total, expected);
        assert_eq!(page.items.len() as u64, expected);
    }
    assert_eq!(attempt_error.endpoint.as_deref(), Some("/v1/responses"));
    assert_eq!(attempt_error.client_ip.as_deref(), Some("203.0.113.9"));
    assert_eq!(
        attempt_error.user_agent.as_deref(),
        Some("codex-cli/0.144.0")
    );

    database.close().await;
}

async fn seed_observability_facts(
    pool: &PgPool,
    now: chrono::DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    seed_legacy_observability_facts(pool, now).await?;
    sqlx::query("update model_requests set provider_account_plan_type_snapshot='pro'
                 where id in ('req_observe_uncommitted','req_observe_success','req_observe_failed')")
        .execute(pool).await?;
    sqlx::query(
        "update ops_events set provider_account_plan_type_snapshot='pro'
                 where id='ops_observe_retry'",
    )
    .execute(pool)
    .await?;
    super::drain_analytics(pool).await;
    Ok(())
}

async fn seed_legacy_observability_facts(
    pool: &PgPool,
    now: chrono::DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into provider_accounts (
           id, provider_kind, name, email, upstream_user_id,
           upstream_account_id, plan_type, authentication_kind,
           provider_credentials_json, credential_revision,
           has_refresh_token, access_token_expires_at, enabled, credential_state,
           credential_observed_at, created_at, updated_at
         ) values (
           'acct_observe', 'openai', 'primary', 'account@example.invalid',
           'user-observe', null, 'pro', 'oauth', '{}'::jsonb, 1, false, $1 + interval '1 day',
           true, 'ready', $1, $1, $1
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id,
           provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           attempt_count, upstream_send_state, outcome, client_status_code,
           input_tokens, output_tokens, total_tokens, cost_source, latency_ms,
           started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           'req_observe_uncommitted', 'key_observe', 1, 'openai', 'responses', '/v1/responses',
           'http_sse', 'public-model', 'openai', 'acct_observe',
           'acct_observe', 'upstream-model', 'http_sse',
           'primary', 'account@example.invalid', 'oauth',
           1, 'sent', 'succeeded', 200,
           900, 900, 1800, 'unavailable', 650,
           $1 - interval '15 minutes', $1 + interval '10 minutes', $1 - interval '14 minutes',
           'all', '{}'::text[], '[]'::jsonb
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id,
           provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, websocket_pool,
           service_tier,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           attempt_count,
           upstream_send_state, downstream_committed_at, outcome, client_status_code,
           upstream_status_code, client_response_id, upstream_request_id, upstream_response_id,
           input_tokens, output_tokens, cached_tokens, cache_write_tokens, reasoning_tokens,
           image_input_tokens, image_output_tokens, total_tokens,
           image_generation_requested, image_generation_succeeded,
           cost_source, cost_amount, cost_currency, first_token_ms, latency_ms,
           started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           'req_observe_success', 'key_observe', 1, 'openai', 'responses', '/v1/responses',
           'http_sse', 'public-model', 'openai', 'acct_observe',
           'acct_observe', 'upstream-model',
           'http_sse', 'reuse', 'priority',
           'primary', 'account@example.invalid', 'oauth',
           1, 'sent', $1 - interval '19 minutes', 'succeeded', 200, 200,
           'resp_observe_success', 'upstream_req_success', 'upstream_resp_success',
           100, 20, 40, 3, 5, 31, 9, 120, true, true,
           'provider_reported', 1.25, 'USD', 120, 900,
           $1 - interval '20 minutes', $1 + interval '10 minutes', $1 - interval '19 minutes',
           'groups', array['grp_history'], jsonb_build_array('Historical group')
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id, service_tier,
           provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, attempt_count,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           upstream_send_state, outcome, client_status_code, upstream_status_code,
           error_kind, provider_error_code, error_message, retry_after_ms,
           input_tokens, cached_tokens, image_generation_requested,
           image_generation_succeeded, cost_source, latency_ms,
           client_ip, user_agent, reasoning_effort, reasoning_preset,
           request_kind, subagent_kind, compact,
           started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           'req_observe_failed', 'key_observe', 1, 'openai', 'responses', '/v1/responses',
           'http_sse', 'public-model', 'priority', 'openai', 'acct_observe',
           'acct_observe', 'upstream-model',
           'http_sse', 2,
           'primary', 'account@example.invalid', 'oauth',
           'sent', 'failed', 502, 429, 'rate_limited', 'rate_limit',
           'upstream limited', 1000, 0, 0, true, false, 'unavailable', 700,
           '203.0.113.9', 'codex-cli/0.144.0', 'medium', null,
           'root', null, false,
           $1 - interval '10 minutes', $1 + interval '20 minutes', $1 - interval '9 minutes',
           'all', '{}'::text[], '[]'::jsonb
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        "insert into ops_events (
           id, model_request_id, attempt_index, level, component, operation,
           provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, failure_kind, status_code,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           provider_error_code, retry_after_ms, latency_ms, message, created_at
         ) values (
           'ops_observe_retry', 'req_observe_failed', 1, 'warning', 'routing', 'responses',
           'openai', 'acct_observe', 'acct_observe',
           'upstream-model', 'rate_limited', 429,
           'primary', 'account@example.invalid', 'oauth',
           'rate_limit', 1000, 300,
           'first account was limited', $1 - interval '9 minutes 30 seconds'
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_calculated_billing_facts(
    pool: &PgPool,
    now: chrono::DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id, provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, attempt_count,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           upstream_send_state, downstream_committed_at, outcome, client_status_code,
           input_tokens, output_tokens, cached_tokens, cache_write_tokens, total_tokens, service_tier,
           cost_source, cost_amount, cost_currency, started_at, deadline_at, completed_at,
           routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           'req_observe_calculated', 'key_observe', 1, 'openai', 'responses', '/v1/responses',
           'http_sse', 'public-model', 'openai', 'acct_observe', 'acct_observe', 'gpt-5.5',
           'http_sse', 1,
           'primary', 'account@example.invalid', 'oauth',
           'sent', $1 - interval '29 minutes', 'succeeded', 200,
           800, 200, 0, 0, 1000, 'priority', 'calculated', 1.25, 'USD',
           $1 - interval '30 minutes', $1 + interval '10 minutes', $1 - interval '29 minutes',
           'all', '{}'::text[], '[]'::jsonb
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        "insert into model_requests (
           id, client_api_key_ref, config_revision, protocol, operation, endpoint,
           client_transport, requested_model_id, provider_kind, provider_account_id,
           provider_account_ref, upstream_model_id, upstream_transport, attempt_count,
           provider_account_name_snapshot, provider_account_email_snapshot,
           provider_account_authentication_kind_snapshot,
           upstream_send_state, outcome, client_status_code, input_tokens, output_tokens,
           total_tokens, cost_source, cost_amount, cost_currency, started_at, deadline_at,
           completed_at, routing_scope, routing_group_refs, routing_group_names_snapshot
         ) values (
           'req_observe_calculated_uncommitted', 'key_observe', 1, 'openai', 'responses',
           '/v1/responses', 'http_sse', 'public-model', 'openai', 'acct_observe',
           'acct_observe', 'gpt-5.5', 'http_sse', 1,
           'primary', 'account@example.invalid', 'oauth',
           'sent', 'succeeded', 200, 800, 200,
           1000, 'calculated', 1.25, 'USD',
           $1 - interval '40 minutes', $1 + interval '10 minutes', $1 - interval '39 minutes',
           'all', '{}'::text[], '[]'::jsonb
         )",
    )
    .bind(now)
    .execute(pool)
    .await?;
    drain_analytics(pool).await;
    Ok(())
}

#[tokio::test]
async fn usage_error_origins_agree_for_saved_errors_without_failure_status() {
    use admin_observability::UsageErrorOrigin::{Unknown, Upstream};

    let Some(database) = TestDatabase::create("usage_error_origins").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    sqlx::query(
        "update model_requests
         set client_status_code = 200, upstream_status_code = 200, error_kind = 'unavailable',
             error_message = 'Upstream error summary', provider_error_code = null, retry_after_ms = 30000
         where id = 'req_observe_failed'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    drain_analytics(&database.pool).await;
    let repository = admin_observability_store(&database.pool);
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
            .unwrap();
    for (error, origin) in [
        (
            serde_json::json!({"message":"Upstream unavailable"}),
            Upstream,
        ),
        (serde_json::json!({"type":"server_error"}), Upstream),
        (
            serde_json::json!({"type":"server_error","message":"Upstream unavailable"}),
            Upstream,
        ),
        (serde_json::json!({"code":"server_error"}), Upstream),
        (
            serde_json::json!({"code":"","type":"","message":""}),
            Unknown,
        ),
        (
            serde_json::json!({"code":500,"type":null,"message":["Upstream unavailable"]}),
            Unknown,
        ),
        (serde_json::json!({"param":"model"}), Unknown),
        (
            serde_json::json!([{"message":"Upstream unavailable"}]),
            Unknown,
        ),
        (serde_json::Value::Null, Unknown),
    ] {
        for body in [
            serde_json::json!({"type":"error","error":error}),
            serde_json::json!({"type":"response.failed","response":{"error":error}}),
        ] {
            let details = serde_json::json!({"upstream":body.to_string()}).to_string();
            sqlx::query(
                "update model_requests set raw_upstream_error=$1 where id='req_observe_failed'",
            )
            .bind(details)
            .execute(&database.pool)
            .await
            .unwrap();
            let page = repository
                .list_usage_records(admin_observability::UsageQuery {
                    range,
                    filter: admin_observability::UsageFilter::default(),
                    record_status: admin_observability::UsageRecordStatus::Error(Some(origin)),
                    current_page: 1,
                    page_size: PageSize::new(10).unwrap(),
                })
                .await
                .unwrap();
            let list = page
                .items
                .iter()
                .find(|item| item.id == "req_observe_failed")
                .unwrap();
            let detail = repository.usage_record_detail(&list.id).await.unwrap();
            assert_eq!(list.error_code, None);
            assert_eq!(detail.request.provider_error_code, None);
            assert_eq!(list.client_status_code, Some(200));
            assert_eq!(list.upstream_status_code, Some(200));
            let expected_message = error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty());
            assert_eq!(list.upstream_error_message.as_deref(), expected_message);
            assert_eq!(list.retry_after_ms, Some(30_000));
            assert_eq!(list.retry_after_ms, detail.request.retry_after_ms);
            assert_eq!(list.error_origin(), origin, "list: {body}");
            assert_eq!(detail.request.error_origin(), origin, "detail: {body}");
        }
    }
    database.close().await;
}

#[tokio::test]
async fn usage_error_origins_preserve_saved_failure_and_connection_boundaries() {
    use admin_observability::UsageErrorOrigin::{Connection, Proxy, Unknown, Upstream};

    let Some(database) = TestDatabase::create("usage_failure_origins").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    sqlx::query(
        "update model_requests set client_status_code = 500, raw_upstream_error = null,
             error_message = 'Request failed', provider_error_code = null
         where id = 'req_observe_failed'",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    drain_analytics(&database.pool).await;
    let repository = admin_observability_store(&database.pool);
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(1), now + TimeDelta::hours(1))
            .unwrap();
    for (kind, reason, continuation, status, origin) in [
        ("internal_error", None, None, None, Proxy),
        ("internal_error", None, None, Some(503_i32), Upstream),
        ("message_too_big", None, None, None, Upstream),
        (
            "continuation_recovery_required",
            None,
            Some("transport_payload_too_large"),
            None,
            Proxy,
        ),
        (
            "upstream_unavailable",
            Some("broken_pipe"),
            None,
            Some(200),
            Connection,
        ),
        (
            "upstream_unavailable",
            Some("unexpected_binary_event"),
            None,
            Some(200),
            Upstream,
        ),
        (
            "upstream_unavailable",
            Some("local_close"),
            None,
            Some(200),
            Proxy,
        ),
        ("upstream_unavailable", None, None, Some(200), Unknown),
    ] {
        sqlx::query(
            "update model_requests set error_kind = $1, upstream_status_code = $2,
                 upstream_connection_exit_reason = $3, continuation_unavailable_reason = $4,
                 upstream_connection_id = case when $3::text is null then null else 'conn-failed' end,
                 upstream_connection_age_ms = case when $3::text is null then null else 100 end,
                 upstream_connection_idle_ms = case when $3::text is null then null else 0 end
             where id = 'req_observe_failed'",
        )
        .bind(kind)
        .bind(status)
        .bind(reason)
        .bind(continuation)
        .execute(&database.pool)
        .await
        .unwrap();
        let page = repository
            .list_usage_records(admin_observability::UsageQuery {
                range,
                filter: admin_observability::UsageFilter::default(),
                record_status: admin_observability::UsageRecordStatus::Error(Some(origin)),
                current_page: 1,
                page_size: PageSize::new(10).unwrap(),
            })
            .await
            .unwrap();
        let list = page
            .items
            .iter()
            .find(|item| item.id == "req_observe_failed")
            .unwrap();
        let detail = repository.usage_record_detail(&list.id).await.unwrap();
        assert_eq!(
            list.error_origin(),
            origin,
            "list: {kind} / {reason:?} / {continuation:?} / {status:?}"
        );
        assert_eq!(
            detail.request.error_origin(),
            origin,
            "detail: {kind} / {reason:?} / {continuation:?} / {status:?}"
        );
    }
    database.close().await;
}

// Official logarithmic histograms (16 bins per doubling) permit at most 3% error.
fn assert_histogram_percentile(actual: f64, exact: f64) {
    assert!(
        (actual - exact).abs() <= exact * 0.03,
        "{actual} versus {exact}"
    );
}
