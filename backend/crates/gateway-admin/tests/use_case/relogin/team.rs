use super::*;
use gateway_admin::model::team_maintenance::*;
use gateway_admin::ports::store::AccountStore;

fn outcome(member: bool) -> TeamOutcome {
    TeamOutcome {
        snapshot: None,
        member: member.then(|| TeamMember {
            id: "member-child".into(),
            email: "child@example.invalid".into(),
            name: "Child".into(),
            role: "standard-user".into(),
            seat_type: "default".into(),
            active: true,
            reclaimable_seat_type: None,
        }),
        invited: false,
        requested: false,
        session: None,
    }
}
async fn setup() -> (Harness, String, String) {
    let h = Harness::new(vec![]).await;
    let mother = h.import("mother@example.invalid").await;
    let child = h.import("child@example.invalid").await;
    h.services
        .relogin()
        .team_register(
            &mother,
            h.row(&mother).await.revision,
            true,
            &context("team-test"),
        )
        .await
        .unwrap();
    (h, mother, child)
}
async fn command(h: &Harness, mother: &str, child: &str, action: TeamAction) -> TeamCommand {
    TeamCommand {
        id: mother.into(),
        revision: h.row(mother).await.revision,
        action,
        workspace_id: "workspace-team".into(),
        seat_type: "default".into(),
        targets: vec![TeamTarget {
            entry_id: Some(child.into()),
            revision: Some(h.row(child).await.revision),
            email: None,
            member_id: None,
            source_workspace_id: None,
        }],
        enrollment: None,
        confirm: Some("maintain_team".into()),
    }
}

#[tokio::test]
async fn team_invite_uses_two_principals_and_confirms_membership_before_success() {
    let (h, mother, child) = setup().await;
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(outcome(true)),
    ]
    .into();
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("team-test"),
        )
        .await
        .unwrap();
    h.cycle().await;
    {
        let calls = h.provider.team_calls.lock().unwrap();
        assert_eq!(
            calls.iter().map(|c| c.0).collect::<Vec<_>>(),
            vec![
                TeamOperation::Inspect,
                TeamOperation::Invite,
                TeamOperation::Accept,
                TeamOperation::Inspect
            ]
        );
        assert_eq!(calls[0].1, "mother@example.invalid");
        assert_eq!(calls[2].1, "child@example.invalid");
        assert!(calls.iter().all(|c| c.2 == "workspace-team"));
    }
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
    assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn team_existing_member_skips_invite_and_accept() {
    let (h, mother, child) = setup().await;
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(true)));
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("team-test"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .items[0]
            .status,
        TeamTaskStatus::Succeeded
    );
}

#[tokio::test]
async fn team_failed_effect_waits_for_explicit_reconciliation_without_replaying() {
    let (h, mother, child) = setup().await;
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(false)), Err(ProviderAdminErrorKind::Unavailable)].into();
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("team-test"),
        )
        .await
        .unwrap();
    h.cycle().await;
    h.cycle().await;
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Uncertain
    );
    let another_mother = h.import("another-mother@example.invalid").await;
    h.services
        .relogin()
        .team_register(
            &another_mother,
            h.row(&another_mother).await.revision,
            true,
            &context("another-mother"),
        )
        .await
        .unwrap();
    for target in [&child, &mother] {
        assert!(
            h.services
                .relogin()
                .team_start(
                    command(&h, &another_mother, target, TeamAction::Invite).await,
                    &context("conflicting-team"),
                )
                .await
                .is_err(),
            "an uncertain task must retain both child and mother reservations"
        );
    }
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(true)));
    h.services
        .relogin()
        .team_resume_or_cancel(
            &mother,
            h.row(&mother).await.revision,
            true,
            &context("resume"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        h.provider.team_calls.lock().unwrap().last().unwrap().0,
        TeamOperation::Inspect
    );
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
}

#[tokio::test]
async fn team_stale_child_and_missing_confirmation_do_not_submit_upstream() {
    let (h, mother, child) = setup().await;
    let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
    cmd.targets[0].revision = Some(0);
    assert!(
        h.services
            .relogin()
            .team_start(cmd, &context("bad"))
            .await
            .is_err()
    );
    let mut cmd = command(&h, &mother, &child, TeamAction::Kick).await;
    cmd.confirm = None;
    assert!(
        h.services
            .relogin()
            .team_start(cmd, &context("bad"))
            .await
            .is_err()
    );
    assert!(h.provider.team_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn team_owner_is_never_removed_and_missing_members_are_not_deleted() {
    for owner in [true, false] {
        let (h, mother, child) = setup().await;
        let mut result = outcome(owner);
        if owner {
            result.member.as_mut().unwrap().role = "account-owner".into();
        }
        h.provider.team_script.lock().unwrap().push_back(Ok(result));
        h.services
            .relogin()
            .team_start(
                command(&h, &mother, &child, TeamAction::Kick).await,
                &context("kick"),
            )
            .await
            .unwrap();
        h.cycle().await;
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
        assert_eq!(
            h.services
                .relogin()
                .team_detail(&mother)
                .await
                .unwrap()
                .batch
                .unwrap()
                .status,
            if owner {
                TeamTaskStatus::Failed
            } else {
                TeamTaskStatus::Succeeded
            }
        );
    }
}

#[tokio::test]
async fn team_departures_preserve_pool_state_without_runtime_maintenance_guards() {
    for action in [
        TeamAction::Kick,
        TeamAction::Leave,
        TeamAction::MergePersonal,
    ] {
        let (h, mother, child) = setup().await;
        let mut pooled = account(false);
        pooled.email = Some("child@example.invalid".into());
        pooled.upstream_account_id = Some(if action == TeamAction::MergePersonal {
            "workspace-personal".into()
        } else {
            "workspace-team".into()
        });
        let mut other_workspace = pooled.clone();
        other_workspace.id = "acct_other_workspace".into();
        other_workspace.upstream_account_id = Some("workspace-other".into());
        other_workspace.enabled = false;
        h.accounts
            .set_accounts(vec![pooled.clone(), other_workspace.clone()]);
        let mut cmd = command(&h, &mother, &child, action).await;
        let expected = if action == TeamAction::MergePersonal {
            cmd.targets[0].source_workspace_id = Some("workspace-personal".into());
            *h.provider.team_script.lock().unwrap() =
                [Ok(outcome(true)), Ok(outcome(false))].into();
            vec![TeamOperation::Inspect, TeamOperation::MergePersonal]
        } else {
            *h.provider.team_script.lock().unwrap() =
                [Ok(outcome(true)), Ok(outcome(true)), Ok(outcome(false))].into();
            vec![
                TeamOperation::Inspect,
                if action == TeamAction::Kick {
                    TeamOperation::Remove
                } else {
                    TeamOperation::Leave
                },
                TeamOperation::Inspect,
            ]
        };
        h.services
            .relogin()
            .team_start(cmd, &context("depart-without-pool-change"))
            .await
            .unwrap();
        // This harness supplies no runtime maintenance-guard implementation.
        // Team actions must still complete for accounts already in the pool.
        h.cycle().await;
        let view = h.services.relogin().team_detail(&mother).await.unwrap();
        assert_eq!(view.batch.unwrap().status, TeamTaskStatus::Succeeded);
        assert_eq!(
            h.provider
                .team_calls
                .lock()
                .unwrap()
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            expected
        );
        for original in [pooled, other_workspace] {
            let current = h
                .accounts
                .credential_details(
                    &gateway_core::routing::ProviderKind::new("openai").unwrap(),
                    &gateway_core::account::ProviderAccountId::new(original.id.clone()).unwrap(),
                )
                .await
                .unwrap()
                .unwrap()
                .credential;
            assert_eq!(current, original);
        }
        assert!(h.provider.relogin_requests.lock().unwrap().is_empty());
        assert!(h.accounts.import_settings().is_empty());
    }
}

#[tokio::test]
async fn team_uncertain_departure_does_not_block_existing_automatic_relogin() {
    for action in [TeamAction::Kick, TeamAction::Leave] {
        let (h, mother, child) = setup().await;
        let mut pooled = account(false);
        pooled.email = Some("child@example.invalid".into());
        h.accounts.set_accounts(vec![pooled.clone()]);
        *h.provider.team_script.lock().unwrap() =
            [Ok(outcome(true)), Err(ProviderAdminErrorKind::Unavailable)].into();
        h.services
            .relogin()
            .team_start(
                command(&h, &mother, &child, action).await,
                &context("departure-unconfirmed"),
            )
            .await
            .unwrap();
        h.cycle().await;
        assert_eq!(
            h.row(&mother).await.maintenance.team.batch.unwrap().status,
            TeamTaskStatus::Uncertain
        );
        assert!(h.provider.relogin_requests.lock().unwrap().is_empty());

        pooled.credential_state = CredentialState::Expired;
        pooled.last_error_reason = Some(AccountErrorReason::CredentialExpired);
        h.accounts.set_accounts(vec![pooled]);
        *h.provider.relogin_result.lock().unwrap() = None;
        h.cycle().await;

        assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
        let refreshed = h.row(&child).await;
        assert_eq!(refreshed.status, ReloginStatus::Failed);
        assert_eq!(refreshed.automatic_attempts, 1);
        assert!(refreshed.next_attempt_at.is_some());
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
        let pending = h.row(&mother).await.maintenance.team.batch.unwrap();
        assert_eq!(pending.status, TeamTaskStatus::Uncertain);
        assert_eq!(pending.items[0].step, TeamStep::Remove);
    }
}

#[tokio::test]
async fn team_removal_verification_never_loops_delete_on_stale_membership() {
    let (h, mother, child) = setup().await;
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(true)), Ok(outcome(true)), Ok(outcome(true))].into();
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Kick).await,
            &context("kick"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == TeamOperation::Remove)
            .count(),
        1
    );
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Failed
    );
}

#[tokio::test]
async fn team_replacement_material_cancels_work_and_no_late_step_overwrites_it() {
    let (h, mother, child) = setup().await;
    *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_millis(200);
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(false)));
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("start"),
        )
        .await
        .unwrap();
    let running = h.task.run_cycle(cycle_context());
    let edit = async {
        while h.provider.team_calls.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        h.services
            .relogin()
            .import(
                "child@example.invalid----replacement-test-only----JBSWY3DPEHPK3PXP",
                true,
            )
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(running, edit);
    result.unwrap();
    assert_eq!(h.row(&child).await.password, "replacement-test-only");
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
    assert_ne!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
}

#[tokio::test]
async fn team_private_context_and_credentials_are_absent_from_public_views() {
    let (h, mother, child) = setup().await;
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("private-team-context"),
        )
        .await
        .unwrap();
    let view =
        serde_json::to_string(&h.services.relogin().team_detail(&mother).await.unwrap()).unwrap();
    for private in [
        "password",
        "mfa_secret",
        "web_session",
        "private-team-context",
        "JBSWY3DPEHPK3PXP",
    ] {
        assert!(!view.contains(private));
    }
    let list = h.services.relogin().list().await.unwrap();
    assert!(
        list.items
            .iter()
            .find(|e| e.id == mother)
            .unwrap()
            .team
            .batch
            .as_ref()
            .unwrap()
            .items
            .is_empty()
    );
}

#[tokio::test]
async fn team_join_creates_only_target_workspace_and_preserves_existing_account() {
    let (h, mother, child) = setup().await;
    let mut previous = account(false);
    previous.email = Some("child@example.invalid".into());
    previous.upstream_account_id = Some("workspace-personal".into());
    previous.enabled = false;
    h.accounts.set_accounts(vec![previous.clone()]);
    let mut prior_login = h.row(&child).await;
    prior_login.status = ReloginStatus::Ready;
    prior_login.target = Some(ReloginTarget::from_account(&previous).unwrap());
    prior_login.selected_workspace_id = Some("workspace-personal".into());
    prior_login.synced_at = Some(Utc::now());
    prior_login.message = "Previous personal workspace login".into();
    prior_login.begin_attempt();
    prior_login.update_attempt();
    let prior_attempt = prior_login.last_attempt.clone().unwrap();
    let prior_revision = prior_login.revision;
    prior_login.revision += 1;
    h.store
        .save(&prior_login, Some(prior_revision))
        .await
        .unwrap();
    let mut verified = credential();
    verified.email = "child@example.invalid".into();
    *h.provider.relogin_result.lock().unwrap() = Some(verified);
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(true)));
    let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
    let mut settings = template_config().settings().unwrap();
    settings.custom_name = Some("Team child".into());
    cmd.enrollment =
        Some(ReloginEnrollment::new(settings.clone(), None, context("team-create")).unwrap());
    h.services
        .relogin()
        .team_start(cmd, &context("team-start"))
        .await
        .unwrap();
    h.cycle().await;
    let view = h.services.relogin().team_detail(&mother).await.unwrap();
    assert_eq!(view.batch.unwrap().status, TeamTaskStatus::Succeeded);
    assert_eq!(h.accounts.import_settings().len(), 1);
    assert_eq!(
        h.accounts.import_settings()[0]
            .as_ref()
            .unwrap()
            .custom_name,
        settings.custom_name
    );
    assert_eq!(
        h.row(&child).await.target.unwrap().workspace_id,
        "workspace-team"
    );
    let original = h
        .accounts
        .credential_details(
            &gateway_core::routing::ProviderKind::new("openai").unwrap(),
            &gateway_core::account::ProviderAccountId::new(previous.id).unwrap(),
        )
        .await
        .unwrap()
        .unwrap()
        .credential;
    assert_eq!(
        original.upstream_account_id.as_deref(),
        Some("workspace-personal")
    );
    assert!(!original.enabled);
    let history = h.services.relogin().history(&child, None).await.unwrap();
    let retained = history
        .items
        .iter()
        .find(|attempt| attempt.id == prior_attempt.id)
        .unwrap();
    assert_eq!(
        serde_json::to_value(retained).unwrap(),
        serde_json::to_value(&prior_attempt).unwrap()
    );
    let current = h.row(&child).await.last_attempt.unwrap();
    assert_ne!(current.id, prior_attempt.id);
    assert_eq!(current.workspace_id.as_deref(), Some("workspace-team"));
    assert_eq!(current.push_result, ReloginPushResult::Succeeded);
    assert_eq!(
        current.account_id.as_deref(),
        Some(h.row(&child).await.target.unwrap().account_id.as_str())
    );
    let list = h.services.relogin().list().await.unwrap();
    let imported = list.items.iter().find(|row| row.id == child).unwrap();
    assert_eq!(imported.recovery.state, "idle");
    assert_eq!(
        imported.preferred_workspace_id.as_deref(),
        Some("workspace-team")
    );
}

#[tokio::test]
async fn team_quality_failure_is_visible_and_resume_does_not_repeat_import_or_login() {
    let (h, mother, child) = setup().await;
    let mut verified = credential();
    verified.email = "child@example.invalid".into();
    *h.provider.relogin_result.lock().unwrap() = Some(verified);
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(true)));
    let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
    cmd.enrollment = Some(
        ReloginEnrollment::new(
            template_config().settings().unwrap(),
            None,
            context("team-create"),
        )
        .unwrap()
        .with_quality_template(Some(
            gateway_admin::model::quality_ops::QualityTemplateSelection {
                id: "unavailable-template".into(),
                revision: 1,
            },
        )),
    );
    h.services
        .relogin()
        .team_start(cmd, &context("team-start"))
        .await
        .unwrap();
    h.cycle().await;
    let batch = h
        .services
        .relogin()
        .team_detail(&mother)
        .await
        .unwrap()
        .batch
        .unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Uncertain);
    assert_eq!(batch.items[0].step, TeamStep::ApplyQuality);
    assert!(batch.items[0].pool_account_id.is_some());
    h.services
        .relogin()
        .team_resume_or_cancel(
            &mother,
            h.row(&mother).await.revision,
            true,
            &context("retry-template"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(h.accounts.import_settings().len(), 1);
    assert_eq!(h.provider.relogin_requests.lock().unwrap().len(), 1);
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Uncertain
    );
    h.services
        .relogin()
        .team_resume_or_cancel(
            &mother,
            h.row(&mother).await.revision,
            false,
            &context("stop-template"),
        )
        .await
        .unwrap();
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Cancelled
    );
    assert!(h.row(&child).await.target.is_some());
}

#[tokio::test]
async fn team_pending_enrollment_cannot_be_replaced_by_team_work() {
    let (h, mother, child) = setup().await;
    {
        let mut rows = h.store.rows.lock().unwrap();
        rows.get_mut(&child).unwrap().enrollment = Some(
            ReloginEnrollment::new(
                template_config().settings().unwrap(),
                None,
                context("prior-plan"),
            )
            .unwrap(),
        );
    }
    assert!(
        h.services
            .relogin()
            .team_start(
                command(&h, &mother, &child, TeamAction::Invite).await,
                &context("team-start")
            )
            .await
            .is_err()
    );
    assert!(h.provider.team_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn team_resume_after_remove_only_rechecks_absence() {
    let (h, mother, child) = setup().await;
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(true)), Ok(outcome(true)), Ok(outcome(true))].into();
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Kick).await,
            &context("kick"),
        )
        .await
        .unwrap();
    h.cycle().await;
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(outcome(false)));
    h.services
        .relogin()
        .team_resume_or_cancel(
            &mother,
            h.row(&mother).await.revision,
            true,
            &context("verify"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == TeamOperation::Remove)
            .count(),
        1
    );
    assert_eq!(
        h.services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
}

#[tokio::test]
async fn team_existing_request_is_approved_instead_of_sent_another_invitation() {
    let (h, mother, child) = setup().await;
    let mut pending = outcome(false);
    pending.requested = true;
    *h.provider.team_script.lock().unwrap() =
        [Ok(pending), Ok(outcome(false)), Ok(outcome(true))].into();
    h.services
        .relogin()
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("join"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0)
            .collect::<Vec<_>>(),
        vec![
            TeamOperation::Inspect,
            TeamOperation::Approve,
            TeamOperation::Inspect
        ]
    );
}
