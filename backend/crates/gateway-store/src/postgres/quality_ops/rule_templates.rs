use super::*;
use std::collections::BTreeMap;

// Schedule-only edits preserve completed evidence and remediation ownership.
// In-flight overload pairs are always invalidated by a configuration revision.
fn same_detection_and_actions(
    left: &QualityRuleConfig,
    right: &QualityRuleConfig,
) -> AdminStoreResult<bool> {
    let mut left = serde_json::to_value(left).map_err(unavailable)?;
    let mut right = serde_json::to_value(right).map_err(unavailable)?;
    for value in [&mut left, &mut right] {
        if let Some(config) = value.as_object_mut() {
            for key in [
                "enabled",
                "intervalSeconds",
                "exceptionIntervalSeconds",
                "cron",
                "timezone",
            ] {
                config.remove(key);
            }
        }
    }
    Ok(template_action::same_rule_config(left, right))
}

async fn sync_linked_rules(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    template: &QualityRuleTemplate,
) -> AdminStoreResult<bool> {
    let rows = sqlx::query(
        "select q.* from quality_rules q where q.source_template->>'id'=$1
         and q.source_template->'revision' is distinct from to_jsonb($2::bigint)
         and not exists(select 1 from quality_group_members m where m.rule_id=q.id)
         order by q.id for update",
    )
    .bind(&template.id)
    .bind(template.revision)
    .fetch_all(&mut **tx)
    .await
    .map_err(unavailable)?;
    if rows.is_empty() {
        return Ok(false);
    }
    let source = serde_json::to_value(QualityRuleTemplateRef {
        id: template.id.clone(),
        revision: template.revision,
        name: template.name.clone(),
    })
    .map_err(unavailable)?;
    for row in rows {
        let previous = rule(&row)?;
        let mut config = template.config.clone();
        config.account_id = previous.config.account_id.clone();
        // Monitoring activation is an account-level choice; the catalog value is
        // only the default for explicit application, including force-enable.
        config.enabled = previous.config.enabled;
        validate_account_config(tx, &config).await?;
        let value = serde_json::to_value(&config).map_err(unavailable)?;
        if template_action::same_rule_config(
            serde_json::to_value(&previous.config).map_err(unavailable)?,
            value.clone(),
        ) {
            // Renaming a template must not cancel a probe or discard a manual edit's history.
            sqlx::query("update quality_rules set source_template=$2 where id=$1")
                .bind(&previous.id)
                .bind(&source)
                .execute(&mut **tx)
                .await
                .map_err(unavailable)?;
            continue;
        }
        let mode_changed = previous.config.detection_mode != config.detection_mode;
        let keep_evidence = same_detection_and_actions(&previous.config, &config)?;
        let schedule_changed = previous.config.interval_seconds != config.interval_seconds
            || previous.config.exception_interval_seconds != config.exception_interval_seconds
            || previous.config.cron != config.cron
            || previous.config.timezone != config.timezone;
        let next = if schedule_changed || mode_changed {
            let normal =
                gateway_admin::next_quality_run(&config, Utc::now()).map_err(unavailable)?;
            schedule_next(
                tx,
                &config.account_id,
                if mode_changed {
                    None
                } else {
                    previous.last_status.as_deref()
                },
                normal,
                exception_next(&config, normal),
            )
            .await?
        } else {
            previous.next_run_at
        };
        sqlx::query(
            "update quality_rules set config=$2,source_template=$3,revision=revision+1,
             next_run_at=$4,pending=pending or coalesce(lease_until>now(),false),
             lease_token=null,lease_until=null,updated_at=now(),
             recovery=case when $5 then recovery-'overload_streak'-'overload_confirmation'
               else recovery-'excel_streak'-'excel_owner'-'excel_pass_streak'-'template_owner'-'overload_streak'-'overload_confirmation' end,
             last_status=case when $6 then null else last_status end,
             last_run_at=case when $6 then null else last_run_at end
             where id=$1",
        ).bind(&previous.id).bind(value).bind(&source).bind(next).bind(keep_evidence)
            .bind(mode_changed).execute(&mut **tx).await.map_err(unavailable)?;
        sqlx::query("update quality_runs set status='cancelled',finished_at=now() where rule_id=$1 and status='running'")
            .bind(&previous.id).execute(&mut **tx).await.map_err(unavailable)?;
    }
    Ok(true)
}

fn template(row: &sqlx::postgres::PgRow) -> AdminStoreResult<QualityRuleTemplate> {
    Ok(QualityRuleTemplate {
        id: row.try_get("id").map_err(unavailable)?,
        revision: row.try_get("revision").map_err(unavailable)?,
        name: row.try_get("name").map_err(unavailable)?,
        config: serde_json::from_value(row.try_get("config").map_err(unavailable)?)
            .map_err(unavailable)?,
    })
}

pub(super) async fn load_locked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> AdminStoreResult<Option<QualityRuleTemplate>> {
    sqlx::query("select * from quality_rule_templates where id=$1 for share")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(unavailable)?
        .as_ref()
        .map(template)
        .transpose()
}

async fn template_audit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &MutationContext,
    action: &'static str,
    id: &str,
) -> AdminStoreResult<()> {
    let revision = bump_config_revision_in_transaction(tx)
        .await
        .map_err(unavailable)?;
    append_admin_audit_event_in_transaction(
        tx,
        mutation_audit(
            context,
            action,
            "quality_rule_template",
            id,
            vec!["quality_rule_template".into()],
        ),
        revision,
    )
    .await
    .map_err(unavailable)
}

impl PgQualityOpsStore {
    pub(super) async fn list_rule_templates(&self) -> AdminStoreResult<Vec<QualityRuleTemplate>> {
        let mut templates =
            sqlx::query("select * from quality_rule_templates order by updated_at desc,id")
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?
                .iter()
                .map(template)
                .collect::<AdminStoreResult<Vec<_>>>()?;
        template_action::refresh_views(
            &self.pool,
            templates.iter_mut().map(|template| &mut template.config),
        )
        .await?;
        Ok(templates)
    }

    pub(super) async fn load_rule_template(
        &self,
        id: &str,
    ) -> AdminStoreResult<Option<QualityRuleTemplate>> {
        sqlx::query("select * from quality_rule_templates where id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?
            .as_ref()
            .map(template)
            .transpose()
    }

    pub(super) async fn save_rule_template(
        &self,
        id: Option<&str>,
        revision: Option<i64>,
        name: String,
        mut config: QualityRuleConfig,
        context: &MutationContext,
    ) -> AdminStoreResult<QualityRuleTemplate> {
        if !config.account_id.is_empty() {
            return Err(conflict());
        }
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        lock_configuration(&mut tx).await?;
        template_action::resolve_config(&mut tx, &mut config).await?;
        let config = serde_json::to_value(config).map_err(unavailable)?;
        let row = if let Some(id) = id {
            sqlx::query("update quality_rule_templates set name=$3,config=$4,revision=revision+1,updated_at=now() where id=$1 and revision=$2 returning *")
                .bind(id).bind(revision).bind(name).bind(config).fetch_optional(&mut *tx).await.map_err(unavailable)?.ok_or_else(conflict)?
        } else {
            sqlx::query(
                "insert into quality_rule_templates(id,name,config) values($1,$2,$3) returning *",
            )
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(name)
            .bind(config)
            .fetch_one(&mut *tx)
            .await
            .map_err(unavailable)?
        };
        let result = template(&row)?;
        sync_linked_rules(&mut tx, &result).await?;
        template_audit(&mut tx, context, "quality_rule_template.save", &result.id).await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(result)
    }

    pub(super) async fn reconcile_rule_templates(
        &self,
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        // Upgrade catch-up runs in the existing maintenance worker. Normal saves
        // already propagate atomically; no per-request or per-account polling.
        let ids: Vec<String> = sqlx::query_scalar(
            "select t.id from quality_rule_templates t where exists(
               select 1 from quality_rules q where q.source_template->>'id'=t.id
               and q.source_template->'revision' is distinct from to_jsonb(t.revision)
               and not exists(select 1 from quality_group_members m where m.rule_id=q.id)) order by t.id",
        ).fetch_all(&self.pool).await.map_err(unavailable)?;
        let mut failed = false;
        for id in ids {
            // A bad legacy template must not block other templates' catch-up.
            if self.reconcile_rule_template(&id, context).await.is_err() {
                failed = true;
            }
        }
        if failed {
            Err(unavailable("quality template reconciliation failed"))
        } else {
            Ok(())
        }
    }

    async fn reconcile_rule_template(
        &self,
        id: &str,
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        lock_configuration(&mut tx).await?;
        if let Some(mut template) = load_locked(&mut tx, id).await? {
            template_action::resolve_config(&mut tx, &mut template.config).await?;
            if sync_linked_rules(&mut tx, &template).await? {
                template_audit(&mut tx, context, "quality_rule_template.sync", id).await?;
            }
        }
        tx.commit().await.map_err(unavailable)
    }

    pub(super) async fn delete_rule_template(
        &self,
        id: &str,
        revision: i64,
        context: &MutationContext,
    ) -> AdminStoreResult<()> {
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        lock_configuration(&mut tx).await?;
        let changed = sqlx::query("delete from quality_rule_templates where id=$1 and revision=$2")
            .bind(id)
            .bind(revision)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?
            .rows_affected();
        if changed != 1 {
            return Err(conflict());
        }
        template_audit(&mut tx, context, "quality_rule_template.delete", id).await?;
        tx.commit().await.map_err(unavailable)
    }

    pub(crate) async fn account_monitoring(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, QualityMonitoring>> {
        if account_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rows = sqlx::query("select q.account_id,q.id,q.revision,q.enabled,q.pending,q.next_run_at,q.last_status,
            q.last_run_at,q.last_action,q.source_template,coalesce(q.lease_until>now(),false) as running,
            coalesce(q.config->>'detectionMode','answer') as detection_mode
            from quality_rules q where q.account_id=any($1::text[])")
            .bind(account_ids).fetch_all(&self.pool).await.map_err(unavailable)?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("account_id").map_err(unavailable)?,
                    QualityMonitoring {
                        detection_mode: serde_json::from_value(serde_json::Value::String(
                            row.try_get("detection_mode").map_err(unavailable)?,
                        ))
                        .map_err(unavailable)?,
                        rule_id: row.try_get("id").map_err(unavailable)?,
                        revision: row.try_get("revision").map_err(unavailable)?,
                        enabled: row.try_get("enabled").map_err(unavailable)?,
                        running: row.try_get("running").map_err(unavailable)?,
                        pending: row.try_get("pending").map_err(unavailable)?,
                        next_run_at: row.try_get("next_run_at").map_err(unavailable)?,
                        last_status: row.try_get("last_status").map_err(unavailable)?,
                        last_run_at: row.try_get("last_run_at").map_err(unavailable)?,
                        last_action: row.try_get("last_action").map_err(unavailable)?,
                        source_template: row
                            .try_get::<Option<serde_json::Value>, _>("source_template")
                            .map_err(unavailable)?
                            .map(serde_json::from_value)
                            .transpose()
                            .map_err(unavailable)?,
                    },
                ))
            })
            .collect()
    }
}
