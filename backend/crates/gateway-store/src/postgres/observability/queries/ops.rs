//! Ops 错误查询族。

use super::super::*;
use sqlx::Connection as _;

const REQUEST_ERROR_SELECT: &str = "select 'model_request'::text as source,
       mr.id as event_id, mr.id as request_id,
       nullif(mr.attempt_count, 0) as attempt_index,
       mr.client_api_key_ref, coalesce(mr.client_api_key_name_snapshot, ck.name) as client_api_key_name,
       'model_request'::text as component, mr.operation,
       mr.protocol, mr.client_transport, mr.requested_model_id, mr.service_tier,
       mr.endpoint, mr.provider_kind, mr.provider_account_ref,
       mr.provider_account_name_snapshot as provider_account_name,
       mr.provider_account_email_snapshot as provider_account_email,
       mr.provider_account_plan_type_snapshot as provider_account_plan_type,
       mr.provider_account_plan_type_display_snapshot as provider_account_plan_type_display,
       mr.provider_account_authentication_kind_snapshot
         as provider_account_authentication_kind,
       mr.upstream_model_id, mr.upstream_transport,
       mr.error_kind as failure_kind,
       mr.upstream_send_state,
       mr.client_status_code, mr.upstream_status_code,
       mr.provider_error_code, mr.client_response_id, mr.upstream_request_id,
       mr.latency_ms,
       coalesce(mr.error_message, mr.error_kind) as message,
       mr.raw_upstream_error,
       host(mr.client_ip) as client_ip, mr.user_agent,
       mr.reasoning_effort,
            mr.provider_observation_json #>> '{requestSummary,effectiveReasoningEffort}' as effective_reasoning_effort, mr.reasoning_preset, mr.request_kind,
       mr.subagent_kind, mr.compact,
       mr.continuation_affinity_hash, mr.continuation_previous_response_id_hash,
       mr.continuation_unavailable_reason,
       mr.upstream_connection_id, mr.upstream_connection_exit_reason,
       mr.upstream_connection_age_ms, mr.upstream_connection_idle_ms,
       mr.recovery_request_id, mr.recovered_at, mr.recovery_attempt_count,
       mr.recovery_retry_delay_ms, mr.recovery_total_latency_ms,
       mr.completed_at as occurred_at,
       'model_request:' || mr.id as stable_sort_id
from model_requests mr
left join provider_accounts account on account.id = mr.provider_account_ref
left join client_api_keys ck on ck.id = mr.client_api_key_ref
where true";

const OPS_EVENT_SELECT: &str = "select 'ops_event'::text as source,
       oe.id as event_id, oe.model_request_id as request_id, oe.attempt_index,
       mr.client_api_key_ref, coalesce(mr.client_api_key_name_snapshot, ck.name) as client_api_key_name, oe.component, oe.operation,
       mr.protocol, mr.client_transport, mr.requested_model_id, mr.service_tier,
       mr.endpoint, oe.provider_kind, oe.provider_account_ref,
       oe.provider_account_name_snapshot as provider_account_name,
       oe.provider_account_email_snapshot as provider_account_email,
       oe.provider_account_plan_type_snapshot as provider_account_plan_type,
       oe.provider_account_plan_type_display_snapshot as provider_account_plan_type_display,
       oe.provider_account_authentication_kind_snapshot
         as provider_account_authentication_kind,
       oe.upstream_model_id, null::text as upstream_transport, oe.failure_kind,
       oe.upstream_send_state,
       null::integer as client_status_code, oe.status_code as upstream_status_code,
       oe.provider_error_code, mr.client_response_id, oe.upstream_request_id,
       oe.latency_ms, oe.message, oe.raw_upstream_error,
       host(mr.client_ip) as client_ip, mr.user_agent,
       mr.reasoning_effort,
            mr.provider_observation_json #>> '{requestSummary,effectiveReasoningEffort}' as effective_reasoning_effort, mr.reasoning_preset, mr.request_kind,
       mr.subagent_kind, mr.compact,
       mr.continuation_affinity_hash, mr.continuation_previous_response_id_hash,
       null::text as continuation_unavailable_reason,
       null::text as upstream_connection_id,
       null::text as upstream_connection_exit_reason,
       null::bigint as upstream_connection_age_ms,
       null::bigint as upstream_connection_idle_ms,
       mr.recovery_request_id, mr.recovered_at,
       coalesce(mr.recovery_attempt_count, 0) as recovery_attempt_count,
       mr.recovery_retry_delay_ms, mr.recovery_total_latency_ms,
       oe.created_at as occurred_at,
       'ops_event:' || oe.id as stable_sort_id
from ops_events oe
left join provider_accounts account on account.id = oe.provider_account_ref
left join model_requests mr on mr.id = oe.model_request_id
left join client_api_keys ck on ck.id = mr.client_api_key_ref
where true";

pub(crate) async fn list_ops_errors(
    connection: &mut PgConnection,
    query: OpsErrorQuery,
) -> StoreResult<OpsErrorPage> {
    query.filter.validate()?;
    let offset = observability_page_offset(query.current_page, query.page_size)?;
    let mut transaction = connection
        .begin()
        .await
        .map_err(|error| postgres_unavailable("begin ops page snapshot").with_source(error))?;
    sqlx::query("set transaction isolation level repeatable read read only")
        .execute(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("configure ops page snapshot").with_source(error))?;
    let (total, page) = if query.current_page == 1 {
        let total = count_ops_errors(&mut transaction, query.range, &query.filter).await?;
        (
            total,
            Some(TimePage {
                range: query.range,
                offset,
                total: Some(total),
            }),
        )
    } else {
        ops_time_page(&mut transaction, &query).await?
    };
    let Some(page) = page else {
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("complete empty ops page snapshot").with_source(error)
        })?;
        return Ok(OpsErrorPage {
            items: Vec::new(),
            current_page: query.current_page,
            page_size: query.page_size.get(),
            total,
        });
    };
    let offset = page.offset;
    let limit = i64::from(query.page_size.get());
    let branch_limit = offset
        .checked_add(limit)
        .ok_or_else(|| invalid("Ops page range overflows i64"))?;
    let mut statement = QueryBuilder::<Postgres>::new(
        "with candidate_page as materialized (select * from ((select 'model_request'::text as source, mr.id as event_id, mr.completed_at as occurred_at, 'model_request:' || mr.id as stable_sort_id from model_requests mr where true",
    );
    push_request_error_predicates(&mut statement, page.range, &query.filter);
    statement
        .push(" order by mr.completed_at desc, mr.id desc limit ")
        .push_bind(branch_limit);
    statement.push(") union all (select 'ops_event'::text as source, oe.id as event_id, oe.created_at as occurred_at, 'ops_event:' || oe.id as stable_sort_id from ops_events oe left join model_requests mr on mr.id = oe.model_request_id where true");
    push_ops_event_predicates(&mut statement, page.range, &query.filter);
    statement
        .push(" order by oe.created_at desc, oe.id desc limit ")
        .push_bind(branch_limit);
    statement.push(")) e order by occurred_at desc, stable_sort_id desc limit ");
    statement.push_bind(limit);
    statement.push(" offset ");
    statement.push_bind(offset);
    statement.push(") select details.* from candidate_page page cross join lateral (");
    statement.push(REQUEST_ERROR_SELECT);
    statement.push(" and page.source = 'model_request' and mr.id = page.event_id union all ");
    statement.push(OPS_EVENT_SELECT);
    statement.push(" and page.source = 'ops_event' and oe.id = page.event_id) details order by page.occurred_at desc, page.stable_sort_id desc");
    let rows = statement
        .build()
        .fetch_all(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("list ops errors").with_source(error))?;
    let items = rows
        .iter()
        .map(ops_error_from_row)
        .collect::<StoreResult<Vec<_>>>()?;
    transaction
        .commit()
        .await
        .map_err(|error| postgres_unavailable("complete ops page snapshot").with_source(error))?;
    Ok(OpsErrorPage {
        items,
        current_page: query.current_page,
        page_size: query.page_size.get(),
        total,
    })
}

/// 精确故障导出复用错误投影，不经过列表时间窗口或聚合缓存
pub(crate) async fn diagnostic_errors(
    connection: &mut PgConnection,
    target: &gateway_admin::model::diagnostics::DiagnosticTarget,
    limit: u16,
) -> StoreResult<Vec<OpsErrorRecord>> {
    use gateway_admin::model::diagnostics::DiagnosticTarget;
    require_nonempty("diagnostic target", "id", target.id())?;
    validate_text(target.id(), MAX_FILTER_BYTES, "diagnostic target ID")?;
    let mut statement = QueryBuilder::<Postgres>::new("select * from (");
    match target {
        DiagnosticTarget::Request(id) => {
            statement
                .push(REQUEST_ERROR_SELECT)
                .push(" and mr.id = ")
                .push_bind(id)
                .push(" and mr.error_kind is not null union all ")
                .push(OPS_EVENT_SELECT)
                .push(" and oe.model_request_id = ")
                .push_bind(id);
        }
        DiagnosticTarget::Operation(id) => {
            statement
                .push(OPS_EVENT_SELECT)
                .push(" and oe.id = ")
                .push_bind(id);
        }
    }
    statement
        .push(") errors order by (source = 'model_request') desc, occurred_at desc, stable_sort_id desc limit ")
        .push_bind(i64::from(limit));
    let rows = statement
        .build()
        .fetch_all(connection)
        .await
        .map_err(|source| postgres_unavailable("export diagnostic errors").with_source(source))?;
    rows.iter().map(ops_error_from_row).collect()
}

async fn ops_time_page(
    connection: &mut PgConnection,
    query: &OpsErrorQuery,
) -> StoreResult<(u64, Option<TimePage>)> {
    let mut statement = QueryBuilder::<Postgres>::new(
        "select bucket_start, sum(source_count)::bigint as request_count from (
         select date_bin(interval '1 minute', mr.completed_at, timestamptz 'epoch') as bucket_start,
                count(*)::bigint as source_count from model_requests mr where true",
    );
    push_request_error_predicates(&mut statement, query.range, &query.filter);
    statement.push(
        " group by bucket_start union all
         select date_bin(interval '1 minute', oe.created_at, timestamptz 'epoch') as bucket_start,
                count(*)::bigint as source_count from ops_events oe
         left join model_requests mr on mr.id = oe.model_request_id where true",
    );
    push_ops_event_predicates(&mut statement, query.range, &query.filter);
    statement
        .push(" group by bucket_start) counts group by bucket_start order by bucket_start desc");
    let rows = statement
        .build()
        .fetch_all(connection)
        .await
        .map_err(|error| postgres_unavailable("locate ops page").with_source(error))?;
    time_page_from_counts(
        &rows,
        query.range,
        observability_page_offset(query.current_page, query.page_size)?,
        query.page_size,
    )
}

pub(crate) async fn count_ops_errors(
    connection: &mut PgConnection,
    range: ObservabilityRange,
    filter: &OpsErrorFilter,
) -> StoreResult<u64> {
    let mut statement = QueryBuilder::<Postgres>::new(
        "select coalesce(sum(source_count), 0)::bigint from (select count(*)::bigint as source_count from model_requests mr where true",
    );
    push_request_error_predicates(&mut statement, range, filter);
    statement.push(
        " union all select count(*)::bigint as source_count from ops_events oe left join model_requests mr on mr.id = oe.model_request_id where true",
    );
    push_ops_event_predicates(&mut statement, range, filter);
    statement.push(") counts");
    let total = statement
        .build_query_scalar::<i64>()
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| postgres_unavailable("count ops errors").with_source(error))?;
    to_u64(total)
}

fn push_request_error_predicates(
    statement: &mut QueryBuilder<Postgres>,
    range: ObservabilityRange,
    filter: &OpsErrorFilter,
) {
    if filter.details.error_scope.as_deref() == Some("events") {
        statement.push(" and false");
    }
    push_business_request_filter(statement, "mr");
    push_request_search(statement, &filter.details, "mr", None);
    // 错误事实独立于请求结束状态；主动取消不属于需要排查的错误。
    // 列表和总数共用此条件，避免流式响应中的错误因 outcome 被漏掉。
    statement.push(" and mr.error_kind is not null and mr.error_kind <> 'cancelled'");
    push_range(statement, "mr.completed_at", range);
    for (column, value) in [
        ("mr.client_api_key_ref", &filter.client_api_key_ref),
        ("mr.id", &filter.request_id),
        ("mr.provider_account_ref", &filter.provider_account_ref),
        ("mr.provider_kind", &filter.provider_kind),
        (
            "coalesce(mr.upstream_transport, mr.client_transport)",
            &filter.transport,
        ),
        ("mr.upstream_request_id", &filter.upstream_request_id),
    ] {
        push_text_equality(statement, column, value);
    }
    push_operation_filter(statement, filter, "mr");
    push_response_id_filter(statement, "mr.client_response_id", filter);
    push_text_equality(
        statement,
        "coalesce(mr.upstream_model_id, mr.requested_model_id)",
        &filter.model,
    );
    if let Some(index) = filter.attempt_index {
        statement.push(" and nullif(mr.attempt_count, 0) = ");
        statement.push_bind(i32::try_from(index).unwrap_or(i32::MAX));
    }
    if let Some(status) = filter.status_code {
        statement
            .push(" and (mr.client_status_code = ")
            .push_bind(i32::from(status))
            .push(" or mr.upstream_status_code = ")
            .push_bind(i32::from(status))
            .push(")");
    }
    if let Some(search) = &filter.search {
        push_error_search(
            statement,
            &[
                "mr.id",
                "mr.client_api_key_ref",
                "mr.provider_account_ref",
                "mr.upstream_request_id",
                "mr.provider_error_code",
                "mr.provider_account_email_snapshot",
                "mr.provider_account_name_snapshot",
                "mr.error_message",
                "mr.error_kind",
            ],
            search,
            "mr",
        );
    }
}

fn push_ops_event_predicates(
    statement: &mut QueryBuilder<Postgres>,
    range: ObservabilityRange,
    filter: &OpsErrorFilter,
) {
    if filter.details.error_scope.as_deref() == Some("requests") {
        statement.push(" and false");
    }
    push_business_request_filter(statement, "mr");
    push_request_search(statement, &filter.details, "mr", Some("oe"));
    push_range(statement, "oe.created_at", range);
    for (column, value) in [
        ("mr.client_api_key_ref", &filter.client_api_key_ref),
        ("oe.model_request_id", &filter.request_id),
        ("oe.provider_account_ref", &filter.provider_account_ref),
        ("oe.provider_kind", &filter.provider_kind),
        ("oe.upstream_request_id", &filter.upstream_request_id),
    ] {
        push_text_equality(statement, column, value);
    }
    push_operation_filter(statement, filter, "oe");
    // Ops events do not persist upstream transport. A transport filter therefore
    // intentionally excludes this source instead of matching an unrelated request fact.
    if filter.transport.is_some() {
        statement.push(" and false");
    }
    push_response_id_filter(statement, "mr.client_response_id", filter);
    push_text_equality(statement, "oe.upstream_model_id", &filter.model);
    if let Some(index) = filter.attempt_index {
        statement.push(" and oe.attempt_index = ");
        statement.push_bind(i32::try_from(index).unwrap_or(i32::MAX));
    }
    if let Some(status) = filter.status_code {
        statement.push(" and oe.status_code = ");
        statement.push_bind(i32::from(status));
    }
    if let Some(search) = &filter.search {
        push_error_search(
            statement,
            &[
                "oe.id",
                "oe.model_request_id",
                "mr.client_api_key_ref",
                "oe.provider_account_ref",
                "oe.upstream_request_id",
                "oe.provider_error_code",
                "oe.provider_account_email_snapshot",
                "oe.provider_account_name_snapshot",
                "oe.message",
                "oe.failure_kind",
            ],
            search,
            "oe",
        );
    }
}

fn push_range(statement: &mut QueryBuilder<Postgres>, column: &str, range: ObservabilityRange) {
    statement.push(format!(" and {column} >= "));
    statement.push_bind(range.start);
    statement.push(format!(" and {column} < "));
    statement.push_bind(range.end);
}

fn push_operation_filter(
    statement: &mut QueryBuilder<Postgres>,
    filter: &OpsErrorFilter,
    owner: &str,
) {
    if let Some(value) = &filter.operation {
        let column = if value.starts_with('/') {
            "mr.endpoint".to_owned()
        } else {
            format!("{owner}.operation")
        };
        push_text_equality(statement, &column, &filter.operation);
    }
}

fn push_text_equality(
    statement: &mut QueryBuilder<Postgres>,
    column: &str,
    value: &Option<String>,
) {
    if let Some(value) = value {
        statement.push(format!(" and {column} = "));
        statement.push_bind(value.clone());
    }
}

fn push_response_id_filter(
    statement: &mut QueryBuilder<Postgres>,
    column: &str,
    filter: &OpsErrorFilter,
) {
    if let Some(value) = &filter.response_id {
        statement.push(format!(" and {column} = "));
        statement.push_bind(value.as_bytes().to_vec());
    }
}

fn push_error_search(
    statement: &mut QueryBuilder<Postgres>,
    columns: &[&str],
    value: &str,
    owner: &str,
) {
    let pattern = format!("%{}", literal_prefix_pattern(value));
    statement.push(" and (");
    for (index, column) in columns.iter().enumerate() {
        if index > 0 {
            statement.push(" or ");
        }
        statement.push(format!("{column} ilike "));
        statement.push_bind(pattern.clone());
        statement.push(" escape '\\'");
    }
    statement.push(format!(" or exists (select 1 from provider_accounts pa where pa.id = {owner}.provider_account_ref and concat_ws(' ', pa.name, pa.email, pa.custom_name) ilike "));
    statement.push_bind(pattern.clone()).push(" escape '\\')");
    statement.push(" or mr.client_api_key_name_snapshot ilike ");
    statement.push_bind(pattern.clone()).push(" escape '\\'");
    statement.push(" or exists (select 1 from client_api_keys ck where ck.id = mr.client_api_key_ref and (ck.name ilike ");
    statement
        .push_bind(pattern.clone())
        .push(" escape '\\' or left(ck.key, 10) ilike ");
    statement.push_bind(pattern).push(" escape '\\')))");
}
