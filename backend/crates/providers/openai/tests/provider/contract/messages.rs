//! OAuth 仅在本地计数，不执行原生 Messages 生成。
use super::*;
use gateway_core::operation::TokenCountRequest;

#[tokio::test]
async fn oauth_rejects_native_messages_before_account_or_upstream_io() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = provider_with_affinity_and_base_url(&store, affinity.clone(), server.uri());
    let body = json!({"model":"public-model","max_tokens":128,"messages":[{"role":"user","content":"hello"}],
        "metadata":{"user_id":"session_fixture"},"tools":[{"name":"lookup","input_schema":{"type":"object"}}]});
    for mode in [
        gateway_core::account::AccountAffinity::Strict,
        gateway_core::account::AccountAffinity::Preferred,
    ] {
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("anthropic", body.as_object().unwrap().clone()).unwrap(),
        ));
        let error = match provider
            .execute(
                planned_request("openai", operation),
                context_with_policy(
                    "req_retired_messages",
                    CancellationToken::new(),
                    contract_account_scope(),
                    account_policy().with_account_affinity(mode),
                ),
            )
            .await
        {
            Ok(_) => panic!("OAuth must not execute native Messages"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), ProviderErrorKind::Unsupported);
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    }
    assert!(affinity.lookup_keys().is_empty());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn oauth_messages_count_locally_without_billable_usage() {
    let rules = gateway_core::settings::prompt_rewrite::CompiledPromptRewrite::new(
        serde_json::from_value(
            json!([{"name":"客户端规则","matchMode":"regex", "pattern":r"repeated\s+prefix", "replacement":""}]),
        )
        .unwrap(),
    )
    .unwrap()
    .for_provider(&ProviderKind::new("openai").unwrap());
    let mut baseline = None;
    for (source, configured, system) in [
        ("anthropic", None, "rule"),
        ("anthropic", rules, "repeated prefixrule"),
    ] {
        let server = MockServer::start().await;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let body = serde_json::to_vec(
            &json!({"system":system,"messages":[{"role":"user","content":"hello world"}]}),
        )
        .unwrap()
        .into();
        let operation = Operation::CountTokens(TokenCountRequest::from_raw_json(
            RawJsonPayload::new(source, body).unwrap(),
        ));
        let feedback = Arc::new(MemoryCooldownPort::new());
        let policy = gateway_core::account::AccountErrorProtection {
            enabled: true,
            ..Default::default()
        };
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", operation),
                context_for_request(
                    RequestAttemptContext::new(
                        ModelRequestId::new("req_messages_count").unwrap(),
                        ClientApiKeyId::new("key_openai_contract").unwrap(),
                    )
                    .with_prompt_rewrite_rules(configured),
                    CancellationToken::new(),
                ),
            )
            .await
            .unwrap()
            .with_account_error_protection(feedback.clone(), Arc::new(policy.compile()), 1)
            .await;
        assert_eq!(stream.metadata().transport().as_str(), "local_tokenizer");
        assert!(stream.metadata().credential_revision().is_some());
        let mut count = None;
        while let Some(event) = stream.next().await {
            let event = event.unwrap();
            assert!(!event.canonical_facts().iter().any(|fact| matches!(
                fact,
                GatewayEvent::Usage(_) | GatewayEvent::CalculatedCost(_)
            )));
            if let Some(wire) = event.wire_event() {
                assert_eq!(wire.protocol(), source);
                let body: Value = serde_json::from_slice(wire.raw_json_body().unwrap()).unwrap();
                count = body.get("input_tokens").and_then(Value::as_u64);
            }
        }
        let count = count.unwrap();
        assert!(count > 0);
        assert_eq!(count, *baseline.get_or_insert(count));
        assert!(feedback.protection_results.lock().unwrap().is_empty());
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn cancelled_local_count_returns_no_usage_or_result() {
    let server = MockServer::start().await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let cancel = CancellationToken::new();
    let operation = Operation::CountTokens(TokenCountRequest::from_raw_json(
        RawJsonPayload::new(
            "anthropic",
            Bytes::from_static(br#"{"messages":[{"role":"user","content":"hello"}]}"#),
        )
        .unwrap(),
    ));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", operation),
            context("req_cancel_local_count", cancel.clone()),
        )
        .await
        .unwrap();
    cancel.cancel();
    assert!(
        matches!(stream.next().await, Some(Err(error)) if error.kind() == ProviderErrorKind::Cancelled)
    );
    assert!(stream.next().await.is_none());
    assert!(server.received_requests().await.unwrap().is_empty());
}
