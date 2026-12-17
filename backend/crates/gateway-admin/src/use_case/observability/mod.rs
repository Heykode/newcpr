//! 观测查询、趋势、费用覆盖与健康阈值规则。

use std::{
    collections::{BTreeMap, HashMap, btree_map::Entry},
    str::FromStr,
    sync::Arc,
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike as _, Utc};
use gateway_core::{account::ProviderAccountId, routing::ProviderKind, time::DeploymentTimeZone};

use crate::{
    model::{
        AdminError,
        observability::{
            CostCoverage, CurrencyCost, DashboardAccountUsage, DashboardCapacity,
            DashboardPeriodMetrics, DashboardResult, DecimalAmount, DiagnosticDimension,
            DiagnosticPageQuery, DiagnosticsItem, DiagnosticsResult, HealthStatus, HealthTimeline,
            HealthTimelinePoint, OpsErrorPage, OpsErrorQuery, ProviderBillingInput, RequestHealth,
            RequestMetricPoint, RequestMetrics, TimeRange, Trend, TrendKind, TrendPoint,
            TrendSummary, UsageBilling, UsageCalculatedBillingFact, UsageDetail, UsageFilter,
            UsageInsights, UsageInsightsCost, UsageInsightsCostPoint, UsageInsightsHealth,
            UsageInsightsHealthPoint, UsageInsightsPerformance, UsageInsightsPerformancePoint,
            UsageOverview, UsagePage, UsageQuery, UsageSummary,
        },
        provider_credentials::ProviderQuotaRequest,
    },
    ports::{
        provider::{ProviderAdminErrorKind, ProviderAdminRegistry},
        store::{AccountStore, AdminStoreResult, ObservabilityStore, SettingsStore},
    },
};

use super::{map_provider_error, map_store_error};
mod errors;
mod export;
mod metrics;
mod replay;
use crate::model::observability::{UsageInsight, UsageInsightMetric};
mod store_cache;

const HEALTH_TIMELINE_SLOT_MINUTES: i64 = 15;
const HEALTH_TIMELINE_SLOTS: i64 = 24 * 4;
const HEALTH_TIMELINE_MIN_SAMPLE_SIZE: u64 = 10;
const HEALTH_TIMELINE_UNAVAILABLE_FAILURE_THRESHOLD: u64 = 3;
const HEALTH_TIMELINE_STABLE_RELIABILITY: f64 = 95.0;
/// API 消费的观测控制面服务。
#[async_trait]
pub trait ObservabilityService: Send + Sync {
    async fn export_diagnostics(
        &self,
        target: crate::model::diagnostics::DiagnosticTarget,
    ) -> Result<crate::model::diagnostics::DiagnosticBundle, AdminError>;
    async fn account_filter_options(
        &self,
        range: TimeRange,
        search: &str,
    ) -> Result<Vec<crate::model::observability::AccountFilterOption>, AdminError>;
    async fn dashboard_summary(
        &self,
        range: TimeRange,
        kind: TrendKind,
    ) -> Result<DashboardResult, AdminError>;
    async fn dashboard_trend(&self, range: TimeRange, kind: TrendKind)
    -> Result<Trend, AdminError>;
    async fn usage_records(&self, query: UsageQuery) -> Result<UsagePage, AdminError>;
    async fn usage_record_detail(&self, request_id: &str) -> Result<UsageDetail, AdminError>;
    async fn client_key_statistics(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
        query: crate::model::observability::KeyUsageMetric,
    ) -> Result<crate::model::observability::KeyStatisticsOverview, AdminError>;

    async fn client_key_models(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> Result<Vec<crate::model::observability::KeyModelRow>, AdminError>;

    async fn usage_summary(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> Result<UsageSummary, AdminError>;
    async fn usage_insights(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> Result<UsageInsights, AdminError>;
    async fn usage_metric(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        metric: UsageInsightMetric,
    ) -> Result<UsageInsight, AdminError>;
    async fn diagnostics(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        dimension: DiagnosticDimension,
        page: Option<DiagnosticPageQuery>,
    ) -> Result<DiagnosticsResult, AdminError>;
    async fn ops_errors(&self, query: OpsErrorQuery) -> Result<OpsErrorPage, AdminError>;
}

pub(crate) struct DefaultObservabilityService {
    store: Arc<dyn ObservabilityStore>,
    accounts: Arc<dyn AccountStore>,
    settings: Arc<dyn SettingsStore>,
    providers: ProviderAdminRegistry,
    timezone: DeploymentTimeZone,
}

impl DefaultObservabilityService {
    #[must_use]
    pub(crate) fn new_with_timezone(
        store: Arc<dyn ObservabilityStore>,
        accounts: Arc<dyn AccountStore>,
        settings: Arc<dyn SettingsStore>,
        providers: ProviderAdminRegistry,
        timezone: DeploymentTimeZone,
    ) -> Self {
        Self {
            store: Arc::new(store_cache::CachedObservabilityStore::new(store)),
            accounts,
            settings,
            providers,
            timezone,
        }
    }

    pub(super) async fn load_usage_detail(&self, id: &str) -> AdminStoreResult<UsageDetail> {
        let mut detail = self.store.usage_record_detail(id).await?;
        // 轮次指纹只供 Store 确认关联，普通诊断时间线和导出均不需要它。
        if let Some(serde_json::Value::Object(trace)) = &mut detail.trace {
            trace.remove("turnHash");
        }
        if let Some(replay) = &mut detail.replay {
            replay.compare_sent_attempts(&self.providers);
        }
        Ok(detail)
    }

    async fn load_dashboard_summary(
        &self,
        range: TimeRange,
    ) -> Result<DashboardResult, AdminError> {
        let observed_at = Utc::now();
        let today_start = self
            .timezone
            .day_start(range.end)
            .ok_or_else(|| AdminError::internal("时间超出支持范围"))?;
        let yesterday_start = self
            .timezone
            .days_before(range.end, 1)
            .ok_or_else(|| AdminError::internal("时间超出支持范围"))?;
        let yesterday_range = TimeRange::new(yesterday_start, today_start)
            .map_err(|_| AdminError::internal("时间超出支持范围"))?;
        let ((mut observation, runtime_slots), settings, yesterday_metrics) = futures::try_join!(
            self.store.dashboard_with_runtime_slots(range, observed_at),
            self.settings.load_runtime_settings(),
            self.store.dashboard_card_metrics(yesterday_range),
        )
        .map_err(|error| map_store_error(error, "dashboard"))?;
        self.enrich_list_records(&mut observation.recent_requests);
        self.enrich_dashboard_quotas(&mut observation.account_usage)
            .await;
        for account in &mut observation.account_usage {
            account.plan_type_display = self
                .providers
                .plan_type_display(&account.provider_kind, account.plan_type.as_deref());
        }
        let today = dashboard_period_metrics(
            observation
                .trend
                .iter()
                .filter(|point| {
                    point.bucket_start >= today_start && point.bucket_start < observation.range.end
                })
                .map(|point| &point.metrics),
        );
        let yesterday = dashboard_period_metrics(std::iter::once(&yesterday_metrics));
        let total_billing_usd = observation.totals.billing_usd.clone();
        let total_cached_token_rate = rate_or_zero(
            observation.totals.cached_tokens,
            observation.totals.input_tokens,
        );
        let (first_token_latency_sum_ms, first_token_latency_count) = observation
            .trend
            .iter()
            .fold((0_u64, 0_u64), |(sum, count), point| {
                (
                    sum.saturating_add(point.metrics.first_token_latency_sum_ms),
                    count.saturating_add(point.metrics.first_token_latency_count),
                )
            });
        let average_first_token_latency_ms =
            average(first_token_latency_sum_ms, first_token_latency_count);
        let trend = trend(TrendKind::Usage, observation.trend.clone())?;
        let health_timeline = health_timeline_at(&observation.trend, Utc::now(), self.timezone);
        let wire_profiles = self
            .providers
            .dashboard_wire_profiles(&settings.request_profiles);
        let max_concurrent_per_account = u64::from(settings.max_concurrent_per_account);
        let total_slots = runtime_slots.as_ref().map_or_else(
            || {
                observation
                    .provider_accounts
                    .available
                    .saturating_mul(max_concurrent_per_account)
            },
            |slots| {
                slots
                    .inherited_accounts
                    .saturating_mul(max_concurrent_per_account)
                    .saturating_add(slots.overridden_slots)
            },
        );
        let used_slots = runtime_slots.and_then(|slots| slots.used_slots);
        Ok(DashboardResult {
            capacity: DashboardCapacity {
                max_concurrent_per_account,
                total_slots,
                used_slots,
                available_slots: used_slots.map(|used| total_slots.saturating_sub(used)),
            },
            rotation_strategy: settings.rotation_strategy,
            observation,
            today,
            yesterday,
            total_billing_usd,
            total_cached_token_rate,
            average_first_token_latency_ms,
            trend,
            health_timeline,
            wire_profiles,
        })
    }
}

#[async_trait]
impl ObservabilityService for DefaultObservabilityService {
    async fn export_diagnostics(
        &self,
        target: crate::model::diagnostics::DiagnosticTarget,
    ) -> Result<crate::model::diagnostics::DiagnosticBundle, AdminError> {
        self.collect_diagnostics(target).await
    }
    async fn account_filter_options(
        &self,
        range: TimeRange,
        search: &str,
    ) -> Result<Vec<crate::model::observability::AccountFilterOption>, AdminError> {
        self.store
            .account_filter_options(range, search)
            .await
            .map_err(|error| map_store_error(error, "account filter options"))
    }
    async fn dashboard_summary(
        &self,
        range: TimeRange,
        kind: TrendKind,
    ) -> Result<DashboardResult, AdminError> {
        let mut result = self.load_dashboard_summary(range).await?;
        result.trend = trend(kind, result.observation.trend.clone())?;
        Ok(result)
    }

    async fn dashboard_trend(
        &self,
        range: TimeRange,
        kind: TrendKind,
    ) -> Result<Trend, AdminError> {
        let points = self
            .store
            .dashboard_trend(range)
            .await
            .map_err(|error| map_store_error(error, "dashboard trend"))?;
        trend(kind, points)
    }

    async fn usage_records(&self, query: UsageQuery) -> Result<UsagePage, AdminError> {
        let mut page = self
            .store
            .list_usage_records(query)
            .await
            .map_err(|error| map_store_error(error, "usage records"))?;
        self.enrich_list_records(&mut page.items);
        Ok(page)
    }

    async fn usage_record_detail(&self, request_id: &str) -> Result<UsageDetail, AdminError> {
        if request_id.trim().is_empty() {
            return Err(AdminError::invalid("用量记录 ID 不能为空"));
        }
        let mut detail = self
            .load_usage_detail(request_id)
            .await
            .map_err(|error| map_store_error(error, "usage record"))?;
        self.enrich_detail_billing(std::slice::from_mut(&mut detail.request));
        Ok(detail)
    }

    async fn client_key_statistics(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
        query: crate::model::observability::KeyUsageMetric,
    ) -> Result<crate::model::observability::KeyStatisticsOverview, AdminError> {
        self.store
            .client_key_statistics(range, id, query)
            .await
            .map_err(|error| map_store_error(error, "client key statistics"))
    }

    async fn client_key_models(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> Result<Vec<crate::model::observability::KeyModelRow>, AdminError> {
        self.store
            .client_key_models(range, id)
            .await
            .map_err(|error| map_store_error(error, "client key statistics"))
    }

    async fn usage_summary(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> Result<UsageSummary, AdminError> {
        let overview = self
            .store
            .usage_summary(range, filter)
            .await
            .map_err(|error| map_store_error(error, "usage summary"))?;
        let average_latency_ms = average(
            overview.requests.latency_sum_ms,
            overview.requests.latency_count,
        );
        Ok(UsageSummary {
            overview,
            average_latency_ms,
        })
    }

    async fn usage_insights(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> Result<UsageInsights, AdminError> {
        let observation = self
            .store
            .usage_insights_observation(range, filter)
            .await
            .map_err(|error| map_store_error(error, "usage insights"))?;
        let costs = projected_cost_scenarios(observation.costs)?;
        build_usage_insights(
            observation.overview,
            observation.trend,
            costs,
            range,
            observation.concurrency,
        )
    }

    async fn usage_metric(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        metric: UsageInsightMetric,
    ) -> Result<UsageInsight, AdminError> {
        self.load_usage_metric(range, filter, metric).await
    }

    async fn diagnostics(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        dimension: DiagnosticDimension,
        page: Option<DiagnosticPageQuery>,
    ) -> Result<DiagnosticsResult, AdminError> {
        let result = self
            .store
            .usage_diagnostics(range, filter, dimension, page)
            .await
            .map_err(|error| map_store_error(error, "usage diagnostics"))?;
        let total_requests = result.total_request_count;
        let mut items = result
            .items
            .into_iter()
            .map(|item| {
                let health = RequestHealth::from_counts(
                    item.success_count,
                    item.failure_count,
                    item.cancelled_count,
                    item.incomplete_count,
                    item.caller_error_count,
                );
                let error_rate = health.error_ratio();
                let non_completion_count =
                    item.cancelled_count.saturating_add(item.incomplete_count);
                let non_completion_rate = rate_or_zero(non_completion_count, item.request_count);
                let retry_rate = rate_or_zero(item.retried_request_count, item.request_count);
                let impact_score = diagnostic_impact_score(
                    item.request_count,
                    total_requests,
                    error_rate.unwrap_or(0.0),
                    non_completion_rate,
                    retry_rate,
                    item.first_token_p95_ms,
                );
                DiagnosticsItem {
                    key: item.key,
                    name: item.name,
                    account_email: item.account_email,
                    account_authentication_kind: item.account_authentication_kind,
                    account_plan_type_display: item.account_plan_type_display.or_else(|| {
                        item.providers
                            .first()
                            .map(String::as_str)
                            .and_then(|provider| {
                                self.providers
                                    .plan_type_display(provider, item.account_plan_type.as_deref())
                            })
                    }),
                    providers: item.providers,
                    platform_icon: item.platform_icon,
                    account_plan_type: item.account_plan_type,
                    request_count: item.request_count,
                    success_count: item.success_count,
                    error_count: health.non_success_requests(),
                    error_rate,
                    request_share: rate_or_zero(item.request_count, total_requests),
                    average_latency_ms: item.average_latency_ms,
                    latency_p95_ms: item.latency_p95_ms,
                    first_token_p95_ms: item.first_token_p95_ms,
                    non_completion_count,
                    non_completion_rate,
                    retry_count: item.retry_count,
                    retry_rate,
                    impact_score,
                    estimated_cost: usd_cost(&item.costs),
                    cost_incomplete: item.cost_coverage.partial_count > 0
                        || item.cost_coverage.unavailable_count > 0,
                    attempt_count: item.attempt_count,
                    total_tokens: item.total_tokens,
                }
            })
            .collect::<Vec<_>>();
        if dimension != DiagnosticDimension::KeyModel {
            items.sort_by(|left, right| {
                right
                    .impact_score
                    .total_cmp(&left.impact_score)
                    .then_with(|| right.request_count.cmp(&left.request_count))
            });
        }
        Ok(DiagnosticsResult {
            analytics: result.analytics,
            dimension,
            items,
            current_page: result.current_page,
            page_size: result.page_size,
            has_more: result.has_more,
        })
    }

    async fn ops_errors(&self, query: OpsErrorQuery) -> Result<OpsErrorPage, AdminError> {
        let mut page = self
            .store
            .list_ops_errors(query)
            .await
            .map_err(|error| map_store_error(error, "operations errors"))?;
        for error in &mut page.items {
            error.provider_account_plan_type_display =
                error.provider_account_plan_type_display.take().or_else(|| {
                    error.provider_kind.as_deref().and_then(|provider| {
                        self.providers.plan_type_display(
                            provider,
                            error.provider_account_plan_type.as_deref(),
                        )
                    })
                });
        }
        Ok(page)
    }
}

fn build_usage_insights(
    overview: UsageOverview,
    trend: Vec<RequestMetricPoint>,
    standard_costs: UsageCostScenarios,
    range: TimeRange,
    concurrency: Vec<crate::model::observability::UsageConcurrencyPoint>,
) -> Result<UsageInsights, AdminError> {
    let granularity = trend.first().map_or(
        crate::model::observability::Granularity::FifteenMinutes,
        |point| point.granularity,
    );
    if trend.iter().any(|point| point.granularity != granularity) {
        return Err(AdminError::internal("用量洞察趋势包含不一致的时间粒度"));
    }

    let requests = &overview.requests;
    let health_window = RequestHealth::from_metrics(requests);
    let failed_requests = health_window.failed_requests;
    let health = UsageInsightsHealth {
        total_requests: requests.request_count,
        success_requests: requests.success_count,
        failed_requests,
        cancelled_requests: requests.cancelled_count,
        incomplete_requests: requests.incomplete_count,
        caller_error_requests: requests.caller_error_count,
        success_rate: health_window.success_ratio(),
        completion_rate: rate_or_zero(
            requests
                .success_count
                .saturating_add(requests.failure_count),
            requests.request_count,
        ),
        points: trend
            .iter()
            .map(|point| {
                let health_window = RequestHealth::from_metrics(&point.metrics);
                UsageInsightsHealthPoint {
                    total_requests: point.metrics.request_count,
                    bucket_start: point.bucket_start,
                    success_requests: point.metrics.success_count,
                    failed_requests: health_window.failed_requests,
                    cancelled_requests: point.metrics.cancelled_count,
                    incomplete_requests: point.metrics.incomplete_count,
                    caller_error_requests: point.metrics.caller_error_count,
                    error_rate: health_window.error_ratio(),
                }
            })
            .collect(),
    };
    let mut weighted_concurrency = 0.0;
    let mut peak_concurrency = 0;
    for (index, point) in concurrency.iter().enumerate() {
        let start = point.bucket_start.max(range.start);
        let end = concurrency
            .get(index + 1)
            .map_or(range.end, |next| next.bucket_start)
            .min(range.end);
        let duration = end.signed_duration_since(start).num_milliseconds().max(0) as f64;
        weighted_concurrency += point.average_concurrency * duration;
        peak_concurrency = peak_concurrency.max(point.peak_concurrency);
    }
    let duration = range
        .end
        .signed_duration_since(range.start)
        .num_milliseconds()
        .max(1) as f64;
    let concurrency: std::collections::BTreeMap<_, _> = concurrency
        .into_iter()
        .map(|point| (point.bucket_start, point))
        .collect();
    let performance = UsageInsightsPerformance {
        load: crate::model::observability::UsageInsightsLoad {
            average_concurrency: weighted_concurrency / duration,
            peak_concurrency,
            admission_decision_p95_ms: requests.admission_decision_percentiles.p95_ms,
            account_selection_wait_p95_ms: requests.account_selection_wait_percentiles.p95_ms,
        },
        latency_percentiles: requests.latency_percentiles,
        first_token_latency_percentiles: requests.first_token_latency_percentiles,
        latency_coverage: rate_or_zero(requests.latency_count, requests.request_count),
        first_token_coverage: rate_or_zero(
            requests.first_token_latency_count,
            requests.request_count,
        ),
        admission_decision_percentiles: requests.admission_decision_percentiles,
        account_selection_wait_percentiles: requests.account_selection_wait_percentiles,
        admission_decision_coverage: rate_or_zero(
            requests.admission_decision_count,
            requests.request_count,
        ),
        account_selection_wait_coverage: rate_or_zero(
            requests.account_selection_wait_count,
            requests.request_count,
        ),
        output_throughput_p10: requests.output_throughput_p10,
        output_throughput_p50: requests.output_throughput_p50,
        output_throughput_p90: requests.output_throughput_p90,
        capacity_utilization_avg_basis_points: requests.capacity_utilization_avg_basis_points,
        capacity_utilization_p95_basis_points: requests.capacity_utilization_p95_basis_points,
        capacity_coverage: rate_or_zero(requests.capacity_sample_count, requests.request_count),
        points: trend
            .iter()
            .map(|point| UsageInsightsPerformancePoint {
                load: crate::model::observability::UsageInsightsLoad {
                    average_concurrency: concurrency
                        .get(&point.bucket_start)
                        .map_or(0.0, |point| point.average_concurrency),
                    peak_concurrency: concurrency
                        .get(&point.bucket_start)
                        .map_or(0, |point| point.peak_concurrency),
                    admission_decision_p95_ms: point.metrics.admission_decision_percentiles.p95_ms,
                    account_selection_wait_p95_ms: point
                        .metrics
                        .account_selection_wait_percentiles
                        .p95_ms,
                },
                bucket_start: point.bucket_start,
                latency_percentiles: point.metrics.latency_percentiles,
                first_token_latency_percentiles: point.metrics.first_token_latency_percentiles,
                admission_decision_percentiles: point.metrics.admission_decision_percentiles,
                account_selection_wait_percentiles: point
                    .metrics
                    .account_selection_wait_percentiles,
                output_throughput_p10: point.metrics.output_throughput_p10,
                output_throughput_p50: point.metrics.output_throughput_p50,
                output_throughput_p90: point.metrics.output_throughput_p90,
                capacity_utilization_avg_basis_points: point
                    .metrics
                    .capacity_utilization_avg_basis_points,
                capacity_utilization_p95_basis_points: point
                    .metrics
                    .capacity_utilization_p95_basis_points,
            })
            .collect(),
    };
    let estimated_cost = usd_cost(&overview.attempts.costs);
    let UsageCostScenarios {
        standard:
            ScenarioCosts {
                total: standard_cost,
                by_bucket: standard_costs_by_bucket,
            },
        no_cache:
            ScenarioCosts {
                total: no_cache_cost,
                by_bucket: no_cache_costs_by_bucket,
            },
    } = standard_costs;
    let cache_savings = amount_difference(no_cache_cost.as_ref(), estimated_cost.as_ref());
    let tier_premium = amount_difference(estimated_cost.as_ref(), standard_cost.as_ref());
    let cost_per_request = estimated_cost
        .as_ref()
        .and_then(|cost| cost.checked_div_u64(requests.request_count));
    let cost_per_successful_request = estimated_cost
        .as_ref()
        .and_then(|cost| cost.checked_div_u64(requests.success_count));
    let cost = UsageInsightsCost {
        cost_per_request,
        estimated_cost,
        standard_cost,
        no_cache_cost,
        cache_savings,
        tier_premium,
        tokens_per_request: rate_or_zero(requests.total_tokens, requests.request_count),
        cost_per_successful_request,
        cached_token_rate: rate_or_zero(requests.cached_tokens, requests.input_tokens),
        cache_hit_request_rate: ratio(
            requests.cache_hit_request_count,
            requests.cache_eligible_request_count,
        ),
        input_tokens: requests.input_tokens,
        output_tokens: requests.output_tokens,
        cached_tokens: requests.cached_tokens,
        total_tokens: requests.total_tokens,
        points: trend
            .iter()
            .map(|point| UsageInsightsCostPoint {
                bucket_start: point.bucket_start,
                input_tokens: point.metrics.input_tokens,
                output_tokens: point.metrics.output_tokens,
                cached_tokens: point.metrics.cached_tokens,
                total_tokens: point.metrics.total_tokens,
                estimated_cost: usd_cost(&point.costs),
                standard_cost: standard_costs_by_bucket.get(&point.bucket_start).cloned(),
                no_cache_cost: no_cache_costs_by_bucket.get(&point.bucket_start).cloned(),
                cache_savings: amount_difference(
                    no_cache_costs_by_bucket.get(&point.bucket_start),
                    usd_cost(&point.costs).as_ref(),
                ),
                cached_token_rate: rate_or_zero(
                    point.metrics.cached_tokens,
                    point.metrics.input_tokens,
                ),
                cache_hit_request_rate: ratio(
                    point.metrics.cache_hit_request_count,
                    point.metrics.cache_eligible_request_count,
                ),
            })
            .collect(),
        costs: overview.attempts.costs.clone(),
        coverage: overview.attempts.cost_coverage.clone(),
    };
    Ok(UsageInsights {
        analytics: overview.analytics,
        granularity,
        health,
        performance,
        cost,
        attempts: overview.attempts,
        providers: overview.providers,
    })
}

#[derive(Debug, Default)]
struct ScenarioCosts {
    total: Option<DecimalAmount>,
    by_bucket: BTreeMap<DateTime<Utc>, DecimalAmount>,
}

impl ScenarioCosts {
    fn add(
        &mut self,
        bucket_start: DateTime<Utc>,
        amount: DecimalAmount,
    ) -> Result<(), AdminError> {
        self.total = Some(match self.total.take() {
            Some(current) => current
                .checked_add(&amount)
                .ok_or_else(|| AdminError::internal("用量标准成本超出数值范围"))?,
            None => amount.clone(),
        });
        match self.by_bucket.entry(bucket_start) {
            Entry::Occupied(mut entry) => {
                let sum = entry
                    .get()
                    .checked_add(&amount)
                    .ok_or_else(|| AdminError::internal("用量标准成本超出数值范围"))?;
                entry.insert(sum);
            }
            Entry::Vacant(entry) => {
                entry.insert(amount);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct UsageCostScenarios {
    standard: ScenarioCosts,
    no_cache: ScenarioCosts,
}

fn no_cache_cost(
    fact: &UsageCalculatedBillingFact,
    breakdown: &crate::model::observability::CalculatedBillingBreakdown,
) -> Option<DecimalAmount> {
    let image = breakdown.image.as_ref();
    let input_tokens = fact
        .input_tokens?
        .checked_sub(image.map_or(0, |i| i.input_tokens))?;
    let cached_input_tokens = fact
        .cached_tokens
        .unwrap_or_default()
        .checked_sub(image.map_or(0, |i| i.cached_input_tokens))?
        .min(input_tokens);
    let cache_write_input_tokens = fact
        .cache_write_tokens
        .unwrap_or_default()
        .min(input_tokens.saturating_sub(cached_input_tokens));
    let input_rate = decimal(&breakdown.input_price_per_million.amount)?;
    let replaced_input_amount = input_rate
        .scaled()
        .checked_mul(u128::from(
            cached_input_tokens.saturating_add(cache_write_input_tokens),
        ))?
        .checked_div(1_000_000)?;
    let mut total = decimal(&breakdown.total_amount.amount)?
        .scaled()
        .checked_sub(decimal(&breakdown.cache_read_amount.amount)?.scaled())?
        .checked_sub(decimal(&breakdown.cache_write_amount.amount)?.scaled())?
        .checked_add(replaced_input_amount)?;
    if let Some(image) = image {
        let image_no_cache = decimal(&image.input_price_per_million.amount)?
            .scaled()
            .checked_mul(u128::from(image.cached_input_tokens))?
            .checked_div(1_000_000)?;
        total = total
            .checked_sub(decimal(&image.cache_read_amount.amount)?.scaled())?
            .checked_add(image_no_cache)?;
    }
    DecimalAmount::from_str(
        &gateway_core::metering::Decimal::from_scaled(total)
            .ok()?
            .canonical(),
    )
    .ok()
}

fn amount_difference(
    larger: Option<&DecimalAmount>,
    smaller: Option<&DecimalAmount>,
) -> Option<DecimalAmount> {
    let difference = decimal(larger?)?
        .scaled()
        .checked_sub(decimal(smaller?)?.scaled())?;
    DecimalAmount::from_str(
        &gateway_core::metering::Decimal::from_scaled(difference)
            .ok()?
            .canonical(),
    )
    .ok()
}

fn decimal(value: &DecimalAmount) -> Option<gateway_core::metering::Decimal> {
    value.as_str().parse().ok()
}

fn diagnostic_impact_score(
    request_count: u64,
    total_requests: u64,
    error_rate: f64,
    non_completion_rate: f64,
    retry_rate: f64,
    first_token_p95_ms: Option<u64>,
) -> f64 {
    let request_share = rate_or_zero(request_count, total_requests);
    let slow_score = first_token_p95_ms
        .map_or(0.0, |value| value as f64 / 30_000.0)
        .min(1.0);
    error_rate * 0.35
        + non_completion_rate * 0.25
        + retry_rate.min(1.0) * 0.20
        + request_share * 0.10
        + slow_score * 0.10
}

fn usd_cost(costs: &[CurrencyCost]) -> Option<DecimalAmount> {
    costs
        .iter()
        .find(|cost| cost.currency.eq_ignore_ascii_case("USD"))
        .map(|cost| cost.amount.clone())
}

impl DefaultObservabilityService {
    async fn enrich_dashboard_quotas(&self, accounts: &mut [DashboardAccountUsage]) {
        if accounts.is_empty() {
            return;
        }
        let now = Utc::now();
        let ids = accounts
            .iter()
            .map(|account| account.account_id.clone())
            .collect::<Vec<_>>();
        let mut rolling_usage = self
            .accounts
            .load_account_usage(
                TimeRange {
                    start: now - Duration::hours(24),
                    end: now,
                },
                &ids,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|usage| (usage.account_id.clone(), usage))
            .collect::<HashMap<_, _>>();
        let providers = self.providers.clone();
        let quota_reads = accounts.iter().map(|account| {
            let rolling_usage = rolling_usage.remove(&account.account_id);
            let account_id = ProviderAccountId::new(account.account_id.clone()).ok();
            let provider = ProviderKind::new(account.provider_kind.clone())
                .ok()
                .and_then(|kind| providers.require(&kind).ok());
            async move {
                let (Some(account_id), Some(provider)) = (account_id, provider) else {
                    return None;
                };
                provider
                    .quota(ProviderQuotaRequest {
                        account_id,
                        refresh: false,
                        rolling_usage,
                    })
                    .await
                    .ok()
            }
        });
        let quotas = futures::future::join_all(quota_reads).await;
        for (account, quota) in accounts.iter_mut().zip(quotas) {
            if let Some(mut quota) = quota {
                quota.fill_missing_plan_type(&mut account.plan_type);
                quota.apply_limit_reached_display();
                account.quota_used_percent = quota.representative_used_percent();
                account.quota_window = quota.representative_window().cloned();
            }
        }
    }

    /// 补全当前账号套餐展示，并尽力把可校验的总额升级为完整分解；单条脏数据（非法 Provider kind、
    /// 不支持的来源或费用规则失败）只保留该条已存的总额，不影响整页返回。
    fn enrich_list_records(&self, records: &mut [crate::model::observability::UsageListRecord]) {
        for record in records {
            if let Some(headers) = record.rate_limit_headers.take()
                && let Some(kind) = record
                    .provider_kind
                    .as_deref()
                    .and_then(|v| ProviderKind::new(v).ok())
                && let Ok(provider) = self.providers.require(&kind)
            {
                record.quota_credits_used = provider.response_used_quota_credits(&headers);
            }
            record.provider_account_plan_type_display = record
                .provider_account_plan_type_display
                .take()
                .or_else(|| {
                    record.provider_kind.as_deref().and_then(|provider| {
                        self.providers.plan_type_display(
                            provider,
                            record.provider_account_plan_type.as_deref(),
                        )
                    })
                });
            let Some(UsageBilling::Total { source, total }) = record.billing.as_ref() else {
                continue;
            };
            if !matches!(source.as_str(), "calculated" | "provider_reported") {
                continue;
            }
            let (Some(provider), Some(upstream_model_id)) = (
                record.provider_kind.as_deref(),
                record.upstream_model_id.as_ref(),
            ) else {
                continue;
            };
            let Ok(provider_kind) = ProviderKind::new(provider.to_owned()) else {
                continue;
            };
            let input = ProviderBillingInput {
                upstream_model_id: upstream_model_id.clone(),
                service_tier: record.service_tier.clone(),
                input_tokens: record.input_tokens,
                output_tokens: record.output_tokens,
                cached_tokens: record.cached_tokens,
                cache_write_tokens: record.cache_write_tokens,
                total: total.clone(),
            };
            if let Ok(Some(breakdown)) = self.providers.calculated_billing(&provider_kind, &input) {
                record.billing = Some(UsageBilling::Calculated(Box::new(breakdown)));
            }
        }
    }

    fn enrich_detail_billing(&self, records: &mut [crate::model::observability::UsageRecord]) {
        for record in records {
            let Some(UsageBilling::Total { source, total }) = record.billing.as_ref() else {
                continue;
            };
            if !matches!(source.as_str(), "calculated" | "provider_reported") {
                continue;
            }
            let (Some(provider), Some(upstream_model_id)) = (
                record.provider_kind.as_deref(),
                record.upstream_model_id.as_ref(),
            ) else {
                continue;
            };
            let Ok(provider_kind) = ProviderKind::new(provider.to_owned()) else {
                continue;
            };
            let input = ProviderBillingInput {
                upstream_model_id: upstream_model_id.clone(),
                service_tier: record.service_tier.clone(),
                input_tokens: record.input_tokens,
                output_tokens: record.output_tokens,
                cached_tokens: record.cached_tokens,
                cache_write_tokens: record.cache_write_tokens,
                total: total.clone(),
            };
            if let Ok(Some(breakdown)) = self.providers.calculated_billing(&provider_kind, &input) {
                record.billing = Some(UsageBilling::Calculated(Box::new(breakdown)));
            }
        }
    }
}

/// 按指定时刻计算中国自然日的 96 个 15 分钟健康桶。
#[must_use]
fn health_timeline_at(
    records: &[RequestMetricPoint],
    now: DateTime<Utc>,
    timezone: DeploymentTimeZone,
) -> HealthTimeline {
    let current_slot = quarter_hour_start(now);
    let start = timezone.day_start(now).unwrap_or(now);
    let mut buckets = (0..HEALTH_TIMELINE_SLOTS)
        .map(|index| {
            (
                start + Duration::minutes(HEALTH_TIMELINE_SLOT_MINUTES * index),
                RequestHealth::default(),
            )
        })
        .collect::<Vec<_>>();
    for record in records {
        if record.bucket_start < start || record.bucket_start > now {
            continue;
        }
        let record_slot = quarter_hour_start(record.bucket_start);
        if let Some((_, bucket)) = buckets
            .iter_mut()
            .find(|(bucket_start, _)| *bucket_start == record_slot)
        {
            bucket.add_metrics(&record.metrics);
        }
    }

    let totals = buckets
        .iter()
        .filter(|(bucket_start, _)| *bucket_start <= current_slot)
        .fold(RequestHealth::default(), |mut totals, (_, bucket)| {
            totals.add_window(*bucket);
            totals
        });
    HealthTimeline {
        reliability_percent: health_reliability(totals),
        status: health_status(totals, false),
        success_requests: totals.success_requests,
        failed_requests: totals.failed_requests,
        cancelled_requests: totals.cancelled_requests,
        incomplete_requests: totals.incomplete_requests,
        caller_error_requests: totals.caller_error_requests,
        points: buckets
            .into_iter()
            .map(|(bucket_start, bucket)| HealthTimelinePoint {
                bucket_start,
                status: health_status(bucket, bucket_start > current_slot),
                reliability_percent: health_reliability(bucket),
                success_requests: bucket.success_requests,
                failed_requests: bucket.failed_requests,
                cancelled_requests: bucket.cancelled_requests,
                incomplete_requests: bucket.incomplete_requests,
                caller_error_requests: bucket.caller_error_requests,
            })
            .collect(),
    }
}

fn trend(kind: TrendKind, points: Vec<RequestMetricPoint>) -> Result<Trend, AdminError> {
    let mut metrics = RequestMetrics::default();
    let mut coverage = CostCoverage::default();
    let mut costs = BTreeMap::<String, DecimalAmount>::new();
    for point in &points {
        add_request_metrics(&mut metrics, &point.metrics);
        coverage.provider_reported_count = coverage
            .provider_reported_count
            .saturating_add(point.cost_coverage.provider_reported_count);
        coverage.calculated_count = coverage
            .calculated_count
            .saturating_add(point.cost_coverage.calculated_count);
        coverage.partial_count = coverage
            .partial_count
            .saturating_add(point.cost_coverage.partial_count);
        coverage.unavailable_count = coverage
            .unavailable_count
            .saturating_add(point.cost_coverage.unavailable_count);
        coverage.not_billable_count = coverage
            .not_billable_count
            .saturating_add(point.cost_coverage.not_billable_count);
        for cost in &point.costs {
            if let Some(amount) = costs.get_mut(&cost.currency) {
                *amount = amount
                    .checked_add(&cost.amount)
                    .ok_or_else(|| AdminError::internal("成本聚合结果超出数值范围"))?;
            } else {
                costs.insert(cost.currency.clone(), cost.amount.clone());
            }
        }
    }
    let average_latency_ms = average(metrics.latency_sum_ms, metrics.latency_count);
    let error_count = RequestHealth::from_metrics(&metrics).non_success_requests();
    let success_rate = ratio(
        metrics.success_count,
        RequestHealth::from_metrics(&metrics).eligible_requests(),
    );
    let cache_hit_request_rate = ratio(
        metrics.cache_hit_request_count,
        metrics.cache_eligible_request_count,
    );
    let peak_first_token_p95_ms = points
        .iter()
        .filter_map(|point| point.metrics.first_token_latency_percentiles.p95_ms)
        .map(|value| value.as_f64())
        .reduce(f64::max);
    let peak_latency_p95_ms = points
        .iter()
        .filter_map(|point| point.metrics.latency_percentiles.p95_ms)
        .map(|value| value.as_f64())
        .reduce(f64::max);
    let minimum_output_throughput_p50 = points
        .iter()
        .filter_map(|point| point.metrics.output_throughput_p50)
        .min();
    Ok(Trend {
        kind,
        points: points.into_iter().map(trend_point).collect(),
        summary: TrendSummary {
            request_count: metrics.request_count,
            input_tokens: metrics.input_tokens,
            output_tokens: metrics.output_tokens,
            cached_tokens: metrics.cached_tokens,
            total_tokens: metrics.total_tokens,
            error_count,
            average_latency_ms,
            max_latency_ms: metrics.max_latency_ms,
            min_latency_ms: metrics.min_latency_ms,
            peak_first_token_p95_ms,
            peak_latency_p95_ms,
            minimum_output_throughput_p50,
            success_rate,
            cache_hit_request_rate,
            costs: costs
                .into_iter()
                .map(|(currency, amount)| CurrencyCost { currency, amount })
                .collect(),
            cost_coverage: coverage,
        },
    })
}

fn trend_point(point: RequestMetricPoint) -> TrendPoint {
    let error_count = RequestHealth::from_metrics(&point.metrics).non_success_requests();
    TrendPoint {
        bucket_start: point.bucket_start,
        granularity: point.granularity,
        error_count,
        average_latency_ms: average(point.metrics.latency_sum_ms, point.metrics.latency_count),
        average_first_token_latency_ms: average(
            point.metrics.first_token_latency_sum_ms,
            point.metrics.first_token_latency_count,
        ),
        cached_token_rate: rate_or_zero(point.metrics.cached_tokens, point.metrics.input_tokens),
        cache_hit_request_rate: ratio(
            point.metrics.cache_hit_request_count,
            point.metrics.cache_eligible_request_count,
        ),
        success_rate: ratio(
            point.metrics.success_count,
            RequestHealth::from_metrics(&point.metrics).eligible_requests(),
        ),
        metrics: point.metrics,
        cost_coverage: point.cost_coverage,
        costs: point.costs,
    }
}

fn dashboard_period_metrics<'a>(
    metrics: impl IntoIterator<Item = &'a RequestMetrics>,
) -> DashboardPeriodMetrics {
    let mut result = DashboardPeriodMetrics::default();
    for metrics in metrics {
        result.request_count = result.request_count.saturating_add(metrics.request_count);
        result.input_tokens = result.input_tokens.saturating_add(metrics.input_tokens);
        result.output_tokens = result.output_tokens.saturating_add(metrics.output_tokens);
        result.cached_tokens = result.cached_tokens.saturating_add(metrics.cached_tokens);
        result.total_tokens = result.total_tokens.saturating_add(metrics.total_tokens);
    }
    result.cached_token_rate = rate_or_zero(result.cached_tokens, result.input_tokens);
    result.observed_cached_token_rate = ratio(result.cached_tokens, result.input_tokens);
    result
}

fn add_request_metrics(total: &mut RequestMetrics, value: &RequestMetrics) {
    total.request_count = total.request_count.saturating_add(value.request_count);
    total.success_count = total.success_count.saturating_add(value.success_count);
    total.failure_count = total.failure_count.saturating_add(value.failure_count);
    total.cancelled_count = total.cancelled_count.saturating_add(value.cancelled_count);
    total.incomplete_count = total
        .incomplete_count
        .saturating_add(value.incomplete_count);
    total.caller_error_count = total
        .caller_error_count
        .saturating_add(value.caller_error_count);
    total.input_tokens = total.input_tokens.saturating_add(value.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(value.output_tokens);
    total.cached_tokens = total.cached_tokens.saturating_add(value.cached_tokens);
    total.cache_write_tokens = total
        .cache_write_tokens
        .saturating_add(value.cache_write_tokens);
    total.reasoning_tokens = total
        .reasoning_tokens
        .saturating_add(value.reasoning_tokens);
    total.total_tokens = total.total_tokens.saturating_add(value.total_tokens);
    total.first_token_latency_sum_ms = total
        .first_token_latency_sum_ms
        .saturating_add(value.first_token_latency_sum_ms);
    total.first_token_latency_count = total
        .first_token_latency_count
        .saturating_add(value.first_token_latency_count);
    total.latency_sum_ms = total.latency_sum_ms.saturating_add(value.latency_sum_ms);
    total.latency_count = total.latency_count.saturating_add(value.latency_count);
    total.min_latency_ms = match (total.min_latency_ms, value.min_latency_ms) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    };
    total.max_latency_ms = match (total.max_latency_ms, value.max_latency_ms) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    };
    total.cache_eligible_request_count = total
        .cache_eligible_request_count
        .saturating_add(value.cache_eligible_request_count);
    total.cache_hit_request_count = total
        .cache_hit_request_count
        .saturating_add(value.cache_hit_request_count);
}

fn average(sum: u64, count: u64) -> Option<u64> {
    (count > 0).then(|| sum / count)
}

fn ratio(numerator: u64, denominator: u64) -> Option<f64> {
    (denominator > 0).then(|| numerator as f64 / denominator as f64)
}

fn rate_or_zero(numerator: u64, denominator: u64) -> f64 {
    ratio(numerator, denominator).unwrap_or(0.0)
}

fn health_status(bucket: RequestHealth, is_future: bool) -> HealthStatus {
    let eligible_requests = bucket.eligible_requests();
    if is_future {
        HealthStatus::Future
    } else if eligible_requests == 0 {
        HealthStatus::NoData
    } else if bucket.success_requests == 0
        && bucket.non_success_requests() >= HEALTH_TIMELINE_UNAVAILABLE_FAILURE_THRESHOLD
    {
        HealthStatus::Unavailable
    } else if eligible_requests < HEALTH_TIMELINE_MIN_SAMPLE_SIZE {
        HealthStatus::LowSample
    } else if health_reliability(bucket)
        .is_some_and(|reliability| reliability < HEALTH_TIMELINE_STABLE_RELIABILITY)
    {
        HealthStatus::Unstable
    } else {
        HealthStatus::Stable
    }
}

fn health_reliability(bucket: RequestHealth) -> Option<f64> {
    let eligible_requests = bucket.eligible_requests();
    (eligible_requests > 0)
        .then(|| bucket.success_requests as f64 / eligible_requests as f64 * 100.0)
}

fn quarter_hour_start(value: DateTime<Utc>) -> DateTime<Utc> {
    let elapsed = value
        .timestamp()
        .rem_euclid(HEALTH_TIMELINE_SLOT_MINUTES * 60);
    value - Duration::seconds(elapsed) - Duration::nanoseconds(i64::from(value.nanosecond()))
}

use crate::{model::observability::UsageBillingProjection, ports::store::UsageBillingProjector};
pub struct ProviderUsageBillingProjector {
    providers: ProviderAdminRegistry,
}

impl ProviderUsageBillingProjector {
    #[must_use]
    pub fn new(providers: ProviderAdminRegistry) -> Self {
        Self { providers }
    }
}

impl UsageBillingProjector for ProviderUsageBillingProjector {
    fn project(
        &self,
        fact: &UsageCalculatedBillingFact,
    ) -> Result<UsageBillingProjection, AdminError> {
        let Ok(provider_kind) = ProviderKind::new(fact.provider_kind.clone()) else {
            return Ok(UsageBillingProjection::default());
        };
        let input = ProviderBillingInput {
            upstream_model_id: fact.upstream_model_id.clone(),
            service_tier: fact.service_tier.clone(),
            input_tokens: fact.input_tokens,
            output_tokens: fact.output_tokens,
            cached_tokens: fact.cached_tokens,
            cache_write_tokens: fact.cache_write_tokens,
            total: fact.total.clone(),
        };
        let breakdown = match fact
            .breakdown
            .as_ref()
            .filter(|breakdown| breakdown.total_amount == input.total)
            .cloned()
            .map_or_else(
                || self.providers.calculated_billing(&provider_kind, &input),
                |breakdown| Ok(Some(breakdown)),
            ) {
            Ok(breakdown) => breakdown,
            Err(error) if error.kind() == ProviderAdminErrorKind::Unsupported => {
                return Ok(UsageBillingProjection::default());
            }
            Err(error) => return Err(map_provider_error(error, "usage billing")),
        };
        let Some(breakdown) = breakdown else {
            return Ok(UsageBillingProjection::default());
        };
        if !breakdown
            .standard_amount
            .currency
            .eq_ignore_ascii_case("USD")
        {
            return Ok(UsageBillingProjection::default());
        }
        Ok(UsageBillingProjection {
            standard_amount: Some(breakdown.standard_amount.amount.clone()),
            no_cache_amount: no_cache_cost(fact, &breakdown),
        })
    }
}

fn projected_cost_scenarios(
    points: Vec<crate::model::observability::UsageProjectedCostPoint>,
) -> Result<UsageCostScenarios, AdminError> {
    let mut costs = UsageCostScenarios::default();
    for point in points {
        if let Some(amount) = point.standard_amount {
            costs.standard.add(point.bucket_start, amount)?;
        }
        if let Some(amount) = point.no_cache_amount {
            costs.no_cache.add(point.bucket_start, amount)?;
        }
    }
    Ok(costs)
}
