use super::precommit::stream_failure;
use super::*;
use gateway_core::error::TransientRetryPolicy;

#[tokio::test]
async fn refused_http_connection_requests_bounded_same_account_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let mut stream = provider_with_base_url(&store, base)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_connection_refused", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.replay_is_safe());
    assert!(!error.retry_is_prohibited());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountConnectionRetry {
            transport: AttemptTransport::Fallback
        })
    ));
}

pub(super) fn isolated_native_tls() -> bool {
    const CHILD: &str = "CPR_TEST_TLS_RECOVERY_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, "1")
        .env_remove(provider_openai::transport::tls::CODEX_CA_CERT_ENV)
        .env_remove(provider_openai::transport::tls::SSL_CERT_FILE_ENV)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    true
}

#[derive(Clone, Copy)]
pub(super) enum HandshakeFailure {
    #[cfg(target_os = "linux")]
    Eof,
    #[cfg(target_os = "linux")]
    Reset,
    Alert,
}

pub(super) async fn reject_handshake(mut socket: TcpStream, failure: HandshakeFailure) {
    let mut header = [0_u8; 5];
    socket.read_exact(&mut header).await.unwrap();
    assert_eq!(header[0], 22);
    let mut hello = vec![0; usize::from(u16::from_be_bytes([header[3], header[4]]))];
    socket.read_exact(&mut hello).await.unwrap();
    assert_eq!(hello[0], 1, "expected ClientHello");
    match failure {
        #[cfg(target_os = "linux")]
        HandshakeFailure::Eof => socket.shutdown().await.unwrap(),
        #[cfg(target_os = "linux")]
        HandshakeFailure::Reset => socket.set_zero_linger().unwrap(),
        HandshakeFailure::Alert => {
            socket.write_all(&[21, 3, 3, 0, 2, 2, 40]).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    }
}

async fn handshake_failure(
    failure: HandshakeFailure,
    via_proxy: bool,
) -> gateway_core::error::ProviderError {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = if via_proxy {
        store.set_outbound_proxy(
            "acct_provider_contract",
            gateway_core::account::OutboundProxy::parse(&format!("http://{addr}")).unwrap(),
        );
        "https://upstream.invalid".to_owned()
    } else {
        format!("https://localhost:{}", addr.port())
    };
    let server = tokio::spawn(async move {
        let (mut socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        if via_proxy {
            assert!(
                capture_http_request(&mut socket)
                    .await
                    .starts_with(b"CONNECT ")
            );
            socket
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
        }
        reject_handshake(socket, failure).await;
    });
    let mut stream = provider_with_base_url(&store, base)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_tls_recovery", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    error
}

#[tokio::test]
async fn handshake_alert_never_requests_recovery() {
    if isolated_native_tls() {
        return;
    }
    let error = handshake_failure(HandshakeFailure::Alert, false).await;
    #[cfg(target_os = "linux")]
    assert!(error.error_details().unwrap().contains("handshake failure"));
    assert!(error.retry_is_prohibited());
    assert!(error.pre_delivery_retry().is_none());
}

#[tokio::test]
async fn untrusted_certificate_never_requests_recovery() {
    if isolated_native_tls() {
        return;
    }
    for source_bound in [false, true] {
        check_untrusted_certificate(source_bound).await;
    }
}

async fn check_untrusted_certificate(source_bound: bool) {
    use openssl::{
        asn1::Asn1Time,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        ssl::{SslAcceptor, SslMethod},
        x509::{X509, X509NameBuilder},
    };
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "localhost").unwrap();
    let name = name.build();
    let mut certificate = X509::builder().unwrap();
    certificate.set_version(2).unwrap();
    certificate.set_subject_name(&name).unwrap();
    certificate.set_issuer_name(&name).unwrap();
    certificate.set_pubkey(&key).unwrap();
    certificate
        .set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    certificate
        .set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    certificate.sign(&key, MessageDigest::sha256()).unwrap();
    let mut acceptor = SslAcceptor::mozilla_intermediate(SslMethod::tls()).unwrap();
    acceptor.set_private_key(&key).unwrap();
    acceptor.set_certificate(&certificate.build()).unwrap();
    let acceptor = acceptor.build();
    let listener = std::net::TcpListener::bind(if source_bound {
        "[::1]:0"
    } else {
        "127.0.0.1:0"
    })
    .unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = TcpListener::from_std(listener).unwrap();
    let base = if source_bound {
        format!("https://{}", listener.local_addr().unwrap())
    } else {
        format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        )
    };
    let server = tokio::spawn(async move {
        let (socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut stream = tokio_openssl::SslStream::new(
            openssl::ssl::Ssl::new(acceptor.context()).unwrap(),
            socket,
        )
        .unwrap();
        assert!(
            timeout(
                Duration::from_secs(5),
                std::pin::Pin::new(&mut stream).accept()
            )
            .await
            .unwrap()
            .is_err()
        );
    });
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let mut provider = provider_with_base_url(&store, base);
    if source_bound {
        provider = provider.with_egress_runtime(
            crate::transport::fixed_loopback_egress(&["provider_contract"]).await,
        );
    }
    let mut stream = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_tls_certificate", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.retry_is_prohibited());
    assert!(error.pre_delivery_retry().is_none());
}

// The native TLS backend differs on macOS; this exception specifically targets
// the production Linux OpenSSL EOF, not arbitrary platform handshake errors.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_handshake_eof_is_replay_safe_and_bounded() {
    if isolated_native_tls() {
        return;
    }
    let error = handshake_failure(HandshakeFailure::Eof, false).await;
    assert!(error.error_details().unwrap().contains("unexpected EOF"));
    assert!(error.replay_is_safe());
    assert!(!error.retry_is_prohibited());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountConnectionRetry {
            transport: AttemptTransport::Fallback
        })
    ));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_handshake_reset_retries_same_account_without_excluding_the_proxy() {
    use gateway_core::error::ProxyConnectionHint;
    if isolated_native_tls() {
        return;
    }
    for via_proxy in [false, true] {
        let error = handshake_failure(HandshakeFailure::Reset, via_proxy).await;
        let diagnostic = error.diagnostic().unwrap();
        assert_eq!(diagnostic.stage(), Some("connect"));
        assert_eq!(diagnostic.code(), Some("tcp_reset"));
        assert_eq!(
            diagnostic.proxy_hint(),
            via_proxy.then_some(ProxyConnectionHint::CheckProxy)
        );
        assert!(error.unreachable_proxy().is_none());
        assert!(error.replay_is_safe());
        assert!(!error.retry_is_prohibited());
        assert!(matches!(
            error.pre_delivery_retry(),
            Some(PreDeliveryRetry::SameAccountConnectionRetry {
                transport: AttemptTransport::Fallback
            })
        ));
    }
}

fn overload_event(seconds: u32, no_more_retry: bool) -> Value {
    let mut headers =
        json!({"retry-after": seconds.to_string(), "retry-after-ms": (seconds*1000).to_string()});
    if no_more_retry {
        headers["x-retry-metadata"] = json!("NO_MORE_RETRY");
    }
    json!({
        "type": "error",
        "error": {
            "type": "service_unavailable_error",
            "code": "server_is_overloaded",
            "message": "Our servers are currently overloaded. Please try again later.",
            "headers": headers
        }
    })
}

#[tokio::test]
async fn native_overload_retry_reuses_only_the_previous_completed_response_on_the_same_socket() {
    use gateway_core::engine::execution::ClientTransport;
    use gateway_core::engine::execution::{
        ExecutionRequestMetadata, ExecutionService, StartExecution,
    };
    use gateway_core::engine::{CommitRequirement, EngineError};

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bundle = crate::admin::initialized_test_bundle(
        store,
        format!("http://{}", listener.local_addr().unwrap()),
    )
    .await;
    let service = super::selection_retry::continuation_service(bundle.core_provider());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut ws = accept_codex_test_websocket(socket).await;
        let mut rejected_at: Option<std::time::Instant> = None;
        for (id, previous) in [
            ("resp_first", None),
            ("resp_rejected", Some("resp_first")),
            ("resp_recovered", Some("resp_first")),
            ("resp_blocked", Some("resp_recovered")),
        ] {
            let message = ws.next().await.unwrap().unwrap();
            if let Some(rejected) = rejected_at.take() {
                assert!(rejected.elapsed() >= Duration::from_secs(1));
            }
            let frame: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(
                frame.get("previous_response_id"),
                previous.map(Value::from).as_ref()
            );
            let created = json!({"type":"response.created","response":{"id":id,"status":"in_progress","output":[]}});
            ws.send(Message::Text(created.to_string().into()))
                .await
                .unwrap();
            let terminal = match id {
                "resp_rejected" => {
                    rejected_at = Some(std::time::Instant::now());
                    let failure = overload_event(350, false);
                    json!({"type":"response.failed","response":{"id":id,"error":failure["error"]}})
                }
                "resp_blocked" => overload_event(350, true),
                _ => {
                    json!({"type":"response.completed","response":{"id":id,"status":"completed","output":[]}})
                }
            };
            ws.send(Message::Text(terminal.to_string().into()))
                .await
                .unwrap();
        }
        let next = timeout(Duration::from_secs(3), ws.next()).await.unwrap();
        assert!(!matches!(next, Some(Ok(Message::Text(_)))));
    });

    // 只提交客户端可见的上一轮 ID，让执行服务记录并读回 Provider 产生的续接状态
    let request = |previous: Option<&str>| {
        let mut body = json!({"model":"gpt-5.4","input":"next","store":false});
        if let Some(id) = previous {
            body["previous_response_id"] = json!(id);
        }
        let payload = ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
            .unwrap()
            .with_context(Map::from_iter([
                ("use_websocket".to_owned(), json!(true)),
                ("session_id".to_owned(), json!("overload-session")),
                (
                    "downstream_websocket_connection_id".to_owned(),
                    json!("ws_overload"),
                ),
            ]));
        StartExecution {
            client: service.authenticate("sk_openai_contract").unwrap(),
            public_model: PublicModelId::new("gpt-5.4").unwrap(),
            operation: Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            metadata: ExecutionRequestMetadata {
                protocol: "openai".to_owned(),
                endpoint: "/v1/responses".to_owned(),
                transport: ClientTransport::WebSocket,
                stream: true,
                client_ip: None,
                user_agent: None,
                previous_response_id: previous.map(PreviousResponseId::new),
            },
        }
    };
    for (previous, expected) in [(None, "resp_first"), (Some("resp_first"), "resp_recovered")] {
        let mut session = service.start(request(previous)).await.unwrap().session;
        let mut completed = Vec::new();
        while let Some(batch) = session.next_event().await.unwrap() {
            if batch.commit_requirement() == CommitRequirement::CommitBeforeDelivery {
                session.commit_downstream(Some(200)).await.unwrap();
            }
            for event in batch.into_provider_events() {
                if let Some(wire) = event.wire_event() {
                    assert!(!matches!(
                        wire.event_type(),
                        Some("response.failed" | "error")
                    ));
                }
                for fact in event.canonical_facts() {
                    if let GatewayEvent::Completed(meta) = fact {
                        completed.push(meta.response_id().to_owned());
                    }
                }
            }
        }
        assert_eq!(completed, [expected]);
        for header in session.response_headers() {
            assert!(!header.name().eq_ignore_ascii_case("retry-after"));
            assert!(!header.name().eq_ignore_ascii_case("retry-after-ms"));
        }
    }
    let mut session = service
        .start(request(Some("resp_recovered")))
        .await
        .unwrap()
        .session;
    let Err(EngineError::Provider(error)) = session.collect_uncommitted().await else {
        panic!("expected NO_MORE_RETRY to stop recovery");
    };
    assert_eq!(error.retry_after(), Some(Duration::from_secs(350)));
    assert!(error.same_account_retry_blocked());
    assert_eq!(
        error.continuation_recovery_disposition(),
        Some(ContinuationRecoveryDisposition::ClientReplayRequired)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn upstream_no_more_retry_blocks_same_account_recovery_for_a_short_retry_after() {
    for (name, websocket, status, body, content_type, blocked, policy, kind) in [
        (
            "sse-capacity",
            false,
            200,
            format!("event: error\ndata: {}\n\n", overload_event(30, true)),
            "text/event-stream",
            true,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
        (
            "sse-capacity-without-signal",
            false,
            200,
            format!("event: error\ndata: {}\n\n", overload_event(30, false)),
            "text/event-stream",
            false,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
        (
            "http-server-error",
            false,
            503,
            json!({"error":{"code":"server_error","type":"server_error","message":"retry later","headers":{"x-retry-metadata":"NO_MORE_RETRY","retry-after":"30"}}}).to_string(),
            "application/json",
            true,
            TransientRetryPolicy::RetryThenReturnError,
            ProviderErrorKind::Unavailable,
        ),
        (
            "websocket-capacity",
            true,
            503,
            json!({"error":{"code":"server_is_overloaded","type":"server_error","message":"Selected model is at capacity. Please try a different model.","headers":{"x-retry-metadata":"NO_MORE_RETRY","retry-after":"30"}}}).to_string(),
            "application/json",
            true,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let server = MockServer::start().await;
        let mut response = ResponseTemplate::new(status).insert_header("content-type", content_type);
        if status != 200 {
            response = response.insert_header("retry-after", "30");
        }
        Mock::given(method(if websocket { "GET" } else { "POST" }))
            .and(path("/codex/responses"))
            .respond_with(response.set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;
        let operation = if websocket {
            generate_operation()
        } else {
            http_generate_operation()
        };
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", operation),
                context("req_no_more_retry", CancellationToken::new()),
            )
            .await
            .unwrap();
        let (_, error) = stream_failure(&mut stream).await;
        assert_eq!(error.kind(), kind, "{name}");
        assert_eq!(error.same_account_retry_blocked(), blocked, "{name}");
        assert!(!error.retry_is_prohibited(), "{name}");
        assert_eq!(error.retry_after(), Some(Duration::from_secs(30)), "{name}");
        assert!(
            matches!(
                error.pre_delivery_retry(),
                Some(PreDeliveryRetry::SameAccountTransientRetry {
                    policy: actual,
                    ..
                }) if actual == policy
            ),
            "{name} preserved the exhaustion policy: {:?}",
            error.pre_delivery_retry()
        );
        server.verify().await;
    }
}

#[tokio::test]
async fn history_rejection_replays_only_automatic_continuation_before_output() {
    use gateway_core::engine::execution::{
        ClientTransport, DefaultExecutionService, ExecutionRequestMetadata, ExecutionService,
        StartExecution,
    };
    use gateway_core::engine::{CommitRequirement, EngineError};
    use tokio_tungstenite::WebSocketStream;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Case {
        Bare,
        Prelude,
        Parallel,
        Repeated,
        Explicit,
        Output,
        UnknownEvent,
        OtherParam,
        OtherCode,
        OtherStatus,
        NoMoreRetry,
    }

    async fn send(ws: &mut WebSocketStream<TcpStream>, event: Value) {
        ws.send(Message::Text(event.to_string().into()))
            .await
            .unwrap();
    }

    async fn receive(ws: &mut WebSocketStream<TcpStream>, previous: Option<&str>) -> Value {
        let message = ws.next().await.unwrap().unwrap();
        let frame: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        assert_eq!(
            frame.get("previous_response_id"),
            previous.map(Value::from).as_ref()
        );
        frame
    }

    async fn complete(ws: &mut WebSocketStream<TcpStream>, id: &str, output: Value) {
        send(ws, json!({"type":"response.created","response":{"id":id,"status":"in_progress","output":[]}})).await;
        send(ws, json!({"type":"response.completed","response":{"id":id,"status":"completed","output":output}})).await;
    }

    async fn run(
        service: &DefaultExecutionService,
        input: Value,
        explicit: bool,
    ) -> (Vec<String>, Result<String, EngineError>) {
        let mut body = json!({"model":"gpt-5.4","stream":true,"store":false,"input":input,"extra_field":{"keep":true}});
        if explicit {
            body["previous_response_id"] = json!("resp_seed");
        }
        let payload = ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
            .unwrap()
            .with_context(Map::from_iter([(
                "session_id".to_owned(),
                json!("history-session"),
            )]));
        let request = StartExecution {
            client: service.authenticate("sk_openai_contract").unwrap(),
            public_model: PublicModelId::new("gpt-5.4").unwrap(),
            operation: Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            metadata: ExecutionRequestMetadata {
                protocol: "openai".to_owned(),
                endpoint: "/v1/responses".to_owned(),
                transport: ClientTransport::HttpSse,
                stream: true,
                client_ip: None,
                user_agent: None,
                previous_response_id: explicit.then(|| PreviousResponseId::new("resp_seed")),
            },
        };
        let mut session = service.start(request).await.unwrap().session;
        let mut visible = Vec::new();
        let mut completed = None;
        loop {
            let batch = match session.next_event().await {
                Ok(Some(batch)) => batch,
                Ok(None) => return (visible, Ok(completed.unwrap())),
                Err(error) => return (visible, Err(error)),
            };
            if batch.commit_requirement() == CommitRequirement::CommitBeforeDelivery {
                session.commit_downstream(Some(200)).await.unwrap();
            }
            for event in batch.into_provider_events() {
                if let Some(name) = event.wire_event().and_then(|wire| wire.event_type()) {
                    visible.push(name.to_owned());
                }
                for fact in event.canonical_facts() {
                    if let GatewayEvent::Completed(meta) = fact {
                        assert!(completed.replace(meta.response_id().to_owned()).is_none());
                    }
                }
            }
        }
    }

    for case in [
        Case::Bare,
        Case::Prelude,
        Case::Parallel,
        Case::Repeated,
        Case::Explicit,
        Case::Output,
        Case::UnknownEvent,
        Case::OtherParam,
        Case::OtherCode,
        Case::OtherStatus,
        Case::NoMoreRetry,
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = crate::admin::initialized_test_bundle(
            store,
            format!("http://{}", listener.local_addr().unwrap()),
        )
        .await;
        let service = super::selection_retry::continuation_service(provider.core_provider());
        let first = json!({"role":"user","content":"one"});
        let assistant = json!({"type":"message","id":"msg_first","role":"assistant","status":"completed","content":[{"type":"output_text","text":"ok"}]});
        let next = json!({"role":"user","content":"two"});
        let last = json!({"role":"user","content":"three"});
        let full = json!([first, assistant, next]);
        let success = matches!(case, Case::Bare | Case::Prelude | Case::Parallel);
        let mut failure = json!({"type":"error","status":400,"error":{
            "code":"unsupported_persisted_item_context","type":"invalid_request_error",
            "param":"previous_response_id","message":"Cannot replay this history"
        }});
        match case {
            Case::OtherParam => failure["error"]["param"] = json!("input"),
            Case::OtherCode => failure["error"]["code"] = json!("invalid_value"),
            Case::OtherStatus => failure["status"] = json!(422),
            Case::NoMoreRetry => {
                failure["error"]["headers"] = json!({"x-retry-metadata":"NO_MORE_RETRY"})
            }
            _ => {}
        }
        let upstream = async {
            let mut ws = accept_codex_test_websocket(listener.accept().await.unwrap().0).await;
            receive(&mut ws, None).await;
            // 并发请求留下另一条前缀也匹配的空闲连接，恢复时不能再次缩短输入
            let _branch = if case == Case::Parallel {
                let mut other =
                    accept_codex_test_websocket(listener.accept().await.unwrap().0).await;
                receive(&mut other, None).await;
                complete(&mut other, "resp_branch", json!([])).await;
                Some(other)
            } else {
                None
            };
            complete(&mut ws, "resp_seed", json!([assistant])).await;
            assert_eq!(
                receive(&mut ws, Some("resp_seed")).await["input"],
                json!([next])
            );
            if matches!(case, Case::Prelude | Case::Output | Case::UnknownEvent) {
                send(&mut ws, json!({"type":"response.created","response":{"id":"resp_rejected","status":"in_progress","output":[]}})).await;
            }
            if case == Case::Output {
                send(&mut ws, json!({"type":"response.output_text.delta","response_id":"resp_rejected","item_id":"msg_partial","output_index":0,"content_index":0,"delta":"partial"})).await;
            } else if case == Case::UnknownEvent {
                send(
                    &mut ws,
                    json!({"type":"response.future","response_id":"resp_rejected"}),
                )
                .await;
            }
            send(&mut ws, failure.clone()).await;
            if success || case == Case::Repeated {
                let mut fresh =
                    accept_codex_test_websocket(listener.accept().await.unwrap().0).await;
                let replay = receive(&mut fresh, None).await;
                assert_eq!(replay["input"], full);
                assert_eq!(replay["extra_field"], json!({"keep":true}));
                if case == Case::Repeated {
                    send(&mut fresh, failure.clone()).await;
                    return;
                }
                complete(&mut fresh, "resp_replayed", json!([])).await;
                assert_eq!(
                    receive(&mut fresh, Some("resp_replayed")).await["input"],
                    json!([last])
                );
                complete(&mut fresh, "resp_next", json!([])).await;
            }
        };
        let client = async {
            let seed = run(&service, json!([first]), false);
            if case == Case::Parallel {
                let (a, b) = tokio::join!(seed, run(&service, json!([first]), false));
                let mut ids = [a.1.unwrap(), b.1.unwrap()];
                ids.sort();
                assert_eq!(ids, ["resp_branch", "resp_seed"]);
            } else {
                assert_eq!(seed.await.1.unwrap(), "resp_seed");
            }
            let explicit = case == Case::Explicit;
            let input = if explicit {
                json!([next])
            } else {
                full.clone()
            };
            let (visible, result) = run(&service, input, explicit).await;
            if success {
                assert_eq!(result.unwrap(), "resp_replayed");
                assert!(
                    !visible
                        .iter()
                        .any(|name| matches!(name.as_str(), "error" | "response.failed"))
                );
                let third = json!([first, assistant, next, last]);
                assert_eq!(run(&service, third, false).await.1.unwrap(), "resp_next");
            } else {
                let Err(EngineError::Provider(error)) = result else {
                    panic!("expected original error for {case:?} with {visible:?}");
                };
                // NewCPR 的 upstream_code 仅存可持久化的闭集；原始字段与客户端交付分别核对。
                let expected = failure["error"]["code"].as_str().unwrap();
                assert_eq!(
                    error.upstream_failure_fields().unwrap().code.as_deref(),
                    Some(expected),
                    "{case:?}"
                );
                assert_eq!(
                    error.client_visible_upstream_error().unwrap().code(),
                    Some(expected),
                    "{case:?}"
                );
                if matches!(
                    case,
                    Case::Repeated | Case::OtherParam | Case::OtherCode | Case::NoMoreRetry
                ) {
                    let response = error.client_visible_upstream_response().unwrap();
                    assert_eq!(response.status(), 400);
                    assert_eq!(
                        serde_json::from_slice::<Value>(response.body()).unwrap()["error"],
                        failure["error"]
                    );
                }
                assert!(error.retry_is_prohibited());
                if case == Case::Output {
                    assert!(
                        visible
                            .iter()
                            .any(|name| name == "response.output_text.delta")
                    );
                }
            }
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(upstream, client)
        })
        .await
        .unwrap_or_else(|_| panic!("unexpected request sequence for {case:?}"));
    }
}
