use chrono::{Duration, Utc};
use gateway_admin::model::{
    provider_credentials::{ProviderResetCredit, ProviderResetCredits},
    reset_credits::earliest_credit,
};

#[test]
fn expiry_policy_is_opt_in_and_legacy_payload_keeps_existing_behavior() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let legacy: AutoResetConfig = serde_json::from_value(serde_json::json!({
        "enabled":true,"fiveHourUsedMillis":100000,"sevenDayUsedMillis":100000
    }))
    .unwrap();
    assert!(!legacy.expiry_enabled);
    assert!(!legacy.also_on_expiry);
    assert_eq!(legacy.expiry_lead_minutes, 10);
    assert_eq!(legacy.max_weekly_remaining_percent, None);
    let now = Utc::now();
    let mut credit = card("soon", 1, "codex");
    credit.expires_at = Some(now + Duration::minutes(5));
    assert!(!legacy.expiry_due("account-a", &credit, now));
    let mut config = AutoResetConfig {
        expiry_enabled: true,
        ..legacy
    };
    assert!(config.expiry_due("account-a", &credit, now));
    credit.expires_at = Some(now);
    assert!(!config.expiry_due("account-a", &credit, now));
    credit.expires_at = None;
    assert!(!config.expiry_due("account-a", &credit, now));
    for minutes in [0, 1441, u32::MAX] {
        config.expiry_lead_minutes = minutes;
        assert!(config.validate().is_err());
    }
}

#[test]
fn weekly_condition_requires_one_fresh_account_window() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let config = AutoResetConfig {
        max_weekly_remaining_percent: Some(20),
        ..Default::default()
    };
    let now = Utc::now();
    let mut quota = automatic_quota(now, 100.0, 80.0);
    assert!(
        config
            .observation(&quota, now, now)
            .unwrap()
            .weekly_condition_met
    );
    quota.windows[1].used_percent = Some(79.99);
    assert!(
        !config
            .observation(&quota, now, now)
            .unwrap()
            .weekly_condition_met
    );
    for used in [None, Some(f64::NAN), Some(101.0), Some(-1.0)] {
        quota.windows[1].used_percent = used;
        assert!(
            !config
                .observation(&quota, now, now)
                .unwrap()
                .weekly_condition_met
        );
    }
    quota.windows[1].used_percent = Some(90.0);
    quota.windows.push(quota.windows[1].clone());
    assert!(
        !config
            .observation(&quota, now, now)
            .unwrap()
            .weekly_condition_met
    );
}

fn card(id: &str, hours: i64, kind: &str) -> ProviderResetCredit {
    ProviderResetCredit {
        id: id.into(),
        status: Some("available".into()),
        title: None,
        expires_at: Some(Utc::now() + Duration::hours(hours)),
        reset_type: Some(kind.into()),
    }
}

#[test]
fn reset_credits_earliest_valid_expiry_wins_not_upstream_order() {
    let mut inventory = ProviderResetCredits {
        available_count: 4,
        credits: vec![
            card("later", 48, "codex"),
            card("expired", -1, "codex"),
            card("soon", 1, "codex"),
            card("tomorrow", 24, "codex"),
        ],
    };
    assert_eq!(
        earliest_credit(&inventory, None, Utc::now()).unwrap().id,
        "soon"
    );
    inventory.credits[2].status = Some("redeemed".into());
    assert_eq!(
        earliest_credit(&inventory, None, Utc::now()).unwrap().id,
        "tomorrow"
    );
    inventory.available_count = 0;
    assert!(earliest_credit(&inventory, None, Utc::now()).is_err());
}

#[test]
fn reset_credits_mixed_windows_require_explicit_type() {
    let inventory = ProviderResetCredits {
        available_count: 2,
        credits: vec![card("weekly", 1, "weekly"), card("short", 2, "short")],
    };
    assert!(earliest_credit(&inventory, None, Utc::now()).is_err());
    assert_eq!(
        earliest_credit(&inventory, Some("short"), Utc::now())
            .unwrap()
            .id,
        "short"
    );
    assert!(earliest_credit(&inventory, Some("missing"), Utc::now()).is_err());
}

#[test]
fn reset_credits_missing_expiry_duplicates_and_count_only_are_not_guessed() {
    let mut inventory = ProviderResetCredits {
        available_count: 2,
        credits: vec![card("one", 1, "codex")],
    };
    inventory.credits[0].expires_at = None;
    assert!(earliest_credit(&inventory, None, Utc::now()).is_err());
    inventory.credits = vec![card("one", 1, "codex"), card("one", 2, "codex")];
    assert!(earliest_credit(&inventory, None, Utc::now()).is_err());
    inventory.credits.clear();
    assert!(earliest_credit(&inventory, None, Utc::now()).is_err());
}

fn automatic_quota(
    now: chrono::DateTime<Utc>,
    short: f64,
    long: f64,
) -> gateway_admin::model::provider_credentials::ProviderQuota {
    use gateway_admin::model::provider_credentials::*;
    ProviderQuota {
        weekly_recovery_pending: false,
        shift_usage: None,
        paused_windows: Default::default(),
        plan_type_display: None,
        plan_type: None,
        observed_at: Some(now),
        refresh_token_expires_at: None,
        credits: None,
        limit_reached: false,
        provider_data: None,
        windows: [(18_000, short), (604_800, long)]
            .into_iter()
            .map(|(seconds, used)| ProviderQuotaWindow {
                key: seconds.to_string(),
                group: "codex".into(),
                label: "fixture".into(),
                limit_id: None,
                limit_name: None,
                role: None,
                local_usage_attribution: QuotaLocalUsageAttribution::AccountWide,
                window_seconds: Some(seconds),
                used_percent: Some(used),
                reset_at: Some(now + Duration::hours(1)),
                limit_reached: false,
                local_usage: None,
                provider_data: None,
            })
            .collect(),
    }
}

#[test]
fn weekly_recovery_requires_new_weekly_evidence_not_short_window_availability() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let now = Utc::now();
    let mut config = AutoResetConfig {
        on_low_weekly_quota: true,
        max_weekly_remaining_percent: Some(10),
        ..Default::default()
    };
    let mut quota = automatic_quota(now, 100.0, 89.0);
    quota.limit_reached = true;
    quota.weekly_recovery_pending = true;
    assert!(!config.weekly_recovered(&quota, now));
    quota.weekly_recovery_pending = false;
    assert!(config.weekly_recovered(&quota, now));
    quota.windows[1].used_percent = Some(90.0);
    assert!(!config.weekly_recovered(&quota, now));
    config.on_low_weekly_quota = false;
    config.expiry_enabled = true;
    assert!(config.weekly_recovered(&quota, now));
    quota.windows[1].used_percent = Some(100.0);
    assert!(!config.weekly_recovered(&quota, now));
    quota.windows.pop();
    assert!(!config.weekly_recovered(&quota, now));
}

#[test]
fn automatic_thresholds_are_default_off_exact_and_either_window_can_trigger() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let mut config = AutoResetConfig::default();
    assert!(!config.enabled);
    assert_eq!(config.five_hour_used_millis, 100_000);
    for value in [0, 100, 12_345, 100_000] {
        config.five_hour_used_millis = value;
        assert!(config.validate().is_ok());
    }
    for value in [1, 99, 100_001, u32::MAX] {
        config.five_hour_used_millis = value;
        assert!(config.validate().is_err());
    }
    let config = AutoResetConfig {
        enabled: true,
        five_hour_used_millis: 12_345,
        seven_day_used_millis: 100_000,
        ..Default::default()
    };
    let now = Utc::now();
    let inspect = |short, long| {
        config
            .observation(&automatic_quota(now, short, long), now, now)
            .unwrap()
    };
    assert!(inspect(12.344, 99.9).triggered.is_empty());
    assert_eq!(inspect(12.345, 1.0).triggered.len(), 1);
    assert_eq!(inspect(1.0, 100.0).triggered.len(), 1);
    assert_eq!(inspect(12.345, 100.0).triggered.len(), 2);
    let config = AutoResetConfig {
        enabled: true,
        five_hour_used_millis: 0,
        seven_day_used_millis: 0,
        ..Default::default()
    };
    assert!(
        config
            .observation(&automatic_quota(now, 100.0, 100.0), now, now)
            .unwrap()
            .triggered
            .is_empty()
    );
}

#[test]
fn automatic_evidence_rejects_stale_partial_named_and_duplicate_windows() {
    use gateway_admin::model::{
        provider_credentials::QuotaLocalUsageAttribution, reset_credits::AutoResetConfig,
    };
    let config = AutoResetConfig {
        enabled: true,
        ..Default::default()
    };
    let now = Utc::now();
    let mut quota = automatic_quota(now, 100.0, 0.0);
    quota.observed_at = Some(now - Duration::seconds(1));
    assert!(config.observation(&quota, now, now).is_err());
    quota.observed_at = Some(now + Duration::seconds(1));
    assert!(config.observation(&quota, now, now).is_err());
    quota.observed_at = Some(now);
    quota.windows[0].local_usage_attribution = QuotaLocalUsageAttribution::Unavailable;
    let evidence = config.observation(&quota, now, now).unwrap();
    assert!(evidence.triggered.is_empty());
    assert!(
        !evidence.all_below,
        "missing window cannot rearm consumption"
    );
    quota.windows[0].local_usage_attribution = QuotaLocalUsageAttribution::AccountWide;
    quota.windows.push(quota.windows[0].clone());
    assert!(
        config
            .observation(&quota, now, now)
            .unwrap()
            .triggered
            .is_empty()
    );
    quota.windows.pop();
    for used in [f64::NAN, f64::INFINITY, -1.0] {
        quota.windows[0].used_percent = Some(used);
        assert!(
            config
                .observation(&quota, now, now)
                .unwrap()
                .triggered
                .is_empty()
        );
    }
    quota.windows[0].used_percent = Some(100.0);
    quota.windows[0].reset_at = None;
    assert!(
        config
            .observation(&quota, now, now)
            .unwrap()
            .triggered
            .is_empty()
    );
    quota.windows[0].reset_at = Some(now);
    assert!(
        config
            .observation(&quota, now, now)
            .unwrap()
            .triggered
            .is_empty()
    );
}

#[test]
fn legacy_expiry_rechecks_cached_card_even_below_both_usage_thresholds() {
    use gateway_admin::model::reset_credits::{
        AutoResetCheck, AutoResetConfig, AutoResetInventory, AutoResetPolicy,
    };
    let config = AutoResetConfig {
        enabled: true,
        expiry_enabled: true,
        ..Default::default()
    };
    let credit = card("cached", 1, "codex");
    let due = config.planned_consumption("account-a", &credit).unwrap();
    let now = due - Duration::seconds(1);
    let quota = config
        .observation(&automatic_quota(now, 25.0, 50.0), now, now)
        .unwrap();
    assert!(quota.triggered.is_empty());
    let mut check = AutoResetCheck {
        policy: AutoResetPolicy {
            account_id: "account-a".into(),
            revision: 1,
            config,
            checked_at: None,
            next_consume_at: None,
            message: None,
        },
        claim_id: uuid::Uuid::new_v4(),
        recovery_check_at: None,
        cached_recovery_at: None,
        started_at: now,
        inventory: Some(AutoResetInventory {
            checked_at: now - Duration::minutes(5),
            credit: Some(credit),
        }),
    };
    assert!(!check.needs_inventory_after_quota(now, Some(&quota)));
    assert!(check.needs_inventory_after_quota(due, Some(&quota)));
    check.policy.config.expiry_enabled = false;
    assert!(!check.needs_inventory_after_quota(due, Some(&quota)));
    check.policy.config.on_low_weekly_quota = true;
    check.recovery_check_at = Some(now);
    assert!(!check.needs_inventory_after_quota(due, Some(&quota)));
    check.policy.config.also_on_expiry = true;
    assert!(check.needs_inventory_after_quota(due, None));
}

#[test]
fn mixed_expiry_bounds_weekly_refresh_even_when_the_deadline_has_just_passed() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let now = Utc::now();
    let credit = card("expiring", 1, "codex");
    let mut config = AutoResetConfig {
        enabled: true,
        expiry_enabled: true,
        on_low_weekly_quota: true,
        ..Default::default()
    };
    assert_eq!(config.quota_refresh_budget("account-a", &credit, now), None);
    config.also_on_expiry = true;
    let due = config.planned_consumption("account-a", &credit).unwrap();
    assert_eq!(
        config.quota_refresh_budget("account-a", &credit, now),
        Some((due - now).to_std().unwrap())
    );
    for at in [due, due + Duration::microseconds(1)] {
        assert_eq!(
            config.quota_refresh_budget("account-a", &credit, at),
            Some(std::time::Duration::ZERO)
        );
    }
    assert_eq!(
        config.quota_refresh_budget("account-a", &credit, credit.expires_at.unwrap()),
        None
    );
    config.on_low_weekly_quota = false;
    assert_eq!(config.quota_refresh_budget("account-a", &credit, due), None);
}

#[test]
fn mixed_expiry_short_retry_is_only_for_failed_reads_with_a_live_card() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let mut config = AutoResetConfig {
        enabled: true,
        on_low_weekly_quota: true,
        also_on_expiry: true,
        expiry_lead_minutes: 1,
        ..Default::default()
    };
    let credit = card("expiring", 1, "codex");
    let end = credit.expires_at.unwrap();
    let planned = config.planned_consumption("account-a", &credit).unwrap();
    for failed in [true, false] {
        assert_eq!(
            config.expiry_check_at("account-a", &credit, planned - Duration::seconds(1), failed),
            Some(planned)
        );
        assert_eq!(
            config.expiry_check_at("account-a", &credit, end, failed),
            None
        );
    }
    let now = end - Duration::seconds(12);
    assert_eq!(
        config.expiry_check_at("account-a", &credit, now, true),
        Some(now + Duration::seconds(4))
    );
    assert_eq!(
        config.expiry_check_at("account-a", &credit, now, false),
        None
    );
    config.also_on_expiry = false;
    assert_eq!(
        config.expiry_check_at("account-a", &credit, now, true),
        None
    );
    config.on_low_weekly_quota = false;
    config.expiry_enabled = true;
    assert_eq!(
        config.expiry_check_at("account-a", &credit, now, true),
        None
    );
}

#[test]
fn low_weekly_mode_uses_official_remaining_boundary_and_ignores_legacy_triggers() {
    use gateway_admin::model::reset_credits::AutoResetConfig;
    let now = Utc::now();
    let mut config = AutoResetConfig {
        on_low_weekly_quota: true,
        max_weekly_remaining_percent: Some(20),
        expiry_enabled: true,
        ..Default::default()
    };
    let mut credit = card("soon", 1, "codex");
    credit.expires_at = Some(now + Duration::minutes(4));
    assert!(!config.expiry_due("account-a", &credit, now));
    config.also_on_expiry = true;
    assert!(config.expiry_due("account-a", &credit, now));
    assert!(!config.expiry_due("account-a", &credit, now + Duration::minutes(4)));
    config.also_on_expiry = false;
    for (used, expected) in [
        (0.0, false),
        (79.99, false),
        (80.0, true),
        (100.0, true),
        (101.0, true),
        (-1.0, false),
        (f64::NAN, false),
    ] {
        let quota = automatic_quota(now, 100.0, used);
        let value = config.observation(&quota, now, now).unwrap();
        assert_eq!(value.weekly_condition_met, expected);
        assert_eq!(!value.triggered.is_empty(), expected);
        assert!(!value.expiry_triggered);
    }
    config.max_weekly_remaining_percent = Some(100);
    assert!(
        !config
            .observation(&automatic_quota(now, 100.0, 0.0), now, now)
            .unwrap()
            .weekly_condition_met
    );
    config.max_weekly_remaining_percent = None;
    assert!(
        config
            .observation(&automatic_quota(now, 0.0, 100.0), now, now)
            .unwrap()
            .weekly_condition_met
    );
    let mut quota = automatic_quota(now, 100.0, 100.0);
    quota.windows[1].reset_at = Some(now);
    assert!(
        !config
            .observation(&quota, now, now)
            .unwrap()
            .weekly_condition_met
    );
}
