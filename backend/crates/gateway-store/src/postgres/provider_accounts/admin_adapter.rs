//! `gateway-admin` 账号端口的 PostgreSQL adapter。

use std::collections::BTreeMap;
use std::sync::Arc;

use gateway_core::provider_ports::ProviderCooldownPort;

use super::*;
use crate::postgres::ObservabilityQueryBudget;

fn credential_export_input(
    record: ProviderAccountRecord,
) -> AdminStoreResult<ProviderExportCredentialInput> {
    Ok(ProviderExportCredentialInput {
        account: admin_account_record(record.summary)?,
        provider_material: ProviderDocument::new(OpaqueProviderData::new(
            record.provider_credentials_json.into_fields(),
        )),
    })
}

#[derive(sqlx::FromRow)]
struct AccountTurnStateStatusRow {
    account_id: String,
    injection_enabled: bool,
    schedulable: bool,
    model: String,
    refresh_status: Option<String>,
    active_chars: Option<i16>,
    active_captured_at: Option<chrono::DateTime<Utc>>,
    active_expires_at: Option<chrono::DateTime<Utc>>,
    standby_chars: Option<i16>,
    standby_captured_at: Option<chrono::DateTime<Utc>>,
    standby_expires_at: Option<chrono::DateTime<Utc>>,
    probe_attempts: Option<i64>,
    probe_total_attempts: Option<i64>,
    probe_cooldown_until: Option<chrono::DateTime<Utc>>,
    probe_retry_from_upstream: Option<bool>,
    probe_http_status: Option<i16>,
    probe_error_code: Option<String>,
    probe_returned_length: Option<i32>,
    successful_probe_attempt: Option<i64>,
    last_probe_reason: Option<String>,
}

fn turn_state_slot_status(
    chars: Option<i16>,
    captured_at: Option<chrono::DateTime<Utc>>,
    expires_at: Option<chrono::DateTime<Utc>>,
) -> Option<gateway_admin::model::accounts::AccountTurnStateSlotStatus> {
    Some(gateway_admin::model::accounts::AccountTurnStateSlotStatus {
        chars: u16::try_from(chars?).ok()?,
        captured_at,
        expires_at: expires_at?,
    })
}

/// Admin 账号用例所需的公共账号、留存观测与 revision 事务能力。
///
/// 三个 PostgreSQL adapter 都保持私有，调用方只能取得 [`AccountStore`] 暴露的领域能力。
#[derive(Clone)]
pub struct PgAdminAccountStore {
    pub(super) pool: PgPool,
    pub(super) accounts: PgProviderAccountRepository,
    observability: PgObservabilityRepository,
    cooldowns: Option<Arc<dyn ProviderCooldownPort>>,
    query_budget: ObservabilityQueryBudget,
}

impl PgAdminAccountStore {
    #[must_use]
    pub fn with_repository(
        pool: PgPool,
        accounts: PgProviderAccountRepository,
        cooldowns: Option<Arc<dyn ProviderCooldownPort>>,
        query_budget: ObservabilityQueryBudget,
    ) -> Self {
        Self {
            accounts,
            observability: PgObservabilityRepository::new(pool.clone(), None, query_budget.clone()),
            pool,
            cooldowns,
            query_budget,
        }
    }

    #[must_use]
    pub fn new(
        pool: PgPool,
        cooldowns: Option<Arc<dyn ProviderCooldownPort>>,
        query_budget: ObservabilityQueryBudget,
    ) -> Self {
        let mut accounts = PgProviderAccountRepository::new(pool.clone());
        if let Some(store) = &cooldowns {
            accounts = accounts.with_error_protection(store.clone());
        }
        Self::with_repository(pool, accounts, cooldowns, query_budget)
    }

    async fn read<T, Q: Future<Output = StoreResult<T>>>(
        &self,
        operation: &'static str,
        query: impl FnOnce(crate::postgres::ObservabilityConnection) -> Q,
    ) -> AdminStoreResult<T> {
        self.query_budget
            .run(&self.pool, operation, query)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }

    async fn usage_observations(
        &self,
        range: ObservabilityRange,
        account_ids: &[String],
        bucket_duration: Option<TimeDelta>,
    ) -> AdminStoreResult<Vec<ProviderAccountUsageObservation>> {
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut observations = Vec::with_capacity(account_ids.len());
        for account_ids in account_ids.chunks(ADMIN_USAGE_CHUNK_SIZE) {
            let query = ProviderAccountUsageQuery::for_accounts(range, account_ids.to_vec())
                .and_then(|query| match bucket_duration {
                    Some(duration) if duration == TimeDelta::hours(1) => {
                        query.with_hourly_request_buckets()
                    }
                    Some(duration) if duration == TimeDelta::minutes(5) => {
                        query.with_five_minute_request_buckets()
                    }
                    _ => Ok(query),
                })
                .map_err(|error| admin_store_error(ENTITY, error))?;
            observations.extend(
                self.observability
                    .provider_account_usage(query)
                    .await
                    .map_err(|error| admin_store_error(ENTITY, error))?,
            );
        }
        Ok(observations)
    }

    async fn usage_by_windows(
        &self,
        windows: &[AccountUsageWindowQuery],
    ) -> AdminStoreResult<Vec<AccountUsageWindowResult>> {
        if windows.is_empty() {
            return Ok(Vec::new());
        }
        let account_ids = windows
            .iter()
            .map(|window| window.account_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        validate_admin_account_ids(&account_ids)
            .map_err(|error| admin_store_error(ENTITY, error))?;
        for window in windows {
            require_nonempty(ENTITY, "quota window key", &window.key)
                .map_err(|error| admin_store_error(ENTITY, error))?;
            ObservabilityRange::new(window.range.start, window.range.end)
                .map_err(|error| admin_store_error(ENTITY, error))?;
        }
        self.query_budget
            .run(
                &self.pool,
                "load account usage windows",
                |mut connection| async move {
                    super::super::observability::analytics::accounts::account_usage_windows(
                        &mut connection,
                        windows,
                    )
                    .await
                },
            )
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }

    async fn required_scope(
        &self,
        account_id: &str,
    ) -> AdminStoreResult<ProviderAccountAdminScope> {
        let record = self
            .accounts
            .load_provider_account(account_id)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))?
            .ok_or_else(|| {
                admin_store_error(
                    ENTITY,
                    StoreError::NotFound {
                        entity: ENTITY,
                        id: account_id.to_owned(),
                    },
                )
            })?;
        Ok(ProviderAccountAdminScope {
            provider_kind: record.summary.provider_kind,
        })
    }

    async fn commit_prepared_import(
        &self,
        command: CredentialImportCommit,
        context: &MutationContext,
        action: &str,
        require_new: bool,
        allow_same_principal_workspace: bool,
    ) -> AdminStoreResult<CredentialImportResult> {
        let CredentialImportCommit {
            prepared,
            settings,
            outbound_proxy,
        } = command;
        let emails = prepared
            .credentials
            .iter()
            .map(|credential| credential.email.clone())
            .collect::<Vec<_>>();
        let command = prepare_import(prepared, settings, context, action, outbound_proxy)?;
        let imported = if allow_same_principal_workspace {
            self.accounts.import_new_workspace(command).await
        } else {
            self.accounts
                .import_provider_accounts_with_mode(command, require_new)
                .await
        }
        .map_err(|error| admin_store_error(ENTITY, error))?;
        let credential_ids = imported
            .account_ids
            .into_iter()
            .map(CoreProviderAccountId::new)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Unavailable,
                    ENTITY,
                    "provider account import returned an invalid account ID",
                )
            })?;
        // Upserts return IDs in input order, including reused IDs and duplicates.
        let credential_emails = credential_ids.iter().cloned().zip(emails).collect();
        Ok(CredentialImportResult {
            created_ids: credential_ids
                .iter()
                .filter(|id| imported.created_ids.contains(id.as_str()))
                .cloned()
                .collect(),
            config_revision: admin_revision(imported.config_revision)?,
            credential_ids,
            credential_emails,
        })
    }

    async fn commit_prepared_rotation(
        &self,
        prepared: PreparedCredentialRotationFacts,
        context: &MutationContext,
        action: &str,
        relogin_operation_id: Option<String>,
    ) -> AdminStoreResult<CredentialMutationResult> {
        self.commit_prepared_rotation_with_workspace_policy(
            prepared,
            context,
            action,
            relogin_operation_id,
            false,
        )
        .await
    }

    async fn commit_prepared_rotation_with_workspace_policy(
        &self,
        prepared: PreparedCredentialRotationFacts,
        context: &MutationContext,
        action: &str,
        relogin_operation_id: Option<String>,
        switch_workspace: bool,
    ) -> AdminStoreResult<CredentialMutationResult> {
        let account_id = prepared.account_id.clone();
        let command = prepare_rotation(prepared, context, action, relogin_operation_id)?;
        let rotation = if switch_workspace {
            self.accounts.switch_relogin_workspace(command).await
        } else if action == "reauthorize" {
            self.accounts
                .rotate_with_workspace_policy(command, false, true)
                .await
        } else {
            self.accounts.rotate_provider_account(command).await
        }
        .map_err(|error| admin_store_error(ENTITY, error))?;
        Ok(CredentialMutationResult {
            config_revision: admin_revision(rotation.config_revision)?,
            account_id,
            credential_revision: Some(admin_revision(rotation.credential_revision)?),
        })
    }

    async fn account_groups_by_account(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, Vec<AccountGroupRef>>> {
        if account_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rows = self
            .read(
                "load account group references",
                |mut connection| async move {
                    sqlx::query_as::<_, (String, String, String, String, bool)>(
                        "select m.provider_account_id, g.id, g.name, g.color, g.enabled
             from account_group_accounts m
             join account_groups g on g.id = m.account_group_id
             where m.provider_account_id = any($1::text[])
             order by m.provider_account_id, g.id",
                    )
                    .bind(account_ids)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(|error| {
                        postgres_unavailable("load account group references").with_source(error)
                    })
                },
            )
            .await?;
        let mut groups = BTreeMap::<String, Vec<AccountGroupRef>>::new();
        for (account_id, group_id, name, color, enabled) in rows {
            let id = AccountGroupId::new(group_id).map_err(|_| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    ENTITY,
                    "persisted account group ID is invalid",
                )
            })?;
            groups.entry(account_id).or_default().push(AccountGroupRef {
                id,
                name,
                color: gateway_admin::model::account_groups::AccountGroupColor::parse(&color)
                    .ok_or_else(|| {
                        AdminStoreError::new(
                            AdminStoreErrorKind::Invalid,
                            ENTITY,
                            "persisted account group color is invalid",
                        )
                    })?,
                enabled,
            });
        }
        Ok(groups)
    }
}

#[async_trait]
impl AccountStore for PgAdminAccountStore {
    async fn load_accounts_in_enabled_groups(
        &self,
        account_ids: &[CoreProviderAccountId],
        group_ids: &[AccountGroupId],
    ) -> AdminStoreResult<Vec<gateway_admin::model::accounts::AccountRecord>> {
        let ids = account_ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect::<Vec<_>>();
        let records = self
            .accounts
            .load_account_summaries_in_enabled_groups(&ids, group_ids)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))?;
        records.into_iter().map(admin_account_record).collect()
    }

    async fn load_turn_state_status(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, gateway_admin::model::accounts::AccountTurnStateStatus>>
    {
        let rows = sqlx::query_as::<_, AccountTurnStateStatusRow>(
            "select a.id as account_id, m.model,
                (a.turn_state_injection_enabled and r.turn_state_injection_enabled) as injection_enabled,
                (a.enabled and a.credential_state = 'ready'
                  and (a.access_token_expires_at is null or a.access_token_expires_at > now())
                  and a.quota_access_state <> 'exhausted') as schedulable,
                s.refresh_status, s.probe_attempts, s.last_probe_reason, s.successful_probe_attempt,
                s.probe_total_attempts, s.probe_cooldown_until, s.probe_retry_from_upstream,
                s.probe_http_status, s.probe_error_code, s.probe_returned_length,
                case when (length(s.active_state) = s.normal_length
                    or length(rtrim(s.active_state, '=')) = case when s.normal_length = 292 then 290 else 332 end)
                  and s.active_issued_at <= now() + interval '30 seconds' and s.active_expires_at > now()
                then length(s.active_state)::smallint else null end as active_chars,
                s.active_captured_at, s.active_expires_at,
                case when (length(s.standby_state) = s.normal_length
                    or length(rtrim(s.standby_state, '=')) = case when s.normal_length = 292 then 290 else 332 end)
                  and s.standby_issued_at <= now() + interval '30 seconds' and s.standby_expires_at > now()
                then length(s.standby_state)::smallint else null end as standby_chars,
                s.standby_captured_at, s.standby_expires_at
             from provider_accounts a cross join runtime_settings r
             cross join lateral unnest(r.turn_state_models) with ordinality m(model, position)
             left join provider_turn_states s on s.provider_account_id = a.id
               and s.upstream_model = m.model
               and s.credential_revision = a.turn_state_binding_revision
               and s.normal_length = case when lower(trim(a.plan_type)) in
                 ('team','business','self_serve_business_prolite','self_serve_business_usage_based') then 332 else 292 end
             where a.id = any($1) and a.provider_kind = 'openai'
               and (a.turn_state_injection_enabled or exists (
                 select 1 from provider_turn_states cached where cached.provider_account_id = a.id))
             order by a.id, m.position",
        )
        .bind(account_ids)
        .fetch_all(&self.accounts.pool)
        .await
        .map_err(|_| {
            admin_store_error(
                ENTITY,
                postgres_unavailable("load account turn state status"),
            )
        })?;
        let mut statuses =
            BTreeMap::<String, gateway_admin::model::accounts::AccountTurnStateStatus>::new();
        for row in rows {
            let status = statuses.entry(row.account_id).or_default();
            status.enabled = row.injection_enabled;
            status.required_models.push(row.model.clone());
            let active = turn_state_slot_status(
                row.active_chars,
                row.active_captured_at,
                row.active_expires_at,
            );
            let standby = turn_state_slot_status(
                row.standby_chars,
                row.standby_captured_at,
                row.standby_expires_at,
            );
            if let Some(active) = &active
                && row.injection_enabled
                && row.schedulable
                && active.expires_at > Utc::now() + chrono::TimeDelta::seconds(60)
            {
                status
                    .ready_models
                    .push((row.model.clone(), active.expires_at));
            }
            status.models.push(
                gateway_admin::model::accounts::AccountTurnStateModelStatus {
                    model: row.model,
                    refresh_status: row.refresh_status.unwrap_or_else(|| "missing".to_owned()),
                    probe_attempts: u64::try_from(row.probe_attempts.unwrap_or_default())
                        .unwrap_or_default(),
                    probe_total_attempts: u64::try_from(
                        row.probe_total_attempts.unwrap_or_default(),
                    )
                    .unwrap_or_default(),
                    probe_cooldown_until: row.probe_cooldown_until,
                    probe_retry_from_upstream: row.probe_retry_from_upstream,
                    probe_http_status: row
                        .probe_http_status
                        .and_then(|status| u16::try_from(status).ok()),
                    probe_error_code: row.probe_error_code,
                    probe_returned_length: row
                        .probe_returned_length
                        .and_then(|length| u16::try_from(length).ok()),
                    last_probe_reason: row.last_probe_reason,
                    successful_probe_attempt: row
                        .successful_probe_attempt
                        .and_then(|value| u64::try_from(value).ok()),
                    active,
                    standby,
                },
            );
        }
        Ok(statuses)
    }

    async fn list_accounts(
        &self,
        query: AdminAccountListQuery,
        context: gateway_admin::ports::store::AccountListContext<'_>,
    ) -> AdminStoreResult<AccountPage> {
        if query.page == 0 {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                ENTITY,
                "page number must be positive",
            ));
        }
        let now = Utc::now();
        let runtime = &context.runtime;
        let rate_limited_until: BTreeMap<String, std::time::SystemTime> = runtime
            .rate_limited_until
            .iter()
            .map(|(account_id, until)| (account_id.clone(), (*until).into()))
            .collect::<BTreeMap<_, _>>();
        let in_flight = &runtime.in_flight;
        let now_system_time = std::time::SystemTime::from(now);
        let active_rate_limited_ids = rate_limited_until
            .iter()
            .filter(|(_, until)| **until > now_system_time)
            .map(|(account_id, _)| account_id.clone())
            .collect::<Vec<_>>();
        let active_model_revisions = runtime
            .model_cooldowns
            .iter()
            .flat_map(|(account, models)| {
                models
                    .iter()
                    .filter(|model| model.until() > now_system_time)
                    .filter_map(|model| {
                        i64::try_from(model.credential_revision().get())
                            .ok()
                            .map(|revision| (account.clone(), revision))
                    })
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let page = load_admin_account_page(
            &self.pool,
            &self.query_budget,
            &query,
            now,
            active_rate_limited_ids,
            active_model_revisions,
            &context,
        )
        .await?;
        let item_ids = page
            .accounts
            .iter()
            .map(|row| row.summary.id.clone())
            .collect::<Vec<_>>();
        let mut groups_by_account = self.account_groups_by_account(&item_ids).await?;
        let mut monitoring =
            crate::postgres::quality_ops::PgQualityOpsStore::new(self.pool.clone())
                .account_monitoring(&item_ids)
                .await?;
        let items = page
            .accounts
            .into_iter()
            .map(
                |AdminAccountRow {
                     summary,
                     platform_icon,
                     transport,
                     outbound_proxy_summary,
                     effective_egress_mode,
                 }| {
                    let account_id = summary.id.clone();
                    let (projection, model_cooldowns) =
                        super::runtime::account_directory_projection(&summary, now.into(), runtime);
                    let mut account = admin_account_record(summary)?;
                    account.groups = groups_by_account.remove(&account_id).unwrap_or_default();
                    account.quality_monitoring = monitoring.remove(&account_id);
                    Ok(AccountPageItem {
                        connection: account_connection(&account, transport.as_deref()),
                        model_cooldowns,
                        platform_icon,
                        account,
                        outbound_proxy_summary,
                        effective_egress_mode,
                        projection,
                        in_flight: in_flight
                            .as_ref()
                            .map(|values| values.get(&account_id).copied().unwrap_or(0)),
                    })
                },
            )
            .collect::<AdminStoreResult<Vec<_>>>()?;
        Ok(AccountPage {
            config_revision: page.config_revision,
            items,
            total: page.total,
            summary: page.summary,
        })
    }

    async fn load_account(
        &self,
        account_id: &str,
        runtime: gateway_admin::model::accounts::AccountRuntimeSnapshot,
    ) -> AdminStoreResult<Option<AccountPageItem>> {
        require_nonempty(ENTITY, "id", account_id).map_err(|e| admin_store_error(ENTITY, e))?;
        let row = self.read("load account details", |mut connection| async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "select a.*, display.platform_icon, display.provider_credentials_json->>'transport' as account_transport,
                        p.name as proxy_name, p.last_test_success, p.last_test_ipv4, p.last_test_ipv6,
                        case when a.provider_kind = 'openai' and a.request_proxy_source = 'account'
                             then coalesce(e.mode, es.default_mode) end as effective_egress_mode,
                        p.detected_location_json, coalesce(p.last_location_detection_json->>'status','') as location_status
                 from ({} and id = $1) a
                 join provider_accounts display on display.id = a.id
                 left join provider_egress_account_overrides e on e.provider_account_id = a.id
                 left join provider_egress_settings es on es.id = 1
                 left join outbound_proxies p on p.id = a.outbound_proxy_id",
                PgProviderAccountRepository::SUMMARY_SELECT
            )))
            .bind(account_id)
            .fetch_optional(&mut *connection)
            .await
            .map_err(|error| postgres_unavailable("load account details").with_source(error))
        }).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let platform_icon = get(&row, "platform_icon").map_err(|e| admin_store_error(ENTITY, e))?;
        let transport = get::<Option<String>>(&row, "account_transport")
            .map_err(|e| admin_store_error(ENTITY, e))?;
        let outbound_proxy_summary =
            account_proxy_summary(&row).map_err(|e| admin_store_error(ENTITY, e))?;
        let effective_egress_mode =
            account_egress_mode(&row).map_err(|e| admin_store_error(ENTITY, e))?;
        let summary = account_summary_from_row(row).map_err(|e| admin_store_error(ENTITY, e))?;
        let now = Utc::now();
        let (projection, model_cooldowns) =
            super::runtime::account_directory_projection(&summary, now.into(), &runtime);
        let account_id = summary.id.clone();
        let mut groups = self
            .account_groups_by_account(std::slice::from_ref(&account_id))
            .await?;
        let mut account = admin_account_record(summary)?;
        account.groups = groups.remove(&account_id).unwrap_or_default();
        account.quality_monitoring =
            crate::postgres::quality_ops::PgQualityOpsStore::new(self.pool.clone())
                .account_monitoring(std::slice::from_ref(&account_id))
                .await?
                .remove(&account_id);
        Ok(Some(AccountPageItem {
            connection: account_connection(&account, transport.as_deref()),
            model_cooldowns,
            platform_icon,
            account,
            outbound_proxy_summary,
            effective_egress_mode,
            projection,
            in_flight: runtime
                .in_flight
                .as_ref()
                .map(|values| values.get(&account_id).copied().unwrap_or(0)),
        }))
    }

    async fn load_account_usage(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        let range = ObservabilityRange::new(range.start, range.end)
            .map_err(|error| admin_store_error(ENTITY, error))?;
        let bucket_duration = (range.end.signed_duration_since(range.start)
            <= TimeDelta::hours(24))
        .then_some(TimeDelta::hours(1));
        self.usage_observations(range, account_ids, bucket_duration)
            .await?
            .into_iter()
            .map(admin_account_usage)
            .collect()
    }

    async fn load_account_usage_summary(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        let range = ObservabilityRange::new(range.start, range.end)
            .map_err(|error| admin_store_error(ENTITY, error))?;
        self.usage_observations(range, account_ids, None)
            .await?
            .into_iter()
            .map(admin_account_usage)
            .collect()
    }

    async fn load_account_health_timeline(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        let range = ObservabilityRange::new(range.start, range.end)
            .map_err(|error| admin_store_error(ENTITY, error))?;
        self.usage_observations(range, account_ids, Some(TimeDelta::minutes(5)))
            .await?
            .into_iter()
            .map(admin_account_usage)
            .collect()
    }

    async fn load_account_cumulative_costs(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, Vec<AccountCumulativeCost>>> {
        let mut costs = BTreeMap::<String, Vec<AccountCumulativeCost>>::new();
        for ids in account_ids.chunks(ADMIN_USAGE_CHUNK_SIZE) {
            validate_admin_account_ids(ids).map_err(|error| admin_store_error(ENTITY, error))?;
            let rows = self
                .query_budget
                .run(
                    &self.pool,
                    "load account cumulative costs",
                    |mut connection| async move {
                        sqlx::query_as::<_, (String, String, String)>(
                        "select totals.provider_account_ref, totals.currency, totals.amount::text
                         from account_cumulative_costs totals
                         join provider_accounts account on account.id = totals.provider_account_ref
                         where totals.provider_account_ref = any($1::text[])
                           and totals.request_count > 0
                         order by totals.provider_account_ref, totals.currency",
                    )
                    .bind(ids)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(|error| {
                        postgres_unavailable("load account cumulative costs").with_source(error)
                    })
                    },
                )
                .await
                .map_err(|error| admin_store_error(ENTITY, error))?;
            for (account_id, currency, amount) in rows {
                let amount = CumulativeCostAmount::from_str(&amount).map_err(|_| {
                    admin_store_error(ENTITY, invalid("invalid cumulative cost amount"))
                })?;
                costs
                    .entry(account_id)
                    .or_default()
                    .push(AccountCumulativeCost { currency, amount });
            }
        }
        Ok(costs)
    }

    async fn claim_codex_quota_overdraft(
        &self,
    ) -> AdminStoreResult<
        Option<gateway_admin::model::codex_quota_overdraft::CodexQuotaOverdraftClaim>,
    > {
        super::quota_overdraft::claim(&self.pool)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }

    async fn finish_codex_quota_overdraft(
        &self,
        claim: &gateway_admin::model::codex_quota_overdraft::CodexQuotaOverdraftClaim,
        outcome: gateway_admin::model::codex_quota_overdraft::CodexQuotaOverdraftOutcome,
    ) -> AdminStoreResult<bool> {
        super::quota_overdraft::finish(&self.pool, claim, outcome)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }

    async fn load_codex_quota_overdraft(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<
        BTreeMap<String, gateway_admin::model::codex_quota_overdraft::CodexQuotaOverdraftState>,
    > {
        super::quota_overdraft::load(&self.pool, account_ids)
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }

    async fn load_account_purchase_costs(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<
        std::collections::BTreeMap<
            String,
            gateway_admin::model::account_purchase::AccountPurchaseView,
        >,
    > {
        let mut costs = BTreeMap::new();
        for ids in account_ids.chunks(ADMIN_USAGE_CHUNK_SIZE) {
            validate_admin_account_ids(ids).map_err(|error| admin_store_error(ENTITY, error))?;
            costs.extend(
                self.query_budget
                    .run(
                        &self.pool,
                        "load account purchase costs",
                        |mut connection| async move {
                            super::purchase_costs::load(&mut *connection, ids).await
                        },
                    )
                    .await
                    .map_err(|error| admin_store_error(ENTITY, error))?,
            );
        }
        Ok(costs)
    }

    async fn load_account_usage_by_windows(
        &self,
        windows: &[AccountUsageWindowQuery],
    ) -> AdminStoreResult<Vec<AccountUsageWindowResult>> {
        self.usage_by_windows(windows).await
    }

    async fn load_quota_forecast_history(
        &self,
        window: &AccountUsageWindowQuery,
    ) -> AdminStoreResult<gateway_admin::model::quota_forecast_sampling::QuotaForecastHistory> {
        super::quota_forecast::load_history(&self.pool, &self.query_budget, window).await
    }

    async fn record_quota_learning(
        &self,
        observations: &[gateway_admin::model::quota_learning::QuotaLearningObservation],
    ) -> AdminStoreResult<Vec<gateway_admin::model::quota_learning::QuotaLearningEstimate>> {
        super::quota_learning::record(&self.pool, observations).await
    }

    async fn load_quota_learning_usage(
        &self,
        window: &AccountUsageWindowQuery,
    ) -> AdminStoreResult<gateway_admin::model::quota_forecast_sampling::QuotaForecastUsage> {
        super::quota_forecast::load_learning_usage(&self.pool, &self.query_budget, window).await
    }

    async fn load_quota_learning_plan_estimates(
        &self,
        observations: &[gateway_admin::model::quota_learning::QuotaLearningObservation],
    ) -> AdminStoreResult<Vec<gateway_admin::model::quota_learning::QuotaLearningEstimate>> {
        super::quota_learning::load_plan_estimates(&self.pool, observations).await
    }

    async fn list_credentials(
        &self,
        provider_kind: &ProviderKind,
        query: CredentialListQuery,
    ) -> AdminStoreResult<CredentialPage> {
        use gateway_admin::model::provider_credentials::CredentialStateFilter;
        let states = query.credential_state.map(|filter| match filter {
            CredentialStateFilter::Exact(state) => vec![state.as_str()],
            CredentialStateFilter::AnyOf(states) => {
                states.into_iter().map(CredentialState::as_str).collect()
            }
        });
        let (cursor, limit) = match &query.window {
            CredentialListWindow::Page { cursor, page_size } => {
                (cursor.as_ref(), Some(i64::from(page_size.get()) + 1))
            }
            CredentialListWindow::All => (None, None),
        };
        // 一次读取同一版本和对应的窗口，末页为空也返回版本。分页的 ID 顺序与 Rust 字节序一致。
        let rows = self.read("list account credentials", |mut connection| async move {
            let (order, result_order) = if limit.is_some() {
                ("created_at, id collate \"C\"", "page.created_at, page.id collate \"C\"")
            } else {
                ("name, id", "page.name, page.id")
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "select settings.config_revision, page.*
                 from runtime_settings settings
                 left join (
                   {} and provider_kind = $1
                     and ($2::boolean is null or enabled = $2)
                     and ($3::text[] is null or credential_state = any($3))
                     and ($4::timestamptz is null or (created_at, id collate \"C\") > ($4, $5::text))
                   order by {order} limit $6
                 ) page on true where settings.id = 1 order by {result_order}",
                 PgProviderAccountRepository::SUMMARY_SELECT
            )))
            .bind(provider_kind.as_str())
            .bind(query.enabled)
            .bind(states)
            .bind(cursor.map(|cursor| cursor.created_at))
            .bind(cursor.map(|cursor| cursor.account_id.as_str()))
            .bind(limit)
            .fetch_all(&mut *connection)
            .await
            .map_err(|e| postgres_unavailable("list account credentials").with_source(e))
        }).await?;
        let first = rows
            .first()
            .ok_or_else(|| admin_store_error(ENTITY, invalid("missing runtime settings")))?;
        let config_revision = revision_from_row(first)?;
        let mut accounts = if get::<Option<&str>>(first, "id")
            .map_err(|e| admin_store_error(ENTITY, e))?
            .is_none()
        {
            Vec::new()
        } else {
            rows.into_iter()
                .map(account_summary_from_row)
                .collect::<StoreResult<Vec<_>>>()
                .map_err(|e| admin_store_error(ENTITY, e))?
        };
        let next_cursor = match query.window {
            CredentialListWindow::All => None,
            CredentialListWindow::Page { page_size, .. } => {
                let page_size = usize::from(page_size.get());
                let has_more = accounts.len() > page_size;
                accounts.truncate(page_size);
                has_more
                    .then(|| accounts.last())
                    .flatten()
                    .map(|account| {
                        Ok(CredentialCursor {
                            created_at: account.created_at,
                            account_id: CoreProviderAccountId::new(account.id.clone()).map_err(
                                |_| {
                                    AdminStoreError::new(
                                        AdminStoreErrorKind::Invalid,
                                        ENTITY,
                                        "persisted Provider account ID is invalid",
                                    )
                                },
                            )?,
                        })
                    })
                    .transpose()?
            }
        };
        Ok(CredentialPage {
            config_revision,
            items: accounts
                .into_iter()
                .map(admin_account_record)
                .collect::<AdminStoreResult<Vec<_>>>()?,
            next_cursor,
        })
    }

    async fn credential_details(
        &self,
        provider_kind: &ProviderKind,
        account_id: &CoreProviderAccountId,
    ) -> AdminStoreResult<Option<CredentialDetails>> {
        let row = self.read("load credential details", |mut connection| async move {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "select settings.config_revision, account.* from runtime_settings settings
                 left join ({} and provider_kind = $1 and id = $2) account on true where settings.id = 1",
                PgProviderAccountRepository::SUMMARY_SELECT
            )))
            .bind(provider_kind.as_str())
            .bind(account_id.as_str())
            .fetch_one(&mut *connection)
            .await
            .map_err(|e| postgres_unavailable("load credential details").with_source(e))
        }).await?;
        let config_revision = revision_from_row(&row)?;
        if get::<Option<&str>>(&row, "id")
            .map_err(|e| admin_store_error(ENTITY, e))?
            .is_none()
        {
            return Ok(None);
        }
        let summary = account_summary_from_row(row).map_err(|e| admin_store_error(ENTITY, e))?;
        Ok(Some(CredentialDetails {
            config_revision,
            credential: admin_account_record(summary)?,
        }))
    }

    async fn credential_export_scopes(
        &self,
        account_ids: &[CoreProviderAccountId],
    ) -> AdminStoreResult<BTreeMap<String, CredentialExportScope>> {
        let ids = account_ids
            .iter()
            .map(CoreProviderAccountId::as_str)
            .collect::<Vec<_>>();
        let rows: Vec<(String, String, String)> = self.read("read credential export scopes", |mut connection| async move {
            sqlx::query_as(
            "select id, provider_kind, authentication_kind from provider_accounts where id = any($1::text[])",
        )
        .bind(&ids)
        .fetch_all(&mut *connection)
        .await
        .map_err(|source| postgres_unavailable("read credential export scopes").with_source(source))
        }).await?;
        rows.into_iter()
            .map(|(id, kind, authentication_kind)| {
                let provider_kind = ProviderKind::new(kind).map_err(|source| {
                    admin_store_error(
                        ENTITY,
                        invalid("persisted Provider kind is invalid").with_source(source),
                    )
                })?;
                Ok((
                    id,
                    CredentialExportScope {
                        provider_kind,
                        authentication_kind,
                    },
                ))
            })
            .collect()
    }

    async fn load_credentials_for_export(
        &self,
        provider_kind: &ProviderKind,
        accounts: &[(CoreProviderAccountId, String)],
    ) -> AdminStoreResult<Vec<ProviderExportCredentialInput>> {
        let ids = accounts
            .iter()
            .map(|(id, _)| id.as_str().to_owned())
            .collect::<Vec<_>>();
        validate_admin_account_ids(&ids).map_err(|error| admin_store_error(ENTITY, error))?;
        let kinds = accounts
            .iter()
            .map(|(_, kind)| kind.as_str())
            .collect::<Vec<_>>();
        let records = self
            .read("export account credentials", |mut connection| async move {
                PgProviderAccountRepository::load_export_records(
                    &mut *connection,
                    provider_kind.as_str(),
                    &ids,
                    Some(&kinds),
                )
                .await
            })
            .await?;
        if records.len() != accounts.len() {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::NotFound,
                ENTITY,
                "one or more credentials are missing or outside the verified export scope",
            ));
        }
        records.into_iter().map(credential_export_input).collect()
    }

    async fn commit_credential_import(
        &self,
        command: CredentialImportCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        self.commit_prepared_import(command, context, "import_document", false, false)
            .await
    }

    async fn commit_new_credential_import(
        &self,
        command: CredentialImportCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        self.commit_prepared_import(command, context, "relogin_import", true, false)
            .await
    }

    async fn commit_new_workspace_credential_import(
        &self,
        command: CredentialImportCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        self.commit_prepared_import(command, context, "team_workspace_import", true, true)
            .await
    }

    async fn commit_authorization(
        &self,
        command: AuthorizationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::provider_credentials::AuthorizationCommitResult>
    {
        self.commit_authorization_once(command, context).await
    }

    async fn authorization_receipt(
        &self,
        key: &gateway_admin::model::provider_credentials::AuthorizationReceiptKey,
    ) -> AdminStoreResult<Option<CredentialMutationResult>> {
        self.load_authorization_receipt(key).await
    }

    async fn commit_credential_rotation(
        &self,
        command: CredentialRotationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        let action = if command.relogin_operation_id.is_some() {
            "relogin"
        } else {
            "rotate_credential"
        };
        self.commit_prepared_rotation(
            command.prepared,
            context,
            action,
            command.relogin_operation_id,
        )
        .await
    }

    async fn commit_relogin_workspace_switch(
        &self,
        command: CredentialRotationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        self.commit_prepared_rotation_with_workspace_policy(
            command.prepared,
            context,
            "relogin_workspace_switch",
            command.relogin_operation_id,
            true,
        )
        .await
    }

    async fn commit_credential_refresh(
        &self,
        command: CredentialRotationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        self.commit_prepared_rotation(command.prepared, context, "refresh_credential", None)
            .await
    }

    async fn update_account(
        &self,
        command: UpdateAccount,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult> {
        let account_id = CoreProviderAccountId::new(command.account_id.clone()).map_err(|_| {
            AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                ENTITY,
                "invalid provider account ID",
            )
        })?;
        let config_revision = self
            .accounts
            .batch_update_provider_accounts_admin(BatchUpdateProviderAccountsAdmin {
                connection: command.connection,
                credential_proxy_id: command.credential_proxy_id,
                pauses: Default::default(),
                quota_settings: None,
                auto_use_quota_credits: None,
                purchase_cost: command.purchase_cost,
                egress_mode: command.egress_mode,
                platform_icon: command.platform_icon,
                custom_name: command.custom_name,
                account_ids: vec![command.account_id.clone()],
                explicit_scheduling_intent: false,
                enabled: Some(command.enabled),
                turn_state_injection_enabled: command.turn_state_injection_enabled,
                request_proxy_source: command.request_proxy_source,
                concurrency_limit: Some(command.concurrency_limit),
                rpm_limit: command.rpm_limit,
                weight: Some(command.weight),
                model_access: command.model_access,
                group_ids: Some(command.group_ids),
                outbound_proxy: command.outbound_proxy,
                audit: mutation_audit(
                    context,
                    "update",
                    "provider_account",
                    &command.account_id,
                    Vec::new(),
                ),
            })
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
            .and_then(admin_revision)?;
        Ok(AccountUpdateResult {
            config_revision,
            account_id,
        })
    }

    async fn recover_account(
        &self,
        account_id: &CoreProviderAccountId,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult> {
        if let Some(cooldowns) = self.cooldowns.as_deref() {
            cooldowns.clear_all(account_id).await.map_err(|_| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Unavailable,
                    ENTITY,
                    "provider account cooldown cleanup failed",
                )
            })?;
        }
        let config_revision = self
            .accounts
            .recover_provider_account_admin(RecoverProviderAccount {
                account_id: account_id.as_str().to_owned(),
                audit: mutation_audit(
                    context,
                    "recover",
                    "provider_account",
                    account_id.as_str(),
                    vec!["status".to_owned(), "quota".to_owned()],
                ),
            })
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
            .and_then(admin_revision)?;
        Ok(AccountUpdateResult {
            config_revision,
            account_id: account_id.clone(),
        })
    }

    async fn batch_update_accounts(
        &self,
        command: BatchUpdateAccounts,
        pauses: gateway_admin::model::accounts::PreparedQuotaPauses,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountsUpdateResult> {
        let account_ids = command
            .account_ids
            .iter()
            .map(|id| {
                CoreProviderAccountId::new(id.clone()).map_err(|_| {
                    AdminStoreError::new(
                        AdminStoreErrorKind::Invalid,
                        ENTITY,
                        "invalid provider account ID",
                    )
                })
            })
            .collect::<AdminStoreResult<Vec<_>>>()?;
        let audit_target = if command.account_ids.len() == 1 {
            command.account_ids[0].clone()
        } else {
            "provider_accounts".to_owned()
        };
        let config_revision = self
            .accounts
            .batch_update_provider_accounts_admin(BatchUpdateProviderAccountsAdmin {
                connection: None,
                credential_proxy_id: command.credential_proxy_id,
                pauses,
                quota_settings: command.quota_settings,
                auto_use_quota_credits: command.auto_use_quota_credits,
                purchase_cost: command.purchase_cost,
                egress_mode: command.egress_mode,
                platform_icon: command.platform_icon,
                custom_name: command.custom_name,
                account_ids: command.account_ids,
                explicit_scheduling_intent: true,
                enabled: command.enabled,
                turn_state_injection_enabled: command.turn_state_injection_enabled,
                request_proxy_source: command.request_proxy_source,
                concurrency_limit: command.concurrency_limit,
                rpm_limit: command.rpm_limit,
                weight: command.weight,
                model_access: command.model_access,
                group_ids: command.group_ids,
                outbound_proxy: command.outbound_proxy,
                audit: mutation_audit(
                    context,
                    "batch_update",
                    "provider_account",
                    &audit_target,
                    Vec::new(),
                ),
            })
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
            .and_then(admin_revision)?;
        Ok(AccountsUpdateResult {
            config_revision,
            account_ids,
        })
    }

    async fn delete_accounts(
        &self,
        command: DeleteAccounts,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminRevision> {
        let first_account_id = command.account_ids.first().ok_or_else(|| {
            AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                ENTITY,
                "account deletion requires at least one account ID",
            )
        })?;
        let scope = self.required_scope(first_account_id).await?;
        let audit_target = if command.account_ids.len() == 1 {
            first_account_id.clone()
        } else {
            "provider_accounts".to_owned()
        };
        self.accounts
            .delete_provider_accounts_admin(DeleteProviderAccounts {
                delete_relogin: command.delete_relogin,
                scope,
                account_ids: command.account_ids,
                audit: mutation_audit(
                    context,
                    "delete",
                    "provider_account",
                    &audit_target,
                    if command.delete_relogin {
                        vec!["relogin_material".into()]
                    } else {
                        Vec::new()
                    },
                ),
            })
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
            .and_then(admin_revision)
    }

    async fn record_credential_export(
        &self,
        account_ids: &[CoreProviderAccountId],
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        let ids = account_ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect::<Vec<_>>();
        validate_admin_account_ids(&ids).map_err(|error| admin_store_error(ENTITY, error))?;
        let mut transaction = self.accounts.pool.begin().await.map_err(|_| {
            admin_store_error(
                ENTITY,
                postgres_unavailable("begin credential export audit"),
            )
        })?;
        let result = async {
            // 凭据序列化后重新确认账号存在，并阻止删除越过本次审计提交
            let (revision, locked_ids): (i64, Vec<String>) = sqlx::query_as(
                "select config_revision, array(
                    select id from provider_accounts where id = any($1::text[]) order by id for key share
                 ) from runtime_settings where id = 1",
            )
            .bind(&ids)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|source| postgres_unavailable("lock audited credential export accounts").with_source(source))?;
            let found = locked_ids.into_iter().collect::<BTreeSet<_>>();
            if let Some(id) = ids.iter().find(|id| !found.contains(*id)) {
                return Err(StoreError::NotFound {
                    entity: ENTITY,
                    id: id.clone(),
                });
            }
            let events = ids
                .iter()
                .map(|id| {
                    let mut event = mutation_audit(
                        context,
                        "export_credentials",
                        "provider_account",
                        id,
                        Vec::new(),
                    );
                    event.config_revision = Some(revision);
                    event
                })
                .collect::<Vec<_>>();
            crate::postgres::insert_admin_audit_events(&mut *transaction, &events).await
        }
        .await;
        finish_admin_transaction(transaction, result, "credential export audit")
            .await
            .map_err(|error| admin_store_error(ENTITY, error))
    }
}

pub(super) fn prepare_import(
    prepared: PreparedCredentialImport,
    settings: Option<AccountImportSettings>,
    context: &MutationContext,
    action: &str,
    outbound_proxy: Option<gateway_admin::model::proxies::ImportProxyBinding>,
) -> AdminStoreResult<ImportProviderAccounts> {
    let provider_kind = prepared.provider_kind.as_str().to_owned();
    let accounts = prepared
        .credentials
        .into_iter()
        .map(prepared_account)
        .collect::<StoreResult<Vec<_>>>()
        .map_err(|error| admin_store_error(ENTITY, error))?;
    let mut changed_fields = vec!["credentials".to_owned()];
    if let Some(settings) = &settings {
        if settings.purchase_cost.is_some() {
            changed_fields.push("purchase_cost".to_owned());
        }
        if settings.clear_outbound_proxy
            || settings.template_proxy_mode
                == Some(gateway_admin::model::accounts::ImportTemplateProxyMode::Replace)
        {
            changed_fields.push("outbound_proxy".to_owned());
        }
        if settings.egress_mode.is_some()
            || (provider_kind == "openai"
                && settings.template_proxy_mode
                    == Some(gateway_admin::model::accounts::ImportTemplateProxyMode::DefaultForNew))
        {
            changed_fields.push("egress_mode".to_owned());
        }
        changed_fields.push("enabled".to_owned());
        if settings.rpm_limit.is_some() {
            changed_fields.push("rpm_limit".to_owned());
        }
        if settings.concurrency_limit.is_some() {
            changed_fields.push("concurrency_limit".to_owned());
        }
        if settings.weight.is_some() {
            changed_fields.push("weight".to_owned());
        }
        changed_fields.push("group_ids".to_owned());
        if settings.turn_state_injection_enabled.is_some() {
            changed_fields.push("turn_state_injection_enabled".to_owned());
        }
        if settings.request_proxy_source.is_some() {
            changed_fields.push("request_proxy_source".to_owned());
        }
        if settings.platform_icon.is_some() {
            changed_fields.push("platform_icon".to_owned());
        }
        if settings.custom_name.is_some() {
            changed_fields.push("custom_name".to_owned());
        }
    }
    Ok(ImportProviderAccounts {
        settings,
        outbound_proxy,
        scope: ProviderAccountAdminScope {
            provider_kind: provider_kind.clone(),
        },
        accounts,
        audit: mutation_audit(
            context,
            action,
            "provider_account",
            &provider_kind,
            changed_fields,
        ),
    })
}

pub(super) fn prepare_rotation(
    prepared: PreparedCredentialRotationFacts,
    context: &MutationContext,
    action: &str,
    relogin_operation_id: Option<String>,
) -> AdminStoreResult<RotateProviderAccount> {
    let account_id = prepared.account_id.clone();
    let scope = ProviderAccountAdminScope {
        provider_kind: prepared.provider_kind.as_str().to_owned(),
    };
    Ok(RotateProviderAccount {
        relogin_operation_id,
        scope,
        profile: UpdateProviderAccount {
            id: account_id.as_str().to_owned(),
            name: prepared.name,
            email: prepared.email,
            plan_type: prepared.plan_type,
        },
        replacement_identity: prepared.replacement_identity,
        credential: ProviderCredentialUpdate {
            preserve_catalog_etag: prepared.preserve_catalog_etag,
            preserve_credential_state: prepared.preserve_credential_state,
            account_id: account_id.as_str().to_owned(),
            expected_revision: store_revision(prepared.expected_credential_revision)?,
            provider_credentials_json: provider_document_json(prepared.provider_material)
                .map_err(|error| admin_store_error(ENTITY, error))?,
            has_refresh_token: prepared.has_refresh_token,
            access_token_expires_at: prepared.access_token_expires_at,
            next_refresh_at: prepared.next_refresh_at,
            preserve_profile: prepared.preserve_profile,
            preserve_access_token_expiry: prepared.preserve_access_token_expiry,
        },
        audit: mutation_audit(
            context,
            action,
            "provider_account",
            account_id.as_str(),
            vec!["credentials".to_owned()],
        ),
    })
}

fn account_connection(
    account: &gateway_admin::model::accounts::AccountRecord,
    value: Option<&str>,
) -> Option<gateway_admin::model::accounts::AccountConnection> {
    use gateway_admin::model::accounts::{AccountConnection, AccountTransport};
    if account.provider_kind.as_str() != "openai"
        || !(account.authentication_kind.as_str() == "oauth")
    {
        return None;
    }
    let transport = match value {
        Some("http") => AccountTransport::Http,
        None | Some("prefer_websocket") => AccountTransport::PreferWebsocket,
        _ => return None,
    };
    Some(AccountConnection {
        transport,
        credential_revision: account.credential_revision.get(),
    })
}
