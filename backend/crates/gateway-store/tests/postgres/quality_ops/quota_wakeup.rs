use super::*;
use gateway_core::account::{
    CredentialRevision, OpaqueProviderData, ProviderAccountId, QuotaEvidence, QuotaObservation,
    QuotaState,
};
use gateway_store::{
    Revision,
    postgres::{PgProviderAccountRepository, ProviderAccountRepository},
};

const ACCOUNT: &str = "acct_quality_a";

async fn prepared(
    db: &TestDatabase,
) -> (PgQualityOpsStore, PgProviderAccountRepository, QualityRule) {
    let store = setup(db).await;
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    let mut config = config(ACCOUNT);
    config.interval_seconds = Some(30);
    config.exception_interval_seconds = Some(600);
    let rule = store
        .save(None, None, config, Utc::now(), &context())
        .await
        .unwrap();
    let first = store.claim().await.unwrap().unwrap();
    finish(&store, &first, QualityVerdict::Correct).await;
    assert!(store.claim().await.unwrap().is_none());
    (store, repository, rule)
}

async fn finish(store: &PgQualityOpsStore, claim: &QualityClaim, verdict: QualityVerdict) {
    store
        .finish(
            claim,
            Utc::now() + Duration::seconds(30),
            vec![answer(verdict)],
        )
        .await
        .unwrap();
}

async fn access(repository: &PgProviderAccountRepository, state: QuotaState) -> bool {
    repository
        .apply_provider_quota_access(ACCOUNT, Revision::new(1).unwrap(), state)
        .await
        .unwrap()
}

fn exhausted(at: DateTime<Utc>) -> QuotaState {
    QuotaState::exhausted(
        QuotaEvidence::UsageLimitReached,
        at.into(),
        Some((at + Duration::hours(1)).into()),
    )
}

async fn document(
    repository: &PgProviderAccountRepository,
    observed: DateTime<Utc>,
    state: QuotaState,
) -> bool {
    repository
        .compare_and_swap_provider_quota(QuotaObservation {
            account_id: ProviderAccountId::new(ACCOUNT).unwrap(),
            expected_revision: CredentialRevision::new(1).unwrap(),
            quota: OpaqueProviderData::new(serde_json::Map::new()),
            observed_at: observed.into(),
            state,
            plan_type: None,
            quota_pause: None,
            merge_base: None,
        })
        .await
        .unwrap()
}

async fn event_at(db: &TestDatabase) -> Option<DateTime<Utc>> {
    sqlx::query_scalar("select quality_quota_recovered_at from provider_accounts where id=$1")
        .bind(ACCOUNT)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn quality_wakeup_quota_recovery_uses_both_writers_and_retains_cadence() {
    let Some(db) = TestDatabase::create("quality_wakeup_recovery").await else {
        return;
    };
    let (store, repository, _) = prepared(&db).await;
    for snapshot_writer in [false, true] {
        let at = Utc::now();
        assert!(access(&repository, exhausted(at)).await);
        assert!(
            store.claim().await.unwrap().is_none(),
            "exhaustion is not a recovery trigger"
        );
        let recovered = Utc::now();
        if snapshot_writer {
            assert!(
                document(
                    &repository,
                    recovered,
                    QuotaState::allowed(recovered.into())
                )
                .await
            );
        } else {
            assert!(access(&repository, QuotaState::allowed(recovered.into())).await);
        }
        let claim = store
            .claim()
            .await
            .unwrap()
            .expect("quota recovery must bypass the interval");
        assert!(
            store.claim().await.unwrap().is_none(),
            "no overlapping check"
        );
        finish(&store, &claim, QualityVerdict::Incorrect).await;
        let rule = &store.rules().await.unwrap()[0];
        assert!(
            rule.next_run_at > Utc::now() + Duration::seconds(550),
            "quality remains abnormal"
        );
        assert!(
            store.claim().await.unwrap().is_none(),
            "recovery event consumed only once"
        );
        let marker = event_at(&db).await;
        let repeated = Utc::now();
        assert!(document(&repository, repeated, QuotaState::allowed(repeated.into())).await);
        assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
        assert_eq!(
            marker,
            event_at(&db).await,
            "ordinary allowed observations are not new recoveries"
        );
        assert!(store.claim().await.unwrap().is_none());
    }
    // A fresh recovery followed by a normal check switches back to the normal interval.
    assert!(access(&repository, exhausted(Utc::now())).await);
    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    let claim = store.claim().await.unwrap().unwrap();
    finish(&store, &claim, QualityVerdict::Correct).await;
    assert!(store.rules().await.unwrap()[0].next_run_at < Utc::now() + Duration::seconds(60));
    assert!(store.claim().await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_recovered_unknown_uses_normal_cadence_and_keeps_overload_confirmation() {
    let Some(db) = TestDatabase::create("quality_wakeup_unknown").await else {
        return;
    };
    let (store, repository, rule) = prepared(&db).await;
    assert!(access(&repository, exhausted(Utc::now())).await);
    store
        .enqueue(&rule.id, rule.revision, &context())
        .await
        .unwrap();
    let claim = store.claim().await.unwrap().unwrap();
    finish(&store, &claim, QualityVerdict::Unknown).await;
    assert!(store.rules().await.unwrap()[0].next_run_at > Utc::now() + Duration::seconds(550));

    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    let recovered = store
        .claim()
        .await
        .unwrap()
        .expect("recovery must not wait for the exception interval");
    finish(&store, &recovered, QualityVerdict::Unknown).await;
    assert!(store.rules().await.unwrap()[0].next_run_at < Utc::now() + Duration::seconds(60));
    assert!(
        store.claim().await.unwrap().is_none(),
        "same recovery must not spin on unknown results"
    );

    store
        .enqueue(&rule.id, rule.revision, &context())
        .await
        .unwrap();
    let first = store.claim().await.unwrap().unwrap();
    finish(&store, &first, QualityVerdict::Overloaded).await;
    assert_eq!(
        store.rules().await.unwrap()[0].last_status.as_deref(),
        Some("overloaded")
    );
    let confirmation = store
        .claim()
        .await
        .unwrap()
        .expect("explicit overload still confirms immediately");
    finish(&store, &confirmation, QualityVerdict::Overloaded).await;
    let confirmed = &store.rules().await.unwrap()[0];
    assert_eq!(confirmed.last_status.as_deref(), Some("incorrect"));
    assert!(confirmed.next_run_at > Utc::now() + Duration::seconds(550));
    assert!(store.claim().await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_rejects_stale_quota_and_does_not_wait_on_rule_lock() {
    let Some(db) = TestDatabase::create("quality_wakeup_fences").await else {
        return;
    };
    let (store, repository, rule) = prepared(&db).await;
    let at = Utc::now();
    assert!(access(&repository, exhausted(at)).await);
    assert!(
        !access(
            &repository,
            QuotaState::allowed((at - Duration::seconds(1)).into())
        )
        .await
    );
    // The document can be newer while its independent access observation is stale.
    assert!(
        document(
            &repository,
            at + Duration::seconds(1),
            QuotaState::allowed((at - Duration::seconds(1)).into())
        )
        .await
    );
    assert_eq!(event_at(&db).await, None);
    assert!(store.claim().await.unwrap().is_none());
    assert!(
        !document(
            &repository,
            at,
            QuotaState::allowed((at + Duration::seconds(2)).into())
        )
        .await
    );
    assert_eq!(
        event_at(&db).await,
        None,
        "rejected document cannot record recovery"
    );
    assert!(
        !repository
            .apply_provider_quota_access(
                ACCOUNT,
                Revision::new(2).unwrap(),
                QuotaState::allowed(Utc::now().into())
            )
            .await
            .unwrap()
    );
    let mut lock = db.pool.begin().await.unwrap();
    sqlx::query("select id from quality_rules where id=$1 for update")
        .bind(&rule.id)
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        access(&repository, QuotaState::allowed(Utc::now().into())),
    )
    .await
    .expect("quota writer must not acquire a quality rule lock");
    lock.rollback().await.unwrap();
    let claim = store
        .claim()
        .await
        .unwrap()
        .expect("event survives until the rule is available");
    finish(&store, &claim, QualityVerdict::Correct).await;
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_deadlines_deduplicate_across_restart_and_history_cleanup() {
    let Some(db) = TestDatabase::create("quality_wakeup_deadlines").await else {
        return;
    };
    let (store, repository, rule) = prepared(&db).await;
    let future = Utc::now() + Duration::hours(1);
    assert!(
        access(
            &repository,
            QuotaState::exhausted(
                QuotaEvidence::UsageLimitReached,
                Utc::now().into(),
                Some(future.into())
            )
        )
        .await
    );
    assert!(
        store.claim().await.unwrap().is_none(),
        "a future deadline does not trigger early"
    );
    for deadline in [false, true] {
        // Move only the test rule's last-check cursor back. No sleeps or clock changes.
        sqlx::query("update quality_rules set quota_probe_checked_at=now()-interval '2 minutes' where id=$1")
            .bind(&rule.id).execute(&db.pool).await.unwrap();
        sqlx::query("update provider_accounts set quota_reset_at=case when $1 then null else now()-interval '1 minute' end,
            quota_exhaustion_deadline=case when $1 then now()-interval '1 minute' else now()+interval '1 hour' end where id=$2")
            .bind(deadline).bind(ACCOUNT).execute(&db.pool).await.unwrap();
        let (first, second) = tokio::join!(store.claim(), store.claim());
        let claims: Vec<_> = [first.unwrap(), second.unwrap()]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(
            claims.len(),
            1,
            "one reset cannot create overlapping checks"
        );
        finish(&store, &claims[0], QualityVerdict::RequestError).await;
        let next = store.rules().await.unwrap()[0].next_run_at;
        if deadline {
            assert!(next < Utc::now() + Duration::seconds(60));
        } else {
            assert!(next > Utc::now() + Duration::seconds(550));
        }
        assert!(
            store.claim().await.unwrap().is_none(),
            "old reset must not bypass cadence again"
        );
        sqlx::query("delete from quality_runs where rule_id=$1")
            .bind(&rule.id)
            .execute(&db.pool)
            .await
            .unwrap();
        let restarted = PgQualityOpsStore::new(db.pool.clone());
        assert!(
            restarted.claim().await.unwrap().is_none(),
            "dedupe does not rely on process memory or run history"
        );
    }
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_preserves_recovery_during_running_check_and_honors_pause() {
    let Some(db) = TestDatabase::create("quality_wakeup_inflight").await else {
        return;
    };
    let (store, repository, rule) = prepared(&db).await;
    store
        .enqueue(&rule.id, rule.revision, &context())
        .await
        .unwrap();
    let running = store.claim().await.unwrap().unwrap();
    assert!(access(&repository, exhausted(Utc::now())).await);
    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    assert!(store.claim().await.unwrap().is_none());
    finish(&store, &running, QualityVerdict::Unknown).await;
    let fresh = store
        .claim()
        .await
        .unwrap()
        .expect("older in-flight check cannot consume a later recovery");
    finish(&store, &fresh, QualityVerdict::Correct).await;
    assert!(store.claim().await.unwrap().is_none());
    let paused = store
        .set_enabled(&rule.id, rule.revision, false, &context())
        .await
        .unwrap();
    assert!(access(&repository, exhausted(Utc::now())).await);
    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    assert!(
        store.claim().await.unwrap().is_none(),
        "disabled monitoring stays disabled"
    );
    assert!(!store.rules().await.unwrap()[0].pending);
    let enabled = store
        .set_enabled(&paused.id, paused.revision, true, &context())
        .await
        .unwrap();
    let fresh = store.claim().await.unwrap().unwrap();
    finish(&store, &fresh, QualityVerdict::Correct).await;
    // An interrupted run does not consume the event. A resumed worker retries once.
    assert!(access(&repository, exhausted(Utc::now())).await);
    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    let interrupted = store.claim().await.unwrap().unwrap();
    sqlx::query("update quality_rules set lease_until=now()-interval '1 second' where id=$1")
        .bind(&enabled.id)
        .execute(&db.pool)
        .await
        .unwrap();
    let retried = store.claim().await.unwrap().unwrap();
    assert_ne!(interrupted.run_id, retried.run_id);
    finish(&store, &interrupted, QualityVerdict::Correct).await;
    assert!(
        store.rules().await.unwrap()[0].running,
        "stale finish cannot steal the new lease"
    );
    finish(&store, &retried, QualityVerdict::Correct).await;
    assert!(store.claim().await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_lock_wait_does_not_repeat_a_consumed_recovery() {
    let Some(db) = TestDatabase::create("quality_wakeup_lock").await else {
        return;
    };
    let (store, repository, _) = prepared(&db).await;
    assert!(access(&repository, exhausted(Utc::now())).await);
    // Hold configuration from the separate admin pool so the quota writer can
    // still use a connection while claim waits inside its already-open transaction.
    let mut blocker = db.admin.begin().await.unwrap();
    sqlx::query("select set_config('search_path',$1,true)")
        .bind(&db.schema)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let blocker_pid: i32 = sqlx::query_scalar("select pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("select id from runtime_settings where id=1 for update")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let waiting_store = PgQualityOpsStore::new(db.pool.clone());
    let waiting = tokio::spawn(async move { waiting_store.claim().await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "select exists(select 1 from pg_stat_activity where $1=any(pg_blocking_pids(pid)))",
            )
            .bind(blocker_pid)
            .fetch_one(&db.pool)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("claim must be waiting for the configuration lock");
    assert!(access(&repository, QuotaState::allowed(Utc::now().into())).await);
    blocker.rollback().await.unwrap();
    let claim = waiting.await.unwrap().unwrap().unwrap();
    finish(&store, &claim, QualityVerdict::Correct).await;
    assert!(
        store.claim().await.unwrap().is_none(),
        "a check started after recovery must consume it despite an earlier lock wait"
    );
    db.close().await;
}

#[tokio::test]
async fn quality_wakeup_upgrade_preserves_existing_accounts_and_rules() {
    let Some(db) = TestDatabase::create("quality_wakeup_upgrade").await else {
        return;
    };
    let (_, _, _) = prepared(&db).await;
    sqlx::raw_sql("alter table provider_accounts drop column quality_quota_recovered_at; alter table quality_rules drop column quota_probe_checked_at;")
        .execute(&db.pool).await.unwrap();
    let before: (serde_json::Value, serde_json::Value) = sqlx::query_as("select (select jsonb_agg(to_jsonb(a) order by id) from provider_accounts a), (select jsonb_agg(to_jsonb(q) order by id) from quality_rules q)")
        .fetch_one(&db.pool).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0116_quality_quota_recheck.sql"
    ))
    .execute(&db.pool)
    .await
    .unwrap();
    let after: (serde_json::Value, serde_json::Value) = sqlx::query_as("select (select jsonb_agg(to_jsonb(a)-'quality_quota_recovered_at' order by id) from provider_accounts a), (select jsonb_agg(to_jsonb(q)-'quota_probe_checked_at' order by id) from quality_rules q)")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(before, after);
    let empty_cursors: (bool, bool) = sqlx::query_as(
        "select (select bool_and(quality_quota_recovered_at is null) from provider_accounts),
                (select bool_and(quota_probe_checked_at is null) from quality_rules)",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(empty_cursors, (true, true));
    db.close().await;
}
