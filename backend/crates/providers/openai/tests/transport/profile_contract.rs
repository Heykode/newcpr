use super::*;
use provider_openai::transport::build_reqwest_client;
use uuid::Uuid;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

/// 桌面端模型走 Core，账号操作走 WebView；两者取自同一制品。
#[tokio::test]
async fn desktop_endpoints_use_the_current_bundled_release() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":"audit fixture"})))
        .expect(12)
        .mount(&server)
        .await;
    let mut desktop_profile = test_wire_profile().snapshot();
    desktop_profile.client_kind =
        provider_openai::transport::profile::selection::ClientKind::Desktop;
    desktop_profile.originator = "Codex Desktop".to_owned();
    let profile = CodexWireProfileState::new(desktop_profile);
    let client = CodexBackendClient::new(
        build_reqwest_client().expect("HTTP client"),
        format!("{}/backend-api", server.uri()),
        profile.clone(),
    );
    for (core, desktop, build) in [
        ("0.152.8", "26.800.10000", "8000"),
        ("0.153.4", "26.901.51231", "8109"),
    ] {
        profile.update_bundled_release(&CodexBundledReleaseProfile {
            codex_version: core.to_owned(),
            desktop_version: desktop.to_owned(),
            desktop_build: build.to_owned(),
            chromium_major: None,
            verified_at: Utc::now(),
        });
        let context = request_context("audit", Some("audit-account"));
        client
            .fetch_models_with_context(context, None)
            .await
            .expect_err("fixture rejection");
        client
            .fetch_usage(context)
            .await
            .expect_err("fixture rejection");
        client
            .fetch_profile_statistics(context)
            .await
            .expect_err("fixture rejection");
        client
            .list_rate_limit_reset_credits(context)
            .await
            .expect_err("fixture rejection");
        client
            .consume_rate_limit_reset_credit(context, None, Uuid::now_v7())
            .await
            .expect_err("fixture rejection");
        let mut body = codex_request_body("gpt-test", "", Vec::new());
        body.insert("service_tier".to_owned(), json!("priority"));
        let mut request = CodexResponsesRequest::from_body(body);
        request.force_http_sse = true;
        client
            .create_response(&request, context)
            .await
            .expect_err("fixture rejection");

        let captured = server.received_requests().await.expect("captured requests");
        for request in &captured[captured.len() - 6..] {
            let headers = &request.headers;
            assert_eq!(headers["authorization"], "Bearer access-token");
            assert_eq!(headers["chatgpt-account-id"], "audit-account");
            for forbidden in [
                "x-codex-installation-id",
                "x-openai-internal-codex-residency",
                "openai-beta",
            ] {
                assert!(
                    !headers.contains_key(forbidden),
                    "{}: {forbidden}",
                    request.url
                );
            }
            assert_eq!(headers["originator"], "Codex Desktop");
            if request.url.path().ends_with("/models") || request.url.path().ends_with("/responses")
            {
                assert_eq!(headers["user-agent"], profile.snapshot().user_agent());
                assert!(!headers.contains_key("oai-language"));
                assert!(!headers.contains_key("x-openai-web-frontend"));
                assert_eq!(headers["version"], core);
                assert_ne!(headers["version"], desktop);
            } else {
                assert_eq!(
                    headers["user-agent"],
                    profile.snapshot().desktop_user_agent()
                );
                assert_eq!(headers["x-openai-web-frontend"], "codex_webview");
                assert_eq!(headers["x-openai-codex-window-type"], "electron");
                assert_eq!(headers["x-openai-codex-desktop-version"], desktop);
                assert_eq!(headers["x-openai-codex-desktop-build-flavor"], "prod");
                assert_eq!(headers["oai-language"], "en");
                assert!(!headers.contains_key("version"));
            }
            if request.url.path().ends_with("/usage") {
                assert_eq!(headers["oai-app-brand"], "chatgpt");
                assert_eq!(headers["x-openai-codex-pricing-chooser"], "1");
            } else {
                assert!(!headers.contains_key("oai-app-brand"));
                assert!(!headers.contains_key("x-openai-codex-pricing-chooser"));
            }
            if request.url.path().ends_with("/responses") {
                assert_eq!(headers["accept"], "text/event-stream");
                assert_eq!(
                    headers["x-codex-routing-hint"],
                    "model=gpt-test;tier=priority"
                );
            } else {
                assert_eq!(headers["accept"], "*/*");
            }
            if request.url.path().ends_with("/models") {
                assert_eq!(
                    request.url.query(),
                    Some(format!("client_version={core}").as_str())
                );
            }
        }
    }
}

#[test]
fn desktop_account_ua_uses_client_kind_even_with_a_custom_originator() {
    let profile = CodexWireProfileState::new(CodexWireProfile {
        client_kind: provider_openai::transport::profile::selection::ClientKind::Desktop,
        originator: "custom-desktop".to_owned(),
        ..test_wire_profile().snapshot()
    });
    assert_eq!(
        profile.snapshot().desktop_user_agent(),
        "custom-desktop/1.2.3 (linux; x86_64)"
    );
    assert_eq!(
        profile.snapshot().user_agent(),
        "custom-desktop/1.2.3 (linux 6.8; x86_64) transport-test (custom-desktop; 1.2.3)"
    );
}

#[test]
fn deployment_routing_survives_artifact_updates_and_profile_selection() {
    let mut initial = test_wire_profile().snapshot();
    initial.residency = Some("us".to_owned());
    initial.account_routing_override = Some("custom-route".to_owned());
    let profile = CodexWireProfileState::new(initial);
    profile.update_bundled_release(&CodexBundledReleaseProfile {
        codex_version: "2.0.0".to_owned(),
        desktop_version: "26.999.10000".to_owned(),
        desktop_build: "9999".to_owned(),
        chromium_major: None,
        verified_at: Utc::now(),
    });
    let snapshot = profile.snapshot();
    let model = provider_openai::transport::headers::build_codex_model_headers(
        &snapshot,
        "Bearer audit",
        None,
    )
    .expect("model headers");
    let account = provider_openai::transport::headers::build_codex_account_headers(
        &snapshot,
        "Bearer audit",
        None,
    )
    .expect("account headers");
    assert_eq!(model["x-openai-internal-codex-residency"], "us");
    assert_eq!(model["x-openai-account-routing-override"], "custom-route");
    assert_eq!(model["version"], "2.0.0");
    assert!(!account.contains_key("x-openai-internal-codex-residency"));
    assert!(!account.contains_key("x-openai-account-routing-override"));
}

#[tokio::test]
async fn model_transports_apply_configured_routing_and_discard_downstream_values() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use gateway_core::operation::{GenerateRequest, ProtocolPayload};

    const HEADERS: [&str; 2] = [
        "x-openai-internal-codex-residency",
        "x-openai-account-routing-override",
    ];
    for (document, expected) in [
        (r#"{}"#, [None, None]),
        (
            r#"{"residency":null,"account_routing_override":null}"#,
            [None, None],
        ),
        (
            r#"{"residency":"us","account_routing_override":"us"}"#,
            [Some("us"), Some("us")],
        ),
        (
            r#"{"account_routing_override":"us_cr"}"#,
            [None, Some("us_cr")],
        ),
        (
            r#"{"residency":"custom-region"}"#,
            [Some("custom-region"), None],
        ),
        (
            r#"{"residency":"","account_routing_override":"custom-route"}"#,
            [Some(""), Some("custom-route")],
        ),
        (
            r#"{"account_routing_override":"NO_CONSTRAINT"}"#,
            [None, Some("NO_CONSTRAINT")],
        ),
    ] {
        for profile_document in [
            None,
            Some(json!({"client":"desktop","platform":"macos","versionMode":"latest"})),
            Some(
                json!({"client":"cli","platform":"linux","versionMode":"fixed","codexVersion":"0.159.0","cliEntry":"exec"}),
            ),
            Some(
                json!({"mode":"custom","userAgent":"codex_exec/0.159.0 (Mac OS 26.4.1; arm64) xterm-256color (codex_exec; 0.159.0)"}),
            ),
        ] {
            for websocket in [false, true] {
                let (base_url, capture): (
                    String,
                    futures::future::BoxFuture<'static, reqwest::header::HeaderMap>,
                ) = if websocket {
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let base_url = format!("http://{}", listener.local_addr().unwrap());
                    let task = tokio::spawn(async move {
                        let (stream, _) = listener.accept().await.unwrap();
                        let mut headers = None;
                        let mut socket = accept_codex_test_websocket_with(stream, |request, _| {
                            headers = Some(request.headers().clone());
                        })
                        .await;
                        socket.next().await.unwrap().unwrap();
                        socket
                            .send(Message::Text(
                                completed_websocket_response("resp_routing", 1, 1).into(),
                            ))
                            .await
                            .unwrap();
                        headers.unwrap()
                    });
                    (base_url, Box::pin(async { task.await.unwrap() }))
                } else {
                    let server = MockServer::start().await;
                    Mock::given(any())
                        .respond_with(
                            ResponseTemplate::new(200)
                                .insert_header("content-type", "text/event-stream")
                                .set_body_string(format!(
                                    "event: response.completed\ndata: {}\n\n",
                                    completed_websocket_response("resp_routing", 1, 1),
                                )),
                        )
                        .expect(1)
                        .mount(&server)
                        .await;
                    (
                        server.uri(),
                        Box::pin(async move {
                            server.received_requests().await.unwrap()[0].headers.clone()
                        }),
                    )
                };
                let config: Value = serde_json::from_str(document).unwrap();
                let profile = CodexWireProfileState::new(CodexWireProfile {
                    residency: config["residency"].as_str().map(str::to_owned),
                    account_routing_override: config["account_routing_override"]
                        .as_str()
                        .map(str::to_owned),
                    ..test_wire_profile().snapshot()
                });
                if let Some(document) = &profile_document {
                    profile.apply_user_agent_override(&gateway_core::provider_ports::ProviderUserAgentOverride::Configuration {
                    document: gateway_core::account::OpaqueProviderData::new(document.as_object().unwrap().clone()),
                }).unwrap();
                }
                let expected_identity = profile.snapshot();
                let client = CodexBackendClient::new(
                    reqwest::Client::builder().no_proxy().build().unwrap(),
                    base_url,
                    profile,
                );
                let mut downstream_headers = HEADERS
                    .into_iter()
                    .flat_map(|name| {
                        ["downstream-first", "downstream-second"]
                            .map(|value| json!([name, STANDARD.encode(value)]))
                    })
                    .collect::<Vec<_>>();
                downstream_headers.extend([
                    json!(["x-openai-fedramp", STANDARD.encode("business-one")]),
                    json!(["x-openai-fedramp", STANDARD.encode("business-two")]),
                ]);
                let payload = ProtocolPayload::json_object(
                    "openai",
                    codex_request_body("gpt-test", "", Vec::new()),
                )
                .unwrap()
                .with_context(Map::from_iter([
                    ("opaque_request_headers".into(), json!(downstream_headers)),
                    ("use_websocket".into(), json!(websocket)),
                ]));
                let request = provider_openai::encode_generate_request(
                    &GenerateRequest::from_protocol_payload(payload),
                    "gpt-test",
                    &Default::default(),
                )
                .unwrap();
                client
                    .create_response(&request, request_context("req_routing", Some("account")))
                    .await
                    .expect("model response");
                let headers = capture.await;
                assert_eq!(headers["user-agent"], expected_identity.user_agent());
                assert_eq!(headers["originator"], expected_identity.originator);
                assert_eq!(headers["version"], expected_identity.codex_version);
                assert_eq!(
                    headers
                        .get_all("x-openai-fedramp")
                        .iter()
                        .map(|value| value.to_str().unwrap())
                        .collect::<Vec<_>>(),
                    ["business-one", "business-two"]
                );
                for (name, value) in HEADERS.into_iter().zip(expected) {
                    assert_eq!(
                        headers
                            .get_all(name)
                            .iter()
                            .map(|value| value.to_str().unwrap())
                            .collect::<Vec<_>>(),
                        value.into_iter().collect::<Vec<_>>(),
                        "{document}, websocket={websocket}, {name}",
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn routing_headers_partition_new_websocket_chains_including_empty_values() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut sockets = Vec::new();
        for expected in [None, Some(""), Some("custom-route")] {
            let (stream, _) = timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("different route requires a different socket")
                .unwrap();
            let mut socket = accept_codex_test_websocket_with(stream, |request, _| {
                assert_eq!(
                    request
                        .headers()
                        .get("x-openai-account-routing-override")
                        .map(|value| value.to_str().unwrap()),
                    expected,
                );
            })
            .await;
            socket.next().await.unwrap().unwrap();
            socket
                .send(Message::Text(
                    completed_websocket_response("resp_partition", 1, 1).into(),
                ))
                .await
                .unwrap();
            sockets.push(socket);
        }
    });
    let pool = Arc::new(CodexWebSocketPool::new(Duration::from_secs(60)));
    for routing in [None, Some(""), Some("custom-route")] {
        let mut profile = test_wire_profile().snapshot();
        profile.account_routing_override = routing.map(str::to_owned);
        let client = CodexBackendClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            format!("http://{addr}"),
            CodexWireProfileState::new(profile),
        )
        .with_websocket_pool(pool.clone());
        let request = websocket_only_request(pooled_websocket_request("routing-partition"));
        timeout(
            Duration::from_secs(5),
            client.create_response(
                &request,
                request_context("req_partition", Some("routing-account")),
            ),
        )
        .await
        .expect("response deadline")
        .expect("response");
    }
    server.await.unwrap();
}
