//! Selected-account catalog normalization at the actual OAuth transport boundary.

use super::*;
use gateway_core::account::AccountCatalogObservation;

enum CatalogBoundary {
    Current,
    Relogin,
    UnlistedModel,
}

pub(super) fn model_catalog(levels: &[&str]) -> Value {
    let levels: Vec<_> = levels
        .iter()
        .map(|effort| json!({"effort":effort}))
        .collect();
    json!({"models":[
        {"slug":"client-alias","display_name":"alias","supported_reasoning_levels":[{"effort":"none"}]},
        {"slug":"gpt-5.4","display_name":"target","supported_reasoning_levels":levels}
    ]})
}

pub(super) async fn save_catalog(
    store: &Arc<MemoryAccountStore>,
    account_id: &str,
    document: Value,
) {
    let account = store.account(account_id).unwrap();
    let bytes = [&[0_u8][..], &serde_json::to_vec(&document).unwrap()].concat();
    assert!(
        store
            .save_account_catalog(
                &AccountCatalogObservation {
                    account_id: account.id().clone(),
                    revision: account.revision(),
                    plan: account.plan_type().map(str::to_owned),
                    observed_at: SystemTime::now(),
                    etag: None,
                },
                &bytes
            )
            .await
            .unwrap()
    );
}

fn operation(body: &Value, websocket: bool, chat: bool) -> Operation {
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            if chat { "chat_completions" } else { "openai" },
            body.as_object().unwrap().clone(),
        )
        .unwrap()
        .with_context(Map::from_iter([("use_websocket".into(), json!(websocket))])),
    ))
}

pub(super) async fn capture(
    store: &Arc<MemoryAccountStore>,
    body: Value,
    websocket: bool,
    chat: bool,
) -> (Value, Vec<Value>) {
    capture_with_catalog_boundary(store, body, websocket, chat, CatalogBoundary::Current).await
}

async fn capture_with_catalog_boundary(
    store: &Arc<MemoryAccountStore>,
    body: Value,
    websocket: bool,
    chat: bool,
    boundary: CatalogBoundary,
) -> (Value, Vec<Value>) {
    let http = MockServer::start().await;
    let (url, server) = if websocket {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_codex_test_websocket(stream).await;
            let frame = socket.next().await.unwrap().unwrap();
            let sent: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            super::generate_compat::send_completion(&mut socket, "resp_effort").await;
            sent
        });
        (url, Some(server))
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
    let (provider, _, catalog) = provider_services_with_profile(
        store,
        Arc::default(),
        url,
        Arc::default(),
        0,
        wire_profile(),
    );
    catalog.restore().await.unwrap();
    if matches!(boundary, CatalogBoundary::Relogin) {
        use gateway_core::account::{
            CredentialCasOutcome, CredentialCasUpdate, ProviderAccountUpdate,
        };
        let account = store.account("acct_provider_contract").unwrap();
        let loaded = store.load_current_credential(account.id()).await.unwrap();
        let update = CredentialCasUpdate::new(
            account.id().clone(),
            account.revision(),
            ProviderAccountUpdate {
                account_id: account.id().clone(),
                name: account.name().to_owned(),
                email: account.email().map(str::to_owned),
                plan_type: account.plan_type().map(str::to_owned),
            },
            loaded.credential,
            false,
            None,
            None,
        )
        .unwrap();
        assert!(matches!(
            store.compare_and_swap_credential(update).await.unwrap(),
            CredentialCasOutcome::Updated(_)
        ));
    }
    let original = operation(&body, websocket, chat);
    let mut runtime_account =
        RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new());
    if matches!(boundary, CatalogBoundary::UnlistedModel) {
        use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
        runtime_account = runtime_account.with_model_access(
            AccountModelAccess::new(
                AccountModelAccessMode::Allowlist,
                vec!["gpt-5.4".to_owned()],
            )
            .unwrap(),
        );
    }
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new("acct_provider_contract").unwrap(),
            runtime_account,
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let mut stream = provider
        .execute(
            planned_request("openai", original.clone()),
            context_with_account_scope("req_effort", CancellationToken::new(), scope),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_provider_contract"
    );
    let mut summaries = Vec::new();
    let mut completed = false;
    while let Some(event) = timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
    {
        let event = event.unwrap();
        completed |= event
            .wire_event()
            .is_some_and(|wire| wire.data()["type"] == "response.completed");
        if let Some(metadata) = event
            .response_observation()
            .and_then(|observation| observation.provider_metadata())
        {
            summaries.push(serde_json::from_str(metadata.as_json()).unwrap());
        }
    }
    assert!(completed);
    let Operation::Generate(original) = original else {
        unreachable!()
    };
    assert_eq!(
        original.protocol_payload().body(),
        body.as_object().unwrap()
    );
    let sent = if let Some(server) = server {
        timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap()
    } else {
        let requests = http.received_requests().await.unwrap();
        // No request-time model discovery is allowed.
        assert_eq!(requests.len(), 1);
        captured_request_body(&requests[0])
    };
    (sent, summaries)
}

#[tokio::test]
async fn none_effort_follows_the_selected_models_catalog_on_both_transports() {
    for (levels, expected) in [
        (&["high", "minimal", "low"][..], "low"),
        (&["high", "medium"][..], "none"),
        (&["low", "none"][..], "none"),
        (&[][..], "none"),
    ] {
        for websocket in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            save_catalog(&store, "acct_provider_contract", model_catalog(levels)).await;
            let body = json!({"model":"client-alias", "reasoning":{"effort":"none","summary":"auto"},
            "input":[
                {"type":"configuration_update","reasoning":{"effort":"none","other":1}},
                {"type":"configuration_update","reasoning":{"effort":"high"}},
                {"type":"configuration_update","reasoning":{"effort":"none"}},
                {"type":"configuration_update","reasoning":{"summary":"auto"}},
                {"type":"future","reasoning":{"effort":"none"}}
            ]});
            let mut expected_input = body["input"].clone();
            for index in [0, 2] {
                expected_input[index]["reasoning"]["effort"] = json!(expected);
            }
            let (sent, _) = capture(&store, body, websocket, false).await;
            assert_eq!(sent["model"], "gpt-5.4");
            assert_eq!(
                sent["reasoning"],
                json!({"effort":expected,"summary":"auto"})
            );
            assert_eq!(sent["input"], expected_input);
        }
    }
}

#[tokio::test]
async fn missing_or_other_account_catalog_does_not_supply_effort_capabilities() {
    for other_catalog in [false, true] {
        for websocket in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            if other_catalog {
                create_account(&store, "acct_scope_old").await;
                save_catalog(&store, "acct_scope_old", model_catalog(&["low"])).await;
            }
            let (sent, _) = capture(
                &store,
                json!({"model":"gpt-5.4","input":"hello","reasoning":{"effort":"none"}}),
                websocket,
                false,
            )
            .await;
            assert_eq!(sent["reasoning"]["effort"], "none");
        }
    }
}

#[tokio::test]
async fn explicit_none_does_not_chain_the_local_minimal_alias_or_change_other_efforts() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        save_catalog(&store, "acct_provider_contract", model_catalog(&["low"])).await;
        for (effort, expected) in [
            ("minimal", "none"),
            (" minimal ", "none"),
            ("high", "high"),
            (" none ", " none "),
        ] {
            let (sent, summaries) = capture(
                &store,
                json!({"model":"gpt-5.4","reasoning":{"effort":effort},
                "input":[{"type":"configuration_update","reasoning":{"effort":"none"}}]}),
                websocket,
                false,
            )
            .await;
            assert_eq!(sent["reasoning"]["effort"], expected);
            assert_eq!(sent["input"][0]["reasoning"]["effort"], "low");
            if effort.trim() == "minimal" {
                assert!(summaries.iter().any(
                    |value| value["requestSummary"]["requestedReasoningEffort"] == "minimal"
                        && value["requestSummary"]["effectiveReasoningEffort"] == "none"
                ));
            }
        }
        let (sent, _) = capture(
            &store,
            json!({"model":"gpt-5.4","reasoning":{"summary":"auto"},
            "input":[{"type":"configuration_update","reasoning":{"effort":"none"}}]}),
            websocket,
            false,
        )
        .await;
        assert_eq!(sent["reasoning"], json!({"summary":"auto"}));
        assert_eq!(sent["input"][0]["reasoning"]["effort"], "low");
    }
}

#[tokio::test]
async fn chat_none_uses_the_same_selected_account_normalization() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        save_catalog(&store, "acct_provider_contract", model_catalog(&["low"])).await;
        let (sent, _) = capture(&store, json!({"model":"client-alias","reasoning_effort":"none","messages":[{"role":"user","content":"hello"}]}), websocket, true).await;
        assert_eq!(sent["model"], "gpt-5.4");
        assert_eq!(sent["reasoning"]["effort"], "low");
    }
}

#[tokio::test]
async fn relogin_does_not_reuse_the_previous_credential_revision_catalog() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        save_catalog(&store, "acct_provider_contract", model_catalog(&["low"])).await;
        let (sent, _) = capture_with_catalog_boundary(
            &store,
            json!({"model":"gpt-5.4","input":"hello","reasoning":{"effort":"none"}}),
            websocket,
            false,
            CatalogBoundary::Relogin,
        )
        .await;
        assert_eq!(sent["reasoning"]["effort"], "none");
    }
}

#[tokio::test]
async fn explicitly_allowed_unlisted_model_does_not_borrow_alias_capabilities() {
    for websocket in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        save_catalog(&store, "acct_provider_contract", json!({"models":[{
            "slug":"client-alias","display_name":"alias","supported_reasoning_levels":[{"effort":"low"}]
        }]})).await;
        let (sent, _) = capture_with_catalog_boundary(
            &store,
            json!({"model":"client-alias","input":"hello","reasoning":{"effort":"none"}}),
            websocket,
            false,
            CatalogBoundary::UnlistedModel,
        )
        .await;
        assert_eq!(sent["model"], "gpt-5.4");
        assert_eq!(sent["reasoning"]["effort"], "none");
    }
}

#[tokio::test]
async fn standard_cyber_uses_only_selected_model_permissions_and_preserves_explicit_values() {
    for websocket in [false, true] {
        for (programs, expected) in [
            (json!(null), None),
            (json!({"cyber":["daybreak_blue"]}), None),
            (
                json!({"cyber":["standard", "daybreak_blue"]}),
                Some(json!({"cyber":"standard"})),
            ),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            save_catalog(&store, "acct_provider_contract", json!({"models":[
                {"slug":"client-alias", "display_name":"alias", "available_access_programs":{"cyber":["standard"]}},
                {"slug":"gpt-5.4", "display_name":"target", "available_access_programs":programs}
            ]})).await;
            let (sent, _) = capture(
                &store,
                json!({"model":"client-alias", "input":"hello"}),
                websocket,
                false,
            )
            .await;
            assert_eq!(sent.get("access_programs"), expected.as_ref());
            let mut explicit_values =
                vec![Value::Null, json!({}), json!({"cyber":"unknown_future"})];
            if !programs.is_null() {
                explicit_values.push(json!({"cyber":"daybreak_blue"}));
            }
            for explicit in explicit_values {
                let (sent, _) = capture(
                    &store,
                    json!({"model":"gpt-5.4", "input":"hello", "access_programs":explicit}),
                    websocket,
                    false,
                )
                .await;
                assert_eq!(sent["access_programs"], explicit);
            }
        }
    }
}
