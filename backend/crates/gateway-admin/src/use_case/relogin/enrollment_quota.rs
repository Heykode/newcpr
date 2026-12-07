//! Passive subscription observations arm existing enrollment plans, never inference.
use super::*;
use crate::model::provider_credentials::{
    ProviderQuota, ProviderQuotaReadRequest, QuotaLocalUsageAttribution,
};
use std::collections::BTreeSet;

impl DefaultReloginService {
    pub(super) async fn observe_enrollment_quotas(
        &self,
        entries: &mut [ReloginEntry],
        pool: &[AccountRecord],
    ) -> Result<(), AdminError> {
        let ids: BTreeSet<_> = entries
            .iter()
            .filter_map(|entry| {
                let plan = entry.enrollment_plan.as_ref()?;
                (plan.state == EnrollmentPlanState::WaitingQuota)
                    .then_some(plan.quota_trigger.as_ref()?.rule.account_id.as_str())
            })
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let requests: Vec<_> = pool
            .iter()
            .filter(|account| ids.contains(account.id.as_str()))
            .map(|account| ProviderQuotaReadRequest {
                account,
                rolling_usage: None,
            })
            .collect();
        // OpenAI's read_quotas batches the stored snapshots; no upstream refresh.
        let observations = self.provider.read_quotas(&requests).await;
        let quotas: BTreeMap<_, _> = requests
            .iter()
            .zip(observations)
            .map(|(request, quota)| (request.account.id.as_str(), (request.account, quota)))
            .collect();
        let now = Utc::now();
        for entry in entries {
            // Manual work owns the row's CAS until settlement.
            if entry.status.active()
                || (entry.status == ReloginStatus::Ready && entry.enrollment.is_some())
                || matches!(
                    entry.status,
                    ReloginStatus::AwaitingWorkspace | ReloginStatus::Uncertain
                )
                || entry.maintenance.blocks_login()
            {
                continue;
            }
            let Some(plan) = entry
                .enrollment_plan
                .as_mut()
                .filter(|plan| plan.state == EnrollmentPlanState::WaitingQuota)
            else {
                continue;
            };
            let Some(trigger) = plan.quota_trigger.as_mut() else {
                continue;
            };
            let message = match quotas.get(trigger.rule.account_id.as_str()) {
                None => "监控账号已移除，请修改额度规则",
                Some((account, _))
                    if account.authentication_kind != "oauth"
                        || account.upstream_user_id != trigger.user_id
                        || account.upstream_account_id != trigger.workspace_id =>
                {
                    "监控账号身份已变化，请重新确认额度规则"
                }
                Some((_, quota)) => match quota
                    .as_ref()
                    .ok()
                    .and_then(|quota| weekly_used_percent(quota, now))
                {
                    None => "等待有效周额度",
                    Some(percent) if percent < f64::from(trigger.rule.used_percent) => {
                        "等待周额度达到阈值"
                    }
                    Some(_) => {
                        plan.state = EnrollmentPlanState::QuotaTriggered;
                        trigger.triggered_at = Some(now);
                        "周额度已达标，等待登录入池"
                    }
                },
            };
            // Observation text must not replace an earlier login/push outcome.
            // A failed early attempt may still latch its original quota plan.
            let update_message = entry.status == ReloginStatus::Pending && entry.message != message;
            if update_message || plan.state == EnrollmentPlanState::QuotaTriggered {
                if update_message {
                    entry.message = message.to_owned();
                }
                self.save(entry).await?;
            }
        }
        Ok(())
    }
}

fn weekly_used_percent(quota: &ProviderQuota, now: DateTime<Utc>) -> Option<f64> {
    let observed = quota.observed_at.filter(|observed| *observed <= now)?;
    let mut windows = quota.windows.iter().filter(|window| {
        window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide
            && window
                .limit_id
                .as_deref()
                .is_some_and(|id| id.trim().eq_ignore_ascii_case("codex"))
            && window
                .window_seconds
                .is_some_and(|seconds| (574_560..=635_040).contains(&seconds))
    });
    let window = windows.next()?;
    // Never guess between ambiguous subscription windows or borrow named buckets.
    if windows.next().is_some() {
        return None;
    }
    let max_age = chrono::Duration::seconds(i64::try_from(window.window_seconds?).ok()?);
    if observed < now - max_age || window.reset_at.is_some_and(|reset| reset <= now) {
        return None;
    }
    if window.reset_at.is_none() && observed < now - chrono::Duration::minutes(10) {
        return None;
    }
    window
        .used_percent
        .filter(|percent| percent.is_finite() && (0.0..=100.0).contains(percent))
}
