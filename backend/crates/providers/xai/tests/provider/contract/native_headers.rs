//! 从官方出站测试拆出的原生头部、换号和下游 Key 隔离回归。
use super::*;

#[tokio::test]
async fn passthrough_preserves_only_supplied_grok_identity_headers() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use gateway_core::account::OpaqueProviderData;

    let transport =
        StubInferenceTransport::sequence([InferenceMode::Success, InferenceMode::Success]);
    let provider = provider(StubSelector::success(), transport.clone()).await;
    let profile = provider
        .resolve_key_request_profile(Some(&OpaqueProviderData::new(object(
            json!({"mode":"passthrough"}),
        ))))
        .unwrap()
        .unwrap();
    let identity = [
        ("user-agent", "caller/2.0"),
        ("x-grok-client-identifier", "caller"),
        ("x-grok-client-mode", "headless"),
        ("x-grok-client-version", "2.0"),
    ];
    for include in [true, false] {
        let mut headers = vec![json!([
            "authorization",
            STANDARD.encode("Bearer downstream")
        ])];
        if include {
            headers.extend(identity.map(|(k, v)| json!([k, STANDARD.encode(v)])));
        }
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                object(json!({"model":MODEL,"input":"hello","store":false})),
            )
            .unwrap()
            .with_context(object(json!({"opaque_request_headers":headers}))),
        ));
        let attempt = AttemptContext::new(
            gateway_core::engine::RequestAttemptContext::new(
                ModelRequestId::new("req_xai_profile").unwrap(),
                gateway_core::policy::ClientApiKeyId::new("key_xai_contract").unwrap(),
            )
            .with_request_profile(Some(Arc::new(profile.clone()))),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            selection_policy(),
            AccountAttemptContext::new(BTreeSet::new(), None, None),
            None,
            CancellationToken::new(),
        );
        let events = provider
            .execute(
                provider_request_with_reasoning_operation("xai", operation),
                attempt,
            )
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(events.iter().all(Result::is_ok));
    }
    let sent = transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    for (i, req) in sent.iter().enumerate() {
        let values = |key: &str| {
            req.headers()
                .iter()
                .filter(|h| h.name() == key)
                .map(|h| h.value().to_vec())
                .collect::<Vec<_>>()
        };
        assert_eq!(values("authorization").len(), 1);
        assert_ne!(values("authorization")[0], b"Bearer downstream");
        for (key, value) in identity {
            let expected = if i == 0 {
                vec![value.as_bytes().to_vec()]
            } else {
                vec![]
            };
            assert_eq!(values(key), expected, "{key}");
        }
    }
}

#[tokio::test]
async fn native_and_chat_filter_downstream_environment_and_preserve_business_context() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let transport =
        StubInferenceTransport::sequence([InferenceMode::Success, InferenceMode::Success]);
    let provider = provider(StubSelector::success(), transport.clone()).await;
    let downstream_environment_headers = [
        ("Forwarded", "for=192.0.2.1;proto=https"),
        ("X-Forwarded-For", "192.0.2.1"),
        ("x-forwarded-future-field", "downstream-route"),
        ("X-Real-IP", "192.0.2.1"),
        ("True-Client-IP", "192.0.2.1"),
        ("CF-Connecting-IP", "192.0.2.1"),
        ("cf-ipcountry", "CA"),
        ("cf-future-field", "downstream-environment"),
        ("Via", "1.1 downstream-proxy"),
        ("CDN-Loop", "downstream-cdn"),
        ("Origin", "https://client.example.test"),
        ("Referer", "https://client.example.test/workspace"),
        ("Sec-CH-UA", "downstream-browser"),
        ("sec-ch-ua-platform", "macOS"),
        ("Sec-Fetch-Site", "same-origin"),
        ("X-Stainless-OS", "MacOS"),
        ("x-stainless-future-field", "downstream-sdk"),
    ];
    let mut input_headers: Vec<(&str, &[u8])> = vec![
        ("Authorization", b"Bearer downstream-key"),
        ("x-api-key", b"downstream-key"),
        ("x-goog-api-key", b"downstream-google"),
        ("x-codex-installation-id", b"downstream-installation"),
        ("cookie", b"downstream-cookie"),
        ("x-grok-user-id", b"downstream-user"),
        ("x-grok-client-version", b"0.0.0"),
        ("x-grok-agent-id", b"downstream-agent"),
        ("x-grok-session-id", b"client-session"),
        ("x-grok-conv-id", b"client-session"),
        ("x-grok-conv-group-id", b"client-group"),
        ("x-grok-model-override", b"other-model"),
        ("x-xai-token-auth", b"other-auth"),
        ("accept-encoding", b"gzip"),
        ("x-compactions-remaining", b"1"),
        ("x-compaction-at", b"100000"),
        ("x-grok-doom-loop-check", b"1024"),
        ("x-grok-turn-idx", b"7"),
        ("Accept-Language", b"zh-CN"),
        ("session_id", b"client-business-alias"),
        ("x-cf-business-field", b"keep"),
        ("sec-ch-business", b"keep"),
        ("x-stainlessbusiness", b"keep"),
        (
            "traceparent",
            b"00-0123456789abcdef0123456789abcdef-0123456789abcdef-01",
        ),
        ("x-business", b"first"),
        ("X-Business", b"\x80second"),
    ];
    input_headers.extend(
        downstream_environment_headers
            .iter()
            .map(|(name, value)| (*name, value.as_bytes())),
    );
    let opaque = input_headers
        .into_iter()
        .map(|(name, value)| json!([name, STANDARD.encode(value)]))
        .collect::<Vec<_>>();
    let environment = "Workspace Path: /workspace/fixture\nOS: macOS\nShell: zsh";
    for (protocol, body) in [
        (
            "openai",
            json!({"model":MODEL,"input":environment,"instructions":"Keep workspace paths intact","store":false,
            "reasoning":{"effort":"high"}, "extension":{"token":"business-value"}}),
        ),
        (
            "chat_completions",
            json!({"model":MODEL,"messages":[{"role":"user","content":"hello"}]}),
        ),
    ] {
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(protocol, object(body))
                .unwrap()
                .with_context(object(json!({"opaque_request_headers":opaque}))),
        ));
        let events = provider
            .execute(
                provider_request_with_reasoning_operation("xai", operation),
                context(CancellationToken::new(), None),
            )
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(events.iter().all(Result::is_ok), "{events:?}");
    }
    let sent = transport.requests.lock().unwrap();
    let captured_headers = sent
        .iter()
        .map(|request| {
            let mut headers = reqwest::header::HeaderMap::new();
            for header in request.headers() {
                headers.append(
                    reqwest::header::HeaderName::from_bytes(header.name().as_bytes()).unwrap(),
                    reqwest::header::HeaderValue::from_bytes(header.value()).unwrap(),
                );
            }
            headers
        })
        .collect::<Vec<_>>();
    for (request, headers) in sent.iter().zip(&captured_headers) {
        assert_ne!(headers["authorization"], "Bearer downstream-key");
        assert_ne!(headers["x-grok-user-id"], "downstream-user");
        assert_ne!(headers["x-grok-agent-id"], "downstream-agent");
        assert_ne!(headers["x-grok-client-version"], "0.0.0");
        assert_eq!(headers["x-xai-token-auth"], "xai-grok-cli");
        assert_eq!(headers["x-grok-model-override"], MODEL);
        for name in [
            "cookie",
            "x-api-key",
            "x-goog-api-key",
            "x-codex-installation-id",
            "accept-encoding",
        ] {
            assert!(!headers.contains_key(name));
        }
        for (name, _) in downstream_environment_headers {
            assert!(!headers.contains_key(name), "leaked {name}");
        }
        for (name, value) in [
            ("accept-language", "zh-CN"),
            ("session_id", "client-business-alias"),
            ("x-cf-business-field", "keep"),
            ("sec-ch-business", "keep"),
            ("x-stainlessbusiness", "keep"),
        ] {
            assert_eq!(headers[name], value, "lost {name}");
        }
        assert_eq!(headers["x-compactions-remaining"], "1");
        assert_eq!(headers["x-compaction-at"], "100000");
        assert_eq!(headers["x-grok-doom-loop-check"], "1024");
        assert_eq!(headers["x-grok-turn-idx"], "7");
        assert_eq!(
            headers["traceparent"],
            "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01"
        );
        assert_eq!(
            headers
                .get_all("x-business")
                .iter()
                .map(|v| v.as_bytes())
                .collect::<Vec<_>>(),
            vec![b"first".as_slice(), b"\x80second".as_slice()]
        );
        let body: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(
            body["prompt_cache_key"].as_str(),
            headers["x-grok-session-id"].to_str().ok()
        );
        assert_eq!(headers["x-grok-session-id"], headers["x-grok-conv-id"]);
        assert_ne!(headers["x-grok-session-id"], "client-session");
        assert_ne!(headers["x-grok-conv-group-id"], "client-group");
    }
    let body: Value = serde_json::from_slice(sent[0].body()).unwrap();
    assert_eq!(body["input"], environment);
    assert_eq!(body["instructions"], "Keep workspace paths intact");
    assert_eq!(body["extension"]["token"], "business-value");
    assert_eq!(body["store"], false);
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(
        captured_headers[0]["x-grok-conv-group-id"],
        captured_headers[1]["x-grok-conv-group-id"]
    );
}

#[tokio::test]
async fn account_switch_drops_incoming_tracing_without_losing_business_headers() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let transport = StubInferenceTransport::success();
    let provider = provider(StubSelector::success(), transport.clone()).await;
    let state = ProviderSessionState::new(
        "xai",
        object(json!({
            "account_id":account_id("previous").as_str(), "session_id":"previous-session",
            "transcript":[], "instructions":null, "response_stored":false
        })),
    )
    .unwrap();
    let request = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", object(json!({"model":MODEL,"input":"next"})))
            .unwrap()
            .with_context(object(json!({"opaque_request_headers":[
                ["traceparent",STANDARD.encode(b"old-trace")],
                ["baggage",STANDARD.encode(b"old-account")],
                ["x-compactions-remaining",STANDARD.encode(b"1")]
            ]}))),
    )
    .with_provider_session_state(state);
    let context = context(CancellationToken::new(), None);
    let events = provider
        .execute(
            provider_request_with_operation("xai", Operation::Generate(request)),
            context,
        )
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let requests = transport.requests.lock().unwrap();
    let headers = requests[0].headers();
    assert!(headers.iter().all(|header| !matches!(
        header.name().to_ascii_lowercase().as_str(),
        "traceparent" | "tracestate" | "sentry-trace" | "baggage"
    )));
    assert!(headers.iter().any(
        |header| header.name() == "x-compactions-remaining" && header.value().as_ref() == b"1"
    ));
}

#[tokio::test]
async fn client_key_isolates_grok_session_headers_and_conversation_groups() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let transport = StubInferenceTransport::sequence((0..3).map(|_| InferenceMode::Success));
    let provider = provider(StubSelector::success(), transport.clone()).await;
    for client in ["key_tenant_a", "key_tenant_a", "key_tenant_b"] {
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", object(json!({"model":MODEL,"input":"hello"})))
                .unwrap()
                .with_context(object(json!({"opaque_request_headers":[
                    ["x-grok-session-id",STANDARD.encode(b"client-session")],
                    ["x-grok-conv-group-id",STANDARD.encode(b"client-group")]
                ]}))),
        ));
        let context = AttemptContext::new(
            gateway_core::engine::RequestAttemptContext::new(
                ModelRequestId::new("req_tenant_fixture").unwrap(),
                ClientApiKeyId::new(client).unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            selection_policy(),
            AccountAttemptContext::new(BTreeSet::new(), None, None),
            None,
            CancellationToken::new(),
        );
        let events = provider
            .execute(provider_request_with_operation("xai", operation), context)
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(events.iter().all(Result::is_ok));
    }
    let requests = transport.requests.lock().unwrap();
    for (name, original) in [
        ("x-grok-session-id", b"client-session".as_slice()),
        ("x-grok-conv-group-id", b"client-group".as_slice()),
    ] {
        let values = requests
            .iter()
            .map(|request| {
                request
                    .headers()
                    .iter()
                    .find(|header| header.name() == name)
                    .unwrap()
                    .value()
            })
            .collect::<Vec<_>>();
        assert_eq!(values[0], values[1]);
        assert_ne!(values[0], values[2]);
        assert_ne!(values[0].as_ref(), original);
    }
}
