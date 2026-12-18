use super::*;

#[tokio::test]
async fn cache_breakpoints_are_omitted_only_at_codex_oauth_input_boundaries() {
    let marker = json!({"mode":"explicit"});
    let original = json!({
        "model":"gpt-5.4","stream":true,"store":false,
        "prompt_cache_options":{"ttl":"1h"},
        "client_metadata":{"extension":{"prompt_cache_breakpoint":marker}},
        "tools":[{"type":"function","name":"echo","parameters":{
            "type":"object","properties":{"prompt_cache_breakpoint":{"type":"boolean"}}
        }}],
        "input":[
            {"role":"user","prompt_cache_breakpoint":marker,"content":[
                {"type":"input_text","text":"one","prompt_cache_breakpoint":marker},
                {"type":"input_text","prompt_cache_breakpoint":null,"text":"two",
                 "extension":{"prompt_cache_breakpoint":marker}}
            ]},
            {"type":"function_call","call_id":"call_1","name":"echo","arguments":"{\"prompt_cache_breakpoint\":true}"},
            {"type":"function_call_output","call_id":"call_1","output":[
                {"type":"input_text","text":"{\"ok\":true}","prompt_cache_breakpoint":marker},
                {"type":"input_image","image_url":"data:image/png;base64,AA=="},
                {"type":"input_text","text":"result","extension":{"keep":true}}
            ]},
            {"type":"message","role":"user","content":"literal","prompt_cache_breakpoint":marker},
            {"type":"future_item","output":{"prompt_cache_breakpoint":marker},"content":[null,"literal"]},
            "opaque"
        ]
    });
    let mut oauth_input = original["input"].clone();
    for path in ["/0", "/0/content/0", "/0/content/1", "/2/output/0", "/3"] {
        oauth_input
            .pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .shift_remove("prompt_cache_breakpoint");
    }
    for websocket in [false, true] {
        let sent = capture_downstream_request(original.clone(), websocket, false).await;
        let expected = &oauth_input;
        assert_eq!(sent["input"].to_string(), expected.to_string());
        for path in [
            "/tools",
            "/client_metadata/extension",
            "/prompt_cache_options",
        ] {
            assert_eq!(sent.pointer(path), original.pointer(path));
        }
    }
}

#[tokio::test]
async fn disable_fast_rewrites_only_the_top_level_known_fast_tier() {
    for (disable_fast, requested, expected) in [
        (false, "priority", "priority"),
        (true, "priority", "default"),
        (true, "fast", "default"),
        (true, "auto", "auto"),
    ] {
        let captured = capture_scoped_http_request_with_policy(
            "req_disable_fast",
            "acct_scope_same",
            "acct_scope_same",
            json!({
                "model":"gpt-5.4",
                "input":"hello",
                "service_tier":requested,
                "client_metadata":{"service_tier":"priority"}
            })
            .as_object()
            .unwrap()
            .clone(),
            Map::new(),
            Default::default(),
            disable_fast,
        )
        .await;
        let body = captured_request_body(&captured);
        assert_eq!(body["service_tier"], expected);
        assert_eq!(body["client_metadata"]["service_tier"], "priority");
    }
}

#[tokio::test]
async fn standalone_item_ids_tool_links_and_encrypted_history_are_preserved() {
    let (input, expected) = item_id_fixture();
    let captured = capture_scoped_http_request(
        "req_safe_ids",
        "acct_scope_same",
        "acct_scope_same",
        json!({"model":"gpt-5.4","input":input})
            .as_object()
            .unwrap()
            .clone(),
        Map::new(),
    )
    .await;
    assert_eq!(captured_request_body(&captured)["input"], expected);
}

pub(super) fn item_id_fixture() -> (Value, Value) {
    let input = json!([
        {"type":"message","id":"local-message","role":"user","content":"hello"},
        {"type":"function_call","id":"local-function","call_id":"call-original",
            "name":"lookup","arguments":"{}"},
        {"type":"function_call_output","call_id":"call-original","output":"result"},
        {"type":"custom_tool_call","id":"local-custom","call_id":"custom-original",
            "name":"code","input":"print(1)"},
        {"type":"custom_tool_call_output","call_id":"custom-original","output":"1"},
        {"type":"message","id":"msg_valid","role":"assistant","content":"done"},
        {"type":"reasoning","id":"reasoning-id","encrypted_content":"ciphertext","summary":[]},
        {"type":"compaction","id":"compaction-id","encrypted_content":"compact-ciphertext"},
        {"type":"function_call","id":"encrypted-call-id","call_id":"call-encrypted",
            "name":"lookup","arguments":"{}","encrypted_function_args":"ciphertext"}
    ]);
    let expected = input.clone();
    (input, expected)
}

#[tokio::test]
async fn repeated_requests_preserve_item_ids_original_payload_and_nested_business_fields() {
    let (input, expected) = item_id_fixture();
    let mut body = json!({
        "model":"gpt-5.4", "input":input,
        "client_metadata":{"id":"local-business-id","top_p":0.9},
        "tools":[{
            "type":"function","name":"lookup",
            "parameters":{"type":"object","properties":{"id":{"type":"string"}}}
        }]
    });
    for _ in 0..2 {
        let captured = capture_scoped_http_request(
            "req_id_cleanup_repeat",
            "acct_scope_same",
            "acct_scope_same",
            body.as_object().unwrap().clone(),
            Map::new(),
        )
        .await;
        let outgoing = captured_request_body(&captured);
        assert_eq!(outgoing["input"], expected);
        for (field, value) in body["client_metadata"].as_object().unwrap() {
            assert_eq!(&outgoing["client_metadata"][field], value);
        }
        assert_eq!(outgoing["tools"], body["tools"]);
        body["input"] = outgoing["input"].clone();
    }
    assert_eq!(input[0]["id"], "local-message");
    assert_eq!(input[1]["call_id"], "call-original");
}

#[tokio::test]
async fn history_repairs_only_complete_unreferenced_message_ids() {
    let message = json!({"type":"message","id":"item_local","role":"assistant","content":"hello"});
    let cases = [
        json!({"input":[
            {"type":"message","id":"item_local","role":"assistant","content":"hello","phase":"final_answer"}
        ]}),
        json!({"input":[
            {"type":"reasoning","id":"item_reasoning","encrypted_content":"opaque-ciphertext","summary":[]}
        ]}),
        json!({"input":[message, {"role":"user","content":"shorthand"}]}),
        json!({"input":[message, {"type":"future_item","item_id":"item_local"}]}),
        json!({"input":[message, {"type":"item_reference","id":"item_local"}]}),
        json!({"input":[message], "conversation":"conv_existing"}),
        json!({"input":[message], "previous_response_id":null}),
        json!({"input":[
            {"type":"message","id":"msg_existing","role":"assistant","content":"hello"},
            {"type":"function_call","id":"fc_existing","call_id":"call-original","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call-original","output":"done"}
        ]}),
    ];
    for (index, mut body) in cases.into_iter().enumerate() {
        body["model"] = json!("gpt-5.4");
        let captured = capture_scoped_http_request(
            "req_conservative_ids",
            "acct_scope_same",
            "acct_scope_same",
            body.as_object().unwrap().clone(),
            Map::new(),
        )
        .await;
        let mut expected = body["input"].clone();
        if matches!(index, 0 | 2 | 3 | 5 | 6) {
            expected[0].as_object_mut().unwrap().remove("id");
        }
        assert_eq!(captured_request_body(&captured)["input"], expected);
        // The source history remains the client's original, including opaque references.
        if matches!(index, 0 | 2 | 3 | 4 | 5 | 6) {
            assert_eq!(body["input"][0]["id"], "item_local");
        }
    }
}

#[tokio::test]
async fn referenced_incomplete_and_unknown_item_ids_remain_untouched() {
    for input in [
        json!([
            {"type":"function_call","id":"local-call","call_id":"call-original","name":"lookup","arguments":"{}"},
            {"type":"item_reference","id":"local-call"}
        ]),
        json!([
            {"type":"function_call","id":"local-call","name":"lookup","arguments":"{}"},
            {"type":"custom_tool_call","id":"local-custom","call_id":"call-original"},
            {"type":"message","id":"local-message","role":"user"},
            {"type":"message","id":"local-image","role":"user","content":[{"type":"input_image","image_url":"data:opaque"}]}
        ]),
        json!([
            {"type":"function_call","id":"local-call","call_id":"call-original","name":"lookup","arguments":"{}"},
            {"type":"future_item","item_id":"local-call"}
        ]),
    ] {
        let captured = capture_scoped_http_request(
            "req_preserve_ids",
            "acct_scope_same",
            "acct_scope_same",
            json!({"model":"gpt-5.4","input":input})
                .as_object()
                .unwrap()
                .clone(),
            Map::new(),
        )
        .await;
        assert_eq!(captured_request_body(&captured)["input"], input);
    }
}

#[tokio::test]
async fn explicit_continuation_preserves_even_invalid_item_ids_for_the_original_owner() {
    let (input, _) = item_id_fixture();
    let captured = capture_scoped_http_request(
        "req_continuation_ids",
        "acct_scope_same",
        "acct_scope_same",
        json!({"model":"gpt-5.4","input":input,"previous_response_id":"resp_existing"})
            .as_object()
            .unwrap()
            .clone(),
        Map::new(),
    )
    .await;
    let body = captured_request_body(&captured);
    assert_eq!(body["input"], input);
    assert_eq!(body["previous_response_id"], "resp_existing");
}

#[test]
fn only_explicit_sessions_supply_continuation_affinity() {
    let provider = provider(&Arc::new(MemoryAccountStore::default()));
    let key = |input: Value, session: Option<&str>| {
        let mut body = json!({"input":input,"instructions":"stable prefix","service_tier":"fast"});
        if let Some(session) = session {
            body["session_id"] = json!(session);
        }
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", body.as_object().unwrap().clone()).unwrap(),
        ));
        provider
            .request_observation(&operation, &ClientApiKeyId::new("client").unwrap())
            .continuation
            .affinity_hash
    };
    let string_key = key(json!("hello"), None);
    assert!(string_key.is_none());
    assert_eq!(string_key, key(json!("different"), None));
    let list_key = key(json!([{"role":"user","content":"hello"}]), None);
    assert_eq!(string_key, list_key);
    assert_eq!(
        list_key,
        key(
            json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}]),
            None
        )
    );
    assert_eq!(
        list_key,
        key(json!([{"role":"user","content":"different"}]), None)
    );
    let session_key = key(json!("hello"), Some("explicit-session"));
    assert!(session_key.is_some());
    assert_eq!(
        session_key,
        key(
            json!([{"role":"user","content":"hello"}]),
            Some("explicit-session")
        )
    );
}

#[tokio::test]
async fn message_too_big_after_metadata_on_required_websocket_is_request_scoped() {
    const ACCOUNT: &str = "acct_provider_contract";
    for (reused, reason) in [
        (false, "opaque upstream size detail"),
        (true, "opaque upstream size detail"),
        (false, ""),
        (true, ""),
    ] {
        let expected_message = if reason.is_empty() {
            "The upstream WebSocket message is too large."
        } else {
            reason
        };
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, ACCOUNT).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (no_replay_tx, no_replay_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_codex_test_websocket(socket).await;
            if reused {
                socket.next().await.unwrap().unwrap();
                send_completion(&mut socket, "resp_seed").await;
            }
            socket.next().await.unwrap().unwrap();
            socket
                .send(Message::Text(
                    json!({"type":"codex.rate_limits"}).to_string().into(),
                ))
                .await
                .unwrap();
            socket
                .close(Some(CloseFrame {
                    code: CloseCode::Size,
                    reason: reason.into(),
                }))
                .await
                .unwrap();
            assert!(
                timeout(Duration::from_millis(150), listener.accept())
                    .await
                    .is_err(),
                "1009 after metadata must not replay on a new WS or HTTP connection"
            );
            no_replay_tx.send(()).unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_codex_test_websocket(socket).await;
            socket.next().await.unwrap().unwrap();
            send_completion(&mut socket, "resp_next_request").await;
        });
        let provider = provider_with_base_url_and_retry_budget(&store, base_url, 0);
        let generate = || {
            websocket_fixture_request(generate_with_persisted_session_context(
                ACCOUNT,
                "conversation-size",
                "session-size",
                "thread-size",
            ))
        };
        if reused {
            let mut seed = provider
                .execute(
                    planned_request("openai", Operation::Generate(generate())),
                    context("req_size_seed", CancellationToken::new()),
                )
                .await
                .unwrap();
            while let Some(event) = timeout(Duration::from_secs(5), seed.next()).await.unwrap() {
                event.expect("seed completed");
            }
        }
        let mut stream = provider
            .execute(
                planned_request("openai", Operation::Generate(generate())),
                context("req_size", CancellationToken::new()),
            )
            .await
            .unwrap();
        let error = loop {
            match timeout(Duration::from_secs(5), stream.next())
                .await
                .unwrap()
            {
                Some(Ok(event)) => assert!(!event.has_client_event()),
                Some(Err(error)) => break error,
                None => panic!("remote 1009 must fail this request"),
            }
        };
        assert_eq!(error.kind(), ProviderErrorKind::MessageTooBig);
        assert_eq!(error.upstream_status(), Some(413));
        assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
        assert!(!error.replay_is_safe());
        assert!(!error.allows_pre_delivery_retry());
        assert!(!provider_openai::openai_failure_affects_account_score(
            &error
        ));
        assert_eq!(
            store.account(ACCOUNT).unwrap().credential_state(),
            CredentialState::Ready
        );
        let detail = error.client_visible_upstream_error().unwrap();
        assert_eq!(detail.code(), Some("message_too_big"));
        assert_eq!(detail.error_type(), Some("invalid_request_error"));
        assert_eq!(detail.message(), expected_message);
        let response = error.client_visible_upstream_response().unwrap();
        assert_eq!(response.status(), 413);
        assert_eq!(
            response.content_type(),
            Some(b"application/json".as_slice())
        );
        assert_eq!(
            serde_json::from_slice::<Value>(response.body()).unwrap(),
            json!({"error":{
                "message":expected_message,
                "code":"message_too_big",
                "type":"invalid_request_error"
            }})
        );
        let raw: Value =
            serde_json::from_str(error.raw_upstream_error().unwrap().as_str()).unwrap();
        assert_eq!(raw["code"], 1009);
        assert_eq!(raw["reason"], reason);
        assert!(!format!("{error:?}").contains("opaque upstream size detail"));
        assert!(stream.next().await.is_none());
        drop(stream);
        timeout(Duration::from_secs(5), no_replay_rx)
            .await
            .unwrap()
            .unwrap();

        // A request error must not exhaust the session's one-failure WS budget.
        let mut next = provider
            .execute(
                planned_request("openai", Operation::Generate(generate())),
                context("req_after_size", CancellationToken::new()),
            )
            .await
            .unwrap();
        assert_eq!(next.metadata().transport().as_str(), "websocket");
        let mut completed = false;
        while let Some(event) = timeout(Duration::from_secs(5), next.next()).await.unwrap() {
            completed |= event
                .unwrap()
                .canonical_facts()
                .iter()
                .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
        }
        assert!(completed);
        timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}

pub(super) async fn send_completion(
    socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>,
    response_id: &str,
) {
    for event in [
        json!({"type":"response.created","response":{"id":response_id,"model":"gpt-5.4"}}),
        json!({"type":"response.completed","response":{
            "id":response_id,"model":"gpt-5.4","status":"completed","output":[],
            "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
        }}),
    ] {
        socket
            .send(Message::Text(event.to_string().into()))
            .await
            .unwrap();
    }
}

pub(super) async fn capture_downstream_request(
    original: Value,
    websocket: bool,
    lite: bool,
) -> Value {
    let http = MockServer::start().await;
    let (base_url, websocket_server) = if websocket {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let task =
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut websocket = accept_codex_test_websocket(stream).await;
                let frame = websocket.next().await.unwrap().unwrap();
                let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                websocket.send(Message::Text(json!({
                "type":"response.completed","response":{
                    "id":"resp_replay","model":"gpt-5.4","status":"completed","output":[],
                    "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
                }
            }).to_string().into())).await.unwrap();
                body
            });
        (base_url, Some(task))
    } else {
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
            )
            .expect(1)
            .mount(&http)
            .await;
        (http.uri(), None)
    };
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let mut request = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", original.as_object().unwrap().clone())
            .unwrap()
            .with_context(Map::from_iter([
                ("use_websocket".to_owned(), json!(websocket)),
                (
                    "responses_lite".to_owned(),
                    json!(if lite { "true" } else { "false" }),
                ),
            ])),
    );
    if original.get("generate") == Some(&Value::Bool(false)) {
        // 这里的轻量 Provider 不带运行时会话服务，预热须提供连接池的会话归属。
        request = request.with_provider_session_state(
            ProviderSessionState::new(
                "openai",
                Map::from_iter([
                    ("account_id".to_owned(), json!("acct_provider_contract")),
                    ("conversation_id".to_owned(), json!("warmup-compatibility")),
                    ("continuation_scope".to_owned(), json!("persisted")),
                ]),
            )
            .unwrap(),
        );
    }
    let operation = Operation::Generate(request);
    let provider = provider_with_base_url(&store, base_url);
    let mut stream = provider
        .execute(
            planned_request("openai", operation),
            context("req_replay_compatibility", CancellationToken::new()),
        )
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.expect("successful upstream completion");
    }
    if let Some(server) = websocket_server {
        timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap()
    } else {
        let requests = http.received_requests().await.unwrap();
        assert_eq!(
            requests.len(),
            1,
            "compatibility must run before the first send, without retry"
        );
        captured_request_body(&requests[0])
    }
}

#[tokio::test]
async fn automatic_git_snapshot_does_not_break_custom_history_pairing() {
    let snapshot = json!({
        "type":"function_call_output", "namespace":"agent", "name":"codex_git_state",
        "output":"<environment_context><git>{}</git></environment_context>"
    });
    for websocket in [false, true] {
        for (patch, repair) in [
            (json!({}), true),
            (json!({"call_id":null}), false),
            (json!({"call_id":"unpaired"}), false),
            (json!({"name":"other_tool"}), false),
            (json!({"namespace":"other"}), false),
            (json!({"output":[]}), false),
            (
                json!({"output":"<environment_context><git>bad</git></environment_context>"}),
                false,
            ),
            (json!({"encrypted_content":"opaque"}), false),
            (
                json!({"extra":{"type":"item_reference","id":"fc_old"}}),
                false,
            ),
        ] {
            let mut item = snapshot.clone();
            item.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let mut input = json!([
                item,
                {"role":"user","content":"Continue the tool history."},
                {"type":"custom_tool_call","id":"fc_old","call_id":"call_fixture","name":"fixture","input":"exact input"},
                {"type":"custom_tool_call_output","call_id":"call_fixture","output":"exact output"}
            ]);
            let sent = capture_downstream_request(
                json!({"model":"gpt-5.4","input":input,"tools":[{"type":"custom","name":"fixture"}]}),
                websocket,
                false,
            )
            .await;
            if repair {
                input[2].as_object_mut().unwrap().remove("id");
            }
            assert_eq!(sent["input"], input, "websocket={websocket} patch={patch}");
        }
    }
}

#[tokio::test]
async fn codex_oauth_options_are_normalized_on_both_transports() {
    let oauth_omissions = json!({
        "frequency_penalty": 0, "presence_penalty": 0, "top_p": 1,
        "chat_template_kwargs": {"enable_thinking": false}, "user": "example",
        "metadata": {"source": "example"}, "safety_identifier": "example",
        "truncation": "disabled", "stop_sequences": [], "prompt_cache_options": {}
    });
    let mut body = json!({
        "model": "gpt-5.4", "input": "hello",
        "max_output_tokens": 1, "max_completion_tokens": 32, "max_tokens": 64,
        "stream_options": {"include_usage": true, "reasoning_summary_delivery": "sequential_cutoff"},
        "client_metadata": {"user": "keep"},
        "tools": [{"type": "function", "name": "sample", "parameters": {
            "type": "object", "properties": {"top_p": {"type": "number"}}
        }}]
    });
    let omissions = oauth_omissions.as_object().unwrap();
    body.as_object_mut().unwrap().extend(omissions.clone());
    {
        let api_key = false;
        for websocket in [false, true] {
            let sent = capture_downstream_request(body.clone(), websocket, false).await;
            for (field, value) in omissions {
                assert_eq!(
                    sent.get(field),
                    api_key.then_some(value),
                    "{field}, api_key={api_key}, websocket={websocket}"
                );
            }
            for field in ["max_output_tokens", "max_completion_tokens", "max_tokens"] {
                assert!(
                    sent.get(field).is_none(),
                    "{field}, api_key={api_key}, websocket={websocket}"
                );
            }
            assert_eq!(
                sent["stream_options"],
                json!({"reasoning_summary_delivery": "sequential_cutoff"})
            );
            assert_eq!(sent["client_metadata"]["user"], "keep");
            assert_eq!(sent["tools"], body["tools"]);
        }
    }
}

#[tokio::test]
async fn codex_oauth_keeps_explicit_context_options() {
    let body = json!({
        "model": "gpt-5.4", "input": "hello",
        "truncation": "auto", "stop_sequences": ["end"],
        "prompt_cache_options": {"future_option": true}
    });
    let sent = capture_downstream_request(body.clone(), false, false).await;
    for key in ["truncation", "stop_sequences", "prompt_cache_options"] {
        assert_eq!(sent[key], body[key]);
    }
}

#[tokio::test]
async fn native_responses_preserve_explicit_service_tiers() {
    for tier in [
        None,
        Some(Value::Null),
        Some(json!("auto")),
        Some(json!("default")),
        Some(json!("priority")),
        Some(json!("flex")),
    ] {
        for websocket in [false, true] {
            let mut body = json!({"model":"gpt-5.4","input":"hello"});
            if let Some(tier) = &tier {
                body["service_tier"] = tier.clone();
            }
            let sent = capture_downstream_request(body, websocket, false).await;
            assert_eq!(
                sent.get("service_tier"),
                tier.as_ref(),
                "websocket={websocket}"
            );
        }
    }
}
