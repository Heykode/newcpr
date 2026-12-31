mod analytics_cache;
mod errors;
mod replay;

use std::{
    str::FromStr as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration as StdDuration,
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike as _, Utc};

use gateway_admin::{
    AdminServices,
    model::{
        MutationContext, PageSize, Revision,
        observability::{
            AccountPoolMetrics, AttemptMetrics, CostCoverage, CurrencyCost, DashboardAccountUsage,
            DashboardObservation, DashboardRuntimeSlots, DiagnosticDimension,
            DiagnosticObservation, DiagnosticObservationPage, DiagnosticPageQuery, Granularity,
            HealthStatus, LatencyPercentiles, OpsErrorPage, OpsErrorQuery, PercentileMilliseconds,
            RequestMetricPoint, RequestMetrics, TimeRange, TrendKind, UsageBilling, UsageDetail,
            UsageFilter, UsageListRecord, UsageOverview, UsagePage, UsageQuery, china_day_start,
        },
        settings::{
            AdminApiKey, AdminApiKeyMutation, ReplaceRuntimeSettings, RotationStrategy,
            RuntimeSettings,
        },
    },
    ports::store::{AdminStoreResult, ObservabilityStore, SettingsStore},
};

#[tokio::test]
async fn usage_history_preserves_observed_subscription_description_over_current_plan_label() {
    let now = Utc::now();
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    let mut record = total_record(
        "request_historical_description",
        Some("antigravity"),
        "unavailable",
        now,
    );
    record.provider_account_plan_type = Some("google-ai-pro".to_owned());
    record.provider_account_plan_type_display =
        Some("Historical subscription description".to_owned());
    store.replace_usage_records(vec![record]);
    let services = observability_services_with_calculated_billing(store).await;
    let page = services
        .observability()
        .usage_records(usage_query(now))
        .await
        .unwrap();
    assert_eq!(
        page.items[0].provider_account_plan_type.as_deref(),
        Some("google-ai-pro")
    );
    assert_eq!(
        page.items[0].provider_account_plan_type_display.as_deref(),
        Some("Historical subscription description")
    );
}

#[test]
fn external_observability_range_accepts_exactly_366_days() {
    let end = Utc::now();
    let range = TimeRange::new(end - Duration::days(366), end)
        .expect("366-day external range should be accepted");
    assert_eq!(range.end, end);
}

#[tokio::test]
async fn key_model_pages_preserve_store_order_and_partial_exact_costs() {
    let now = Utc::now();
    let range = TimeRange::new(now - Duration::hours(1), now).unwrap();
    let store = Arc::new(FixtureObservabilityStore::new(range));
    let mut known = diagnostic("key-a/model-a", 10);
    known.costs = vec![CurrencyCost {
        currency: "USD".to_owned(),
        amount: "0.1234567891".parse().unwrap(),
    }];
    known.cost_coverage.unavailable_count = 1;
    let mut risky = diagnostic("key-b/model-b", 2);
    risky.failure_count = 2;
    risky.success_count = 0;
    store.replace_diagnostics(vec![known, risky, diagnostic("key-c/model-c", 1)]);
    let services = observability_services_with_calculated_billing(store).await;
    let result = services
        .observability()
        .diagnostics(
            range,
            UsageFilter::default(),
            DiagnosticDimension::KeyModel,
            Some(DiagnosticPageQuery {
                current_page: 1,
                page_size: PageSize::new(2).unwrap(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        (result.current_page, result.page_size, result.has_more),
        (1, 2, true)
    );
    assert_eq!(result.items[0].key, "key-a/model-a");
    assert_eq!(result.items[1].key, "key-b/model-b");
    assert_eq!(result.items[0].request_share, 10.0 / 13.0);
    assert_eq!(result.items[1].request_share, 2.0 / 13.0);
    assert_eq!(
        result.items[0].estimated_cost.as_ref().unwrap().as_str(),
        "0.1234567891"
    );
    assert!(result.items[0].cost_incomplete);
    assert_eq!(result.items[1].estimated_cost, None);
    let tail = services
        .observability()
        .diagnostics(
            range,
            UsageFilter::default(),
            DiagnosticDimension::KeyModel,
            Some(DiagnosticPageQuery {
                current_page: 2,
                page_size: PageSize::new(2).unwrap(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(tail.items.len(), 1);
    assert_eq!(tail.items[0].key, "key-c/model-c");
    assert_eq!(tail.items[0].request_share, 1.0 / 13.0);
    assert!(!tail.has_more);
}

#[tokio::test]
async fn diagnostics_use_full_denominator_and_count_retried_requests_once() {
    let now = Utc::now();
    let range = observation_range(now);
    let store = Arc::new(FixtureObservabilityStore::new(range));
    let mut items: Vec<_> = (0..101)
        .map(|i| diagnostic(&format!("model-{i}"), 2))
        .collect();
    items[0].retry_count = 5;
    items[0].retried_request_count = 1;
    items[0].attempt_count = 7;
    store.replace_diagnostics(items);
    let services = observability_services_with_calculated_billing(store).await;
    let result = services
        .observability()
        .diagnostics(
            range,
            UsageFilter::default(),
            DiagnosticDimension::Model,
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.items.len(), 100);
    assert!(
        result
            .items
            .iter()
            .all(|item| item.request_share == 2.0 / 202.0)
    );
    let retried = result
        .items
        .iter()
        .find(|item| item.key == "model-0")
        .unwrap();
    assert_eq!(retried.retry_count, 5);
    assert_eq!(retried.retry_rate, 0.5);
    assert_eq!(retried.account_plan_type, None);
    assert_eq!(retried.account_plan_type_display, None);
}

#[tokio::test]
async fn usage_records_enrich_current_plan_without_requiring_billing() {
    let now = Utc::now();
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    let mut known = total_record("request_plan", Some("openai"), "unavailable", now);
    known.billing = None;
    known.provider_account_plan_type = Some("pro".to_owned());
    known.provider_account_custom_name = Some("custom name".to_owned());
    let unknown = total_record("request_unknown_plan", Some("openai"), "unavailable", now);
    store.replace_usage_records(vec![known, unknown]);
    let services = observability_services_with_calculated_billing(store).await;
    let page = services
        .observability()
        .usage_records(usage_query(now))
        .await
        .unwrap();
    assert_eq!(
        page.items[0].provider_account_plan_type.as_deref(),
        Some("pro")
    );
    assert_eq!(
        page.items[0].provider_account_plan_type_display.as_deref(),
        Some("Pro")
    );
    assert_eq!(
        page.items[0].provider_account_custom_name.as_deref(),
        Some("custom name")
    );
    assert_eq!(page.items[1].provider_account_plan_type_display, None);
}

#[test]
fn external_observability_range_rejects_over_366_days_and_reversed_range() {
    let end = Utc::now();
    assert!(TimeRange::new(end - Duration::days(367), end).is_err());
    assert!(TimeRange::new(end, end).is_err());
    assert!(TimeRange::new(end + Duration::seconds(1), end).is_err());
}

#[tokio::test]
async fn dashboard_comparison_loads_yesterday_outside_the_selected_today_range() {
    let now = DateTime::parse_from_rfc3339("2026-10-18T04:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let today = china_day_start(now);
    let range = TimeRange::new(today, now).unwrap();
    let store = Arc::new(FixtureObservabilityStore::new(range));
    store.replace_trend(vec![
        health_metric_point(
            today - Duration::days(1) - Duration::minutes(15),
            RequestMetrics {
                request_count: 999,
                ..Default::default()
            },
        ),
        health_metric_point(
            today - Duration::days(1),
            RequestMetrics {
                request_count: 7,
                input_tokens: 100,
                cached_tokens: 40,
                total_tokens: 120,
                ..Default::default()
            },
        ),
        health_metric_point(
            today,
            RequestMetrics {
                request_count: 2,
                input_tokens: 50,
                cached_tokens: 10,
                total_tokens: 60,
                ..Default::default()
            },
        ),
    ]);
    let services = observability_services(store).await;
    let summary = services
        .observability()
        .dashboard_summary(range, TrendKind::Usage)
        .await
        .unwrap();
    assert_eq!(summary.today.request_count, 2);
    assert_eq!(summary.yesterday.request_count, 7);
    assert_eq!(summary.yesterday.total_tokens, 120);
    assert_eq!(summary.yesterday.observed_cached_token_rate, Some(0.4));
}

#[tokio::test]
async fn health_timeline_should_keep_exactly_china_day_quarter_hour_slots() {
    let now = Utc::now();
    let day_start = china_day_start(now);
    let current_slot = quarter_hour_start(now);
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    store.replace_trend(vec![
        health_metric_point(
            day_start - Duration::minutes(15),
            RequestMetrics {
                success_count: 100,
                ..RequestMetrics::default()
            },
        ),
        health_metric_point(
            current_slot,
            RequestMetrics {
                success_count: 2,
                ..RequestMetrics::default()
            },
        ),
        health_metric_point(
            current_slot + Duration::minutes(15),
            RequestMetrics {
                success_count: 100,
                ..RequestMetrics::default()
            },
        ),
    ]);
    let services = observability_services(store).await;

    let timeline = services
        .observability()
        .dashboard_summary(observation_range(now), TrendKind::Usage)
        .await
        .expect("dashboard summary")
        .health_timeline;

    assert_eq!(timeline.points.len(), 96);
    assert_eq!(
        timeline.points.first().map(|point| point.bucket_start),
        Some(day_start)
    );
    assert_eq!(
        timeline.points.last().map(|point| point.bucket_start),
        Some(day_start + Duration::minutes(95 * 15))
    );
    assert_eq!(timeline.success_requests, 2);
    assert_eq!(
        timeline
            .points
            .iter()
            .find(|point| point.bucket_start == current_slot)
            .map(|point| point.status),
        Some(HealthStatus::LowSample)
    );
    assert!(timeline.points.iter().all(|point| {
        point.bucket_start <= quarter_hour_start(Utc::now())
            || (point.status == HealthStatus::Future && point.success_requests == 0)
    }));
}

#[tokio::test]
async fn dashboard_uses_only_matching_observed_subscription_names() {
    use super::accounts::{FakeAccountStore, FakeProviderAdmin, empty_quota, events};

    let range = observation_range(Utc::now());
    let provider = FakeProviderAdmin::new("antigravity", events());
    let mut quota = empty_quota();
    quota.plan_type = Some("observed-tier".to_owned());
    quota.plan_type_display = Some("Team Standard".to_owned());
    provider.set_quota(quota);
    let mut store = FixtureObservabilityStore::new(range);
    for (id, plan) in [
        ("acct_matching", Some("observed-tier")),
        ("acct_missing", None),
        ("acct_different", Some("pro")),
    ] {
        store.account_usage.push(DashboardAccountUsage {
            platform_icon: None,
            account_id: id.to_owned(),
            provider_kind: "antigravity".to_owned(),
            authentication_kind: "oauth".to_owned(),
            name: id.to_owned(),
            email: None,
            plan_type: plan.map(str::to_owned),
            plan_type_display: None,
            request_count: 1,
            success_count: 1,
            input_tokens: None,
            output_tokens: None,
            cached_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            image_input_tokens: None,
            image_output_tokens: None,
            image_request_count: 0,
            image_request_failed_count: 0,
            total_tokens: None,
            cost_coverage: Default::default(),
            costs: Vec::new(),
            last_used_at: None,
            request_buckets: Vec::new(),
            quota_used_percent: None,
            quota_window: None,
            models: Vec::new(),
        });
    }
    for (id, kind) in [("acct_daily", "oauth"), ("acct_key", "api_key")] {
        store.account_usage.push(DashboardAccountUsage {
            account_id: id.into(),
            provider_kind: "xai".into(),
            authentication_kind: kind.into(),
            plan_type: None,
            ..store.account_usage[0].clone()
        });
    }
    let accounts = FakeAccountStore::new("openai", events());
    let services = super::AdminHarness::new()
        .accounts(accounts.clone())
        .observability(Arc::new(store))
        .settings(Arc::new(FixtureSettingsStore))
        .provider(provider.clone())
        .provider(FakeProviderAdmin::new("xai", events()))
        .build()
        .await;
    let summary = services
        .observability()
        .dashboard_summary(range, TrendKind::Usage)
        .await
        .expect("dashboard summary");
    let rows = summary.observation.account_usage;
    assert_eq!(rows.len(), 5);
    let usage = accounts.usage_queries.lock().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].1, ["acct_daily"]);
    assert_eq!(
        usage[0].0.end - usage[0].0.start,
        chrono::Duration::hours(24)
    );
    for row in &rows[..2] {
        assert_eq!(row.plan_type.as_deref(), Some("observed-tier"));
        assert_eq!(row.plan_type_display.as_deref(), Some("Team Standard"));
    }
    assert_eq!(rows[2].plan_type.as_deref(), Some("pro"));
    assert_eq!(rows[2].plan_type_display.as_deref(), Some("Pro"));
    let reads = provider.quota_requests();
    assert_eq!(reads.len(), 3);
    assert!(reads.iter().all(|read| !read.refresh));
}

#[tokio::test]
async fn dashboard_latency_uses_range_metrics_and_preserves_each_bucket() {
    let now = Utc::now();
    let current_slot = quarter_hour_start(now);
    let range = observation_range(now);
    let store = Arc::new(FixtureObservabilityStore::new(range));
    let p95 = |value| LatencyPercentiles {
        p95_ms: Some(PercentileMilliseconds::new(value).unwrap()),
        ..Default::default()
    };
    store.overview.lock().unwrap().requests = RequestMetrics {
        request_count: 3,
        first_token_latency_sum_ms: 300,
        first_token_latency_count: 3,
        first_token_latency_percentiles: p95(168.0),
        latency_percentiles: p95(2_800.0),
        output_throughput_p50: Some(40),
        ..Default::default()
    };
    store.replace_trend(vec![
        health_metric_point(
            current_slot - Duration::minutes(15),
            RequestMetrics {
                request_count: 2,
                first_token_latency_sum_ms: 120,
                first_token_latency_count: 2,
                first_token_latency_percentiles: p95(60.0),
                latency_percentiles: p95(1_000.0),
                output_throughput_p50: Some(40),
                ..RequestMetrics::default()
            },
        ),
        health_metric_point(
            current_slot,
            RequestMetrics {
                request_count: 1,
                first_token_latency_sum_ms: 180,
                first_token_latency_count: 1,
                first_token_latency_percentiles: p95(180.0),
                latency_percentiles: p95(3_000.0),
                output_throughput_p50: Some(10),
                ..RequestMetrics::default()
            },
        ),
    ]);
    let services = observability_services(store).await;

    let service = services.observability();
    let summary = service
        .dashboard_summary(range, TrendKind::Latency)
        .await
        .expect("dashboard summary");
    let trend = service
        .dashboard_trend(range, TrendKind::Latency)
        .await
        .unwrap();
    assert_eq!(summary.average_first_token_latency_ms, Some(100));
    assert_eq!(summary.trend, trend);
    assert_eq!(trend.kind, TrendKind::Latency);
    assert_eq!(trend.summary.first_token_p95_ms, p95(168.0).p95_ms);
    assert_eq!(trend.summary.latency_p95_ms, p95(2_800.0).p95_ms);
    assert_eq!(trend.summary.output_throughput_p50, Some(40));
    assert_eq!(
        trend.points[1].metrics.first_token_latency_percentiles,
        p95(180.0)
    );
    assert_eq!(trend.points[1].metrics.latency_percentiles, p95(3_000.0));
    assert_eq!(trend.points[1].metrics.output_throughput_p50, Some(10));
}

#[tokio::test]
async fn health_timeline_counts_incomplete_and_preserves_status_precedence() {
    let now = Utc::now();
    let current_slot = quarter_hour_start(now);
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    let services = observability_services(store.clone()).await;
    let fixtures = [
        (
            RequestMetrics {
                failure_count: 1,
                cancelled_count: 1,
                incomplete_count: 1,
                caller_error_count: 1,
                ..RequestMetrics::default()
            },
            HealthStatus::LowSample,
            Some(0.0),
        ),
        (
            RequestMetrics {
                failure_count: 3,
                ..RequestMetrics::default()
            },
            HealthStatus::Unavailable,
            Some(0.0),
        ),
        (
            RequestMetrics {
                success_count: 1,
                failure_count: 1,
                ..RequestMetrics::default()
            },
            HealthStatus::LowSample,
            Some(50.0),
        ),
        (
            RequestMetrics {
                success_count: 98,
                failure_count: 2,
                ..RequestMetrics::default()
            },
            HealthStatus::Stable,
            Some(98.0),
        ),
        (
            RequestMetrics {
                success_count: 99,
                failure_count: 1,
                ..RequestMetrics::default()
            },
            HealthStatus::Stable,
            Some(99.0),
        ),
    ];

    for (index, (metrics, expected_status, expected_reliability)) in
        fixtures.into_iter().enumerate()
    {
        store.replace_trend(vec![health_metric_point(current_slot, metrics)]);
        let range_end =
            now + Duration::seconds(i64::try_from(index).expect("fixture index fits i64") * 2);
        let timeline = services
            .observability()
            .dashboard_summary(observation_range(range_end), TrendKind::Usage)
            .await
            .expect("dashboard summary")
            .health_timeline;
        let point = timeline
            .points
            .iter()
            .find(|point| point.bucket_start == current_slot)
            .expect("current health slot");
        assert_eq!(point.status, expected_status);
        assert_eq!(point.reliability_percent, expected_reliability);
    }
}

#[tokio::test]
async fn missing_slot_detail_counts_model_limited_accounts_as_available() {
    let range = observation_range(Utc::now());
    let mut store = FixtureObservabilityStore::new(range);
    store.accounts = AccountPoolMetrics {
        total: 2,
        rate_limited: 2,
        available: 1,
        ..Default::default()
    };
    let services = observability_services(Arc::new(store)).await;
    let capacity = services
        .observability()
        .dashboard_summary(range, TrendKind::Usage)
        .await
        .unwrap()
        .capacity;
    assert_eq!(capacity.total_slots, 1);
    assert_eq!(capacity.used_slots, None);
    assert_eq!(capacity.available_slots, None);
}

#[tokio::test]
async fn dashboard_summary_should_project_rebuildable_runtime_slots() {
    let now = Utc::now();
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    store.replace_runtime_slots(Some(DashboardRuntimeSlots {
        inherited_accounts: 2,
        overridden_slots: 5,
        used_slots: Some(2),
    }));
    let services = observability_services(store).await;

    let capacity = services
        .observability()
        .dashboard_summary(observation_range(now), TrendKind::Usage)
        .await
        .expect("dashboard summary")
        .capacity;

    assert_eq!(capacity.total_slots, 7);
    assert_eq!(capacity.used_slots, Some(2));
    assert_eq!(capacity.available_slots, Some(5));
}

#[tokio::test]
async fn dashboard_summary_should_share_one_current_observation_time_across_runtime_facts() {
    let historical_end = Utc::now() - Duration::hours(1);
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(
        historical_end,
    )));
    let services = observability_services(store.clone()).await;

    services
        .observability()
        .dashboard_summary(observation_range(historical_end), TrendKind::Usage)
        .await
        .expect("dashboard summary");

    let (summary_observed_at, slots_observed_at) = store.observed_times();
    assert_eq!(summary_observed_at, slots_observed_at);
    assert!(summary_observed_at.is_some_and(|value| value > historical_end));
}

#[tokio::test]
async fn dashboard_summary_coalesces_the_same_query_without_merging_different_ranges() {
    let end_bucket = Utc::now().timestamp().div_euclid(2) * 2;
    let first_end = DateTime::from_timestamp(end_bucket, 100_000_000).expect("first end");
    let second_end = first_end;
    let first_range = TimeRange::new(china_day_start(first_end), first_end).expect("first range");
    let second_range =
        TimeRange::new(china_day_start(second_end), second_end).expect("second range");
    let store = Arc::new(FixtureObservabilityStore::new(first_range));
    store.set_dashboard_delay(StdDuration::from_millis(20));
    let services = observability_services(store.clone()).await;
    let observability = services.observability();

    let (first, second) = tokio::join!(
        observability.dashboard_summary(first_range, TrendKind::Usage),
        observability.dashboard_summary(second_range, TrendKind::Errors),
    );

    first.expect("first dashboard summary");
    second.expect("second dashboard summary");
    assert_eq!(store.dashboard_summary_calls(), 1);
}

#[tokio::test]
async fn dashboard_summary_should_reload_after_the_short_window_changes() {
    let end_bucket = Utc::now().timestamp().div_euclid(2) * 2;
    let first_end = DateTime::from_timestamp(end_bucket, 100_000_000).expect("first end");
    let second_end = first_end + Duration::seconds(2);
    let first_range = TimeRange::new(china_day_start(first_end), first_end).expect("first range");
    let second_range =
        TimeRange::new(china_day_start(second_end), second_end).expect("second range");
    let store = Arc::new(FixtureObservabilityStore::new(first_range));
    let services = observability_services(store.clone()).await;
    let observability = services.observability();

    observability
        .dashboard_summary(first_range, TrendKind::Usage)
        .await
        .expect("first dashboard summary");
    observability
        .dashboard_summary(second_range, TrendKind::Usage)
        .await
        .expect("second dashboard summary");

    assert_eq!(store.dashboard_summary_calls(), 2);
}

#[tokio::test]
async fn observability_services_should_calculate_usage_insights_and_diagnostic_shares() {
    let now = Utc::now();
    let range = observation_range(now);
    let store = Arc::new(FixtureObservabilityStore::new(range));
    let metrics = RequestMetrics {
        request_count: 10,
        success_count: 6,
        failure_count: 4,
        caller_error_count: 2,
        input_tokens: 800,
        output_tokens: 200,
        total_tokens: 1_000,
        latency_count: 5,
        admission_decision_count: 10,
        admission_decision_percentiles: LatencyPercentiles {
            p50_ms: Some(PercentileMilliseconds::new(2.0).expect("admission P50")),
            p95_ms: Some(PercentileMilliseconds::new(5.0).expect("admission P95")),
            p99_ms: Some(PercentileMilliseconds::new(8.0).expect("admission P99")),
        },
        account_selection_wait_count: 8,
        account_selection_wait_percentiles: LatencyPercentiles {
            p50_ms: Some(PercentileMilliseconds::new(10.0).expect("selection P50")),
            p95_ms: Some(PercentileMilliseconds::new(40.0).expect("selection P95")),
            p99_ms: Some(PercentileMilliseconds::new(70.0).expect("selection P99")),
        },
        output_throughput_p10: Some(40),
        output_throughput_p50: Some(50),
        output_throughput_p90: Some(60),
        capacity_sample_count: 8,
        capacity_utilization_avg_basis_points: Some(6_500),
        capacity_utilization_p95_basis_points: Some(8_000),
        ..RequestMetrics::default()
    };
    store.replace_overview(UsageOverview {
        analytics: gateway_admin::model::observability::AnalyticsMetadata {
            generated_at: Utc::now(),
            state: gateway_admin::model::observability::AnalyticsState::Ready,
            ..Default::default()
        },
        range,
        requests: metrics.clone(),
        attempts: AttemptMetrics {
            attempt_count: 12,
            cost_coverage: CostCoverage {
                calculated_count: 10,
                ..CostCoverage::default()
            },
            costs: vec![CurrencyCost {
                currency: "USD".to_owned(),
                amount: gateway_admin::model::observability::DecimalAmount::from_str("1.25")
                    .expect("USD cost"),
            }],
            ..AttemptMetrics::default()
        },
        providers: Vec::new(),
    });
    store.replace_trend(vec![RequestMetricPoint {
        bucket_start: quarter_hour_start(now),
        granularity: Granularity::FifteenMinutes,
        metrics,
        cost_coverage: CostCoverage::default(),
        costs: vec![CurrencyCost {
            currency: "USD".to_owned(),
            amount: gateway_admin::model::observability::DecimalAmount::from_str("0.25")
                .expect("bucket USD cost"),
        }],
    }]);
    store.replace_projected_costs(vec![
        gateway_admin::model::observability::UsageProjectedCostPoint {
            bucket_start: quarter_hour_start(now),
            standard_amount: Some("1".parse().unwrap()),
            no_cache_amount: Some("1.25".parse().unwrap()),
        },
    ]);
    store.replace_diagnostics(vec![diagnostic("openai", 3), diagnostic("xai", 1)]);
    let services = observability_services_with_calculated_billing(store).await;

    let insights = services
        .observability()
        .usage_insights(range, UsageFilter::default())
        .await
        .expect("usage insights");
    let diagnostics = services
        .observability()
        .diagnostics(
            range,
            UsageFilter::default(),
            DiagnosticDimension::Provider,
            None,
        )
        .await
        .expect("usage diagnostics");

    assert_eq!(insights.health.total_requests, 10);
    assert_eq!(insights.health.failed_requests, 2);
    assert_eq!(insights.health.success_rate, Some(0.75));
    assert_eq!(insights.health.completion_rate, 1.0);
    assert_eq!(insights.granularity, Granularity::FifteenMinutes);
    assert_eq!(insights.performance.latency_coverage, 0.5);
    assert_eq!(insights.performance.admission_decision_coverage, 1.0);
    assert_eq!(insights.performance.account_selection_wait_coverage, 0.8);
    assert_eq!(insights.performance.capacity_coverage, 0.8);
    assert_eq!(insights.performance.output_throughput_p50, Some(50));
    assert_eq!(insights.cost.tokens_per_request, 100.0);
    assert_eq!(
        insights
            .cost
            .estimated_cost
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("1.25")
    );
    assert_eq!(
        insights
            .cost
            .cost_per_request
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("0.125")
    );
    assert_eq!(
        insights.cost.points[0]
            .estimated_cost
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("0.25")
    );
    assert_eq!(
        insights
            .cost
            .standard_cost
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("1")
    );
    assert_eq!(
        insights.cost.points[0]
            .standard_cost
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("1")
    );
    assert_eq!(
        insights
            .cost
            .no_cache_cost
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("1.25")
    );
    assert_eq!(
        insights
            .cost
            .tier_premium
            .as_ref()
            .map(gateway_admin::model::observability::DecimalAmount::as_str),
        Some("0.25")
    );
    assert_eq!(diagnostics.items[0].request_share, 0.75);
    assert_eq!(diagnostics.items[1].request_share, 0.25);
    assert!((diagnostics.items[0].impact_score - 0.075).abs() < 1e-9);
}

#[tokio::test]
async fn usage_records_should_tolerate_records_that_fail_billing_enrichment() {
    let now = Utc::now();
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    let invalid_kind = "x".repeat(65);
    store.replace_usage_records(vec![
        total_record(
            "request_invalid_kind",
            Some(&invalid_kind),
            "calculated",
            now,
        ),
        total_record(
            "request_unregistered_kind",
            Some("anthropic"),
            "calculated",
            now,
        ),
        total_record("request_enriched", Some("openai"), "calculated", now),
    ]);
    let services = observability_services_with_calculated_billing(store).await;

    let page = services
        .observability()
        .usage_records(usage_query(now))
        .await
        .expect("one bad record must not fail the whole usage list");

    assert_eq!(page.items.len(), 3);
    assert!(
        matches!(page.items[0].billing, Some(UsageBilling::Total { .. })),
        "invalid Provider kind keeps the stored total"
    );
    assert!(
        matches!(page.items[1].billing, Some(UsageBilling::Total { .. })),
        "unregistered Provider kind keeps the stored total"
    );
    assert!(
        matches!(page.items[2].billing, Some(UsageBilling::Calculated(_))),
        "healthy record is still enriched"
    );
}

#[tokio::test]
async fn usage_records_should_enrich_provider_reported_totals_when_pricing_matches() {
    let now = Utc::now();
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    store.replace_usage_records(vec![total_record(
        "request_provider_reported",
        Some("openai"),
        "provider_reported",
        now,
    )]);
    let services = observability_services_with_calculated_billing(store).await;

    let page = services
        .observability()
        .usage_records(usage_query(now))
        .await
        .expect("usage records");

    assert!(matches!(
        page.items[0].billing,
        Some(UsageBilling::Calculated(_))
    ));
}

#[tokio::test]
async fn usage_insights_rejects_unavailable_projection_without_partial_costs() {
    let now = Utc::now();
    let range = observation_range(now);
    let store = Arc::new(FixtureObservabilityStore::new(range));
    store.replace_projected_costs(vec![
        gateway_admin::model::observability::UsageProjectedCostPoint {
            bucket_start: quarter_hour_start(now),
            standard_amount: Some("1".parse().unwrap()),
            no_cache_amount: Some("1.25".parse().unwrap()),
        },
    ]);
    store.billing_stream_fails.store(true, Ordering::SeqCst);
    let services = observability_services_with_calculated_billing(store).await;
    assert!(
        services
            .observability()
            .usage_insights(range, UsageFilter::default())
            .await
            .is_err()
    );
}

struct FixtureObservabilityStore {
    accounts: AccountPoolMetrics,
    account_usage: Vec<DashboardAccountUsage>,
    trend: Mutex<Vec<RequestMetricPoint>>,
    overview: Mutex<UsageOverview>,
    projected_costs: Mutex<Vec<gateway_admin::model::observability::UsageProjectedCostPoint>>,
    billing_stream_fails: AtomicBool,
    insights_fail: AtomicBool,
    summary_fail: AtomicBool,
    usage_summary_filters: Mutex<Vec<UsageFilter>>,
    diagnostics: Mutex<Vec<DiagnosticObservation>>,
    runtime_slots: Mutex<Option<DashboardRuntimeSlots>>,
    summary_observed_at: Mutex<Option<DateTime<Utc>>>,
    slots_observed_at: Mutex<Option<DateTime<Utc>>>,
    usage_records: Mutex<Vec<UsageListRecord>>,
    dashboard_delay: Mutex<StdDuration>,
    dashboard_summary_calls: AtomicUsize,
    generation_reads: AtomicUsize,
    metric_summary_calls: AtomicUsize,
    metric_concurrency_calls: AtomicUsize,
    metric_delay: Mutex<StdDuration>,
    metric_timeout: StdDuration,
}

impl FixtureObservabilityStore {
    fn new(range: TimeRange) -> Self {
        Self {
            accounts: AccountPoolMetrics::default(),
            account_usage: Vec::new(),
            trend: Mutex::new(Vec::new()),
            overview: Mutex::new(UsageOverview {
                analytics: gateway_admin::model::observability::AnalyticsMetadata {
                    generated_at: Utc::now(),
                    state: gateway_admin::model::observability::AnalyticsState::Ready,
                    ..Default::default()
                },
                range,
                requests: RequestMetrics::default(),
                attempts: AttemptMetrics::default(),
                providers: Vec::new(),
            }),
            projected_costs: Mutex::new(Vec::new()),
            billing_stream_fails: AtomicBool::new(false),
            insights_fail: AtomicBool::new(false),
            summary_fail: AtomicBool::new(false),
            usage_summary_filters: Mutex::new(Vec::new()),
            diagnostics: Mutex::new(Vec::new()),
            runtime_slots: Mutex::new(None),
            summary_observed_at: Mutex::new(None),
            slots_observed_at: Mutex::new(None),
            usage_records: Mutex::new(Vec::new()),
            dashboard_delay: Mutex::new(StdDuration::ZERO),
            dashboard_summary_calls: AtomicUsize::new(0),
            generation_reads: AtomicUsize::new(0),
            metric_summary_calls: AtomicUsize::new(0),
            metric_concurrency_calls: AtomicUsize::new(0),
            metric_delay: Mutex::new(StdDuration::ZERO),
            metric_timeout: StdDuration::from_secs(120),
        }
    }

    fn set_dashboard_delay(&self, delay: StdDuration) {
        *self.dashboard_delay.lock().expect("dashboard delay") = delay;
    }

    fn dashboard_summary_calls(&self) -> usize {
        self.dashboard_summary_calls.load(Ordering::Relaxed)
    }

    fn replace_trend(&self, trend: Vec<RequestMetricPoint>) {
        *self.trend.lock().expect("trend") = trend;
    }

    fn replace_overview(&self, overview: UsageOverview) {
        *self.overview.lock().expect("overview") = overview;
    }

    fn replace_projected_costs(
        &self,
        points: Vec<gateway_admin::model::observability::UsageProjectedCostPoint>,
    ) {
        *self.projected_costs.lock().unwrap() = points;
    }

    async fn projected_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        concurrency: bool,
    ) -> AdminStoreResult<gateway_admin::model::observability::UsageInsightsObservation> {
        let costs = self.projected_costs.lock().unwrap().clone();
        Ok(
            gateway_admin::model::observability::UsageInsightsObservation {
                overview: self.usage_summary(range, filter.clone()).await?,
                trend: self.usage_trend(range, filter.clone()).await?,
                costs,
                concurrency: if concurrency {
                    self.usage_concurrency(range, filter).await?
                } else {
                    Vec::new()
                },
            },
        )
    }

    fn replace_diagnostics(&self, diagnostics: Vec<DiagnosticObservation>) {
        *self.diagnostics.lock().expect("diagnostics") = diagnostics;
    }

    fn replace_runtime_slots(&self, runtime_slots: Option<DashboardRuntimeSlots>) {
        *self.runtime_slots.lock().expect("runtime slots") = runtime_slots;
    }

    fn observed_times(&self) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
        (
            *self
                .summary_observed_at
                .lock()
                .expect("summary observed at"),
            *self.slots_observed_at.lock().expect("slots observed at"),
        )
    }

    fn replace_usage_records(&self, records: Vec<UsageListRecord>) {
        *self.usage_records.lock().expect("usage records") = records;
    }
}

#[async_trait]
impl ObservabilityStore for FixtureObservabilityStore {
    async fn client_key_statistics(
        &self,
        _: gateway_admin::model::observability::TimeRange,
        _: &gateway_core::policy::ClientApiKeyId,
        _: gateway_admin::model::observability::KeyUsageMetric,
    ) -> AdminStoreResult<gateway_admin::model::observability::KeyStatisticsOverview> {
        Err(super::unavailable("key statistics"))
    }
    async fn client_key_models(
        &self,
        _: gateway_admin::model::observability::TimeRange,
        _: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Vec<gateway_admin::model::observability::KeyModelRow>> {
        Err(super::unavailable("key statistics"))
    }

    async fn analytics_cache_generation(&self) -> AdminStoreResult<u64> {
        self.generation_reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.overview.lock().unwrap().analytics.generation)
    }
    async fn usage_insights_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<gateway_admin::model::observability::UsageInsightsObservation> {
        if self.insights_fail.load(Ordering::SeqCst)
            || self.billing_stream_fails.load(Ordering::SeqCst)
        {
            return Err(super::unavailable("projected insights unavailable"));
        }
        self.projected_observation(range, filter, true).await
    }
    async fn usage_metric_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        metric: gateway_admin::model::observability::UsageInsightMetric,
    ) -> AdminStoreResult<gateway_admin::model::observability::UsageInsightsObservation> {
        use gateway_admin::model::observability::UsageInsightMetric as M;
        if matches!(metric, M::Cost | M::Savings | M::Cache)
            && self.billing_stream_fails.load(Ordering::SeqCst)
        {
            return Err(super::unavailable("projected costs unavailable"));
        }
        self.projected_observation(range, filter, metric == M::Load)
            .await
    }

    fn query_timeout(&self) -> StdDuration {
        self.metric_timeout
    }

    async fn usage_concurrency(
        &self,
        _range: gateway_admin::model::observability::TimeRange,
        _filter: gateway_admin::model::observability::UsageFilter,
    ) -> gateway_admin::ports::store::AdminStoreResult<
        Vec<gateway_admin::model::observability::UsageConcurrencyPoint>,
    > {
        self.metric_concurrency_calls
            .fetch_add(1, Ordering::Relaxed);
        Ok(Vec::new())
    }

    async fn dashboard_summary(
        &self,
        range: TimeRange,
        observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<DashboardObservation> {
        self.dashboard_summary_calls.fetch_add(1, Ordering::Relaxed);
        *self
            .summary_observed_at
            .lock()
            .expect("summary observed at") = Some(observed_at);
        let dashboard_delay = *self.dashboard_delay.lock().expect("dashboard delay");
        if !dashboard_delay.is_zero() {
            tokio::time::sleep(dashboard_delay).await;
        }
        Ok(DashboardObservation {
            requests: self.overview.lock().unwrap().requests.clone(),
            analytics: gateway_admin::model::observability::AnalyticsMetadata {
                generated_at: Utc::now(),
                state: gateway_admin::model::observability::AnalyticsState::Ready,
                ..Default::default()
            },
            range,
            totals: Default::default(),
            provider_accounts: self.accounts.clone(),
            trend: self
                .trend
                .lock()
                .expect("trend")
                .iter()
                .filter(|point| point.bucket_start >= range.start && point.bucket_start < range.end)
                .cloned()
                .collect(),
            account_usage: self.account_usage.clone(),
            recent_requests: Vec::new(),
        })
    }

    async fn dashboard_runtime_slots(
        &self,
        observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<Option<DashboardRuntimeSlots>> {
        *self.slots_observed_at.lock().expect("slots observed at") = Some(observed_at);
        Ok(*self.runtime_slots.lock().expect("runtime slots"))
    }

    async fn dashboard_trend(
        &self,
        _: TimeRange,
    ) -> AdminStoreResult<(RequestMetrics, Vec<RequestMetricPoint>)> {
        Ok((
            self.overview.lock().unwrap().requests.clone(),
            self.trend.lock().expect("trend").clone(),
        ))
    }

    async fn usage_trend(
        &self,
        _: TimeRange,
        _: UsageFilter,
    ) -> AdminStoreResult<Vec<RequestMetricPoint>> {
        Ok(self.trend.lock().expect("trend").clone())
    }

    fn usage_calculated_billing_facts(
        &self,
        _: TimeRange,
        _: UsageFilter,
    ) -> gateway_admin::ports::store::UsageCalculatedBillingStream<'_> {
        panic!("analytics must use persisted projected costs instead of scanning billing facts")
    }

    async fn list_usage_records(&self, query: UsageQuery) -> AdminStoreResult<UsagePage> {
        let items = self.usage_records.lock().expect("usage records").clone();
        let total = u64::try_from(items.len()).unwrap_or(u64::MAX);
        Ok(UsagePage {
            items,
            current_page: query.current_page,
            page_size: query.page_size.get(),
            total,
        })
    }

    async fn usage_record_detail(&self, _: &str) -> AdminStoreResult<UsageDetail> {
        Err(super::unavailable("usage detail"))
    }

    async fn usage_summary(
        &self,
        _: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<UsageOverview> {
        self.usage_summary_filters.lock().unwrap().push(filter);
        self.metric_summary_calls.fetch_add(1, Ordering::Relaxed);
        let delay = (*self.metric_delay.lock().unwrap()).max(*self.dashboard_delay.lock().unwrap());
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if self.summary_fail.load(Ordering::SeqCst) {
            return Err(super::unavailable("summary unavailable"));
        }
        Ok(self.overview.lock().expect("overview").clone())
    }

    async fn usage_diagnostics(
        &self,
        _: TimeRange,
        _: UsageFilter,
        _: DiagnosticDimension,
        page: Option<DiagnosticPageQuery>,
    ) -> AdminStoreResult<DiagnosticObservationPage> {
        let all = self.diagnostics.lock().expect("diagnostics").clone();
        let current_page = page.map_or(1, |page| page.current_page);
        let page_size = page.map_or(100, |page| page.page_size.get());
        let offset = (current_page as usize - 1) * page_size as usize;
        let has_more = page.is_some() && all.len() > offset + page_size as usize;
        Ok(DiagnosticObservationPage {
            analytics: Some(Default::default()),
            total_request_count: all.iter().map(|item| item.request_count).sum(),
            items: all
                .into_iter()
                .skip(offset)
                .take(page_size as usize)
                .collect(),
            current_page,
            page_size,
            has_more,
        })
    }

    async fn list_ops_errors(&self, _: OpsErrorQuery) -> AdminStoreResult<OpsErrorPage> {
        Err(super::unavailable("ops errors"))
    }
}

struct FixtureSettingsStore;

#[async_trait]
impl SettingsStore for FixtureSettingsStore {
    async fn load_runtime_settings(&self) -> AdminStoreResult<RuntimeSettings> {
        Ok(RuntimeSettings {
            provider_settings: Default::default(),
            prompt_rewrite_rules: Vec::new(),
            request_profiles: Default::default(),
            openai_request_settings: Default::default(),
            openai_websocket_pool: Default::default(),
            codex_privacy_policy: Default::default(),

            account_affinity: Default::default(),
            session_affinity_ttl_hours: 24,
            migrate_session_on_account_loss: true,
            require_codex_client: false,
            session_error_protection: Default::default(),
            turn_state_probe_proxy_id: None,
            turn_state_probe_concurrency: 3,
            config_revision: Revision::new(1).expect("revision"),
            turn_state_injection_enabled: false,
            excel_default_models: Default::default(),
            turn_state_models: vec![
                gateway_core::routing::UpstreamModelId::new("gpt-6-astra".to_owned())
                    .expect("model"),
            ],
            responses_max_decompressed_body_bytes: 64 * 1024 * 1024,
            model_mappings: Default::default(),
            refresh_margin_seconds: 300,
            refresh_concurrency: 2,
            max_concurrent_per_account: 1,
            max_rpm_per_account: 0,
            overload_wait_action: gateway_core::settings::OverloadWaitAction::SwitchAccount,
            overload_retry_delays_seconds: vec![30, 60, 120],
            openai_guardian_reserved_concurrency: 0,
            account_warmup_enabled: false,
            account_warmup_cron: "0 8 * * *".to_owned(),
            account_warmup_model: None,
            codex_quota_overdraft_enabled: false,
            codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
            request_interval_ms: 0,
            quota_reset_window_weights: Default::default(),
            rotation_strategy: RotationStrategy::Smart,
            min_codex_desktop_version: None,
            min_codex_cli_version: None,
            usage_retention_days: 31,
            ops_event_retention_days: 30,
            audit_retention_days: 30,
            request_tuning: Default::default(),
            updated_at: Utc::now(),
        })
    }

    async fn admin_api_key_exists(&self) -> AdminStoreResult<bool> {
        Err(super::unavailable("admin API key"))
    }

    async fn replace_runtime_settings(
        &self,
        _: ReplaceRuntimeSettings,
        _: &MutationContext,
    ) -> AdminStoreResult<RuntimeSettings> {
        Err(super::unavailable("settings"))
    }

    async fn replace_admin_api_key(
        &self,
        _: AdminApiKey,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        Err(super::unavailable("admin API key"))
    }

    async fn delete_admin_api_key(
        &self,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        Err(super::unavailable("admin API key"))
    }
}

async fn observability_services(store: Arc<FixtureObservabilityStore>) -> AdminServices {
    super::AdminHarness::new()
        .observability(store)
        .settings(Arc::new(FixtureSettingsStore))
        .provider(super::dashboard_profile_provider())
        .build()
        .await
}

async fn observability_services_with_calculated_billing(
    store: Arc<FixtureObservabilityStore>,
) -> AdminServices {
    super::AdminHarness::new()
        .observability(store)
        .settings(Arc::new(FixtureSettingsStore))
        .provider(super::calculated_billing_provider())
        .build()
        .await
}

fn observation_range(end: DateTime<Utc>) -> TimeRange {
    TimeRange::new(end - Duration::hours(24), end).expect("observation range")
}

fn usage_query(now: DateTime<Utc>) -> UsageQuery {
    UsageQuery {
        record_status: Default::default(),
        range: observation_range(now),
        filter: UsageFilter::default(),
        current_page: 1,
        page_size: PageSize::new(50).expect("page size"),
    }
}

fn total_record(
    id: &str,
    provider_kind: Option<&str>,
    source: &str,
    now: DateTime<Utc>,
) -> UsageListRecord {
    UsageListRecord {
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
        client_api_key_name: None,
        id: id.to_owned(),
        endpoint: "/v1/responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model_id: Some("gpt-5.5".to_owned()),
        provider_kind: provider_kind.map(str::to_owned),
        provider_account_ref: None,
        provider_account_name: None,
        provider_account_email: None,
        provider_account_custom_name: None,
        provider_account_plan_type: None,
        provider_account_plan_type_display: None,
        provider_account_authentication_kind: None,
        upstream_model_id: Some("gpt-5.5".to_owned()),
        upstream_transport: None,
        turn_state_summary_json: None,
        service_tier: None,
        input_tokens: Some(800),
        output_tokens: Some(200),
        cached_tokens: Some(0),
        cache_write_tokens: Some(0),
        reasoning_tokens: Some(0),
        image_input_tokens: None,
        image_output_tokens: None,
        total_tokens: Some(1_000),
        cost_source: source.to_owned(),
        cost_amount: None,
        cost_currency: None,
        billing: Some(UsageBilling::Total {
            source: source.to_owned(),
            total: CurrencyCost {
                currency: "USD".to_owned(),
                amount: gateway_admin::model::observability::DecimalAmount::from_str("1.25")
                    .expect("billing total"),
            },
        }),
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
        latency_ms: Some(100),
        admission_decision_ms: None,
        account_selection_wait_ms: None,
        capacity_used_slots: None,
        capacity_total_slots: None,
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        effective_reasoning_effort: None,
        reasoning_preset: None,
        subagent_kind: None,
        compact: false,
        started_at: now,
    }
}

fn health_metric_point(bucket_start: DateTime<Utc>, metrics: RequestMetrics) -> RequestMetricPoint {
    RequestMetricPoint {
        bucket_start,
        granularity: Granularity::FifteenMinutes,
        metrics,
        cost_coverage: CostCoverage::default(),
        costs: Vec::new(),
    }
}

fn diagnostic(name: &str, request_count: u64) -> DiagnosticObservation {
    DiagnosticObservation {
        account_plan_type_display: None,
        providers: Vec::new(),
        platform_icon: None,
        account_authentication_kind: None,
        account_plan_type: None,
        retried_request_count: 0,
        first_token_p95_ms: None,
        cancelled_count: 0,
        incomplete_count: 0,
        caller_error_count: 0,
        retry_count: 0,
        key: name.to_owned(),
        name: name.to_owned(),
        account_email: None,
        request_count,
        success_count: request_count,
        failure_count: 0,
        attempt_count: request_count,
        total_tokens: request_count.saturating_mul(100),
        average_latency_ms: Some(100),
        latency_p95_ms: Some(200),
        cost_coverage: CostCoverage::default(),
        costs: Vec::new(),
    }
}

fn quarter_hour_start(value: DateTime<Utc>) -> DateTime<Utc> {
    let elapsed = value.timestamp().rem_euclid(15 * 60);
    value - Duration::seconds(elapsed) - Duration::nanoseconds(i64::from(value.nanosecond()))
}

#[tokio::test]
async fn usage_metric_reads_only_load_concurrency_and_caches_by_metric_and_full_filter() {
    use gateway_admin::model::observability::{UsageInsightData, UsageInsightMetric as M};
    let range = observation_range(Utc::now());
    let store = Arc::new(FixtureObservabilityStore::new(range));
    store.overview.lock().unwrap().analytics.generated_at -= Duration::seconds(2);
    store.billing_stream_fails.store(true, Ordering::Relaxed);
    let services = observability_services_with_calculated_billing(Arc::clone(&store)).await;
    let service = services.observability();
    let first = service.usage_metric(range, UsageFilter::default(), M::Latency);
    let second = service.usage_metric(range, UsageFilter::default(), M::Latency);
    let (first, second) = tokio::join!(first, second);
    let first = first.unwrap();
    let mut second = second.unwrap();
    // 缓存命中按生成时间累计 lag，业务结果和其他元信息保持相同。
    assert!(second.analytics.lag_seconds >= 2);
    second.analytics.lag_seconds = first.analytics.lag_seconds;
    assert_eq!(first, second);
    assert_eq!(store.metric_summary_calls.load(Ordering::Relaxed), 1);
    for metric in [M::Health, M::FirstToken, M::Throughput, M::Scheduling] {
        service
            .usage_metric(range, UsageFilter::default(), metric)
            .await
            .unwrap();
    }
    assert_eq!(store.metric_concurrency_calls.load(Ordering::Relaxed), 0);
    let load = service
        .usage_metric(range, UsageFilter::default(), M::Load)
        .await
        .unwrap();
    assert!(matches!(load.data, UsageInsightData::Load(_)));
    assert_eq!(store.metric_concurrency_calls.load(Ordering::Relaxed), 1);
    let calls = store.metric_summary_calls.load(Ordering::Relaxed);
    for filter in [
        UsageFilter {
            provider_kind: Some("openai".to_owned()),
            ..Default::default()
        },
        UsageFilter {
            provider_account_ref: Some("account".to_owned()),
            ..Default::default()
        },
        UsageFilter {
            search: Some("needle".to_owned()),
            ..Default::default()
        },
    ] {
        service
            .usage_metric(range, filter, M::Latency)
            .await
            .unwrap();
    }
    assert_eq!(
        store.metric_summary_calls.load(Ordering::Relaxed),
        calls + 3
    );
    assert!(
        service
            .usage_metric(range, UsageFilter::default(), M::Cost)
            .await
            .is_err(),
        "cost view must report billing failure rather than fabricate savings"
    );
    store.billing_stream_fails.store(false, Ordering::Relaxed);
    service
        .usage_metric(range, UsageFilter::default(), M::Cost)
        .await
        .expect("a failed calculation must not poison the metric cache");
}

#[tokio::test]
async fn usage_metric_budget_includes_waiting_for_the_same_cache_slot() {
    use gateway_admin::model::{AdminErrorKind, observability::UsageInsightMetric as M};
    let range = observation_range(Utc::now());
    let mut fixture = FixtureObservabilityStore::new(range);
    fixture.metric_timeout = StdDuration::from_millis(50);
    *fixture.metric_delay.lock().unwrap() = StdDuration::from_secs(5);
    let store = Arc::new(fixture);
    let services = observability_services_with_calculated_billing(Arc::clone(&store)).await;
    let service = services.observability();
    let results = tokio::time::timeout(
        StdDuration::from_secs(1),
        futures::future::join_all(
            (0..8).map(|_| service.usage_metric(range, UsageFilter::default(), M::Latency)),
        ),
    )
    .await
    .expect("same-key waiters must not accumulate sequential query budgets");
    for result in results {
        assert_eq!(result.unwrap_err().kind(), AdminErrorKind::Unavailable);
    }
    *store.metric_delay.lock().unwrap() = StdDuration::ZERO;
    service
        .usage_metric(range, UsageFilter::default(), M::Latency)
        .await
        .expect("timeout must release the cache initializer for the next request");
}

#[tokio::test]
async fn health_views_should_include_incomplete_and_keep_final_outcomes_separate() {
    let now = Utc::now();
    let current_slot = quarter_hour_start(now);
    let store = Arc::new(FixtureObservabilityStore::new(observation_range(now)));
    let services = observability_services(store.clone()).await;
    let fixtures = [
        (162, 0, 2, 0, 0, 0, Some(98.780_487_804_878_05)),
        (297, 0, 2, 5, 0, 0, Some(99.331_103_678_929_76)),
        (467, 1, 5, 0, 0, 0, Some(98.731_501_057_082_45)),
        (95, 2, 3, 4, 1, 7, Some(95.0)),
        (100, 0, 0, 0, 0, 0, Some(100.0)),
        (0, 0, 0, 0, 0, 0, None),
        (0, 0, 0, 4, 3, 2, None),
        (0, 1, 2, 0, 0, 0, Some(0.0)),
    ];

    for (
        index,
        (success, failed, incomplete, cancelled, caller_error, running, expected_percent),
    ) in fixtures.into_iter().enumerate()
    {
        let range = observation_range(
            now + Duration::seconds(i64::try_from(index).expect("fixture index fits i64") * 2),
        );
        let metrics = RequestMetrics {
            request_count: success + failed + incomplete + cancelled + caller_error + running,
            success_count: success,
            failure_count: failed + caller_error,
            incomplete_count: incomplete,
            cancelled_count: cancelled,
            caller_error_count: caller_error,
            ..RequestMetrics::default()
        };
        store.replace_trend(vec![health_metric_point(current_slot, metrics.clone())]);
        store.replace_overview(UsageOverview {
            analytics: gateway_admin::model::observability::AnalyticsMetadata {
                generated_at: Utc::now(),
                state: gateway_admin::model::observability::AnalyticsState::Ready,
                ..Default::default()
            },
            range,
            requests: metrics,
            // 中间尝试失败不会增加最终失败请求数
            attempts: AttemptMetrics {
                failure_count: 2,
                ..AttemptMetrics::default()
            },
            providers: Vec::new(),
        });

        let mut item = diagnostic(
            "model",
            success + failed + incomplete + cancelled + caller_error + running,
        );
        item.success_count = success;
        item.failure_count = failed + caller_error;
        item.incomplete_count = incomplete;
        item.cancelled_count = cancelled;
        item.caller_error_count = caller_error;
        store.replace_diagnostics(vec![item]);
        let diagnostics = services
            .observability()
            .diagnostics(
                range,
                UsageFilter::default(),
                DiagnosticDimension::Model,
                None,
            )
            .await
            .unwrap();
        assert_eq!(diagnostics.items[0].error_count, failed + incomplete);

        let dashboard = services
            .observability()
            .dashboard_summary(range, TrendKind::Usage)
            .await
            .expect("dashboard summary");
        let timeline = dashboard.health_timeline;
        let point = timeline
            .points
            .iter()
            .find(|point| point.bucket_start == current_slot)
            .expect("current health slot");
        assert_eq!(dashboard.trend.summary.error_count, failed + incomplete);
        assert_eq!(dashboard.trend.points[0].error_count, failed + incomplete);
        assert_eq!(point.failed_requests, failed);
        assert_eq!(point.incomplete_requests, incomplete);
        assert_eq!(point.cancelled_requests, cancelled);
        assert_eq!(point.caller_error_requests, caller_error);

        let insights = services
            .observability()
            .usage_insights(range, UsageFilter::default())
            .await
            .expect("usage insights");
        assert_eq!(insights.health.failed_requests, failed);
        assert_eq!(insights.health.incomplete_requests, incomplete);
        for actual in [
            timeline.reliability_percent,
            point.reliability_percent,
            dashboard
                .trend
                .summary
                .success_rate
                .map(|rate| rate * 100.0),
            dashboard.trend.points[0]
                .success_rate
                .map(|rate| rate * 100.0),
            insights.health.success_rate.map(|rate| rate * 100.0),
            insights.health.points[0]
                .error_rate
                .map(|rate| (1.0 - rate) * 100.0),
            diagnostics.items[0]
                .error_rate
                .map(|rate| (1.0 - rate) * 100.0),
        ] {
            match (actual, expected_percent) {
                (Some(actual), Some(expected)) => assert!((actual - expected).abs() < 1e-10),
                (None, None) => {}
                _ => panic!("unexpected rate: {actual:?}, expected {expected_percent:?}"),
            }
        }
    }
}

#[test]
fn no_cache_projection_uses_separate_image_rates_and_rejects_invalid_subsets() {
    use gateway_admin::{
        ProviderUsageBillingProjector,
        model::observability::{
            CalculatedBillingBreakdown, ImageBillingBreakdown, UsageCalculatedBillingFact,
        },
        ports::{provider::ProviderAdminRegistry, store::UsageBillingProjector},
    };
    let usd = |amount: &str| CurrencyCost {
        currency: "USD".to_owned(),
        amount: amount.parse().unwrap(),
    };
    // Text: 600 uncached + 200 read + 100 write at 2/0.5/3 per million.
    // Image: 50 uncached + 50 read at 10/1 per million. Output costs 0.002.
    let breakdown = CalculatedBillingBreakdown {
        image: Some(ImageBillingBreakdown {
            input_tokens: 100,
            cached_input_tokens: 50,
            input_amount: usd("0.0005"),
            cache_read_amount: usd("0.00005"),
            input_price_per_million: usd("10"),
            cache_read_price_per_million: usd("1"),
        }),
        custom_multiplier_bps: 10000,
        long_context_billing_applied: false,
        input_amount: usd("0.0012"),
        output_amount: usd("0.002"),
        cache_read_amount: usd("0.0001"),
        cache_write_amount: usd("0.0003"),
        standard_amount: usd("0.00415"),
        total_amount: usd("0.00415"),
        input_price_per_million: usd("2"),
        output_price_per_million: usd("20"),
        cache_read_price_per_million: usd("0.5"),
        cache_write_price_per_million: usd("3"),
        service_tier: None,
        multiplier_percent: 100,
    };
    let mut fact = UsageCalculatedBillingFact {
        breakdown: Some(breakdown),
        bucket_start: Utc::now(),
        provider_kind: "antigravity".to_owned(),
        upstream_model_id: "fixture-image-model".to_owned(),
        service_tier: None,
        input_tokens: Some(1000),
        output_tokens: Some(100),
        cached_tokens: Some(250),
        cache_write_tokens: Some(100),
        total: usd("0.00415"),
    };
    let projector = ProviderUsageBillingProjector::new(ProviderAdminRegistry::new([]).unwrap());
    let projected = projector.project(&fact).unwrap();
    assert_eq!(projected.standard_amount.unwrap().as_str(), "0.00415");
    assert_eq!(projected.no_cache_amount.unwrap().as_str(), "0.0048");
    fact.input_tokens = Some(99);
    assert_eq!(projector.project(&fact).unwrap().no_cache_amount, None);
    fact.input_tokens = Some(1000);
    fact.cached_tokens = Some(49);
    assert_eq!(projector.project(&fact).unwrap().no_cache_amount, None);
}
