use super::*;
use crate::model::{MutationActor, provider_credentials::ProviderResetCredit};

const CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const INVENTORY_RESERVE: Duration = Duration::from_secs(15);

impl ResetCreditsService {
    pub async fn auto_policy(&self, id: &str) -> Result<AutoResetPolicy, AdminError> {
        self.store()?
            .auto_policy(id)
            .await
            .map_err(|e| map_store_error(e, "auto reset policy"))
    }

    pub async fn save_auto_policy(
        &self,
        id: &str,
        revision: i64,
        config: AutoResetConfig,
        context: &MutationContext,
    ) -> Result<AutoResetPolicy, AdminError> {
        config.validate()?;
        ProviderAccountId::new(id).map_err(|_| AdminError::invalid("账号标识不合法"))?;
        self.store()?
            .save_auto_policy(id, revision, config, context)
            .await
            .map_err(|e| map_store_error(e, "auto reset policy"))
    }

    pub(super) async fn fresh_auto_observation(
        &self,
        id: &ProviderAccountId,
        config: &AutoResetConfig,
        credit: Option<&ProviderResetCredit>,
    ) -> Result<AutoResetObservation, AdminError> {
        let started = Utc::now();
        let refresh = async {
            self.accounts.quota(id, true).await?;
            let quota = self.accounts.current_quota(id).await?;
            config.observation(&quota, started, Utc::now())
        };
        let Some(budget) =
            credit.and_then(|card| config.quota_refresh_budget(id.as_str(), card, started))
        else {
            return refresh.await;
        };
        let due = || AdminError::invalid("已到临期用卡时间，需复核卡片");
        if budget.is_zero() {
            return Err(due());
        }
        tokio::time::timeout(budget, refresh)
            .await
            .map_err(|_| due())?
    }

    async fn inspect_inventory(
        &self,
        check: &AutoResetCheck,
        id: &ProviderAccountId,
    ) -> Result<AutoResetInventory, AdminError> {
        let context = MutationContext {
            actor: MutationActor::System,
            request_id: format!("auto-reset-check-{}", check.claim_id),
        };
        let read = self.accounts.reset_credits(&context, id.clone());
        let now = Utc::now();
        let remaining = check
            .inventory
            .as_ref()
            .filter(|_| check.policy.config.independent_expiry())
            .and_then(|v| v.credit.as_ref())
            .filter(|card| check.policy.config.expiry_due(id.as_str(), card, now))
            .and_then(|card| (card.expires_at? - now).to_std().ok());
        let inventory = if let Some(remaining) = remaining {
            // Do not spend a short expiry window waiting on one inventory read.
            let budget = (remaining / 2).max(Duration::from_secs(1));
            tokio::time::timeout(budget, read)
                .await
                .map_err(|_| AdminError::invalid("临期卡片库存复核超时，本次未消费"))??
        } else {
            read.await?
        };
        let checked_at = Utc::now();
        Ok(AutoResetInventory {
            checked_at,
            credit: earliest_credit(&inventory, None, checked_at).ok(),
        })
    }

    async fn inspect_auto(
        &self,
        check: &mut AutoResetCheck,
    ) -> Result<(AutoResetObservation, Option<ProviderResetCredit>), AdminError> {
        let id = ProviderAccountId::new(check.policy.account_id.clone())
            .map_err(|_| AdminError::invalid("账号标识不合法"))?;
        let config = &check.policy.config;
        let started_at = Utc::now();
        let stale = check.inventory_stale(started_at);
        // Cached dates only wake the worker. An independent expiry needs fresh inventory,
        // never a successful weekly quota read or a synthetic recovery observation.
        let independent = config.independent_expiry();
        let expiry_only = config.expiry_only();
        let recovering = check.recovering();
        let mut refreshed = false;
        if (independent || expiry_only) && (stale || check.expiry_due(started_at)) {
            let inventory = self.inspect_inventory(check, &id).await;
            match inventory {
                Ok(current) => {
                    check.inventory = Some(current);
                    refreshed = true;
                }
                // Discovery must not suppress a due recovery check or authorize a stale card.
                Err(_) if recovering && stale && !check.expiry_due(Utc::now()) => {}
                Err(error) => return Err(error),
            }
        }
        let card = check.inventory.as_ref().and_then(|v| v.credit.as_ref());
        let expiry_due = refreshed && check.expiry_due(Utc::now());
        if expiry_only && !expiry_due && !recovering {
            return Err(AdminError::invalid("等待卡片临期"));
        }
        let early = recovering
            && !expiry_due
            && check
                .recovery_check_at
                .is_some_and(|at| at > check.started_at);
        let quota = async {
            if early {
                if let Ok(cached) = self.accounts.current_quota(&id).await
                    && config.weekly_recovered(&cached, Utc::now())
                {
                    check.cached_recovery_at = cached.observed_at.filter(|at| *at <= Utc::now());
                }
                return Err(AdminError::invalid("等待周额度复查"));
            }
            self.fresh_auto_observation(&id, config, card).await
        };
        let near_expiry = card
            .and_then(|card| config.quota_refresh_budget(id.as_str(), card, started_at))
            .is_some_and(|budget| budget <= CHECK_TIMEOUT);
        let quota = if !refreshed && near_expiry {
            // Reserve the end of the 90-second scan for inventory or a planned wake-up.
            tokio::time::timeout(CHECK_TIMEOUT - INVENTORY_RESERVE, quota)
                .await
                .unwrap_or_else(|_| Err(AdminError::invalid("周额度查询超时，本次未消费")))
        } else {
            quota.await
        };
        if !refreshed && check.needs_inventory_after_quota(Utc::now(), quota.as_ref().ok()) {
            check.inventory = Some(self.inspect_inventory(check, &id).await?);
            refreshed = true;
        }
        let inventory = check.inventory.as_ref();
        let expiry_triggered = refreshed && check.expiry_due(Utc::now());
        let mut observation = if let Some(current) =
            inventory.filter(|_| independent && refreshed && expiry_triggered)
        {
            AutoResetObservation {
                weekly_recovered: false,
                started_at,
                observed_at: current.checked_at,
                triggered: Vec::new(),
                all_below: false,
                expiry_triggered: true,
                inventory: None,
                weekly_condition_met: false,
            }
        } else {
            quota?
        };
        observation.expiry_triggered = expiry_triggered;
        let credit = inventory
            .filter(|_| {
                (independent && expiry_triggered)
                    || ((!recovering || expiry_only)
                        && observation.weekly_condition_met
                        && (!observation.triggered.is_empty() || expiry_triggered))
            })
            .and_then(|v| v.credit.clone());
        if refreshed {
            // The first inventory read may precede the quota read in this same check.
            observation.started_at = started_at;
            observation.inventory = check.inventory.clone();
        }
        Ok((observation, credit))
    }

    pub(crate) async fn check_auto_one(&self) -> Result<bool, AdminError> {
        let Some(store) = self.store.as_deref() else {
            return Ok(false);
        };
        let Some(mut check) = store
            .claim_auto_check()
            .await
            .map_err(|e| map_store_error(e, "auto reset check"))?
        else {
            return Ok(false);
        };
        let (observation, credit, message) =
            match tokio::time::timeout(CHECK_TIMEOUT, self.inspect_auto(&mut check)).await {
                Ok(Ok((observation, credit))) => {
                    (Some(observation), credit, "额度检查完成".to_owned())
                }
                Ok(Err(e)) => (None, None, e.message().to_owned()),
                Err(_) => (None, None, "额度检查超时，本次未消费".to_owned()),
            };
        store
            .finish_auto_check(&check, observation, credit, &message)
            .await
            .map_err(|e| map_store_error(e, "auto reset check"))?;
        Ok(true)
    }
}
