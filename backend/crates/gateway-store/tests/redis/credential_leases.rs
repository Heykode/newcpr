use std::time::Duration;

use gateway_store::redis::{
    CredentialBoundedLeaseAcquisition, CredentialBoundedLeaseRequest, CredentialLeaseRepository,
    CredentialLeaseRequest, CredentialLeaseScope, RedisCredentialLeaseRepository,
};
use redis::aio::ConnectionManager;
use uuid::Uuid;

#[test]
fn credential_lease_rejects_zero_ttl() {
    let request = CredentialLeaseRequest {
        scope: CredentialLeaseScope::OAuthRefresh,
        resource_id: "account-1".to_owned(),
        owner_id: "worker-1".to_owned(),
        ttl: Duration::ZERO,
    };
    assert!(request.validate().is_err());
}

#[tokio::test]
async fn batched_runtime_signals_preserve_every_account_and_input_order() {
    let Some((repository, _connection, _namespace)) = repository().await else {
        return;
    };
    let ids = (0..257)
        .rev()
        .map(|index| format!("batched_{index}"))
        .collect::<Vec<_>>();
    let guard = acquired(
        repository
            .try_acquire_bounded_lease(&scheduling_request(
                &ids[128],
                "batch_owner",
                2,
                Duration::ZERO,
            ))
            .await
            .unwrap(),
    );
    let signals = repository.credential_runtime_signals(&ids).await.unwrap();
    assert_eq!(signals.len(), ids.len());
    for (index, signal) in signals.iter().enumerate() {
        assert_eq!(signal.resource_id, ids[index]);
        assert_eq!(signal.in_flight, u32::from(index == 128));
    }
    assert!(guard.release().await.unwrap());
}

#[test]
fn scheduling_lease_rejects_zero_concurrency() {
    let request = scheduling_request("acct_invalid", "worker-invalid", 0, Duration::ZERO);
    assert!(request.validate().is_err());
}

#[tokio::test]
async fn scheduling_lease_counts_concurrency_interval_and_drop_release() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let resource_id = "acct_runtime_signal";
    let owner_id = "worker-runtime-signal";
    let request = scheduling_request(resource_id, owner_id, 2, Duration::ZERO);

    let first = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("acquire first slot"),
    );
    let first_fence = first.grant().expect("live grant").fencing_token.get();
    let second = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("acquire second slot"),
    );
    let signals = repository
        .credential_runtime_signals(&[resource_id.to_owned()])
        .await
        .expect("load counted runtime signal");
    assert_eq!(signals[0].in_flight, 2);
    assert!(signals[0].last_started_at.is_some());

    let third = repository
        .try_acquire_bounded_lease(&request)
        .await
        .expect("capacity decision");
    assert!(matches!(
        third,
        CredentialBoundedLeaseAcquisition::Busy {
            retry_after: Some(_)
        }
    ));

    assert!(first.release().await.expect("release first slot"));
    let replacement = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("reuse released slot"),
    );
    assert!(
        replacement
            .grant()
            .expect("replacement grant")
            .fencing_token
            .get()
            > first_fence
    );

    drop(second);
    drop(replacement);
    for _ in 0..100 {
        let signals = repository
            .credential_runtime_signals(&[resource_id.to_owned()])
            .await
            .expect("poll Drop release");
        if signals[0].in_flight == 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        repository
            .credential_runtime_signals(&[resource_id.to_owned()])
            .await
            .expect("load released signal")[0]
            .in_flight,
        0
    );

    let interval_request = scheduling_request(
        "acct_interval",
        "worker-interval",
        2,
        Duration::from_secs(30),
    );
    acquired(
        repository
            .try_acquire_bounded_lease(&interval_request)
            .await
            .expect("acquire interval slot"),
    )
    .release()
    .await
    .expect("release interval slot");
    let interval_denied = repository
        .try_acquire_bounded_lease(&interval_request)
        .await
        .expect("interval decision");
    assert!(matches!(
        interval_denied,
        CredentialBoundedLeaseAcquisition::Busy {
            retry_after: Some(value)
        } if value > Duration::ZERO && value <= Duration::from_secs(30)
    ));

    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .expect("list isolated lease keys");
    assert!(!keys.is_empty());
    assert!(
        keys.iter()
            .all(|key| !key.contains(resource_id) && !key.contains(owner_id))
    );
    redis::cmd("DEL")
        .arg(keys)
        .query_async::<i64>(&mut connection)
        .await
        .expect("clean isolated lease keys");
}

#[tokio::test]
async fn scheduling_lease_ttl_and_cache_loss_rebuild_empty_runtime_signal() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let mut request = scheduling_request("acct_crash_ttl", "worker-crash", 1, Duration::ZERO);
    request.ttl = Duration::from_millis(25);
    let crashed = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("acquire crash lease"),
    );
    std::mem::forget(crashed);
    std::thread::sleep(Duration::from_millis(50));

    let recovered = repository
        .credential_runtime_signals(&[request.resource_id.clone()])
        .await
        .expect("clean expired lease");
    assert_eq!(recovered[0].in_flight, 0);
    acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("reacquire after TTL"),
    )
    .release()
    .await
    .expect("release recovered lease");

    let cached = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("acquire before cache loss"),
    );
    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .expect("list isolated cache keys");
    redis::cmd("DEL")
        .arg(keys)
        .query_async::<i64>(&mut connection)
        .await
        .expect("simulate Redis cache loss");
    std::mem::forget(cached);

    let rebuilt = repository
        .credential_runtime_signals(&[request.resource_id.clone()])
        .await
        .expect("rebuild empty runtime signal");
    assert_eq!(rebuilt[0].in_flight, 0);
    assert_eq!(rebuilt[0].last_started_at, None);
    acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .expect("acquire after cache rebuild"),
    )
    .release()
    .await
    .expect("release rebuilt lease");
}

#[tokio::test]
async fn scheduling_cursor_is_shared_across_processes_and_isolated_by_client_and_provider() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let peer = RedisCredentialLeaseRepository::new(connection.clone(), &namespace)
        .expect("peer repository");

    let primary = gateway_core::policy::ClientApiKeyId::new("key_primary").expect("client key");
    let secondary = gateway_core::policy::ClientApiKeyId::new("key_secondary").expect("client key");
    let openai = gateway_core::routing::ProviderKind::new("openai").expect("provider");
    let xai = gateway_core::routing::ProviderKind::new("xai").expect("provider");

    assert_eq!(
        repository
            .advance_scheduling_cursor(&primary, &openai)
            .await
            .expect("first cursor"),
        0
    );
    assert_eq!(
        peer.advance_scheduling_cursor(&primary, &openai)
            .await
            .expect("shared cursor"),
        1
    );
    assert_eq!(
        peer.advance_scheduling_cursor(&secondary, &openai)
            .await
            .expect("client-isolated cursor"),
        0
    );
    assert_eq!(
        peer.advance_scheduling_cursor(&primary, &xai)
            .await
            .expect("provider-isolated cursor"),
        0
    );

    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .expect("list cursor keys");
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|key| {
        !key.contains("key_primary")
            && !key.contains("key_secondary")
            && !key.contains("openai")
            && !key.contains("xai")
    }));
    redis::cmd("DEL")
        .arg(keys)
        .query_async::<i64>(&mut connection)
        .await
        .expect("clean cursor keys");
}

#[tokio::test]
async fn cancelled_acquisition_only_releases_its_own_capacity_grant() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let request = CredentialBoundedLeaseRequest {
        scope: CredentialLeaseScope::OAuthRefreshCapacity,
        ..scheduling_request("refresh-capacity", "same-owner", 2, Duration::ZERO)
    };
    // 预热脚本并保留同一 owner 的另一个名额，不能用资源或 owner 批量删除。
    let first = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .unwrap(),
    );
    let mut pending = repository.try_acquire_bounded_lease(&request);
    assert!(futures::poll!(&mut pending).is_pending());
    assert!(matches!(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .unwrap(),
        CredentialBoundedLeaseAcquisition::Busy { .. }
    ));
    drop(pending);
    let replacement = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let CredentialBoundedLeaseAcquisition::Acquired(guard) = repository
                .try_acquire_bounded_lease(&request)
                .await
                .unwrap()
            {
                break guard;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled capacity grant must not wait for TTL");
    assert!(first.release().await.unwrap());
    assert!(replacement.release().await.unwrap());
}

#[tokio::test]
async fn cancelled_acquisition_releases_refresh_and_task_leases_before_guard_creation() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    for scope in [
        CredentialLeaseScope::OAuthRefresh,
        CredentialLeaseScope::QuotaRefresh,
        CredentialLeaseScope::ProviderTask,
    ] {
        let request = CredentialLeaseRequest {
            scope,
            resource_id: "pending".to_owned(),
            owner_id: "worker".to_owned(),
            ttl: Duration::from_secs(60),
        };
        let acquire = || Box::pin(repository.try_acquire_guard(request.clone()));
        assert!(acquire().await.unwrap().unwrap().release().await.unwrap());
        let mut pending = acquire();
        assert!(futures::poll!(&mut pending).is_pending());
        // 不再轮询申请，通过互斥结果确认 Redis 已经写入。
        assert!(acquire().await.unwrap().is_none());
        drop(pending);
        let next = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(guard) = acquire().await.unwrap() {
                    break guard;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancelled exclusive grant must not wait for TTL");
        assert!(next.release().await.unwrap());
    }
}

#[tokio::test]
async fn generic_refresh_guard_is_exclusive_and_released_on_drop() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let request = CredentialLeaseRequest {
        scope: CredentialLeaseScope::OAuthRefresh,
        resource_id: "acct_refresh_guard".to_owned(),
        owner_id: "worker-refresh-1".to_owned(),
        ttl: Duration::from_secs(60),
    };
    let guard = repository
        .try_acquire_guard(request.clone())
        .await
        .expect("acquire refresh guard")
        .expect("first refresh lease is available");
    let competing = CredentialLeaseRequest {
        owner_id: "worker-refresh-2".to_owned(),
        ..request.clone()
    };
    let quota = CredentialLeaseRequest {
        scope: CredentialLeaseScope::QuotaRefresh,
        ..competing.clone()
    };
    let quota_guard = repository
        .try_acquire_guard(quota.clone())
        .await
        .unwrap()
        .expect("quota lookup must not block OAuth rotation");
    assert!(repository.try_acquire_guard(quota).await.unwrap().is_none());
    assert!(quota_guard.release().await.unwrap());
    assert!(
        repository
            .try_acquire_guard(competing.clone())
            .await
            .expect("attempt competing refresh guard")
            .is_none()
    );

    drop(guard);
    let mut replacement = None;
    for _ in 0..100 {
        replacement = repository
            .try_acquire_guard(competing.clone())
            .await
            .expect("poll released refresh guard");
        if replacement.is_some() {
            break;
        }
        tokio::task::yield_now().await;
    }
    replacement
        .expect("refresh guard released by Drop")
        .release()
        .await
        .expect("release replacement refresh guard");

    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .expect("list isolated refresh keys");
    if !keys.is_empty() {
        redis::cmd("DEL")
            .arg(keys)
            .query_async::<i64>(&mut connection)
            .await
            .expect("clean isolated refresh keys");
    }
}

#[tokio::test]
async fn refresh_capacity_is_shared_across_provider_callers() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let request = |owner_id: &str| CredentialBoundedLeaseRequest {
        scope: CredentialLeaseScope::OAuthRefreshCapacity,
        resource_id: "oauth-refresh-global".to_owned(),
        owner_id: owner_id.to_owned(),
        max_concurrent: 2,
        request_interval: Duration::ZERO,
        ttl: Duration::from_secs(60),
    };

    let openai = acquired(
        repository
            .try_acquire_bounded_lease(&request("openai-worker"))
            .await
            .expect("acquire OpenAI capacity"),
    );
    let xai = acquired(
        repository
            .try_acquire_bounded_lease(&request("xai-worker"))
            .await
            .expect("acquire xAI capacity"),
    );
    assert!(matches!(
        repository
            .try_acquire_bounded_lease(&request("second-openai-worker"))
            .await
            .expect("read shared capacity"),
        CredentialBoundedLeaseAcquisition::Busy { .. }
    ));

    openai.release().await.expect("release OpenAI capacity");
    acquired(
        repository
            .try_acquire_bounded_lease(&request("replacement-xai-worker"))
            .await
            .expect("reuse shared capacity"),
    )
    .release()
    .await
    .expect("release replacement capacity");
    xai.release().await.expect("release xAI capacity");

    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .expect("list isolated capacity keys");
    if !keys.is_empty() {
        redis::cmd("DEL")
            .arg(keys)
            .query_async::<i64>(&mut connection)
            .await
            .expect("clean isolated capacity keys");
    }
}

fn scheduling_request(
    resource_id: &str,
    owner_id: &str,
    max_concurrent: u32,
    request_interval: Duration,
) -> CredentialBoundedLeaseRequest {
    CredentialBoundedLeaseRequest {
        scope: CredentialLeaseScope::ProviderAccount,
        resource_id: resource_id.to_owned(),
        owner_id: owner_id.to_owned(),
        max_concurrent,
        request_interval,
        ttl: Duration::from_secs(60),
    }
}

fn acquired(
    acquisition: CredentialBoundedLeaseAcquisition,
) -> gateway_store::redis::CredentialLeaseGuard {
    match acquisition {
        CredentialBoundedLeaseAcquisition::Acquired(guard) => guard,
        CredentialBoundedLeaseAcquisition::Busy { retry_after } => {
            panic!("expected acquired lease, retry after {retry_after:?}")
        }
    }
}

async fn repository() -> Option<(RedisCredentialLeaseRepository, ConnectionManager, String)> {
    let redis_url = crate::support::test_env("CPR_TEST_REDIS_URL")?;
    let client = redis::Client::open(redis_url).expect("valid CPR_TEST_REDIS_URL");
    let connection = client
        .get_connection_manager()
        .await
        .expect("connect test Redis");
    let namespace = format!("gateway-store-lease-test-{}", Uuid::new_v4());
    let repository = RedisCredentialLeaseRepository::new(connection.clone(), &namespace)
        .expect("valid test namespace");
    Some((repository, connection, namespace))
}
use std::collections::BTreeMap;

#[tokio::test]
async fn runtime_signals_preserve_order_and_counts_across_batches() {
    let Some((repository, _, _)) = repository().await else {
        return;
    };
    let mut ids = (0..3000)
        .map(|index| format!("acct_batch_{index}"))
        .collect::<Vec<_>>();
    let mut guards = Vec::new();
    let mut expected = BTreeMap::new();
    for (index, count) in [(0, 1), (127, 2), (128, 1), (500, 2), (2999, 1)] {
        for _ in 0..count {
            let request = scheduling_request(&ids[index], "batch-test", 2, Duration::ZERO);
            let guard = acquired(
                repository
                    .try_acquire_bounded_lease(&request)
                    .await
                    .unwrap(),
            );
            let started = guard.grant().unwrap().expires_at - chrono::Duration::seconds(60);
            expected.insert(ids[index].clone(), (count, Some(started)));
            guards.push(guard);
        }
    }
    let expired_request = CredentialBoundedLeaseRequest {
        ttl: Duration::from_millis(25),
        ..scheduling_request(&ids[256], "expired-batch-test", 1, Duration::ZERO)
    };
    let expired = acquired(
        repository
            .try_acquire_bounded_lease(&expired_request)
            .await
            .unwrap(),
    );
    guards.push(expired);
    // 长租约保留同一个 ZSET，确保读取会清除已过期成员而非只依赖整个 key 到期
    let live_request = scheduling_request(&ids[256], "live-batch-test", 2, Duration::ZERO);
    let live = acquired(
        repository
            .try_acquire_bounded_lease(&live_request)
            .await
            .unwrap(),
    );
    let started = live.grant().unwrap().expires_at - chrono::Duration::seconds(60);
    expected.insert(ids[256].clone(), (1, Some(started)));
    guards.push(live);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 调用方的顺序与重复项不因批处理而被排序或去重
    ids.extend([ids[127].clone(), ids[257].clone()]);
    ids.reverse();
    let signals = repository.credential_runtime_signals(&ids).await.unwrap();
    assert_eq!(signals.len(), ids.len());
    for (signal, id) in signals.iter().zip(&ids) {
        assert_eq!(&signal.resource_id, id);
        let (count, started) = expected.get(id).copied().unwrap_or((0, None));
        assert_eq!(signal.in_flight, count, "{id}");
        assert_eq!(signal.last_started_at, started, "{id}");
    }
    for guard in guards {
        guard.release().await.unwrap();
    }
}

#[tokio::test]
async fn runtime_signals_reject_invalid_data_instead_of_returning_a_partial_pool() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    assert!(
        repository
            .credential_runtime_signals(&[])
            .await
            .unwrap()
            .is_empty()
    );
    let ids = (0..300)
        .map(|index| format!("acct_invalid_signal_{index}"))
        .collect::<Vec<_>>();
    let request = scheduling_request(&ids[299], "invalid-signal-test", 1, Duration::ZERO);
    let guard = acquired(
        repository
            .try_acquire_bounded_lease(&request)
            .await
            .unwrap(),
    );
    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*:last-started"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .unwrap();
    assert_eq!(keys.len(), 1);
    redis::cmd("SET")
        .arg(&keys[0])
        .arg("invalid-timestamp")
        .query_async::<()>(&mut connection)
        .await
        .unwrap();
    assert!(matches!(
        repository
            .credential_runtime_signals(&ids)
            .await
            .unwrap_err(),
        gateway_store::StoreError::InvalidData { .. }
    ));
    guard.release().await.unwrap();
}

#[tokio::test]
async fn native_interval_wait_serializes_five_atomic_redis_admissions() {
    use gateway_core::{
        account::{
            AccountCandidate, AccountEligibilityPolicy, AccountRuntimeSignals,
            AccountSelectionContext, AccountSelectionPolicy, AccountSelector, CredentialRevision,
            CredentialState, ProviderAccount, ProviderAccountId, QuotaState, RotationStrategy,
        },
        concurrency::{
            CapacityWait, ConcurrencyQueuePolicy, ConcurrencyWaitBudget, ConcurrencyWaitQueue,
        },
        routing::ProviderKind,
    };
    use std::{num::NonZeroU32, time::SystemTime};
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let queue = ConcurrencyWaitQueue::default();
    let account = ProviderAccount::new(
        ProviderAccountId::new("acct_native_interval").unwrap(),
        ProviderKind::new("antigravity").unwrap(),
        "Synthetic".into(),
        Some("synthetic-subject".into()),
        "oauth".into(),
        CredentialRevision::new(1).unwrap(),
        None,
    )
    .with_account_facts(
        true,
        CredentialState::Ready,
        QuotaState::unknown(),
        None,
        None,
    );
    let interval = Duration::from_millis(50);
    let runs = (0..5).map(|index| {
        let repository = &repository;
        let queue = &queue;
        let account = &account;
        async move {
            let budget = ConcurrencyWaitBudget::default();
            let mut waiting = CapacityWait::new(
                queue,
                ConcurrencyQueuePolicy {
                    max_waiting: 10,
                    timeout: Duration::from_secs(5),
                },
                None,
                &budget,
            )
            .with_periodic_recheck(true);
            let ids = [account.id().as_str().to_owned()];
            loop {
                let signal = repository
                    .credential_runtime_signals(&ids)
                    .await
                    .unwrap()
                    .remove(0);
                let candidates = [AccountCandidate {
                    planned_weekly_reset: None,
                    account: account.clone(),
                    signals: AccountRuntimeSignals {
                        shift_usage: None,
                        in_flight: signal.in_flight,
                        recent_requests: 0,
                        last_started_at: signal.last_started_at.map(Into::into),
                        quota_reset_at: None,
                        quota_reset_windows: None,
                        quota_remaining_rank: None,
                        rate_limited_until: None,
                        failure_rate_basis_points: None,
                        first_output_latency_ms: None,
                    },
                }];
                let ctx = AccountSelectionContext {
                    bound_session_account: None,
                    policy: AccountSelectionPolicy::new(
                        RotationStrategy::Sticky,
                        NonZeroU32::new(30).unwrap(),
                        interval,
                    ),
                    now: SystemTime::now(),
                    excluded_accounts: Default::default(),
                    waiting_counts: Default::default(),
                    allow_codex_quota_overdraft: false,
                    preferred_account: None,
                    preferred_account_overrides_weight: false,
                    round_robin_cursor: 0,
                    eligibility: AccountEligibilityPolicy::Enforce,
                    account_scope: None,
                    reserved_concurrency: 0,
                };
                let mut lease_rechecks = std::collections::BTreeMap::new();
                if waiting.can_try(account.id())
                    && AccountSelector.select(&candidates, &ctx).is_some()
                {
                    let acquisition = repository
                        .try_acquire_bounded_lease(&scheduling_request(
                            account.id().as_str(),
                            &format!("worker-{index}"),
                            30,
                            interval,
                        ))
                        .await
                        .unwrap();
                    match acquisition {
                        CredentialBoundedLeaseAcquisition::Acquired(guard) => {
                            // Redis grant timestamps are authoritative, not local completion timing.
                            let started =
                                guard.grant().unwrap().expires_at - chrono::Duration::seconds(60);
                            return (guard, started);
                        }
                        CredentialBoundedLeaseAcquisition::Busy {
                            retry_after: Some(delay),
                        } => {
                            lease_rechecks
                                .insert(account.id().clone(), std::time::Instant::now() + delay);
                        }
                        CredentialBoundedLeaseAcquisition::Busy { retry_after: None } => {}
                    }
                }
                let keys = AccountSelector.wait_candidates(&candidates, &ctx);
                assert_eq!(keys, vec![account.id().clone()]);
                AccountSelector
                    .wait_for_capacity(&mut waiting, &keys, &candidates, &ctx, &lease_rechecks)
                    .await
                    .unwrap();
            }
        }
    });
    let mut held = futures::future::join_all(runs).await;
    held.sort_by_key(|(_, started)| *started);
    for pair in held.windows(2) {
        assert!((pair[1].1 - pair[0].1).num_milliseconds() >= 50);
    }
    let ids = [account.id().as_str().to_owned()];
    assert_eq!(
        repository.credential_runtime_signals(&ids).await.unwrap()[0].in_flight,
        5
    );
    assert!(!queue.has_waiters(account.id()));
    for (guard, _) in held {
        assert!(guard.release().await.unwrap());
    }
    assert_eq!(
        repository.credential_runtime_signals(&ids).await.unwrap()[0].in_flight,
        0
    );
    let keys = redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async::<Vec<String>>(&mut connection)
        .await
        .unwrap();
    if !keys.is_empty() {
        redis::cmd("DEL")
            .arg(keys)
            .query_async::<i64>(&mut connection)
            .await
            .unwrap();
    }
}
