//! 验证慢结算隔离、待结算额度、幂等重试和后台写入生命周期

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use gateway_admin::{
    model::client_keys::{ClientKeyBudgetPeriod, ResetClientKeyBudget},
    ports::store::ClientKeyStore as _,
};
use gateway_core::{
    engine::budget::ClientBudgetPort,
    lifecycle::CancellationToken,
    task::{DaemonTask, WorkerDaemonContext},
};
use gateway_store::postgres::{
    BufferedClientBudgetStore, ClientBudgetWriter, PgAdminClientKeyStore, PgClientBudgetStore,
};

use super::{
    TestDatabase,
    client_budgets::{charge, context, key_id, seed, status},
};

fn buffered(pool: sqlx::PgPool) -> (BufferedClientBudgetStore, Arc<ClientBudgetWriter>) {
    let (store, writer) = BufferedClientBudgetStore::new(
        PgClientBudgetStore::new(pool),
        Arc::new(RecordingDiagnostics),
    );
    (store, Arc::new(writer))
}

async fn writer_pool(
    database: &TestDatabase,
    connections: u32,
    application_name: &str,
) -> sqlx::PgPool {
    // The fixture schema is a connection hook, not part of cloned connect options.
    let schema = database.schema.clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(connections)
        .after_connect(move |connection, _| {
            let schema = schema.clone();
            Box::pin(async move {
                sqlx::query("select set_config('search_path', $1, false)")
                    .bind(schema)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(
            (*database.pool.connect_options())
                .clone()
                .application_name(application_name),
        )
        .await
        .unwrap()
}

async fn wait_for_writes(context: &WorkerDaemonContext, expected: u64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let completed = context.completed_cycles();
            if completed >= expected {
                break;
            }
            context.progress_since(completed).await;
        }
    })
    .await
    .expect("background budget writes must complete");
}

async fn drain(writer: &ClientBudgetWriter) {
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    writer
        .run(WorkerDaemonContext::new(cancellation))
        .await
        .unwrap();
}

#[tokio::test]
async fn handoff_counts_uncommitted_charges_once_and_recovers_orphans() {
    let Some(database) = TestDatabase::create("budget_handoff").await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let slot = |standby| {
        BufferedClientBudgetStore::for_handoff(
            PgClientBudgetStore::new(database.pool.clone()),
            Arc::new(RecordingDiagnostics),
            dir.path(),
            standby,
        )
        .unwrap()
    };
    let (old, writer) = slot(false);
    let (new, successor) = slot(true);
    seed(&database, "shared", "1", "0").await;
    old.admit(key_id("shared")).await.unwrap();
    let fee = charge("shared", "same", "0.6");
    old.settle(fee.clone()).await.unwrap();
    assert_eq!(
        std::fs::read_dir(dir.path().join("charges"))
            .unwrap()
            .count(),
        0
    );
    assert!(new.admit(key_id("shared")).await.is_err());
    old.share_pending(true).unwrap();
    new.settle(fee).await.unwrap();
    new.admit(key_id("shared")).await.unwrap();
    drain(&successor).await;
    old.admit(key_id("shared")).await.unwrap();
    old.settle(charge("shared", "second", "0.5")).await.unwrap();
    let (other, recovery) = slot(true);
    assert!(other.admit(key_id("shared")).await.is_err());
    drop(writer);
    drop(old);
    other.share_pending(false).unwrap();
    drain(&recovery).await;
    assert_eq!(
        status(&database, "shared").await.daily_used_usd.canonical(),
        "1.1"
    );
    database.close().await;
}

#[tokio::test]
async fn slow_settlement_does_not_block_receipt_or_concurrent_admission() {
    let Some(database) = TestDatabase::create("budget_buffer_slow").await else {
        return;
    };
    let direct = PgClientBudgetStore::new(database.pool.clone());
    for (key, daily) in [("allowed", "10"), ("exhausted", "1")] {
        seed(&database, key, daily, "0").await;
        direct.admit(key_id(key)).await.unwrap();
    }
    // 控制连接独立于数据面连接池，保证测试只阻塞结算所需行锁
    let pool = writer_pool(&database, 4, "budget_buffer_slow").await;
    let (store, writer) = buffered(pool.clone());
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("select id from client_api_keys for update")
        .fetch_all(&mut *blocker)
        .await
        .unwrap();
    for key in ["allowed", "exhausted"] {
        let fee = charge(key, key, "1.25");
        tokio::time::timeout(Duration::from_millis(250), async {
            store.settle(fee.clone()).await.unwrap();
            store.settle(fee).await.unwrap();
        })
        .await
        .expect("completion must only enqueue, including duplicate receipts");
    }
    let worker_context = WorkerDaemonContext::new(CancellationToken::new());
    let running_context = worker_context.clone();
    let task = tokio::spawn(async move { writer.run(running_context).await });
    tokio::time::timeout(Duration::from_millis(500), async {
        for result in
            futures::future::join_all((0..4).map(|_| store.admit(key_id("allowed")))).await
        {
            result.unwrap();
        }
        let error = store.admit(key_id("exhausted")).await.unwrap_err();
        assert_eq!(error.client_error_code(), Some("key_daily_budget_exceeded"));
    })
    .await
    .expect("admission must not wait for settlement row locks");
    let before: i64 = sqlx::query_scalar("select count(*) from client_key_charge_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(before, 0);
    blocker.commit().await.unwrap();
    wait_for_writes(&worker_context, 2).await;
    worker_context.cancellation().cancel();
    task.await.unwrap().unwrap();
    assert_eq!(
        status(&database, "allowed")
            .await
            .daily_used_usd
            .canonical(),
        "1.25"
    );
    assert_eq!(
        status(&database, "exhausted")
            .await
            .daily_used_usd
            .canonical(),
        "1.25"
    );
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn pending_cost_respects_committed_ids_and_manual_reset_boundaries() {
    let Some(database) = TestDatabase::create("budget_buffer_reset").await else {
        return;
    };
    seed(&database, "key", "2", "0").await;
    let direct = PgClientBudgetStore::new(database.pool.clone());
    let (store, writer) = buffered(database.pool.clone());
    store.admit(key_id("key")).await.unwrap();
    let committed = charge("key", "committed", "1.25");
    store.settle(committed.clone()).await.unwrap();
    direct.settle(committed).await.unwrap();
    // 模拟提交成功、队列尚未移除，金额不能按 2.5 重复计算
    store.admit(key_id("key")).await.unwrap();
    store
        .settle(charge("key", "before-reset", "3"))
        .await
        .unwrap();
    assert_eq!(
        store
            .admit(key_id("key"))
            .await
            .unwrap_err()
            .client_error_code(),
        Some("key_daily_budget_exceeded")
    );
    PgAdminClientKeyStore::new(database.pool.clone())
        .reset_client_key_budget(
            ResetClientKeyBudget {
                id: key_id("key"),
                period: ClientKeyBudgetPeriod::All,
            },
            &context(),
        )
        .await
        .unwrap();
    store.admit(key_id("key")).await.unwrap();
    store
        .settle(charge("key", "after-reset", "2.5"))
        .await
        .unwrap();
    assert_eq!(
        store
            .admit(key_id("key"))
            .await
            .unwrap_err()
            .client_error_code(),
        Some("key_daily_budget_exceeded")
    );
    drain(&writer).await;
    assert_eq!(
        status(&database, "key").await.daily_used_usd.canonical(),
        "2.5"
    );
    assert_eq!(
        status(&database, "key").await.weekly_used_usd.canonical(),
        "2.5"
    );
    database.close().await;
}

#[tokio::test]
async fn failed_write_retains_cost_and_retries_without_another_request() {
    let Some(database) = TestDatabase::create("budget_buffer_retry").await else {
        return;
    };
    seed(&database, "key", "1", "0").await;
    let (store, writer) = buffered(database.pool.clone());
    store.admit(key_id("key")).await.unwrap();
    sqlx::raw_sql(
        "create sequence write_attempts;
        create function reject_budget_update() returns trigger language plpgsql as $$ begin
            perform nextval('write_attempts');
            raise exception 'injected settlement failure';
        end $$;
        create trigger reject_budget_update before update on client_key_budget_windows
            for each row execute function reject_budget_update();",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    for (request, amount) in [("retry-a", "0.25"), ("retry-b", "0.5"), ("retry-c", "0.5")] {
        store.settle(charge("key", request, amount)).await.unwrap();
    }
    writer
        .run(WorkerDaemonContext::new(CancellationToken::new()))
        .await
        .unwrap_err();
    for result in futures::future::join_all((0..4).map(|_| store.admit(key_id("key")))).await {
        assert_eq!(
            result.unwrap_err().client_error_code(),
            Some("key_daily_budget_exceeded")
        );
    }
    let attempts: i64 = sqlx::query_scalar("select last_value from write_attempts")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1, "admission never retries writes");
    let rows: i64 = sqlx::query_scalar("select count(*) from client_key_charge_events")
        .fetch_one(&database.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "the entire batch rolls back");
    assert_eq!(
        status(&database, "key").await.daily_used_usd.canonical(),
        "0"
    );
    sqlx::query("drop trigger reject_budget_update on client_key_budget_windows")
        .execute(&database.pool)
        .await
        .unwrap();
    let worker_context = WorkerDaemonContext::new(CancellationToken::new());
    let running_context = worker_context.clone();
    let task = tokio::spawn(async move { writer.run(running_context).await });
    wait_for_writes(&worker_context, 1).await;
    worker_context.cancellation().cancel();
    task.await.unwrap().unwrap();
    assert_eq!(
        status(&database, "key").await.daily_used_usd.canonical(),
        "1.25"
    );
    database.close().await;
}

#[tokio::test]
async fn shutdown_keeps_draining_other_keys_after_one_key_fails() {
    let Some(database) = TestDatabase::create("budget_buffer_drain").await else {
        return;
    };
    let (store, writer) = buffered(database.pool.clone());
    for key in ["broken", "healthy"] {
        seed(&database, key, "1", "0").await;
        store.admit(key_id(key)).await.unwrap();
        store.settle(charge(key, key, "0.25")).await.unwrap();
    }
    sqlx::raw_sql(
        "create function reject_one_budget() returns trigger language plpgsql as $$ begin
            raise exception 'injected settlement failure';
        end $$;
        create trigger reject_one_budget before update on client_key_budget_windows
            for each row when (new.client_api_key_id = 'broken') execute function reject_one_budget();",
    )
    .execute(&database.pool)
    .await
    .unwrap();
    let stop = CancellationToken::new();
    stop.cancel();
    writer
        .run(WorkerDaemonContext::new(stop))
        .await
        .unwrap_err();
    assert_eq!(
        status(&database, "healthy")
            .await
            .daily_used_usd
            .canonical(),
        "0.25"
    );
    assert_eq!(
        status(&database, "broken").await.daily_used_usd.canonical(),
        "0"
    );

    sqlx::query("drop trigger reject_one_budget on client_key_budget_windows")
        .execute(&database.pool)
        .await
        .unwrap();
    drain(&writer).await;
    assert_eq!(
        status(&database, "broken").await.daily_used_usd.canonical(),
        "0.25"
    );
    assert_eq!(
        status(&database, "healthy")
            .await
            .daily_used_usd
            .canonical(),
        "0.25"
    );
    database.close().await;
}

#[tokio::test]
async fn shutdown_keeps_draining_other_keys_while_the_first_key_is_locked() {
    let Some(database) = TestDatabase::create("budget_buffer_locked").await else {
        return;
    };
    let pool = writer_pool(&database, 1, "budget_buffer_locked").await;
    let (store, writer) = buffered(pool.clone());
    for key in ["locked", "healthy"] {
        seed(&database, key, "1", "0").await;
        store.admit(key_id(key)).await.unwrap();
        store.settle(charge(key, key, "0.25")).await.unwrap();
    }
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("select id from client_api_keys where id = 'locked' for update")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let stop = CancellationToken::new();
    stop.cancel();
    tokio::time::timeout(
        Duration::from_secs(4),
        writer.run(WorkerDaemonContext::new(stop)),
    )
    .await
    .expect("shutdown must remain bounded")
    .unwrap_err();
    assert_eq!(
        status(&database, "healthy")
            .await
            .daily_used_usd
            .canonical(),
        "0.25"
    );
    assert_eq!(
        status(&database, "locked").await.daily_used_usd.canonical(),
        "0"
    );
    blocker.rollback().await.unwrap();
    drain(&writer).await;
    for key in ["locked", "healthy"] {
        assert_eq!(
            status(&database, key).await.daily_used_usd.canonical(),
            "0.25"
        );
    }
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn shutdown_revisits_deferred_charges_when_the_lock_clears() {
    let Some(database) = TestDatabase::create("budget_buffer_deferred").await else {
        return;
    };
    let pool = writer_pool(&database, 1, "budget_buffer_deferred").await;
    let (store, writer) = buffered(pool.clone());
    for key in ["locked", "healthy"] {
        seed(&database, key, "1", "0").await;
        store.admit(key_id(key)).await.unwrap();
    }
    for index in 0..33 {
        store
            .settle(charge("locked", &format!("locked-{index}"), "0.01"))
            .await
            .unwrap();
    }
    store
        .settle(charge("healthy", "healthy", "0.25"))
        .await
        .unwrap();
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("select id from client_api_keys where id = 'locked' for update")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let unlock = async {
        tokio::time::timeout(Duration::from_secs(2), async {
            while status(&database, "healthy")
                .await
                .daily_used_usd
                .canonical()
                == "0"
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("healthy key must commit before the lock clears");
        blocker.rollback().await.unwrap();
    };
    tokio::join!(drain(&writer), unlock);
    assert_eq!(
        status(&database, "locked").await.daily_used_usd.canonical(),
        "0.33"
    );
    assert_eq!(
        status(&database, "healthy")
            .await
            .daily_used_usd
            .canonical(),
        "0.25"
    );
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn cancelled_writer_requeues_inflight_cost_for_shutdown_drain() {
    let Some(database) = TestDatabase::create("budget_buffer_cancel").await else {
        return;
    };
    seed(&database, "key", "0", "0").await;
    let name = format!("budget_cancel_{}", uuid::Uuid::new_v4().simple());
    let pool = writer_pool(&database, 2, &name).await;
    let (store, writer) = buffered(pool.clone());
    store.admit(key_id("key")).await.unwrap();
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("select id from client_api_keys for update")
        .fetch_all(&mut *blocker)
        .await
        .unwrap();
    store
        .settle(charge("key", "cancelled", "0.75"))
        .await
        .unwrap();
    let running = writer.clone();
    let task = tokio::spawn(async move {
        running
            .run(WorkerDaemonContext::new(CancellationToken::new()))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let blocked: bool = sqlx::query_scalar("select exists(select 1 from pg_stat_activity where application_name=$1 and wait_event_type='Lock')")
                .bind(&name).fetch_one(&database.pool).await.unwrap();
            if blocked { break; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    blocker.commit().await.unwrap();
    drain(&writer).await;
    assert_eq!(
        status(&database, "key").await.daily_used_usd.canonical(),
        "0.75"
    );
    pool.close().await;
    database.close().await;
}

#[tokio::test]
async fn full_queue_rejects_new_admission_but_keeps_already_completed_costs() {
    let Some(database) = TestDatabase::create("budget_buffer_full").await else {
        return;
    };
    for key in ["key", "other"] {
        seed(&database, key, "0", "0").await;
    }
    let (store, writer) = BufferedClientBudgetStore::with_capacity(
        PgClientBudgetStore::new(database.pool.clone()),
        NonZeroUsize::new(2).unwrap(),
        Arc::new(RecordingDiagnostics),
    );
    for (i, (key, amount)) in [("key", "1"), ("other", "0.25"), ("key", "2")]
        .into_iter()
        .enumerate()
    {
        store
            .settle(charge(key, &format!("fee-{i}"), amount))
            .await
            .unwrap();
    }
    assert_eq!(
        store
            .admit(key_id("key"))
            .await
            .unwrap_err()
            .client_error_code(),
        Some("key_budget_unavailable")
    );
    drain(&writer).await;
    assert_eq!(
        status(&database, "key").await.daily_used_usd.canonical(),
        "3"
    );
    assert_eq!(
        status(&database, "other").await.daily_used_usd.canonical(),
        "0.25"
    );
    database.close().await;
}

#[tokio::test]
async fn stalled_budget_read_has_a_total_admission_deadline() {
    let Some(database) = TestDatabase::create("budget_buffer_deadline").await else {
        return;
    };
    seed(&database, "key", "0", "0").await;
    let (store, _writer) = buffered(database.pool.clone());
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("lock table client_api_keys in access exclusive mode")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let error = tokio::time::timeout(Duration::from_millis(1_500), store.admit(key_id("key")))
        .await
        .expect("budget query must have a total deadline")
        .unwrap_err();
    assert_eq!(error.client_error_code(), Some("key_budget_unavailable"));
    let mut recovery = store.admit(key_id("key"));
    assert!(futures::poll!(&mut recovery).is_pending());
    let std::task::Poll::Ready(Err(error)) = futures::poll!(store.admit(key_id("key"))) else {
        panic!("a stalled recovery must reject concurrent budget reads");
    };
    assert_eq!(error.client_error_code(), Some("key_budget_unavailable"));
    drop(recovery);
    blocker.rollback().await.unwrap();
    store.admit(key_id("key")).await.unwrap();
    for result in futures::future::join_all((0..4).map(|_| store.admit(key_id("key")))).await {
        result.unwrap();
    }
    database.close().await;
}

#[tokio::test]
async fn a_locked_budget_window_does_not_block_other_keys_after_timeout() {
    let Some(database) = TestDatabase::create("budget_window_blocked").await else {
        return;
    };
    for key in ["locked", "free"] {
        seed(&database, key, "1", "0").await;
    }
    let pool = writer_pool(&database, 4, "budget_window_blocked").await;
    let (store, _writer) = buffered(pool.clone());
    let mut blocker = database.pool.begin().await.unwrap();
    sqlx::query("select id from client_api_keys where id='locked' for update")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let blocked = || store.admit(key_id("locked"));
    // 先让快照读消耗一半预算，再只保留 Key 行锁；开窗不能重新获得一秒。
    let mut snapshot = database.pool.begin().await.unwrap();
    sqlx::query("lock table client_key_budget_windows in access exclusive mode")
        .execute(&mut *snapshot)
        .await
        .unwrap();
    let mut first = blocked();
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut first)
            .await
            .is_err()
    );
    snapshot.rollback().await.unwrap();
    let error = tokio::time::timeout(Duration::from_millis(800), first)
        .await
        .expect("opening the window must not restart the admission deadline")
        .unwrap_err();
    assert_eq!(error.client_error_code(), Some("key_budget_unavailable"));
    let mut retry = blocked();
    assert!(futures::poll!(&mut retry).is_pending());
    store.admit(key_id("free")).await.unwrap();
    blocker.rollback().await.unwrap();
    retry.await.unwrap();
    pool.close().await;
    database.close().await;
}

#[derive(Default)]
struct RecordingDiagnostics;

#[async_trait::async_trait]
impl gateway_core::diagnostics::OperationalDiagnostics for RecordingDiagnostics {
    async fn record_failure(
        &self,
        _: gateway_core::diagnostics::OperationalFailure,
    ) -> Result<(), gateway_core::error::StoreError> {
        Ok(())
    }
}
