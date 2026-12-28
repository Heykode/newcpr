//! 听写的 OAuth 资格、功能权限和账号画像

use super::super::media::files::{profiled_attempt, restricted_attempt, send_with_context};
use super::*;
use gateway_core::account::GroupPermissions;
use gateway_core::error::GatewayError;
use gateway_core::operation::{
    HttpUploadError, ProviderHttpHeader, ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload,
};
use tokio::io::{AsyncBufReadExt, BufReader};

const ID: &str = "acct_provider_contract";
const CONTENT_TYPE: &str = r#"multipart/form-data; boundary="original""#;
const PREFIX: &[u8] =
    b"--original\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n\
    --original\r\nContent-Disposition: form-data; name=\"file\"; filename=\"recording.wav\"\r\n\
    Content-Type: application/octet-stream\r\n\r\n\0\xff\r\n--client\r\n";
const SUFFIX: &[u8] = b"end\r\n--original\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nzh\r\n\
    --original\r\nContent-Disposition: form-data; name=\"extension[]\"\r\n\r\nvalue\r\n--original--\r\n";

pub(super) fn assert_upload(request: &wiremock::Request) {
    assert_eq!(request.headers["content-type"], CONTENT_TYPE);
    assert_eq!(request.body, [PREFIX, SUFFIX].concat());
}

pub(super) fn transcription() -> ProviderRequest {
    let headers: Vec<_> = [
        ("authorization", "Bearer client"),
        ("cookie", "other=1"),
        ("chatgpt-account-id", "foreign"),
        ("oai-did", "foreign"),
        ("x-openai-web-frontend", "foreign"),
        ("x-openai-attach-auth", "1"),
        ("x-openai-expected-account-id", "foreign"),
        ("x-openai-codex-desktop-version", "foreign"),
        ("x-codex-turn-state", "foreign"),
        ("x-codex-installation-id", "foreign"),
        ("oai-language", "foreign"),
        ("x-openai-fedramp", "foreign"),
        ("x-openai-codex-window-type", "foreign"),
        ("x-openai-codex-desktop-build-flavor", "foreign"),
        ("sec-ch-ua", "incoming-browser"),
        ("sec-ch-ua-platform", "incoming-platform"),
        ("sec-ch-ua-mobile", "?1"),
        ("sec-ch-ua-full-version-list", "incoming-versions"),
        ("user-agent", "incoming"),
        ("originator", "external"),
        ("version", "1.2.3"),
        ("x-extension", "one"),
        ("x-extension", "two"),
        ("thread-id", "client"),
    ]
    .into_iter()
    .map(|(k, v)| json!([k, STANDARD.encode(v)]))
    .collect();
    let payload = RawHttpPayload::new("openai", Bytes::from([PREFIX, SUFFIX].concat()))
        .unwrap()
        .with_context(Map::from_iter([(
            "opaque_request_headers".to_owned(),
            Value::Array(headers),
        )]));
    transcription_request(payload)
}

fn transcription_request(payload: RawHttpPayload) -> ProviderRequest {
    planned_provider_endpoint_request(
        "openai",
        Operation::ProviderHttp(
            ProviderHttpRequest::new(
                "transcribe",
                ProviderHttpMethod::Post,
                None,
                vec![ProviderHttpHeader::new(
                    "content-type",
                    Bytes::from_static(CONTENT_TYPE.as_bytes()),
                )],
                payload,
            )
            .unwrap(),
        ),
    )
}

#[tokio::test]
async fn transcription_uses_selected_account_and_endpoint_profile_without_model_or_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/transcribe"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"text":"yes","usage":{"input_tokens":300}})),
        )
        .expect(4)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    let provider = provider_with_base_url(&store, format!("{}/backend-api", server.uri()));
    for attempt in [
        restricted_attempt(GroupPermissions {
            live: false,
            sound: false,
            video_understanding: false,
            ..Default::default()
        }),
        profiled_attempt(
            &provider,
            json!({"mode":"custom","userAgent":"cli-agent","originator":"codex_cli_rs","codexVersion":"0.177.0"}),
        ),
        profiled_attempt(&provider, json!({"mode":"passthrough"})),
        profiled_attempt(
            &provider,
            json!({"mode":"custom","userAgent":"desktop-agent","originator":"Codex Desktop","codexVersion":"0.177.0"}),
        ),
    ] {
        let mut stream = provider.execute(transcription(), attempt).await.unwrap();
        let mut received = false;
        while let Some(event) = stream.next().await {
            let event = event.unwrap();
            assert!(!event.canonical_facts().iter().any(|fact| matches!(
                fact,
                GatewayEvent::Usage(_) | GatewayEvent::CalculatedCost(_)
            )));
            if let Some(body) = event
                .into_parts()
                .1
                .and_then(|wire| wire.into_raw_json_body())
            {
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap()["text"],
                    "yes"
                );
                received = true;
            }
        }
        assert!(received);
    }
    let requests = server.received_requests().await.unwrap();
    for req in &requests {
        let h = &req.headers;
        assert_upload(req);
        assert_eq!(h["authorization"], format!("Bearer at-{ID}"));
        assert_eq!(h["chatgpt-account-id"], format!("chatgpt-{ID}"));
        assert_eq!(
            h.get_all("x-extension").iter().collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_ne!(h["thread-id"], "client");
        assert_no_session_headers(h);
        for name in ["cookie", "x-codex-turn-state", "x-codex-installation-id"] {
            assert!(!h.contains_key(name), "{name}");
        }
    }
    let desktop = &requests[0].headers;
    assert_eq!(
        desktop["user-agent"],
        wire_profile().snapshot().user_agent()
    );
    let cli = &requests[1].headers;
    assert_eq!(cli["user-agent"], "cli-agent");
    assert!(!cli.contains_key("originator"));
    let passthrough = &requests[2].headers;
    assert_eq!(passthrough["user-agent"], "incoming");
    assert_eq!(passthrough["originator"], "external");
    assert_eq!(passthrough["version"], "1.2.3");
    let custom = &requests[3].headers;
    assert_eq!(custom["user-agent"], "desktop-agent");
    assert_eq!(custom["originator"], "Codex Desktop");
    for h in [desktop, cli, custom] {
        assert!(!h.contains_key("version"));
    }
    for h in [desktop, cli, custom, passthrough] {
        assert!(!h.keys().any(|key| key.as_str().starts_with("sec-ch-ua")));
    }
}

#[tokio::test]
async fn transcription_uses_the_frozen_runtime_of_each_desktop_and_cli_preset() {
    use provider_openai::transport::profile::selection::{
        ClientKind, ClientPlatform, ClientProfileSelection,
    };

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/transcribe"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text":"yes"})))
        .expect(11)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    let provider = provider_with_base_url(&store, format!("{}/backend-api", server.uri()));
    let state = CodexWireProfileState::new(CodexWireProfile {
        chromium_major: Some(160),
        ..wire_profile().snapshot()
    });
    let options = state.selection_options().unwrap();
    for preset in options.expose_to_provider()["presets"].as_array().unwrap() {
        let mut selection: ClientProfileSelection =
            serde_json::from_value(preset["configuration"].clone()).unwrap();
        for arch in ["arm64", "x86_64"] {
            if selection.client == ClientKind::Desktop
                && selection.platform == ClientPlatform::Macos
                && arch == "x86_64"
            {
                continue;
            }
            selection.arch = Some(arch.into());
            let profile = selection.resolve(&state).unwrap();
            let attempt = context_for_request(
                RequestAttemptContext::new(
                    ModelRequestId::new("req_transcription_profile").unwrap(),
                    ClientApiKeyId::new("key_openai_contract").unwrap(),
                )
                .with_request_profile(Some(Arc::new(
                    CodexWireProfileState::new(profile.clone())
                        .request_snapshot()
                        .unwrap(),
                ))),
                CancellationToken::new(),
            );
            let mut stream = provider.execute(transcription(), attempt).await.unwrap();
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
            let requests = server.received_requests().await.unwrap();
            let h = &requests.last().unwrap().headers;
            assert_no_session_headers(h);
            assert!(!h.contains_key("version"));
            if selection.client == ClientKind::Cli {
                assert_eq!(h["user-agent"], profile.user_agent());
                assert!(!h.contains_key("originator"));
                assert!(!h.keys().any(|name| name.as_str().starts_with("sec-ch-ua")));
                continue;
            }
            let (platform, system) = match selection.platform {
                ClientPlatform::Macos => ("macOS", "Macintosh; Intel Mac OS X 10_15_7"),
                ClientPlatform::Windows => ("Windows", "Windows NT 10.0; Win64; x64"),
                ClientPlatform::Linux => ("Linux", "X11; Linux x86_64"),
            };
            let major = profile.chromium_major.unwrap();
            assert_eq!(
                h["user-agent"],
                format!(
                    "Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
                )
            );
            assert_eq!(h["sec-ch-ua"], format!(r#""Chromium";v="{major}""#));
            assert_eq!(h["sec-ch-ua-mobile"], "?0");
            assert_eq!(h["sec-ch-ua-platform"], format!(r#""{platform}""#));
            assert_eq!(h["originator"], "Codex Desktop");
            assert!(!h.contains_key("sec-ch-ua-full-version-list"));
        }
    }
}

fn assert_no_session_headers(h: &reqwest::header::HeaderMap) {
    for name in [
        "oai-did",
        "oai-language",
        "x-openai-attach-auth",
        "x-openai-expected-account-id",
        "x-openai-fedramp",
        "x-openai-web-frontend",
        "x-openai-codex-window-type",
        "x-openai-codex-desktop-version",
        "x-openai-codex-desktop-build-flavor",
    ] {
        assert!(!h.contains_key(name), "{name}");
    }
}

#[tokio::test]
async fn transcription_checks_its_own_group_grant_before_selection() {
    let server = MockServer::start().await;
    let store = Arc::new(MemoryAccountStore::default());
    let provider = provider_with_base_url(&store, server.uri());
    let err = send_with_context(
        &provider,
        transcription(),
        restricted_attempt(GroupPermissions {
            transcription: false,
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(
        GatewayError::from_provider(&err).client_error_code(),
        Some("transcription_disabled")
    );
    let err = send_with_context(
        &provider,
        transcription(),
        restricted_attempt(GroupPermissions::default()),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), ProviderErrorKind::NoEligibleAccount);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn transcription_admits_free_and_unidentified_oauth() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/transcribe"))
        .and(header("chatgpt-account-id", format!("chatgpt-{ID}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text":""})))
        .expect(2)
        .mount(&server)
        .await;
    for plan in [Some("free"), None] {
        let store = Arc::new(MemoryAccountStore::default());
        let mut verified_account = profile(&format!("chatgpt-{ID}"));
        verified_account.plan_type = plan.map(str::to_owned);
        store
            .seed_oauth_credential(ImportCodexOAuthCredential {
                account_id: ID.to_owned(),
                name: ID.to_owned(),
                secret: secret("synthetic-audio"),
                verified_account,
                next_refresh_at: Some(Utc::now() + chrono::Duration::minutes(30)),
                enabled: true,
            })
            .await;
        let provider = provider_with_base_url(&store, server.uri());
        let value = send_with_context(
            &provider,
            transcription(),
            context("req_audio", CancellationToken::new()),
        )
        .await
        .unwrap();
        assert_eq!(value, json!({"text":""}));
    }
}

#[tokio::test]
async fn transcription_sends_original_form_before_the_client_finishes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    let provider = provider_with_base_url(
        &store,
        format!("http://{}/backend-api", listener.local_addr().unwrap()),
    );
    let (release, wait) = oneshot::channel();
    let payload = RawHttpPayload::new("openai", Bytes::from_static(PREFIX))
        .unwrap()
        .with_upload(Box::pin(async_stream::try_stream! {
            wait.await.unwrap();
            yield Bytes::from_static(SUFFIX);
        }));
    let upstream = async {
        let mut socket = BufReader::new(listener.accept().await.unwrap().0);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(socket.read_line(&mut headers).await.unwrap(), 0);
        }
        let headers = headers.to_ascii_lowercase();
        assert!(headers.contains("transfer-encoding: chunked"));
        assert!(!headers.contains("content-length:"));
        assert!(
            headers
                .lines()
                .any(|line| line == format!("content-type: {CONTENT_TYPE}"))
        );
        let mut release = Some(release);
        let mut body = Vec::new();
        loop {
            let mut length = String::new();
            socket.read_line(&mut length).await.unwrap();
            let size = usize::from_str_radix(length.trim(), 16).unwrap();
            let offset = body.len();
            body.resize(offset + size, 0);
            socket.read_exact(&mut body[offset..]).await.unwrap();
            assert_eq!(
                socket.read_u16().await.unwrap(),
                u16::from_be_bytes(*b"\r\n")
            );
            if size == 0 {
                break;
            }
            if body == PREFIX {
                release.take().unwrap().send(()).unwrap();
            }
        }
        assert_eq!(body, [PREFIX, SUFFIX].concat());
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\n\r\n{\"text\":\"yes\"}").await.unwrap();
    };
    let send = send_with_context(
        &provider,
        transcription_request(payload),
        restricted_attempt(GroupPermissions::default()),
    );
    let (response, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(send, upstream)
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap()["text"], "yes");
}

#[tokio::test]
async fn streaming_transcription_keeps_the_account_proxy_and_does_not_replay_a_503() {
    let direct = MockServer::start().await;
    let proxy = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/transcribe"))
        .respond_with(ResponseTemplate::new(503).set_body_json(json!({"error":{"message":"busy"}})))
        .expect(1)
        .mount(&proxy)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    store.set_outbound_proxy(
        ID,
        gateway_core::account::OutboundProxy::parse(&proxy.uri()).unwrap(),
    );
    let provider = provider_with_base_url(&store, format!("{}/backend-api", direct.uri()));
    let payload = RawHttpPayload::new("openai", Bytes::from_static(PREFIX))
        .unwrap()
        .with_upload(Box::pin(futures::stream::iter([Ok(Bytes::from_static(
            SUFFIX,
        ))])));
    let error = send_with_context(
        &provider,
        transcription_request(payload),
        restricted_attempt(GroupPermissions::default()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.upstream_status(), Some(503));
    assert!(error.retry_is_prohibited());
    assert!(direct.received_requests().await.unwrap().is_empty());
    let requests = proxy.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_upload(&requests[0]);
}

#[tokio::test]
async fn transcription_releases_unfinished_uploads_on_cancel_timeout_or_premature_success() {
    for expected in [
        ProviderErrorKind::Protocol,
        ProviderErrorKind::Cancelled,
        ProviderErrorKind::Timeout,
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, ID).await;
        let provider =
            provider_with_base_url(&store, format!("http://{}", listener.local_addr().unwrap()));
        let cancellation = CancellationToken::new();
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_transcription_pending").unwrap(),
                ClientApiKeyId::new("key_openai_contract").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(2),
            account_policy(),
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(contract_account_scope()),
            None,
            cancellation.clone(),
        );
        let (reading, started) = oneshot::channel();
        let (guard, dropped) = oneshot::channel::<()>();
        let payload = RawHttpPayload::new("openai", Bytes::from_static(PREFIX))
            .unwrap()
            .with_upload(Box::pin(futures::stream::once(async move {
                let _guard = guard;
                reading.send(()).unwrap();
                std::future::pending().await
            })));
        let upstream = async {
            let mut socket = listener.accept().await.unwrap().0;
            started.await.unwrap();
            if expected == ProviderErrorKind::Cancelled {
                cancellation.cancel();
            } else if expected == ProviderErrorKind::Protocol {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\n\r\n{\"text\":\"yes\"}").await.unwrap();
            }
            // 保持连接直到未读的上传流被丢弃，避免断开连接代替取消或超时。
            assert!(dropped.await.is_err());
        };
        let send = send_with_context(&provider, transcription_request(payload), attempt);
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(send, upstream)
        })
        .await
        .unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.kind(), expected);
        assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
        assert!(error.retry_is_prohibited());
    }
}

#[tokio::test]
async fn transcription_preserves_late_client_errors_and_prohibits_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    let provider = provider_with_base_url(
        &store,
        format!("http://{}/backend-api", listener.local_addr().unwrap()),
    );
    let payload = RawHttpPayload::new("openai", Bytes::from_static(PREFIX))
        .unwrap()
        .with_upload(Box::pin(futures::stream::iter([Err(
            HttpUploadError::TooLarge,
        )])));
    let error = timeout(
        Duration::from_secs(5),
        send_with_context(
            &provider,
            transcription_request(payload),
            restricted_attempt(GroupPermissions::default()),
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert!(error.retry_is_prohibited());
    assert_eq!(
        GatewayError::from_provider(&error).client_error_code(),
        Some("request_too_large")
    );
}

#[tokio::test]
async fn transcription_preserves_upstream_content_type_and_non_json_bytes() {
    let server = MockServer::start().await;
    let reply = b"  text\r\n";
    Mock::given(method("POST"))
        .and(path("/transcribe"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(reply.to_vec(), "text/plain; charset=utf-8")
                .insert_header("chatgpt-account-id", "private"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ID).await;
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            transcription(),
            restricted_attempt(GroupPermissions::default()),
        )
        .await
        .unwrap();
    let mut media = None;
    let mut body = None;
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        if let Some(observation) = event.response_observation() {
            for header in observation.client_headers() {
                assert_ne!(header.name(), "chatgpt-account-id");
                if header.name() == "content-type" {
                    media = Some(header.value().clone());
                }
            }
        }
        if let Some(wire) = event.into_parts().1 {
            body = wire.into_raw_http_body();
        }
    }
    assert_eq!(media.unwrap(), "text/plain; charset=utf-8");
    assert_eq!(body.unwrap().as_ref(), reply);
}
