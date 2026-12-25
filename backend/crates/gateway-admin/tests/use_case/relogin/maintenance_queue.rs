use super::*;
use gateway_admin::model::relogin_maintenance::*;

const NEW_KEY: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
fn ok() -> MaintenanceOutcome {
    MaintenanceOutcome {
        view: MaintenanceView {
            state: "succeeded".into(),
            ..Default::default()
        },
        session: None,
        credential: None,
        pending_totp: None,
        new_secret: None,
    }
}
fn rotation(enabled: bool) -> Vec<MaintenanceOutcome> {
    let mut check = ok();
    check.view.totp_enabled = Some(enabled);
    let mut disable = ok();
    disable.view.totp_enabled = Some(false);
    let mut prepare = ok();
    prepare.pending_totp = Some(PendingTotp {
        secret: NEW_KEY.into(),
        session_id: "test-enrollment".into(),
        created_at: Utc::now(),
    });
    let mut activate = ok();
    activate.new_secret = Some(NEW_KEY.into());
    activate.view.totp_enabled = Some(true);
    if enabled {
        vec![check, disable, prepare, activate]
    } else {
        vec![check, prepare, activate]
    }
}
async fn queue(
    h: &Harness,
    ids: &[String],
    action: MaintenanceAction,
) -> Vec<gateway_admin::ReloginBatchResult> {
    let mut revisions = BTreeMap::new();
    for id in ids {
        revisions.insert(id.clone(), h.row(id).await.revision);
    }
    h.services
        .relogin()
        .maintain_batch(
            BatchMaintenanceCommand {
                revisions,
                action,
                confirm: Some("maintain_account".into()),
            },
            &context("batch-maintenance"),
        )
        .await
        .unwrap()
}
async fn wait_calls(h: &Harness, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while h.provider.maintenance_calls.lock().unwrap().len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
fn unchanged_login_fields(row: ReloginEntry) -> serde_json::Value {
    let mut value = serde_json::to_value(row).unwrap();
    let object = value.as_object_mut().unwrap();
    for key in ["maintenance", "revision", "updated_at", "mfa_secret"] {
        object.remove(key);
    }
    value
}

#[tokio::test]
async fn workspace_resume_waits_for_maintenance_and_rejects_unresolved_security() {
    for action in [MaintenanceAction::Devices, MaintenanceAction::RotateTotp] {
        let h = Harness::new(vec![]).await;
        let id = h.import("workspace@example.invalid").await;
        let mut row = h.row(&id).await;
        row.status = ReloginStatus::AwaitingWorkspace;
        row.workspace_choices = ["workspace-team", "workspace-other"]
            .map(|id| ReloginWorkspaceChoice {
                id: id.into(),
                name: "Test workspace".into(),
                plan_type: "business".into(),
            })
            .into();
        h.store.rows.lock().unwrap().insert(id.clone(), row);
        assert!(queue(&h, std::slice::from_ref(&id), action).await[0].success);
        let waiting = h.row(&id).await;
        assert!(
            h.services
                .relogin()
                .resume_workspace(&id, waiting.revision, "workspace-team")
                .await
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(h.row(&id).await).unwrap(),
            serde_json::to_value(waiting).unwrap()
        );
        *h.provider.maintenance_script.lock().unwrap() = if action == MaintenanceAction::RotateTotp
        {
            rotation(false).into()
        } else {
            vec![ok()].into()
        };
        h.cycle().await;
        let completed = h.row(&id).await;
        for state in ["uncertain", "pending", "disabled"] {
            let mut blocked = completed.clone();
            match state {
                "uncertain" => blocked.maintenance.uncertain = true,
                "pending" => {
                    blocked.maintenance.pending_totp = rotation(false)[1].pending_totp.clone()
                }
                _ => blocked.maintenance.view.totp_enabled = Some(false),
            }
            h.store
                .rows
                .lock()
                .unwrap()
                .insert(id.clone(), blocked.clone());
            assert!(
                h.services
                    .relogin()
                    .resume_workspace(&id, blocked.revision, "workspace-team")
                    .await
                    .is_err()
            );
            assert_eq!(
                serde_json::to_value(h.row(&id).await).unwrap(),
                serde_json::to_value(blocked).unwrap()
            );
        }
        h.store
            .rows
            .lock()
            .unwrap()
            .insert(id.clone(), completed.clone());
        h.services
            .relogin()
            .resume_workspace(&id, completed.revision, "workspace-team")
            .await
            .unwrap();
        assert_eq!(h.row(&id).await.status, ReloginStatus::Queued);
        assert!(h.row(&id).await.maintenance.job.is_none());
    }
}

#[tokio::test]
async fn account_edits_clear_old_enrollment_but_cancelling_maintenance_preserves_it() {
    for operation in ["import", "workspace", "automatic", "cancel", "pause"] {
        let h = Harness::new(vec![]).await;
        let id = h.import("edit@example.invalid").await;
        let mut row = h.row(&id).await;
        row.status = ReloginStatus::Failed;
        row.enrollment = Some(
            ReloginEnrollment::new(
                template_config().settings().unwrap(),
                None,
                context("fixture"),
            )
            .unwrap(),
        );
        row.enrollment_plan = Some(ReloginEnrollmentPlan {
            state: EnrollmentPlanState::Running,
            when: None,
            template: None,
            enrollment: row.enrollment.clone().unwrap(),
            quota_trigger: None,
        });
        row.manual_push_context = Some(context("fixture"));
        h.store.rows.lock().unwrap().insert(id.clone(), row.clone());
        assert!(queue(&h, std::slice::from_ref(&id), MaintenanceAction::Devices).await[0].success);
        match operation {
            "import" => {
                h.services
                    .relogin()
                    .import(
                        &format!("{}----{}----{}", row.email, row.password, row.mfa_secret),
                        true,
                    )
                    .await
                    .unwrap();
            }
            "workspace" => h.services.relogin().workspace(&id, None).await.unwrap(),
            "automatic" => h
                .services
                .relogin()
                .automatic(std::slice::from_ref(&id), false)
                .await
                .unwrap(),
            "pause" => {
                *h.provider.maintenance_result.lock().unwrap() = Some(ok());
                *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(150);
                let task = h.task.clone();
                let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
                wait_calls(&h, 1).await;
                let mut settings = h.store.settings.lock().unwrap().clone();
                settings.paused = true;
                h.services.relogin().configure(settings).await.unwrap();
                running.await.unwrap().unwrap();
            }
            _ => h
                .services
                .relogin()
                .cancel(&id, h.row(&id).await.revision)
                .await
                .unwrap(),
        }
        let after = h.row(&id).await;
        let preserve = matches!(operation, "cancel" | "pause");
        assert!(after.maintenance.job.is_none());
        assert_eq!(after.enrollment.is_some(), preserve, "{operation}");
        assert_eq!(after.manual_push_context.is_some(), preserve, "{operation}");
        assert_eq!(
            after.enrollment_plan.unwrap().state,
            if preserve {
                EnrollmentPlanState::Running
            } else {
                EnrollmentPlanState::Draft
            },
            "{operation}"
        );
        if !preserve {
            assert!(after.maintenance.import_egress.is_some());
            h.cycle().await;
            assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
            assert!(h.accounts.import_settings().is_empty());
        }
    }
}

#[tokio::test]
async fn batch_logout_keeps_original_workspace_route_and_rechecks_identity() {
    use gateway_core::account::OutboundProxy;
    for replace_identity in [false, true] {
        let mut first = account(false);
        first.outbound_proxy = Some(OutboundProxy::parse("http://first.example:8080").unwrap());
        let mut second = first.clone();
        second.id = "acct_second".into();
        second.upstream_account_id = Some("workspace-second".into());
        second.upstream_user_id = Some("distinct-principal".into());
        second.outbound_proxy = Some(OutboundProxy::parse("http://second.example:8080").unwrap());
        let h = Harness::new(vec![first.clone(), second.clone()]).await;
        let id = h.import("test@example.invalid").await;
        let mut row = h.row(&id).await;
        row.target = Some(ReloginTarget::from_account(&first).unwrap());
        row.workspace_mode = ReloginWorkspaceMode::Highest;
        h.store.rows.lock().unwrap().insert(id.clone(), row);
        assert!(
            queue(
                &h,
                std::slice::from_ref(&id),
                MaintenanceAction::LogoutAndRelogin
            )
            .await[0]
                .success
        );
        if replace_identity {
            first.upstream_user_id = Some("replacement-principal".into());
            h.accounts.set_accounts(vec![first.clone(), second]);
        }
        // Stop after the logout phase; this test isolates its route from OAuth.
        let mut refused = ok();
        refused.view.state = "failed".into();
        *h.provider.maintenance_script.lock().unwrap() = vec![refused].into();
        h.cycle().await;
        {
            let routes = h.provider.maintenance_routes.lock().unwrap();
            if replace_identity {
                assert!(routes.is_empty());
            } else {
                assert_eq!(routes.len(), 1);
                assert_eq!(routes[0].0, first.outbound_proxy);
            }
        }
        assert!(h.row(&id).await.maintenance.job.is_none());
    }
}

#[tokio::test]
async fn rotation_persists_candidate_before_activation_then_updates_material_only() {
    for enabled in [true, false] {
        let h = Harness::new(vec![]).await;
        let id = h.import("rotate@example.invalid").await;
        let mut row = h.row(&id).await;
        row.status = ReloginStatus::Ready;
        row.credential = Some(credential());
        h.store.rows.lock().unwrap().insert(id.clone(), row.clone());
        let before = unchanged_login_fields(row.clone());
        *h.provider.maintenance_script.lock().unwrap() = rotation(enabled).into();
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(50);
        assert!(
            queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success
        );
        let queued = h.row(&id).await.maintenance.view.totp_progress.unwrap();
        assert!(queued.step.is_none() && queued.started_at.is_none());
        assert!(queued.finished_at.is_none() && !queued.disable_skipped);
        let services = h.services.clone();
        let task = h.task.clone();
        let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
        wait_calls(&h, if enabled { 4 } else { 3 }).await;
        let staged = h.row(&id).await;
        assert_eq!(staged.mfa_secret, row.mfa_secret);
        assert_eq!(
            staged.maintenance.pending_totp.as_ref().unwrap().secret,
            NEW_KEY
        );
        assert_eq!(
            staged.maintenance.job.as_ref().unwrap().step,
            MaintenanceAction::ActivateTotp
        );
        let progress = staged.maintenance.view.totp_progress.unwrap();
        assert_eq!(progress.queued_at, queued.queued_at);
        assert_eq!(progress.step, Some(MaintenanceAction::ActivateTotp));
        assert_eq!(progress.disable_skipped, !enabled);
        assert!(progress.started_at.is_some() && progress.finished_at.is_none());
        let public = serde_json::to_value(&progress).unwrap();
        assert_eq!(public.as_object().unwrap().len(), 5);
        assert_eq!(public["step"], "activate_totp");
        assert_eq!(public["disableSkipped"], !enabled);
        assert!(public["queuedAt"].is_string() && public["startedAt"].is_string());
        assert!(public["finishedAt"].is_null());
        // Editing cannot race the final replacement or discard the candidate.
        assert!(
            services
                .relogin()
                .update_material(
                    MaterialUpdate {
                        id: id.clone(),
                        revision: staged.revision,
                        password: "test-password".into(),
                        mfa_secret: NEW_KEY.into(),
                        confirm_maintenance_resolution: true,
                    },
                    &context("edit-during-activation")
                )
                .await
                .is_err()
        );
        running.await.unwrap().unwrap();
        let after = h.row(&id).await;
        assert_eq!(after.mfa_secret, NEW_KEY);
        assert!(after.maintenance.pending_totp.is_none());
        assert!(after.maintenance.job.is_none());
        assert_eq!(after.maintenance.view.state, "succeeded");
        let finished = after.maintenance.view.totp_progress.as_ref().unwrap();
        assert_eq!(finished.started_at, progress.started_at);
        assert_eq!(finished.disable_skipped, !enabled);
        assert!(finished.finished_at.unwrap() >= progress.started_at.unwrap());
        let list = services.relogin().list().await.unwrap();
        let item = serde_json::to_value(&list.items[0]).unwrap();
        assert_eq!(
            item["maintenance"]["totpProgress"],
            serde_json::to_value(finished).unwrap()
        );
        assert!(!item.to_string().contains(NEW_KEY));
        assert_eq!(
            after.maintenance.view.action,
            Some(MaintenanceAction::RotateTotp)
        );
        assert_eq!(
            after.maintenance.material_history[0].mfa_secret,
            row.mfa_secret
        );
        assert_eq!(before, unchanged_login_fields(after));
        assert_eq!(
            services
                .relogin()
                .maintenance_material(&id, &context("read-current"))
                .await
                .unwrap()
                .mfa_secret,
            NEW_KEY
        );
        assert!(h.accounts.import_settings().is_empty());
        assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
        h.cycle().await;
        assert_eq!(
            h.provider.maintenance_calls.lock().unwrap().len(),
            if enabled { 4 } else { 3 }
        );
    }
}

#[tokio::test]
async fn rotation_then_unconfirmed_disable_does_not_turn_security_probes_into_failures() {
    let h = Harness::new(vec![]).await;
    let id = h.import("rotation-probe@example.invalid").await;
    *h.provider.maintenance_script.lock().unwrap() = rotation(true).into();
    assert!(queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success);
    h.cycle().await;
    let completed = h.row(&id).await;
    let updated_at = completed
        .maintenance
        .material_history
        .last()
        .unwrap()
        .saved_at;
    assert_eq!(completed.maintenance.view.totp_updated_at, Some(updated_at));
    let mut disable = ok();
    disable.view.state = "uncertain".into();
    disable.view.message = "停用结果未确认".into();
    let mut probe = ok();
    probe.view.totp_enabled = Some(true);
    probe.view.message = "核对安全状态已完成".into();
    let mut failed = ok();
    failed.view.state = "failed".into();
    failed.view.message = "会话已失效".into();
    *h.provider.maintenance_script.lock().unwrap() =
        vec![disable, probe.clone(), probe.clone(), probe, failed].into();
    for index in 0..5 {
        let action = if index == 0 {
            MaintenanceAction::DisableTotp
        } else {
            MaintenanceAction::Security
        };
        let row = h.row(&id).await;
        let view = h
            .services
            .relogin()
            .maintain(
                MaintenanceCommand {
                    id: id.clone(),
                    revision: row.revision,
                    action,
                    confirm: Some("maintain_account".into()),
                    target: None,
                    device_id_hash: None,
                },
                &context("probe-after-rotation"),
            )
            .await
            .unwrap();
        let after = h.row(&id).await;
        assert!(view.uncertain && after.maintenance.blocks_login());
        assert!(view.totp_progress.is_none());
        assert_eq!(after.mfa_secret, NEW_KEY);
        assert!(after.maintenance.pending_totp.is_none());
        assert_eq!(view.totp_updated_at, Some(updated_at));
        let issue = view.totp_issue.as_ref().unwrap();
        assert_eq!(issue.step, MaintenanceAction::DisableTotp);
        assert!(issue.message.contains("停用结果未确认"));
        let activity = after.maintenance.last_activity.unwrap();
        assert_eq!(activity.effect_unconfirmed, index == 0);
        match index {
            0 => {
                assert_eq!(view.state, "uncertain");
                assert_eq!(view.totp_enabled, None);
            }
            4 => {
                assert_eq!(view.state, "failed");
                assert_eq!(view.message, "会话已失效");
            }
            _ => {
                assert_eq!(view.state, "succeeded");
                assert_eq!(view.totp_enabled, Some(true));
                assert_eq!(activity.result, ReloginAttemptResult::Succeeded);
            }
        }
    }
    assert!(!queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success);
    assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), 9);
    let items = h.services.relogin().history(&id, None).await.unwrap().items;
    assert_eq!(items.iter().filter(|a| a.effect_unconfirmed).count(), 1);
    assert_eq!(
        items
            .iter()
            .filter(|a| a.operation == Some(MaintenanceAction::Security)
                && a.result == ReloginAttemptResult::Succeeded)
            .count(),
        3
    );
}

#[tokio::test]
async fn failed_probe_marks_cached_status_stale_until_a_fresh_security_read() {
    for action in [MaintenanceAction::RotateTotp, MaintenanceAction::Security] {
        let h = Harness::new(vec![]).await;
        let id = h.import("status@example.invalid").await;
        let mut row = h.row(&id).await;
        row.maintenance.view.totp_enabled = Some(false);
        row.maintenance.view.password_enabled = Some(true);
        h.store.rows.lock().unwrap().insert(id.clone(), row);
        let mut failed = ok();
        failed.view.state = "failed".into();
        let mut refreshed = ok();
        refreshed.view.totp_enabled = Some(true);
        refreshed.view.password_enabled = Some(false);
        *h.provider.maintenance_script.lock().unwrap() = vec![failed, ok(), refreshed].into();
        for (next, stale) in [
            (action, true),
            (MaintenanceAction::Devices, true),
            (MaintenanceAction::Security, false),
        ] {
            assert!(queue(&h, std::slice::from_ref(&id), next).await[0].success);
            h.cycle().await;
            let row = h.row(&id).await;
            assert_eq!(row.maintenance.view.totp_enabled, Some(!stale));
            assert_eq!(row.maintenance.blocks_login(), stale);
            let list = h.services.relogin().list().await.unwrap();
            let public = serde_json::to_value(&list.items[0].maintenance).unwrap();
            assert_eq!(
                public["securityStatusStale"].as_bool().unwrap_or(false),
                stale
            );
            assert_eq!(public["passwordEnabled"], stale);
        }
        assert_eq!(h.row(&id).await.maintenance.view.totp_enabled, Some(true));
        assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), 3);
    }
}

#[tokio::test]
async fn rotation_stops_at_each_failed_phase_and_preserves_old_material() {
    for failed in 0..4 {
        for uncertain in [false, true] {
            let h = Harness::new(vec![]).await;
            let id = h.import("failure@example.invalid").await;
            let old = h.row(&id).await.mfa_secret;
            let mut script = rotation(true);
            script[failed] = ok();
            script[failed].view.state = if uncertain { "uncertain" } else { "failed" }.into();
            script[failed].view.message = "test rejected step".into();
            *h.provider.maintenance_script.lock().unwrap() = script.into();
            queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
            h.cycle().await;
            h.cycle().await;
            let row = h.row(&id).await;
            assert_eq!(row.mfa_secret, old);
            assert!(row.maintenance.job.is_none());
            assert_eq!(row.maintenance.pending_totp.is_some(), failed == 3);
            assert_eq!(row.maintenance.uncertain, uncertain);
            let issue = row.maintenance.view.totp_issue.unwrap();
            let progress = row.maintenance.view.totp_progress.unwrap();
            assert_eq!(progress.step, Some(issue.step));
            assert!(!progress.disable_skipped && progress.finished_at.is_some());
            assert_eq!(issue.action, MaintenanceAction::RotateTotp);
            assert_eq!(
                issue.step,
                h.provider.maintenance_calls.lock().unwrap()[failed]
            );
            assert!(issue.message.contains("test rejected step"));
            assert_eq!(row.maintenance.view.totp_updated_at, None);
            assert_eq!(
                h.provider.maintenance_calls.lock().unwrap().len(),
                failed + 1
            );
        }
    }
}

#[tokio::test]
async fn rotation_never_installs_a_key_from_an_unconfirmed_or_wrong_enrollment() {
    for missing in [false, true] {
        let h = Harness::new(vec![]).await;
        let id = h.import("mismatch@example.invalid").await;
        let old = h.row(&id).await.mfa_secret;
        let mut script = rotation(false);
        script[2].new_secret = if missing { None } else { Some(old.clone()) };
        *h.provider.maintenance_script.lock().unwrap() = script.into();
        queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
        h.cycle().await;
        let row = h.row(&id).await;
        assert!(row.maintenance.uncertain);
        assert_eq!(row.mfa_secret, old);
        assert_eq!(row.maintenance.pending_totp.unwrap().secret, NEW_KEY);
    }
}

#[tokio::test]
async fn batch_maintenance_reports_each_row_and_uses_shared_capacity_without_losing_credentials() {
    let h = Harness::new(vec![]).await;
    h.store.settings.lock().unwrap().concurrency = 1;
    let a = h.import("first@example.invalid").await;
    let b = h.import("second@example.invalid").await;
    let mut revisions = BTreeMap::from([
        (a.clone(), h.row(&a).await.revision),
        (b.clone(), 999),
        ("missing-entry".into(), 1),
    ]);
    let result = h
        .services
        .relogin()
        .maintain_batch(
            BatchMaintenanceCommand {
                revisions: revisions.clone(),
                action: MaintenanceAction::Devices,
                confirm: None,
            },
            &context("partial-batch"),
        )
        .await
        .unwrap();
    assert_eq!(result.iter().filter(|r| r.success).count(), 1);
    assert_eq!(result.len(), 3);
    revisions.insert(b.clone(), h.row(&b).await.revision);
    let result = h
        .services
        .relogin()
        .maintain_batch(
            BatchMaintenanceCommand {
                revisions,
                action: MaintenanceAction::Security,
                confirm: None,
            },
            &context("duplicate-and-new"),
        )
        .await
        .unwrap();
    assert_eq!(result.iter().filter(|r| r.success).count(), 1);
    *h.provider.maintenance_script.lock().unwrap() = vec![ok(), ok()].into();
    h.cycle().await;
    h.cycle().await;
    assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), 2);
    assert_eq!(h.provider.relogin_peak.load(Ordering::SeqCst), 1);
    assert_eq!(h.row(&a).await.status, ReloginStatus::Pending);
    assert_eq!(h.row(&b).await.status, ReloginStatus::Pending);
}

#[tokio::test]
async fn queued_cancellation_and_process_restart_never_replay_rotation() {
    for started in [false, true] {
        let h = Harness::new(vec![]).await;
        let id = h.import("restart@example.invalid").await;
        queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
        let mut row = h.row(&id).await;
        if started {
            row.maintenance.view.state = "running".into();
            row.maintenance.job.as_mut().unwrap().step = MaintenanceAction::ActivateTotp;
            let progress = row.maintenance.view.totp_progress.as_mut().unwrap();
            progress.started_at = Some(Utc::now());
            progress.step = Some(MaintenanceAction::ActivateTotp);
            progress.disable_skipped = true;
            row.maintenance.pending_totp = rotation(false)[1].pending_totp.clone();
            // Exactly the private JSON shape persisted across process restart.
            row = serde_json::from_value(serde_json::to_value(row).unwrap()).unwrap();
            h.store.rows.lock().unwrap().insert(id.clone(), row);
        } else {
            h.services
                .relogin()
                .cancel(&id, row.revision)
                .await
                .unwrap();
        }
        h.cycle().await;
        let row = h.row(&id).await;
        assert!(row.maintenance.job.is_none());
        assert_eq!(row.maintenance.uncertain, started);
        assert_eq!(row.maintenance.pending_totp.is_some(), started);
        assert_eq!(row.maintenance.view.totp_issue.is_some(), started);
        if !started {
            assert_eq!(row.maintenance.view.state, "cancelled");
            assert_eq!(row.maintenance.view.message, "已取消排队，未执行更换");
        }
        let progress = row.maintenance.view.totp_progress.unwrap();
        assert!(progress.finished_at.is_some());
        assert_eq!(progress.started_at.is_some(), started);
        assert_eq!(progress.disable_skipped, started);
        assert_eq!(
            progress.step,
            started.then_some(MaintenanceAction::ActivateTotp)
        );
        assert!(h.provider.maintenance_calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn rejected_claim_finishes_queue_time_without_inventing_a_probe() {
    let h = Harness::new(vec![]).await;
    let id = h.import("claim@example.invalid").await;
    assert!(queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success);
    let mut row = h.row(&id).await;
    row.maintenance.job.as_mut().unwrap().route =
        Some(ReloginTarget::from_account(&account(false)).unwrap());
    h.store.rows.lock().unwrap().insert(id.clone(), row);
    h.cycle().await;
    let view = h.row(&id).await.maintenance.view;
    assert_eq!(view.state, "failed");
    assert_eq!(view.message, "原账号出口归属已变化，请重新发起维护");
    assert!(view.totp_issue.is_none());
    let progress = view.totp_progress.unwrap();
    assert!(progress.finished_at.is_some());
    assert!(progress.started_at.is_none() && progress.step.is_none());
    assert!(h.provider.maintenance_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn activation_cancellation_keeps_candidate_and_rejects_late_completion() {
    let h = Harness::new(vec![]).await;
    let id = h.import("cancel@example.invalid").await;
    *h.provider.maintenance_script.lock().unwrap() = rotation(false).into();
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(100);
    queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
    let task = h.task.clone();
    let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
    wait_calls(&h, 3).await;
    let row = h.row(&id).await;
    h.services
        .relogin()
        .cancel(&id, row.revision)
        .await
        .unwrap();
    running.await.unwrap().unwrap();
    let current = h.row(&id).await;
    assert_eq!(current.mfa_secret, row.mfa_secret);
    assert!(current.maintenance.uncertain);
    assert_eq!(current.maintenance.pending_totp.unwrap().secret, NEW_KEY);
    assert!(current.maintenance.job.is_none());
    let progress = current.maintenance.view.totp_progress.unwrap();
    assert_eq!(progress.step, Some(MaintenanceAction::ActivateTotp));
    assert!(progress.disable_skipped && progress.finished_at.is_some());
    h.cycle().await;
    assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn failed_phase_persistence_stops_before_next_call_and_never_replays_on_restart() {
    for phase in [2, 3] {
        let h = Harness::new(vec![]).await;
        let id = h.import("persist@example.invalid").await;
        let old = h.row(&id).await.mfa_secret;
        *h.provider.maintenance_script.lock().unwrap() = rotation(false).into();
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(100);
        queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
        let task = h.task.clone();
        let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
        wait_calls(&h, phase).await;
        *h.store.fail_after.lock().unwrap() = Some(0);
        assert!(running.await.unwrap().is_err());
        h.cycle().await;
        let row = h.row(&id).await;
        assert_eq!(row.mfa_secret, old);
        assert!(row.maintenance.uncertain);
        assert_eq!(row.maintenance.pending_totp.is_some(), phase == 3);
        assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), phase);
    }
}

#[tokio::test]
async fn rotation_rejects_existing_candidate_and_unknown_security_state_without_mutation() {
    let h = Harness::new(vec![]).await;
    let id = h.import("preflight@example.invalid").await;
    let mut row = h.row(&id).await;
    row.maintenance.pending_totp = rotation(false)[1].pending_totp.clone();
    h.store.rows.lock().unwrap().insert(id.clone(), row);
    assert!(!queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success);
    let mut row = h.row(&id).await;
    row.maintenance.pending_totp = None;
    h.store.rows.lock().unwrap().insert(id.clone(), row);
    *h.provider.maintenance_script.lock().unwrap() = vec![ok()].into();
    assert!(queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await[0].success);
    h.cycle().await;
    assert_eq!(h.row(&id).await.maintenance.view.state, "failed");
    assert_eq!(
        h.provider.maintenance_calls.lock().unwrap().as_slice(),
        &[MaintenanceAction::Security]
    );
}

#[tokio::test]
async fn batch_jobs_wait_behind_active_login_and_continue_after_individual_failure() {
    let h = Harness::new(vec![]).await;
    h.store.settings.lock().unwrap().concurrency = 1;
    let login = h.import("login@example.invalid").await;
    let a = h.import("batch-a@example.invalid").await;
    let b = h.import("batch-b@example.invalid").await;
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(200);
    h.services
        .relogin()
        .queue(std::slice::from_ref(&login))
        .await
        .unwrap();
    let task = h.task.clone();
    let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while h.provider.relogin_requests.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        queue(&h, &[a.clone(), b.clone()], MaintenanceAction::Devices)
            .await
            .iter()
            .all(|row| row.success)
    );
    assert!(h.provider.maintenance_calls.lock().unwrap().is_empty());
    let mut failed = ok();
    failed.view.state = "failed".into();
    *h.provider.maintenance_script.lock().unwrap() = vec![failed, ok()].into();
    running.await.unwrap().unwrap();
    h.cycle().await;
    h.cycle().await;
    assert_eq!(h.provider.maintenance_calls.lock().unwrap().len(), 2);
    assert_eq!(h.provider.relogin_peak.load(Ordering::SeqCst), 1);
    let states = [
        h.row(&a).await.maintenance.view.state,
        h.row(&b).await.maintenance.view.state,
    ];
    assert!(states.contains(&"succeeded".into()) && states.contains(&"failed".into()));
}

#[tokio::test]
async fn single_rotate_button_uses_the_same_queue_and_pausing_does_not_drop_waiting_jobs() {
    let h = Harness::new(vec![]).await;
    let id = h.import("single@example.invalid").await;
    let view = h
        .services
        .relogin()
        .maintain(
            MaintenanceCommand {
                id: id.clone(),
                revision: h.row(&id).await.revision,
                action: MaintenanceAction::RotateTotp,
                confirm: Some("maintain_account".into()),
                target: None,
                device_id_hash: None,
            },
            &context("single-rotation"),
        )
        .await
        .unwrap();
    assert_eq!(view.state, "queued");
    assert!(view.totp_progress.unwrap().started_at.is_none());
    h.store.settings.lock().unwrap().paused = true;
    h.cycle().await;
    assert!(h.provider.maintenance_calls.lock().unwrap().is_empty());
    assert!(h.row(&id).await.maintenance.job.is_some());
    h.store.settings.lock().unwrap().paused = false;
    *h.provider.maintenance_script.lock().unwrap() = rotation(false).into();
    h.cycle().await;
    assert_eq!(h.row(&id).await.mfa_secret, NEW_KEY);
}

#[tokio::test]
async fn legacy_queued_rotation_has_no_invented_timestamps_or_steps() {
    let h = Harness::new(vec![]).await;
    let id = h.import("legacy-rotation@example.invalid").await;
    queue(&h, std::slice::from_ref(&id), MaintenanceAction::RotateTotp).await;
    let mut legacy = serde_json::to_value(h.row(&id).await).unwrap();
    legacy["maintenance"]["view"]
        .as_object_mut()
        .unwrap()
        .remove("totpProgress")
        .unwrap();
    h.store
        .rows
        .lock()
        .unwrap()
        .insert(id.clone(), serde_json::from_value(legacy).unwrap());
    *h.provider.maintenance_script.lock().unwrap() = rotation(false).into();
    h.cycle().await;
    let view = h.row(&id).await.maintenance.view;
    assert_eq!(view.state, "succeeded");
    assert!(view.totp_progress.is_none());
    assert!(view.totp_updated_at.is_some());
}

#[tokio::test]
async fn pausing_queue_preserves_existing_single_query_behavior() {
    let h = Harness::new(vec![]).await;
    let id = h.import("single-query@example.invalid").await;
    let row = h.row(&id).await;
    *h.provider.maintenance_result.lock().unwrap() = Some(ok());
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(150);
    let services = h.services.clone();
    let command = MaintenanceCommand {
        id: id.clone(),
        revision: row.revision,
        action: MaintenanceAction::Devices,
        confirm: None,
        target: None,
        device_id_hash: None,
    };
    let running = tokio::spawn(async move {
        services
            .relogin()
            .maintain(command, &context("single-query"))
            .await
    });
    wait_calls(&h, 1).await;
    let mut settings = h.store.settings.lock().unwrap().clone();
    settings.paused = true;
    h.services.relogin().configure(settings).await.unwrap();
    let view = running.await.unwrap().unwrap();
    assert_eq!(view.state, "succeeded");
    assert_eq!(h.row(&id).await.status, row.status);
}
