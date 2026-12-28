use super::*;
use gateway_admin::model::provider_credentials::{
    ProviderQuota, ProviderQuotaWindow, ProviderQuotaWindowRole, QuotaLocalUsageAttribution,
};

fn monitored() -> AccountRecord {
    let mut account = account_record("openai");
    account.id = "acct_monitor".into();
    account.email = Some("monitor@example.invalid".into());
    account
}

fn quota(percent: f64) -> ProviderQuota {
    ProviderQuota {
        observed_at: Some(Utc::now()),
        windows: vec![ProviderQuotaWindow {
            key: "codex:604800s".into(),
            group: "shortTerm".into(),
            label: "Weekly".into(),
            limit_id: Some("codex".into()),
            limit_name: None,
            // A weekly bucket can occupy primary; slot is not period.
            role: Some(ProviderQuotaWindowRole::Primary),
            local_usage_attribution: QuotaLocalUsageAttribution::AccountWide,
            window_seconds: Some(604800),
            used_percent: Some(percent),
            reset_at: Some(Utc::now() + Duration::days(3)),
            limit_reached: false,
            local_usage: None,
            provider_data: None,
        }],
        ..Default::default()
    }
}

fn intent() -> ReloginEnrollment {
    let mut settings = template_config().settings().unwrap();
    settings.custom_name = Some("Quota standby".into());
    ReloginEnrollment::new(settings, None, context("quota-plan-test")).unwrap()
}

async fn conditions(
    h: &Harness,
    id: &str,
    percent: Option<u8>,
    conditions: Vec<EnrollmentCondition>,
) {
    h.services
        .relogin()
        .arrange(
            EnrollmentPlanCommand {
                id: id.into(),
                revision: h.row(id).await.revision,
                mode: EnrollmentPlanMode::Quota,
                when: None,
                enrollment: Some(intent()),
                template: None,
                quota_rule: Some(EnrollmentQuotaRule {
                    account_id: "acct_monitor".into(),
                    monitor_binding: None,
                    used_percent: percent,
                    conditions,
                }),
            },
            &context("condition-plan-test"),
        )
        .await
        .unwrap();
}

async fn trigger(h: &Harness, id: &str) -> EnrollmentQuotaTrigger {
    h.row(id)
        .await
        .enrollment_plan
        .unwrap()
        .quota_trigger
        .unwrap()
}

#[tokio::test]
async fn quality_condition_ignores_old_runs_deduplicates_and_latches_without_weekly_usage() {
    use EnrollmentCondition::*;
    let h = Harness::new(vec![monitored()]).await;
    let a = h.import("a@example.invalid").await;
    let b = h.import("b@example.invalid").await;
    h.store.settings.lock().unwrap().paused = true;
    let old = Utc::now() - Duration::minutes(1);
    conditions(&h, &a, None, vec![QualityAbnormal]).await;
    conditions(&h, &b, None, vec![QualityAbnormal, AccountBanned]).await;
    h.cycle().await;
    assert!(h.row(&a).await.message.contains("未配置"));
    assert_eq!(
        h.store.probe_reads.lock().unwrap().as_slice(),
        &[vec!["acct_monitor"]]
    );
    for (enabled, time) in [
        (false, old),
        (true, old),
        (true, Utc::now() + Duration::hours(1)),
    ] {
        h.store.probes.lock().unwrap().insert(
            "acct_monitor".into(),
            EnrollmentProbe {
                enabled,
                last_abnormal_start: Some(time),
            },
        );
        h.cycle().await;
        assert_eq!(trigger(&h, &a).await.triggered_at, None);
        if !enabled {
            assert!(h.row(&a).await.message.contains("已暂停"));
        }
    }
    h.store.probes.lock().unwrap().insert(
        "acct_monitor".into(),
        EnrollmentProbe {
            enabled: true,
            last_abnormal_start: Some(Utc::now()),
        },
    );
    h.cycle().await;
    let original = trigger(&h, &b).await;
    assert!(original.triggered_at.is_some());
    assert_eq!(original.reason, Some(QualityAbnormal));
    assert_eq!(trigger(&h, &a).await.reason, Some(QualityAbnormal));
    assert!(h.provider.quota_requests().is_empty());
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    h.store.probes.lock().unwrap().clear();
    conditions(&h, &b, None, vec![AccountBanned, QualityAbnormal]).await;
    assert_eq!(trigger(&h, &b).await.triggered_at, original.triggered_at);
    assert_eq!(
        h.row(&b).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::QuotaTriggered
    );
    conditions(&h, &b, None, vec![AccountBanned]).await;
    assert_eq!(trigger(&h, &b).await.triggered_at, None);
    let list = h.services.relogin().list().await.unwrap();
    let row = list.items.iter().find(|row| row.id == a).unwrap();
    let view = serde_json::to_value(row.enrollment_plan.as_ref().unwrap()).unwrap();
    assert_eq!(view["quotaTriggerReason"], "quality_abnormal");
    assert!(view.get("armedAt").is_none());
    assert!(view["quotaRule"].get("usedPercent").is_none());
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    h.cycle().await;
    assert_eq!(
        h.accounts.import_settings(),
        vec![Some(intent().settings().unwrap())]
    );
    assert_eq!(trigger(&h, &a).await.reason, Some(QualityAbnormal));
}

#[tokio::test]
async fn condition_plan_does_not_treat_pauses_invalid_routes_or_expiry_alone_as_terminal() {
    use EnrollmentCondition::*;
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    let legacy = h.import("legacy@example.invalid").await;
    arrange(&h, &legacy, EnrollmentPlanMode::Quota)
        .await
        .unwrap();
    conditions(
        &h,
        &id,
        Some(95),
        vec![RecoveryFailed, AccountBanned, WorkspaceUnavailable],
    )
    .await;
    h.provider.set_quota(quota(50.0));
    h.store.settings.lock().unwrap().paused = true;
    for (state, reason) in [
        (CredentialState::Ready, None),
        (
            CredentialState::Invalid,
            Some(AccountErrorReason::CredentialInvalid),
        ),
        (
            CredentialState::Expired,
            Some(AccountErrorReason::AccessTokenExpired),
        ),
        (
            CredentialState::Expired,
            Some(AccountErrorReason::CredentialExpired),
        ),
    ] {
        let mut monitor = monitored();
        monitor.enabled = state != CredentialState::Ready;
        monitor.credential_state = state;
        monitor.last_error_reason = reason;
        h.accounts.set_accounts(vec![monitor]);
        h.cycle().await;
        assert_eq!(trigger(&h, &id).await.reason, None);
    }
    let mut banned = monitored();
    banned.credential_state = CredentialState::Banned;
    banned.last_error_reason = Some(AccountErrorReason::AccountBanned);
    let mut wrong = banned.clone();
    wrong.upstream_account_id = Some("different".into());
    h.accounts.set_accounts(vec![wrong]);
    h.cycle().await;
    assert_eq!(trigger(&h, &id).await.reason, None);
    h.accounts.set_accounts(vec![banned]);
    h.cycle().await;
    assert_eq!(trigger(&h, &id).await.reason, Some(AccountBanned));
    assert_eq!(trigger(&h, &legacy).await.reason, None);
    assert!(h.store.probe_reads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn monitored_recovery_requires_current_target_and_definitive_failure() {
    use EnrollmentCondition::*;
    use gateway_admin::ports::provider::ProviderAdminError;
    for (stop, rejected, expected) in [
        (
            Some(ReloginStopReason::AccountBanned),
            false,
            Some(AccountBanned),
        ),
        (
            Some(ReloginStopReason::WorkspaceUnavailable),
            false,
            Some(WorkspaceUnavailable),
        ),
        (None, false, None),
        (None, true, Some(RecoveryFailed)),
    ] {
        let mut monitor = account(true);
        monitor.id = "acct_monitor".into();
        monitor.email = Some("monitor@example.invalid".into());
        let h = Harness::new(vec![monitor.clone()]).await;
        let original = h.import("monitor@example.invalid").await;
        let standby = h.import("standby@example.invalid").await;
        conditions(
            &h,
            &standby,
            None,
            vec![RecoveryFailed, WorkspaceUnavailable, AccountBanned],
        )
        .await;
        h.store.settings.lock().unwrap().max_retries = u32::from(rejected);
        let mut error = ProviderAdminError::new(ProviderAdminErrorKind::Unavailable);
        if let Some(reason) = stop {
            error = error.with_relogin_stop_reason(reason);
        } else if rejected {
            error = error.with_authentication_rejected();
        }
        *h.provider.relogin_error.lock().unwrap() = Some(error);
        h.cycle().await;
        if rejected {
            h.cycle().await;
            assert_eq!(trigger(&h, &standby).await.reason, None, "still retrying");
            h.store
                .rows
                .lock()
                .unwrap()
                .get_mut(&original)
                .unwrap()
                .next_attempt_at = None;
            h.cycle().await;
        }
        assert_eq!(h.row(&original).await.status, ReloginStatus::Failed);
        h.store.settings.lock().unwrap().paused = true;
        let mut replaced = monitor.clone();
        replaced.credential_revision = revision(2);
        replaced.turn_state_binding_revision = revision(2);
        h.accounts.set_accounts(vec![replaced]);
        // The first observation may already have happened in the settlement cycle.
        conditions(
            &h,
            &standby,
            Some(95),
            vec![RecoveryFailed, WorkspaceUnavailable, AccountBanned],
        )
        .await;
        h.cycle().await;
        assert_eq!(trigger(&h, &standby).await.reason, None);
        h.accounts.set_accounts(vec![monitor]);
        h.cycle().await;
        assert_eq!(trigger(&h, &standby).await.reason, expected);
        assert_eq!(h.row(&original).await.stop_reason, stop);
        assert!(h.accounts.import_settings().is_empty());
    }
}

fn expired_monitor() -> AccountRecord {
    let mut monitor = account(true);
    monitor.id = "acct_monitor".into();
    monitor.email = Some("monitor@example.invalid".into());
    monitor
}

async fn workspace_plan(retries: u32) -> (Harness, String, String) {
    let h = Harness::new(vec![expired_monitor()]).await;
    let original = h.import("monitor@example.invalid").await;
    let standby = h.import("test@example.invalid").await;
    conditions(
        &h,
        &standby,
        Some(95),
        vec![EnrollmentCondition::WorkspaceUnavailable],
    )
    .await;
    h.provider.set_quota(quota(59.0));
    h.store.settings.lock().unwrap().max_retries = retries;
    (h, original, standby)
}

fn expire_retry_delay(h: &Harness, id: &str) {
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(id)
        .unwrap()
        .next_attempt_at = None;
}

#[tokio::test]
async fn consecutive_missing_workspaces_latch_existing_plans_after_retry_exhaustion() {
    use EnrollmentCondition::*;
    use gateway_admin::ports::provider::ProviderAdminError;
    let (h, original, standby) = workspace_plan(1).await;
    let other = h.import("other@example.invalid").await;
    conditions(&h, &other, None, vec![RecoveryFailed]).await;
    *h.provider.relogin_error.lock().unwrap() = Some(
        ProviderAdminError::new(ProviderAdminErrorKind::Unavailable)
            .with_public_message("工作区目录未返回原工作区，请核对最新工作区列表"),
    );
    h.cycle().await;
    h.cycle().await;
    assert_eq!(trigger(&h, &standby).await.reason, None);
    expire_retry_delay(&h, &original);
    h.cycle().await;
    h.store.settings.lock().unwrap().paused = true;
    let row = h.row(&original).await;
    assert_eq!(row.automatic_attempts, 2);
    assert_eq!(row.stop_reason, None);
    // A new result with the old text but explicit negative evidence is not a miss.
    h.cycle().await;
    assert_eq!(trigger(&h, &standby).await.reason, None);
    // Restore the exact shape persisted before workspaceMissing existed.
    let mut legacy = serde_json::to_value(&row).unwrap();
    legacy["last_attempt"]
        .as_object_mut()
        .unwrap()
        .remove("workspaceMissing");
    h.store
        .rows
        .lock()
        .unwrap()
        .insert(original, serde_json::from_value(legacy).unwrap());
    for attempt in h.store.history.lock().unwrap().values_mut() {
        attempt.workspace_missing = None;
    }
    h.cycle().await;
    let latched = trigger(&h, &standby).await;
    assert_eq!(latched.reason, Some(WorkspaceUnavailable));
    assert!(latched.triggered_at.is_some());
    assert_eq!(trigger(&h, &other).await.reason, None);
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 2);
    *h.provider.relogin_error.lock().unwrap() = None;
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    h.cycle().await;
    assert_eq!(
        trigger(&h, &standby).await.triggered_at,
        latched.triggered_at
    );
    assert_eq!(h.accounts.import_settings().len(), 1);
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn missing_workspace_waits_for_the_configured_budget_even_after_two_omissions() {
    use gateway_admin::ports::provider::ProviderAdminError;
    let (h, original, standby) = workspace_plan(2).await;
    *h.provider.relogin_error.lock().unwrap() =
        Some(ProviderAdminError::new(ProviderAdminErrorKind::Unavailable).with_workspace_missing());
    for count in 1..=3 {
        expire_retry_delay(&h, &original);
        h.cycle().await;
        let row = h.row(&original).await;
        assert_eq!(row.automatic_attempts, count);
        assert_eq!(row.stop_reason, None);
        h.store.settings.lock().unwrap().paused = true;
        h.cycle().await;
        assert_eq!(
            trigger(&h, &standby).await.reason,
            (count == 3).then_some(EnrollmentCondition::WorkspaceUnavailable)
        );
        h.store.settings.lock().unwrap().paused = false;
    }
    assert!(h.accounts.import_settings().is_empty());
}

#[tokio::test]
async fn missing_workspace_requires_two_adjacent_automatic_failures_on_the_current_binding() {
    use gateway_admin::ports::provider::ProviderAdminError;
    let (h, original, standby) = workspace_plan(0).await;
    let error = ProviderAdminError::new(ProviderAdminErrorKind::Unavailable);
    let missing = error.clone().with_workspace_missing();
    *h.provider.relogin_error.lock().unwrap() = Some(missing.clone());
    h.cycle().await;
    h.cycle().await;
    assert_eq!(trigger(&h, &standby).await.reason, None);
    h.store.settings.lock().unwrap().max_retries = 2;
    for failure in [error, missing] {
        *h.provider.relogin_error.lock().unwrap() = Some(failure);
        expire_retry_delay(&h, &original);
        h.cycle().await;
    }
    h.store.settings.lock().unwrap().paused = true;
    h.cycle().await;
    assert_eq!(
        trigger(&h, &standby).await.reason,
        None,
        "intervening error"
    );
    let row = h.row(&original).await;
    assert_eq!(row.automatic_attempts, 3);
    assert_eq!(
        row.last_attempt.as_ref().unwrap().workspace_missing,
        Some(true)
    );
    let mut previous = h.store.history(&original, None, 2).await.unwrap().remove(1);
    assert_eq!(previous.workspace_missing, Some(false));
    previous.workspace_missing = Some(true);
    for case in [
        "manual",
        "other",
        "uncertain",
        "pending",
        "old_binding",
        "valid",
    ] {
        let mut attempt = previous.clone();
        let mut current = expired_monitor();
        match case {
            "manual" => attempt.source = ReloginAttemptSource::AccountMenu,
            "other" => attempt.workspace_id = Some("other-workspace".into()),
            "uncertain" => attempt.effect_unconfirmed = true,
            "pending" => attempt.push_result = ReloginPushResult::Pending,
            "old_binding" => {
                current.credential_revision = revision(2);
                current.turn_state_binding_revision = revision(2);
            }
            _ => {}
        }
        h.accounts.set_accounts(vec![current]);
        h.store
            .history
            .lock()
            .unwrap()
            .insert((original.clone(), attempt.id.clone()), attempt);
        h.cycle().await;
        assert_eq!(
            trigger(&h, &standby).await.reason,
            (case == "valid").then_some(EnrollmentCondition::WorkspaceUnavailable),
            "{case}"
        );
    }
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn disabled_automatic_recovery_must_not_trigger_on_previous_rejection() {
    use gateway_admin::ports::provider::ProviderAdminError;
    let mut monitor = account(true);
    monitor.id = "acct_monitor".into();
    monitor.email = Some("monitor@example.invalid".into());
    let h = Harness::new(vec![monitor]).await;
    let original = h.import("monitor@example.invalid").await;
    let standby = h.import("standby@example.invalid").await;
    h.store.settings.lock().unwrap().max_retries = 0;
    *h.provider.relogin_error.lock().unwrap() = Some(
        ProviderAdminError::new(ProviderAdminErrorKind::Unavailable).with_authentication_rejected(),
    );
    h.cycle().await;
    let failed = h.row(&original).await;
    assert!(failed.last_attempt.unwrap().authentication_rejected);
    assert_eq!(failed.automatic_attempts, 1);
    h.services
        .relogin()
        .automatic(std::slice::from_ref(&original), false)
        .await
        .unwrap();
    h.store.settings.lock().unwrap().paused = true;
    conditions(
        &h,
        &standby,
        None,
        vec![EnrollmentCondition::RecoveryFailed],
    )
    .await;
    h.cycle().await;
    assert_eq!(trigger(&h, &standby).await.reason, None);
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
    h.services
        .relogin()
        .automatic(std::slice::from_ref(&original), true)
        .await
        .unwrap();
    let set_paused = |paused| {
        let mut rows = h.store.rows.lock().unwrap();
        rows.get_mut(&original).unwrap().maintenance.login_paused = paused;
    };
    set_paused(true);
    h.cycle().await;
    assert_eq!(trigger(&h, &standby).await.reason, None);
    set_paused(false);
    h.cycle().await;
    assert_eq!(
        trigger(&h, &standby).await.reason,
        Some(EnrollmentCondition::RecoveryFailed)
    );
}

#[tokio::test]
async fn stale_form_cannot_rebind_an_existing_plan_to_another_workspace() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("standby@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    let initial = trigger(&h, &id).await;
    let revision = h.row(&id).await.revision;
    let mut replacement = monitored();
    replacement.upstream_account_id = Some("changed-workspace".into());
    let new_binding = replacement.monitor_binding();
    h.accounts.set_accounts(vec![replacement]);
    assert!(arrange(&h, &id, EnrollmentPlanMode::Quota).await.is_err());
    assert_eq!(h.row(&id).await.revision, revision);
    assert_eq!(trigger(&h, &id).await.workspace_id, initial.workspace_id);
    for (binding, expected) in [(monitored().monitor_binding(), false), (new_binding, true)] {
        let mut rule = initial.rule.clone();
        rule.monitor_binding = Some(binding);
        let result = h
            .services
            .relogin()
            .arrange(
                EnrollmentPlanCommand {
                    id: id.clone(),
                    revision,
                    mode: EnrollmentPlanMode::Quota,
                    when: None,
                    enrollment: Some(intent()),
                    template: None,
                    quota_rule: Some(rule),
                },
                &context("confirm-monitor"),
            )
            .await;
        assert_eq!(result.is_ok(), expected);
    }
    let updated = trigger(&h, &id).await;
    assert_eq!(updated.workspace_id.as_deref(), Some("changed-workspace"));
    assert!(updated.rule.monitor_binding.is_none());
}

#[tokio::test]
async fn stale_monitor_selection_rejects_both_batch_paths_before_any_save() {
    let mut replacement = monitored();
    replacement.upstream_user_id = Some("changed-user".into());
    let h = Harness::new(vec![replacement]).await;
    let a = h.import("a@example.invalid").await;
    let b = h.import("b@example.invalid").await;
    let revisions = BTreeMap::from([
        (a.clone(), h.row(&a).await.revision),
        (b.clone(), h.row(&b).await.revision),
    ]);
    let rule = EnrollmentQuotaRule {
        account_id: "acct_monitor".into(),
        monitor_binding: Some(monitored().monitor_binding()),
        used_percent: Some(95),
        conditions: vec![EnrollmentCondition::QualityAbnormal],
    };
    let ctx = context("stale-monitor");
    let batch = BatchEnrollmentPlanCommand {
        revisions: revisions.clone(),
        mode: EnrollmentPlanMode::Quota,
        when: None,
        enrollment: Some(intent()),
        template: None,
        keep_existing_settings: true,
        quota_rule: Some(rule.clone()),
    };
    let import = ImportedEnrollmentPlanCommand {
        revisions: revisions.clone(),
        mode: EnrollmentPlanMode::Quota,
        when: None,
        enrollment: intent(),
        template: None,
        quota_rule: Some(rule),
    };
    assert!(
        h.services
            .relogin()
            .arrange_batch(batch, &ctx)
            .await
            .is_err()
    );
    assert!(
        h.services
            .relogin()
            .arrange_imports(import, &ctx)
            .await
            .is_err()
    );
    for (id, revision) in revisions {
        let row = h.row(&id).await;
        assert_eq!(row.revision, revision);
        assert!(row.enrollment_plan.is_none());
    }
}

#[tokio::test]
async fn imported_plans_ignore_probes_started_before_their_own_save() {
    let h = Harness::new(vec![monitored()]).await;
    let a = h.import("a@example.invalid").await;
    let b = h.import("b@example.invalid").await;
    let revisions = BTreeMap::from([
        (a.clone(), h.row(&a).await.revision),
        (b.clone(), h.row(&b).await.revision),
    ]);
    let command = ImportedEnrollmentPlanCommand {
        revisions,
        mode: EnrollmentPlanMode::Quota,
        when: None,
        enrollment: intent(),
        template: None,
        quota_rule: Some(EnrollmentQuotaRule {
            account_id: "acct_monitor".into(),
            monitor_binding: None,
            used_percent: None,
            conditions: vec![EnrollmentCondition::QualityAbnormal],
        }),
    };
    let results = h
        .services
        .relogin()
        .arrange_imports(command, &context("import-arming"))
        .await
        .unwrap();
    assert!(results.iter().all(|result| result.success));
    let mut rows = [h.row(&a).await, h.row(&b).await];
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let [first, last] = rows;
    let first_saved = first.updated_at;
    conditions(
        &h,
        &first.id,
        None,
        vec![EnrollmentCondition::QualityAbnormal],
    )
    .await;
    assert_eq!(trigger(&h, &first.id).await.armed_at, Some(first_saved));
    h.store.settings.lock().unwrap().paused = true;
    h.store.probes.lock().unwrap().insert(
        "acct_monitor".into(),
        EnrollmentProbe {
            enabled: true,
            last_abnormal_start: Some(first_saved),
        },
    );
    h.cycle().await;
    assert_eq!(
        trigger(&h, &first.id).await.reason,
        Some(EnrollmentCondition::QualityAbnormal)
    );
    assert_eq!(trigger(&h, &last.id).await.reason, None);
    h.store
        .probes
        .lock()
        .unwrap()
        .get_mut("acct_monitor")
        .unwrap()
        .last_abnormal_start = Some(Utc::now());
    h.cycle().await;
    assert_eq!(
        trigger(&h, &last.id).await.reason,
        Some(EnrollmentCondition::QualityAbnormal)
    );
}

async fn arrange(
    h: &Harness,
    id: &str,
    mode: EnrollmentPlanMode,
) -> Result<(), gateway_admin::model::AdminError> {
    h.services
        .relogin()
        .arrange(
            EnrollmentPlanCommand {
                id: id.into(),
                revision: h.row(id).await.revision,
                mode,
                when: None,
                enrollment: Some(intent()),
                template: None,
                quota_rule: (mode == EnrollmentPlanMode::Quota).then(|| EnrollmentQuotaRule {
                    account_id: "acct_monitor".into(),
                    monitor_binding: None,
                    used_percent: Some(80),
                    conditions: vec![],
                }),
            },
            &context("quota-plan-test"),
        )
        .await
}

#[tokio::test]
async fn quota_plan_waits_then_enrolls_once_at_threshold_without_refreshing_or_changing_monitor() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.provider.set_quota(quota(79.99));
    h.cycle().await;
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::WaitingQuota
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    h.provider.set_quota(quota(80.0));
    h.cycle().await;
    let row = h.row(&id).await;
    let plan = row.enrollment_plan.unwrap();
    assert_eq!(plan.state, EnrollmentPlanState::Done);
    assert!(plan.quota_trigger.unwrap().triggered_at.is_some());
    assert_eq!(
        h.accounts.import_settings(),
        vec![Some(intent().settings().unwrap())]
    );
    h.cycle().await;
    assert_eq!(h.accounts.import_settings().len(), 1);
    assert!(
        h.provider
            .quota_requests()
            .iter()
            .all(|request| !request.refresh && request.account_id.as_str() == "acct_monitor")
    );
}

#[tokio::test]
async fn quota_plan_latches_while_paused_and_survives_reset_and_reload() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.store.settings.lock().unwrap().paused = true;
    h.provider.set_quota(quota(90.0));
    h.cycle().await;
    let row = h.row(&id).await;
    assert_eq!(
        row.enrollment_plan.as_ref().unwrap().state,
        EnrollmentPlanState::QuotaTriggered
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    let persisted = serde_json::to_value(&row).unwrap();
    h.store
        .rows
        .lock()
        .unwrap()
        .insert(id.clone(), serde_json::from_value(persisted).unwrap());
    h.provider.set_quota(quota(0.0));
    h.store.settings.lock().unwrap().paused = false;
    // Rebuild the service and worker with no shared in-memory gate or scheduler state.
    let mut bundle = AdminHarness::new()
        .accounts(h.accounts.clone())
        .provider(h.provider.clone())
        .relogin(h.store.clone())
        .build_bundle()
        .await;
    let restarted = bundle
        .take_worker_contributions()
        .into_iter()
        .find_map(|contribution| {
            if let WorkerContribution::Registration(registration) = contribution
                && registration.id
                    == WorkerId::try_new(WorkerKind::OAuthRefresh, "admin_relogin").unwrap()
                && let WorkerRunnable::Scheduled { task, .. } = registration.runnable
            {
                Some(task)
            } else {
                None
            }
        })
        .unwrap();
    restarted.run_cycle(cycle_context()).await.unwrap();
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::Done
    );
    restarted.run_cycle(cycle_context()).await.unwrap();
    assert_eq!(h.accounts.import_settings().len(), 1);
}

#[tokio::test]
async fn quota_plan_rejects_unknown_expired_named_ambiguous_and_short_windows() {
    let mut samples = vec![ProviderQuota::default()];
    for case in 0..12 {
        let mut sample = quota(100.0);
        match case {
            0 => sample.windows[0].window_seconds = Some(18000),
            1 => sample.windows[0].limit_id = Some("images".into()),
            2 => {
                sample.windows[0].local_usage_attribution = QuotaLocalUsageAttribution::Unavailable
            }
            3 => sample.windows[0].reset_at = Some(Utc::now() - Duration::seconds(1)),
            4 => sample.windows[0].used_percent = None,
            5 => sample.windows[0].used_percent = Some(f64::NAN),
            6 => sample.windows[0].used_percent = Some(101.0),
            7 => sample.windows.push(sample.windows[0].clone()),
            8 => sample.observed_at = None,
            9 => sample.observed_at = Some(Utc::now() + Duration::hours(1)),
            10 => {
                sample.windows[0].reset_at = None;
                sample.observed_at = Some(Utc::now() - Duration::minutes(11));
            }
            11 => sample.observed_at = Some(Utc::now() - Duration::days(8)),
            _ => unreachable!(),
        }
        samples.push(sample);
    }
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    for sample in samples {
        h.provider.set_quota(sample);
        h.cycle().await;
        let row = h.row(&id).await;
        assert_eq!(
            row.enrollment_plan.unwrap().state,
            EnrollmentPlanState::WaitingQuota
        );
        assert_eq!(row.message, "等待有效周额度");
    }
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    let mut valid = quota(80.0);
    valid.windows[0].reset_at = None;
    h.provider.set_quota(valid);
    h.cycle().await;
    assert_eq!(h.accounts.import_settings().len(), 1);
}

#[tokio::test]
async fn quota_plan_binds_identity_but_allows_credential_rotation_and_disabled_monitor() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.provider.set_quota(quota(100.0));
    h.accounts.set_accounts(vec![]);
    h.cycle().await;
    assert!(h.row(&id).await.message.contains("已移除"));
    let mut changed = monitored();
    changed.upstream_user_id = Some("another-user".into());
    h.accounts.set_accounts(vec![changed]);
    h.cycle().await;
    assert!(h.row(&id).await.message.contains("身份已变化"));
    let mut rotated = monitored();
    rotated.credential_revision = revision(10);
    rotated.enabled = false;
    h.accounts.set_accounts(vec![rotated]);
    h.cycle().await;
    assert_eq!(h.accounts.import_settings().len(), 1);
}

#[tokio::test]
async fn quota_plan_cancel_is_cas_fenced_and_can_be_replaced_or_executed_early() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    let stale = h.row(&id).await.revision;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    assert!(
        h.services
            .relogin()
            .arrange(
                EnrollmentPlanCommand {
                    id: id.clone(),
                    revision: stale,
                    mode: EnrollmentPlanMode::Cancel,
                    when: None,
                    enrollment: None,
                    template: None,
                    quota_rule: None,
                },
                &context("stale-rule")
            )
            .await
            .is_err()
    );
    h.store.settings.lock().unwrap().paused = true;
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    arrange(&h, &id, EnrollmentPlanMode::Cancel).await.unwrap();
    let plan = h.row(&id).await.enrollment_plan.unwrap();
    assert_eq!(plan.state, EnrollmentPlanState::Draft);
    assert!(plan.quota_trigger.is_none());
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    assert!(h.accounts.import_settings().is_empty());
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.provider.set_quota(quota(0.0));
    arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
    h.cycle().await;
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::CompletedEarly
    );
    h.accounts.set_accounts(vec![monitored()]);
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    assert_eq!(h.accounts.import_settings().len(), 1);
}

#[tokio::test]
async fn quota_plan_batch_deduplicates_monitor_reads_and_honors_login_concurrency() {
    let h = Harness::new(vec![monitored()]).await;
    let a = h.import("a@example.invalid").await;
    let b = h.import("b@example.invalid").await;
    let revisions = BTreeMap::from([
        (a.clone(), h.row(&a).await.revision),
        (b.clone(), h.row(&b).await.revision),
    ]);
    let results = h
        .services
        .relogin()
        .arrange_imports(
            ImportedEnrollmentPlanCommand {
                revisions,
                mode: EnrollmentPlanMode::Quota,
                when: None,
                enrollment: intent(),
                template: None,
                quota_rule: Some(EnrollmentQuotaRule {
                    account_id: "acct_monitor".into(),
                    monitor_binding: None,
                    used_percent: Some(80),
                    conditions: vec![],
                }),
            },
            &context("batch-rule"),
        )
        .await
        .unwrap();
    assert!(results.iter().all(|result| result.success));
    h.store.settings.lock().unwrap().paused = true;
    h.provider.set_quota(quota(80.0));
    h.cycle().await;
    assert_eq!(h.provider.quota_requests().len(), 1);
    for id in [&a, &b] {
        assert_eq!(
            h.row(id).await.enrollment_plan.unwrap().state,
            EnrollmentPlanState::QuotaTriggered
        );
    }
    // The fake provider returns one identity, so only check the common queue cap here.
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    assert!(h.provider.relogin_peak.load(Ordering::SeqCst) <= 1);
}

#[tokio::test]
async fn quota_plan_validates_rule_without_requiring_an_existing_quota_observation() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    for (mode, rule) in [
        (EnrollmentPlanMode::Quota, None),
        (
            EnrollmentPlanMode::Quota,
            Some(EnrollmentQuotaRule {
                account_id: "acct_monitor".into(),
                monitor_binding: None,
                used_percent: Some(0),
                conditions: vec![],
            }),
        ),
        (
            EnrollmentPlanMode::Quota,
            Some(EnrollmentQuotaRule {
                account_id: "acct_missing".into(),
                monitor_binding: None,
                used_percent: Some(80),
                conditions: vec![],
            }),
        ),
        (
            EnrollmentPlanMode::Draft,
            Some(EnrollmentQuotaRule {
                account_id: "acct_monitor".into(),
                monitor_binding: None,
                used_percent: Some(80),
                conditions: vec![],
            }),
        ),
    ] {
        assert!(
            h.services
                .relogin()
                .arrange(
                    EnrollmentPlanCommand {
                        id: id.clone(),
                        revision: h.row(&id).await.revision,
                        mode,
                        when: None,
                        enrollment: Some(intent()),
                        template: None,
                        quota_rule: rule,
                    },
                    &context("invalid-rule")
                )
                .await
                .is_err()
        );
    }
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.cycle().await;
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::WaitingQuota
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn quota_plan_latches_when_the_login_capacity_is_full() {
    let h = Harness::new(vec![monitored()]).await;
    let busy = h.import("busy@example.invalid").await;
    let standby = h.import("test@example.invalid").await;
    arrange(&h, &standby, EnrollmentPlanMode::Quota)
        .await
        .unwrap();
    h.provider.set_quota(quota(0.0));
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(400);
    h.services.relogin().queue(&[busy]).await.unwrap();
    let task = h.task.clone();
    let running = tokio::spawn(async move {
        task.run_cycle(cycle_context()).await.unwrap();
    });
    h.wait_running().await;
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    assert_eq!(
        h.row(&standby).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::QuotaTriggered
    );
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
    running.await.unwrap();
    h.provider.set_quota(quota(0.0));
    h.cycle().await;
    assert_eq!(
        h.row(&standby).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::Done
    );
    assert_eq!(h.provider.relogin_peak.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn quota_plan_early_failed_attempt_keeps_rule_and_later_threshold_uses_saved_settings() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.store.settings.lock().unwrap().max_retries = 0;
    *h.provider.relogin_error.lock().unwrap() =
        Some(gateway_admin::ports::provider::ProviderAdminError::new(
            ProviderAdminErrorKind::Unavailable,
        ));
    arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
    h.cycle().await;
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::WaitingQuota
    );
    *h.provider.relogin_error.lock().unwrap() = None;
    h.provider.set_quota(quota(90.0));
    h.cycle().await;
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::Done
    );
    assert_eq!(
        h.accounts.import_settings(),
        vec![Some(intent().settings().unwrap())]
    );
}

#[tokio::test]
async fn quota_plan_public_projection_hides_identity_binding_and_legacy_json_defaults_to_no_rule() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    let list = serde_json::to_value(h.services.relogin().list().await.unwrap()).unwrap();
    let plan = &list["items"][0]["enrollmentPlan"];
    assert_eq!(
        plan["quotaRule"],
        serde_json::json!({"accountId":"acct_monitor","usedPercent":80})
    );
    assert_eq!(plan["quotaAccountLabel"], "monitor@example.invalid");
    assert_eq!(plan["quotaMonitorBinding"], monitored().monitor_binding());
    for secret in [
        "user_id",
        "workspace_id",
        "context",
        "password",
        "mfa_secret",
        "quota_trigger",
    ] {
        assert!(!plan.to_string().contains(secret));
    }
    let mut stored = serde_json::to_value(h.row(&id).await).unwrap();
    stored["enrollment_plan"]["state"] = serde_json::json!("draft");
    stored["enrollment_plan"]
        .as_object_mut()
        .unwrap()
        .remove("quota_trigger");
    let restored: ReloginEntry = serde_json::from_value(stored).unwrap();
    assert!(restored.enrollment_plan.unwrap().quota_trigger.is_none());
}

#[tokio::test]
async fn quota_plan_cancel_after_early_login_failure_does_not_resume_enrollment() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.provider.set_quota(quota(0.0));
    *h.provider.relogin_error.lock().unwrap() =
        Some(gateway_admin::ports::provider::ProviderAdminError::new(
            ProviderAdminErrorKind::Unavailable,
        ));
    arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
    h.cycle().await;
    assert_eq!(h.row(&id).await.status, ReloginStatus::Failed);
    arrange(&h, &id, EnrollmentPlanMode::Cancel).await.unwrap();
    *h.provider.relogin_error.lock().unwrap() = None;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .next_attempt_at = Some(Utc::now() - Duration::seconds(1));
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
    assert!(h.accounts.import_settings().is_empty());
    let row = h.row(&id).await;
    assert!(row.enrollment.is_none());
    assert_eq!(
        row.enrollment_plan.unwrap().state,
        EnrollmentPlanState::Draft
    );
}

#[tokio::test]
async fn quota_observation_preserves_early_failure_evidence_while_latching_threshold() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    *h.provider.relogin_error.lock().unwrap() =
        Some(gateway_admin::ports::provider::ProviderAdminError::new(
            ProviderAdminErrorKind::Unavailable,
        ));
    arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
    h.cycle().await;
    let failed = h.row(&id).await;
    assert_eq!(failed.status, ReloginStatus::Failed);
    h.store.settings.lock().unwrap().paused = true;
    for percent in [0.0, 100.0] {
        h.provider.set_quota(quota(percent));
        h.cycle().await;
        let observed = h.row(&id).await;
        assert_eq!(observed.message, failed.message);
        assert_eq!(
            serde_json::to_value(observed.last_attempt).unwrap(),
            serde_json::to_value(&failed.last_attempt).unwrap(),
        );
    }
    assert_eq!(
        h.row(&id).await.enrollment_plan.unwrap().state,
        EnrollmentPlanState::QuotaTriggered
    );
}

#[tokio::test]
async fn quota_observation_does_not_rewrite_uncertain_push_result_or_revision() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    // An interrupted pool write must retain its unresolved evidence for manual review.
    let mut row = h.row(&id).await;
    row.status = ReloginStatus::Uncertain;
    row.message = "上次推送结果未确认，请检查号池并重新获取凭证".into();
    h.store.rows.lock().unwrap().insert(id.clone(), row.clone());
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    let observed = h.row(&id).await;
    assert_eq!(observed.status, row.status);
    assert_eq!(observed.revision, row.revision);
    assert_eq!(observed.message, row.message);
    assert_eq!(
        observed.enrollment_plan.unwrap().state,
        EnrollmentPlanState::WaitingQuota
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn quota_plan_cancel_after_early_login_ready_does_not_push_on_resume() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.provider.set_quota(quota(0.0));
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(400);
    arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
    let task = h.task.clone();
    let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await.unwrap() });
    h.wait_running().await;
    h.store.settings.lock().unwrap().paused = true;
    running.await.unwrap();
    assert_eq!(h.row(&id).await.status, ReloginStatus::Ready);
    assert!(h.accounts.import_settings().is_empty());
    arrange(&h, &id, EnrollmentPlanMode::Cancel).await.unwrap();
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    let row = h.row(&id).await;
    assert!(
        row.credential.is_some(),
        "cancellation retains acquired credentials for explicit push"
    );
    assert!(row.enrollment.is_none());
    assert_eq!(
        row.enrollment_plan.unwrap().state,
        EnrollmentPlanState::Draft
    );
    assert!(h.accounts.import_settings().is_empty());
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn quota_triggered_plan_uses_existing_retry_limit_and_does_not_rearm() {
    let h = Harness::new(vec![monitored()]).await;
    let id = h.import("test@example.invalid").await;
    arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
    h.store.settings.lock().unwrap().max_retries = 1;
    *h.provider.relogin_error.lock().unwrap() =
        Some(gateway_admin::ports::provider::ProviderAdminError::new(
            ProviderAdminErrorKind::Unavailable,
        ));
    h.provider.set_quota(quota(100.0));
    h.cycle().await;
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
    h.cycle().await;
    assert_eq!(
        h.provider.relogin_requests.lock().unwrap().len(),
        1,
        "honor retry cooldown"
    );
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .next_attempt_at = Some(Utc::now() - Duration::seconds(1));
    h.cycle().await;
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 2);
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .next_attempt_at = Some(Utc::now() - Duration::seconds(1));
    h.cycle().await;
    assert_eq!(
        h.provider.relogin_requests.lock().unwrap().len(),
        2,
        "do not rearm after exhausting retry budget"
    );
    assert!(h.accounts.import_settings().is_empty());
}

#[tokio::test]
async fn quota_plan_cannot_bypass_a_terminal_early_login_failure() {
    for triggered_before_early_login in [false, true] {
        for reason in [
            ReloginStopReason::AccountBanned,
            ReloginStopReason::WorkspaceUnavailable,
        ] {
            let h = Harness::new(vec![monitored()]).await;
            let id = h.import("test@example.invalid").await;
            arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
            if triggered_before_early_login {
                h.store.settings.lock().unwrap().paused = true;
                h.provider.set_quota(quota(100.0));
                h.cycle().await;
                h.store.settings.lock().unwrap().paused = false;
            }
            *h.provider.relogin_error.lock().unwrap() = Some(
                gateway_admin::ports::provider::ProviderAdminError::new(
                    ProviderAdminErrorKind::Unavailable,
                )
                .with_public_message(reason.message())
                .with_relogin_stop_reason(reason),
            );
            arrange(&h, &id, EnrollmentPlanMode::Now).await.unwrap();
            h.cycle().await;
            assert_eq!(h.row(&id).await.stop_reason, Some(reason));
            h.provider.set_quota(quota(100.0));
            h.cycle().await;
            h.cycle().await;
            assert_eq!(
                h.provider.relogin_requests.lock().unwrap().len(),
                1,
                "terminal failure needs explicit administrator action"
            );
            assert_eq!(h.row(&id).await.stop_reason, Some(reason));
            assert_eq!(
                h.row(&id).await.enrollment_plan.unwrap().state,
                EnrollmentPlanState::Failed
            );
            assert!(h.accounts.import_settings().is_empty());
            // Explicitly saving the rule again authorizes a new attempt.
            *h.provider.relogin_error.lock().unwrap() = None;
            arrange(&h, &id, EnrollmentPlanMode::Quota).await.unwrap();
            h.cycle().await;
            assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 2);
            assert_eq!(h.accounts.import_settings().len(), 1);
        }
    }
}
