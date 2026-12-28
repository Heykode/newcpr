//! Codex WebSocket 连接池。

mod capacity;
mod downstream;
mod lanes;
mod lease;
#[cfg(test)]
mod lifecycle_tests;
pub(crate) mod proxy_capacity;
#[cfg(test)]
mod proxy_capacity_tests;
pub(in crate::transport::websocket) mod state;
mod supervisor;
#[cfg(test)]
mod tests;

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicBool},
    time::Duration,
};

use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use self::state::{
    WebSocketPoolConnecting, WebSocketPoolSlot, WebSocketPoolState, close_pooled_connection,
};
use super::{CodexWebSocketExchangeError, pump::WebSocketConnectionObservation};
use crate::transport::egress::CodexEgressError;
use crate::transport::protocol::responses::CodexResponsesRequest;
use gateway_core::account::OutboundProxy;
use gateway_core::runtime::{AccountConcurrencyHandle, RequestTuningHandle};

pub use self::state::CodexWebSocketPoolKey;
pub(crate) use self::state::CodexWebSocketRouting;
pub(crate) use self::{
    lease::{
        WebSocketPoolAcquire, WebSocketPoolConnectLease, WebSocketPoolConnectOutcome,
        WebSocketPoolConnectWaiter, WebSocketPoolLease,
    },
    state::{CodexWebSocketConnectionMetadata, PooledWebSocketConnection},
};

pub(crate) const DEFAULT_FAST_PATH_BUDGET_MS: u64 = 800;
const DEFAULT_MAX_AGE: Duration = Duration::from_mins(55);
const DEFAULT_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const ADMISSION_RECHECK: Duration = Duration::from_millis(50);
pub(crate) const DEFAULT_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

enum PoolWait {
    Slot,
    Proxy,
}

#[derive(Clone, Copy)]
pub(super) enum PoolTarget<'a> {
    Standard,
    Continuation(&'a str),
    HttpHistory {
        history: &'a CodexResponsesRequest,
        deadline: tokio::time::Instant,
    },
}

/// WebSocket 连接池。
#[derive(Clone)]
pub struct CodexWebSocketPool {
    inner: Arc<Mutex<WebSocketPoolState>>,
    config: CodexWebSocketPoolConfig,
    tasks: TaskTracker,
    shutdown: CancellationToken,
    capacity_changed: watch::Sender<()>,
    account_concurrency: Option<AccountConcurrencyHandle>,
    maintenance_started: Arc<AtomicBool>,
    request_tuning: Option<RequestTuningHandle>,
}

impl Default for CodexWebSocketPool {
    fn default() -> Self {
        Self::with_config(CodexWebSocketPoolConfig::default())
    }
}

/// WebSocket 连接池配置。
#[derive(Debug, Clone, Copy)]
pub struct CodexWebSocketPoolConfig {
    /// 是否启用连接池。
    pub enabled: bool,
    /// 单个 socket 的最大生命周期。
    pub max_age: Duration,
    /// 并发分支等待可用连接的总时长、建连连续无进展的时长，分别计时。
    pub fast_path_budget: Duration,
    /// 后台维护间隔；`None` 表示不启动后台任务。
    pub maintenance_interval: Option<Duration>,
    /// Unbound idle connections are recycled independently of heartbeat traffic.
    pub idle_timeout: Duration,
    /// 等待下一条上游消息的空闲超时；`None` 或零值使用默认 300 秒。
    pub stream_idle_timeout: Option<Duration>,
}

impl Default for CodexWebSocketPoolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_age: DEFAULT_MAX_AGE,
            fast_path_budget: Duration::from_millis(DEFAULT_FAST_PATH_BUDGET_MS),
            maintenance_interval: Some(DEFAULT_MAINTENANCE_INTERVAL),
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            stream_idle_timeout: Some(DEFAULT_STREAM_IDLE_TIMEOUT),
        }
    }
}

impl CodexWebSocketPool {
    /// Resolve the current physical owner before selecting a random/fresh route.
    pub(crate) fn routing_owner(
        &self,
        key: &CodexWebSocketPoolKey,
        response_id: Option<&str>,
        exclusions_may_change: bool,
    ) -> Option<CodexWebSocketPoolKey> {
        let response_id = response_id?;
        let state = self.lock_state();
        if state.shutting_down || !self.effective_config().enabled {
            return None;
        }
        // 出口选择先于隐私规则。这里只定位唯一的旧出口与画像，不领取 socket；
        // acquire 仍按最终握手排除头及 response ID 严格校验原连接。
        let mut owners = state.slots.iter().filter_map(|(candidate, slot)| {
            (slot.latest_response_id() == Some(response_id)
                && candidate.matches_routing_owner(key, exclusions_may_change))
            .then_some(candidate)
        });
        let owner = owners.next()?;
        (!exclusions_may_change || owners.next().is_none()).then(|| owner.clone())
    }

    /// 构造连接池策略和状态；生产容量由账号运行快照提供。
    pub fn new(max_age: Duration) -> Self {
        Self::with_config(CodexWebSocketPoolConfig {
            max_age,
            maintenance_interval: None,
            ..CodexWebSocketPoolConfig::default()
        })
    }

    /// 使用完整配置构造连接池。
    pub fn with_config(config: CodexWebSocketPoolConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WebSocketPoolState::default())),
            config,
            tasks: TaskTracker::new(),
            shutdown: CancellationToken::new(),
            capacity_changed: watch::channel(()).0,
            account_concurrency: None,
            maintenance_started: Arc::new(AtomicBool::new(false)),
            request_tuning: None,
        }
    }

    #[must_use]
    pub fn with_request_tuning(mut self, request_tuning: RequestTuningHandle) -> Self {
        self.account_concurrency = Some(request_tuning.account_concurrency());
        self.request_tuning = Some(request_tuning);
        // Attach the live handle before spawning maintenance so the supervisor
        // observes the same settings as foreground pool operations.
        self.spawn_maintenance_task();
        self
    }

    /// Keep the public legacy provider initializer's standalone pool behavior.
    pub(crate) fn with_request_tuning_without_account_concurrency(
        mut self,
        request_tuning: RequestTuningHandle,
    ) -> Self {
        self.request_tuning = Some(request_tuning);
        self.spawn_maintenance_task();
        self
    }

    fn effective_config(&self) -> CodexWebSocketPoolConfig {
        let mut config = self.config;
        if let Some(handle) = &self.request_tuning {
            if let Some(settings) = handle.openai_websocket_pool() {
                config.enabled = settings.enabled;
                config.max_age = Duration::from_millis(settings.max_age_ms);
                config.fast_path_budget = Duration::from_millis(settings.fast_path_budget_ms);
                config.idle_timeout = Duration::from_millis(settings.idle_timeout_ms);
                config.stream_idle_timeout = (settings.stream_idle_timeout_ms != 0)
                    .then(|| Duration::from_millis(settings.stream_idle_timeout_ms));
            } else {
                let tuning = handle.load();
                config.max_age = Duration::from_millis(tuning.websocket_max_age_ms);
                config.stream_idle_timeout = (tuning.websocket_stream_idle_timeout_ms != 0)
                    .then(|| Duration::from_millis(tuning.websocket_stream_idle_timeout_ms));
            }
        }
        config
    }

    /// Attach authoritative account limits when embedding the standalone transport.
    #[must_use]
    pub fn with_account_concurrency(mut self, limits: AccountConcurrencyHandle) -> Self {
        self.account_concurrency = Some(limits);
        self
    }

    pub(crate) fn fast_path_budget(&self) -> Duration {
        self.effective_config().fast_path_budget
    }

    /// 等待下一条上游消息的空闲超时；`None` 或零值使用默认 300 秒。
    pub(crate) fn stream_idle_timeout(&self) -> Option<Duration> {
        self.effective_config().stream_idle_timeout
    }

    /// 注册由连接池生命周期托管的 opening 任务。
    pub(crate) fn spawn_connect_task(&self, future: impl Future<Output = ()> + Send + 'static) {
        drop(self.tasks.spawn(future));
    }

    fn route_limit(
        &self,
        state: &WebSocketPoolState,
        key: &CodexWebSocketPoolKey,
    ) -> Result<usize, CodexEgressError> {
        if let Some(error) = state
            .egress_config
            .as_ref()
            .and_then(|config| key.unavailable_egress(config))
        {
            return Err(error);
        }
        self.account_limit(key.account_id())
            .ok_or(CodexEgressError::ConfigurationChanged)
    }

    pub(in crate::transport) fn check_route(
        &self,
        key: &CodexWebSocketPoolKey,
    ) -> Result<(), CodexEgressError> {
        self.route_limit(&self.lock_state(), key).map(|_| ())
    }

    pub(super) async fn acquire_for_route(
        &self,
        mut key: CodexWebSocketPoolKey,
        target: PoolTarget<'_>,
        requires_search: bool,
        proxy: Option<&OutboundProxy>,
    ) -> Result<WebSocketPoolAcquire, CodexWebSocketExchangeError> {
        let required_response_id = match target {
            PoolTarget::Continuation(id) => Some(id),
            _ => None,
        };
        // 参与过并发竞争的请求不能因其他分支退出而恢复为可驱逐连接的首请求。
        let fresh =
            matches!(target, PoolTarget::HttpHistory { history, .. } if history.fresh_http_history);
        if fresh && !self.select_vacant_lane(&mut key) {
            if let Err(error) = self.check_route(&key) {
                return Ok(WebSocketPoolAcquire::LocalEgress(error));
            }
            return Ok(WebSocketPoolAcquire::Bypass(
                WebSocketPoolBypassReason::Busy,
            ));
        }
        let mut parallel = fresh;
        let mut retry = false;
        let mut proxy_permit = None;
        self.spawn_maintenance_task();
        let mut changed = self.capacity_changed.subscribe();
        loop {
            changed.borrow_and_update();
            if !fresh && let PoolTarget::HttpHistory { history, deadline } = target {
                // 首次无竞争的空闲命中不因同步比较历史而过期。排过队的请求仍遵守原截止。
                if !self.select_http_lane(&mut key, history, &mut parallel)
                    || ((retry || parallel) && tokio::time::Instant::now() >= deadline)
                {
                    drop(proxy_permit.take());
                    if let Some(stop) = self
                        .wait_for_http_change(&key, deadline, &mut changed)
                        .await
                    {
                        return Ok(stop);
                    }
                    continue;
                }
                retry = true;
            }
            let (acquire, close) = self.acquire_step(
                &key,
                required_response_id,
                requires_search,
                proxy.is_some() && proxy_permit.is_none(),
                fresh,
            );
            drop(self.start_closing(close));
            match acquire {
                Ok(WebSocketPoolAcquire::Connect(mut lease)) => {
                    lease.proxy_permit = proxy_permit;
                    lease.http_branch = parallel;
                    return Ok(WebSocketPoolAcquire::Connect(lease));
                }
                Ok(
                    WebSocketPoolAcquire::Wait(_)
                    | WebSocketPoolAcquire::Bypass(WebSocketPoolBypassReason::Busy),
                ) if !fresh && matches!(target, PoolTarget::HttpHistory { .. }) => {
                    // 快照之后候选被其他请求抢占，重新选路。
                    parallel = true;
                    drop(proxy_permit.take());
                    continue;
                }
                Ok(ready) => return Ok(ready),
                Err(PoolWait::Proxy) => {
                    if parallel && let PoolTarget::HttpHistory { deadline, .. } = target {
                        // 只申请同一进程的物理名额，不传入可驱逐空闲连接的池。
                        // changed 在选路前已订阅，连接归还时优先重新选路。
                        proxy_permit = tokio::select! {
                            biased;
                            stop = self.wait_for_http_change(&key, deadline, &mut changed) => {
                                if let Some(stop) = stop {
                                    return Ok(stop);
                                }
                                continue;
                            }
                            permit = proxy_capacity::acquire(proxy, None) => permit?,
                        };
                    } else {
                        proxy_permit =
                            proxy_capacity::acquire_for_key(proxy, Some(self), Some(&key)).await?;
                    }
                    continue;
                }
                Err(PoolWait::Slot) => drop(proxy_permit.take()),
            }
            // Core snapshots have no Tokio dependency. The bounded recheck notices
            // live limit increases even when this account has no returning socket.
            tokio::select! {
                _ = self.shutdown.cancelled() => {
                    return Ok(WebSocketPoolAcquire::Bypass(WebSocketPoolBypassReason::Disabled));
                }
                _ = changed.changed() => {}
                _ = tokio::time::sleep(ADMISSION_RECHECK) => {}
            }
        }
    }

    fn acquire_step(
        &self,
        key: &CodexWebSocketPoolKey,
        required_response_id: Option<&str>,
        requires_search: bool,
        needs_proxy: bool,
        fresh: bool,
    ) -> (
        Result<WebSocketPoolAcquire, PoolWait>,
        Vec<capacity::RetiredConnection>,
    ) {
        let mut close = Vec::new();
        let acquire = (|| {
            let mut state = self.lock_state();
            if !self.effective_config().enabled || state.shutting_down {
                return Ok(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::Disabled,
                ));
            }
            let limit = match self.route_limit(&state, key) {
                Ok(limit) => limit,
                Err(error) => return Ok(WebSocketPoolAcquire::LocalEgress(error)),
            };
            if state.downstream_closed(key) {
                return Ok(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::Disabled,
                ));
            }
            // 选路后空位可能被并发请求抢占，恢复时不能借用它的历史。
            if fresh && state.slots.contains_key(key) {
                return Ok(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::Busy,
                ));
            }
            let requested_key = key;
            let rebind_downstream = state.has_downstream_binding(requested_key);
            let key = if let Some(response_id) = required_response_id {
                let Some(key) = state.slots.iter().find_map(|(candidate, slot)| {
                    (candidate.same_logical_connection(key)
                        && slot.latest_response_id() == Some(response_id))
                    .then(|| candidate.clone())
                }) else {
                    return Ok(state
                        .continuation_loss(key, response_id, tokio::time::Instant::now())
                        .map_or(
                            WebSocketPoolAcquire::Bypass(
                                WebSocketPoolBypassReason::ContinuationNotFound,
                            ),
                            WebSocketPoolAcquire::ContinuationLost,
                        ));
                };
                key
            } else {
                state
                    .slots
                    .get_key_value(key)
                    .map_or_else(|| key.clone(), |(stored, _)| stored.clone())
            };
            if rebind_downstream
                && key.downstream_connection_id != requested_key.downstream_connection_id
            {
                let target = key
                    .clone()
                    .with_downstream_connection_id(requested_key.downstream_connection_id.clone());
                if let Some(slot) = state.slots.get(&target) {
                    if matches!(slot, WebSocketPoolSlot::Busy(_)) {
                        return Ok(WebSocketPoolAcquire::Bypass(
                            WebSocketPoolBypassReason::Busy,
                        ));
                    }
                    close.extend(state.take_downstream_connections(
                        &requested_key.downstream_connection_id,
                        None,
                        "downstream_rebound",
                    ));
                    return Err(PoolWait::Slot);
                }
            }
            match state.slots.get(&key) {
                Some(WebSocketPoolSlot::Busy(_)) => {
                    return Ok(WebSocketPoolAcquire::Bypass(
                        WebSocketPoolBypassReason::Busy,
                    ));
                }
                Some(WebSocketPoolSlot::Connecting(connecting)) => {
                    if connecting.cancellation.is_cancelled() {
                        return Err(PoolWait::Slot);
                    }
                    return Ok(WebSocketPoolAcquire::Wait(WebSocketPoolConnectWaiter {
                        receiver: connecting.outcome.subscribe(),
                        progress: connecting.progress.clone(),
                    }));
                }
                Some(WebSocketPoolSlot::Closing(_)) => return Err(PoolWait::Slot),
                Some(WebSocketPoolSlot::Idle { .. }) => {
                    let Some(WebSocketPoolSlot::Idle {
                        mut connection,
                        idle_since,
                    }) = state.slots.remove(&key)
                    else {
                        return Ok(WebSocketPoolAcquire::Bypass(
                            WebSocketPoolBypassReason::Busy,
                        ));
                    };
                    // 零成本探活：后台 pump 已实时感知连接死亡（RST/Close/EOF/失活），
                    // 复用前只需读取 is_closed 标志，避免复用到静默死连接后卡到超时。
                    let expired = connection.created_at.elapsed() >= connection.lifetime.max_age;
                    let closed = connection.websocket.is_closed();
                    let idle_expired = !state.has_downstream_binding(&key)
                        && idle_since.elapsed() >= connection.lifetime.idle_timeout;
                    let downstream_closed = state.downstream_closed(&key);
                    // Hosted search must be initialized by the socket's first payload.
                    // A generate=false prewarm is a payload; handshake-only is not.
                    let search_activation_required =
                        requires_search && connection.initial_search_declared == Some(false);
                    if !expired
                        && !closed
                        && !idle_expired
                        && !downstream_closed
                        && !search_activation_required
                    {
                        connection.websocket.revoke_control();
                        close.extend(state.take_downstream_connections(
                            &requested_key.downstream_connection_id,
                            Some(&key),
                            "downstream_rebound",
                        ));
                        let key = if rebind_downstream {
                            key.with_downstream_connection_id(
                                requested_key.downstream_connection_id.clone(),
                            )
                        } else {
                            key
                        };
                        let lease = WebSocketPoolLease::reserve(
                            self.clone(),
                            key.clone(),
                            connection.continuation.latest_response_id(),
                            connection.lifetime.max_age,
                        )
                        .with_websocket(&connection.websocket);
                        state
                            .slots
                            .insert(key, WebSocketPoolSlot::Busy(lease.reservation.clone()));
                        return Ok(WebSocketPoolAcquire::Reused { connection, lease });
                    }
                    let observation = if downstream_closed {
                        connection
                            .websocket
                            .observation()
                            .with_exit_reason("downstream_connection_closed")
                    } else if idle_expired && !closed {
                        connection
                            .websocket
                            .observation()
                            .with_exit_reason("idle_timeout_expired")
                    } else if expired && !closed {
                        connection
                            .websocket
                            .observation()
                            .with_exit_reason("max_age_expired")
                    } else if search_activation_required && !closed {
                        connection
                            .websocket
                            .observation()
                            .with_exit_reason("search_activation_required")
                    } else {
                        connection.websocket.observation()
                    };
                    close.push(Self::retire_connection(
                        &mut state,
                        key,
                        *connection,
                        if downstream_closed {
                            Some("downstream_connection_closed")
                        } else if idle_expired && !closed {
                            Some("idle_timeout_expired")
                        } else if expired && !closed {
                            Some("max_age_expired")
                        } else {
                            (search_activation_required && !closed)
                                .then_some("search_activation_required")
                        },
                    ));
                    if required_response_id.is_some() {
                        return Ok(WebSocketPoolAcquire::ContinuationLost(observation));
                    }
                    return Err(PoolWait::Slot);
                }
                None => {}
            }

            if required_response_id.is_some() {
                return Ok(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::ContinuationNotFound,
                ));
            }
            close.extend(state.take_downstream_connections(
                &requested_key.downstream_connection_id,
                Some(&key),
                "downstream_rebound",
            ));
            if state
                .opening_by_account
                .get(key.account_id())
                .copied()
                .unwrap_or(0)
                >= limit
            {
                return Err(PoolWait::Slot);
            }
            if needs_proxy {
                return Err(PoolWait::Proxy);
            }
            let lease = WebSocketPoolConnectLease::reserve(self.clone(), &mut state, &key);
            state.slots.insert(
                key,
                WebSocketPoolSlot::Connecting(WebSocketPoolConnecting {
                    max_age: lease.lifetime.max_age,
                    id: lease.id,
                    progress: lease.progress.clone(),
                    outcome: lease.outcome.clone(),
                    cancellation: lease.cancellation.clone(),
                }),
            );
            Ok(WebSocketPoolAcquire::Connect(lease))
        })();
        (acquire, close)
    }

    async fn put_reserved(
        &self,
        key: &CodexWebSocketPoolKey,
        reservation_id: Uuid,
        connection: PooledWebSocketConnection,
    ) {
        // The original downstream retains idle control until checkout replaces it
        // or retirement closes the socket. Terminal delivery alone is not revocation.
        let mut connection = Some(connection);
        let mut close = Vec::new();
        {
            let mut state = self.lock_state();
            let expired = connection.as_ref().is_some_and(|connection| {
                connection.created_at.elapsed() >= connection.lifetime.max_age
            });
            let key = state
                .slots
                .get_key_value(key)
                .map_or_else(|| key.clone(), |(stored, _)| stored.clone());
            let owns_reservation = matches!(
                state.slots.get(&key),
                Some(WebSocketPoolSlot::Busy(reservation))
                    if reservation.id == reservation_id
            );
            let retire_on_return = matches!(
                state.slots.get(&key),
                Some(WebSocketPoolSlot::Busy(reservation))
                    if reservation.id == reservation_id && reservation.retire_on_return
            );
            let account_unavailable = self.account_limit(key.account_id()).is_none();
            if owns_reservation
                && (expired
                    || retire_on_return
                    || account_unavailable
                    || state.downstream_closed(&key)
                    || state.shutting_down
                    || !self.effective_config().enabled)
            {
                if let Some(connection) = connection.take() {
                    close.push(Self::retire_connection(
                        &mut state,
                        key,
                        connection,
                        Some(if expired {
                            "max_age_expired"
                        } else {
                            "connection_retired"
                        }),
                    ));
                }
            } else if owns_reservation && let Some(connection) = connection.take() {
                state.slots.insert(
                    key,
                    WebSocketPoolSlot::Idle {
                        connection: Box::new(connection),
                        idle_since: tokio::time::Instant::now(),
                    },
                );
            }
        }
        self.capacity_changed.send_replace(());
        self.close_retired_connections(close).await;
        if let Some(connection) = connection {
            let _ = self.tasks.spawn(close_pooled_connection(connection)).await;
        }
    }

    fn discard_reserved_now(&self, key: &CodexWebSocketPoolKey, reservation_id: Uuid) {
        let mut state = self.lock_state();
        if matches!(
            state.slots.get(key),
            Some(WebSocketPoolSlot::Busy(reservation)) if reservation.id == reservation_id
        ) {
            state.slots.remove(key);
            self.capacity_changed.send_replace(());
        }
    }

    fn discard_reserved_with_observation(
        &self,
        key: &CodexWebSocketPoolKey,
        reservation_id: Uuid,
        websocket: super::pump::PumpedWebSocket,
        observation: WebSocketConnectionObservation,
    ) -> tokio::task::JoinHandle<()> {
        let mut state = self.lock_state();
        let latest_response_id = match state.slots.get(key) {
            Some(WebSocketPoolSlot::Busy(reservation)) if reservation.id == reservation_id => {
                reservation.latest_response_id.clone()
            }
            _ => {
                drop(state);
                return self.start_discarding_socket(websocket, None);
            }
        };
        let retired = Self::retire_websocket(
            &mut state,
            key.clone(),
            websocket,
            latest_response_id.as_deref(),
            observation,
        );
        drop(state);
        self.start_discarding_one(retired)
    }

    fn discard_reserved_after_termination(
        &self,
        key: &CodexWebSocketPoolKey,
        reservation_id: Uuid,
        termination: super::pump::PumpTermination,
    ) {
        let mut state = self.lock_state();
        let reservation = match state.slots.get(key) {
            Some(WebSocketPoolSlot::Busy(reservation)) if reservation.id == reservation_id => {
                let latest_response_id = reservation.latest_response_id.clone();
                state.remember_continuation_loss(
                    key,
                    latest_response_id.as_deref(),
                    termination.observation().with_exit_reason("lease_dropped"),
                    tokio::time::Instant::now(),
                );
                state
                    .slots
                    .insert(key.clone(), WebSocketPoolSlot::Closing(reservation_id));
                Some((key.clone(), reservation_id))
            }
            _ => None,
        };
        drop(state);
        self.start_aborting_socket(termination, reservation);
    }

    async fn finish_connect_reserved(
        &self,
        key: &CodexWebSocketPoolKey,
        connect_id: Uuid,
        connection: PooledWebSocketConnection,
    ) -> Result<(Box<PooledWebSocketConnection>, WebSocketPoolLease), tokio::task::JoinHandle<()>>
    {
        let mut state = self.lock_state();
        let owns_connect = matches!(
            state.slots.get(key),
            Some(WebSocketPoolSlot::Connecting(connecting)) if connecting.id == connect_id
        );
        let cancelled = matches!(state.slots.get(key),
            Some(WebSocketPoolSlot::Connecting(connecting)) if connecting.cancellation.is_cancelled());
        if owns_connect && !cancelled && !state.shutting_down && self.effective_config().enabled {
            let lease = WebSocketPoolLease::reserve(
                self.clone(),
                key.clone(),
                None,
                connection.lifetime.max_age,
            )
            .with_websocket(&connection.websocket);
            state.slots.insert(
                key.clone(),
                WebSocketPoolSlot::Busy(lease.reservation.clone()),
            );
            Ok((Box::new(connection), lease))
        } else {
            let closing = if owns_connect {
                let retired = Self::retire_connection(
                    &mut state,
                    key.clone(),
                    connection,
                    Some("opening_cancelled"),
                );
                drop(state);
                self.start_closing_one(retired)
            } else {
                drop(state);
                self.start_closing_socket(connection.websocket, None)
            };
            Err(closing)
        }
    }

    async fn fail_connect(&self, key: &CodexWebSocketPoolKey, connect_id: Uuid) {
        self.fail_connect_now(key, connect_id);
    }

    fn fail_connect_now(&self, key: &CodexWebSocketPoolKey, connect_id: Uuid) {
        let mut state = self.lock_state();
        if matches!(
            state.slots.get(key),
            Some(WebSocketPoolSlot::Connecting(connecting)) if connecting.id == connect_id
        ) {
            state.slots.remove(key);
            self.capacity_changed.send_replace(());
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, WebSocketPoolState> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketPoolBypassReason {
    Disabled,
    Busy,
    Cap,
    ContinuationNotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSocketPoolDecision {
    kind: WebSocketPoolDecisionKind,
}

impl WebSocketPoolDecision {
    pub fn new() -> Self {
        Self {
            kind: WebSocketPoolDecisionKind::New,
        }
    }

    pub fn reuse() -> Self {
        Self {
            kind: WebSocketPoolDecisionKind::Reuse,
        }
    }

    pub fn kind(self) -> &'static str {
        self.kind.as_str()
    }

    pub const fn is_reuse(self) -> bool {
        matches!(self.kind, WebSocketPoolDecisionKind::Reuse)
    }
}

impl Default for WebSocketPoolDecision {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebSocketPoolDecisionKind {
    New,
    Reuse,
}

impl WebSocketPoolDecisionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Reuse => "reuse",
        }
    }
}
