//! Restore only the configuration owned by one successful template application.

use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
struct Ownership {
    #[serde(deserialize_with = "read_owned_settings")]
    before: Value,
    #[serde(deserialize_with = "read_owned_settings")]
    after: Value,
    scope: Value,
    identity: (Option<String>, Option<String>),
    model: String,
}

/// Normalize only retired settings in historical ownership snapshots. Every
/// ordinary field remains part of the equality/CAS fence and restoration data.
fn read_owned_settings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Value, D::Error> {
    let mut value = Value::deserialize(deserializer)?;
    if let Some(snapshot) = value.as_object_mut() {
        snapshot.remove("excel_recovery");
        if let Some(account) = snapshot.get_mut("account").and_then(Value::as_object_mut) {
            for key in [
                "responses_upstream",
                "excel_models",
                "excel_models_follow_global",
                "excel_cache_creation_as_input",
                "excel_ignore_encrypted_content",
                "excel_auto_disable_on_403",
                "excel_403_action",
            ] {
                account.remove(key);
            }
        }
    }
    Ok(value)
}

pub(super) async fn snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    account: &str,
    owns_icon: bool,
) -> AdminStoreResult<Value> {
    // Explicit allowlist: never retain provider tokens, quota observations or leases.
    sqlx::query_scalar(
        "select jsonb_build_object('account',jsonb_build_object(
            'enabled',a.enabled,'concurrency_limit',a.concurrency_limit,'weight',a.weight,
            'turn_state_injection_enabled',a.turn_state_injection_enabled,
            'request_proxy_source',a.request_proxy_source,
            'model_access_json',a.model_access_json,
            'outbound_proxy_id',a.outbound_proxy_id,'outbound_proxy_url',a.outbound_proxy_url)
            || case when $2 then jsonb_build_object('platform_icon',a.platform_icon) else '{}'::jsonb end,
         'groups',(select coalesce(jsonb_agg(jsonb_build_object('id',g.account_group_id,
            'created_at',g.created_at) order by g.account_group_id),'[]')
            from account_group_accounts g where g.provider_account_id=a.id),
         'egress',(select o.mode from provider_egress_account_overrides o where o.provider_account_id=a.id))
         from provider_accounts a where a.id=$1",
    )
    .bind(account)
    .bind(owns_icon)
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)
}

// Omitted fields (including pre-icon snapshots) are outside this owner's restore scope.
fn owns_icon(snapshot: &Value) -> bool {
    snapshot["account"].get("platform_icon").is_some()
}

pub(super) async fn record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: &QualityClaim,
    before: Value,
) -> AdminStoreResult<()> {
    let owner = Ownership {
        after: snapshot(tx, &claim.rule.config.account_id, owns_icon(&before)).await?,
        before,
        scope: action_scope(tx, &claim.rule.config.account_id).await?,
        identity: claim.account_identity.clone(),
        model: claim.rule.config.model.clone(),
    };
    sqlx::query("update quality_rules set recovery=jsonb_build_object('template_owner',$2::jsonb) where id=$1")
        .bind(&claim.rule.id).bind(serde_json::to_value(owner).map_err(unavailable)?)
        .execute(&mut **tx).await.map_err(unavailable)?;
    Ok(())
}

pub(super) async fn apply(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: &QualityClaim,
    status: &str,
    recovery: &Value,
) -> AdminStoreResult<Option<&'static str>> {
    let Some(value) = recovery.get("template_owner") else {
        // Historical Excel-only ownership cannot reconstruct a full template.
        return Ok(None);
    };
    let owner: Ownership = serde_json::from_value(value.clone()).map_err(unavailable)?;
    sqlx::query("select id from provider_egress_settings where id=1 for update")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    let safe: bool = sqlx::query_scalar(
        "select credential_state='ready' and quota_access_state<>'exhausted'
         and (access_token_expires_at is null or access_token_expires_at>now())
         and excel_mode_disabled_at is null and excel_auto_disabled_at is null
         and quality_pause_owner is null from provider_accounts where id=$1 for update",
    )
    .bind(&claim.rule.config.account_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)?;
    if owner.scope != claim.action_scope
        || owner.identity != claim.account_identity
        || owner.model != claim.rule.config.model
        || owner.after
            != snapshot(tx, &claim.rule.config.account_id, owns_icon(&owner.after)).await?
    {
        release(tx, &claim.rule.id).await?;
        return Ok(Some("template_recovery_released"));
    }
    if status != "correct" || !claim.rule.config.auto_restore {
        return Ok(Some("already_applied"));
    }
    if !safe || !references_exist(tx, &owner.before).await? {
        return Ok(Some("template_restore_blocked"));
    }
    // Restore and egress reconciliation are atomic. Invalidated egress settings
    // must preserve the probe result without a partially restored account.
    sqlx::query("savepoint quality_template_restore")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    restore(
        tx,
        &claim.rule.config.account_id,
        &owner.before,
        &owner.after,
    )
    .await?;
    let result = super::super::synchronize_account_egress_in_transaction(
        tx,
        std::slice::from_ref(&claim.rule.config.account_id),
    )
    .await;
    if let Err(error) = result {
        sqlx::query("rollback to savepoint quality_template_restore")
            .execute(&mut **tx)
            .await
            .map_err(unavailable)?;
        sqlx::query("release savepoint quality_template_restore")
            .execute(&mut **tx)
            .await
            .map_err(unavailable)?;
        return match error {
            crate::StoreError::Unavailable { .. } => Err(unavailable(error)),
            _ => Ok(Some("template_restore_blocked")),
        };
    }
    sqlx::query("release savepoint quality_template_restore")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    release(tx, &claim.rule.id).await?;
    let revision = bump_config_revision_in_transaction(tx)
        .await
        .map_err(unavailable)?;
    append_admin_audit_event_in_transaction(
        tx,
        mutation_audit(
            &MutationContext {
                actor: gateway_admin::model::MutationActor::System,
                request_id: claim.run_id.clone(),
            },
            "quality_rule.restore_account_template",
            "provider_account",
            &claim.rule.config.account_id,
            vec!["account_template".into()],
        ),
        revision,
    )
    .await
    .map_err(unavailable)?;
    Ok(Some("template_restored"))
}

async fn references_exist(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    before: &Value,
) -> AdminStoreResult<bool> {
    sqlx::query_scalar(
        "select not exists(select 1 from jsonb_array_elements($1->'groups') g
           where not exists(select 1 from account_groups where id=g->>'id'))
         and ($1->'account'->>'outbound_proxy_id' is null or exists(
           select 1 from outbound_proxies where id=$1->'account'->>'outbound_proxy_id'
           and last_test_success and proxy_url=$1->'account'->>'outbound_proxy_url'))",
    )
    .bind(before)
    .fetch_one(&mut **tx)
    .await
    .map_err(unavailable)
}

async fn restore(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    account: &str,
    before: &Value,
    _after: &Value,
) -> AdminStoreResult<()> {
    sqlx::query(
        "update provider_accounts a set enabled=b.enabled,concurrency_limit=b.concurrency_limit,
         weight=b.weight,turn_state_injection_enabled=b.turn_state_injection_enabled,
         request_proxy_source=b.request_proxy_source,model_access_json=b.model_access_json,
         platform_icon=case when ($2->'account') ? 'platform_icon' then b.platform_icon else a.platform_icon end,
         outbound_proxy_id=b.outbound_proxy_id,outbound_proxy_url=b.outbound_proxy_url,
         updated_at=greatest(now(),a.updated_at)
         from jsonb_populate_record(null::provider_accounts,$2->'account') b where a.id=$1",
    )
    .bind(account)
    .bind(before)
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    sqlx::query("delete from account_group_accounts where provider_account_id=$1")
        .bind(account)
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    sqlx::query("insert into account_group_accounts(provider_account_id,account_group_id,created_at)
        select $1,g->>'id',(g->>'created_at')::timestamptz from jsonb_array_elements($2->'groups') g")
        .bind(account).bind(before).execute(&mut **tx).await.map_err(unavailable)?;
    sqlx::query("delete from provider_egress_account_overrides where provider_account_id=$1")
        .bind(account)
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    sqlx::query(
        "insert into provider_egress_account_overrides(provider_account_id,mode)
        select $1,$2->>'egress' where $2->>'egress' is not null",
    )
    .bind(account)
    .bind(before)
    .execute(&mut **tx)
    .await
    .map_err(unavailable)?;
    Ok(())
}

async fn release(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rule: &str,
) -> AdminStoreResult<()> {
    sqlx::query("update quality_rules set recovery=recovery-'template_owner'-'excel_owner'-'excel_streak'-'excel_pass_streak' where id=$1")
        .bind(rule).execute(&mut **tx).await.map_err(unavailable)?;
    Ok(())
}

/// Capture only still-owned templates before an ordinary metadata/form save.
/// Existing serialized scopes remain valid; do not weaken the live-claim fence.
pub(crate) async fn capture_edit_owners(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    accounts: &[String],
) -> AdminStoreResult<Vec<(String, String, Value)>> {
    let rows = sqlx::query(
        "select id,account_id,recovery->'template_owner' as owner
        from quality_rules where account_id=any($1::text[]) and recovery ? 'template_owner'",
    )
    .bind(accounts)
    .fetch_all(&mut **tx)
    .await
    .map_err(unavailable)?;
    let mut owners = Vec::new();
    for row in rows {
        let account: String = row.try_get("account_id").map_err(unavailable)?;
        let value: Value = row.try_get("owner").map_err(unavailable)?;
        let owner: Ownership = serde_json::from_value(value).map_err(unavailable)?;
        if owner.scope == action_scope(tx, &account).await?
            && owner.after == snapshot(tx, &account, owns_icon(&owner.after)).await?
        {
            owners.push((
                row.try_get("id").map_err(unavailable)?,
                account,
                owner.after,
            ));
        }
    }
    Ok(owners)
}

/// Move the audit baseline only if every owned setting stayed unchanged.
/// Called after the account audit, within its configuration transaction.
pub(crate) async fn preserve_edit_owners(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owners: Vec<(String, String, Value)>,
) -> AdminStoreResult<()> {
    for (rule, account, before) in owners {
        if before == snapshot(tx, &account, owns_icon(&before)).await? {
            let scope = action_scope(tx, &account).await?;
            sqlx::query(
                "update quality_rules set recovery=jsonb_set(recovery,
                '{template_owner,scope}', $2) where id=$1 and recovery ? 'template_owner'",
            )
            .bind(rule)
            .bind(scope)
            .execute(&mut **tx)
            .await
            .map_err(unavailable)?;
        }
    }
    Ok(())
}

/// A live template update must not replace a still-owned original baseline with
/// the previous remediation's settings. Fresh manual edits still start a new owner.
pub(super) async fn baseline_for_reapply(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: &QualityClaim,
    current: Value,
) -> AdminStoreResult<Value> {
    let value: Option<Value> =
        sqlx::query_scalar("select recovery->'template_owner' from quality_rules where id=$1")
            .bind(&claim.rule.id)
            .fetch_one(&mut **tx)
            .await
            .map_err(unavailable)?;
    let Some(value) = value else {
        return Ok(current);
    };
    let mut owner: Ownership = serde_json::from_value(value).map_err(unavailable)?;
    if owner.scope != claim.action_scope
        || owner.identity != claim.account_identity
        || owner.model != claim.rule.config.model
        || owner.after
            != snapshot(tx, &claim.rule.config.account_id, owns_icon(&owner.after)).await?
    {
        return Ok(current);
    }
    if owns_icon(&current) && !owns_icon(&owner.before) {
        owner.before["account"]["platform_icon"] = current["account"]["platform_icon"].clone();
    }
    Ok(owner.before)
}
