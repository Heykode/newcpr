//! HTTP 全量历史在池化 WS 上的连续增量、分支与身份隔离

use super::*;

#[tokio::test]
async fn http_history_follows_completed_output_on_its_own_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tool = json!({"type":"function_call","id":"fc","status":"completed","name":"lookup","call_id":"c","arguments":"{}"});
    let message = json!({"type":"message","id":"msg","role":"assistant","content":[{"type":"output_text","text":"ok","annotations":[],"logprobs":[]}]});
    let reasoning =
        json!({"type":"reasoning","id":"rs","encrypted_content":"ciphertext","summary":[]});
    let (frames, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn({
        let mut tool = tool.clone();
        tool["metadata"] = json!({"turn_id":"turn"});
        tool["internal_chat_message_metadata_passthrough"] = json!({"turn_id":"turn"});
        let mut message = message.clone();
        message["metadata"] = json!({"turn_id":"turn"});
        let mut reasoning = reasoning.clone();
        reasoning["content"] = json!([]);
        async move {
            // 本地按下游 Key 隔离物理连接；更换 Key 或会话都从全量重新开始
            for turns in [0..5, 5..6, 6..16] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ws = accept_codex_test_websocket(socket).await;
                for turn in turns {
                    let frame = ws.next().await.unwrap().unwrap().into_text().unwrap();
                    frames
                        .send(serde_json::from_str::<Value>(&frame).unwrap())
                        .unwrap();
                    let output = if turn == 0 {
                        for (index, item) in [&reasoning, &tool].into_iter().enumerate() {
                            for event in ["response.output_item.added", "response.output_item.done"]
                            {
                                let event = json!({"type":event,"item":item,"output_index":index});
                                ws.send(Message::Text(event.to_string().into()))
                                    .await
                                    .unwrap();
                            }
                        }
                        json!([])
                    } else if turn == 14 {
                        json!([])
                    } else {
                        json!([message])
                    };
                    if turn == 6 {
                        // 终态只列出一项，但先前已开始两项，下一轮须重新建立基线
                        for index in 0..2 {
                            let added = json!({"type":"response.output_item.added","output_index":index,"item":message});
                            ws.send(Message::Text(added.to_string().into()))
                                .await
                                .unwrap();
                        }
                    }
                    let terminal = json!({"type":"response.completed","response":{
                        "id":format!("resp_{turn}"),"output":output
                    }});
                    ws.send(Message::Text(terminal.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        }
    });
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::new(CodexWebSocketPool::default()));

    let mut history = vec![json!({"role":"user","content":"start"})];
    for turn in 0..16 {
        let next = json!({"role":"user","content":format!("turn {turn}")});
        match turn {
            0 => {}
            1 => {
                history.push(reasoning.clone());
                history.push(tool.clone());
                history.push(json!({"type":"function_call_output","call_id":"c","output":"found",
                    "internal_chat_message_metadata_passthrough":{"turn_id":"one","executed_tool_calls":[
                        {"name":"lookup","arguments":{},"tool_result_metadata":{"revision":1}}
                    ]}
                }));
            }
            _ => {
                let mut replay = message.clone();
                match turn {
                    // 采样输出可带回服务端元数据，正文变化则属于历史分支
                    9 => replay["metadata"] = json!({"turn_id":"turn"}),
                    10 => replay["metadata"] = json!({"turn_id":"edited"}),
                    11 => replay["content"][0]["text"] = json!("edited"),
                    _ => {}
                }
                if turn != 15 {
                    history.push(replay);
                }
                if turn != 12 {
                    history.push(next);
                }
            }
        }
        if turn == 2 {
            history[3]["internal_chat_message_metadata_passthrough"]["turn_id"] = json!("two");
        }
        if turn == 13 {
            history[3]["internal_chat_message_metadata_passthrough"]["executed_tool_calls"][0]["tool_result_metadata"]
                ["revision"] = json!(2);
        }
        if turn == 3 {
            history[0]["content"] = json!("edited");
        }
        let instructions = if turn < 4 { "original" } else { "changed" };
        let mut input = history.clone();
        input[0]["prompt_cache_breakpoint"] = json!({"type":"auto"});
        if turn >= 1 {
            input[3]["prompt_cache_breakpoint"] = json!({"type":"auto"});
        }
        let mut body = codex_request_body("model", instructions, input);
        body.insert("client_extension".into(), json!(turn));
        if turn >= 14 {
            body.insert("tools".into(), json!([{"type":"function","name":"other"}]));
        }
        let mut request = CodexResponsesRequest::from_body(body);
        request.client_api_key_id = Some(if turn < 5 { "key-a" } else { "key-b" }.into());
        request.local_conversation_id = Some(if turn < 6 { "session" } else { "other" }.into());
        let original = serde_json::to_vec(request.body()).unwrap();
        let trace = gateway_core::diagnostics::TraceContext::new("req");
        let response = backend
            .create_response_stream_with_pool_account(
                &mut request,
                request_context("req", Some("acct")).with_trace(&trace),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_vec(request.body()).unwrap(),
            original,
            "transport must preserve full input"
        );
        collect_backend_response(response, Instant::now())
            .await
            .unwrap();
        let sent = seen.recv().await.unwrap();
        let snapshot = trace.snapshot().unwrap();
        let outbound = &snapshot["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "provider.request.outbound")
            .unwrap()["data"];
        assert_eq!(
            outbound["input"]["items"],
            sent["input"].as_array().unwrap().len(),
            "turn {turn}"
        );
        if matches!(turn, 1 | 2 | 4 | 8 | 9 | 10 | 12 | 15) {
            assert_eq!(sent["previous_response_id"], format!("resp_{}", turn - 1));
            let delta = if turn == 12 {
                json!([])
            } else {
                json!([history.last().unwrap()])
            };
            assert_eq!(sent["input"], delta, "turn {turn}");
            assert_eq!(outbound["hasPreviousResponse"], true);
            assert_eq!(outbound["input"]["reasoningItems"], 0);
            assert_eq!(
                outbound["input"].get("firstReasoningIndex"),
                Some(&Value::Null)
            );
        } else {
            assert!(sent.get("previous_response_id").is_none(), "turn {turn}");
            assert_eq!(sent["input"], json!(history));
            assert_eq!(outbound["hasPreviousResponse"], false);
            if turn > 0 {
                assert_eq!(outbound["input"]["reasoningItems"], 1);
                assert_eq!(outbound["input"]["firstReasoningIndex"], 1);
            }
        }
    }
    server.await.unwrap();
}

#[tokio::test]
async fn parallel_http_histories_reuse_their_own_websockets_after_both_return() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (started, busy) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut first = accept_codex_test_websocket(socket).await;
        let _ = first.next().await.unwrap().unwrap();
        started.send(()).unwrap();
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = [0; 1];
        socket.peek(&mut head).await.unwrap();
        if head == *b"P" {
            let _ = read_http_request(&mut socket).await;
            write_completed_sse_response(&mut socket).await;
            return;
        }
        let mut second = accept_codex_test_websocket(socket).await;
        let frame = second.next().await.unwrap().unwrap().into_text().unwrap();
        let frame: Value = serde_json::from_str(&frame).unwrap();
        assert!(frame.get("previous_response_id").is_none());
        assert_eq!(frame["input"][1]["content"], "branch-b");
        for (ws, id) in [(&mut second, "resp_b"), (&mut first, "resp_a")] {
            ws.send(Message::Text(completed_websocket_response(id, 2, 1).into()))
                .await
                .unwrap();
        }
        // 先取第二条连接，避免仅按空闲顺序就能通过
        for (ws, id) in [(&mut second, "resp_b"), (&mut first, "resp_a")] {
            let frame = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let frame: Value = serde_json::from_str(&frame).unwrap();
            assert_eq!(frame["previous_response_id"], id);
            assert_eq!(frame["input"], json!([{"role":"user","content":"next"}]));
            assert_eq!(frame["client_extension"], "kept");
            ws.send(Message::Text(
                completed_websocket_response(&format!("{id}_next"), 3, 1).into(),
            ))
            .await
            .unwrap();
        }
        // 显式续接只能接手响应所属的第二条连接
        let frame = second.next().await.unwrap().unwrap().into_text().unwrap();
        let frame: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(frame["previous_response_id"], "resp_b_next");
        second
            .send(Message::Text(
                completed_websocket_response("resp_exact", 4, 1).into(),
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
    let send = |branch: &'static str, follow: bool| {
        let backend = backend.clone();
        async move {
            let mut input = vec![
                json!({"role":"user","content":"shared"}),
                json!({"role":"user","content":branch}),
            ];
            if follow {
                input.push(json!({"role":"user","content":"next"}));
            }
            let mut body = codex_request_body("model", "test", input);
            body.insert("client_extension".into(), json!("kept"));
            let mut request = CodexResponsesRequest::from_body(body);
            request.client_api_key_id = Some("client".into());
            request.local_conversation_id = Some("shared".into());
            let response = backend
                .create_response(&request, request_context(branch, Some("acct")))
                .await
                .unwrap();
            assert_eq!(response.transport, CodexBackendTransport::WebSocket);
        }
    };
    timeout(Duration::from_secs(5), async {
        let first = tokio::spawn(send("branch-a", false));
        busy.await.unwrap();
        send("branch-b", false).await;
        first.await.unwrap();
        send("branch-b", true).await;
        send("branch-a", true).await;
        let mut exact = codex_request(
            "model",
            "test",
            vec![json!({"role":"user","content":"exact"})],
        );
        exact.client_api_key_id = Some("client".into());
        exact.local_conversation_id = Some("shared".into());
        exact.set_previous_response_id(Some("resp_b_next".into()));
        exact.previous_response_scope = Some(PreviousResponseScope::ConnectionLocal);
        exact.downstream_websocket_connection_id = Some("downstream".into());
        let response = backend
            .create_response(&exact, request_context("exact", Some("acct")))
            .await
            .unwrap();
        assert_eq!(response.transport, CodexBackendTransport::WebSocket);
        server.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn parallel_http_histories_fall_back_with_full_input_after_busy_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let budget = Duration::from_millis(120);
    let pool = Arc::new(CodexWebSocketPool::with_config(CodexWebSocketPoolConfig {
        fast_path_budget: budget,
        ..websocket_pool_config_for_tests(None)
    }));
    let client = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(pool.clone());
    let send = |branch: usize| {
        let client = client.clone();
        tokio::spawn(async move {
            let mut request = codex_request(
                "model",
                "test",
                vec![
                    json!({"role":"user","content":"shared"}),
                    json!({"role":"user","content":format!("branch-{branch}")}),
                ],
            );
            request.local_conversation_id = Some("shared".into());
            request.client_api_key_id = Some("client".into());
            client
                .create_response(&request, request_context("parallel", Some("acct")))
                .await
                .unwrap()
                .transport
        })
    };
    // 预占三条连接时冻结握手计时。阻塞任务既阻止 Tokio 等待网络时自动推进，
    // 也用真实时间限制整个用例，避免慢握手先回退到 HTTP。
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let deadline = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(5)));
    let scenario = async {
        let mut held = Vec::new();
        for index in 0..3 {
            let task = send(index);
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_codex_test_websocket(socket).await;
            let _ = ws.next().await.unwrap().unwrap();
            held.push((ws, task));
        }
        tokio::time::resume();
        let start = Instant::now();
        let overflow = send(3);
        let (mut socket, _) = listener.accept().await.unwrap();
        assert!(start.elapsed() >= budget);
        let request = read_http_request_with_body(&mut socket).await;
        assert!(request.starts_with(b"POST /codex/responses "));
        let separator = request
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let body = zstd::stream::decode_all(&request[separator + 4..]).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body.get("previous_response_id").is_none());
        assert_eq!(body["input"][0]["content"], "shared");
        assert_eq!(body["input"][1]["content"], "branch-3");
        write_completed_sse_response(&mut socket).await;
        assert_eq!(overflow.await.unwrap(), CodexBackendTransport::HttpSse);
        for (mut ws, task) in held {
            ws.send(Message::Text(
                completed_websocket_response("resp_held", 2, 1).into(),
            ))
            .await
            .unwrap();
            assert_eq!(task.await.unwrap(), CodexBackendTransport::WebSocket);
        }
        pool.shutdown().await;
    };
    tokio::select! {
        () = scenario => drop(done),
        _ = deadline => panic!("parallel HTTP fallback did not complete within 5s"),
    }
}

#[tokio::test]
async fn http_history_checks_request_properties_and_bypasses_native_continuations() {
    for case in [
        "metadata",
        "object_order",
        "model",
        "tools",
        "unknown_property",
        "store",
        "non_stream",
        "downstream_socket",
        "explicit_previous",
        "no_owner",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let message = json!({"type":"message","role":"assistant","content":"ok"});
        let (frames, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn({
            let message = message.clone();
            async move {
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let frames = frames.clone();
                    let message = message.clone();
                    connections.spawn(async move {
                        let mut ws = accept_codex_test_websocket(socket).await;
                        while let Some(Ok(Message::Text(frame))) = ws.next().await {
                            frames
                                .send(serde_json::from_str::<Value>(&frame).unwrap())
                                .unwrap();
                            let terminal = json!({"type":"response.completed","response":{
                                "id":"resp_history","output":[message]
                            }});
                            ws.send(Message::Text(terminal.to_string().into()))
                                .await
                                .unwrap();
                        }
                    });
                }
            }
        });
        let pool = Arc::new(CodexWebSocketPool::default());
        let backend = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            test_wire_profile(),
        )
        .with_websocket_pool(Arc::clone(&pool));
        let mut history = vec![json!({"role":"user","content":"start"})];
        for turn in 0..2 {
            if turn == 1 {
                history.extend([message.clone(), json!({"role":"user","content":"next"})]);
            }
            let mut body = codex_request_body("model", "original", history.clone());
            if case == "object_order" {
                let object = if turn == 0 {
                    r#"{"a":1,"b":2}"#
                } else {
                    r#"{"b":2,"a":1}"#
                };
                body.insert("custom".into(), serde_json::from_str(object).unwrap());
            }
            if turn == 1 {
                match case {
                    "metadata" => {
                        body.insert("client_metadata".into(), json!({"per_turn":"new"}));
                    }
                    "model" => {
                        body.insert("model".into(), json!("other-model"));
                    }
                    "tools" => {
                        body.insert("tools".into(), json!([{"type":"function","name":"lookup","parameters":{"type":"object"}}]));
                    }
                    "unknown_property" => {
                        body.insert("custom".into(), json!({"a":1}));
                    }
                    "store" => {
                        body.insert("store".into(), json!(true));
                    }
                    "non_stream" => {
                        body.insert("stream".into(), json!(false));
                    }
                    _ => {}
                }
            }
            let mut request = CodexResponsesRequest::from_body(body);
            request.client_api_key_id = (case != "no_owner").then(|| "key-history".into());
            request.local_conversation_id = Some("history-properties".into());
            if turn == 1 && case == "downstream_socket" {
                request.downstream_websocket_connection_id = Some("socket-history".into());
            }
            if turn == 1 && case == "explicit_previous" {
                request.set_previous_response_id(Some("resp_explicit".into()));
                request.previous_response_scope = Some(PreviousResponseScope::Persisted);
            }
            let original = request.body().clone();
            timeout(
                Duration::from_secs(10),
                backend.create_response(&request, request_context("req_history", Some("acct"))),
            )
            .await
            .expect(case)
            .expect(case);
            assert_eq!(request.body(), &original, "{case}: original request");
            let sent = seen.recv().await.unwrap();
            if turn == 1 && matches!(case, "metadata" | "object_order" | "unknown_property") {
                assert_eq!(sent["previous_response_id"], "resp_history", "{case}");
                assert_eq!(sent["input"], json!([history.last().unwrap()]), "{case}");
            } else {
                assert_eq!(sent["input"], json!(history), "{case}");
                if turn == 1 && case == "explicit_previous" {
                    assert_eq!(sent["previous_response_id"], "resp_explicit");
                } else {
                    assert!(sent.get("previous_response_id").is_none(), "{case}");
                }
            }
        }
        pool.shutdown().await;
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn http_history_incremental_upload_keeps_full_input_for_http_size_fallback() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let message = json!({"type":"message","role":"assistant","content":"ok"});
    let server = tokio::spawn({
        let message = message.clone();
        async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_codex_test_websocket(socket).await;
            ws.next().await.unwrap().unwrap();
            let terminal = json!({"type":"response.completed","response":{
                "id":"resp_before_fallback","output":[message]
            }});
            ws.send(Message::Text(terminal.to_string().into()))
                .await
                .unwrap();
            let frame = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let incremental: Value = serde_json::from_str(&frame).unwrap();
            ws.close(Some(CloseFrame {
                code: CloseCode::Size,
                reason: "message too big".into(),
            }))
            .await
            .unwrap();
            let (mut http, _) = listener.accept().await.unwrap();
            let raw = read_http_request_with_body(&mut http).await;
            let split = raw.windows(4).position(|part| part == b"\r\n\r\n").unwrap();
            let headers = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
            let body = if headers.contains("content-encoding: zstd") {
                zstd::stream::decode_all(&raw[split + 4..]).unwrap()
            } else {
                raw[split + 4..].to_vec()
            };
            write_completed_sse_response(&mut http).await;
            (incremental, serde_json::from_slice::<Value>(&body).unwrap())
        }
    });
    let pool = Arc::new(CodexWebSocketPool::default());
    let backend = CodexBackendClient::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        format!("http://{addr}"),
        test_wire_profile(),
    )
    .with_websocket_pool(Arc::clone(&pool));
    let mut history = vec![json!({"role":"user","content":"start"})];
    for turn in 0..2 {
        if turn == 1 {
            history.extend([message.clone(), json!({"role":"user","content":"next"})]);
        }
        let mut request = codex_request("model", "original", history.clone());
        request.client_api_key_id = Some("key-history".into());
        request.local_conversation_id = Some("history-fallback".into());
        let original = request.body().clone();
        let result = timeout(
            Duration::from_secs(10),
            backend.create_response(&request, request_context("req_fallback", Some("acct"))),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(request.body(), &original);
        if turn == 1 {
            assert_eq!(result.transport, CodexBackendTransport::HttpSse);
        }
    }
    let (incremental, full) = server.await.unwrap();
    assert_eq!(incremental["previous_response_id"], "resp_before_fallback");
    assert_eq!(incremental["input"], json!([history.last().unwrap()]));
    assert!(full.get("previous_response_id").is_none());
    assert_eq!(full["input"], json!(history));
    pool.shutdown().await;
}
