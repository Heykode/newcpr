use super::*;

async fn account_snapshot(db: &TestDatabase) -> serde_json::Value {
    sqlx::query_scalar("select to_jsonb(a) from provider_accounts a where id='acct_quality_a'")
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn inconclusive_cadence_preserves_evidence_guards_and_existing_remediation() {
    let Some(db) = TestDatabase::create("quality_inconclusive_cadence").await else {
        return;
    };
    let store = setup(&db).await;
    let mut cfg = config("acct_quality_a");
    cfg.detection_mode = QualityDetectionMode::StateProbe;
    cfg.interval_seconds = Some(100);
    cfg.exception_interval_seconds = Some(600);
    cfg.failure_action = QualityFailureAction::DisableScheduling;
    cfg.auto_restore = true;
    let rule = store
        .save(None, None, cfg, Utc::now(), &context())
        .await
        .unwrap();
    let first = store.claim().await.unwrap().unwrap();
    store
        .finish(
            &first,
            Utc::now() + Duration::seconds(100),
            vec![answer(QualityVerdict::Incorrect)],
        )
        .await
        .unwrap();
    assert!(!enabled(&db).await);
    assert!(store.rules().await.unwrap()[0].next_run_at > Utc::now() + Duration::seconds(550));

    // A later unknown/error must retry normally, without declaring recovery or
    // undoing remediation based on the previous definitive incorrect result.
    for verdict in [QualityVerdict::Unknown, QualityVerdict::RequestError] {
        store
            .enqueue(&rule.id, rule.revision, &context())
            .await
            .unwrap();
        let claim = store.claim().await.unwrap().unwrap();
        let before = account_snapshot(&db).await;
        let normal = Utc::now() + Duration::seconds(100);
        store
            .finish(&claim, normal, vec![answer(verdict)])
            .await
            .unwrap();
        let saved = &store.rules().await.unwrap()[0];
        assert_eq!(
            saved.next_run_at.timestamp_millis(),
            normal.timestamp_millis()
        );
        assert_eq!(account_snapshot(&db).await, before);
        assert!(!enabled(&db).await);
        assert_eq!(before["quality_last_definitive_status"], "incorrect");
        assert!(
            store
                .detail(&claim.run_id)
                .await
                .unwrap()
                .unwrap()
                .action
                .is_none()
        );
        assert!(store.claim().await.unwrap().is_none());
    }

    // Editing during a successful, incorrect or overloaded probe still rejects
    // that round's evidence and actions, but must not impose the exception delay.
    for verdict in [
        QualityVerdict::Correct,
        QualityVerdict::Incorrect,
        QualityVerdict::Overloaded,
    ] {
        store
            .enqueue(&rule.id, rule.revision, &context())
            .await
            .unwrap();
        let claim = store.claim().await.unwrap().unwrap();
        sqlx::query("update provider_accounts set enabled=not enabled where id='acct_quality_a'")
            .execute(&db.pool)
            .await
            .unwrap();
        let before = account_snapshot(&db).await;
        let normal = Utc::now() + Duration::seconds(100);
        store
            .finish(&claim, normal, vec![answer(verdict)])
            .await
            .unwrap();
        let saved = &store.rules().await.unwrap()[0];
        let run = store.detail(&claim.run_id).await.unwrap().unwrap();
        assert_eq!(run.status, "unknown");
        assert_eq!(run.action.as_deref(), Some("evidence_invalidated"));
        assert_eq!(
            saved.next_run_at.timestamp_millis(),
            normal.timestamp_millis()
        );
        assert!(!saved.pending);
        assert_eq!(saved.excel_failure_streak, 0);
        assert_eq!(account_snapshot(&db).await, before);
        assert!(store.claim().await.unwrap().is_none());
    }
    db.close().await;
}

#[tokio::test]
async fn inconclusive_cadence_is_shared_by_rule_edits_and_linked_template_updates() {
    let Some(db) = TestDatabase::create("quality_inconclusive_sync").await else {
        return;
    };
    let store = setup(&db).await;
    let mut cfg = config("");
    cfg.interval_seconds = Some(100);
    cfg.exception_interval_seconds = Some(600);
    let template = store
        .save_template(None, None, "Cadence".into(), cfg, &context())
        .await
        .unwrap();
    let target = QualityTemplateTarget {
        account_id: "acct_quality_a".into(),
        rule_id: None,
        revision: None,
    };
    let rule = store
        .apply_template(&template, &target, Utc::now(), &context())
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    store
        .finish(
            &claim,
            Utc::now() + Duration::seconds(100),
            vec![answer(QualityVerdict::Unknown)],
        )
        .await
        .unwrap();
    let normal = Utc::now() + Duration::seconds(100);
    let saved = store
        .save(
            Some(&rule.id),
            Some(rule.revision),
            rule.config.clone(),
            normal,
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(
        saved.next_run_at.timestamp_millis(),
        normal.timestamp_millis()
    );
    assert_eq!(saved.last_status.as_deref(), Some("unknown"));

    let before = account_snapshot(&db).await;
    let mut cfg = template.config.clone();
    cfg.interval_seconds = Some(120);
    cfg.exception_interval_seconds = Some(900);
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
    let synced = &store.rules().await.unwrap()[0];
    assert_eq!(synced.last_status.as_deref(), Some("unknown"));
    assert!(synced.next_run_at >= start + Duration::seconds(120));
    assert!(synced.next_run_at <= Utc::now() + Duration::seconds(120));
    assert_eq!(synced.config.exception_interval_seconds, Some(900));
    assert_eq!(account_snapshot(&db).await, before);
    db.close().await;
}
