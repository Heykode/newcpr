//! Pg 账号 repository：Core/Admin 端口实现与 admin 事务。

use super::devices::DeviceRotationPolicy;
use super::*;
use gateway_admin::model::accounts::ImportTemplateProxyMode;

#[async_trait]
pub trait ProviderAccountRepository: Send + Sync {
    async fn load_provider_account(&self, id: &str) -> StoreResult<Option<ProviderAccountRecord>>;
    async fn list_provider_accounts(
        &self,
        provider_kind: Option<&str>,
        include_disabled: bool,
    ) -> StoreResult<Vec<ProviderAccountSummary>>;
    async fn insert_provider_account(&self, account: NewProviderAccount) -> StoreResult<()>;
    async fn update_provider_account(&self, account: UpdateProviderAccount) -> StoreResult<bool>;
    async fn compare_and_swap_credentials(
        &self,
        update: ProviderCredentialUpdate,
    ) -> StoreResult<Revision>;
    async fn apply_provider_account_state(
        &self,
        update: ProviderAccountStateUpdate,
    ) -> StoreResult<bool>;
    async fn apply_provider_account_diagnostic_state(
        &self,
        update: ProviderAccountStateUpdate,
    ) -> StoreResult<bool>;
    async fn set_provider_account_enabled(&self, id: &str, enabled: bool) -> StoreResult<bool>;
    async fn touch_provider_quota_observation(
        &self,
        account_id: &str,
        expected_revision: Revision,
        observed_at: DateTime<Utc>,
    ) -> StoreResult<bool>;
    async fn apply_provider_quota_access(
        &self,
        account_id: &str,
        expected_revision: Revision,
        state: QuotaState,
    ) -> StoreResult<bool>;
    async fn delete_provider_account(&self, id: &str) -> StoreResult<bool>;
}

#[async_trait]
pub trait ProviderAccountAdminRepository: Send + Sync {
    async fn export_provider_accounts(
        &self,
        scope: ProviderAccountAdminScope,
        account_ids: Vec<String>,
    ) -> StoreResult<Vec<ProviderAccountRecord>>;

    async fn import_provider_accounts(
        &self,
        command: ImportProviderAccounts,
    ) -> StoreResult<ProviderAccountAdminImport>;

    async fn import_provider_accounts_with_mode(
        &self,
        command: ImportProviderAccounts,
        require_new: bool,
    ) -> StoreResult<ProviderAccountAdminImport> {
        if require_new {
            return Err(postgres_unavailable("create-only import unavailable"));
        }
        self.import_provider_accounts(command).await
    }

    async fn import_new_workspace(
        &self,
        _command: ImportProviderAccounts,
    ) -> StoreResult<ProviderAccountAdminImport> {
        Err(postgres_unavailable(
            "workspace create-only import unavailable",
        ))
    }

    async fn rotate_provider_account(
        &self,
        command: RotateProviderAccount,
    ) -> StoreResult<ProviderAccountAdminRotation>;

    async fn switch_relogin_workspace(
        &self,
        command: RotateProviderAccount,
    ) -> StoreResult<ProviderAccountAdminRotation>;

    async fn rotate_with_workspace_policy(
        &self,
        command: RotateProviderAccount,
        switch_workspace: bool,
        reauthorization: bool,
    ) -> StoreResult<ProviderAccountAdminRotation>;

    async fn batch_update_provider_accounts_admin(
        &self,
        command: BatchUpdateProviderAccountsAdmin,
    ) -> StoreResult<Revision>;

    async fn recover_provider_account_admin(
        &self,
        command: RecoverProviderAccount,
    ) -> StoreResult<Revision>;

    async fn delete_provider_accounts_admin(
        &self,
        command: DeleteProviderAccounts,
    ) -> StoreResult<Revision>;
}

#[derive(Clone)]
pub struct PgProviderAccountRepository {
    pub(crate) pool: PgPool,
    pub(crate) device_codecs: DeviceCodecs,
    protection: Option<std::sync::Arc<dyn gateway_core::provider_ports::ProviderCooldownPort>>,
}

impl PgProviderAccountRepository {
    pub(super) async fn load_export_records(
        &self,
        provider_kind: &str,
        ids: &[String],
        authentication_kinds: Option<&[&str]>,
    ) -> StoreResult<Vec<ProviderAccountRecord>> {
        let rows = sqlx::query(ACCOUNT_SELECT_BY_IDS)
            .bind(ids)
            .bind(provider_kind)
            .bind(authentication_kinds)
            .fetch_all(&self.pool)
            .await
            .map_err(|source| {
                postgres_unavailable("export provider accounts").with_source(source)
            })?;
        rows.into_iter().map(account_record_from_row).collect()
    }

    pub async fn compare_and_swap_provider_quota(
        &self,
        observation: QuotaObservation,
    ) -> StoreResult<bool> {
        self.write_observed_quota(observation, None).await
    }

    pub(super) async fn write_observed_quota(
        &self,
        observation: QuotaObservation,
        connection: Option<&CoreProviderAccount>,
    ) -> StoreResult<bool> {
        let account_id = observation.account_id.as_str();
        let expected_revision = Revision::new(observation.expected_revision.get())?;
        let quota = JsonObject::try_from_value(
            "provider_quota_json",
            serde_json::Value::Object(observation.quota.into_inner()),
            QUOTA_MAX_BYTES,
        )?;
        let quota_pause = observation.quota_pause.as_ref();
        let observed_at = DateTime::<Utc>::from(observation.observed_at);
        let state = observation.state;
        let plan_type = observation.plan_type.as_deref();
        require_nonempty(ENTITY, "account_id", account_id)?;
        validate_object_size("provider_quota_json", &quota, QUOTA_MAX_BYTES)?;
        let merge_base = observation.merge_base;
        let access_observed_at = state.observed_at().map(DateTime::<Utc>::from);
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider quota update").with_source(error)
        })?;
        if let Some(account) = connection {
            if account.id() != &observation.account_id
                || account.revision() != observation.expected_revision
            {
                return Ok(false);
            }
            // 账号行锁可能等待并发管理操作。取得锁后以新语句读取已提交的有效代理。
            sqlx::query("select id from provider_accounts where id=$1 for update")
                .bind(account_id)
                .execute(&mut *transaction)
                .await
                .map_err(|e| postgres_unavailable("lock quota account").with_source(e))?;
            let current = sqlx::query_scalar::<_, Option<String>>(
                "select case when coalesce(p.enabled, true) then a.outbound_proxy_url end
                 from provider_accounts a left join outbound_proxies p on p.id=a.outbound_proxy_id
                 where a.id=$1 and a.enabled and a.credential_revision=$2",
            )
            .bind(account_id)
            .bind(to_i64(expected_revision.get())?)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|e| postgres_unavailable("read quota connection").with_source(e))?;
            let Some(proxy) = current else {
                return Ok(false);
            };
            let proxy = proxy
                .as_deref()
                .map(gateway_core::account::OutboundProxy::parse)
                .transpose()
                .map_err(|e| invalid("invalid quota account proxy").with_source(e))?;
            if proxy
                .as_ref()
                .map(gateway_core::account::OutboundProxy::expose_url)
                != account
                    .outbound_proxy()
                    .map(gateway_core::account::OutboundProxy::expose_url)
            {
                return Ok(false);
            }
        }
        let result = sqlx::query(
            "update provider_accounts
             set provider_quota_json = $3, quota_observed_at = $4,
                 quality_quota_recovered_at = case
                   when quota_access_state='exhausted' and $5='allowed'
                     and $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then clock_timestamp() else quality_quota_recovered_at end,
                 quota_paused = coalesce($10::boolean, quota_paused),
                 plan_type = coalesce($9, plan_type),
                 quota_access_state = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $5 else quota_access_state end,
                 quota_evidence = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $6 else quota_evidence end,
                 quota_access_observed_at = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $7 else quota_access_observed_at end,
                 quota_reset_at = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $8 else quota_reset_at end,
                 quota_exhaustion_deadline = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $15 else quota_exhaustion_deadline end,
                 quota_limit_window_minutes = case
                   when $7::timestamptz is not null
                     and (quota_access_observed_at is null or quota_access_observed_at <= $7)
                   then $14 else quota_limit_window_minutes end,
                 updated_at = greatest(now(), updated_at, $4, $7)
             where id = $1 and credential_revision = $2
               and (quota_observed_at is null or quota_observed_at <= $4)
               and ($11::jsonb is null or (quota_settings = $11 and quota_observed_at is distinct from $4))
               and (not $12 or (quota_observed_at is not distinct from $13 and quota_observed_at is distinct from $4))",
        )
        .bind(account_id)
        .bind(to_i64(expected_revision.get())?)
        .bind(quota.as_value())
        .bind(observed_at)
        .bind(state.access().as_str())
        .bind(state.evidence().map(QuotaEvidence::as_str))
        .bind(access_observed_at)
        .bind(state.reset_at().map(DateTime::<Utc>::from))
        .bind(plan_type)
        .bind(quota_pause.map(|d| d.paused))
        .bind(quota_pause.map(|d| sqlx::types::Json(&d.limits)))
        .bind(merge_base.is_some())
        .bind(merge_base.and_then(|base| base.observed_at).map(DateTime::<Utc>::from))
        .bind(state.limit_window_minutes().map(i32::from))
        .bind(state.exhaustion_deadline().map(DateTime::<Utc>::from))
        .execute(&mut *transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("compare and swap provider quota").with_source(error)
        })?;
        if result.rows_affected() == 1 {
            super::quota_overdraft::recover_allowed(&mut transaction, account_id).await?;
        }
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider quota update").with_source(error)
        })?;
        Ok(result.rows_affected() == 1)
    }
    #[must_use]
    pub fn with_error_protection(
        mut self,
        store: std::sync::Arc<dyn gateway_core::provider_ports::ProviderCooldownPort>,
    ) -> Self {
        self.protection = Some(store);
        self
    }

    pub(super) async fn load_account_summaries_in_enabled_groups(
        &self,
        account_ids: &[String],
        group_ids: &[AccountGroupId],
    ) -> StoreResult<Vec<ProviderAccountSummary>> {
        if account_ids.is_empty() || group_ids.is_empty() {
            return Ok(Vec::new());
        }
        let groups = group_ids
            .iter()
            .map(AccountGroupId::as_str)
            .collect::<Vec<_>>();
        let rows = sqlx::query("select
                    coalesce((select enabled from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id), true) as outbound_proxy_enabled,
            coalesce((select max_websocket_connections from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id), 0) as max_websocket_connections,
            (select case when auto_location then detected_location_json -> 'location' else request_location_json end from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id and enabled) as request_location_json,
                    credential_proxy_id, outbound_proxy_id, outbound_proxy_url, id, provider_kind, name, custom_name, email, upstream_user_id,
                    upstream_account_id, plan_type, authentication_kind, credential_revision, turn_state_binding_revision, has_refresh_token,
                    access_token_expires_at, next_refresh_at, enabled, turn_state_injection_enabled, responses_upstream, excel_models, excel_models_follow_global, excel_cache_creation_as_input, excel_ignore_encrypted_content, request_proxy_source, excel_auto_disable_on_403, excel_403_action, excel_auto_disabled_at, excel_403_warning_at, excel_mode_disabled_at,
            case when excel_models_follow_global then (select excel_default_models from runtime_settings where id = 1) else excel_models end as effective_excel_models, concurrency_limit, weight, model_access_json, credential_state,
                    credential_observed_at, quota_access_state, quota_evidence,
                    quota_access_observed_at, quota_reset_at, quota_exhaustion_deadline, quota_limit_window_minutes,
                    coalesce((select status = 'passed' and provider_accounts.quota_access_state='exhausted' and account_subject=provider_accounts.upstream_account_id from codex_quota_overdraft_states where account_id = provider_accounts.id and credential_revision = provider_accounts.credential_revision and config_revision = (select config_revision from runtime_settings where id = 1) and exists(select 1 from runtime_settings where id = 1 and codex_quota_overdraft_enabled)), false) as codex_quota_overdraft_passed, auto_use_quota_credits, quota_settings, quota_paused,
                    quota_observed_at, last_error_reason, last_error_message, created_at, updated_at,
                    relogin_count, last_relogin_at
             from provider_accounts
             where id = any($1::text[]) and exists (
 select 1 from account_group_accounts membership join account_groups account_group on account_group.id = membership.account_group_id
 where membership.provider_account_id = provider_accounts.id and account_group.enabled and account_group.id = any($2::text[])) order by id").bind(account_ids).bind(groups).fetch_all(&self.pool).await
            .map_err(|error| postgres_unavailable("load account summaries").with_source(error))?;
        rows.into_iter().map(account_summary_from_row).collect()
    }

    pub(super) async fn list_provider_account_summaries(
        &self,
        provider_kind: Option<&str>,
        include_disabled: bool,
        account_ids: Option<&[&str]>,
        omissions: Option<&gateway_core::account::AccountCatalogOmissions>,
    ) -> StoreResult<Vec<ProviderAccountSummary>> {
        let mut query = sqlx::QueryBuilder::<Postgres>::new("select
                    coalesce((select enabled from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id), true) as outbound_proxy_enabled,
            coalesce((select max_websocket_connections from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id), 0) as max_websocket_connections,
            (select case when auto_location then detected_location_json -> 'location' else request_location_json end from outbound_proxies where outbound_proxies.id = provider_accounts.outbound_proxy_id and enabled) as request_location_json,
                    credential_proxy_id, outbound_proxy_id, outbound_proxy_url, id, provider_kind, name, custom_name, email, upstream_user_id,
                    upstream_account_id, plan_type, authentication_kind, credential_revision, turn_state_binding_revision, has_refresh_token,
                    access_token_expires_at, next_refresh_at, enabled, turn_state_injection_enabled, responses_upstream, excel_models, excel_models_follow_global, excel_cache_creation_as_input, excel_ignore_encrypted_content, request_proxy_source, excel_auto_disable_on_403, excel_403_action, excel_auto_disabled_at, excel_403_warning_at, excel_mode_disabled_at,
            case when excel_models_follow_global then (select excel_default_models from runtime_settings where id = 1) else excel_models end as effective_excel_models, concurrency_limit, weight, model_access_json, credential_state,
                    credential_observed_at, quota_access_state, quota_evidence,
                    quota_access_observed_at, quota_reset_at, quota_exhaustion_deadline, quota_limit_window_minutes,
                    coalesce((select status = 'passed' and provider_accounts.quota_access_state='exhausted' and account_subject=provider_accounts.upstream_account_id from codex_quota_overdraft_states where account_id = provider_accounts.id and credential_revision = provider_accounts.credential_revision and config_revision = (select config_revision from runtime_settings where id = 1) and exists(select 1 from runtime_settings where id = 1 and codex_quota_overdraft_enabled)), false) as codex_quota_overdraft_passed, auto_use_quota_credits, quota_settings, quota_paused,
                    quota_observed_at, last_error_reason, last_error_message, created_at, updated_at,
                    relogin_count, last_relogin_at
             from provider_accounts
             where true");
        if let Some(provider_kind) = provider_kind {
            query.push(" and provider_kind = ").push_bind(provider_kind);
        }
        if !include_disabled {
            query.push(" and enabled");
        }
        if let Some(account_ids) = account_ids {
            query
                .push(" and id = any(")
                .push_bind(account_ids)
                .push("::text[])");
        }
        if let Some(omit) = omissions {
            let hashes = omit
                .documents
                .iter()
                .map(<[u8; 32]>::as_slice)
                .collect::<Vec<_>>();
            let exceptions = omit
                .exceptions
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>();
            query.push(" and not exists (select 1 from provider_account_model_catalogs c
                where provider_accounts.responses_upstream <> 'excel' and c.account_id=provider_accounts.id and c.credential_revision=provider_accounts.credential_revision
                and c.plan_type is not distinct from provider_accounts.plan_type and c.document_hash=any(")
                .push_bind(hashes).push("::bytea[]) and c.observed_at <= ").push_bind(DateTime::<Utc>::from(omit.as_of))
                .push(" and not (c.account_id=any(").push_bind(exceptions).push("::text[])))");
        }
        query.push(" order by provider_kind, name, id");
        let rows =
            query.build().fetch_all(&self.pool).await.map_err(|error| {
                postgres_unavailable("list provider accounts").with_source(error)
            })?;
        rows.into_iter().map(account_summary_from_row).collect()
    }

    async fn carry_transport_model_quotas(&self, id: &str, previous: u64, next: u64) {
        let Some(store) = &self.protection else {
            return;
        };
        let (Ok(account), Ok(from), Ok(to)) = (
            CoreProviderAccountId::new(id.to_owned()),
            CoreCredentialRevision::new(previous),
            CoreCredentialRevision::new(next),
        ) else {
            return;
        };
        // 事务回滚不能移动 Redis 状态；版本条件使提交后的重试幂等。
        for _ in 0..2 {
            if matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    store.carry_transport_model_quotas(&account, from, to)
                )
                .await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
        tracing::warn!("transport model quota handoff failed after account commit");
    }

    pub(super) async fn advance_protection(&self, id: &str, revision: u64) {
        let Some(store) = &self.protection else {
            return;
        };
        let (Ok(id), Ok(revision)) = (
            gateway_core::account::ProviderAccountId::new(id.to_owned()),
            gateway_core::account::CredentialRevision::new(revision),
        ) else {
            return;
        };
        if !matches!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                store.advance_protection_revision(&id, revision)
            )
            .await,
            Ok(Ok(_))
        ) {
            tracing::warn!("account protection credential fence was not persisted");
        }
    }
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            device_codecs: DeviceCodecs::default(),
            protection: None,
        }
    }
}

#[async_trait]
impl ProviderAccountRepository for PgProviderAccountRepository {
    async fn load_provider_account(&self, id: &str) -> StoreResult<Option<ProviderAccountRecord>> {
        require_nonempty(ENTITY, "id", id)?;
        let row = sqlx::query(ACCOUNT_SELECT)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| postgres_unavailable("load provider account").with_source(error))?;
        row.map(account_record_from_row).transpose()
    }

    async fn list_provider_accounts(
        &self,
        provider_kind: Option<&str>,
        include_disabled: bool,
    ) -> StoreResult<Vec<ProviderAccountSummary>> {
        self.list_provider_account_summaries(provider_kind, include_disabled, None, None)
            .await
    }

    async fn insert_provider_account(&self, mut account: NewProviderAccount) -> StoreResult<()> {
        account.validate()?;
        let credential_state = if account.upstream_user_id.is_some() {
            account.credential_state
        } else {
            CredentialState::Unknown
        };
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account insert").with_source(error)
        })?;
        lock_account_egress_in_transaction(&mut transaction).await?;
        let proxy_id = match account.outbound_proxy.as_ref() {
            Some(proxy) => Some(
                super::super::proxies::ensure_proxy_for_url(&mut transaction, proxy, None)
                    .await?
                    .0,
            ),
            None => None,
        };
        account.provider_credentials_json = self
            .prepare_account_device(&mut transaction, &account)
            .await?;
        sqlx::query(
            "insert into provider_accounts (
               outbound_proxy_url, outbound_proxy_id, id, provider_kind, name, email, upstream_user_id,
               upstream_account_id, plan_type, authentication_kind, provider_credentials_json, credential_revision,
               has_refresh_token, access_token_expires_at, next_refresh_at, enabled,
               concurrency_limit, weight, model_access_json, credential_state, provider_quota_json,
               credential_observed_at, quota_access_observed_at, quota_observed_at, created_at, updated_at
             ) values (
               $18, $19, $1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, $11, $12, $13,
               $14, $15, coalesce($20, '{\"mode\":\"all\",\"models\":[]}'::jsonb), $16, null, $17, null, null, now(), greatest(now(), $17)
             )",
        )
        .bind(&account.id)
        .bind(account.provider_kind)
        .bind(account.name)
        .bind(account.email)
        .bind(account.upstream_user_id)
        .bind(account.upstream_account_id)
        .bind(account.plan_type)
        .bind(account.authentication_kind)
        .bind(account.provider_credentials_json.as_value())
        .bind(account.has_refresh_token)
        .bind(account.access_token_expires_at)
        .bind(account.next_refresh_at)
        .bind(account.enabled)
        .bind(account.concurrency_limit.map(|limit| i64::from(limit.get())))
        .bind(i16::try_from(account.weight.get()).map_err(|_| invalid("invalid weight"))?)
        .bind(credential_state.as_str())
        .bind(account.credential_observed_at)
        .bind(account.outbound_proxy.as_ref().map(|proxy| proxy.expose_url()))
        .bind(proxy_id)
        .bind(account.model_access.as_ref().map(sqlx::types::Json))
        .execute(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("insert provider account").with_source(error))?;
        principal_egress::inherit_new_workspaces(
            &mut transaction,
            std::slice::from_ref(&account.id),
            &BTreeSet::from([account.id.clone()]),
            None,
        )
        .await?;
        super::super::relogin::settle_pool_enrollment(
            &mut transaction,
            std::slice::from_ref(&account.id),
        )
        .await?;
        super::super::synchronize_account_egress_in_transaction(
            &mut transaction,
            std::slice::from_ref(&account.id),
        )
        .await?;
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider account insert").with_source(error)
        })?;
        Ok(())
    }

    async fn update_provider_account(&self, account: UpdateProviderAccount) -> StoreResult<bool> {
        require_nonempty(ENTITY, "id", &account.id)?;
        require_nonempty(ENTITY, "name", &account.name)?;
        let result = sqlx::query(
            "update provider_accounts
             set name = $2, email = $3, plan_type = $4, updated_at = greatest(now(), updated_at)
             where id = $1",
        )
        .bind(account.id)
        .bind(account.name)
        .bind(account.email)
        .bind(account.plan_type)
        .execute(&self.pool)
        .await
        .map_err(|error| postgres_unavailable("update provider account").with_source(error))?;
        Ok(result.rows_affected() == 1)
    }

    async fn compare_and_swap_credentials(
        &self,
        mut update: ProviderCredentialUpdate,
    ) -> StoreResult<Revision> {
        require_nonempty(ENTITY, "account_id", &update.account_id)?;
        validate_object_size(
            "provider_credentials_json",
            &update.provider_credentials_json,
            CREDENTIALS_MAX_BYTES,
        )?;
        if !update.has_refresh_token && update.next_refresh_at.is_some() {
            return Err(invalid("next_refresh_at requires a refresh token"));
        }
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider credential CAS").with_source(error)
        })?;
        update.provider_credentials_json = self
            .prepare_credential_device(
                &mut transaction,
                &update.account_id,
                update.expected_revision.get(),
                &update.provider_credentials_json,
            )
            .await?;
        let state_owner =
            state_retention::StateOwnerSnapshot::capture(&mut transaction, &update.account_id)
                .await?;
        let next = sqlx::query_scalar::<_, i64>(
            "update provider_accounts
             set quota_warmup_revision = quota_warmup_revision + 1, provider_credentials_json = $3,
                 credential_revision = credential_revision + 1,
                 turn_state_binding_revision = credential_revision + 1,
                 has_refresh_token = $4,
                 access_token_expires_at = $5,
                 next_refresh_at = $6,
                 updated_at = greatest(now(), updated_at)
             where id = $1 and credential_revision = $2
             returning credential_revision",
        )
        .bind(&update.account_id)
        .bind(to_i64(update.expected_revision.get())?)
        .bind(update.provider_credentials_json.as_value())
        .bind(update.has_refresh_token)
        .bind(update.access_token_expires_at)
        .bind(update.next_refresh_at)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("compare and swap provider credentials").with_source(error)
        })?
        .ok_or(StoreError::Conflict {
            entity: ENTITY,
            id: update.account_id.clone(),
            kind: ConflictKind::StaleRevision,
        })?;
        let revision = Revision::new(to_u64(next)?)?;
        self.retain_turn_state(&mut transaction, state_owner)
            .await?;
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider credential CAS").with_source(error)
        })?;
        self.advance_protection(&update.account_id, revision.get())
            .await;
        Ok(revision)
    }

    async fn apply_provider_account_state(
        &self,
        update: ProviderAccountStateUpdate,
    ) -> StoreResult<bool> {
        update.validate()?;
        let result = sqlx::query(
            "update provider_accounts
             set credential_state = case
                     when upstream_user_id is not null then $3
                     else credential_state
                 end,
                 credential_observed_at = case
                     when upstream_user_id is not null then $4
                     else credential_observed_at
                 end,
                 last_error_reason = case
                     when upstream_user_id is not null then $5
                     else last_error_reason
                 end,
                 last_error_message = case
                     when upstream_user_id is not null then $6
                     else last_error_message
                 end,
                 updated_at = greatest(now(), updated_at, $4)
             where id = $1 and credential_revision = $2
               and (credential_observed_at is null or credential_observed_at <= $4)",
        )
        .bind(update.account_id)
        .bind(to_i64(update.expected_revision.get())?)
        .bind(update.credential_state.as_str())
        .bind(update.credential_observed_at)
        .bind(update.error_reason.map(AccountErrorReason::as_str))
        .bind(update.message.as_deref())
        .execute(&self.pool)
        .await
        .map_err(|error| postgres_unavailable("apply provider account state").with_source(error))?;
        Ok(result.rows_affected() == 1)
    }

    async fn apply_provider_account_diagnostic_state(
        &self,
        update: ProviderAccountStateUpdate,
    ) -> StoreResult<bool> {
        update.validate()?;
        let result = sqlx::query(
            "update provider_accounts
             set credential_state = $3,
                 credential_observed_at = $4,
                 last_error_reason = $5,
                 last_error_message = $6,
                 updated_at = greatest(now(), updated_at, $4)
             where id = $1 and credential_revision = $2
               and upstream_user_id is not null
               and (credential_observed_at is null or credential_observed_at <= $4)",
        )
        .bind(update.account_id)
        .bind(to_i64(update.expected_revision.get())?)
        .bind(update.credential_state.as_str())
        .bind(update.credential_observed_at)
        .bind(update.error_reason.map(AccountErrorReason::as_str))
        .bind(update.message.as_deref())
        .execute(&self.pool)
        .await
        .map_err(|error| {
            postgres_unavailable("apply diagnostic provider account state").with_source(error)
        })?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_provider_account_enabled(&self, id: &str, enabled: bool) -> StoreResult<bool> {
        require_nonempty(ENTITY, "id", id)?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account enabled state").with_source(error)
        })?;
        lock_account_egress_in_transaction(&mut transaction).await?;
        let result = sqlx::query(
            "update provider_accounts set enabled = $2, quality_pause_owner = null,
             excel_auto_disabled_at = case when $2 then null else excel_auto_disabled_at end,
             updated_at = greatest(now(), updated_at) where id = $1",
        )
        .bind(id)
        .bind(enabled)
        .execute(&mut *transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("set provider account enabled state").with_source(error)
        })?;
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider account enabled state").with_source(error)
        })?;
        Ok(result.rows_affected() == 1)
    }

    async fn apply_provider_quota_access(
        &self,
        account_id: &str,
        expected_revision: Revision,
        state: QuotaState,
    ) -> StoreResult<bool> {
        require_nonempty(ENTITY, "account_id", account_id)?;
        let observed_at = state
            .observed_at()
            .map(DateTime::<Utc>::from)
            .ok_or_else(|| invalid("quota access change requires observed_at"))?;
        let exhausted = state.access() == gateway_core::account::QuotaAccessState::Exhausted;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider quota access update").with_source(error)
        })?;
        let result = sqlx::query(
            "update provider_accounts
             set quota_access_observed_at = $3, quota_access_state = $4,
                 quality_quota_recovered_at = case
                   when quota_access_state='exhausted' and $4='allowed'
                   then clock_timestamp() else quality_quota_recovered_at end,
                 quota_evidence = $5, quota_reset_at = $6, quota_limit_window_minutes = $7, quota_exhaustion_deadline = $8,
                 updated_at = greatest(now(), updated_at, $3)
             where id = $1 and credential_revision = $2
               and (quota_access_observed_at is null or quota_access_observed_at <= $3)",
        )
        .bind(account_id)
        .bind(to_i64(expected_revision.get())?)
        .bind(observed_at)
        .bind(state.access().as_str())
        .bind(state.evidence().map(QuotaEvidence::as_str))
        .bind(state.reset_at().map(DateTime::<Utc>::from))
        .bind(state.limit_window_minutes().map(i32::from))
        .bind(state.exhaustion_deadline().map(DateTime::<Utc>::from))
        .execute(&mut *transaction)
        .await
        .map_err(|error| postgres_unavailable("apply provider quota access").with_source(error))?;
        let updated = result.rows_affected() == 1;
        if updated && exhausted {
            sqlx::query(
                "update codex_quota_overdraft_states
                 set status='pending',generation=generation+1,attempts=0,reason_code=null,tested_at=null,retry_at=null,
                     owner_token=null,lease_until=now(),updated_at=now()
                 where account_id=$1 and credential_revision=$2 and status in ('passed','recovered')",
            )
            .bind(account_id)
            .bind(to_i64(expected_revision.get())?)
            .execute(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("invalidate quota overdraft pass").with_source(error)
            })?;
        }
        if updated && !exhausted {
            super::quota_overdraft::recover_allowed(&mut transaction, account_id).await?;
        }
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider quota access update").with_source(error)
        })?;
        Ok(updated)
    }

    async fn touch_provider_quota_observation(
        &self,
        account_id: &str,
        expected_revision: Revision,
        observed_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        require_nonempty(ENTITY, "account_id", account_id)?;
        let result = sqlx::query(
            "update provider_accounts
             set quota_observed_at = $3, updated_at = greatest(now(), updated_at, $3)
             where id = $1 and credential_revision = $2
               and provider_quota_json is not null
               and (quota_observed_at is null or quota_observed_at <= $3)",
        )
        .bind(account_id)
        .bind(to_i64(expected_revision.get())?)
        .bind(observed_at)
        .execute(&self.pool)
        .await
        .map_err(|error| {
            postgres_unavailable("touch provider quota observation").with_source(error)
        })?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete_provider_account(&self, id: &str) -> StoreResult<bool> {
        require_nonempty(ENTITY, "id", id)?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account deletion").with_source(error)
        })?;
        lock_account_egress_in_transaction(&mut transaction).await?;
        self.archive_deleted_devices(&mut transaction, &[id.to_owned()])
            .await?;
        let result = sqlx::query("delete from provider_accounts where id = $1 and not enabled")
            .bind(id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("delete disabled provider account").with_source(error)
            })?;
        if result.rows_affected() == 1 {
            super::super::synchronize_account_egress_in_transaction(
                &mut transaction,
                &[id.to_owned()],
            )
            .await?;
        }
        transaction.commit().await.map_err(|error| {
            postgres_unavailable("commit provider account deletion").with_source(error)
        })?;
        Ok(result.rows_affected() == 1)
    }
}

#[async_trait]
impl ProviderAccountAdminRepository for PgProviderAccountRepository {
    async fn export_provider_accounts(
        &self,
        scope: ProviderAccountAdminScope,
        account_ids: Vec<String>,
    ) -> StoreResult<Vec<ProviderAccountRecord>> {
        scope.validate()?;
        validate_admin_account_ids(&account_ids)?;
        let records = self
            .load_export_records(&scope.provider_kind, &account_ids, None)
            .await?;
        if records.len() != account_ids.len() {
            return Err(invalid(
                "one or more exported accounts are missing or outside the Provider scope",
            ));
        }
        Ok(records)
    }

    async fn import_provider_accounts(
        &self,
        command: ImportProviderAccounts,
    ) -> StoreResult<ProviderAccountAdminImport> {
        self.import_provider_accounts_with_mode(command, false)
            .await
    }

    async fn import_provider_accounts_with_mode(
        &self,
        command: ImportProviderAccounts,
        require_new: bool,
    ) -> StoreResult<ProviderAccountAdminImport> {
        command.validate()?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account admin import").with_source(error)
        })?;
        let result = self
            .import_in_transaction(&mut transaction, command, require_new)
            .await;
        let result =
            finish_admin_transaction(transaction, result, "provider account admin import").await?;
        for id in &result.account_ids {
            if let Ok(Some(account)) = self.load_provider_account(id).await {
                self.advance_protection(id, account.summary.credential_revision.get())
                    .await;
            }
        }
        Ok(result)
    }

    async fn import_new_workspace(
        &self,
        command: ImportProviderAccounts,
    ) -> StoreResult<ProviderAccountAdminImport> {
        command.validate()?;
        if command.accounts.iter().any(|a| {
            a.provider_kind != "openai"
                || a.authentication_kind != "oauth"
                || a.upstream_user_id.as_deref().is_none_or(str::is_empty)
                || a.upstream_account_id.as_deref().is_none_or(str::is_empty)
        }) {
            return Err(postgres_unavailable(
                "workspace import requires verified OAuth identity",
            ));
        }
        let mut transaction =
            self.pool.begin().await.map_err(|error| {
                postgres_unavailable("begin workspace import").with_source(error)
            })?;
        let result = self
            .import_in_transaction_with_workspace(&mut transaction, command, true, true)
            .await;
        let result = finish_admin_transaction(transaction, result, "workspace import").await?;
        for id in &result.account_ids {
            if let Ok(Some(account)) = self.load_provider_account(id).await {
                self.advance_protection(id, account.summary.credential_revision.get())
                    .await;
            }
        }
        Ok(result)
    }

    async fn rotate_provider_account(
        &self,
        command: RotateProviderAccount,
    ) -> StoreResult<ProviderAccountAdminRotation> {
        self.rotate_with_workspace_policy(command, false, false)
            .await
    }

    async fn switch_relogin_workspace(
        &self,
        command: RotateProviderAccount,
    ) -> StoreResult<ProviderAccountAdminRotation> {
        self.rotate_with_workspace_policy(command, true, false)
            .await
    }

    async fn rotate_with_workspace_policy(
        &self,
        command: RotateProviderAccount,
        switch_workspace: bool,
        reauthorization: bool,
    ) -> StoreResult<ProviderAccountAdminRotation> {
        let protection_account = command.profile.id.clone();
        validate_admin_rotation(&command)?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account admin rotation").with_source(error)
        })?;
        let result = self
            .rotate_in_transaction(&mut transaction, command, switch_workspace, reauthorization)
            .await;
        let result =
            finish_admin_transaction(transaction, result, "provider account admin rotation")
                .await?;
        self.advance_protection(&protection_account, result.credential_revision.get())
            .await;
        Ok(result)
    }

    async fn batch_update_provider_accounts_admin(
        &self,
        command: BatchUpdateProviderAccountsAdmin,
    ) -> StoreResult<Revision> {
        validate_batch_update_account_ids(&command.account_ids)?;
        let mut changed_transport = None;
        if let Some(group_ids) = &command.group_ids {
            validate_batch_update_group_ids(group_ids)?;
        }
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account admin state change").with_source(error)
        })?;
        let result = async {
            let revision = bump_config_revision_in_transaction(&mut transaction).await?;
            lock_account_egress_in_transaction(&mut transaction).await?;
            let route_ids = principal_route_ids(
                &mut transaction,
                &command.account_ids,
                command.outbound_proxy.is_some() || command.egress_mode.is_some() || command.request_proxy_source.is_some(),
                command.credential_proxy_id.is_some(),
            ).await?;
            let before = super::super::changed_fields::EditableRows::accounts(
                &mut transaction, &route_ids,
            ).await?;
            if command.egress_mode.flatten().is_some_and(|mode| mode.is_active() && !mode.is_random()) {
                super::super::egress::reconcile_fixed_batch(&mut transaction, &command.account_ids).await?;
            }
            // Optional policy patches and explicit scheduling actions retain their
            // intent fences, even when writing the same value. Ordinary full-form
            // saves may carry unchanged enabled/weight/groups alongside a new name.
            let preserve_recovery = !command.explicit_scheduling_intent
                && command.credential_proxy_id.is_none()
                && command.egress_mode.is_none()
                && command.outbound_proxy.is_none()
                && command.model_access.is_none()
                && command.turn_state_injection_enabled.is_none()
                && command.request_proxy_source.is_none();
            let recovery_owners = if preserve_recovery {
                super::super::quality_ops::capture_edit_owners(
                    &mut transaction,
                    &command.account_ids,
                )
                .await
                .map_err(|_| postgres_unavailable("read template recovery ownership"))?
            } else {
                Vec::new()
            };
            if let Some(change) = command.connection {
                let [id] = command.account_ids.as_slice() else {return Err(invalid("传输方式只允许单账号更新"));};
                let transport = match change.transport {
                    gateway_admin::model::accounts::AccountTransport::Http=>"http",
                    gateway_admin::model::accounts::AccountTransport::PreferWebsocket=>"prefer_websocket",
                };
                let owner=state_retention::StateOwnerSnapshot::capture(&mut transaction,id).await?;
                // 只改 transport；不得用表单里的旧凭据替换刷新后的注册信息。
                let changed=sqlx::query_as::<_, (i64, bool)>(
                    "update provider_accounts set provider_credentials_json =
                       case when $3::text='prefer_websocket' then provider_credentials_json - 'transport'
                       else jsonb_set(provider_credentials_json,'{transport}',to_jsonb($3::text)) end,
                     credential_revision=credential_revision+1, turn_state_binding_revision=credential_revision+1,
                     quota_warmup_revision=quota_warmup_revision+1, updated_at=greatest(now(),updated_at)
                     where id=$1 and credential_revision=$2 and provider_kind='openai' and authentication_kind in ('oauth','siwc')
                       and coalesce(provider_credentials_json->>'transport','prefer_websocket') <> $3
                     returning credential_revision, authentication_kind='siwc'")
                    .bind(id).bind(to_i64(change.credential_revision)?).bind(transport)
                    .fetch_optional(&mut *transaction).await.map_err(|error|postgres_unavailable("set account transport").with_source(error))?;
                if let Some((next, siwc)) = changed {
                    self.retain_turn_state(&mut transaction,owner).await?;
                    changed_transport=Some((id.clone(),change.credential_revision,to_u64(next)?,siwc));
                } else if !sqlx::query_scalar::<_,bool>("select exists(select 1 from provider_accounts where id=$1 and credential_revision=$2 and provider_kind='openai' and authentication_kind in ('oauth','siwc') and coalesce(provider_credentials_json->>'transport','prefer_websocket')=$3)")
                    .bind(id).bind(to_i64(change.credential_revision)?).bind(transport)
                    .fetch_one(&mut *transaction).await.map_err(|error|postgres_unavailable("check account transport").with_source(error))? {
                    return Err(StoreError::Conflict {entity:ENTITY,id:id.clone(),kind:ConflictKind::StaleRevision});
                }
            }
            if command.quota_settings.is_some() {
                for id in &command.account_ids {
                    let pause = command.pauses.get(id).ok_or_else(|| invalid("缺少额度桶设置结论"))?;
                    let updated = sqlx::query("update provider_accounts set quota_settings = $2, quota_paused = $3
                        where id = $1 and credential_revision = $4 and quota_settings = $6
                          and ($7 or quota_observed_at is not distinct from $5)")
                        .bind(id).bind(sqlx::types::Json(&pause.settings)).bind(pause.paused)
                        .bind(to_i64(pause.revision.get())?).bind(pause.observed_at)
                        .bind(sqlx::types::Json(&pause.previous_settings)).bind(pause.settings.is_empty())
                        .execute(&mut *transaction).await.map_err(|source| postgres_unavailable("set account quota settings").with_source(source))?;
                    if updated.rows_affected() == 0 {
                        return Err(StoreError::Conflict { entity: ENTITY, id: id.clone(), kind: ConflictKind::StaleRevision });
                    }
                }
            }
            update_provider_accounts_scheduling_in_transaction(
                &mut transaction,
                &command.account_ids,
                &route_ids,
                AccountSchedulingPatch {
                    credential_proxy_id: command.credential_proxy_id.as_ref(),
                    egress_mode: command.egress_mode,
                    enabled: command.enabled,
                    explicit_scheduling_intent: command.explicit_scheduling_intent,
                    concurrency_limit: command.concurrency_limit,
                    weight: command.weight,
                    turn_state_injection_enabled: command.turn_state_injection_enabled,
                    request_proxy_source: command.request_proxy_source,
                    model_access: command.model_access.as_ref(),
                    outbound_proxy: command.outbound_proxy.as_ref(),
                },
            )
            .await?;
            if let Some(enabled) = command.auto_use_quota_credits {
                sqlx::query("update provider_accounts set auto_use_quota_credits = $2 where id = any($1) and auto_use_quota_credits <> $2")
                    .bind(&command.account_ids).bind(enabled).execute(&mut *transaction).await
                    .map_err(|_| postgres_unavailable("set account quota credits policy"))?;
            }
            let icon_changed = set_platform_icon(
                &mut transaction, &command.account_ids, command.platform_icon.as_deref(),
            ).await?;
            if let Some(name) = &command.custom_name {
                update_custom_name_in_transaction(
                    &mut transaction,
                    &command.account_ids,
                    name.as_deref(),
                )
                .await?;
            }
            if let Some(group_ids) = &command.group_ids {
                replace_account_group_assignments_in_transaction(
                    &mut transaction,
                    &command.account_ids,
                    group_ids,
                )
                .await?;
            }
            if let Some(cost) = &command.purchase_cost {
                super::purchase_costs::update(&mut transaction, &command.account_ids, cost).await?;
            }
            let saved = super::super::changed_fields::EditableRows::accounts(
                &mut transaction, &route_ids,
            ).await?;
            let mut audit = command.audit;
            audit.changed_fields = before.changes(&saved);
            if icon_changed {
                audit.changed_fields.push("platform_icon".to_owned());
                audit.changed_fields.sort_unstable();
            }
            append_admin_audit_event_in_transaction(&mut transaction, audit, revision)
                .await?;
            super::super::quality_ops::preserve_edit_owners(&mut transaction, recovery_owners)
                .await
                .map_err(|_| postgres_unavailable("preserve template recovery ownership"))?;
            Ok(revision)
        }
        .await;
        let revision =
            finish_admin_transaction(transaction, result, "provider account admin state change")
                .await?;
        if let Some((id, previous, next, siwc)) = changed_transport {
            if siwc {
                self.carry_transport_model_quotas(&id, previous, next).await;
            }
            self.advance_protection(&id, next).await;
        }
        Ok(revision)
    }

    async fn recover_provider_account_admin(
        &self,
        command: RecoverProviderAccount,
    ) -> StoreResult<Revision> {
        validate_admin_account_ids(std::slice::from_ref(&command.account_id))?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account admin recovery").with_source(error)
        })?;
        let result = async {
            let revision = bump_config_revision_in_transaction(&mut transaction).await?;
            lock_account_egress_in_transaction(&mut transaction).await?;
            let recovered = sqlx::query_scalar::<_, String>(
                "update provider_accounts
                 set enabled = true,
                     excel_auto_disabled_at = null,
                     credential_state = 'ready',
                     credential_observed_at = now(),
                     access_token_expires_at = case
                         when access_token_expires_at <= now() then null
                         else access_token_expires_at
                     end,
                     provider_quota_json = null, quota_paused = false, quota_warmup_state = '{}'::jsonb, quota_warmup_revision = provider_accounts.quota_warmup_revision + 1,
                     quota_observed_at = null,
                     quota_access_state = 'allowed',
                     quota_evidence = null,
                     quota_access_observed_at = now(),
                     quota_reset_at = null,
           quota_exhaustion_deadline = null,
           quota_limit_window_minutes = null,
                     last_error_reason = null,
                     last_error_message = null,
                     updated_at = greatest(now(), updated_at)
                 where id = $1
                 returning id",
            )
            .bind(&command.account_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("recover provider account state").with_source(error)
            })?
            .ok_or_else(|| StoreError::NotFound {
                entity: ENTITY,
                id: command.account_id.clone(),
            })?;
            append_admin_audit_event_in_transaction(&mut transaction, command.audit, revision)
                .await?;
            Ok((revision, recovered))
        }
        .await;
        finish_admin_transaction(transaction, result, "provider account admin recovery")
            .await
            .map(|(revision, _)| revision)
    }

    async fn delete_provider_accounts_admin(
        &self,
        command: DeleteProviderAccounts,
    ) -> StoreResult<Revision> {
        command.scope.validate()?;
        validate_admin_account_ids(&command.account_ids)?;
        let mut transaction = self.pool.begin().await.map_err(|error| {
            postgres_unavailable("begin provider account admin deletion").with_source(error)
        })?;
        let result = async {
            let revision = bump_config_revision_in_transaction(&mut transaction).await?;
            lock_account_egress_in_transaction(&mut transaction).await?;
            self.archive_deleted_devices(&mut transaction, &command.account_ids)
                .await?;
            if command.delete_relogin {
                // Resolve emails from the authorized accounts in the same deletion transaction.
                // Keep shared material when an unselected OAuth workspace still uses it.
                sqlx::query(
                    "delete from account_relogin_entries e using provider_accounts a
                    where a.id=any($1::text[]) and a.provider_kind=$2
                    and a.provider_kind='openai' and a.authentication_kind='oauth'
                    and lower(e.email)=lower(a.email)
                    and not exists (
                        select 1 from provider_accounts other
                        where other.provider_kind='openai' and other.authentication_kind='oauth'
                        and lower(other.email)=lower(e.email) and not (other.id=any($1::text[]))
                    )",
                )
                .bind(&command.account_ids)
                .bind(&command.scope.provider_kind)
                .execute(&mut *transaction)
                .await
                .map_err(|error| {
                    postgres_unavailable("delete associated relogin material").with_source(error)
                })?;
            }
            delete_provider_accounts_in_transaction(
                &mut transaction,
                &command.scope,
                &command.account_ids,
            )
            .await?;
            append_admin_audit_event_in_transaction(&mut transaction, command.audit, revision)
                .await?;
            Ok(revision)
        }
        .await;
        finish_admin_transaction(transaction, result, "provider account admin deletion").await
    }
}

async fn replace_account_group_assignments_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    account_ids: &[String],
    group_ids: &[AccountGroupId],
) -> StoreResult<()> {
    let group_ids = group_ids
        .iter()
        .map(|group_id| group_id.as_str().to_owned())
        .collect::<Vec<_>>();
    if !group_ids.is_empty() {
        let known_group_count = sqlx::query_scalar::<_, i64>(
            "select count(*)::bigint from account_groups where id = any($1::text[])",
        )
        .bind(&group_ids)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("validate account group assignment").with_source(error)
        })?;
        if usize::try_from(known_group_count).ok() != Some(group_ids.len()) {
            return Err(StoreError::NotFound {
                entity: "account group",
                id: "one or more group IDs".to_owned(),
            });
        }
    }
    sqlx::query("delete from account_group_accounts where provider_account_id = any($1::text[]) and not (account_group_id = any($2::text[]))")
        .bind(account_ids)
        .bind(&group_ids)
        .execute(&mut **transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("clear account group assignments").with_source(error)
        })?;
    if group_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "insert into account_group_accounts
         (account_group_id, provider_account_id, created_at)
         select group_id, account_id, now()
         from unnest($1::text[]) group_id
         cross join unnest($2::text[]) account_id
         on conflict (account_group_id, provider_account_id) do nothing",
    )
    .bind(group_ids)
    .bind(account_ids)
    .execute(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("assign accounts to groups").with_source(error))?;
    Ok(())
}

pub(crate) async fn upsert_provider_account_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    account: &NewProviderAccount,
    require_new: bool,
    preserve_outbound_proxy: bool,
) -> StoreResult<(String, Revision)> {
    account.validate()?;
    let credential_state = if account.upstream_user_id.is_some() {
        account.credential_state
    } else {
        CredentialState::Unknown
    };
    let proxy_id = match account.outbound_proxy.as_ref() {
        Some(proxy) => Some(
            super::super::proxies::ensure_proxy_for_url(transaction, proxy, None)
                .await?
                .0,
        ),
        None => None,
    };
    let (imported_id, imported_revision) = sqlx::query_as::<_, (String, i64)>(
        "insert into provider_accounts (
           outbound_proxy_url, outbound_proxy_id, id, provider_kind, name, email, upstream_user_id,
           upstream_account_id, plan_type, authentication_kind, provider_credentials_json, credential_revision,
           has_refresh_token, access_token_expires_at, next_refresh_at, enabled,
           concurrency_limit, weight, model_access_json, credential_state, provider_quota_json,
           credential_observed_at, quota_access_observed_at, quota_observed_at, created_at, updated_at
         ) values (
           $18, $19, $1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, $11, $12, $13,
           $14, $15, coalesce($21, '{\"mode\":\"all\",\"models\":[]}'::jsonb), $16, null, $17, null, null, now(), greatest(now(), $17)
         )
         on conflict (
           provider_kind,
           upstream_user_id,
           (coalesce(upstream_account_id, ''))
         ) do update set
           name = excluded.name,
           email = excluded.email,
           plan_type = case when $23 and provider_accounts.authentication_kind = excluded.authentication_kind
                           then coalesce(excluded.plan_type, provider_accounts.plan_type) else excluded.plan_type end,
           authentication_kind = excluded.authentication_kind,
           provider_credentials_json = excluded.provider_credentials_json,
           outbound_proxy_url = case when $22 then provider_accounts.outbound_proxy_url else coalesce(excluded.outbound_proxy_url, provider_accounts.outbound_proxy_url) end,
           outbound_proxy_id = case when $22 then provider_accounts.outbound_proxy_id else coalesce(excluded.outbound_proxy_id, provider_accounts.outbound_proxy_id) end,
           credential_revision = provider_accounts.credential_revision + 1,
           turn_state_binding_revision = provider_accounts.credential_revision + 1,
           has_refresh_token = excluded.has_refresh_token,
           access_token_expires_at = excluded.access_token_expires_at,
           next_refresh_at = excluded.next_refresh_at,
           enabled = excluded.enabled,
           model_access_json = coalesce($21, provider_accounts.model_access_json),
           credential_state = excluded.credential_state,
           quota_warmup_revision = provider_accounts.quota_warmup_revision + 1,
           quota_warmup_state = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_warmup_state else '{}'::jsonb end,
           provider_quota_json = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.provider_quota_json else null end,
           quota_observed_at = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_observed_at else null end,
           quota_access_state = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_access_state else 'unknown' end,
           quota_evidence = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_evidence else null end,
           quota_access_observed_at = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_access_observed_at else null end,
           quota_reset_at = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_reset_at else null end,
           quota_exhaustion_deadline = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_exhaustion_deadline else null end,
           quota_limit_window_minutes = case when ($23 and provider_accounts.authentication_kind = excluded.authentication_kind and ($22 or excluded.outbound_proxy_url is null or provider_accounts.outbound_proxy_url is not distinct from excluded.outbound_proxy_url)) then provider_accounts.quota_limit_window_minutes else null end,
           credential_observed_at = excluded.credential_observed_at,
           last_error_reason = null,
           last_error_message = null,
           updated_at = greatest(now(), provider_accounts.updated_at, excluded.credential_observed_at)
         where not $20
         returning id, credential_revision",
    )
    .bind(&account.id)
    .bind(&account.provider_kind)
    .bind(&account.name)
    .bind(&account.email)
    .bind(&account.upstream_user_id)
    .bind(&account.upstream_account_id)
    .bind(&account.plan_type)
    .bind(&account.authentication_kind)
    .bind(account.provider_credentials_json.as_value())
    .bind(account.has_refresh_token)
    .bind(account.access_token_expires_at)
    .bind(account.next_refresh_at)
    .bind(account.enabled)
    .bind(account.concurrency_limit.map(|limit| i64::from(limit.get())))
    .bind(i16::try_from(account.weight.get()).map_err(|_| invalid("invalid weight"))?)
    .bind(credential_state.as_str())
    .bind(account.credential_observed_at)
    .bind(account.outbound_proxy.as_ref().map(|proxy| proxy.expose_url()))
    .bind(proxy_id)
    .bind(require_new)
    .bind(account.model_access.as_ref().map(sqlx::types::Json))
    .bind(preserve_outbound_proxy)
    .bind(account.preserve_catalog_etag.is_some())
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            StoreError::Conflict {
                entity: ENTITY,
                id: account.id.clone(),
                kind: ConflictKind::InvalidTransition,
            }
        } else {
            postgres_unavailable("upsert provider account in admin transaction")
        }
    })?
    .ok_or_else(|| StoreError::Conflict {
        entity: ENTITY,
        id: account.id.clone(),
        kind: ConflictKind::InvalidTransition,
    })?;
    if imported_revision > 1 {
        let carried = match &account.preserve_catalog_etag {
            Some(etag) => PgProviderAccountRepository::carry_model_catalog(
                transaction,
                &imported_id,
                imported_revision - 1,
                imported_revision,
                etag,
            )
            .await
            .map_err(|error| {
                postgres_unavailable("carry imported account catalog").with_source(error)
            })?,
            None => false,
        };
        // 目录无法续接时，一并清除依赖旧模型和套餐的额度观测
        if !carried {
            sqlx::query("update provider_accounts set
                plan_type = $2,
                provider_quota_json = null, quota_paused = false, quota_warmup_state = '{}'::jsonb,
                quota_access_state = 'unknown', quota_evidence = null, quota_access_observed_at = null,
                quota_reset_at = null, quota_exhaustion_deadline = null, quota_limit_window_minutes = null,
                quota_observed_at = null where id = $1")
                .bind(&imported_id)
                .bind(&account.plan_type)
                .execute(&mut **transaction)
                .await
                .map_err(|error| postgres_unavailable("reset imported account quota").with_source(error))?;
        }
    }
    Ok((imported_id, Revision::new(to_u64(imported_revision)?)?))
}

pub(crate) async fn rotate_provider_account_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProviderAccountAdminScope,
    profile: &UpdateProviderAccount,
    replacement_identity: Option<&ProviderAccountIdentity>,
    update: &ProviderCredentialUpdate,
    reauthorization: bool,
) -> StoreResult<Revision> {
    let previous = to_i64(update.expected_revision.get())?;
    let replace_identity = replacement_identity.is_some();
    let preserve_quota = !replace_identity && (reauthorization || update.preserve_profile);
    let upstream_user_id = replacement_identity.map(ProviderAccountIdentity::upstream_user_id);
    let upstream_account_id =
        replacement_identity.and_then(ProviderAccountIdentity::upstream_account_id);
    let next = sqlx::query_scalar::<_, i64>(
        "update provider_accounts
         set name = case when $14 or $15 then name else $4 end,
             email = case when $14 then email else $5 end,
             plan_type = case when $14 then plan_type else $6 end,
             quota_warmup_state = case when $17 then quota_warmup_state else '{}'::jsonb end, quota_warmup_revision = provider_accounts.quota_warmup_revision + 1, provider_quota_json = case when $17 then provider_quota_json else null end,
             quota_paused = case when $17 then quota_paused else false end,
             quota_observed_at = case when $17 then quota_observed_at else null end,
             quota_access_state = case when $11 then 'unknown' else quota_access_state end,
             quota_evidence = case when $11 then null else quota_evidence end,
             quota_access_observed_at = case when $11 then null else quota_access_observed_at end,
             quota_reset_at = case when $11 then null else quota_reset_at end,
             quota_exhaustion_deadline = case when $11 then null else quota_exhaustion_deadline end,
             quota_limit_window_minutes = case when $11 then null else quota_limit_window_minutes end,
             provider_credentials_json = $7,
             credential_revision = credential_revision + 1,
             turn_state_binding_revision = credential_revision + 1,
             has_refresh_token = $8,
             access_token_expires_at = case when $16 then access_token_expires_at else $9 end,
             next_refresh_at = $10,
             upstream_user_id = case when $11::boolean then $12::text else upstream_user_id end,
             upstream_account_id = case when $11::boolean then $13::text else upstream_account_id end,
             credential_state = case
                 when $18 then credential_state
                 when coalesce($12::text, upstream_user_id) is not null then 'ready'
                 else 'unknown'
             end,
             credential_observed_at = case when $18 then credential_observed_at else now() end,
             last_error_reason = case when $18 then last_error_reason else null end,
             last_error_message = case when $18 then last_error_message else null end,
             updated_at = greatest(now(), updated_at)
         where id = $1 and provider_kind = $2
           and credential_revision = $3
         returning credential_revision",
    )
    .bind(&update.account_id)
    .bind(&scope.provider_kind)
    .bind(previous)
    .bind(&profile.name)
    .bind(&profile.email)
    .bind(&profile.plan_type)
    .bind(update.provider_credentials_json.as_value())
    .bind(update.has_refresh_token)
    .bind(update.access_token_expires_at)
    .bind(update.next_refresh_at)
    .bind(replace_identity)
    .bind(upstream_user_id)
    .bind(upstream_account_id)
    .bind(update.preserve_profile)
    .bind(reauthorization)
    .bind(update.preserve_access_token_expiry)
    .bind(preserve_quota)
    .bind(update.preserve_credential_state)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            StoreError::Conflict {
                entity: ENTITY,
                id: update.account_id.clone(),
                kind: ConflictKind::InvalidTransition,
            }
        } else {
            postgres_unavailable("rotate provider account in admin transaction")
        }
    })?
    .ok_or_else(|| StoreError::Conflict {
        entity: ENTITY,
        id: update.account_id.clone(),
        kind: ConflictKind::StaleRevision,
    })?;
    if let Some(etag) = update.preserve_catalog_etag.as_deref()
        && !replace_identity
    {
        PgProviderAccountRepository::carry_model_catalog(
            transaction,
            &update.account_id,
            previous,
            next,
            etag,
        )
        .await
        .map_err(|error| postgres_unavailable("carry account model catalog").with_source(error))?;
    }
    Revision::new(to_u64(next)?)
}

/// Reuse the normal account and egress mutations inside a caller-owned transaction.
/// The caller must fence identity/availability and publish its own audit atomically.
pub(crate) async fn apply_account_template_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    account_id: &str,
    config: &gateway_admin::model::relogin_templates::ReloginTemplateConfig,
) -> StoreResult<()> {
    let settings = config
        .settings()
        .map_err(|_| invalid("invalid account template"))?;
    let proxy = match &config.outbound_proxy_id {
        Some(id) => gateway_admin::model::proxies::AccountProxySelection::Saved(id.clone()),
        None => gateway_admin::model::proxies::AccountProxySelection::Direct,
    };
    let ids = [account_id.to_owned()];
    let route_ids = principal_route_ids(
        transaction,
        &ids,
        !config.preserve_outbound_proxy
            || settings.egress_mode.is_some()
            || settings.request_proxy_source.is_some(),
        settings.credential_proxy_id.is_some(),
    )
    .await?;
    update_provider_accounts_scheduling_in_transaction(
        transaction,
        &ids,
        &route_ids,
        AccountSchedulingPatch {
            credential_proxy_id: settings.credential_proxy_id.as_ref(),
            egress_mode: settings.egress_mode,
            enabled: Some(settings.enabled),
            explicit_scheduling_intent: false,
            concurrency_limit: Some(settings.concurrency_limit),
            weight: Some(settings.weight),
            turn_state_injection_enabled: settings.turn_state_injection_enabled,
            request_proxy_source: settings.request_proxy_source,
            model_access: settings.model_access.as_ref(),
            outbound_proxy: (!config.preserve_outbound_proxy).then_some(&proxy),
        },
    )
    .await?;
    set_platform_icon(transaction, &ids, settings.platform_icon.as_deref()).await?;
    replace_account_group_assignments_in_transaction(transaction, &ids, &settings.group_ids).await
}

struct AccountSchedulingPatch<'a> {
    credential_proxy_id: Option<&'a Option<String>>,
    egress_mode: Option<Option<gateway_core::provider_ports::egress::EgressMode>>,
    enabled: Option<bool>,
    explicit_scheduling_intent: bool,
    concurrency_limit: Option<Option<AccountConcurrencyLimit>>,
    weight: Option<AccountWeight>,
    turn_state_injection_enabled: Option<bool>,
    request_proxy_source: Option<gateway_core::provider_ports::session_proxy::RequestProxySource>,
    model_access: Option<&'a gateway_core::account::AccountModelAccess>,
    outbound_proxy: Option<&'a gateway_admin::model::proxies::AccountProxySelection>,
}

async fn update_provider_accounts_scheduling_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    account_ids: &[String],
    route_ids: &[String],
    patch: AccountSchedulingPatch<'_>,
) -> StoreResult<()> {
    let AccountSchedulingPatch {
        credential_proxy_id,
        egress_mode,
        enabled,
        explicit_scheduling_intent,
        concurrency_limit,
        weight,
        turn_state_injection_enabled,
        request_proxy_source,
        model_access,
        outbound_proxy,
    } = patch;
    lock_account_egress_in_transaction(transaction).await?;
    if enabled.is_some() && explicit_scheduling_intent {
        sqlx::query(
            "update provider_accounts set quality_pause_owner=null where id=any($1::text[])",
        )
        .bind(account_ids)
        .execute(&mut **transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("release quality scheduling ownership").with_source(error)
        })?;
    }
    let mut openai_ids = Vec::new();
    if request_proxy_source.is_some() {
        let identities = sqlx::query(
            "select id, provider_kind from provider_accounts
             where id = any($1::text[]) for update",
        )
        .bind(route_ids)
        .fetch_all(&mut **transaction)
        .await
        .map_err(|error| {
            postgres_unavailable("validate account request proxy").with_source(error)
        })?;
        for row in identities {
            let provider: String = get(&row, "provider_kind")?;
            if provider == "openai" {
                openai_ids.push(get::<String>(&row, "id")?);
            }
            if request_proxy_source.is_some_and(|source| !source.supports_provider(&provider)) {
                return Err(invalid("request proxy pools require an OpenAI account"));
            }
        }
    }
    if let Some(Some(id)) = credential_proxy_id {
        super::super::proxies::resolve_proxy_selection(
            transaction,
            &gateway_admin::model::proxies::AccountProxySelection::Saved(id.clone()),
        )
        .await?;
        let unsupported: bool = sqlx::query_scalar("select exists(select 1 from provider_accounts where id = any($1::text[]) and provider_kind <> 'openai')")
            .bind(account_ids).fetch_one(&mut **transaction).await
            .map_err(|error| postgres_unavailable("validate maintenance egress provider").with_source(error))?;
        if unsupported {
            return Err(invalid("credential maintenance egress requires OpenAI"));
        }
    }
    if let Some(id) = credential_proxy_id {
        sqlx::query("update provider_accounts set credential_proxy_id=$2 where id=any($1::text[])")
            .bind(route_ids)
            .bind(id)
            .execute(&mut **transaction)
            .await
            .map_err(|error| postgres_unavailable("set maintenance egress").with_source(error))?;
    }
    let (proxy_id, proxy) = match outbound_proxy {
        Some(selection) => {
            super::super::proxies::resolve_proxy_selection(transaction, selection).await?
        }
        None => (None, None),
    };
    if outbound_proxy.is_some() || request_proxy_source.is_some() {
        sqlx::query(
            "update provider_accounts
             set outbound_proxy_url = case when $2 then $3 else outbound_proxy_url end,
                 outbound_proxy_id = case when $2 then $4 else outbound_proxy_id end,
                 request_proxy_source = coalesce($5, request_proxy_source),
                 updated_at = greatest(now(), updated_at)
             where id = any($1::text[])",
        )
        .bind(route_ids)
        .bind(outbound_proxy.is_some())
        .bind(
            proxy
                .as_ref()
                .map(gateway_core::account::OutboundProxy::expose_url),
        )
        .bind(proxy_id)
        .bind(request_proxy_source.map(|source| source.as_str()))
        .execute(&mut **transaction)
        .await
        .map_err(|e| postgres_unavailable("set account business route").with_source(e))?;
    }
    let updated = sqlx::query_scalar::<_, String>(
        "update provider_accounts
         set enabled = coalesce($2, enabled),
             concurrency_limit = case when $3 then $4 else concurrency_limit end,
             weight = coalesce($5, weight),
             turn_state_injection_enabled = coalesce($6, turn_state_injection_enabled),
             updated_at = greatest(now(), updated_at),
             model_access_json = coalesce($7, model_access_json),
             excel_auto_disabled_at = case when $2 is true then null else excel_auto_disabled_at end
         where id = any($1::text[])
         returning id",
    )
    .bind(account_ids)
    .bind(enabled)
    .bind(concurrency_limit.is_some())
    .bind(concurrency_limit.and_then(|limit| limit.map(|limit| i64::from(limit.get()))))
    .bind(
        weight
            .map(|weight| i16::try_from(weight.get()))
            .transpose()
            .map_err(|_| invalid("invalid weight"))?,
    )
    .bind(turn_state_injection_enabled)
    .bind(model_access.map(sqlx::types::Json))
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| {
        postgres_unavailable("set provider accounts state in admin transaction").with_source(error)
    })?
    .into_iter()
    .collect::<BTreeSet<_>>();
    let expected = account_ids.iter().cloned().collect::<BTreeSet<_>>();
    if updated == expected {
        if let Some(mode) = egress_mode {
            // A unified direct/proxy selection resets only OpenAI overrides in a
            // mixed batch. Other explicit IPv6 patches keep their existing fence.
            let ids = if mode == Some(gateway_core::provider_ports::egress::EgressMode::Unchanged)
                && request_proxy_source == Some(gateway_core::account::RequestProxySource::Account)
                && outbound_proxy.is_some()
            {
                openai_ids.as_slice()
            } else {
                route_ids
            };
            if !ids.is_empty() {
                super::super::egress::set_account_modes_in_transaction(transaction, ids, mode)
                    .await?;
            }
        }
        if outbound_proxy.is_some() || egress_mode.is_some() {
            super::super::synchronize_account_egress_in_transaction(transaction, route_ids).await?;
        }
        Ok(())
    } else {
        Err(StoreError::NotFound {
            entity: ENTITY,
            id: "one or more provider account IDs".to_owned(),
        })
    }
}

async fn set_platform_icon(
    transaction: &mut Transaction<'_, Postgres>,
    ids: &[String],
    icon: Option<&str>,
) -> StoreResult<bool> {
    // Older purchase-ledger snapshots predate the optional icon column.
    let Some(icon) = icon else { return Ok(false) };
    let result = sqlx::query(
        "update provider_accounts set platform_icon=nullif($2, '')
        where id=any($1) and platform_icon is distinct from nullif($2, '')",
    )
    .bind(ids)
    .bind(icon)
    .execute(&mut **transaction)
    .await
    .map_err(|source| postgres_unavailable("set account platform icon").with_source(source))?;
    Ok(result.rows_affected() != 0)
}

async fn update_custom_name_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    account_ids: &[String],
    name: Option<&str>,
) -> StoreResult<()> {
    let name = gateway_admin::model::accounts::normalize_custom_name(name)
        .map_err(|_| invalid("invalid custom account name"))?;
    sqlx::query(
        "update provider_accounts set custom_name=$2, updated_at=greatest(now(), updated_at)
         where id=any($1::text[])",
    )
    .bind(account_ids)
    .bind(name)
    .execute(&mut **transaction)
    .await
    .map_err(|error| postgres_unavailable("update custom account names").with_source(error))?;
    Ok(())
}

pub(crate) async fn delete_provider_accounts_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProviderAccountAdminScope,
    account_ids: &[String],
) -> StoreResult<()> {
    let deleted = sqlx::query_scalar::<_, String>(
        "delete from provider_accounts
         where id = any($1::text[]) and provider_kind = $2
         returning id",
    )
    .bind(account_ids)
    .bind(&scope.provider_kind)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| {
        postgres_unavailable("delete provider account in admin transaction").with_source(error)
    })?;
    let deleted = deleted.into_iter().collect::<BTreeSet<_>>();
    let expected = account_ids.iter().cloned().collect::<BTreeSet<_>>();
    if deleted == expected {
        super::super::synchronize_account_egress_in_transaction(transaction, account_ids).await?;
        Ok(())
    } else {
        Err(invalid(
            "all deleted accounts must exist and match Provider scope",
        ))
    }
}

// Take this before device/account row locks: egress account edits acquire their
// settings fence before locking accounts too. Reversing that order can deadlock
// a core create/delete with a concurrent admin egress edit.
async fn lock_account_egress_in_transaction(
    transaction: &mut Transaction<'_, Postgres>,
) -> StoreResult<()> {
    sqlx::query("select id from provider_egress_settings where id = 1 for update")
        .execute(&mut **transaction)
        .await
        .map_err(|error| postgres_unavailable("lock provider account egress").with_source(error))?;
    Ok(())
}

pub(crate) fn validate_credential_update(update: &ProviderCredentialUpdate) -> StoreResult<()> {
    require_nonempty(ENTITY, "account_id", &update.account_id)?;
    validate_object_size(
        "provider_credentials_json",
        &update.provider_credentials_json,
        CREDENTIALS_MAX_BYTES,
    )?;
    if !update.has_refresh_token && update.next_refresh_at.is_some() {
        return Err(invalid("next_refresh_at requires a refresh token"));
    }
    Ok(())
}

pub(crate) fn validate_admin_account_ids(account_ids: &[String]) -> StoreResult<()> {
    if account_ids.is_empty() || account_ids.len() > MAX_ADMIN_IMPORT_BATCH {
        return Err(invalid(
            "admin account selection must contain between 1 and 200 IDs",
        ));
    }
    let mut unique = BTreeSet::new();
    for account_id in account_ids {
        require_nonempty(ENTITY, "account_id", account_id)?;
        if !unique.insert(account_id.as_str()) {
            return Err(invalid("admin account selection contains duplicate IDs"));
        }
    }
    Ok(())
}

fn validate_batch_update_account_ids(account_ids: &[String]) -> StoreResult<()> {
    const MAX_BATCH_UPDATE_ACCOUNTS: usize = 1000;
    if account_ids.is_empty() || account_ids.len() > MAX_BATCH_UPDATE_ACCOUNTS {
        return Err(invalid(
            "account batch update must contain between 1 and 1000 IDs",
        ));
    }
    let mut unique = BTreeSet::new();
    for account_id in account_ids {
        require_nonempty(ENTITY, "account_id", account_id)?;
        if !unique.insert(account_id.as_str()) {
            return Err(invalid("account batch update contains duplicate IDs"));
        }
    }
    Ok(())
}

pub(super) fn validate_batch_update_group_ids(group_ids: &[AccountGroupId]) -> StoreResult<()> {
    const MAX_BATCH_UPDATE_GROUPS: usize = 1000;
    if group_ids.len() > MAX_BATCH_UPDATE_GROUPS {
        return Err(invalid("account batch update contains too many group IDs"));
    }
    let mut unique = BTreeSet::new();
    if group_ids
        .iter()
        .any(|group_id| !unique.insert(group_id.as_str()))
    {
        return Err(invalid("account batch update contains duplicate group IDs"));
    }
    Ok(())
}

pub(crate) async fn finish_admin_transaction<T>(
    transaction: Transaction<'_, Postgres>,
    result: StoreResult<T>,
    operation: &'static str,
) -> StoreResult<T> {
    match result {
        Ok(value) => {
            transaction
                .commit()
                .await
                .map_err(|error| postgres_unavailable(operation).with_source(error))?;
            Ok(value)
        }
        Err(error) => {
            transaction
                .rollback()
                .await
                .map_err(|error| postgres_unavailable(operation).with_source(error))?;
            Err(error)
        }
    }
}

impl PgProviderAccountRepository {
    pub(super) async fn import_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        command: ImportProviderAccounts,
        require_new: bool,
    ) -> StoreResult<ProviderAccountAdminImport> {
        self.import_in_transaction_with_workspace(transaction, command, require_new, false)
            .await
    }

    async fn import_in_transaction_with_workspace(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        command: ImportProviderAccounts,
        require_new: bool,
        allow_same_principal_workspace: bool,
    ) -> StoreResult<ProviderAccountAdminImport> {
        command.validate()?;
        let template_proxy_mode = command
            .settings
            .as_ref()
            .and_then(|settings| settings.template_proxy_mode);
        let revision = bump_config_revision_in_transaction(transaction).await?;
        lock_account_egress_in_transaction(transaction).await?;
        if let Some(binding) = &command.outbound_proxy {
            let (_, current) = super::super::proxies::resolve_proxy_selection(
                transaction,
                &gateway_admin::model::proxies::AccountProxySelection::Saved(binding.id.clone()),
            )
            .await?;
            if current.as_ref() != Some(&binding.proxy) {
                return Err(StoreError::Conflict {
                    entity: "outbound proxy",
                    id: binding.id.clone(),
                    kind: ConflictKind::StaleRevision,
                });
            }
        }
        let mut account_ids = Vec::with_capacity(command.accounts.len());
        let mut created_ids = BTreeSet::new();
        for account in &command.accounts {
            // Config revision row serializes admin imports and rotations.
            if require_new {
                let exists = sqlx::query_scalar::<_, bool>(
                    "select exists (select 1 from provider_accounts where provider_kind=$1
                     and ((upstream_user_id=$2 and upstream_account_id=$3)
                          or (lower(email)=lower($4) and (not $5 or upstream_user_id is distinct from $2))))",
                )
                .bind(&account.provider_kind)
                .bind(&account.upstream_user_id)
                .bind(&account.upstream_account_id)
                .bind(&account.email)
                .bind(allow_same_principal_workspace)
                .fetch_one(&mut **transaction)
                .await
                .map_err(|error| {
                    postgres_unavailable("check create-only import").with_source(error)
                })?;
                if exists {
                    return Err(StoreError::Conflict {
                        entity: "provider account",
                        id: account.id.clone(),
                        kind: ConflictKind::StaleRevision,
                    });
                }
            }
            let mut account = account.clone();
            if template_proxy_mode == Some(ImportTemplateProxyMode::Replace) {
                account.outbound_proxy = command
                    .outbound_proxy
                    .as_ref()
                    .map(|binding| binding.proxy.clone());
            }
            account.provider_credentials_json =
                self.prepare_account_device(transaction, &account).await?;
            let state_owner =
                state_retention::StateOwnerSnapshot::capture_import(transaction, &account).await?;
            let (id, account_revision) = upsert_provider_account_in_transaction(
                transaction,
                &account,
                require_new,
                template_proxy_mode == Some(ImportTemplateProxyMode::Preserve),
            )
            .await?;
            if account_revision.get() == 1 {
                created_ids.insert(id.clone());
            }
            account_ids.push(id);
            self.retain_turn_state(transaction, state_owner).await?;
        }
        super::super::relogin::settle_pool_enrollment(transaction, &account_ids).await?;
        if let Some(settings) = &command.settings {
            if settings.clear_outbound_proxy && command.outbound_proxy.is_some() {
                return Err(invalid(
                    "cannot clear and select an outbound proxy in one import",
                ));
            }
            let unique_ids = account_ids
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(cost) = &settings.purchase_cost {
                super::purchase_costs::update(transaction, &unique_ids, cost).await?;
            }
            let proxy_selection = if template_proxy_mode == Some(ImportTemplateProxyMode::Replace) {
                Some(match &command.outbound_proxy {
                    Some(binding) => gateway_admin::model::proxies::AccountProxySelection::Saved(
                        binding.id.clone(),
                    ),
                    None => gateway_admin::model::proxies::AccountProxySelection::Direct,
                })
            } else {
                settings
                    .clear_outbound_proxy
                    .then_some(gateway_admin::model::proxies::AccountProxySelection::Direct)
            };
            update_provider_accounts_scheduling_in_transaction(
                transaction,
                &unique_ids,
                &unique_ids,
                AccountSchedulingPatch {
                    credential_proxy_id: settings.credential_proxy_id.as_ref(),
                    egress_mode: settings.egress_mode,
                    enabled: Some(settings.enabled),
                    explicit_scheduling_intent: true,
                    concurrency_limit: Some(settings.concurrency_limit),
                    weight: Some(settings.weight),
                    turn_state_injection_enabled: settings.turn_state_injection_enabled,
                    request_proxy_source: settings.request_proxy_source,
                    model_access: settings.model_access.as_ref(),
                    outbound_proxy: proxy_selection.as_ref(),
                },
            )
            .await?;
            set_platform_icon(transaction, &unique_ids, settings.platform_icon.as_deref()).await?;
            if let Some(name) = gateway_admin::model::accounts::normalize_custom_name(
                settings.custom_name.as_deref(),
            )
            .map_err(|_| invalid("invalid custom account name"))?
            {
                update_custom_name_in_transaction(transaction, &unique_ids, Some(name.as_str()))
                    .await?;
            }
            replace_account_group_assignments_in_transaction(
                transaction,
                &unique_ids,
                &settings.group_ids,
            )
            .await?;
        }
        principal_egress::inherit_new_workspaces(
            transaction,
            &account_ids,
            &created_ids,
            command.settings.as_ref(),
        )
        .await?;
        super::super::synchronize_account_egress_in_transaction(transaction, &account_ids).await?;
        append_admin_audit_event_in_transaction(transaction, command.audit, revision).await?;
        Ok(ProviderAccountAdminImport {
            created_ids,
            config_revision: revision,
            account_ids,
        })
    }
}

fn validate_admin_rotation(command: &RotateProviderAccount) -> StoreResult<()> {
    command.scope.validate()?;
    require_nonempty(ENTITY, "account_id", &command.profile.id)?;
    require_nonempty(ENTITY, "name", &command.profile.name)?;
    if let Some(identity) = &command.replacement_identity {
        require_nonempty(ENTITY, "upstream_user_id", identity.upstream_user_id())?;
        if let Some(account_id) = identity.upstream_account_id() {
            require_nonempty(ENTITY, "upstream_account_id", account_id)?;
        }
    }
    if command.profile.id != command.credential.account_id {
        return Err(invalid("rotated profile and credential account IDs differ"));
    }
    validate_credential_update(&command.credential)?;
    if let Some(operation_id) = &command.relogin_operation_id {
        require_nonempty(ENTITY, "relogin_operation_id", operation_id)?;
    }
    Ok(())
}

impl PgProviderAccountRepository {
    pub(super) async fn rotate_in_transaction(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        command: RotateProviderAccount,
        switch_workspace: bool,
        reauthorization: bool,
    ) -> StoreResult<ProviderAccountAdminRotation> {
        validate_admin_rotation(&command)?;
        let config_revision = bump_config_revision_in_transaction(transaction).await?;
        if command.replacement_identity.is_some() {
            lock_account_egress_in_transaction(transaction).await?;
        }
        let mut credential = command.credential.clone();
        if switch_workspace {
            // This path is separate from ordinary rotation and validated under the same CAS lock.
            let old = sqlx::query(
                "select upstream_user_id, upstream_account_id, email, authentication_kind
                 from provider_accounts where id=$1 and provider_kind=$2 and credential_revision=$3",
            ).bind(&credential.account_id).bind(&command.scope.provider_kind)
                .bind(to_i64(credential.expected_revision.get())?)
                .fetch_optional(&mut **transaction).await
                .map_err(|error| postgres_unavailable("lock workspace switch").with_source(error))?
                .ok_or_else(|| StoreError::Conflict { entity: ENTITY, id: credential.account_id.clone(), kind: ConflictKind::StaleRevision })?;
            let user: Option<String> = get(&old, "upstream_user_id")?;
            let workspace: Option<String> = get(&old, "upstream_account_id")?;
            let email: Option<String> = get(&old, "email")?;
            let authentication: String = get(&old, "authentication_kind")?;
            let identity = command
                .replacement_identity
                .as_ref()
                .ok_or_else(|| invalid("workspace switch requires verified identity"))?;
            if command.scope.provider_kind != "openai"
                || authentication != "oauth"
                || command.relogin_operation_id.is_none()
                || user
                    .as_deref()
                    .is_none_or(|old| old.is_empty() || old != identity.upstream_user_id())
                || workspace.as_deref().is_none_or(str::is_empty)
                || identity.upstream_account_id().is_none_or(str::is_empty)
                || !email
                    .as_deref()
                    .zip(command.profile.email.as_deref())
                    .is_some_and(|(old, new)| !old.is_empty() && old.eq_ignore_ascii_case(new))
            {
                return Err(invalid("workspace switch principal mismatch"));
            }
        }
        credential.provider_credentials_json = self
            .prepare_rotated_device_with_policy(
                transaction,
                (&credential.account_id, credential.expected_revision.get()),
                command.replacement_identity.as_ref(),
                command.profile.email.as_deref(),
                &credential.provider_credentials_json,
                if reauthorization {
                    DeviceRotationPolicy::Reauthorization
                } else if switch_workspace {
                    DeviceRotationPolicy::WorkspaceSwitch
                } else {
                    DeviceRotationPolicy::Credential
                },
            )
            .await?;
        let state_owner =
            state_retention::StateOwnerSnapshot::capture(transaction, &credential.account_id)
                .await?;
        if switch_workspace {
            sqlx::query(
                "update provider_accounts set provider_quota_json=null, quota_observed_at=null,
                 quota_access_state='unknown', quota_evidence=null, quota_access_observed_at=null,
                 quota_reset_at=null, quota_limit_window_minutes=null where id=$1",
            )
            .bind(&credential.account_id)
            .execute(&mut **transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("clear previous workspace quota").with_source(error)
            })?;
        }
        let credential_revision = rotate_provider_account_in_transaction(
            transaction,
            &command.scope,
            &command.profile,
            command.replacement_identity.as_ref(),
            &credential,
            reauthorization,
        )
        .await?;
        self.retain_turn_state(transaction, state_owner).await?;
        if let Some(operation_id) = &command.relogin_operation_id {
            // The event and counter share the credential CAS transaction, not the library save.
            sqlx::query(
                "insert into account_relogin_successes
                 (operation_id, account_id, credential_revision) values ($1, $2, $3)",
            )
            .bind(operation_id)
            .bind(&credential.account_id)
            .bind(to_i64(credential_revision.get())?)
            .execute(&mut **transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("record account relogin success").with_source(error)
            })?;
            sqlx::query(
                "update provider_accounts
                 set relogin_count = relogin_count + 1, last_relogin_at = now()
                 where id = $1",
            )
            .bind(&credential.account_id)
            .execute(&mut **transaction)
            .await
            .map_err(|error| {
                postgres_unavailable("increment account relogin count").with_source(error)
            })?;
        }
        if command.replacement_identity.is_some() {
            super::super::synchronize_account_egress_in_transaction(
                transaction,
                std::slice::from_ref(&credential.account_id),
            )
            .await?;
        }
        append_admin_audit_event_in_transaction(transaction, command.audit, config_revision)
            .await?;
        Ok(ProviderAccountAdminRotation {
            config_revision,
            credential_revision,
        })
    }
}
