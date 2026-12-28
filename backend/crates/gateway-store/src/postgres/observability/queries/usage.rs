//! Usage 明细、诊断与过滤查询族。

use super::super::*;
use serde_json::Value;

const MODEL_DIAGNOSTIC_DIMENSION_SQL: &str =
    "coalesce(mr.upstream_model_id, mr.requested_model_id)";
const KEY_MODEL_DIAGNOSTIC_DIMENSION_SQL: &str = "json_build_array(mr.client_api_key_ref, coalesce(mr.upstream_model_id, mr.requested_model_id))::text";

pub(crate) fn push_usage_filter(
    query: &mut QueryBuilder<Postgres>,
    filter: &UsageRecordFilter,
    alias: &str,
) {
    push_business_request_filter(query, alias);
    push_request_search(query, &filter.details, alias, None);
    if let Some(value) = &filter.client_api_key_ref {
        query.push(format!(" and {alias}.client_api_key_ref = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.request_id {
        query.push(format!(" and {alias}.id = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.provider_account_ref {
        query.push(format!(" and {alias}.provider_account_ref = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.operation {
        let column = if value.starts_with('/') {
            "endpoint"
        } else {
            "operation"
        };
        query.push(format!(" and {alias}.{column} = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.provider_kind {
        query.push(format!(" and {alias}.provider_kind = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.model {
        query.push(format!(" and ({alias}.requested_model_id = "));
        query.push_bind(value.clone());
        query.push(format!(" or {alias}.upstream_model_id = "));
        query.push_bind(value.clone());
        query.push(")");
    }
    if let Some(value) = &filter.outcome {
        query.push(format!(" and {alias}.outcome = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = filter.status_code {
        query.push(format!(" and ({alias}.client_status_code = "));
        query.push_bind(i32::from(value));
        query.push(format!(" or {alias}.upstream_status_code = "));
        query.push_bind(i32::from(value));
        query.push(")");
    }
    if let Some(value) = &filter.transport {
        query.push(format!(" and ({alias}.client_transport = "));
        query.push_bind(value.clone());
        query.push(format!(" or {alias}.upstream_transport = "));
        query.push_bind(value.clone());
        query.push(")");
    }
    if let Some(value) = filter.attempt_index {
        query.push(format!(" and ({alias}.attempt_count = "));
        query.push_bind(i32::try_from(value).unwrap_or(i32::MAX));
        query.push(format!(
            " or exists (select 1 from ops_events attempt_event
                          where attempt_event.model_request_id = {alias}.id
                            and attempt_event.attempt_index = "
        ));
        query.push_bind(i32::try_from(value).unwrap_or(i32::MAX));
        query.push("))");
    }
    if let Some(value) = &filter.response_id {
        query.push(format!(" and ({alias}.client_response_id = "));
        query.push_bind(value.as_bytes().to_vec());
        query.push(format!(" or {alias}.upstream_response_id = "));
        query.push_bind(value.as_bytes().to_vec());
        query.push(")");
    }
    if let Some(value) = &filter.upstream_request_id {
        query.push(format!(" and {alias}.upstream_request_id = "));
        query.push_bind(value.clone());
    }
    if let Some(value) = &filter.search {
        let pattern = format!("%{}", literal_prefix_pattern(value));
        query.push(format!(" and ({alias}.id ilike "));
        query.push_bind(pattern.clone());
        for column in [
            "client_api_key_ref",
            "client_api_key_name_snapshot",
            "provider_account_ref",
            "provider_account_email_snapshot",
            "provider_account_name_snapshot",
            "requested_model_id",
            "upstream_model_id",
            "upstream_request_id",
            "provider_error_code",
            "error_message",
        ] {
            query.push(format!(" escape '\\' or {alias}.{column} ilike "));
            query.push_bind(pattern.clone());
        }
        if value.starts_with("sk_") {
            query.push(format!(
                " escape '\\' or exists (
                   select 1 from client_api_keys searched_client_key
                    where searched_client_key.id = {alias}.client_api_key_ref
                      and searched_client_key.key like "
            ));
            query.push_bind(literal_prefix_pattern(value));
            query.push(" escape '\\')");
        } else {
            query.push(" escape '\\'");
        }
        query.push(format!(" or exists (select 1 from provider_accounts searched_account where searched_account.id = {alias}.provider_account_ref and concat_ws(' ', searched_account.name, searched_account.email, searched_account.custom_name) ilike "));
        query.push_bind(pattern.clone()).push(" escape '\\')");
        query.push(format!(" or exists (select 1 from client_api_keys searched_key where searched_key.id = {alias}.client_api_key_ref and searched_key.name ilike "));
        query.push_bind(pattern).push(" escape '\\')");
        query.push(")");
    }
}

pub(crate) fn literal_prefix_pattern(value: &str) -> String {
    format!(
        "{}%",
        value
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

// Read the already captured response clock without changing inference or historical rows.
// Keep this projection shared by details and aggregate TPS; malformed legacy values stay unknown.
pub(super) const UPSTREAM_RESPONSE_MS_SQL: &str = r#"jsonb_path_query_first(mr.provider_observation_json,
       'strict $.upstreamTimingMetrics.upstreamResponseMs ? (@.type() == "number" && @ > 0 && @ <= 9223372036854775807 && @.floor() == @)',
       '{}'::jsonb, true)::bigint"#;

const SAVED_ERROR_FACTS: &str = "(select exists (
              select 1 from (values
                (saved_error.body -> 'code'),
                (saved_error.body -> 'type'),
                (saved_error.body -> 'message')
              ) as field(value)
              where jsonb_typeof(field.value) = 'string' and field.value <> '\"\"'::jsonb
            ) as has_upstream_error,
            coalesce(
              case when jsonb_typeof(saved_error.body -> 'message') = 'string'
                then nullif(saved_error.body ->> 'message', '') end,
              case when saved_upstream.body ->> 'type' = 'websocket.close'
                and jsonb_typeof(saved_upstream.body -> 'reason') = 'string'
                then nullif(saved_upstream.body ->> 'reason', '') end
            ) as upstream_error_message,
            case when saved_upstream.body ->> 'type' = 'websocket.close'
              and jsonb_typeof(saved_upstream.body -> 'code') = 'number'
              and (saved_upstream.body ->> 'code') ~ '^[0-9]{1,5}$'
              and (saved_upstream.body -> 'code') <= '65535'::jsonb
              then saved_upstream.body ->> 'code'
            end as websocket_close_code
     from lateral (
       select case when pg_input_is_valid(mr.raw_upstream_error, 'jsonb') then
         case when jsonb_typeof(mr.raw_upstream_error::jsonb -> 'upstream') = 'string'
           and pg_input_is_valid(mr.raw_upstream_error::jsonb ->> 'upstream', 'jsonb')
           then (mr.raw_upstream_error::jsonb ->> 'upstream')::jsonb
         end
       end as body
       -- 保留子查询边界，让错误字段和关闭码复用同一行已解码的上游正文
       offset 0
     ) saved_upstream
     cross join lateral (
       select coalesce(saved_upstream.body -> 'error', saved_upstream.body #> '{response,error}') as body
     ) saved_error) facts";

fn usage_list_record_select() -> String {
    format!(
    "select {UPSTREAM_RESPONSE_MS_SQL} as upstream_response_ms, mr.provider_observation_json->'upstreamTimingMetrics' as upstream_timing, mr.id, mr.outcome, mr.provider_error_code as error_code, mr.error_message, coalesce(mr.client_api_key_name_snapshot, ck.name) as client_api_key_name, mr.billing_snapshot_json,
            mr.error_kind, mr.upstream_status_code, mr.client_status_code,
            facts.has_upstream_error, facts.websocket_close_code, facts.upstream_error_message, mr.retry_after_ms,
            mr.continuation_unavailable_reason, mr.upstream_connection_exit_reason,
            (mr.recovery_request_id is not null and mr.recovered_at is not null) as recovered,
            mr.endpoint, mr.client_transport, mr.requested_model_id,
            mr.provider_kind, mr.provider_account_ref,
            case when mr.outcome='succeeded' and mr.request_kind is distinct from 'prewarm'
                then mr.provider_observation_json->'rateLimitHeaders' end as rate_limit_headers,
            mr.provider_account_name_snapshot as provider_account_name,
            mr.provider_account_email_snapshot as provider_account_email,
            account.platform_icon,
            account.custom_name as provider_account_custom_name,
            mr.provider_account_plan_type_snapshot as provider_account_plan_type,
       mr.provider_account_plan_type_display_snapshot as provider_account_plan_type_display,
            mr.provider_account_authentication_kind_snapshot
              as provider_account_authentication_kind,
            mr.upstream_model_id, mr.upstream_transport, mr.service_tier,
            (mr.provider_observation_json #> '{{turnState,summary}}')::text as turn_state_summary_json,
            mr.input_tokens, mr.output_tokens, mr.cached_tokens, mr.cache_write_tokens,
            mr.reasoning_tokens, mr.image_input_tokens, mr.image_output_tokens,
            mr.total_tokens, mr.cost_source, mr.cost_amount::text, mr.cost_currency,
            mr.transport_decision_wait_ms, mr.connect_ms, mr.headers_ms,
            mr.first_event_ms, mr.first_reasoning_ms, mr.first_text_ms, mr.first_token_ms,
            mr.provider_processing_ms, mr.latency_ms, mr.admission_decision_ms,
            mr.account_selection_wait_ms, mr.capacity_used_slots, mr.capacity_total_slots,
            host(mr.client_ip) as client_ip, mr.user_agent,
            mr.reasoning_effort,
            mr.provider_observation_json #>> '{{requestSummary,effectiveReasoningEffort}}' as effective_reasoning_effort, mr.reasoning_preset, mr.subagent_kind, mr.compact,
            mr.started_at
     from model_requests mr
     left join provider_accounts account on account.id = mr.provider_account_ref
     left join client_api_keys ck on ck.id = mr.client_api_key_ref
     cross join lateral {SAVED_ERROR_FACTS}")
}

fn usage_record_detail_select() -> String {
    format!(
    "select {UPSTREAM_RESPONSE_MS_SQL} as upstream_response_ms, mr.provider_observation_json->'upstreamTimingMetrics' as upstream_timing, mr.id, mr.client_api_key_ref, coalesce(mr.client_api_key_name_snapshot, ck.name) as client_api_key_name,
            mr.billing_snapshot_json, mr.config_revision,
            mr.routing_scope, mr.routing_group_refs, mr.routing_group_names_snapshot,
            mr.protocol, mr.operation,
            mr.endpoint, mr.client_transport, mr.requested_model_id,
            mr.provider_kind, mr.provider_account_ref,
            mr.provider_account_name_snapshot as provider_account_name,
            mr.provider_account_email_snapshot as provider_account_email,
            mr.provider_account_authentication_kind_snapshot
              as provider_account_authentication_kind,
            mr.upstream_model_id, mr.upstream_transport, mr.http_version, mr.websocket_pool,
            mr.service_tier, mr.provider_observation_json, mr.diagnostic_trace_json,
            mr.attempt_count, mr.upstream_send_state, mr.downstream_committed_at,
            mr.outcome, mr.client_status_code, mr.upstream_status_code,
            mr.client_response_id, mr.upstream_request_id, mr.upstream_response_id,
            mr.error_kind, mr.provider_error_code, mr.error_message, mr.retry_after_ms,
            mr.raw_upstream_error as error_details, mr.continuation_unavailable_reason, mr.upstream_connection_exit_reason,
            (mr.recovery_request_id is not null and mr.recovered_at is not null) as recovered,
            mr.input_tokens, mr.output_tokens, mr.cached_tokens, mr.cache_write_tokens,
            mr.reasoning_tokens, mr.image_input_tokens, mr.image_output_tokens,
            mr.total_tokens, mr.cost_source, mr.cost_amount::text,
            mr.cost_currency, mr.transport_decision_wait_ms, mr.connect_ms, mr.headers_ms,
            mr.first_event_ms, mr.first_reasoning_ms, mr.first_text_ms, mr.first_token_ms,
            mr.provider_processing_ms, mr.latency_ms, mr.admission_decision_ms,
            mr.account_selection_wait_ms, mr.capacity_used_slots, mr.capacity_total_slots,
            host(mr.client_ip) as client_ip,
            mr.user_agent, mr.reasoning_effort,
            mr.provider_observation_json #>> '{{requestSummary,effectiveReasoningEffort}}' as effective_reasoning_effort, mr.reasoning_preset, mr.request_kind,
            mr.subagent_kind, mr.compact, mr.image_generation_requested,
            mr.image_generation_succeeded, mr.started_at, mr.deadline_at, mr.completed_at
     from model_requests mr
     left join client_api_keys ck on ck.id = mr.client_api_key_ref")
}

pub(crate) async fn list_usage_records(
    connection: &mut ObservabilityConnection,
    query: UsageRecordQuery,
) -> StoreResult<UsageRecordPage> {
    query.filter.validate()?;
    let mut snapshot = analytics::AnalyticsSnapshot::new_for_accounts(connection).await?;
    let locate_first = query.filter.details.requested_model.is_some()
        || query.filter.details.upstream_model.is_some();
    let counts = if query.current_page > 1 || locate_first {
        projected_usage_counts(&mut snapshot, &query).await?
    } else {
        None
    };
    // 第一页未填满时，当前快照中的行数已是精确总数，无需再次扫描计数
    let (total, items) = if query.current_page == 1 && counts.is_none() {
        let items = list_usage_record_items(&mut snapshot.tx, &query, None).await?;
        let total = if items.len() < usize::from(query.page_size.get()) {
            items.len() as u64
        } else if !locate_first
            && let Some(counts) = projected_usage_counts(&mut snapshot, &query).await?
        {
            counts.values().try_fold(0_u64, |sum, count| {
                sum.checked_add(*count)
                    .ok_or_else(|| invalid("usage count overflows u64"))
            })?
        } else {
            count_usage_records(&mut snapshot.tx, &query).await?
        };
        (total, items)
    } else {
        let (total, page) = if let Some(counts) = counts {
            time_page_from_segments(
                counts.into_iter().rev(),
                query.range,
                observability_page_offset(query.current_page, query.page_size)?,
                query.page_size,
                TimeDelta::minutes(15),
            )?
        } else {
            usage_time_page(&mut snapshot.tx, &query).await?
        };
        let items = match page {
            Some(page) => list_usage_record_items_at(&mut snapshot.tx, &query, page).await?,
            None => Vec::new(),
        };
        (total, items)
    };
    snapshot.finish().await?;
    Ok(UsageRecordPage {
        items,
        current_page: query.current_page,
        page_size: query.page_size.get(),
        total,
    })
}

pub(crate) async fn list_usage_record_items(
    connection: &mut PgConnection,
    query: &UsageRecordQuery,
    total: Option<u64>,
) -> StoreResult<Vec<UsageListRecord>> {
    let page = TimePage {
        range: query.range,
        offset: observability_page_offset(query.current_page, query.page_size)?,
        total,
    };
    list_usage_record_items_at(connection, query, page).await
}

async fn list_usage_record_items_at(
    connection: &mut PgConnection,
    query: &UsageRecordQuery,
    page: TimePage,
) -> StoreResult<Vec<UsageListRecord>> {
    query.filter.validate()?;
    let mut offset = page.offset;
    let mut limit = i64::from(query.page_size.get());
    let mut ascending = false;
    if let Some(total) = page.total {
        let total = i64::try_from(total).map_err(|_| invalid("usage count overflows i64"))?;
        if offset >= total {
            return Ok(Vec::new());
        }
        limit = limit.min(total - offset);
        let reverse_offset = total - offset - limit;
        if reverse_offset < offset {
            offset = reverse_offset;
            ascending = true;
        }
    }
    let mut statement = QueryBuilder::<Postgres>::new(
        "with candidate_page as materialized (select mr.id, mr.started_at from model_requests mr",
    );
    statement.push(" where mr.started_at >= ");
    statement.push_bind(page.range.start);
    statement.push(" and mr.started_at < ");
    statement.push_bind(page.range.end);
    push_record_status(&mut statement, query.record_status);
    push_usage_filter(&mut statement, &query.filter, "mr");
    statement.push(if ascending {
        " order by mr.started_at, mr.id limit "
    } else {
        " order by mr.started_at desc, mr.id desc limit "
    });
    statement.push_bind(limit);
    statement.push(" offset ");
    statement.push_bind(offset);
    statement.push(") ");
    statement.push(usage_list_record_select());
    statement.push(
        " join candidate_page page on page.id = mr.id order by page.started_at desc, page.id desc",
    );
    let rows = statement
        .build()
        .fetch_all(&mut *connection)
        .await
        .map_err(|error| postgres_unavailable("list usage records").with_source(error))?;
    let items = rows
        .iter()
        .map(usage_list_record_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
    Ok(items)
}

// Locate global page ranks within minute buckets before reading wide records.
pub(crate) struct TimePage {
    pub(crate) range: ObservabilityRange,
    pub(crate) offset: i64,
    pub(crate) total: Option<u64>,
}

pub(crate) fn time_page_from_counts(
    rows: &[sqlx::postgres::PgRow],
    range: ObservabilityRange,
    offset: i64,
    page_size: ObservabilityPageSize,
) -> StoreResult<(u64, Option<TimePage>)> {
    let counts = rows
        .iter()
        .map(|row| {
            Ok((
                get(row, "bucket_start")?,
                to_u64(get(row, "request_count")?)?,
            ))
        })
        .collect::<StoreResult<Vec<_>>>()?;
    time_page_from_segments(counts, range, offset, page_size, TimeDelta::minutes(1))
}

async fn usage_time_page(
    connection: &mut PgConnection,
    query: &UsageRecordQuery,
) -> StoreResult<(u64, Option<TimePage>)> {
    let mut statement = QueryBuilder::<Postgres>::new(
        "select date_bin(interval '1 minute', mr.started_at, timestamptz 'epoch') as bucket_start,
                count(*)::bigint as request_count
         from model_requests mr where mr.started_at >= ",
    );
    statement.push_bind(query.range.start);
    statement.push(" and mr.started_at < ");
    statement.push_bind(query.range.end);
    push_record_status(&mut statement, query.record_status);
    push_usage_filter(&mut statement, &query.filter, "mr");
    statement.push(" group by bucket_start order by bucket_start desc");
    let rows = statement
        .build()
        .fetch_all(connection)
        .await
        .map_err(|error| postgres_unavailable("locate usage page").with_source(error))?;
    time_page_from_counts(
        &rows,
        query.range,
        observability_page_offset(query.current_page, query.page_size)?,
        query.page_size,
    )
}

pub(crate) async fn count_usage_records(
    connection: &mut PgConnection,
    query: &UsageRecordQuery,
) -> StoreResult<u64> {
    let mut statement = QueryBuilder::<Postgres>::new(
        "select count(*)::bigint from model_requests mr where mr.started_at >= ",
    );
    statement.push_bind(query.range.start);
    statement.push(" and mr.started_at < ");
    statement.push_bind(query.range.end);
    push_record_status(&mut statement, query.record_status);
    push_usage_filter(&mut statement, &query.filter, "mr");
    let total = statement
        .build_query_scalar::<i64>()
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| postgres_unavailable("count usage records").with_source(error))?;
    to_u64(total)
}

fn push_record_status(
    query: &mut QueryBuilder<Postgres>,
    status: admin_observability::UsageRecordStatus,
) {
    use admin_observability::UsageRecordStatus;
    match status {
        UsageRecordStatus::Success => push_completed_usage_fact_filter(query, "mr"),
        UsageRecordStatus::Error(origin) => {
            super::super::super::usage_facts::push_business_request_filter(query, "mr");
            query.push(" and mr.outcome in ('failed', 'incomplete')");
            if let Some(origin) = origin {
                push_usage_error_origin(query, origin);
            }
        }
        UsageRecordStatus::All => {
            super::super::super::usage_facts::push_business_request_filter(query, "mr");
        }
    }
}

fn push_usage_error_origin(
    statement: &mut QueryBuilder<Postgres>,
    origin: admin_observability::UsageErrorOrigin,
) {
    use admin_observability::{UsageErrorEvidence::*, UsageErrorOrigin};
    statement.push(" and case");
    for &(evidence, result) in UsageErrorOrigin::RULES {
        statement.push(" when ");
        match evidence {
            ProviderErrorCode => {
                statement.push("mr.provider_error_code <> ''");
            }
            UpstreamStatusAtLeast(min) => {
                statement
                    .push("mr.upstream_status_code >= ")
                    .push_bind(i32::from(min));
            }
            SavedUpstreamErrorOrClose => {
                statement.push("mr.raw_upstream_error is not null and (select facts.has_upstream_error or facts.websocket_close_code is not null from lateral ")
                    .push(SAVED_ERROR_FACTS).push(")");
            }
            ErrorKind(values) => {
                statement
                    .push("mr.error_kind = any(")
                    .push_bind(values)
                    .push(")");
            }
            Continuation(values) => {
                statement
                    .push("mr.continuation_unavailable_reason = any(")
                    .push_bind(values)
                    .push(")");
            }
            ConnectionExit(values) => {
                statement
                    .push("mr.upstream_connection_exit_reason = any(")
                    .push_bind(values)
                    .push(")");
            }
        }
        statement.push(" then ").push_bind(result.as_str());
    }
    statement
        .push(" else ")
        .push_bind(UsageErrorOrigin::Unknown.as_str())
        .push(" end = ")
        .push_bind(origin.as_str());
}

pub(crate) async fn usage_record_detail(
    connection: &mut PgConnection,
    request_id: &str,
) -> StoreResult<UsageRecordDetail> {
    require_nonempty("model request", "id", request_id)?;
    validate_text(request_id, MAX_FILTER_BYTES, "request ID")?;
    let mut statement = QueryBuilder::<Postgres>::new(usage_record_detail_select());
    statement.push(" where mr.id = ");
    statement.push_bind(request_id.to_owned());
    let row = statement
        .build()
        .fetch_optional(&mut *connection)
        .await
        .map_err(|error| postgres_unavailable("load usage record detail").with_source(error))?
        .ok_or_else(|| StoreError::NotFound {
            entity: "model request",
            id: request_id.to_owned(),
        })?;
    let request = usage_record_from_row(&row)?;
    let rows = sqlx::query(
        "select id, attempt_index, component, operation,
                provider_kind, provider_account_ref,
                provider_account_name_snapshot as provider_account_name,
                provider_account_email_snapshot as provider_account_email,
                provider_account_authentication_kind_snapshot
                  as provider_account_authentication_kind,
                upstream_model_id,
                failure_kind, status_code, provider_error_code, retry_after_ms,
                upstream_request_id, latency_ms, message, created_at
         from ops_events where model_request_id = $1
         order by attempt_index, created_at, id",
    )
    .bind(request_id)
    .fetch_all(&mut *connection)
    .await
    .map_err(|error| postgres_unavailable("load usage attempt observations").with_source(error))?;
    let mut attempts = rows
        .iter()
        .map(intermediate_attempt_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
    if request.attempt_count > 0 {
        attempts.push(final_attempt_from_request(&request));
    }
    let trace: Option<Value> = row
        .try_get("diagnostic_trace_json")
        .map_err(|error| postgres_unavailable("decode request trace").with_source(error))?;
    let related_requests = sqlx::query_scalar::<_, Value>(
        "select jsonb_build_object('requestId', related.id, 'outcome', related.outcome,
             'relation', case when related.id = current.recovery_request_id then 'recovered_by' else 'recovers' end,
             'completedAt', related.completed_at)
         from model_requests current join model_requests related
           on related.id = current.recovery_request_id or related.recovery_request_id = current.id
         where current.id = $1 order by related.started_at limit 20"
    ).bind(request_id).fetch_all(&mut *connection).await
        .map_err(|error| postgres_unavailable("load related recovery requests").with_source(error))?;
    Ok(UsageRecordDetail {
        replay: super::replay::replay_evidence(connection, &request, &related_requests).await?,
        request,
        attempts,
        trace,
        related_requests,
    })
}

pub(crate) fn intermediate_attempt_from_row(
    row: &sqlx::postgres::PgRow,
) -> StoreResult<UsageAttemptObservation> {
    Ok(UsageAttemptObservation {
        source: "ops_event".to_owned(),
        id: get(row, "id")?,
        attempt_index: to_u32(get(row, "attempt_index")?)?,
        component: get(row, "component")?,
        operation: get(row, "operation")?,
        provider_kind: get(row, "provider_kind")?,
        provider_account_ref: get(row, "provider_account_ref")?,
        provider_account_name: get(row, "provider_account_name")?,
        provider_account_email: get(row, "provider_account_email")?,
        provider_account_authentication_kind: get(row, "provider_account_authentication_kind")?,
        upstream_model_id: get(row, "upstream_model_id")?,
        upstream_transport: None,
        upstream_send_state: None,
        outcome: "failed".to_owned(),
        downstream_committed: None,
        status_code: optional_status(row, "status_code")?,
        provider_error_code: get(row, "provider_error_code")?,
        failure_kind: get(row, "failure_kind")?,
        retry_after_ms: optional_unsigned(row, "retry_after_ms")?,
        upstream_request_id: get(row, "upstream_request_id")?,
        latency_ms: optional_unsigned(row, "latency_ms")?,
        message: get(row, "message")?,
        input_tokens: None,
        output_tokens: None,
        cached_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        total_tokens: None,
        cost_source: None,
        cost_amount: None,
        cost_currency: None,
        occurred_at: get(row, "created_at")?,
    })
}

pub(crate) fn final_attempt_from_request(request: &UsageRecord) -> UsageAttemptObservation {
    UsageAttemptObservation {
        source: "model_request".to_owned(),
        id: format!("{}:final", request.id),
        attempt_index: request.attempt_count,
        component: "model_request".to_owned(),
        operation: request.operation.clone(),
        provider_kind: request.provider_kind.clone(),
        provider_account_ref: request.provider_account_ref.clone(),
        provider_account_name: request.provider_account_name.clone(),
        provider_account_email: request.provider_account_email.clone(),
        provider_account_authentication_kind: request.provider_account_authentication_kind.clone(),
        upstream_model_id: request.upstream_model_id.clone(),
        upstream_transport: request.upstream_transport.clone(),
        upstream_send_state: Some(request.upstream_send_state.clone()),
        outcome: request.outcome.clone(),
        downstream_committed: Some(request.downstream_committed_at.is_some()),
        status_code: request.upstream_status_code.or(request.client_status_code),
        provider_error_code: request.provider_error_code.clone(),
        failure_kind: request.error_kind.clone(),
        retry_after_ms: request.retry_after_ms,
        upstream_request_id: request.upstream_request_id.clone(),
        latency_ms: request.latency_ms,
        message: request.error_message.clone(),
        input_tokens: request.input_tokens,
        output_tokens: request.output_tokens,
        cached_tokens: request.cached_tokens,
        cache_write_tokens: request.cache_write_tokens,
        reasoning_tokens: request.reasoning_tokens,
        total_tokens: request.total_tokens,
        cost_source: Some(request.cost_source.clone()),
        cost_amount: request.cost_amount.clone(),
        cost_currency: request.cost_currency.clone(),
        occurred_at: request.completed_at.unwrap_or(request.started_at),
    }
}

pub(crate) async fn usage_diagnostics(
    connection: &mut PgConnection,
    range: ObservabilityRange,
    filter: &UsageRecordFilter,
    dimension: DiagnosticDimension,
    page: Option<DiagnosticPageQuery>,
) -> StoreResult<DiagnosticObservationPage> {
    filter.validate()?;
    let page = if dimension == DiagnosticDimension::KeyModel {
        Some(page.unwrap_or(DiagnosticPageQuery {
            current_page: 1,
            page_size: 20,
        }))
    } else if page.is_some() {
        return Err(invalid("pagination requires key/model diagnostics"));
    } else {
        None
    };
    let page_size = page.map_or(DIAGNOSTIC_LIMIT, |page| i64::from(page.page_size));
    let offset = if let Some(page) = page {
        observability_page_offset(
            page.current_page,
            ObservabilityPageSize::new(page.page_size)?,
        )?
    } else {
        0
    };
    let dimension_sql = diagnostic_dimension_sql(dimension);
    let completed_usage = completed_usage_fact_predicate("mr");
    let mut statement = QueryBuilder::<Postgres>::new("with matched as (select ");
    statement.push(dimension_sql);
    statement.push(format!(
        " as dimension_name, mr.outcome, mr.attempt_count, mr.total_tokens,
                mr.latency_ms, mr.first_token_ms, mr.cost_source, mr.cost_amount,
                mr.cost_currency, mr.downstream_committed_at, mr.client_transport,
                mr.client_status_code, ({completed_usage}) as is_completed_usage
         from model_requests mr where mr.started_at >= ",
    ));
    statement.push_bind(range.start);
    statement.push(" and mr.started_at < ");
    statement.push_bind(range.end);
    push_unrecovered_request_filter(&mut statement, "mr");
    push_diagnostic_dimension_filter(&mut statement, dimension);
    push_usage_filter(&mut statement, filter, "mr");
    statement.push(
        "), aggregated as (
           select dimension_name, cost_currency,
                  grouping(cost_currency)::integer as currency_grouping,
                  count(*)::bigint as request_count,
                  count(*) filter (where outcome = 'succeeded')::bigint as success_count,
                  count(*) filter (where outcome = 'failed')::bigint as failure_count,
                  coalesce(sum(attempt_count), 0)::bigint as attempt_count,
                  coalesce(sum(total_tokens) filter (where is_completed_usage), 0)::bigint
                    as total_tokens,
                  trunc(avg(latency_ms) filter (where is_completed_usage))::bigint
                    as average_latency_ms,
                  round(percentile_cont(0.95) within group (order by latency_ms)
                    filter (where is_completed_usage))::bigint
                    as latency_p95_ms,
                  round(percentile_cont(0.95) within group (order by first_token_ms)
                    filter (where is_completed_usage))::bigint
                    as first_token_p95_ms,
                  count(*) filter (where outcome = 'cancelled')::bigint as cancelled_count,
                  count(*) filter (where outcome = 'incomplete')::bigint as incomplete_count,
                  count(*) filter (where outcome = 'failed' and client_status_code between 400 and 499)::bigint as caller_error_count,
                  coalesce(sum(greatest(attempt_count - 1, 0)), 0)::bigint as retry_count,
                  count(*) filter (where attempt_count > 1)::bigint as retried_request_count,
                  count(*) filter (
                    where is_completed_usage and cost_source = 'provider_reported'
                  )::bigint
                    as provider_reported_count,
                  count(*) filter (
                    where is_completed_usage and cost_source = 'calculated'
                  )::bigint
                    as calculated_count,
                  count(*) filter (
                    where is_completed_usage and cost_source = 'unavailable'
                  )::bigint
                    as unavailable_count,
                  sum(cost_amount) filter (
                    where is_completed_usage
                  )::text as amount
             from matched
            group by dimension_name, grouping sets ((), (cost_currency))
         ), selected_dimensions as (
           select dimension_name,
                  sum(request_count) over ()::bigint as total_request_count,
                  row_number() over (order by request_count desc, dimension_name)
                    as sort_position
             from aggregated
            where currency_grouping = 1
            order by request_count desc, dimension_name limit ",
    );
    // Fetch one extra dimension, not one extra currency row.
    statement.push_bind(page_size + i64::from(page.is_some()));
    statement.push(" offset ");
    statement.push_bind(offset);
    statement.push(
        ")
         select aggregated.*, selected.total_request_count,
                coalesce(nullif(btrim(historical.provider_account_name_snapshot), ''),
                         nullif(btrim(historical.provider_account_email_snapshot), ''), aggregated.dimension_name) as display_name,
                nullif(btrim(historical.provider_account_email_snapshot), '') as account_email,
                historical.provider_kind as account_provider_kind,
                historical.provider_account_authentication_kind_snapshot as account_authentication_kind,
                historical.provider_account_plan_type_display_snapshot as account_plan_type_display,
                historical.provider_account_plan_type_snapshot as account_plan_type
           from aggregated
           join selected_dimensions selected using (dimension_name)
           left join lateral (
             select provider_kind, provider_account_authentication_kind_snapshot,
                    provider_account_plan_type_display_snapshot, provider_account_plan_type_snapshot, provider_account_email_snapshot,
                    provider_account_name_snapshot
             from model_requests
             where provider_account_ref = aggregated.dimension_name and ",
    );
    statement.push_bind(dimension == DiagnosticDimension::Account);
    statement.push(
        " order by started_at desc, id desc limit 1) historical on true
                order by selected.sort_position, currency_grouping desc, cost_currency nulls last",
    );
    let rows = statement
        .build()
        .fetch_all(&mut *connection)
        .await
        .map_err(|error| postgres_unavailable("load usage diagnostics").with_source(error))?;
    let total_request_count = rows
        .first()
        .map(|row| unsigned(row, "total_request_count"))
        .transpose()?
        .unwrap_or_default();
    let mut observations = Vec::with_capacity(DIAGNOSTIC_LIMIT as usize);
    let mut costs = HashMap::<String, Vec<CurrencyCostTotal>>::new();
    for row in &rows {
        match get::<i32>(row, "currency_grouping")? {
            1 => observations.push(DiagnosticObservation {
                key: get(row, "dimension_name")?,
                name: get(row, "display_name")?,
                account_email: get(row, "account_email")?,
                providers: get::<Option<String>>(row, "account_provider_kind")?
                    .into_iter()
                    .collect(),
                platform_icon: None,
                account_authentication_kind: get(row, "account_authentication_kind")?,
                account_plan_type: get(row, "account_plan_type")?,
                account_plan_type_display: get(row, "account_plan_type_display")?,
                request_count: unsigned(row, "request_count")?,
                success_count: unsigned(row, "success_count")?,
                failure_count: unsigned(row, "failure_count")?,
                attempt_count: unsigned(row, "attempt_count")?,
                total_tokens: unsigned(row, "total_tokens")?,
                average_latency_ms: optional_unsigned(row, "average_latency_ms")?,
                latency_p95_ms: optional_unsigned(row, "latency_p95_ms")?,
                first_token_p95_ms: optional_unsigned(row, "first_token_p95_ms")?,
                cancelled_count: unsigned(row, "cancelled_count")?,
                incomplete_count: unsigned(row, "incomplete_count")?,
                caller_error_count: unsigned(row, "caller_error_count")?,
                retry_count: unsigned(row, "retry_count")?,
                retried_request_count: unsigned(row, "retried_request_count")?,
                cost_coverage: coverage_from_row(row)?,
                costs: Vec::new(),
            }),
            0 if get::<Option<String>>(row, "cost_currency")?.is_some()
                && get::<Option<String>>(row, "amount")?.is_some() =>
            {
                costs
                    .entry(get(row, "dimension_name")?)
                    .or_default()
                    .push(cost_from_row(row)?);
            }
            0 => {}
            _ => return Err(postgres_unavailable("decode usage diagnostic grouping")),
        }
    }
    let has_more = page.is_some() && observations.len() > page_size as usize;
    observations.truncate(page_size as usize);
    let mut display_names = match dimension {
        DiagnosticDimension::ApiKey => {
            diagnostic_api_key_display_names(
                connection,
                &observations
                    .iter()
                    .map(|item| item.key.clone())
                    .collect::<Vec<_>>(),
            )
            .await?
        }
        DiagnosticDimension::KeyModel => {
            let pairs = observations
                .iter()
                .map(|item| {
                    serde_json::from_str::<(String, String)>(&item.key)
                        .map_err(|_| postgres_unavailable("decode key/model diagnostic"))
                })
                .collect::<StoreResult<Vec<_>>>()?;
            let names = diagnostic_api_key_display_names(
                connection,
                &pairs.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
            )
            .await?;
            observations
                .iter()
                .zip(pairs)
                .map(|(item, (key, model))| {
                    let name = names.get(&key).map_or(key.as_str(), String::as_str);
                    (item.key.clone(), format!("{name} → {model}"))
                })
                .collect()
        }
        _ => HashMap::new(),
    };
    for observation in &mut observations {
        if let Some(name) = display_names.remove(&observation.key) {
            observation.name = name;
        }
        observation.costs = costs.remove(&observation.key).unwrap_or_default();
    }
    Ok(DiagnosticObservationPage {
        analytics: None,
        total_request_count,
        items: observations,
        current_page: page.map_or(1, |page| page.current_page),
        page_size: page.map_or(DIAGNOSTIC_LIMIT as u16, |page| page.page_size),
        has_more,
    })
}

pub(crate) async fn diagnostic_api_key_display_names(
    connection: &mut PgConnection,
    key_ids: &[String],
) -> StoreResult<HashMap<String, String>> {
    if key_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        "select requested.key_id as id,
                coalesce(current_key.name,
                  (select request.client_api_key_name_snapshot
                   from model_requests request
                   where request.client_api_key_ref = requested.key_id
                     and request.client_api_key_name_snapshot is not null
                   order by request.started_at desc, request.id desc limit 1),
                  requested.key_id) as name
         from unnest($1::text[]) as requested(key_id)
         left join client_api_keys current_key on current_key.id = requested.key_id",
    )
    .bind(key_ids)
    .fetch_all(&mut *connection)
    .await
    .map_err(|error| {
        postgres_unavailable("load diagnostic api key display names").with_source(error)
    })?;
    let mut display_names = HashMap::with_capacity(rows.len());
    for row in rows {
        display_names.insert(get(&row, "id")?, get(&row, "name")?);
    }
    Ok(display_names)
}

pub(crate) fn diagnostic_dimension_sql(dimension: DiagnosticDimension) -> &'static str {
    match dimension {
        DiagnosticDimension::Provider => "coalesce(mr.provider_kind, 'unrouted')",
        DiagnosticDimension::Model => MODEL_DIAGNOSTIC_DIMENSION_SQL,
        DiagnosticDimension::KeyModel => KEY_MODEL_DIAGNOSTIC_DIMENSION_SQL,
        DiagnosticDimension::Account => "coalesce(mr.provider_account_ref, 'unrouted')",
        DiagnosticDimension::ApiKey => "mr.client_api_key_ref",
        DiagnosticDimension::Transport => {
            "coalesce(mr.upstream_transport, mr.client_transport, 'unknown')"
        }
        DiagnosticDimension::Failure => "coalesce(mr.error_kind, 'none')",
        DiagnosticDimension::Status => {
            "coalesce(mr.upstream_status_code, mr.client_status_code)::text"
        }
    }
}

pub(crate) fn push_diagnostic_dimension_filter(
    statement: &mut QueryBuilder<Postgres>,
    dimension: DiagnosticDimension,
) {
    match dimension {
        DiagnosticDimension::Failure => {
            statement.push(" and mr.error_kind is not null");
        }
        DiagnosticDimension::Model => {
            statement.push(" and ");
            statement.push(MODEL_DIAGNOSTIC_DIMENSION_SQL);
            statement.push(" is not null");
        }
        DiagnosticDimension::KeyModel => {
            statement.push(" and mr.client_api_key_ref is not null and ");
            statement.push(MODEL_DIAGNOSTIC_DIMENSION_SQL);
            statement.push(" is not null");
        }
        DiagnosticDimension::Status => {
            statement
                .push(" and coalesce(mr.upstream_status_code, mr.client_status_code) is not null");
        }
        DiagnosticDimension::Provider
        | DiagnosticDimension::Account
        | DiagnosticDimension::ApiKey
        | DiagnosticDimension::Transport => {}
    }
}

fn time_page_from_segments(
    counts: impl IntoIterator<Item = (DateTime<Utc>, u64)>,
    range: ObservabilityRange,
    offset: i64,
    page_size: ObservabilityPageSize,
    width: TimeDelta,
) -> StoreResult<(u64, Option<TimePage>)> {
    let offset = u64::try_from(offset).map_err(|_| invalid("negative page offset"))?;
    let end = offset
        .checked_add(u64::from(page_size.get()))
        .ok_or_else(|| invalid("page range overflows u64"))?;
    let mut total = 0_u64;
    let mut page = None;
    let mut selected_count = 0_u64;
    for (bucket, count) in counts {
        if count == 0 {
            continue;
        }
        let next = total
            .checked_add(count)
            .ok_or_else(|| invalid("request count overflows u64"))?;
        if next > offset && total < end {
            let selected = page.get_or_insert_with(|| TimePage {
                range: ObservabilityRange {
                    start: bucket.max(range.start),
                    end: bucket
                        .checked_add_signed(width)
                        .unwrap_or(range.end)
                        .min(range.end),
                },
                offset: (offset - total) as i64,
                total: None,
            });
            selected.range.start = bucket.max(range.start);
            selected_count += count;
        }
        total = next;
    }
    if let Some(page) = &mut page {
        page.total = Some(selected_count);
    }
    Ok((total, page))
}
async fn projected_usage_counts(
    snapshot: &mut analytics::AnalyticsSnapshot<'_>,
    query: &UsageRecordQuery,
) -> StoreResult<Option<BTreeMap<DateTime<Utc>, u64>>> {
    use admin_observability::UsageRecordStatus;
    if matches!(query.record_status, UsageRecordStatus::Error(_)) {
        return Ok(None);
    }
    let Some(mut counts) = snapshot
        .completed_request_counts(query.range, &query.filter)
        .await?
    else {
        return Ok(None);
    };
    if query.record_status == UsageRecordStatus::All {
        // 成功计数已校正未投影差量；其他状态直接读同一快照源表，保留恢复记录和执行中请求
        let mut statement = QueryBuilder::<Postgres>::new(
            "select date_bin(interval '15 minutes',mr.started_at,timestamptz 'epoch') as bucket_start,
                    count(*)::bigint as request_count
             from request_analytics_source mr where mr.started_at >= ",
        );
        statement.push_bind(query.range.start);
        statement.push(" and mr.started_at < ");
        statement.push_bind(query.range.end);
        // Delivered recovered successes are already included in the corrected counts.
        statement.push(format!(
            " and not coalesce(({}),false)",
            completed_usage_fact_predicate("mr")
        ));
        push_non_success_count_filter(&mut statement, &query.filter);
        statement.push(" group by bucket_start");
        let rows = statement
            .build()
            .fetch_all(&mut *snapshot.tx)
            .await
            .map_err(|source| {
                postgres_unavailable("count non-success usage records").with_source(source)
            })?;
        for row in rows {
            let count = counts.entry(get(&row, "bucket_start")?).or_default();
            *count = count
                .checked_add(to_u64(get(&row, "request_count")?)?)
                .ok_or_else(|| invalid("usage count overflows u64"))?;
        }
    }
    Ok(Some(counts))
}
fn push_non_success_count_filter(
    statement: &mut QueryBuilder<Postgres>,
    filter: &UsageRecordFilter,
) {
    let model_filter = UsageRecordFilter {
        provider_kind: filter.provider_kind.clone(),
        model: filter.model.clone(),
        outcome: filter.outcome.clone(),
        ..Default::default()
    };
    let Some(model) = filter.model.as_ref().filter(|_| *filter == model_filter) else {
        push_usage_filter(statement, filter, "mr");
        return;
    };
    let outcome_only = UsageRecordFilter {
        outcome: filter.outcome.clone(),
        ..Default::default()
    };
    push_usage_filter(statement, &outcome_only, "mr");
    // outcome 索引没有模型或供应方字段；用同一记录的三列等值探测现有索引，避免大批错误回宽表
    // 其他筛选仍需读取源行，继续使用原谓词；两个 EXISTS 的 OR 不会重复计算双模型匹配
    statement.push(" and (");
    for (index, column) in ["requested_model_id", "upstream_model_id"]
        .iter()
        .enumerate()
    {
        if index > 0 {
            statement.push(" or ");
        }
        statement.push(format!(
            "exists(select 1 from model_requests modeled where modeled.{column}="
        ));
        statement.push_bind(model.clone());
        statement.push(" and modeled.started_at=mr.started_at and modeled.id=mr.id");
        if let Some(provider) = &filter.provider_kind {
            // 放在模型候选内，避免外层同表 EXISTS 被合并为 mr.provider_kind 而重新回宽表
            statement.push(
                " and exists(select 1 from model_requests provided where provided.provider_kind=",
            );
            statement.push_bind(provider.clone());
            statement
                .push(" and provided.started_at=modeled.started_at and provided.id=modeled.id)");
        }
        statement.push(")");
    }
    statement.push(")");
}
