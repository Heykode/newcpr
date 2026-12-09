//! Persistent, observation-aligned capacity used only by the group monitor.

use chrono::{DateTime, Duration, Utc};

use super::{
    provider_credentials::{
        ProviderQuota, ProviderQuotaWindow, QuotaLocalUsageAttribution, explicit_plan_type,
    },
    quota_learning::{
        LearnedQuotaWindow, MONITOR_LEARNING_PREFIX, MONITOR_MIN_PERCENT_DELTA,
        QuotaLearningEstimate, QuotaLearningObservation, QuotaLearningSource,
    },
};

fn learning_key(window: &ProviderQuotaWindow) -> String {
    format!(
        "{MONITOR_LEARNING_PREFIX}{}",
        serde_json::json!([
            window.key,
            window.group,
            window.limit_id,
            window.role.map(|role| role.as_str()),
        ])
    )
}

fn learned_in_current_cycle(
    observation: &QuotaLearningObservation,
    estimate: &QuotaLearningEstimate,
) -> bool {
    let learned_enough = estimate.source == QuotaLearningSource::Personal
        && estimate
            .learning_progress_percent
            .is_some_and(|progress| progress.is_finite() && progress >= MONITOR_MIN_PERCENT_DELTA);
    learned_enough
        && estimate.learned_at.is_some_and(|learned_at| {
            let seconds = i64::from(observation.window_minutes).saturating_mul(60);
            observation
                .reset_at
                .checked_sub_signed(Duration::seconds(seconds))
                .is_some_and(|start| start <= learned_at && learned_at <= observation.observed_at)
        })
}

#[must_use]
pub fn monitor_learning_observations(
    account_id: &str,
    provider_kind: &str,
    account_plan: Option<&str>,
    quota: &ProviderQuota,
    now: DateTime<Utc>,
) -> Vec<QuotaLearningObservation> {
    let Some(plan) =
        explicit_plan_type(account_plan).or_else(|| explicit_plan_type(quota.plan_type.as_deref()))
    else {
        return Vec::new();
    };
    let Some(observed_at) = quota.observed_at.filter(|observed| *observed <= now) else {
        return Vec::new();
    };
    quota
        .windows
        .iter()
        .filter(|window| window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide)
        .filter_map(|window| {
            let seconds = window
                .window_seconds
                .filter(|seconds| *seconds > 0 && *seconds <= 32 * 86_400 && seconds % 60 == 0)?;
            let reset_at = window.reset_at.filter(|reset| *reset > now)?;
            let start = reset_at.checked_sub_signed(Duration::seconds(seconds as i64))?;
            let percent = window
                .used_percent
                .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))?;
            // Reset times have whole-second precision; tolerate only that rounding gap.
            if observed_at < start - Duration::seconds(1) || observed_at >= reset_at {
                return None;
            }
            Some(QuotaLearningObservation {
                account_id: account_id.to_owned(),
                provider_kind: provider_kind.to_owned(),
                plan_type: plan.trim().to_ascii_lowercase(),
                window_key: learning_key(window),
                window_minutes: (seconds / 60) as i32,
                used_percent: percent,
                reset_at,
                observed_at,
                observed_cost_usd: None,
            })
        })
        .collect()
}

#[must_use]
pub fn monitor_learned_windows(
    quota: &ProviderQuota,
    observations: &[QuotaLearningObservation],
    estimates: &[QuotaLearningEstimate],
) -> Vec<LearnedQuotaWindow> {
    let selected = quota
        .windows
        .iter()
        .filter(|window| window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide)
        .filter_map(|window| {
            let key = learning_key(window);
            let observation = observations.iter().find(|observation| {
                observation.window_key == key
                    && window.window_seconds == Some(observation.window_minutes as u64 * 60)
            })?;
            let estimate = estimates.iter().find(|estimate| {
                estimate.account_id == observation.account_id
                    && estimate.window_key == observation.window_key
                    && estimate.window_minutes == observation.window_minutes
            })?;
            let limit = estimate
                .effective_limit_usd
                .filter(|value| value.is_finite() && *value > 0.0)?;
            Some((observation, estimate, limit))
        })
        .max_by(|(left, left_estimate, _), (right, right_estimate, _)| {
            let personal =
                |estimate: &QuotaLearningEstimate| estimate.source == QuotaLearningSource::Personal;
            let progress = |estimate: &QuotaLearningEstimate| {
                estimate
                    .learning_progress_percent
                    .filter(|value| value.is_finite() && *value >= MONITOR_MIN_PERCENT_DELTA)
                    .unwrap_or(0.0)
            };
            let left_current_cycle = learned_in_current_cycle(left, left_estimate);
            let right_current_cycle = learned_in_current_cycle(right, right_estimate);
            personal(left_estimate)
                .cmp(&personal(right_estimate))
                .then_with(|| left_current_cycle.cmp(&right_current_cycle))
                .then_with(|| {
                    if left_current_cycle && right_current_cycle {
                        progress(left_estimate).total_cmp(&progress(right_estimate))
                    } else if personal(left_estimate) {
                        // When neither personal estimate was learned in this
                        // cycle, carry forward the most recently learned one.
                        left_estimate.learned_at.cmp(&right_estimate.learned_at)
                    } else {
                        left.used_percent.total_cmp(&right.used_percent)
                    }
                })
                .then_with(|| right.window_minutes.cmp(&left.window_minutes))
                .then_with(|| right.window_key.cmp(&left.window_key))
        });
    if let Some((observation, estimate, limit)) = selected {
        // Only this window defines the current stage's balance and reset time.
        // An unlearned companion window must not hide a valid selected estimate.
        return vec![LearnedQuotaWindow {
            remaining_usd: Some((limit * (1.0 - observation.used_percent / 100.0)).max(0.0)),
            reset_at: Some(observation.reset_at),
            low_sample: estimate.sample_count < 3,
        }];
    }
    if quota
        .windows
        .iter()
        .any(|window| window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide)
    {
        vec![LearnedQuotaWindow {
            remaining_usd: None,
            reset_at: None,
            low_sample: false,
        }]
    } else {
        Vec::new()
    }
}
