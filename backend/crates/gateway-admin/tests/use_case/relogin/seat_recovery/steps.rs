//! 释放条件、服务停止与恢复步骤的回归。
use super::*;

#[tokio::test]
async fn reservation_does_not_block_ordinary_login_or_material_repair() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    let task_id = task(&h, &mother).await.id;
    for status in [
        RecoveryStatus::Waiting,
        RecoveryStatus::Paused,
        RecoveryStatus::Failed,
    ] {
        h.store
            .rows
            .lock()
            .unwrap()
            .get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0]
            .status = status;
        h.store
            .rows
            .lock()
            .unwrap()
            .get_mut(&child)
            .unwrap()
            .maintenance
            .recovery_preparation = Some(RecoveryPreparation {
            mother_id: mother.clone(),
            task_id: task_id.clone(),
            result: Some(Ok(())),
        });
        let entry = h.row(&child).await;
        assert!(entry.maintenance.recovery_owner.is_some());
        assert!(!entry.maintenance.busy());
        assert!(!entry.maintenance.blocks_login());
        h.services
            .relogin()
            .update_material(
                gateway_admin::model::relogin_maintenance::MaterialUpdate {
                    id: child.clone(),
                    revision: entry.revision,
                    password: entry.password.clone(),
                    mfa_secret: entry.mfa_secret.clone(),
                    confirm_maintenance_resolution: false,
                },
                &context("repair-child-material"),
            )
            .await
            .unwrap();
        assert!(
            h.row(&child)
                .await
                .maintenance
                .recovery_preparation
                .is_none()
        );
        h.store
            .rows
            .lock()
            .unwrap()
            .get_mut(&child)
            .unwrap()
            .maintenance
            .recovery_preparation = Some(RecoveryPreparation {
            mother_id: mother.clone(),
            task_id: task_id.clone(),
            result: Some(Ok(())),
        });
        let queued = h
            .services
            .relogin()
            .queue(std::slice::from_ref(&child))
            .await
            .unwrap();
        assert!(queued[0].success);
        assert!(
            h.row(&child)
                .await
                .maintenance
                .recovery_preparation
                .is_none()
        );
        h.store.rows.lock().unwrap().get_mut(&child).unwrap().status = ReloginStatus::Pending;
    }
}

#[tokio::test]
async fn recovery_controls_do_not_cancel_an_ordinary_child_login() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&mother)
        .unwrap()
        .maintenance
        .team
        .recovery
        .tasks[0]
        .status = RecoveryStatus::Paused;
    assert!(
        h.services
            .relogin()
            .queue(std::slice::from_ref(&child))
            .await
            .unwrap()[0]
            .success
    );
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(200);
    let worker = h.task.clone();
    let running = tokio::spawn(async move { worker.run_cycle(cycle_context()).await });
    h.wait_running().await;
    control(&h, &mother, RecoveryControl::Pause).await.unwrap();
    assert!(control(&h, &mother, RecoveryControl::Delete).await.is_err());
    let listed = h.services.relogin().list().await.unwrap();
    assert!(
        !listed
            .items
            .iter()
            .find(|r| r.id == child)
            .unwrap()
            .maintenance
            .recovery_running
    );
    running.await.unwrap().unwrap();
    assert_eq!(h.row(&child).await.status, ReloginStatus::Ready);
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Paused);
}

#[tokio::test]
async fn automatic_task_listing_survives_missing_workspace_and_settings_persist() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&mother)
        .unwrap()
        .maintenance
        .team
        .snapshot = None;
    let result = h
        .services
        .relogin()
        .team_desk(
            DeskRequest::RecoveryTasks {
                id: None,
                workspace_id: None,
                offset: 0,
                active: true,
            },
            &context("tasks"),
        )
        .await
        .unwrap();
    assert_eq!(result[0]["motherId"], mother);
    assert_eq!(result[0]["task"]["workspaceId"], "workspace-team");
    let revision = h.row(&mother).await.revision;
    let settings = RecoverySettings {
        dwell_minutes: 7,
        ..Default::default()
    };
    h.services
        .relogin()
        .team_desk(
            DeskRequest::SaveRecoverySettings {
                id: mother.clone(),
                revision,
                settings: settings.clone(),
            },
            &context("settings"),
        )
        .await
        .unwrap();
    let result = h
        .services
        .relogin()
        .team_desk(
            DeskRequest::RecoverySettings { id: mother.clone() },
            &context("settings"),
        )
        .await
        .unwrap();
    assert_eq!(result["settings"]["dwellMinutes"], 7);
    assert!(
        h.services
            .relogin()
            .team_desk(
                DeskRequest::SaveRecoverySettings {
                    id: mother,
                    revision,
                    settings
                },
                &context("stale-settings")
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unconfirmed_write_queries_are_bounded_without_replaying_mutation() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
    tick(
        &h,
        &mother,
        vec![
            Ok(snapshot("held")),
            Ok(empty()),
            Err(ProviderAdminErrorKind::Unavailable),
        ],
    )
    .await;
    for _ in 0..11 {
        tick(&h, &mother, vec![Ok(snapshot("held")), Ok(empty())]).await;
    }
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Failed);
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == TeamOperation::Invite)
            .count(),
        1
    );
}

#[tokio::test]
async fn manual_exit_skips_dwell_but_preserves_write_interval() {
    for recently_written in [false, true] {
        let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
        let now = Utc::now();
        {
            let mut rows = h.store.rows.lock().unwrap();
            let task = &mut rows
                .get_mut(&mother)
                .unwrap()
                .maintenance
                .team
                .recovery
                .tasks[0];
            task.step = RecoveryStep::Dwell;
            task.due_at = Some(now + Duration::days(2));
            task.next_at = task.due_at.unwrap();
            task.settings.operation_interval_seconds = 60;
            task.mutation_started_at =
                Some(now - Duration::seconds(if recently_written { 5 } else { 120 }));
        }
        control(&h, &mother, RecoveryControl::MotherKick)
            .await
            .unwrap();
        let current = task(&h, &mother).await;
        assert_eq!(current.step, RecoveryStep::ManualRemove);
        assert!(current.next_at < now + Duration::seconds(61));
        if recently_written {
            assert!(current.next_at >= now + Duration::seconds(55));
        } else {
            assert!(current.next_at <= Utc::now());
        }
    }
}

#[tokio::test]
async fn release_requires_absence_no_hold_and_one_standard_vacancy() {
    for incomplete in ["held", "no_vacancy", "invited", "unknown"] {
        let (h, mother, child) =
            setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
        {
            let mut rows = h.store.rows.lock().unwrap();
            let task = &mut rows
                .get_mut(&mother)
                .unwrap()
                .maintenance
                .team
                .recovery
                .tasks[0];
            task.step = RecoveryStep::VerifyRelease;
            task.lane = true;
            task.switch_sent = true;
            task.remove_sent = true;
        }
        let mut result = snapshot(if incomplete == "held" {
            "held"
        } else {
            "outside"
        });
        let snap = result.snapshot.as_mut().unwrap();
        match incomplete {
            "no_vacancy" => snap.seats[0].available = Some(0),
            "unknown" => snap.seats[0].available = None,
            "invited" => snap.invitations.push(TeamInvitation {
                id: "invite".into(),
                email: "child@example.invalid".into(),
                status: "pending".into(),
                seat_type: "prolite".into(),
            }),
            _ => {}
        }
        tick(&h, &mother, vec![Ok(result)]).await;
        let current = task(&h, &mother).await;
        assert!(current.unfinished() && current.lane);
        assert_eq!(current.step, RecoveryStep::VerifyRelease);
        assert!(h.row(&child).await.maintenance.recovery_owner.is_some());
        assert!(
            h.provider
                .team_calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c.0 == TeamOperation::RecoverySnapshot)
        );
    }
}

#[tokio::test]
async fn service_shutdown_keeps_recovery_runnable_without_replaying_a_write() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(200);
    let shutdown = CancellationToken::new();
    let context = WorkerCycleContext::new(
        WorkerId::try_new(WorkerKind::OAuthRefresh, "admin_relogin").unwrap(),
        None,
        shutdown.clone(),
    );
    let run = h.task.run_cycle(context);
    let stop = async {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while h.provider.team_calls.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        shutdown.cancel();
    };
    let (result, ()) = tokio::join!(run, stop);
    result.unwrap();
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Queued);
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::ZERO;
    tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Join);
    assert!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.0 == TeamOperation::RecoverySnapshot)
    );
}
