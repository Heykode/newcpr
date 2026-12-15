//! 登录准备的结果消费、中断与身份失效回归。
use super::*;

async fn reset(h: &Harness, mother: &str) {
    let mut rows = h.store.rows.lock().unwrap();
    let task = &mut rows
        .get_mut(mother)
        .unwrap()
        .maintenance
        .team
        .recovery
        .tasks[0];
    task.step = RecoveryStep::Prepare;
    task.entry_lane = false;
    task.next_at = Utc::now();
}

#[tokio::test]
async fn prepared_session_is_consumed_atomically_before_inspection() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    reset(&h, &mother).await;
    let mut ready = empty();
    ready.session = h.row(&child).await.maintenance.session;
    tick(&h, &mother, vec![Ok(snapshot("held")), Ok(ready)]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Prepare);
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .unwrap()
            .result
            .unwrap()
            .is_ok()
    );
    *h.store.fail_after.lock().unwrap() = Some(0);
    assert!(h.task.run_cycle(cycle_context()).await.is_err());
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Prepare);
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .is_some()
    );
    tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Join);
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .is_none()
    );
    assert!(h.row(&child).await.maintenance.session.is_some());
    assert!(h.accounts.accounts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn disappeared_hold_stops_before_login_and_can_be_retried() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    reset(&h, &mother).await;
    tick(&h, &mother, vec![Ok(snapshot("outside"))]).await;
    h.cycle().await;
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Failed);
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .is_none()
    );
    assert!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.0 != TeamOperation::PrepareLogin)
    );
    control(&h, &mother, RecoveryControl::Retry).await.unwrap();
    let mut ready = empty();
    ready.session = h.row(&child).await.maintenance.session;
    tick(&h, &mother, vec![Ok(snapshot("held")), Ok(ready)]).await;
    tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Join);
}

#[tokio::test]
async fn missing_reservation_fails_instead_of_waiting_forever() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    reset(&h, &mother).await;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&child)
        .unwrap()
        .maintenance
        .recovery_owner = None;
    h.cycle().await;
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Failed);
    assert!(h.provider.team_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stopped_preparation_restarts_and_cancel_discards_saved_result() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    reset(&h, &mother).await;
    let task_id = task(&h, &mother).await.id;
    h.store
        .rows
        .lock()
        .unwrap()
        .get_mut(&child)
        .unwrap()
        .maintenance
        .recovery_preparation = Some(RecoveryPreparation {
        mother_id: mother.clone(),
        task_id,
        result: None,
    });
    let mut ready = empty();
    ready.session = h.row(&child).await.maintenance.session;
    tick(&h, &mother, vec![Ok(snapshot("held")), Ok(ready)]).await;
    control(&h, &mother, RecoveryControl::Cancel).await.unwrap();
    h.cycle().await;
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Cancelled);
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .is_none()
    );
    assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
}

#[tokio::test]
async fn preparation_budget_is_shared_across_mothers_and_pause_fences_results() {
    for concurrency in [1, 2] {
        let (h, mother, child) =
            setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
        reset(&h, &mother).await;
        let other = h.import("other-mother@example.invalid").await;
        let other_child = h.import("other-child@example.invalid").await;
        let mut second = task(&h, &mother).await;
        second.id = "other-preparation".into();
        second.entry_id = other_child.clone();
        second.email = "other-child@example.invalid".into();
        second.settings.concurrency = concurrency;
        {
            let mut rows = h.store.rows.lock().unwrap();
            rows.get_mut(&mother)
                .unwrap()
                .maintenance
                .team
                .recovery
                .tasks[0]
                .settings
                .concurrency = concurrency;
            rows.get_mut(&other_child)
                .unwrap()
                .maintenance
                .recovery_owner = Some(second.id.clone());
            rows.get_mut(&other).unwrap().maintenance.team.mother = true;
            rows.get_mut(&other)
                .unwrap()
                .maintenance
                .team
                .recovery
                .tasks
                .push(second);
        }
        h.store.settings.lock().unwrap().concurrency = 4;
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(500);
        let run = h.task.run_cycle(cycle_context());
        let pause = async {
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while h.provider.team_calls.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert_eq!(
                h.provider.team_calls.lock().unwrap().len(),
                concurrency as usize
            );
            control(&h, &mother, RecoveryControl::Pause).await.unwrap();
            control(&h, &other, RecoveryControl::Pause).await.unwrap();
        };
        let (result, ()) = tokio::join!(run, pause);
        result.unwrap();
        assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Paused);
        assert_eq!(task(&h, &other).await.status, RecoveryStatus::Paused);
        for id in [&child, &other_child] {
            assert!(h.row(id).await.maintenance.recovery_preparation.is_none());
        }
        assert!(
            h.provider
                .team_calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c.0 != TeamOperation::PrepareLogin)
        );
    }
}

#[tokio::test]
async fn same_mother_prechecks_are_serialized_and_refreshed_session_is_saved() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    reset(&h, &mother).await;
    let other_child = h.import("other-child@example.invalid").await;
    let mut second = task(&h, &mother).await;
    second.id = "second-preparation".into();
    second.entry_id = other_child.clone();
    second.email = "other-child@example.invalid".into();
    {
        let mut rows = h.store.rows.lock().unwrap();
        rows.get_mut(&other_child)
            .unwrap()
            .maintenance
            .recovery_owner = Some(second.id.clone());
        rows.get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks
            .push(second);
    }
    h.store.settings.lock().unwrap().concurrency = 4;
    let mut read = snapshot("held");
    let mut session = h.row(&child).await.maintenance.session.unwrap();
    session.email = "mother@example.invalid".into();
    read.session = Some(session);
    let mut ready = empty();
    ready.session = h.row(&child).await.maintenance.session;
    *h.provider.team_script.lock().unwrap() = [Ok(read), Ok(ready)].into();
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(100);
    let run = h.task.run_cycle(cycle_context());
    let observe = async {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while h.provider.team_calls.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
        assert!(
            h.row(&child)
                .await
                .maintenance
                .recovery_preparation
                .is_some()
        );
        assert!(
            h.row(&other_child)
                .await
                .maintenance
                .recovery_preparation
                .is_none()
        );
    };
    let (result, ()) = tokio::join!(run, observe);
    result.unwrap();
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
    assert_eq!(
        h.row(&mother).await.maintenance.session.unwrap().email,
        "mother@example.invalid"
    );
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .unwrap()
            .result
            .unwrap()
            .is_ok()
    );
}
