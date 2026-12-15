use super::*;

async fn group_with_template(db: &TestDatabase, store: &PgQualityOpsStore) -> QualityGroupRule {
    let template: gateway_admin::model::relogin_templates::ReloginTemplate =
        serde_json::from_value(serde_json::json!({
            "id":"live-group-template", "revision":1,
            "config":{"name":"Live group template","enabled":true,"concurrencyLimit":3,
                "weight":20,"groupIds":[],"outboundProxyId":null}
        }))
        .unwrap();
    sqlx::query(
        "insert into account_relogin_templates(id,revision,name,config) values($1,1,$2,$3)",
    )
    .bind(&template.id)
    .bind(&template.config.name)
    .bind(serde_json::to_value(&template.config).unwrap())
    .execute(&db.pool)
    .await
    .unwrap();
    let mut cfg = config("");
    cfg.failure_action = QualityFailureAction::ApplyAccountTemplate;
    cfg.failure_template = Some(template);
    store
        .save_group_rule(
            None,
            None,
            "Live group".into(),
            QualityGroupFilter::default(),
            cfg,
            &context(),
        )
        .await
        .unwrap()
}

fn target(account: &str) -> QualityTemplateTarget {
    QualityTemplateTarget {
        account_id: account.into(),
        rule_id: None,
        revision: None,
    }
}

#[tokio::test]
async fn quality_live_group_enrollment_uses_current_template_without_weakening_rule_fences() {
    let Some(db) = TestDatabase::create("quality_live_group_enrollment").await else {
        return;
    };
    let store = setup(&db).await;
    group_with_template(&db, &store).await;
    sqlx::query(
        "update account_relogin_templates set revision=2,config=jsonb_set(config,'{weight}','27')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let group = store.group_rules().await.unwrap().pop().unwrap();
    assert_eq!(group.config.failure_template.as_ref().unwrap().revision, 2);
    let mut forged = group.clone();
    forged.config.failure_template.as_mut().unwrap().id = "another-template".into();
    assert!(
        store
            .apply_group_rule(&forged, &target("acct_quality_a"), Utc::now(), &context())
            .await
            .is_err()
    );
    let mut forged = group.clone();
    forged.config.model = "changed-model".into();
    assert!(
        store
            .apply_group_rule(&forged, &target("acct_quality_a"), Utc::now(), &context())
            .await
            .is_err()
    );
    // Catalog changes between reading the group and applying it must also be safe.
    sqlx::query(
        "update account_relogin_templates set revision=3,config=jsonb_set(config,'{weight}','29')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        store
            .apply_group_rule(&group, &target("acct_quality_a"), Utc::now(), &context())
            .await
            .unwrap()
    );
    let rule = store.rules().await.unwrap().pop().unwrap();
    assert_eq!(rule.config.failure_template.as_ref().unwrap().revision, 3);
    assert_eq!(
        rule.config.failure_template.as_ref().unwrap().config.weight,
        Some(29)
    );
    db.close().await;
}

#[tokio::test]
async fn quality_live_group_pause_ignores_catalog_snapshot_changes_and_deleted_references() {
    let Some(db) = TestDatabase::create("quality_live_group_pause").await else {
        return;
    };
    let store = setup(&db).await;
    let group = group_with_template(&db, &store).await;
    store
        .apply_group_rule(&group, &target("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    sqlx::query(
        "update account_relogin_templates set revision=2,config=jsonb_set(config,'{weight}','27')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mut view = store.group_rules().await.unwrap().pop().unwrap();
    sqlx::query("delete from account_relogin_templates")
        .execute(&db.pool)
        .await
        .unwrap();
    view.config.enabled = false;
    store
        .save_group_rule(
            Some(&view.id),
            Some(view.revision),
            view.name,
            view.filter,
            view.config,
            &context(),
        )
        .await
        .expect("pausing must not depend on the current template catalog");
    assert!(!store.rules().await.unwrap()[0].config.enabled);
    db.close().await;
}

#[tokio::test]
async fn quality_live_group_pause_discards_pending_overload_evidence() {
    let Some(db) = TestDatabase::create("quality_live_group_pause_evidence").await else {
        return;
    };
    let store = setup(&db).await;
    let mut group = group_with_template(&db, &store).await;
    store
        .apply_group_rule(&group, &target("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    store
        .finish(
            &claim,
            Utc::now() + Duration::hours(6),
            vec![answer(QualityVerdict::Overloaded)],
        )
        .await
        .unwrap();
    assert!(store.rules().await.unwrap()[0].pending);
    group.config.enabled = false;
    store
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
    // Exercise the atomic pause before any per-account synchronization runs.
    let paused = store.rules().await.unwrap().pop().unwrap();
    assert!(!paused.pending);
    let manual = scheduled_round(&store, &paused, &[QualityVerdict::Overloaded]).await;
    assert_eq!(
        manual.status, "overloaded",
        "paused evidence must not complete a new manual pair"
    );
    assert_eq!(
        manual.action.as_deref(),
        Some("overload_confirmation_pending")
    );
    db.close().await;
}

#[tokio::test]
async fn quality_live_interrupted_confirmation_restarts_with_fresh_evidence() {
    for enabled in [true, false] {
        let Some(db) = TestDatabase::create("quality_live_confirmation_lease").await else {
            return;
        };
        let store = setup(&db).await;
        let mut cfg = config("acct_quality_a");
        cfg.enabled = enabled;
        cfg.failure_action = QualityFailureAction::DisableScheduling;
        let rule = store
            .save(None, None, cfg, Utc::now(), &context())
            .await
            .unwrap();
        scheduled_round(&store, &rule, &[QualityVerdict::Overloaded]).await;
        let interrupted = store.claim().await.unwrap().unwrap();
        sqlx::query("update quality_rules set lease_until=now()-interval '1 second'")
            .execute(&db.pool)
            .await
            .unwrap();
        let fresh = store
            .claim()
            .await
            .unwrap()
            .expect("interrupted fast confirmation should not wait six hours");
        assert_eq!(
            store
                .detail(&interrupted.run_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "interrupted"
        );
        store
            .finish(
                &interrupted,
                Utc::now(),
                vec![answer(QualityVerdict::Overloaded)],
            )
            .await
            .unwrap();
        store
            .finish(
                &fresh,
                Utc::now() + Duration::hours(6),
                vec![answer(QualityVerdict::Overloaded)],
            )
            .await
            .unwrap();
        assert_eq!(
            store.detail(&fresh.run_id).await.unwrap().unwrap().status,
            "overloaded"
        );
        assert!(super::enabled(&db).await);
        let confirmed = scheduled_round(&store, &rule, &[QualityVerdict::Overloaded]).await;
        assert_eq!(confirmed.status, "incorrect");
        assert_eq!(confirmed.action.as_deref(), Some("scheduling_paused"));
        assert!(!super::enabled(&db).await);
        assert_eq!(store.rules().await.unwrap()[0].config.enabled, enabled);
        db.close().await;
    }
}

#[tokio::test]
async fn quality_live_legacy_restore_survives_template_update_and_monitoring_toggle() {
    let Some(db) = TestDatabase::create("quality_live_legacy_toggle").await else {
        return;
    };
    let store = setup(&db).await;
    let template = super::templates::template(&db).await;
    let mut cfg = config("acct_quality_a");
    cfg.failure_action = QualityFailureAction::ApplyAccountTemplate;
    cfg.failure_template = Some(template);
    cfg.auto_restore = true;
    let rule = store
        .save(None, None, cfg, Utc::now(), &context())
        .await
        .unwrap();
    assert_eq!(
        scheduled_round(&store, &rule, &[QualityVerdict::Incorrect])
            .await
            .action
            .as_deref(),
        Some("template_applied")
    );
    let paused = store
        .set_enabled(&rule.id, rule.revision, false, &context())
        .await
        .unwrap();
    sqlx::query(
        "update account_relogin_templates set revision=2,config=jsonb_set(config,'{weight}','27')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let resumed = store
        .set_enabled(&paused.id, paused.revision, true, &context())
        .await
        .unwrap();
    assert_eq!(
        scheduled_round(&store, &resumed, &[QualityVerdict::Correct])
            .await
            .action
            .as_deref(),
        Some("template_restored")
    );
    let weight: i32 =
        sqlx::query_scalar("select weight::int from provider_accounts where id='acct_quality_a'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(weight, 1);
    db.close().await;
}

#[tokio::test]
async fn quality_live_non_codex_direct_template_stays_idempotent() {
    let Some(db) = TestDatabase::create("quality_live_other_provider").await else {
        return;
    };
    let store = setup(&db).await;
    sqlx::query("update provider_accounts set provider_kind='xai' where id='acct_quality_a'")
        .execute(&db.pool)
        .await
        .unwrap();
    let mut template = super::templates::template(&db).await;
    template.config.request_proxy_source = Some(gateway_core::account::RequestProxySource::Account);
    sqlx::query("update account_relogin_templates set config=$1 where id=$2")
        .bind(serde_json::to_value(&template.config).unwrap())
        .bind(&template.id)
        .execute(&db.pool)
        .await
        .unwrap();
    let rule = super::templates::save(&store, &template, 1).await;
    assert_eq!(
        scheduled_round(&store, &rule, &[QualityVerdict::Incorrect])
            .await
            .action
            .as_deref(),
        Some("template_applied")
    );
    let before: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_quality_a'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        scheduled_round(&store, &rule, &[QualityVerdict::Incorrect])
            .await
            .action
            .as_deref(),
        Some("template_unchanged")
    );
    let after: serde_json::Value =
        sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_quality_a'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    db.close().await;
}
