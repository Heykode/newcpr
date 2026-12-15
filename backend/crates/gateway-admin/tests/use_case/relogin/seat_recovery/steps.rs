//! 释放条件、服务停止与恢复步骤的回归。
use super::*;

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
