//! 提示词改写在原生 OAuth HTTP、WS 和 Chat 选号后接入；原请求可重复尝试。
use super::*;

fn rewrite_context(fallback: bool) -> AttemptContext {
    let rules: Vec<gateway_core::settings::prompt_rewrite::PromptRewriteRule> = serde_json::from_value(json!([
        {"name":"First","providers":["openai"],"matchMode":"prefix","pattern":"Old","replacement":"Old updated"},
        {"name":"Never twice","matchMode":"prefix","pattern":"Old updated","replacement":"Wrong"}
    ])).unwrap();
    let context = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_prompt_rewrite").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_prompt_rewrite_rules(
            gateway_core::settings::prompt_rewrite::CompiledPromptRewrite::new(rules.into())
                .unwrap()
                .for_provider(&ProviderKind::new("openai").unwrap()),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    );
    if fallback {
        context.with_transport(AttemptTransport::Fallback)
    } else {
        context
    }
}

#[tokio::test]
async fn prompt_rewrite_oauth_http_and_chat_do_not_mutate_the_original_or_user_messages() {
    for protocol in ["openai", "chat_completions"] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
            )
            .expect(2)
            .mount(&server)
            .await;
        let provider = provider_with_base_url(&store, server.uri());
        let body = if protocol == "openai" {
            json!({"model":"gpt-5.4","instructions":"Old instructions","input":"Old user message"})
        } else {
            json!({"model":"gpt-5.4","messages":[{"role":"system","content":"Old instructions"},{"role":"user","content":"Old user message"}]})
        };
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(protocol, body.as_object().unwrap().clone()).unwrap(),
        ));
        for _ in 0..2 {
            let mut stream = provider
                .execute(
                    planned_request("openai", operation.clone()),
                    rewrite_context(true),
                )
                .await
                .unwrap();
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
        }
        let Operation::Generate(original) = operation else {
            unreachable!()
        };
        assert_eq!(
            original.protocol_payload().body(),
            body.as_object().unwrap()
        );
        for request in server.received_requests().await.unwrap() {
            let sent = captured_request_body(&request);
            let system = sent
                .get("instructions")
                .and_then(Value::as_str)
                .or_else(|| {
                    sent.pointer("/input/0/content/0/text")
                        .and_then(Value::as_str)
                });
            assert_eq!(system, Some("Old updated instructions"));
            assert!(sent["input"].to_string().contains("Old user message"));
            assert!(!sent.to_string().contains("Wrong"));
        }
    }
}

#[tokio::test]
async fn prompt_rewrite_is_applied_to_native_websocket_frames() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let captured = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket =
            crate::transport::accept_codex_test_websocket_with(stream, |_, response| {
                response.headers_mut().insert(
                    "sec-websocket-extensions",
                    "permessage-deflate".parse().unwrap(),
                );
            })
            .await;
        let frame = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let body: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(body["instructions"], "Old updated instructions");
        assert_eq!(body["input"][0]["content"][0]["text"], "Old user message");
        socket.send(Message::Text(json!({"type":"response.completed","response":{"id":"resp_rewrite","model":"gpt-5.4","status":"completed","output":[]}}).to_string().into())).await.unwrap();
    });
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            json!({"model":"gpt-5.4","instructions":"Old instructions","input":"Old user message"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap(),
    ));
    let provider = provider_with_base_url(&store, format!("http://{address}"));
    let mut stream = provider
        .execute(planned_request("openai", operation), rewrite_context(false))
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    captured.await.unwrap();
}
