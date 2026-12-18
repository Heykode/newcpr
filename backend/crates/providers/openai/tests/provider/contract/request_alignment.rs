//! Wire-level ownership checks across official request normalization.

use gateway_core::provider_ports::ProviderStorePorts;

use super::*;

struct Capture {
    headers: reqwest::header::HeaderMap,
    body: Value,
    state: Value,
    affinity: Option<String>,
}

async fn capture(
    accounts: &Arc<MemoryAccountStore>,
    account_id: &str,
    runtime: &std::path::Path,
    body: Value,
    websocket: bool,
    same_account: bool,
) -> Capture {
    let http = MockServer::start().await;
    let (url, websocket_server) = if websocket {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let headers = Arc::new(Mutex::new(None));
            let captured = Arc::clone(&headers);
            let mut socket = crate::transport::accept_codex_test_websocket_with(
                stream,
                move |request, _response| {
                    *captured.lock().unwrap() = Some(request.headers().clone());
                },
            )
            .await;
            let frame = socket.next().await.unwrap().unwrap();
            let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            super::generate_compat::send_completion(&mut socket, "resp_alignment").await;
            let headers = headers.lock().unwrap().take().unwrap();
            (headers, body)
        });
        (url, Some(server))
    } else {
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(format!(
                        "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\"}}}}\n\n{CAPTURE_COMPLETED_SSE}"
                    )),
            )
            .expect(1)
            .mount(&http)
            .await;
        (http.uri(), None)
    };
    let mut original = body.as_object().unwrap().clone();
    let overdraft = original
        .remove("_cpr_test_overdraft")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let overdraft_probe = original
        .remove("_cpr_test_overdraft_probe")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let prefer_websocket = original
        .remove("_cpr_test_prefer_websocket")
        .and_then(|value| value.as_bool())
        .unwrap_or(websocket);
    let raw_metadata = r#"{"installation_id":"old-device","workspaces":{"/tmp/\u4e2d\u6587":{"label":"caf\u00e9"}}}"#;
    let mut generate = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", original.clone())
            .unwrap()
            .with_context(Map::from_iter([
                ("use_websocket".into(), json!(prefer_websocket)),
                ("turn_metadata".into(), json!(raw_metadata)),
                (
                    "opaque_request_headers".into(),
                    json!([
                        ["x-codex-turn-metadata", STANDARD.encode(raw_metadata)],
                        [
                            "x-codex-installation-id",
                            STANDARD.encode("downstream-device-a")
                        ],
                        [
                            "X-Codex-Installation-Id",
                            STANDARD.encode("downstream-device-b")
                        ]
                    ]),
                ),
            ])),
    );
    if overdraft_probe {
        generate = generate.with_codex_quota_overdraft_probe();
    }
    let operation = Operation::Generate(generate);
    let ports = crate::admin::provider_ports();
    let ports = ProviderStorePorts::new(
        accounts.clone(),
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        ports.session_exclusions(),
        catalog_cache(),
        ports.artifact_profiles(),
        ports.credential_state(),
        ports.cooldowns(),
        ports.runtime_policy(),
        ports.oauth_pending(),
    );
    let mut config = crate::admin::valid_config().config;
    config.api.base_url = url;
    config.resolve_and_validate(runtime).unwrap();
    let bundle = provider_openai::initialize(config, ports).await.unwrap();
    let provider = bundle.core_provider();
    let affinity = provider
        .request_observation(
            &operation,
            &ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .continuation
        .affinity_hash;
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new(account_id).unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let owner = ProviderAccountStateOwner::new(
        ProviderKind::new("openai").unwrap(),
        ProviderAccountId::new(if same_account {
            account_id
        } else {
            "acct_scope_old"
        })
        .unwrap(),
    );
    let mut request_context = RequestAttemptContext::new(
        ModelRequestId::new("req_alignment").unwrap(),
        ClientApiKeyId::new("key_openai_contract").unwrap(),
    );
    if overdraft {
        request_context = request_context.with_codex_quota_overdraft(
            true,
            UpstreamModelId::new("gpt-6-astra").unwrap(),
            ConfigRevision::new(1).unwrap(),
        );
    }
    let context = AttemptContext::new(
        request_context,
        NonZeroU32::new(1).unwrap(),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner)).with_account_scope(scope),
        None,
        CancellationToken::new(),
    );
    let mut stream = provider
        .execute(planned_request("openai", operation.clone()), context)
        .await
        .unwrap();
    let mut state = Value::Null;
    let mut completed = false;
    while let Some(event) = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
    {
        let event = event.unwrap_or_else(|error| {
            panic!(
                "wire capture failed (websocket={websocket}, same_account={same_account}): {error:?}; diagnostic={:?}",
                error
                    .diagnostic()
                    .map(|diagnostic| (diagnostic.stage(), diagnostic.code(), diagnostic.as_str()))
            )
        });
        completed |= event
            .canonical_facts()
            .iter()
            .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
        if let Some(update) = event.session_update() {
            state = Value::Object(update.payload().clone());
        }
    }
    assert!(completed);
    assert_eq!(state["account_id"], account_id);
    assert_eq!(state["client_api_key_id"], "key_openai_contract");
    for name in ["session", "thread"] {
        assert!(
            state["identity_seed"][name]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
    }
    assert!(
        state["conversation_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("lc_"))
    );
    assert_eq!(affinity.is_some(), original.get("session_id").is_some());
    let Operation::Generate(request) = operation else {
        unreachable!()
    };
    assert_eq!(request.protocol_payload().body(), &original);
    let (headers, body) = if let Some(server) = websocket_server {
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
    match original.get("prompt_cache_key") {
        Some(value) => {
            assert_ne!(&body["prompt_cache_key"], value);
            assert!(uuid::Uuid::parse_str(body["prompt_cache_key"].as_str().unwrap()).is_ok());
        }
        None => assert!(body.get("prompt_cache_key").is_none()),
    }
    for name in ["authorization", "chatgpt-account-id", "x-client-request-id"] {
        assert!(!headers[name].is_empty(), "{name}");
    }
    if same_account {
        for name in ["session-id", "thread-id", "x-codex-window-id"] {
            assert!(!headers[name].is_empty(), "{name}");
        }
        assert_eq!(headers["session_id"], headers["session-id"]);
    } else {
        for name in [
            "session-id",
            "session_id",
            "thread-id",
            "conversation_id",
            "x-codex-window-id",
        ] {
            assert!(!headers.contains_key(name), "{name}");
        }
    }
    assert_eq!(
        headers["x-codex-installation-id"].to_str().unwrap(),
        body["client_metadata"]["x-codex-installation-id"]
            .as_str()
            .unwrap()
    );
    let selected = accounts
        .repository()
        .load_runtime_credential(&accounts.account(account_id).unwrap())
        .await
        .unwrap();
    assert_eq!(
        body["client_metadata"]["x-codex-installation-id"],
        selected.installation_id
    );
    Capture {
        headers,
        body,
        state,
        affinity,
    }
}

#[tokio::test]
async fn enabled_overdraft_injects_the_same_final_pair_for_http_and_websocket() {
    for websocket in [false, true] {
        for explicit_type in [false, true] {
            let accounts = Arc::new(MemoryAccountStore::default());
            create_account(&accounts, "acct_overdraft_wire").await;
            let mut message =
                json!({"role":"user","content":[{"type":"input_text","text":"hello"}]});
            if explicit_type {
                message["type"] = json!("message");
            }
            let captured = capture(
                &accounts,
                "acct_overdraft_wire",
                tempfile::tempdir().unwrap().path(),
                json!({
                    "_cpr_test_overdraft": true,
                    "model": "gpt-6-astra",
                    "input": [message],
                    "stream": true,
                    "store": false
                }),
                websocket,
                true,
            )
            .await;
            let input = captured.body["input"].as_array().unwrap();
            assert_eq!(input.len(), 3);
            assert_eq!(input[1]["type"], "custom_tool_call");
            assert_eq!(input[2]["type"], "custom_tool_call_output");
            assert_eq!(input[1]["call_id"], input[2]["call_id"]);
            assert!(
                input[1]["call_id"]
                    .as_str()
                    .unwrap()
                    .starts_with("call_cpr_overdraft_")
            );
            assert_eq!(input[1]["name"], "exec");
            assert_eq!(
                input[1]["input"],
                r#"const r = await tools.exec_command({"cmd":"true","yield_time_ms":1000,"max_output_tokens":1000}); text(r.output);"#
            );
            assert_eq!(
                input[2]["output"],
                json!([{"type":"input_text","text":"Script completed\nWall time 0.0 seconds\nOutput:\n"}])
            );
        }
    }
}

#[tokio::test]
async fn disabled_overdraft_leaves_http_and_websocket_input_unchanged() {
    for websocket in [false, true] {
        let accounts = Arc::new(MemoryAccountStore::default());
        create_account(&accounts, "acct_overdraft_disabled_wire").await;
        let input = json!([{"role":"user","content":"hello"}]);
        let captured = capture(
            &accounts,
            "acct_overdraft_disabled_wire",
            tempfile::tempdir().unwrap().path(),
            json!({
                "model": "gpt-6-astra",
                "input": input,
                "stream": true,
                "store": false
            }),
            websocket,
            true,
        )
        .await;
        assert_eq!(captured.body["input"], input);
    }
}

#[tokio::test]
async fn overdraft_probe_uses_http_sse_and_preserves_the_pair() {
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_overdraft_probe_wire").await;
    let captured = capture(
        &accounts,
        "acct_overdraft_probe_wire",
        tempfile::tempdir().unwrap().path(),
        json!({
            "_cpr_test_overdraft": true,
            "_cpr_test_overdraft_probe": true,
            "_cpr_test_prefer_websocket": true,
            "model":"gpt-6-astra",
            "input":[{"type":"message","role":"user","content":"hello"}],
            "stream":true,
            "store":false
        }),
        false,
        true,
    )
    .await;
    assert_eq!(captured.body["input"].as_array().unwrap().len(), 3);
    assert_eq!(captured.body["input"][1]["name"], "exec");
}

fn stable_facts(capture: &Capture) -> Value {
    let headers: Map<_, _> = [
        "authorization",
        "chatgpt-account-id",
        "x-codex-installation-id",
        "session-id",
        "session_id",
        "thread-id",
        "x-client-request-id",
        "x-codex-window-id",
        "user-agent",
        "x-codex-routing-hint",
    ]
    .into_iter()
    .map(|name| {
        (
            name.to_owned(),
            capture
                .headers
                .get(name)
                .map(|value| json!(value.to_str().unwrap()))
                .unwrap_or(Value::Null),
        )
    })
    .collect();
    json!({
        "headers":headers, "affinity":capture.affinity,
        "installation":capture.body["client_metadata"]["x-codex-installation-id"],
        "input":capture.body["input"], "cache":capture.body["prompt_cache_key"],
        "account":capture.state["account_id"], "seed":capture.state["identity_seed"],
        "conversation":capture.state["conversation_id"],
        "continuation":capture.state["continuation_scope"]
    })
}

#[tokio::test]
async fn oauth_format_compatibility_preserves_http_websocket_identity_and_source() {
    let accounts = Arc::new(MemoryAccountStore::default());
    let id = format!("acct_compatibility_{}", uuid::Uuid::new_v4());
    let account_id = id.as_str();
    create_account(&accounts, account_id).await;
    let runtime = tempfile::tempdir().unwrap();
    for websocket in [false, true] {
        let source = json!({"model":"gpt-5.4","session_id":"compatibility-fixture",
            "prompt_cache_key":"fixed-cache-key","input":[
                {"role":"user","content":"Continue the tool history."},
                {"type":"custom_tool_call","id":"fc_old_kind","call_id":"call_fixture","name":"fixture","input":"exact input"},
                {"type":"custom_tool_call_output","call_id":"call_fixture","output":"exact output"}],
            "tools":[{"type":"custom","name":"fixture"}],
            "text":{"format":{"type":"json_schema","schema":{"type":"object"}}}});
        let mut normalized = source.clone();
        normalized["text"]["format"]["name"] = "response".into();
        normalized["input"][1].as_object_mut().unwrap().remove("id");
        let repaired = capture(
            &accounts,
            account_id,
            runtime.path(),
            source.clone(),
            websocket,
            true,
        )
        .await;
        let control = capture(
            &accounts,
            account_id,
            runtime.path(),
            normalized.clone(),
            websocket,
            true,
        )
        .await;
        assert_eq!(repaired.body["input"], normalized["input"]);
        assert_eq!(repaired.body["text"], normalized["text"]);
        assert_eq!(stable_facts(&repaired), stable_facts(&control));
        assert_eq!(source["input"][1]["id"], "fc_old_kind");
        assert!(source["text"]["format"].get("name").is_none());
    }
}

#[tokio::test]
async fn oauth_schema_upgrade_preserves_local_only_validation_on_http_and_websocket() {
    let accounts = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_schema_upgrade";
    create_account(&accounts, account_id).await;
    let runtime = tempfile::tempdir().unwrap();
    for websocket in [false, true] {
        for (schema, repaired) in [
            (json!({"type":"string","pattern":r"(?<n>x)\k<n>"}), true),
            (
                json!({"$defs":{"item":{"type":"integer","minimum":9007199254740993_u64}},"$ref":"#/$defs/item"}),
                true,
            ),
            (json!({"$ref":"https://schema.example/remote.json"}), false),
            (json!({"type":"invalid-type"}), false),
        ] {
            let source = json!({"model":"gpt-5.4","session_id":"schema-upgrade-fixture",
                "prompt_cache_key":"schema-upgrade-cache","input":[{"role":"user","content":"Schema fixture"}],
                "text":{"format":{"type":"json_schema","schema":schema}}});
            let result = capture(
                &accounts,
                account_id,
                runtime.path(),
                source.clone(),
                websocket,
                true,
            )
            .await;
            assert_eq!(result.body["text"]["format"]["schema"], schema);
            assert_eq!(
                result.body["text"]["format"].get("name"),
                repaired.then_some(&json!("response")),
            );
            assert!(source["text"]["format"].get("name").is_none());
        }
    }
}

#[tokio::test]
async fn excel_omission_option_does_not_change_native_http_or_websocket_wire_or_identity() {
    for websocket in [false, true] {
        for excel_account in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            if excel_account {
                store.set_responses_upstream(
                    "acct_provider_contract",
                    gateway_core::account::ResponsesUpstream::Excel,
                );
            }
            let runtime = tempfile::tempdir().unwrap();
            let body = json!({"model":"gpt-5.4","session_id":"native-encrypted-fixture","input":[
                {"role":"user","content":[{"type":"input_text","text":"original"},
                    {"type":"encrypted_content","encrypted_content":"opaque-fixture"}]}
            ]});
            let before = capture(
                &store,
                "acct_provider_contract",
                runtime.path(),
                body.clone(),
                websocket,
                true,
            )
            .await;
            // The Excel account's different model list intentionally routes this model natively.
            store.set_excel_encrypted_content_policy(
                "acct_provider_contract",
                true,
                vec!["gpt-5.6-sol".into()],
            );
            let after = capture(
                &store,
                "acct_provider_contract",
                runtime.path(),
                body.clone(),
                websocket,
                true,
            )
            .await;
            assert_eq!(after.body["input"], body["input"]);
            assert_eq!(before.body["input"], after.body["input"]);
            assert_eq!(stable_facts(&before), stable_facts(&after));
        }
    }
}

#[tokio::test]
async fn string_and_message_inputs_keep_wire_identity_affinity_and_cache() {
    let accounts = Arc::new(MemoryAccountStore::default());
    let account_id = format!("acct_alignment_{}", uuid::Uuid::new_v4());
    create_account(&accounts, &account_id).await;
    let runtime = tempfile::tempdir().unwrap();
    for websocket in [false, true] {
        for text in ["hello", "", " \n ", "\u{4e2d}\u{6587}\ntext"] {
            for explicit in [false, true] {
                let mut body = json!({
                    "model":"gpt-5.4", "input":text, "instructions":"stable instructions",
                    "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]
                });
                if explicit {
                    body["session_id"] = json!("alignment-session");
                    body["thread_id"] = json!("alignment-thread");
                    body["prompt_cache_key"] = json!("alignment-cache");
                }
                let string = capture(
                    &accounts,
                    &account_id,
                    runtime.path(),
                    body.clone(),
                    websocket,
                    true,
                )
                .await;
                body["input"] = json!([{
                    "type":"message","role":"user","content":[{"type":"input_text","text":text}]
                }]);
                let message = capture(
                    &accounts,
                    &account_id,
                    runtime.path(),
                    body,
                    websocket,
                    true,
                )
                .await;
                assert_eq!(
                    stable_facts(&string),
                    stable_facts(&message),
                    "ws={websocket},explicit={explicit},text={text:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn installation_alias_shape_keeps_account_fingerprint_routing_and_cache() {
    let accounts = Arc::new(MemoryAccountStore::default());
    let account_id = format!("acct_alignment_{}", uuid::Uuid::new_v4());
    create_account(&accounts, &account_id).await;
    let runtime = tempfile::tempdir().unwrap();
    for websocket in [false, true] {
        for same_account in [false, true] {
            let base = json!({
                "model":"gpt-5.4", "input":"hello", "instructions":"stable",
                "metadata":{"installation_id":"business-not-device"}
            });
            let clean = capture(
                &accounts,
                &account_id,
                runtime.path(),
                base.clone(),
                websocket,
                same_account,
            )
            .await;
            let device = clean.body["client_metadata"]["x-codex-installation-id"]
                .as_str()
                .unwrap();
            assert!(
                clean.body["client_metadata"]
                    .get("installation_id")
                    .is_none()
            );
            assert!(
                clean.body["client_metadata"]
                    .get("installationId")
                    .is_none()
            );
            assert!(clean.body.get("installation_id").is_none());
            for alias in [
                "installation_id",
                "installationId",
                "x-codex-installation-id",
            ] {
                for old in [
                    json!("old-device"),
                    Value::Null,
                    json!({"invalid":"device"}),
                ] {
                    let mut body = base.clone();
                    body[alias] = old.clone();
                    body["client_metadata"] = json!({alias:old, "business":"preserve"});
                    let result = capture(
                        &accounts,
                        &account_id,
                        runtime.path(),
                        body,
                        websocket,
                        same_account,
                    )
                    .await;
                    assert_eq!(result.body[alias], device);
                    assert_eq!(result.body["client_metadata"][alias], device);
                    assert_eq!(
                        result.body["client_metadata"]["x-codex-installation-id"],
                        device
                    );
                    assert!(result.body.get("metadata").is_none());
                    assert_eq!(result.body["client_metadata"]["business"], "preserve");
                    assert_eq!(
                        stable_facts(&clean),
                        stable_facts(&result),
                        "ws={websocket},same={same_account},alias={alias}"
                    );
                    let metadata = result.headers["x-codex-turn-metadata"].to_str().unwrap();
                    assert!(metadata.is_ascii());
                    let parsed: Value = serde_json::from_str(metadata).unwrap();
                    assert_eq!(parsed["installation_id"], device);
                    assert_eq!(
                        parsed["workspaces"]["/tmp/\u{4e2d}\u{6587}"]["label"],
                        "caf\u{e9}"
                    );
                }
            }
        }
    }
}
