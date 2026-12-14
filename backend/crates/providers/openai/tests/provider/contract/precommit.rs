use gateway_core::diagnostics::TraceContext;
use gateway_core::engine::provider::ProviderStream;
use gateway_core::error::ProviderError;
use gateway_core::event::ProviderEvent;
use gateway_core::routing::RequestTuning;
use gateway_protocol::openai::sse::encode_sse_event;

use super::*;

#[tokio::test]
async fn chat_role_is_immediate_and_keeps_only_safe_responses_preludes_replayable() {
    for (kind, empty) in [
        ("response.created", true),
        ("response.in_progress", true),
        ("response.created", false),
        ("response.in_progress", false),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let mut first = structural(kind, 512);
        if !empty {
            first["response"]["output"] = json!([{"type":"message","id":"msg_1"}]);
        }
        let mut failure = overload();
        failure["error"]["headers"] = json!({"retry-after":"308"});
        let (base_url, release, _, server) =
            paused_chunked_sse_server(sse(&first), sse(&failure)).await;
        let request = RequestAttemptContext::new(
            ModelRequestId::new("req_chat_precommit").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_request_started_at(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
        let attempt = AttemptContext::new(
            request,
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            account_policy(),
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        );
        let operation = super::chat::chat_operation(true, json!({}));
        let mut stream = provider_with_base_url(&store, base_url)
            .execute(planned_request("openai", operation), attempt)
            .await
            .unwrap();
        let first = timeout(Duration::from_secs(3), next_client_event(&mut stream))
            .await
            .unwrap();
        assert_eq!(first.is_replayable_prelude(), empty);
        let translated = stream.translate_native_response(first, false).unwrap();
        assert_eq!(translated.len(), 1);
        let role = &translated[0];
        let chunk = role.wire_event().unwrap().data();
        assert_eq!(chunk["id"], "chatcmpl-req_chat_precommit");
        assert_eq!(chunk["created"], 100);
        assert_eq!(chunk["model"], "public-model");
        assert_eq!(chunk["choices"][0]["delta"], json!({"role":"assistant"}));
        assert_eq!(role.is_replayable_prelude(), empty);
        release.send(()).unwrap();
        let (_, error) = stream_failure(&mut stream).await;
        assert_eq!(error.retry_after(), Some(Duration::from_secs(308)));
        assert_eq!(error.replay_is_safe(), empty);
        server.await.unwrap();
    }
}

#[tokio::test]
async fn sse_comments_are_forwarded_without_closing_the_retry_window() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let heartbeat = ": keep-alive\r\n\r\n";
    let (base_url, release, _, server) =
        paused_chunked_sse_server(heartbeat.to_owned(), sse(&overload())).await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            traced_context(&TraceContext::new("req_heartbeat_retry"), 15 * 1024),
        )
        .await
        .unwrap();
    let event = timeout(Duration::from_secs(1), next_client_event(&mut stream))
        .await
        .expect("heartbeat cannot wait for a later event");
    assert_eq!(
        event.wire_event().unwrap().raw_sse_frame().unwrap(),
        heartbeat.as_bytes()
    );
    assert!(event.is_replayable_prelude());
    release.send(()).unwrap();
    let (_, error) = stream_failure(&mut stream).await;
    assert!(error.replay_is_safe());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountTransientRetry { .. })
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn ordinary_streams_forward_nonreplaceable_events_without_reopening_retry() {
    for websocket in [false, true] {
        for first in [
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","content":[]}}),
            json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"}),
            json!({"type":"response.compaction.compacting","item_id":"compact_test","output_index":0}),
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"partial"}),
            json!({"type":"response.future","value":"opaque"}),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            let prelude = structural("response.created", 1024);
            let (base_url, release, server) = if websocket {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base_url = format!("http://{}", listener.local_addr().unwrap());
                let (release, released) = oneshot::channel();
                let first = first.clone();
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = accept_codex_test_websocket(socket).await;
                    socket.next().await.unwrap().unwrap();
                    for event in [first, prelude] {
                        socket
                            .send(Message::Text(event.to_string().into()))
                            .await
                            .unwrap();
                    }
                    released.await.unwrap();
                    socket
                        .send(Message::Text(overload().to_string().into()))
                        .await
                        .unwrap();
                });
                (base_url, release, server)
            } else {
                let (base_url, release, _, server) =
                    paused_chunked_sse_server(sse(&first) + &sse(&prelude), sse(&overload())).await;
                (base_url, release, server)
            };
            let operation = if websocket {
                generate_operation()
            } else {
                http_generate_operation()
            };
            let mut stream = provider_with_base_url(&store, base_url)
                .execute(
                    planned_request("openai", operation),
                    traced_context(&TraceContext::new("req_closed_retry"), 128 * 1024),
                )
                .await
                .unwrap();
            let delivered = timeout(Duration::from_secs(1), next_client_event(&mut stream))
                .await
                .unwrap();
            assert_eq!(delivered.wire_event().unwrap().data(), &first);
            assert!(!delivered.is_replayable_prelude());
            let created = timeout(Duration::from_secs(1), next_client_event(&mut stream))
                .await
                .unwrap();
            assert!(!created.is_replayable_prelude());
            release.send(()).unwrap();
            let (_, error) = stream_failure(&mut stream).await;
            assert!(!error.replay_is_safe());
            assert!(error.pre_delivery_retry().is_none());
            server.await.unwrap();
        }
    }
}

fn traced_context(trace: &TraceContext, bytes: u64) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_precommit").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_trace(trace.clone()),
        NonZeroU32::new(1).unwrap(),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(RequestTuning {
        stream_prefetch_bytes: bytes,
        ..RequestTuning::default()
    })
}

fn structural(kind: &str, padding: usize) -> Value {
    json!({"type":kind,"response":{"id":"resp_precommit","model":"gpt-5.4","status":"in_progress","instructions":"x".repeat(padding),"tools":[],"output":[]}})
}

fn overload() -> Value {
    json!({"type":"error","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"busy"}})
}

fn connection_limit() -> Value {
    json!({"type":"error","status":400,"error":{"type":"invalid_request_error","code":"websocket_connection_limit_reached","message":"synthetic expired connection"}})
}

fn sse(event: &Value) -> String {
    encode_sse_event(event["type"].as_str().unwrap(), &event.to_string())
}

fn releases(trace: &TraceContext) -> Vec<Value> {
    trace.snapshot().unwrap()["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["stage"] == "provider.precommit.released")
        .cloned()
        .collect()
}

pub(super) async fn next_client_event(stream: &mut ProviderStream) -> ProviderEvent {
    loop {
        let event = stream.next().await.unwrap().unwrap();
        if event.has_client_event() {
            return event;
        }
    }
}

pub(super) async fn stream_failure(
    stream: &mut ProviderStream,
) -> (Vec<ProviderEvent>, ProviderError) {
    let mut events = Vec::new();
    loop {
        match stream.next().await.expect("upstream failure") {
            Ok(event) => events.push(event),
            Err(error) => return (events, error),
        }
    }
}

#[tokio::test]
async fn bare_websocket_bad_request_offers_http_error_only_for_native_responses_sse() {
    use gateway_core::engine::execution::ClientTransport::{HttpJson, HttpSse, WebSocket};
    use gateway_protocol::openai::RESPONSES_PATH;

    let detail = json!({
        "type":"invalid_request_error", "code":"invalid_value", "message":"Invalid input.",
        "param":"input[2].id", "extension":{"reason":"duplicate"}
    });
    let bad_request = json!({"type":"error", "status":400, "error":detail, "sequence_number":7});
    let no_status = json!({"type":"error", "error":detail});
    let response_failed = json!({"type":"response.failed", "status":400, "response":{"id":"resp_failed","error":detail}});
    let capacity = json!({"status":400, "type":"error", "error":overload()["error"]});
    for (endpoint, transport, frame, expects_http) in [
        (RESPONSES_PATH, HttpSse, &bad_request, true),
        (RESPONSES_PATH, WebSocket, &bad_request, false),
        (RESPONSES_PATH, HttpJson, &bad_request, false),
        ("/v1/chat/completions", HttpSse, &bad_request, false),
        (RESPONSES_PATH, HttpSse, &no_status, false),
        (RESPONSES_PATH, HttpSse, &response_failed, false),
        (RESPONSES_PATH, HttpSse, &capacity, false),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let raw = frame.to_string();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_codex_test_websocket(socket).await;
            ws.next().await.unwrap().unwrap();
            ws.send(Message::Text(raw.into())).await.unwrap();
        });
        let request = RequestAttemptContext::new(
            ModelRequestId::new("req_ws_bad_input").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_client_request(endpoint.to_owned(), transport);
        let mut stream = provider_with_base_url(&store, base_url)
            .execute(
                planned_request("openai", generate_operation()),
                AttemptContext::new(
                    request,
                    NonZeroU32::new(1).unwrap(),
                    SystemTime::now() + Duration::from_secs(30),
                    account_policy(),
                    AccountAttemptContext::new(BTreeSet::new(), None, None)
                        .with_account_scope(contract_account_scope()),
                    None,
                    CancellationToken::new(),
                ),
            )
            .await
            .unwrap();
        let (events, mut error) = stream_failure(&mut stream).await;
        assert!(events.iter().all(|event| !event.has_client_event()));
        let response = error.client_visible_upstream_response();
        assert_eq!(
            response.is_some(),
            expects_http,
            "{endpoint} {transport:?} {frame}"
        );
        if let Some(response) = response {
            assert_eq!(response.status(), 400);
            assert_eq!(
                response.content_type(),
                Some(b"application/json".as_slice())
            );
            assert_eq!(
                serde_json::from_slice::<Value>(response.body()).unwrap(),
                json!({"error":detail})
            );
        }
        let events = error.take_atomic_client_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].wire_event().unwrap().data(), frame);
        server.await.unwrap();
    }
}

#[tokio::test]
async fn large_structural_events_keep_http_and_websocket_overload_replay_safe() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let created = structural("response.created", 38_000);
        let progress = structural("response.in_progress", 38_000);
        let failure = overload();
        let expected_preludes = [created.clone(), progress.clone()];
        let expected = vec![failure.clone()];
        let (base_url, release, server) = if websocket {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let (release, released) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ws = accept_codex_test_websocket(socket).await;
                ws.next().await.unwrap().unwrap();
                for event in [created, progress] {
                    ws.send(Message::Text(event.to_string().into()))
                        .await
                        .unwrap();
                }
                released.await.unwrap();
                ws.send(Message::Text(failure.to_string().into()))
                    .await
                    .unwrap();
            });
            (base_url, release, server)
        } else {
            let (base_url, release, _, server) =
                paused_chunked_sse_server(sse(&created) + &sse(&progress), sse(&failure)).await;
            (base_url, release, server)
        };
        let trace = TraceContext::new("req_precommit");
        let operation = if websocket {
            generate_operation()
        } else {
            http_generate_operation()
        };
        let mut stream = provider_with_base_url(&store, base_url)
            .execute(
                planned_request("openai", operation),
                traced_context(&trace, 128 * 1024),
            )
            .await
            .unwrap();
        for expected_prelude in expected_preludes {
            let event = timeout(Duration::from_secs(1), next_client_event(&mut stream))
                .await
                .expect("preludes must arrive before the upstream is released");
            assert_eq!(event.wire_event().unwrap().data(), &expected_prelude);
            assert!(event.is_replayable_prelude());
        }
        release.send(()).unwrap();
        let (events, mut error) = timeout(Duration::from_secs(2), stream_failure(&mut stream))
            .await
            .unwrap();
        assert!(events.iter().all(|event| !event.has_client_event()));
        assert!(error.replay_is_safe());
        assert!(matches!(
            error.pre_delivery_retry(),
            Some(PreDeliveryRetry::SameAccountTransientRetry { .. })
        ));
        let actual: Vec<_> = error
            .take_atomic_client_events()
            .iter()
            .filter_map(|event| event.wire_event().map(|wire| wire.data().clone()))
            .collect();
        assert_eq!(actual, expected);
        assert!(releases(&trace).is_empty());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn native_preludes_ignore_buffer_thresholds_preserve_wire_and_remain_replayable() {
    for websocket in [false, true] {
        for (limit, padding) in [
            (0, 512),
            (1024, 2048),
            (15 * 1024, 512),
            (128 * 1024, 512),
            (256 * 1024, 129 * 1024),
            (256 * 1024, 257 * 1024),
            (u64::MAX, 512),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            let created = structural("response.created", padding);
            let body = sse(&created);
            let websocket_body = created.to_string();
            let (base_url, release, server) = if websocket {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base_url = format!("http://{}", listener.local_addr().unwrap());
                let (release, released) = oneshot::channel();
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut ws = accept_codex_test_websocket(socket).await;
                    ws.next().await.unwrap().unwrap();
                    ws.send(Message::Text(created.to_string().into()))
                        .await
                        .unwrap();
                    released.await.unwrap();
                    ws.send(Message::Text(overload().to_string().into()))
                        .await
                        .unwrap();
                });
                (base_url, release, server)
            } else {
                let (base_url, release, _, server) =
                    paused_chunked_sse_server(body.clone(), sse(&overload())).await;
                (base_url, release, server)
            };
            let trace = TraceContext::new("req_precommit");
            let mut stream = provider_with_base_url(&store, base_url)
                .execute(
                    planned_request(
                        "openai",
                        if websocket {
                            generate_operation()
                        } else {
                            http_generate_operation()
                        },
                    ),
                    traced_context(&trace, limit),
                )
                .await
                .unwrap();
            let event = timeout(Duration::from_secs(1), next_client_event(&mut stream))
                .await
                .unwrap();
            let wire = event.wire_event().unwrap();
            assert!(event.is_replayable_prelude());
            if websocket {
                assert!(wire.raw_sse_frame().is_none());
                assert_eq!(wire.raw_websocket_message().unwrap(), websocket_body);
            } else {
                assert_eq!(wire.raw_sse_frame().unwrap(), body.as_bytes());
                assert!(wire.raw_websocket_message().is_none());
            }
            release.send(()).unwrap();
            let (_, error) = timeout(Duration::from_secs(2), stream_failure(&mut stream))
                .await
                .unwrap();
            assert!(error.replay_is_safe());
            assert!(matches!(
                error.pre_delivery_retry(),
                Some(PreDeliveryRetry::SameAccountTransientRetry { .. })
            ));
            assert!(releases(&trace).is_empty());
            server.await.unwrap();
        }
    }
}

#[tokio::test]
async fn native_ws_releases_preludes_and_preserves_explicit_recovery() {
    for tail in [
        json!({"type":"response.completed","response":{"id":"resp_precommit","model":"gpt-5.4","status":"completed","output":[]}}),
        overload(),
        connection_limit(),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let created = structural("response.created", 512);
        let progress = structural("response.in_progress", 512);
        let expected = [created.to_string(), progress.to_string()];
        let expected_tail = tail.to_string();
        let failed = tail["type"] == "error";
        let overloaded = tail == overload();
        let (release, released) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_codex_test_websocket(socket).await;
            ws.next().await.unwrap().unwrap();
            for event in [created, progress] {
                ws.send(Message::Text(event.to_string().into()))
                    .await
                    .unwrap();
            }
            released.await.unwrap();
            ws.send(Message::Text(tail.to_string().into()))
                .await
                .unwrap();
            assert!(
                timeout(Duration::from_millis(250), listener.accept())
                    .await
                    .is_err()
            );
        });
        let trace = TraceContext::new("req_precommit");
        let mut stream = provider_with_base_url(&store, base_url)
            .execute(
                planned_request("openai", generate_operation()),
                traced_context(&trace, 0),
            )
            .await
            .unwrap();
        // The fixture withholds the terminal/error until both preludes reach the caller.
        for frame in expected {
            let event = timeout(Duration::from_secs(1), next_client_event(&mut stream))
                .await
                .unwrap();
            assert_eq!(
                event.wire_event().unwrap().raw_websocket_message().unwrap(),
                frame
            );
        }
        release.send(()).unwrap();
        let events = if failed {
            let (events, error) = timeout(Duration::from_secs(2), stream_failure(&mut stream))
                .await
                .unwrap();
            assert!(error.replay_is_safe());
            if !overloaded {
                assert!(matches!(
                    error.pre_delivery_retry(),
                    Some(
                        PreDeliveryRetry::SameAccountTransportRetry { .. }
                            | PreDeliveryRetry::SameAccountTransportFallback
                    )
                ));
                assert_eq!(error.raw_upstream_error().unwrap().as_str(), expected_tail);
            }
            if overloaded {
                assert!(matches!(
                    error.pre_delivery_retry(),
                    Some(PreDeliveryRetry::SameAccountTransientRetry { .. })
                ));
            }
            let mut error = error;
            let mut events = events;
            events.extend(error.take_atomic_client_events());
            events
        } else {
            timeout(Duration::from_secs(2), async {
                let mut events = Vec::new();
                while let Some(event) = stream.next().await {
                    events.push(event.unwrap());
                }
                events
            })
            .await
            .unwrap()
        };
        let wire: Vec<_> = events
            .iter()
            .filter_map(|event| {
                event
                    .wire_event()
                    .and_then(|wire| wire.raw_websocket_message())
            })
            .collect();
        if failed && !overloaded {
            assert!(
                wire.is_empty(),
                "typed connection-limit error is projected by Core"
            );
        } else {
            assert_eq!(wire, vec![expected_tail.as_str()]);
        }
        let events = releases(&trace);
        if failed {
            assert!(events.is_empty());
        } else {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["data"]["reason"], "terminal");
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn zero_prefetch_immediate_ws_rejection_preserves_pre_delivery_retry() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_codex_test_websocket(socket).await;
        ws.next().await.unwrap().unwrap();
        ws.send(Message::Text(connection_limit().to_string().into()))
            .await
            .unwrap();
        assert!(
            timeout(Duration::from_millis(250), listener.accept())
                .await
                .is_err()
        );
    });
    let trace = TraceContext::new("req_precommit");
    let mut stream = provider_with_base_url_and_retry_budget(&store, base_url, 1)
        .execute(
            planned_request("openai", generate_operation()),
            traced_context(&trace, 0),
        )
        .await
        .unwrap();
    let (events, error) = timeout(Duration::from_secs(2), stream_failure(&mut stream))
        .await
        .unwrap();
    assert!(events.iter().all(|event| !event.has_client_event()));
    assert!(error.replay_is_safe());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountTransportRetry { .. })
    ));
    assert!(releases(&trace).is_empty());
    server.await.unwrap();
}

#[tokio::test]
async fn forwarded_ws_prelude_preserves_retry_budget_then_allows_http_fallback() {
    for (budget, used, should_retry) in [(0, 0, false), (1, 0, true), (1, 1, false), (3, 3, false)]
    {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_codex_test_websocket(socket).await;
            ws.next().await.unwrap().unwrap();
            ws.send(Message::Text(
                structural("response.created", 512).to_string().into(),
            ))
            .await
            .unwrap();
            ws.send(Message::Text(connection_limit().to_string().into()))
                .await
                .unwrap();
            assert!(
                timeout(Duration::from_millis(250), listener.accept())
                    .await
                    .is_err()
            );
        });
        let trace = TraceContext::new("req_precommit");
        let mut attempt = traced_context(&trace, 60 * 1024).with_request_tuning(RequestTuning {
            stream_prefetch_bytes: 60 * 1024,
            websocket_max_retries: budget,
            ..RequestTuning::default()
        });
        if let Some(index) = NonZeroU32::new(used) {
            attempt = attempt.with_transport(AttemptTransport::Retry(index));
        }
        let mut stream = provider_with_base_url_and_retry_budget(&store, base_url, budget)
            .execute(planned_request("openai", generate_operation()), attempt)
            .await
            .unwrap();
        let (events, error) = timeout(Duration::from_secs(2), stream_failure(&mut stream))
            .await
            .unwrap();
        let client_events: Vec<_> = events
            .iter()
            .filter(|event| event.has_client_event())
            .collect();
        assert_eq!(client_events.len(), 1);
        assert!(client_events[0].is_replayable_prelude());
        assert_eq!(
            client_events[0].wire_event().unwrap().event_type(),
            Some("response.created")
        );
        assert!(error.replay_is_safe());
        if should_retry {
            assert!(
                matches!(error.pre_delivery_retry(), Some(PreDeliveryRetry::SameAccountTransportRetry { retry_index, .. }) if retry_index.get() == 1)
            );
        } else {
            assert_eq!(
                error.pre_delivery_retry(),
                Some(PreDeliveryRetry::SameAccountTransportFallback)
            );
        }
        assert!(releases(&trace).is_empty());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn semantic_output_terminal_and_eof_do_not_wait_for_the_byte_threshold() {
    for (reason, event) in [
        (
            "semantic_output",
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"hello"}),
        ),
        (
            "semantic_output",
            json!({"type":"response.web_search_call.in_progress","item_id":"search_precommit","output_index":0}),
        ),
        (
            "terminal",
            json!({"type":"response.completed","response":{"id":"resp_precommit","model":"gpt-5.4","status":"completed","output":[]}}),
        ),
        ("eof", Value::Null),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let mut body = sse(&structural("response.created", 512));
        if !event.is_null() {
            body.push_str(&sse(&event));
        }
        let (base_url, release, _, server) =
            paused_chunked_sse_server(body.clone(), String::new()).await;
        let mut release = Some(release);
        if reason == "eof" {
            release.take().unwrap().send(()).unwrap();
        }
        let trace = TraceContext::new("req_precommit");
        let mut stream = provider_with_base_url(&store, base_url)
            .execute(
                planned_request("openai", http_generate_operation()),
                traced_context(&trace, u64::MAX),
            )
            .await
            .unwrap();
        let first = timeout(Duration::from_secs(1), next_client_event(&mut stream))
            .await
            .unwrap();
        if let Some(release) = release {
            release.send(()).unwrap();
        }
        let mut wire = first
            .wire_event()
            .unwrap()
            .raw_sse_frame()
            .unwrap()
            .to_vec();
        while let Some(event) = stream.next().await {
            if let Some(frame) = event
                .unwrap()
                .wire_event()
                .and_then(|wire| wire.raw_sse_frame())
            {
                wire.extend_from_slice(frame);
            }
        }
        assert_eq!(wire, body.as_bytes());
        let events = releases(&trace);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["data"]["reason"], reason);
        server.await.unwrap();
    }
}
