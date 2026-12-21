use super::*;
use gateway_core::account::FastMode;
use gateway_core::routing::{ModelPresentation, ModelServiceTier};

pub(super) fn fast_request(
    operation: Operation,
    mode: FastMode,
    priority_catalog: bool,
) -> ProviderRequest {
    let provider = ProviderKind::new("openai").expect("provider");
    let model = UpstreamModelId::new("gpt-5.4").expect("model");
    let groups: Vec<_> = (1..=2)
        .map(|id| gateway_core::routing::AccountGroupId::new(format!("grp_{id:032x}")).unwrap())
        .collect();
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(
            RuntimeAccountDirectory::new(
                ["acct_provider_contract", "acct_other_fast_group"]
                    .into_iter()
                    .zip(&groups)
                    .map(|(id, group)| {
                        (
                            ProviderAccountId::new(id).unwrap(),
                            RuntimeAccount::new(provider.clone(), [group.clone()].into()),
                        )
                    })
                    .collect(),
            )
            .with_group_fast_modes(
                [
                    (groups[0].clone(), mode),
                    (
                        groups[1].clone(),
                        if mode == FastMode::Disabled {
                            FastMode::Enabled
                        } else {
                            FastMode::Disabled
                        },
                    ),
                ]
                .into(),
            ),
        ),
        ClientRoutingScope::restricted(
            groups
                .iter()
                .map(|id| {
                    gateway_core::routing::RoutingGroupSnapshot::new(id.clone(), id.to_string())
                })
                .collect(),
            groups.into_iter().collect(),
            [provider.clone()].into(),
        )
        .unwrap(),
    ));
    let mut provider_model = ProviderModel::new(
        provider.clone(),
        model,
        ModelCapabilities::new(BTreeSet::from([operation.kind()]), Some(32_000))
            .with_upstream_feature_validation(),
    );
    if priority_catalog {
        provider_model = provider_model.with_presentation(
            ModelPresentation::new(None, None)
                .with_service_tiers(vec![ModelServiceTier::new("priority", "Fast", "Fast")]),
        );
    }
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        account_policy(),
        vec![provider],
        vec![provider_model],
        Vec::new(),
    )
    .expect("snapshot");
    let plan = snapshot
        .plan(
            &PublicModelId::new("gpt-5.4").expect("public model"),
            &operation,
            scope,
            &RoutingContext::default(),
        )
        .expect("plan");
    ProviderRequest::new(operation, plan.candidates()[0].clone())
}

#[derive(Default)]
struct MeteredTurn {
    tier: Option<String>,
    costs: Vec<u128>,
    state: Option<ProviderSessionState>,
}

async fn execute_and_meter(
    provider: &CodexProvider,
    request: ProviderRequest,
    attempt: AttemptContext,
) -> MeteredTurn {
    let mut stream = provider
        .execute(request, attempt)
        .await
        .expect("provider stream");
    let mut completed = false;
    let mut turn = MeteredTurn::default();
    while let Some(event) = stream.next().await {
        let event = event.expect("provider event");
        if let Some(tier) = event.response_observation().and_then(|o| o.service_tier()) {
            turn.tier = Some(tier.to_owned());
        }
        if let Some(update) = event.session_update() {
            turn.state = Some(update.clone());
        }
        for fact in event.canonical_facts() {
            match fact {
                GatewayEvent::Completed(_) => completed = true,
                GatewayEvent::CalculatedCost(cost) => {
                    turn.costs.push(cost.total().amount().scaled())
                }
                _ => {}
            }
        }
    }
    assert!(completed);
    turn
}

async fn capture_fast_request(
    mode: FastMode,
    tiers: &[&str],
    tier: Option<Value>,
) -> (Value, Value, MeteredTurn) {
    let mut body = json!({
        "model": "gpt-5.4",
        "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "keep"}]}],
        "client_metadata": {"thread_id": "root", "service_tier": "nested-keep"}
    })
    .as_object()
    .expect("body")
    .clone();
    if let Some(tier) = tier {
        body.insert("service_tier".into(), tier);
    }
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body)
            .expect("payload")
            .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))])),
    ));
    capture_fast_operation(mode, tiers, operation).await
}

async fn capture_fast_operation(
    mode: FastMode,
    tiers: &[&str],
    operation: Operation,
) -> (Value, Value, MeteredTurn) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!(
                    "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\",\"service_tier\":\"default\"}}}}\n\n{CAPTURE_COMPLETED_SSE}"
                )),
        )
        .expect(2)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let mut model: Value =
        serde_json::from_slice::<Value>(OFFICIAL_FIXTURE).unwrap()["models"][0].clone();
    model["service_tiers"] = Value::Array(
        tiers
            .iter()
            .map(|id| json!({"id":id,"name":id,"description":id}))
            .collect(),
    );
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"models":[model]})))
        .mount(&server)
        .await;
    let (provider, catalog, _) = super::scheduling::waiting_provider_with_catalog(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        server.uri(),
        Arc::default(),
        Arc::default(),
        NonZeroU32::MIN,
    );
    catalog.refresh_catalogs().await.unwrap();
    let request = |mode| fast_request(operation.clone(), mode, tiers.contains(&"priority"));
    let attempt = || context("req_fast_policy", CancellationToken::new());
    execute_and_meter(&provider, request(FastMode::Default), attempt()).await;
    let turn = execute_and_meter(&provider, request(mode), attempt()).await;
    let requests: Vec<_> = server
        .received_requests()
        .await
        .expect("captured request")
        .into_iter()
        .filter(|r| r.method.as_str() == "POST")
        .collect();
    assert_eq!(requests.len(), 2);
    let sent = captured_request_body(&requests[1]);
    let hint = match sent["service_tier"].as_str() {
        Some(tier) => format!("model=gpt-5.4;tier={tier}"),
        None => "model=gpt-5.4".to_owned(),
    };
    assert_eq!(requests[1].headers["x-codex-routing-hint"], hint);
    (captured_request_body(&requests[0]), sent, turn)
}

#[tokio::test]
async fn ultrafast_fallback_overrides_explicit_tiers_and_bills_the_outbound_request() {
    for requested in [
        None,
        Some(Value::Null),
        Some(json!("default")),
        Some(json!("priority")),
        Some(json!("flex")),
        Some(json!(17)),
    ] {
        let (original, sent, turn) =
            capture_fast_request(FastMode::Ultrafast, &["priority"], requested).await;
        assert_eq!(sent["service_tier"], "priority");
        assert_eq!(sent["client_metadata"], original["client_metadata"]);
        assert_eq!(turn.tier.as_deref(), Some("priority"));
        assert_eq!(turn.costs, [350_000]);
    }
    for (mode, advertised, requested) in [
        (FastMode::Enabled, &["ultrafast"][..], json!("ultrafast")),
        (FastMode::Ultrafast, &[][..], json!("priority")),
    ] {
        let (_, sent, turn) = capture_fast_request(mode, advertised, Some(requested)).await;
        assert_eq!(sent["service_tier"], "default");
        assert_eq!(turn.tier.as_deref(), Some("default"));
        assert_eq!(turn.costs, [175_000]);
    }
}

#[tokio::test]
async fn chat_does_not_inherit_the_responses_ultrafast_fallback() {
    for streaming in [false, true] {
        for (fields, expected, cost) in [
            (json!({"service_tier": "default"}), None, 175_000),
            (json!({"service_tier": "auto"}), None, 175_000),
            (json!({"service_tier": null}), None, 175_000),
            (json!({}), None, 175_000),
            (
                json!({"service_tier": "priority"}),
                Some("priority"),
                350_000,
            ),
            (json!({"service_tier": "flex"}), Some("flex"), 87_500),
        ] {
            let operation = super::chat::chat_operation(streaming, fields.clone());
            let (baseline, sent, turn) =
                capture_fast_operation(FastMode::Ultrafast, &["priority"], operation).await;
            assert_eq!(
                baseline.get("service_tier"),
                expected.map(Value::from).as_ref()
            );
            assert_eq!(
                sent.get("service_tier"),
                baseline.get("service_tier"),
                "stream={streaming}, fields={fields}"
            );
            assert_eq!(turn.tier.as_deref(), expected);
            assert_eq!(turn.costs, [cost]);
        }
    }
}

#[tokio::test]
async fn chat_keeps_explicit_fast_group_controls() {
    for (mode, input, expected) in [
        (FastMode::Enabled, "default", "priority"),
        (FastMode::Disabled, "priority", "default"),
        (FastMode::Ultrafast, "default", "ultrafast"),
    ] {
        let operation = super::chat::chat_operation(false, json!({"service_tier": input}));
        let (_, sent, turn) =
            capture_fast_operation(mode, &["priority", "ultrafast"], operation).await;
        assert_eq!(sent["service_tier"], expected);
        assert_eq!(turn.tier.as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn ultrafast_fallback_recomputes_and_meters_each_websocket_turn() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let catalog_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"models":[{
            "slug":"gpt-5.4","display_name":"Test",
            "service_tiers":[{"id":"priority","name":"Fast","description":"Fast"}]
        }]})))
        .expect(1)
        .mount(&catalog_server)
        .await;
    provider_with_loaded_catalog(&store, catalog_server.uri()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (provider, _, catalog) = provider_services_with_profile(
        &store,
        Arc::default(),
        format!("http://{}", listener.local_addr().unwrap()),
        Arc::default(),
        0,
        wire_profile(),
    );
    catalog.restore().await.unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_codex_test_websocket(socket).await;
        let mut frames = Vec::new();
        for index in 0..3 {
            let message = ws.next().await.unwrap().unwrap();
            let frame: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            frames.push(frame);
            generate_compat::send_completion(&mut ws, &format!("resp_fast_{index}")).await;
        }
        frames
    });
    let seed = generate_with_persisted_session_context(
        "acct_provider_contract",
        "fast-conversation",
        "fast-root",
        "fast-turn",
    );
    let mut state = seed.provider_session_state("openai").unwrap().clone();
    for (index, (requested, expected, cost)) in [
        (Some(Value::Null), Some("priority"), 350_000),
        (None, Some("priority"), 350_000),
        (Some(json!("default")), Some("priority"), 350_000),
    ]
    .into_iter()
    .enumerate()
    {
        let mut body = seed.protocol_payload().body().clone();
        if let Some(tier) = requested {
            body.insert("service_tier".to_owned(), tier);
        }
        let attempt = if index == 0 {
            context("req_fast_first", CancellationToken::new())
        } else {
            let previous = format!("resp_fast_{}", index - 1);
            body.insert("previous_response_id".to_owned(), json!(previous));
            pinned_continuation_context(
                &format!("req_fast_{index}"),
                "acct_provider_contract",
                &previous,
                &previous,
                1,
                ContinuationAttempt::Native,
            )
        };
        let payload = ProtocolPayload::json_object("openai", body).unwrap();
        let generation =
            GenerateRequest::from_protocol_payload(payload).with_provider_session_state(state);
        let operation = Operation::Generate(websocket_fixture_request(generation));
        let request = fast_request(operation, FastMode::Ultrafast, true);
        let turn = timeout(
            Duration::from_secs(5),
            execute_and_meter(&provider, request, attempt),
        )
        .await
        .unwrap();
        assert_eq!(turn.tier.as_deref(), expected);
        assert_eq!(turn.costs, [cost]);
        state = turn.state.expect("completed turn owns the continuation");
        assert_eq!(state.payload()["continuation_scope"], "connection_local");
    }
    let frames = server.await.unwrap();
    assert_eq!(frames[0]["service_tier"], "priority");
    assert_eq!(frames[1]["service_tier"], "priority");
    assert_eq!(frames[2]["service_tier"], "priority");
    assert_eq!(frames[1]["previous_response_id"], "resp_fast_0");
    assert_eq!(frames[2]["previous_response_id"], "resp_fast_1");
}

#[tokio::test]
async fn fast_group_policy_only_changes_the_supported_top_level_service_tier() {
    for (mode, supported, before, expected) in [
        (FastMode::Default, true, None, None),
        (
            FastMode::Default,
            true,
            Some(json!("priority")),
            Some(json!("priority")),
        ),
        (FastMode::Enabled, true, None, Some(json!("priority"))),
        (
            FastMode::Enabled,
            true,
            Some(Value::Null),
            Some(json!("priority")),
        ),
        (
            FastMode::Enabled,
            true,
            Some(json!("default")),
            Some(json!("priority")),
        ),
        (FastMode::Enabled, false, None, None),
        (FastMode::Ultrafast, true, None, Some(json!("ultrafast"))),
        (
            FastMode::Ultrafast,
            true,
            Some(Value::Null),
            Some(json!("ultrafast")),
        ),
        (FastMode::Ultrafast, false, None, None),
        (
            FastMode::Ultrafast,
            false,
            Some(Value::Null),
            Some(json!("default")),
        ),
        (
            FastMode::Disabled,
            true,
            Some(json!("ultrafast")),
            Some(json!("default")),
        ),
        (
            FastMode::Enabled,
            true,
            Some(json!("flex")),
            Some(json!("priority")),
        ),
        (
            FastMode::Enabled,
            true,
            Some(json!("auto")),
            Some(json!("priority")),
        ),
        (
            FastMode::Enabled,
            true,
            Some(json!(17)),
            Some(json!("priority")),
        ),
        (
            FastMode::Disabled,
            true,
            Some(json!("priority")),
            Some(json!("default")),
        ),
        (
            FastMode::Disabled,
            false,
            Some(json!("fast")),
            Some(json!("default")),
        ),
        (
            FastMode::Disabled,
            true,
            Some(json!("flex")),
            Some(json!("flex")),
        ),
    ] {
        let tiers: &[&str] = if supported {
            &["priority", "ultrafast"]
        } else {
            &[]
        };
        let (baseline, body, ..) = capture_fast_request(mode, tiers, before.clone()).await;
        assert_eq!(
            body.get("service_tier"),
            expected.as_ref(),
            "{mode:?}, {before:?}"
        );
        assert_eq!(body["model"], "gpt-5.4");
        assert_eq!(
            body["input"],
            json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "keep"}]}])
        );
        let thread = body["client_metadata"]["thread_id"].as_str().unwrap();
        assert_ne!(thread, "root", "target account identity must remain scoped");
        assert_eq!(uuid::Uuid::parse_str(thread).unwrap().get_version_num(), 4);
        assert_ne!(body["prompt_cache_key"], thread);
        assert_eq!(body["client_metadata"]["service_tier"], "nested-keep");
        let mut baseline = baseline.as_object().unwrap().clone();
        let mut business_body = body.as_object().unwrap().clone();
        baseline.remove("service_tier");
        business_body.remove("service_tier");
        assert_eq!(
            business_body, baseline,
            "Fast may only change the top-level tier"
        );
        let (_, repeated, ..) = capture_fast_request(mode, tiers, expected.clone()).await;
        assert_eq!(repeated.get("service_tier"), expected.as_ref());
    }
}
