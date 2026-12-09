use super::*;

fn target(account: &str, rule: Option<&QualityRule>) -> QualityTemplateTarget {
    QualityTemplateTarget {
        account_id: account.into(),
        rule_id: rule.map(|rule| rule.id.clone()),
        revision: rule.map(|rule| rule.revision),
    }
}

async fn snapshot(db: &TestDatabase) -> serde_json::Value {
    sqlx::query_scalar("select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a")
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn quality_template_updates_all_linked_rules_without_changing_account_settings() {
    let Some(db) = TestDatabase::create("quality_template_sync").await else {
        return;
    };
    let store = setup(&db).await;
    let template = store
        .save_template(None, None, "Linked".into(), config(""), &context())
        .await
        .unwrap();
    let other = store
        .save_template(None, None, "Other".into(), config(""), &context())
        .await
        .unwrap();
    for account in ["acct_quality_a", "acct_quality_b"] {
        store
            .apply_template(&template, &target(account, None), Utc::now(), &context())
            .await
            .unwrap();
    }
    store
        .apply_template(
            &other,
            &target("acct_quality_c", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    store
        .save(None, None, config("acct_quality_d"), Utc::now(), &context())
        .await
        .unwrap();
    let paused = store
        .rules()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.config.account_id == "acct_quality_b")
        .unwrap();
    store
        .set_enabled(&paused.id, paused.revision, false, &context())
        .await
        .unwrap();
    let before = snapshot(&db).await;
    let unrelated: Vec<_> = store
        .rules()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| ["acct_quality_c", "acct_quality_d"].contains(&r.config.account_id.as_str()))
        .map(|r| (r.id, r.revision))
        .collect();
    let mut changed = template.config.clone();
    changed.interval_seconds = Some(120);
    changed.exception_interval_seconds = Some(600);
    changed.model = "new-fixture-model".into();
    changed.prompt = "new fixture question".into();
    changed.failure_action = QualityFailureAction::DisableScheduling;
    changed.failure_threshold = Some(3);
    changed.recovery_action = Some(QualityRecoveryAction::None);
    let updated = store
        .save_template(
            Some(&template.id),
            Some(template.revision),
            "Renamed".into(),
            changed,
            &context(),
        )
        .await
        .unwrap();
    let rules = store.rules().await.unwrap();
    for account in ["acct_quality_a", "acct_quality_b"] {
        let rule = rules
            .iter()
            .find(|r| r.config.account_id == account)
            .unwrap();
        let mut expected = updated.config.clone();
        expected.account_id = account.into();
        expected.enabled = account == "acct_quality_a";
        assert_eq!(
            serde_json::to_value(&rule.config).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        assert_eq!(
            rule.source_template.as_ref().unwrap().revision,
            updated.revision
        );
        assert_eq!(rule.source_template.as_ref().unwrap().name, "Renamed");
    }
    for (id, revision) in unrelated {
        assert_eq!(
            rules.iter().find(|r| r.id == id).unwrap().revision,
            revision
        );
    }
    assert_eq!(snapshot(&db).await, before);
    db.close().await;
}

#[tokio::test]
async fn interval_sync_preserves_completed_failure_count_and_quota_cadence() {
    let Some(db) = TestDatabase::create("quality_sync_cadence").await else {
        return;
    };
    let store = setup(&db).await;
    let mut cfg = config("");
    cfg.interval_seconds = Some(120);
    cfg.exception_interval_seconds = Some(300);
    cfg.failure_action = QualityFailureAction::DisableScheduling;
    cfg.failure_threshold = Some(2);
    let template = store
        .save_template(None, None, "Cadence".into(), cfg, &context())
        .await
        .unwrap();
    let first = store
        .apply_template(
            &template,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    scheduled_round(&store, &first, &[QualityVerdict::Incorrect]).await;
    let second = store
        .apply_template(
            &template,
            &target("acct_quality_b", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    scheduled_round(&store, &second, &[QualityVerdict::Correct]).await;
    sqlx::query(
        "update provider_accounts set quota_access_state='exhausted',
        quota_evidence='usage_limit_reached',quota_access_observed_at=now(),
        quota_exhaustion_deadline=now()+interval '1 hour',updated_at=greatest(now(),updated_at)
        where id='acct_quality_b'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before = snapshot(&db).await;
    let mut cfg = template.config.clone();
    cfg.exception_interval_seconds = Some(600);
    let start = Utc::now();
    store
        .save_template(
            Some(&template.id),
            Some(template.revision),
            template.name,
            cfg,
            &context(),
        )
        .await
        .unwrap();
    let rules = store.rules().await.unwrap();
    for rule in &rules {
        assert!(rule.next_run_at >= start + Duration::seconds(600));
        assert!(rule.next_run_at <= Utc::now() + Duration::seconds(600));
    }
    assert_eq!(snapshot(&db).await, before);
    let first = rules.iter().find(|r| r.id == first.id).unwrap();
    assert_eq!(first.excel_failure_streak, 1);
    let result = scheduled_round(&store, first, &[QualityVerdict::Incorrect]).await;
    assert_eq!(result.action.as_deref(), Some("scheduling_paused"));
    db.close().await;
}

#[tokio::test]
async fn template_sync_fences_running_results_and_keeps_history() {
    let Some(db) = TestDatabase::create("quality_sync_running").await else {
        return;
    };
    let store = setup(&db).await;
    let mut cfg = config("");
    cfg.failure_action = QualityFailureAction::DisableScheduling;
    let template = store
        .save_template(None, None, "Running".into(), cfg, &context())
        .await
        .unwrap();
    store
        .apply_template(
            &template,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    let before = snapshot(&db).await;
    let mut cfg = template.config.clone();
    cfg.failure_action = QualityFailureAction::None;
    cfg.prompt = "replacement question".into();
    store
        .save_template(
            Some(&template.id),
            Some(template.revision),
            template.name,
            cfg,
            &context(),
        )
        .await
        .unwrap();
    assert!(!store.current(&claim).await.unwrap());
    store
        .finish(&claim, Utc::now(), vec![answer(QualityVerdict::Incorrect)])
        .await
        .unwrap();
    assert_eq!(snapshot(&db).await, before);
    let old = store.detail(&claim.run_id).await.unwrap().unwrap();
    assert_eq!(old.status, "cancelled");
    assert_eq!(
        serde_json::to_value(old.config.unwrap()).unwrap()["prompt"],
        claim.rule.config.prompt
    );
    let current = store.claim().await.unwrap().unwrap();
    assert_eq!(current.rule.config.prompt, "replacement question");
    store
        .finish(
            &current,
            Utc::now() + Duration::hours(1),
            vec![answer(QualityVerdict::Incorrect)],
        )
        .await
        .unwrap();
    let enabled: bool =
        sqlx::query_scalar("select enabled from provider_accounts where id='acct_quality_a'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(enabled);
    db.close().await;
}

#[tokio::test]
async fn incompatible_template_update_is_atomic() {
    let Some(db) = TestDatabase::create("quality_sync_atomic").await else {
        return;
    };
    let store = setup(&db).await;
    let template = store
        .save_template(None, None, "Atomic".into(), config(""), &context())
        .await
        .unwrap();
    for account in ["acct_quality_a", "acct_quality_b"] {
        store
            .apply_template(&template, &target(account, None), Utc::now(), &context())
            .await
            .unwrap();
    }
    sqlx::query(
        "update provider_accounts set authentication_kind='api_key' where id='acct_quality_b'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before: serde_json::Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(q) order by id) from quality_rules q")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let mut cfg = template.config.clone();
    cfg.detection_mode = QualityDetectionMode::StateProbe;
    assert!(
        store
            .save_template(
                Some(&template.id),
                Some(template.revision),
                template.name.clone(),
                cfg,
                &context()
            )
            .await
            .is_err()
    );
    let after: serde_json::Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(q) order by id) from quality_rules q")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(
        store
            .template(&template.id)
            .await
            .unwrap()
            .unwrap()
            .revision,
        template.revision
    );
    db.close().await;
}

// Background upgrade coverage (the tests above also run against the old baseline).
#[tokio::test]
async fn legacy_template_edits_catch_up_once_before_any_old_rule_runs() {
    let Some(db) = TestDatabase::create("quality_sync_legacy").await else {
        return;
    };
    let store = setup(&db).await;
    let template = store
        .save_template(None, None, "Legacy".into(), config(""), &context())
        .await
        .unwrap();
    let first = store
        .apply_template(
            &template,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let mut cfg = template.config.clone();
    cfg.interval_seconds = Some(120);
    cfg.exception_interval_seconds = Some(600);
    // Emulate a catalog edit made by the previous release, with an old source revision.
    sqlx::query("update quality_rule_templates set revision=revision+1,config=$2 where id=$1")
        .bind(&template.id)
        .bind(serde_json::to_value(cfg).unwrap())
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(store.claim().await.unwrap().is_none());
    store.sync_rule_templates(&context()).await.unwrap();
    let synced = store.rules().await.unwrap().pop().unwrap();
    assert_eq!(synced.config.exception_interval_seconds, Some(600));
    assert_eq!(synced.revision, first.revision + 1);
    assert_eq!(
        synced.source_template.as_ref().unwrap().revision,
        template.revision + 1
    );
    let revision: i64 =
        sqlx::query_scalar("select config_revision from runtime_settings where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    store.sync_rule_templates(&context()).await.unwrap();
    assert_eq!(store.rules().await.unwrap()[0].revision, synced.revision);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select config_revision from runtime_settings where id=1")
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        revision
    );
    db.close().await;
}

#[tokio::test]
async fn explicit_template_replaces_group_ownership_and_switches_live_link() {
    let Some(db) = TestDatabase::create("quality_sync_owner").await else {
        return;
    };
    let store = setup(&db).await;
    let group = store
        .save_group_rule(
            None,
            None,
            "Group".into(),
            QualityGroupFilter::default(),
            config(""),
            &context(),
        )
        .await
        .unwrap();
    store
        .apply_group_rule(
            &group,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let original = store.rules().await.unwrap().pop().unwrap();
    let template = store
        .save_template(None, None, "First".into(), config(""), &context())
        .await
        .unwrap();
    let linked = store
        .apply_template(
            &template,
            &target("acct_quality_a", Some(&original)),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let group = store
        .save_group_rule(
            Some(&group.id),
            Some(group.revision),
            group.name,
            group.filter,
            group.config,
            &context(),
        )
        .await
        .unwrap();
    assert!(store.group_targets(&group.id, "").await.unwrap().is_empty());
    let other = store
        .save_template(None, None, "Second".into(), config(""), &context())
        .await
        .unwrap();
    let replacement = store
        .apply_template(
            &other,
            &target("acct_quality_a", Some(&linked)),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let mut cfg = template.config;
    cfg.interval_seconds = Some(99);
    store
        .save_template(
            Some(&template.id),
            Some(template.revision),
            template.name,
            cfg,
            &context(),
        )
        .await
        .unwrap();
    let current = store.rules().await.unwrap().pop().unwrap();
    assert_eq!(current.revision, replacement.revision);
    assert_eq!(current.source_template.unwrap().id, other.id);
    db.close().await;
}

#[tokio::test]
async fn rule_template_updates_actions_but_account_template_saves_do_not_apply_them() {
    use gateway_admin::ports::relogin::ReloginStore;
    use gateway_store::postgres::PgReloginStore;
    let Some(db) = TestDatabase::create("quality_sync_action_templates").await else {
        return;
    };
    let store = setup(&db).await;
    let mut failure = templates::template(&db).await;
    let catalog = PgReloginStore::new(db.pool.clone());
    let mut recovery = failure.clone();
    recovery.id = "quality-recovery-template".into();
    recovery.config.name = "Recovered".into();
    recovery.config.concurrency_limit = Some(3);
    catalog.save_template(&recovery, None).await.unwrap();
    let rule_template = store
        .save_template(None, None, "Action link".into(), config(""), &context())
        .await
        .unwrap();
    store
        .apply_template(
            &rule_template,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let before = snapshot(&db).await;
    let mut cfg = rule_template.config.clone();
    cfg.failure_action = QualityFailureAction::ApplyAccountTemplate;
    cfg.failure_template = Some(failure.clone());
    cfg.recovery_action = Some(QualityRecoveryAction::ApplyAccountTemplate);
    cfg.recovery_template = Some(recovery.clone());
    store
        .save_template(
            Some(&rule_template.id),
            Some(rule_template.revision),
            rule_template.name,
            cfg,
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(
        snapshot(&db).await,
        before,
        "rule-template synchronization must not execute account actions"
    );
    let linked = store.rules().await.unwrap().pop().unwrap();
    let run = scheduled_round(&store, &linked, &[QualityVerdict::Incorrect]).await;
    assert_eq!(run.action.as_deref(), Some("template_applied"));
    let applied = snapshot(&db).await;
    failure.revision += 1;
    failure.config.concurrency_limit = Some(11);
    catalog.save_template(&failure, Some(1)).await.unwrap();
    store.sync_rule_templates(&context()).await.unwrap();
    assert_eq!(
        snapshot(&db).await,
        applied,
        "ordinary account-template save must not update accounts"
    );
    assert_eq!(store.rules().await.unwrap()[0].revision, linked.revision);
    let run = scheduled_round(&store, &linked, &[QualityVerdict::Incorrect]).await;
    assert_eq!(run.action.as_deref(), Some("template_applied"));
    let concurrency: i64 = sqlx::query_scalar(
        "select concurrency_limit::bigint from provider_accounts where id='acct_quality_a'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        concurrency, 11,
        "existing action-time latest-template resolution remains intact"
    );
    let run = scheduled_round(&store, &linked, &[QualityVerdict::Correct]).await;
    assert_eq!(run.action.as_deref(), Some("recovery_template_applied"));
    let concurrency: i64 = sqlx::query_scalar(
        "select concurrency_limit::bigint from provider_accounts where id='acct_quality_a'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(concurrency, 3);
    db.close().await;
}

#[tokio::test]
async fn template_rename_keeps_running_lease_and_interval_edit_breaks_overload_pair() {
    let Some(db) = TestDatabase::create("quality_sync_evidence").await else {
        return;
    };
    let store = setup(&db).await;
    let template = store
        .save_template(None, None, "Evidence".into(), config(""), &context())
        .await
        .unwrap();
    store
        .apply_template(
            &template,
            &target("acct_quality_a", None),
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    let renamed = store
        .save_template(
            Some(&template.id),
            Some(template.revision),
            "Renamed".into(),
            template.config,
            &context(),
        )
        .await
        .unwrap();
    assert!(store.current(&claim).await.unwrap());
    store
        .finish(&claim, Utc::now(), vec![answer(QualityVerdict::Overloaded)])
        .await
        .unwrap();
    let mut cfg = renamed.config;
    cfg.exception_interval_seconds = Some(600);
    store
        .save_template(
            Some(&renamed.id),
            Some(renamed.revision),
            renamed.name,
            cfg,
            &context(),
        )
        .await
        .unwrap();
    let linked = store.rules().await.unwrap().pop().unwrap();
    assert!(linked.pending);
    let run = scheduled_round(&store, &linked, &[QualityVerdict::Overloaded]).await;
    assert_eq!(
        run.status, "overloaded",
        "old partial confirmation cannot count across a config change"
    );
    let run = scheduled_round(&store, &linked, &[QualityVerdict::Overloaded]).await;
    assert_eq!(run.status, "incorrect");
    db.close().await;
}
