//! 验证 Responses 的 HTTP 连接复用、压缩请求传输选择与 WS 连接约束

use super::*;
use crate::transport::read_http_request_with_body;

async fn receive_completed(provider: Arc<CodexProvider>, id: &str) {
    let mut stream = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            context(id, CancellationToken::new()),
        )
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        if event
            .canonical_facts()
            .iter()
            .any(|fact| matches!(fact, GatewayEvent::Completed(_)))
        {
            assert_eq!(
                event.wire_event().unwrap().data()["x_extension"],
                "preserved"
            );
            return;
        }
    }
    panic!("missing completed response");
}

async fn chunked_upstream() -> (
    Arc<CodexProvider>,
    Arc<CodexCredentialQuotaService>,
    TcpListener,
) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        format!("http://{}", listener.local_addr().unwrap()),
        Arc::new(TestLeaseCoordinator::default()),
        0,
    );
    (Arc::new(provider), quota, listener)
}

async fn start_chunked_completion(socket: &mut TcpStream, encoding: Option<&str>) -> String {
    let request = read_http_request_with_body(socket).await;
    assert!(request.starts_with(b"POST /codex/responses HTTP/1.1"));
    let headers = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: text/event-stream\r\n",
        "Transfer-Encoding: chunked\r\n",
    );
    socket.write_all(headers.as_bytes()).await.unwrap();
    if let Some(encoding) = encoding {
        socket
            .write_all(format!("Content-Encoding: {encoding}\r\n").as_bytes())
            .await
            .unwrap();
    }
    socket.write_all(b"\r\n").await.unwrap();
    let response =
        json!({"id":"resp_chunked", "model":"gpt-5.4", "status":"completed", "output":[]});
    let created =
        json!({"type":"response.created","response":{"id":"resp_chunked","model":"gpt-5.4"}});
    let completed =
        json!({"type":"response.completed","response":response,"x_extension":"preserved"});
    format!("data: {created}\n\ndata: {completed}\n\n")
}

async fn write_chunked_completion(socket: &mut TcpStream) {
    let body = start_chunked_completion(socket, None).await;
    write_http_chunk(socket, &body).await;
}

async fn accept_chunked_response(listener: &TcpListener) -> TcpStream {
    let (mut socket, _) = listener.accept().await.unwrap();
    socket.set_nodelay(true).unwrap();
    write_chunked_completion(&mut socket).await;
    socket
}

async fn completed_before_final_chunk() -> (Arc<CodexProvider>, TcpListener, TcpStream) {
    let (provider, _, listener) = chunked_upstream().await;
    // 先交付完成事件并释放消费端，随后上游才会写入结束块
    let ((), socket) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            receive_completed(provider.clone(), "req_first"),
            accept_chunked_response(&listener)
        )
    })
    .await
    .unwrap();
    (provider, listener, socket)
}

async fn assert_reused(provider: Arc<CodexProvider>, listener: TcpListener, mut socket: TcpStream) {
    let upstream = async {
        tokio::select! {
            () = write_chunked_completion(&mut socket) => {},
            _ = listener.accept() => panic!("second request opened a new connection"),
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(receive_completed(provider, "req_second"), upstream);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chunked_responses_reuse_http_connection_after_a_late_split_done() {
    let (provider, listener, mut socket) = completed_before_final_chunk().await;
    write_http_chunk(&mut socket, "data: [DO").await;
    write_http_chunk(&mut socket, "NE]\r\n\r\n").await;
    socket.write_all(b"0\r\n\r\n").await.unwrap();
    // 让 HTTP 驱动读到 EOF 并将连接放回空闲池
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_reused(provider, listener, socket).await;
}

#[tokio::test]
async fn compressed_sse_delivers_before_the_footer_and_reuses_the_connection() {
    for encoding in ["gzip", "zstd"] {
        let (provider, _, listener) = chunked_upstream().await;
        let upstream = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.set_nodelay(true).unwrap();
            let body = start_chunked_completion(&mut socket, Some(encoding)).await;
            // 只送出 flush 的数据，等调用方收到终态后才发送压缩尾部和结束块
            let (bytes, split) = if encoding == "gzip" {
                let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
                encoder.write_all(body.as_bytes()).unwrap();
                encoder.flush().unwrap();
                let split = encoder.get_ref().len();
                (encoder.finish().unwrap(), split)
            } else {
                let mut encoder = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
                encoder.write_all(body.as_bytes()).unwrap();
                encoder.flush().unwrap();
                let split = encoder.get_ref().len();
                (encoder.finish().unwrap(), split)
            };
            write_http_chunk_bytes(&mut socket, &bytes[..split]).await;
            (socket, bytes, split)
        };
        let ((), (mut socket, bytes, split)) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                receive_completed(provider.clone(), "req_compressed"),
                upstream
            )
        })
        .await
        .expect("SSE must not wait for the compression footer");
        assert!(bytes.len() > split);
        write_http_chunk_bytes(&mut socket, &bytes[split..]).await;
        socket.write_all(b"0\r\n\r\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_reused(provider, listener, socket).await;
    }
}

#[tokio::test]
async fn generation_reuses_warmup_connection_after_a_late_final_chunk() {
    let (provider, quota, listener) = chunked_upstream().await;
    let upstream = async {
        let mut socket = accept_chunked_response(&listener).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        socket.write_all(b"0\r\n\r\n").await.unwrap();
        socket
    };
    let (summary, socket) = timeout(Duration::from_secs(5), async {
        tokio::join!(quota.execute_warmup("gpt-5.4"), upstream)
    })
    .await
    .unwrap();
    assert_eq!(summary.unwrap().warmed_up, 1);
    assert_reused(provider, listener, socket).await;
}

#[tokio::test]
async fn stalled_final_chunk_releases_the_http_connection() {
    let (_provider, _listener, mut socket) = completed_before_final_chunk().await;
    let mut byte = [0];
    let read = timeout(Duration::from_secs(1), socket.read(&mut byte))
        .await
        .expect("bounded wait for final chunk");
    assert_eq!(read.unwrap(), 0);
}

#[tokio::test]
async fn excess_tail_across_chunks_closes_before_the_final_chunk_timeout() {
    let (_provider, _listener, mut socket) = completed_before_final_chunk().await;
    socket
        .write_all(b"9\r\ndata: [DO\r\n8\r\nNE]\r\n\r\n!\r\n")
        .await
        .unwrap();
    let mut byte = [0];
    let read = timeout(Duration::from_millis(75), socket.read(&mut byte))
        .await
        .expect("oversized tail should stop reading immediately");
    // 超限后关闭时，若内核还有未读的分块边界，服务端会收到 RST
    match read {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("expected a closed connection, got {other:?}"),
    }
}

#[tokio::test]
async fn downstream_client_markers_preserve_instruction_content_with_empty_country() {
    let original = "You are Grok released by xAI.\nKeep tool names and examples.";
    for content in [
        json!(original),
        json!([
            {"type": "input_text", "text": original, "future": "keep"},
            {"type": "input_text", "text": "Keep the second block."}
        ]),
    ] {
        let body = json!({
            "model": "gpt-5.4", "store": false, "stream": true,
            "instructions": original,
            "input": [
                {"type": "message", "role": "developer", "content": content},
                {"type": "message", "role": "user", "content": original}
            ],
            "tools": [{"type": "function", "name": "echo", "description": original}]
        });
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                format!(
                    "event: response.created\ndata: {}\n\n{CAPTURE_COMPLETED_SSE}",
                    json!({"type":"response.created","response":{"id":"resp_scope_capture","model":"gpt-5.4","status":"in_progress","output":[]}})
                ),
                "text/event-stream",
            ))
            .expect(1)
            .mount(&server)
            .await;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(request(
                        body.clone(),
                        Map::from_iter([
                            ("use_websocket".to_owned(), json!(false)),
                            (
                                "opaque_request_headers".to_owned(),
                                json!([["X-Grok-Model-Override", STANDARD.encode(b"test")]]),
                            ),
                        ]),
                    )),
                ),
                context("req_client_body", CancellationToken::new()),
            )
            .await
            .expect("request preparation");
        let mut completed = 0;
        while let Some(event) = stream.next().await {
            completed += usize::from(
                event
                    .expect("successful upstream completion")
                    .wire_event()
                    .is_some_and(|wire| wire.data()["type"] == "response.completed"),
            );
        }
        assert_eq!(completed, 1);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "client markers must not cause a retry");
        let mut sent = captured_request_body(&requests[0]);
        // 账号绑定的身份元数据由独立合同验证；此处对比完整业务正文。
        sent.as_object_mut().unwrap().remove("client_metadata");
        let mut expected = body;
        expected["request_country"] = Value::Null;
        assert_eq!(sent, expected);
    }
}

fn compaction_body() -> Value {
    json!({
        "model": "gpt-5.4", "stream": true, "store": false,
        "input": [{"role": "user", "content": "Summarize this conversation."}]
    })
}

fn request(body: Value, protocol_context: Map<String, Value>) -> GenerateRequest {
    GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
            .unwrap()
            .with_context(protocol_context),
    )
}

#[tokio::test]
async fn http_compaction_preserves_http_on_automatic_and_explicit_routes() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .and(header("x-codex-turn-state", "compaction-routing-token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
        )
        .expect(4)
        .mount(&upstream)
        .await;

    for case in ["header", "metadata", "trigger", "explicit_http"] {
        let mut body = compaction_body();
        let mut protocol_context =
            Map::from_iter([("turn_state".to_owned(), json!("compaction-routing-token"))]);
        let turn_metadata = json!({"request_kind": "compaction"}).to_string();
        match case {
            "header" => {
                protocol_context.insert("turn_metadata".to_owned(), json!(turn_metadata));
            }
            "metadata" => {
                body["client_metadata"] = json!({"x-codex-turn-metadata": turn_metadata});
            }
            _ => {
                body["input"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type": "compaction_trigger"}));
                if case == "explicit_http" {
                    protocol_context.insert("use_websocket".to_owned(), json!(false));
                }
            }
        }
        let provider = provider_with_base_url(&store, upstream.uri());
        timeout(Duration::from_secs(10), async {
            let mut stream = provider
                .execute(
                    planned_request(
                        "openai",
                        Operation::Generate(request(body, protocol_context)),
                    ),
                    context("req_compaction_http", CancellationToken::new()),
                )
                .await
                .unwrap();
            assert_eq!(stream.metadata().transport().as_str(), "http_sse", "{case}");
            let mut completed = false;
            while let Some(event) = stream.next().await {
                completed |= event
                    .unwrap()
                    .wire_event()
                    .is_some_and(|wire| wire.data()["type"] == "response.completed");
            }
            assert!(
                completed,
                "{case}: HTTP compaction must deliver a terminal event"
            );
        })
        .await
        .expect("HTTP compaction completes");
    }
    assert_eq!(
        upstream.received_requests().await.unwrap().len(),
        4,
        "no WS opening or replay"
    );
    upstream.verify().await;
}

#[tokio::test]
async fn compaction_preserves_websocket_requirements_and_explicit_preference() {
    for case in [
        "explicit_ws",
        "ws_frame",
        "ws_connection",
        "ws_chain",
        "warmup",
        "ordinary_turn",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_codex_test_websocket(socket).await;
            let message = socket.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            socket.send(Message::text(json!({
                "type": "response.completed",
                "response": {"id": "resp_compaction", "model": "gpt-5.4", "status": "completed", "output": []}
            }).to_string())).await.unwrap();
            request
        });
        let mut body = compaction_body();
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "compaction_trigger"}));
        let mut protocol_context = Map::new();
        match case {
            "explicit_ws" => {
                protocol_context.insert("use_websocket".to_owned(), json!(true));
            }
            "ws_frame" => {
                body["store"] = json!(true);
                protocol_context.insert("websocket_frame".to_owned(), json!(true));
            }
            "ws_connection" | "ws_chain" => {
                body["store"] = json!(case == "ws_connection");
                protocol_context.insert(
                    "downstream_websocket_connection_id".to_owned(),
                    json!("client-compaction-ws"),
                );
            }
            "warmup" => {
                body["generate"] = json!(false);
            }
            "ordinary_turn" => {
                // 历史中的压缩结果不是本次压缩触发，普通请求继续使用账号的 WS 优先策略
                body["input"] = json!([{"type": "compaction", "encrypted_content": "prior-compaction"},
                    {"role": "user", "content": "Continue."}]);
            }
            _ => unreachable!(),
        }
        // 测试 Provider 未安装会话身份服务，显式提供本地会话以满足 WS 连接池约束
        let request = request(body.clone(), protocol_context).with_provider_session_state(
            ProviderSessionState::new(
                "openai",
                Map::from_iter([
                    ("account_id".to_owned(), json!("acct_provider_contract")),
                    (
                        "conversation_id".to_owned(),
                        json!("compaction-transport-session"),
                    ),
                    ("continuation_scope".to_owned(), json!("persisted")),
                ]),
            )
            .unwrap(),
        );
        let provider = provider_with_base_url(&store, base_url);
        timeout(Duration::from_secs(10), async {
            let mut stream = provider
                .execute(
                    planned_request("openai", Operation::Generate(request)),
                    context("req_compaction_ws", CancellationToken::new()),
                )
                .await
                .unwrap();
            assert_eq!(
                stream.metadata().transport().as_str(),
                "websocket",
                "{case}"
            );
            while let Some(event) = stream.next().await {
                event.unwrap_or_else(|error| panic!("{case}: {error:?}"));
            }
            let request = server.await.unwrap();
            assert_eq!(request["type"], "response.create", "{case}");
            assert_eq!(request["input"], body["input"], "{case}");
        })
        .await
        .expect("WS request completes");
    }
}

#[tokio::test]
async fn http_routing_settings_override_and_clear_stale_request_profile() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!(
                "event: response.created\ndata: {}\n\n{CAPTURE_COMPLETED_SSE}",
                json!({"type":"response.created","response":{"id":"resp_scope_capture","model":"gpt-5.4","status":"in_progress","output":[]}})
            ),
            "text/event-stream",
        ))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider_with_base_url(&store, server.uri());
    let profile = provider.resolve_request_profile().unwrap().unwrap();
    let mut stale_profile = CodexWireProfileState::from_request_snapshot(&profile)
        .unwrap()
        .snapshot();
    stale_profile.residency = Some("stale-region".to_owned());
    stale_profile.account_routing_override = Some("stale-route".to_owned());
    let stale_profile = CodexWireProfileState::new(stale_profile)
        .request_snapshot()
        .unwrap();
    let decoded_profile = CodexWireProfileState::from_request_snapshot(&stale_profile)
        .unwrap()
        .snapshot();
    assert_eq!(decoded_profile.residency.as_deref(), Some("stale-region"));
    assert_eq!(
        decoded_profile.account_routing_override.as_deref(),
        Some("stale-route")
    );
    for (index, settings) in [
        gateway_core::settings::OpenAiRequestSettings {
            residency: Some("us".into()),
            account_routing_override: Some("us_cr".into()),
            ..Default::default()
        },
        gateway_core::settings::OpenAiRequestSettings::default(),
    ]
    .into_iter()
    .enumerate()
    {
        let context = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new(format!("req_http_routing_{index}")).unwrap(),
                ClientApiKeyId::new("key_openai_contract").unwrap(),
            )
            .with_openai_request_settings(settings)
            .with_request_profile(Some(Arc::new(stale_profile.clone()))),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            account_policy(),
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        );
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(request(
                        compaction_body(),
                        Map::from_iter([("use_websocket".into(), json!(false))]),
                    )),
                ),
                context,
            )
            .await
            .unwrap();
        let mut completed = 0;
        while let Some(event) = stream.next().await {
            completed += usize::from(
                event
                    .unwrap()
                    .wire_event()
                    .is_some_and(|wire| wire.data()["type"] == "response.completed"),
            );
        }
        assert_eq!(completed, 1);
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].headers["x-openai-internal-codex-residency"],
        "us"
    );
    assert_eq!(
        requests[0].headers["x-openai-account-routing-override"],
        "us_cr"
    );
    for header in [
        "x-openai-internal-codex-residency",
        "x-openai-account-routing-override",
    ] {
        assert!(!requests[1].headers.contains_key(header));
    }
}

#[tokio::test]
async fn websocket_handshake_uses_current_request_settings_without_rebuilding_provider() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut observed = Vec::new();
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut headers = None;
            let mut socket =
                crate::transport::accept_codex_test_websocket_with(socket, |request, _| {
                    headers = Some(request.headers().clone());
                })
                .await;
            socket.next().await.unwrap().unwrap();
            socket.send(Message::text(json!({"type":"response.completed","response":{"id":"resp_settings","model":"gpt-5.4","status":"completed","output":[]}}).to_string())).await.unwrap();
            observed.push(headers.unwrap());
            socket.close(None).await.unwrap();
        }
        observed
    });
    let provider = provider_with_base_url(&store, base_url);
    for (residency, routing) in [(Some("fixture-region"), Some("us_cr")), (None, None)] {
        let settings = gateway_core::settings::OpenAiRequestSettings {
            residency: residency.map(str::to_owned),
            account_routing_override: routing.map(str::to_owned),
            ..Default::default()
        };
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(request(
                        compaction_body(),
                        Map::from_iter([("use_websocket".into(), json!(true))]),
                    )),
                ),
                context_with_request_settings("req_online_ws_settings", settings),
            )
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
    }
    let observed = server.await.unwrap();
    assert_eq!(
        observed[0]["x-openai-internal-codex-residency"],
        "fixture-region"
    );
    assert_eq!(observed[0]["x-openai-account-routing-override"], "us_cr");
    assert!(!observed[1].contains_key("x-openai-internal-codex-residency"));
    assert!(!observed[1].contains_key("x-openai-account-routing-override"));
}
