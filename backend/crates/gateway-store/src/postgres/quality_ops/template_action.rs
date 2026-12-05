//! Template-backed remediation; no new request path or account mutation policy.

use super::*;
use gateway_admin::model::relogin_templates::ReloginTemplate;

/// Catalog snapshots are display data; only their IDs belong to rule identity.
/// Keep every other rule field in the equality fence, including the action and model.
pub(super) fn same_rule_config(mut left: serde_json::Value, mut right: serde_json::Value) -> bool {
    for config in [&mut left, &mut right] {
        for key in ["failureTemplate", "recoveryTemplate"] {
            if let Some(template) = config
                .get_mut(key)
                .and_then(serde_json::Value::as_object_mut)
            {
                template.retain(|key, _| key == "id");
            }
        }
    }
    left == right
}

pub(super) async fn resolve(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    selected: &ReloginTemplate,
) -> AdminStoreResult<Option<ReloginTemplate>> {
    let row =
        sqlx::query("select revision,config from account_relogin_templates where id=$1 for share")
            .bind(&selected.id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(unavailable)?;
    let Some(row) = row else { return Ok(None) };
    let revision = u64::try_from(row.try_get::<i64, _>("revision").map_err(unavailable)?)
        .map_err(unavailable)?;
    Ok(Some(ReloginTemplate {
        id: selected.id.clone(),
        revision,
        config: serde_json::from_value(row.try_get("config").map_err(unavailable)?)
            .map_err(unavailable)?,
    }))
}

/// ID is the live reference; caller snapshots are never authoritative.
pub(super) async fn resolve_config(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    config: &mut QualityRuleConfig,
) -> AdminStoreResult<()> {
    if config.recovery_action.is_some() {
        config.auto_restore = false;
    }
    for recovery in [false, true] {
        let active = if recovery {
            config.recovery_action == Some(QualityRecoveryAction::ApplyAccountTemplate)
        } else {
            config.failure_action == QualityFailureAction::ApplyAccountTemplate
        };
        let selected = if recovery {
            &config.recovery_template
        } else {
            &config.failure_template
        };
        let latest = if active {
            let selected = selected.as_ref().ok_or_else(conflict)?;
            let latest = resolve(tx, selected).await?.ok_or_else(|| {
                AdminStoreError::new(
                    AdminStoreErrorKind::Conflict,
                    "quality template",
                    "账号模板已删除，请重新选择",
                )
            })?;
            validate_for_save(tx, config, &latest).await?;
            Some(latest)
        } else {
            None
        };
        if recovery {
            config.recovery_template = latest;
        } else {
            config.failure_template = latest;
        }
    }
    if let (Some(failure), Some(recovery)) = (&config.failure_template, &config.recovery_template)
        && failure.id == recovery.id
    {
        return Err(AdminStoreError::new(
            AdminStoreErrorKind::Invalid,
            "quality template",
            "恢复模板不能与异常处置模板相同",
        ));
    }
    Ok(())
}

async fn references_valid(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    template: &ReloginTemplate,
) -> AdminStoreResult<bool> {
    let groups: Vec<String> =
        sqlx::query_scalar("select id from account_groups where id=any($1::text[]) for share")
            .bind(&template.config.group_ids)
            .fetch_all(&mut **tx)
            .await
            .map_err(unavailable)?;
    if groups.len() != template.config.group_ids.len() {
        return Ok(false);
    }
    for id in template
        .config
        .outbound_proxy_id
        .iter()
        .chain(template.config.credential_proxy_id.iter().flatten())
    {
        let success: Option<Option<bool>> = sqlx::query_scalar(
            "select last_test_success from outbound_proxies where id=$1 for share",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(unavailable)?;
        if success != Some(Some(true)) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) async fn validate_for_save(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    _config: &QualityRuleConfig,
    template: &ReloginTemplate,
) -> AdminStoreResult<()> {
    let invalid =
        |message| AdminStoreError::new(AdminStoreErrorKind::Invalid, "quality template", message);
    template
        .config
        .settings()
        .map_err(|_| invalid("模板配置不合法，请编辑模板"))?;
    if !references_valid(tx, template).await? {
        return Err(invalid("模板中的分组或代理已不可用，请编辑模板"));
    }
    Ok(())
}

pub(super) async fn apply(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: &QualityClaim,
    recovery: bool,
) -> AdminStoreResult<&'static str> {
    let selected = if recovery {
        &claim.rule.config.recovery_template
    } else {
        &claim.rule.config.failure_template
    };
    let Some(selected) = selected else {
        return Ok("template_unavailable");
    };
    let Some(template) = resolve(tx, selected).await? else {
        return Ok("template_unavailable");
    };
    if template.config.settings().is_err() {
        return Ok("template_blocked_settings");
    }
    // History records the authoritative template used by this action, not a stale UI copy.
    sqlx::query("update quality_runs set config=jsonb_set(config,$2,$3) where id=$1")
        .bind(&claim.run_id)
        .bind(vec![if recovery {
            "recoveryTemplate"
        } else {
            "failureTemplate"
        }])
        .bind(serde_json::to_value(&template).map_err(unavailable)?)
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    if !references_valid(tx, &template).await? {
        return Ok("template_blocked_references");
    }
    // Match the normal account mutation order: configuration, egress, account.
    sqlx::query("select id from provider_egress_settings where id=1 for update")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    let row = sqlx::query(
        "select enabled,credential_state,quota_access_state,access_token_expires_at,
        upstream_user_id,upstream_account_id,responses_upstream,excel_mode_disabled_at,
        excel_auto_disabled_at from provider_accounts where id=$1 for update",
    )
    .bind(&claim.rule.config.account_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(unavailable)?;
    let Some(row) = row else {
        return Ok("identity_changed");
    };
    let identity = (
        row.try_get::<Option<String>, _>("upstream_user_id")
            .map_err(unavailable)?,
        row.try_get::<Option<String>, _>("upstream_account_id")
            .map_err(unavailable)?,
    );
    if identity != claim.account_identity {
        return Ok("identity_changed");
    }
    if row
        .try_get::<String, _>("credential_state")
        .map_err(unavailable)?
        != "ready"
        || row
            .try_get::<String, _>("quota_access_state")
            .map_err(unavailable)?
            == "exhausted"
        || row
            .try_get::<Option<DateTime<Utc>>, _>("access_token_expires_at")
            .map_err(unavailable)?
            .is_some_and(|expiry| expiry <= Utc::now())
        || row
            .try_get::<Option<DateTime<Utc>>, _>("excel_auto_disabled_at")
            .map_err(unavailable)?
            .is_some()
    {
        return Ok("template_blocked_account");
    }
    if super::template_match::matches(tx, &claim.rule.config.account_id, &template.config).await? {
        return Ok(if recovery {
            "recovery_template_unchanged"
        } else {
            "template_unchanged"
        });
    }
    let before = super::template_recovery::snapshot(
        tx,
        &claim.rule.config.account_id,
        template.config.platform_icon.is_some(),
    )
    .await?;
    let before = if !recovery && claim.rule.config.recovery_action.is_none() {
        super::template_recovery::baseline_for_reapply(tx, claim, before).await?
    } else {
        before
    };
    // A settings conflict must still persist the quality result, without partial mutations.
    sqlx::query("savepoint quality_template_apply")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    let result = crate::postgres::provider_accounts::apply_account_template_in_transaction(
        tx,
        &claim.rule.config.account_id,
        &template.config,
    )
    .await;
    if let Err(error) = result {
        sqlx::query("rollback to savepoint quality_template_apply")
            .execute(&mut **tx)
            .await
            .map_err(unavailable)?;
        sqlx::query("release savepoint quality_template_apply")
            .execute(&mut **tx)
            .await
            .map_err(unavailable)?;
        return match error {
            crate::StoreError::Unavailable { .. } => Err(unavailable(error)),
            _ => Ok("template_blocked_settings"),
        };
    }
    sqlx::query("release savepoint quality_template_apply")
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
    sqlx::query("update quality_rules set recovery='{}'::jsonb where id=$1")
        .bind(&claim.rule.id)
        .execute(&mut **tx)
        .await
        .map_err(unavailable)?;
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
            if recovery {
                "quality_rule.apply_recovery_template"
            } else {
                "quality_rule.apply_account_template"
            },
            "provider_account",
            &claim.rule.config.account_id,
            vec![
                "account_template".into(),
                "scheduling".into(),
                "groups".into(),
                "proxy".into(),
                "egress_mode".into(),
            ],
        ),
        revision,
    )
    .await
    .map_err(unavailable)?;
    if !recovery && claim.rule.config.recovery_action.is_none() {
        super::template_recovery::record(tx, claim, before).await?;
    }
    Ok(if recovery {
        "recovery_template_applied"
    } else {
        "template_applied"
    })
}

/// Refresh current configuration views in one catalog query; historical runs stay frozen.
pub(super) async fn refresh_views<'a>(
    pool: &PgPool,
    configs: impl Iterator<Item = &'a mut QualityRuleConfig>,
) -> AdminStoreResult<()> {
    let configs: Vec<_> = configs.collect();
    let ids: Vec<_> = configs
        .iter()
        .flat_map(|config| {
            config
                .failure_template
                .iter()
                .chain(config.recovery_template.iter())
                .map(|template| template.id.clone())
        })
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let rows =
        sqlx::query("select id,revision,config from account_relogin_templates where id=any($1)")
            .bind(ids)
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
    let mut catalog = std::collections::HashMap::new();
    for row in rows {
        let template = ReloginTemplate {
            id: row.try_get("id").map_err(unavailable)?,
            revision: u64::try_from(row.try_get::<i64, _>("revision").map_err(unavailable)?)
                .map_err(unavailable)?,
            config: serde_json::from_value(row.try_get("config").map_err(unavailable)?)
                .map_err(unavailable)?,
        };
        catalog.insert(template.id.clone(), template);
    }
    for config in configs {
        for selected in [&mut config.failure_template, &mut config.recovery_template]
            .into_iter()
            .flatten()
        {
            if let Some(latest) = catalog.get(&selected.id) {
                *selected = latest.clone();
            }
        }
    }
    Ok(())
}
