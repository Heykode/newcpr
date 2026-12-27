use provider_openai::transport::{
    protocol::responses::{CodexResponsesRequest, PreviousResponseScope},
    websocket::{
        CodexWebSocketExchangeError, CodexWebSocketPool, PreviousResponseUnavailableReason,
        WebSocketOriginBreaker, WebSocketOriginBreakerConfig, WebSocketOriginBreakerDecision,
    },
};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

use super::*;

async fn complete_without_advancing_time<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::pause();
    let result = complete_with_frozen_clock(future).await;
    tokio::time::resume();
    result
}

pub(super) async fn complete_with_frozen_clock<F: std::future::Future>(future: F) -> F::Output {
    let started = Instant::now();
    tokio::pin!(future);
    loop {
        if let std::task::Poll::Ready(result) = futures::poll!(&mut future) {
            return result;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "local I/O did not finish without advancing the paused clock"
        );
        // Keep this task runnable so real loopback I/O can progress without
        // Tokio automatically advancing a newly (incorrectly) armed budget.
        tokio::task::yield_now().await;
    }
}

fn new_chain_request(conversation_id: &str) -> CodexResponsesRequest {
    let mut request = codex_request("gpt-5.5", "be brief", Vec::new());
    request.use_websocket = true;
    request.local_conversation_id = Some(conversation_id.to_string());
    request
}

fn external_continuation_request(conversation_id: &str) -> CodexResponsesRequest {
    let mut request = new_chain_request(conversation_id);
    request.set_previous_response_id(Some("resp_from_another_account".to_owned()));
    request.previous_response_scope = Some(PreviousResponseScope::ExternalUnknown);
    request
}

fn explicit_websocket_warmup_request(conversation_id: &str) -> CodexResponsesRequest {
    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), json!("gpt-5.5"));
    body.insert("input".to_string(), json!([]));
    body.insert("generate".to_string(), json!(false));
    body.insert("store".to_string(), json!(false));
    let mut request = CodexResponsesRequest::from_body(body);
    request.use_websocket = true;
    request.local_conversation_id = Some(conversation_id.to_string());
    request
}

#[tokio::test]
async fn advertised_websocket_limit_counts_final_utf8_bytes_and_allows_equality() {
    let mut payload_len = 0;
    for case in [
        "absent", "invalid", "negative", "overflow", "equal", "below", "zero", "large",
    ] {
        let mut request = codex_request(
            "gpt-5.5",
            if case == "large" {
                "x".repeat(17 * 1024 * 1024)
            } else {
                "中文\n\"\\".to_owned()
            },
            Vec::new(),
        );
        request.use_websocket = true;
        request.local_conversation_id = Some("advertised-limit".to_owned());
        let limit = match case {
            "absent" => None,
            "invalid" => Some("invalid".to_owned()),
            "negative" => Some("-1".to_owned()),
            "overflow" => Some("184467440737095516160".to_owned()),
            "equal" => Some(payload_len.to_string()),
            "below" => Some((payload_len - 1).to_string()),
            "zero" => Some("0".to_owned()),
            "large" => Some((128 * 1024 * 1024).to_string()),
            _ => unreachable!(),
        };
        let fallback = matches!(case, "below" | "zero");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut websocket = accept_codex_test_websocket_with(socket, |_, response| {
                if let Some(limit) = limit {
                    response.headers_mut().insert(
                        "x-codex-websocket-max-message-bytes",
                        limit.parse().unwrap(),
                    );
                }
            })
            .await;
            if fallback {
                while let Some(Ok(message)) = websocket.next().await {
                    assert!(!message.is_text(), "oversized payload must not be uploaded");
                }
                let (mut http, _) = listener.accept().await.unwrap();
                let request = read_http_request_with_body(&mut http).await;
                assert!(request.starts_with(b"POST /codex/responses HTTP/1.1"));
                write_completed_sse_response(&mut http).await;
                0
            } else {
                let message = websocket.next().await.unwrap().unwrap();
                let text = message.to_text().unwrap();
                let length = text.len();
                assert_eq!(
                    serde_json::from_str::<Value>(text).unwrap()["type"],
                    "response.create"
                );
                websocket
                    .send(Message::Text(
                        completed_websocket_response("resp_limit", 1, 1).into(),
                    ))
                    .await
                    .unwrap();
                length
            }
        });
        let backend = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            test_wire_profile(),
        );
        let response = timeout(
            Duration::from_secs(10),
            backend.create_response(
                &request,
                request_context("req_advertised_limit", Some("chatgpt-account")),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            response.transport,
            if fallback {
                CodexBackendTransport::HttpSse
            } else {
                CodexBackendTransport::WebSocket
            },
            "{case}"
        );
        if fallback {
            assert_eq!(
                response.transport_metrics.decision,
                Some(CodexTransportDecision::Http2WebSocketMessageTooLarge)
            );
        }
        let actual_len = server.await.unwrap();
        if case == "absent" {
            payload_len = actual_len;
        }
        if case == "equal" {
            assert_eq!(actual_len, payload_len);
        }
    }
}

#[tokio::test]
async fn websocket_size_rejection_keeps_warmup_on_websocket() {
    for advertised in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut websocket = accept_codex_test_websocket_with(socket, |_, response| {
                if advertised {
                    response
                        .headers_mut()
                        .insert("x-codex-websocket-max-message-bytes", "1".parse().unwrap());
                }
            })
            .await;
            if advertised {
                while let Some(Ok(message)) = websocket.next().await {
                    assert!(!message.is_text());
                }
            } else {
                assert!(websocket.next().await.unwrap().unwrap().is_text());
                websocket
                    .close(Some(CloseFrame {
                        code: CloseCode::Size,
                        reason: "too large".into(),
                    }))
                    .await
                    .unwrap();
            }
            assert!(
                timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        });
        let backend = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            test_wire_profile(),
        )
        .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
        let error = backend
            .create_response(
                &explicit_websocket_warmup_request("oversized-warmup"),
                request_context("req_oversized_warmup", Some("chatgpt-account")),
            )
            .await
            .unwrap_err();
        let CodexClientError::WebSocket(error) = error else {
            panic!("expected WebSocket size rejection")
        };
        if advertised {
            std::assert_matches!(error, CodexWebSocketExchangeError::MessageTooLarge);
        } else {
            assert_eq!(error.close_before_terminal().unwrap().code(), Some(1009));
        }
        server.await.unwrap();
    }
}

async fn reject_websocket_openings(listener: &TcpListener, attempts: usize) {
    for _ in 0..attempts {
        let (mut opening, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut opening).await;
        assert!(request.starts_with("GET /codex/responses HTTP/1.1"));
        opening
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
    }
}

async fn record_websocket_origin_failures(
    backend: &CodexBackendClient,
    attempts: usize,
    scenario: &str,
) {
    for attempt in 0..attempts {
        let conversation_id = format!("conversation-{scenario}-{attempt}");
        let request_id = format!("req_{scenario}_{attempt}");
        let error = backend
            .create_response(
                &new_chain_request(&conversation_id),
                request_context(&request_id, Some("chatgpt-account")),
            )
            .await
            .expect_err("seed WebSocket opening should fail");
        match error {
            CodexClientError::Upstream { status, .. }
                if status == reqwest::StatusCode::SERVICE_UNAVAILABLE => {}
            error => panic!("{scenario} opening {attempt} failed unexpectedly: {error}"),
        }
        tokio::task::yield_now().await;
    }
}

async fn stall_websocket_opening(listener: &TcpListener) -> TcpStream {
    let (mut socket, _) = listener.accept().await.unwrap();
    let opening = read_http_request(&mut socket).await;
    assert!(opening.starts_with("GET /codex/responses HTTP/1.1"));

    // 真实握手到达后再推进建连预算，避免虚拟时钟抢在回环 I/O 前触发回退。
    tokio::time::pause();
    tokio::time::advance(CodexWebSocketPoolConfig::default().fast_path_budget).await;
    tokio::time::resume();
    socket
}

#[tokio::test]
async fn cold_websocket_should_fall_back_without_recording_a_successful_connect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _stalled_websocket = stall_websocket_opening(&listener).await;

        let (mut http, _) = listener.accept().await.unwrap();
        let request = read_http_request_with_body(&mut http).await;
        assert!(request.starts_with(b"POST /codex/responses HTTP/1.1"));
        let separator = request
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap();
        let body = zstd::stream::decode_all(&request[separator + 4..]).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["instructions"], "be brief");
        assert_eq!(body["input"], json!([]));
        assert!(
            body.pointer("/client_metadata/x-codex-ws-stream-request-start-ms")
                .is_none()
        );
        write_completed_sse_response(&mut http).await;
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));

    let response = backend
        .create_response(
            &new_chain_request("conversation-fast-budget"),
            request_context("req_fast_budget", Some("chatgpt-account")),
        )
        .await
        .expect("pre-send timeout should use HTTP");
    server.await.unwrap();

    assert_eq!(response.transport, CodexBackendTransport::HttpSse);
    assert_eq!(
        response.transport_metrics.decision,
        Some(CodexTransportDecision::Http2WebSocketBudgetExhausted)
    );
    assert_eq!(response.transport_metrics.ws_connect_ms, None);
    assert!(response.transport_metrics.first_event_ms.is_some());
    assert!(response.body.contains("response.completed"));
    pool.shutdown().await;
}

#[tokio::test]
async fn required_websocket_new_chain_does_not_escape_through_the_opening_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(1100)) => {}
            unexpected = listener.accept() => {
                panic!("required WebSocket opened another connection: {}", unexpected.is_ok());
            }
        }
        let mut websocket = accept_codex_test_websocket(stream).await;
        assert!(websocket.next().await.unwrap().unwrap().is_text());
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_no_http_fallback", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_secs(60)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let mut request = new_chain_request("conversation-no-http-fallback");
    request.downstream_websocket_connection_id = Some("required-ws".to_owned());
    let response = timeout(
        Duration::from_secs(10),
        backend.create_response(
            &request,
            request_context("req_no_http_fallback", Some("chatgpt-account")),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.transport, CodexBackendTransport::WebSocket);
    assert!(response.body.contains("resp_no_http_fallback"));
    server.await.unwrap();
    pool.shutdown().await;
}

struct QueuedOpeningFixture {
    listener: TcpListener,
    backend: CodexBackendClient,
    pool: Arc<CodexWebSocketPool>,
    limits: gateway_core::runtime::AccountConcurrencyHandle,
    holder: Option<tokio::task::JoinHandle<CodexClientResult<CollectedBackendResponse>>>,
    holder_stream: Option<TcpStream>,
}

impl QueuedOpeningFixture {
    async fn new(failure_threshold: u32) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let limits = gateway_core::runtime::AccountConcurrencyHandle::new(
            gateway_core::routing::ConfigRevision::new(1).unwrap(),
            [(
                "chatgpt-account".to_owned(),
                std::num::NonZeroU32::new(1).unwrap(),
            )]
            .into(),
        );
        let pool = Arc::new(
            CodexWebSocketPool::new(Duration::from_secs(60))
                .with_account_concurrency(limits.clone()),
        );
        let backend = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{}", listener.local_addr().unwrap()),
            test_wire_profile(),
        )
        .with_websocket_pool(Arc::clone(&pool))
        .with_request_tuning(gateway_core::runtime::RequestTuningHandle::new(
            gateway_core::routing::RequestTuning {
                websocket_failure_threshold: failure_threshold,
                ..gateway_core::routing::RequestTuning::defaults()
            },
        ));
        Self {
            listener,
            backend,
            pool,
            limits,
            holder: None,
            holder_stream: None,
        }
    }

    async fn hold_only_opening(&mut self) {
        let backend = self.backend.clone();
        self.holder = Some(tokio::spawn(async move {
            backend
                .create_response(
                    &explicit_websocket_warmup_request("conversation-capacity-holder"),
                    request_context("req_capacity_holder", Some("chatgpt-account")),
                )
                .await
        }));
        // A required opening holds the only slot without involving the breaker.
        self.holder_stream = Some(
            complete_with_frozen_clock(self.listener.accept())
                .await
                .unwrap()
                .0,
        );
    }

    async fn queued_opening(&mut self) -> TcpStream {
        self.hold_only_opening().await;
        let trace = gateway_core::diagnostics::TraceContext::new("req_capacity_queued");
        let request = new_chain_request("conversation-capacity-queued");
        let response = self.backend.create_response(
            &request,
            request_context("req_capacity_queued", Some("chatgpt-account")).with_trace(&trace),
        );
        tokio::pin!(response);
        let started_at = tokio::time::Instant::now();
        assert!(futures::poll!(&mut response).is_pending());
        tokio::time::advance(Duration::from_millis(750)).await;
        assert!(
            self.limits.publish(
                gateway_core::routing::ConfigRevision::new(2).unwrap(),
                [(
                    "chatgpt-account".to_owned(),
                    std::num::NonZeroU32::new(8).unwrap(),
                )]
                .into(),
            )
        );
        let opening = complete_with_frozen_clock(async {
            tokio::select! {
                response = &mut response => panic!("capacity wait ended unexpectedly: {response:?}"),
                accepted = self.listener.accept() => accepted.unwrap().0,
            }
        })
        .await;
        tokio::time::advance(Duration::from_millis(50)).await;
        let (response, ()) =
            complete_with_frozen_clock(async { tokio::join!(&mut response, self.serve_http()) })
                .await;
        let response = response.expect("the foreground must fall back before the handshake");
        assert_eq!(started_at.elapsed(), Duration::from_millis(800));
        assert_eq!(response.transport, CodexBackendTransport::HttpSse);
        assert_eq!(
            response.transport_metrics.decision,
            Some(CodexTransportDecision::Http2WebSocketBudgetExhausted)
        );
        assert_preconnect_continues(&trace, true);
        opening
    }

    async fn serve_http(&self) {
        let (mut stream, _) = self.listener.accept().await.unwrap();
        let request = read_http_request(&mut stream).await;
        assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
        write_completed_sse_response(&mut stream).await;
    }

    async fn reject_cold_opening(&self, conversation_id: &str) {
        let request = new_chain_request(conversation_id);
        let (response, ()) = complete_with_frozen_clock(async {
            tokio::join!(
                self.backend.create_response(
                    &request,
                    request_context("req_capacity_rejection", Some("chatgpt-account")),
                ),
                async {
                    let (stream, _) = self.listener.accept().await.unwrap();
                    reject_queued_opening(stream).await;
                },
            )
        })
        .await;
        assert!(matches!(
            response,
            Err(CodexClientError::Upstream { status, .. })
                if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
        ));
    }

    async fn assert_cold_route(&self, conversation_id: &str, breaker_open: bool) {
        let request = new_chain_request(conversation_id);
        let (response, ()) = complete_with_frozen_clock(async {
            tokio::join!(
                self.backend.create_response(
                    &request,
                    request_context("req_capacity_probe", Some("chatgpt-account")),
                ),
                async {
                    if breaker_open {
                        self.serve_http().await;
                    } else {
                        let (stream, _) = self.listener.accept().await.unwrap();
                        let mut websocket = accept_codex_test_websocket(stream).await;
                        assert!(websocket.next().await.unwrap().unwrap().is_text());
                        websocket
                            .send(Message::Text(
                                completed_websocket_response("resp_capacity_probe", 2, 1).into(),
                            ))
                            .await
                            .unwrap();
                    }
                },
            )
        })
        .await;
        let response = response.expect("cold probe should complete");
        assert_eq!(
            response.transport_metrics.decision,
            Some(if breaker_open {
                CodexTransportDecision::Http2BreakerOpen
            } else {
                CodexTransportDecision::ConnectedWebSocket
            })
        );
    }

    async fn shutdown(self) {
        self.pool.shutdown().await;
        if let Some(holder) = self.holder {
            assert!(holder.await.unwrap().is_err());
        }
        drop(self.holder_stream);
    }
}

fn assert_preconnect_continues(trace: &gateway_core::diagnostics::TraceContext, expected: bool) {
    let snapshot = trace.snapshot().unwrap();
    let event = snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["stage"] == "transport.fallback")
        .unwrap();
    assert_eq!(event["data"]["preconnectContinues"], expected);
}

#[tokio::test(start_paused = true)]
async fn parallel_http_capacity_timeout_does_not_report_a_background_opening() {
    let mut fixture = QueuedOpeningFixture::new(1).await;
    fixture.hold_only_opening().await;
    for full_history in [false, true] {
        let trace = gateway_core::diagnostics::TraceContext::new("req_queued");
        let mut request = new_chain_request("conversation-queued");
        if full_history {
            request = codex_request(
                "gpt-5.5",
                "be brief",
                vec![json!({"role":"user","content":"next"})],
            );
            request.client_api_key_id = Some("client".into());
            request.local_conversation_id = Some("conversation-queued".into());
        }
        let response = fixture.backend.create_response(
            &request,
            request_context("req_queued", Some("chatgpt-account")).with_trace(&trace),
        );
        tokio::pin!(response);
        assert!(futures::poll!(&mut response).is_pending());
        // 在最后一次 50 ms 名额复查与下一次唤醒之间耗尽前台预算。
        let remaining = Duration::from_millis(25);
        tokio::time::advance(CodexWebSocketPoolConfig::default().fast_path_budget - remaining)
            .await;
        assert!(futures::poll!(&mut response).is_pending());
        tokio::time::advance(remaining).await;
        let (response, ()) =
            complete_with_frozen_clock(async { tokio::join!(&mut response, fixture.serve_http()) })
                .await;
        assert_eq!(response.unwrap().transport, CodexBackendTransport::HttpSse);
        assert_preconnect_continues(&trace, false);
    }
    fixture.shutdown().await;
}

async fn finish_healthy_queued_opening(
    stream: TcpStream,
) -> tokio_tungstenite::WebSocketStream<TcpStream> {
    complete_with_frozen_clock(async {
        let mut websocket = accept_codex_test_websocket(stream).await;
        websocket.send(Message::Ping(vec![1].into())).await.unwrap();
        // The Pong proves the background handshake completed and its pump is active.
        // No response.create may be sent after the foreground selected HTTP.
        assert!(matches!(
            websocket.next().await.unwrap().unwrap(),
            Message::Pong(_)
        ));
        websocket
    })
    .await
}

async fn reject_queued_opening(mut stream: TcpStream) {
    let request = read_http_request(&mut stream).await;
    assert!(request.starts_with("GET /codex/responses HTTP/1.1"));
    stream
        .write_all(
            b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    // EOF synchronizes with the client consuming the rejection, not merely our write.
    assert_eq!(stream.read(&mut [0_u8; 1]).await.unwrap(), 0);
}

#[tokio::test(start_paused = true)]
async fn capacity_wait_should_not_degrade_a_healthy_short_opening() {
    let mut fixture = QueuedOpeningFixture::new(1).await;
    let opening = fixture.queued_opening().await;
    fixture
        .assert_cold_route("conversation-before-opening-deadline", false)
        .await;
    tokio::time::advance(Duration::from_millis(50)).await;
    let websocket = finish_healthy_queued_opening(opening).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    fixture
        .assert_cold_route("conversation-after-short-opening", false)
        .await;
    drop(websocket);
    fixture.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn capacity_wait_should_allow_a_healthy_half_open_probe_to_recover() {
    let mut fixture = QueuedOpeningFixture::new(1).await;
    fixture
        .reject_cold_opening("conversation-half-open-seed")
        .await;
    tokio::time::advance(Duration::from_secs(31)).await;
    let opening = fixture.queued_opening().await;
    tokio::time::advance(Duration::from_millis(751)).await;
    let websocket = finish_healthy_queued_opening(opening).await;
    fixture
        .assert_cold_route("conversation-after-queued-half-open", false)
        .await;
    drop(websocket);
    fixture.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn capacity_wait_should_not_degrade_a_slow_successful_opening() {
    let mut fixture = QueuedOpeningFixture::new(1).await;
    let opening = fixture.queued_opening().await;
    // The opening itself reaches 801ms, after its foreground has already left.
    tokio::time::sleep(Duration::from_millis(751)).await;
    fixture
        .assert_cold_route("conversation-while-opening-is-slow", false)
        .await;
    let websocket = finish_healthy_queued_opening(opening).await;
    fixture
        .assert_cold_route("conversation-after-slow-opening-success", false)
        .await;
    drop(websocket);
    fixture.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn capacity_wait_should_still_count_a_later_fast_opening_failure() {
    let mut fixture = QueuedOpeningFixture::new(1).await;
    let opening = fixture.queued_opening().await;
    tokio::time::advance(Duration::from_millis(50)).await;
    complete_with_frozen_clock(reject_queued_opening(opening)).await;
    fixture
        .assert_cold_route("conversation-after-fast-opening-failure", true)
        .await;
    fixture.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn capacity_wait_should_count_slow_opening_and_later_failure_only_once() {
    let mut fixture = QueuedOpeningFixture::new(3).await;
    fixture
        .reject_cold_opening("conversation-count-once-seed")
        .await;
    let opening = fixture.queued_opening().await;
    tokio::time::sleep(Duration::from_millis(751)).await;
    complete_with_frozen_clock(reject_queued_opening(opening)).await;
    // One seed plus one degraded opening leaves room for a third real attempt.
    fixture
        .reject_cold_opening("conversation-count-once-third-failure")
        .await;
    fixture
        .assert_cold_route("conversation-after-three-real-failures", true)
        .await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn downstream_websocket_new_chain_should_preserve_continuation_after_slow_opening() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
            accepted = listener.accept() => {
                let (mut http, _) = accepted.unwrap();
                let request = read_http_request(&mut http).await;
                assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
                write_completed_sse_response(&mut http).await;
                return;
            }
        }
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _first = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_slow_seed", 2, 1).into(),
            ))
            .await
            .unwrap();

        let second = websocket.next().await.unwrap().unwrap();
        let second: Value = serde_json::from_str(second.to_text().unwrap()).unwrap();
        assert_eq!(second["previous_response_id"], "resp_slow_seed");
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_slow_continuation", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let mut request = new_chain_request("conversation-downstream-slow");
    request.downstream_websocket_connection_id = Some("ws_downstream_slow".to_owned());

    let first = backend
        .create_response(
            &request,
            request_context("req_slow_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    assert_eq!(first.transport, CodexBackendTransport::WebSocket);
    assert!(first.connection_local_continuation);

    request.set_previous_response_id(Some("resp_slow_seed".to_owned()));
    request.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
    let second = backend
        .create_response(
            &request,
            request_context("req_slow_continuation", Some("chatgpt-account")),
        )
        .await
        .expect("the next turn must use the socket that generated the previous response");
    assert_eq!(
        second.transport_metrics.decision,
        Some(CodexTransportDecision::ExactWebSocket)
    );
    assert!(second.body.contains("resp_slow_continuation"));
    server.await.unwrap();
    pool.shutdown().await;
}

#[tokio::test]
async fn external_continuation_should_wait_for_a_cold_websocket() {
    assert_slow_opening_uses_websocket(
        external_continuation_request("conversation-cross-account"),
        CodexWebSocketPoolConfig::default(),
    )
    .await;
}

#[tokio::test]
async fn websocket_opening_uses_the_idle_interval_between_handshake_reads() {
    use tokio_tungstenite::tungstenite::{handshake::derive_accept_key, protocol::Role};

    for pooled in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let opening = read_http_request(&mut stream).await;
            let key = read_header_value(&opening, "sec-websocket-key").unwrap();
            let accept = derive_accept_key(key.as_bytes());
            // 每段间隔均短于默认空闲时限，完整握手超过两个空闲时限
            for part in [
                "HTTP/1.1 101 Switching Protocols\r\n",
                "Connection: Upgrade\r\n",
                "Upgrade: websocket\r\n",
                &format!("Sec-WebSocket-Accept: {accept}\r\n\r\n"),
            ] {
                tokio::time::sleep(Duration::from_millis(430)).await;
                stream.write_all(part.as_bytes()).await.unwrap();
            }
            let mut socket =
                tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, None)
                    .await;
            let frame = socket.next().await.unwrap().unwrap();
            let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(body["type"], "response.create");
            socket
                .send(Message::Text(
                    completed_websocket_response("resp_progress", 2, 1).into(),
                ))
                .await
                .unwrap();
        });
        let pool = Arc::new(CodexWebSocketPool::default());
        let mut client = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            test_wire_profile(),
        );
        if pooled {
            client = client.with_websocket_pool(pool.clone());
        }
        let response = timeout(
            Duration::from_secs(5),
            client.create_response(
                &new_chain_request("progress"),
                request_context("req_progress", Some("chatgpt-account")),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.transport, CodexBackendTransport::WebSocket);
        assert!(response.body.contains("resp_progress"));
        server.await.unwrap();
        pool.shutdown().await;
    }
}

#[tokio::test]
async fn configured_fast_path_budget_should_allow_slow_websocket_openings() {
    let config = CodexWebSocketPoolConfig {
        fast_path_budget: Duration::from_secs(3),
        ..Default::default()
    };
    let mut persisted = new_chain_request("persisted");
    persisted.set_previous_response_id(Some("resp_persisted".into()));
    persisted.previous_response_scope = Some(PreviousResponseScope::Persisted);
    for request in [new_chain_request("new-chain"), persisted] {
        assert_slow_opening_uses_websocket(request, config).await;
    }
}

async fn assert_slow_opening_uses_websocket(
    request: CodexResponsesRequest,
    config: CodexWebSocketPoolConfig,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (websocket_stream, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut websocket = accept_codex_test_websocket(websocket_stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_slow_opening", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::with_config(config));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));

    let response = timeout(
        Duration::from_secs(5),
        backend.create_response(
            &request,
            request_context("req_slow_opening", Some("chatgpt-account-b")),
        ),
    )
    .await
    .expect("slow WebSocket opening should complete")
    .unwrap();
    server.await.unwrap();

    assert_eq!(response.transport, CodexBackendTransport::WebSocket);
    pool.shutdown().await;
}

#[tokio::test]
async fn slow_pooled_openings_should_remain_healthy_and_serve_subsequent_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let openings = WebSocketOriginBreakerConfig::default().failure_threshold + 1;
    let (websocket_ready_tx, mut websocket_ready_rx) = tokio::sync::mpsc::channel(1);
    let server = tokio::spawn(async move {
        for _ in 0..openings {
            let (mut websocket_stream, _) = listener.accept().await.unwrap();
            let mut prefix = [0; 4];
            loop {
                let read = websocket_stream.peek(&mut prefix).await.unwrap();
                assert!(read > 0, "opening socket closed before the request prefix");
                if read == prefix.len() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            if prefix == *b"POST" {
                read_http_request(&mut websocket_stream).await;
                write_completed_sse_response(&mut websocket_stream).await;
                continue;
            }
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            let ready = websocket_ready_tx.clone();
            let websocket_server = tokio::spawn(async move {
                release_rx.await.unwrap();
                let mut websocket = accept_codex_test_websocket(websocket_stream).await;
                ready.send(()).await.unwrap();
                // 回退的请求只发 HTTP，WS 的首个业务帧必须来自后续请求
                let payload = websocket.next().await.unwrap().unwrap();
                let payload: Value = serde_json::from_str(payload.to_text().unwrap()).unwrap();
                assert_eq!(payload["input"][0]["content"], "subsequent request");
                websocket
                    .send(Message::Text(
                        completed_websocket_response("resp_background_ready", 2, 1).into(),
                    ))
                    .await
                    .unwrap();
            });

            let (mut http, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut http).await;
            assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
            write_completed_sse_response(&mut http).await;
            release_tx.send(()).unwrap();
            websocket_server.await.unwrap();
        }
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    for index in 0..openings {
        let request = new_chain_request(&format!("conversation-background-{index}"));
        let first = backend
            .create_response(
                &request,
                request_context("req_background_http", Some("chatgpt-account")),
            )
            .await
            .expect("foreground request should use HTTP after its fast-path budget");
        assert_eq!(first.transport, CodexBackendTransport::HttpSse);
        assert_eq!(first.transport_metrics.ws_connect_ms, None);
        assert_eq!(
            first.transport_metrics.decision,
            Some(CodexTransportDecision::Http2WebSocketBudgetExhausted)
        );
        websocket_ready_rx.recv().await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut subsequent = codex_request(
            "gpt-5.5",
            "be brief",
            vec![json!({"role":"user","content":"subsequent request"})],
        );
        subsequent.use_websocket = true;
        subsequent.local_conversation_id = request.local_conversation_id.clone();
        let second = backend
            .create_response(
                &subsequent,
                request_context("req_background_reuse", Some("chatgpt-account")),
            )
            .await
            .expect("next request should reuse the background websocket");

        assert_eq!(second.transport, CodexBackendTransport::WebSocket);
        assert_eq!(
            second.transport_metrics.decision,
            Some(CodexTransportDecision::ReusedWebSocket)
        );
        assert!(second.body.contains("resp_background_ready"));
    }
    server.await.unwrap();
    pool.shutdown().await;
}

#[tokio::test]
async fn shared_websocket_opening_falls_back_after_stalling_and_stays_expired() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let idle = CodexWebSocketPoolConfig::default().fast_path_budget;
    let server = tokio::spawn(async move {
        let (mut stalled, _) = listener.accept().await.unwrap();
        assert!(
            read_http_request(&mut stalled)
                .await
                .starts_with("GET /codex/responses HTTP/1.1")
        );
        tokio::time::sleep(idle / 2).await;
        let progress_at = Instant::now();
        stalled
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\n")
            .await
            .unwrap();
        for n in 0..2 {
            let (mut http, _) = listener.accept().await.unwrap();
            assert!(
                read_http_request(&mut http)
                    .await
                    .starts_with("POST /codex/responses HTTP/1.1")
            );
            if n == 0 {
                assert!(progress_at.elapsed() >= idle);
                stalled.write_all(b"Connection: Upgrade\r\n").await.unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            write_completed_sse_response(&mut http).await;
        }
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let request = new_chain_request("conversation-stalled");
    for (id, limit) in [("req_stall", idle * 5), ("req_expired", idle / 2)] {
        let response = timeout(
            limit,
            backend.create_response(&request, request_context(id, Some("chatgpt-account"))),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.transport, CodexBackendTransport::HttpSse);
        assert_eq!(
            response.transport_metrics.decision,
            Some(CodexTransportDecision::Http2WebSocketBudgetExhausted)
        );
    }
    server.await.unwrap();
    pool.shutdown().await;
}

#[tokio::test]
async fn shared_websocket_opening_should_keep_the_original_fast_path_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (opening_received_tx, opening_received_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stalled_websocket, _) = listener.accept().await.unwrap();
        let opening = read_http_request(&mut stalled_websocket).await;
        assert!(opening.starts_with("GET /codex/responses HTTP/1.1"));
        opening_received_tx.send(()).unwrap();

        for _ in 0..2 {
            let (mut http, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut http).await;
            assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
            write_completed_sse_response(&mut http).await;
        }
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let request = new_chain_request("conversation-original-deadline");

    let first_backend = backend.clone();
    let first_request = request.clone();
    let first = tokio::spawn(async move {
        first_backend
            .create_response(
                &first_request,
                request_context("req_original_deadline_first", Some("chatgpt-account")),
            )
            .await
    });
    opening_received_rx.await.unwrap();
    tokio::time::pause();
    // The opening can start after the first request's capacity budget starts.
    // Explicitly exhaust both budgets before testing that a waiter cannot reset one.
    tokio::time::advance(Duration::from_secs(1)).await;
    let first = complete_with_frozen_clock(first)
        .await
        .expect("first request task should finish")
        .expect("first request should use HTTP after the opening budget");
    let second = complete_with_frozen_clock(backend.create_response(
        &request,
        request_context("req_original_deadline_second", Some("chatgpt-account")),
    ))
    .await
    .expect("second request should use HTTP");
    tokio::time::resume();
    server.await.unwrap();

    assert_eq!(first.transport, CodexBackendTransport::HttpSse);
    assert_eq!(second.transport, CodexBackendTransport::HttpSse);
    assert_eq!(
        second.transport_metrics.decision,
        Some(CodexTransportDecision::Http2WebSocketBudgetExhausted)
    );
    pool.shutdown().await;
}

#[tokio::test]
async fn account_eviction_should_cancel_a_background_websocket_opening() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stale_opening, _) = listener.accept().await.unwrap();
        let opening = read_http_request(&mut stale_opening).await;
        assert!(opening.starts_with("GET /codex/responses HTTP/1.1"));

        let (mut http, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut http).await;
        assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
        write_completed_sse_response(&mut http).await;

        let mut byte = [0_u8; 1];
        let read = stale_opening.read(&mut byte).await.unwrap();
        assert_eq!(read, 0);

        let (fresh_stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(fresh_stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_after_eviction", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let request = new_chain_request("conversation-evict-opening");

    let first = timeout(
        Duration::from_secs(10),
        backend.create_response(
            &request,
            request_context("req_evict_opening_first", Some("chatgpt-account")),
        ),
    )
    .await
    .expect("first eviction-test fallback must complete")
    .expect("first request should use HTTP after the opening budget");
    timeout(
        Duration::from_secs(10),
        pool.evict_account("chatgpt-account"),
    )
    .await
    .expect("account eviction must complete");
    let second = complete_without_advancing_time(backend.create_response(
        &request,
        request_context("req_evict_opening_second", Some("chatgpt-account")),
    ))
    .await
    .expect("the next request should build a fresh websocket");
    timeout(Duration::from_secs(10), server)
        .await
        .expect("eviction fixture must finish")
        .unwrap();

    assert_eq!(first.transport, CodexBackendTransport::HttpSse);
    assert_eq!(second.transport, CodexBackendTransport::WebSocket);
    assert!(second.body.contains("resp_after_eviction"));
    pool.shutdown().await;
}

// Real socket EOF must not race Tokio's automatic advancement of a paused clock.
#[tokio::test]
async fn pool_shutdown_should_cancel_and_join_a_background_websocket_opening() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut stalled_websocket = stall_websocket_opening(&listener).await;

        let (mut http, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut http).await;
        assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
        write_completed_sse_response(&mut http).await;

        let mut byte = [0_u8; 1];
        let read = timeout(Duration::from_secs(1), stalled_websocket.read(&mut byte))
            .await
            .expect("pool shutdown should close the opening socket")
            .unwrap();
        assert_eq!(read, 0);
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));

    backend
        .create_response(
            &new_chain_request("conversation-shutdown-opening"),
            request_context("req_shutdown_opening", Some("chatgpt-account")),
        )
        .await
        .expect("foreground request should use HTTP after the opening budget");
    timeout(Duration::from_secs(1), pool.shutdown())
        .await
        .expect("shutdown should join the cancelled opening task");
    server.await.unwrap();

    assert!(pool.is_shutdown().await);
}

#[tokio::test]
async fn store_false_warmup_should_never_fall_back_to_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut opening, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut opening).await;
        assert!(request.starts_with("GET /codex/responses HTTP/1.1"));
        opening
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let request = explicit_websocket_warmup_request("conversation-warmup-required");

    let error = backend
        .create_response(
            &request,
            request_context("req_warmup_required", Some("chatgpt-account")),
        )
        .await
        .expect_err("warmup opening failure must not use HTTP");
    server.await.unwrap();

    assert_eq!(error.transport(), Some(CodexBackendTransport::WebSocket));
    std::assert_matches!(
        error,
        CodexClientError::Upstream { status, .. }
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn websocket_opening_upstream_error_should_not_fall_back_to_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut opening, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut opening).await;
        assert!(request.starts_with("GET /codex/responses HTTP/1.1"));
        let body = r#"{"error":{"code":"token_revoked","message":"expired"}}"#;
        opening
            .write_all(
                format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));

    let error = backend
        .create_response(
            &new_chain_request("conversation-opening-upstream-error"),
            request_context("req_opening_upstream_error", Some("chatgpt-account")),
        )
        .await
        .expect_err("explicit opening response should reach account classification");
    server.await.unwrap();

    std::assert_matches!(
        error,
        CodexClientError::Upstream {
            status,
            transport: CodexBackendTransport::WebSocket,
            ..
        } if status == reqwest::StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn connection_local_continuation_should_use_the_exact_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_for_server = Arc::clone(&accepted);
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        accepted_for_server.fetch_add(1, Ordering::SeqCst);
        let mut websocket = accept_codex_test_websocket(stream).await;
        let first = websocket.next().await.unwrap().unwrap();
        std::assert_matches!(first, Message::Text(_));
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_exact_seed", 2, 1).into(),
            ))
            .await
            .unwrap();

        let second = websocket.next().await.unwrap().unwrap();
        let Message::Text(second) = second else {
            panic!("second request should be text");
        };
        let second: serde_json::Value = serde_json::from_str(&second).unwrap();
        assert_eq!(second["previous_response_id"], "resp_exact_seed");
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_exact_second", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let first_request = new_chain_request("conversation-exact");
    let first = backend
        .create_response(
            &first_request,
            request_context("req_exact_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    let mut second_request = first_request;
    second_request.set_previous_response_id(Some("resp_exact_seed".to_string()));
    second_request.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
    let second = backend
        .create_response(
            &second_request,
            request_context("req_exact_second", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    server.await.unwrap();

    assert!(first.connection_local_continuation);
    assert!(first.transport_metrics.first_event_ms.is_some());
    assert!(second.connection_local_continuation);
    assert_eq!(
        second.transport_metrics.decision,
        Some(CodexTransportDecision::ExactWebSocket)
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn concurrent_same_handle_should_allow_one_claim_and_advance_the_live_socket_handle() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (continuation_started_tx, continuation_started_rx) = tokio::sync::oneshot::channel();
    let (release_continuation_tx, release_continuation_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _seed = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_single_use_old", 2, 1).into(),
            ))
            .await
            .unwrap();

        let first_continuation = websocket.next().await.unwrap().unwrap();
        let Message::Text(first_continuation) = first_continuation else {
            panic!("continuation request should be text");
        };
        let first_continuation: serde_json::Value =
            serde_json::from_str(&first_continuation).unwrap();
        assert_eq!(
            first_continuation["previous_response_id"],
            "resp_single_use_old"
        );
        continuation_started_tx.send(()).unwrap();
        release_continuation_rx.await.unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_single_use_new", 2, 1).into(),
            ))
            .await
            .unwrap();

        let latest_continuation = websocket.next().await.unwrap().unwrap();
        let Message::Text(latest_continuation) = latest_continuation else {
            panic!("latest continuation request should be text");
        };
        let latest_continuation: serde_json::Value =
            serde_json::from_str(&latest_continuation).unwrap();
        assert_eq!(
            latest_continuation["previous_response_id"],
            "resp_single_use_new"
        );
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_single_use_latest", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let backend = Arc::new(
        CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            test_wire_profile(),
        )
        .with_websocket_pool(Arc::new(CodexWebSocketPool::default())),
    );
    let seed = new_chain_request("conversation-single-use");
    backend
        .create_response(
            &seed,
            request_context("req_single_use_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    let continuation = |response_id: &str| {
        let mut request = seed.clone();
        request.set_previous_response_id(Some(response_id.to_string()));
        request.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
        request
    };
    let first_backend = Arc::clone(&backend);
    let first_request = continuation("resp_single_use_old");
    let first = tokio::spawn(async move {
        first_backend
            .create_response(
                &first_request,
                request_context("req_single_use_first", Some("chatgpt-account")),
            )
            .await
    });
    continuation_started_rx.await.unwrap();

    let concurrent_error = backend
        .create_response(
            &continuation("resp_single_use_old"),
            request_context("req_single_use_concurrent", Some("chatgpt-account")),
        )
        .await
        .expect_err("the same live handle must not be used concurrently");
    std::assert_matches!(
        concurrent_error,
        CodexClientError::WebSocket(CodexWebSocketExchangeError::ContinuationUnavailable {
            reason: PreviousResponseUnavailableReason::ConnectionBusy,
            ..
        })
    );

    release_continuation_tx.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    assert!(first.body.contains("resp_single_use_new"));
    let stale_error = backend
        .create_response(
            &continuation("resp_single_use_old"),
            request_context("req_single_use_stale", Some("chatgpt-account")),
        )
        .await
        .expect_err("the previous live handle must be terminal after completion");
    std::assert_matches!(
        stale_error,
        CodexClientError::WebSocket(CodexWebSocketExchangeError::ContinuationUnavailable {
            reason: PreviousResponseUnavailableReason::FreshConnectionRequired,
            ..
        })
    );
    let latest = backend
        .create_response(
            &continuation("resp_single_use_new"),
            request_context("req_single_use_latest", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    assert!(latest.body.contains("resp_single_use_latest"));
    server.await.unwrap();
}

#[tokio::test]
async fn concurrent_multi_conversation_continuations_should_select_each_exact_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (first_stream, _) = listener.accept().await.unwrap();
        let mut first = accept_codex_test_websocket(first_stream).await;
        let _ = first.next().await.unwrap().unwrap();
        first
            .send(Message::Text(
                completed_websocket_response("resp_profile_a", 2, 1).into(),
            ))
            .await
            .unwrap();

        let (second_stream, _) = listener.accept().await.unwrap();
        let mut second = accept_codex_test_websocket(second_stream).await;
        let _ = second.next().await.unwrap().unwrap();
        second
            .send(Message::Text(
                completed_websocket_response("resp_profile_b", 2, 1).into(),
            ))
            .await
            .unwrap();

        let first_continuation = async {
            let message = timeout(Duration::from_secs(2), first.next())
                .await
                .expect("profile A should receive its continuation")
                .unwrap()
                .unwrap();
            let Message::Text(payload) = message else {
                panic!("profile A continuation should be text");
            };
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(payload["previous_response_id"], "resp_profile_a");
            first
                .send(Message::Text(
                    completed_websocket_response("resp_profile_a_next", 2, 1).into(),
                ))
                .await
                .unwrap();
        };
        let second_continuation = async {
            let message = timeout(Duration::from_secs(2), second.next())
                .await
                .expect("profile B should receive its continuation")
                .unwrap()
                .unwrap();
            let Message::Text(payload) = message else {
                panic!("profile B continuation should be text");
            };
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(payload["previous_response_id"], "resp_profile_b");
            second
                .send(Message::Text(
                    completed_websocket_response("resp_profile_b_next", 2, 1).into(),
                ))
                .await
                .unwrap();
        };
        tokio::join!(first_continuation, second_continuation);
    });

    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let first_seed = new_chain_request("conversation-exact-a");
    let second_seed = new_chain_request("conversation-exact-b");

    backend
        .create_response(
            &first_seed,
            request_context("req_profile_a_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    backend
        .create_response(
            &second_seed,
            request_context("req_profile_b_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    let continuation = |seed: &CodexResponsesRequest, response_id: &str| {
        let mut continuation = seed.clone();
        continuation.set_previous_response_id(Some(response_id.to_string()));
        continuation.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
        continuation
    };
    let first_request = continuation(&first_seed, "resp_profile_a");
    let second_request = continuation(&second_seed, "resp_profile_b");
    let start = Arc::new(tokio::sync::Barrier::new(3));
    let first_backend = backend.clone();
    let first_start = Arc::clone(&start);
    let first = tokio::spawn(async move {
        first_start.wait().await;
        first_backend
            .create_response(
                &first_request,
                request_context("req_profile_a_next", Some("chatgpt-account")),
            )
            .await
    });
    let second_backend = backend.clone();
    let second_start = Arc::clone(&start);
    let second = tokio::spawn(async move {
        second_start.wait().await;
        second_backend
            .create_response(
                &second_request,
                request_context("req_profile_b_next", Some("chatgpt-account")),
            )
            .await
    });
    start.wait().await;

    let first = first.await.unwrap().unwrap();
    let second = second.await.unwrap().unwrap();
    timeout(Duration::from_secs(2), server)
        .await
        .expect("multi-profile server should finish")
        .unwrap();

    assert!(first.body.contains("resp_profile_a_next"));
    assert!(second.body.contains("resp_profile_b_next"));
    pool.shutdown().await;
}

#[tokio::test]
async fn missing_exact_socket_should_fail_without_opening_a_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let mut request = new_chain_request("conversation-exact-missing");
    request.set_previous_response_id(Some("resp_missing".to_string()));
    request.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);

    let error = backend
        .create_response(
            &request,
            request_context("req_exact_missing", Some("chatgpt-account")),
        )
        .await
        .expect_err("missing exact socket should be typed unavailable");

    std::assert_matches!(
        error,
        CodexClientError::WebSocket(CodexWebSocketExchangeError::ContinuationUnavailable {
            reason: PreviousResponseUnavailableReason::FreshConnectionRequired,
            ..
        })
    );
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn connection_local_continuation_without_a_pool_should_not_open_http_or_websocket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    );
    let mut request = new_chain_request("conversation-exact-no-pool");
    request.set_previous_response_id(Some("resp_no_pool".to_owned()));
    request.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);

    let error = backend
        .create_response(
            &request,
            request_context("req_exact_no_pool", Some("chatgpt-account")),
        )
        .await
        .expect_err("connection-local continuation requires its owning pool");

    std::assert_matches!(
        error,
        CodexClientError::WebSocket(CodexWebSocketExchangeError::ContinuationUnavailable {
            reason: PreviousResponseUnavailableReason::PoolUnavailable,
            ..
        })
    );
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn connection_local_continuation_should_fail_after_its_live_socket_disappears() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _seed = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_disappeared", 2, 1).into(),
            ))
            .await
            .unwrap();
        drop(websocket);
        closed_tx.send(()).unwrap();
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let seed = new_chain_request("conversation-disappeared");
    backend
        .create_response(
            &seed,
            request_context("req_disappeared_seed", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    closed_rx.await.unwrap();
    server.await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    let mut continuation = seed;
    continuation.set_previous_response_id(Some("resp_disappeared".to_string()));
    continuation.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
    let error = backend
        .create_response(
            &continuation,
            request_context("req_disappeared_next", Some("chatgpt-account")),
        )
        .await
        .expect_err("a disappeared live socket cannot be reconstructed from the database");
    let CodexClientError::WebSocket(error) = error else {
        panic!("disappeared connection should remain a typed WebSocket error");
    };
    assert_eq!(
        error.continuation_unavailable_reason(),
        Some(PreviousResponseUnavailableReason::ReusedConnectionLost)
    );
    let observation = error
        .connection_observation()
        .expect("disappeared connection should retain its lifecycle observation");
    assert_eq!(observation.exit_reason(), "reset_without_closing_handshake");
    assert!(observation.age_ms() >= observation.idle_ms());
}

#[tokio::test]
async fn concurrent_same_key_should_singleflight_websocket_opening() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (first_stream, _) = listener.accept().await.unwrap();
        accepted_tx.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut websocket = accept_codex_test_websocket(first_stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_singleflight_ws", 2, 1).into(),
            ))
            .await
            .unwrap();

        let (mut http, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut http).await;
        assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
        write_completed_sse_response(&mut http).await;
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));
    let request = new_chain_request("conversation-singleflight");
    let first_backend = backend.clone();
    let first_request = request.clone();
    let first = tokio::spawn(async move {
        first_backend
            .create_response(
                &first_request,
                request_context("req_singleflight_first", Some("chatgpt-account")),
            )
            .await
    });
    accepted_rx.await.unwrap();
    let second = backend
        .create_response(
            &request,
            request_context("req_singleflight_second", Some("chatgpt-account")),
        )
        .await
        .unwrap();
    let first = first.await.unwrap().unwrap();
    timeout(Duration::from_secs(5), server)
        .await
        .expect("singleflight server should finish")
        .unwrap();

    assert_eq!(first.transport, CodexBackendTransport::WebSocket);
    assert_eq!(
        first.transport_metrics.decision,
        Some(CodexTransportDecision::ConnectedWebSocket)
    );
    assert_eq!(second.transport, CodexBackendTransport::HttpSse);
    assert_eq!(
        second.transport_metrics.decision,
        Some(CodexTransportDecision::Http2PoolUnavailable)
    );
}

#[tokio::test]
async fn websocket_failure_before_first_delivery_should_not_replay_payload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket_with(stream, |request, response| {
            assert_eq!(
                request
                    .headers()
                    .get("authorization")
                    .and_then(|value| value.to_str().ok()),
                Some("Bearer access-token")
            );
            assert_eq!(
                request
                    .headers()
                    .get("chatgpt-account-id")
                    .and_then(|value| value.to_str().ok()),
                Some("chatgpt-account")
            );
            response.headers_mut().insert(
                "sec-websocket-extensions",
                "permessage-deflate".parse().unwrap(),
            );
        })
        .await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.created",
                    "response": {
                        "id": "resp_abandoned_websocket",
                        "model": "gpt-test"
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.in_progress",
                    "response": {
                        "id": "resp_abandoned_websocket",
                        "model": "gpt-test"
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        websocket
            .close(Some(CloseFrame {
                code: CloseCode::Size,
                reason: "message too big".into(),
            }))
            .await
            .unwrap();

        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "transport must not replay over HTTP or WS"
        );
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));

    let error = backend
        .create_response(
            &new_chain_request("conversation-pre-delivery-fallback"),
            request_context("req_pre_delivery_fallback", Some("chatgpt-account")),
        )
        .await
        .expect_err("sent payload must not be replayed");
    server.await.unwrap();

    assert!(matches!(error, CodexClientError::WebSocket(_)));
}

#[tokio::test]
async fn websocket_failure_after_first_delivery_should_not_open_http_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.output_text.delta",
                    "delta": "delivered"
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        websocket
            .close(Some(CloseFrame {
                code: CloseCode::Size,
                reason: "message too big after output".into(),
            }))
            .await
            .unwrap();
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));

    let error = backend
        .create_response(
            &new_chain_request("conversation-post-delivery"),
            request_context("req_post_delivery", Some("chatgpt-account")),
        )
        .await
        .expect_err("post-delivery close must not be replayed");
    server.await.unwrap();

    let CodexClientError::WebSocket(CodexWebSocketExchangeError::PostSendAmbiguous {
        source: Some(source),
        ..
    }) = error
    else {
        panic!("expected typed post-delivery WebSocket failure");
    };
    let close = source
        .close_before_terminal()
        .expect("expected upstream close frame source");
    assert!(
        close.connection_id().is_some(),
        "close failures must retain their WebSocket connection correlation"
    );
    assert_eq!(close.code(), Some(1009));
    assert_eq!(close.reason(), Some("message too big after output"));
}

#[tokio::test]
async fn origin_breaker_should_open_then_allow_only_one_half_open_probe() {
    let breaker = WebSocketOriginBreaker::with_config(WebSocketOriginBreakerConfig {
        failure_threshold: 3,
        failure_window: Duration::from_secs(1),
        open_duration: Duration::from_millis(20),
    });
    for _ in 0..3 {
        let WebSocketOriginBreakerDecision::Allowed(permit) =
            breaker.try_acquire("https://example.test:443")
        else {
            panic!("closed breaker should allow a connect");
        };
        permit.fast_timeout();
    }
    assert!(matches!(
        breaker.try_acquire("https://example.test:443"),
        WebSocketOriginBreakerDecision::Open
    ));

    tokio::time::sleep(Duration::from_millis(25)).await;
    let WebSocketOriginBreakerDecision::Allowed(probe) =
        breaker.try_acquire("https://example.test:443")
    else {
        panic!("expired open state should allow one probe");
    };
    assert!(matches!(
        breaker.try_acquire("https://example.test:443"),
        WebSocketOriginBreakerDecision::HalfOpenBusy
    ));
    probe.succeed();
    assert!(matches!(
        breaker.try_acquire("https://example.test:443"),
        WebSocketOriginBreakerDecision::Allowed(_)
    ));
}

#[tokio::test]
async fn cancelled_half_open_opening_should_allow_another_probe() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let breaker_config = WebSocketOriginBreakerConfig::default();

    let (opening_started_tx, opening_started_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        reject_websocket_openings(&listener, breaker_config.failure_threshold).await;

        let (mut opening, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut opening).await;
        assert!(request.starts_with("GET /codex/responses HTTP/1.1"));
        opening_started_tx.send(()).unwrap();

        let mut byte = [0_u8; 1];
        let read = timeout(Duration::from_secs(1), opening.read(&mut byte))
            .await
            .expect("account eviction should close the half-open probe")
            .unwrap();
        assert_eq!(read, 0);

        let (fresh_stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(fresh_stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_after_cancelled_probe", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    record_websocket_origin_failures(
        &backend,
        breaker_config.failure_threshold,
        "cancelled-half-open-seed",
    )
    .await;
    tokio::time::pause();
    tokio::time::advance(breaker_config.open_duration).await;
    tokio::time::resume();

    let probe_backend = backend.clone();
    let attempt = tokio::spawn(async move {
        probe_backend
            .create_response(
                &explicit_websocket_warmup_request("conversation-cancelled-half-open"),
                request_context("req_cancelled_half_open", Some("chatgpt-account")),
            )
            .await
    });

    opening_started_rx.await.unwrap();
    pool.evict_account("chatgpt-account").await;
    timeout(Duration::from_secs(1), attempt)
        .await
        .expect("cancelled request should finish")
        .unwrap()
        .expect_err("cancelled half-open opening should fail the request");

    let response = backend
        .create_response(
            &explicit_websocket_warmup_request("conversation-next-half-open-probe"),
            request_context("req_next_half_open_probe", Some("chatgpt-account")),
        )
        .await
        .expect("cancelled half-open opening should allow another probe");
    server.await.unwrap();

    assert_eq!(response.transport, CodexBackendTransport::WebSocket);
    assert!(response.body.contains("resp_after_cancelled_probe"));
    pool.shutdown().await;
}

#[test]
fn origin_breaker_should_count_hard_opening_failures() {
    let breaker = WebSocketOriginBreaker::with_config(WebSocketOriginBreakerConfig {
        failure_threshold: 1,
        failure_window: Duration::from_secs(1),
        open_duration: Duration::from_secs(1),
    });
    let WebSocketOriginBreakerDecision::Allowed(permit) =
        breaker.try_acquire("https://example.test:443")
    else {
        panic!("closed breaker should allow an opening");
    };
    permit.fail();

    assert!(matches!(
        breaker.try_acquire("https://example.test:443"),
        WebSocketOriginBreakerDecision::Open
    ));
}

#[tokio::test]
async fn fast_path_miss_and_late_failure_should_count_as_one_breaker_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let breaker_config = WebSocketOriginBreakerConfig::default();
    assert!(breaker_config.failure_threshold >= 3);
    let seed_failures = breaker_config.failure_threshold - 2;
    let (late_failure_tx, late_failure_rx) = tokio::sync::oneshot::channel();
    let (second_used_websocket_tx, second_used_websocket_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        reject_websocket_openings(&listener, seed_failures).await;

        let (mut delayed_opening, _) = listener.accept().await.unwrap();
        let opening = read_http_request(&mut delayed_opening).await;
        assert!(opening.starts_with("GET /codex/responses HTTP/1.1"));

        let (mut first_http, _) = listener.accept().await.unwrap();
        let request = read_http_request(&mut first_http).await;
        assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
        write_completed_sse_response(&mut first_http).await;
        drop(first_http);
        // The HTTP request proves the fast path already expired. Gate the
        // late failure on that fact, not on a 1s versus 800ms wall-clock race.
        delayed_opening
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        drop(delayed_opening);
        late_failure_tx.send(()).unwrap();

        let (second_stream, _) = listener.accept().await.unwrap();
        let second_is_websocket = timeout(Duration::from_secs(1), async {
            let mut prefix = [0_u8; 4];
            loop {
                let read = second_stream.peek(&mut prefix).await.unwrap();
                if read == 0 {
                    return false;
                }
                if read == prefix.len() {
                    return prefix == *b"GET ";
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second request should reach the upstream");
        if second_is_websocket {
            second_used_websocket_tx.send(true).unwrap();
            let mut websocket = accept_codex_test_websocket(second_stream).await;
            let _payload = websocket.next().await.unwrap().unwrap();
            websocket
                .send(Message::Text(
                    completed_websocket_response("resp_after_late_failure", 2, 1).into(),
                ))
                .await
                .unwrap();
        } else {
            second_used_websocket_tx.send(false).unwrap();
            let mut second_http = second_stream;
            let request = read_http_request(&mut second_http).await;
            assert!(request.starts_with("POST /codex/responses HTTP/1.1"));
            write_completed_sse_response(&mut second_http).await;
        }
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_mins(1)));
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    record_websocket_origin_failures(&backend, seed_failures, "late-failure-seed").await;

    let first = timeout(
        Duration::from_secs(10),
        backend.create_response(
            &new_chain_request("conversation-late-failure-first"),
            request_context("req_late_failure_first", Some("chatgpt-account")),
        ),
    )
    .await
    .expect("first fallback must not hang")
    .expect("first request should use HTTP after the opening budget");
    late_failure_rx.await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let second = complete_without_advancing_time(backend.create_response(
        &new_chain_request("conversation-late-failure-second"),
        request_context("req_late_failure_second", Some("chatgpt-account")),
    ))
    .await
    .expect("one degraded opening must not open the default breaker");
    let second_used_websocket = second_used_websocket_rx.await.unwrap();
    server.await.unwrap();

    assert_eq!(first.transport, CodexBackendTransport::HttpSse);
    assert!(second_used_websocket);
    assert_eq!(second.transport, CodexBackendTransport::WebSocket);
    assert!(second.body.contains("resp_after_late_failure"));
    pool.shutdown().await;
}

#[tokio::test]
async fn half_open_upstream_response_should_close_origin_breaker() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let breaker_config = WebSocketOriginBreakerConfig::default();

    let server = tokio::spawn(async move {
        reject_websocket_openings(&listener, breaker_config.failure_threshold).await;

        let (mut probe, _) = listener.accept().await.unwrap();
        let opening = read_http_request(&mut probe).await;
        assert!(opening.starts_with("GET /codex/responses HTTP/1.1"));
        probe
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();

        let (next_stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(next_stream).await;
        let _payload = websocket.next().await.unwrap().unwrap();
        websocket
            .send(Message::Text(
                completed_websocket_response("resp_after_half_open_success", 2, 1).into(),
            ))
            .await
            .unwrap();
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    record_websocket_origin_failures(
        &backend,
        breaker_config.failure_threshold,
        "half-open-response-seed",
    )
    .await;
    tokio::time::pause();
    tokio::time::advance(breaker_config.open_duration).await;
    tokio::time::resume();

    let error = backend
        .create_response(
            &new_chain_request("conversation-breaker-probe"),
            request_context("req_breaker_probe", Some("chatgpt-account")),
        )
        .await
        .expect_err("half-open account response should remain explicit");

    std::assert_matches!(
        error,
        CodexClientError::Upstream {
            status,
            transport: CodexBackendTransport::WebSocket,
            ..
        } if status == reqwest::StatusCode::UNAUTHORIZED
    );
    let response = backend
        .create_response(
            &explicit_websocket_warmup_request("conversation-after-half-open-response"),
            request_context("req_after_half_open_response", Some("chatgpt-account")),
        )
        .await
        .expect("half-open upstream response should close the origin breaker");
    server.await.unwrap();

    assert_eq!(response.transport, CodexBackendTransport::WebSocket);
    assert!(response.body.contains("resp_after_half_open_success"));
    pool.shutdown().await;
}

#[tokio::test]
async fn open_fast_path_breaker_should_allow_required_warmup_and_hot_reuse() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let threshold = WebSocketOriginBreakerConfig::default().failure_threshold;
    let server = tokio::spawn(async move {
        reject_websocket_openings(&listener, threshold).await;
        let (mut http, _) = listener.accept().await.unwrap();
        assert!(
            read_http_request(&mut http)
                .await
                .starts_with("POST /codex/responses")
        );
        write_completed_sse_response(&mut http).await;
        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(stream).await;
        for id in ["resp_required_warmup", "resp_hot_after_breaker"] {
            websocket.next().await.unwrap().unwrap();
            websocket
                .send(Message::Text(completed_websocket_response(id, 2, 1).into()))
                .await
                .unwrap();
        }
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    record_websocket_origin_failures(&backend, threshold, "required-warmup").await;
    let fallback = backend
        .create_response(
            &new_chain_request("ordinary-cold"),
            request_context("req_cold_suppressed", Some("chatgpt-account")),
        )
        .await
        .expect("open fast path selects HTTP");
    assert_eq!(fallback.transport, CodexBackendTransport::HttpSse);
    let warmup = backend
        .create_response(
            &explicit_websocket_warmup_request("required-warmup"),
            request_context("req_required_warmup", Some("chatgpt-account")),
        )
        .await
        .expect("required WS bypasses optional fast path breaker");
    assert_eq!(warmup.transport, CodexBackendTransport::WebSocket);
    let hot = backend
        .create_response(
            &new_chain_request("required-warmup"),
            request_context("req_hot_after_breaker", Some("chatgpt-account")),
        )
        .await
        .expect("hot socket remains reusable");
    assert_eq!(hot.websocket_pool_decision.unwrap().kind(), "reuse");
    server.await.unwrap();
    pool.shutdown().await;
}
