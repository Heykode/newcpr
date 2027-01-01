use std::time::Duration;

use chrono::{DateTime, Utc};
use gateway_core::engine::{ModelRequestId, admission::ClientAdmissionPort};
use gateway_core::lifecycle::{CancellationToken, Deadline};
use gateway_core::policy::ClientApiKeyId;
use gateway_store::redis::{
    ClientAdmissionDecision, ClientAdmissionLimits, ClientAdmissionRecentRequest,
    ClientAdmissionRejection, ClientAdmissionRepository, ClientAdmissionRequest,
    ClientAdmissionRestore, ClientAdmissionRestoreResult, ClientAdmissionRunningRequest,
    RedisClientAdmissionRepository,
};
use redis::aio::ConnectionManager;
use uuid::Uuid;

#[tokio::test]
async fn request_renewal_keeps_concurrency_without_charging_rpm_and_stops_on_drop() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key = ClientApiKeyId::new("key_renewal").unwrap();
    let request = ModelRequestId::new("req_renewal").unwrap();
    repository
        .admit_client_request(&admission_request(
            request.as_str(),
            key.as_str(),
            Duration::from_secs(30),
        ))
        .await
        .unwrap();
    let keys = namespace_keys(&mut connection, &namespace).await;
    let active = key_with_suffix(&keys, ":active");
    let recent = key_with_suffix(&keys, ":requests");
    let rpm_before: Vec<(String, f64)> = redis::cmd("ZRANGE")
        .arg(recent)
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .query_async(&mut connection)
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    let guard = ClientAdmissionPort::maintain(
        &repository,
        &key,
        &request,
        Deadline::default(),
        None,
        cancellation.clone(),
    );
    wait_for_renewal(&mut connection, active, request.as_str()).await;
    let short =
        (redis_now(&mut connection).await + chrono::Duration::seconds(15)).timestamp_millis();
    redis::cmd("ZADD")
        .arg(active)
        .arg(short)
        .arg(request.as_str())
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(201)).await;
    tokio::time::resume();
    wait_for_renewal(&mut connection, active, request.as_str()).await;
    let rpm_after: Vec<(String, f64)> = redis::cmd("ZRANGE")
        .arg(recent)
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .query_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(rpm_before, rpm_after, "renewal is not a second admission");
    assert!(!cancellation.is_cancelled());
    drop(guard);
    tokio::task::yield_now().await;
    redis::cmd("ZADD")
        .arg(active)
        .arg(short)
        .arg(request.as_str())
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(201)).await;
    tokio::time::resume();
    tokio::task::yield_now().await;
    let score: i64 = redis::cmd("ZSCORE")
        .arg(active)
        .arg(request.as_str())
        .query_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(score, short, "dropping the owner stops renewal");
    repository
        .release_client_request(key.as_str(), request.as_str())
        .await
        .unwrap();
    delete_namespace_keys(&mut connection, &namespace).await;
}

#[tokio::test]
async fn renewal_cannot_resurrect_expired_released_or_cancelled_admission() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key = ClientApiKeyId::new("key_lost_renewal").unwrap();
    for reason in ["expired", "released", "cancelled"] {
        let request = ModelRequestId::new(format!("req_{reason}")).unwrap();
        repository
            .admit_client_request(&admission_request(
                request.as_str(),
                key.as_str(),
                Duration::from_secs(30),
            ))
            .await
            .unwrap();
        let keys = namespace_keys(&mut connection, &namespace).await;
        let active = key_with_suffix(&keys, ":active");
        match reason {
            "expired" => {
                redis::cmd("ZADD")
                    .arg(active)
                    .arg(1)
                    .arg(request.as_str())
                    .query_async::<i64>(&mut connection)
                    .await
                    .unwrap();
            }
            "released" => {
                repository
                    .release_client_request(key.as_str(), request.as_str())
                    .await
                    .unwrap();
            }
            _ => {
                ClientAdmissionPort::cancel_admission(&repository, &key, &request)
                    .await
                    .unwrap();
            }
        }
        let cancellation = CancellationToken::new();
        let guard = ClientAdmissionPort::maintain(
            &repository,
            &key,
            &request,
            Deadline::default(),
            None,
            cancellation.clone(),
        );
        tokio::time::timeout(Duration::from_secs(2), cancellation.cancelled())
            .await
            .expect("lost ownership cancels execution");
        let score: Option<i64> = redis::cmd("ZSCORE")
            .arg(active)
            .arg(request.as_str())
            .query_async(&mut connection)
            .await
            .unwrap();
        assert!(
            score.is_none_or(|score| score == 1),
            "lost member must never become live"
        );
        drop(guard);
    }
    delete_namespace_keys(&mut connection, &namespace).await;
}

async fn wait_for_renewal(connection: &mut ConnectionManager, active: &str, request: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let score: Option<i64> = redis::cmd("ZSCORE")
                .arg(active)
                .arg(request)
                .query_async(connection)
                .await
                .unwrap();
            if score.is_some_and(|score| score > Utc::now().timestamp_millis() + 500_000) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("live owner renews its bounded lease");
}

#[test]
fn client_admission_rejects_zero_ttl() {
    for ttl in [Duration::ZERO, Duration::from_nanos(999_999)] {
        assert!(
            admission_request("request-1", "key-1", ttl)
                .validate()
                .is_err()
        );
    }
    admission_request("request-1", "key-1", Duration::from_millis(1))
        .validate()
        .unwrap();
}

#[tokio::test]
async fn submillisecond_grant_cannot_consume_rpm_without_a_live_slot() {
    let Some((repo, mut redis, namespace)) = repository().await else {
        return;
    };
    let mut request = admission_request("short", "key", Duration::from_micros(999));
    request.limits.max_concurrency = 1;
    request.limits.requests_per_minute = 1;
    assert!(repo.admit_client_request(&request).await.is_err());
    assert!(namespace_keys(&mut redis, &namespace).await.is_empty());
    request.model_request_id = "next".to_owned();
    request.lease_ttl = Duration::from_secs(30);
    assert_eq!(
        repo.admit_client_request(&request).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    delete_namespace_keys(&mut redis, &namespace).await;
}

#[tokio::test]
async fn monitor_reads_live_key_leases_without_mutation_and_observes_release() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key = "monitor-key";
    for id in ["first", "second"] {
        repository
            .admit_client_request(&admission_request(id, key, Duration::from_secs(30)))
            .await
            .expect("admit");
    }
    let keys = namespace_keys(&mut connection, &namespace).await;
    let active = key_with_suffix(&keys, ":active");
    redis::cmd("ZADD")
        .arg(active)
        .arg(1)
        .arg("expired")
        .query_async::<i64>(&mut connection)
        .await
        .unwrap();
    let ttl = pttl(&mut connection, active).await;
    let counts = repository
        .active_counts(&[key.to_owned(), "empty-key".to_owned()])
        .await
        .unwrap();
    assert_eq!(counts[key], 2);
    assert_eq!(counts["empty-key"], 0);
    use gateway_admin::{model::observability::QueueCounts, ports::store::QueueStore};
    use gateway_store::redis::{RedisCredentialLeaseRepository, RedisQueueStore};
    let queues = RedisQueueStore::new(
        RedisCredentialLeaseRepository::new(connection.clone(), &namespace).unwrap(),
        repository.clone(),
    );
    let ids = [
        ClientApiKeyId::new(key).unwrap(),
        ClientApiKeyId::new("empty-key").unwrap(),
    ];
    let ticket = repository
        .admission_wait_queue()
        .enqueue(
            &ids[..1],
            2,
            std::time::Instant::now() + Duration::from_secs(10),
        )
        .unwrap();
    assert_eq!(
        queues.keys(&ids).await,
        [
            QueueCounts {
                waiting: Some(1),
                in_flight: Some(2)
            },
            QueueCounts {
                waiting: Some(0),
                in_flight: Some(0)
            },
        ]
    );
    drop(ticket);
    assert_eq!(queues.keys(&ids).await[0].waiting, Some(0));
    assert_eq!(
        zcard(&mut connection, active).await,
        3,
        "read must not prune"
    );
    assert!(
        pttl(&mut connection, active).await <= ttl,
        "read must not renew"
    );
    repository
        .release_client_request(key, "first")
        .await
        .unwrap();
    assert_eq!(
        repository.active_counts(&[key.to_owned()]).await.unwrap()[key],
        1
    );
    assert_eq!(
        namespace_keys(&mut connection, &namespace).await.len(),
        keys.len()
    );
    delete_namespace_keys(&mut connection, &namespace).await;
}

#[tokio::test]
async fn configured_limits_above_lua_integer_precision_allow_requests() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let mut request = admission_request("req_large_limits", "key-1", Duration::from_secs(30));
    request.limits.max_concurrency = 1_u64 << 53;
    request.limits.requests_per_minute = i64::MAX as u64;
    assert_eq!(
        repository.admit_client_request(&request).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    delete_namespace_keys(&mut connection, &namespace).await;
}

#[test]
fn client_admission_restore_rejects_duplicate_request_ids() {
    let started_at = Utc::now();
    let recovery = ClientAdmissionRestore {
        client_api_key_ref: "key-1".to_owned(),
        recent_requests: vec![
            recent_request("request-1", started_at),
            recent_request("request-1", started_at),
        ],
        running_requests: Vec::new(),
    };
    assert!(recovery.validate().is_err());
}

#[tokio::test]
async fn buffered_release_wakes_the_key_head_only_after_redis_removes_the_lease() {
    use std::{sync::Arc, time::Instant};

    use futures::FutureExt;
    use gateway_core::{
        engine::{ModelRequestId, admission::ClientAdmissionPort},
        lifecycle::CancellationToken,
        policy::ClientApiKeyId,
        task::{DaemonTask, WorkerDaemonContext},
    };
    use gateway_store::redis::BufferedClientAdmissionPort;

    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key = ClientApiKeyId::new("key_wake").unwrap();
    let id = ModelRequestId::new("req_wake").unwrap();
    let mut request = admission_request(id.as_str(), key.as_str(), Duration::from_secs(30));
    request.limits.max_concurrency = 1;
    assert_eq!(
        repository.admit_client_request(&request).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    let repository = Arc::new(repository);
    let (buffer, writer) = BufferedClientAdmissionPort::new(repository.clone());
    let head = buffer
        .admission_wait_queue()
        .enqueue(
            std::slice::from_ref(&key),
            1,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
    assert!(buffer.release(&key, &id).await.unwrap());
    assert!(head.retry().now_or_never().is_none());
    request.model_request_id = "req_next".to_owned();
    assert_eq!(
        repository.admit_client_request(&request).await.unwrap(),
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::ConcurrencyLimited)
    );

    let stop = CancellationToken::new();
    stop.cancel();
    writer.run(WorkerDaemonContext::new(stop)).await.unwrap();
    assert_eq!(head.retry().now_or_never(), Some(Ok(())));
    assert!(!repository.release(&key, &id).await.unwrap());
    assert!(head.retry().now_or_never().is_none());
    assert_eq!(
        repository.admit_client_request(&request).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    delete_namespace_keys(&mut connection, &namespace).await;
}

#[tokio::test]
async fn restore_rebuilds_lost_cache_without_overwriting_new_admission() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key_ref = "key-cache-recovery";
    let old = admission_request("request-before-crash", key_ref, Duration::from_secs(30));
    assert_eq!(
        repository
            .admit_client_request(&old)
            .await
            .expect("admit request before cache loss"),
        ClientAdmissionDecision::Granted
    );
    delete_namespace_keys(&mut connection, &namespace).await;

    let live = admission_request("request-after-crash", key_ref, Duration::from_secs(30));
    assert_eq!(
        repository
            .admit_client_request(&live)
            .await
            .expect("admit concurrent request after cache loss"),
        ClientAdmissionDecision::Granted
    );
    let redis_now = redis_now(&mut connection).await;
    let recovery = ClientAdmissionRestore {
        client_api_key_ref: key_ref.to_owned(),
        recent_requests: vec![
            recent_request(
                "request-before-crash",
                redis_now - chrono::Duration::seconds(2),
            ),
            recent_request(
                "request-after-crash",
                redis_now - chrono::Duration::seconds(1),
            ),
        ],
        running_requests: vec![
            running_request(
                "request-before-crash",
                redis_now + chrono::Duration::seconds(180),
            ),
            running_request(
                "request-after-crash",
                redis_now + chrono::Duration::seconds(30),
            ),
        ],
    };

    let restored = repository
        .restore_client_admission(&recovery)
        .await
        .expect("merge durable facts into live admission state");
    assert_eq!(
        restored,
        ClientAdmissionRestoreResult {
            restored_recent_requests: 1,
            restored_running_requests: 1,
        }
    );
    assert_eq!(
        repository
            .restore_client_admission(&recovery)
            .await
            .expect("repeat idempotent recovery"),
        ClientAdmissionRestoreResult {
            restored_recent_requests: 0,
            restored_running_requests: 0,
        }
    );

    let keys = namespace_keys(&mut connection, &namespace).await;
    assert_eq!(
        zcard(&mut connection, key_with_suffix(&keys, ":active")).await,
        2
    );
    assert_eq!(
        zcard(&mut connection, key_with_suffix(&keys, ":requests")).await,
        2
    );
    let active_ttl = pttl(&mut connection, key_with_suffix(&keys, ":active")).await;
    assert!((230_000..=245_000).contains(&active_ttl));

    let mut probe = admission_request("request-probe", key_ref, Duration::from_secs(30));
    probe.limits.requests_per_minute = 3;
    assert_eq!(
        repository
            .admit_client_request(&probe)
            .await
            .expect("enforce restored concurrency"),
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::ConcurrencyLimited)
    );
    assert!(
        repository
            .release_client_request(key_ref, "request-before-crash")
            .await
            .expect("release restored request by durable ID")
    );
    assert_eq!(
        repository
            .admit_client_request(&probe)
            .await
            .expect("reuse released restored slot within RPM limit"),
        ClientAdmissionDecision::Granted
    );
    assert!(
        repository
            .release_client_request(key_ref, "request-after-crash")
            .await
            .expect("release admission created during recovery")
    );
    let mut rate_probe = admission_request("request-rate-probe", key_ref, Duration::from_secs(30));
    rate_probe.limits.requests_per_minute = 3;
    assert_eq!(
        repository
            .admit_client_request(&rate_probe)
            .await
            .expect("enforce restored RPM without duplicate request facts"),
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::RateLimited)
    );

    repository
        .clear_client_admission(key_ref)
        .await
        .expect("clean client admission state");
}

#[tokio::test]
async fn restore_uses_redis_time_for_window_and_running_expiry_boundaries() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key_ref = "key-time-boundary";
    let redis_now = redis_now(&mut connection).await;
    let recovery = ClientAdmissionRestore {
        client_api_key_ref: key_ref.to_owned(),
        recent_requests: vec![
            recent_request(
                "request-at-cutoff",
                redis_now - chrono::Duration::seconds(60),
            ),
            recent_request(
                "request-inside-window",
                redis_now - chrono::Duration::seconds(59),
            ),
        ],
        running_requests: vec![
            running_request(
                "request-expired",
                redis_now - chrono::Duration::milliseconds(1),
            ),
            running_request("request-live", redis_now + chrono::Duration::seconds(180)),
        ],
    };

    assert_eq!(
        repository
            .restore_client_admission(&recovery)
            .await
            .expect("restore time-boundary facts"),
        ClientAdmissionRestoreResult {
            restored_recent_requests: 1,
            restored_running_requests: 1,
        }
    );
    let keys = namespace_keys(&mut connection, &namespace).await;
    let request_members = zmembers(&mut connection, key_with_suffix(&keys, ":requests")).await;
    assert_eq!(request_members, vec!["request-inside-window"]);
    let active_members = zmembers(&mut connection, key_with_suffix(&keys, ":active")).await;
    assert_eq!(active_members, vec!["request-live"]);
    let active_ttl = pttl(&mut connection, key_with_suffix(&keys, ":active")).await;
    assert!((230_000..=245_000).contains(&active_ttl));
    assert!(
        repository
            .release_client_request(key_ref, "request-live")
            .await
            .expect("release live recovered request")
    );

    repository
        .clear_client_admission(key_ref)
        .await
        .expect("clean time-boundary state");
}

#[tokio::test]
async fn restore_rejects_future_window_fact_without_partial_write() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let redis_now = redis_now(&mut connection).await;
    let recovery = ClientAdmissionRestore {
        client_api_key_ref: "key-future-fact".to_owned(),
        recent_requests: vec![
            recent_request("request-valid", redis_now - chrono::Duration::seconds(1)),
            recent_request("request-future", redis_now + chrono::Duration::seconds(10)),
        ],
        running_requests: Vec::new(),
    };

    assert!(
        repository
            .restore_client_admission(&recovery)
            .await
            .is_err()
    );
    assert!(namespace_keys(&mut connection, &namespace).await.is_empty());
}

#[tokio::test]
async fn waiting_checks_do_not_charge_rpm_and_rate_limits_take_precedence() {
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    let key = "key-queue";
    let mut first = admission_request("first", key, Duration::from_secs(30));
    first.limits.max_concurrency = 1;
    first.limits.requests_per_minute = 2;
    assert_eq!(
        repository.admit_client_request(&first).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    let mut waiting = first.clone();
    waiting.model_request_id = "waiting".to_owned();
    for _ in 0..5 {
        assert_eq!(
            repository.admit_client_request(&waiting).await.unwrap(),
            ClientAdmissionDecision::Rejected(ClientAdmissionRejection::ConcurrencyLimited)
        );
    }
    repository
        .release_client_request(key, "first")
        .await
        .unwrap();
    waiting.allow_concurrency_acquire = false;
    assert_eq!(
        repository.admit_client_request(&waiting).await.unwrap(),
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::ConcurrencyLimited)
    );
    waiting.allow_concurrency_acquire = true;
    assert_eq!(
        repository.admit_client_request(&waiting).await.unwrap(),
        ClientAdmissionDecision::Granted
    );
    let keys = namespace_keys(&mut connection, &namespace).await;
    assert_eq!(
        zcard(&mut connection, key_with_suffix(&keys, ":requests")).await,
        2
    );
    let mut third = first;
    third.model_request_id = "third".to_owned();
    assert_eq!(
        repository.admit_client_request(&third).await.unwrap(),
        ClientAdmissionDecision::Rejected(ClientAdmissionRejection::RateLimited)
    );
    repository.clear_client_admission(key).await.unwrap();
}

#[tokio::test]
async fn cancelled_acquire_is_fenced_before_or_after_the_redis_write() {
    use gateway_core::{
        engine::{ModelRequestId, admission::ClientAdmissionPort},
        policy::ClientApiKeyId,
    };
    let Some((repository, mut connection, namespace)) = repository().await else {
        return;
    };
    for granted_first in [false, true] {
        let key = ClientApiKeyId::new(if granted_first { "after" } else { "before" }).unwrap();
        let id = ModelRequestId::new("req_cancelled").unwrap();
        let request = admission_request(id.as_str(), key.as_str(), Duration::from_secs(30));
        if granted_first {
            assert_eq!(
                repository.admit_client_request(&request).await.unwrap(),
                ClientAdmissionDecision::Granted
            );
        }
        assert_eq!(
            repository.cancel_admission(&key, &id).await.unwrap(),
            granted_first
        );
        assert!(repository.admit_client_request(&request).await.is_err());
        assert!(
            !repository
                .release_client_request(key.as_str(), id.as_str())
                .await
                .unwrap()
        );
        let next = admission_request("next", key.as_str(), Duration::from_secs(30));
        assert_eq!(
            repository.admit_client_request(&next).await.unwrap(),
            ClientAdmissionDecision::Granted
        );
        repository
            .clear_client_admission(key.as_str())
            .await
            .unwrap();
    }
    assert!(namespace_keys(&mut connection, &namespace).await.is_empty());
}

fn admission_request(
    model_request_id: &str,
    client_api_key_ref: &str,
    lease_ttl: Duration,
) -> ClientAdmissionRequest {
    ClientAdmissionRequest {
        allow_concurrency_acquire: true,
        model_request_id: model_request_id.to_owned(),
        client_api_key_ref: client_api_key_ref.to_owned(),
        lease_ttl,
        limits: ClientAdmissionLimits {
            max_concurrency: 2,
            requests_per_minute: 0,
        },
    }
}

fn recent_request(
    model_request_id: &str,
    started_at: DateTime<Utc>,
) -> ClientAdmissionRecentRequest {
    ClientAdmissionRecentRequest {
        model_request_id: model_request_id.to_owned(),
        started_at,
    }
}

fn running_request(
    model_request_id: &str,
    expires_at: DateTime<Utc>,
) -> ClientAdmissionRunningRequest {
    ClientAdmissionRunningRequest {
        model_request_id: model_request_id.to_owned(),
        expires_at,
    }
}

async fn repository() -> Option<(RedisClientAdmissionRepository, ConnectionManager, String)> {
    let redis_url = crate::support::test_env("CPR_TEST_REDIS_URL")?;
    let client = redis::Client::open(redis_url).expect("valid CPR_TEST_REDIS_URL");
    let connection = client
        .get_connection_manager()
        .await
        .expect("connect test Redis");
    let namespace = format!("gateway-store-admission-test-{}", Uuid::new_v4());
    let repository = RedisClientAdmissionRepository::new(connection.clone(), &namespace)
        .expect("valid test namespace");
    Some((repository, connection, namespace))
}

async fn redis_now(connection: &mut ConnectionManager) -> DateTime<Utc> {
    let (seconds, microseconds) = redis::cmd("TIME")
        .query_async::<(i64, i64)>(connection)
        .await
        .expect("read Redis server time");
    DateTime::from_timestamp(
        seconds,
        u32::try_from(microseconds).expect("valid microseconds") * 1_000,
    )
    .expect("Redis time is representable")
}

async fn namespace_keys(connection: &mut ConnectionManager, namespace: &str) -> Vec<String> {
    redis::cmd("KEYS")
        .arg(format!("{namespace}:*"))
        .query_async(connection)
        .await
        .expect("list isolated admission keys")
}

async fn delete_namespace_keys(connection: &mut ConnectionManager, namespace: &str) {
    let keys = namespace_keys(connection, namespace).await;
    if !keys.is_empty() {
        redis::cmd("DEL")
            .arg(keys)
            .query_async::<i64>(connection)
            .await
            .expect("delete isolated admission keys");
    }
}

fn key_with_suffix<'a>(keys: &'a [String], suffix: &str) -> &'a str {
    keys.iter()
        .find(|key| key.ends_with(suffix))
        .expect("admission key with expected suffix")
}

async fn zcard(connection: &mut ConnectionManager, key: &str) -> u64 {
    redis::cmd("ZCARD")
        .arg(key)
        .query_async(connection)
        .await
        .expect("read admission cardinality")
}

async fn zmembers(connection: &mut ConnectionManager, key: &str) -> Vec<String> {
    redis::cmd("ZRANGE")
        .arg(key)
        .arg(0)
        .arg(-1)
        .query_async(connection)
        .await
        .expect("read admission members")
}

async fn pttl(connection: &mut ConnectionManager, key: &str) -> i64 {
    redis::cmd("PTTL")
        .arg(key)
        .query_async(connection)
        .await
        .expect("read admission TTL")
}
