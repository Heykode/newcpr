//! 用完整刻钟计数和同快照源差量定位精确页码，避免每页扫描整个保留期

use super::query::{collection_for, push_collection_filter, push_summary_buckets};
use super::*;
use admin_observability::UsageRecordStatus;
use futures::TryStreamExt;

enum ReadVersion {
    Published,
    Before,
    Current,
    Recovered,
}

// NewCPR has independent exact model fields. Only paging can use these dimensions;
// other search terms still need the original source predicates.
fn page_collection(filter: &UsageRecordFilter) -> Option<&'static str> {
    let mut typed = filter.clone();
    let requested = typed.details.requested_model.take();
    let upstream = typed.details.upstream_model.take();
    typed.model = typed.model.or(requested).or(upstream);
    collection_for(&typed, None)
}

impl AnalyticsSnapshot<'_> {
    pub(crate) async fn projected_usage_counts(
        &mut self,
        page: &UsageRecordQuery,
    ) -> StoreResult<Option<BTreeMap<DateTime<Utc>, u64>>> {
        // 错误来源依赖完整错误正文，不从窄事实或汇总猜测。
        if matches!(page.record_status, UsageRecordStatus::Error(Some(_))) {
            return Ok(None);
        }
        let range = page.range;
        let filter = &page.filter;
        let Some(collection) = page_collection(filter) else {
            return Ok(None);
        };
        if !self.projection_covers(range) {
            return Ok(None);
        }
        let BucketPlan {
            quarters: buckets,
            spans,
            ..
        } = self.bucket_plan(range, false).await?;
        // 汇总和明细各自保留可用的索引条件，合并返回，空的恢复索引无需单独往返
        let mut query = QueryBuilder::<Postgres>::new("");
        if !buckets.is_empty() {
            push_summary_counts(&mut query, collection, &buckets, page);
            query.push(" union all ");
        }
        if !spans.is_empty() {
            push_fact_counts(&mut query, &spans, page, ReadVersion::Published);
            query.push(" union all ");
        }
        let whole = [(range.start, range.end)];
        if self.has_pending_requests().await? {
            for version in [ReadVersion::Before, ReadVersion::Current] {
                push_fact_counts(&mut query, &whole, page, version);
                query.push(" union all ");
            }
        }
        // 常规汇总排除恢复记录，明细按同一状态筛选补回
        push_fact_counts(&mut query, &whole, page, ReadVersion::Recovered);

        let mut counts = BTreeMap::<_, u64>::new();
        let mut additions = Vec::new();
        let mut removals = Vec::new();
        let mut rows = query.build().fetch(&mut *self.tx);
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|error| postgres_unavailable("read usage page counts").with_source(error))?
        {
            let start = get(&row, "bucket_start")?;
            let count = to_u64(get(&row, "request_count")?)?;
            let source = get::<&str>(&row, "source")?;
            match source {
                "remove" => removals.push((start, count)),
                "add" => additions.push((start, count)),
                "published" | "summary" => {
                    let total = counts.entry(start).or_default();
                    *total = total
                        .checked_add(count)
                        .ok_or_else(|| invalid("usage page count is inconsistent"))?;
                }
                _ => return Err(invalid("invalid usage page count source")),
            }
        }
        // UNION ALL 不保证顺序，先撤销待更新的投影，再加入当前版本和已恢复的交付
        for (start, value) in removals {
            let count = counts.entry(start).or_default();
            *count = count
                .checked_sub(value)
                .ok_or_else(|| invalid("usage page count is inconsistent"))?;
        }
        for (start, value) in additions {
            let count = counts.entry(start).or_default();
            *count = count
                .checked_add(value)
                .ok_or_else(|| invalid("usage page count is inconsistent"))?;
        }
        Ok(Some(counts))
    }
}

fn push_summary_counts(
    query: &mut QueryBuilder<Postgres>,
    collection: &str,
    buckets: &[ObservabilityRange],
    page: &UsageRecordQuery,
) {
    let filter = &page.filter;
    // NewCPR 的“全部”包含未形成交付用量的执行审计，与 push_record_status 一致。
    let count = match page.record_status {
        UsageRecordStatus::Success => "(counts->>'completed_request_count')::bigint",
        UsageRecordStatus::All | UsageRecordStatus::Error(_) => "request_count",
    };
    query.push(format!("select bucket_start,coalesce(sum({count}),0)::bigint as request_count,'summary'::text as source"));
    query
        .push(" from request_analytics_15m a where collection=")
        .push_bind(collection)
        .push(" and schema_version=")
        .push_bind(SCHEMA_VERSION)
        .push(" and histogram_version=")
        .push_bind(HISTOGRAM_VERSION);
    if matches!(page.record_status, UsageRecordStatus::Error(_)) {
        query.push(" and outcome in ('failed','incomplete')");
    }
    push_summary_buckets(query, buckets);
    push_collection_filter(query, collection, filter);
    let requested = if matches!(collection, "account_model" | "key_model") {
        3
    } else {
        2
    };
    for (position, model) in [
        (requested, &filter.details.requested_model),
        (requested + 1, &filter.details.upstream_model),
    ] {
        if let Some(model) = model {
            query
                .push(format!(" and dimensions[{position}]="))
                .push_bind(model.clone());
        }
    }
    query.push(" group by bucket_start");
}

fn push_fact_counts(
    query: &mut QueryBuilder<Postgres>,
    spans: &[(DateTime<Utc>, DateTime<Utc>)],
    page: &UsageRecordQuery,
    version: ReadVersion,
) {
    let (table, source) = match version {
        ReadVersion::Published => ("request_analytics_facts", "published"),
        ReadVersion::Before => ("request_analytics_facts", "remove"),
        ReadVersion::Current | ReadVersion::Recovered => ("request_analytics_source", "add"),
    };
    query.push(format!("select date_bin(interval '15 minutes',mr.started_at,timestamptz '2000-01-01 UTC') as bucket_start,count(*)::bigint as request_count,'{source}'::text as source"));
    query.push(format!(" from {table} mr"));
    if matches!(version, ReadVersion::Before | ReadVersion::Current) {
        query.push(" join request_analytics_pending_requests p on p.request_id=mr.id");
    }
    if let [(start, end)] = spans {
        query
            .push(" where mr.started_at >= ")
            .push_bind(*start)
            .push(" and mr.started_at < ")
            .push_bind(*end);
    } else {
        // 未覆盖段已合并且互不相交，按段走时间索引，不按脏桶数量拼接 SQL
        let (starts, ends): (Vec<_>, Vec<_>) = spans.iter().copied().unzip();
        query
            .push(" join unnest(")
            .push_bind(starts)
            .push("::timestamptz[],")
            .push_bind(ends)
            .push(
                "::timestamptz[]) as bounds(lo,hi)
                 on mr.started_at >= bounds.lo and mr.started_at < bounds.hi where true",
            );
    }
    if matches!(version, ReadVersion::Recovered) {
        // 恢复约束保证两列成对出现，显式限定引用以使用恢复请求的部分索引
        query.push(" and mr.recovery_request_id is not null and mr.recovered_at is not null");
    } else {
        push_unrecovered_request_filter(query, "mr");
    }
    push_record_status(query, page.record_status);
    push_usage_filter(query, &page.filter, "mr");
    query.push(" group by bucket_start");
}
