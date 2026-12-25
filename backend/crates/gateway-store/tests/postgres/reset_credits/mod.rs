use super::TestDatabase;
use chrono::{Duration, Utc};
use gateway_admin::{
    model::{
        MutationActor, MutationContext,
        provider_credentials::{
            ConsumeProviderResetCredit, ProviderResetCredit, ProviderResetCreditResult,
        },
        reset_credits::*,
    },
    ports::reset_credits::ResetCreditsStore,
};
use gateway_core::account::ProviderAccountId;
use gateway_store::postgres::PgResetCreditsStore;
use uuid::Uuid;

#[tokio::test]
async fn reset_history_pages_all_confirmed_batches_and_searches_literal_account_fields() {
    let Some(db) = TestDatabase::create("reset_history").await else {
        return;
    };
    seed(&db).await;
    let store = PgResetCreditsStore(db.pool.clone());
    sqlx::query("update provider_accounts set custom_name='100%_fixture' where id='acct_reset_1'")
        .execute(&db.pool)
        .await
        .unwrap();
    for n in 0..35 {
        let mut value = batch(1);
        value.confirmed = true;
        value.created_at = Utc::now() - Duration::seconds(40 - n);
        value.items[0].status = ResetItemStatus::Succeeded;
        store.save_preview(value).await.unwrap();
    }
    store.save_preview(batch(1)).await.unwrap();
    let first = store
        .history(ResetHistoryQuery {
            page: 1,
            search: "%_".into(),
            before: None,
        })
        .await
        .unwrap();
    assert_eq!(first.items.len(), 10);
    assert!(first.has_more);
    assert_eq!(first.account_names["acct_reset_1"], "100%_fixture");
    assert_eq!(
        first.account_emails["acct_reset_1"],
        "reset-1@example.invalid"
    );
    let mut added = batch(1);
    added.confirmed = true;
    store.save_preview(added).await.unwrap();
    let mut ids: std::collections::BTreeSet<_> = first.items.iter().map(|batch| batch.id).collect();
    for page in 2..=4 {
        let next = store
            .history(ResetHistoryQuery {
                page,
                search: "".into(),
                before: Some(first.before),
            })
            .await
            .unwrap();
        assert_eq!(next.has_more, page < 4);
        for batch in next.items {
            assert!(ids.insert(batch.id));
        }
    }
    assert_eq!(ids.len(), 35);
    assert!(
        store
            .history(ResetHistoryQuery {
                page: 1,
                search: "missing".into(),
                before: None
            })
            .await
            .unwrap()
            .items
            .is_empty()
    );
    sqlx::query("delete from provider_accounts where id='acct_reset_1'")
        .execute(&db.pool)
        .await
        .unwrap();
    let deleted = store
        .history(ResetHistoryQuery {
            page: 1,
            search: "acct_reset_1".into(),
            before: None,
        })
        .await
        .unwrap();
    assert_eq!(deleted.items.len(), 10);
    assert!(deleted.account_names.is_empty());
    assert!(deleted.account_emails.is_empty());
    db.close().await;
}

fn context() -> MutationContext {
    MutationContext {
        actor: MutationActor::System,
        request_id: "reset-fixture".into(),
    }
}
async fn seed(db: &TestDatabase) {
    sqlx::query("insert into provider_accounts (
        id,provider_kind,name,upstream_user_id,authentication_kind,provider_credentials_json,
        has_refresh_token,credential_observed_at,created_at,updated_at)
        select 'acct_reset_'||n,'openai','Fixture','fixture-user-'||n,'oauth','{}',false,now(),now(),now()
        from generate_series(1,5) n").execute(&db.pool).await.unwrap();
    sqlx::query("update provider_accounts set email='reset-'||substring(id from '[0-9]+')||'@example.invalid' where id like 'acct_reset_%'")
        .execute(&db.pool).await.unwrap();
}
fn command(card: &str) -> ConsumeProviderResetCredit {
    ConsumeProviderResetCredit {
        account_id: ProviderAccountId::new("acct_reset_1").unwrap(),
        credit_id: Some(card.into()),
        redeem_request_id: Uuid::new_v4(),
    }
}
fn batch(count: usize) -> ResetBatch {
    ResetBatch {
        id: Uuid::new_v4(),
        created_at: Utc::now(),
        confirmed: false,
        reset_type: None,
        context: None,
        items: (1..=count)
            .map(|n| ResetBatchItem {
                account_id: format!("acct_reset_{n}"),
                available_count: Some(2),
                credit: Some(ProviderResetCredit {
                    id: format!("card-{n}"),
                    status: Some("available".into()),
                    title: None,
                    expires_at: Some(Utc::now() + Duration::hours(1)),
                    reset_type: Some("codex".into()),
                }),
                redeem_request_id: Uuid::new_v4(),
                status: ResetItemStatus::Ready,
                message: String::new(),
                updated_at: Utc::now(),
                claim_id: None,
                retry: false,
            })
            .collect(),
    }
}

#[tokio::test]
async fn reset_credits_durable_fence_replays_result_and_never_uses_next_card() {
    let Some(db) = TestDatabase::create("reset_fence").await else {
        return;
    };
    seed(&db).await;
    let a = PgResetCreditsStore(db.pool.clone());
    let b = PgResetCreditsStore(db.pool.clone());
    let cmd = command("soon");
    let ctx = context();
    let (first, duplicate) = tokio::join!(a.begin_consume(&cmd, &ctx), b.begin_consume(&cmd, &ctx));
    assert_eq!(
        usize::from(first.is_ok()) + usize::from(duplicate.is_ok()),
        1
    );
    let permit = first.or(duplicate).unwrap();
    let ResetConsumePermit::Execute(claim) = permit else {
        panic!("must acquire once")
    };
    assert!(a.begin_consume(&command("later"), &ctx).await.is_err());
    a.finish_consume(&cmd, claim, None).await.unwrap();
    let inventory = b.inventories(&["acct_reset_1".into()]).await.unwrap();
    assert_eq!(
        inventory[0].pending.as_ref().unwrap().redeem_request_id,
        cmd.redeem_request_id
    );
    assert!(
        b.begin_consume(&cmd, &ctx).await.is_err(),
        "protect still-running upstream attempt"
    );
    sqlx::query("update account_reset_consumptions set updated_at=now()-interval '181 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        b.begin_consume(&command("later"), &ctx).await.is_err(),
        "unknown result blocks new ID after restart too"
    );
    let ResetConsumePermit::Execute(retry_claim) = b.begin_consume(&cmd, &ctx).await.unwrap()
    else {
        panic!("original retry")
    };
    let success = ProviderResetCreditResult {
        code: "reset".into(),
        credit: None,
    };
    a.finish_consume(&cmd, claim, Some(&success)).await.unwrap();
    assert!(
        b.begin_consume(&cmd, &ctx).await.is_err(),
        "stale claimant cannot finish a new attempt"
    );
    b.finish_consume(&cmd, retry_claim, Some(&success))
        .await
        .unwrap();
    assert!(matches!(
        a.begin_consume(&cmd, &ctx).await.unwrap(),
        ResetConsumePermit::Completed(_)
    ));
    assert!(
        a.begin_consume(&command("soon"), &ctx).await.is_err(),
        "same card cannot be consumed with a new ID"
    );
    let mut changed = cmd.clone();
    changed.credit_id = Some("later".into());
    assert!(a.begin_consume(&changed, &ctx).await.is_err());
    db.close().await;
}

#[tokio::test]
async fn reset_credits_confirmation_is_idempotent_and_global_worker_cap_is_three() {
    let Some(db) = TestDatabase::create("reset_batch").await else {
        return;
    };
    seed(&db).await;
    let a = PgResetCreditsStore(db.pool.clone());
    let b = PgResetCreditsStore(db.pool.clone());
    let preview = a.save_preview(batch(5)).await.unwrap();
    assert!(a.claim().await.unwrap().is_none(), "preview cannot consume");
    let confirmed = a.confirm(preview.id, &context()).await.unwrap();
    assert_eq!(confirmed.items.len(), 5);
    assert_eq!(
        a.confirm(preview.id, &context()).await.unwrap().items[0].redeem_request_id,
        confirmed.items[0].redeem_request_id
    );
    let first = a.claim().await.unwrap().unwrap();
    assert!(b.claim().await.unwrap().is_some());
    assert!(a.claim().await.unwrap().is_some());
    assert!(b.claim().await.unwrap().is_none());
    let mut item = first.1;
    item.status = ResetItemStatus::Succeeded;
    a.finish_item(first.0.id, item).await.unwrap();
    assert!(b.claim().await.unwrap().is_some());
    assert_eq!(a.batches().await.unwrap().len(), 1);
    let result = a.confirm(preview.id, &context()).await.unwrap();
    assert_eq!(
        result.items[0].status,
        ResetItemStatus::Succeeded,
        "duplicate confirmation cannot reset progress"
    );
    db.close().await;
}

#[tokio::test]
async fn reset_credits_expired_claims_become_unknown_not_automatically_replayed() {
    let Some(db) = TestDatabase::create("reset_crash").await else {
        return;
    };
    seed(&db).await;
    let store = PgResetCreditsStore(db.pool.clone());
    let preview = store.save_preview(batch(1)).await.unwrap();
    store.confirm(preview.id, &context()).await.unwrap();
    let (_, mut item) = store.claim().await.unwrap().unwrap();
    item.updated_at = Utc::now() - Duration::seconds(181);
    let mut persisted = store.batches().await.unwrap().remove(0);
    persisted.items[0] = item.clone();
    sqlx::query("update account_reset_batches set document=$2 where id=$1")
        .bind(preview.id)
        .bind(serde_json::to_value(persisted).unwrap())
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        store.batches().await.unwrap()[0].items[0].status,
        ResetItemStatus::Unknown
    );
    store
        .retry(preview.id, "acct_reset_1", &context())
        .await
        .unwrap();
    let (_, retried) = store.claim().await.unwrap().unwrap();
    assert_eq!(retried.redeem_request_id, item.redeem_request_id);
    assert_eq!(retried.credit, item.credit);
    assert!(retried.retry);
    db.close().await;
}

#[tokio::test]
async fn reset_credits_preview_and_original_retry_are_fenced_against_identity_changes() {
    let Some(db) = TestDatabase::create("reset_identity").await else {
        return;
    };
    seed(&db).await;
    let store = PgResetCreditsStore(db.pool.clone());
    let preview = store.save_preview(batch(1)).await.unwrap();
    let cmd = command("soon");
    let ResetConsumePermit::Execute(claim) = store.begin_consume(&cmd, &context()).await.unwrap()
    else {
        panic!()
    };
    store.finish_consume(&cmd, claim, None).await.unwrap();
    sqlx::query(
        "update provider_accounts set upstream_user_id='different-fixture' where id='acct_reset_1'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("update account_reset_consumptions set updated_at=now()-interval '181 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(store.begin_consume(&cmd, &context()).await.is_err());
    store.confirm(preview.id, &context()).await.unwrap();
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        store.batches().await.unwrap()[0].items[0].status,
        ResetItemStatus::Skipped
    );
    db.close().await;
}

async fn auto_setup(db: &TestDatabase) -> PgResetCreditsStore {
    seed(db).await;
    let store = PgResetCreditsStore(db.pool.clone());
    let default = store.auto_policy("acct_reset_1").await.unwrap();
    assert!(!default.config.enabled);
    assert_eq!(default.revision, 0);
    assert!(store.claim_auto_check().await.unwrap().is_none());
    let policy = store
        .save_auto_policy(
            "acct_reset_1",
            0,
            AutoResetConfig {
                enabled: true,
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(policy.revision, 1);
    assert!(
        store
            .save_auto_policy("acct_reset_1", 0, policy.config, &context())
            .await
            .is_err()
    );
    store
}

fn evidence(check: &AutoResetCheck) -> AutoResetObservation {
    AutoResetObservation {
        weekly_recovered: false,
        started_at: Utc::now().max(check.started_at),
        observed_at: Utc::now().max(check.started_at),
        triggered: vec![AutoResetWindow {
            seconds: 18_000,
            reset_at: Utc::now() + Duration::hours(1),
        }],
        all_below: false,
        expiry_triggered: false,
        inventory: None,
        weekly_condition_met: true,
    }
}
async fn enqueue_auto(
    store: &PgResetCreditsStore,
    check: &AutoResetCheck,
    observation: AutoResetObservation,
) {
    store
        .finish_auto_check(
            check,
            Some(observation),
            batch(1).items[0].credit.clone(),
            "fixture",
        )
        .await
        .unwrap();
}
async fn due(db: &TestDatabase) {
    sqlx::query("update account_auto_reset_policies set next_check_at=now()-interval '1 second'")
        .execute(&db.pool)
        .await
        .unwrap();
}
fn automatic_command(item: &ResetBatchItem) -> ConsumeProviderResetCredit {
    ConsumeProviderResetCredit {
        account_id: ProviderAccountId::new(item.account_id.clone()).unwrap(),
        credit_id: item.credit.as_ref().map(|credit| credit.id.clone()),
        redeem_request_id: item.redeem_request_id,
    }
}

async fn set_account_enabled(db: &TestDatabase, enabled: bool) {
    sqlx::query("update provider_accounts set enabled=$1 where id='acct_reset_1'")
        .bind(enabled)
        .execute(&db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn paused_account_keeps_policy_without_scanning_or_queueing() {
    let Some(db) = TestDatabase::create("auto_pause_scan").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let id = "acct_reset_1";
    set_account_enabled(&db, false).await;
    let config = AutoResetConfig {
        enabled: true,
        expiry_enabled: true,
        ..Default::default()
    };
    store
        .save_auto_policy(id, 1, config.clone(), &context())
        .await
        .unwrap();
    assert!(store.claim_auto_check().await.unwrap().is_none());
    set_account_enabled(&db, true).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    set_account_enabled(&db, false).await;
    enqueue_auto(&store, &check, evidence(&check)).await;
    assert!(store.batches().await.unwrap().is_empty());
    assert_eq!(store.auto_policy(id).await.unwrap().config, config);
    set_account_enabled(&db, true).await;
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut observed = evidence(&check);
    observed.triggered.clear();
    observed.inventory = Some(AutoResetInventory {
        checked_at: Utc::now(),
        credit: batch(1).items[0].credit.clone(),
    });
    store
        .finish_auto_check(&check, Some(observed), None, "plan")
        .await
        .unwrap();
    assert!(
        store
            .auto_policy(id)
            .await
            .unwrap()
            .next_consume_at
            .is_some()
    );
    set_account_enabled(&db, false).await;
    assert!(
        store
            .auto_policy(id)
            .await
            .unwrap()
            .next_consume_at
            .is_none()
    );
    assert!(matches!(
        store
            .begin_consume(&command("manual"), &context())
            .await
            .unwrap(),
        ResetConsumePermit::Execute(_)
    ));
    db.close().await;
}

#[tokio::test]
async fn paused_account_blocks_queued_and_claimed_auto_work() {
    let Some(db) = TestDatabase::create("auto_pause_send").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    set_account_enabled(&db, false).await;
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        store.batches().await.unwrap()[0].items[0].status,
        ResetItemStatus::Skipped
    );
    set_account_enabled(&db, true).await;
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    let (_, item) = store.claim().await.unwrap().unwrap();
    set_account_enabled(&db, false).await;
    assert!(store.auto_execution(item.redeem_request_id).await.is_err());
    assert!(
        store
            .begin_consume(&automatic_command(&item), &context())
            .await
            .is_err()
    );
    db.close().await;
}

#[tokio::test]
async fn automatic_policy_and_check_leases_are_durable_and_identity_bound() {
    let Some(db) = TestDatabase::create("auto_policy").await else {
        return;
    };
    let a = auto_setup(&db).await;
    let b = PgResetCreditsStore(db.pool.clone());
    let (first, second) = tokio::join!(a.claim_auto_check(), b.claim_auto_check());
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(
        usize::from(first.is_some()) + usize::from(second.is_some()),
        1
    );
    let check = first.or(second).unwrap();
    sqlx::query(
        "update provider_accounts set credential_observed_at=now(),updated_at=now() where id='acct_reset_1'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        a.auto_policy("acct_reset_1").await.unwrap().config.enabled,
        "token rotation preserves authorization"
    );
    sqlx::query(
        "update provider_accounts set upstream_user_id='new-identity' where id='acct_reset_1'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(!b.auto_policy("acct_reset_1").await.unwrap().config.enabled);
    enqueue_auto(&a, &check, evidence(&check)).await;
    assert!(a.batches().await.unwrap().is_empty());
    due(&db).await;
    assert!(a.claim_auto_check().await.unwrap().is_none());
    sqlx::query("update provider_accounts set responses_upstream='excel' where id='acct_reset_1'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        a.save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                ..Default::default()
            },
            &context()
        )
        .await
        .is_err()
    );
    db.close().await;
}

#[tokio::test]
async fn automatic_and_manual_consumption_share_admission_and_stale_observation_fences() {
    let Some(db) = TestDatabase::create("auto_manual").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let observation = evidence(&check);
    enqueue_auto(&store, &check, observation.clone()).await;
    let (batch, item) = store.claim().await.unwrap().unwrap();
    assert!(matches!(
        batch.context.unwrap().actor,
        MutationActor::System
    ));
    assert!(
        store
            .auto_execution(item.redeem_request_id)
            .await
            .unwrap()
            .is_some()
    );
    let manual = command("manual-card");
    let ResetConsumePermit::Execute(claim) =
        store.begin_consume(&manual, &context()).await.unwrap()
    else {
        panic!()
    };
    let success = ProviderResetCreditResult {
        code: "reset".into(),
        credit: None,
    };
    store
        .finish_consume(&manual, claim, Some(&success))
        .await
        .unwrap();
    assert!(
        store
            .begin_consume(&automatic_command(&item), &context())
            .await
            .is_err(),
        "a completed manual reset invalidates earlier automatic evidence"
    );
    assert!(store.auto_execution(item.redeem_request_id).await.is_err());
    db.close().await;
}

#[tokio::test]
async fn automatic_unknown_result_blocks_new_card_and_only_explicit_original_can_continue() {
    let Some(db) = TestDatabase::create("auto_unknown").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    let (batch, mut item) = store.claim().await.unwrap().unwrap();
    let cmd = automatic_command(&item);
    let ResetConsumePermit::Execute(claim) = store.begin_consume(&cmd, &context()).await.unwrap()
    else {
        panic!()
    };
    store.finish_consume(&cmd, claim, None).await.unwrap();
    item.status = ResetItemStatus::Unknown;
    store.finish_item(batch.id, item.clone()).await.unwrap();
    due(&db).await;
    assert!(store.claim_auto_check().await.unwrap().is_none());
    assert!(
        store
            .begin_consume(&command("another-card"), &context())
            .await
            .is_err()
    );
    store
        .save_auto_policy("acct_reset_1", 1, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    sqlx::query("update account_reset_consumptions set updated_at=now()-interval '181 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    set_account_enabled(&db, false).await;
    assert!(
        matches!(
            store.begin_consume(&cmd, &context()).await.unwrap(),
            ResetConsumePermit::Execute(_)
        ),
        "manual resolution retains original request even after disabling automation"
    );
    db.close().await;
}

#[tokio::test]
async fn automatic_disable_invalidates_queued_and_already_claimed_unsent_work() {
    for claimed in [false, true] {
        let Some(db) = TestDatabase::create("auto_disable").await else {
            return;
        };
        let store = auto_setup(&db).await;
        let check = store.claim_auto_check().await.unwrap().unwrap();
        enqueue_auto(&store, &check, evidence(&check)).await;
        let item = if claimed {
            Some(store.claim().await.unwrap().unwrap().1)
        } else {
            None
        };
        store
            .save_auto_policy("acct_reset_1", 1, AutoResetConfig::default(), &context())
            .await
            .unwrap();
        if let Some(item) = item {
            assert!(
                store
                    .begin_consume(&automatic_command(&item), &context())
                    .await
                    .is_err()
            );
        } else {
            assert!(store.claim().await.unwrap().is_none());
            assert_eq!(
                store.batches().await.unwrap()[0].items[0].status,
                ResetItemStatus::Skipped
            );
        }
        db.close().await;
    }
}

#[tokio::test]
async fn automatic_success_with_unchanged_upstream_evidence_never_spends_next_card() {
    let Some(db) = TestDatabase::create("auto_cycle").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let observation = evidence(&check);
    enqueue_auto(&store, &check, observation.clone()).await;
    let (batch, mut item) = store.claim().await.unwrap().unwrap();
    let cmd = automatic_command(&item);
    let ResetConsumePermit::Execute(claim) = store.begin_consume(&cmd, &context()).await.unwrap()
    else {
        panic!()
    };
    store
        .finish_consume(
            &cmd,
            claim,
            Some(&ProviderResetCreditResult {
                code: "reset".into(),
                credit: None,
            }),
        )
        .await
        .unwrap();
    item.status = ResetItemStatus::Succeeded;
    item.message = "success; readback failed".into();
    store.finish_item(batch.id, item).await.unwrap();
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut unchanged = evidence(&check);
    unchanged.triggered = observation.triggered.clone();
    enqueue_auto(&store, &check, unchanged).await;
    assert_eq!(
        store.batches().await.unwrap().len(),
        1,
        "even a new timestamp does not rearm an unchanged exhausted window"
    );
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut below = evidence(&check);
    below.triggered.clear();
    below.all_below = true;
    store
        .finish_auto_check(&check, Some(below), None, "below threshold")
        .await
        .unwrap();
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    assert_eq!(
        store.batches().await.unwrap().len(),
        2,
        "confirmed recovery permits a later consumption cycle"
    );
    db.close().await;
}

#[tokio::test]
async fn automatic_unsent_cancellation_does_not_mark_the_window_as_consumed() {
    let Some(db) = TestDatabase::create("auto_unsent").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let observation = evidence(&check);
    enqueue_auto(&store, &check, observation.clone()).await;
    store
        .save_auto_policy("acct_reset_1", 1, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        store.batches().await.unwrap()[0].items[0].status,
        ResetItemStatus::Skipped
    );
    store
        .save_auto_policy(
            "acct_reset_1",
            2,
            AutoResetConfig {
                enabled: true,
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut fresh = evidence(&check);
    fresh.triggered = observation.triggered;
    enqueue_auto(&store, &check, fresh).await;
    assert_eq!(
        store.batches().await.unwrap().len(),
        2,
        "an unsent cancellation must not suppress a fresh check of the same window"
    );
    assert!(store.claim().await.unwrap().is_some());
    db.close().await;
}

#[tokio::test]
async fn automatic_zero_thresholds_do_not_claim_checks() {
    let Some(db) = TestDatabase::create("auto_zero").await else {
        return;
    };
    let store = auto_setup(&db).await;
    store
        .save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                five_hour_used_millis: 0,
                seven_day_used_millis: 0,
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    assert!(store.claim_auto_check().await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn expiry_only_policy_persists_plan_and_weekly_condition_blocks_consumption() {
    use gateway_admin::model::reset_credits::AutoResetInventory;
    let Some(db) = TestDatabase::create("auto_expiry").await else {
        return;
    };
    let store = auto_setup(&db).await;
    store
        .save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                five_hour_used_millis: 0,
                seven_day_used_millis: 0,
                expiry_enabled: true,
                max_weekly_remaining_percent: Some(20),
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut observation = evidence(&check);
    let mut credit = batch(1).items[0].credit.clone().unwrap();
    credit.expires_at = Some(Utc::now() + Duration::minutes(5));
    observation.triggered.clear();
    observation.all_below = true;
    observation.expiry_triggered = true;
    observation.weekly_condition_met = false;
    observation.inventory = Some(AutoResetInventory {
        checked_at: Utc::now(),
        credit: Some(credit.clone()),
    });
    store
        .finish_auto_check(&check, Some(observation), Some(credit.clone()), "blocked")
        .await
        .unwrap();
    assert!(store.batches().await.unwrap().is_empty());
    due(&db).await;
    // A new store instance sees the cached card after a restart.
    let store = PgResetCreditsStore(db.pool.clone());
    let check = store.claim_auto_check().await.unwrap().unwrap();
    assert_eq!(
        check
            .inventory
            .as_ref()
            .unwrap()
            .credit
            .as_ref()
            .unwrap()
            .id,
        credit.id
    );
    let mut observation = evidence(&check);
    observation.triggered.clear();
    observation.all_below = true;
    observation.expiry_triggered = true;
    store
        .finish_auto_check(&check, Some(observation), Some(credit.clone()), "expiry")
        .await
        .unwrap();
    let jobs = store.batches().await.unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].items[0].credit.as_ref().unwrap().id, credit.id);
    due(&db).await;
    assert!(
        store.claim_auto_check().await.unwrap().is_none(),
        "pending job excludes duplicate planning"
    );
    db.close().await;
}

#[tokio::test]
async fn automatic_stale_checks_and_pre_refresh_manual_actions_cannot_enqueue() {
    let Some(db) = TestDatabase::create("auto_stale").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let observation = evidence(&check);
    let cmd = command("manual");
    let ResetConsumePermit::Execute(claim) = store.begin_consume(&cmd, &context()).await.unwrap()
    else {
        panic!()
    };
    store
        .finish_consume(
            &cmd,
            claim,
            Some(&ProviderResetCreditResult {
                code: "reset".into(),
                credit: None,
            }),
        )
        .await
        .unwrap();
    enqueue_auto(&store, &check, observation).await;
    assert!(store.batches().await.unwrap().is_empty());
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    store
        .save_auto_policy("acct_reset_1", 1, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    assert!(store.batches().await.unwrap().is_empty());
    db.close().await;
}

#[tokio::test]
async fn early_cached_recovery_never_queues_a_card_or_delays_the_deadline() {
    let Some(db) = TestDatabase::create("early_cached_recovery").await else {
        return;
    };
    let store = auto_setup(&db).await;
    store
        .save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                on_low_weekly_quota: true,
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    let (since, deadline): (chrono::DateTime<Utc>, chrono::DateTime<Utc>) = sqlx::query_as(
        "update account_auto_reset_policies set awaiting_weekly_recovery_since=now()-interval '30 seconds',
         recovery_check_at=now()+interval '30 seconds',next_check_at=now()
         returning awaiting_weekly_recovery_since,recovery_check_at"
    ).fetch_one(&db.pool).await.unwrap();
    for cached in [None, Some(since), Some(since + Duration::seconds(10))] {
        due(&db).await;
        let mut check = store.claim_auto_check().await.unwrap().unwrap();
        assert_eq!(check.recovery_check_at, Some(deadline));
        check.cached_recovery_at = cached;
        store
            .finish_auto_check(&check, None, None, "early")
            .await
            .unwrap();
        let (pending, next): (bool, chrono::DateTime<Utc>) = sqlx::query_as(
            "select awaiting_weekly_recovery_since is not null, next_check_at from account_auto_reset_policies where account_id='acct_reset_1'"
        ).fetch_one(&db.pool).await.unwrap();
        assert_eq!(pending, cached.is_none_or(|at| at <= since));
        if pending {
            assert_eq!(next, deadline);
        }
        assert!(store.batches().await.unwrap().is_empty());
    }
    db.close().await;
}

#[tokio::test]
async fn confirmed_auto_reset_survives_interruption_before_batch_readback() {
    for (code, status, interrupted) in [
        (
            "reset",
            ResetItemStatus::Succeeded,
            ResetItemStatus::Running,
        ),
        (
            "already_redeemed",
            ResetItemStatus::Skipped,
            ResetItemStatus::Unknown,
        ),
    ] {
        let Some(db) = TestDatabase::create("auto_readback_interrupted").await else {
            return;
        };
        let store = auto_setup(&db).await;
        store
            .save_auto_policy(
                "acct_reset_1",
                1,
                AutoResetConfig {
                    enabled: true,
                    on_low_weekly_quota: true,
                    ..Default::default()
                },
                &context(),
            )
            .await
            .unwrap();
        let check = store.claim_auto_check().await.unwrap().unwrap();
        let mut observation = evidence(&check);
        observation.triggered[0].seconds = 604_800;
        enqueue_auto(&store, &check, observation).await;
        let (mut batch, item) = store.claim().await.unwrap().unwrap();
        let cmd = automatic_command(&item);
        let ResetConsumePermit::Execute(claim) =
            store.begin_consume(&cmd, &context()).await.unwrap()
        else {
            panic!("missing permit");
        };
        store
            .finish_consume(
                &cmd,
                claim,
                Some(&ProviderResetCreditResult {
                    code: code.into(),
                    credit: None,
                }),
            )
            .await
            .unwrap();
        // Restore the pre-readback snapshot left by an interrupted older worker.
        batch.items[0].status = interrupted;
        batch.items[0].updated_at = Utc::now() - Duration::seconds(181);
        sqlx::query("update account_reset_batches set document=$2 where id=$1")
            .bind(batch.id)
            .bind(serde_json::to_value(&batch).unwrap())
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query(
            "update account_auto_reset_policies set next_check_at=now(), recovery_check_at=now()",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let restarted = PgResetCreditsStore(db.pool.clone());
        sqlx::query("update account_reset_batches set document=jsonb_set(document,'{items,0,credit,id}','\"other\"') where id=$1")
            .bind(batch.id).execute(&db.pool).await.unwrap();
        assert!(restarted.claim_auto_check().await.unwrap().is_none());
        sqlx::query("update account_reset_batches set document=$2 where id=$1")
            .bind(batch.id)
            .bind(serde_json::to_value(&batch).unwrap())
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(restarted.claim().await.unwrap().is_none());
        let recovery = restarted
            .claim_auto_check()
            .await
            .unwrap()
            .expect("follow-up");
        assert!(recovery.recovery_check_at.is_some());
        assert_eq!(
            restarted.batches().await.unwrap()[0].items[0].status,
            status
        );
        assert!(matches!(
            restarted.begin_consume(&cmd, &context()).await.unwrap(),
            ResetConsumePermit::Completed(_)
        ));
        assert!(
            restarted
                .retry(batch.id, &item.account_id, &context())
                .await
                .is_err()
        );
        let mut observed = evidence(&recovery);
        observed.inventory = Some(AutoResetInventory {
            checked_at: observed.observed_at,
            credit: None,
        });
        restarted
            .finish_auto_check(&recovery, Some(observed), None, "waiting")
            .await
            .unwrap();
        let mut late = item;
        late.status = status;
        late.message = "late readback".into();
        store.finish_item(batch.id, late).await.unwrap();
        assert_eq!(
            store.batches().await.unwrap()[0].items[0].message,
            "late readback"
        );
        let retained: bool = sqlx::query_scalar("select inventory is not null from account_auto_reset_policies where account_id='acct_reset_1'")
            .fetch_one(&db.pool).await.unwrap();
        assert!(retained);
        db.close().await;
    }
}

#[tokio::test]
async fn weekly_reset_fence_requires_confirmed_consumption_and_fresh_recovery() {
    let Some(db) = TestDatabase::create("weekly_reset_fence").await else {
        return;
    };
    let store = auto_setup(&db).await;
    store
        .save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                on_low_weekly_quota: true,
                max_weekly_remaining_percent: Some(20),
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    for code in ["no_credit", "nothing_to_reset", "reset"] {
        due(&db).await;
        let check = store.claim_auto_check().await.unwrap().unwrap();
        let mut observation = evidence(&check);
        observation.triggered[0].seconds = 604_800;
        enqueue_auto(&store, &check, observation).await;
        let (batch, mut item) = store
            .claim()
            .await
            .unwrap()
            .expect("known non-redemption can retry");
        let cmd = automatic_command(&item);
        let ResetConsumePermit::Execute(claim) =
            store.begin_consume(&cmd, &context()).await.unwrap()
        else {
            panic!("execute");
        };
        let awaiting: bool = sqlx::query_scalar("select awaiting_weekly_recovery_since is not null from account_auto_reset_policies where account_id='acct_reset_1'").fetch_one(&db.pool).await.unwrap();
        assert!(!awaiting, "enqueue and permit do not confirm redemption");
        store
            .finish_consume(
                &cmd,
                claim,
                Some(&ProviderResetCreditResult {
                    code: code.into(),
                    credit: None,
                }),
            )
            .await
            .unwrap();
        item.status = ResetItemStatus::Succeeded;
        store.finish_item(batch.id, item).await.unwrap();
        let awaiting: bool = sqlx::query_scalar("select awaiting_weekly_recovery_since is not null from account_auto_reset_policies where account_id='acct_reset_1'").fetch_one(&db.pool).await.unwrap();
        assert_eq!(awaiting, code == "reset");
        if awaiting {
            let planned:bool=sqlx::query_scalar("select recovery_check_at=awaiting_weekly_recovery_since+interval '10 seconds' and next_check_at=recovery_check_at from account_auto_reset_policies where account_id='acct_reset_1'")
                .fetch_one(&db.pool).await.unwrap();
            assert!(planned);
            use gateway_admin::model::provider_credentials::{
                ProviderQuota, ProviderQuotaWindow, QuotaLocalUsageAttribution,
            };
            let mut quota = ProviderQuota {
                observed_at: Some(Utc::now()),
                weekly_recovery_pending: true,
                windows: vec![ProviderQuotaWindow {
                    key: "weekly".into(),
                    group: "codex".into(),
                    label: "Weekly".into(),
                    limit_id: None,
                    limit_name: None,
                    role: None,
                    local_usage_attribution: QuotaLocalUsageAttribution::AccountWide,
                    window_seconds: Some(604_800),
                    used_percent: Some(0.0),
                    reset_at: Some(Utc::now() + Duration::days(7)),
                    limit_reached: false,
                    local_usage: None,
                    provider_data: None,
                }],
                ..Default::default()
            };
            store
                .observe_redemption(cmd.redeem_request_id, &quota)
                .await
                .unwrap();
            quota.weekly_recovery_pending = false;
            store
                .observe_redemption(Uuid::new_v4(), &quota)
                .await
                .unwrap();
            let waiting: bool = sqlx::query_scalar("select recovery_check_at is not null from account_auto_reset_policies where account_id='acct_reset_1'")
                .fetch_one(&db.pool).await.unwrap();
            assert!(
                waiting,
                "pending weekly evidence and unrelated requests must not clear the fence"
            );
            store
                .observe_redemption(cmd.redeem_request_id, &quota)
                .await
                .unwrap();
            let cleared: bool = sqlx::query_scalar("select recovery_check_at is null and awaiting_weekly_recovery_since is null from account_auto_reset_policies where account_id='acct_reset_1'")
                .fetch_one(&db.pool).await.unwrap();
            assert!(cleared, "confirmed weekly recovery stops the follow-up");
        }
    }
    for (elapsed, next) in [(12, 30), (40, 60), (61, 120), (125, 425)] {
        sqlx::query("update account_auto_reset_policies set awaiting_weekly_recovery_since=now()-make_interval(secs=>$1),recovery_check_at=now(),next_check_at=now(),inventory=null")
            .bind(f64::from(elapsed)).execute(&db.pool).await.unwrap();
        let check = store.claim_auto_check().await.unwrap().unwrap();
        assert!(check.recovery_check_at.unwrap() <= check.started_at && check.inventory.is_none());
        let mut pending = evidence(&check);
        pending.triggered.clear();
        pending.all_below = true;
        pending.weekly_condition_met = false;
        store
            .finish_auto_check(&check, Some(pending), None, "pending")
            .await
            .unwrap();
        let delay:f64=sqlx::query_scalar("select extract(epoch from (next_check_at-awaiting_weekly_recovery_since))::float8 from account_auto_reset_policies where account_id='acct_reset_1'")
            .fetch_one(&db.pool).await.unwrap();
        assert!((delay - f64::from(next)).abs() < 3.0);
        assert!(store.claim().await.unwrap().is_none());
    }
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut changed_reset = evidence(&check);
    changed_reset.triggered[0] = AutoResetWindow {
        seconds: 604_800,
        reset_at: Utc::now() + Duration::days(7),
    };
    enqueue_auto(&store, &check, changed_reset).await;
    assert!(
        store.claim().await.unwrap().is_none(),
        "moving reset timestamp does not prove recovery"
    );
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut recovered = evidence(&check);
    recovered.triggered.clear();
    recovered.all_below = true;
    recovered.weekly_recovered = true;
    recovered.weekly_condition_met = false;
    store
        .finish_auto_check(&check, Some(recovered), None, "recovered")
        .await
        .unwrap();
    due(&db).await;
    let check = store.claim_auto_check().await.unwrap().unwrap();
    enqueue_auto(&store, &check, evidence(&check)).await;
    assert!(store.claim().await.unwrap().is_some());
    db.close().await;
}

#[tokio::test]
async fn legacy_expiry_wakes_at_the_planned_time_before_the_next_scan() {
    let Some(db) = TestDatabase::create("legacy_short_expiry").await else {
        return;
    };
    let store = auto_setup(&db).await;
    for (revision, threshold) in [(1, 0), (2, 95_000)] {
        let config = AutoResetConfig {
            enabled: true,
            expiry_enabled: true,
            expiry_lead_minutes: 1,
            five_hour_used_millis: threshold,
            seven_day_used_millis: 0,
            max_weekly_remaining_percent: Some(10),
            ..Default::default()
        };
        let id = "acct_reset_1";
        store
            .save_auto_policy(id, revision, config.clone(), &context())
            .await
            .unwrap();
        let mut check = store.claim_auto_check().await.unwrap().unwrap();
        let mut card = batch(1).items[0].credit.clone().unwrap();
        card.expires_at = Some(check.started_at + Duration::seconds(70));
        let planned = config.planned_consumption(id, &card).unwrap();
        assert!(
            config
                .quota_refresh_budget(id, &card, check.started_at)
                .is_none()
        );
        check.inventory = Some(AutoResetInventory {
            checked_at: check.started_at,
            credit: Some(card),
        });
        let observation = (threshold != 0).then(|| {
            let mut current = evidence(&check);
            current.triggered.clear();
            current.weekly_condition_met = false;
            current
        });
        store
            .finish_auto_check(&check, observation, None, "waiting")
            .await
            .unwrap();
        let next: chrono::DateTime<Utc> = sqlx::query_scalar(
            "select next_check_at from account_auto_reset_policies where account_id=$1",
        )
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(next, planned);
        assert!(store.batches().await.unwrap().is_empty());
    }
    db.close().await;
}

#[tokio::test]
async fn mixed_expiry_rechecks_before_a_short_window_closes_after_timeout() {
    let Some(db) = TestDatabase::create("mixed_timeout").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let config = AutoResetConfig {
        enabled: true,
        on_low_weekly_quota: true,
        also_on_expiry: true,
        expiry_lead_minutes: 1,
        ..Default::default()
    };
    store
        .save_auto_policy("acct_reset_1", 1, config, &context())
        .await
        .unwrap();
    for remaining in [50, 12, -1] {
        due(&db).await;
        let mut check = store.claim_auto_check().await.unwrap().unwrap();
        let mut card = batch(1).items[0].credit.clone().unwrap();
        card.expires_at = Some(check.started_at + Duration::seconds(remaining));
        check.inventory = Some(AutoResetInventory {
            checked_at: check.started_at - Duration::minutes(1),
            credit: Some(card),
        });
        store
            .finish_auto_check(&check, None, None, "timeout")
            .await
            .unwrap();
        let delay: i64 = sqlx::query_scalar(
            "select extract(epoch from next_check_at-checked_at)::bigint from account_auto_reset_policies where account_id='acct_reset_1'",
        ).fetch_one(&db.pool).await.unwrap();
        if remaining > 0 {
            assert!((1..=remaining / 2).contains(&delay), "retry delay: {delay}");
        } else {
            assert_eq!(delay, 60);
        }
        assert!(store.batches().await.unwrap().is_empty());
    }
    db.close().await;
}

#[tokio::test]
async fn mixed_expiry_revalidates_the_frozen_card_across_a_weekly_rollover() {
    let Some(db) = TestDatabase::create("mixed_rollover").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let id = "acct_reset_1";
    let config = AutoResetConfig {
        enabled: true,
        on_low_weekly_quota: true,
        also_on_expiry: true,
        expiry_lead_minutes: 1,
        ..Default::default()
    };
    store
        .save_auto_policy(id, 1, config.clone(), &context())
        .await
        .unwrap();
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut card = batch(1).items[0].credit.clone().unwrap();
    card.expires_at = Some(Utc::now() + Duration::seconds(75));
    let mut observed = evidence(&check);
    observed.triggered[0].seconds = 604_800;
    observed.triggered[0].reset_at = observed.observed_at + Duration::seconds(10);
    observed.inventory = Some(AutoResetInventory {
        checked_at: Utc::now(),
        credit: Some(card.clone()),
    });
    assert!(!config.expiry_due(id, &card, observed.observed_at));
    store
        .finish_auto_check(&check, Some(observed.clone()), Some(card.clone()), "weekly")
        .await
        .unwrap();
    let queued = store.batches().await.unwrap().pop().unwrap();
    let request = queued.items[0].redeem_request_id;
    // Advance both persisted snapshots by 30 seconds without sleeping in the worker.
    let elapsed = Duration::seconds(30);
    observed.started_at -= elapsed;
    observed.observed_at -= elapsed;
    observed.triggered[0].reset_at -= elapsed;
    let inventory = observed.inventory.as_mut().unwrap();
    inventory.checked_at -= elapsed;
    card.expires_at = card.expires_at.map(|at| at - elapsed);
    inventory.credit = Some(card.clone());
    assert!(config.expiry_due(id, &card, Utc::now()));
    sqlx::query("update account_auto_reset_jobs set observation=$1 where request_id=$2")
        .bind(sqlx::types::Json(&observed))
        .bind(request)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        store.auto_execution(request).await.is_err(),
        "card snapshots must match"
    );
    sqlx::query("update account_reset_batches set document=jsonb_set(document,'{items,0,credit}',$1) where id=$2")
        .bind(sqlx::types::Json(&card)).bind(queued.id).execute(&db.pool).await.unwrap();
    for invalid in ["missing", "before-check", "stale"] {
        let mut changed = observed.clone();
        match invalid {
            "missing" => changed.inventory = None,
            "before-check" => {
                changed.inventory.as_mut().unwrap().checked_at =
                    changed.started_at - Duration::seconds(1);
            }
            _ => {
                changed.started_at -= Duration::minutes(2);
                changed.observed_at -= Duration::minutes(2);
            }
        }
        sqlx::query("update account_auto_reset_jobs set observation=$1 where request_id=$2")
            .bind(sqlx::types::Json(&changed))
            .bind(request)
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(store.auto_execution(request).await.is_err(), "{invalid}");
    }
    sqlx::query("update account_auto_reset_jobs set observation=$1 where request_id=$2")
        .bind(sqlx::types::Json(&observed))
        .bind(request)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("update account_auto_reset_policies set awaiting_weekly_recovery_since=now() where account_id=$1")
        .bind(id).execute(&db.pool).await.unwrap();
    let (_, item) = store
        .claim()
        .await
        .unwrap()
        .expect("independent expiry is now due");
    assert_eq!(item.credit.as_ref(), Some(&card));
    assert!(store.auto_execution(request).await.unwrap().is_some());
    let mut cmd = automatic_command(&item);
    cmd.credit_id = Some("other-card".into());
    assert!(store.begin_consume(&cmd, &context()).await.is_err());
    assert!(matches!(
        store
            .begin_consume(&automatic_command(&item), &context())
            .await
            .unwrap(),
        ResetConsumePermit::Execute(_)
    ));
    db.close().await;
}

#[tokio::test]
async fn mixed_expiry_preserves_the_earlier_plan_when_weekly_refresh_fails() {
    use gateway_core::account::ProviderAccountStore;
    use gateway_store::postgres::PgProviderAccountRepository;
    let Some(db) = TestDatabase::create("mixed_expiry_wake").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let id = ProviderAccountId::new("acct_reset_1").unwrap();
    let config = AutoResetConfig {
        enabled: true,
        on_low_weekly_quota: true,
        also_on_expiry: true,
        expiry_lead_minutes: 1,
        max_weekly_remaining_percent: Some(10),
        ..Default::default()
    };
    store
        .save_auto_policy(id.as_str(), 1, config.clone(), &context())
        .await
        .unwrap();
    let mut check = store.claim_auto_check().await.unwrap().unwrap();
    let mut card = batch(1).items[0].credit.clone().unwrap();
    card.expires_at = Some(Utc::now() + Duration::seconds(90));
    let planned = config.planned_consumption(id.as_str(), &card).unwrap();
    check.inventory = Some(AutoResetInventory {
        checked_at: Utc::now().max(check.started_at),
        credit: Some(card),
    });
    store
        .finish_auto_check(&check, None, None, "quota unavailable")
        .await
        .unwrap();
    assert!(store.claim().await.unwrap().is_none());
    let wake: chrono::DateTime<Utc> = sqlx::query_scalar(
        "select next_check_at from account_auto_reset_policies where account_id=$1",
    )
    .bind(id.as_str())
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(wake.timestamp_micros(), planned.timestamp_micros());
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        Some(planned)
    );
    let hints = PgProviderAccountRepository::new(db.pool.clone())
        .planned_weekly_resets(std::slice::from_ref(&id))
        .await
        .unwrap();
    assert_eq!(hints.get(&id).copied(), Some(planned.into()));
    // Switching back to conditional expiry keeps a visible plan but not a sorting hint.
    let conditional = AutoResetConfig {
        on_low_weekly_quota: false,
        also_on_expiry: false,
        expiry_enabled: true,
        five_hour_used_millis: 0,
        seven_day_used_millis: 0,
        ..config
    };
    store
        .save_auto_policy(id.as_str(), 2, conditional, &context())
        .await
        .unwrap();
    let next = store.claim_auto_check().await.unwrap().unwrap();
    let mut observed = evidence(&next);
    observed.triggered.clear();
    observed.weekly_condition_met = false;
    observed.inventory = Some(AutoResetInventory {
        checked_at: Utc::now().max(next.started_at),
        credit: check.inventory.unwrap().credit,
    });
    store
        .finish_auto_check(&next, Some(observed), None, "conditional plan")
        .await
        .unwrap();
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        Some(planned)
    );
    assert!(
        PgProviderAccountRepository::new(db.pool.clone())
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .is_empty()
    );
    store
        .save_auto_policy(id.as_str(), 3, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        None
    );
    db.close().await;
}

#[tokio::test]
async fn mixed_expiry_requires_fresh_card_but_not_weekly_recovery() {
    let Some(db) = TestDatabase::create("mixed_expiry").await else {
        return;
    };
    let store = auto_setup(&db).await;
    store
        .save_auto_policy(
            "acct_reset_1",
            1,
            AutoResetConfig {
                enabled: true,
                on_low_weekly_quota: true,
                also_on_expiry: true,
                max_weekly_remaining_percent: Some(10),
                ..Default::default()
            },
            &context(),
        )
        .await
        .unwrap();
    sqlx::query("update account_auto_reset_policies set awaiting_weekly_recovery_since=now() where account_id='acct_reset_1'")
        .execute(&db.pool).await.unwrap();
    let mut card = batch(1).items[0].credit.clone().unwrap();
    card.expires_at = Some(Utc::now() + Duration::minutes(3));
    for fresh in [false, true] {
        due(&db).await;
        let check = store.claim_auto_check().await.unwrap().unwrap();
        let mut observation = evidence(&check);
        observation.triggered.clear();
        observation.weekly_condition_met = false;
        observation.expiry_triggered = true;
        observation.inventory = fresh.then(|| AutoResetInventory {
            checked_at: Utc::now(),
            credit: Some(card.clone()),
        });
        store
            .finish_auto_check(&check, Some(observation), Some(card.clone()), "mixed")
            .await
            .unwrap();
        if !fresh {
            assert!(store.claim().await.unwrap().is_none());
        }
    }
    let (_, item) = store.claim().await.unwrap().unwrap();
    assert_eq!(item.credit.as_ref(), Some(&card));
    assert!(
        store
            .auto_execution(item.redeem_request_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        store
            .begin_consume(&automatic_command(&item), &context())
            .await
            .unwrap(),
        ResetConsumePermit::Execute(_)
    ));
    assert!(store.claim_auto_check().await.unwrap().is_none());
    db.close().await;
}

#[tokio::test]
async fn weekly_recovery_fence_survives_policy_edits_but_not_identity_changes() {
    let Some(db) = TestDatabase::create("weekly_identity").await else {
        return;
    };
    let store = auto_setup(&db).await;
    sqlx::query("update account_auto_reset_policies set awaiting_weekly_recovery_since=now() where account_id='acct_reset_1'").execute(&db.pool).await.unwrap();
    store
        .save_auto_policy("acct_reset_1", 1, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    let fenced:bool=sqlx::query_scalar("select awaiting_weekly_recovery_since is not null from account_auto_reset_policies where account_id='acct_reset_1'").fetch_one(&db.pool).await.unwrap();
    assert!(fenced);
    sqlx::query(
        "update provider_accounts set upstream_user_id='replacement-user' where id='acct_reset_1'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    store
        .save_auto_policy("acct_reset_1", 2, AutoResetConfig::default(), &context())
        .await
        .unwrap();
    let fenced:bool=sqlx::query_scalar("select awaiting_weekly_recovery_since is not null from account_auto_reset_policies where account_id='acct_reset_1'").fetch_one(&db.pool).await.unwrap();
    assert!(!fenced);
    db.close().await;
}

#[tokio::test]
async fn planned_weekly_reset_is_only_a_future_unconsumed_identity_bound_hint() {
    use gateway_core::account::ProviderAccountStore;
    use gateway_store::postgres::PgProviderAccountRepository;
    let Some(db) = TestDatabase::create("planned_weekly_hint").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let config = AutoResetConfig {
        enabled: true,
        five_hour_used_millis: 0,
        seven_day_used_millis: 0,
        expiry_enabled: true,
        ..Default::default()
    };
    store
        .save_auto_policy("acct_reset_1", 1, config.clone(), &context())
        .await
        .unwrap();
    let check = store.claim_auto_check().await.unwrap().unwrap();
    let mut observation = evidence(&check);
    let mut credit = batch(1).items[0].credit.clone().unwrap();
    credit.expires_at = Some(Utc::now() + Duration::hours(2));
    observation.triggered.clear();
    observation.all_below = true;
    observation.expiry_triggered = false;
    observation.inventory = Some(AutoResetInventory {
        checked_at: Utc::now(),
        credit: Some(credit.clone()),
    });
    store
        .finish_auto_check(&check, Some(observation), None, "future inventory")
        .await
        .unwrap();
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    let id = ProviderAccountId::new("acct_reset_1").unwrap();
    let hints = repository
        .planned_weekly_resets(std::slice::from_ref(&id))
        .await
        .unwrap();
    assert_eq!(
        hints.get(&id).copied(),
        config
            .planned_consumption(id.as_str(), &credit)
            .map(std::time::SystemTime::from)
    );
    assert_eq!(hints.len(), 1);
    for (card, code) in [
        ("unrelated-reset", "reset"),
        ("unrelated-denied", "denied"),
        (credit.id.as_str(), "denied"),
    ] {
        let unrelated = command(card);
        let ResetConsumePermit::Execute(claim) =
            store.begin_consume(&unrelated, &context()).await.unwrap()
        else {
            panic!()
        };
        store
            .finish_consume(
                &unrelated,
                claim,
                Some(&ProviderResetCreditResult {
                    code: code.into(),
                    credit: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            repository
                .planned_weekly_resets(std::slice::from_ref(&id))
                .await
                .unwrap()
                .get(&id),
            hints.get(&id),
            "an unrelated confirmed or denied card must not invalidate the future plan"
        );
    }
    let manual = command("manual-card");
    let ResetConsumePermit::Execute(claim) =
        store.begin_consume(&manual, &context()).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        None,
        "a running manual operation blocks the panel's planned use"
    );
    assert!(
        repository
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .is_empty()
    );
    store.finish_consume(&manual, claim, None).await.unwrap();
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        None,
        "an unknown operation still blocks the panel's planned use"
    );
    assert!(
        repository
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query("update provider_accounts set upstream_user_id='changed-user' where id=$1")
        .bind(id.as_str())
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        repository
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

#[tokio::test]
async fn planned_reset_rejects_a_consumed_card_restored_by_a_late_inventory_read() {
    use gateway_core::account::ProviderAccountStore;
    use gateway_store::postgres::PgProviderAccountRepository;
    let Some(db) = TestDatabase::create("late_reset_inventory").await else {
        return;
    };
    let store = auto_setup(&db).await;
    let repository = PgProviderAccountRepository::new(db.pool.clone());
    let id = ProviderAccountId::new("acct_reset_1").unwrap();
    let mut credit = batch(1).items[0].credit.clone().unwrap();
    credit.expires_at = Some(Utc::now() + Duration::hours(2));
    let inventory = AutoResetInventory {
        checked_at: Utc::now(),
        credit: Some(credit.clone()),
    };
    let config = AutoResetConfig {
        enabled: true,
        five_hour_used_millis: 0,
        seven_day_used_millis: 0,
        expiry_enabled: true,
        ..Default::default()
    };
    store
        .save_auto_policy(id.as_str(), 1, config, &context())
        .await
        .unwrap();
    let command = command(&credit.id);
    let ResetConsumePermit::Execute(claim) =
        store.begin_consume(&command, &context()).await.unwrap()
    else {
        panic!()
    };
    store
        .finish_consume(
            &command,
            claim,
            Some(&ProviderResetCreditResult {
                code: "reset".into(),
                credit: None,
            }),
        )
        .await
        .unwrap();
    // A check started before consumption may finish later and publish the old card.
    sqlx::query("update account_auto_reset_policies set inventory=$2 where account_id=$1")
        .bind(id.as_str())
        .bind(sqlx::types::Json(&inventory))
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at,
        None,
        "the account panel must not show a consumed card from late inventory"
    );
    assert!(
        repository
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .is_empty()
    );
    // A fresh observation of a different card must be usable without deleting the ledger.
    let mut next = inventory;
    next.credit.as_mut().unwrap().id = "next-card".into();
    sqlx::query("update account_auto_reset_policies set inventory=$2 where account_id=$1")
        .bind(id.as_str())
        .bind(sqlx::types::Json(next))
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        store
            .auto_policy(id.as_str())
            .await
            .unwrap()
            .next_consume_at
            .is_some(),
        "a different card must still appear in the account panel"
    );
    assert!(
        repository
            .planned_weekly_resets(std::slice::from_ref(&id))
            .await
            .unwrap()
            .contains_key(&id)
    );
    db.close().await;
}

#[tokio::test]
async fn confirmed_manual_redemption_invalidates_matching_inventory_even_when_disabled() {
    let Some(db) = TestDatabase::create("redeemed_inventory").await else {
        return;
    };
    let store = auto_setup(&db).await;
    for (enabled, code, card, clears) in [
        (true, "reset", "planned-card", true),
        (false, "already_redeemed", "planned-card", true),
        (true, "reset", "other-card", false),
        (true, "denied", "planned-card", false),
    ] {
        sqlx::query("delete from account_reset_consumptions")
            .execute(&db.pool)
            .await
            .unwrap();
        let mut credit = batch(1).items[0].credit.clone().unwrap();
        credit.id = "planned-card".into();
        credit.expires_at = Some(Utc::now() + Duration::hours(2));
        let inventory = AutoResetInventory {
            checked_at: Utc::now(),
            credit: Some(credit),
        };
        sqlx::query("update account_auto_reset_policies set config=jsonb_set(config,'{enabled}',to_jsonb($1::boolean)),inventory=$2 where account_id='acct_reset_1'")
            .bind(enabled).bind(sqlx::types::Json(inventory)).execute(&db.pool).await.unwrap();
        let command = command(card);
        let ResetConsumePermit::Execute(claim) =
            store.begin_consume(&command, &context()).await.unwrap()
        else {
            panic!()
        };
        store
            .finish_consume(
                &command,
                claim,
                Some(&ProviderResetCreditResult {
                    code: code.into(),
                    credit: None,
                }),
            )
            .await
            .unwrap();
        let cleared: bool = sqlx::query_scalar("select inventory is null from account_auto_reset_policies where account_id='acct_reset_1'").fetch_one(&db.pool).await.unwrap();
        assert_eq!(cleared, clears, "enabled={enabled} code={code} card={card}");
    }
    db.close().await;
}
