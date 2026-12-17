use super::*;

fn intent(name: &str) -> ReloginEnrollment {
    let mut settings = template_config().settings().unwrap();
    settings.custom_name = Some(name.into());
    ReloginEnrollment::new(settings, None, context("batch-settings")).unwrap()
}

async fn command(
    h: &Harness,
    ids: &[&str],
    mode: EnrollmentPlanMode,
) -> BatchEnrollmentPlanCommand {
    let mut revisions = BTreeMap::new();
    for id in ids {
        revisions.insert((*id).to_owned(), h.row(id).await.revision);
    }
    BatchEnrollmentPlanCommand {
        revisions,
        mode,
        when: (mode == EnrollmentPlanMode::Scheduled).then(|| Utc::now() + Duration::hours(2)),
        enrollment: Some(intent("New account")),
        template: None,
        quota_rule: None,
        keep_existing_settings: true,
    }
}

#[tokio::test]
async fn mixed_batch_preserves_saved_settings_and_only_initializes_new_entries() {
    let h = Harness::new(vec![]).await;
    let old = h.import("old@example.invalid").await;
    let fresh = h.import("fresh@example.invalid").await;
    let mut setup = command(&h, &[&old], EnrollmentPlanMode::Scheduled).await;
    setup.enrollment = Some(intent("Original name"));
    assert!(
        h.services
            .relogin()
            .arrange_batch(setup, &context("setup"))
            .await
            .unwrap()[0]
            .success
    );
    // A deleted or updated source template must not replace an existing frozen plan.
    let mut original = h.row(&old).await;
    let plan = original.enrollment_plan.as_mut().unwrap();
    plan.template = Some(ReloginTemplateSelection {
        id: "removed-template".into(),
        revision: 1,
    });
    plan.enrollment.config.weight = Some(31);
    plan.enrollment.config.concurrency_limit = Some(3);
    let expected_settings = serde_json::to_value(&plan.enrollment).unwrap();
    h.store.rows.lock().unwrap().insert(old.clone(), original);
    let mut cmd = command(&h, &[&old, &fresh], EnrollmentPlanMode::Scheduled).await;
    cmd.when = Some(Utc::now() + Duration::days(3));
    let when = cmd.when;
    let results = h
        .services
        .relogin()
        .arrange_batch(cmd, &context("reschedule"))
        .await
        .unwrap();
    assert!(results.iter().all(|r| r.success));
    let plan = h.row(&old).await.enrollment_plan.unwrap();
    assert_eq!(plan.when, when);
    assert_eq!(plan.template.unwrap().id, "removed-template");
    let mut expected = expected_settings;
    expected["context"] = serde_json::to_value(context("reschedule")).unwrap();
    assert_eq!(serde_json::to_value(plan.enrollment).unwrap(), expected);
    assert_eq!(
        h.row(&fresh)
            .await
            .enrollment_plan
            .unwrap()
            .enrollment
            .custom_name
            .as_deref(),
        Some("New account")
    );
    h.cycle().await;
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn explicit_replacement_updates_all_settings_and_preserve_needs_no_default_form() {
    let h = Harness::new(vec![]).await;
    let id = h.import("test@example.invalid").await;
    let setup = command(&h, &[&id], EnrollmentPlanMode::Draft).await;
    h.services
        .relogin()
        .arrange_batch(setup, &context("setup"))
        .await
        .unwrap();
    let mut replace = command(&h, &[&id], EnrollmentPlanMode::Draft).await;
    replace.keep_existing_settings = false;
    replace.enrollment = Some(intent("Replacement name"));
    assert!(
        h.services
            .relogin()
            .arrange_batch(replace, &context("replace"))
            .await
            .unwrap()[0]
            .success
    );
    let mut preserve = command(&h, &[&id], EnrollmentPlanMode::Scheduled).await;
    preserve.enrollment = None;
    assert!(
        h.services
            .relogin()
            .arrange_batch(preserve, &context("preserve"))
            .await
            .unwrap()[0]
            .success
    );
    assert_eq!(
        h.row(&id)
            .await
            .enrollment_plan
            .unwrap()
            .enrollment
            .custom_name
            .as_deref(),
        Some("Replacement name")
    );
}

#[tokio::test]
async fn batch_rejects_stale_active_uncertain_maintenance_and_pooled_entries_without_mutating_them()
{
    let h = Harness::new(vec![account_record("openai")]).await;
    let good = h.import("good@example.invalid").await;
    let pooled = h.import("test@example.invalid").await;
    let stale = h.import("stale@example.invalid").await;
    let mut ids = vec![good.clone(), pooled, stale.clone()];
    for (i, status) in [
        ReloginStatus::Queued,
        ReloginStatus::Running,
        ReloginStatus::Pushing,
        ReloginStatus::Uncertain,
    ]
    .into_iter()
    .enumerate()
    {
        let id = h.import(&format!("active-{i}@example.invalid")).await;
        h.store.rows.lock().unwrap().get_mut(&id).unwrap().status = status;
        ids.push(id);
    }
    let maintenance = h.import("maintenance@example.invalid").await;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&maintenance)
        .unwrap()
        .maintenance
        .view
        .state = "running".into();
    ids.push(maintenance);
    let snapshots = h.store.rows.lock().unwrap().clone();
    let refs: Vec<_> = ids.iter().map(String::as_str).collect();
    let mut cmd = command(&h, &refs, EnrollmentPlanMode::Draft).await;
    cmd.revisions.insert(stale, 0);
    cmd.revisions.insert("missing-entry".into(), 1);
    let results = h
        .services
        .relogin()
        .arrange_batch(cmd, &context("fences"))
        .await
        .unwrap();
    assert_eq!(results.iter().filter(|r| r.success).count(), 1);
    for result in results
        .iter()
        .filter(|r| !r.success && r.id != "missing-entry")
    {
        assert_eq!(
            serde_json::to_value(h.row(&result.id).await).unwrap(),
            serde_json::to_value(&snapshots[&result.id]).unwrap()
        );
    }
    assert_eq!(results.iter().find(|r| r.success).unwrap().id, good);
}

#[tokio::test]
async fn batch_partial_store_failure_is_reported_and_old_revisions_cannot_replay_success() {
    let h = Harness::new(vec![]).await;
    let a = h.import("first@example.invalid").await;
    let b = h.import("second@example.invalid").await;
    let cmd = command(&h, &[&a, &b], EnrollmentPlanMode::Scheduled).await;
    let revisions = cmd.revisions.clone();
    *h.store.fail_after.lock().unwrap() = Some(0);
    let results = h
        .services
        .relogin()
        .arrange_batch(cmd, &context("partial"))
        .await
        .unwrap();
    assert_eq!(results.iter().filter(|r| r.success).count(), 1);
    let success = results.iter().find(|r| r.success).unwrap();
    let mut repeat = command(&h, &[&success.id], EnrollmentPlanMode::Now).await;
    repeat.revisions = BTreeMap::from([(success.id.clone(), revisions[&success.id])]);
    assert!(
        !h.services
            .relogin()
            .arrange_batch(repeat, &context("repeat"))
            .await
            .unwrap()[0]
            .success
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn batch_quota_cancel_and_immediate_execution_reuse_existing_queue_lifecycle() {
    let h = Harness::new(vec![account_record("openai")]).await;
    let a = h.import("first@example.invalid").await;
    let b = h.import("second@example.invalid").await;
    let mut cmd = command(&h, &[&a, &b], EnrollmentPlanMode::Quota).await;
    cmd.quota_rule = Some(EnrollmentQuotaRule {
        account_id: account_record("openai").id,
        monitor_binding: None,
        used_percent: Some(85),
        conditions: vec![EnrollmentCondition::WorkspaceUnavailable],
    });
    assert!(
        h.services
            .relogin()
            .arrange_batch(cmd, &context("quota"))
            .await
            .unwrap()
            .iter()
            .all(|r| r.success)
    );
    let before = h.row(&a).await.enrollment_plan.unwrap();
    let mut now = command(&h, &[&a], EnrollmentPlanMode::Now).await;
    now.enrollment = None;
    assert!(
        h.services
            .relogin()
            .arrange_batch(now, &context("now"))
            .await
            .unwrap()[0]
            .success
    );
    let row = h.row(&a).await;
    assert_eq!(row.status, ReloginStatus::Queued);
    assert_eq!(
        serde_json::to_value(row.enrollment_plan.unwrap()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    let mut cancel = command(&h, &[&a, &b], EnrollmentPlanMode::Cancel).await;
    cancel.enrollment = None;
    let results = h
        .services
        .relogin()
        .arrange_batch(cancel, &context("cancel"))
        .await
        .unwrap();
    assert!(!results.iter().find(|r| r.id == a).unwrap().success);
    assert!(results.iter().find(|r| r.id == b).unwrap().success);
    let plan = h.row(&b).await.enrollment_plan.unwrap();
    assert_eq!(plan.state, EnrollmentPlanState::Draft);
    assert!(plan.quota_trigger.is_none());
    assert_eq!(plan.enrollment.custom_name.as_deref(), Some("New account"));
}

#[tokio::test]
async fn batch_validates_shared_inputs_before_writes_and_requires_settings_for_new_entries() {
    let h = Harness::new(vec![]).await;
    let id = h.import("first@example.invalid").await;
    let original = serde_json::to_value(h.row(&id).await).unwrap();
    for mode in [
        EnrollmentPlanMode::Now,
        EnrollmentPlanMode::Scheduled,
        EnrollmentPlanMode::Quota,
    ] {
        let mut cmd = command(&h, &[&id], mode).await;
        cmd.when = None;
        h.store.settings.lock().unwrap().paused = mode == EnrollmentPlanMode::Now;
        assert!(
            h.services
                .relogin()
                .arrange_batch(cmd, &context("invalid"))
                .await
                .is_err()
        );
        assert_eq!(serde_json::to_value(h.row(&id).await).unwrap(), original);
    }
    let mut cmd = command(&h, &[&id], EnrollmentPlanMode::Draft).await;
    cmd.enrollment = None;
    assert!(
        !h.services
            .relogin()
            .arrange_batch(cmd, &context("missing-settings"))
            .await
            .unwrap()[0]
            .success
    );
    assert_eq!(serde_json::to_value(h.row(&id).await).unwrap(), original);
}

#[tokio::test]
async fn immediate_batch_preserves_individual_names_and_uses_the_shared_capacity() {
    let h = Harness::new(vec![]).await;
    h.store.settings.lock().unwrap().concurrency = 2;
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(20);
    let mut ids = Vec::new();
    for i in 0..3 {
        let id = h.import(&format!("queued-{i}@example.invalid")).await;
        let mut draft = command(&h, &[&id], EnrollmentPlanMode::Draft).await;
        draft.enrollment = Some(intent(&format!("Individual {i}")));
        assert!(
            h.services
                .relogin()
                .arrange_batch(draft, &context("draft"))
                .await
                .unwrap()[0]
                .success
        );
        ids.push(id);
    }
    let refs: Vec<_> = ids.iter().map(String::as_str).collect();
    let mut cmd = command(&h, &refs, EnrollmentPlanMode::Now).await;
    cmd.enrollment = None;
    assert!(
        h.services
            .relogin()
            .arrange_batch(cmd, &context("execute"))
            .await
            .unwrap()
            .iter()
            .all(|r| r.success)
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    h.store.settings.lock().unwrap().paused = true;
    h.cycle().await;
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
    h.store.settings.lock().unwrap().paused = false;
    h.cycle().await;
    assert_eq!(h.provider.relogin_peak.load(Ordering::SeqCst), 2);
    let mut names: Vec<_> = h
        .accounts
        .import_settings()
        .into_iter()
        .map(|s| s.unwrap().custom_name.unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["Individual 0", "Individual 1", "Individual 2"]);
    for id in &ids {
        assert!(h.row(id).await.synced_at.is_some());
        assert_eq!(
            h.row(id).await.enrollment_plan.unwrap().state,
            EnrollmentPlanState::Done
        );
    }
    h.cycle().await;
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 3);
}
