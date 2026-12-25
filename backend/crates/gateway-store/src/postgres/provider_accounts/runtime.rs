//! 持久账号事实与可丢失冷却事实的统一状态投影。

use std::{collections::BTreeMap, time::SystemTime};

use futures::future::join_all;
use gateway_core::{
    account::{
        AccountStatusFacts, AccountStatusProjection, ProviderAccountId, resolve_account_status,
    },
    provider_ports::ProviderCooldownPort,
};

use super::ProviderAccountSummary;

pub(crate) fn account_directory_projection(
    account: &ProviderAccountSummary,
    now: SystemTime,
    runtime: &gateway_admin::model::accounts::AccountRuntimeSnapshot,
) -> (
    AccountStatusProjection,
    Vec<gateway_core::provider_ports::ProviderScopedCooldown>,
) {
    let models = runtime
        .model_cooldowns
        .get(&account.id)
        .into_iter()
        .flatten()
        .filter(|cooldown| {
            cooldown.credential_revision().get() == account.credential_revision.get()
                && cooldown.until() > now
        })
        .cloned()
        .collect::<Vec<_>>();
    let protection = runtime
        .error_protections
        .get(&account.id)
        .filter(|state| state.credential_revision.get() == account.credential_revision.get())
        .map(|state| state.scheduling_until(now));
    let mut projection = account_status_projection(
        account,
        now,
        runtime
            .rate_limited_until
            .get(&account.id)
            .copied()
            .map(Into::into)
            .max(protection),
    );
    if account.enabled
        && projection.status != gateway_core::account::AccountStatus::Error
        && let Some(until) = protection
    {
        projection.status = gateway_core::account::AccountStatus::RateLimited;
        projection.rate_limited_until = Some(until);
    }
    // 目录汇总展示部分模型受限，不将其写入整账号 cooldown 或用于其他模型的调度
    if (!models.is_empty()
        || account
            .quota
            .group_limited_until()
            .is_some_and(|until| until > now))
        && matches!(
            projection.status,
            gateway_core::account::AccountStatus::Normal
                | gateway_core::account::AccountStatus::QuotaPaused
        )
    {
        projection.status = gateway_core::account::AccountStatus::RateLimited;
    }
    (projection, models)
}

#[must_use]
pub(crate) fn account_status_projection(
    account: &ProviderAccountSummary,
    now: SystemTime,
    rate_limited_until: Option<SystemTime>,
) -> AccountStatusProjection {
    resolve_account_status(
        &AccountStatusFacts {
            quota_paused: account.quota_paused,
            enabled: account.enabled,
            credential_state: account.credential_state,
            access_token_expires_at: account.access_token_expires_at.map(Into::into),
            // 仅目录状态应用已通过的透支资格；持久额度及请求调度事实保持原值。
            // 限流与管理员暂停仍由统一解析器按优先级处理。
            quota: if account.codex_quota_overdraft_passed && account.quota.is_exhausted() {
                gateway_core::account::QuotaState::allowed(now)
            } else {
                account.quota
            },
            rate_limited_until,
            last_error_reason: account.last_error_reason,
            last_error_message: account.last_error_message.clone(),
        },
        now,
    )
}

pub(crate) struct DisplayCooldown {
    pub until: Option<SystemTime>,
    pub protection: bool,
    pub model_limited: bool,
}

/// 尽力读取账号当前有效的 429 冷却。
///
/// 冷却属于可丢失的账号级运行时事实：端口不可用、单条读取失败或脏账号 ID
/// 都视为没有冷却，不污染持久账号状态。凭据轮换不会解除上游对同一账号的限流。
pub(crate) async fn load_rate_limited_until(
    cooldowns: Option<&dyn ProviderCooldownPort>,
    accounts: &[ProviderAccountStatus],
    now: SystemTime,
) -> BTreeMap<String, DisplayCooldown> {
    let Some(cooldowns) = cooldowns else {
        return BTreeMap::new();
    };
    let mut result = BTreeMap::new();
    for batch in accounts.chunks(crate::redis::ACCOUNT_STATE_READ_CONCURRENCY) {
        let reads = batch.iter().map(|account| async move {
            let account_id = ProviderAccountId::new(account.id.clone()).ok()?;
            let cooldown = cooldowns
                .read(&account_id)
                .await
                .ok()
                .flatten()
                .map(|state| state.until());
            let protection = cooldowns
                .read_protection(&account_id, account.revision)
                .await
                .ok()
                .flatten()
                .map(|state| state.scheduling_until(now));
            let model_limited = cooldowns
                .list_model_cooldowns(&account_id)
                .await
                .unwrap_or_default()
                .iter()
                .any(|model| {
                    model.until() > now && model.credential_revision() == account.revision
                });
            let until = cooldown.max(protection).filter(|until| *until > now);
            (until.is_some() || model_limited).then(|| {
                (
                    account.id.clone(),
                    DisplayCooldown {
                        until,
                        protection: protection.is_some_and(|until| until > now),
                        model_limited,
                    },
                )
            })
        });
        result.extend(join_all(reads).await.into_iter().flatten());
    }
    result
}

/// Dashboard does not need identity documents, model lists or proxy locations.
pub(crate) struct ProviderAccountStatus {
    pub revision: gateway_core::account::CredentialRevision,
    pub id: String,
    pub concurrency_limit: Option<gateway_core::account::AccountConcurrencyLimit>,
    pub facts: AccountStatusFacts,
}

pub(crate) async fn load_account_statuses<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    now: SystemTime,
) -> crate::StoreResult<Vec<ProviderAccountStatus>> {
    use super::rows::{account_status_facts_from_row, get};
    let rows = sqlx::query(
        "select id, credential_revision, quota_paused, enabled, concurrency_limit, credential_state, access_token_expires_at,
                quota_access_state, quota_evidence, quota_access_observed_at, quota_reset_at, quota_exhaustion_deadline, quota_group_limited_until, quota_limit_window_minutes,
                last_error_reason, last_error_message,
                exists(select 1 from codex_quota_overdraft_states s cross join runtime_settings r
                        where r.id=1 and r.codex_quota_overdraft_enabled and s.account_id=a.id
                        and s.status='passed' and s.account_subject=a.upstream_account_id
                        and s.credential_revision=a.credential_revision and s.config_revision=r.config_revision
                        and a.quota_access_state='exhausted') as overdraft_passed
         from provider_accounts a",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| crate::postgres_unavailable("load account status facts"))?;
    rows.iter()
        .map(|row| {
            let concurrency_limit = get::<Option<i64>>(row, "concurrency_limit")?
                .map(|value| {
                    u32::try_from(value)
                        .ok()
                        .and_then(gateway_core::account::AccountConcurrencyLimit::new)
                        .ok_or_else(|| super::invalid("invalid concurrency_limit"))
                })
                .transpose()?;
            let mut facts = account_status_facts_from_row(row)?;
            if get::<bool>(row, "overdraft_passed")? && facts.quota.is_exhausted() {
                facts.quota = gateway_core::account::QuotaState::allowed(now);
            }
            Ok(ProviderAccountStatus {
                revision: gateway_core::account::CredentialRevision::new(super::to_u64(get(
                    row,
                    "credential_revision",
                )?)?)
                .map_err(|_| super::invalid("invalid credential revision"))?,
                id: get(row, "id")?,
                concurrency_limit,
                facts,
            })
        })
        .collect()
}
