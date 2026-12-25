use super::*;
use crate::model::provider_credentials::{ProviderQuota, QuotaLocalUsageAttribution};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutoResetConfig {
    pub enabled: bool,
    pub five_hour_used_millis: u32,
    pub seven_day_used_millis: u32,
    #[serde(default)]
    pub expiry_enabled: bool,
    #[serde(default)]
    pub on_low_weekly_quota: bool,
    #[serde(default)]
    pub also_on_expiry: bool,
    #[serde(default = "default_expiry_lead_minutes")]
    pub expiry_lead_minutes: u32,
    #[serde(default)]
    pub max_weekly_remaining_percent: Option<u8>,
}

fn default_expiry_lead_minutes() -> u32 {
    10
}

impl Default for AutoResetConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            five_hour_used_millis: 100_000,
            seven_day_used_millis: 100_000,
            expiry_enabled: false,
            on_low_weekly_quota: false,
            also_on_expiry: false,
            expiry_lead_minutes: default_expiry_lead_minutes(),
            max_weekly_remaining_percent: None,
        }
    }
}

impl AutoResetConfig {
    fn weekly_status(
        &self,
        quota: &ProviderQuota,
        now: DateTime<Utc>,
    ) -> Option<(DateTime<Utc>, bool)> {
        let threshold = if self.on_low_weekly_quota {
            self.max_weekly_remaining_percent.unwrap_or(0)
        } else {
            0
        };
        let window = quota.windows.iter().find(|window| {
            window.window_seconds == Some(604_800)
                && window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide
                && window.reset_at.is_some_and(|end| end > now)
        })?;
        let used = window.used_percent.filter(|value| value.is_finite())?;
        let low = weekly_low(100.0 - used.clamp(0.0, 100.0), u32::from(threshold));
        Some((window.reset_at?, low))
    }

    pub fn weekly_recovered(&self, quota: &ProviderQuota, now: DateTime<Utc>) -> bool {
        !quota.weekly_recovery_pending
            && self.weekly_status(quota, now).is_some_and(|(_, low)| !low)
    }

    pub fn expiry_only(&self) -> bool {
        !self.on_low_weekly_quota
            && self.expiry_enabled
            && self.five_hour_used_millis == 0
            && self.seven_day_used_millis == 0
    }

    pub fn independent_expiry(&self) -> bool {
        self.on_low_weekly_quota && self.also_on_expiry
    }

    pub fn expiry_active(&self) -> bool {
        if self.on_low_weekly_quota {
            self.also_on_expiry
        } else {
            self.expiry_enabled
        }
    }

    pub fn validate(&self) -> Result<(), AdminError> {
        if !(1..=1440).contains(&self.expiry_lead_minutes)
            || self.max_weekly_remaining_percent.is_some_and(|n| n > 100)
        {
            return Err(AdminError::invalid(
                "到期提前量须为 1 至 1440 分钟，周剩余额度须为 0 至 100%",
            ));
        }
        if [self.five_hour_used_millis, self.seven_day_used_millis]
            .into_iter()
            .any(|n| n != 0 && !(100..=100_000).contains(&n))
        {
            return Err(AdminError::invalid("自动重置阈值必须为 0 或 0.1% 至 100%"));
        }
        Ok(())
    }

    pub fn observation(
        &self,
        quota: &ProviderQuota,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<AutoResetObservation, AdminError> {
        self.validate()?;
        let observed_at = quota
            .observed_at
            .filter(|at| {
                *at >= started_at
                    && *at <= now
                    && now.signed_duration_since(*at).num_seconds() <= 90
            })
            .ok_or_else(|| AdminError::invalid("没有新鲜的额度观测，本次未消费"))?;
        if self.on_low_weekly_quota {
            let status = self.weekly_status(quota, now);
            let triggered = status
                .filter(|(_, low)| *low)
                .map(|(reset_at, _)| {
                    vec![AutoResetWindow {
                        seconds: 604_800,
                        reset_at,
                    }]
                })
                .unwrap_or_default();
            return Ok(AutoResetObservation {
                weekly_recovered: !quota.weekly_recovery_pending
                    && matches!(status, Some((_, false))),
                started_at,
                observed_at,
                triggered,
                all_below: matches!(status, Some((_, false))),
                expiry_triggered: false,
                inventory: None,
                weekly_condition_met: matches!(status, Some((_, true))),
            });
        }
        let mut triggered = Vec::new();
        let mut all_below = true;
        for (seconds, threshold) in [
            (18_000, self.five_hour_used_millis),
            (604_800, self.seven_day_used_millis),
        ] {
            if threshold == 0 {
                continue;
            }
            let windows: Vec<_> = quota
                .windows
                .iter()
                .filter(|window| {
                    window.window_seconds == Some(seconds)
                        && window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide
                })
                .collect();
            if windows.len() != 1 {
                all_below = false;
                continue;
            }
            let window = windows[0];
            let Some((used, reset_at)) = window
                .used_percent
                .zip(window.reset_at)
                .filter(|(used, reset)| used.is_finite() && *used >= 0.0 && *reset > now)
            else {
                all_below = false;
                continue;
            };
            if used >= f64::from(threshold) / 1000.0 {
                all_below = false;
                triggered.push(AutoResetWindow { seconds, reset_at });
            }
        }
        Ok(AutoResetObservation {
            weekly_recovered: self.weekly_recovered(quota, now),
            observed_at,
            started_at,
            triggered,
            all_below,
            expiry_triggered: false,
            inventory: None,
            weekly_condition_met: self.max_weekly_remaining_percent.is_none_or(|limit| {
                let windows: Vec<_> = quota
                    .windows
                    .iter()
                    .filter(|window| {
                        window.window_seconds == Some(604_800)
                            && window.local_usage_attribution
                                == QuotaLocalUsageAttribution::AccountWide
                    })
                    .collect();
                windows.len() == 1
                    && windows[0].used_percent.is_some_and(|used| {
                        used.is_finite()
                            && (0.0..=100.0).contains(&used)
                            && 100.0 - used <= f64::from(limit)
                            && windows[0].reset_at.is_some_and(|reset| reset > now)
                    })
            }),
        })
    }

    pub fn expiry_due(
        &self,
        account_id: &str,
        credit: &super::super::provider_credentials::ProviderResetCredit,
        now: DateTime<Utc>,
    ) -> bool {
        self.planned_consumption(account_id, credit)
            .is_some_and(|at| at <= now)
            && credit.expires_at.is_some_and(|at| at > now)
    }

    /// Only an independently authorized expiry can interrupt a weekly quota read.
    pub fn quota_refresh_budget(
        &self,
        account_id: &str,
        credit: &super::super::provider_credentials::ProviderResetCredit,
        now: DateTime<Utc>,
    ) -> Option<std::time::Duration> {
        if !self.independent_expiry() || credit.expires_at? <= now {
            return None;
        }
        let planned = self.planned_consumption(account_id, credit)?;
        Some((planned - now).to_std().unwrap_or_default())
    }

    /// Keep an upcoming independent expiry ahead of the normal scan. If a
    /// read failed inside the window, leave room for another inventory check.
    pub fn expiry_check_at(
        &self,
        account_id: &str,
        credit: &super::super::provider_credentials::ProviderResetCredit,
        now: DateTime<Utc>,
        failed: bool,
    ) -> Option<DateTime<Utc>> {
        if !self.independent_expiry() {
            return None;
        }
        let planned = self.planned_consumption(account_id, credit)?;
        if planned > now {
            return Some(planned);
        }
        let remaining = credit.expires_at? - now;
        if !failed || remaining <= chrono::Duration::seconds(1) {
            return None;
        }
        let delay =
            (remaining / 3).clamp(chrono::Duration::seconds(1), chrono::Duration::seconds(60));
        Some(now + delay)
    }

    /// Same planned time for scheduling and execution; spread the first 10% of the lead window.
    pub fn planned_consumption(
        &self,
        account_id: &str,
        credit: &super::super::provider_credentials::ProviderResetCredit,
    ) -> Option<DateTime<Utc>> {
        use sha2::{Digest as _, Sha256};
        if !self.expiry_active() {
            return None;
        }
        let lead = i64::from(self.expiry_lead_minutes) * 60;
        let mut hash = Sha256::new();
        hash.update(account_id.as_bytes());
        hash.update([0]);
        hash.update(credit.id.as_bytes());
        let digest = hash.finalize();
        let offset =
            i64::from(u16::from_be_bytes([digest[0], digest[1]])) % (lead / 10).clamp(1, 60);
        credit
            .expires_at
            .map(|at| at - chrono::Duration::seconds(lead - offset))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoResetInventory {
    pub checked_at: DateTime<Utc>,
    pub credit: Option<super::super::provider_credentials::ProviderResetCredit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoResetPolicy {
    pub account_id: String,
    pub revision: i64,
    pub config: AutoResetConfig,
    pub checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub next_consume_at: Option<DateTime<Utc>>,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AutoResetCheck {
    pub recovery_check_at: Option<DateTime<Utc>>,
    /// A cached read can end the recovery wait, but cannot authorize a redemption.
    pub cached_recovery_at: Option<DateTime<Utc>>,
    pub policy: AutoResetPolicy,
    pub claim_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub inventory: Option<AutoResetInventory>,
}

impl AutoResetCheck {
    pub(crate) fn recovering(&self) -> bool {
        let config = &self.policy.config;
        self.recovery_check_at.is_some() && (config.on_low_weekly_quota || config.expiry_only())
    }

    pub(crate) fn inventory_stale(&self, now: DateTime<Utc>) -> bool {
        self.inventory.as_ref().is_none_or(|inventory| {
            now - inventory.checked_at >= chrono::Duration::hours(24)
                || inventory
                    .credit
                    .as_ref()
                    .is_some_and(|credit| credit.expires_at.is_some_and(|at| at <= now))
        })
    }

    pub(crate) fn expiry_due(&self, now: DateTime<Utc>) -> bool {
        self.inventory
            .as_ref()
            .and_then(|v| v.credit.as_ref())
            .is_some_and(|credit| {
                self.policy
                    .config
                    .expiry_due(&self.policy.account_id, credit, now)
            })
    }

    pub fn needs_inventory_after_quota(
        &self,
        now: DateTime<Utc>,
        quota: Option<&AutoResetObservation>,
    ) -> bool {
        let config = &self.policy.config;
        // The card can become due while quota is being read, including in legacy mixed mode.
        self.expiry_due(now)
            || (!self.recovering()
                && ((self.inventory_stale(now)
                    && (config.expiry_enabled || config.on_low_weekly_quota))
                    || quota.is_some_and(|o| !o.triggered.is_empty())))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoResetWindow {
    pub seconds: u64,
    pub reset_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoResetObservation {
    #[serde(default)]
    pub weekly_recovered: bool,
    pub started_at: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
    pub triggered: Vec<AutoResetWindow>,
    pub all_below: bool,
    #[serde(default)]
    pub expiry_triggered: bool,
    #[serde(default)]
    pub inventory: Option<AutoResetInventory>,
    #[serde(default = "default_weekly_condition")]
    pub weekly_condition_met: bool,
}

fn default_weekly_condition() -> bool {
    true
}

impl AutoResetObservation {
    pub fn has_fresh_card(
        &self,
        card: &super::super::provider_credentials::ProviderResetCredit,
        now: DateTime<Utc>,
    ) -> bool {
        self.inventory.as_ref().is_some_and(|v| {
            v.checked_at >= self.started_at
                && v.checked_at <= now
                && now - v.checked_at <= chrono::Duration::seconds(90)
                && v.credit.as_ref() == Some(card)
        })
    }

    pub fn overlaps(&self, previous: &[AutoResetWindow]) -> bool {
        self.triggered.iter().any(|current| {
            previous.iter().any(|old| {
                current.seconds == old.seconds
                    && (current.reset_at - old.reset_at).abs() <= chrono::Duration::seconds(2)
            })
        })
    }
}

// Official weekly mode never consumes a card for an already full window, including limit 100.
fn weekly_low(remaining: f64, limit: u32) -> bool {
    remaining < 100.0 && remaining <= f64::from(limit)
}
