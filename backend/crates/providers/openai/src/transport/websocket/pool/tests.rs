use std::{num::NonZeroU32, time::Duration};

use gateway_core::{routing::ConfigRevision, runtime::AccountConcurrencyHandle};
use serde_json::json;
use tokio::{io::DuplexStream, time::timeout};
use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

use super::super::continuation::WebSocketContinuationState;
use super::*;
use crate::transport::websocket::pump::{PumpLogContext, PumpedWebSocket};

#[test]
fn late_interrupt_reply_requires_the_last_terminal_id_and_known_kind() {
    let mut state = WebSocketContinuationState::default();
    let reply = |id: &str| json!({"type":"response.interrupt.accepted","response_id":id});
    assert!(!state.is_late_interrupt_reply(&reply("last")));
    state.observe(
        Some("response.completed"),
        &json!({"type":"response.completed","response":{"id":"last"}}),
    );
    state.begin_websocket_request(false);
    assert!(!state.defer_failed_continuation());
    assert!(state.is_late_interrupt_reply(&reply("last")));
    assert!(state.is_late_interrupt_reply(
        &json!({"type":"response.interrupt.failed","response_id":"last"})
    ));
    for visible in [
        reply("current"),
        reply(""),
        json!({"type":"response.interrupt.failed"}),
        json!({"type":"response.interrupt.accepted","response_id":123}),
        json!({"type":"response.interrupt.future","response_id":"last"}),
    ] {
        assert!(!state.is_late_interrupt_reply(&visible));
    }
    state.observe(
        Some("response.incomplete"),
        &json!({"type":"response.incomplete","response":{"id":"current","incomplete_details":{"reason":"interrupted"}}}),
    );
    state.begin_websocket_request(true);
    assert!(state.defer_failed_continuation());
    assert!(!state.is_late_interrupt_reply(&reply("last")));
    assert!(state.is_late_interrupt_reply(&reply("current")));
    for missing in [
        json!({"type":"response.completed"}),
        json!({"type":"response.completed","response":{"id":""}}),
    ] {
        state.observe(Some("response.completed"), &missing);
        assert!(!state.is_late_interrupt_reply(&reply("current")));
        assert!(!state.is_late_interrupt_reply(&reply("")));
    }
}

// Test adapters live under the existing private test module.
impl CodexWebSocketPool {
    pub(crate) async fn acquire(
        &self,
        key: &CodexWebSocketPoolKey,
        required_response_id: Option<&str>,
        requires_search: bool,
    ) -> WebSocketPoolAcquire {
        let target = required_response_id.map_or(PoolTarget::Standard, PoolTarget::Continuation);
        self.acquire_for_route(key.clone(), target, requires_search, None)
            .await
            .expect("direct pool acquisition")
    }

    pub(super) fn acquire_once(
        &self,
        key: &CodexWebSocketPoolKey,
        required_response_id: Option<&str>,
        requires_search: bool,
    ) -> (
        Option<WebSocketPoolAcquire>,
        Vec<capacity::RetiredConnection>,
    ) {
        let (ready, close) =
            self.acquire_step(key, required_response_id, requires_search, false, false);
        (ready.ok(), close)
    }
}

fn pool(limit: u32) -> (CodexWebSocketPool, AccountConcurrencyHandle) {
    let limits = AccountConcurrencyHandle::default();
    publish(&limits, 1, limit);
    let pool =
        CodexWebSocketPool::new(Duration::from_secs(60)).with_account_concurrency(limits.clone());
    (pool, limits)
}

fn publish(handle: &AccountConcurrencyHandle, revision: u64, limit: u32) {
    assert!(handle.publish(
        ConfigRevision::new(revision).unwrap(),
        [("account".to_owned(), NonZeroU32::new(limit).unwrap())].into(),
    ));
}

fn key(index: usize) -> CodexWebSocketPoolKey {
    CodexWebSocketPoolKey::new(
        "https://upstream.invalid",
        "account",
        format!("session-{index}"),
    )
}

#[test]
fn client_scope_participates_in_key_equality_hash_and_diagnostics() {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};

    let hash = |key: &CodexWebSocketPoolKey| {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    };
    let legacy = key(1);
    let empty = key(1).with_client_scope("");
    let first = key(1).with_client_scope("client-key-a");
    let same = key(1).with_client_scope("client-key-a");
    let other = key(1).with_client_scope("client-key-b");
    assert_eq!(legacy, empty);
    assert_eq!(hash(&legacy), hash(&empty));
    assert_eq!(legacy.stable_hash(), empty.stable_hash());
    assert_eq!(first, same);
    assert_eq!(hash(&first), hash(&same));
    assert_eq!(first.stable_hash(), same.stable_hash());
    for different in [&other, &empty] {
        assert_ne!(&first, different);
        assert_ne!(hash(&first), hash(different));
        assert_ne!(first.stable_hash(), different.stable_hash());
    }
    assert_eq!(first.clone().with_client_scope("client-key-a"), first);
    assert_eq!(first.clone().with_client_scope(""), legacy);
    assert!(!format!("{first:?}").contains("client-key-a"));
}

#[test]
fn client_scope_fences_routing_owner_and_logical_connection_matches() {
    let owner = key(1)
        .with_client_scope("client-key-a")
        .with_connection_profile("old-profile")
        .with_downstream_connection_id("old-downstream")
        .with_egress_key("proxy");
    let reconnected = key(1)
        .with_client_scope("client-key-a")
        .with_connection_profile("new-profile")
        .with_downstream_connection_id("new-downstream")
        .with_egress_key("proxy");
    assert_ne!(owner, reconnected);
    assert!(owner.matches_routing_owner(&reconnected, false));
    assert!(owner.same_logical_connection(&reconnected));
    let excluded = reconnected
        .clone()
        .with_response_exclusions(&[("x-codex-exclude".into(), "output".into())]);
    assert!(!owner.matches_routing_owner(&excluded, false));
    assert!(!excluded.matches_routing_owner(&owner, false));
    assert!(owner.matches_routing_owner(&excluded, true));
    assert!(
        !owner.matches_routing_owner(&excluded.clone().with_installation_id(Some("other")), true)
    );
    assert!(!owner.same_logical_connection(&excluded));
    assert_ne!(owner.stable_hash(), excluded.stable_hash());

    for scope in ["client-key-b", ""] {
        let other = reconnected.clone().with_client_scope(scope);
        assert!(!owner.matches_routing_owner(&other, false));
        assert!(!owner.matches_routing_owner(&other, true));
        assert!(!other.matches_routing_owner(&owner, false));
        assert!(!owner.same_logical_connection(&other));
        assert!(!other.same_logical_connection(&owner));
    }
}

#[tokio::test]
async fn unprojected_exclusions_cannot_select_between_two_response_owners() {
    let (pool, _) = pool(2);
    let key = key(1);
    let first = key
        .clone()
        .with_response_exclusions(&[("x-codex-exclude".into(), "first".into())]);
    let second = key
        .clone()
        .with_response_exclusions(&[("x-codex-exclude".into(), "second".into())]);
    let mut peers = Vec::new();
    for owner in [&first, &second] {
        let (mut connection, lease, peer) = connected(&pool, owner).await;
        connection
            .continuation
            .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-shared".to_owned()}}));
        lease.put(connection).await;
        peers.push(peer);
    }
    assert!(
        pool.routing_owner(&key, Some("response-shared"), true)
            .is_none()
    );
    assert_eq!(
        pool.routing_owner(&second, Some("response-shared"), false),
        Some(second)
    );
    pool.shutdown().await;
}

#[tokio::test]
async fn profile_update_preserves_the_exact_response_socket() {
    let (pool, _) = pool(2);
    let owner = key(1).with_connection_profile("profile-one");
    let (mut connection, lease, _peer) = connected(&pool, &owner).await;
    let connection_id = connection.websocket.connection_id();
    connection
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-owned".to_owned()}}));
    lease.put(connection).await;
    for next in [key(1).with_connection_profile("profile-two"), key(1)] {
        assert_eq!(
            pool.routing_owner(&next, Some("response-owned"), false),
            Some(owner.clone()),
        );
        match pool.acquire(&next, Some("response-owned"), false).await {
            WebSocketPoolAcquire::Reused { connection, lease } => {
                assert_eq!(connection.websocket.connection_id(), connection_id);
                lease.put(*connection).await;
            }
            _ => panic!("continuation must retain its physical owner"),
        }
    }
    pool.shutdown().await;
}

#[tokio::test]
async fn client_scope_isolates_live_sockets_but_keeps_same_client_exact_owner() {
    let (pool, _) = pool(2);
    let owner = key(1)
        .with_client_scope("client-key-a")
        .with_downstream_connection_id("old-downstream");
    let (mut connection, lease, _peer) = connected(&pool, &owner).await;
    let connection_id = connection.websocket.connection_id();
    connection
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-shared".to_owned()}}));
    lease.put(connection).await;
    let other = owner.clone().with_client_scope("client-key-b");
    assert!(
        pool.routing_owner(&other, Some("response-shared"), false)
            .is_none()
    );
    assert!(matches!(
        pool.acquire(&other, Some("response-shared"), false).await,
        WebSocketPoolAcquire::Bypass(WebSocketPoolBypassReason::ContinuationNotFound)
    ));
    let other_opening = opening(&pool, &other);
    assert_eq!(pool.lock_state().slots.len(), 2);
    drop(other_opening);

    let reconnected = owner
        .clone()
        .with_connection_profile("new-profile")
        .with_downstream_connection_id("new-downstream");
    assert_eq!(
        pool.routing_owner(&reconnected, Some("response-shared"), false),
        Some(owner)
    );
    match pool
        .acquire(&reconnected, Some("response-shared"), false)
        .await
    {
        WebSocketPoolAcquire::Reused { connection, lease } => {
            assert_eq!(connection.websocket.connection_id(), connection_id);
            lease.put(*connection).await;
        }
        _ => panic!("same-client reconnect must retain the exact physical owner"),
    }
    pool.shutdown().await;
}

#[tokio::test]
async fn lane_only_continuation_keeps_both_existing_physical_owners() {
    let (pool, _) = pool(2);
    let first = key(1).with_downstream_connection_id("lane-a");
    let second = key(1).with_downstream_connection_id("lane-b");
    let (mut first_connection, first_lease, _first_peer) = connected(&pool, &first).await;
    let first_id = first_connection.websocket.connection_id();
    first_connection.continuation.observe(
        Some("response.completed"),
        &serde_json::json!({"type":"response.completed","response":{"id":"response-a".to_owned()}}),
    );
    first_lease.put(first_connection).await;
    let (mut second_connection, second_lease, _second_peer) = connected(&pool, &second).await;
    let second_id = second_connection.websocket.connection_id();
    second_connection.continuation.observe(
        Some("response.completed"),
        &serde_json::json!({"type":"response.completed","response":{"id":"response-b".to_owned()}}),
    );
    second_lease.put(second_connection).await;
    for (response, expected) in [("response-a", first_id), ("response-b", second_id)] {
        let WebSocketPoolAcquire::Reused { connection, lease } = timeout(
            Duration::from_secs(1),
            pool.acquire(&second, Some(response), false),
        )
        .await
        .expect("lane collision must not wait for an unrelated owner") else {
            panic!("each continuation must retain its physical owner");
        };
        assert_eq!(connection.websocket.connection_id(), expected);
        lease.put(*connection).await;
    }
    assert_eq!(pool.lock_state().slots.len(), 2);
    pool.shutdown().await;
}

#[tokio::test]
async fn client_scope_isolates_tombstones_and_preserves_same_client_reconnect_lookup() {
    let (pool, _) = pool(1);
    let owner = key(1)
        .with_client_scope("client-key-a")
        .with_downstream_connection_id("old-downstream");
    let (mut connection, lease, _peer) = connected(&pool, &owner).await;
    let connection_id = connection.websocket.connection_id();
    connection
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-shared".to_owned()}}));
    lease.put(connection).await;
    pool.evict_account("account").await;

    let reconnected = owner
        .with_connection_profile("new-profile")
        .with_downstream_connection_id("new-downstream");
    let other = reconnected.clone().with_client_scope("client-key-b");
    assert!(matches!(
        pool.acquire(&other, Some("response-shared"), false).await,
        WebSocketPoolAcquire::Bypass(WebSocketPoolBypassReason::ContinuationNotFound)
    ));
    let observation = match pool
        .acquire(&reconnected, Some("response-shared"), false)
        .await
    {
        WebSocketPoolAcquire::ContinuationLost(observation) => observation,
        _ => panic!("same-client reconnect must find its eviction tombstone"),
    };
    assert_eq!(observation.connection_id(), connection_id);

    let now = tokio::time::Instant::now();
    {
        let mut state = pool.lock_state();
        state.remember_continuation_loss(
            &other,
            Some("response-shared"),
            observation.with_exit_reason("other-client-loss"),
            now,
        );
        assert_ne!(
            state
                .continuation_loss(&reconnected, "response-shared", now)
                .unwrap()
                .exit_reason(),
            "other-client-loss"
        );
        assert_eq!(
            state
                .continuation_loss(&other, "response-shared", now)
                .unwrap()
                .exit_reason(),
            "other-client-loss"
        );
    }
    pool.shutdown().await;
}

fn opening(pool: &CodexWebSocketPool, key: &CodexWebSocketPoolKey) -> WebSocketPoolConnectLease {
    let (acquire, close) = pool.acquire_once(key, None, false);
    assert!(close.is_empty());
    match acquire {
        Some(WebSocketPoolAcquire::Connect(lease)) => lease,
        _ => panic!("expected an available account slot"),
    }
}

async fn connected(
    pool: &CodexWebSocketPool,
    key: &CodexWebSocketPoolKey,
) -> (PooledWebSocketConnection, WebSocketPoolLease, DuplexStream) {
    connected_with_buffer(pool, key, 4096).await
}

async fn connected_with_buffer(
    pool: &CodexWebSocketPool,
    key: &CodexWebSocketPoolKey,
    buffer_size: usize,
) -> (PooledWebSocketConnection, WebSocketPoolLease, DuplexStream) {
    let opening = opening(pool, key);
    let (stream, peer) = tokio::io::duplex(buffer_size);
    let socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    let connection = PooledWebSocketConnection {
        lifetime: CodexWebSocketPoolConfig::default().into(),
        websocket: PumpedWebSocket::new(
            Box::new(socket),
            PumpLogContext::new(None, None),
            None,
            None,
        ),
        metadata: CodexWebSocketConnectionMetadata {
            max_message_bytes: None,
            routing_affinity: None,
            session_proxy: None,
            turn_state: None,
            set_cookie_headers: Vec::new(),
            rate_limit_headers: Vec::new(),
            rate_limit_observed_at: std::time::SystemTime::now(),
            response_metadata: Default::default(),
            diagnostics: Default::default(),
        },
        continuation: WebSocketContinuationState::default(),
        created_at: tokio::time::Instant::now(),
        initial_search_declared: None,
    };
    match opening.connected_reserved(connection).await {
        Ok((connection, lease)) => (*connection, lease, peer),
        Err(_) => panic!("opening must retain its reserved slot"),
    }
}

fn history(input: serde_json::Value) -> CodexResponsesRequest {
    let mut request =
        CodexResponsesRequest::from_body([("input".to_owned(), input)].into_iter().collect());
    request.client_api_key_id = Some("client".to_owned());
    request
}

#[tokio::test(start_paused = true)]
async fn fresh_http_branch_never_reuses_an_idle_or_contended_lane() {
    let (pool, limits) = pool(1);
    let mut next = history(json!([{"role":"user","content":"next"}]));
    next.fresh_http_history = true;
    let target = PoolTarget::HttpHistory {
        history: &next,
        deadline: tokio::time::Instant::now() + Duration::from_secs(1),
    };
    let mut peers = Vec::new();
    for lane in 0..3 {
        let mut slot = key(1);
        assert!(pool.select_vacant_lane(&mut slot));
        assert_eq!(slot.http_lane, lane);
        let (connection, lease, peer) = connected(&pool, &slot).await;
        peers.push(peer);
        lease.put(connection).await;
        // A concurrent request populated this slot between selection and checkout.
        let (reservation, retired) = pool.acquire_step(&slot, None, false, false, true);
        assert!(matches!(
            reservation,
            Ok(WebSocketPoolAcquire::Bypass(
                WebSocketPoolBypassReason::Busy
            ))
        ));
        assert!(retired.is_empty());
        if lane < 2 {
            let WebSocketPoolAcquire::Connect(branch) = pool
                .acquire_for_route(key(1), target, false, None)
                .await
                .unwrap()
            else {
                panic!("recovery must reserve a vacant branch");
            };
            assert!(branch.http_branch);
            branch.failed().await;
        }
    }
    assert!(matches!(
        futures::poll!(Box::pin(pool.acquire_for_route(
            key(1),
            target,
            false,
            None
        ))),
        std::task::Poll::Ready(Ok(WebSocketPoolAcquire::Bypass(
            WebSocketPoolBypassReason::Busy
        )))
    ));
    assert!(limits.publish(ConfigRevision::new(2).unwrap(), Default::default()));
    assert!(matches!(
        pool.acquire_for_route(key(1), target, false, None)
            .await
            .unwrap(),
        WebSocketPoolAcquire::LocalEgress(
            crate::transport::egress::CodexEgressError::ConfigurationChanged
        )
    ));
    assert_eq!(pool.lock_state().slots.len(), 3);
    drop(peers);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn parallel_http_idle_history_match_is_not_a_capacity_wait() {
    let (pool, _) = pool(1);
    let prompt = json!({"role":"user","content":"first"});
    let answer = json!({"type":"message","role":"assistant","content":[]});
    let mut peers = Vec::new();
    for (lane, input, output) in [
        (0, json!([prompt, answer]), json!([{"type":"other"}])),
        (1, json!([prompt]), json!([answer])),
    ] {
        let mut slot = key(1);
        slot.http_lane = lane;
        let (mut connection, lease, peer) = connected(&pool, &slot).await;
        peers.push(peer);
        connection.continuation = connection
            .continuation
            .begin_http_request(&mut history(input), &mut None);
        connection.continuation.observe(
            Some("response.completed"),
            &json!({"type":"response.completed","response":{"id":format!("resp_{lane}"),"output":output}}),
        );
        lease.put(connection).await;
    }
    // 摘要比较结束时已到截止点，但没有排过队，且第二条的完整前缀与第一条的输入等长。
    let next = history(json!([prompt, answer, {"role":"user","content":"next"}]));
    let target = PoolTarget::HttpHistory {
        history: &next,
        deadline: tokio::time::Instant::now(),
    };
    let WebSocketPoolAcquire::Reused { connection, lease } = pool
        .acquire_for_route(key(1), target, false, None)
        .await
        .unwrap()
    else {
        panic!("idle history should still be reusable");
    };
    assert_eq!(connection.continuation.latest_response_id(), Some("resp_1"));
    lease.put(*connection).await;
    drop(peers);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn parallel_http_full_lanes_respect_online_disable() {
    use gateway_core::settings::OpenAiWebSocketPoolSettings;
    let tuning = RequestTuningHandle::default();
    let pool = pool(1)
        .0
        .with_request_tuning_without_account_concurrency(tuning.clone());
    let mut held = Vec::new();
    for lane in 0..3 {
        let mut slot = key(1);
        slot.http_lane = lane;
        held.push(connected(&pool, &slot).await);
    }
    let next = history(json!([{"role":"user","content":"next"}]));
    let target = PoolTarget::HttpHistory {
        history: &next,
        deadline: tokio::time::Instant::now() + Duration::from_secs(5),
    };
    let mut queued = Box::pin(pool.acquire_for_route(key(1), target, false, None));
    assert!(futures::poll!(queued.as_mut()).is_pending());
    tuning.publish_openai_websocket_pool(OpenAiWebSocketPoolSettings {
        enabled: false,
        ..Default::default()
    });
    assert!(matches!(
        futures::poll!(Box::pin(pool.acquire_for_route(
            key(1),
            target,
            false,
            None
        ))),
        std::task::Poll::Ready(Ok(WebSocketPoolAcquire::Bypass(
            WebSocketPoolBypassReason::Disabled
        )))
    ));
    assert!(matches!(
        timeout(Duration::from_millis(100), queued).await.unwrap(),
        Ok(WebSocketPoolAcquire::Bypass(
            WebSocketPoolBypassReason::Disabled
        ))
    ));
    assert_eq!(pool.lock_state().slots.len(), 3);
    drop(held);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn parallel_http_rechecks_removed_account_at_lane_or_proxy_deadline() {
    for lanes in [3, 1] {
        let (pool, limits) = pool(1);
        let proxy = OutboundProxy::parse(&format!("http://proxy-{}.invalid:8080", Uuid::new_v4()))
            .unwrap()
            .with_max_websocket_connections(1);
        let _permit = proxy_capacity::acquire(Some(&proxy), None).await.unwrap();
        let route = key(1).with_proxy_capacity(Some(&proxy));
        let mut held = Vec::new();
        for lane in 0..lanes {
            let mut slot = route.clone();
            slot.http_lane = lane;
            held.push(connected(&pool, &slot).await);
        }
        let next = history(json!([{"role":"user","content":"next"}]));
        let budget = Duration::from_millis(120);
        let target = PoolTarget::HttpHistory {
            history: &next,
            deadline: tokio::time::Instant::now() + budget,
        };
        let mut queued = Box::pin(pool.acquire_for_route(route, target, false, Some(&proxy)));
        assert!(futures::poll!(queued.as_mut()).is_pending());
        assert!(limits.publish(ConfigRevision::new(2).unwrap(), Default::default()));
        pool.evict_account("account").await;
        tokio::time::advance(budget).await;
        assert!(matches!(
            queued.await.unwrap(),
            WebSocketPoolAcquire::LocalEgress(
                crate::transport::egress::CodexEgressError::ConfigurationChanged
            )
        ));
        assert_eq!(pool.lock_state().slots.len(), held.len());
        drop(held);
        pool.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_capacity_reservation_is_atomic_across_sessions_profiles_and_egress() {
    let (pool, _) = pool(5);
    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..64 {
        let pool = pool.clone();
        tasks.spawn(async move {
            let key = key(index)
                .with_connection_profile(format!("profile-{index}"))
                .with_egress_key(&format!("proxy-ipv6-{index}"));
            let (acquire, close) = pool.acquire_once(&key, None, false);
            assert!(close.is_empty());
            acquire
        });
    }
    let mut leases = Vec::new();
    while let Some(result) = tasks.join_next().await {
        if let Some(WebSocketPoolAcquire::Connect(lease)) = result.unwrap() {
            leases.push(lease);
        }
    }
    assert_eq!(leases.len(), 5);
    assert_eq!(pool.lock_state().slots.len(), 5);
    drop(leases);
    assert_eq!(pool.lock_state().slots.len(), 0);
}

#[tokio::test]
async fn account_capacity_does_not_impose_a_global_opening_limit() {
    let limits = AccountConcurrencyHandle::new(
        ConfigRevision::new(1).unwrap(),
        (0..32)
            .map(|i| (format!("account-{i}"), NonZeroU32::new(1).unwrap()))
            .collect(),
    );
    let pool = CodexWebSocketPool::new(Duration::from_secs(60)).with_account_concurrency(limits);
    let leases = (0..32)
        .map(|index| {
            opening(
                &pool,
                &CodexWebSocketPoolKey::new(
                    "https://upstream.invalid",
                    format!("account-{index}"),
                    "session",
                ),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(leases.len(), 32);
    assert_eq!(pool.lock_state().slots.len(), 32);
    drop(leases);
}

#[tokio::test(start_paused = true)]
async fn account_capacity_wait_observes_live_increases_and_cancelled_openings() {
    let (pool, limits) = pool(1);
    let first = opening(&pool, &key(1));
    let wait_pool = pool.clone();
    let mut waiting = tokio::spawn(async move { wait_pool.acquire(&key(2), None, false).await });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    publish(&limits, 2, 2);
    let second = match timeout(Duration::from_secs(1), &mut waiting)
        .await
        .unwrap()
        .unwrap()
    {
        WebSocketPoolAcquire::Connect(lease) => lease,
        _ => panic!("live increase must wake the account waiter"),
    };
    publish(&limits, 3, 1);
    assert!(pool.acquire_once(&key(3), None, false).0.is_none());
    drop(first);
    assert!(pool.acquire_once(&key(3), None, false).0.is_none());
    drop(second);
    drop(opening(&pool, &key(3)));
}

#[tokio::test(start_paused = true)]
async fn account_capacity_cancelled_waiter_does_not_leave_a_slot() {
    let (pool, _) = pool(1);
    let first = opening(&pool, &key(1));
    let wait_pool = pool.clone();
    let waiting = tokio::spawn(async move { wait_pool.acquire(&key(2), None, false).await });
    tokio::task::yield_now().await;
    waiting.abort();
    assert!(matches!(waiting.await, Err(error) if error.is_cancelled()));
    assert_eq!(pool.lock_state().slots.len(), 1);
    drop(first);
    drop(opening(&pool, &key(2)));
}

#[tokio::test]
async fn account_opening_limit_preserves_busy_and_idle_connections() {
    let (pool, _) = pool(3);
    let (_first, first_lease, _first_peer) = connected(&pool, &key(1)).await;
    let (_second, second_lease, _second_peer) = connected(&pool, &key(2)).await;
    let (mut idle, idle_lease, _idle_peer) = connected(&pool, &key(3)).await;
    idle.continuation.observe(
        Some("response.completed"),
        &serde_json::json!({"type":"response.completed","response":{"id":"response-c".to_owned()}}),
    );
    idle_lease.put(idle).await;
    let (_fourth, fourth_lease, _fourth_peer) = connected(&pool, &key(4)).await;
    assert_eq!(pool.lock_state().slots.len(), 4);
    let attempts = [5, 6, 7].map(|index| opening(&pool, &key(index)));
    let (decision, close) = pool.acquire_once(&key(8), None, false);
    assert!(decision.is_none() && close.is_empty());
    match pool.acquire(&key(3), Some("response-c"), false).await {
        WebSocketPoolAcquire::Reused { connection, lease } => lease.put(*connection).await,
        _ => panic!("C must remain reusable even when all handshake permits are occupied"),
    }
    let [failed, cancelled, other] = attempts;
    failed.failed().await;
    let replacement = opening(&pool, &key(8));
    drop(cancelled);
    let next = opening(&pool, &key(9));
    assert!(pool.acquire_once(&key(10), None, false).0.is_none());
    drop((
        other,
        replacement,
        next,
        first_lease,
        second_lease,
        fourth_lease,
    ));
    pool.shutdown().await;
}

#[tokio::test]
async fn account_limit_shrink_preserves_completed_connections_and_exact_owner() {
    let (pool, limits) = pool(3);
    let (first, first_lease, _first_peer) = connected(&pool, &key(1)).await;
    let (second, second_lease, _second_peer) = connected(&pool, &key(2)).await;
    let (mut third, third_lease, _third_peer) = connected(&pool, &key(3)).await;
    third
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-third".to_owned()}}));
    publish(&limits, 2, 1);
    pool.maintain_idle_connections().await;
    assert_eq!(pool.lock_state().slots.len(), 3);
    assert!(!first.websocket.is_closed());
    assert!(!second.websocket.is_closed());
    assert!(!third.websocket.is_closed());
    first_lease.put(first).await;
    second_lease.put(second).await;
    third_lease.put(third).await;
    assert_eq!(pool.lock_state().slots.len(), 3);
    match pool.acquire(&key(3), Some("response-third"), false).await {
        WebSocketPoolAcquire::Reused { connection, lease } => lease.put(*connection).await,
        _ => panic!("remaining exact continuation must keep its owner"),
    }
    pool.shutdown().await;
}

#[tokio::test]
async fn account_limit_shrink_allows_simultaneous_returns() {
    let (pool, limits) = pool(3);
    let (first, first_lease, _first_peer) = connected(&pool, &key(1)).await;
    let (second, second_lease, _second_peer) = connected(&pool, &key(2)).await;
    let (third, third_lease, _third_peer) = connected(&pool, &key(3)).await;
    publish(&limits, 2, 1);
    tokio::join!(
        first_lease.put(first),
        second_lease.put(second),
        third_lease.put(third)
    );
    let retained = pool
        .lock_state()
        .slots
        .values()
        .filter(|slot| matches!(slot, WebSocketPoolSlot::Idle { .. }))
        .count();
    assert_eq!(retained, 3);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn account_limit_shrink_allows_exact_owner_reuse() {
    let (pool, limits) = pool(2);
    let (mut first, first_lease, _first_peer) = connected(&pool, &key(1)).await;
    first
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-first".to_owned()}}));
    first_lease.put(first).await;
    tokio::time::advance(Duration::from_millis(1)).await;
    let (second, second_lease, _second_peer) = connected_with_buffer(&pool, &key(2), 1).await;
    second_lease.put(second).await;
    publish(&limits, 2, 1);
    let reconnected = key(1)
        .with_connection_profile("updated-profile")
        .with_downstream_connection_id("new-downstream-connection");
    // The other socket cannot flush its Close yet. Reusing the exact owner must not wait on it.
    match timeout(
        Duration::from_millis(10),
        pool.acquire(&reconnected, Some("response-first"), false),
    )
    .await
    {
        Ok(WebSocketPoolAcquire::Reused { connection, lease }) => {
            assert_eq!(
                connection.continuation.latest_response_id(),
                Some("response-first")
            );
            lease.put(*connection).await;
        }
        _ => {
            panic!("exact owner must be resolved before trimming, without waiting for other Close")
        }
    }
    timeout(Duration::from_secs(5), pool.shutdown())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn expired_continuation_still_has_a_tombstone() {
    let (pool, _) = pool(1);
    let (mut connection, lease, _peer) = connected(&pool, &key(1)).await;
    connection.continuation.observe(
        Some("response.completed"),
        &serde_json::json!({"type":"response.completed","response":{"id":"response-1".to_owned()}}),
    );
    lease.put(connection).await;
    tokio::time::advance(Duration::from_secs(61)).await;
    pool.maintain_idle_connections().await;
    let new_opening = pool.acquire(&key(2), None, false).await;
    assert!(matches!(new_opening, WebSocketPoolAcquire::Connect(_)));
    assert!(matches!(
        pool.acquire(&key(1), Some("response-1"), false).await,
        WebSocketPoolAcquire::ContinuationLost(_),
    ));
    drop(new_opening);
}

#[tokio::test(start_paused = true)]
async fn account_capacity_maintenance_does_not_erase_busy_or_cancelled_opening_reservations() {
    let (pool, _) = pool(1);
    let (_connection, busy, _peer) = connected(&pool, &key(1)).await;
    let connecting = opening(&pool, &key(2));
    tokio::time::advance(Duration::from_secs(61)).await;
    pool.maintain_idle_connections().await;
    assert_eq!(pool.lock_state().slots.len(), 2);
    assert!(connecting.cancellation_token().is_cancelled());
    assert!(pool.acquire_once(&key(3), None, false).0.is_none());
    drop(connecting);
    drop(busy);
    timeout(Duration::from_secs(1), async {
        while !pool.lock_state().slots.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("cancelled busy socket must finish releasing its capacity");
}

#[tokio::test]
async fn account_capacity_uses_stale_snapshot_but_missing_snapshots_fail_closed() {
    let (pool, limits) = pool(1);
    limits.suspend();
    let acquired = pool.acquire(&key(1), None, false).await;
    assert!(!matches!(acquired, WebSocketPoolAcquire::LocalEgress(_)));
    drop(acquired);

    let empty =
        CodexWebSocketPool::default().with_account_concurrency(AccountConcurrencyHandle::default());
    assert!(matches!(
        empty.acquire(&key(1), None, false).await,
        WebSocketPoolAcquire::LocalEgress(_)
    ));

    let suspended = AccountConcurrencyHandle::default();
    suspended.suspend();
    let suspended_pool = CodexWebSocketPool::default().with_account_concurrency(suspended);
    assert!(matches!(
        suspended_pool.acquire(&key(1), None, false).await,
        WebSocketPoolAcquire::LocalEgress(_)
    ));

    limits.publish(ConfigRevision::new(2).unwrap(), Default::default());
    assert!(matches!(
        pool.acquire(&key(1), None, false).await,
        WebSocketPoolAcquire::LocalEgress(_)
    ));
    assert!(pool.lock_state().slots.is_empty());
    pool.shutdown().await;
    empty.shutdown().await;
    suspended_pool.shutdown().await;
}
