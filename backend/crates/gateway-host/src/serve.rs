//! HTTP 监听、OS signal、原子连接注册与优雅 drain。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::lifecycle::{
    ConnectionDraining, ConnectionGuard, ConnectionLifecycle, HttpAdmitted,
};
use tokio::sync::Notify;

const DRAINING_BIT: usize = 1usize << (usize::BITS - 1);
const ACTIVE_MASK: usize = !DRAINING_BIT;

/// 从使用固定延迟交接的版本升级时，旧进程可能尚未释放监听端口，
/// 可能在旧进程释放监听端口前尝试绑定，因此对 AddrInUse 保留有限重试窗口。
const BIND_RETRY_WINDOW: Duration = Duration::from_secs(10);
const BIND_RETRY_MAX_DELAY: Duration = Duration::from_secs(1);

pub struct ConnectionTracker {
    state: Arc<ConnectionState>,
    cancellation: CancellationToken,
    retirement: Mutex<CancellationToken>,
    finishing: AtomicBool,
    slot: Option<axum::http::HeaderValue>,
}

struct ConnectionState {
    value: AtomicUsize,
    idle: Notify,
}

impl ConnectionTracker {
    #[must_use]
    pub fn new(cancellation: CancellationToken) -> Self {
        Self {
            state: Arc::new(ConnectionState {
                value: AtomicUsize::new(0),
                idle: Notify::new(),
            }),
            cancellation,
            retirement: Mutex::new(CancellationToken::new()),
            finishing: AtomicBool::new(false),
            slot: None,
        }
    }

    pub(crate) fn begin_draining(&self) {
        self.cancellation.cancel();
        self.pause();
    }

    pub(crate) fn set_slot(&mut self, slot: &str) {
        self.slot = Some(axum::http::HeaderValue::from_str(slot).expect("validated slot"));
    }

    pub(crate) fn finish_handoff(&self) {
        self.finishing.store(true, Ordering::Release);
        self.begin_draining();
    }

    pub(crate) fn finishing(&self) -> bool {
        self.finishing.load(Ordering::Acquire)
    }

    /// The old entry can still forward requests it accepted before the reload.
    pub fn retire_websockets(&self) {
        self.retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel();
    }

    pub fn pause(&self) {
        let token = self
            .retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.state.value.fetch_or(DRAINING_BIT, Ordering::AcqRel);
        token.cancel();
        if previous & ACTIVE_MASK == 0 {
            self.state.idle.notify_waiters();
        }
    }

    pub fn resume(&self) {
        let mut token = self
            .retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.cancellation.is_cancelled() && token.is_cancelled() {
            *token = CancellationToken::new();
            self.state.value.fetch_and(ACTIVE_MASK, Ordering::AcqRel);
        }
    }

    #[must_use]
    pub fn active(&self) -> usize {
        self.state.value.load(Ordering::Acquire) & ACTIVE_MASK
    }

    pub async fn wait_until_idle(&self, timeout: Duration) {
        let wait = async {
            loop {
                let notified = self.state.idle.notified();
                tokio::pin!(notified);
                // notify_waiters 不保存许可：必须先 enable 注册等待者，再读
                // 活跃计数；否则最后一个 guard 在读数与首次 poll 之间 drop
                // 时唤醒丢失，只能等满整个超时。
                notified.as_mut().enable();
                if self.state.value.load(Ordering::Acquire) & ACTIVE_MASK == 0 {
                    return;
                }
                notified.await;
            }
        };
        let _ = tokio::time::timeout(timeout, wait).await;
    }
}

impl ConnectionLifecycle for ConnectionTracker {
    fn try_register(&self) -> Result<Box<dyn ConnectionGuard>, ConnectionDraining> {
        let mut observed = self.state.value.load(Ordering::Acquire);
        loop {
            if observed & DRAINING_BIT != 0 || observed & ACTIVE_MASK == ACTIVE_MASK {
                return Err(ConnectionDraining);
            }
            match self.state.value.compare_exchange_weak(
                observed,
                observed + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(Box::new(ActiveConnection {
                        state: Arc::clone(&self.state),
                    }));
                }
                Err(actual) => observed = actual,
            }
        }
    }

    fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    fn retirement(&self) -> CancellationToken {
        self.retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn is_draining(&self) -> bool {
        self.state.value.load(Ordering::Acquire) & DRAINING_BIT != 0
    }
}

struct ActiveConnection {
    state: Arc<ConnectionState>,
}

impl ConnectionGuard for ActiveConnection {}

impl Drop for ActiveConnection {
    fn drop(&mut self) {
        let previous = self.state.value.fetch_sub(1, Ordering::AcqRel);
        if previous & ACTIVE_MASK == 1 {
            self.state.idle.notify_waiters();
        }
    }
}

/// 绑定失败即进程退出、服务彻底离线，因此 AddrInUse（典型为自重启交接
/// 时旧进程尚未关闭 listener）在窗口内指数退避重试；其他错误立即上抛。
pub async fn bind_listener(address: &str) -> std::io::Result<tokio::net::TcpListener> {
    let deadline = tokio::time::Instant::now() + BIND_RETRY_WINDOW;
    let mut delay = Duration::from_millis(100);
    loop {
        match tokio::net::TcpListener::bind(address).await {
            Ok(listener) => return Ok(listener),
            Err(error)
                if error.kind() == std::io::ErrorKind::AddrInUse
                    && tokio::time::Instant::now() < deadline =>
            {
                tracing::warn!(target: "gateway_startup", address, "监听地址仍被占用，退避后重试绑定");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(BIND_RETRY_MAX_DELAY);
            }
            Err(error) => return Err(error),
        }
    }
}

async fn admit_http(
    State(connections): State<Arc<ConnectionTracker>>,
    mut request: Request,
    next: Next,
) -> Response {
    if matches!(request.uri().path(), "/livez" | "/healthz" | "/readyz") {
        if request.uri().path() == "/readyz" && connections.is_draining() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let mut response = next.run(request).await;
        if let Some(slot) = &connections.slot {
            response.headers_mut().insert("x-cpr-slot", slot.clone());
        }
        return response;
    }
    let Ok(guard) = connections.try_register() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    request.extensions_mut().insert(HttpAdmitted);
    next.run(request).await.map(|inner| {
        axum::body::Body::new(TrackedBody {
            inner,
            _guard: guard,
        })
    })
}

// Keep the registration through trailers, errors and downstream disconnects.
struct TrackedBody {
    inner: axum::body::Body,
    _guard: Box<dyn ConnectionGuard>,
}

impl http_body::Body for TrackedBody {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

pub(crate) async fn serve_router(
    router: Router,
    host: &str,
    port: u16,
    cancellation: CancellationToken,
    connections: Arc<ConnectionTracker>,
    drain_timeout: Duration,
) -> Result<(), ServeError> {
    let listener = bind_listener(&format!("{host}:{port}"))
        .await
        .map_err(ServeError::Bind)?;
    tracing::info!(target: "gateway_startup", host, port, "网关开始监听");

    let router = router.layer(from_fn_with_state(Arc::clone(&connections), admit_http));
    let shutdown_cancellation = cancellation.clone();
    let shutdown_connections = Arc::clone(&connections);
    let shutdown = async move {
        wait_for_shutdown(&shutdown_cancellation).await;
        shutdown_connections.begin_draining();
        // 仍有在途请求时保留探针；外层绝对截止时间同时约束此处与 axum 收尾。
        shutdown_connections.wait_until_idle(drain_timeout).await;
    };
    // axum 的优雅关闭会无限等待存量连接结束，而 SSE 等长响应体不观察
    // 取消信号：慢客户端可以把关闭拖住直到被 SIGKILL。整个 drain（axum
    // 优雅关闭 + 游离 guard 等待）共享同一个从取消信号起算的绝对截止点，
    // 逾期即放弃等待，存量连接随进程退出终止。
    let drain_deadline_at = Arc::new(OnceLock::new());
    let drain_deadline = {
        let cancellation = cancellation.clone();
        let connections = Arc::clone(&connections);
        let deadline_at = Arc::clone(&drain_deadline_at);
        async move {
            cancellation.cancelled().await;
            let drain_timeout = if connections.finishing() {
                Duration::ZERO
            } else {
                drain_timeout
            };
            let deadline = tokio::time::Instant::now() + drain_timeout;
            let _ = deadline_at.set(deadline);
            tokio::time::sleep_until(deadline).await;
        }
    };
    let serve = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown);
    tokio::select! {
        biased;
        result = serve => {
            result.map_err(ServeError::Serve)?;
            connections.begin_draining();
            let remaining = drain_deadline_at.get().map_or(drain_timeout, |deadline| {
                deadline.saturating_duration_since(tokio::time::Instant::now())
            });
            connections.wait_until_idle(remaining).await;
        }
        () = drain_deadline => {
            tracing::warn!(
                target: "gateway_shutdown",
                timeout_secs = drain_timeout.as_secs(),
                "优雅 drain 超时，放弃等待存量连接"
            );
        }
    }
    Ok(())
}

async fn wait_for_shutdown(cancellation: &CancellationToken) {
    #[cfg(unix)]
    {
        let terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        match terminate {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                    () = cancellation.cancelled() => return,
                }
            }
            Err(_) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    () = cancellation.cancelled() => return,
                }
            }
        }
    }
    #[cfg(not(unix))]
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = cancellation.cancelled() => return,
    }
    cancellation.cancel();
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("failed to bind HTTP listener")]
    Bind(std::io::Error),
    #[error("HTTP server failed")]
    Serve(std::io::Error),
}
