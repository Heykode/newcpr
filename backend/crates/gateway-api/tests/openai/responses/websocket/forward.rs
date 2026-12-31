use std::collections::VecDeque;
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;

use axum::http::{StatusCode, header::AUTHORIZATION};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use gateway_api::openai::responses::{OpenAiResponsesEncoder, ResponseEncodeError};
use gateway_core::engine::{CommitRequirement, CoordinatedEvent, EngineError};
use gateway_core::error::{
    ClientVisibleUpstreamError, ClientVisibleUpstreamResponse, ProviderError, ProviderErrorKind,
};
use gateway_core::event::{ProtocolWireEvent, ProviderEvent, ProviderResponseHeader};
use gateway_core::upstream::{OpaqueUpstreamValue, UpstreamSendState};
use gateway_protocol::openai::sse::parse_sse_events;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

use super::{AtomicFailureExecution, AtomicFailureTrace};
use crate::openai::{api_router, authenticated_client};

type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

// 全部使用合成响应事实和真实 API 路由，不读取账号、日志或请求转储。
struct TestServer(tokio::task::JoinHandle<()>);

impl Drop for TestServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn connect(
    trace: Arc<AtomicFailureTrace>,
    response_headers: Vec<ProviderResponseHeader>,
) -> (TestSocket, TestServer) {
    connect_with_headers(trace, response_headers, axum::http::HeaderMap::new()).await
}

async fn connect_with_headers(
    trace: Arc<AtomicFailureTrace>,
    response_headers: Vec<ProviderResponseHeader>,
    opening_headers: axum::http::HeaderMap,
) -> (TestSocket, TestServer) {
    let execution = Arc::new(AtomicFailureExecution {
        client: authenticated_client("sk_ws_atomic"),
        trace,
        response_headers,
        fail_before_first_event: false,
    });
    let app = api_router(execution).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local API");
    let address = listener.local_addr().unwrap();
    let server = TestServer(tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve local API");
    }));
    let mut request = format!("ws://{address}/v1/responses")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(AUTHORIZATION, "Bearer sk_ws_atomic".parse().unwrap());
    request.headers_mut().extend(opening_headers);
    let (socket, response) = connect_async(request).await.expect("upgrade WebSocket");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    (socket, server)
}

async fn send_request(socket: &mut TestSocket) {
    socket
        .send(Message::Text(
            json!({"type": "response.create", "model": "model-a", "input": "synthetic"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
}

async fn next_event(socket: &mut TestSocket) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("event timeout")
        .expect("connection remains open")
        .expect("valid frame");
    let Message::Text(text) = frame else {
        panic!("expected a JSON text frame, got {frame:?}");
    };
    serde_json::from_str(&text).expect("JSON event")
}

async fn next_error(socket: &mut TestSocket) -> Value {
    let first = next_event(socket).await;
    let error = if first["type"] == "response.metadata" {
        next_event(socket).await
    } else {
        first
    };
    assert_eq!(error["type"], "error");
    error
}

async fn assert_no_duplicate_failure(socket: &mut TestSocket) {
    // 后续入站帧只会在本轮收敛后处理，比固定等待窗口更可靠地检查没有重复失败终态。
    socket.send(Message::Text("{".into())).await.unwrap();
    let error = next_event(socket).await;
    assert_eq!(error["error"]["code"], "invalid_json");
    assert_eq!(error["status"], 400);
    assert_eq!(error["headers"]["x-request-id"], error["request_id"]);
    assert_eq!(
        error["headers"]["x-gateway-request-id"],
        error["request_id"]
    );
}

async fn initial_error(error: EngineError, response_headers: Vec<ProviderResponseHeader>) -> Value {
    let trace = Arc::new(AtomicFailureTrace {
        pending_errors: Mutex::new(VecDeque::from([error])),
        ..AtomicFailureTrace::default()
    });
    let (mut socket, _server) = connect(Arc::clone(&trace), response_headers).await;
    send_request(&mut socket).await;
    let error = next_error(&mut socket).await;
    assert!(!trace.committed.load(Ordering::Acquire));
    assert!(trace.finalized.load(Ordering::Acquire));
    assert_eq!(error["request_id"], "req_ws_atomic");
    assert_eq!(error["headers"]["x-gateway-request-id"], "req_ws_atomic");
    assert_no_duplicate_failure(&mut socket).await;
    socket.close(None).await.unwrap();
    error
}

async fn error_after_created(error: EngineError) -> Value {
    let trace = Arc::new(AtomicFailureTrace {
        first_batch: Mutex::new(Some(CoordinatedEvent::single(
            super::created_event().with_replayable_prelude(),
            CommitRequirement::CommitBeforeDelivery,
        ))),
        pending_errors: Mutex::new(VecDeque::from([error])),
        ..AtomicFailureTrace::default()
    });
    let (mut socket, _server) = connect(Arc::clone(&trace), Vec::new()).await;
    send_request(&mut socket).await;
    assert_eq!(next_event(&mut socket).await["type"], "response.metadata");
    assert_eq!(next_event(&mut socket).await["type"], "response.created");
    let after_created = next_error(&mut socket).await;
    assert!(trace.committed.load(Ordering::Acquire));
    assert_no_duplicate_failure(&mut socket).await;
    socket.close(None).await.unwrap();
    after_created
}

fn header(name: &str, value: &'static [u8]) -> ProviderResponseHeader {
    ProviderResponseHeader::new(name, Bytes::from_static(value))
}

fn upstream_failure(
    status: u16,
    body: &'static [u8],
    headers: Vec<ProviderResponseHeader>,
) -> ProviderError {
    ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
        .with_status(status)
        .with_client_visible_upstream_response(
            ClientVisibleUpstreamResponse::new(status, None, Bytes::from_static(body))
                .with_headers(headers),
        )
}

#[tokio::test]
async fn initial_content_error_param_reaches_websocket_without_changing_status() {
    let provider = ProviderError::new(
        ProviderErrorKind::InvalidRequest,
        UpstreamSendState::NotSent,
    )
    .with_status(400)
    .with_client_visible_upstream_error(
        ClientVisibleUpstreamError::new(
            "unsupported history content",
            Some("excel_unsupported_content".into()),
            Some("invalid_request_error".into()),
        )
        .with_param("input[103].content[0]"),
    );
    let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
    assert_eq!(error["status"], 400);
    assert_eq!(error["error"]["param"], "input[103].content[0]");
    assert_eq!(error["error"]["code"], "excel_unsupported_content");
}

#[tokio::test]
async fn active_interrupt_preserves_queued_frames_and_the_pending_execution_future() {
    use gateway_core::engine::response_control::{
        ResponseControl, ResponseControlTransport, ResponseControlUnavailable,
    };
    struct SyntheticControl(ResponseControl);
    #[async_trait::async_trait]
    impl ResponseControlTransport for SyntheticControl {
        async fn send(&self, payload: &str) -> Result<(), ResponseControlUnavailable> {
            let value: Value =
                serde_json::from_str(payload).map_err(|_| ResponseControlUnavailable)?;
            if value["mode"] != "discard_partial_items" {
                return Err(ResponseControlUnavailable);
            }
            self.0
                .interrupt(
                    value["response_id"]
                        .as_str()
                        .ok_or(ResponseControlUnavailable)?,
                )
                .map_err(|_| ResponseControlUnavailable)
        }
        async fn receive(&self) -> Result<String, ResponseControlUnavailable> {
            std::future::pending().await
        }
    }
    let control = ResponseControl::default();
    let transport: Arc<dyn ResponseControlTransport> = Arc::new(SyntheticControl(control.clone()));
    control.bind(&transport);
    let active = control.activate("resp_active_interrupt".into()).unwrap();
    let trace = Arc::new(AtomicFailureTrace {
        control: Some(control.clone()),
        interrupt_owner: Mutex::new(Some(active)),
        first_batch: Mutex::new(Some(CoordinatedEvent::try_batch(vec![wire_event(
            Some("response.created"),
            json!({"type":"response.created","response":{"id":"resp_active_interrupt","status":"in_progress"}}),
        )], CommitRequirement::CommitBeforeDelivery).unwrap())),
        ..Default::default()
    });
    let (mut socket, _server) = connect(trace.clone(), vec![]).await;
    send_request(&mut socket).await;
    assert_eq!(next_event(&mut socket).await["type"], "response.metadata");
    assert_eq!(next_event(&mut socket).await["type"], "response.created");
    socket
        .send(Message::Text(
            json!({"type":"response.create","input":"queued_without_model"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    for invalid in [
        json!({"type":"response.interrupt","response_id":"wrong","mode":"discard_partial_items"}),
        json!({"type":"response.interrupt","response_id":"resp_active_interrupt","mode":"invalid"}),
    ] {
        socket
            .send(Message::Text(invalid.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_event(&mut socket).await["status"], 400);
    }
    assert_eq!(
        trace.next_calls.load(Ordering::Acquire),
        2,
        "pending next_event must not be recreated for controls"
    );
    socket.send(Message::Text(json!({"type":"response.interrupt","response_id":"resp_active_interrupt","mode":"discard_partial_items"}).to_string().into())).await.unwrap();
    assert_eq!(next_event(&mut socket).await["type"], "response.incomplete");
    assert_eq!(
        next_event(&mut socket).await["status"],
        400,
        "queued create is decoded after terminal"
    );
    assert!(control.interrupt("resp_active_interrupt").is_err());
    assert!(trace.finalized.load(Ordering::Acquire));
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn initial_capacity_error_projects_status_and_preserves_current_request_headers() {
    for code in ["server_is_overloaded", "slow_down"] {
        let provider = upstream_failure(
            429,
            b"synthetic",
            vec![
                header("x-request-id", b"req_capacity"),
                header("retry-after", b"2"),
            ],
        )
        .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
            "synthetic capacity",
            Some(code.to_owned()),
            Some("service_unavailable_error".to_owned()),
        ));
        let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
        assert_eq!(error["status"], 503);
        assert_eq!(error["error"]["code"], "server_error");
        assert_eq!(error["error"]["message"], "synthetic capacity");
        assert_eq!(error["headers"]["x-request-id"], "req_capacity");
        assert_eq!(error["headers"]["retry-after"], "2");
    }
}

#[tokio::test]
async fn initial_http_or_opening_failure_preserves_status_and_structured_error() {
    // 分类故意都用 Unavailable：不能把收到的 401/429/500 等按网关分类改成 502。
    for status in [302, 400, 401, 403, 429, 500, 502, 503] {
        let provider = upstream_failure(
            status,
            br#"{"error":{"message":"synthetic upstream marker","code":"custom_code","type":"custom_type"}}"#,
            vec![header("x-request-id", b"req_current"), header("retry-after", b"7")],
        )
        .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
            "synthetic upstream marker",
            Some("custom_code".to_owned()),
            Some("custom_type".to_owned()),
        ));
        let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
        assert_eq!(error["status"], status);
        assert_eq!(
            error["error"],
            json!({
                "message": "synthetic upstream marker", "code": "custom_code", "type": "custom_type",
            })
        );
        assert_eq!(error["headers"]["x-request-id"], "req_current");
        assert_eq!(error["headers"]["retry-after"], "7");
    }
}

#[tokio::test]
async fn non_structured_bodies_use_safe_fallback_without_losing_status_or_ids() {
    for body in [
        b"<html>synthetic-private-body-marker</html>".as_slice(),
        b"synthetic-private-body-marker",
        b"",
        br#""synthetic-private-body-marker""#,
        br#"{"error":"synthetic-private-body-marker"}"#,
        br#"{"detail":"synthetic-private-body-marker"}"#,
        br#"{"error":{"code":"synthetic-private-body-marker"}}"#,
    ] {
        let provider = upstream_failure(
            503,
            body,
            vec![header("x-request-id", b"req_body_fallback")],
        );
        let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
        assert_eq!(error["status"], 503);
        assert_eq!(error["headers"]["x-request-id"], "req_body_fallback");
        assert_eq!(
            error["error"],
            json!({
                "message": "Upstream service is unavailable.",
                "code": "upstream_unavailable",
                "type": "server_error",
            })
        );
        assert!(!error.to_string().contains("synthetic-private-body-marker"));
    }
}

#[tokio::test]
async fn final_failure_headers_take_precedence_over_observed_opening_headers() {
    for name in ["x-oai-request-id", "x-openai-request-id", "x-ms-request-id"] {
        let provider = upstream_failure(403, b"", vec![header(name, b"req_final")])
            .with_status(502)
            .with_upstream_request_id(OpaqueUpstreamValue::new("req_stale_fact"));
        let error = initial_error(
            EngineError::Provider(provider),
            vec![
                header("x-request-id", b"req_old_opening"),
                header("x-codex-turn-state", b"old-turn-state"),
            ],
        )
        .await;
        assert_eq!(error["status"], 403);
        assert_eq!(error["headers"][name], "req_final");
        assert!(error["headers"].get("x-request-id").is_none());
        assert!(!error.to_string().contains("req_old_opening"));
        assert!(!error.to_string().contains("req_stale_fact"));
        assert!(!error.to_string().contains("old-turn-state"));
    }
}

#[tokio::test]
async fn provider_failure_facts_survive_without_a_complete_http_response() {
    let provider = ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
        .with_status(429)
        .with_upstream_request_id(OpaqueUpstreamValue::new("req_body_read_failed"));
    let error = initial_error(
        EngineError::Provider(provider),
        vec![
            header("x-request-id", b"req_old"),
            header("x-oai-request-id", b"req_old_alias"),
            header("x-openai-request-id", b"req_old_openai"),
            header("x-ms-request-id", b"req_old_ms"),
            header("x-codex-turn-state", b"observed-turn-state"),
        ],
    )
    .await;
    assert_eq!(error["status"], 429);
    assert_eq!(error["headers"]["x-request-id"], "req_body_read_failed");
    assert_eq!(
        error["headers"]["x-codex-turn-state"],
        "observed-turn-state"
    );
    assert!(error["headers"].get("x-oai-request-id").is_none());
    assert!(error["headers"].get("x-openai-request-id").is_none());
    assert!(error["headers"].get("x-ms-request-id").is_none());
    assert_eq!(
        error["error"]["message"],
        "Communication with the upstream service failed."
    );

    // 没有明确客户端响应时，流中断仍按网关的传输错误返回
    let transport = ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
        .with_status(429);
    let error = error_after_created(EngineError::Provider(transport)).await;
    assert_eq!(error["status"], 502);
}

#[tokio::test]
async fn initial_error_headers_apply_the_response_security_boundary() {
    let provider = upstream_failure(
        502,
        b"",
        vec![
            header("X-Request-Id", b"req_safe"),
            header("x-gateway-request-id", b"upstream-cannot-claim-gateway-id"),
            header("X-Models-ETag", b"catalog"),
            header("x-model-etag", b"row"),
            header("x-future-header", b"first"),
            header("x-future-header", b"second"),
            header("cf-ray", b"synthetic-ray"),
            header("retry-after", b"11"),
            header("authorization", b"synthetic-private-header-marker"),
            header("set-cookie", b"synthetic-private-header-marker"),
            header("chatgpt-account-id", b"synthetic-private-header-marker"),
            header(
                "x-codex-installation-id",
                b"synthetic-private-header-marker",
            ),
            header("connection", b"x-private-hop"),
            header("x-private-hop", b"synthetic-private-header-marker"),
            header("sec-websocket-accept", b"synthetic-private-header-marker"),
            header("content-length", b"123"),
            header("content-type", b"text/html"),
            header("bad\0name", b"synthetic-private-header-marker"),
            header("x-bad-value", b"synthetic-private-header-marker\r\n"),
            header("x-non-utf8", b"\xff"),
        ],
    );
    let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
    assert_eq!(
        error["headers"],
        json!({
            "x-request-id": "req_safe",
            "x-gateway-request-id": "req_ws_atomic",
            "x-future-header": "second",
            "cf-ray": "synthetic-ray",
            "retry-after": "11",
        })
    );
}

#[tokio::test]
async fn initial_error_without_upstream_facts_keeps_the_local_contract() {
    for (error, status, code) in [
        (EngineError::Deadline, 504, "request_timeout"),
        (EngineError::EmptyRoutingPlan, 503, "no_available_provider"),
        (
            EngineError::Provider(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )),
            502,
            "upstream_unavailable",
        ),
    ] {
        let error = initial_error(error, Vec::new()).await;
        assert_eq!(error["status"], status);
        assert_eq!(error["error"]["code"], code);
        assert_eq!(error["headers"]["x-request-id"], "req_ws_atomic");
    }
}

#[tokio::test]
async fn initial_error_never_uses_a_success_or_upgrade_status_as_an_error_status() {
    for status in [0, 99, 101, 200, 204] {
        let error = initial_error(
            EngineError::Provider(upstream_failure(status, b"", Vec::new())),
            Vec::new(),
        )
        .await;
        assert_eq!(error["status"], 502);
    }
}

#[tokio::test]
async fn opening_ids_stay_in_metadata_but_do_not_identify_initial_failures() {
    for (failure, status) in [
        (EngineError::Deadline, 504),
        (
            EngineError::Provider(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::Ambiguous,
            )),
            502,
        ),
    ] {
        let trace = Arc::new(AtomicFailureTrace {
            pending_errors: Mutex::new(VecDeque::from([failure])),
            ..AtomicFailureTrace::default()
        });
        let (mut socket, _server) = connect(
            trace,
            vec![
                header("x-request-id", b"req_old_opening"),
                header("x-oai-request-id", b"req_observed"),
                header("x-openai-request-id", b"req_observed_openai"),
                header("x-ms-request-id", b"req_observed_ms"),
                header("x-codex-turn-state", b"observed-turn-state"),
                header("x-models-etag", br#"W/"upstream-catalog""#),
                header("X-Model-Etag", b"upstream-row"),
                header("x-future-header", b"future-value"),
            ],
        )
        .await;
        send_request(&mut socket).await;
        // metadata 仍交付原会话观测；opening ID 不能因此成为当前失败的请求身份。
        assert_eq!(
            next_event(&mut socket).await,
            json!({
                "type": "response.metadata",
                "headers": {
                    "x-request-id": "req_old_opening",
                    "x-oai-request-id": "req_observed",
                    "x-openai-request-id": "req_observed_openai",
                    "x-ms-request-id": "req_observed_ms",
                    "x-codex-turn-state": "observed-turn-state",
                    "x-future-header": "future-value",
                },
            })
        );
        let error = next_event(&mut socket).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["status"], status);
        assert_eq!(error["request_id"], "req_ws_atomic");
        assert_eq!(
            error["headers"],
            json!({
                "x-request-id": "req_ws_atomic",
                "x-gateway-request-id": "req_ws_atomic",
                "x-codex-turn-state": "observed-turn-state",
                "x-future-header": "future-value",
            })
        );
        assert_no_duplicate_failure(&mut socket).await;
        socket.close(None).await.unwrap();
    }
}

#[tokio::test]
async fn metadata_prefers_readable_upstream_aliases_before_the_model_id() {
    let cases: &[(&str, &[u8], Option<&str>)] = &[
        ("x-oai-request-id", b"req_oai", Some("req_oai")),
        ("X-OpenAI-Request-ID", b"req_openai", Some("req_openai")),
        ("x-ms-request-id", b"req_ms", Some("req_ms")),
        ("x-ms-request-id", b" \t ", None),
        ("x-ms-request-id", b"\xc3\xa9", None),
    ];
    for (name, value, expected) in cases {
        let trace = Arc::new(AtomicFailureTrace {
            pending_errors: Mutex::new(VecDeque::from([EngineError::Deadline])),
            ..AtomicFailureTrace::default()
        });
        let (mut socket, _server) = connect(
            Arc::clone(&trace),
            vec![header("x-request-id", b"\xff"), header(name, value)],
        )
        .await;
        send_request(&mut socket).await;
        let metadata = next_event(&mut socket).await;
        assert_eq!(metadata["type"], "response.metadata");
        let model_id = "req_ws_atomic";
        assert_eq!(
            metadata["headers"]["x-request-id"],
            expected.unwrap_or(model_id)
        );
        assert_eq!(
            metadata["headers"][name.to_ascii_lowercase()].as_str(),
            *expected
        );
        let error = next_event(&mut socket).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["headers"]["x-request-id"], "req_ws_atomic");
        assert_eq!(error["headers"]["x-gateway-request-id"], "req_ws_atomic");
        assert!(error["headers"].get(name.to_ascii_lowercase()).is_none());
        socket.close(None).await.unwrap();
    }
}

#[tokio::test]
async fn errors_on_a_reused_connection_keep_their_own_upstream_ids() {
    let errors = ["req_first", "req_second"].map(|request_id| {
        EngineError::Provider(
            upstream_failure(502, b"", Vec::new())
                .with_upstream_request_id(OpaqueUpstreamValue::new(request_id)),
        )
    });
    let trace = Arc::new(AtomicFailureTrace {
        pending_errors: Mutex::new(VecDeque::from(errors)),
        ..AtomicFailureTrace::default()
    });
    let mut opening = axum::http::HeaderMap::new();
    opening.insert(
        "x-codex-turn-state",
        axum::http::HeaderValue::from_static("opening"),
    );
    opening.insert(
        "x-codex-turn-metadata",
        axum::http::HeaderValue::from_static(r#"{"request_kind":"turn"}"#),
    );
    let (mut socket, _server) = connect_with_headers(Arc::clone(&trace), Vec::new(), opening).await;
    for request_id in ["req_first", "req_second"] {
        send_request(&mut socket).await;
        let error = next_error(&mut socket).await;
        assert_eq!(error["headers"]["x-request-id"], request_id);
        assert_eq!(error["headers"]["x-gateway-request-id"], "req_ws_atomic");
    }
    assert_eq!(
        *trace.request_turn_headers.lock().unwrap(),
        [
            [
                Some("opening".to_owned()),
                Some(r#"{"request_kind":"turn"}"#.to_owned())
            ],
            [None, None]
        ]
    );
    assert_no_duplicate_failure(&mut socket).await;
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn deliverable_business_failures_only_project_capacity_without_a_second_error() {
    for raw in [
        json!({
            "type": "error",
            "status": 429,
            "headers": {"x-request-id": "req_raw"},
            "error": {"message": "raw marker", "type": "custom_type", "code": "custom_code"},
            "future": {"keep": true},
        }),
        json!({
            "type": "response.failed",
            "response": {
                "id": "resp_raw",
                "status": "failed",
                "error": {"message": "raw marker", "code": "custom_code"},
            },
            "future": {"keep": true},
        }),
        json!({
            "type": "error",
            "status_code": 503,
            "error": {"message": "synthetic unavailable", "code": "server_is_overloaded"},
            "future": {"keep": true},
        }),
        json!({
            "type": "error",
            "error": {
                "message": "synthetic connection limit",
                "code": "websocket_connection_limit_reached",
            },
        }),
        json!({
            "type": "error",
            "error": {
                "message": "synthetic missing response",
                "code": "previous_response_not_found",
            },
        }),
    ] {
        let event = ProviderEvent::wire(
            ProtocolWireEvent::json(
                "openai",
                Some(raw["type"].as_str().unwrap().to_owned()),
                raw.clone(),
            )
            .unwrap(),
        );
        let trace = Arc::new(AtomicFailureTrace {
            first_batch: Mutex::new(Some(
                CoordinatedEvent::try_batch(vec![event], CommitRequirement::CommitBeforeDelivery)
                    .unwrap(),
            )),
            ..AtomicFailureTrace::default()
        });
        let (mut socket, _server) = connect(Arc::clone(&trace), Vec::new()).await;
        send_request(&mut socket).await;
        assert_eq!(next_event(&mut socket).await["type"], "response.metadata");
        let mut expected = raw.clone();
        if expected["error"]["code"] == "server_is_overloaded" {
            expected["error"]["code"] = json!("server_error");
        }
        assert_eq!(next_event(&mut socket).await, expected);
        assert_no_duplicate_failure(&mut socket).await;
        assert!(trace.committed.load(Ordering::Acquire));
        assert!(trace.finalized.load(Ordering::Acquire));
        assert_eq!(trace.next_calls.load(Ordering::Acquire), 2);
        socket.close(None).await.unwrap();
    }
}

fn wire_event(event_type: Option<&str>, data: Value) -> ProviderEvent {
    ProviderEvent::wire(
        ProtocolWireEvent::json("openai", event_type.map(str::to_owned), data)
            .expect("synthetic OpenAI wire"),
    )
}

#[test]
fn websocket_bare_errors_preserve_snapshot_and_metadata_without_success() {
    for event_type in [Some("error"), None] {
        for status in [
            json!({}),
            json!({"status": 200}),
            json!({"status": 204}),
            json!({"status": 299}),
            json!({"status_code": 200}),
        ] {
            let mut encoder = OpenAiResponsesEncoder::new();
            let snapshot = json!({
                "id": "resp_bare",
                "status": "in_progress",
                "model": "model-a",
                "output": [],
                "usage": {"input_tokens": 3, "output_tokens": 1},
                "future": {"keep": true},
            });
            let started = wire_event(
                Some("response.created"),
                json!({"type": "response.created", "response": snapshot}),
            );
            encoder.push_websocket(&started);
            let mut raw = json!({
                "type": "error",
                "error": {
                    "code": "synthetic_upstream_error",
                    "type": "service_unavailable_error",
                    "message": "synthetic overloaded",
                    "future": {"keep": true},
                },
                "sequence_number": 2,
                "headers": {"x-request-id": "req_bare"},
                "future": ["opaque"],
            });
            raw.as_object_mut()
                .unwrap()
                .extend(status.as_object().unwrap().clone());
            let event = wire_event(event_type, raw.clone());
            let messages = encoder.push_websocket(&event);
            let mut expected_response = snapshot;
            expected_response["status"] = json!("failed");
            expected_response["error"] = raw["error"].clone();
            let mut expected = raw.clone();
            expected.as_object_mut().unwrap().remove("error");
            expected["type"] = json!("response.failed");
            expected["response"] = expected_response;

            assert_eq!(messages, vec![expected.to_string()]);
            assert!(encoder.has_wire_failure());
            assert!(!encoder.is_completed());
            assert_eq!(encoder.response_id(), Some("resp_bare"));
            assert_eq!(
                encoder.finish().unwrap_err(),
                ResponseEncodeError::MissingWireTerminal
            );
            assert_eq!(event.wire_event().unwrap().data(), &raw);
            assert!(event.canonical_facts().is_empty());
        }
    }
}

#[test]
fn websocket_error_projection_keeps_existing_sse_policy() {
    for extra in [
        json!({}),
        json!({"status": 429}),
        json!({"status_code": 503}),
        json!({"error": {"code": "previous_response_not_found", "message": "synthetic"}}),
        json!({"error": {"code": "websocket_connection_limit_reached", "message": "synthetic"}}),
    ] {
        let started = wire_event(
            Some("response.created"),
            json!({"type": "response.created", "response": {"id": "resp_sse_policy"}}),
        );
        let mut raw = json!({
            "type": "error",
            "error": {"code": "synthetic_upstream_error", "message": "synthetic"},
        });
        raw.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let event = wire_event(Some("error"), raw.clone());
        let mut websocket = OpenAiResponsesEncoder::new();
        let mut sse = OpenAiResponsesEncoder::new();
        websocket.push_websocket(&started);
        sse.push_sse(&started);
        let messages = websocket.push_websocket(&event);
        let frames = sse.push_sse(&event);
        let parsed = parse_sse_events(std::str::from_utf8(&frames[0]).unwrap()).unwrap();
        assert_eq!(parsed.len(), 1);
        let projected: Value = serde_json::from_str(&parsed[0].data).unwrap();
        assert_eq!(projected["type"], "response.failed");
        assert_eq!(projected["response"]["error"], raw["error"]);
        if extra.as_object().unwrap().is_empty() {
            assert_eq!(messages, vec![projected.to_string()]);
        } else {
            assert_eq!(messages, vec![raw.to_string()]);
        }
        assert!(sse.has_wire_failure());
        assert!(!sse.is_completed());
    }
}

#[test]
fn websocket_unprojectable_errors_stay_opaque() {
    for raw in [
        json!({"type": "error", "message": "synthetic flat error"}),
        json!({"type": "error", "error": "synthetic opaque error"}),
        json!({"type": "error", "error": null}),
    ] {
        let event = wire_event(Some("error"), raw.clone());
        let mut encoder = OpenAiResponsesEncoder::new();
        assert_eq!(encoder.push_websocket(&event), vec![raw.to_string()]);
        assert!(encoder.has_wire_failure());
        assert!(!encoder.is_completed());
    }
}

#[tokio::test]
async fn websocket_bare_errors_are_projected_once_and_finalize_as_failures() {
    for with_snapshot in [false, true] {
        let mut events = Vec::new();
        if with_snapshot {
            events.push(wire_event(
                Some("response.created"),
                json!({"type": "response.created", "response": {
                    "id": "resp_bare_route", "status": "in_progress",
                }}),
            ));
        }
        let raw = json!({
            "type": "error",
            "error": {"code": "synthetic_upstream_error", "message": "synthetic overloaded"},
            "sequence_number": 2,
        });
        events.push(wire_event(Some("error"), raw.clone()));
        let trace = Arc::new(AtomicFailureTrace {
            first_batch: Mutex::new(Some(
                CoordinatedEvent::try_batch(events, CommitRequirement::CommitBeforeDelivery)
                    .unwrap(),
            )),
            ..AtomicFailureTrace::default()
        });
        let (mut socket, _server) = connect(Arc::clone(&trace), Vec::new()).await;
        send_request(&mut socket).await;
        assert_eq!(next_event(&mut socket).await["type"], "response.metadata");
        if with_snapshot {
            assert_eq!(next_event(&mut socket).await["type"], "response.created");
        }
        let projected = next_event(&mut socket).await;
        assert_eq!(projected["type"], "response.failed");
        assert_eq!(projected["response"]["status"], "failed");
        assert_eq!(projected["response"]["error"], raw["error"]);
        assert_eq!(projected["sequence_number"], 2);
        if with_snapshot {
            assert_eq!(projected["response"]["id"], "resp_bare_route");
        } else {
            assert!(
                projected["response"]["id"]
                    .as_str()
                    .unwrap()
                    .starts_with("resp_proxy_")
            );
        }
        assert_no_duplicate_failure(&mut socket).await;
        assert!(trace.committed.load(Ordering::Acquire));
        assert!(trace.finalized.load(Ordering::Acquire));
        assert_eq!(trace.next_calls.load(Ordering::Acquire), 2);
        socket.close(None).await.unwrap();
    }
}

#[tokio::test]
async fn websocket_success_terminal_still_requires_execution_finalization() {
    let event = wire_event(
        Some("response.completed"),
        json!({"type": "response.completed", "response": {
            "id": "resp_unsettled", "status": "completed", "output": [],
            "usage": {"input_tokens": 3, "output_tokens": 1},
        }}),
    );
    // The existing session fixture fails during finalization after its first batch.
    let trace = Arc::new(AtomicFailureTrace {
        first_batch: Mutex::new(Some(
            CoordinatedEvent::try_batch(vec![event], CommitRequirement::CommitBeforeDelivery)
                .unwrap(),
        )),
        ..AtomicFailureTrace::default()
    });
    let (mut socket, _server) = connect(Arc::clone(&trace), Vec::new()).await;
    send_request(&mut socket).await;
    let error = next_error(&mut socket).await;
    assert_ne!(error["type"], "response.completed");
    assert!(error.get("response").is_none());
    assert!(error.get("usage").is_none());
    assert_no_duplicate_failure(&mut socket).await;
    assert!(trace.committed.load(Ordering::Acquire));
    assert!(trace.finalized.load(Ordering::Acquire));
    assert_eq!(trace.next_calls.load(Ordering::Acquire), 2);
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn initial_capacity_failure_offers_client_retry_with_upstream_correlation() {
    for code in ["server_is_overloaded", "slow_down"] {
        for status in [400, 429, 503] {
            let provider = upstream_failure(
                status,
                b"",
                vec![
                    header("x-request-id", b"req_capacity"),
                    header("retry-after", b"7"),
                    header("retry-after-ms", b"7000"),
                ],
            )
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "busy",
                Some(code.to_owned()),
                Some("service_unavailable_error".to_owned()),
            ));
            let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
            assert_eq!(error["status"], 503);
            assert_eq!(error["error"]["code"], "server_error");
            assert_eq!(error["error"]["message"], "busy");
            assert_eq!(error["headers"]["x-request-id"], "req_capacity");
            assert_eq!(error["headers"]["retry-after"], "7");
            assert_eq!(error["headers"]["retry-after-ms"], "7000");
        }
    }
}

#[tokio::test]
async fn strict_child_quota_timeout_preserves_reason_on_http_and_websocket() {
    let reason = "The parent session's account is paused by its quota limit. Timed out waiting for the session to switch accounts.";
    let provider = ProviderError::new(
        ProviderErrorKind::ConcurrencyQueueTimeout,
        UpstreamSendState::NotSent,
    )
    .with_retry_prohibited()
    .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(reason, None, None));
    let error = EngineError::Provider(provider);
    let http = gateway_api::openai::error::engine_error_response(&error);
    assert_eq!(http.status().as_u16(), 429);
    let bytes = axum::body::to_bytes(http.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["message"], reason);
    assert_eq!(body["error"]["code"], "concurrency_queue_timeout");
    assert_eq!(body["error"]["type"], "rate_limit_error");
    let ws = initial_error(error, vec![]).await;
    assert_eq!(ws["status"], 429);
    assert_eq!(ws["error"], body["error"]);
}

#[tokio::test]
async fn explicit_recovery_after_created_keeps_status_retry_and_request_ids() {
    let provider = upstream_failure(
        400,
        b"{}",
        vec![
            header("retry-after", b"9"),
            header("x-request-id", b"req_previous"),
            header("x-model-etag", b"internal"),
        ],
    )
    .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
        "Full request required",
        Some("previous_response_not_found".into()),
        Some("invalid_request_error".into()),
    ));
    let error = error_after_created(EngineError::Provider(provider)).await;
    assert_eq!(error["status"], 400);
    assert_eq!(error["error"]["code"], "previous_response_not_found");
    assert_eq!(error["headers"]["x-request-id"], "req_previous");
    assert_eq!(error["headers"]["x-gateway-request-id"], "req_ws_atomic");
    assert_eq!(error["headers"]["retry-after"], "9");
    assert!(error["headers"].get("x-model-etag").is_none());
}

#[test]
fn response_metadata_hides_only_refresh_hints_and_private_headers() {
    for kind in ["response.metadata", "codex.response.metadata"] {
        let mut expected = json!({
            "type":kind,
            "headers":{
                "X-MODELS-ETAG":"old", "x-model-etag":"row",
                "x-future-header":["first","second"], "x-codex-turn-state":"turn-1",
                "authorization":"private", "set-cookie":"private", "chatgpt-account-id":"private",
                "connection":"x-private-hop", "x-private-hop":"private"
            },
            "metadata":{"type":"safety_buffering","use_cases":["cyber"],"reasons":["user_risk"],
                "openai_verification_recommendation":{"future":true},
                "openai_chatgpt_moderation_metadata":{"future":true}},
            "future_extension":{"keep":true}
        });
        let raw = expected.to_string();
        let event = ProviderEvent::wire(
            ProtocolWireEvent::json("openai", Some(kind.to_owned()), expected.clone())
                .unwrap()
                .with_raw_websocket_message(raw.as_str()),
        );
        let mut encoder = OpenAiResponsesEncoder::new();
        let frames = encoder.push_websocket(&event);
        expected["headers"] =
            json!({"x-future-header":["first","second"],"x-codex-turn-state":"turn-1"});
        assert_eq!(serde_json::from_str::<Value>(&frames[0]).unwrap(), expected);
        let sse = encoder.push_sse(&event);
        let parsed = parse_sse_events(std::str::from_utf8(&sse[0]).unwrap()).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&parsed[0].data).unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn native_queue_timeout_projects_the_same_recovery_on_http_and_websocket() {
    for (admitted, status, code) in [
        (false, 429, "concurrency_queue_timeout"),
        (true, 400, "previous_response_not_found"),
    ] {
        let mut error = ProviderError::new(
            ProviderErrorKind::ConcurrencyQueueTimeout,
            UpstreamSendState::NotSent,
        );
        if admitted {
            let message = "Previous response was not found. Retrying the full request.";
            let kind = "invalid_request_error";
            let body = json!({"error": {"message": message, "code":code, "type":kind}});
            error = error
                .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                    message,
                    Some(code.into()),
                    Some(kind.into()),
                ))
                .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                    status,
                    Some(b"application/json".to_vec()),
                    Bytes::from(body.to_string()),
                ));
        }
        let error = EngineError::Provider(error);
        let http = gateway_api::openai::error::engine_error_response(&error);
        assert_eq!(http.status().as_u16(), status);
        let bytes = axum::body::to_bytes(http.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], code);
        let ws = initial_error(error, vec![]).await;
        assert_eq!(ws["status"], status);
        assert_eq!(ws["error"], body["error"]);
    }
}

#[tokio::test]
async fn account_selection_errors_distinguish_quota_from_websocket_requirements() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let reset = SystemTime::now() + Duration::from_secs(3600);
    let exhausted = ProviderError::new(
        ProviderErrorKind::AccountPoolQuotaExhausted,
        UpstreamSendState::NotSent,
    )
    .with_quota_reset_at(reset);
    let incompatible = ProviderError::new(
        ProviderErrorKind::NoEligibleAccount,
        UpstreamSendState::NotSent,
    )
    .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
        "This request requires an upstream WebSocket.",
        Some("websocket_account_unavailable".to_owned()),
        None,
    ));
    for (provider, status, kind, code) in [
        (exhausted, 429, "usage_limit_reached", "usage_limit_reached"),
        (
            incompatible,
            503,
            "server_error",
            "websocket_account_unavailable",
        ),
    ] {
        let error = initial_error(EngineError::Provider(provider), Vec::new()).await;
        assert_eq!(error["status"], status);
        assert_eq!(error["error"]["type"], kind);
        assert_eq!(error["error"]["code"], code);
        if status == 429 {
            assert_eq!(
                error["error"]["message"],
                "The usage limit has been reached."
            );
            assert_eq!(
                error["error"]["resets_at"],
                reset.duration_since(UNIX_EPOCH).unwrap().as_secs()
            );
            let seconds = error["error"]["resets_in_seconds"].as_u64().unwrap();
            assert!((1..=3600).contains(&seconds));
            assert_eq!(error["headers"]["retry-after"], seconds.to_string());
        } else {
            assert!(error["error"].get("resets_at").is_none());
            assert!(error["headers"].get("retry-after").is_none());
            assert_eq!(
                error["error"]["message"],
                "This request requires an upstream WebSocket."
            );
        }
    }
}

#[tokio::test]
async fn commit_stream_and_settlement_errors_preserve_retry_headers() {
    for phase in ["commit", "stream", "settlement"] {
        let trace = Arc::new(AtomicFailureTrace::default());
        let event = if phase == "settlement" {
            json!({"type":"response.completed","response":{
                "id":"resp_retry", "status":"completed", "output":[]
            }})
        } else {
            json!({"type":"response.created","response":{
                "id":"resp_retry", "status":"in_progress", "output":[]
            }})
        };
        *trace.first_batch.lock().unwrap() = Some(
            CoordinatedEvent::try_batch(
                vec![wire_event(event["type"].as_str(), event.clone())],
                CommitRequirement::CommitBeforeDelivery,
            )
            .unwrap(),
        );
        let error = EngineError::Provider(upstream_failure(
            502,
            br#"{"error":{"message":"synthetic","headers":{"retry-after-ms":777}}}"#,
            vec![header("Retry-After", b"12")],
        ));
        if phase == "commit" {
            *trace.commit_error.lock().unwrap() = Some(error);
        } else {
            *trace.after_first_error.lock().unwrap() = Some(error);
        }
        let (mut socket, _server) = connect(trace.clone(), Vec::new()).await;
        send_request(&mut socket).await;
        let error = loop {
            let event = next_event(&mut socket).await;
            if event["type"] == "error" {
                break event;
            }
            assert_ne!(
                event["type"], "response.completed",
                "failed settlement must not deliver success"
            );
        };
        assert_eq!(error["headers"]["retry-after"], "12", "{phase}");
        assert_eq!(error["headers"]["retry-after-ms"], "777", "{phase}");
        assert_eq!(error["request_id"], "req_ws_atomic");
        assert_no_duplicate_failure(&mut socket).await;
        socket.close(None).await.unwrap();
    }
}
