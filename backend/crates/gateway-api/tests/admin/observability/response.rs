//! 响应 DTO 与固定 wire 形状的合同测试。

use chrono::{TimeZone, Utc};
use gateway_admin::model::observability::DesktopReleaseStatus;
use gateway_api::admin::accounts::AccountHealthBucketView;
use gateway_api::admin::observability::{
    BillingView, CostCoverageView, DashboardAccountRequestBucketView, DashboardAccountUsageView,
    DashboardDesktopReleaseStatusView, DashboardWireAttributeView, DashboardWireProfileView,
    DashboardWireTargetView, PageData, TokenDetailsView, TrendData, TrendKind, TrendPointView,
    TrendSummaryView,
};
use serde_json::json;

#[test]
fn usage_page_should_keep_terminal_camel_case_shape() {
    let data = PageData {
        items: vec![json!({"id": "request_1"})],
        current_page: 129,
        page_size: 10,
        total: 1287,
    };
    let value = serde_json::to_value(data).unwrap();
    assert_eq!(value["currentPage"], 129);
    assert_eq!(value["pageSize"], 10);
    assert_eq!(value["total"], 1287);
    assert!(value.get("nextCursor").is_none());
}

#[test]
fn dashboard_wire_profiles_should_keep_provider_specific_attributes() {
    let value = serde_json::to_value(DashboardWireProfileView {
        provider: "xai".to_owned(),
        product: "Grok Build".to_owned(),
        version: "0.2.106".to_owned(),
        build: None,
        target: DashboardWireTargetView {
            os_type: "linux".to_owned(),
            os_version: "—".to_owned(),
            arch: "x86_64".to_owned(),
            terminal: "headless".to_owned(),
        },
        user_agent: "grok-shell/0.2.106 (linux; x86_64)".to_owned(),
        attributes: vec![DashboardWireAttributeView {
            key: "client_identifier",
            label: "客户端标识".to_owned(),
            value: "grok-shell".to_owned(),
        }],
        verified_at: None,
        release: None,
    })
    .expect("dashboard profile");

    assert_eq!(value["provider"], "xai");
    assert_eq!(value["version"], "0.2.106");
    assert_eq!(value["attributes"][0]["label"], "客户端标识");
    assert!(value.get("release").is_none());
    assert!(value.get("verifiedAt").is_none());
}

#[test]
fn dashboard_account_usage_should_keep_daily_request_timeline() {
    let bucket_start = Utc.timestamp_opt(0, 0).single().unwrap();
    let value = serde_json::to_value(DashboardAccountUsageView {
        platform_icon: None,
        id: "account_1".to_owned(),
        provider: "xai".to_owned(),
        authentication_kind: "oauth".to_owned(),
        email: "account@example.com".to_owned(),
        plan_type: Some("free".to_owned()),
        plan_type_display: "Free".to_owned(),
        tokens: "—".to_owned(),
        request_count: 3,
        request_buckets: vec![DashboardAccountRequestBucketView {
            bucket_start,
            request_count: 3,
        }],
        quota_used_percent: None,
        usage_window: None,
        metric: "requests",
        metric_value_raw: Some(3),
        last_used_at: None,
        last_used_relative: Some(gateway_api::RelativeTimeView::JustNow),
    })
    .expect("dashboard account usage");

    assert_eq!(value["requestCount"], 3);
    assert_eq!(
        value["requestBuckets"][0]["bucketStart"],
        "1970-01-01T00:00:00Z"
    );
    assert_eq!(value["requestBuckets"][0]["requestCount"], 3);
}

#[test]
fn account_health_bucket_should_expose_non_completion_count() {
    let bucket = AccountHealthBucketView {
        key: "2026-09-12T10:00:00Z".to_owned(),
        start_at: "2026-09-12 18:00".to_owned(),
        request_count: 4,
        success_count: 2,
        error_count: 2,
        in_flight_count: 0,
        non_completion_count: 1,
    };
    let value = serde_json::to_value(bucket).expect("account health bucket");

    assert_eq!(value["requestCount"], 4);
    assert_eq!(value["errorCount"], 2);
    assert_eq!(value["nonCompletionCount"], 1);
}

#[test]
fn trend_wire_should_serialize_kind_and_values_without_store_types() {
    let now = Utc.timestamp_opt(0, 0).single().unwrap();
    let data = TrendData {
        kind: TrendKind::Usage,
        points: vec![TrendPointView {
            time: "08:00".to_owned(),
            bucket: now,
            label: "01-01 08:00".to_owned(),
            requests: "1".to_owned(),
            requests_value: 1,
            input_tokens: "2".to_owned(),
            input_tokens_value: 2,
            output_tokens: "3".to_owned(),
            output_tokens_value: 3,
            cached_tokens: "0".to_owned(),
            cached_tokens_value: 0,
            cache_hit_rate_value: 0.0,
            tokens_value: 5,
            errors: "0".to_owned(),
            errors_value: 0,
            latency: "1 ms".to_owned(),
            latency_value: Some(1),
            max_latency: "1 ms".to_owned(),
            max_latency_value: Some(1),
            min_latency: "1 ms".to_owned(),
            min_latency_value: Some(1),
            success_rate: "100.0%".to_owned(),
            success_rate_value: Some(100.0),
            first_token_p50_ms: Some(1.0),
            first_token_p95_ms: Some(2.0),
            latency_p95_ms: Some(3.0),
            output_throughput_p50: Some(50),
            admission_decision_p95_ms: Some(4.0),
            account_selection_wait_p95_ms: Some(5.0),
            capacity_utilization: Some(0.7),
        }],
        summary: vec![TrendSummaryView {
            label: "输入".to_owned(),
            value: "2".to_owned(),
            ratio: None,
        }],
    };
    let value = serde_json::to_value(data).unwrap();
    assert_eq!(value["kind"], "usage");
    assert_eq!(value["points"][0]["requestsValue"], 1);
}

#[test]
fn sensitive_response_views_do_not_require_debug_or_add_secret_fields() {
    let coverage = CostCoverageView {
        known: 1,
        partial: 0,
        unknown: 0,
        not_billable: 0,
    };
    let token_details = TokenDetailsView {
        input_tokens: Some(1),
        output_tokens: Some(2),
        cached_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        image_input_tokens: None,
        image_output_tokens: None,
        total_tokens: Some(3),
        input_tokens_display: "1".to_owned(),
        output_tokens_display: "2".to_owned(),
        cached_tokens_display: "-".to_owned(),
        cache_write_tokens_display: "-".to_owned(),
        reasoning_tokens_display: "-".to_owned(),
        image_input_tokens_display: "-".to_owned(),
        image_output_tokens_display: "-".to_owned(),
        total_tokens_display: "3".to_owned(),
    };
    let value = serde_json::to_value((&coverage, &token_details)).unwrap();
    assert!(value.to_string().contains("known"));
    assert!(!value.to_string().contains("secret"));
}

#[test]
fn billing_view_should_preserve_the_original_detail_contract() {
    let value = serde_json::to_value(BillingView {
        image: None,
        long_context_billing_applied: false,
        input_amount_display: "$0.03".to_owned(),
        output_amount_display: "$0.00".to_owned(),
        cache_read_amount_display: "$0.14".to_owned(),
        cache_write_amount_display: "$0.00".to_owned(),
        standard_amount_display: "$0.17".to_owned(),
        total_amount_display: "$0.17".to_owned(),
        input_price_display: "$10.0000 / 1M Token".to_owned(),
        output_price_display: "$60.0000 / 1M Token".to_owned(),
        cache_read_price_display: "$1.0000 / 1M Token".to_owned(),
        cache_write_price_display: "$12.5000 / 1M Token".to_owned(),
        service_tier_display: "Fast".to_owned(),
        multiplier_display: "1.00x".to_owned(),
    })
    .expect("billing view");

    assert_eq!(value["inputAmountDisplay"], "$0.03");
    assert_eq!(value["cacheReadPriceDisplay"], "$1.0000 / 1M Token");
    assert_eq!(value["serviceTierDisplay"], "Fast");
    assert_eq!(value["multiplierDisplay"], "1.00x");
    assert_eq!(value["longContextBillingApplied"], false);
}

#[test]
fn desktop_release_status_should_preserve_the_existing_dashboard_wire_values() {
    for (domain, expected) in [
        (DesktopReleaseStatus::Unchecked, "unchecked"),
        (DesktopReleaseStatus::Current, "aligned"),
        (DesktopReleaseStatus::UpdateAvailable, "review_required"),
        (DesktopReleaseStatus::Failed, "check_failed"),
    ] {
        let status = DashboardDesktopReleaseStatusView::from(domain);
        assert_eq!(serde_json::to_value(status).unwrap(), expected);
    }
}

#[tokio::test]
async fn dashboard_summary_should_include_quota_exhaustion_in_unavailable_headline_count() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::{Duration, Utc};
    use gateway_admin::model::observability::{
        AccountPoolMetrics, DashboardObservation, TimeRange,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    *fixture
        .dashboard_observation
        .lock()
        .expect("dashboard observation") = Some(DashboardObservation {
        requests: Default::default(),
        analytics: Default::default(),
        range: TimeRange::new(now - Duration::hours(1), now).expect("dashboard range"),
        totals: Default::default(),
        provider_accounts: AccountPoolMetrics {
            quota_paused: Default::default(),
            total: 1002,
            available: 943,
            normal: 942,
            quota_exhausted: 52,
            rate_limited: 1,
            disabled: 3,
            error: 4,
        },
        trend: Vec::new(),
        account_usage: Vec::new(),
        recent_requests: Vec::new(),
    });

    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/dashboard/summary")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_dashboard_account_summary")
                .body(Body::empty())
                .expect("dashboard request"),
        )
        .await
        .expect("dashboard response");
    let status = response.status();
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("dashboard response body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("dashboard response JSON");
    assert_eq!(status, StatusCode::OK, "{value}");

    assert_eq!(
        (
            &value["data"]["cards"]["credentials"]["totalValue"],
            &value["data"]["cards"]["credentials"]["availableValue"],
            &value["data"]["cards"]["credentials"]["unavailableValue"],
        ),
        (
            &serde_json::json!(1002),
            &serde_json::json!(943),
            &serde_json::json!(59)
        ),
    );
    assert_eq!(
        (
            &value["data"]["cards"]["credentials"]["total"],
            &value["data"]["cards"]["credentials"]["available"],
            &value["data"]["cards"]["credentials"]["unavailable"],
        ),
        (
            &serde_json::json!("1002"),
            &serde_json::json!("943"),
            &serde_json::json!("59")
        ),
    );
}

#[tokio::test]
async fn dashboard_summary_should_use_lifetime_totals_for_card_footers() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::{Duration, Utc};
    use gateway_admin::model::observability::{
        AccountPoolMetrics, DashboardObservation, DashboardTotals, TimeRange,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    *fixture
        .dashboard_observation
        .lock()
        .expect("dashboard observation") = Some(DashboardObservation {
        requests: Default::default(),
        analytics: Default::default(),
        range: TimeRange::new(now - Duration::hours(1), now).expect("dashboard range"),
        totals: DashboardTotals {
            request_count: 42,
            input_tokens: 800,
            cached_tokens: 200,
            total_tokens: 840,
            billing_usd: None,
        },
        provider_accounts: AccountPoolMetrics::default(),
        trend: Vec::new(),
        account_usage: Vec::new(),
        recent_requests: Vec::new(),
    });

    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/dashboard/summary")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_dashboard_lifetime_totals")
                .body(Body::empty())
                .expect("dashboard request"),
        )
        .await
        .expect("dashboard response");
    let status = response.status();
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("dashboard response body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("dashboard response JSON");
    assert_eq!(status, StatusCode::OK, "{value}");

    assert_eq!(
        (
            &value["data"]["cards"]["traffic"]["totalRequests"],
            &value["data"]["cards"]["tokens"]["totalTokens"],
            &value["data"]["cards"]["cache"]["totalHitRate"],
            &value["data"]["cards"]["cache"]["totalCachedTokens"],
        ),
        (
            &serde_json::json!("42"),
            &serde_json::json!("840"),
            &serde_json::json!("25.0%"),
            &serde_json::json!("200"),
        ),
    );
}

#[tokio::test]
async fn dashboard_summary_should_default_to_current_china_day() {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use chrono::{Duration, Utc};
    use gateway_admin::model::observability::{
        AccountPoolMetrics, DashboardObservation, TimeRange, china_day_start,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    *fixture
        .dashboard_observation
        .lock()
        .expect("dashboard observation") = Some(DashboardObservation {
        requests: Default::default(),
        analytics: Default::default(),
        range: TimeRange::new(now - Duration::hours(1), now).expect("dashboard range"),
        totals: Default::default(),
        provider_accounts: AccountPoolMetrics::default(),
        trend: Vec::new(),
        account_usage: Vec::new(),
        recent_requests: Vec::new(),
    });

    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/dashboard/summary")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_dashboard_today_range")
                .body(Body::empty())
                .expect("dashboard request"),
        )
        .await
        .expect("dashboard response");
    let range = fixture
        .dashboard_summary_range
        .lock()
        .expect("dashboard summary range")
        .take()
        .expect("recorded dashboard summary range");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(range.start, china_day_start(range.end));
}

#[tokio::test]
async fn dashboard_latency_formats_summary_without_rounding_the_series() {
    use crate::admin::{AdminTestFixture, AdminTestState};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::{Duration, Utc};
    use gateway_admin::model::observability::{
        DashboardObservation, Granularity, LatencyPercentiles, PercentileMilliseconds,
        RequestMetricPoint, RequestMetrics, TimeRange,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    let requests = RequestMetrics {
        request_count: 10,
        first_token_latency_percentiles: LatencyPercentiles {
            p95_ms: Some(PercentileMilliseconds::new(500.5).unwrap()),
            ..Default::default()
        },
        latency_percentiles: LatencyPercentiles {
            p95_ms: Some(PercentileMilliseconds::new(47_250.0).unwrap()),
            ..Default::default()
        },
        output_throughput_p50: Some(29),
        ..Default::default()
    };
    *fixture.dashboard_observation.lock().unwrap() = Some(DashboardObservation {
        requests: requests.clone(),
        analytics: Default::default(),
        range: TimeRange::new(now - Duration::hours(1), now).unwrap(),
        totals: Default::default(),
        provider_accounts: Default::default(),
        trend: vec![RequestMetricPoint {
            bucket_start: now - Duration::minutes(15),
            granularity: Granularity::FifteenMinutes,
            metrics: requests,
            cost_coverage: Default::default(),
            costs: Vec::new(),
        }],
        account_usage: Vec::new(),
        recent_requests: Vec::new(),
    });
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/dashboard/summary?kind=latency")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_dashboard_latency")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let trend = &value["data"]["trend"];
    assert_eq!(trend["summary"][0]["value"], "501 ms");
    assert_eq!(trend["summary"][1]["value"], "47.3 s");
    assert_eq!(trend["summary"][2]["value"], "29 tok/s");
    assert_eq!(trend["points"][0]["firstTokenP95Ms"], 500.5);
}

async fn request_detail(fixture: &crate::admin::AdminTestFixture) -> serde_json::Value {
    use crate::admin::AdminTestState;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/usage/records/detail?id=req_detail")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_usage_detail_snapshot")
                .body(Body::empty())
                .expect("usage detail request"),
        )
        .await
        .expect("usage detail response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("usage detail body");
    serde_json::from_slice(&body).expect("usage detail JSON")
}

#[tokio::test]
async fn replay_detail_and_export_only_compare_attempts_from_one_registered_provider() {
    use crate::admin::AdminTestFixture;
    use gateway_admin::model::observability::{
        ReplayAttempt, ReplayEvidence, ReplaySample, UsageDetail,
    };

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let sent_attempt = |provider: &str| {
        ReplayAttempt::new(
            gateway_core::routing::ProviderKind::new(provider).unwrap(),
            1,
            json!({"events":[{"attemptIndex":1,"stage":"test.evidence","data":"hidden-key"}]}),
        )
    };
    let sample = |id: &str, outcome: &str, sent_attempt| ReplaySample {
        id: id.to_owned(),
        outcome: outcome.to_owned(),
        account: Some("hidden-account".to_owned()),
        input_tokens: Some(100),
        cached_input_tokens: Some(0),
        sent_attempt,
    };
    for (before, first, comparable) in [
        ("openai", "openai", true),
        ("openai", "xai", false),
        ("unregistered", "unregistered", false),
    ] {
        let mut record = usage_record_with_account(
            "req_detail",
            "acct_snap_a",
            "Snapshot Alpha",
            "alpha@example.invalid",
            "oauth",
            chrono::Utc::now(),
        );
        record.outcome = gateway_admin::model::observability::RequestOutcome::Failed;
        record.error_kind = Some("continuation_recovery_required".into());
        record.continuation_unavailable_reason = Some("reused_connection_lost".into());
        fixture.usage_detail.lock().unwrap().replace(UsageDetail {
            replay: Some(ReplayEvidence {
                comparison: Default::default(),
                failure: sample("req_detail", "failed", None),
                reason: record.continuation_unavailable_reason.clone(),
                before: Some(sample(
                    "req_before",
                    "succeeded",
                    Some(sent_attempt(before)),
                )),
                first: Some(sample(
                    "req_recovery",
                    "succeeded",
                    Some(sent_attempt(first)),
                )),
                recovery: Some(sample("req_recovery", "succeeded", None)),
                next: None,
            }),
            trace: Some(json!({"turnHash":"hidden-turn", "events":[]})),
            related_requests: Vec::new(),
            request: record,
            attempts: Vec::new(),
        });
        let value = request_detail(&fixture).await;
        let replay = &value["data"]["replay"];
        assert_eq!(replay["recovery"]["id"], "req_recovery");
        assert_eq!(replay["first"]["uncachedInputTokens"], 100);
        assert_eq!(replay["cacheKeyEqual"], json!(comparable.then_some(true)));
        assert_eq!(
            replay["history"],
            json!(comparable.then_some("tool_result"))
        );
        assert!(replay["next"].is_null());
        assert_eq!(value["data"]["trace"], json!({"events":[]}));
        assert!(!value.to_string().contains("hidden-"));
        let (status, _, file) =
            super::export::export(&fixture, "?requestId=req_detail", true).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(&file["requests"][0]["evidence"]["detail"]["replay"], replay);
        assert!(!file.to_string().contains("hidden-key"));
        assert!(!file.to_string().contains("hidden-turn"));
    }
}

#[tokio::test]
async fn free_count_tokens_detail_reports_non_billable_without_estimated_cost() {
    use crate::admin::AdminTestFixture;
    use gateway_admin::model::observability::UsageDetail;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut record = usage_record_with_account(
        "req_detail",
        "acct_count",
        "Count",
        "count@example.invalid",
        "oauth",
        chrono::Utc::now(),
    );
    record.endpoint = "/v1/messages/count_tokens".to_owned();
    record.operation = "count_tokens".to_owned();
    record.cost_source = "not_billable".to_owned();
    fixture.usage_detail.lock().unwrap().replace(UsageDetail {
        replay: None,
        trace: None,
        related_requests: Vec::new(),
        request: record,
        attempts: Vec::new(),
    });
    let value = request_detail(&fixture).await;
    assert_eq!(
        value["data"]["costCoverage"],
        serde_json::json!({"known":0,"partial":0,"unknown":0,"notBillable":1})
    );
    assert_eq!(value["data"]["costs"], serde_json::json!([]));
    assert!(value["data"]["billing"].is_null());
}

#[tokio::test]
async fn usage_detail_should_keep_attempt_snapshot_contract() {
    use crate::admin::AdminTestFixture;
    use chrono::Utc;
    use gateway_admin::model::observability::{UsageAttempt, UsageDetail};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    let mut request = usage_record_with_account(
        "req_detail",
        "acct_snap_a",
        "Snapshot Alpha",
        "alpha@example.invalid",
        "oauth",
        now,
    );
    request.upstream_response_ms = Some(700);
    request.upstream_timing.upstream_model_generation_ms = Some(0.into());
    request.error_kind = Some("continuation_recovery_required".to_owned());
    request.continuation_unavailable_reason = Some("reused_connection_lost".to_owned());
    request.upstream_connection_exit_reason = Some("max_age_expired".to_owned());
    request.websocket_close_code = Some(1012);
    request.recovered = true;
    request.upstream_error = Some(gateway_admin::model::observability::UsageUpstreamError {
        code: Some("previous_response_not_found".to_owned()),
        error_type: Some("invalid_request_error".to_owned()),
        message: Some("Previous response is unavailable.".to_owned()),
        param: Some("previous_response_id".to_owned()),
        close_reason: None,
        last_event_type: None,
    });
    fixture
        .usage_detail
        .lock()
        .expect("usage detail")
        .replace(UsageDetail {
            replay: None,
            trace: None,
            related_requests: Vec::new(),
            request,
            attempts: vec![UsageAttempt {
                source: "ops_event".to_owned(),
                id: "ops_detail".to_owned(),
                attempt_index: 1,
                component: "routing".to_owned(),
                operation: "fallback".to_owned(),
                provider_kind: Some("openai".to_owned()),
                provider_account_ref: Some("acct_snap_b".to_owned()),
                provider_account_name: Some("Snapshot Beta".to_owned()),
                provider_account_email: Some("beta@example.invalid".to_owned()),
                provider_account_authentication_kind: Some("api_key".to_owned()),
                upstream_model_id: Some("upstream-b".to_owned()),
                upstream_transport: Some("http_sse".to_owned()),
                upstream_send_state: Some("sent".to_owned()),
                outcome: gateway_admin::model::observability::RequestOutcome::Failed,
                downstream_committed: Some(false),
                status_code: Some(429),
                provider_error_code: Some("rate_limit".to_owned()),
                failure_kind: Some("rate_limited".to_owned()),
                retry_after_ms: Some(1_000),
                upstream_request_id: None,
                latency_ms: Some(120),
                message: Some("limited".to_owned()),
                input_tokens: None,
                output_tokens: None,
                cached_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                total_tokens: None,
                cost_source: Some("unavailable".to_owned()),
                cost_amount: None,
                cost_currency: None,
                occurred_at: now,
            }],
        });
    let value = request_detail(&fixture).await;
    assert_eq!(value["data"]["errorKind"], "continuation_recovery_required");
    assert_eq!(value["data"]["websocketCloseCode"], 1012);
    assert_eq!(value["data"]["recovered"], true);
    assert_eq!(
        value["data"]["continuationUnavailableReason"],
        "reused_connection_lost"
    );
    assert_eq!(
        value["data"]["upstreamConnectionExitReason"],
        "max_age_expired"
    );
    assert_eq!(
        value["data"]["upstreamError"]["param"],
        "previous_response_id"
    );
    assert_eq!(
        value["data"]["upstreamError"]["message"],
        "Previous response is unavailable."
    );
    assert_eq!(value["data"]["latencyDetails"]["upstreamResponseMs"], 700);
    assert_eq!(
        value["data"]["latencyDetails"]["upstreamModelGenerationMs"],
        0
    );
    assert_eq!(
        serde_json::json!({
            "accountId": value["data"]["accountId"],
            "accountName": value["data"]["accountName"],
            "accountEmail": value["data"]["accountEmail"],
            "authenticationKind": value["data"]["authenticationKind"],
            "attemptCredentialName": value["data"]["attempts"][0]["credentialName"],
            "attemptAccountId": value["data"]["attempts"][0]["accountId"],
            "attemptAccountName": value["data"]["attempts"][0]["accountName"],
            "attemptAccountEmail": value["data"]["attempts"][0]["accountEmail"],
            "attemptAuthenticationKind": value["data"]["attempts"][0]["authenticationKind"],
        }),
        serde_json::json!({
            "accountId": "acct_snap_a",
            "accountName": "Snapshot Alpha",
            "accountEmail": "alpha@example.invalid",
            "authenticationKind": "oauth",
            "attemptCredentialName": "Snapshot Beta",
            "attemptAccountId": "acct_snap_b",
            "attemptAccountName": "Snapshot Beta",
            "attemptAccountEmail": "beta@example.invalid",
            "attemptAuthenticationKind": "api_key",
        })
    );
}

#[tokio::test]
async fn zero_attempt_failure_detail_keeps_missing_upstream_facts_and_preparation_trace() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use gateway_admin::model::observability::{RequestOutcome, UsageDetail};
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut record = usage_record_with_account("req_early", "", "", "", "", Utc::now());
    record.provider_kind = None;
    record.provider_account_ref = None;
    record.provider_account_name = None;
    record.provider_account_email = None;
    record.provider_account_authentication_kind = None;
    record.upstream_model_id = None;
    record.upstream_transport = None;
    record.http_version = None;
    record.attempt_count = 0;
    record.upstream_send_state = "not_sent".to_owned();
    record.downstream_committed_at = None;
    record.outcome = RequestOutcome::Failed;
    record.client_status_code = Some(503);
    record.upstream_status_code = None;
    record.error_kind = Some("no_available_provider".to_owned());
    record.error_message = Some("no upstream account is available".to_owned());
    record.input_tokens = None;
    record.output_tokens = None;
    record.cached_tokens = None;
    record.cache_write_tokens = None;
    record.reasoning_tokens = None;
    record.image_input_tokens = None;
    record.image_output_tokens = None;
    record.total_tokens = None;
    let trace = json!({
        "events": [
            {"stage": "attempt.started", "attemptIndex": 1},
            {"stage": "attempt.failed", "attemptIndex": 1},
            {"stage": "request.finished", "data": {"attempts": 0}},
        ]
    });
    fixture.usage_detail.lock().unwrap().replace(UsageDetail {
        replay: None,
        request: record,
        attempts: Vec::new(),
        trace: Some(trace.clone()),
        related_requests: Vec::new(),
    });
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/usage/records/detail?id=req_early")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_zero_attempt_detail")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let data = &value["data"];
    assert_eq!(data["requestId"], "req_early");
    assert_eq!(data["attemptCount"], 0);
    assert_eq!(data["attempts"], json!([]));
    // 明细仍沿用全局 best-effort 合同，不从预备 trace 推断完整尝试列表。
    assert_eq!(data["attemptsComplete"], false);
    assert_eq!(data["trace"], trace);
    assert_eq!(data["logicalOutcome"], "failed");
    assert_eq!(data["clientStatusCode"], 503);
    assert_eq!(data["message"], "no upstream account is available");
    assert_eq!(data["model"], "coding");
    assert!(data.get("upstreamStatusCode").is_none());
    assert!(data.get("httpVersion").is_none());
    for field in [
        "provider",
        "accountId",
        "upstreamModel",
        "upstreamTransport",
        "inputTokens",
        "outputTokens",
    ] {
        assert_eq!(data.get(field), Some(&serde_json::Value::Null), "{field}");
    }
}

#[tokio::test]
async fn ops_errors_should_keep_account_label_and_authentication_contract() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::Utc;
    use gateway_admin::model::observability::OpsError;
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    fixture
        .ops_errors
        .lock()
        .expect("ops errors")
        .push(OpsError {
            provider_account_plan_type: Some("pro".to_owned()),
            provider_account_plan_type_display: Some("Pro".to_owned()),
            client_api_key_name: Some("test-client".to_owned()),
            source: "model_request".to_owned(),
            event_id: "err_snapshot".to_owned(),
            request_id: Some("req_err".to_owned()),
            attempt_index: Some(1),
            client_api_key_ref: Some("key_err".to_owned()),
            component: "model_request".to_owned(),
            operation: "responses".to_owned(),
            protocol: Some("openai".to_owned()),
            client_transport: Some("http_sse".to_owned()),
            requested_model_id: Some("gpt-5.4".to_owned()),
            service_tier: Some("priority".to_owned()),
            endpoint: Some("/v1/responses".to_owned()),
            provider_kind: Some("openai".to_owned()),
            provider_account_ref: Some("acct_err".to_owned()),
            provider_account_name: None,
            provider_account_email: Some("err@example.invalid".to_owned()),
            provider_account_authentication_kind: Some("api_key".to_owned()),
            upstream_model_id: Some("upstream-err".to_owned()),
            upstream_transport: Some("http_sse".to_owned()),
            failure_kind: "upstream_error".to_owned(),
            upstream_send_state: Some("sent".to_owned()),
            client_status_code: Some(502),
            upstream_status_code: Some(429),
            provider_error_code: Some("upstream".to_owned()),
            client_response_id: None,
            upstream_request_id: None,
            latency_ms: Some(90),
            message: "snapshot error".to_owned(),
            raw_upstream_error: Some(
                r#"{"error":{"code":"upstream","message":"raw upstream marker"}}"#.to_owned(),
            ),
            client_ip: Some("203.0.113.8".to_owned()),
            user_agent: Some("codex-cli/0.144.0".to_owned()),
            reasoning_effort: Some("medium".to_owned()),
            effective_reasoning_effort: None,
            reasoning_preset: None,
            request_kind: Some("root".to_owned()),
            subagent_kind: None,
            compact: Some(false),
            continuation_affinity_hash: Some("affinity-hash".to_owned()),
            continuation_previous_response_id_hash: Some("response-hash".to_owned()),
            continuation_unavailable_reason: Some("reused_connection_lost".to_owned()),
            upstream_connection_id: Some("connection-id".to_owned()),
            upstream_connection_exit_reason: Some("tcp_reset".to_owned()),
            upstream_connection_age_ms: Some(12_000),
            upstream_connection_idle_ms: Some(4_000),
            recovery_request_id: None,
            recovered_at: None,
            recovery_attempt_count: 0,
            recovery_retry_delay_ms: None,
            recovery_total_latency_ms: None,
            occurred_at: Utc::now(),
            stable_sort_id: "model_request:req_err".to_owned(),
        });
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/operations/errors?clientStatusCode=502&upstreamStatusCode=429")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_ops_errors_snapshot")
                .body(Body::empty())
                .expect("ops errors request"),
        )
        .await
        .expect("ops errors response");
    assert_eq!(response.status(), StatusCode::OK);
    let query = fixture.ops_query.lock().unwrap().take().unwrap();
    assert_eq!(query.filter.status_code, None);
    assert_eq!(query.filter.details.client_status_code, Some(502));
    assert_eq!(query.filter.details.upstream_status_code, Some(429));
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("ops errors body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("ops errors JSON");
    assert_eq!(
        serde_json::json!({
            "provider": value["data"]["items"][0]["provider"],
            "authenticationKind": value["data"]["items"][0]["authenticationKind"],
            "kind": value["data"]["items"][0]["kind"],
            "accountId": value["data"]["items"][0]["accountId"],
            "accountLabel": value["data"]["items"][0]["metadata"]["accountLabel"],
            "accountPlanType": value["data"]["items"][0]["accountPlanType"],
            "clientStatusCode": value["data"]["items"][0]["clientStatusCode"],
            "upstreamStatusCode": value["data"]["items"][0]["upstreamStatusCode"],
            "route": value["data"]["items"][0]["route"],
            "requestedModel": value["data"]["items"][0]["requestedModel"],
            "clientTransport": value["data"]["items"][0]["clientTransport"],
            "clientIp": value["data"]["items"][0]["clientIp"],
            "userAgent": value["data"]["items"][0]["userAgent"],
            "providerErrorCode": value["data"]["items"][0]["providerErrorCode"],
            "upstreamSendState": value["data"]["items"][0]["upstreamSendState"],
            "rawUpstreamError": value["data"]["items"][0]["rawUpstreamError"],
            "continuationUnavailableReason": value["data"]["items"][0]["metadata"]["continuationUnavailableReason"],
            "upstreamConnectionExitReason": value["data"]["items"][0]["metadata"]["upstreamConnectionExitReason"],
            "upstreamConnectionAgeMs": value["data"]["items"][0]["metadata"]["upstreamConnectionAgeMs"],
        }),
        serde_json::json!({
            "provider": "openai",
            "authenticationKind": "api_key",
            "kind": "model_request",
            "accountId": "acct_err",
            "accountLabel": "err@example.invalid",
            "accountPlanType": "pro",
            "clientStatusCode": 502,
            "upstreamStatusCode": 429,
            "route": "/v1/responses",
            "requestedModel": "gpt-5.4",
            "clientTransport": "http_sse",
            "clientIp": "203.0.113.8",
            "userAgent": "codex-cli/0.144.0",
            "providerErrorCode": "upstream",
            "upstreamSendState": "sent",
            "rawUpstreamError": "{\"error\":{\"code\":\"upstream\",\"message\":\"raw upstream marker\"}}",
            "continuationUnavailableReason": "reused_connection_lost",
            "upstreamConnectionExitReason": "tcp_reset",
            "upstreamConnectionAgeMs": 12000,
        })
    );
}

#[tokio::test]
async fn diagnostics_should_keep_stable_key_and_display_name_contract() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use gateway_admin::model::observability::{CostCoverage, DiagnosticObservation};
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    fixture
        .diagnostics
        .lock()
        .expect("diagnostics")
        .push(DiagnosticObservation {
            account_plan_type_display: None,
            key: "acct_diag".to_owned(),
            name: "Synthetic account".to_owned(),
            account_email: Some("diag@example.invalid".to_owned()),
            providers: vec!["openai".to_owned()],
            platform_icon: Some("Adobe".to_owned()),
            account_authentication_kind: Some("oauth".to_owned()),
            account_plan_type: Some("pro".to_owned()),
            retried_request_count: 0,
            request_count: 2,
            success_count: 2,
            failure_count: 0,
            attempt_count: 2,
            total_tokens: 200,
            average_latency_ms: Some(100),
            latency_p95_ms: Some(3800),
            first_token_p95_ms: Some(1200),
            cancelled_count: 0,
            incomplete_count: 0,
            caller_error_count: 0,
            retry_count: 0,
            cost_coverage: CostCoverage::default(),
            costs: Vec::new(),
        });
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/usage/insights/diagnostics?dimension=account")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_diagnostics_snapshot")
                .body(Body::empty())
                .expect("diagnostics request"),
        )
        .await
        .expect("diagnostics response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("diagnostics body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("diagnostics JSON");
    assert_eq!(
        (
            &value["data"]["items"][0]["key"],
            &value["data"]["items"][0]["name"],
            &value["data"]["items"][0]["accountEmail"],
            &value["data"]["items"][0]["latencyP95Ms"],
            &value["data"]["dimension"],
        ),
        (
            &serde_json::json!("acct_diag"),
            &serde_json::json!("Synthetic account"),
            &serde_json::json!("diag@example.invalid"),
            &serde_json::json!(3800),
            &serde_json::json!("account"),
        )
    );
    assert_eq!(value["data"]["currentPage"], 1);
    assert_eq!(value["data"]["pageSize"], 100);
    assert_eq!(value["data"]["hasMore"], false);
    assert_eq!(value["data"]["items"][0]["accountPlanType"], "pro");
    assert_eq!(value["data"]["items"][0]["authenticationKind"], "oauth");
    assert_eq!(value["data"]["items"][0]["accountPlanTypeDisplay"], "Pro");
}

#[tokio::test]
async fn key_model_diagnostics_require_admin_and_project_pagination_and_cost_coverage() {
    use crate::admin::{AdminTestFixture, AdminTestState};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use gateway_admin::model::observability::{CostCoverage, CurrencyCost, DiagnosticObservation};
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    fixture
        .diagnostics
        .lock()
        .unwrap()
        .extend((0..3).map(|index| DiagnosticObservation {
            account_plan_type_display: None,
            key: serde_json::json!(["key_synthetic", format!("model-{index}")]).to_string(),
            name: format!("Named Key → model-{index}"),
            account_email: None,
            providers: vec![],
            platform_icon: None,
            account_authentication_kind: None,
            account_plan_type: None,
            retried_request_count: 0,
            request_count: 3 - index,
            success_count: 3 - index,
            failure_count: 0,
            attempt_count: 3 - index,
            total_tokens: 10,
            average_latency_ms: None,
            latency_p95_ms: None,
            first_token_p95_ms: None,
            cancelled_count: 0,
            incomplete_count: 0,
            caller_error_count: 0,
            retry_count: 0,
            cost_coverage: CostCoverage {
                unavailable_count: 1,
                ..Default::default()
            },
            costs: vec![CurrencyCost {
                currency: "USD".to_owned(),
                amount: "0.1234567891".parse().unwrap(),
            }],
        }));
    let app = observability::router::<AdminTestState>().with_state(fixture.state());
    let uri = "/api/admin/usage/insights/diagnostics?dimension=keyModel&currentPage=2&pageSize=1";
    let unauthorized = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_key_model_diagnostics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let data = &value["data"];
    assert_eq!(data["dimension"], "keyModel");
    assert_eq!(data["currentPage"], 2);
    assert_eq!(data["pageSize"], 1);
    assert_eq!(data["hasMore"], true);
    assert_eq!(data["items"].as_array().unwrap().len(), 1);
    assert_eq!(data["items"][0]["name"], "Named Key → model-1");
    assert_eq!(data["items"][0]["requestShare"], 2.0 / 6.0);
    assert!(data["items"][0]["accountPlanType"].is_null());
    assert_eq!(data["items"][0]["estimatedCost"], "0.1234567891");
    assert_eq!(data["items"][0]["costIncomplete"], true);
    for query in [
        "dimension=keyModel&currentPage=0",
        "dimension=keyModel&pageSize=101",
        "dimension=model&pageSize=1",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/admin/usage/insights/diagnostics?{query}"))
                    .header(header::COOKIE, "cpr_admin_session=valid-session")
                    .header("x-request-id", "req_invalid_key_model_diagnostics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

pub(super) fn usage_record_with_account(
    id: &str,
    account_id: &str,
    name: &str,
    email: &str,
    authentication_kind: &str,
    started_at: chrono::DateTime<chrono::Utc>,
) -> gateway_admin::model::observability::UsageRecord {
    use gateway_admin::model::observability::{RequestOutcome, UsageRecord};

    UsageRecord {
        upstream_error: None,
        websocket_close_code: None,
        continuation_unavailable_reason: None,
        upstream_connection_exit_reason: None,
        recovered: false,
        client_api_key_name: Some("test-client".to_owned()),
        id: id.to_owned(),
        client_api_key_ref: "key_detail".to_owned(),
        config_revision: 1,
        routing_scope: "all".to_owned(),
        routing_group_refs: Vec::new(),
        routing_group_names_snapshot: Vec::new(),
        protocol: "openai".to_owned(),
        operation: "responses".to_owned(),
        endpoint: "/v1/responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model_id: Some("coding".to_owned()),
        provider_kind: Some("openai".to_owned()),
        provider_account_ref: Some(account_id.to_owned()),
        provider_account_name: Some(name.to_owned()),
        provider_account_email: Some(email.to_owned()),
        provider_account_authentication_kind: Some(authentication_kind.to_owned()),
        upstream_model_id: Some("upstream-model".to_owned()),
        upstream_transport: Some("http_sse".to_owned()),
        http_version: Some("h2".to_owned()),
        websocket_pool: None,
        service_tier: None,
        provider_metadata_json: None,
        attempt_count: 1,
        upstream_send_state: "sent".to_owned(),
        downstream_committed_at: Some(started_at),
        outcome: RequestOutcome::Succeeded,
        client_status_code: Some(200),
        upstream_status_code: Some(200),
        client_response_id: None,
        upstream_request_id: None,
        upstream_response_id: None,
        error_kind: None,
        provider_error_code: None,
        error_message: None,
        retry_after_ms: None,
        input_tokens: Some(1),
        output_tokens: Some(1),
        cached_tokens: Some(0),
        cache_write_tokens: Some(0),
        reasoning_tokens: Some(0),
        image_input_tokens: Some(0),
        image_output_tokens: Some(0),
        total_tokens: Some(2),
        cost_source: "unavailable".to_owned(),
        cost_amount: None,
        cost_currency: None,
        billing: None,
        transport_decision_wait_ms: None,
        connect_ms: None,
        headers_ms: None,
        first_event_ms: None,
        first_reasoning_ms: None,
        first_text_ms: None,
        first_token_ms: None,
        provider_processing_ms: None,
        upstream_response_ms: None,
        upstream_timing: Default::default(),
        latency_ms: None,
        admission_decision_ms: None,
        account_selection_wait_ms: None,
        capacity_used_slots: None,
        capacity_total_slots: None,
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        effective_reasoning_effort: None,
        reasoning_preset: None,
        request_kind: None,
        subagent_kind: None,
        compact: false,
        image_generation_requested: false,
        image_generation_succeeded: None,
        started_at,
        deadline_at: started_at + chrono::Duration::seconds(30),
        completed_at: Some(started_at),
    }
}

#[tokio::test]
async fn usage_route_should_forward_a_bounded_unknown_outcome_filter() {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/usage/records?outcome=provider_future_state")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_usage_other_outcome")
                .body(Body::empty())
                .expect("usage request"),
        )
        .await
        .expect("usage response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn usage_route_should_expose_table_facts_without_detail_payload() {
    use std::str::FromStr as _;

    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::Utc;
    use gateway_admin::model::observability::{
        CalculatedBillingBreakdown, CurrencyCost, DecimalAmount, UsageBilling, UsageListRecord,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    use crate::admin::{AdminTestFixture, AdminTestState};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let usd = |amount: &str| CurrencyCost {
        currency: "USD".to_owned(),
        amount: DecimalAmount::from_str(amount).expect("USD amount"),
    };
    fixture
        .usage_records
        .lock()
        .expect("usage records")
        .push(UsageListRecord {
            rate_limit_headers: None,
            quota_credits_used: false,
            platform_icon: None,
            client_status_code: Default::default(),
            has_upstream_error: Default::default(),
            upstream_status_code: Default::default(),
            error_kind: None,
            websocket_close_code: None,
            continuation_unavailable_reason: None,
            upstream_connection_exit_reason: None,
            recovered: false,
            upstream_error_message: None,
            retry_after_ms: None,
            error_code: None,
            error_message: None,
            outcome: gateway_admin::model::observability::RequestOutcome::Succeeded,
            client_api_key_name: Some("test-client".to_owned()),
            id: "request_endpoint".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            client_transport: "websocket".to_owned(),
            requested_model_id: Some("grok-4.5".to_owned()),
            provider_kind: Some("xai".to_owned()),
            provider_account_ref: Some("acct_snapshot".to_owned()),
            provider_account_name: Some("Snapshot Alpha".to_owned()),
            provider_account_email: Some("alpha@example.invalid".to_owned()),
            provider_account_custom_name: Some("Current custom name".to_owned()),
            provider_account_plan_type: Some("pro".to_owned()),
            provider_account_plan_type_display: None,
            provider_account_authentication_kind: Some("oauth".to_owned()),
            upstream_model_id: Some("grok-4.5".to_owned()),
            upstream_transport: Some("http_sse".to_owned()),
            turn_state_summary_json: Some(
                serde_json::json!({
                    "injected": true, "preview": "syntheti...-state", "chars": 332,
                    "returnedChars": 356, "returnedSame": false, "transport": "http_sse",
                    "injectedState": "sensitive-should-not-appear"
                })
                .to_string(),
            ),
            service_tier: Some("default".to_owned()),
            input_tokens: Some(1),
            output_tokens: Some(1),
            cached_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            image_input_tokens: Some(31),
            image_output_tokens: Some(9),
            total_tokens: Some(2),
            cost_source: "unavailable".to_owned(),
            cost_amount: None,
            cost_currency: None,
            billing: Some(UsageBilling::Calculated(Box::new(
                CalculatedBillingBreakdown {
                    image: None,
                    custom_multiplier_bps: 10_000,
                    long_context_billing_applied: true,
                    input_amount: usd("0.03"),
                    output_amount: usd("0.07"),
                    cache_read_amount: usd("0.00"),
                    cache_write_amount: usd("0.00"),
                    standard_amount: usd("0.10"),
                    total_amount: usd("0.10"),
                    input_price_per_million: usd("10.0000"),
                    output_price_per_million: usd("60.0000"),
                    cache_read_price_per_million: usd("1.0000"),
                    cache_write_price_per_million: usd("12.5000"),
                    service_tier: Some("default".to_owned()),
                    multiplier_percent: 100,
                },
            ))),
            transport_decision_wait_ms: Some(4),
            connect_ms: Some(5),
            headers_ms: Some(7),
            first_event_ms: Some(17),
            first_reasoning_ms: Some(18),
            first_text_ms: Some(19),
            first_token_ms: Some(20),
            provider_processing_ms: Some(21),
            upstream_response_ms: Some(25),
            upstream_timing: Default::default(),
            latency_ms: Some(31),
            admission_decision_ms: Some(1),
            account_selection_wait_ms: Some(2),
            capacity_used_slots: Some(3),
            capacity_total_slots: Some(8),
            client_ip: Some("192.0.2.10".to_owned()),
            user_agent: Some("codex-cli/1.0".to_owned()),
            reasoning_effort: Some("max".to_owned()),
            effective_reasoning_effort: Some("xhigh".to_owned()),
            reasoning_preset: Some("ultra".to_owned()),
            subagent_kind: Some("worker".to_owned()),
            compact: true,
            started_at: Utc::now(),
        });
    {
        let mut records = fixture.usage_records.lock().expect("usage records");
        for source in ["calculated", "provider_reported"] {
            let mut image = records[0].clone();
            image.id = format!("image_{source}");
            image.endpoint = "/v1/images/generations".to_owned();
            image.provider_kind = Some("openai".to_owned());
            image.requested_model_id = Some("gpt-image-2".to_owned());
            image.upstream_model_id = None;
            image.billing = Some(UsageBilling::Total {
                source: source.to_owned(),
                total: usd("0.00696"),
            });
            records.push(image);
        }
        let mut failed = records[0].clone();
        failed.id = "final_error_summary".to_owned();
        failed.outcome = gateway_admin::model::observability::RequestOutcome::Failed;
        failed.error_code = Some("rate_limit".to_owned());
        failed.error_message = Some("Final upstream failure".to_owned());
        failed.upstream_error_message = Some("Retry once capacity is available.".to_owned());
        failed.retry_after_ms = Some(30_000);
        records.push(failed);
        let mut local = records[0].clone();
        local.id = "local_count".to_owned();
        local.endpoint = "/v1/messages/count_tokens".to_owned();
        local.provider_kind = Some("openai".to_owned());
        local.upstream_transport = Some("local_tokenizer".to_owned());
        local.cost_source = "not_billable".to_owned();
        local.billing = None;
        records.push(local);
    }
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/usage/records")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_usage_endpoint")
                .body(Body::empty())
                .expect("usage request"),
        )
        .await
        .expect("usage response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("usage response body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("usage response JSON");

    assert_eq!(value["data"]["items"][0]["accountPlanType"], "pro");
    let local = &value["data"]["items"][4];
    assert_eq!(local["upstreamTransport"], "local_tokenizer");
    assert!(local["billing"].is_null());
    assert_eq!(
        local["costCoverage"],
        serde_json::json!({"known":0,"partial":0,"unknown":0,"notBillable":1})
    );
    assert_eq!(value["data"]["items"][3]["costCoverage"]["notBillable"], 0);
    assert!(value["data"]["items"][0]["errorCode"].is_null());
    assert_eq!(value["data"]["items"][3]["errorCode"], "rate_limit");
    assert_eq!(
        value["data"]["items"][3]["upstreamErrorMessage"],
        "Retry once capacity is available."
    );
    assert_eq!(value["data"]["items"][3]["retryAfterMs"], 30_000);
    assert_eq!(
        value["data"]["items"][3]["errorMessage"],
        "Final upstream failure"
    );
    assert_eq!(value["data"]["items"][0]["accountPlanTypeDisplay"], "Pro");

    assert_eq!(
        value["data"]["items"][0]["billing"]["inputPriceDisplay"],
        "$10 / 1M Token"
    );
    assert_eq!(
        value["data"]["items"][0]["billing"]["outputPriceDisplay"],
        "$60 / 1M Token"
    );
    assert_eq!(
        value["data"]["items"][0]["billing"]["cacheWritePriceDisplay"],
        "$12.5 / 1M Token"
    );
    assert_eq!(
        value["data"]["items"][0]["billing"]["serviceTierDisplay"],
        "Standard"
    );
    assert_eq!(
        value["data"]["items"][0]["billing"]["longContextBillingApplied"],
        true
    );
    assert_eq!(value["data"]["items"][0]["clientApiKeyName"], "test-client");

    assert_eq!(
        serde_json::json!({
            "route": value["data"]["items"][0]["route"],
            "serviceTier": value["data"]["items"][0]["serviceTier"],
            "accountId": value["data"]["items"][0]["accountId"],
            "accountName": value["data"]["items"][0]["accountName"],
            "accountEmail": value["data"]["items"][0]["accountEmail"],
            "accountCustomName": value["data"]["items"][0]["accountCustomName"],
            "authenticationKind": value["data"]["items"][0]["authenticationKind"],
            "imageInputTokens": value["data"]["items"][0]["tokenDetails"]["imageInputTokens"],
            "imageOutputTokens": value["data"]["items"][0]["tokenDetails"]["imageOutputTokens"],
            "requestedModel": value["data"]["items"][0]["requestedModel"],
            "upstreamModel": value["data"]["items"][0]["upstreamModel"],
            "reasoningEffort": value["data"]["items"][0]["reasoningEffort"],
            "reasoningPreset": value["data"]["items"][0]["reasoningPreset"],
            "subagentKind": value["data"]["items"][0]["subagentKind"],
            "compact": value["data"]["items"][0]["compact"],
            "clientTransport": value["data"]["items"][0]["clientTransport"],
            "upstreamTransport": value["data"]["items"][0]["upstreamTransport"],
            "latencyDetails": value["data"]["items"][0]["latencyDetails"],
            "firstTokenLatencyMs": value["data"]["items"][0]["firstTokenLatencyMs"],
            "latencyMs": value["data"]["items"][0]["latencyMs"],
            "clientIp": value["data"]["items"][0]["clientIp"],
            "userAgent": value["data"]["items"][0]["userAgent"],
        }),
        serde_json::json!({
            "route": "/v1/responses",
            "serviceTier": "default",
            "accountId": "acct_snapshot",
            "accountName": "Snapshot Alpha",
            "accountEmail": "alpha@example.invalid",
            "accountCustomName": "Current custom name",
            "authenticationKind": "oauth",
            "imageInputTokens": 31,
            "imageOutputTokens": 9,
            "requestedModel": "grok-4.5",
            "upstreamModel": "grok-4.5",
            "reasoningEffort": "max",
            "reasoningPreset": "ultra",
            "subagentKind": "worker",
            "compact": true,
            "clientTransport": "websocket",
            "upstreamTransport": "http_sse",
            "latencyDetails": {
                "upstreamResponseMs": 25,
                "admissionDecisionMs": 1,
                "accountSelectionWaitMs": 2,
                "capacityUsedSlots": 3,
                "capacityTotalSlots": 8,
                "transportDecisionWaitMs": 4,
                "wsConnectMs": 5,
                "upstreamHeadersMs": 7,
                "firstEventMs": 17,
                "firstReasoningMs": 18,
                "firstTextMs": 19,
                "firstTokenMs": 20,
                "openaiProcessingMs": 21,
            },
            "firstTokenLatencyMs": 20,
            "latencyMs": 31,
            "clientIp": "192.0.2.10",
            "userAgent": "codex-cli/1.0",
        })
    );
    assert!(value["data"]["items"][0].get("metadata").is_none());
    assert_eq!(value["data"]["items"][0]["turnState"]["chars"], 332);
    assert_eq!(value["data"]["items"][0]["turnState"]["returnedChars"], 356);
    assert!(
        value["data"]["items"][0]["turnState"]
            .get("injectedState")
            .is_none()
    );
    assert!(!value.to_string().contains("sensitive-should-not-appear"));
    assert_eq!(
        value["data"]["items"][1]["billing"]["totalAmountDisplay"],
        "≈ $0.007"
    );
    assert_eq!(
        value["data"]["items"][2]["billing"]["totalAmountDisplay"],
        "$0.007"
    );
}
#[tokio::test]
async fn usage_card_routes_return_only_the_selected_metric_and_validate_options() {
    use crate::admin::{AdminTestFixture, AdminTestState};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use chrono::Duration;
    use gateway_admin::model::observability::{
        AttemptMetrics, CurrencyCost, Granularity, LatencyPercentiles, PercentileMilliseconds,
        RequestMetricPoint, RequestMetrics, TimeRange, UsageConcurrencyPoint, UsageOverview,
    };
    use gateway_api::admin::observability;
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let now = Utc::now();
    let range = TimeRange::new(now - Duration::minutes(15), now).unwrap();
    let metrics = RequestMetrics {
        request_count: 10,
        success_count: 8,
        failure_count: 2,
        latency_percentiles: LatencyPercentiles {
            p95_ms: Some(PercentileMilliseconds::new(43.5).unwrap()),
            ..Default::default()
        },
        first_token_latency_percentiles: LatencyPercentiles {
            p95_ms: Some(PercentileMilliseconds::new(17.25).unwrap()),
            ..Default::default()
        },
        output_throughput_p50: Some(22),
        ..Default::default()
    };
    {
        let overview = UsageOverview {
            analytics: Default::default(),
            range,
            requests: metrics.clone(),
            attempts: AttemptMetrics {
                costs: vec![CurrencyCost {
                    currency: "USD".into(),
                    amount: "12.5".parse().unwrap(),
                }],
                ..Default::default()
            },
            providers: Vec::new(),
        };
        let trend = vec![RequestMetricPoint {
            bucket_start: range.start,
            granularity: Granularity::FifteenMinutes,
            metrics,
            cost_coverage: Default::default(),
            costs: Vec::new(),
        }];
        let concurrency = vec![UsageConcurrencyPoint {
            bucket_start: range.start,
            average_concurrency: 1.25,
            peak_concurrency: 3,
        }];
        *fixture.metric_observation.lock().unwrap() = Some(
            gateway_admin::model::observability::UsageInsightsObservation {
                costs: Vec::new(),
                overview,
                trend,
                concurrency,
            },
        );
    }
    let router = observability::router::<AdminTestState>().with_state(fixture.state());
    for (path, metric, field, expected) in [
        ("health", "health", "totalRequests", json!(10)),
        (
            "performance?metric=latency",
            "latency",
            "p95Ms",
            json!(43.5),
        ),
        (
            "performance?metric=firstToken",
            "firstToken",
            "p95Ms",
            json!(17.25),
        ),
        (
            "performance?metric=throughput",
            "throughput",
            "p50",
            json!(22),
        ),
        (
            "performance?metric=load",
            "load",
            "peakConcurrency",
            json!(3),
        ),
        ("cost?metric=cost", "cost", "estimatedCost", json!("12.5")),
        (
            "cost?metric=savings",
            "savings",
            "estimatedCost",
            json!("12.5"),
        ),
        ("cost?metric=cache", "cache", "estimatedCost", json!("12.5")),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/admin/usage/insights/{path}"))
                    .header(header::COOKIE, "cpr_admin_session=valid-session")
                    .header("x-request-id", "req_usage_card_metric")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, StatusCode::OK, "{path}: {value}");
        let result = &value["data"];
        assert_eq!(result["metric"], metric);
        assert_eq!(result.as_object().unwrap().len(), 4);
        assert!(result["analytics"].is_object());
        let data = &result["data"];
        if metric == "health" {
            assert_eq!(data[field], expected);
        } else {
            assert_eq!(data["summary"][field], expected, "{path}");
            assert_eq!(data["points"][0]["requestCount"], 10);
            assert_eq!(data.as_object().unwrap().len(), 2);
        }
    }
    for path in [
        "health",
        "performance?metric=latency",
        "performance?metric=scheduling",
        "cost?metric=cost",
    ] {
        let separator = if path.contains('?') { '&' } else { '?' };
        let start = range
            .start
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let end = range
            .end
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let uri: axum::http::Uri = format!("/api/admin/usage/insights/{path}{separator}provider=openai&accountId=acct-metric&clientApiKeyId=key-metric&accountIds=a,b&upstreamMode=codex&clientStatusCode=200&statusCode=200&attemptIndex=1&minLatencyMs=12&startTime={start}&endTime={end}")
            .parse().unwrap();
        if path.starts_with("performance") {
            axum::extract::Query::<
                observability::UsageMetricQuery<observability::UsagePerformanceMetricKind>,
            >::try_from_uri(&uri)
            .unwrap_or_else(|error| panic!("metric query: {error}"));
        }
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::COOKIE, "cpr_admin_session=valid-session")
                    .header("x-request-id", "req_usage_card_filters")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        let (observed_range, filter) = fixture.metric_query.lock().unwrap().clone().unwrap();
        assert_eq!(observed_range, range);
        assert_eq!(filter.provider_kind.as_deref(), Some("openai"));
        assert_eq!(filter.provider_account_ref.as_deref(), Some("acct-metric"));
        assert_eq!(filter.client_api_key_ref.as_deref(), Some("key-metric"));
        assert_eq!(filter.details.account_ids, ["a", "b"]);
        assert_eq!(filter.details.client_status_code, Some(200));
        assert_eq!(filter.details.min_latency_ms, Some(12));
        assert_eq!(filter.status_code, Some(200));
        assert_eq!(filter.attempt_index, Some(1));
    }
    for path in [
        "performance",
        "cost",
        "performance?metric=cost",
        "cost?metric=load",
        "health?metric=load",
        "performance?metric=unknown",
        "cost?metric=cache&status=error",
        "performance?metric=latency&statusCode=oops",
        "performance?metric=latency&attemptIndex=0",
        "performance?metric=load&minLatencyMs=-1",
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/admin/usage/insights/{path}"))
                    .header(header::COOKIE, "cpr_admin_session=valid-session")
                    .header("x-request-id", "req_usage_card_metric")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test]
async fn live_queues_require_admin_and_reject_invalid_or_unbounded_queries() {
    use crate::admin::AdminTestFixture;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let app = gateway_api::admin::router().with_state(fixture.state());
    let query = async |body: serde_json::Value, authenticated: bool| {
        let mut req = Request::post("/api/admin/queues")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-request-id", "queue-query");
        if authenticated {
            req = req.header(header::COOKIE, "cpr_admin_session=valid-session");
        }
        app.clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap()
    };
    let valid = json!({"accountIds":["acct_b","acct_a"],"clientKeyIds":["key-1"]});
    assert_eq!(
        query(valid.clone(), false).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let mut unknown = valid.clone();
    unknown["extra"] = json!(1);
    assert_eq!(
        query(unknown, true).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let page = json!({"clientKeyIds": (0..200).map(|n| format!("key-{n}")).collect::<Vec<_>>()});
    assert_eq!(query(page, true).await.status(), StatusCode::OK);
    for body in [
        json!({}),
        json!({"accountIds":["invalid"]}),
        json!({"clientKeyIds":[""]}),
        json!({"accountIds":["acct_a"],"clientKeyIds":vec!["key";200]}),
    ] {
        assert_eq!(query(body, true).await.status(), StatusCode::BAD_REQUEST);
    }
    let response = query(valid, true).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let data = &body["data"];
    assert_eq!(
        data["accounts"][0],
        json!({"accountId":"acct_b","ordinary":{"inFlight":null,"waiting":2},"reserved":{"inFlight":null,"waiting":0}})
    );
    assert_eq!(data["accounts"][1]["accountId"], "acct_a");
    assert_eq!(
        data["clientKeys"],
        json!([{"clientKeyId":"key-1","waiting":null,"inFlight":null}])
    );
}
