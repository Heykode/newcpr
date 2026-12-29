//! Passive observations only. The monitored account never supplies the standby's settings.
use super::*;
use crate::model::provider_credentials::{
    ProviderQuota, ProviderQuotaReadRequest, QuotaLocalUsageAttribution,
};
use EnrollmentCondition::*;
use std::collections::BTreeSet;

fn waiting_trigger(entry: &ReloginEntry) -> Option<&EnrollmentQuotaTrigger> {
    entry
        .enrollment_plan
        .as_ref()
        .filter(|plan| plan.state == EnrollmentPlanState::WaitingQuota)?
        .quota_trigger
        .as_ref()
}

enum RecoveryEvidence<'a> {
    Confirmed(EnrollmentCondition),
    MissingWorkspace(&'a ReloginAttempt),
}

fn missing_workspace(attempt: &ReloginAttempt) -> bool {
    attempt.source == ReloginAttemptSource::Automatic
        && attempt.operation.is_none()
        && attempt.result == ReloginAttemptResult::Failed
        && attempt.push_result == ReloginPushResult::NotRequested
        && !attempt.effect_unconfirmed
        && !attempt.authentication_rejected
        && attempt.finished_at.is_some_and(|end| end >= attempt.started_at)
        // Pre-marker history recorded only this exact, provider-owned static message.
        && attempt.workspace_missing.unwrap_or(
            attempt.message == "工作区目录未返回原工作区，请核对最新工作区列表",
        )
}

fn failed_recovery<'a>(
    entry: &'a ReloginEntry,
    account: &AccountRecord,
    settings: &ReloginSettings,
) -> Option<RecoveryEvidence<'a>> {
    let target = entry.attempted_target.as_ref()?;
    let attempt = entry.last_attempt.as_ref()?;
    if entry.status != ReloginStatus::Failed
        || entry.workspace_mode != ReloginWorkspaceMode::Original
        || entry.synced_at.is_some()
        || entry.credential.is_some()
        || entry.maintenance.blocks_login()
        || !target.matches_account(account)
        || entry.target.as_ref() != Some(target)
        || attempt.operation.is_some()
        || attempt.account_id.as_ref() != Some(&target.account_id)
        || attempt.workspace_id.as_ref() != Some(&target.workspace_id)
        || attempt.result != ReloginAttemptResult::Failed
        || attempt.push_result != ReloginPushResult::NotRequested
        || attempt.finished_at.is_none()
    {
        return None;
    }
    match entry.automatic_stop_reason() {
        Some(ReloginStopReason::AccountBanned) => Some(RecoveryEvidence::Confirmed(AccountBanned)),
        Some(ReloginStopReason::WorkspaceUnavailable) => {
            Some(RecoveryEvidence::Confirmed(WorkspaceUnavailable))
        }
        None if worker::needs_relogin(account)
            && entry.automatic
            && !entry.maintenance.login_paused
            && attempt.source == ReloginAttemptSource::Automatic
            && entry.automatic_attempts > settings.max_retries =>
        {
            if attempt.authentication_rejected {
                Some(RecoveryEvidence::Confirmed(RecoveryFailed))
            } else if entry.automatic_attempts >= 2 && missing_workspace(attempt) {
                Some(RecoveryEvidence::MissingWorkspace(attempt))
            } else {
                None
            }
        }
        None => None,
    }
}

fn observed(
    trigger: &EnrollmentQuotaTrigger,
    account: &AccountRecord,
    weekly: Option<f64>,
    probe: Option<&EnrollmentProbe>,
    failure: Option<EnrollmentCondition>,
    now: DateTime<Utc>,
) -> Option<EnrollmentCondition> {
    let selected = &trigger.rule.conditions;
    if selected.contains(&AccountBanned) && account.credential_state == CredentialState::Banned {
        return Some(AccountBanned);
    }
    if let Some(reason) = failure.filter(|reason| selected.contains(reason)) {
        return Some(reason);
    }
    if selected.contains(&QualityAbnormal)
        && let (Some(start), Some(armed)) =
            (probe.and_then(|p| p.last_abnormal_start), trigger.armed_at)
        && start >= armed
        && start <= now
    {
        return Some(QualityAbnormal);
    }
    weekly
        .zip(trigger.rule.used_percent)
        .filter(|(used, threshold)| *used >= f64::from(*threshold))
        .map(|_| WeeklyQuota)
}

impl DefaultReloginService {
    pub(super) async fn observe_enrollment_conditions(
        &self,
        entries: &mut [ReloginEntry],
        pool: &[AccountRecord],
        settings: &ReloginSettings,
        shutdown: &CancellationToken,
    ) -> Result<(), AdminError> {
        let mut ids = BTreeSet::new();
        let mut weekly_ids = BTreeSet::new();
        let mut probe_ids = BTreeSet::new();
        let mut workspace_ids = BTreeSet::new();
        for trigger in entries.iter().filter_map(waiting_trigger) {
            let rule = &trigger.rule;
            ids.insert(rule.account_id.as_str());
            if rule.used_percent.is_some() {
                weekly_ids.insert(rule.account_id.as_str());
            }
            if rule.conditions.contains(&QualityAbnormal) {
                probe_ids.insert(rule.account_id.as_str());
            }
            if rule.conditions.contains(&WorkspaceUnavailable) {
                workspace_ids.insert(rule.account_id.as_str());
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let accounts: BTreeMap<_, _> = pool
            .iter()
            .filter(|account| ids.contains(account.id.as_str()))
            .map(|account| (account.id.as_str(), account))
            .collect();
        let mut failures = BTreeMap::new();
        let mut missing = BTreeMap::new();
        for entry in entries.iter() {
            let Some(target) = &entry.attempted_target else {
                continue;
            };
            let Some(&account) = accounts.get(target.account_id.as_str()) else {
                continue;
            };
            let id = account.id.as_str();
            match failed_recovery(entry, account, settings) {
                Some(RecoveryEvidence::Confirmed(reason)) => {
                    failures.insert(id, reason);
                }
                Some(RecoveryEvidence::MissingWorkspace(attempt)) if workspace_ids.contains(id) => {
                    missing.insert(entry.id.as_str(), (id, attempt));
                }
                _ => {}
            }
        }
        if !missing.is_empty() {
            let cursors = missing
                .iter()
                .map(|(&entry, (_, attempt))| (entry.to_owned(), attempt.id.clone()))
                .collect();
            // Never skip a different failure to find two matches. History outages must
            // not block unrelated triggers or turn a single miss into a denial.
            if let Ok(previous) = self.store()?.previous_attempts(&cursors).await {
                for (entry, (id, current)) in missing {
                    if let Some(prior) = previous.get(entry)
                        && missing_workspace(prior)
                        && prior.account_id == current.account_id
                        && prior.workspace_id == current.workspace_id
                        && prior.id != current.id
                        && prior
                            .finished_at
                            .is_some_and(|end| end <= current.started_at)
                    {
                        failures.insert(id, WorkspaceUnavailable);
                    }
                }
            }
        }
        let requests: Vec<_> = weekly_ids
            .into_iter()
            .filter_map(|id| accounts.get(id).copied())
            .map(|account| ProviderQuotaReadRequest {
                account,
                rolling_usage: None,
                for_settings: false,
            })
            .collect();
        // OpenAI's read_quotas batches the stored snapshots; no upstream refresh.
        let observations = if requests.is_empty() {
            Vec::new()
        } else {
            self.provider.read_quotas(&requests).await
        };
        // Match runs against the same identity snapshot used to evaluate the plan.
        let monitors: BTreeMap<_, _> = probe_ids
            .into_iter()
            .filter_map(|id| Some((id.to_owned(), accounts.get(id)?.monitor_binding())))
            .collect();
        let probes = if monitors.is_empty() {
            Some(BTreeMap::new())
        } else {
            // An unavailable quality store must not block unrelated queue work.
            self.store()?.enrollment_probes(&monitors).await.ok()
        };
        let now = Utc::now();
        let quotas: BTreeMap<_, _> = requests
            .iter()
            .zip(observations)
            .filter_map(|(request, quota)| {
                Some((
                    request.account.id.as_str(),
                    weekly_used_percent(&quota.ok()?, now)?,
                ))
            })
            .collect();
        for entry in entries {
            if shutdown.is_cancelled() {
                break;
            }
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
            let id = trigger.rule.account_id.as_str();
            let weekly = quotas.get(id).copied();
            let probe = probes.as_ref().and_then(|map| map.get(id));
            let message = match accounts.get(id) {
                None => "监控账号已移除，请重新选择",
                Some(account) if !trigger.matches_monitor(account) => {
                    "监控账号身份已变化，请重新确认规则"
                }
                Some(account) => {
                    if let Some(reason) = observed(
                        trigger,
                        account,
                        weekly,
                        probe,
                        failures.get(id).copied(),
                        now,
                    ) {
                        plan.state = EnrollmentPlanState::QuotaTriggered;
                        trigger.triggered_at = Some(now);
                        trigger.reason = Some(reason);
                        "已触发，等待登录入池"
                    } else if trigger.rule.conditions.contains(&QualityAbnormal) && probes.is_none()
                    {
                        "状态探针读取失败，等待重试"
                    } else if trigger.rule.conditions.contains(&QualityAbnormal) && probe.is_none()
                    {
                        "监控账号未配置状态探针"
                    } else if trigger.rule.conditions.contains(&QualityAbnormal)
                        && probe.is_some_and(|p| !p.enabled)
                    {
                        "监控账号的状态探针已暂停"
                    } else if trigger.rule.used_percent.is_some() && weekly.is_none() {
                        "等待有效周额度"
                    } else if trigger.rule.conditions.is_empty() {
                        "等待周额度达到阈值"
                    } else {
                        "等待触发条件"
                    }
                }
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
