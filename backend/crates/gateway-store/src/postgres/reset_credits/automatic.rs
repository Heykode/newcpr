use super::*;
use gateway_admin::model::{AdminError, MutationActor};

fn next_recovery_check(since: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    [10, 30, 60, 120]
        .into_iter()
        .map(|seconds| since + Duration::seconds(seconds))
        .find(|at| *at > now)
        .unwrap_or_else(|| now + Duration::minutes(5))
}

#[derive(sqlx::FromRow)]
struct AutoPolicyRow {
    revision: i64,
    config: Value,
    identity: Value,
    checked_at: Option<DateTime<Utc>>,
    message: Option<String>,
}

impl PgResetCreditsStore {
    // A disabled native account can still edit its policy. Lock its current state only
    // for the short admission transaction, never across a provider request.
    async fn native_account_enabled(
        tx: &mut Transaction<'_, Postgres>,
        id: &str,
    ) -> AdminStoreResult<Option<bool>> {
        sqlx::query_scalar(
            "select enabled from provider_accounts where id=$1 and provider_kind='openai'
            and authentication_kind='oauth' and responses_upstream='codex' for share",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(unavailable)
    }

    async fn read_auto(
        tx: &mut Transaction<'_, Postgres>,
        id: &str,
    ) -> AdminStoreResult<AutoResetPolicy> {
        let identity = Self::identity(tx, id).await?;
        let row: Option<AutoPolicyRow> = sqlx::query_as(
            "select revision,config,identity,checked_at,message from account_auto_reset_policies where account_id=$1")
            .bind(id).fetch_optional(&mut **tx).await.map_err(unavailable)?;
        let Some(row) = row else {
            return Ok(AutoResetPolicy {
                account_id: id.to_owned(),
                revision: 0,
                config: AutoResetConfig::default(),
                checked_at: None,
                next_consume_at: None,
                message: None,
            });
        };
        let mut config: AutoResetConfig = decode(row.config)?;
        let mut message = row.message;
        if identity != row.identity {
            config.enabled = false;
            message = Some("账号身份已变化，自动重置未授权".into());
        }
        Ok(AutoResetPolicy {
            account_id: id.to_owned(),
            revision: row.revision,
            config,
            checked_at: row.checked_at,
            next_consume_at: None,
            message,
        })
    }

    // Only scheduling requires an unconditional expiry. Neither caller may
    // advertise disabled accounts or late inventory after redemption.
    pub(in crate::postgres) async fn planned_expiries<'e>(
        executor: impl sqlx::PgExecutor<'e>,
        ids: &[&str],
        for_scheduling: bool,
    ) -> Result<Vec<(String, DateTime<Utc>)>, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, sqlx::types::Json<AutoResetConfig>, sqlx::types::Json<AutoResetInventory>)>(
            "select a.id, p.config, p.inventory from account_auto_reset_policies p
             join provider_accounts a on a.id=p.account_id
             where a.id=any($1) and a.enabled and a.provider_kind='openai'
               and a.authentication_kind='oauth' and a.responses_upstream='codex'
               and p.config->>'enabled'='true'
               and (p.config->>'expiryEnabled'='true' or p.config->>'alsoOnExpiry'='true')
               and p.inventory is not null
               and p.identity=jsonb_build_array(a.provider_kind,a.upstream_user_id,a.upstream_account_id,extract(epoch from a.created_at))
               and not exists(select 1 from account_reset_consumptions c where c.account_id=a.id
                   and (c.status in ('running','unknown')
                       or (c.identity=p.identity and c.result->>'code' in ('reset','already_redeemed')
                           and (coalesce(c.result->'credit'->>'id',c.credit_id)=p.inventory->'credit'->>'id'
                               or (coalesce(c.result->'credit'->>'id',c.credit_id) is null
                                   and c.updated_at >= (p.inventory->>'checkedAt')::timestamptz)))))
               and not exists(select 1 from account_reset_batches b, jsonb_array_elements(b.document->'items') item
                   where item->>'accountId'=a.id and item->>'status' in ('queued','running','unknown'))"
        ).bind(ids).fetch_all(executor).await?;
        let now = Utc::now();
        Ok(rows
            .into_iter()
            .filter_map(|(id, config, inventory)| {
                if for_scheduling
                    && !config.independent_expiry()
                    && config.max_weekly_remaining_percent.is_some()
                {
                    return None;
                }
                let at = config.planned_consumption(&id, inventory.credit.as_ref()?)?;
                (at > now).then_some((id, at))
            })
            .collect())
    }

    pub(super) async fn auto_policy_inner(&self, id: &str) -> AdminStoreResult<AutoResetPolicy> {
        let mut tx = self.locked().await?;
        let mut policy = Self::read_auto(&mut tx, id).await?;
        if policy.config.enabled && policy.config.expiry_active() {
            policy.next_consume_at = Self::planned_expiries(&mut *tx, &[id], false)
                .await
                .map_err(unavailable)?
                .pop()
                .map(|(_, at)| at);
        }
        tx.commit().await.map_err(unavailable)?;
        Ok(policy)
    }

    pub(super) async fn save_auto_inner(
        &self,
        id: &str,
        revision: i64,
        config: AutoResetConfig,
        context: &MutationContext,
    ) -> AdminStoreResult<AutoResetPolicy> {
        config
            .validate()
            .map_err(|e: AdminError| conflict(e.message()))?;
        let mut tx = self.locked().await?;
        if config.enabled && Self::native_account_enabled(&mut tx, id).await?.is_none() {
            return Err(conflict("自动重置仅适用于原生 Codex OAuth 账号"));
        }
        let current = Self::read_auto(&mut tx, id).await?;
        if current.revision != revision || revision >= 9_007_199_254_740_990 {
            return Err(conflict("自动重置设置已变化，请刷新后保存"));
        }
        let identity = Self::identity(&mut tx, id).await?;
        sqlx::query("insert into account_auto_reset_policies(account_id,revision,config,identity) values($1,$2,$3,$4)
            on conflict(account_id) do update set revision=$2,config=$3,identity=$4,next_check_at=now(),check_claim=null,check_until=null,inventory=null,
                last_trigger=case when account_auto_reset_policies.identity=$4 then account_auto_reset_policies.last_trigger else '[]'::jsonb end,
                recovery_check_at=case when account_auto_reset_policies.identity=$4 then account_auto_reset_policies.recovery_check_at else null end,
                awaiting_weekly_recovery_since=case when account_auto_reset_policies.identity=$4 then account_auto_reset_policies.awaiting_weekly_recovery_since else null end")
            .bind(id).bind(revision+1).bind(encode(&config)?).bind(identity).execute(&mut *tx).await.map_err(unavailable)?;
        Self::audit(&mut tx, context, "reset_credits.auto_policy", id).await?;
        let result = Self::read_auto(&mut tx, id).await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(result)
    }

    // A worker can stop between committing the receipt and finishing its readback.
    // Repair only the matching batch; never release an ambiguous consume permit.
    async fn reconcile_redemptions(tx: &mut Transaction<'_, Postgres>) -> AdminStoreResult<()> {
        let receipts: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
            r#"select b.id, j.request_id, c.result->>'code'
               from account_reset_batches b
               join account_auto_reset_jobs j on j.batch_id=b.id
               join account_reset_consumptions c on c.request_id=j.request_id and c.account_id=j.account_id
               join account_auto_reset_policies p on p.account_id=j.account_id and p.identity=c.identity
               where (b.document->'items' @> '[{"status":"running"}]'
                   or b.document->'items' @> '[{"status":"unknown"}]')
                 and p.next_check_at<=now() and b.identities->j.account_id=c.identity
                 and c.status='completed' and c.result->>'code' in ('reset','already_redeemed')
                 and c.credit_id is not null and coalesce(c.result->'credit'->>'id',c.credit_id)=c.credit_id
                 and b.document->'items' @> jsonb_build_array(jsonb_build_object(
                    'accountId',j.account_id,'redeemRequestId',j.request_id::text,
                    'credit',jsonb_build_object('id',c.credit_id)))
               limit 3"#,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(unavailable)?;
        for (batch_id, request_id, code) in receipts {
            let mut batch = Self::read_batch(tx, batch_id).await?;
            if let Some(item) = batch.items.iter_mut().find(|item| {
                item.redeem_request_id == request_id
                    && matches!(
                        item.status,
                        ResetItemStatus::Running | ResetItemStatus::Unknown
                    )
            }) && let Some((status, message)) = item.redemption_outcome(&code)
            {
                item.status = status;
                item.message = message.to_owned();
                item.updated_at = Utc::now();
                Self::write_batch(tx, &batch).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn claim_auto_inner(&self) -> AdminStoreResult<Option<AutoResetCheck>> {
        let mut tx = self.locked().await?;
        let active: i64 = sqlx::query_scalar(
            "select count(*) from account_auto_reset_policies where check_until>now()",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(unavailable)?;
        if active >= 3 {
            return Ok(None);
        }
        Self::reconcile_redemptions(&mut tx).await?;
        let id: Option<String> = sqlx::query_scalar("select p.account_id from account_auto_reset_policies p
            join provider_accounts a on a.id=p.account_id
            where a.enabled and p.config->>'enabled'='true' and p.next_check_at<=now() and (p.check_until is null or p.check_until<=now())
            and (p.config->>'fiveHourUsedMillis'<>'0' or p.config->>'sevenDayUsedMillis'<>'0' or p.config->>'expiryEnabled'='true' or p.config->>'onLowWeeklyQuota'='true')
            and a.provider_kind='openai' and a.authentication_kind='oauth' and a.responses_upstream='codex'
            and p.identity=jsonb_build_array(a.provider_kind,a.upstream_user_id,a.upstream_account_id,extract(epoch from a.created_at))
            and not exists(select 1 from account_reset_consumptions c where c.account_id=p.account_id and c.status in ('running','unknown'))
            and not exists(select 1 from account_reset_batches b, jsonb_array_elements(b.document->'items') item
                where item->>'accountId'=p.account_id and item->>'status' in ('queued','running','unknown'))
            order by p.next_check_at,p.account_id limit 1 for share of a")
            .fetch_optional(&mut *tx).await.map_err(unavailable)?;
        let Some(id) = id else {
            tx.commit().await.map_err(unavailable)?;
            return Ok(None);
        };
        let claim_id = Uuid::new_v4();
        let started_at: DateTime<Utc> = sqlx::query_scalar("update account_auto_reset_policies set check_claim=$2,
            check_until=now()+interval '120 seconds',next_check_at=now()+interval '60 seconds' where account_id=$1 returning now()")
            .bind(&id).bind(claim_id).fetch_one(&mut *tx).await.map_err(unavailable)?;
        let policy = Self::read_auto(&mut tx, &id).await?;
        let (inventory, recovery_check_at): (Option<Value>, Option<DateTime<Utc>>) = sqlx::query_as(
            "select inventory, recovery_check_at from account_auto_reset_policies where account_id=$1",
        )
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(Some(AutoResetCheck {
            recovery_check_at,
            cached_recovery_at: None,
            policy,
            claim_id,
            started_at,
            inventory: inventory.map(decode).transpose()?,
        }))
    }

    pub(super) async fn finish_auto_inner(
        &self,
        check: &AutoResetCheck,
        observation: Option<AutoResetObservation>,
        credit: Option<gateway_admin::model::provider_credentials::ProviderResetCredit>,
        message: &str,
    ) -> AdminStoreResult<()> {
        let mut tx = self.locked().await?;
        let id = &check.policy.account_id;
        let row: Option<(Value, Value, Option<DateTime<Utc>>)> = sqlx::query_as("select identity,last_trigger,awaiting_weekly_recovery_since from account_auto_reset_policies
            where account_id=$1 and revision=$2 and check_claim=$3 and check_until>now() and config->>'enabled'='true'")
            .bind(id).bind(check.policy.revision).bind(check.claim_id).fetch_optional(&mut *tx).await.map_err(unavailable)?;
        let Some((identity, last_trigger, mut awaiting_weekly_recovery_since)) = row else {
            return Ok(());
        };
        if Self::native_account_enabled(&mut tx, id).await? != Some(true)
            || Self::identity(&mut tx, id).await? != identity
        {
            sqlx::query("update account_auto_reset_policies set check_claim=null,check_until=null,next_check_at=now()
                where account_id=$1 and check_claim=$2")
                .bind(id).bind(check.claim_id).execute(&mut *tx).await.map_err(unavailable)?;
            return tx.commit().await.map_err(unavailable);
        }
        let mut previous: Vec<AutoResetWindow> = decode(last_trigger)?;
        let mut message = message.to_owned();
        let config = &check.policy.config;
        // A quota timeout must not lose the independent inventory or its earlier wake-up.
        let inventory = observation
            .as_ref()
            .and_then(|o| o.inventory.as_ref())
            .or(check.inventory.as_ref());
        let wake_at = inventory
            .and_then(|v| v.credit.as_ref())
            .and_then(|card| config.expiry_check_at(id, card, Utc::now(), observation.is_none()));
        if let Some(inventory) = inventory.filter(|v| v.checked_at >= check.started_at) {
            sqlx::query(
                "update account_auto_reset_policies set inventory=$2 where account_id=$1
                and not exists(select 1 from account_reset_consumptions where account_id=$1
                    and (status in ('running','unknown') or updated_at >= $3))",
            )
            .bind(id)
            .bind(encode(inventory)?)
            .bind(check.started_at)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        }
        // An early wake may observe another worker's confirmed quota. This path cannot queue a card.
        if observation.is_none()
            && check
                .recovery_check_at
                .is_some_and(|at| at > check.started_at)
            && let (Some(since), Some(at)) =
                (awaiting_weekly_recovery_since, check.cached_recovery_at)
            && at > since
            && at <= Utc::now()
        {
            awaiting_weekly_recovery_since = None;
            if config.on_low_weekly_quota {
                previous.clear();
            }
            message = "周额度已恢复".into();
        }
        if let Some(observation) = observation {
            let independent = config.independent_expiry() && observation.expiry_triggered;
            let blocked: bool = sqlx::query_scalar(
                "select exists(select 1 from account_reset_consumptions where account_id=$1
                and (status in ('running','unknown') or updated_at >= $2))",
            )
            .bind(id)
            .bind(observation.started_at)
            .fetch_one(&mut *tx)
            .await
            .map_err(unavailable)?;
            let now = Utc::now();
            let fresh = observation.started_at >= check.started_at
                && observation.observed_at >= observation.started_at
                && observation.observed_at <= now
                && now - observation.observed_at <= Duration::seconds(90);
            if !blocked
                && fresh
                && !config.on_low_weekly_quota
                && !independent
                && observation.weekly_recovered
                && awaiting_weekly_recovery_since
                    .is_some_and(|since| observation.observed_at > since)
            {
                awaiting_weekly_recovery_since = None;
            }
            if blocked || !fresh {
                message = "额度观测已失效或有其他重置操作，本次未消费".into();
            } else if independent
                && !credit.as_ref().is_some_and(|card| {
                    config.expiry_due(id, card, now) && observation.has_fresh_card(card, now)
                })
            {
                message = "卡片库存或有效期已变化，本次未消费".into();
            } else if !independent && config.on_low_weekly_quota && observation.all_below {
                // Official recovery fence requires a newer observation above the trigger,
                // not merely a changed reset timestamp or a new card.
                if awaiting_weekly_recovery_since.is_none_or(|since| {
                    observation.weekly_recovered && observation.observed_at > since
                }) {
                    awaiting_weekly_recovery_since = None;
                    previous.clear();
                } else {
                    message = "等待周额度恢复确认".into();
                }
            } else if !independent
                && config.on_low_weekly_quota
                && awaiting_weekly_recovery_since.is_some()
            {
                message = "等待周额度恢复，未重复消费".into();
            } else if !independent && !observation.weekly_condition_met {
                message = "周剩余额度高于设定值，本次未消费".into();
            } else if observation.all_below && !observation.expiry_triggered {
                previous.clear();
            } else if observation.overlaps(&previous) && !observation.expiry_triggered {
                message = "等待已重置窗口的新用量，未重复消费".into();
            } else if (!observation.triggered.is_empty() || observation.expiry_triggered)
                && let Some(credit) = credit
            {
                let now = Utc::now();
                let item = ResetBatchItem {
                    account_id: id.clone(),
                    available_count: None,
                    credit: Some(credit),
                    redeem_request_id: Uuid::new_v4(),
                    status: ResetItemStatus::Queued,
                    message: "自动重置已排队".into(),
                    updated_at: now,
                    claim_id: None,
                    retry: false,
                };
                let context = MutationContext {
                    actor: MutationActor::System,
                    request_id: format!("auto-reset-{}", item.redeem_request_id),
                };
                let batch = ResetBatch {
                    id: Uuid::new_v4(),
                    created_at: now,
                    confirmed: true,
                    reset_type: item.credit.as_ref().and_then(|c| c.reset_type.clone()),
                    items: vec![item.clone()],
                    context: Some(context.clone()),
                };
                sqlx::query("insert into account_reset_batches(id,created_at,document,actor,identities) values($1,$2,$3,$4,$5)")
                    .bind(batch.id).bind(now).bind(encode(&batch)?).bind(encode(&context)?)
                    .bind(serde_json::json!({ id: identity })).execute(&mut *tx).await.map_err(unavailable)?;
                sqlx::query("insert into account_auto_reset_jobs(request_id,batch_id,account_id,policy_revision,observation) values($1,$2,$3,$4,$5)")
                    .bind(item.redeem_request_id).bind(batch.id).bind(id).bind(check.policy.revision).bind(encode(&observation)?)
                    .execute(&mut *tx).await.map_err(unavailable)?;
                Self::audit(&mut tx, &context, "reset_credits.auto_queued", id).await?;
                message = "自动重置已排队".into();
            }
        }
        let now = Utc::now();
        let recovery = awaiting_weekly_recovery_since.map(|since| {
            check
                .recovery_check_at
                .filter(|at| *at > check.started_at)
                .unwrap_or_else(|| next_recovery_check(since, now))
        });
        // Legacy five-hour, seven-day and expiry checks keep their existing cadence.
        let ordinary = now + Duration::seconds(60);
        let next = match recovery {
            Some(at) if config.on_low_weekly_quota => at,
            Some(at) => at.min(ordinary),
            None => ordinary,
        };
        sqlx::query("update account_auto_reset_policies set check_claim=null,check_until=null,checked_at=now(),
            next_check_at=least($5::timestamptz,$6::timestamptz),message=$2,last_trigger=$3,
            awaiting_weekly_recovery_since=$4,recovery_check_at=$7 where account_id=$1")
            .bind(id).bind(message).bind(encode(&previous)?).bind(awaiting_weekly_recovery_since).bind(next).bind(wake_at).bind(recovery).execute(&mut *tx).await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)
    }

    // Rechecked under the same short ledger lock as manual admission, immediately before sending.
    pub(super) async fn validate_auto_send(
        tx: &mut Transaction<'_, Postgres>,
        request: Uuid,
        retry: bool,
        command: Option<&ConsumeProviderResetCredit>,
    ) -> AdminStoreResult<Option<(AutoResetConfig, AutoResetObservation)>> {
        let job: Option<(String, i64, Value, Uuid)> = sqlx::query_as("select account_id,policy_revision,observation,batch_id from account_auto_reset_jobs where request_id=$1")
            .bind(request).fetch_optional(&mut **tx).await.map_err(unavailable)?;
        let Some((id, revision, observation, batch_id)) = job else {
            return Ok(None);
        };
        // An explicit continuation resolves the original irreversible operation, even after disabling automation.
        if retry {
            let exists: bool = sqlx::query_scalar(
                "select exists(select 1 from account_reset_consumptions where request_id=$1)",
            )
            .bind(request)
            .fetch_one(&mut **tx)
            .await
            .map_err(unavailable)?;
            if exists {
                return Ok(None);
            }
        }
        if Self::native_account_enabled(tx, &id).await? != Some(true) {
            return Err(conflict("账号已停用或通道已变化，本次未消费"));
        }
        let observation: AutoResetObservation = decode(observation)?;
        let policy = Self::read_auto(tx, &id).await?;
        let batch = Self::read_batch(tx, batch_id).await?;
        let card = batch
            .items
            .iter()
            .find(|item| item.account_id == id && item.redeem_request_id == request)
            .and_then(|item| item.credit.as_ref())
            .ok_or_else(|| conflict("自动重置原卡不存在，本次未消费"))?;
        if command.is_some_and(|cmd| {
            cmd.account_id.as_str() != id || cmd.credit_id.as_ref() != Some(&card.id)
        }) {
            return Err(conflict("自动重置账号或卡片不匹配，本次未消费"));
        }
        // A weekly job can cross the expiry boundary while queued or refreshing quota.
        // Only the original, freshly observed card can authorize the independent path.
        let now = Utc::now();
        let due = policy.config.expiry_due(&id, card, now);
        let independent = policy.config.independent_expiry() && due;
        if !policy.config.enabled
            || policy.revision != revision
            || card.expires_at.is_none_or(|at| at <= now)
            || observation.observed_at < observation.started_at
            || observation.observed_at > now
            || now - observation.observed_at > Duration::seconds(90)
            || (observation.expiry_triggered && !due)
            || (!independent && !observation.weekly_condition_met)
            || (independent && !observation.has_fresh_card(card, now))
            || (!independent
                && !observation.expiry_triggered
                && observation.triggered.iter().any(|w| w.reset_at <= now))
        {
            return Err(conflict("自动重置授权或额度观测已失效，本次未消费"));
        }
        if policy.config.on_low_weekly_quota && !independent {
            let awaiting: bool = sqlx::query_scalar("select awaiting_weekly_recovery_since is not null from account_auto_reset_policies where account_id=$1")
                .bind(&id).fetch_one(&mut **tx).await.map_err(unavailable)?;
            if awaiting {
                return Err(conflict("等待周额度恢复，未重复消费"));
            }
        }
        let changed: bool = sqlx::query_scalar(
            "select exists(select 1 from account_reset_consumptions where account_id=$1
            and request_id<>$2 and (status in ('running','unknown') or updated_at >= $3))",
        )
        .bind(&id)
        .bind(request)
        .bind(observation.started_at)
        .fetch_one(&mut **tx)
        .await
        .map_err(unavailable)?;
        if changed {
            return Err(conflict("观测后已有其他重置操作，本次未消费"));
        }
        Ok(Some((policy.config, observation)))
    }
}
