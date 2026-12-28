use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use futures::{Sink, Stream, task::AtomicWaker};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_util::sync::CancellationToken;

use gateway_core::{routing::ConfigRevision, runtime::AccountConcurrencyHandle};

use super::super::continuation::WebSocketContinuationState;

use super::{
    CodexWebSocketConnectionMetadata, CodexWebSocketPool, CodexWebSocketPoolKey,
    PooledWebSocketConnection, WebSocketPoolAcquire, WebSocketPoolConnectLease,
    WebSocketPoolConnectOutcome, WebSocketPoolLease, state::WebSocketPoolSlot,
};
use crate::transport::{
    egress::CodexEgressError,
    websocket::pump::{PumpLogContext, PumpedWebSocket, WEBSOCKET_CLOSE_TIMEOUT},
};

#[derive(Default)]
struct SocketControl {
    close_started: CancellationToken,
    write_started: CancellationToken,
    allow_payload: AtomicBool,
    destroyed: CancellationToken,
    allow_flush: AtomicBool,
    flush_waker: AtomicWaker,
}

impl SocketControl {
    fn release_close(&self) {
        self.allow_flush.store(true, Ordering::SeqCst);
        self.flush_waker.wake();
    }
}

struct ControlledSocket(Arc<SocketControl>);

impl Stream for ControlledSocket {
    type Item = Result<Message, tungstenite::Error>;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}

impl Sink<Message> for ControlledSocket {
    type Error = tungstenite::Error;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        if matches!(message, Message::Close(_)) {
            self.0.close_started.cancel();
        } else {
            assert!(self.0.allow_payload.load(Ordering::SeqCst));
            self.0.write_started.cancel();
        }
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.flush_waker.register(cx.waker());
        if self.0.allow_flush.load(Ordering::SeqCst) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.poll_flush(cx)
    }
}

impl Drop for ControlledSocket {
    fn drop(&mut self) {
        self.0.destroyed.cancel();
    }
}

fn pool() -> CodexWebSocketPool {
    pool_with_limit(1)
}

fn pool_with_limit(limit: u32) -> CodexWebSocketPool {
    let limits = AccountConcurrencyHandle::new(
        ConfigRevision::new(1).expect("valid revision"),
        [(
            "account".to_owned(),
            std::num::NonZeroU32::new(limit).expect("non-zero limit"),
        )]
        .into(),
    );
    CodexWebSocketPool::new(Duration::from_secs(60)).with_account_concurrency(limits)
}

fn key(index: u32) -> CodexWebSocketPoolKey {
    CodexWebSocketPoolKey::new(
        "https://upstream.invalid",
        "account",
        format!("chain-{index}"),
    )
}

fn opening(pool: &CodexWebSocketPool, key: &CodexWebSocketPoolKey) -> WebSocketPoolConnectLease {
    let (decision, close) = pool.acquire_once(key, None, false);
    assert!(close.is_empty());
    match decision {
        Some(WebSocketPoolAcquire::Connect(lease)) => lease,
        _ => panic!("expected opening capacity"),
    }
}

fn connection() -> (PooledWebSocketConnection, Arc<SocketControl>) {
    connection_with_proxy_permit(None)
}

fn connection_with_proxy_permit(
    permit: Option<super::proxy_capacity::ProxyConnectionPermit>,
) -> (PooledWebSocketConnection, Arc<SocketControl>) {
    let control = Arc::new(SocketControl::default());
    let connection = PooledWebSocketConnection {
        lifetime: super::CodexWebSocketPoolConfig::default().into(),
        websocket: PumpedWebSocket::new(
            Box::new(ControlledSocket(Arc::clone(&control))),
            PumpLogContext::new(None, None),
            None,
            permit,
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
    (connection, control)
}

#[tokio::test(start_paused = true)]
async fn discard_aborts_blocked_data_and_control_writes_before_releasing_capacity() {
    for message in [
        Message::Text("synthetic".into()),
        Message::Ping(vec![1].into()),
    ] {
        let pool = pool();
        let slot_key = key(1);
        let (connection, control) = connection();
        control.allow_payload.store(true, Ordering::SeqCst);
        let (connection, lease) = opening(&pool, &slot_key)
            .connected_reserved(connection)
            .await
            .unwrap_or_else(|_| panic!("owned slot"));
        let mut sending = Box::pin(connection.websocket.send(message));
        assert!(futures::poll!(sending.as_mut()).is_pending());
        control.write_started.cancelled().await;
        assert!(!control.destroyed.is_cancelled());
        drop(sending);
        let observation = connection.websocket.observation();
        let closing = lease.discard_with_observation(connection.websocket, observation);
        timeout(Duration::from_millis(50), closing)
            .await
            .expect("abort must not wait for graceful timeout")
            .expect("cleanup task");
        assert!(control.destroyed.is_cancelled());
        assert!(!control.close_started.is_cancelled());
        drop(opening(&pool, &key(2)));
        pool.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn waiting_for_a_full_proxy_does_not_reserve_an_account_opening() {
    let proxy = gateway_core::account::OutboundProxy::parse(&format!(
        "http://proxy-{}.invalid:8080",
        uuid::Uuid::new_v4()
    ))
    .unwrap()
    .with_max_websocket_connections(1);
    let pool = pool();
    let held = super::proxy_capacity::acquire(Some(&proxy), None)
        .await
        .unwrap();
    let route = key(1).with_proxy_capacity(Some(&proxy));
    let mut blocked =
        Box::pin(pool.acquire_for_route(route, super::PoolTarget::Standard, false, Some(&proxy)));
    assert!(futures::poll!(blocked.as_mut()).is_pending());
    let direct = opening(&pool, &key(2));
    drop(held);
    assert!(futures::poll!(blocked.as_mut()).is_pending());
    drop(direct);
    let granted = blocked.await.unwrap();
    assert!(matches!(granted, WebSocketPoolAcquire::Connect(_)));
    drop(granted);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn proxy_capacity_waits_for_actual_socket_destruction() {
    let proxy = gateway_core::account::OutboundProxy::parse(&format!(
        "http://proxy-{}.invalid:8080",
        uuid::Uuid::new_v4()
    ))
    .unwrap()
    .with_max_websocket_connections(1);
    let pool = pool();
    let permit = super::proxy_capacity::acquire(Some(&proxy), Some(&pool))
        .await
        .unwrap();
    let idle_key = key(1).with_proxy_capacity(Some(&proxy));
    let (connection, control) = connection_with_proxy_permit(permit);
    let (connection, lease) = opening(&pool, &idle_key)
        .connected_reserved(connection)
        .await
        .unwrap_or_else(|_| panic!("owned slot"));
    lease.put(*connection).await;
    let mut waiting = Box::pin(super::proxy_capacity::acquire(Some(&proxy), Some(&pool)));
    assert!(futures::poll!(waiting.as_mut()).is_pending());
    control.close_started.cancelled().await;
    assert!(!control.destroyed.is_cancelled());
    assert!(futures::poll!(waiting.as_mut()).is_pending());
    control.release_close();
    let next = waiting.await.unwrap();
    assert!(control.destroyed.is_cancelled());
    drop(next);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn proxy_capacity_does_not_evict_busy_or_downstream_bound_connections() {
    for bound in [false, true] {
        let proxy = gateway_core::account::OutboundProxy::parse(&format!(
            "http://proxy-{}.invalid:8080",
            uuid::Uuid::new_v4()
        ))
        .unwrap()
        .with_max_websocket_connections(1);
        let pool = pool();
        let permit = super::proxy_capacity::acquire(Some(&proxy), Some(&pool))
            .await
            .unwrap();
        let slot_key = key(1)
            .with_proxy_capacity(Some(&proxy))
            .with_downstream_connection_id(if bound { "downstream-owner" } else { "" });
        let (connection, control) = connection_with_proxy_permit(permit);
        let (connection, lease) = opening(&pool, &slot_key)
            .connected_reserved(connection)
            .await
            .unwrap_or_else(|_| panic!("owned slot"));
        let busy = if bound {
            lease.put(*connection).await;
            None
        } else {
            Some((connection, lease))
        };
        let mut waiting = Box::pin(super::proxy_capacity::acquire(Some(&proxy), Some(&pool)));
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        assert!(!control.close_started.is_cancelled());
        drop(waiting);
        control.release_close();
        if let Some((connection, lease)) = busy {
            lease.put(*connection).await;
        }
        pool.shutdown().await;
        assert!(control.destroyed.is_cancelled());
        let next = super::proxy_capacity::acquire(Some(&proxy), None)
            .await
            .unwrap();
        drop(next);
    }
}

async fn connected(
    pool: &CodexWebSocketPool,
    key: &CodexWebSocketPoolKey,
) -> (
    PooledWebSocketConnection,
    WebSocketPoolLease,
    Arc<SocketControl>,
) {
    let opening = opening(pool, key);
    let (connection, control) = connection();
    match opening.connected_reserved(connection).await {
        Ok((connection, lease)) => (*connection, lease, control),
        Err(_) => panic!("opening must keep its reservation"),
    }
}

fn assert_closing(pool: &CodexWebSocketPool, key: &CodexWebSocketPoolKey) {
    let state = pool.lock_state();
    assert!(matches!(
        state.slots.get(key),
        Some(WebSocketPoolSlot::Closing(_))
    ));
    assert_eq!(state.slots.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn discard_retains_exact_owner_until_the_socket_is_destroyed() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    let observation = connection.websocket.observation();
    let closing = lease.discard_with_observation(connection.websocket, observation);
    assert_closing(&pool, &key(1));
    assert!(!control.destroyed.is_cancelled());

    let next = opening(&pool, &key(2));
    assert!(pool.acquire_once(&key(1), None, false).0.is_none());
    closing.await.expect("close task");
    assert!(control.destroyed.is_cancelled());
    drop(next);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn permanently_pending_close_is_bounded_and_does_not_block_shutdown() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    lease.put(connection).await;
    let retiring_pool = pool.clone();
    let retiring = tokio::spawn(async move { retiring_pool.evict_account("account").await });
    control.close_started.cancelled().await;
    assert_closing(&pool, &key(1));
    assert!(!control.destroyed.is_cancelled());

    timeout(
        WEBSOCKET_CLOSE_TIMEOUT + Duration::from_secs(1),
        pool.shutdown(),
    )
    .await
    .expect("shutdown must abort a permanently pending close");
    retiring.await.expect("retirement finishes");
    assert!(control.destroyed.is_cancelled());
    assert!(pool.lock_state().slots.is_empty());
}

#[tokio::test(start_paused = true)]
async fn cancelled_discard_waiter_leaves_a_managed_abort() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    let observation = connection.websocket.observation();
    let closing = lease.discard_with_observation(connection.websocket, observation);
    drop(closing);
    assert_closing(&pool, &key(1));
    assert!(!control.destroyed.is_cancelled());

    let next = opening(&pool, &key(2));
    timeout(
        WEBSOCKET_CLOSE_TIMEOUT + Duration::from_secs(1),
        control.destroyed.cancelled(),
    )
    .await
    .expect("detached close still destroys the socket");
    drop(next);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_opening_releases_permit_while_its_rejected_socket_closes() {
    let pool = pool();
    let connect_lease = opening(&pool, &key(1));
    let shared = match pool.acquire_once(&key(1), None, false).0 {
        Some(WebSocketPoolAcquire::Wait(waiter)) => waiter,
        _ => panic!("same opening must be shared"),
    };
    let local_error = CodexEgressError::ConfigurationChanged;
    connect_lease
        .outcome
        .send_replace(WebSocketPoolConnectOutcome::LocalEgress(local_error));
    connect_lease.cancellation_token().cancel();
    let (connection, control) = connection();
    let closing = match connect_lease.connected_reserved(connection).await {
        Err((closing, error)) => {
            assert_eq!(error, Some(local_error));
            closing
        }
        Ok(_) => panic!("cancelled opening cannot deliver a socket"),
    };
    assert_eq!(
        shared.wait().await,
        WebSocketPoolConnectOutcome::LocalEgress(local_error)
    );
    control.close_started.cancelled().await;
    assert_closing(&pool, &key(1));
    let next = opening(&pool, &key(2));
    assert!(!control.destroyed.is_cancelled());

    control.release_close();
    closing.await.expect("rejected socket closes");
    assert!(control.destroyed.is_cancelled());
    drop(next);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn dropped_busy_lease_aborts_socket_and_fences_same_key() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    drop(lease);
    assert_closing(&pool, &key(1));
    assert!(!control.destroyed.is_cancelled());
    let next = opening(&pool, &key(2));
    assert!(pool.acquire_once(&key(1), None, false).0.is_none());
    timeout(Duration::from_secs(1), control.destroyed.cancelled())
        .await
        .expect("aborted pump is destroyed");
    drop(next);
    drop(connection);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn idle_shutdown_bounds_close_without_a_retirement_task() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    lease.put(connection).await;
    timeout(
        WEBSOCKET_CLOSE_TIMEOUT + Duration::from_secs(1),
        pool.shutdown(),
    )
    .await
    .expect("idle socket close is bounded");
    assert!(control.close_started.is_cancelled());
    assert!(control.destroyed.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn new_opening_preserves_all_idle_continuations() {
    let pool = pool_with_limit(3);
    let mut controls = Vec::new();
    for index in 1..=3 {
        let (mut connection, lease, control) = connected(&pool, &key(index)).await;
        connection
            .continuation
            .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":format!("response-{index}")}}));
        lease.put(connection).await;
        controls.push((index, control));
    }
    let next = opening(&pool, &key(4));
    assert_eq!(pool.lock_state().slots.len(), 4);
    drop(next);
    for (index, control) in controls {
        assert!(!control.close_started.is_cancelled());
        control.release_close();
        match pool
            .acquire(&key(index), Some(&format!("response-{index}")), false)
            .await
        {
            WebSocketPoolAcquire::Reused { connection, lease } => {
                lease.put(*connection).await;
            }
            _ => panic!("unrelated continuation must retain its exact owner"),
        }
    }
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn account_eviction_fences_raced_socket_but_frees_opening_permit() {
    let pool = pool();
    let first = opening(&pool, &key(1));
    let (connection, control) = connection();
    pool.evict_account("account").await;
    assert_eq!(pool.lock_state().slots.len(), 1);
    let closing = match first.connected_reserved(connection).await {
        Err((closing, _)) => closing,
        Ok(_) => panic!("evicted opening cannot deliver a socket"),
    };
    control.close_started.cancelled().await;
    assert_closing(&pool, &key(1));
    assert!(!control.destroyed.is_cancelled());
    let next = opening(&pool, &key(2));
    control.release_close();
    closing.await.expect("retired opening closes");
    assert!(control.destroyed.is_cancelled());
    drop(next);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn same_key_after_eviction_waits_for_cancelled_opening_to_release_capacity() {
    let pool = pool_with_limit(2);
    let key = key(1);
    let first = opening(&pool, &key);
    let first_id = first.id;
    let shared = match pool.acquire_once(&key, None, false).0 {
        Some(WebSocketPoolAcquire::Wait(waiter)) => waiter,
        _ => panic!("active opening must be shared"),
    };
    let (connection, control) = connection();
    pool.evict_account("account").await;
    assert_eq!(shared.wait().await, WebSocketPoolConnectOutcome::Failed);

    let mut waiting = Box::pin(pool.acquire(&key, None, false));
    assert!(
        futures::poll!(waiting.as_mut()).is_pending(),
        "new requests must not subscribe to an already-cancelled opening",
    );
    let closing = match first.connected_reserved(connection).await {
        Err((closing, _)) => closing,
        Ok(_) => panic!("evicted opening cannot deliver a socket"),
    };
    control.close_started.cancelled().await;
    assert_closing(&pool, &key);
    assert!(futures::poll!(waiting.as_mut()).is_pending());
    assert!(!control.destroyed.is_cancelled());

    control.release_close();
    let next = timeout(Duration::from_secs(1), waiting)
        .await
        .expect("same-key request receives fresh capacity after destruction");
    assert!(control.destroyed.is_cancelled());
    match next {
        WebSocketPoolAcquire::Connect(lease) => {
            assert_ne!(lease.id, first_id);
            drop(lease);
        }
        _ => panic!("same-key request must get a fresh opening"),
    }
    closing.await.expect("evicted socket closes");
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_opening_does_not_trigger_another_idle_retirement() {
    let pool = pool();
    let (connection, lease, control) = connected(&pool, &key(1)).await;
    lease.put(connection).await;
    let connecting = opening(&pool, &key(2));
    connecting.cancellation_token().cancel();
    let next_key = key(3);
    let mut waiting = Box::pin(pool.acquire(&next_key, None, false));
    assert!(futures::poll!(waiting.as_mut()).is_pending());
    assert!(matches!(
        pool.lock_state().slots.get(&key(1)),
        Some(WebSocketPoolSlot::Idle { .. })
    ));
    assert!(!control.close_started.is_cancelled());
    drop(connecting);
    let next = timeout(Duration::from_secs(1), waiting)
        .await
        .expect("cancelled opening returns its capacity");
    assert!(matches!(next, WebSocketPoolAcquire::Connect(_)));
    assert!(!control.close_started.is_cancelled());
    drop(next);
    control.release_close();
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn repeated_retirement_preserves_the_original_local_opening_failure() {
    let pool = pool();
    let connecting = opening(&pool, &key(1));
    let shared = match pool.acquire_once(&key(1), None, false).0 {
        Some(WebSocketPoolAcquire::Wait(waiter)) => waiter,
        _ => panic!("same opening must be shared"),
    };
    let local_error = CodexEgressError::SourceDisabled;
    connecting
        .outcome
        .send_replace(WebSocketPoolConnectOutcome::LocalEgress(local_error));
    pool.evict_account("account").await;
    pool.evict_account("account").await;
    assert!(pool.acquire_once(&key(1), None, false).0.is_none());
    tokio::time::advance(Duration::from_secs(61)).await;
    pool.maintain_idle_connections().await;
    assert_eq!(
        shared.wait().await,
        WebSocketPoolConnectOutcome::LocalEgress(local_error),
    );
    assert_eq!(pool.lock_state().slots.len(), 1);
    drop(connecting);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn downstream_cancellation_owns_idle_socket_until_closed() {
    let pool = pool();
    let key = key(1).with_downstream_connection_id("downstream-a");
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&key, &cancellation);
    let (connection, lease, control) = connected(&pool, &key).await;
    lease.put(connection).await;
    cancellation.cancel();
    control.close_started.cancelled().await;
    assert_closing(&pool, &key);
    assert!(!control.destroyed.is_cancelled());
    control.release_close();
    control.destroyed.cancelled().await;
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_busy_downstream_retires_only_on_return() {
    let pool = pool();
    let key = key(1).with_downstream_connection_id("downstream-a");
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&key, &cancellation);
    let (connection, lease, control) = connected(&pool, &key).await;
    cancellation.cancel();
    tokio::task::yield_now().await;
    assert!(!control.close_started.is_cancelled());
    assert_eq!(pool.lock_state().slots.len(), 1);
    let returning = tokio::spawn(async move {
        lease.put(connection).await;
    });
    control.close_started.cancelled().await;
    assert_closing(&pool, &key);
    control.release_close();
    returning.await.unwrap();
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn exact_continuation_moves_binding_and_old_cancellation_cannot_close_new_owner() {
    let pool = pool();
    let old = key(1).with_downstream_connection_id("downstream-a");
    let new = key(1).with_downstream_connection_id("downstream-b");
    let old_cancel = gateway_core::lifecycle::CancellationToken::new();
    let new_cancel = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&old, &old_cancel);
    pool.register_downstream(&new, &new_cancel);
    let (mut connection, lease, control) = connected(&pool, &old).await;
    connection
        .continuation
        .observe(Some("response.completed"), &serde_json::json!({"type":"response.completed","response":{"id":"response-owned".to_owned()}}));
    let id = connection.websocket.connection_id();
    lease.put(connection).await;
    let WebSocketPoolAcquire::Reused { connection, lease } =
        pool.acquire(&new, Some("response-owned"), false).await
    else {
        panic!("exact continuation should transfer the existing socket");
    };
    assert_eq!(connection.websocket.connection_id(), id);
    old_cancel.cancel();
    tokio::task::yield_now().await;
    assert!(!control.close_started.is_cancelled());
    lease.put(*connection).await;
    assert!(!control.close_started.is_cancelled());
    new_cancel.cancel();
    control.close_started.cancelled().await;
    assert_closing(&pool, &new);
    control.release_close();
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn explicit_http_fallback_releases_only_its_downstream_idle_connections() {
    let pool = pool_with_limit(2);
    let first = key(1).with_downstream_connection_id("downstream-a");
    let second = key(2).with_downstream_connection_id("downstream-b");
    let first_cancel = gateway_core::lifecycle::CancellationToken::new();
    let second_cancel = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&first, &first_cancel);
    pool.register_downstream(&second, &second_cancel);
    let (connection, lease, first_control) = connected(&pool, &first).await;
    lease.put(connection).await;
    let (connection, lease, second_control) = connected(&pool, &second).await;
    lease.put(connection).await;
    first_control.release_close();
    pool.release_downstream_connections("downstream-a").await;
    assert!(first_control.destroyed.is_cancelled());
    assert!(!second_control.close_started.is_cancelled());
    second_control.release_close();
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn registered_downstream_rebinding_retires_its_previous_chain() {
    let pool = pool_with_limit(2);
    let first = key(1).with_downstream_connection_id("downstream-a");
    let second = key(2).with_downstream_connection_id("downstream-a");
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&first, &cancellation);
    let (connection, lease, control) = connected(&pool, &first).await;
    lease.put(connection).await;
    control.release_close();
    let replacement = pool.acquire(&second, None, false).await;
    assert!(matches!(replacement, WebSocketPoolAcquire::Connect(_)));
    control.destroyed.cancelled().await;
    assert!(!pool.lock_state().slots.contains_key(&first));
    drop(replacement);
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn replacing_control_revokes_pending_reader_and_preserves_the_next_owner() {
    use gateway_core::engine::response_control::ResponseControl;
    let pool = pool();
    let (mut connection, lease, socket) = connected(&pool, &key(1)).await;
    let old = ResponseControl::default();
    connection.websocket.bind_control(Some(&old));
    let mut receiving = Box::pin(old.receive());
    assert!(futures::poll!(receiving.as_mut()).is_pending());
    let next = ResponseControl::default();
    connection.websocket.bind_control(Some(&next));
    assert!(
        timeout(Duration::from_secs(1), receiving)
            .await
            .unwrap()
            .is_err()
    );
    assert!(old.send("{}").await.is_err());
    let mut next_receiving = Box::pin(next.receive());
    assert!(futures::poll!(next_receiving.as_mut()).is_pending());
    connection.websocket.revoke_control();
    assert!(
        timeout(Duration::from_secs(1), next_receiving)
            .await
            .unwrap()
            .is_err()
    );
    socket.release_close();
    lease.put(connection).await;
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn bound_idle_socket_survives_idle_timeout_until_downstream_closes() {
    let mut pool = pool();
    pool.config.max_age = Duration::from_secs(3600);
    let bound = key(1).with_downstream_connection_id("active-downstream");
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    pool.register_downstream(&bound, &cancellation);
    let (connection, lease, socket) = connected(&pool, &bound).await;
    lease.put(connection).await;
    tokio::time::advance(Duration::from_secs(301)).await;
    pool.maintain_idle_connections().await;
    assert!(!socket.close_started.is_cancelled());
    assert_eq!(pool.lock_state().slots.len(), 1);
    cancellation.cancel();
    socket.close_started.cancelled().await;
    socket.release_close();
    pool.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn online_pool_changes_preserve_existing_lifetimes_and_account_opening_limits() {
    use gateway_core::{runtime::RequestTuningHandle, settings::OpenAiWebSocketPoolSettings};
    let handle = RequestTuningHandle::default();
    let original = OpenAiWebSocketPoolSettings {
        max_age_ms: 60000,
        idle_timeout_ms: 60000,
        ..Default::default()
    };
    handle.publish_openai_websocket_pool(original);
    let pool = pool_with_limit(2).with_request_tuning_without_account_concurrency(handle.clone());
    let (old, old_lease, old_control) = connected(&pool, &key(1)).await;
    old_lease.put(old).await;
    let opening_old = opening(&pool, &key(2));
    let changed = OpenAiWebSocketPoolSettings {
        max_age_ms: 1000,
        idle_timeout_ms: 500,
        fast_path_budget_ms: 222,
        stream_idle_timeout_ms: 333,
        ..original
    };
    handle.publish_openai_websocket_pool(changed);
    let (old_opened, control) = connection();
    let (old_opened, lease) = opening_old
        .connected_reserved(old_opened)
        .await
        .unwrap_or_else(|_| panic!("original opening"));
    assert_eq!(old_opened.lifetime.max_age, Duration::from_secs(60));
    lease.put(*old_opened).await;
    let (new, new_lease, new_control) = connected(&pool, &key(3)).await;
    assert_eq!(new.lifetime.max_age, Duration::from_secs(1));
    new_lease.put(new).await;
    assert_eq!(pool.fast_path_budget(), Duration::from_millis(222));
    assert_eq!(pool.stream_idle_timeout(), Some(Duration::from_millis(333)));
    assert_eq!(pool.lock_state().slots.len(), 3);
    tokio::time::advance(Duration::from_secs(2)).await;
    pool.maintain_idle_connections().await;
    assert!(!old_control.close_started.is_cancelled());
    assert!(!control.close_started.is_cancelled());
    new_control.close_started.cancelled().await;
    let first = opening(&pool, &key(4));
    let second = opening(&pool, &key(5));
    assert!(pool.acquire_once(&key(6), None, false).0.is_none());
    drop(first);
    drop(second);
    old_control.release_close();
    control.release_close();
    new_control.release_close();
    pool.shutdown().await;
}
