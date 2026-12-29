//! OpenAI Responses WebSocket 的升级、连接与串行 session 编排。

pub mod connection;
mod forward;
mod interrupt;
mod protocol;

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    extract::{Extension, State, connect_info::ConnectInfo},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use gateway_core::{
    diagnostics::{TraceContext, diagnostic_json},
    engine::admission::KeyLimit,
    engine::execution::{AuthenticatedClient, ClientTransport},
    lifecycle::{ConnectionGuard, ConnectionLifecycle},
};

use crate::{
    ApiState,
    openai::{
        auth::{authenticate_client, client_access_error_response},
        error::runtime_unavailable_response,
        service::OpenAiService,
    },
};

use super::{http::request_client_context, request::OpenAiRequestHeaders};
use connection::{
    ConnectionEvent, FramePhase, ResponsesWebSocketConnection, Socket, Upgrade, WriteContext,
};
use forward::{
    ConnectionReplaySnapshot, ForwardOutcome, forward_control_event, forward_execution,
    send_control, send_gateway_error, send_protocol_error,
};
use protocol::connection_limit_event;
pub use protocol::{ResponseCreateFrameError, decode_response_create_with_context};

const TEXT_FRAMES_ONLY: &str = "Responses WebSocket accepts text frames only.";
const CONNECTION_LIMIT_CLOSE_REASON: &str = "Responses websocket connection limit reached";

/// 将已认证的 `GET /v1/responses` 升级为 Responses WebSocket。
pub(crate) async fn responses_websocket(
    State(state): State<ApiState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    websocket: Upgrade,
) -> Response {
    let service = state.openai().clone();
    let client = match authenticate_client(&service, &headers) {
        Ok(client) => client,
        Err(error) => return client_access_error_response(error),
    };
    let (client_ip, user_agent) = request_client_context(
        &headers,
        connect_info.map(|Extension(ConnectInfo(address))| address),
    );
    ResponsesWebSocketAdapter::new(service)
        .upgrade_with_client_context(websocket, client, client_ip, user_agent, headers)
}

/// 已鉴权 Responses WebSocket 升级边界。
#[derive(Clone)]
pub(crate) struct ResponsesWebSocketAdapter {
    service: OpenAiService,
}

impl ResponsesWebSocketAdapter {
    /// 绑定应用提供的唯一 OpenAI 客户端服务端口。
    #[must_use]
    pub const fn new(service: OpenAiService) -> Self {
        Self { service }
    }

    fn upgrade_with_client_context(
        &self,
        websocket: Upgrade,
        client: AuthenticatedClient,
        client_ip: Option<IpAddr>,
        user_agent: Option<String>,
        raw_headers: HeaderMap,
    ) -> Response {
        let connection_guard = match self.service.try_register_connection() {
            Ok(guard) => guard,
            Err(_) => return runtime_unavailable_response().into_response(),
        };
        let connection_id = self.service.next_request_id().replacen("req_", "ws_", 1);
        TraceContext::new(&connection_id).headers(
            "client.connection.headers",
            serde_json::json!({"transport": "websocket", "method": "GET", "path": "/v1/responses"}),
            raw_headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
        );
        let session = ResponsesWebSocketSession {
            service: self.service.clone(),
            client,
            connection_id,
            client_ip,
            user_agent,
            raw_headers,
            lifecycle: self.service.lifecycle(),
            connection_guard,
        };
        websocket.on_upgrade(move |socket| async move {
            serve_responses_websocket(socket, session).await;
        })
    }
}

struct ResponsesWebSocketSession {
    service: OpenAiService,
    client: AuthenticatedClient,
    connection_id: String,
    client_ip: Option<IpAddr>,
    user_agent: Option<String>,
    raw_headers: HeaderMap,
    lifecycle: Arc<dyn ConnectionLifecycle>,
    connection_guard: Box<dyn ConnectionGuard>,
}

async fn serve_responses_websocket(socket: Socket, session: ResponsesWebSocketSession) {
    let ResponsesWebSocketSession {
        service,
        client,
        connection_id,
        client_ip,
        user_agent,
        mut raw_headers,
        lifecycle,
        connection_guard,
    } = session;
    tracing::info!(
        websocket_connection_id = %connection_id,
        "Responses WebSocket connected"
    );
    let _connection_guard = connection_guard;
    let cancellation = lifecycle.cancellation();
    let retirement = lifecycle.retirement();
    let mut connection = ResponsesWebSocketConnection::new(socket, connection_id, cancellation);
    let mut request_count = 0_u64;
    let mut replay = ConnectionReplaySnapshot::default();
    let mut control = gateway_core::engine::response_control::ResponseControl::default();

    loop {
        let event = tokio::select! {
            () = retirement.cancelled() => {
                connection.close_for_connection_limit("Service restart; reconnect with full input.").await;
                break;
            }
            event = connection.next_event() => event,
            event = control.receive() => {
                let outcome = forward_control_event(&mut connection, &control, event).await;
                if disconnect_after_forward(&mut connection, outcome).await {
                    break;
                }
                continue;
            }
        };
        let Some(event) = event else {
            break;
        };
        let payload = match event {
            ConnectionEvent::Text(payload) => payload,
            ConnectionEvent::Binary => {
                connection.close_policy(TEXT_FRAMES_ONLY).await;
                break;
            }
            ConnectionEvent::Expired => {
                expire_connection(&mut connection).await;
                break;
            }
            ConnectionEvent::Exited(_) => break,
        };
        if connection.is_expired() {
            expire_connection(&mut connection).await;
            break;
        }
        let Ok(body) = protocol::parse_response_create(&payload) else {
            let request_id = Arc::<str>::from(service.next_request_id());
            if send_control(&mut connection, &control, &payload, &request_id).await
                == ForwardOutcome::Disconnect
            {
                break;
            }
            continue;
        };
        if retirement.is_cancelled() {
            connection
                .close_for_connection_limit("Service restart; reconnect with full input.")
                .await;
            break;
        }
        request_count = request_count.saturating_add(1);
        let correlation_id = Arc::<str>::from(service.next_request_id());
        let request_headers = OpenAiRequestHeaders::from_headers(&raw_headers)
            .with_downstream_websocket_connection_id(connection.id().to_owned());
        let decoded = match replay.decode(body, &request_headers) {
            Ok(decoded) => decoded.with_client_context(client_ip, user_agent.clone()),
            Err(error) => {
                trace_rejected_request(
                    &correlation_id,
                    connection.id(),
                    &payload,
                    "decode",
                    &error.to_string(),
                );
                if send_protocol_error(
                    &mut connection,
                    StatusCode::BAD_REQUEST,
                    error.protocol_body(),
                    &correlation_id,
                )
                .await
                    == ForwardOutcome::Disconnect
                {
                    break;
                }
                continue;
            }
        };
        // deadline 与 Text 可能同时就绪；在任何上游执行开始前再次封住该竞争窗口。
        if connection.is_expired() {
            trace_rejected_request(
                &correlation_id,
                connection.id(),
                &payload,
                "connection_expired",
                "",
            );
            expire_connection(&mut connection).await;
            break;
        }
        raw_headers.remove("x-codex-turn-state");
        raw_headers.remove("x-codex-turn-metadata");
        raw_headers.remove("x-codex-guardian");
        if raw_headers
            .get("x-openai-subagent")
            .is_some_and(|value| value == "guardian")
        {
            raw_headers.remove("x-openai-subagent");
        }
        let started = match service
            .start_response(
                client.clone(),
                decoded,
                ClientTransport::WebSocket,
                "/v1/responses",
            )
            .await
        {
            Ok(started) => started,
            Err(error) => {
                let request_id = KeyLimit::rejected_request_id(&error)
                    .map(|id| Arc::<str>::from(id.as_str()))
                    .unwrap_or(correlation_id);
                trace_rejected_request(
                    &request_id,
                    connection.id(),
                    &payload,
                    "start",
                    &error.to_string(),
                );
                if send_gateway_error(&mut connection, &error, &request_id).await
                    == ForwardOutcome::Disconnect
                {
                    break;
                }
                continue;
            }
        };
        started.session.trace().record("client.connection", serde_json::json!({
            "transport": "websocket", "connectionId": connection.id(), "correlationId": correlation_id.as_ref(),
            "requestIndex": request_count,
        }));
        started
            .session
            .trace()
            .capture_request("client.request.body", payload.as_bytes());
        drop(payload);

        control = started.session.response_control().unwrap_or_default();
        control.set_connection_cancellation(connection.cancellation());
        let outcome = forward_execution(&mut connection, started, &mut replay).await;
        if disconnect_after_forward(&mut connection, outcome).await {
            break;
        }
        if connection.is_expired() {
            expire_connection(&mut connection).await;
            break;
        }
    }

    connection.log_summary(request_count);
}

async fn disconnect_after_forward(
    connection: &mut ResponsesWebSocketConnection,
    outcome: ForwardOutcome,
) -> bool {
    outcome == ForwardOutcome::Disconnect
        || (outcome == ForwardOutcome::ReconnectIfIdle
            && !connection.is_expired()
            && connection.close_for_replay_if_idle().await)
}

// 拒绝日志与客户端共用 ID；未建立模型请求时使用入口关联 ID。
fn trace_rejected_request(
    correlation_id: &str,
    connection_id: &str,
    payload: &str,
    phase: &'static str,
    error: &str,
) {
    let trace = TraceContext::new(correlation_id);
    trace.record(
        "client.connection",
        serde_json::json!({"connectionId": connection_id}),
    );
    trace.capture_request("client.request.body", payload.as_bytes());
    trace.record(
        "client.request.rejected",
        serde_json::json!({
            "phase": phase, "detail": diagnostic_json(&serde_json::json!({"message": error})),
        }),
    );
}

async fn expire_connection(connection: &mut ResponsesWebSocketConnection) {
    if connection
        .send_text(
            connection_limit_event(),
            WriteContext::connection(FramePhase::ConnectionLimit),
        )
        .await
        .is_ok()
    {
        connection
            .close_for_connection_limit(CONNECTION_LIMIT_CLOSE_REASON)
            .await;
    }
}
