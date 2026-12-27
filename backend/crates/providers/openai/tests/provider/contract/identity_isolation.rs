use super::*;

#[tokio::test]
async fn same_account_preserves_current_mirrors_across_turn_ids() {
    let request = capture_turn_state_request_with_mirrors(
        "req_changed_turn_mirrors",
        Some("old"),
        Some("new"),
        Some("current-state"),
        true,
    )
    .await;
    assert_eq!(request.headers["x-codex-turn-state"], "current-state");
    let body = captured_request_body(&request);
    assert_eq!(body["turn_state"], "current-state");
    assert_eq!(
        body["client_metadata"]["x-codex-turn-state"],
        "current-state"
    );
    assert_eq!(body["client_metadata"]["turnState"], "current-state");
    assert_eq!(body["client_metadata"]["keep"], "business");
    assert_eq!(body["input"][0]["content"][0]["text"], "current input");
    for raw in [
        body["turn_metadata"].as_str().unwrap(),
        body["client_metadata"]["turn_metadata"].as_str().unwrap(),
        request.headers["x-codex-turn-metadata"].to_str().unwrap(),
    ] {
        assert!(raw.is_ascii(), "new-turn metadata must remain ASCII JSON");
        let fields: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(fields["turn_state"], "current-state");
        assert_eq!(fields["keep"], "business");
        assert_eq!(fields["workspace"], "/tmp/\u{4e2d}\u{6587}/\u{1f680}");
    }
}

#[tokio::test]
async fn matching_turn_preserves_explicit_state_and_business_content() {
    let request = capture_turn_state_request_with_mirrors(
        "req_matching_turn_mirrors",
        Some("same"),
        Some("same"),
        Some("current-state"),
        true,
    )
    .await;
    assert_eq!(
        captured_header_values(&request, "x-codex-turn-state"),
        vec![b"current-state".to_vec()]
    );
    assert_eq!(
        captured_request_body(&request)["client_metadata"]["keep"],
        "business"
    );
}

#[test]
fn content_preference_never_becomes_a_continuation_identity() {
    let accounts = Arc::new(MemoryAccountStore::default());
    let provider = provider(&accounts);
    let affinity = |input| {
        let request = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                json!({"model":"gpt-5.4","instructions":"shared","input":input})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap(),
        ));
        provider
            .request_observation(&request, &ClientApiKeyId::new("test-key").unwrap())
            .continuation
            .affinity_hash
    };
    let string = affinity(json!("first"));
    assert!(string.is_none());
    assert_eq!(string, affinity(json!("different")));
    assert_eq!(string, affinity(json!([{"role":"user","content":"first"}])));
    assert_eq!(
        string,
        affinity(json!([{
            "role":"user","content":[{"type":"input_text","text":"first"}]
        }]))
    );
}

fn scoped_context(request_id: &str, client_key: &str, account: &str) -> AttemptContext {
    scoped_context_with_profile(request_id, client_key, account, None)
}

fn scoped_context_with_profile(
    request_id: &str,
    client_key: &str,
    account: &str,
    profile: Option<Arc<OpaqueProviderData>>,
) -> AttemptContext {
    scoped_context_with_location(request_id, client_key, account, profile, None)
}

fn scoped_context_with_location(
    request_id: &str,
    client_key: &str,
    account: &str,
    profile: Option<Arc<OpaqueProviderData>>,
    location: Option<gateway_core::account::RequestLocation>,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(format!("req_{request_id}")).unwrap(),
            ClientApiKeyId::new(client_key).unwrap(),
        )
        .with_request_profile(profile)
        .with_request_location(location),
        NonZeroU32::new(1).unwrap(),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::diagnostic(
            BTreeSet::new(),
            ProviderAccountId::new(account).unwrap(),
            None,
        ),
        None,
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn frozen_request_profile_survives_publication_without_reusing_account_identity() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        for account in ["acct_profile_first", "acct_profile_second"] {
            create_account(&store, account).await;
        }
        let http = MockServer::start().await;
        let (url, ws_server) = if websocket {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let mut captures = Vec::new();
                let mut sockets = Vec::new();
                for _ in 0..3 {
                    let (socket, _) = listener.accept().await.unwrap();
                    let headers = Arc::new(Mutex::new(None));
                    let captured = headers.clone();
                    let mut socket = crate::transport::accept_codex_test_websocket_with(
                        socket,
                        move |request, response| {
                            *captured.lock().unwrap() = Some(request.headers().clone());
                            response.headers_mut().insert(
                                "sec-websocket-extensions",
                                "permessage-deflate".parse().unwrap(),
                            );
                        },
                    )
                    .await;
                    let frame = socket.next().await.unwrap().unwrap();
                    let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    super::generate_compat::send_completion(&mut socket, "resp_profile").await;
                    captures.push((headers.lock().unwrap().take().unwrap(), body));
                    // Keep earlier connections alive to prove identity/profile pool isolation.
                    sockets.push(socket);
                }
                captures
            });
            (url, Some(server))
        } else {
            Mock::given(method("POST"))
                .and(path("/codex/responses"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(CAPTURE_COMPLETED_SSE),
                )
                .expect(3)
                .mount(&http)
                .await;
            (http.uri(), None)
        };
        let state = wire_profile();
        let old_ua = state.snapshot().user_agent();
        let provider = provider_and_quota_with_profile(
            &store,
            Arc::new(MemorySessionAffinity::default()),
            url,
            Arc::new(TestLeaseCoordinator::default()),
            0,
            state.clone(),
        )
        .0;
        let frozen = Arc::new(provider.resolve_request_profile().unwrap().unwrap());
        for (index, account) in [
            "acct_profile_first",
            "acct_profile_second",
            "acct_profile_second",
        ]
        .into_iter()
        .enumerate()
        {
            if index == 1 {
                state.update_bundled_release(
                    &provider_openai::transport::profile::CodexBundledReleaseProfile {
                        codex_version: "0.155.0".to_owned(),
                        desktop_version: "26.999.12345".to_owned(),
                        desktop_build: "2".to_owned(),
                        chromium_major: None,
                        verified_at: Utc::now(),
                    },
                );
            }
            let profile = if index < 2 {
                Arc::clone(&frozen)
            } else {
                Arc::new(provider.resolve_request_profile().unwrap().unwrap())
            };
            consume_identity_request(
                &provider,
                correlation_request(websocket),
                scoped_context_with_profile("profile-retry", "key-profile", account, Some(profile)),
            )
            .await;
        }
        let captures = if let Some(server) = ws_server {
            timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap()
        } else {
            http.received_requests()
                .await
                .unwrap()
                .into_iter()
                .map(|request| (request.headers.clone(), captured_request_body(&request)))
                .collect()
        };
        assert_eq!(captures[0].0["user-agent"], old_ua);
        assert_eq!(captures[1].0["user-agent"], old_ua);
        assert_eq!(captures[2].0["user-agent"], state.snapshot().user_agent());
        assert_eq!(captures[1].0["session-id"], captures[2].0["session-id"]);
        assert_eq!(
            captures[1].1["prompt_cache_key"],
            captures[2].1["prompt_cache_key"]
        );
        assert_ne!(
            captures[0].0["authorization"],
            captures[1].0["authorization"]
        );
        assert_ne!(
            captures[0].1["client_metadata"]["x-codex-installation-id"],
            captures[1].1["client_metadata"]["x-codex-installation-id"]
        );
        assert_ne!(captures[0].0["thread-id"], captures[1].0["thread-id"]);
        assert_eq!(captures[1].0["thread-id"], captures[2].0["thread-id"]);
        assert_ne!(captures[0].0["session-id"], captures[1].0["session-id"]);
        assert_ne!(
            captures[0].1["prompt_cache_key"],
            captures[1].1["prompt_cache_key"]
        );
        assert_eq!(captures[0].1["turn_id"], captures[1].1["turn_id"]);
        assert_eq!(captures[1].1["turn_id"], captures[2].1["turn_id"]);
        assert_eq!(
            captures[1].1["client_metadata"]["x-codex-installation-id"],
            captures[2].1["client_metadata"]["x-codex-installation-id"]
        );
        for ((headers, body), account) in captures.iter().zip([
            "acct_profile_first",
            "acct_profile_second",
            "acct_profile_second",
        ]) {
            assert_eq!(
                headers["x-codex-installation-id"].to_str().unwrap(),
                body["client_metadata"]["x-codex-installation-id"]
                    .as_str()
                    .unwrap()
            );
            assert_eq!(headers["traceparent"], "synthetic-trace");
            assert_eq!(headers["tracestate"], "vendor=synthetic");
            assert_eq!(headers["sentry-trace"], "synthetic-trace");
            assert_eq!(
                headers
                    .get_all("baggage")
                    .iter()
                    .map(|v| v.to_str().unwrap())
                    .collect::<Vec<_>>(),
                ["sentry-environment=synthetic", "sentry-release=synthetic"]
            );
            for (name, value) in [
                ("sentry-trace", "synthetic-trace"),
                ("baggage", "sentry-environment=synthetic"),
            ] {
                assert_eq!(body[name], value);
                assert_eq!(body["turnMetadata"][name], value);
                assert_eq!(
                    body["client_metadata"][format!("ws_request_header_{name}")],
                    value
                );
            }
            let metadata: Value =
                serde_json::from_str(headers["x-codex-turn-metadata"].to_str().unwrap()).unwrap();
            let nested: Value = serde_json::from_str(
                body["client_metadata"]["x-codex-turn-metadata"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            for fields in [&metadata, &nested] {
                assert_eq!(fields["sentry-trace"], "synthetic-trace");
                assert_eq!(fields["baggage"], "sentry-environment=synthetic");
                assert_eq!(fields["turn_id"], "shared-turn");
                assert_eq!(fields["keep"], "business");
            }
            assert_eq!(body["turn_id"], "shared-turn");
            assert_eq!(metadata["turn_id"], body["turn_id"]);
            assert_eq!(
                body["input"][0]["internal_chat_message_metadata_passthrough"]["turn_id"],
                body["turn_id"]
            );
            let selected = store
                .repository()
                .load_runtime_credential(&store.account(account).unwrap())
                .await
                .unwrap();
            assert_eq!(
                body["client_metadata"]["x-codex-installation-id"],
                selected.installation_id
            );
        }
    }
}

#[tokio::test]
async fn proxy_location_precedence_preserves_fallback_identity_on_http_and_ws() {
    use gateway_core::account::RequestLocation;
    const ACCOUNT: &str = "acct_proxy_location";
    let global = RequestLocation {
        country: "US".into(),
        region: "California".into(),
        city: "Los Angeles".into(),
        timezone: chrono_tz::America::Los_Angeles,
    };
    let proxy = RequestLocation {
        country: "JP".into(),
        region: "Tokyo".into(),
        city: "Tokyo".into(),
        timezone: chrono_tz::Asia::Tokyo,
    };
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, ACCOUNT).await;
        let mut identities = Vec::new();
        for (enabled, proxy_location, global_location, expected) in [
            (false, Some(proxy.clone()), Some(global.clone()), "Tokyo"),
            (false, None, Some(global.clone()), "London"),
            (true, None, None, "London"),
            (true, None, Some(global.clone()), "Los Angeles"),
            (true, Some(proxy.clone()), Some(global.clone()), "Tokyo"),
        ] {
            let http = MockServer::start().await;
            let (url, ws_server) = if websocket {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = accept_codex_test_websocket(socket).await;
                    let frame = socket.next().await.unwrap().unwrap();
                    let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    super::generate_compat::send_completion(&mut socket, "resp_location").await;
                    body
                });
                (url, Some(server))
            } else {
                Mock::given(method("POST"))
                    .and(path("/codex/responses"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .insert_header("content-type", "text/event-stream")
                            .set_body_string(CAPTURE_COMPLETED_SSE),
                    )
                    .expect(1)
                    .mount(&http)
                    .await;
                (http.uri(), None)
            };
            let (proxy_url, proxy_task) = location_test_proxy(&url).await;
            store.set_outbound_proxy(
                ACCOUNT,
                gateway_core::account::OutboundProxy::parse(&proxy_url).unwrap(),
            );
            store.set_request_location(ACCOUNT, proxy_location);
            // No explicit thread/cache key: exercise CPR's content fallback.
            let body = json!({
                "model":"gpt-5.4", "input":"same unmarked question",
                "prompt_cache_retention":"24h",
                "tools":[{"type":"web_search","user_location":{"city":"London","timezone":"Europe/London"}}]
            });
            let request = GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                    .unwrap()
                    .with_context(Map::from_iter([("use_websocket".into(), json!(websocket))])),
            );
            let request_context = RequestAttemptContext::new(
                ModelRequestId::new("req_proxy_location").unwrap(),
                ClientApiKeyId::new("key-proxy-location").unwrap(),
            )
            .with_request_location(global_location.filter(|_| enabled));
            let context = AttemptContext::new(
                request_context,
                NonZeroU32::new(1).unwrap(),
                SystemTime::now() + Duration::from_secs(30),
                account_policy(),
                AccountAttemptContext::diagnostic(
                    BTreeSet::new(),
                    ProviderAccountId::new(ACCOUNT).unwrap(),
                    None,
                ),
                None,
                CancellationToken::new(),
            )
            .with_request_tuning(gateway_core::routing::RequestTuning {
                openai_location_override_enabled: enabled,
                ..Default::default()
            });
            consume_identity_request(&qx_provider(&store, url), request, context).await;
            let captured = if let Some(server) = ws_server {
                timeout(Duration::from_secs(5), server)
                    .await
                    .unwrap()
                    .unwrap()
            } else {
                let requests = http.received_requests().await.unwrap();
                let body = captured_request_body(&requests[0]);
                assert_account_installation_identity(&requests[0]);
                body
            };
            let selected = store
                .repository()
                .load_runtime_credential(&store.account(ACCOUNT).unwrap())
                .await
                .unwrap();
            assert_eq!(
                captured["client_metadata"]["x-codex-installation-id"],
                selected.installation_id
            );
            assert_eq!(captured["tools"][0]["user_location"]["city"], expected);
            assert!(captured.get("prompt_cache_retention").is_none());
            assert!(captured["client_metadata"]["x-codex-installation-id"].is_string());
            assert!(captured["client_metadata"].get("installation_id").is_none());
            identities.push(captured["prompt_cache_key"].clone());
            proxy_task.abort();
            let _ = proxy_task.await;
        }
        // Official overlays are applied after identity selection, including when toggled.
        assert!(identities.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

pub(super) fn qx_provider(store: &Arc<MemoryAccountStore>, url: String) -> CodexProvider {
    let selected = wire_profile().snapshot();
    provider_and_quota_with_profile(
        store,
        Arc::new(MemorySessionAffinity::default()),
        url,
        Arc::new(TestLeaseCoordinator::default()),
        0,
        CodexWireProfileState::new(selected),
    )
    .0
}

async fn location_test_proxy(target: &str) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let target = url::Url::parse(target).unwrap();
    let address = (
        target.host_str().unwrap().to_owned(),
        target.port().unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut downstream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(head.len() < 65536);
            head.push(downstream.read_u8().await.unwrap());
        }
        let mut upstream = tokio::net::TcpStream::connect(address).await.unwrap();
        if head.starts_with(b"CONNECT ") {
            downstream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
        } else {
            upstream.write_all(&head).await.unwrap();
        }
        let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
    });
    (url, task)
}

#[tokio::test]
async fn location_switch_controls_actual_http_and_ws_payloads_without_changing_identity() {
    const ACCOUNT: &str = "acct_location_switch";
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, ACCOUNT).await;
        let mut identities = Vec::new();
        for enabled in [false, true] {
            let http = MockServer::start().await;
            let (url, ws_server) = if websocket {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = accept_codex_test_websocket(socket).await;
                    let frame = socket.next().await.unwrap().unwrap();
                    let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    super::generate_compat::send_completion(&mut socket, "resp_location").await;
                    body
                });
                (url, Some(server))
            } else {
                Mock::given(method("POST"))
                    .and(path("/codex/responses"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .insert_header("content-type", "text/event-stream")
                            .set_body_string(CAPTURE_COMPLETED_SSE),
                    )
                    .expect(1)
                    .mount(&http)
                    .await;
                (http.uri(), None)
            };
            let body = json!({
                "model":"gpt-5.4", "input":[
                    {"role":"user", "content":[{"type":"input_text", "text":"<environment_context><timezone>UTC</timezone></environment_context>"}]},
                    {"role":"user", "content":[{"type":"input_text", "text":"<environment_context><timezone>UTC</timezone></environment_context>"}],
                        "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}},
                    {"role":"user", "content":"same question"}
                ],
                "thread_id":"location-thread", "session_id":"location-session",
                "tools":[{"type":"web_search","user_location":{"city":"London","timezone":"Europe/London"}}]
            });
            let request = GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                    .unwrap()
                    .with_context(Map::from_iter([(
                        "use_websocket".to_owned(),
                        json!(websocket),
                    )])),
            );
            consume_identity_request(
                &qx_provider(&store, url),
                request,
                scoped_context_with_location(
                    "location-switch",
                    "key-location",
                    ACCOUNT,
                    None,
                    enabled.then(|| wire_profile().snapshot().location),
                ),
            )
            .await;
            let captured = if let Some(server) = ws_server {
                timeout(Duration::from_secs(5), server)
                    .await
                    .unwrap()
                    .unwrap()
            } else {
                captured_request_body(&http.received_requests().await.unwrap()[0])
            };
            assert_eq!(
                captured["tools"][0]["user_location"]["city"],
                if enabled { "Auckland" } else { "London" }
            );
            assert_eq!(body["tools"][0]["user_location"]["city"], "London");
            assert_eq!(
                captured["input"][0]["content"][0]["text"],
                if enabled {
                    "<environment_context><timezone>Pacific/Auckland</timezone></environment_context>"
                } else {
                    "<environment_context><timezone>UTC</timezone></environment_context>"
                }
            );
            assert_eq!(captured["input"][1], body["input"][1]);
            identities.push(captured["prompt_cache_key"].clone());
        }
        assert_eq!(identities[0], identities[1]);
    }
}

#[tokio::test]
async fn generate_compatibility_matches_wire_and_session_facts_in_both_profiles_and_transports() {
    const ACCOUNT: &str = "acct_generate_compat";
    for qx in [false, true] {
        for websocket in [false, true] {
            for store_value in [
                None,
                Some(json!(true)),
                Some(json!(false)),
                Some(Value::Null),
            ] {
                let store = Arc::new(MemoryAccountStore::default());
                create_account(&store, ACCOUNT).await;
                let http = MockServer::start().await;
                let (url, ws_server) = if websocket {
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let url = format!("http://{}", listener.local_addr().unwrap());
                    let server = tokio::spawn(async move {
                        let (socket, _) = listener.accept().await.unwrap();
                        let mut socket = accept_codex_test_websocket(socket).await;
                        let frame = socket.next().await.unwrap().unwrap();
                        let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                        super::generate_compat::send_completion(&mut socket, "resp_compat").await;
                        body
                    });
                    (url, Some(server))
                } else {
                    Mock::given(method("POST"))
                        .and(path("/codex/responses"))
                        .respond_with(
                            ResponseTemplate::new(200)
                                .insert_header("content-type", "text/event-stream")
                                .set_body_string(CAPTURE_COMPLETED_SSE),
                        )
                        .expect(1)
                        .mount(&http)
                        .await;
                    (http.uri(), None)
                };
                let provider = if qx {
                    qx_provider(&store, url)
                } else {
                    provider_with_base_url(&store, url)
                };
                let (input, expected_input) = if store_value.as_ref() == Some(&json!(true)) {
                    super::generate_compat::item_id_fixture()
                } else {
                    (
                        json!("  hello\n"),
                        json!([{
                            "type":"message", "role":"user",
                            "content":[{"type":"input_text","text":"  hello\n"}]
                        }]),
                    )
                };
                let mut body = json!({
                    "model":"gpt-5.4", "input":input, "stream":false,
                    "session_id":"compat-session", "thread_id":"compat-thread",
                    "top_p":0.8, "frequency_penalty":0.2, "presence_penalty":0.3,
                    "max_completion_tokens":100, "max_output_tokens":100, "temperature":0.7,
                    "future_field":{"keep":true}, "service_tier":"fast"
                });
                if let Some(value) = store_value {
                    body["store"] = value;
                }
                let request = GenerateRequest::from_protocol_payload(
                    ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                        .unwrap()
                        .with_context(Map::from_iter([(
                            "use_websocket".to_owned(),
                            json!(websocket),
                        )])),
                );
                let state = consume_identity_request(
                    &provider,
                    request,
                    scoped_context("compat", "key-compat", ACCOUNT),
                )
                .await
                .unwrap();
                let captured = if let Some(server) = ws_server {
                    timeout(Duration::from_secs(5), server)
                        .await
                        .unwrap()
                        .unwrap()
                } else {
                    captured_request_body(&http.received_requests().await.unwrap()[0])
                };
                assert_eq!(
                    captured.get("store"),
                    Some(body.get("store").unwrap_or(&Value::Bool(false)))
                );
                assert_eq!(captured["stream"], true);
                assert_eq!(captured["input"], expected_input);
                assert_eq!(captured["service_tier"], "priority");
                assert_eq!(captured["future_field"], body["future_field"]);
                for field in [
                    "top_p",
                    "frequency_penalty",
                    "presence_penalty",
                    "max_completion_tokens",
                ] {
                    assert!(captured.get(field).is_none(), "{field}");
                }
                assert!(captured.get("max_output_tokens").is_none());
                assert!(captured.get("temperature").is_none());
                assert_eq!(
                    state.payload()["continuation_scope"],
                    if captured["store"] == true {
                        "persisted"
                    } else {
                        "replay_required"
                    }
                );
            }
        }
    }
}

fn correlation_request(websocket: bool) -> GenerateRequest {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let metadata = json!({"turn_id":"shared-turn", "keep":"business",
        "sentry-trace":"synthetic-trace", "baggage":"sentry-environment=synthetic"});
    GenerateRequest::from_protocol_payload(ProtocolPayload::json_object("openai", json!({
        "model":"gpt-5.4", "instructions":"stable", "session_id":"raw-session", "thread_id":"raw-thread", "turn_id":"shared-turn",
        "prompt_cache_key":"stable-profile-cache",
        "sentry-trace":"synthetic-trace", "baggage":"sentry-environment=synthetic",
        "turnMetadata":metadata,
        "client_metadata": {
            "x-codex-turn-metadata":metadata.to_string(),
            "ws_request_header_sentry-trace":"synthetic-trace",
            "ws_request_header_baggage":"sentry-environment=synthetic"
        },
        "input":[{"role":"user", "content":"hello", "internal_chat_message_metadata_passthrough":{"turn_id":"shared-turn"}}]
    }).as_object().unwrap().clone()).unwrap().with_context(Map::from_iter([
        ("use_websocket".to_owned(), json!(websocket)),
        ("turn_metadata".to_owned(), json!(metadata.to_string())),
        ("opaque_request_headers".to_owned(), json!([
            ["traceparent", STANDARD.encode("synthetic-trace")],
            ["tracestate", STANDARD.encode("vendor=synthetic")],
            ["Sentry-Trace", STANDARD.encode("synthetic-trace")],
            ["baggage", STANDARD.encode("sentry-environment=synthetic")],
            ["baggage", STANDARD.encode("sentry-release=synthetic")]
        ])),
    ])))
}

fn identity_request(input: Value, explicit: bool, websocket: bool) -> GenerateRequest {
    let mut body = json!({"model":"gpt-5.4","input":input,"instructions":"stable"});
    if explicit {
        body["session_id"] = json!("raw-session");
        body["thread_id"] = json!("raw-thread");
        body["prompt_cache_key"] = json!("raw-client-cache");
    }
    GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
            .unwrap()
            .with_context(Map::from_iter([
                ("use_websocket".to_owned(), json!(websocket)),
                ("client_api_key_id".to_owned(), json!("untrusted-key")),
            ])),
    )
}

async fn consume_identity_request(
    provider: &CodexProvider,
    request: GenerateRequest,
    context: AttemptContext,
) -> Option<ProviderSessionState> {
    let mut stream = provider
        .execute(
            planned_request("openai", Operation::Generate(request)),
            context,
        )
        .await
        .unwrap();
    let mut state = None;
    while let Some(event) = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
    {
        if let Some(update) = event.unwrap().session_update() {
            state = Some(update.clone());
        }
    }
    state
}

#[tokio::test]
async fn qx_provider_projects_http_identity_after_account_selection_with_trusted_key() {
    let store = Arc::new(MemoryAccountStore::default());
    for account in ["acct_scope_same", "acct_scope_new"] {
        create_account(&store, account).await;
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(4)
        .mount(&server)
        .await;
    let provider = qx_provider(&store, server.uri());
    for (index, key, account) in [
        (0, "key-a", "acct_scope_same"),
        (1, "key-a", "acct_scope_same"),
        (2, "key-b", "acct_scope_same"),
        (3, "key-a", "acct_scope_new"),
    ] {
        let state = consume_identity_request(
            &provider,
            identity_request(json!("hello"), true, false),
            scoped_context(&format!("req-{index}"), key, account),
        )
        .await
        .unwrap();
        assert_eq!(state.payload()["client_api_key_id"], key);
        assert_eq!(state.payload()["identity_seed"]["session"], "raw-session");
        assert_eq!(state.payload()["identity_seed"]["thread"], "raw-thread");
    }
    let requests = server.received_requests().await.unwrap();
    let mut threads = Vec::new();
    let mut devices = Vec::new();
    for (request, account) in requests.iter().zip([
        "acct_scope_same",
        "acct_scope_same",
        "acct_scope_same",
        "acct_scope_new",
    ]) {
        let body = captured_request_body(request);
        let thread = request.headers["thread-id"].to_str().unwrap();
        assert_ne!(thread, "raw-thread");
        assert_ne!(body["prompt_cache_key"], thread);
        assert_eq!(
            hex::decode(body["prompt_cache_key"].as_str().unwrap())
                .unwrap()
                .len(),
            32
        );
        assert_eq!(request.headers["x-client-request-id"], thread);
        assert_eq!(request.headers["x-codex-window-id"], format!("{thread}:0"));
        assert_eq!(body["input"][0]["content"][0]["text"], "hello");
        assert_account_installation_identity(request);
        let selected = store
            .repository()
            .load_runtime_credential(&store.account(account).unwrap())
            .await
            .unwrap();
        assert_eq!(
            body["client_metadata"]["x-codex-installation-id"],
            selected.installation_id
        );
        threads.push(thread.to_owned());
        devices.push(body["client_metadata"]["x-codex-installation-id"].clone());
    }
    assert_eq!(threads[0], threads[1]);
    assert_ne!(threads[0], threads[2]);
    assert_ne!(threads[0], threads[3]);
    assert_eq!(devices[0], devices[2]);
    assert_ne!(devices[0], devices[3]);
}

#[tokio::test]
async fn qx_saved_seed_preserves_unmarked_continuation_and_rejects_other_key_before_send() {
    const ACCOUNT: &str = "acct_scope_same";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(2)
        .mount(&server)
        .await;
    let provider = qx_provider(&store, server.uri());
    let state = consume_identity_request(
        &provider,
        identity_request(json!("first"), false, false),
        scoped_context("req-first", "key-a", ACCOUNT),
    )
    .await
    .unwrap();
    let followup = identity_request(json!("incremental followup"), false, false)
        .with_provider_session_state(state);
    let error = match provider
        .execute(
            planned_request("openai", Operation::Generate(followup.clone())),
            scoped_context("req-wrong-owner", "key-b", ACCOUNT),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("foreign caller must be rejected before upstream send"),
    };
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    consume_identity_request(
        &provider,
        followup,
        scoped_context("req-followup", "key-a", ACCOUNT),
    )
    .await;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests[0].headers["thread-id"],
        requests[1].headers["thread-id"]
    );
    assert_eq!(
        captured_request_body(&requests[1])["input"][0]["content"][0]["text"],
        "incremental followup"
    );
}

#[tokio::test]
async fn qx_saved_seed_survives_location_change_without_accepting_a_foreign_key() {
    const ACCOUNT: &str = "acct_location_continuation";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(2)
        .mount(&server)
        .await;
    let first_provider = qx_provider(&store, server.uri());
    let mut profile = wire_profile().snapshot();
    profile.location = Default::default();
    let next_provider = provider_and_quota_with_profile(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
        0,
        CodexWireProfileState::new(profile),
    )
    .0;
    let request = || {
        GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                json!({
                    "model": "gpt-5.4", "input": "same unmarked question",
                    "tools": [{"type": "web_search"}]
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .unwrap()
            .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))])),
        )
    };
    let state = consume_identity_request(
        &first_provider,
        request(),
        scoped_context_with_location(
            "location-first",
            "key-a",
            ACCOUNT,
            None,
            Some(wire_profile().snapshot().location),
        ),
    )
    .await
    .unwrap();
    let followup = request().with_provider_session_state(state);
    let error = match next_provider
        .execute(
            planned_request("openai", Operation::Generate(followup.clone())),
            scoped_context("location-wrong-key", "key-b", ACCOUNT),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("foreign owner must not reach the mock upstream"),
    };
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    consume_identity_request(
        &next_provider,
        followup,
        scoped_context_with_location(
            "location-next",
            "key-a",
            ACCOUNT,
            None,
            Some(Default::default()),
        ),
    )
    .await;
    let requests = server.received_requests().await.unwrap();
    let first = captured_request_body(&requests[0]);
    let next = captured_request_body(&requests[1]);
    assert_eq!(first["tools"][0]["user_location"]["city"], "Auckland");
    assert_eq!(next["tools"][0]["user_location"]["city"], "Piketon");
    assert_eq!(first["prompt_cache_key"], next["prompt_cache_key"]);
    assert_eq!(
        first["client_metadata"]["x-codex-installation-id"],
        next["client_metadata"]["x-codex-installation-id"]
    );
    for request in &requests {
        assert_account_installation_identity(request);
    }
    for header in ["thread-id", "session-id"] {
        assert_eq!(
            requests[0].headers[header], requests[1].headers[header],
            "{header}"
        );
    }
}

#[tokio::test]
async fn provider_websocket_pool_isolates_keys_in_native_and_qx_policies() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    const ACCOUNT: &str = "acct_scope_same";
    for qx in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, ACCOUNT).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut captures = Vec::new();
            for count in [2, 1] {
                let (socket, _) = listener.accept().await.unwrap();
                let headers = Arc::new(Mutex::new(None));
                let captured = headers.clone();
                let mut socket = crate::transport::accept_codex_test_websocket_with(
                    socket,
                    move |request, response| {
                        *captured.lock().unwrap() = Some(request.headers().clone());
                        response.headers_mut().insert(
                            "sec-websocket-extensions",
                            "permessage-deflate".parse().unwrap(),
                        );
                    },
                )
                .await;
                let mut bodies = Vec::new();
                for _ in 0..count {
                    let frame = socket.next().await.unwrap().unwrap();
                    bodies.push(serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap());
                    super::generate_compat::send_completion(&mut socket, "resp_identity").await;
                }
                captures.push((headers.lock().unwrap().take().unwrap(), bodies));
            }
            captures
        });
        let provider = if qx {
            qx_provider(&store, url)
        } else {
            provider_with_base_url(&store, url)
        };
        for (index, key) in ["key-a", "key-a", "key-b"].into_iter().enumerate() {
            let body = json!({
                "model":"gpt-5.4", "input":"hello", "instructions":"stable",
                "session_id":"raw-session", "thread_id":"raw-thread",
                "prompt_cache_key":"raw-client-cache",
                "client_metadata": if index == 0 {
                    json!({"installation_id":"old-device"})
                } else {
                    json!({})
                }
            });
            let mut request_context = Map::from_iter([("use_websocket".into(), json!(true))]);
            if index < 2 {
                request_context.insert(
                    "opaque_request_headers".into(),
                    json!([
                        [
                            "Sentry-Trace",
                            STANDARD.encode(format!("synthetic-trace-{index}"))
                        ],
                        [
                            "baggage",
                            STANDARD.encode(format!("sentry-trace_id=synthetic-{index}"))
                        ]
                    ]),
                );
            }
            let generate = GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                    .unwrap()
                    .with_context(request_context),
            )
            .with_provider_session_state(
                ProviderSessionState::new(
                    "openai",
                    json!({
                        "account_id":ACCOUNT,
                        "conversation_id":"same-local-conversation",
                        "continuation_scope":"persisted"
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                )
                .unwrap(),
            );
            consume_identity_request(
                &provider,
                websocket_fixture_request(generate),
                scoped_context(&format!("ws-{qx}-{index}"), key, ACCOUNT),
            )
            .await;
        }
        let captures = timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(captures.len(), 2);
        let (opening, frames) = &captures[0];
        assert_eq!(
            opening["x-codex-installation-id"].to_str().unwrap(),
            frames[0]["client_metadata"]["x-codex-installation-id"]
                .as_str()
                .unwrap()
        );
        assert_eq!(
            frames.len(),
            2,
            "trace-only changes and removing the legacy alias must reuse the owning socket"
        );
        assert_eq!(
            frames[0]["client_metadata"]["installation_id"],
            frames[0]["client_metadata"]["x-codex-installation-id"]
        );
        let selected = store
            .repository()
            .load_runtime_credential(&store.account(ACCOUNT).unwrap())
            .await
            .unwrap();
        for (index, (headers, bodies)) in captures.iter().enumerate() {
            assert_eq!(
                headers["x-codex-installation-id"].to_str().unwrap(),
                bodies[0]["client_metadata"]["x-codex-installation-id"]
                    .as_str()
                    .unwrap()
            );
            if index == 0 {
                assert_eq!(headers["sentry-trace"], "synthetic-trace-0");
                assert_eq!(headers["baggage"], "sentry-trace_id=synthetic-0");
            } else {
                assert!(!headers.contains_key("sentry-trace"));
                assert!(!headers.contains_key("baggage"));
            }
            for body in bodies {
                assert_eq!(
                    body["client_metadata"]["x-codex-installation-id"],
                    selected.installation_id
                );
            }
        }
        assert!(
            frames[1]["client_metadata"]
                .get("installation_id")
                .is_none()
        );
        assert_eq!(frames[0]["prompt_cache_key"], frames[1]["prompt_cache_key"]);
        if qx {
            let (first_headers, first_frames) = &captures[0];
            let (other_headers, other_frames) = &captures[1];
            let first_thread = first_headers["thread-id"].to_str().unwrap();
            assert_ne!(first_frames[0]["prompt_cache_key"], first_thread);
            assert_eq!(
                first_frames[1]["prompt_cache_key"],
                first_frames[0]["prompt_cache_key"]
            );
            assert_ne!(
                other_frames[0]["prompt_cache_key"],
                first_frames[0]["prompt_cache_key"]
            );
            assert_ne!(first_headers["thread-id"], other_headers["thread-id"]);
            assert_eq!(
                first_frames[0]["client_metadata"]["x-codex-installation-id"],
                other_frames[0]["client_metadata"]["x-codex-installation-id"]
            );
        }
    }
}

#[tokio::test]
async fn qx_new_thread_does_not_reuse_opening_headers_of_another_thread() {
    const ACCOUNT: &str = "acct_scope_same";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut workers = Vec::new();
        for count in [2, 1] {
            let (socket, _) = listener.accept().await.unwrap();
            workers.push(tokio::spawn(async move {
                let mut socket = accept_codex_test_websocket(socket).await;
                for _ in 0..count {
                    socket.next().await.unwrap().unwrap();
                    super::generate_compat::send_completion(&mut socket, "resp_thread").await;
                }
                // Keep the first socket healthy while the third request is routed.
                assert!(
                    timeout(Duration::from_millis(200), socket.next())
                        .await
                        .is_err()
                );
            }));
        }
        for worker in workers {
            worker.await.unwrap();
        }
    });
    let provider = qx_provider(&store, url);
    for (index, thread) in ["thread-a", "thread-a", "thread-b"].into_iter().enumerate() {
        let generate = generate_with_persisted_session_context(
            ACCOUNT,
            "same-local-conversation",
            "same-session",
            thread,
        );
        consume_identity_request(
            &provider,
            websocket_fixture_request(generate),
            scoped_context(&format!("thread-{index}"), "key-a", ACCOUNT),
        )
        .await;
    }
    timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

const KEY_INSTALLATION_SEED: &str = "3b11bc82-c666-417d-b9ff-2a34fd040385";

#[tokio::test]
async fn installation_seed_inherits_global_profile_without_changing_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_same").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(4)
        .mount(&server)
        .await;
    let profiles = wire_profile();
    let provider = provider_and_quota_with_profile(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
        0,
        profiles.clone(),
    )
    .0;
    let invalid = OpaqueProviderData::new(
        json!({
            "inherit": { "installationSeed": "invalid-id" }
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    assert_eq!(
        provider
            .resolve_key_request_profile(Some(&invalid))
            .unwrap_err()
            .diagnostic()
            .and_then(|diagnostic| diagnostic.code()),
        Some("request_profile_installation_seed_invalid")
    );
    for (index, installation_id) in [
        None,
        Some(KEY_INSTALLATION_SEED),
        None,
        Some(KEY_INSTALLATION_SEED),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 3 {
            profiles
                .apply_user_agent_override(
                    &gateway_core::provider_ports::ProviderUserAgentOverride::Configuration {
                        document: OpaqueProviderData::new(
                            json!({
                                "mode": "custom", "userAgent": "codex-tui/1.0.0"
                            })
                            .as_object()
                            .unwrap()
                            .clone(),
                        ),
                    },
                )
                .unwrap();
        }
        let configuration = OpaqueProviderData::new(
            json!({
                "inherit": { "installationSeed": installation_id }
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let profile = provider
            .resolve_key_request_profile(Some(&configuration))
            .unwrap()
            .unwrap();
        let payload = ProtocolPayload::json_object(
            "openai",
            json!({
                "model":"gpt-5.4","input":"hello","prompt_cache_key":"same-cache-key"
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap()
        .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                ),
                installation_context("req_device", "acct_scope_same", Some(profile)),
            )
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
    }
    let requests = server.received_requests().await.unwrap();
    let bodies = requests
        .iter()
        .map(captured_request_body)
        .collect::<Vec<_>>();
    for (request, body) in requests.iter().zip(&bodies) {
        assert_eq!(
            request.headers["x-codex-installation-id"].to_str().unwrap(),
            body["client_metadata"]["x-codex-installation-id"]
                .as_str()
                .unwrap()
        );
    }
    let id = |i: usize| &bodies[i]["client_metadata"]["x-codex-installation-id"];
    assert_ne!(id(0), KEY_INSTALLATION_SEED);
    assert_ne!(id(1), KEY_INSTALLATION_SEED);
    assert!(uuid::Uuid::parse_str(id(1).as_str().unwrap()).is_ok());
    assert_eq!(id(0), id(2));
    assert_eq!(id(1), id(3));
    assert_eq!(
        requests[0].headers["user-agent"],
        requests[1].headers["user-agent"]
    );
    assert_eq!(
        requests[0].headers["user-agent"],
        requests[2].headers["user-agent"]
    );
    assert_eq!(requests[3].headers["user-agent"], "codex-tui/1.0.0");
    assert_eq!(bodies[0]["prompt_cache_key"], bodies[1]["prompt_cache_key"]);
    assert_eq!(bodies[0]["prompt_cache_key"], bodies[2]["prompt_cache_key"]);
}

#[tokio::test]
async fn websocket_account_scoping_replaces_downstream_installation_header() {
    for owner in ["acct_scope_same", "acct_scope_old"] {
        let raw = r#"{"installation_id":"client-installation","future":true}"#;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_scope_same").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let base_url = format!("http://{}", listener.local_addr().expect("address"));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept websocket");
            let mut received_headers = None;
            let mut socket =
                crate::transport::accept_codex_test_websocket_with(socket, |request, _| {
                    received_headers = Some(request.headers().clone());
                })
                .await;
            let message = socket.next().await.expect("request").expect("valid frame");
            let body: Value = serde_json::from_str(message.to_text().expect("text")).expect("JSON");
            super::generate_compat::send_completion(&mut socket, "resp_installation").await;
            (received_headers.expect("opening headers"), body)
        });
        let payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("installation_id".to_owned(), json!("client-installation")),
                (
                    "client_metadata".to_owned(),
                    json!({
                        "x-codex-installation-id": "client-installation",
                        "x-codex-turn-metadata": raw
                    }),
                ),
            ]),
        )
        .expect("payload")
        .with_context(Map::from_iter([
            ("turn_metadata".to_owned(), json!(raw)),
            (
                "opaque_request_headers".to_owned(),
                json!([
                    [
                        "x-codex-installation-id",
                        STANDARD.encode(b"client-installation")
                    ],
                    ["x-codex-turn-metadata", STANDARD.encode(raw)]
                ]),
            ),
        ]));
        let provider = provider_with_base_url(&store, base_url);
        let configuration = OpaqueProviderData::new(json!({
            "mode": "custom", "userAgent": "codex-tui/1.0.0", "installationSeed": KEY_INSTALLATION_SEED
        }).as_object().unwrap().clone());
        let profile = provider
            .resolve_key_request_profile(Some(&configuration))
            .unwrap()
            .unwrap();
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                ),
                installation_context("req_installation_ws", owner, Some(profile)),
            )
            .await
            .expect("provider stream");
        while let Some(event) = stream.next().await {
            event.expect("successful websocket response");
        }
        let (header, body) = server.await.expect("server");
        let installation_id = body["client_metadata"]["x-codex-installation-id"]
            .as_str()
            .expect("account installation ID");
        assert_ne!(installation_id, KEY_INSTALLATION_SEED);
        assert!(uuid::Uuid::parse_str(installation_id).is_ok());
        assert_eq!(body["installation_id"], installation_id);
        assert_eq!(header["x-codex-installation-id"], installation_id);
        for encoded in [
            header["x-codex-turn-metadata"]
                .to_str()
                .expect("header metadata"),
            body["client_metadata"]["x-codex-turn-metadata"]
                .as_str()
                .expect("body metadata"),
        ] {
            assert_eq!(
                serde_json::from_str::<Value>(encoded).expect("turn metadata JSON"),
                json!({"installation_id": installation_id, "future": true}),
            );
        }
    }
}

fn installation_context(
    request: &str,
    account: &str,
    profile: Option<OpaqueProviderData>,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request).unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_request_profile(profile.map(Arc::new)),
        NonZeroU32::new(1).unwrap(),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(
            BTreeSet::new(),
            None,
            Some(ProviderAccountStateOwner::new(
                ProviderKind::new("openai").unwrap(),
                ProviderAccountId::new(account).unwrap(),
            )),
        )
        .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn installation_seed_scopes_devices_while_cache_follows_client_key_and_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_same").await;
    create_account(&store, "acct_scope_new").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(9)
        .mount(&server)
        .await;
    let mut provider = provider_with_base_url(&store, server.uri());
    let other_seed = "a3146f84-64b3-4759-9cf1-a8a001448930";
    for (index, (key, account, seed, version)) in [
        ("key_a", "acct_scope_same", None, "1.0.0"),
        (
            "key_a",
            "acct_scope_same",
            Some(KEY_INSTALLATION_SEED),
            "1.0.0",
        ),
        (
            "key_a",
            "acct_scope_new",
            Some(KEY_INSTALLATION_SEED),
            "1.0.0",
        ),
        (
            "key_b",
            "acct_scope_same",
            Some(KEY_INSTALLATION_SEED),
            "1.0.0",
        ),
        (
            "key_b",
            "acct_scope_new",
            Some(KEY_INSTALLATION_SEED),
            "1.0.0",
        ),
        (
            "key_a",
            "acct_scope_same",
            Some(KEY_INSTALLATION_SEED),
            "2.0.0",
        ),
        ("key_a", "acct_scope_same", Some(other_seed), "1.0.0"),
        ("key_a", "acct_scope_same", None, "1.0.0"),
        (
            "key_a",
            "acct_scope_same",
            Some(KEY_INSTALLATION_SEED),
            "1.0.0",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 8 {
            provider = provider_with_base_url(&store, server.uri());
        }
        let configuration = OpaqueProviderData::new(json!({
            "client": "cli", "platform": "linux", "versionMode": "fixed", "codexVersion": version,
            "installationSeed": seed
        }).as_object().unwrap().clone());
        let profile = provider
            .resolve_key_request_profile(Some(&configuration))
            .unwrap()
            .unwrap();
        let payload = ProtocolPayload::json_object(
            "openai",
            json!({"model":"gpt-5.4","input":"hello","prompt_cache_key":"same-cache-key"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap()
        .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
        let context = scoped_context_with_profile(
            &format!("req_seed_{index}"),
            key,
            account,
            Some(Arc::new(profile)),
        );
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                ),
                context,
            )
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
    }
    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<_> = requests.iter().map(captured_request_body).collect();
    let ids: Vec<_> = requests
        .iter()
        .zip(&bodies)
        .map(|(request, body)| {
            assert_eq!(
                request.headers["x-codex-installation-id"].to_str().unwrap(),
                body["client_metadata"]["x-codex-installation-id"]
                    .as_str()
                    .unwrap()
            );
            let id = body["client_metadata"]["x-codex-installation-id"]
                .as_str()
                .unwrap();
            assert!(uuid::Uuid::parse_str(id).is_ok());
            assert_ne!(id, KEY_INSTALLATION_SEED);
            assert_ne!(id, other_seed);
            assert!(!String::from_utf8_lossy(&request.body).contains(KEY_INSTALLATION_SEED));
            id
        })
        .collect();
    assert_eq!(ids[0], ids[7]);
    assert_eq!(ids[1], ids[5]);
    assert_eq!(ids[1], ids[8]);
    assert_eq!(
        [ids[0], ids[1], ids[2], ids[3], ids[4], ids[6]]
            .into_iter()
            .collect::<BTreeSet<_>>()
            .len(),
        6
    );
    assert_eq!(bodies[0]["prompt_cache_key"], bodies[7]["prompt_cache_key"]);
    assert_eq!(bodies[1]["prompt_cache_key"], bodies[5]["prompt_cache_key"]);
    assert_eq!(bodies[1]["prompt_cache_key"], bodies[8]["prompt_cache_key"]);
    // A device seed or UA change must not split a Client Key + account pair.
    for index in [1, 5, 6, 7, 8] {
        assert_eq!(
            bodies[index]["prompt_cache_key"],
            bodies[0]["prompt_cache_key"]
        );
    }
    let distinct = [0, 2, 3, 4].map(|index| bodies[index]["prompt_cache_key"].as_str().unwrap());
    assert_eq!(distinct.into_iter().collect::<BTreeSet<_>>().len(), 4);
}

#[tokio::test]
async fn native_responses_installation_identity_respects_core_version_and_guardian_role() {
    // Official outbound cases, using real native HTTP/WS transports instead of plugin middleware.
    const ID: &str = "x-codex-installation-id";
    for version in ["0.174.0", "0.176.0"] {
        for role in [
            None,
            Some("classifier"),
            Some("housekeeper"),
            Some("reviewer"),
        ] {
            for websocket in [false, true] {
                let store = Arc::new(MemoryAccountStore::default());
                create_account(&store, "acct_installation_role").await;
                let http = MockServer::start().await;
                let (url, ws_server) = if websocket {
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let url = format!("http://{}", listener.local_addr().unwrap());
                    let task = tokio::spawn(async move {
                        let (socket, _) = listener.accept().await.unwrap();
                        let mut headers = None;
                        let mut socket = crate::transport::accept_codex_test_websocket_with(
                            socket,
                            |request, _| {
                                headers = Some(request.headers().clone());
                            },
                        )
                        .await;
                        let frame = socket.next().await.unwrap().unwrap();
                        let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                        socket.send(Message::Text(json!({
                            "type":"response.completed", "response":{"id":"resp_role", "model":"gpt-5.4", "status":"completed", "output":[]}
                        }).to_string().into())).await.unwrap();
                        (headers.unwrap(), body)
                    });
                    (url, Some(task))
                } else {
                    Mock::given(method("POST"))
                        .respond_with(
                            ResponseTemplate::new(200)
                                .insert_header("content-type", "text/event-stream")
                                .set_body_string(CAPTURE_COMPLETED_SSE),
                        )
                        .expect(1)
                        .mount(&http)
                        .await;
                    (http.uri(), None)
                };
                let provider = provider_with_base_url(&store, url);
                let mut profile = wire_profile().snapshot();
                profile.codex_version = version.into();
                let profile = Arc::new(
                    CodexWireProfileState::new(profile)
                        .request_snapshot()
                        .unwrap(),
                );
                let mut body = json!({"model":"gpt-5.4", "input":"hello"});
                let mut incoming = vec![json!([ID, STANDARD.encode("foreign-installation")])];
                match role {
                    Some("housekeeper") => {
                        body["client_metadata"] = json!({
                            "x-openai-subagent":"guardian",
                            "x-codex-turn-metadata":r#"{"turn_trigger":"guardian_housekeeper"}"#
                        })
                    }
                    Some(value) => {
                        incoming.push(json!(["x-codex-guardian", STANDARD.encode(value)]))
                    }
                    None => body["client_metadata"] = json!({(ID):"foreign-installation"}),
                }
                let payload =
                    ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                        .unwrap()
                        .with_context(Map::from_iter([
                            ("use_websocket".into(), json!(websocket)),
                            ("opaque_request_headers".into(), json!(incoming)),
                        ]));
                consume_identity_request(
                    &provider,
                    GenerateRequest::from_protocol_payload(payload),
                    scoped_context_with_profile(
                        "installation-role",
                        "key-role",
                        "acct_installation_role",
                        Some(profile),
                    ),
                )
                .await;
                let (headers, body) = if let Some(server) = ws_server {
                    timeout(Duration::from_secs(5), server)
                        .await
                        .unwrap()
                        .unwrap()
                } else {
                    let requests = http.received_requests().await.unwrap();
                    (
                        requests[0].headers.clone(),
                        captured_request_body(&requests[0]),
                    )
                };
                assert_eq!(headers["version"], version);
                let id = body["client_metadata"].get(ID).and_then(Value::as_str);
                if matches!(role, Some("classifier" | "housekeeper")) {
                    assert!(id.is_none(), "{role:?}");
                } else {
                    uuid::Uuid::parse_str(id.expect("selected installation ID")).unwrap();
                    assert_ne!(id, Some("foreign-installation"));
                }
                assert_eq!(
                    headers.get(ID).map(|value| value.to_str().unwrap()),
                    id,
                    "version={version}, role={role:?}, websocket={websocket}"
                );
            }
        }
    }
}
