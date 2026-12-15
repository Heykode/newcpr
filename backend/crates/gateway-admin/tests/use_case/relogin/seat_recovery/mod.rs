//! 持久席位恢复、双身份操作及未知结果的隔离回归。
use super::*;
use gateway_admin::model::{seat_recovery::*, team_desk::DeskRequest, team_maintenance::*};

mod preparation;
mod steps;

fn snapshot(stage: &str) -> TeamOutcome {
    let held = TeamMember {
        id: "member-child".into(),
        email: "child@example.invalid".into(),
        name: "Child".into(),
        role: "standard-user".into(),
        seat_type: "prolite".into(),
        active: false,
        joined_at: None,
        deactivated_at: Some(Utc::now()),
        reclaimable_seat_type: Some("prolite".into()),
    };
    let mut active = held.clone();
    active.active = true;
    active.deactivated_at = None;
    active.reclaimable_seat_type = None;
    if stage == "switched" {
        active.seat_type = "default".into();
    }
    TeamOutcome {
        snapshot: Some(TeamSnapshot {
            workspace_id: "workspace-team".into(),
            name: "Team".into(),
            plan_type: Some("business".into()),
            expires_at: None,
            checked_at: Utc::now(),
            members_unavailable: false,
            invitations_unavailable: false,
            members: if matches!(stage, "joined" | "switched") {
                vec![active]
            } else {
                vec![]
            },
            held_members: Some(if stage == "held" { vec![held] } else { vec![] }),
            invitations: vec![],
            seats: ["default", "prolite"]
                .into_iter()
                .map(|kind| TeamSeat {
                    seat_type: kind.into(),
                    paid: Some(3),
                    held: Some(u64::from(kind == "prolite" && stage == "held")),
                    available: Some(if stage == "switched" && kind == "default" {
                        1
                    } else {
                        2
                    }),
                    used: Some(1),
                })
                .collect(),
            seats_error: None,
        }),
        member: None,
        invited: false,
        requested: false,
        session: None,
    }
}
fn empty() -> TeamOutcome {
    TeamOutcome {
        snapshot: None,
        member: None,
        invited: false,
        requested: false,
        session: None,
    }
}

async fn setup(
    join_method: RecoveryJoin,
    remove_method: RecoveryRemove,
) -> (Harness, String, String) {
    let h = Harness::new(vec![]).await;
    let mother = h.import("mother@example.invalid").await;
    let child = h.import("child@example.invalid").await;
    {
        let mut rows = h.store.rows.lock().unwrap();
        let row = rows.get_mut(&mother).unwrap();
        row.maintenance.team.mother = true;
        row.maintenance.team.snapshot = snapshot("held").snapshot;
    }
    h.services
        .relogin()
        .team_desk(
            DeskRequest::StartRecovery {
                id: mother.clone(),
                revision: h.row(&mother).await.revision,
                workspace_id: "workspace-team".into(),
                member_ids: vec!["member-child".into()],
                settings: RecoverySettings {
                    join_method,
                    remove_method,
                    dwell_minutes: 0,
                    operation_interval_seconds: 0,
                    next_interval_seconds: 0,
                    concurrency: 2,
                },
                confirm: "recover_seats".into(),
            },
            &context("recovery-test"),
        )
        .await
        .unwrap();
    let mut prepared = empty();
    prepared.session = Some(gateway_admin::model::relogin_maintenance::WebSession {
        email: "child@example.invalid".into(),
        device_id: "fixture-device".into(),
        session_id: "fixture-session".into(),
        cookies: vec![],
        verified_at: Utc::now(),
        source_ip: None,
        egress_mode: None,
    });
    *h.provider.team_script.lock().unwrap() = [Ok(snapshot("held")), Ok(prepared)].into();
    h.cycle().await;
    assert!(h.provider.team_script.lock().unwrap().is_empty());
    assert!(
        h.row(&child)
            .await
            .maintenance
            .recovery_preparation
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .is_ok()
    );
    {
        let mut rows = h.store.rows.lock().unwrap();
        rows.get_mut(&child)
            .unwrap()
            .maintenance
            .recovery_preparation = None;
        rows.get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0]
            .step = RecoveryStep::Inspect;
    }
    h.provider.team_calls.lock().unwrap().clear();
    h.provider.team_mutations.lock().unwrap().clear();
    (h, mother, child)
}

async fn tick(
    h: &Harness,
    mother: &str,
    outcomes: Vec<Result<TeamOutcome, ProviderAdminErrorKind>>,
) {
    {
        let mut rows = h.store.rows.lock().unwrap();
        let row = rows.get_mut(mother).unwrap();
        for task in &mut row.maintenance.team.recovery.tasks {
            task.next_at = Utc::now() - Duration::seconds(1);
        }
    }
    *h.provider.team_script.lock().unwrap() = outcomes.into();
    h.cycle().await;
    assert!(
        h.provider.team_script.lock().unwrap().is_empty(),
        "the intended provider path must execute"
    );
}
async fn task(h: &Harness, mother: &str) -> RecoveryTask {
    h.row(mother).await.maintenance.team.recovery.tasks[0].clone()
}
async fn control(
    h: &Harness,
    mother: &str,
    operation: RecoveryControl,
) -> Result<serde_json::Value, gateway_admin::model::AdminError> {
    h.services
        .relogin()
        .team_desk(
            DeskRequest::ControlRecovery {
                id: mother.into(),
                revision: h.row(mother).await.revision,
                task_id: task(h, mother).await.id,
                operation,
            },
            &context("recovery-control"),
        )
        .await
}

#[tokio::test]
async fn recovery_four_combinations_use_correct_principals_and_release_reservation() {
    for join in [RecoveryJoin::MotherInvite, RecoveryJoin::ChildRequest] {
        for remove in [RecoveryRemove::MotherKick, RecoveryRemove::ChildLeave] {
            let (h, mother, child) = setup(join, remove).await;
            tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
            tick(
                &h,
                &mother,
                vec![Ok(snapshot("held")), Ok(empty()), Ok(empty())],
            )
            .await;
            let mut invite = empty();
            invite.invited = join == RecoveryJoin::MotherInvite;
            invite.requested = join == RecoveryJoin::ChildRequest;
            tick(
                &h,
                &mother,
                vec![Ok(snapshot("held")), Ok(invite), Ok(empty())],
            )
            .await;
            tick(&h, &mother, vec![Ok(snapshot("joined"))]).await;
            assert_eq!(task(&h, &mother).await.step, RecoveryStep::Dwell);
            tick(&h, &mother, vec![Ok(snapshot("joined"))]).await;
            tick(&h, &mother, vec![Ok(snapshot("joined")), Ok(empty())]).await;
            tick(&h, &mother, vec![Ok(snapshot("switched"))]).await;
            if remove == RecoveryRemove::ChildLeave {
                tick(&h, &mother, vec![Ok(snapshot("switched"))]).await;
                assert_eq!(task(&h, &mother).await.step, RecoveryStep::PrepareExit);
                let mut prepared = empty();
                prepared.session = h.row(&child).await.maintenance.session;
                tick(&h, &mother, vec![Ok(snapshot("switched")), Ok(prepared)]).await;
            }
            tick(&h, &mother, vec![Ok(snapshot("switched")), Ok(empty())]).await;
            let mut released = snapshot("outside");
            // Other members may consume capacity after the switch; one free seat is sufficient.
            released.snapshot.as_mut().unwrap().seats[0].available = Some(1);
            tick(&h, &mother, vec![Ok(released)]).await;
            tick(&h, &mother, vec![]).await;
            assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Succeeded);
            assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
            assert!(h.accounts.accounts.lock().unwrap().is_empty());
            let calls = h.provider.team_calls.lock().unwrap();
            assert_eq!(
                calls
                    .iter()
                    .filter(|c| c.0 == TeamOperation::PrepareLogin)
                    .count(),
                usize::from(remove == RecoveryRemove::ChildLeave)
            );
            let mutations: Vec<_> = calls
                .iter()
                .filter(|c| {
                    !matches!(
                        c.0,
                        TeamOperation::RecoverySnapshot
                            | TeamOperation::Inspect
                            | TeamOperation::PrepareLogin
                    )
                })
                .map(|c| (c.0, c.1.as_str()))
                .collect();
            assert_eq!(
                mutations,
                vec![
                    if join == RecoveryJoin::MotherInvite {
                        (TeamOperation::Invite, "mother@example.invalid")
                    } else {
                        (TeamOperation::RequestJoin, "child@example.invalid")
                    },
                    if join == RecoveryJoin::MotherInvite {
                        (TeamOperation::Accept, "child@example.invalid")
                    } else {
                        (TeamOperation::Approve, "mother@example.invalid")
                    },
                    (TeamOperation::SwitchSeat, "mother@example.invalid"),
                    if remove == RecoveryRemove::MotherKick {
                        (TeamOperation::RecoveryRemove, "mother@example.invalid")
                    } else {
                        (TeamOperation::RecoveryLeave, "child@example.invalid")
                    },
                ]
            );
            assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn unknown_invite_is_not_replayed_on_resume_and_can_be_reconciled() {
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
    assert!(task(&h, &mother).await.join_sent);
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Failed);
    control(&h, &mother, RecoveryControl::Resume).await.unwrap();
    tick(&h, &mother, vec![Ok(snapshot("held")), Ok(empty())]).await;
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Failed);
    control(&h, &mother, RecoveryControl::Resume).await.unwrap();
    tick(&h, &mother, vec![Ok(snapshot("joined"))]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Dwell);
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
async fn cancel_unstarted_and_manual_exit_have_distinct_terminal_results() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    control(&h, &mother, RecoveryControl::Cancel).await.unwrap();
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Cancelled);
    assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
    for operation in [RecoveryControl::MotherKick, RecoveryControl::ChildLeave] {
        let (h, mother, child) =
            setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
        control(&h, &mother, operation).await.unwrap();
        if matches!(operation, RecoveryControl::ChildLeave) {
            tick(&h, &mother, vec![Ok(snapshot("joined"))]).await;
            assert_eq!(
                task(&h, &mother).await.step,
                RecoveryStep::PrepareManualExit
            );
            let mut prepared = empty();
            prepared.session = h.row(&child).await.maintenance.session;
            tick(&h, &mother, vec![Ok(snapshot("joined")), Ok(prepared)]).await;
        }
        tick(&h, &mother, vec![Ok(snapshot("joined")), Ok(empty())]).await;
        tick(&h, &mother, vec![Ok(snapshot("held"))]).await;
        assert!(task(&h, &mother).await.message.contains("仍有临停记录"));
        tick(&h, &mother, vec![]).await;
        assert_eq!(task(&h, &mother).await.status, RecoveryStatus::ManualDone);
        assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
        assert!(
            !h.provider
                .team_calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.0 == TeamOperation::SwitchSeat)
        );
    }
}

#[tokio::test]
async fn recovery_pending_blocks_profile_changes_and_material_deletion() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    assert!(
        h.services
            .relogin()
            .team_register(
                &mother,
                h.row(&mother).await.revision,
                false,
                &context("unregister")
            )
            .await
            .is_err()
    );
    assert!(
        h.services
            .relogin()
            .delete(std::slice::from_ref(&child))
            .await
            .is_err()
    );
    control(&h, &mother, RecoveryControl::Delete).await.unwrap();
    assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
}

#[tokio::test]
async fn switch_unknown_result_requires_explicit_retry_and_keeps_mutation_identity() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    {
        let mut rows = h.store.rows.lock().unwrap();
        let t = &mut rows
            .get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0];
        t.step = RecoveryStep::Switch;
        t.status = RecoveryStatus::Waiting;
    }
    let original = task(&h, &mother).await;
    tick(
        &h,
        &mother,
        vec![
            Ok(snapshot("joined")),
            Err(ProviderAdminErrorKind::Unavailable),
        ],
    )
    .await;
    assert!(task(&h, &mother).await.switch_sent);
    control(&h, &mother, RecoveryControl::Resume).await.unwrap();
    tick(&h, &mother, vec![Ok(snapshot("joined"))]).await;
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == TeamOperation::SwitchSeat)
            .count(),
        1
    );
    control(&h, &mother, RecoveryControl::Pause).await.unwrap();
    control(&h, &mother, RecoveryControl::Retry).await.unwrap();
    tick(&h, &mother, vec![Ok(snapshot("joined")), Ok(empty())]).await;
    let retried = task(&h, &mother).await;
    let mutation = (original.flow_id, original.mutation_id);
    assert_eq!((retried.flow_id, retried.mutation_id), mutation);
    assert_eq!(
        h.provider
            .team_mutations
            .lock()
            .unwrap()
            .iter()
            .filter_map(Clone::clone)
            .collect::<Vec<_>>(),
        vec![mutation.clone(), mutation]
    );
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == TeamOperation::SwitchSeat)
            .count(),
        2
    );
    tick(&h, &mother, vec![Ok(snapshot("switched"))]).await;
    assert_eq!(task(&h, &mother).await.step, RecoveryStep::Remove);
}

#[tokio::test]
async fn batch_control_failure_is_atomic_and_stale_revision_cannot_resume() {
    let (h, mother, child) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    let revision = h.row(&mother).await.revision;
    let id = task(&h, &mother).await.id;
    assert!(
        h.services
            .relogin()
            .team_desk(
                DeskRequest::ControlRecoveries {
                    id: mother.clone(),
                    revision,
                    task_ids: vec![id.clone(), "missing-task".into()],
                    operation: RecoveryControl::Delete,
                },
                &context("atomic-delete")
            )
            .await
            .is_err()
    );
    assert_eq!(task(&h, &mother).await.id, id);
    assert_eq!(
        h.row(&child).await.maintenance.recovery_owner.as_deref(),
        Some(id.as_str())
    );
    control(&h, &mother, RecoveryControl::Pause).await.unwrap();
    assert!(
        h.services
            .relogin()
            .team_desk(
                DeskRequest::ControlRecovery {
                    id: mother.clone(),
                    revision,
                    task_id: id,
                    operation: RecoveryControl::Resume,
                },
                &context("stale-resume")
            )
            .await
            .is_err()
    );
    assert_eq!(task(&h, &mother).await.status, RecoveryStatus::Paused);
}

#[tokio::test]
async fn running_recovery_pause_and_delete_fence_delayed_results() {
    for operation in [RecoveryControl::Pause, RecoveryControl::Delete] {
        let (h, mother, child) =
            setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(200);
        *h.provider.team_script.lock().unwrap() = [Ok(snapshot("held"))].into();
        let running = h.task.run_cycle(cycle_context());
        let edit = async {
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while h.provider.team_calls.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            control(&h, &mother, operation).await.unwrap();
        };
        let (result, ()) = tokio::join!(running, edit);
        result.unwrap();
        let row = h.row(&mother).await;
        if matches!(operation, RecoveryControl::Delete) {
            assert!(row.maintenance.team.recovery.tasks.is_empty());
            assert!(h.row(&child).await.maintenance.recovery_owner.is_none());
        } else {
            assert_eq!(
                row.maintenance.team.recovery.tasks[0].status,
                RecoveryStatus::Paused
            );
            assert!(h.row(&child).await.maintenance.recovery_owner.is_some());
        }
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
        assert!(
            h.provider
                .team_mutations
                .lock()
                .unwrap()
                .iter()
                .all(Option::is_none)
        );
    }
}

#[tokio::test]
async fn interrupted_sent_join_reconciles_without_replaying_mutation() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    {
        let mut rows = h.store.rows.lock().unwrap();
        let task = &mut rows
            .get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0];
        task.status = RecoveryStatus::Running;
        task.step = RecoveryStep::Join;
        task.join_sent = true;
    }
    let mut invited = empty();
    invited.invited = true;
    tick(&h, &mother, vec![Ok(snapshot("held")), Ok(invited)]).await;
    let task = task(&h, &mother).await;
    assert_eq!(task.step, RecoveryStep::Confirm);
    assert_eq!(task.status, RecoveryStatus::Waiting);
    assert!(task.join_sent);
    assert!(
        task.events
            .iter()
            .any(|event| event.message.contains("任务中断"))
    );
    assert!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| matches!(
                call.0,
                TeamOperation::RecoverySnapshot | TeamOperation::Inspect
            ))
    );
}

#[tokio::test]
async fn recovery_lanes_preserve_capacity_cooldown_and_paused_exit_ownership() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    let mut first = task(&h, &mother).await;
    let now = Utc::now();
    first.step = RecoveryStep::Dwell;
    first.next_at = now;
    first.settings.concurrency = 1;
    let mut second = first.clone();
    second.id = "second-task".into();
    second.step = RecoveryStep::Inspect;
    let mut state = RecoveryState {
        tasks: vec![first, second],
    };
    state.tasks[0].next_at = now + Duration::minutes(5);
    assert!(
        state.allows(&state.tasks[1], now),
        "dwelling must not consume login preparation concurrency"
    );
    state.tasks[1].settings.concurrency = 2;
    assert!(state.allows(&state.tasks[1], now));
    state.tasks[0].entry_ready_at = Some(now + Duration::seconds(10));
    assert!(!state.allows(&state.tasks[1], now));
    state.tasks[0].workspace_id = "other-workspace".into();
    assert!(
        state.allows(&state.tasks[1], now),
        "cooldown belongs only to its workspace"
    );
    state.tasks[0].workspace_id = state.tasks[1].workspace_id.clone();
    state.tasks[0].entry_ready_at = None;
    state.tasks[0].step = RecoveryStep::Switch;
    state.tasks[0].lane = true;
    state.tasks[0].status = RecoveryStatus::Paused;
    state.tasks[1].step = RecoveryStep::Switch;
    assert!(
        !state.allows(&state.tasks[1], now),
        "paused exit retains exclusive seat ownership"
    );
    state.tasks[1].step = RecoveryStep::Inspect;
    assert!(
        state.allows(&state.tasks[1], now),
        "entrance remains independent of the exit lane"
    );
}

#[tokio::test]
async fn workspace_lanes_are_shared_across_mothers_and_survive_pauses() {
    let (h, mother, _) = setup(RecoveryJoin::MotherInvite, RecoveryRemove::MotherKick).await;
    let other = h.import("other-mother@example.invalid").await;
    let mut owned = task(&h, &mother).await;
    owned.status = RecoveryStatus::Paused;
    owned.step = RecoveryStep::Join;
    owned.entry_lane = true;
    {
        let mut rows = h.store.rows.lock().unwrap();
        rows.get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0] = owned.clone();
        let mut waiting = owned.clone();
        waiting.id = "other-task".into();
        waiting.status = RecoveryStatus::Queued;
        waiting.step = RecoveryStep::Inspect;
        waiting.entry_lane = false;
        rows.get_mut(&other).unwrap().maintenance.team.mother = true;
        rows.get_mut(&other)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks
            .push(waiting);
    }
    h.cycle().await;
    assert!(
        h.provider.team_calls.lock().unwrap().is_empty(),
        "another mother cannot steal the entry lane"
    );
    {
        let mut rows = h.store.rows.lock().unwrap();
        let t = &mut rows
            .get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0];
        t.entry_lane = false;
        t.step = RecoveryStep::Switch;
        t.lane = true;
        rows.get_mut(&other)
            .unwrap()
            .maintenance
            .team
            .recovery
            .tasks[0]
            .step = RecoveryStep::Switch;
    }
    h.cycle().await;
    assert!(
        h.provider.team_calls.lock().unwrap().is_empty(),
        "another mother cannot steal the exit lane"
    );
}
