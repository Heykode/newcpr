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
            joined_at: None,
            deactivated_at: None,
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
fn snapshot() -> TeamOutcome {
    TeamOutcome {
        snapshot: Some(TeamSnapshot {
            workspace_id: "workspace-team".into(),
            name: "Team".into(),
            plan_type: Some("team".into()),
            expires_at: None,
            checked_at: Utc::now(),
            members_unavailable: false,
            invitations_unavailable: false,
            members: outcome(true).member.into_iter().collect(),
            held_members: None,
            invitations: vec![],
            seats: vec![TeamSeat {
                seat_type: "default".into(),
                paid: Some(3),
                held: Some(0),
                available: Some(2),
                used: Some(1),
            }],
            seats_error: None,
        }),
        ..outcome(false)
    }
}
async fn command(h: &Harness, mother: &str, child: &str, action: TeamAction) -> TeamCommand {
    TeamCommand {
        id: mother.into(),
        timing: TeamTiming {
            interval_seconds: 0,
            retry_seconds: 0,
            ..Default::default()
        },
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
async fn team_email_input_follows_child_identity_and_cancel_stops_the_batch() {
    use gateway_admin::model::relogin_input::{EmailInput, EmailInputAction};
    for cancel_child in [false, true] {
        let (h, mother, child) = setup().await;
        *h.provider.team_script.lock().unwrap() = [
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(true)),
            Ok(snapshot()),
        ]
        .into();
        h.provider
            .relogin_email_challenge
            .store(true, Ordering::SeqCst);
        h.services
            .relogin()
            .team_start(
                command(&h, &mother, &child, TeamAction::Invite).await,
                &context("team-email-input"),
            )
            .await
            .unwrap();
        let task = h.task.clone();
        let running = tokio::spawn(async move { task.run_cycle(cycle_context()).await });
        let mut previous = String::new();
        for owner in [&mother, &mother, &child, &mother, &mother] {
            let challenge = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    let list = h.services.relogin().list().await.unwrap();
                    let pending: Vec<_> = list
                        .items
                        .into_iter()
                        .filter(|row| row.email_verification.is_some())
                        .collect();
                    if let Some(row) = pending.first() {
                        let challenge = row.email_verification.as_ref().unwrap();
                        if challenge.challenge_id != previous {
                            assert_eq!(pending.len(), 1);
                            assert_eq!(&row.id, owner);
                            break challenge.clone();
                        }
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            previous = challenge.challenge_id.clone();
            let cancel = cancel_child && owner == &child;
            h.services
                .relogin()
                .submit_email_input(
                    owner,
                    EmailInput {
                        challenge_id: challenge.challenge_id,
                        action: if cancel {
                            EmailInputAction::Cancel
                        } else {
                            EmailInputAction::EmailOtp
                        },
                        code: (!cancel).then(|| "123456".into()),
                    },
                )
                .await
                .unwrap();
            if cancel {
                break;
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(3), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            h.services
                .relogin()
                .list()
                .await
                .unwrap()
                .items
                .iter()
                .all(|row| row.email_verification.is_none())
        );
        assert_eq!(
            h.provider.team_calls.lock().unwrap().len(),
            if cancel_child { 2 } else { 5 }
        );
        let batch = h
            .services
            .relogin()
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap();
        assert_eq!(batch.status == TeamTaskStatus::Succeeded, !cancel_child);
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
        Ok(snapshot()),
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
                TeamOperation::Inspect,
                TeamOperation::Snapshot
            ]
        );
        assert_eq!(calls[0].1, "mother@example.invalid");
        assert_eq!(calls[2].1, "child@example.invalid");
        assert_eq!(calls[4].1, "mother@example.invalid");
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
    let team = h.services.relogin().team_detail(&mother).await.unwrap();
    assert!(team.snapshot_error.is_none());
    assert_eq!(team.snapshot.unwrap().members.len(), 1);
    assert_eq!(team.summary.unwrap().seats[0].available, Some(2));
    assert!(team.history.is_empty());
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
        assert_eq!(
            h.provider.team_calls.lock().unwrap().len(),
            if owner { 1 } else { 2 }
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
                TeamOperation::Snapshot,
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
            view.snapshot_error.is_some(),
            action != TeamAction::MergePersonal
        );
        assert!(view.history.is_empty());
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
async fn team_enrollment_preserves_child_routes_unless_explicitly_reset() {
    use gateway_admin::model::relogin_maintenance::ReloginImportEgress;
    for (clear_business, follow_business) in
        [(false, false), (true, true), (false, true), (true, false)]
    {
        let mut proxies = super::enrollment_plan::proxies(true);
        let records = Arc::get_mut(&mut proxies)
            .unwrap()
            .records
            .as_mut()
            .unwrap();
        let mut business = records[0].clone();
        business.id = "business-proxy".into();
        business.proxy =
            gateway_core::account::OutboundProxy::parse("http://business.example:8080").unwrap();
        records.push(business);
        let h = Harness::with_proxies(vec![], Some(proxies)).await;
        let mother = h.import("mother@example.invalid").await;
        let child = h.import("child@example.invalid").await;
        let service = h.services.relogin();
        let ctx = context("team-test");
        service
            .team_register(&mother, h.row(&mother).await.revision, true, &ctx)
            .await
            .unwrap();
        let proxy = Some("maintenance-proxy".to_owned());
        {
            let mut rows = h.store.rows.lock().unwrap();
            let material = rows.get_mut(&child).unwrap();
            material.maintenance.import_egress = Some(ReloginImportEgress {
                request_proxy_source: Some(gateway_core::account::RequestProxySource::Mihomo),
                proxy_id: Some("business-proxy".into()),
                credential_proxy_id: proxy.clone(),
                mode: None,
            });
        }
        let mut verified = credential();
        verified.email = "child@example.invalid".into();
        *h.provider.relogin_result.lock().unwrap() = Some(verified);
        *h.provider.team_script.lock().unwrap() = [
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(true)),
            Ok(snapshot()),
        ]
        .into();
        let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
        let mut settings = template_config().settings().unwrap();
        settings.clear_outbound_proxy = clear_business;
        settings.credential_proxy_id = follow_business.then_some(None);
        settings.egress_mode = None;
        cmd.enrollment = Some(ReloginEnrollment::new(settings, None, ctx.clone()).unwrap());
        service.team_start(cmd, &ctx).await.unwrap();
        h.cycle().await;
        let expected = if follow_business {
            (!clear_business).then_some("http://business.example:8080/")
        } else {
            Some("http://maintenance.example:8080/")
        };
        let calls = h.provider.team_calls.lock().unwrap().clone();
        assert_eq!(
            calls
                .iter()
                .find(|c| c.1 == "child@example.invalid")
                .unwrap()
                .3
                .as_deref(),
            expected
        );
        assert_eq!(
            h.provider.relogin_proxies.lock().unwrap()[0]
                .as_ref()
                .map(|p| p.endpoint()),
            expected.map(str::to_owned)
        );
        let imported = h.accounts.import_settings();
        let settings = imported[0].as_ref().unwrap();
        let expected_id = if follow_business { None } else { proxy };
        assert_eq!(settings.credential_proxy_id, Some(expected_id.clone()));
        assert_eq!(
            settings.request_proxy_source,
            (!clear_business).then_some(gateway_core::account::RequestProxySource::Mihomo)
        );
        let row = h.row(&child).await;
        let saved = row.maintenance.import_egress.unwrap();
        let expected_business = (!clear_business).then_some("business-proxy");
        assert_eq!(saved.proxy_id.as_deref(), expected_business);
        assert_eq!(saved.credential_proxy_id, expected_id);
        let created = h
            .accounts
            .credential_details(
                &gateway_core::routing::ProviderKind::new("openai").unwrap(),
                &gateway_core::account::ProviderAccountId::new(row.target.unwrap().account_id)
                    .unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            created.credential.outbound_proxy_id.as_deref(),
            expected_business
        );
    }
}

#[tokio::test]
async fn team_new_workspace_inherits_only_an_unambiguous_account_route() {
    for (multiple, preferred) in [(false, false), (true, false), (true, true)] {
        let mut original = account(false);
        original.email = Some("child@example.invalid".into());
        original.upstream_account_id = Some("workspace-personal".into());
        original.credential_proxy_id = Some("maintenance-proxy".into());
        original.outbound_proxy_id = Some("maintenance-proxy".into());
        original.outbound_proxy = Some(
            gateway_core::account::OutboundProxy::parse("http://maintenance.example:8080").unwrap(),
        );
        let mut pool = vec![original.clone()];
        if multiple {
            let mut other = original;
            other.id = "acct-other".into();
            other.upstream_account_id = Some("workspace-other".into());
            other.outbound_proxy_id = None;
            other.outbound_proxy = None;
            pool.push(other);
        }
        let h = Harness::with_proxies(pool, Some(super::enrollment_plan::proxies(true))).await;
        let mother = h.import("mother@example.invalid").await;
        let child = h.import("child@example.invalid").await;
        if preferred {
            let mut rows = h.store.rows.lock().unwrap();
            rows.get_mut(&child).unwrap().preferred_workspace_id =
                Some("workspace-personal".into());
        }
        let ctx = context("team-test");
        let service = h.services.relogin();
        service
            .team_register(&mother, h.row(&mother).await.revision, true, &ctx)
            .await
            .unwrap();
        let mut verified = credential();
        verified.email = "child@example.invalid".into();
        *h.provider.relogin_result.lock().unwrap() = Some(verified);
        *h.provider.team_script.lock().unwrap() = [Ok(outcome(true)), Ok(snapshot())].into();
        let mut cmd = command(&h, &mother, &child, TeamAction::RequestJoin).await;
        let mut settings = template_config().settings().unwrap();
        settings.clear_outbound_proxy = false;
        cmd.enrollment = Some(ReloginEnrollment::new(settings, None, ctx.clone()).unwrap());
        service.team_start(cmd, &ctx).await.unwrap();
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        if multiple {
            assert!(batch.items[0].message.contains("工作区出口不同"));
            assert!(h.provider.team_calls.lock().unwrap().is_empty());
            assert!(h.provider.relogin_proxies.lock().unwrap().is_empty());
            assert!(h.accounts.import_settings().is_empty());
        } else {
            assert_eq!(batch.status, TeamTaskStatus::Succeeded);
            let saved = h.row(&child).await.maintenance.import_egress.unwrap();
            assert_eq!(saved.proxy_id.as_deref(), Some("maintenance-proxy"));
            assert_eq!(saved.credential_proxy_id, saved.proxy_id);
            assert_eq!(
                h.accounts.import_settings()[0]
                    .as_ref()
                    .unwrap()
                    .credential_proxy_id,
                Some(saved.proxy_id)
            );
        }
    }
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
            TeamOperation::Inspect,
            TeamOperation::Snapshot
        ]
    );
}

#[tokio::test]
async fn team_approval_recovery_requires_the_requested_seat_before_enrollment() {
    for (actual, allowed) in [("default", false), ("", false), ("prolite", true)] {
        let (h, mother, child) = setup().await;
        let service = h.services.relogin();
        let ctx = context("team-seat");
        let mut verified = credential();
        verified.email = "child@example.invalid".into();
        *h.provider.relogin_result.lock().unwrap() = Some(verified);
        let mut pending = outcome(false);
        pending.requested = true;
        let mut joined = outcome(true);
        joined.member.as_mut().unwrap().seat_type = actual.into();
        *h.provider.team_script.lock().unwrap() = [
            Ok(pending),
            Err(ProviderAdminErrorKind::Unavailable),
            Ok(joined),
        ]
        .into();
        let mut cmd = command(&h, &mother, &child, TeamAction::RequestJoin).await;
        cmd.seat_type = "prolite".into();
        cmd.enrollment = Some(
            ReloginEnrollment::new(template_config().settings().unwrap(), None, ctx.clone())
                .unwrap(),
        );
        service.team_start(cmd, &ctx).await.unwrap();
        h.cycle().await;
        let before = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(before.status, TeamTaskStatus::Uncertain);
        assert_eq!(before.items[0].step, TeamStep::Approve);
        service
            .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
            .await
            .unwrap();
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(h.accounts.import_settings().len(), usize::from(allowed));
        assert_eq!(
            h.provider.relogin_requests.lock().unwrap().len(),
            usize::from(allowed)
        );
        assert_eq!(batch.status == TeamTaskStatus::Succeeded, allowed);
        if !allowed {
            assert_eq!(batch.status, TeamTaskStatus::Failed);
            assert!(batch.items[0].message.contains("席位"));
        }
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
}

#[tokio::test]
async fn team_invite_rechecks_seat_after_acceptance_and_on_resume() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("team-seat");
    let mut premium = outcome(true);
    premium.member.as_mut().unwrap().seat_type = "prolite".into();
    let mut inactive = outcome(true);
    inactive.member.as_mut().unwrap().active = false;
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(premium),
        Ok(inactive),
        Ok(outcome(true)),
    ]
    .into();
    service
        .team_start(command(&h, &mother, &child, TeamAction::Invite).await, &ctx)
        .await
        .unwrap();
    for reason in ["席位", "停用"] {
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(batch.status, TeamTaskStatus::Failed);
        assert!(batch.items[0].message.contains(reason));
        service
            .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
            .await
            .unwrap();
    }
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Succeeded);
    let calls = h.provider.team_calls.lock().unwrap();
    assert_eq!(calls.len(), 6);
    assert!(calls[3..].iter().all(|c| c.0 == TeamOperation::Inspect));
}

#[tokio::test]
async fn team_network_retry_reconciles_mutations_without_resending() {
    let (h, mother, child) = setup().await;
    let mut pending = outcome(false);
    pending.invited = true;
    *h.provider.team_script.lock().unwrap() = [
        Err(ProviderAdminErrorKind::BadGateway),
        Ok(outcome(false)),
        Err(ProviderAdminErrorKind::Ambiguous),
        Ok(pending),
        Ok(outcome(false)),
        Ok(outcome(true)),
        Ok(snapshot()),
    ]
    .into();
    let service = h.services.relogin();
    service
        .team_start(
            command(&h, &mother, &child, TeamAction::Invite).await,
            &context("retry"),
        )
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        service
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
    let calls = h.provider.team_calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.0 == TeamOperation::Invite)
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.0 == TeamOperation::Accept)
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn team_cooldown_allows_unrelated_relogin_with_one_worker_slot() {
    let (h, mother, child) = setup().await;
    h.store.settings.lock().unwrap().concurrency = 1;
    let unrelated = h.import("unrelated@example.invalid").await;
    let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
    cmd.timing.interval_seconds = 15;
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(outcome(false)),
        Ok(outcome(true)),
        Ok(snapshot()),
    ]
    .into();
    h.services
        .relogin()
        .team_start(cmd, &context("cooldown"))
        .await
        .unwrap();
    let observe = async {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
        let mut expired = account(true);
        expired.email = Some("unrelated@example.invalid".into());
        h.accounts.set_accounts(vec![expired]);
        *h.provider.relogin_result.lock().unwrap() = None;
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::from_secs(16);
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        assert_eq!(h.row(&unrelated).await.status, ReloginStatus::Running);
        *h.provider.relogin_delay.lock().unwrap() = std::time::Duration::ZERO;
        // When the cooldown expires the unrelated login still owns the slot.
        tokio::time::sleep(std::time::Duration::from_secs(9)).await;
        assert_eq!(h.row(&unrelated).await.status, ReloginStatus::Running);
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
    };
    tokio::join!(h.cycle(), observe);
    assert_eq!(h.row(&unrelated).await.automatic_attempts, 1);
    assert_eq!(
        h.row(&mother).await.maintenance.team.batch.unwrap().status,
        TeamTaskStatus::Succeeded
    );
}

#[tokio::test(start_paused = true)]
async fn team_workspace_serializes_different_mothers_and_observes_cooldown() {
    let (h, mother, child) = setup().await;
    let other = h.import("another@example.invalid").await;
    let target = h.import("other-child@example.invalid").await;
    let service = h.services.relogin();
    let ctx = context("team-workspace");
    h.store.settings.lock().unwrap().concurrency = 2;
    service
        .team_register(&other, h.row(&other).await.revision, true, &ctx)
        .await
        .unwrap();
    for (owner, kid) in [(&mother, &child), (&other, &target)] {
        let mut cmd = command(&h, owner, kid, TeamAction::Invite).await;
        cmd.timing.interval_seconds = 10;
        service.team_start(cmd, &ctx).await.unwrap();
    }
    // Both invites lose their responses. The second must still wait.
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(false)),
        Err(ProviderAdminErrorKind::Unavailable),
        Ok(outcome(false)),
        Err(ProviderAdminErrorKind::Unavailable),
    ]
    .into();
    let now = tokio::time::Instant::now();
    h.cycle().await;
    h.cycle().await;
    let calls = h.provider.team_calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0].1, calls[1].1);
    assert_ne!(calls[1].1, calls[2].1);
    assert!(now.elapsed().as_secs() >= 10);
}

async fn guided_command(h: &Harness, mother: &str, child: &str) -> TeamCommand {
    use gateway_admin::model::relogin_maintenance::MaintenanceWorkspace;
    {
        let mut rows = h.store.rows.lock().unwrap();
        for (id, workspace, plan) in [
            (mother, "workspace-team", "team"),
            (child, "personal", "free"),
        ] {
            rows.get_mut(id).unwrap().maintenance.view.workspaces = vec![MaintenanceWorkspace {
                id: workspace.into(),
                name: plan.into(),
                plan_type: Some(plan.into()),
                available: true,
            }];
        }
    }
    let mut cmd = command(h, mother, child, TeamAction::WorkspaceMerge).await;
    cmd.confirm = Some("start_workspace_merge".into());
    cmd.targets[0].source_workspace_id = Some("personal".into());
    cmd
}

#[tokio::test]
async fn team_personal_batch_checks_every_source_and_keeps_stopped_items_stopped() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let other = h.import("second-child@example.invalid").await;
    let ctx = context("personal-batch");
    for scenario in ["confirmation", "source", "timing", "ok"] {
        let mut cmd = guided_command(&h, &mother, &child).await;
        cmd.action = TeamAction::MergePersonal;
        cmd.targets
            .extend(guided_command(&h, &mother, &other).await.targets);
        cmd.timing.stop_on_failure = true;
        cmd.confirm = Some("confirm_personal_batch".into());
        match scenario {
            "confirmation" => cmd.confirm = Some("maintain_team".into()),
            "source" => cmd.targets[1].source_workspace_id = Some("stale".into()),
            "timing" => cmd.timing.after_merge = Some(121),
            _ => {}
        }
        let result = service.team_start(cmd, &ctx).await;
        assert_eq!(result.is_ok(), scenario == "ok");
    }
    *h.provider.team_script.lock().unwrap() = [Ok(outcome(false))].into();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.items[0].status, TeamTaskStatus::Failed);
    assert_eq!(batch.items[0].events[0].step, TeamStep::Inspect);
    assert_eq!(batch.items[1].status, TeamTaskStatus::Cancelled);
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    *h.provider.team_script.lock().unwrap() = [Ok(outcome(true)), Ok(outcome(false))].into();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.items[0].status, TeamTaskStatus::Succeeded);
    assert_eq!(
        batch.items[0].events.last().unwrap().step,
        TeamStep::MergePersonal
    );
    assert_eq!(batch.items[1].status, TeamTaskStatus::Cancelled);
    assert_eq!(batch.status, TeamTaskStatus::Cancelled);
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn team_scan_preserves_failed_operation_until_explicitly_closed() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("failed-operation");
    *h.provider.team_script.lock().unwrap() = [Ok(TeamOutcome {
        requested: true,
        ..outcome(false)
    })]
    .into();
    service
        .team_start(command(&h, &mother, &child, TeamAction::Kick).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let before = h.row(&mother).await;
    assert_eq!(
        before.maintenance.team.batch.as_ref().unwrap().status,
        TeamTaskStatus::Failed
    );
    for action in [TeamAction::ScanSeats, TeamAction::Refresh] {
        let mut scan = command(&h, &mother, &child, action).await;
        scan.targets.clear();
        assert!(service.team_start(scan, &ctx).await.is_err());
    }
    assert_eq!(h.row(&mother).await.revision, before.revision);
    service
        .team_resume_or_cancel(&mother, before.revision, false, &ctx)
        .await
        .unwrap();
    let mut scan = command(&h, &mother, &child, TeamAction::Refresh).await;
    scan.targets.clear();
    service.team_start(scan, &ctx).await.unwrap();
    let detail = service.team_detail(&mother).await.unwrap();
    assert_eq!(detail.history[0].status, TeamTaskStatus::Cancelled);
    assert!(detail.history[0].items[0].message.contains("邀请"));
}

#[tokio::test]
async fn team_single_personal_merge_checks_known_directory_before_queueing() {
    let (h, mother, child) = setup().await;
    let mut cmd = guided_command(&h, &mother, &child).await;
    cmd.action = TeamAction::MergePersonal;
    cmd.confirm = Some("maintain_team".into());
    cmd.targets[0].source_workspace_id = Some("stale".into());
    assert!(
        h.services
            .relogin()
            .team_start(cmd, &context("single-source"))
            .await
            .is_err()
    );
    assert!(h.row(&mother).await.maintenance.team.batch.is_none());
}

#[tokio::test]
async fn team_pre_removal_check_does_not_claim_success_with_a_pending_request() {
    for invited in [false, true] {
        let (h, mother, child) = setup().await;
        let service = h.services.relogin();
        let mut cmd = guided_command(&h, &mother, &child).await;
        cmd.action = TeamAction::AutoMergeRemove;
        cmd.confirm = Some("confirm_auto_merge_and_remove".into());
        *h.provider.team_script.lock().unwrap() = [
            Ok(outcome(true)),
            Ok(outcome(false)),
            Ok(TeamOutcome {
                invited,
                requested: !invited,
                ..outcome(false)
            }),
            Ok(snapshot()),
        ]
        .into();
        service
            .team_start(cmd, &context("pending-removal"))
            .await
            .unwrap();
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(batch.status, TeamTaskStatus::Failed);
        assert_eq!(batch.items[0].step, TeamStep::InspectRemoval);
        assert!(
            h.provider
                .team_calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c.0 != TeamOperation::Remove)
        );
    }
}

#[tokio::test]
async fn team_departure_with_pending_invitation_does_not_claim_completion() {
    let (h, mother, child) = setup().await;
    let cmd = command(&h, &mother, &child, TeamAction::Kick).await;
    let service = h.services.relogin();
    *h.provider.team_script.lock().unwrap() = [Ok(TeamOutcome {
        invited: true,
        ..outcome(false)
    })]
    .into();
    service
        .team_start(cmd, &context("team-pending-departure"))
        .await
        .unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Failed);
    assert!(batch.items[0].message.contains("邀请"));
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn team_retry_limits_reject_invalid_values_and_zero_disables_retries() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("team-retry-limits");
    for (interval_seconds, retry_count, retry_seconds) in [(121, 2, 3), (10, 11, 3), (10, 2, 121)] {
        let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
        cmd.timing = TeamTiming {
            interval_seconds,
            retry_count,
            retry_seconds,
            ..Default::default()
        };
        assert!(service.team_start(cmd, &ctx).await.is_err());
    }
    let mut cmd = command(&h, &mother, &child, TeamAction::Invite).await;
    cmd.timing.retry_count = 0;
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(false)),
        Err(ProviderAdminErrorKind::Ambiguous),
        Ok(outcome(true)),
    ]
    .into();
    service.team_start(cmd, &ctx).await.unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Uncertain);
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn team_auto_merge_never_removes_promoted_member_or_repeats_delete() {
    for promoted in [false, true] {
        let (h, mother, child) = setup().await;
        let service = h.services.relogin();
        let ctx = context("auto-merge-guard");
        let mut cmd = guided_command(&h, &mother, &child).await;
        cmd.action = TeamAction::AutoMergeRemove;
        cmd.confirm = Some("confirm_auto_merge_and_remove".into());
        let mut member = outcome(true);
        if promoted {
            member.member.as_mut().unwrap().role = "admin".into();
        }
        *h.provider.team_script.lock().unwrap() = [
            Ok(outcome(true)),
            Ok(outcome(false)),
            Ok(member),
            Err(ProviderAdminErrorKind::Ambiguous),
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(snapshot()),
        ]
        .into();
        service.team_start(cmd, &ctx).await.unwrap();
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(
            batch.status,
            if promoted {
                TeamTaskStatus::Failed
            } else {
                TeamTaskStatus::Succeeded
            }
        );
        let calls = h.provider.team_calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.0 == TeamOperation::Remove)
                .count(),
            usize::from(!promoted)
        );
    }
}

#[tokio::test]
async fn team_lost_transfer_response_never_replays_or_claims_removal() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("merge-verify");
    let mut cmd = guided_command(&h, &mother, &child).await;
    cmd.action = TeamAction::AutoMergeRemove;
    cmd.confirm = Some("confirm_auto_merge_and_remove".into());
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(true)),
        Err(ProviderAdminErrorKind::Ambiguous),
        Ok(outcome(false)),
        Ok(outcome(true)),
    ]
    .into();
    service.team_start(cmd, &ctx).await.unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.items[0].step, TeamStep::VerifyAbsent);
    assert_eq!(batch.status, TeamTaskStatus::Failed);
    assert!(batch.items[0].message.contains("单独移出"));
    *h.provider.team_script.lock().unwrap() = [Ok(outcome(false)), Ok(snapshot())].into();
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Succeeded);
    let calls = h.provider.team_calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.0 == TeamOperation::MergePersonal)
            .count(),
        1
    );
    assert_eq!(calls[2].0, TeamOperation::VerifyMergePersonal);
    assert!(!calls.iter().any(|c| c.0 == TeamOperation::Remove));
}

#[tokio::test]
async fn team_auto_merge_recovery_skips_stopped_children() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("merge-stop");
    let mut cmd = guided_command(&h, &mother, &child).await;
    cmd.action = TeamAction::AutoMerge;
    cmd.confirm = Some("confirm_auto_merge".into());
    let other = h.import("second-child@example.invalid").await;
    cmd.targets
        .extend(guided_command(&h, &mother, &other).await.targets);
    service.team_start(cmd, &ctx).await.unwrap();
    {
        let mut rows = h.store.rows.lock().unwrap();
        let batch = rows
            .get_mut(&mother)
            .unwrap()
            .maintenance
            .team
            .batch
            .as_mut()
            .unwrap();
        batch.status = TeamTaskStatus::Uncertain;
        batch.items[0].status = TeamTaskStatus::Uncertain;
        batch.items[0].step = TeamStep::MergePersonal;
        batch.items[1].status = TeamTaskStatus::Cancelled;
    }
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.items[1].status, TeamTaskStatus::Cancelled);
    *h.provider.team_script.lock().unwrap() = [Ok(outcome(false))].into();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Cancelled);
    assert_eq!(batch.items[0].status, TeamTaskStatus::Succeeded);
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn team_auto_merge_requires_explicit_scope_and_verified_transfer() {
    for remove in [false, true] {
        let (h, mother, child) = setup().await;
        let mut cmd = guided_command(&h, &mother, &child).await;
        let service = h.services.relogin();
        let ctx = context("auto-merge");
        cmd.action = TeamAction::AutoMergeRemove;
        cmd.confirm = Some("confirm_auto_merge".into());
        assert!(service.team_start(cmd, &ctx).await.is_err());
        let mut cmd = guided_command(&h, &mother, &child).await;
        cmd.action = if remove {
            TeamAction::AutoMergeRemove
        } else {
            TeamAction::AutoMerge
        };
        cmd.confirm = Some(
            if remove {
                "confirm_auto_merge_and_remove"
            } else {
                "confirm_auto_merge"
            }
            .into(),
        );
        let mut script = vec![
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(true)),
            Ok(outcome(false)),
        ];
        if remove {
            script.extend([Ok(outcome(true)), Ok(outcome(true)), Ok(outcome(false))]);
        }
        script.push(Ok(snapshot()));
        *h.provider.team_script.lock().unwrap() = script.into();
        service.team_start(cmd, &ctx).await.unwrap();
        h.cycle().await;
        assert_eq!(
            service
                .team_detail(&mother)
                .await
                .unwrap()
                .batch
                .unwrap()
                .status,
            TeamTaskStatus::Succeeded
        );
        let calls = h.provider.team_calls.lock().unwrap();
        assert_eq!(calls[4].0, TeamOperation::MergePersonal);
        assert_eq!(calls[4].1, "child@example.invalid");
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.0 == TeamOperation::Remove)
                .count(),
            usize::from(remove)
        );
        assert!(h.accounts.import_settings().is_empty());
    }
}

#[tokio::test]
async fn mother_uses_shared_maintenance_route_and_child_does_not_inherit_it() {
    for enabled in [true, false] {
        let h = Harness::with_proxies(vec![], Some(super::enrollment_plan::proxies(enabled))).await;
        let mother = h.import("mother@example.invalid").await;
        let child = h.import("child@example.invalid").await;
        let service = h.services.relogin();
        let ctx = context("configure");
        let rev = h.row(&mother).await.revision;
        let result = service
            .team_configure(&mother, rev, true, Some("maintenance-proxy"), &ctx)
            .await;
        assert_eq!(result.is_ok(), enabled);
        if !enabled {
            assert!(!h.row(&mother).await.maintenance.team.mother);
            continue;
        }
        assert!(
            service
                .team_configure(&mother, rev, true, Some(""), &ctx)
                .await
                .is_err()
        );
        *h.provider.team_script.lock().unwrap() = [
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(false)),
            Ok(outcome(true)),
            Ok(snapshot()),
        ]
        .into();
        service
            .team_start(command(&h, &mother, &child, TeamAction::Invite).await, &ctx)
            .await
            .unwrap();
        h.cycle().await;
        {
            let calls = h.provider.team_calls.lock().unwrap();
            assert_eq!(calls.len(), 5);
            for call in calls.iter() {
                assert_eq!(
                    call.3.as_deref(),
                    (call.1 == "mother@example.invalid")
                        .then_some("http://maintenance.example:8080/")
                );
            }
        }
        service
            .team_register(&mother, h.row(&mother).await.revision, false, &ctx)
            .await
            .unwrap();
        let team = service.team_detail(&mother).await.unwrap();
        assert!(!team.mother);
        assert!(team.proxy_id.is_none());
        let route = h.row(&mother).await.maintenance.import_egress.unwrap();
        assert_eq!(
            route.credential_proxy_id.as_deref(),
            Some("maintenance-proxy")
        );
        assert!(team.batch.is_some());
    }
}

#[tokio::test]
async fn unavailable_mother_proxy_blocks_team_and_maintenance_without_direct_fallback() {
    use gateway_admin::model::relogin_maintenance::{
        BatchMaintenanceCommand, MaintenanceAction, MaintenanceCommand,
    };
    let h = Harness::with_proxies(vec![], Some(super::enrollment_plan::proxies(false))).await;
    let mother = h.import("mother@example.invalid").await;
    let child = h.import("child@example.invalid").await;
    let ctx = context("proxy-disabled");
    let service = h.services.relogin();
    // The referenced proxy was disabled after the mother was registered.
    {
        let mut rows = h.store.rows.lock().unwrap();
        let team = &mut rows.get_mut(&mother).unwrap().maintenance.team;
        team.mother = true;
        team.proxy_id = Some("maintenance-proxy".into());
    }
    assert!(
        service
            .maintain(
                MaintenanceCommand {
                    id: mother.clone(),
                    revision: h.row(&mother).await.revision,
                    action: MaintenanceAction::Devices,
                    target: None,
                    device_id_hash: None,
                    confirm: None,
                },
                &ctx,
            )
            .await
            .is_err()
    );
    let queued = service
        .maintain_batch(
            BatchMaintenanceCommand {
                revisions: BTreeMap::from([(mother.clone(), h.row(&mother).await.revision)]),
                action: MaintenanceAction::Workspaces,
                confirm: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert!(queued[0].success);
    h.cycle().await;
    assert_eq!(h.row(&mother).await.maintenance.view.state, "failed");
    service
        .team_start(command(&h, &mother, &child, TeamAction::Invite).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Failed);
    assert!(batch.items[0].message.contains("代理"));
    assert!(h.provider.team_calls.lock().unwrap().is_empty());
    assert!(h.provider.maintenance_routes.lock().unwrap().is_empty());
    assert!(h.provider.relogin_proxies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn workspace_merge_requires_member_action_and_separate_batch_bound_removal() {
    let (h, mother, child) = setup().await;
    let cmd = guided_command(&h, &mother, &child).await;
    let service = h.services.relogin();
    let ctx = context("guided");
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(false)), Ok(outcome(false)), Ok(snapshot())].into();
    service.team_start(cmd, &ctx).await.unwrap();
    h.cycle().await;
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(batch.status, TeamTaskStatus::Waiting);
    assert_eq!(batch.items[0].step, TeamStep::Verify);
    assert_eq!(
        batch.items[0].source_workspace_id.as_deref(),
        Some("personal")
    );
    let revision = h.row(&mother).await.revision;
    assert!(
        service
            .team_register(&mother, revision, false, &ctx)
            .await
            .is_err()
    );
    assert!(
        service
            .team_decide(&mother, revision, true, Some(&batch.id), &ctx)
            .await
            .is_err()
    );
    assert!(
        service
            .team_start(command(&h, &mother, &child, TeamAction::Leave).await, &ctx)
            .await
            .is_err()
    );
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(true)), Ok(outcome(false)), Ok(snapshot())].into();
    service
        .team_resume_or_cancel(&mother, revision, true, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let verified = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert_eq!(verified.status, TeamTaskStatus::Waiting);
    assert_eq!(verified.items[0].step, TeamStep::AwaitRemoval);
    let revision = h.row(&mother).await.revision;
    assert!(
        service
            .team_resume_or_cancel(&mother, revision, true, &ctx)
            .await
            .is_err()
    );
    assert!(
        service
            .team_decide(&mother, revision, true, Some("wrong-task"), &ctx)
            .await
            .is_err()
    );
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(true)), Err(ProviderAdminErrorKind::Unavailable)].into();
    service
        .team_decide(&mother, revision, true, Some(&batch.id), &ctx)
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        service
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Uncertain
    );
    *h.provider.team_script.lock().unwrap() = [Ok(outcome(false)), Ok(snapshot())].into();
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        service
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Succeeded
    );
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
            TeamOperation::Invite,
            TeamOperation::Snapshot,
            TeamOperation::Inspect,
            TeamOperation::VerifyMergePersonal,
            TeamOperation::Snapshot,
            TeamOperation::Inspect,
            TeamOperation::Remove,
            TeamOperation::Inspect,
            TeamOperation::Snapshot
        ]
    );
    assert!(h.accounts.import_settings().is_empty());
}

#[tokio::test]
async fn workspace_merge_requires_new_confirmation_after_pre_removal_check_fails() {
    let (h, mother, child) = setup().await;
    let ctx = context("remove-check");
    let service = h.services.relogin();
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(true)),
        Ok(outcome(true)),
        Ok(outcome(false)),
        Ok(snapshot()),
        Err(ProviderAdminErrorKind::Unavailable),
    ]
    .into();
    service
        .team_start(guided_command(&h, &mother, &child).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let id = service
        .team_detail(&mother)
        .await
        .unwrap()
        .batch
        .unwrap()
        .id;
    service
        .team_decide(
            &mother,
            h.row(&mother).await.revision,
            true,
            Some(&id),
            &ctx,
        )
        .await
        .unwrap();
    h.cycle().await;
    let revision = h.row(&mother).await.revision;
    assert!(
        service
            .team_resume_or_cancel(&mother, revision, true, &ctx)
            .await
            .is_err(),
        "ordinary resume must not authorize a later removal"
    );
    service
        .team_resume_or_cancel(&mother, revision, false, &ctx)
        .await
        .unwrap();
    assert!(
        h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| call.0 != TeamOperation::Remove)
    );
}

#[tokio::test]
async fn workspace_merge_distinguishes_existing_join_request_from_invitation() {
    let (h, mother, child) = setup().await;
    let ctx = context("pending-join");
    let service = h.services.relogin();
    let mut request = outcome(false);
    request.requested = true;
    h.provider
        .team_script
        .lock()
        .unwrap()
        .push_back(Ok(request));
    service
        .team_start(guided_command(&h, &mother, &child).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
    assert!(batch.items[0].message.contains("批准"));
    assert!(!batch.items[0].message.contains("接受邀请"));
    assert_eq!(h.provider.team_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn workspace_merge_preserves_a_saved_confirmation_after_worker_restart() {
    let (h, mother, child) = setup().await;
    let ctx = context("restart");
    let service = h.services.relogin();
    *h.provider.team_script.lock().unwrap() =
        [Ok(outcome(false)), Ok(outcome(false)), Ok(snapshot())].into();
    service
        .team_start(guided_command(&h, &mother, &child).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;

    for step in [TeamStep::Verify, TeamStep::AwaitRemoval] {
        // The item was committed, but the worker stopped before updating the batch.
        {
            let mut rows = h.store.rows.lock().unwrap();
            let batch = rows
                .get_mut(&mother)
                .unwrap()
                .maintenance
                .team
                .batch
                .as_mut()
                .unwrap();
            batch.status = TeamTaskStatus::Running;
            batch.items[0].step = step;
        }
        h.cycle().await;
        let batch = service.team_detail(&mother).await.unwrap().batch.unwrap();
        assert_eq!(batch.status, TeamTaskStatus::Waiting);
        assert_eq!(batch.items[0].step, step);
        assert_eq!(h.provider.team_calls.lock().unwrap().len(), 3);
    }

    let revision = h.row(&mother).await.revision;
    assert!(
        service
            .team_resume_or_cancel(&mother, revision, true, &ctx)
            .await
            .is_err()
    );
    service
        .team_resume_or_cancel(&mother, revision, false, &ctx)
        .await
        .unwrap();
    assert_eq!(
        service
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Cancelled
    );
}

#[tokio::test]
async fn guided_merge_rejects_wrong_source_target_and_never_removes_on_failed_verification() {
    let (h, mother, child) = setup().await;
    let service = h.services.relogin();
    let ctx = context("merge-guard");
    for field in ["source", "target", "confirm", "enroll"] {
        let mut cmd = guided_command(&h, &mother, &child).await;
        match field {
            "source" => cmd.targets[0].source_workspace_id = Some("wrong".into()),
            "target" => cmd.workspace_id = "wrong".into(),
            "confirm" => cmd.confirm = Some("maintain_team".into()),
            _ => {
                cmd.enrollment = Some(
                    ReloginEnrollment::new(
                        template_config().settings().unwrap(),
                        None,
                        ctx.clone(),
                    )
                    .unwrap(),
                )
            }
        }
        assert!(service.team_start(cmd, &ctx).await.is_err());
    }
    *h.provider.team_script.lock().unwrap() = [
        Ok(outcome(true)),
        Ok(outcome(true)),
        Err(ProviderAdminErrorKind::Unavailable),
        Ok(snapshot()),
    ]
    .into();
    service
        .team_start(guided_command(&h, &mother, &child).await, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
        .await
        .unwrap();
    h.cycle().await;
    assert_eq!(
        service
            .team_detail(&mother)
            .await
            .unwrap()
            .batch
            .unwrap()
            .status,
        TeamTaskStatus::Failed
    );
    service
        .team_resume_or_cancel(&mother, h.row(&mother).await.revision, false, &ctx)
        .await
        .unwrap();
    assert!(
        service
            .team_resume_or_cancel(&mother, h.row(&mother).await.revision, true, &ctx)
            .await
            .is_err()
    );
    assert!(
        !h.provider
            .team_calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.0 == TeamOperation::Remove)
    );
}
