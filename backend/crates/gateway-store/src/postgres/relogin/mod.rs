//! 账号维护资料库，独立于托管凭据进行版本校验。

use async_trait::async_trait;
use gateway_admin::model::relogin_templates::{ReloginTemplate, ReloginTemplateConfig};
use gateway_admin::model::team_maintenance::{TeamTaskStatus, TeamView};
use gateway_admin::{
    model::relogin::{
        EnrollmentCondition, EnrollmentProbe, MAX_ENTRIES, ReloginAttempt, ReloginEntry,
        ReloginSettings,
    },
    ports::{
        relogin::ReloginStore,
        store::{AdminStoreError, AdminStoreErrorKind, AdminStoreResult},
    },
};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::BTreeMap;

mod desk;

pub struct PgReloginStore {
    pool: PgPool,
}
impl PgReloginStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn unavailable(_: impl std::fmt::Display) -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Unavailable,
        "relogin",
        "storage unavailable",
    )
}
fn conflict() -> AdminStoreError {
    AdminStoreError::new(AdminStoreErrorKind::Conflict, "relogin", "entry changed")
}

// All account creation paths hold the account-egress fence. Settle the saved
// schedule before the pool transaction commits, even if the account is removed
// before the next worker tick. Do not invalidate an in-flight operation's CAS.
pub(super) async fn settle_pool_enrollment(
    connection: &mut PgConnection,
    account_ids: &[String],
) -> crate::StoreResult<()> {
    sqlx::query(
        "with matched as (
           select r.id, r.revision + case when r.material->>'status'='pushing'
               or (r.material->>'enrollment' is null and (r.material->>'status'='running'
               or r.material#>>'{maintenance,view,state}'='running')) then 0 else 1 end as rev,
               r.material->>'enrollment' is not null and r.material->>'status' not in ('pushing','uncertain') as stop_job
           from account_relogin_entries r
           where lower(r.email) in (select lower(email) from provider_accounts where id=any($1))
           and (r.material#>>'{enrollment_plan,state}' in ('scheduled','waiting_quota','quota_triggered') or
                (r.material#>>'{enrollment_plan,state}'='running' and r.material->>'status'<>'pushing'))
           and exists (select 1 from provider_accounts a where a.id = any($1)
              and a.provider_kind='openai' and a.authentication_kind='oauth'
              and lower(a.email)=lower(r.email)
              and coalesce(r.material#>>'{target,workspace_id}',r.material->>'selected_workspace_id',
                   r.material->>'preferred_workspace_id',a.upstream_account_id) is not distinct from a.upstream_account_id
              and (r.material#>>'{target,user_id}' is null or r.material#>>'{target,user_id}'=a.upstream_user_id)
           ) for update of r
         ) update account_relogin_entries r set revision=m.rev,
           material=jsonb_set(jsonb_set(jsonb_set(r.material,'{revision}',to_jsonb(m.rev)),
              '{enrollment_plan,state}','\"completed_early\"'),'{enrollment_plan,when}','null')
              || case when m.stop_job then '{\"enrollment\":null,\"next_attempt_at\":null,\"status\":\"pending\",\"message\":\"入池安排已完成\"}'::jsonb else '{}'::jsonb end
           from matched m where r.id=m.id",
    )
    .bind(account_ids)
    .execute(connection)
    .await
    .map_err(|err| crate::postgres_unavailable("settle enrollment schedule").with_source(err))?;
    Ok(())
}

async fn save_row(
    connection: &mut PgConnection,
    entry: &ReloginEntry,
    expected: Option<u64>,
    explicit_plan: bool,
) -> AdminStoreResult<()> {
    let material = serde_json::to_value(entry).map_err(unavailable)?;
    let revision = i64::try_from(entry.revision).map_err(unavailable)?;
    let result = if let Some(expected) = expected {
        sqlx::query("update account_relogin_entries set revision=$2, material=case
            when not $6 and material#>>'{enrollment_plan,state}'='completed_early'
            then jsonb_set($3,'{enrollment_plan}',material->'enrollment_plan')
            else $3 end where id=$1 and revision=$4 and email=$5")
            .bind(&entry.id).bind(revision).bind(material)
            .bind(i64::try_from(expected).map_err(unavailable)?).bind(&entry.email).bind(explicit_plan)
            .execute(&mut *connection).await
    } else {
        sqlx::query("insert into account_relogin_entries (id,email,revision,material) values ($1,$2,$3,$4) on conflict do nothing")
            .bind(&entry.id).bind(&entry.email).bind(revision).bind(material)
            .execute(&mut *connection).await
    }.map_err(unavailable)?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    for task in &entry.maintenance.team.recovery.tasks {
        sqlx::query("INSERT INTO team_recovery_events(entry_id,task_id,event_key,at,detail)
            SELECT $1,$2,md5(event::text),(event->>'at')::timestamptz,event FROM jsonb_array_elements($3) event
            ON CONFLICT DO NOTHING")
            .bind(&entry.id).bind(&task.id).bind(sqlx::types::Json(&task.events))
            .execute(&mut *connection).await.map_err(unavailable)?;
    }
    for attempt in entry
        .last_attempt
        .iter()
        .chain(entry.maintenance.last_activity.iter())
    {
        sqlx::query(
            "insert into account_relogin_history (entry_id,id,detail) values ($1,$2,$3)
            on conflict (entry_id,id) do update set detail=excluded.detail",
        )
        .bind(&entry.id)
        .bind(&attempt.id)
        .bind(serde_json::to_value(attempt).map_err(unavailable)?)
        .execute(&mut *connection)
        .await
        .map_err(unavailable)?;
    }
    Ok(())
}

#[async_trait]
impl ReloginStore for PgReloginStore {
    async fn enrollment_probes(
        &self,
        monitors: &std::collections::BTreeMap<String, String>,
    ) -> AdminStoreResult<std::collections::BTreeMap<String, EnrollmentProbe>> {
        let (ids, bindings): (Vec<_>, Vec<_>) = monitors.iter().unzip();
        // Read conclusive, committed runs, not the latest summary: a subsequent
        // healthy run between two queue scans must not hide the first failure.
        let rows = sqlx::query_as::<_, (String, bool, Option<chrono::DateTime<chrono::Utc>>)>(
            "select q.account_id, q.enabled,
                (select r.started_at from quality_runs r
                 where r.rule_id=q.id and r.rule_revision=q.revision and r.account_id=q.account_id
                   and r.config->>'_monitorBinding'=m.binding
                   and r.config->>'detectionMode'='state_probe' and r.status='incorrect'
                   and r.finished_at between r.started_at and now()
                   and r.action is distinct from 'evidence_invalidated'
                 order by r.started_at desc limit 1)
             from quality_rules q
             join unnest($1::text[], $2::text[]) as m(account_id,binding) on m.account_id=q.account_id
             where q.config->>'detectionMode'='state_probe'",
        )
        .bind(ids)
        .bind(bindings)
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(rows
            .into_iter()
            .map(|(id, enabled, last_abnormal_start)| {
                (
                    id,
                    EnrollmentProbe {
                        enabled,
                        last_abnormal_start,
                    },
                )
            })
            .collect())
    }

    async fn mailbox(
        &self,
        email: &str,
    ) -> AdminStoreResult<Option<Option<gateway_admin::model::team_mail::Mailbox>>> {
        let row: Option<(Option<sqlx::types::Json<gateway_admin::model::team_mail::Mailbox>>,)> =
            sqlx::query_as("SELECT settings FROM team_mailboxes WHERE mailbox=$1")
                .bind(email.to_ascii_lowercase())
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?;
        Ok(row.map(|(value,)| value.map(|value| value.0)))
    }
    async fn sync_mail_cycle(&self) -> AdminStoreResult<()> {
        desk::mail_jobs::cycle(&self.pool).await
    }
    async fn save_team(&self, entry: &ReloginEntry, expected: u64) -> AdminStoreResult<()> {
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        let team = &entry.maintenance.team;
        if team.mother
            && !team.history.is_empty()
            && team
                .batch
                .as_ref()
                .is_some_and(|b| b.status == TeamTaskStatus::Queued)
        {
            // The archive and new live batch must commit together. Routine worker
            // updates then only serialize the current batch, not past events.
            let mut live = entry.clone();
            live.maintenance.team.history.clear();
            save_row(&mut tx, &live, Some(expected), false).await?;
        } else {
            save_row(&mut tx, entry, Some(expected), false).await?;
        }
        desk::observe_team(&mut tx, entry).await?;
        tx.commit().await.map_err(unavailable)
    }

    async fn team_view(&self, id: &str) -> AdminStoreResult<Option<TeamView>> {
        // One statement keeps the detail and its ten most recent public records
        // on the same side of a concurrent batch replacement.
        let row: Option<sqlx::types::Json<ReloginEntry>> = sqlx::query_scalar(
            "SELECT jsonb_set(e.material, '{maintenance,team,history}',
                coalesce((SELECT jsonb_agg(t.detail ORDER BY t.id DESC) FROM (
                    SELECT id,detail FROM team_task_archive WHERE entry_id=e.id
                    ORDER BY id DESC LIMIT 10
                ) t), e.material#>'{maintenance,team,history}', '[]'::jsonb))
             FROM account_relogin_entries e WHERE e.id=$1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(row.map(|entry| entry.0.maintenance.team.view(true)))
    }

    async fn team_desk(
        &self,
        request: gateway_admin::model::team_desk::DeskRequest,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<serde_json::Value> {
        desk::execute(&self.pool, request, context).await
    }
    async fn save_profile_route(
        &self,
        entry: &ReloginEntry,
        expected: u64,
        account: Option<&gateway_admin::model::accounts::AccountRecord>,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<Option<gateway_admin::model::Revision>> {
        let proxy = &entry
            .maintenance
            .import_egress
            .as_ref()
            .ok_or_else(conflict)?
            .credential_proxy_id;
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        let revision = if account.is_some() {
            Some(
                super::bump_config_revision_in_transaction(&mut tx)
                    .await
                    .map_err(unavailable)?,
            )
        } else {
            None
        };
        sqlx::query("select id from provider_egress_settings where id=1 for update")
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        if let Some(id) = proxy {
            super::proxies::resolve_proxy_selection(
                &mut tx,
                &gateway_admin::model::proxies::AccountProxySelection::Saved(id.clone()),
            )
            .await
            .map_err(|e| crate::admin_store_error("proxy", e))?;
        }
        if let Some(row) = account {
            let current = sqlx::query_scalar::<_, String>(
                "select id from provider_accounts where id=$1 and provider_kind='openai'
                 and authentication_kind='oauth' and lower(email)=lower($2)
                 and upstream_user_id=$3 and upstream_account_id=$4
                 and credential_proxy_id is not distinct from $5 and credential_revision=$6 for update",
            ).bind(&row.id).bind(&entry.email).bind(&row.upstream_user_id)
                .bind(&row.upstream_account_id).bind(&row.credential_proxy_id)
                .bind(i64::try_from(row.credential_revision.get()).map_err(unavailable)?)
                .fetch_optional(&mut *tx).await.map_err(unavailable)?.ok_or_else(conflict)?;
            let ids = super::provider_accounts::principal_route_ids(&mut tx, &[current], false, true)
                .await.map_err(|e| crate::admin_store_error("provider account", e))?;
            sqlx::query("update provider_accounts set credential_proxy_id=$2,
                         updated_at=greatest(now(),updated_at) where id=any($1)")
                .bind(ids).bind(proxy).execute(&mut *tx).await.map_err(unavailable)?;
        } else if sqlx::query_scalar::<_, bool>("select exists(select 1 from provider_accounts
              where provider_kind='openai' and authentication_kind='oauth' and lower(email)=lower($1))")
            .bind(&entry.email).fetch_one(&mut *tx).await.map_err(unavailable)? {
            return Err(conflict());
        }
        save_row(&mut tx, entry, Some(expected), false).await?;
        let audit = crate::mutation_audit(
            context,
            "update_relogin_material",
            "relogin_entry",
            &entry.id,
            vec!["mother".to_owned(), "credential_proxy_id".to_owned()],
        );
        if let Some(revision) = revision {
            super::append_admin_audit_event_in_transaction(&mut tx, audit, revision)
                .await
                .map_err(unavailable)?;
        } else {
            super::admin_security_audit::insert_admin_audit_event(&mut tx, audit)
                .await
                .map_err(unavailable)?;
        }
        tx.commit().await.map_err(unavailable)?;
        revision.map(crate::admin_revision).transpose()
    }

    async fn save_enrollment_plan(
        &self,
        entry: &mut ReloginEntry,
        expected: u64,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        // Serialize the absence check with pool insert/import. A UI snapshot
        // taken before the pool commit must not install a new stale schedule.
        sqlx::query("select id from provider_egress_settings where id=1 for share")
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        let present: bool = sqlx::query_scalar("select exists(select 1 from provider_accounts
            where provider_kind='openai' and authentication_kind='oauth' and lower(email)=lower($1))")
            .bind(&entry.email).fetch_one(&mut *transaction).await.map_err(unavailable)?;
        if present {
            return Err(conflict());
        }
        // The egress lock also excludes identity replacements. An immediate
        // attempt may retain an earlier schedule but does not rebind its monitor.
        if entry.enrollment.is_none()
            && let Some(trigger) = entry
                .enrollment_plan
                .as_mut()
                .filter(|plan| plan.state.waiting())
                .and_then(|plan| plan.quota_trigger.as_mut())
        {
            let matched: bool = sqlx::query_scalar(
                "select exists(select 1 from provider_accounts where id=$1
                 and provider_kind='openai' and authentication_kind='oauth'
                 and upstream_user_id is not distinct from $2
                 and upstream_account_id is not distinct from $3)",
            )
            .bind(&trigger.rule.account_id)
            .bind(&trigger.user_id)
            .bind(&trigger.workspace_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(unavailable)?;
            if !matched {
                return Err(conflict());
            }
            if trigger.armed_at.is_none()
                && trigger
                    .rule
                    .conditions
                    .contains(&EnrollmentCondition::QualityAbnormal)
            {
                trigger.armed_at =
                    Some(super::quality_ops::probe_arming_time(&mut transaction).await?);
            }
        }
        save_row(&mut transaction, entry, Some(expected), true).await?;
        super::admin_security_audit::insert_admin_audit_event(
            &mut transaction,
            crate::mutation_audit(
                context,
                "arrange_relogin_enrollment",
                "relogin_entry",
                &entry.id,
                vec!["enrollment_plan".to_owned()],
            ),
        )
        .await
        .map_err(unavailable)?;
        transaction.commit().await.map_err(unavailable)
    }

    async fn record_maintenance(
        &self,
        id: &str,
        action: Option<gateway_admin::model::relogin_maintenance::MaintenanceAction>,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        super::admin_security_audit::insert_admin_audit_event(
            &mut transaction,
            crate::mutation_audit(
                context,
                if action.is_some() {
                    "maintain_relogin_account"
                } else {
                    "update_relogin_material"
                },
                "relogin_entry",
                id,
                action
                    .map(|action| vec![action.label().to_owned()])
                    .unwrap_or_else(|| vec!["password".to_owned(), "mfa_secret".to_owned()]),
            ),
        )
        .await
        .map_err(unavailable)?;
        transaction.commit().await.map_err(unavailable)
    }

    async fn save_attempt(
        &self,
        id: &str,
        revision: u64,
        attempt: &gateway_admin::model::relogin::ReloginAttempt,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let detail = serde_json::to_value(attempt).map_err(unavailable)?;
        let result = sqlx::query("update account_relogin_entries set material=jsonb_set(material,'{last_attempt}',$3) where id=$1 and revision=$2 and material->'last_attempt'->>'id'=$4")
            .bind(id).bind(i64::try_from(revision).map_err(unavailable)?).bind(&detail).bind(&attempt.id)
            .execute(&mut *transaction).await.map_err(unavailable)?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        sqlx::query("update account_relogin_history set detail=$3 where entry_id=$1 and id=$2")
            .bind(id)
            .bind(&attempt.id)
            .bind(detail)
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        transaction.commit().await.map_err(unavailable)
    }

    async fn history(
        &self,
        id: &str,
        before: Option<&str>,
        limit: usize,
    ) -> AdminStoreResult<Vec<gateway_admin::model::relogin::ReloginAttempt>> {
        let rows = sqlx::query("select detail from account_relogin_history where entry_id=$1 and ($2::text is null or id<$2) order by id desc limit $3")
            .bind(id).bind(before).bind(limit.min(51) as i64).fetch_all(&self.pool).await.map_err(unavailable)?;
        rows.into_iter()
            .map(|row| {
                serde_json::from_value(row.try_get("detail").map_err(unavailable)?)
                    .map_err(unavailable)
            })
            .collect()
    }
    async fn previous_attempts(
        &self,
        cursors: &BTreeMap<String, String>,
    ) -> AdminStoreResult<BTreeMap<String, ReloginAttempt>> {
        let (entries, attempts): (Vec<_>, Vec<_>) = cursors.iter().unzip();
        let rows = sqlx::query_as::<_, (String, sqlx::types::Json<ReloginAttempt>)>(
            "select c.entry_id, p.detail
             from unnest($1::text[], $2::text[]) as c(entry_id, attempt_id)
             cross join lateral (
                 select h.detail from account_relogin_history h
                 where h.entry_id=c.entry_id and h.id<c.attempt_id
                 order by h.id desc limit 1
             ) p",
        )
        .bind(entries)
        .bind(attempts)
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(rows.into_iter().map(|(id, row)| (id, row.0)).collect())
    }

    async fn record_totp_access(
        &self,
        id: &str,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        super::admin_security_audit::insert_admin_audit_event(
            &mut transaction,
            crate::mutation_audit(context, "view_relogin_2fa", "relogin_entry", id, Vec::new()),
        )
        .await
        .map_err(unavailable)?;
        transaction.commit().await.map_err(unavailable)
    }

    async fn record_export(
        &self,
        ids: &[String],
        format: gateway_admin::model::relogin::ReloginExportFormat,
        context: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let action = match format {
            gateway_admin::model::relogin::ReloginExportFormat::Json => "export_relogin_json",
            gateway_admin::model::relogin::ReloginExportFormat::TwoFa => "export_relogin_2fa",
        };
        for id in ids {
            super::admin_security_audit::insert_admin_audit_event(
                &mut transaction,
                crate::mutation_audit(context, action, "relogin_entry", id, Vec::new()),
            )
            .await
            .map_err(unavailable)?;
        }
        transaction.commit().await.map_err(unavailable)
    }
    async fn templates(&self) -> AdminStoreResult<Vec<ReloginTemplate>> {
        let rows = sqlx::query(
            "select id,revision,config from account_relogin_templates order by lower(name),id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(unavailable)?;
        rows.into_iter()
            .map(|row| {
                Ok(ReloginTemplate {
                    id: row.try_get("id").map_err(unavailable)?,
                    revision: row.try_get::<i64, _>("revision").map_err(unavailable)? as u64,
                    config: serde_json::from_value(row.try_get("config").map_err(unavailable)?)
                        .map_err(unavailable)?,
                })
            })
            .collect()
    }
    async fn save_template(
        &self,
        template: &ReloginTemplate,
        expected: Option<u64>,
    ) -> AdminStoreResult<()> {
        template.config.settings().map_err(unavailable)?;
        self.validate_template_references(&template.config).await?;
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        // Serialize the bounded catalog check with insert/update/delete.
        sqlx::query("lock table account_relogin_templates in exclusive mode")
            .execute(&mut *transaction)
            .await
            .map_err(unavailable)?;
        if expected.is_none() {
            let count: i64 = sqlx::query_scalar("select count(*) from account_relogin_templates")
                .fetch_one(&mut *transaction)
                .await
                .map_err(unavailable)?;
            if count >= 100 {
                return Err(AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    "relogin templates",
                    "最多保存 100 个模板",
                ));
            }
        }
        let config = serde_json::to_value(&template.config).map_err(unavailable)?;
        let revision = i64::try_from(template.revision).map_err(unavailable)?;
        let result = if let Some(expected) = expected {
            sqlx::query("update account_relogin_templates set revision=$2,name=$3,config=$4 where id=$1 and revision=$5")
                .bind(&template.id).bind(revision).bind(&template.config.name).bind(config)
                .bind(i64::try_from(expected).map_err(unavailable)?)
                .execute(&mut *transaction).await
        } else {
            sqlx::query("insert into account_relogin_templates (id,revision,name,config) values ($1,$2,$3,$4)")
                .bind(&template.id).bind(revision).bind(&template.config.name).bind(config)
                .execute(&mut *transaction).await
        }.map_err(|error| {
            if error.as_database_error().is_some_and(|error| error.is_unique_violation()) {
                conflict()
            } else { unavailable(error) }
        })?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        transaction.commit().await.map_err(unavailable)
    }
    async fn delete_template(&self, id: &str, expected: u64) -> AdminStoreResult<()> {
        let result =
            sqlx::query("delete from account_relogin_templates where id=$1 and revision=$2")
                .bind(id)
                .bind(i64::try_from(expected).map_err(unavailable)?)
                .execute(&self.pool)
                .await
                .map_err(unavailable)?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }
    async fn validate_template_references(
        &self,
        config: &ReloginTemplateConfig,
    ) -> AdminStoreResult<()> {
        let count: i64 = sqlx::query_scalar("select count(*) from account_groups where id=any($1)")
            .bind(&config.group_ids)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        if count as usize != config.group_ids.len() {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                "relogin templates",
                "模板中的分组已不存在，请编辑模板",
            ));
        }
        if let Some(Some(id)) = &config.credential_proxy_id {
            let valid: bool = sqlx::query_scalar("select exists(select 1 from outbound_proxies where id=$1 and enabled and last_test_success=true)")
                .bind(id).fetch_one(&self.pool).await.map_err(unavailable)?;
            if !valid {
                return Err(AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    "relogin templates",
                    "凭据维护出口不存在、已停用或未通过测试",
                ));
            }
        }
        if let Some(id) = &config.outbound_proxy_id {
            let valid: bool = sqlx::query_scalar("select exists(select 1 from outbound_proxies where id=$1 and enabled and last_test_success=true)")
                .bind(id).fetch_one(&self.pool).await.map_err(unavailable)?;
            if !valid {
                return Err(AdminStoreError::new(
                    AdminStoreErrorKind::Invalid,
                    "relogin templates",
                    "模板中的代理不存在、已停用或未通过测试，请编辑模板",
                ));
            }
        }
        Ok(())
    }
    async fn entries(&self) -> AdminStoreResult<Vec<ReloginEntry>> {
        let rows =
            sqlx::query("select material from account_relogin_entries order by email limit $1")
                .bind((MAX_ENTRIES + 1) as i64)
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?;
        rows.into_iter()
            .map(|row| {
                serde_json::from_value(row.try_get("material").map_err(unavailable)?)
                    .map_err(unavailable)
            })
            .collect()
    }
    async fn entry(&self, id: &str) -> AdminStoreResult<Option<ReloginEntry>> {
        let row: Option<sqlx::types::Json<ReloginEntry>> =
            sqlx::query_scalar("SELECT material FROM account_relogin_entries WHERE id=$1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?;
        Ok(row.map(|value| value.0))
    }
    async fn entry_revision(&self, id: &str) -> AdminStoreResult<Option<u64>> {
        let revision: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM account_relogin_entries WHERE id=$1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?;
        revision.map(u64::try_from).transpose().map_err(unavailable)
    }
    async fn save(&self, entry: &ReloginEntry, expected: Option<u64>) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        save_row(&mut transaction, entry, expected, false).await?;
        transaction.commit().await.map_err(unavailable)
    }
    async fn save_batch(&self, entries: &[(ReloginEntry, Option<u64>)]) -> AdminStoreResult<()> {
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        for (entry, expected) in entries {
            save_row(&mut transaction, entry, *expected, false).await?;
        }
        transaction.commit().await.map_err(unavailable)
    }
    async fn delete(&self, id: &str, expected: u64) -> AdminStoreResult<()> {
        let result = sqlx::query("delete from account_relogin_entries where id=$1 and revision=$2")
            .bind(id)
            .bind(expected as i64)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        if result.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }
    async fn settings(&self) -> AdminStoreResult<ReloginSettings> {
        let row =
            sqlx::query("select concurrency,paused,max_retries,retry_interval_seconds from account_relogin_settings where singleton")
                .fetch_one(&self.pool)
                .await
                .map_err(unavailable)?;
        Ok(ReloginSettings {
            concurrency: row.try_get::<i32, _>("concurrency").map_err(unavailable)? as usize,
            paused: row.try_get("paused").map_err(unavailable)?,
            max_retries: row.try_get::<i32, _>("max_retries").map_err(unavailable)? as u32,
            retry_interval_seconds: row
                .try_get::<i32, _>("retry_interval_seconds")
                .map_err(unavailable)? as u32,
        })
    }
    async fn save_settings(&self, settings: &ReloginSettings) -> AdminStoreResult<()> {
        settings.validate().map_err(unavailable)?;
        sqlx::query("update account_relogin_settings set concurrency=$1,paused=$2,max_retries=$3,retry_interval_seconds=$4 where singleton")
            .bind(settings.concurrency as i32)
            .bind(settings.paused)
            .bind(settings.max_retries as i32)
            .bind(settings.retry_interval_seconds as i32)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(())
    }
}
