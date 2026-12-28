//! 账号维护资料、团队管理台与版本隔离的数据库回归。
use super::{
    TestDatabase, admin_account_store,
    provider_accounts::{account, audit, credential_update, profile},
};
use gateway_admin::{
    model::{
        PageSize,
        accounts::{AccountListQuery, AccountSort, AccountSortField, SortDirection},
        relogin::{ReloginEntry, ReloginSettings, ReloginStatus, ReloginStopReason, ReloginTarget},
    },
    ports::{relogin::ReloginStore, store::AccountStore},
};
use gateway_store::postgres::{
    ImportProviderAccounts, PgProviderAccountRepository, PgReloginStore,
    ProviderAccountAdminRepository, ProviderAccountAdminScope, ProviderAccountRepository,
    RotateProviderAccount,
};

#[tokio::test]
async fn managed_mailboxes_hide_secrets_fence_updates_and_jobs_survive_reopen() {
    use gateway_admin::model::{MutationActor, MutationContext, team_desk::DeskRequest};
    use serde_json::{Value, json};
    let Some(database) = TestDatabase::create("managed_mailboxes").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let ctx = MutationContext {
        actor: MutationActor::System,
        request_id: "mailbox-test".into(),
    };
    let desk =
        |data: Value| store.team_desk(serde_json::from_value::<DeskRequest>(data).unwrap(), &ctx);
    let save = json!({"action":"save_mailbox","mailbox":"Reader@Example.Invalid","revision":0,"settings":{"pickup_url":"https://mail.example.invalid/messages/synthetic"}});
    desk(save.clone()).await.unwrap();
    assert!(desk(save).await.is_err());
    let listed = desk(json!({"action":"mailboxes"})).await.unwrap();
    assert_eq!(listed[0]["kind"], "pickup");
    assert_eq!(listed[0]["revision"], 1);
    assert!(!listed.to_string().contains("synthetic"));
    assert!(
        store
            .mailbox("reader@example.invalid")
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    let start =
        json!({"action":"start_mail_sync","mailboxes":["reader@example.invalid"],"older":false});
    let job = desk(start.clone()).await.unwrap();
    assert!(desk(start).await.is_err());
    let reopened = PgReloginStore::new(database.pool.clone());
    let active = reopened
        .team_desk(DeskRequest::MailSync, &ctx)
        .await
        .unwrap();
    assert_eq!(active["id"], job["id"]);
    desk(json!({"action":"stop_mail_sync","id":job["id"]}))
        .await
        .unwrap();
    sqlx::query("UPDATE team_mail_jobs SET updated_at=now()-interval '61 seconds'")
        .execute(&database.pool)
        .await
        .unwrap();
    reopened.sync_mail_cycle().await.unwrap();
    assert_eq!(
        desk(json!({"action":"mail_sync"})).await.unwrap()["state"],
        "stopped"
    );
    desk(json!({"action":"save_mailbox","mailbox":"reader@example.invalid","revision":1,"settings":null})).await.unwrap();
    assert!(
        store
            .mailbox("reader@example.invalid")
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert_eq!(
        desk(json!({"action":"mailboxes"})).await.unwrap(),
        json!([])
    );
    database.close().await;
}

#[tokio::test]
async fn mail_sync_late_worker_cannot_overwrite_a_stop_or_new_claim() {
    use gateway_admin::model::{MutationActor, MutationContext, team_desk::DeskRequest};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(database) = TestDatabase::create("mail_claim_fence").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let ctx = MutationContext {
        actor: MutationActor::System,
        request_id: "mail-claim-test".into(),
    };
    for stopped in [true, false] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (arrived, waiting) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut signals = Some((arrived, released));
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let received = socket.read(&mut request).await.unwrap();
                assert!(received > 0, "pickup client must send a request");
                if let Some((arrived, released)) = signals.take() {
                    arrived.send(()).unwrap();
                    released.await.unwrap();
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"messages\":[]}").await.unwrap();
            }
        });
        let mailbox = if stopped {
            "stop@example.invalid"
        } else {
            "claim@example.invalid"
        };
        let request: DeskRequest = serde_json::from_value(json!({"action":"save_mailbox","mailbox":mailbox,"revision":0,"settings":{"pickup_url":format!("http://{address}/pickup")}})).unwrap();
        store.team_desk(request, &ctx).await.unwrap();
        let job = store
            .team_desk(
                DeskRequest::StartMailSync {
                    mailboxes: vec![mailbox.into()],
                    older: false,
                },
                &ctx,
            )
            .await
            .unwrap();
        let running = store.sync_mail_cycle();
        let supersede = async {
            tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
                .await
                .unwrap()
                .unwrap();
            sqlx::query("UPDATE team_mail_jobs SET state=$2,claim_generation=claim_generation+1,results=$3 WHERE id=$1")
                .bind(job["id"].as_str().unwrap()).bind(if stopped { "stopped" } else { "running" })
                .bind(sqlx::types::Json(json!({"newer":"preserved"}))).execute(&database.pool).await.unwrap();
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(running, supersede);
        result.unwrap();
        server.await.unwrap();
        let current = store.team_desk(DeskRequest::MailSync, &ctx).await.unwrap();
        assert_eq!(
            current["state"],
            if stopped { "stopped" } else { "running" }
        );
        assert_eq!(current["results"], json!({"newer":"preserved"}));
        sqlx::query("UPDATE team_mail_jobs SET state='stopped'")
            .execute(&database.pool)
            .await
            .unwrap();
    }
    database.close().await;
}

#[tokio::test]
async fn seat_recovery_preparation_and_lanes_survive_reopen_with_atomic_fences() {
    use gateway_admin::model::seat_recovery::*;
    let Some(database) = TestDatabase::create("seat_recovery_persistence").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut mother = entry("recovery-mother", "mother@example.invalid");
    let mut child = entry("recovery-child", "child@example.invalid");
    let now = chrono::Utc::now();
    let task = RecoveryTask {
        id: "recovery-task".into(),
        workspace_id: "team-workspace".into(),
        entry_id: child.id.clone(),
        email: child.email.clone(),
        member_id: "member-child".into(),
        settings: RecoverySettings::default(),
        step: RecoveryStep::PrepareExit,
        status: RecoveryStatus::Paused,
        message: "等待继续".into(),
        next_at: now,
        created_at: now,
        joined_at: Some(now),
        due_at: Some(now),
        lane: true,
        entry_lane: false,
        entry_ready_at: Some(now),
        exit_prepared: false,
        join_sent: true,
        confirm_sent: true,
        switch_sent: true,
        remove_sent: false,
        retry_mutation: false,
        flow_id: uuid::Uuid::new_v4().to_string(),
        mutation_id: uuid::Uuid::new_v4().to_string(),
        initial_available: Some(1),
        checks: 3,
        mutation_started_at: Some(now),
        manual_remove: None,
        manual_remove_sent: false,
        events: vec![],
    };
    child.maintenance.recovery_owner = Some(task.id.clone());
    child.maintenance.recovery_preparation = Some(RecoveryPreparation {
        mother_id: mother.id.clone(),
        task_id: task.id.clone(),
        result: Some(Ok(())),
    });
    mother.maintenance.team.recovery.tasks.push(task.clone());
    mother.maintenance.team.recovery.tasks[0].record("已保存准备状态");
    mother.maintenance.team.recovery.settings.dwell_minutes = 7;
    store
        .save_batch(&[(mother.clone(), None), (child.clone(), None)])
        .await
        .unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let loaded = reopened.entry(&mother.id).await.unwrap().unwrap();
    let restored = &loaded.maintenance.team.recovery.tasks[0];
    assert_eq!(loaded.maintenance.team.recovery.settings.dwell_minutes, 7);
    let logs = reopened
        .team_desk(
            gateway_admin::model::team_desk::DeskRequest::RecoveryEvents {
                id: mother.id.clone(),
                task_id: task.id.clone(),
                offset: 0,
            },
            &gateway_admin::model::MutationContext {
                actor: gateway_admin::model::MutationActor::System,
                request_id: "recovery-events".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(logs[0]["message"], "已保存准备状态");
    assert_eq!(restored.step, RecoveryStep::PrepareExit);
    assert_eq!(restored.status, RecoveryStatus::Paused);
    assert!(restored.lane && restored.switch_sent);
    assert_eq!(restored.mutation_id, task.mutation_id);
    assert!(
        reopened
            .entry(&child.id)
            .await
            .unwrap()
            .unwrap()
            .maintenance
            .recovery_preparation
            .unwrap()
            .result
            .unwrap()
            .is_ok()
    );
    let mr = mother.revision;
    let cr = child.revision;
    mother.revision += 1;
    child.revision += 1;
    mother.maintenance.team.recovery.tasks[0].step = RecoveryStep::Remove;
    child.maintenance.recovery_preparation = None;
    assert!(
        reopened
            .save_batch(&[(mother.clone(), Some(mr)), (child.clone(), Some(cr + 1))])
            .await
            .is_err()
    );
    assert_eq!(store.entry(&mother.id).await.unwrap().unwrap().revision, mr);
    assert!(
        store
            .entry(&child.id)
            .await
            .unwrap()
            .unwrap()
            .maintenance
            .recovery_preparation
            .is_some()
    );
    reopened
        .save_batch(&[(mother, Some(mr)), (child.clone(), Some(cr))])
        .await
        .unwrap();
    assert!(
        store
            .entry(&child.id)
            .await
            .unwrap()
            .unwrap()
            .maintenance
            .recovery_preparation
            .is_none()
    );
    database.close().await;
}

#[tokio::test]
async fn enrollment_plan_survives_reopening_and_audit_is_atomic_with_revision_update() {
    verify_enrollment_plan_persistence(
        gateway_admin::model::relogin::EnrollmentPlanState::Scheduled,
    )
    .await;
}

#[tokio::test]
async fn quota_enrollment_settles_atomically_and_cannot_be_rearmed_by_deletion_or_late_worker() {
    use gateway_admin::model::relogin::EnrollmentPlanState;
    for state in [
        EnrollmentPlanState::WaitingQuota,
        EnrollmentPlanState::QuotaTriggered,
    ] {
        verify_enrollment_plan_persistence(state).await;
    }
}

async fn verify_enrollment_plan_persistence(
    state: gateway_admin::model::relogin::EnrollmentPlanState,
) {
    use gateway_admin::model::{
        MutationActor, MutationContext,
        relogin::{EnrollmentPlanState, ReloginEnrollment, ReloginEnrollmentPlan},
    };
    let Some(database) = TestDatabase::create("enrollment_plan").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("plan-entry", "plan@example.invalid");
    store.save(&row, None).await.unwrap();
    let config = serde_json::from_value::<gateway_admin::model::relogin_templates::ReloginTemplateConfig>(serde_json::json!({
        "name": "Scheduled defaults", "enabled": true, "concurrencyLimit": null,
        "weight": 1, "groupIds": [], "outboundProxyId": null, "credentialProxyId": "maintenance-proxy"
    })).unwrap();
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "plan-persistence-test".into(),
    };
    let mut settings = config.settings().unwrap();
    settings.custom_name = Some("Scheduled account".into());
    row.enrollment_plan = Some(ReloginEnrollmentPlan {
        quota_trigger: state.ne(&EnrollmentPlanState::Scheduled).then(|| {
            gateway_admin::model::relogin::EnrollmentQuotaTrigger {
                rule: gateway_admin::model::relogin::EnrollmentQuotaRule {
                    account_id: "monitor-fixture".into(),
                    monitor_binding: None,
                    used_percent: Some(80),
                    conditions: vec![
                        gateway_admin::model::relogin::EnrollmentCondition::QualityAbnormal,
                    ],
                },
                user_id: Some("monitor-user".into()),
                workspace_id: Some("monitor-workspace".into()),
                armed_at: (state == EnrollmentPlanState::QuotaTriggered).then(chrono::Utc::now),
                reason: (state == EnrollmentPlanState::QuotaTriggered)
                    .then_some(gateway_admin::model::relogin::EnrollmentCondition::QualityAbnormal),
                triggered_at: (state == EnrollmentPlanState::QuotaTriggered).then(chrono::Utc::now),
            }
        }),
        state,
        when: (state == EnrollmentPlanState::Scheduled)
            .then(|| chrono::Utc::now() + chrono::Duration::hours(2)),
        enrollment: ReloginEnrollment::new(settings, None, context.clone()).unwrap(),
        template: None,
    });
    let expected = row.revision;
    row.revision += 1;
    if state != EnrollmentPlanState::Scheduled {
        let mut monitor = account("monitor-fixture", "monitor-user");
        monitor.upstream_account_id = Some("other-workspace".into());
        PgProviderAccountRepository::new(database.pool.clone())
            .insert_provider_account(monitor)
            .await
            .unwrap();
        assert!(
            store
                .save_enrollment_plan(&mut row, expected, &context)
                .await
                .is_err()
        );
        assert!(
            store
                .entry(&row.id)
                .await
                .unwrap()
                .unwrap()
                .enrollment_plan
                .is_none()
        );
        sqlx::query("update provider_accounts set upstream_account_id='monitor-workspace' where id='monitor-fixture'")
            .execute(&database.pool).await.unwrap();
    }
    store
        .save_enrollment_plan(&mut row, expected, &context)
        .await
        .unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let restored = reopened.entries().await.unwrap().pop().unwrap();
    let plan = restored.enrollment_plan.unwrap();
    assert_eq!(plan.state, state);
    if let Some(trigger) = &plan.quota_trigger {
        assert!(trigger.armed_at.is_some());
        assert_eq!(
            trigger.armed_at,
            row.enrollment_plan
                .as_ref()
                .unwrap()
                .quota_trigger
                .as_ref()
                .unwrap()
                .armed_at
        );
    }
    assert_eq!(
        plan.quota_trigger
            .as_ref()
            .and_then(|trigger| trigger.rule.used_percent),
        (state != EnrollmentPlanState::Scheduled).then_some(80)
    );
    assert_eq!(
        plan.enrollment.config.credential_proxy_id,
        Some(Some("maintenance-proxy".into()))
    );
    assert_eq!(
        plan.enrollment.custom_name.as_deref(),
        Some("Scheduled account")
    );
    let audit_count: i64 = sqlx::query_scalar(
        "select count(*) from admin_audit_events where action='arrange_relogin_enrollment'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 1);
    row.enrollment_plan.as_mut().unwrap().state = EnrollmentPlanState::Draft;
    assert!(
        store
            .save_enrollment_plan(&mut row, expected, &context)
            .await
            .is_err()
    );
    assert_eq!(
        reopened.entries().await.unwrap()[0]
            .enrollment_plan
            .as_ref()
            .unwrap()
            .state,
        state
    );
    let audit_count: i64 = sqlx::query_scalar(
        "select count(*) from admin_audit_events where action='arrange_relogin_enrollment'",
    )
    .fetch_one(&database.pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 1);
    // A pool transaction which rolls back or imports the wrong workspace must
    // not consume the plan. A committed import must survive immediate removal.
    let mut active = reopened.entries().await.unwrap().remove(0);
    active.preferred_workspace_id = Some("intended-workspace".into());
    let expected = active.revision;
    active.revision += 1;
    reopened.save(&active, Some(expected)).await.unwrap();
    let repo = PgProviderAccountRepository::new(database.pool.clone());
    let mut other = account("plan-other", "other-user");
    other.email = Some(active.email.clone());
    other.upstream_account_id = Some("other-workspace".into());
    repo.insert_provider_account(other).await.unwrap();
    assert_eq!(
        reopened.entries().await.unwrap()[0]
            .enrollment_plan
            .as_ref()
            .unwrap()
            .state,
        state
    );
    let pool_command = |invalid: bool| {
        let mut intended = account("plan-matched", "matched-user");
        intended.email = Some(active.email.to_ascii_uppercase());
        intended.upstream_account_id = active.preferred_workspace_id.clone();
        let mut settings = active
            .enrollment_plan
            .as_ref()
            .unwrap()
            .enrollment
            .settings()
            .unwrap();
        settings.credential_proxy_id = None;
        if invalid {
            settings.group_ids.push(
                gateway_core::routing::AccountGroupId::new("grp_00000000000000000000000000000137")
                    .unwrap(),
            );
        }
        ImportProviderAccounts {
            settings: Some(settings),
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![intended],
            audit: audit("plan-pool", "import", "provider_accounts"),
        }
    };
    assert!(
        repo.import_provider_accounts(pool_command(true))
            .await
            .is_err()
    );
    assert_eq!(
        reopened.entries().await.unwrap()[0]
            .enrollment_plan
            .as_ref()
            .unwrap()
            .state,
        state
    );
    repo.import_provider_accounts(pool_command(false))
        .await
        .unwrap();
    repo.delete_provider_account("plan-matched").await.unwrap();
    let completed = reopened.entries().await.unwrap().remove(0);
    let settled = completed.enrollment_plan.as_ref().unwrap();
    assert_eq!(settled.state, EnrollmentPlanState::CompletedEarly);
    assert!(settled.when.is_none());
    // A stale due-worker write cannot resurrect the schedule.
    assert!(reopened.save(&active, Some(active.revision)).await.is_err());
    database.close().await;
}

#[tokio::test]
async fn relogin_enrollment_only_observes_committed_abnormal_probes_from_current_rule() {
    let Some(database) = TestDatabase::create("enrollment_probe").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    PgProviderAccountRepository::new(database.pool.clone())
        .insert_provider_account(account("probe-monitor", "probe-user"))
        .await
        .unwrap();
    let binding =
        gateway_admin::model::accounts::monitor_binding("probe-monitor", Some("probe-user"), None);
    let monitors =
        std::collections::BTreeMap::from([("probe-monitor".to_owned(), binding.clone())]);
    sqlx::query(
        r#"insert into quality_rules (id,account_id,revision,config,enabled,next_run_at)
        values ('rule','probe-monitor',2,'{"detectionMode":"state_probe"}',true,now())"#,
    )
    .execute(&database.pool)
    .await
    .unwrap();
    for (id, mode, status, revision) in [
        ("old", "state_probe", "incorrect", 1),
        ("unbound", "state_probe", "incorrect", 2),
        ("answer", "answer", "incorrect", 2),
        ("request", "state_probe", "request_error", 2),
        ("overload", "state_probe", "overloaded", 2),
        ("unknown", "state_probe", "unknown", 2),
        ("good", "state_probe", "correct", 2),
    ] {
        sqlx::query("insert into quality_runs(id,rule_id,rule_revision,account_id,model,config,status,finished_at)
            values ($1,'rule',$2,'probe-monitor','model',jsonb_strip_nulls(jsonb_build_object('detectionMode',$3::text,'_monitorBinding',$5::text)),$4,now())")
            .bind(id).bind(revision).bind(mode).bind(status).bind((id != "unbound").then_some(&binding))
            .execute(&database.pool).await.unwrap();
    }
    assert!(
        store.enrollment_probes(&monitors).await.unwrap()["probe-monitor"]
            .last_abnormal_start
            .is_none()
    );
    sqlx::query("update quality_runs set status='incorrect',started_at=now()-interval '1 minute' where id='overload'")
        .execute(&database.pool).await.unwrap();
    let probe = store.enrollment_probes(&monitors).await.unwrap()["probe-monitor"];
    assert!(probe.enabled && probe.last_abnormal_start.is_some());
    sqlx::query("update quality_rules set revision=revision+1,enabled=false")
        .execute(&database.pool)
        .await
        .unwrap();
    let probe = store.enrollment_probes(&monitors).await.unwrap()["probe-monitor"];
    assert!(!probe.enabled && probe.last_abnormal_start.is_none());
    database.close().await;
}

#[tokio::test]
async fn relogin_seconds_upgrade_converts_defaults_and_preserves_custom_durations() {
    let old = sqlx::migrate::Migrator {
        migrations: super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version < 70)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    for (minutes, seconds) in [(5, 30), (1, 60), (37, 2220), (1440, 86400)] {
        let Some(database) = TestDatabase::create_with_migrator("relogin_seconds", &old).await
        else {
            return;
        };
        sqlx::query("update account_relogin_settings set retry_interval_minutes=$1, max_retries=7, concurrency=3, paused=true where singleton")
            .bind(minutes).execute(&database.pool).await.unwrap();
        super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
        super::TEST_MIGRATOR.run(&database.pool).await.unwrap();
        let store = PgReloginStore::new(database.pool.clone());
        let settings = store.settings().await.unwrap();
        assert_eq!(settings.retry_interval_seconds, seconds);
        assert_eq!(settings.max_retries, 7);
        assert_eq!(settings.concurrency, 3);
        assert!(settings.paused);
        let fresh: i32 = sqlx::query_scalar("select column_default::text::integer from information_schema.columns where table_schema=current_schema() and table_name='account_relogin_settings' and column_name='retry_interval_seconds'")
            .fetch_one(&database.pool).await.unwrap();
        assert_eq!(fresh, 30);
        database.close().await;
    }
}

fn entry(id: &str, email: &str) -> ReloginEntry {
    ReloginEntry {
        enrollment_plan: None,
        maintenance: Default::default(),
        last_attempt: None,
        imported_at: Some(chrono::Utc::now()),
        id: id.into(),
        email: email.into(),
        password: "test-only-password".into(),
        mfa_secret: "JBSWY3DPEHPK3PXP".into(),
        revision: 1,
        automatic: true,
        preferred_workspace_id: None,
        status: ReloginStatus::Pending,
        message: String::new(),
        credential: None,
        target: None,
        automatic_job: false,
        workspace_mode: Default::default(),
        workspace_targets: Vec::new(),
        workspace_choices: Vec::new(),
        selected_workspace_id: None,
        manual_push_context: None,
        enrollment: None,
        automatic_attempts: 0,
        stop_reason: None,
        automatic_started_at: Vec::new(),
        attempted_target: None,
        next_attempt_at: None,
        synced_at: None,
        updated_at: chrono::Utc::now(),
    }
}

#[tokio::test]
async fn mother_route_and_profile_commit_together_and_reject_stale_material() {
    use gateway_admin::model::{MutationActor, MutationContext};
    use gateway_core::account::{OutboundProxy, ProviderAccountId, ProviderAccountStore as _};
    let Some(db) = TestDatabase::create("mother_route").await else {
        return;
    };
    let repo = PgProviderAccountRepository::new(db.pool.clone());
    let profiles = PgReloginStore::new(db.pool.clone());
    let admin = admin_account_store(&db.pool);
    let mut row = entry("mother-entry", "mother@example.invalid");
    row.maintenance.team.mother = true;
    row.maintenance.team.proxy_id = Some("old-proxy".into());
    profiles.save(&row, None).await.unwrap();
    for id in ["acct_mother_a", "acct_mother_b"] {
        let mut seed = account(id, "shared-mother");
        seed.email = Some(row.email.clone());
        seed.upstream_account_id = Some(id.into());
        repo.insert_provider_account(seed).await.unwrap();
    }
    let context = MutationContext {
        actor: MutationActor::System,
        request_id: "profile-route".into(),
    };
    let provider = gateway_core::routing::ProviderKind::new("openai").unwrap();
    let id = ProviderAccountId::new("acct_mother_a").unwrap();
    let before = repo.get_account(&id).await.unwrap().unwrap();
    assert!(repo.credential_refresh_proxy(&before).await.is_err());
    let original = admin
        .credential_details(&provider, &id)
        .await
        .unwrap()
        .unwrap()
        .credential;
    sqlx::query(
        "insert into outbound_proxies (id,name,proxy_url) values ('old-proxy','Original',$1)",
    )
    .bind(
        OutboundProxy::parse("http://maintenance.example:8080")
            .unwrap()
            .expose_url(),
    )
    .execute(&db.pool)
    .await
    .unwrap();
    row.revision += 1;
    row.maintenance.import_egress = Some(
        gateway_admin::model::relogin_maintenance::ReloginImportEgress {
            credential_proxy_id: row.maintenance.team.proxy_id.take(),
            ..Default::default()
        },
    );
    assert!(
        profiles
            .save_profile_route(&row, 1, Some(&original), &context)
            .await
            .unwrap()
            .is_some()
    );
    let current = admin
        .credential_details(&provider, &id)
        .await
        .unwrap()
        .unwrap()
        .credential;
    assert!(
        repo.credential_refresh_proxy(&before)
            .await
            .unwrap()
            .is_some()
    );
    row.maintenance
        .import_egress
        .as_mut()
        .unwrap()
        .credential_proxy_id = None;
    assert!(
        profiles
            .save_profile_route(&row, 1, Some(&current), &context)
            .await
            .is_err()
    );
    assert_eq!(profiles.entries().await.unwrap()[0].revision, 2);
    for id in ["acct_mother_a", "acct_mother_b"] {
        let saved = repo
            .load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary;
        assert_eq!(saved.credential_proxy_id.as_deref(), Some("old-proxy"));
        assert!(saved.outbound_proxy_id.is_none());
    }
    db.close().await;
}

#[tokio::test]
async fn shared_template_import_settings_apply_to_new_and_existing_accounts() {
    use gateway_admin::model::relogin_templates::{ReloginTemplate, ReloginTemplateConfig};
    let Some(database) = TestDatabase::create("template_import_settings").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let catalog = PgReloginStore::new(database.pool.clone());
    repository
        .insert_provider_account(account("template-existing", "existing-user"))
        .await
        .unwrap();
    let config: ReloginTemplateConfig = serde_json::from_value(serde_json::json!({
        "name": "Import defaults", "enabled": false, "weight": 23,
        "concurrencyLimit": 4, "groupIds": [], "outboundProxyId": null,
        "turnStateInjectionEnabled": true,
        "modelAccess": {"mode": "denylist", "models": ["model-template"]},
        "responsesUpstream": "excel", "excelModelsFollowGlobal": true,
        "excelCacheCreationAsInput": false, "excelIgnoreEncryptedContent": true
    }))
    .unwrap();
    let template = ReloginTemplate {
        id: "template-import".into(),
        revision: 1,
        config,
    };
    catalog.save_template(&template, None).await.unwrap();
    let frozen = catalog.templates().await.unwrap().remove(0);
    let stored = serde_json::to_value(&frozen.config).unwrap();
    for key in [
        "responsesUpstream",
        "excelModelsFollowGlobal",
        "excelCacheCreationAsInput",
        "excelIgnoreEncryptedContent",
    ] {
        assert!(stored.get(key).is_none(), "retired template field {key}");
    }
    let result = repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: Some(frozen.config.settings().unwrap()),
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![
                account("template-new", "new-user"),
                account("template-candidate", "existing-user"),
            ],
            audit: audit("template-import", "import", "provider_accounts"),
        })
        .await
        .unwrap();
    assert_eq!(result.account_ids, ["template-new", "template-existing"]);
    for id in ["template-new", "template-existing"] {
        let row: (bool, Option<i64>, i16, bool, String, bool, bool) = sqlx::query_as(
            "select enabled, concurrency_limit, weight, turn_state_injection_enabled,
                    responses_upstream, excel_cache_creation_as_input, excel_ignore_encrypted_content
             from provider_accounts where id=$1"
        ).bind(id).fetch_one(&database.pool).await.unwrap();
        assert_eq!(row, (false, Some(4), 23, true, "codex".into(), true, false));
        let current = repository.load_provider_account(id).await.unwrap().unwrap();
        assert_eq!(
            Some(current.summary.model_access),
            frozen.config.model_access
        );
    }
    // Later template edits are not a binding to imported accounts.
    let mut updated = frozen.clone();
    updated.revision = 2;
    updated.config.weight = Some(31);
    updated.config.concurrency_limit = None;
    updated.config.turn_state_injection_enabled = None;
    updated.config.model_access = None;
    updated.config.responses_upstream = None;
    updated.config.excel_models_follow_global = None;
    updated.config.excel_cache_creation_as_input = None;
    updated.config.excel_ignore_encrypted_content = None;
    catalog.save_template(&updated, Some(1)).await.unwrap();
    for (index, settings) in [None, Some(updated.config.settings().unwrap())]
        .into_iter()
        .enumerate()
    {
        repository
            .import_provider_accounts(ImportProviderAccounts {
                settings,
                outbound_proxy: None,
                scope: ProviderAccountAdminScope {
                    provider_kind: "openai".into(),
                },
                accounts: vec![account("template-reimport", "existing-user")],
                audit: audit(
                    &format!("template-reimport-{index}"),
                    "import",
                    "provider_accounts",
                ),
            })
            .await
            .unwrap();
        let row: (Option<i64>, i16, bool, String, bool) = sqlx::query_as(
            "select concurrency_limit, weight, turn_state_injection_enabled, responses_upstream,
                    excel_ignore_encrypted_content from provider_accounts where id='template-existing'"
        ).fetch_one(&database.pool).await.unwrap();
        assert_eq!(
            row,
            (
                Some(4),
                if index == 0 { 23 } else { 31 },
                true,
                "codex".into(),
                false
            )
        );
        assert_eq!(
            Some(
                repository
                    .load_provider_account("template-existing")
                    .await
                    .unwrap()
                    .unwrap()
                    .summary
                    .model_access
            ),
            frozen.config.model_access
        );
    }
    updated.config.weight = None;
    repository
        .import_provider_accounts(ImportProviderAccounts {
            settings: Some(updated.config.settings().unwrap()),
            outbound_proxy: None,
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![
                account("template-fresh", "fresh-user"),
                account("template-repeat", "existing-user"),
                account("template-repeat-new", "new-user"),
            ],
            audit: audit("template-blanks", "import", "provider_accounts"),
        })
        .await
        .unwrap();
    for (id, expected) in [
        ("template-fresh", (None, 1)),
        ("template-existing", (Some(4), 31)),
        ("template-new", (Some(4), 23)),
    ] {
        let actual: (Option<i64>, i16) =
            sqlx::query_as("select concurrency_limit, weight from provider_accounts where id=$1")
                .bind(id)
                .fetch_one(&database.pool)
                .await
                .unwrap();
        assert_eq!(actual, expected, "{id}");
    }
    database.close().await;
}

#[tokio::test]
async fn import_template_proxy_choice_overrides_document_proxy_without_changing_ordinary_imports() {
    use gateway_admin::model::{
        accounts::ImportTemplateProxyMode, proxies::ImportProxyBinding,
        relogin_templates::ReloginTemplateConfig,
    };
    use gateway_core::account::OutboundProxy;
    let Some(database) = TestDatabase::create("template_import_proxy").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    sqlx::query("insert into outbound_proxies (id,name,proxy_url,last_test_success) values ('template-proxy','Template proxy','http://127.0.0.1:18082/',true)")
        .execute(&database.pool).await.unwrap();
    for (index, (mode, saved, expected_existing, expected_new)) in [
        (
            None,
            false,
            Some("http://127.0.0.1:18081/"),
            Some("http://127.0.0.1:18081/"),
        ),
        (
            Some(ImportTemplateProxyMode::Preserve),
            false,
            Some("http://127.0.0.1:18080/"),
            Some("http://127.0.0.1:18081/"),
        ),
        (Some(ImportTemplateProxyMode::Replace), false, None, None),
        (
            Some(ImportTemplateProxyMode::Replace),
            true,
            Some("http://127.0.0.1:18082/"),
            Some("http://127.0.0.1:18082/"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let existing_id = format!("template-proxy-existing-{index}");
        let existing_user = format!("template-proxy-user-{index}");
        let new_id = format!("template-proxy-new-{index}");
        let mut seed = account(&existing_id, &existing_user);
        seed.outbound_proxy = Some(OutboundProxy::parse("http://127.0.0.1:18080").unwrap());
        repository.insert_provider_account(seed).await.unwrap();
        let config: ReloginTemplateConfig = serde_json::from_value(serde_json::json!({
            "name": "Proxy template", "enabled": true, "weight": 1,
            "concurrencyLimit": null, "groupIds": [], "outboundProxyId": if saved { Some("template-proxy") } else { None },
            "preserveOutboundProxy": mode == Some(ImportTemplateProxyMode::Preserve)
        })).unwrap();
        let mut settings = config.settings().unwrap();
        settings.template_proxy_mode = mode;
        if mode.is_none() {
            settings.clear_outbound_proxy = false;
        }
        let mut candidates = vec![
            account(&format!("template-proxy-candidate-{index}"), &existing_user),
            account(&new_id, &new_id),
        ];
        for candidate in &mut candidates {
            candidate.outbound_proxy =
                Some(OutboundProxy::parse("http://127.0.0.1:18081").unwrap());
        }
        repository
            .import_provider_accounts(ImportProviderAccounts {
                settings: Some(settings),
                outbound_proxy: saved.then(|| ImportProxyBinding {
                    id: "template-proxy".into(),
                    proxy: OutboundProxy::parse("http://127.0.0.1:18082").unwrap(),
                }),
                scope: ProviderAccountAdminScope {
                    provider_kind: "openai".into(),
                },
                accounts: candidates,
                audit: audit(
                    &format!("template-proxy-import-{index}"),
                    "import",
                    "provider_accounts",
                ),
            })
            .await
            .unwrap();
        for (id, expected) in [(&existing_id, expected_existing), (&new_id, expected_new)] {
            let actual: Option<String> =
                sqlx::query_scalar("select outbound_proxy_url from provider_accounts where id=$1")
                    .bind(id)
                    .fetch_one(&database.pool)
                    .await
                    .unwrap();
            let expected = expected.map(|url| OutboundProxy::parse(url).unwrap());
            assert_eq!(
                actual.as_deref(),
                expected.as_ref().map(OutboundProxy::expose_url)
            );
        }
    }
    database.close().await;
}

#[tokio::test]
async fn relogin_workspace_wait_and_selected_queue_survive_store_restart() {
    use gateway_admin::model::relogin::{ReloginWorkspaceChoice, ReloginWorkspaceMode};
    let Some(database) = TestDatabase::create("relogin_workspace_wait").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut waiting = entry("workspace-choice", "choice@example.invalid");
    waiting.status = ReloginStatus::AwaitingWorkspace;
    waiting.workspace_mode = ReloginWorkspaceMode::Highest;
    waiting.workspace_choices = ["workspace-one", "workspace-two"]
        .map(|id| ReloginWorkspaceChoice {
            id: id.into(),
            name: format!("Team {id}"),
            plan_type: "business".into(),
        })
        .into();
    store.save(&waiting, None).await.unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let mut loaded = reopened.entries().await.unwrap().remove(0);
    assert_eq!(loaded.status, ReloginStatus::AwaitingWorkspace);
    assert_eq!(loaded.workspace_choices, waiting.workspace_choices);
    assert!(loaded.selected_workspace_id.is_none());
    loaded.selected_workspace_id = Some("workspace-two".into());
    loaded.workspace_choices.clear();
    loaded.status = ReloginStatus::Queued;
    loaded.revision += 1;
    reopened
        .save(&loaded, Some(waiting.revision))
        .await
        .unwrap();
    assert!(store.save(&waiting, Some(waiting.revision)).await.is_err());
    let queued = store.entries().await.unwrap().remove(0);
    assert_eq!(queued.status, ReloginStatus::Queued);
    assert_eq!(queued.workspace_mode, ReloginWorkspaceMode::Highest);
    assert_eq!(
        queued.selected_workspace_id.as_deref(),
        Some("workspace-two")
    );
    assert!(queued.workspace_choices.is_empty());
    assert!(!queued.automatic_job);
    assert!(queued.manual_push_context.is_none());
    database.close().await;
}

#[tokio::test]
async fn relogin_target_projection_survives_cookie_cas_but_fences_real_replacement() {
    use gateway_core::account::{
        CredentialCasOutcome, CredentialCasUpdate, PlaintextCredential, ProviderAccountId,
        ProviderAccountStore, ProviderAccountUpdate,
    };
    let Some(database) = TestDatabase::create("relogin_cookie_binding").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let store = admin_account_store(&database.pool);
    let id = ProviderAccountId::new("acct_cookie_binding").unwrap();
    let provider = gateway_core::routing::ProviderKind::new("openai").unwrap();
    let mut seed = account(id.as_str(), "cookie-user");
    seed.upstream_account_id = Some("cookie-workspace".into());
    repository.insert_provider_account(seed).await.unwrap();
    let original = store
        .credential_details(&provider, &id)
        .await
        .unwrap()
        .unwrap()
        .credential;
    let target = ReloginTarget::from_account(&original).unwrap();
    let stored_target: ReloginTarget =
        serde_json::from_value(serde_json::to_value(&target).unwrap()).unwrap();
    for sequence in 0..3 {
        let loaded = repository.load_current_credential(&id).await.unwrap();
        let mut material = loaded.credential.expose_to_provider().clone();
        material.insert(
            "cookies".into(),
            serde_json::json!([
                {"name": "__cf_bm", "value": format!("synthetic-{sequence}")}
            ]),
        );
        let update = CredentialCasUpdate::new(
            id.clone(),
            loaded.account.revision(),
            ProviderAccountUpdate {
                account_id: id.clone(),
                name: loaded.account.name().into(),
                email: loaded.account.email().map(str::to_owned),
                plan_type: loaded.account.plan_type().map(str::to_owned),
            },
            PlaintextCredential::new(material),
            false,
            loaded.account.access_token_expires_at(),
            None,
        )
        .unwrap()
        .preserving_profile()
        .preserving_turn_state_binding();
        assert!(matches!(
            repository
                .compare_and_swap_credential(update)
                .await
                .unwrap(),
            CredentialCasOutcome::Updated(_)
        ));
        let current = store
            .credential_details(&provider, &id)
            .await
            .unwrap()
            .unwrap()
            .credential;
        assert!(current.credential_revision > original.credential_revision);
        assert_eq!(
            current.turn_state_binding_revision,
            original.turn_state_binding_revision
        );
        assert!(stored_target.matches_account(&current));
    }
    assert!(
        repository
            .rotate_provider_account(rotation(
                id.as_str(),
                1,
                Some("stale-cookie-cas"),
                "stale-cookie-audit"
            ))
            .await
            .is_err(),
        "the final CAS must still reject a stale prepared revision"
    );
    repository
        .compare_and_swap_credentials(credential_update(id.as_str(), 4, "replacement"))
        .await
        .unwrap();
    let replaced = store
        .credential_details(&provider, &id)
        .await
        .unwrap()
        .unwrap()
        .credential;
    assert_eq!(
        replaced.turn_state_binding_revision,
        replaced.credential_revision
    );
    assert!(!stored_target.matches_account(&replaced));
    assert!(
        ReloginTarget::from_account(&replaced)
            .unwrap()
            .matches_account(&replaced)
    );
    database.close().await;
}

#[tokio::test]
async fn relogin_storage_can_read_and_update_legacy_mailbox_rows_without_using_tokens() {
    let Some(database) = TestDatabase::create("relogin_legacy").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let legacy = entry("relogin_legacy", "legacy@example.invalid");
    let normal = entry("relogin_totp", "totp@example.invalid");
    store.save(&legacy, None).await.unwrap();
    store.save(&normal, None).await.unwrap();
    let mut material = serde_json::to_value(&legacy).unwrap();
    material
        .as_object_mut()
        .unwrap()
        .remove("manual_push_context");
    material
        .as_object_mut()
        .unwrap()
        .remove("automatic_started_at");
    material["mfa_secret"] = "".into();
    material["mailbox"] = serde_json::json!({
        "client_id": "123e4567-e89b-12d3-a456-426614174000",
        "refresh_token": "synthetic-mailbox-token",
    });
    sqlx::query("update account_relogin_entries set material=$1 where id=$2")
        .bind(material)
        .bind(&legacy.id)
        .execute(&database.pool)
        .await
        .unwrap();

    let rows = store.entries().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .find(|row| row.id == normal.id)
            .unwrap()
            .validate_totp()
            .is_ok()
    );
    let mut loaded = rows.into_iter().find(|row| row.id == legacy.id).unwrap();
    assert!(loaded.manual_push_context.is_none());
    assert!(loaded.automatic_started_at.is_empty());
    assert!(loaded.validate_totp().is_err());
    loaded.automatic = false;
    loaded.automatic_started_at = vec![chrono::Utc::now()];
    loaded.manual_push_context = Some(gateway_admin::model::MutationContext {
        actor: gateway_admin::model::MutationActor::AdminSession {
            admin_user_id: "admin-test".into(),
        },
        request_id: "account-menu-test".into(),
    });
    loaded.revision += 1;
    store.save(&loaded, Some(legacy.revision)).await.unwrap();
    let saved: serde_json::Value =
        sqlx::query_scalar("select material from account_relogin_entries where id=$1")
            .bind(&legacy.id)
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert!(saved.get("mailbox").is_none());
    assert!(!saved.to_string().contains("synthetic-mailbox-token"));
    let roundtrip: ReloginEntry = serde_json::from_value(saved).unwrap();
    assert_eq!(roundtrip.manual_push_context, loaded.manual_push_context);
    assert_eq!(roundtrip.automatic_started_at, loaded.automatic_started_at);
    store.delete(&legacy.id, loaded.revision).await.unwrap();
    assert_eq!(store.entries().await.unwrap().len(), 1);
    database.close().await;
}

#[tokio::test]
async fn relogin_templates_persist_fence_versions_and_revalidate_references() {
    use gateway_admin::model::relogin_templates::{ReloginTemplate, ReloginTemplateConfig};
    let Some(database) = TestDatabase::create("relogin_templates").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let group = "grp_00000000000000000000000000000091";
    sqlx::query("insert into account_groups (id,name,color,created_at,updated_at) values ($1,'Template group','#34A853FF',now(),now())")
        .bind(group).execute(&database.pool).await.unwrap();
    sqlx::query("insert into outbound_proxies (id,name,proxy_url,last_test_success) values ('proxy-template','Template proxy','http://127.0.0.1:8080',true)")
        .execute(&database.pool).await.unwrap();
    let mut template = ReloginTemplate {
        id: "template-one".into(),
        revision: 1,
        config: ReloginTemplateConfig {
            platform_icon: None,
            credential_proxy_id: None,
            excel_recovery: None,
            model_access: Some(
                serde_json::from_value(serde_json::json!({
                    "mode": "denylist", "models": ["model-template"]
                }))
                .unwrap(),
            ),
            preserve_outbound_proxy: false,
            egress_mode: None,
            responses_upstream: None,
            excel_models: None,
            excel_models_follow_global: None,
            excel_cache_creation_as_input: Default::default(),
            excel_ignore_encrypted_content: Default::default(),
            request_proxy_source: Default::default(),
            excel_auto_disable_on_403: Default::default(),
            excel_403_action: Default::default(),
            name: "Team settings".into(),
            enabled: false,
            turn_state_injection_enabled: Some(true),
            rpm_limit: None,
            concurrency_limit: Some(7),
            weight: Some(17),
            group_ids: vec![group.into()],
            outbound_proxy_id: Some("proxy-template".into()),
        },
    };
    store.save_template(&template, None).await.unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    assert_eq!(reopened.templates().await.unwrap(), vec![template.clone()]);
    sqlx::query("update account_relogin_templates set config=config-'turnStateInjectionEnabled' where id=$1")
        .bind(&template.id).execute(&database.pool).await.unwrap();
    let legacy = reopened.templates().await.unwrap().remove(0);
    assert_eq!(legacy.config.turn_state_injection_enabled, None);
    assert_eq!(
        legacy
            .config
            .settings()
            .unwrap()
            .turn_state_injection_enabled,
        None
    );
    let mut duplicate = template.clone();
    duplicate.id = "template-duplicate".into();
    duplicate.config.name = "TEAM SETTINGS".into();
    assert!(store.save_template(&duplicate, None).await.is_err());
    template.revision = 2;
    template.config.weight = Some(23);
    store.save_template(&template, Some(1)).await.unwrap();
    assert!(store.save_template(&template, Some(1)).await.is_err());
    assert!(store.delete_template(&template.id, 1).await.is_err());
    store
        .validate_template_references(&template.config)
        .await
        .unwrap();
    sqlx::query("update outbound_proxies set enabled=false where id='proxy-template'")
        .execute(&database.pool)
        .await
        .unwrap();
    assert!(
        store
            .validate_template_references(&template.config)
            .await
            .is_err()
    );
    sqlx::query("update outbound_proxies set enabled=true,last_test_success=false where id='proxy-template'")
        .execute(&database.pool)
        .await
        .unwrap();
    assert!(
        store
            .validate_template_references(&template.config)
            .await
            .is_err()
    );
    sqlx::query("update outbound_proxies set last_test_success=true where id='proxy-template'")
        .execute(&database.pool)
        .await
        .unwrap();
    sqlx::query("delete from account_groups where id=$1")
        .bind(group)
        .execute(&database.pool)
        .await
        .unwrap();
    assert!(
        store
            .validate_template_references(&template.config)
            .await
            .is_err()
    );
    // Stale references remain visible and deletable; they never silently become defaults.
    assert_eq!(reopened.templates().await.unwrap(), vec![template.clone()]);
    store.delete_template(&template.id, 2).await.unwrap();
    assert!(reopened.templates().await.unwrap().is_empty());
    database.close().await;
}

#[tokio::test]
async fn relogin_storage_fences_rows_and_rolls_back_entire_import() {
    let Some(database) = TestDatabase::create("relogin_cas").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let initial = entry("relogin_a", "a@example.invalid");
    store.save(&initial, None).await.unwrap();
    let duplicate = entry("relogin_duplicate", "A@example.invalid");
    assert!(store.save(&duplicate, None).await.is_err());
    let mut changed = initial.clone();
    changed.revision = 2;
    changed.automatic = false;
    changed.status = ReloginStatus::Failed;
    changed.stop_reason = Some(ReloginStopReason::WorkspaceUnavailable);
    store.save(&changed, Some(1)).await.unwrap();
    assert!(store.save(&initial, Some(1)).await.is_err());
    assert!(store.delete(&initial.id, 1).await.is_err());
    let new = entry("relogin_new", "new@example.invalid");
    assert!(
        store
            .save_batch(&[(new, None), (initial.clone(), Some(1))])
            .await
            .is_err()
    );
    let rows = store.entries().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].revision, 2);
    assert_eq!(rows[0].password, "test-only-password");
    assert!(!rows[0].automatic);
    assert_eq!(store.settings().await.unwrap().concurrency, 1);
    assert_eq!(store.settings().await.unwrap().max_retries, 2);
    assert_eq!(store.settings().await.unwrap().retry_interval_seconds, 30);
    store
        .save_settings(&ReloginSettings {
            concurrency: 3,
            paused: true,
            max_retries: 0,
            retry_interval_seconds: 37,
        })
        .await
        .unwrap();
    assert!(store.settings().await.unwrap().paused);
    let restarted = PgReloginStore::new(database.pool.clone());
    assert_eq!(
        restarted.entries().await.unwrap()[0].automatic_stop_reason(),
        Some(ReloginStopReason::WorkspaceUnavailable)
    );
    assert_eq!(restarted.settings().await.unwrap().max_retries, 0);
    assert_eq!(
        restarted.settings().await.unwrap().retry_interval_seconds,
        37
    );
    for (retries, interval) in [(11, 5), (2, 0), (2, 86401)] {
        assert!(
            restarted
                .save_settings(&ReloginSettings {
                    max_retries: retries,
                    retry_interval_seconds: interval,
                    ..ReloginSettings::default()
                })
                .await
                .is_err()
        );
    }
    assert_eq!(restarted.settings().await.unwrap().max_retries, 0);
    assert_eq!(
        restarted.settings().await.unwrap().retry_interval_seconds,
        37
    );
    assert!(
        store
            .save_settings(&ReloginSettings {
                concurrency: 0,
                paused: false,
                ..ReloginSettings::default()
            })
            .await
            .is_err()
    );
    store.delete(&initial.id, 2).await.unwrap();
    assert!(store.entries().await.unwrap().is_empty());
    database.close().await;
}

#[tokio::test]
async fn relogin_deleting_material_does_not_delete_pool_or_fingerprint() {
    let Some(database) = TestDatabase::create("relogin_delete").await else {
        return;
    };
    let accounts = PgProviderAccountRepository::new(database.pool.clone());
    let mut seed = account("acct_original", "user-original");
    seed.upstream_account_id = Some("workspace-team".into());
    accounts.insert_provider_account(seed).await.unwrap();
    let before: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_original'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let devices: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(d) from provider_device_identities d")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    let store = PgReloginStore::new(database.pool.clone());
    let material = entry("relogin_a", "a@example.invalid");
    store.save(&material, None).await.unwrap();
    store.delete(&material.id, 1).await.unwrap();
    let after: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_original'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let after_devices: Vec<serde_json::Value> =
        sqlx::query_scalar("select to_jsonb(d) from provider_device_identities d")
            .fetch_all(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(devices, after_devices);
    database.close().await;
}

#[tokio::test]
async fn relogin_create_only_import_cannot_overwrite_racing_import() {
    let Some(database) = TestDatabase::create("relogin_create").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let mut seed = account("acct_original", "user-original");
    seed.upstream_account_id = Some("workspace-team".into());
    let command = |id: &str| {
        let mut candidate = seed.clone();
        candidate.id = id.into();
        ImportProviderAccounts {
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![candidate],
            settings: None,
            outbound_proxy: None,
            audit: audit(&format!("audit-{id}"), "relogin_import", id),
        }
    };
    repository
        .import_provider_accounts_with_mode(command("acct_original"), true)
        .await
        .unwrap();
    let before: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_original'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    let before_count: i64 = sqlx::query_scalar("select count(*) from provider_device_identities")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert!(
        repository
            .import_provider_accounts_with_mode(command("acct_racing"), true)
            .await
            .is_err()
    );
    let after: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_original'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    let count: i64 = sqlx::query_scalar("select count(*) from provider_device_identities")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(count, before_count);
    database.close().await;
}

fn rotation(
    id: &str,
    revision: u64,
    operation: Option<&str>,
    audit_id: &str,
) -> RotateProviderAccount {
    RotateProviderAccount {
        scope: ProviderAccountAdminScope {
            provider_kind: "openai".into(),
        },
        profile: profile(id, "test-only relogin"),
        replacement_identity: None,
        credential: credential_update(id, revision, audit_id),
        relogin_operation_id: operation.map(str::to_owned),
        audit: audit(audit_id, "rotate", id),
    }
}

async fn stored_account(pool: &sqlx::PgPool, id: &str) -> serde_json::Value {
    sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn relogin_count_is_atomic_idempotent_and_independent_of_library_and_token_refresh() {
    let Some(database) = TestDatabase::create("relogin_count").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let id = "acct_count";
    repository
        .insert_provider_account(account(id, "user-count"))
        .await
        .unwrap();
    let initial = repository.load_provider_account(id).await.unwrap().unwrap();
    assert_eq!(initial.summary.relogin_count, 0);
    assert!(initial.summary.last_relogin_at.is_none());

    repository
        .compare_and_swap_credentials(credential_update(id, 1, "refresh"))
        .await
        .unwrap();
    repository
        .rotate_provider_account(rotation(id, 2, None, "manual-json"))
        .await
        .unwrap();
    assert_eq!(
        repository
            .load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary
            .relogin_count,
        0
    );
    repository
        .rotate_provider_account(rotation(id, 3, Some("login-1"), "audit-login-1"))
        .await
        .unwrap();
    let committed = stored_account(&database.pool, id).await;
    assert_eq!(committed["relogin_count"], 1);
    assert!(committed["last_relogin_at"].is_string());

    for command in [
        rotation(id, 3, Some("login-1"), "repeated-cas"),
        rotation(id, 4, Some("login-1"), "repeated-operation"),
        rotation(id, 4, Some("login-2"), "audit-login-1"),
    ] {
        assert!(repository.rotate_provider_account(command).await.is_err());
        assert_eq!(stored_account(&database.pool, id).await, committed);
        let count: i64 = sqlx::query_scalar("select count(*) from account_relogin_successes")
            .fetch_one(&database.pool)
            .await
            .unwrap();
        assert_eq!(
            count, 1,
            "events roll back together with credentials and the counter"
        );
    }

    repository
        .rotate_provider_account(rotation(id, 4, Some("login-2"), "audit-login-2"))
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        repository.rotate_provider_account(rotation(id, 5, Some("race-a"), "audit-race-a")),
        repository.rotate_provider_account(rotation(id, 5, Some("race-b"), "audit-race-b")),
    );
    assert_ne!(a.is_ok(), b.is_ok(), "only one competing CAS can count");
    let after = stored_account(&database.pool, id).await;
    assert_eq!(after["relogin_count"], 3);
    assert_eq!(after["credential_revision"], 6);

    let store = PgReloginStore::new(database.pool.clone());
    let material = entry("count-material", "acct_count@rotated.example.invalid");
    store.save(&material, None).await.unwrap();
    store.delete(&material.id, material.revision).await.unwrap();
    store.save(&material, None).await.unwrap();
    assert_eq!(stored_account(&database.pool, id).await, after);
    let reopened = PgProviderAccountRepository::new(database.pool.clone());
    assert_eq!(
        reopened
            .load_provider_account(id)
            .await
            .unwrap()
            .unwrap()
            .summary
            .relogin_count,
        3
    );

    let mut reimport = account(id, "user-count");
    reimport.name = "reimported".into();
    repository
        .import_provider_accounts(ImportProviderAccounts {
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![reimport],
            settings: None,
            outbound_proxy: None,
            audit: audit("audit-reimport", "import", id),
        })
        .await
        .unwrap();
    let latest = reopened.load_provider_account(id).await.unwrap().unwrap();
    assert_eq!(latest.summary.relogin_count, 3);
    assert_eq!(
        latest.summary.last_relogin_at,
        serde_json::from_value(after["last_relogin_at"].clone()).unwrap()
    );
    database.close().await;
}

#[tokio::test]
async fn relogin_count_sorts_before_pagination_and_list_detail_read_the_same_stats() {
    let Some(database) = TestDatabase::create("relogin_count_sort").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    for (id, count) in [("acct_z", 3), ("acct_a", 1), ("acct_b", 1), ("acct_m", 0)] {
        repository
            .insert_provider_account(account(id, &format!("user-{id}")))
            .await
            .unwrap();
        for revision in 1..=count {
            let operation = format!("{id}-{revision}");
            repository
                .rotate_provider_account(rotation(id, revision, Some(&operation), &operation))
                .await
                .unwrap();
        }
    }
    let store = admin_account_store(&database.pool);
    for (direction, expected) in [
        (SortDirection::Asc, ["acct_m", "acct_a", "acct_b", "acct_z"]),
        (
            SortDirection::Desc,
            ["acct_z", "acct_b", "acct_a", "acct_m"],
        ),
    ] {
        let mut actual = Vec::new();
        for page in 1..=2 {
            let result = store
                .list_accounts(
                    AccountListQuery {
                        page,
                        page_size: PageSize::new(2).unwrap(),
                        provider_kind: None,
                        group_filter: None,
                        search: None,
                        status: None,
                        plan_type: None,
                        sort: vec![AccountSort {
                            field: AccountSortField::ReloginCount,
                            direction,
                        }],
                    },
                    Default::default(),
                )
                .await
                .unwrap();
            assert_eq!(result.total, 4);
            for item in result.items {
                let detail = store
                    .credential_details(
                        &gateway_core::routing::ProviderKind::new("openai").unwrap(),
                        &gateway_core::account::ProviderAccountId::new(item.account.id.clone())
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(item.account.relogin_count, detail.credential.relogin_count);
                assert_eq!(
                    item.account.last_relogin_at,
                    detail.credential.last_relogin_at
                );
                actual.push(item.account.id);
            }
        }
        assert_eq!(actual, expected);
    }
    database.close().await;
}

#[tokio::test]
async fn account_deletion_option_cleans_only_selected_relogin_material_atomically() {
    use gateway_admin::model::accounts::DeleteAccounts;
    for mode in ["keep", "shared", "unique", "delete", "missing", "rollback"] {
        let Some(db) = TestDatabase::create("account_relogin_delete").await else {
            return;
        };
        let repo = PgProviderAccountRepository::new(db.pool.clone());
        for (id, user) in [
            ("acct_delete", "user-delete"),
            ("acct_shared", "user-shared"),
        ] {
            let mut row = account(id, user);
            row.email = Some(if mode == "unique" && id == "acct_shared" {
                "other@example.invalid".into()
            } else {
                "Shared@Example.invalid".into()
            });
            repo.insert_provider_account(row).await.unwrap();
        }
        if mode != "missing" {
            sqlx::query("insert into account_relogin_entries(id,email,revision,material) values('entry-shared','shared@example.invalid',1,'{}'),('entry-other','other@example.invalid',1,'{}')")
                .execute(&db.pool).await.unwrap();
        }
        let store = admin_account_store(&db.pool);
        let mut ids = vec!["acct_delete".into()];
        if matches!(mode, "delete" | "missing" | "rollback") {
            ids.push("acct_shared".into());
        }
        if mode == "rollback" {
            ids.push("acct_absent".into());
        }
        let result = store
            .delete_accounts(
                DeleteAccounts {
                    account_ids: ids,
                    delete_relogin: mode != "keep",
                },
                &gateway_admin::model::MutationContext {
                    actor: gateway_admin::model::MutationActor::System,
                    request_id: "delete-fixture".into(),
                },
            )
            .await;
        assert_eq!(result.is_err(), mode == "rollback");
        let exists: bool = sqlx::query_scalar(
            "select exists(select 1 from provider_accounts where id='acct_delete')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(exists, mode == "rollback");
        let shared_account: bool = sqlx::query_scalar(
            "select exists(select 1 from provider_accounts where id='acct_shared')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(shared_account, !matches!(mode, "delete" | "missing"));
        let material: bool = sqlx::query_scalar(
            "select exists(select 1 from account_relogin_entries where id='entry-shared')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(material, matches!(mode, "keep" | "shared" | "rollback"));
        if mode != "missing" {
            let other: bool = sqlx::query_scalar(
                "select exists(select 1 from account_relogin_entries where id='entry-other')",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            assert!(other);
        }
        db.close().await;
    }
}

#[tokio::test]
async fn relogin_history_is_atomic_paginated_and_removed_with_material() {
    use gateway_admin::model::relogin::{ReloginAttemptResult, ReloginPushResult};
    let Some(database) = TestDatabase::create("relogin_history").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("history-entry", "history@example.invalid");
    store.save(&row, None).await.unwrap();
    let mut attempt_ids = Vec::new();
    for _ in 0..55 {
        row.begin_attempt();
        row.status = ReloginStatus::Failed;
        row.message = "验证失败".into();
        row.update_attempt();
        let expected = row.revision;
        row.revision += 1;
        store.save(&row, Some(expected)).await.unwrap();
        attempt_ids.push(row.last_attempt.as_ref().unwrap().id.clone());
    }
    let page = store.history(&row.id, None, 50).await.unwrap();
    assert_eq!(page.len(), 50);
    assert_eq!(page[0].id, attempt_ids[54]);
    assert_eq!(page[0].result, ReloginAttemptResult::Failed);
    let mut second = entry("history-second", "second@example.invalid");
    second.automatic_job = true;
    second.begin_attempt();
    second.status = ReloginStatus::Failed;
    second.last_attempt.as_mut().unwrap().workspace_missing = Some(true);
    second.update_attempt();
    store.save(&second, None).await.unwrap();
    let before = second.last_attempt.as_ref().unwrap().id.clone();
    second.begin_attempt();
    second.revision += 1;
    store.save(&second, Some(1)).await.unwrap();
    let previous = store
        .previous_attempts(&std::collections::BTreeMap::from([
            (row.id.clone(), page[0].id.clone()),
            (second.id.clone(), second.last_attempt.unwrap().id),
            ("other-entry".into(), page[0].id.clone()),
        ]))
        .await
        .unwrap();
    assert_eq!(previous.len(), 2);
    assert_eq!(previous[&row.id].id, attempt_ids[53]);
    assert_eq!(previous[&row.id].workspace_missing, None);
    assert_eq!(previous[&second.id].id, before);
    assert_eq!(previous[&second.id].workspace_missing, Some(true));
    store.delete(&second.id, second.revision).await.unwrap();
    let tail = store
        .history(&row.id, Some(&page[49].id), 50)
        .await
        .unwrap();
    assert_eq!(tail.len(), 5);
    assert_eq!(tail[4].id, attempt_ids[0]);
    let mut next = row.clone();
    next.begin_attempt();
    next.revision += 1;
    let duplicate = entry("history-duplicate", "history@example.invalid");
    assert!(
        store
            .save_batch(&[(next.clone(), Some(row.revision)), (duplicate, None)])
            .await
            .is_err()
    );
    assert_eq!(
        store.history(&row.id, None, 1).await.unwrap()[0].id,
        attempt_ids[54]
    );
    assert_eq!(store.entries().await.unwrap()[0].revision, row.revision);
    let mut failed_push = row.last_attempt.clone().unwrap();
    failed_push.result = ReloginAttemptResult::Succeeded;
    failed_push.push_result = ReloginPushResult::Failed;
    failed_push.push_message = "推送前校验失败".into();
    store
        .save_attempt(&row.id, row.revision, &failed_push)
        .await
        .unwrap();
    assert_eq!(store.entries().await.unwrap()[0].revision, row.revision);
    assert_eq!(
        store.history(&row.id, None, 1).await.unwrap()[0].push_result,
        ReloginPushResult::Failed
    );
    assert!(
        store
            .save_attempt(&row.id, row.revision - 1, &failed_push)
            .await
            .is_err()
    );
    store.delete(&row.id, row.revision).await.unwrap();
    assert!(store.history(&row.id, None, 50).await.unwrap().is_empty());
    database.close().await;
}

#[tokio::test]
async fn relogin_maintenance_private_snapshot_and_unknown_state_survive_reopen() {
    use gateway_admin::model::relogin_maintenance::*;
    let Some(database) = TestDatabase::create("relogin_maintenance").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("maintenance", "maintenance@example.invalid");
    row.maintenance.uncertain = true;
    row.maintenance.login_paused = true;
    row.maintenance.pending_totp = Some(PendingTotp {
        secret: "JBSWY3DPEHPK3PXP".into(),
        session_id: "fixture-enrollment".into(),
        created_at: chrono::Utc::now(),
    });
    row.maintenance.session = Some(WebSession {
        source_ip: None,
        egress_mode: None,
        email: row.email.clone(),
        device_id: "fixture-device".into(),
        session_id: "fixture-session".into(),
        cookies: vec![WebCookie {
            name: "fixture-cookie".into(),
            value: "test-only-cookie".into(),
            domain: "example.invalid".into(),
            path: "/".into(),
            secure: true,
            expires: None,
            host_only: true,
        }],
        verified_at: chrono::Utc::now(),
    });
    row.maintenance.import_egress = Some(ReloginImportEgress {
        request_proxy_source: Some(gateway_core::account::RequestProxySource::Mihomo),
        credential_proxy_id: Some("maintenance-proxy".into()),
        proxy_id: Some("proxy-import".into()),
        mode: None,
    });
    row.begin_attempt();
    let login_id = row.last_attempt.as_ref().unwrap().id.clone();
    let login = row.last_attempt.take();
    row.begin_attempt();
    row.last_attempt.as_mut().unwrap().operation = Some(MaintenanceAction::Devices);
    let activity_id = row.last_attempt.as_ref().unwrap().id.clone();
    row.maintenance.last_activity = row.last_attempt.take();
    row.last_attempt = login;
    store.save(&row, None).await.unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let loaded = reopened.entries().await.unwrap().remove(0);
    assert!(loaded.maintenance.import_egress == row.maintenance.import_egress);
    assert_eq!(loaded.last_attempt.as_ref().unwrap().id, login_id);
    assert_eq!(
        loaded.maintenance.last_activity.as_ref().unwrap().id,
        activity_id
    );
    let history = reopened.history(&row.id, None, 50).await.unwrap();
    assert_eq!(history.len(), 2);
    assert!(
        history.iter().any(
            |item| item.id == activity_id && item.operation == Some(MaintenanceAction::Devices)
        )
    );
    assert!(
        history
            .iter()
            .any(|item| item.id == login_id && item.operation.is_none())
    );
    assert!(loaded.maintenance.uncertain && loaded.maintenance.login_paused);
    assert_eq!(
        loaded.maintenance.pending_totp.unwrap().session_id,
        "fixture-enrollment"
    );
    assert!(loaded.maintenance.session.as_ref().unwrap().cookies[0].host_only);
    assert_eq!(
        loaded.maintenance.session.unwrap().cookies[0].value,
        "test-only-cookie"
    );
    row.revision += 1;
    store.save(&row, Some(1)).await.unwrap();
    assert!(reopened.save(&row, Some(1)).await.is_err());
    database.close().await;
}

#[tokio::test]
async fn maintenance_queue_and_candidate_roundtrip_preserve_credentials_and_reject_stale_writes() {
    use gateway_admin::model::relogin_maintenance::{
        MaintenanceAction, MaintenanceJob, PendingTotp,
    };
    let Some(database) = TestDatabase::create("maintenance_queue").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("queued-material", "queued@example.invalid");
    let old_secret = row.mfa_secret.clone();
    row.maintenance.job = Some(MaintenanceJob {
        action: MaintenanceAction::RotateTotp,
        step: MaintenanceAction::Security,
        route: None,
    });
    row.maintenance.view.action = Some(MaintenanceAction::RotateTotp);
    row.maintenance.view.state = "queued".into();
    store.save(&row, None).await.unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let mut staged = reopened.entries().await.unwrap().remove(0);
    assert_eq!(
        staged.maintenance.job.as_ref().unwrap().action,
        MaintenanceAction::RotateTotp
    );
    staged.revision += 1;
    staged.maintenance.view.state = "running".into();
    staged.maintenance.job.as_mut().unwrap().step = MaintenanceAction::ActivateTotp;
    staged.maintenance.pending_totp = Some(PendingTotp {
        secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into(),
        session_id: "test-enrollment".into(),
        created_at: chrono::Utc::now(),
    });
    store.save(&staged, Some(row.revision)).await.unwrap();
    assert!(store.save(&row, Some(row.revision)).await.is_err());
    let saved = reopened.entries().await.unwrap().remove(0);
    assert_eq!(saved.mfa_secret, old_secret);
    assert_eq!(saved.status, row.status);
    assert_eq!(
        serde_json::to_value(&saved.credential).unwrap(),
        serde_json::to_value(&row.credential).unwrap()
    );
    assert_eq!(
        saved.maintenance.job.unwrap().step,
        MaintenanceAction::ActivateTotp
    );
    assert_eq!(
        saved.maintenance.pending_totp.unwrap().session_id,
        "test-enrollment"
    );
    database.close().await;
}

#[tokio::test]
async fn team_workspace_import_preserves_original_and_rejects_identity_collision() {
    let Some(database) = TestDatabase::create("team_workspace").await else {
        return;
    };
    let repository = PgProviderAccountRepository::new(database.pool.clone());
    let command = |id: &str, user: &str, workspace: &str| {
        let mut candidate = account(id, user);
        candidate.email = Some("child@example.invalid".into());
        candidate.upstream_account_id = Some(workspace.into());
        ImportProviderAccounts {
            scope: ProviderAccountAdminScope {
                provider_kind: "openai".into(),
            },
            accounts: vec![candidate],
            settings: None,
            outbound_proxy: None,
            audit: audit(&format!("audit-{id}"), "team_workspace_import", id),
        }
    };
    repository
        .import_provider_accounts_with_mode(
            command("acct_personal", "user-child", "workspace-personal"),
            true,
        )
        .await
        .unwrap();
    let before: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_personal'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    // Ordinary new-account enrollment keeps its original same-email guard.
    assert!(
        repository
            .import_provider_accounts_with_mode(
                command("acct_ordinary", "user-child", "workspace-team"),
                true
            )
            .await
            .is_err()
    );
    repository
        .import_new_workspace(command("acct_team", "user-child", "workspace-team"))
        .await
        .unwrap();
    assert!(
        repository
            .import_new_workspace(command("acct_duplicate", "user-child", "workspace-team"))
            .await
            .is_err()
    );
    assert!(
        repository
            .import_new_workspace(command("acct_other_user", "user-other", "workspace-other"))
            .await
            .is_err()
    );
    let after: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_personal'")
            .fetch_one(&database.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    let count: i64 = sqlx::query_scalar("select count(*) from provider_accounts")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    database.close().await;
}

#[tokio::test]
async fn team_mailbox_access_and_local_deletion_are_isolated() {
    use gateway_admin::model::{MutationActor, MutationContext, team_desk::DeskRequest};
    use serde_json::{Value, json};

    // Give only this test process a synthetic mailbox. Other tests can run in parallel.
    if std::env::var_os("CPR_TEST_TEAM_MAIL_CHILD").is_none() {
        let file = tempfile::NamedTempFile::new().unwrap();
        serde_json::to_writer(
            file.as_file(),
            &json!({"reader@example.invalid": {
                "host":"mail.example.invalid", "user":"reader", "password":"synthetic"
            }}),
        )
        .unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "postgres::relogin::team_mailbox_access_and_local_deletion_are_isolated",
            ])
            .env("CPR_TEST_TEAM_MAIL_CHILD", "1")
            .env("CPR_TEAM_MAILBOX_FILE", file.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && log.contains("1 passed"), "{log}");
        return;
    }
    let Some(database) = TestDatabase::create("team_mailbox").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let ctx = MutationContext {
        actor: MutationActor::System,
        request_id: "test-inbox".into(),
    };
    let desk =
        |data: Value| store.team_desk(serde_json::from_value::<DeskRequest>(data).unwrap(), &ctx);
    let insert =
        "INSERT INTO team_mail_messages(id,mailbox,category,sender,subject,body,received_at)
        VALUES('one',encode(sha256(convert_to(E'reader@example.invalid\\nmail.example.invalid\\nreader','UTF8')),'hex'),'team','Team','Workspace','Local text',now()),
        ('two','private@example.invalid','team','Other','Workspace','Other text',now())
        ON CONFLICT DO NOTHING";
    sqlx::query(insert).execute(&database.pool).await.unwrap();
    let boxes = json!({"action":"mailboxes"});
    let inbox =
        json!({"action":"inbox","search":"WORK","category":"team","offset":0,"unread":true});
    let initial = desk(boxes.clone()).await.unwrap();
    assert_eq!(initial.as_array().unwrap().len(), 1);
    assert_eq!(initial[0]["unread"], 1);
    let mail = desk(inbox.clone()).await.unwrap();
    assert_eq!(mail.as_array().unwrap().len(), 1);
    assert_eq!(mail[0]["id"], "one");
    assert_eq!(mail[0]["mailbox"], "reader@example.invalid");
    assert!(mail[0].get("body").is_none());
    assert_eq!(
        desk(json!({"action":"inbox","search":"LOCAL TEXT","offset":0}))
            .await
            .unwrap(),
        mail
    );
    assert!(
        desk(json!({"action":"read_mail","id":"two"}))
            .await
            .is_err()
    );
    assert!(
        desk(json!({"action":"delete_mail","ids":["one","two"]}))
            .await
            .is_err()
    );
    assert_eq!(desk(inbox.clone()).await.unwrap(), mail);
    let read = json!({"action":"read_mail","id":"one"});
    let update_config = |user: &str| {
        let path = std::env::var_os("CPR_TEAM_MAILBOX_FILE").unwrap();
        std::fs::write(
            path,
            serde_json::to_vec(&json!({"reader@example.invalid":{
                "host":"mail.example.invalid","user":user,"password":"rotated-synthetic"
            }}))
            .unwrap(),
        )
        .unwrap();
    };
    update_config("different-reader");
    assert!(desk(read.clone()).await.is_err());
    assert_eq!(desk(inbox.clone()).await.unwrap(), json!([]));
    assert_eq!(desk(boxes.clone()).await.unwrap()[0]["count"], 0);
    update_config("reader");
    assert_eq!(desk(read.clone()).await.unwrap()["body"], "Local text");
    assert_eq!(desk(inbox).await.unwrap(), json!([]));
    assert_eq!(desk(boxes.clone()).await.unwrap()[0]["unread"], 0);
    desk(json!({"action":"delete_mail","ids":["one"]}))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query(insert)
            .execute(&database.pool)
            .await
            .unwrap()
            .rows_affected(),
        0
    );
    assert!(desk(read).await.is_err());
    assert_eq!(desk(boxes.clone()).await.unwrap()[0]["count"], 0);
    let texts: Vec<String> = sqlx::query_scalar("SELECT body FROM team_mail_messages ORDER BY id")
        .fetch_all(&database.pool)
        .await
        .unwrap();
    assert_eq!(texts, ["", "Other text"]);
    desk(
        json!({"action":"save_mailbox","mailbox":"reader@example.invalid","revision":0,
        "settings":{"host":"override.example.invalid","user":"managed","password":"synthetic"}}),
    )
    .await
    .unwrap();
    update_config("changed-file-reader");
    let managed = desk(boxes.clone()).await.unwrap();
    assert_eq!(managed[0]["host"], "override.example.invalid");
    assert_eq!(managed[0]["revision"], 1);
    desk(json!({"action":"save_mailbox","mailbox":"reader@example.invalid","revision":1,"settings":null}))
        .await.unwrap();
    update_config("reader");
    assert_eq!(desk(boxes).await.unwrap(), json!([]));
    assert!(
        store
            .mailbox("reader@example.invalid")
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    database.close().await;
}

#[tokio::test]
async fn team_desk_keeps_workspace_history_and_requires_individual_seat_confirmation() {
    use gateway_admin::model::{
        MutationActor, MutationContext, team_desk::DeskRequest, team_maintenance::*,
    };
    use serde_json::{Value, json};
    let Some(database) = TestDatabase::create("team_desk").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("mother", "mother@example.invalid");
    let ctx = MutationContext {
        actor: MutationActor::System,
        request_id: "test-team-desk".into(),
    };
    let desk =
        |data: Value| store.team_desk(serde_json::from_value::<DeskRequest>(data).unwrap(), &ctx);
    row.maintenance.team.mother = true;
    store.save(&row, None).await.unwrap();
    let start = chrono::DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")
        .unwrap()
        .to_utc();
    let mut snapshot = TeamSnapshot {
        workspace_id: "team".into(),
        name: "Test".into(),
        plan_type: Some("business".into()),
        expires_at: None,
        checked_at: start,
        held_members: None,
        members_unavailable: false,
        invitations_unavailable: false,
        members: vec![TeamMember {
            id: "child".into(),
            name: "Child".into(),
            email: "child@example.invalid".into(),
            role: "member".into(),
            active: false,
            joined_at: Some(start - chrono::Duration::days(2)),
            deactivated_at: Some(start),
            seat_type: "prolite".into(),
            reclaimable_seat_type: Some("prolite".into()),
        }],
        invitations: vec![],
        seats: vec![TeamSeat {
            seat_type: "prolite".into(),
            paid: Some(2),
            held: Some(1),
            available: Some(1),
            used: Some(0),
        }],
        seats_error: None,
    };
    snapshot.held_members = Some(snapshot.members.clone());
    row.maintenance.team.snapshot = Some(snapshot.clone());
    row.revision += 1;
    store.save_team(&row, row.revision - 1).await.unwrap();
    let reports = desk(json!({"action":"reports","id":"mother"}))
        .await
        .unwrap();
    assert_eq!(reports[0]["visits"], 1);
    let index = desk(json!({"action":"report_index"})).await.unwrap();
    assert_eq!(index[0]["entryId"], row.id);
    assert_eq!(index[0]["seats"][0]["held"], 1);
    assert!(index[0].get("members").is_none());
    assert!(reports[0]["costUsd"].is_null());
    let visits =
        json!({"action":"visits","id":"mother","workspaceId":"team","search":"CHILD","offset":0});
    let first = desk(visits.clone()).await.unwrap();
    assert_eq!(first[0]["teams"], 1);
    assert!(first[0]["joinedAt"].is_string());
    let create = json!({"action":"review_seat","id":"mother","workspaceId":"team","memberId":"child","checkedAt":start});
    desk(create.clone()).await.unwrap();
    assert!(desk(create).await.is_err());
    let tasks =
        json!({"action":"recoveries","id":"mother","workspaceId":"team","offset":0,"active":true});
    let first = desk(tasks.clone()).await.unwrap();
    let control = |operation: &str, revision: u64| {
        desk(
            json!({"action":"control_review","id":first[0]["id"],"operation":operation,"revision":revision}),
        )
    };
    assert!(control("recheck", 1).await.is_err());
    assert_eq!(control("pause", 1).await.unwrap(), "paused");
    assert!(control("resume", 1).await.is_err());
    assert_eq!(control("resume", 2).await.unwrap(), "waiting");
    snapshot.seats[0].held = Some(0);
    snapshot.checked_at += chrono::Duration::minutes(1);
    row.maintenance.team.snapshot = Some(snapshot.clone());
    row.revision += 1;
    store.save_team(&row, row.revision - 1).await.unwrap();
    assert_eq!(control("recheck", 3).await.unwrap(), "waiting");
    assert!(control("confirm", 4).await.is_err());
    snapshot.held_members = Some(Vec::new());
    snapshot.checked_at += chrono::Duration::minutes(1);
    row.maintenance.team.snapshot = Some(snapshot.clone());
    row.revision += 1;
    store.save_team(&row, row.revision - 1).await.unwrap();
    assert_eq!(control("recheck", 4).await.unwrap(), "waiting");
    assert!(control("confirm", 5).await.is_err());
    let mut deregistered = row.clone();
    deregistered.maintenance.team.mother = false;
    deregistered.revision += 1;
    assert!(store.save_team(&deregistered, row.revision).await.is_err());
    let active = desk(json!({"action":"active_reviews"})).await.unwrap();
    assert_eq!(active[0]["entryId"], row.id);
    assert_eq!(active[0]["workspaceId"], "team");
    snapshot.members.clear();
    for missing in [true, false] {
        snapshot.checked_at += chrono::Duration::minutes(1);
        snapshot.members_unavailable = missing;
        row.maintenance.team.snapshot = Some(snapshot.clone());
        row.revision += 1;
        store.save_team(&row, row.revision - 1).await.unwrap();
        let recorded = desk(visits.clone()).await.unwrap();
        assert_eq!(recorded[0]["leftAt"].is_null(), missing);
        if missing {
            assert!(control("recheck", 5).await.is_err());
        }
    }
    assert_eq!(control("recheck", 5).await.unwrap(), "review");
    assert_eq!(control("confirm", 6).await.unwrap(), "confirmed");
    assert_eq!(desk(tasks).await.unwrap(), json!([]));
    assert_eq!(
        desk(json!({"action":"active_reviews"})).await.unwrap(),
        json!([])
    );
    assert!(control("resume", 7).await.is_err());
    row.maintenance.team.mother = false;
    row.revision += 1;
    store.save_team(&row, row.revision - 1).await.unwrap();
    assert_eq!(
        store.entry_revision(&row.id).await.unwrap(),
        Some(row.revision)
    );
    assert!(
        !store
            .entry(&row.id)
            .await
            .unwrap()
            .unwrap()
            .maintenance
            .team
            .mother
    );
    database.close().await;
}

#[tokio::test]
async fn team_desk_groups_numbers_and_archive_are_revision_fenced() {
    use gateway_admin::model::{MutationActor, MutationContext, team_desk::DeskRequest};
    use serde_json::{Value, json};
    let Some(database) = TestDatabase::create("team_groups").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let row = entry("first", "first@example.invalid");
    let ctx = MutationContext {
        actor: MutationActor::System,
        request_id: "test-team-groups".into(),
    };
    let desk =
        |data: Value| store.team_desk(serde_json::from_value::<DeskRequest>(data).unwrap(), &ctx);
    store.save(&row, None).await.unwrap();
    desk(json!({"action":"set_group","revisions":{"first":0},"name":"team-a"}))
        .await
        .unwrap();
    assert!(
        desk(json!({"action":"set_group","revisions":{"first":1,"missing":1},"name":"team-b"}))
            .await
            .is_err()
    );
    let groups = desk(json!({"action":"groups"})).await.unwrap();
    assert_eq!(groups[0]["name"], "team-a");
    assert_eq!(groups[0]["revision"], 1);
    let add = json!({"action":"register_number","number":"+12025550137","entryId":"first"});
    desk(add.clone()).await.unwrap();
    assert!(desk(add).await.is_err());
    let numbers = desk(json!({"action":"numbers"})).await.unwrap();
    assert_eq!(numbers[0]["number"], "+1****0137");
    let change = |operation: &str, revision: u64| {
        desk(
            json!({"action":"update_number","id":numbers[0]["id"],"revision":revision,"operation":{"type":operation}}),
        )
    };
    change("verified", 1).await.unwrap();
    assert!(change("unbind", 1).await.is_err());
    change("unbind", 2).await.unwrap();
    assert!(change("verified", 3).await.is_err());
    let history = desk(json!({"action":"number_history","id":numbers[0]["id"],"offset":0}))
        .await
        .unwrap();
    assert_eq!(history[0]["state"], "pending");
    assert_eq!(history[1]["state"], "verified");
    change("delete", 3).await.unwrap();
    assert_eq!(desk(json!({"action":"numbers"})).await.unwrap(), json!([]));
    for n in 0..12 {
        let id = format!("batch-{n:02}");
        let detail = json!({"id":id,"workspaceId":"workspace-a","seatType":"default","action":"refresh",
            "status":"succeeded","createdAt":"2026-02-01T00:00:00Z","items":[],"enroll":false,"context":"not-public"});
        sqlx::query("INSERT INTO team_task_archive(entry_id,id,detail) VALUES('first',$1,$2)")
            .bind(id)
            .bind(detail)
            .execute(&database.pool)
            .await
            .unwrap();
    }
    let saved = desk(json!({"action":"archive","id":"first","search":"WORKSPACE"}))
        .await
        .unwrap();
    assert_eq!(saved["more"], true);
    assert_eq!(saved["items"].as_array().unwrap().len(), 10);
    assert!(!saved.to_string().contains("not-public"));
    let old = desk(json!({"action":"archive","id":"first","before":saved["items"][9]["id"]}))
        .await
        .unwrap();
    assert_eq!(old["more"], false);
    assert_eq!(old["items"].as_array().unwrap().len(), 2);
    assert_eq!(store.entries().await.unwrap()[0].revision, row.revision);
    desk(json!({"action":"register_number","number":"+12025550137","entryId":"first"}))
        .await
        .unwrap();
    let stored = desk(json!({"action":"numbers"})).await.unwrap();
    desk(json!({"action":"update_number","id":stored[0]["id"],"revision":1,"operation":{"type":"verified"}})).await.unwrap();
    store.delete("first", row.revision).await.unwrap();
    let detached = desk(json!({"action":"numbers"})).await.unwrap();
    assert!(detached[0]["entryId"].is_null());
    assert_eq!(detached[0]["state"], "pending");
    assert_eq!(detached[0]["revision"], 3);
    assert_eq!(desk(json!({"action":"groups"})).await.unwrap(), json!([]));
    database.close().await;
}

#[tokio::test]
async fn team_task_survives_reopen_with_private_context_fences() {
    use gateway_admin::model::{MutationActor, MutationContext, team_maintenance::*};
    let Some(database) = TestDatabase::create("team_persistence").await else {
        return;
    };
    let store = PgReloginStore::new(database.pool.clone());
    let mut row = entry("team-mother", "mother@example.invalid");
    row.maintenance.team = TeamState {
        recovery: Default::default(),
        mother: true,
        proxy_id: Some("team-proxy".into()),
        snapshot_error: None,
        snapshot: None,
        history: vec![],
        batch: Some(TeamBatch {
            id: "team-task".into(),
            timing: gateway_admin::model::team_maintenance::TeamTiming {
                interval_seconds: 17,
                retry_count: 4,
                retry_seconds: 5,
                ..Default::default()
            },
            action: TeamAction::Kick,
            workspace_id: "workspace-team".into(),
            seat_type: "default".into(),
            status: TeamTaskStatus::Uncertain,
            enrollment: None,
            context: MutationContext {
                actor: MutationActor::System,
                request_id: "team-private-context".into(),
            },
            created_at: chrono::Utc::now(),
            items: vec![TeamItem {
                events: Vec::new(),
                source_workspace_id: None,
                entry_id: Some("child-entry".into()),
                revision: Some(3),
                email: "child@example.invalid".into(),
                member_id: Some("member-child".into()),
                step: TeamStep::VerifyAbsent,
                status: TeamTaskStatus::Uncertain,
                message: "等待核实".into(),
                pool_account_id: None,
                updated_at: chrono::Utc::now(),
            }],
        }),
    };
    store.save(&row, None).await.unwrap();
    let reopened = PgReloginStore::new(database.pool.clone());
    let mut loaded = reopened.entries().await.unwrap().remove(0);
    assert_eq!(
        loaded.maintenance.team.proxy_id.as_deref(),
        Some("team-proxy")
    );
    let batch = loaded.maintenance.team.batch.as_ref().unwrap();
    let timing = batch.timing;
    assert_eq!(
        (
            timing.interval_seconds,
            timing.retry_count,
            timing.retry_seconds
        ),
        (17, 4, 5)
    );
    let mut legacy = serde_json::to_value(batch).unwrap();
    legacy.as_object_mut().unwrap().remove("timing");
    let defaults = serde_json::from_value::<TeamBatch>(legacy).unwrap().timing;
    assert_eq!(
        (
            defaults.interval_seconds,
            defaults.retry_count,
            defaults.retry_seconds
        ),
        (10, 2, 3)
    );
    assert_eq!(
        loaded.maintenance.team.batch.as_ref().unwrap().items[0].step,
        TeamStep::VerifyAbsent
    );
    let public = serde_json::to_string(&loaded.maintenance.team.view(true)).unwrap();
    for private in ["team-private-context", "password"] {
        assert!(!public.contains(private));
    }
    loaded.revision += 1;
    reopened.save(&loaded, Some(row.revision)).await.unwrap();
    assert!(store.save(&row, Some(row.revision)).await.is_err());
    let team = &mut loaded.maintenance.team;
    let batch = team.batch.as_mut().unwrap();
    batch.items[0].events.push(TeamEvent {
        step: TeamStep::VerifyAbsent,
        status: TeamTaskStatus::Uncertain,
        elapsed_ms: 125,
        at: chrono::Utc::now(),
        message: "等待核实".into(),
    });
    team.history.push(TeamBatchView::from(&*batch));
    batch.id = "team-next".into();
    batch.items[0].events.clear();
    batch.status = TeamTaskStatus::Queued;
    loaded.revision += 1;
    reopened
        .save_team(&loaded, loaded.revision - 1)
        .await
        .unwrap();
    let live = store.entries().await.unwrap().remove(0);
    assert!(live.maintenance.team.history.is_empty());
    let detail = store.team_view(&loaded.id).await.unwrap().unwrap();
    assert_eq!(detail.history.len(), 1);
    assert_eq!(detail.history[0].id, "team-task");
    assert_eq!(detail.history[0].items[0].events[0].elapsed_ms, 125);
    assert_eq!(detail.batch.unwrap().id, "team-next");
    database.close().await;
}
