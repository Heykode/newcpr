//! 单项洞察保留统计口径，未选择的分布和并发不进入结果

use super::*;
use admin_observability::{UsageInsightMetric as Metric, UsageInsightsObservation};

#[tokio::test]
async fn dashboard_matches_usage_percentiles_across_full_and_partial_buckets() {
    let Some(database) = TestDatabase::create("dashboard_percentiles").await else {
        return;
    };
    let start = "2026-09-01T10:00:00Z".parse().unwrap();
    let range = admin_observability::TimeRange::new(start, start + TimeDelta::minutes(37)).unwrap();
    // 首桶有 20 个样本，中间空桶，末尾未完整的桶只有一个慢请求。
    for index in 0..=20 {
        let minute = if index == 20 { 32 } else { 1 };
        super::super::analytics::seed(
            &database.pool,
            &format!("request_{index}"),
            start + TimeDelta::minutes(minute),
            &[],
        )
        .await;
    }
    sqlx::query(
        r#"update model_requests set
            first_token_ms = case when id = 'request_20' then 1460 else 200 end,
            latency_ms = case when id = 'request_20' then 12000 else 1500 end,
            provider_observation_json = jsonb_build_object('upstreamTimingMetrics',
                jsonb_build_object('upstreamResponseMs', case when id = 'request_20' then 10000 else 1000 end))"#,
    )
    .execute(&database.pool)
    .await
    .unwrap();
    drain_analytics(&database.pool).await;
    let store = admin_observability_store(&database.pool);
    let dashboard = store.dashboard_summary(range, range.end).await.unwrap();
    let full = store
        .usage_insights_observation(range, Default::default())
        .await
        .unwrap();
    assert_eq!(dashboard.requests, full.overview.requests);
    assert_eq!(dashboard.trend.len(), full.trend.len());
    for (point, expected) in dashboard.trend.iter().zip(&full.trend) {
        assert_eq!(point.metrics, expected.metrics);
        assert_eq!(point.cost_coverage, expected.cost_coverage);
    }
    assert_eq!(dashboard.requests.first_token_latency_count, 21);
    assert_eq!(dashboard.trend[1].metrics.first_token_latency_count, 0);
    assert_eq!(dashboard.trend[2].metrics.first_token_latency_count, 1);
    for (metrics, ttft, latency, throughput) in [
        (&dashboard.requests, 200.0, 1_500.0, 20),
        (&dashboard.trend[2].metrics, 1_460.0, 12_000.0, 2),
    ] {
        assert_histogram_percentile(
            metrics
                .first_token_latency_percentiles
                .p95_ms
                .unwrap()
                .as_f64(),
            ttft,
        );
        assert_histogram_percentile(
            metrics.latency_percentiles.p95_ms.unwrap().as_f64(),
            latency,
        );
        assert_eq!(metrics.output_throughput_p50, Some(throughput));
    }
    for metric in [Metric::FirstToken, Metric::Latency, Metric::Throughput] {
        let usage = store
            .usage_metric_observation(range, Default::default(), metric)
            .await
            .unwrap();
        assert_selected_metrics(&usage.overview.requests, &dashboard.requests, metric);
        assert_eq!(usage.trend.len(), dashboard.trend.len());
        for (point, expected) in usage.trend.iter().zip(&dashboard.trend) {
            assert_selected_metrics(&point.metrics, &expected.metrics, metric);
        }
    }
    database.close().await;
}

#[tokio::test]
async fn usage_metrics_preserve_selected_values_for_aggregate_and_exact_reads() {
    let Some(database) = TestDatabase::create("usage_metrics").await else {
        return;
    };
    let now = Utc::now();
    seed_observability_facts(&database.pool, now).await.unwrap();
    seed_calculated_billing_facts(&database.pool, now)
        .await
        .unwrap();
    sqlx::query("update model_requests set provider_observation_json = '{\"upstreamTimingMetrics\":{\"upstreamResponseMs\":400}}'::jsonb where outcome = 'succeeded'")
        .execute(&database.pool).await.unwrap();
    sqlx::query("insert into backup_usage_hours(bucket_start,counts,costs) values(date_bin(interval '1 hour',$1::timestamptz,timestamptz 'epoch'),'{\"request_count\":3,\"success_count\":2,\"failure_count\":1,\"input_tokens\":100,\"cached_tokens\":20,\"total_tokens\":120}'::jsonb,'{\"USD\":\"0.125\"}'::jsonb)")
        .bind(now - TimeDelta::hours(1))
        .execute(&database.pool)
        .await
        .unwrap();
    drain_analytics(&database.pool).await;
    let store = admin_observability_store(&database.pool);
    let range =
        admin_observability::TimeRange::new(now - TimeDelta::hours(2), now + TimeDelta::hours(1))
            .unwrap();
    for filter in [
        admin_observability::UsageFilter::default(),
        admin_observability::UsageFilter {
            model: Some("public-model".to_owned()),
            ..Default::default()
        },
    ] {
        let full = store
            .usage_insights_observation(range, filter.clone())
            .await
            .unwrap();
        assert!(full.overview.requests.request_count > 0);
        assert!(full.overview.requests.output_throughput_p50.is_some());
        for metric in [
            Metric::Health,
            Metric::Latency,
            Metric::FirstToken,
            Metric::Throughput,
            Metric::Load,
            Metric::Scheduling,
            Metric::Cost,
            Metric::Savings,
            Metric::Cache,
        ] {
            let selected = store
                .usage_metric_observation(range, filter.clone(), metric)
                .await
                .unwrap();
            assert_eq!(
                selected.overview.requests.request_count, full.overview.requests.request_count,
                "{metric:?}"
            );
            assert_eq!(selected.trend.len(), full.trend.len());
            assert_selected_metrics(&selected.overview.requests, &full.overview.requests, metric);
            for (actual, expected) in selected.trend.iter().zip(&full.trend) {
                assert_eq!(actual.bucket_start, expected.bucket_start);
                assert_eq!(actual.metrics.request_count, expected.metrics.request_count);
                assert_selected_metrics(&actual.metrics, &expected.metrics, metric);
            }
            assert_costs(&selected, &full, metric);
            if metric == Metric::Load {
                assert_eq!(selected.concurrency, full.concurrency);
            } else {
                assert!(selected.concurrency.is_empty(), "{metric:?}");
            }
        }
    }
    database.close().await;
}

fn assert_selected_metrics(
    actual: &admin_observability::RequestMetrics,
    expected: &admin_observability::RequestMetrics,
    metric: Metric,
) {
    match metric {
        Metric::Health => {
            assert_eq!(actual.success_count, expected.success_count);
            assert_eq!(actual.failure_count, expected.failure_count);
            assert_eq!(actual.cancelled_count, expected.cancelled_count);
            assert_eq!(actual.incomplete_count, expected.incomplete_count);
            assert_eq!(actual.caller_error_count, expected.caller_error_count);
        }
        Metric::Latency => assert_eq!(actual.latency_percentiles, expected.latency_percentiles),
        Metric::FirstToken => assert_eq!(
            actual.first_token_latency_percentiles,
            expected.first_token_latency_percentiles
        ),
        Metric::Throughput => assert_eq!(
            (
                actual.output_throughput_p10,
                actual.output_throughput_p50,
                actual.output_throughput_p90
            ),
            (
                expected.output_throughput_p10,
                expected.output_throughput_p50,
                expected.output_throughput_p90
            )
        ),
        Metric::Load | Metric::Scheduling => {
            assert_eq!(
                actual.admission_decision_percentiles,
                expected.admission_decision_percentiles
            );
            assert_eq!(
                actual.account_selection_wait_percentiles,
                expected.account_selection_wait_percentiles
            );
        }
        Metric::Cost | Metric::Savings => {
            assert_eq!(actual.success_count, expected.success_count);
        }
        Metric::Cache => {
            assert_eq!(actual.success_count, expected.success_count);
            assert_eq!(actual.input_tokens, expected.input_tokens);
            assert_eq!(actual.cached_tokens, expected.cached_tokens);
            assert_eq!(
                actual.cache_hit_request_count,
                expected.cache_hit_request_count
            );
            assert_eq!(
                actual.cache_eligible_request_count,
                expected.cache_eligible_request_count
            );
        }
    }
    if metric != Metric::Latency {
        assert_eq!(actual.latency_percentiles, Default::default());
    }
    if metric != Metric::FirstToken {
        assert_eq!(actual.first_token_latency_percentiles, Default::default());
    }
    if metric != Metric::Throughput {
        assert_eq!(actual.output_throughput_p50, None);
    }
    if !matches!(metric, Metric::Load | Metric::Scheduling) {
        assert_eq!(actual.admission_decision_percentiles, Default::default());
    }
}

fn assert_costs(
    actual: &UsageInsightsObservation,
    expected: &UsageInsightsObservation,
    metric: Metric,
) {
    if matches!(metric, Metric::Cost | Metric::Savings | Metric::Cache) {
        assert_eq!(
            actual.overview.attempts.costs,
            expected.overview.attempts.costs
        );
        assert_eq!(
            actual.overview.attempts.cost_coverage,
            expected.overview.attempts.cost_coverage
        );
        for (actual, expected) in actual.trend.iter().zip(&expected.trend) {
            assert_eq!(actual.costs, expected.costs);
            assert_eq!(actual.cost_coverage, expected.cost_coverage);
        }
    } else {
        assert!(actual.overview.attempts.costs.is_empty());
    }
}
