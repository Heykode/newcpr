//! 验证并发已满的账号参与有界排队，取消或超时后归还队位

use crate::support::{Fixture, context_with_policy, request};
use gateway_core::{
    account::{AccountSelectionPolicy, RotationStrategy},
    concurrency::ConcurrencyQueuePolicy,
    engine::{
        ModelRequestId, RequestAttemptContext,
        provider::{Provider, ProviderStream},
    },
    error::{ProviderError, ProviderErrorKind},
    lifecycle::CancellationToken,
    policy::ClientApiKeyId,
    upstream::UpstreamSendState,
};
use std::{num::NonZeroU32, sync::Arc, time::Duration};

async fn acquire(
    fixture: &Fixture,
    max_waiting: u32,
    timeout: Duration,
    budget: Option<Arc<gateway_core::engine::AccountWaitBudget>>,
    cancellation: CancellationToken,
) -> Result<ProviderStream, ProviderError> {
    let policy = AccountSelectionPolicy::new(
        RotationStrategy::Smart,
        NonZeroU32::MIN,
        std::time::Duration::ZERO,
    )
    .with_queue(ConcurrencyQueuePolicy {
        max_waiting,
        timeout,
    });
    let attempt = RequestAttemptContext::new(
        ModelRequestId::new("req_fixture").unwrap(),
        ClientApiKeyId::new("key_fixture").unwrap(),
    );
    let context = context_with_policy(attempt, policy, cancellation);
    let context = match budget {
        Some(budget) => context.with_account_wait_budget(budget),
        None => context,
    };
    fixture
        .provider
        .clone()
        .execute(request(false), context)
        .await
}

#[tokio::test]
async fn saturated_account_reports_capacity_and_releases_cancelled_queue_position() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    let attempt = |max_waiting, cancellation| {
        acquire(
            &fixture,
            max_waiting,
            Duration::from_secs(2),
            Default::default(),
            cancellation,
        )
    };
    let holder = attempt(0, CancellationToken::new()).await.unwrap();
    let error = attempt(0, CancellationToken::new()).await.err().unwrap();
    assert_eq!(error.kind(), ProviderErrorKind::AccountCapacityUnavailable);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);

    let cancelled = CancellationToken::new();
    let waiter = attempt(1, cancelled.clone());
    tokio::pin!(waiter);
    assert!(futures::poll!(&mut waiter).is_pending());
    let full = attempt(1, CancellationToken::new()).await.err().unwrap();
    assert_eq!(full.kind(), ProviderErrorKind::ConcurrencyQueueFull);
    cancelled.cancel();
    assert_eq!(
        waiter.await.err().unwrap().kind(),
        ProviderErrorKind::Cancelled
    );

    let next = attempt(1, CancellationToken::new());
    tokio::pin!(next);
    assert!(futures::poll!(&mut next).is_pending());
    drop(holder);
    let newcomer = attempt(0, CancellationToken::new()).await.err().unwrap();
    assert_eq!(
        newcomer.kind(),
        ProviderErrorKind::AccountCapacityUnavailable
    );
    let stream = next.await.unwrap();
    let observation = stream.metadata().selection_observation().unwrap();
    assert!(observation.account_selection_wait_ms() > 0);
    let capacity = observation.capacity().unwrap();
    assert_eq!((capacity.used_slots(), capacity.total_slots()), (1, 1));
}

#[tokio::test]
async fn repeated_selection_uses_the_original_account_wait_deadline() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    let holder = acquire(
        &fixture,
        0,
        Duration::ZERO,
        Default::default(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let budget = Some(Arc::new(gateway_core::engine::AccountWaitBudget::new(
        std::time::SystemTime::now() + Duration::from_secs(30),
        Default::default(),
    )));
    let queued = |duration| {
        acquire(
            &fixture,
            1,
            duration,
            budget.clone(),
            CancellationToken::new(),
        )
    };
    let first = queued(Duration::from_millis(15)).await.err().unwrap();
    assert_eq!(first.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
    let second = tokio::time::timeout(Duration::from_secs(1), queued(Duration::from_secs(30)))
        .await
        .expect("an expired wait budget cannot restart")
        .err()
        .unwrap();
    assert_eq!(second.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
    drop(holder);
}

#[tokio::test]
async fn wakeup_rechecks_model_access_before_issuing_a_lease() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    let attempt = |max_waiting| {
        acquire(
            &fixture,
            max_waiting,
            Duration::from_secs(2),
            Default::default(),
            CancellationToken::new(),
        )
    };
    let holder = attempt(0).await.unwrap();
    let waiter = attempt(1);
    tokio::pin!(waiter);
    assert!(futures::poll!(&mut waiter).is_pending());
    fixture.store.primary().catalog.lock().unwrap().take();
    drop(holder);
    let error = waiter.await.err().unwrap();
    assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

fn interval_policy(max_waiting: u32, timeout: Duration) -> AccountSelectionPolicy {
    AccountSelectionPolicy::new(
        RotationStrategy::Sticky,
        NonZeroU32::new(30).unwrap(),
        Duration::from_millis(50),
    )
    .with_queue(ConcurrencyQueuePolicy {
        max_waiting,
        timeout,
    })
}

async fn acquire_interval(
    fixture: &Fixture,
    policy: AccountSelectionPolicy,
    cancellation: CancellationToken,
    chat: bool,
) -> Result<ProviderStream, ProviderError> {
    let input = if chat {
        super::affinity::session_request(
            gateway_protocol::chat_completions::CHAT_PROTOCOL,
            serde_json::json!({"model":"fixture-model","messages":[{"role":"user","content":"hello"}]}),
            serde_json::json!({}),
        )
    } else {
        request(false)
    };
    fixture
        .provider
        .clone()
        .execute(
            input,
            context_with_policy(
                RequestAttemptContext::new(
                    ModelRequestId::new("req_interval").unwrap(),
                    ClientApiKeyId::new("key_fixture").unwrap(),
                ),
                policy,
                cancellation,
            ),
        )
        .await
}

#[tokio::test]
async fn request_interval_waits_with_spare_capacity_and_serializes_five_requests() {
    for chat in [false, true] {
        let fixture = Fixture::new("http://127.0.0.1:1");
        let policy = interval_policy(10, Duration::from_secs(3));
        let runs = (0..5).map(|_| async {
            let stream = acquire_interval(&fixture, policy, CancellationToken::new(), chat)
                .await
                .expect("interval-only contention must wait");
            let started = fixture
                .store
                .primary()
                .last_started_at
                .lock()
                .unwrap()
                .unwrap();
            (stream, started)
        });
        let mut held = futures::future::join_all(runs).await;
        assert_eq!(fixture.store.active_leases(), 5);
        held.sort_by_key(|(_, started)| *started);
        for pair in held.windows(2) {
            assert!(pair[1].1.duration_since(pair[0].1).unwrap() >= Duration::from_millis(50));
        }
        // Do not poll response streams: no upstream traffic is needed to prove admission.
        drop(held);
        assert_eq!(fixture.store.active_leases(), 0);
    }
}

#[tokio::test]
async fn request_interval_uses_the_lease_hint_after_a_stale_ready_snapshot() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    let account = fixture.store.primary();
    account
        .contend_on_next_lease
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let stream = acquire_interval(
        &fixture,
        interval_policy(1, Duration::from_millis(80)),
        CancellationToken::new(),
        false,
    )
    .await
    .expect("the 50 ms lease interval fits in the remaining wait budget");
    assert_eq!(fixture.store.active_leases(), 1);
    drop(stream);
    assert_eq!(fixture.store.active_leases(), 0);
}

#[tokio::test]
async fn request_interval_respects_opt_out_queue_full_cancel_timeout_and_releases_position() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    let policy = interval_policy(1, Duration::from_secs(2));
    *fixture.store.primary().last_started_at.lock().unwrap() =
        Some(std::time::SystemTime::now() + Duration::from_secs(10));
    assert_eq!(
        acquire_interval(
            &fixture,
            interval_policy(0, Duration::from_secs(2)),
            CancellationToken::new(),
            false
        )
        .await
        .err()
        .unwrap()
        .kind(),
        ProviderErrorKind::AccountCapacityUnavailable
    );
    let cancelled = CancellationToken::new();
    let first = acquire_interval(&fixture, policy, cancelled.clone(), false);
    tokio::pin!(first);
    assert!(futures::poll!(&mut first).is_pending());
    let full = acquire_interval(&fixture, policy, CancellationToken::new(), false)
        .await
        .err()
        .unwrap();
    assert_eq!(full.kind(), ProviderErrorKind::ConcurrencyQueueFull);
    cancelled.cancel();
    assert_eq!(
        first.await.err().unwrap().kind(),
        ProviderErrorKind::Cancelled
    );
    let timeout = acquire_interval(
        &fixture,
        interval_policy(1, Duration::from_millis(20)),
        CancellationToken::new(),
        false,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(timeout.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
    *fixture.store.primary().last_started_at.lock().unwrap() = None;
    drop(
        acquire_interval(&fixture, policy, CancellationToken::new(), false)
            .await
            .unwrap(),
    );
    assert_eq!(fixture.store.active_leases(), 0);
}

#[tokio::test]
async fn request_interval_wakeup_rechecks_account_model_access() {
    let fixture = Fixture::new("http://127.0.0.1:1");
    *fixture.store.primary().last_started_at.lock().unwrap() = Some(std::time::SystemTime::now());
    let pending = acquire_interval(
        &fixture,
        interval_policy(1, Duration::from_secs(2)),
        CancellationToken::new(),
        false,
    );
    tokio::pin!(pending);
    assert!(futures::poll!(&mut pending).is_pending());
    fixture.store.primary().catalog.lock().unwrap().take();
    assert_eq!(
        pending.await.err().unwrap().kind(),
        ProviderErrorKind::NoEligibleAccount
    );
    assert_eq!(fixture.store.active_leases(), 0);
}

#[tokio::test]
async fn request_interval_queue_failure_switch_preserves_fixed_owner() {
    use gateway_core::{
        account::ProviderAccountId,
        engine::{AccountAttemptContext, AttemptContext},
    };
    use std::{collections::BTreeSet, time::SystemTime};
    let fixture = Fixture::with_two_accounts("http://127.0.0.1:1");
    let first = ProviderAccountId::new("acct_fixture").unwrap();
    let spare = ProviderAccountId::new("acct_standby").unwrap();
    for (enabled, pinned) in [(true, false), (true, true), (false, false)] {
        let policy = interval_policy(1, Duration::from_millis(20))
            .with_switch_account_on_queue_failure(enabled);
        let context = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_interval").unwrap(),
                ClientApiKeyId::new("key_fixture").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(2),
            policy,
            AccountAttemptContext::new(BTreeSet::new(), pinned.then_some(first.clone()), None)
                .with_account_scope(fixture.store.account_scope()),
            None,
            CancellationToken::new(),
        );
        for id in [&first, &spare] {
            fixture
                .store
                .set_last_started_at(id, Some(SystemTime::now() + Duration::from_secs(10)));
        }
        let pending = fixture.provider.execute(request(false), context);
        tokio::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        fixture.store.set_last_started_at(&spare, None);
        if enabled && !pinned {
            assert_eq!(
                pending.await.unwrap().metadata().provider_account_id(),
                &spare
            );
        } else {
            assert_eq!(
                pending.await.err().unwrap().kind(),
                ProviderErrorKind::ConcurrencyQueueTimeout
            );
        }
        assert_eq!(fixture.store.active_leases(), 0);
    }
}

#[tokio::test]
async fn request_interval_spillover_keeps_only_the_preferred_primary_binding() {
    use crate::support::context_with_scope;
    use gateway_core::account::AccountAffinity;
    use std::time::SystemTime;
    for mode in [
        AccountAffinity::Strict,
        AccountAffinity::Preferred,
        AccountAffinity::Relaxed,
    ] {
        let fixture = Fixture::with_two_accounts("http://127.0.0.1:1");
        let select = || {
            fixture.provider.execute(
                super::affinity::session_request(
                    gateway_protocol::genai::GENAI_PROTOCOL,
                    serde_json::json!({"contents":[]}),
                    serde_json::json!({"headers":{"x-session-id":"interval-session"}}),
                ),
                context_with_scope(
                    RequestAttemptContext::new(
                        ModelRequestId::new("req_interval").unwrap(),
                        ClientApiKeyId::new("key_fixture").unwrap(),
                    ),
                    interval_policy(10, Duration::from_secs(2)).with_account_affinity(mode),
                    CancellationToken::new(),
                    fixture.store.account_scope(),
                ),
            )
        };
        let primary = select().await.unwrap();
        let primary_id = primary.metadata().provider_account_id().clone();
        fixture.store.set_last_started_at(
            &primary_id,
            Some(SystemTime::now() + Duration::from_secs(10)),
        );
        let spillover = select().await.unwrap();
        assert_ne!(spillover.metadata().provider_account_id(), &primary_id);
        let bindings = fixture.store.bindings.lock().unwrap();
        assert_eq!(
            bindings.values().next().unwrap().0.account_id(),
            if mode == AccountAffinity::Preferred {
                &primary_id
            } else {
                spillover.metadata().provider_account_id()
            }
        );
        drop((primary, spillover));
        assert_eq!(fixture.store.active_leases(), 0);
    }
}

#[tokio::test]
async fn request_interval_also_waits_before_count_tokens() {
    use gateway_core::{
        engine::provider::ProviderRequest,
        operation::{Operation, RawJsonPayload, TokenCountRequest},
    };
    let fixture = Fixture::new("http://127.0.0.1:1");
    *fixture.store.primary().last_started_at.lock().unwrap() = Some(std::time::SystemTime::now());
    let input = ProviderRequest::new(
        Operation::CountTokens(TokenCountRequest::from_raw_json(
            RawJsonPayload::new(
                gateway_protocol::genai::GENAI_PROTOCOL,
                br#"{"contents":[]}"#.as_slice().into(),
            )
            .unwrap(),
        )),
        request(false).candidate().clone(),
    );
    let pending = fixture.provider.execute(
        input,
        context_with_policy(
            RequestAttemptContext::new(
                ModelRequestId::new("req_interval_count").unwrap(),
                ClientApiKeyId::new("key_fixture").unwrap(),
            ),
            interval_policy(10, Duration::from_secs(2)),
            CancellationToken::new(),
        ),
    );
    tokio::pin!(pending);
    assert!(futures::poll!(&mut pending).is_pending());
    assert_eq!(fixture.store.active_leases(), 0);
    let stream = pending.await.unwrap();
    assert_eq!(fixture.store.active_leases(), 1);
    drop(stream);
    assert_eq!(fixture.store.active_leases(), 0);
}
