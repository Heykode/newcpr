use super::*;
use gateway_admin::{
    model::{
        PageSize,
        accounts::{AccountListQuery, AccountPage, AccountRuntimeSnapshot},
    },
    ports::store::AccountStore,
};

async fn page(db: &TestDatabase, search: Option<&str>, number: u32) -> AccountPage {
    super::super::admin_account_store(&db.pool)
        .list_accounts(
            AccountListQuery {
                page: number,
                page_size: PageSize::new(1).unwrap(),
                provider_kind: None,
                group_filter: None,
                search: search.map(str::to_owned),
                status: None,
                plan_type: None,
                sort: None,
            },
            AccountRuntimeSnapshot::default(),
        )
        .await
        .unwrap()
}

async fn account_facts(db: &TestDatabase) -> serde_json::Value {
    sqlx::query_scalar(
        "select jsonb_agg(to_jsonb(a)-'quality_last_definitive_status' order by id)
         from provider_accounts a",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn codex_quality_summary_retains_failures_until_conclusive_recovery() {
    use QualityVerdict::{Correct, Incorrect, Overloaded, RequestError, Unknown};
    let Some(db) = TestDatabase::create("quality_summary_lifecycle").await else {
        return;
    };
    let store = setup(&db).await;
    sqlx::query("update provider_accounts set enabled=false where id='acct_quality_a'")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "update provider_accounts set quota_access_state='exhausted',
         quota_evidence='usage_limit_reached',quota_access_observed_at=now(),updated_at=now()
         where id='acct_quality_b'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("update provider_accounts set provider_kind='xai' where id='acct_quality_i'")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "update provider_accounts set provider_kind='antigravity' where id='acct_quality_j'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "update provider_accounts set authentication_kind='api_key' where id='acct_quality_k'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before = account_facts(&db).await;
    let baseline = page(&db, None, 1).await.summary;
    assert_eq!(baseline.total, 11);
    assert_eq!(baseline.codex_quality_normal, 8);
    assert_eq!(baseline.disabled, 1);
    assert_eq!(baseline.quota_exhausted, 1);
    let rule = store
        .save(None, None, config("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    for (verdict, expected) in [
        (Incorrect, 7),
        (Unknown, 7),
        (RequestError, 7),
        (Correct, 8),
        (Overloaded, 8),
        (Overloaded, 7),
        (Unknown, 7),
    ] {
        finish_exception_round(&store, &db, &rule.id, verdict).await;
        let summary = page(&db, None, 1).await.summary;
        assert_eq!(summary.codex_quality_normal, expected);
        assert_eq!(summary.normal, baseline.normal);
        assert_eq!(summary.disabled, baseline.disabled);
        assert_eq!(summary.quota_exhausted, baseline.quota_exhausted);
        assert_eq!(account_facts(&db).await, before);
    }
    // Neither pagination/search nor expired diagnostic history changes the count.
    for (search, number) in [(Some("missing-account"), 1), (None, 99)] {
        let result = page(&db, search, number).await;
        assert!(result.items.is_empty());
        assert_eq!(result.summary.codex_quality_normal, 7);
        assert_eq!(result.summary.total, 11);
    }
    sqlx::query("update quality_runs set started_at=now()-interval '8 days'")
        .execute(&db.pool)
        .await
        .unwrap();
    store.cleanup().await.unwrap();
    assert!(store.runs(&rule.id).await.unwrap().is_empty());
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 7);
    let mut edited = rule.config.clone();
    edited.detection_mode = QualityDetectionMode::StateProbe;
    let edited = store
        .save(
            Some(&rule.id),
            Some(rule.revision),
            edited,
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    assert!(edited.last_status.is_none());
    let paused = store
        .set_enabled(&edited.id, edited.revision, false, &context())
        .await
        .unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 7);
    store
        .delete(&paused.id, paused.revision, &context())
        .await
        .unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 7);
    let new_rule = store
        .save(None, None, config("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    finish_exception_round(&store, &db, &new_rule.id, Correct).await;
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 8);
    assert_eq!(account_facts(&db).await, before);
    db.close().await;
}

#[tokio::test]
async fn codex_quality_summary_rejects_invalidated_and_stale_evidence() {
    let Some(db) = TestDatabase::create("quality_summary_fences").await else {
        return;
    };
    let store = setup(&db).await;
    let rule = store
        .save(None, None, config("acct_quality_a"), Utc::now(), &context())
        .await
        .unwrap();
    let stale = store.claim().await.unwrap().unwrap();
    sqlx::query("update provider_accounts set enabled=false where id='acct_quality_a'")
        .execute(&db.pool)
        .await
        .unwrap();
    store
        .finish(&stale, Utc::now(), vec![answer(QualityVerdict::Incorrect)])
        .await
        .unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 11);
    finish_exception_round(&store, &db, &rule.id, QualityVerdict::Incorrect).await;
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 10);
    sqlx::query("update quality_rules set next_run_at=now() where id=$1")
        .bind(&rule.id)
        .execute(&db.pool)
        .await
        .unwrap();
    let invalidated = store.claim().await.unwrap().unwrap();
    sqlx::query("update provider_accounts set upstream_user_id='changed-identity' where id='acct_quality_a'")
        .execute(&db.pool).await.unwrap();
    store
        .finish(
            &invalidated,
            Utc::now(),
            vec![answer(QualityVerdict::Correct)],
        )
        .await
        .unwrap();
    store
        .finish(&stale, Utc::now(), vec![answer(QualityVerdict::Correct)])
        .await
        .unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 10);
    let pending = store.claim().await.unwrap().unwrap();
    let edited = store
        .save(
            Some(&rule.id),
            Some(rule.revision),
            rule.config,
            Utc::now(),
            &context(),
        )
        .await
        .unwrap();
    store
        .finish(&pending, Utc::now(), vec![answer(QualityVerdict::Correct)])
        .await
        .unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 10);
    finish_exception_round(&store, &db, &edited.id, QualityVerdict::Correct).await;
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 11);
    db.close().await;
}

#[tokio::test]
async fn codex_quality_summary_upgrade_uses_only_existing_conclusive_evidence() {
    let old = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|m| m.version < 115)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    let Some(db) = TestDatabase::create_with_migrator("quality_summary_upgrade", &old).await else {
        return;
    };
    let store = setup(&db).await;
    for (suffix, latest, history) in [
        ('a', "unknown", vec!["incorrect", "unknown"]),
        (
            'b',
            "request_error",
            vec!["incorrect", "correct", "unknown"],
        ),
        ('c', "incorrect", vec![]),
        ('d', "correct", vec!["incorrect"]),
        ('e', "overloaded", vec!["overloaded", "unknown"]),
    ] {
        let id = format!("acct_quality_{suffix}");
        let rule = store
            .save(None, None, config(&id), Utc::now(), &context())
            .await
            .unwrap();
        sqlx::query("update quality_rules set last_status=$2 where id=$1")
            .bind(&rule.id)
            .bind(latest)
            .execute(&db.pool)
            .await
            .unwrap();
        for (index, status) in history.iter().enumerate() {
            sqlx::query("insert into quality_runs(id,rule_id,rule_revision,account_id,model,config,status,started_at,finished_at)
                values($1,$2,1,$3,'fixture-model','{}',$4,now()+make_interval(secs=>$5),now())")
                .bind(format!("history-{suffix}-{index}")).bind(&rule.id).bind(&id).bind(status)
                .bind(f64::from(u32::try_from(index).unwrap())).execute(&db.pool).await.unwrap();
        }
    }
    let before: serde_json::Value =
        sqlx::query_scalar("select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    // Compare the exact migration under test before unrelated later schema additions.
    let target = sqlx::migrate::Migrator {
        migrations: super::super::TEST_MIGRATOR
            .iter()
            .filter(|migration| migration.version <= 115)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    target.run(&db.pool).await.unwrap();
    target.run(&db.pool).await.unwrap();
    for (suffix, expected) in [
        ('a', Some("incorrect")),
        ('b', Some("correct")),
        ('c', Some("incorrect")),
        ('d', Some("correct")),
        ('e', None),
        ('f', None),
    ] {
        let status: Option<String> = sqlx::query_scalar(
            "select quality_last_definitive_status from provider_accounts where id=$1",
        )
        .bind(format!("acct_quality_{suffix}"))
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(status.as_deref(), expected);
    }
    assert_eq!(account_facts(&db).await, before);
    super::super::TEST_MIGRATOR.run(&db.pool).await.unwrap();
    assert_eq!(page(&db, None, 1).await.summary.codex_quality_normal, 9);
    db.close().await;
}
