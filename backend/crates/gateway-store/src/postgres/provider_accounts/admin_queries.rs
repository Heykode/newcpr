//! 管理账号目录的数据库分页 read model。

use super::*;
use gateway_admin::{
    model::accounts::AccountPlanFilter,
    ports::{provider::AccountPlan, store::AccountListContext},
};

use gateway_admin::model::proxies::AccountProxySummary;
use gateway_core::provider_ports::egress::EgressMode;

pub(crate) struct AdminAccountRow {
    pub(crate) summary: ProviderAccountSummary,
    pub(crate) platform_icon: Option<String>,
    pub(crate) transport: Option<String>,
    pub(crate) outbound_proxy_summary: Option<AccountProxySummary>,
    pub(crate) effective_egress_mode: Option<EgressMode>,
}

pub(super) fn account_egress_mode(row: &sqlx::postgres::PgRow) -> StoreResult<Option<EgressMode>> {
    get::<Option<String>>(row, "effective_egress_mode")?
        .map(|mode| EgressMode::parse(&mode).ok_or_else(|| invalid("invalid egress mode")))
        .transpose()
}

pub(super) fn account_proxy_summary(
    row: &sqlx::postgres::PgRow,
) -> StoreResult<Option<AccountProxySummary>> {
    let Some(name) = get(row, "proxy_name")? else {
        return Ok(None);
    };
    Ok(Some(AccountProxySummary {
        name,
        enabled: get(row, "outbound_proxy_enabled")?,
        detected_location: super::super::proxies::detected_location_from_row(row)?,
        last_test_success: get(row, "last_test_success")?,
        exit_ipv4: get(row, "last_test_ipv4")?,
        exit_ipv6: get(row, "last_test_ipv6")?,
        location_status: get(row, "location_status")?,
    }))
}

pub(crate) struct AdminAccountPageRows {
    pub(crate) config_revision: AdminRevision,
    pub(crate) accounts: Vec<AdminAccountRow>,
    pub(crate) total: u64,
    pub(crate) summary: AccountSummary,
}

// 状态和筛选标记一次生成：全局汇总保留所有行，避免批量导入后估算失准导致逐行重扫状态表。
const DIRECTORY_CTES: &str = "with page_parameters as (select $9::bigint, $10::bigint), usage_parameters as (select $12::text[], $13::bigint[], $14::timestamptz[]), account_statuses as (
           select a.id, a.provider_kind, a.authentication_kind,
                  a.quality_last_definitive_status,
                 (($3::text is null or a.provider_kind = $3)
              and ($4::text is null or
                   lower(a.id) like $4 escape '\\' or
                   lower(a.name) like $4 escape '\\' or
                   lower(coalesce(a.custom_name, '')) like $4 escape '\\' or
                   lower(coalesce(a.email, '')) like $4 escape '\\' or
                   lower(coalesce(a.upstream_account_id, '')) like $4 escape '\\' or
                   lower(coalesce(a.upstream_user_id, '')) like $4 escape '\\')
              and ($6::text[] is null or lower(case when $17::text is null
                   then coalesce(a.plan_type, '') else trim(coalesce(a.plan_type, '')) end)
                   = any(select lower(raw_plan) from unnest($6::text[]) raw_plan))
              and ($17::text is null or a.provider_kind = $17)
              and ($7::smallint = 0 or
                   ($7 = 1 and exists (
                     select 1
                       from account_group_accounts membership
                      where membership.provider_account_id = a.id
                        and membership.account_group_id = $8
                   )) or
                   ($7 = 2 and not exists (
                     select 1
                       from account_group_accounts membership
                      where membership.provider_account_id = a.id
                   )))) as matches_filter,
                  case
                    when not a.enabled then 'disabled'
                    when a.credential_state <> 'ready'
                      or a.access_token_expires_at <= $2 then 'error'
                    when ($11::jsonb ->> a.id)::bigint = a.credential_revision then 'rate_limited'
                    when a.quota_access_state = 'exhausted'
                      and (a.quota_exhaustion_deadline is null or a.quota_exhaustion_deadline > $2) and not exists(
                      select 1 from codex_quota_overdraft_states overdraft
                      join runtime_settings settings on settings.id=1
                        and settings.codex_quota_overdraft_enabled
                        and settings.config_revision=overdraft.config_revision
                      where overdraft.account_id=a.id
                        and overdraft.credential_revision=a.credential_revision
                        and overdraft.status='passed'
                        and a.quota_access_state='exhausted' and overdraft.account_subject=a.upstream_account_id
                    ) then 'quota_exhausted'
                    when a.quota_group_limited_until > $2 or a.id = any($1::text[]) or exists (
                      select 1 from unnest($15::text[], $16::bigint[]) as limits(account_id, revision)
                       where limits.account_id = a.id and limits.revision = a.credential_revision
                    ) then 'rate_limited'
                    when a.quota_paused then 'quota_paused'
                    else 'normal'
                  end as admin_status
             from provider_accounts a
         ),
         global_summary as (
           select count(*)::bigint as summary_total,
                  count(*) filter (where admin_status = 'quota_paused')::bigint as summary_quota_paused,
                  count(*) filter (where admin_status = 'normal')::bigint as summary_normal,
                  count(*) filter (where provider_kind = 'openai' and authentication_kind = 'oauth'
                    and quality_last_definitive_status is distinct from 'incorrect')::bigint
                    as summary_codex_quality_normal,
                  count(*) filter (where admin_status = 'quota_exhausted')::bigint
                    as summary_quota_exhausted,
                  count(*) filter (where admin_status = 'rate_limited')::bigint
                    as summary_rate_limited,
                  count(*) filter (where admin_status = 'disabled')::bigint
                    as summary_disabled,
                  count(*) filter (where admin_status = 'error')::bigint as summary_error
             from account_statuses
         ),
         filtered as materialized (
           select id, admin_status
             from account_statuses
            where matches_filter and ($5::text is null or admin_status = $5)
         )";

// 只投影已观测的字符串，避免将整个额度文档或非字符串字段用作套餐名称。
const PLAN_CANDIDATES: &str = "
, fields as (
    select p.key as provider_kind, f.*
      from jsonb_each($18::jsonb) p
      cross join lateral jsonb_to_record(p.value) f(authentication text, plan text[], display text[])
)
select a.id, a.provider_kind, a.authentication_kind, a.plan_type,
       case when jsonb_typeof(a.provider_quota_json #> f.plan) = 'string'
            then a.provider_quota_json #>> f.plan end as observed_type,
       case when jsonb_typeof(a.provider_quota_json #> f.display) = 'string'
            then a.provider_quota_json #>> f.display end as observed_display
  from filtered join provider_accounts a using (id)
  left join fields f on f.provider_kind = a.provider_kind
       and f.authentication = a.authentication_kind and a.quota_observed_at is not null";

pub(crate) async fn load_admin_account_page(
    pool: &PgPool,
    budget: &super::super::ObservabilityQueryBudget,
    query: &AdminAccountListQuery,
    now: DateTime<Utc>,
    active_rate_limited_ids: Vec<String>,
    active_model_revisions: Vec<(String, i64)>,
    context: &AccountListContext<'_>,
) -> AdminStoreResult<AdminAccountPageRows> {
    let (model_account_ids, model_revisions): (Vec<_>, Vec<_>) =
        active_model_revisions.into_iter().unzip();
    validate_group_filter(pool, query.group_filter.as_ref()).await?;

    let provider_kind = query
        .provider_kind
        .as_ref()
        .map(|provider| provider.as_str().to_owned());
    let search_prefix = query.search.as_deref().map(literal_contains_pattern);
    let status = query.status.map(|status| status.as_str().to_owned());
    let (plan_provider, plan_types) = match &query.plan_type {
        None => (None, None),
        Some(AccountPlanFilter::Raw(plan)) => (None, Some(vec![plan.clone()])),
        Some(AccountPlanFilter::ProviderPlans {
            provider_kind,
            plan_types,
        }) => (Some(provider_kind.as_str()), Some(plan_types.clone())),
    };
    let (group_mode, group_id) = match query.group_filter.as_ref() {
        None => (0_i16, None),
        Some(AccountGroupFilter::Group(group_id)) => (1_i16, Some(group_id.as_str().to_owned())),
        Some(AccountGroupFilter::Ungrouped) => (2_i16, None),
    };
    let page_size = i64::from(query.page_size.get());
    let offset = i64::from(query.page - 1).saturating_mul(page_size);
    let order_by = admin_account_order(&query.sort);
    let has = |field| query.sort.iter().any(|rule| rule.field == field);
    let usage = has(AdminAccountSortField::Usage) || has(AdminAccountSortField::LastUsedAt);
    let plan = has(AdminAccountSortField::PlanType);
    let mut sort_join = String::new();
    if usage {
        sort_join.push_str("left join unnest($12::text[], $13::bigint[], $14::timestamptz[]) usage(provider_account_ref,total_tokens,last_used_at) on usage.provider_account_ref=a.id");
    }
    if has(AdminAccountSortField::Groups) {
        sort_join.push_str(" left join (
                select m.provider_account_id, array_agg(lower(g.name) order by lower(g.name)) as label
                from account_group_accounts m join account_groups g on g.id=m.account_group_id
                group by m.provider_account_id
             ) group_values on group_values.provider_account_id=a.id");
    }
    if plan {
        sort_join
            .push_str(" join unnest($12::text[], $18::text[]) plans(id,label) on plans.id=a.id");
    }

    let protection_revisions = serde_json::Value::Object(
        context
            .runtime
            .error_protections
            .iter()
            .map(|(id, state)| {
                (
                    id.clone(),
                    serde_json::json!(state.credential_revision.get()),
                )
            })
            .collect(),
    );
    let statement = format!(
        "{DIRECTORY_CTES},
         filtered_total as (
           select count(*)::bigint as filtered_total from filtered
         ),
         settings as (
           select config_revision, codex_quota_overdraft_enabled,
                  case when usage_retention_days::numeric * 86400 >= extract(epoch from ($2::timestamptz - earliest.started_at))
                       then earliest.started_at
                       else $2::timestamptz - make_interval(secs => usage_retention_days::double precision * 86400)
                  end as usage_start
             from runtime_settings
             cross join (select least((select started_at from model_requests order by started_at, id limit 1), $2::timestamptz) as started_at) earliest
            where id = 1
         )
         select p.name as proxy_name, p.last_test_success, p.last_test_ipv4, p.last_test_ipv6,
                  case when a.provider_kind = 'openai' and a.request_proxy_source = 'account'
                       then coalesce(e.mode, es.default_mode) end as effective_egress_mode,
                  p.detected_location_json, coalesce(p.last_location_detection_json->>'status','') as location_status,
                  coalesce(p.enabled, true) as outbound_proxy_enabled,
                coalesce(p.max_websocket_connections, 0) as max_websocket_connections,
                case when p.enabled then case when p.auto_location then p.detected_location_json -> 'location' else p.request_location_json end end as request_location_json,
                a.credential_proxy_id, a.outbound_proxy_id, a.outbound_proxy_url, a.id, a.provider_kind, a.name, a.custom_name, a.platform_icon, a.email, a.upstream_user_id,
                a.upstream_account_id, a.plan_type, a.authentication_kind,
                a.provider_credentials_json ->> 'transport' as response_transport,
                a.credential_revision, a.turn_state_binding_revision, a.relogin_count, a.last_relogin_at,
                a.has_refresh_token, a.access_token_expires_at,
                a.next_refresh_at, a.enabled, a.turn_state_injection_enabled, a.responses_upstream, a.excel_models, a.excel_models_follow_global, excel_cache_creation_as_input, excel_ignore_encrypted_content, request_proxy_source, excel_auto_disable_on_403, excel_403_action, excel_auto_disabled_at, excel_403_warning_at, excel_mode_disabled_at,
                case when a.excel_models_follow_global then (select excel_default_models from runtime_settings where id = 1) else a.excel_models end as effective_excel_models,
                a.concurrency_limit, a.rpm_limit, a.weight, a.model_access_json,
                a.credential_state, a.quota_access_state, a.quota_evidence,
                a.quota_access_observed_at, a.quota_reset_at, a.quota_exhaustion_deadline, a.quota_group_limited_until, a.quota_limit_window_minutes, a.last_error_reason,
                coalesce((select status = 'passed' and a.quota_access_state='exhausted' and account_subject=a.upstream_account_id from codex_quota_overdraft_states where account_id = a.id and credential_revision = a.credential_revision and config_revision = settings.config_revision and settings.codex_quota_overdraft_enabled), false) as codex_quota_overdraft_passed, a.auto_use_quota_credits, a.quota_settings, a.quota_paused,
                a.last_error_message, a.credential_observed_at, a.created_at, a.updated_at,
                filtered_total.filtered_total,
                global_summary.summary_total, global_summary.summary_quota_paused, global_summary.summary_normal,
                global_summary.summary_codex_quality_normal,
                global_summary.summary_quota_exhausted, global_summary.summary_rate_limited,
                global_summary.summary_disabled, global_summary.summary_error,
                settings.config_revision
           from filtered_total
           cross join global_summary
           cross join settings
           left join lateral (
             select ordered.*, row_number() over ()::bigint as page_position
               from (
                 select filtered.id, filtered.admin_status
                   from filtered
                   join provider_accounts a on a.id = filtered.id
                   {sort_join}
                  order by {order_by}
                  limit $9 offset $10
               ) ordered
           ) page on true
           left join provider_accounts a on a.id = page.id
           left join provider_egress_account_overrides e on e.provider_account_id = a.id
           left join provider_egress_settings es on es.id = 1
           left join outbound_proxies p on p.id = a.outbound_proxy_id
          order by page.page_position"
    );
    // 动态片段只来自封闭排序枚举；请求值、字段路径和展示名都使用 bind。
    let rows = budget
        .run(
            pool,
            "load admin account page",
            |mut connection| async move {
                let mut snapshot =
                    super::super::observability::analytics::AnalyticsSnapshot::new_for_accounts(
                        &mut connection,
                    )
                    .await?;
                let directory =
                    |statement: String,
                     sort_ids: Vec<String>,
                     usage_tokens: Vec<i64>,
                     usage_latest: Vec<Option<DateTime<Utc>>>| {
                        sqlx::query(sqlx::AssertSqlSafe(statement))
                            .bind(&active_rate_limited_ids)
                            .bind(now)
                            .bind(&provider_kind)
                            .bind(&search_prefix)
                            .bind(&status)
                            .bind(&plan_types)
                            .bind(group_mode)
                            .bind(&group_id)
                            .bind(page_size)
                            .bind(offset)
                            .bind(&protection_revisions)
                            .bind(sort_ids)
                            .bind(usage_tokens)
                            .bind(usage_latest)
                            .bind(&model_account_ids)
                            .bind(&model_revisions)
                            .bind(plan_provider)
                    };
                let (ids, labels) = if plan {
                    let plans = context
                        .plan_sort
                        .ok_or_else(|| invalid("missing account plan resolver"))?;
                    let candidates = directory(
                        format!("{DIRECTORY_CTES}{PLAN_CANDIDATES}"),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    )
                    .bind(sqlx::types::Json(plans.quota_fields()))
                    .fetch_all(&mut *snapshot.tx)
                    .await
                    .map_err(|error| {
                        postgres_unavailable("read account plan sort candidates").with_source(error)
                    })?;
                    let mut ids = Vec::with_capacity(candidates.len());
                    let mut labels = Vec::with_capacity(candidates.len());
                    for row in candidates {
                        ids.push(get::<String>(&row, "id")?);
                        labels.push(plans.label(AccountPlan {
                            provider: get(&row, "provider_kind")?,
                            authentication: get(&row, "authentication_kind")?,
                            plan_type: get(&row, "plan_type")?,
                            observed_type: get(&row, "observed_type")?,
                            observed_display: get(&row, "observed_display")?,
                        }));
                    }

                    (ids, Some(labels))
                } else if usage {
                    let ids = directory(
                        format!("{DIRECTORY_CTES} select id from filtered"),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    )
                    .try_map(|row| row.try_get::<String, _>("id"))
                    .fetch_all(&mut *snapshot.tx)
                    .await
                    .map_err(|error| {
                        postgres_unavailable("read account usage sort candidates")
                            .with_source(error)
                    })?;

                    (ids, None)
                } else {
                    (Vec::new(), None)
                };
                let (tokens, latest) = if usage {
                    super::super::observability::analytics::accounts::account_usage_sort_values(
                        &mut snapshot,
                        now,
                        &ids,
                    )
                    .await?
                } else {
                    (Vec::new(), Vec::new())
                };
                let mut page_query = directory(statement, ids, tokens, latest);
                if let Some(labels) = labels {
                    page_query = page_query.bind(labels);
                }
                let rows = page_query
                    .fetch_all(&mut *snapshot.tx)
                    .await
                    .map_err(|error| {
                        postgres_unavailable("load admin account page").with_source(error)
                    })?;
                snapshot.finish().await?;
                Ok(rows)
            },
        )
        .await
        .map_err(|error| admin_store_error(ENTITY, error))?;
    let metadata = rows.first().ok_or_else(|| {
        AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            ENTITY,
            "admin account page metadata is unavailable",
        )
    })?;
    let config_revision = revision_from_row(metadata)?;
    let total = unsigned_metadata(metadata, "filtered_total")?;
    let summary = AccountSummary {
        total: unsigned_metadata(metadata, "summary_total")?,
        normal: unsigned_metadata(metadata, "summary_normal")?,
        codex_quality_normal: unsigned_metadata(metadata, "summary_codex_quality_normal")?,
        quota_paused: unsigned_metadata(metadata, "summary_quota_paused")?,
        quota_exhausted: unsigned_metadata(metadata, "summary_quota_exhausted")?,
        rate_limited: unsigned_metadata(metadata, "summary_rate_limited")?,
        disabled: unsigned_metadata(metadata, "summary_disabled")?,
        error: unsigned_metadata(metadata, "summary_error")?,
    };
    let accounts = rows
        .into_iter()
        .filter_map(|row| {
            row.try_get::<Option<String>, _>("id")
                .ok()
                .flatten()
                .map(|_| row)
        })
        .map(|row| {
            Ok(AdminAccountRow {
                platform_icon: get(&row, "platform_icon")?,
                transport: get(&row, "response_transport")?,
                outbound_proxy_summary: account_proxy_summary(&row)?,
                effective_egress_mode: account_egress_mode(&row)?,
                summary: account_summary_from_row(row)?,
            })
        })
        .collect::<StoreResult<Vec<_>>>()
        .map_err(|error| admin_store_error(ENTITY, error))?;
    Ok(AdminAccountPageRows {
        config_revision,
        accounts,
        total,
        summary,
    })
}

async fn validate_group_filter(
    pool: &PgPool,
    filter: Option<&AccountGroupFilter>,
) -> AdminStoreResult<()> {
    let Some(AccountGroupFilter::Group(group_id)) = filter else {
        return Ok(());
    };
    let exists =
        sqlx::query_scalar::<_, bool>("select exists(select 1 from account_groups where id = $1)")
            .bind(group_id.as_str())
            .fetch_one(pool)
            .await
            .map_err(|_| {
                admin_store_error(
                    ENTITY,
                    postgres_unavailable("validate admin account group filter"),
                )
            })?;
    if exists {
        Ok(())
    } else {
        Err(admin_store_error(
            ENTITY,
            StoreError::NotFound {
                entity: "account group",
                id: group_id.as_str().to_owned(),
            },
        ))
    }
}

fn admin_account_order(sort: &[AdminAccountSort]) -> String {
    let Some(last) = sort.last() else {
        return "a.created_at desc, a.id desc".to_owned();
    };
    let mut order = String::new();
    for rule in sort {
        order.push_str(match rule.field {
            AdminAccountSortField::Name => {
                // AccountIdentityCell displays the full custom label, otherwise the local part.
                "lower(coalesce(nullif(btrim(a.custom_name), ''), split_part(coalesce(
                    nullif(btrim(a.email), ''), nullif(btrim(a.name), ''),
                    nullif(btrim(a.upstream_account_id), ''), a.id), '@', 1)))"
            }
            AdminAccountSortField::Status => {
                "case filtered.admin_status when 'normal' then 0 when 'rate_limited' then 1 when 'quota_exhausted' then 2 when 'quota_paused' then 3 when 'error' then 4 else 5 end"
            }
            AdminAccountSortField::PlanType => "plans.label",
            AdminAccountSortField::Groups => "group_values.label",
            AdminAccountSortField::Usage => "usage.total_tokens",
            AdminAccountSortField::LastUsedAt => "usage.last_used_at",
            AdminAccountSortField::ReloginCount => "a.relogin_count",
            AdminAccountSortField::CreatedAt => "a.created_at",
            AdminAccountSortField::ExpiresAt => "a.access_token_expires_at",
        });
        order.push_str(match rule.direction {
            AdminSortDirection::Asc => " asc nulls first, ",
            AdminSortDirection::Desc => " desc nulls last, ",
        });
    }
    // 仅在全部规则相同时沿用末列的稳定顺序，避免提前按 ID 排序遮蔽后续规则
    if matches!(
        last.field,
        AdminAccountSortField::PlanType | AdminAccountSortField::Groups
    ) {
        order.push_str(match last.direction {
            AdminSortDirection::Asc => "a.created_at asc, ",
            AdminSortDirection::Desc => "a.created_at desc, ",
        });
    }
    order.push_str(match last.direction {
        AdminSortDirection::Asc => "a.id asc",
        AdminSortDirection::Desc => "a.id desc",
    });
    order
}

fn literal_contains_pattern(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len().saturating_add(2));
    escaped.push('%');
    for character in value.to_lowercase().chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped.push('%');
    escaped
}

pub(super) fn revision_from_row(row: &sqlx::postgres::PgRow) -> AdminStoreResult<AdminRevision> {
    let value = row.try_get::<i64, _>("config_revision").map_err(|_| {
        AdminStoreError::new(
            AdminStoreErrorKind::Invalid,
            ENTITY,
            "persisted config revision is invalid",
        )
    })?;
    let revision = Revision::new(u64::try_from(value).map_err(|_| {
        AdminStoreError::new(
            AdminStoreErrorKind::Invalid,
            ENTITY,
            "persisted config revision is invalid",
        )
    })?)
    .map_err(|error| admin_store_error(ENTITY, error))?;
    admin_revision(revision)
}

fn unsigned_metadata(row: &sqlx::postgres::PgRow, column: &'static str) -> AdminStoreResult<u64> {
    row.try_get::<i64, _>(column)
        .ok()
        .and_then(|value| u64::try_from(value).ok())
        .ok_or_else(|| {
            AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                ENTITY,
                format!("persisted {column} is invalid"),
            )
        })
}
