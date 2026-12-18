//! 通过公开 Provider 观测、Store 端口及初始化路径验证补充亲和，不开放私有实现。

use gateway_core::engine::provider::Provider;
use gateway_core::operation::CompactRequest;
use gateway_core::provider_ports::ProviderStorePorts;
use gateway_protocol::openai::OpenAiSchedulingSessionHint;

use super::*;

fn hint_context(source: &str, id: &str) -> Map<String, Value> {
    Map::from_iter([(
        "openai_scheduling_session_hint".to_owned(),
        OpenAiSchedulingSessionHint::new(source, id)
            .expect("hint")
            .to_context_value(),
    )])
}

fn generation(body: Value, context: Map<String, Value>) -> Operation {
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("body").clone())
            .expect("payload")
            .with_context(context),
    ))
}

fn affinity(provider: &dyn Provider, operation: &Operation, client: &str) -> Option<String> {
    provider
        .request_observation(operation, &ClientApiKeyId::new(client).expect("client key"))
        .continuation
        .affinity_hash
}

fn raw_operations(body: Value, context: Map<String, Value>) -> [Operation; 3] {
    let payload = RawJsonPayload::new(
        "openai",
        Bytes::from(serde_json::to_vec(&body).expect("raw JSON")),
    )
    .expect("raw payload")
    .with_context(context);
    [
        Operation::Compact(CompactRequest::from_raw_json(payload.clone())),
        Operation::Search(StandaloneSearchRequest::from_raw_json(payload.clone())),
        Operation::GenerateImage(ImageRequest::from_raw_json(
            ImageRequestKind::Generation,
            payload,
        )),
    ]
}

async fn selection_keys(
    provider: &dyn Provider,
    store: &MemorySessionAffinity,
    operation: Operation,
    attempt: AttemptContext,
) -> Vec<String> {
    let before = store.lookup_keys().len();
    let stream = provider
        .execute(planned_request("openai", operation), attempt)
        .await
        .expect("prepare without sending upstream");
    drop(stream);
    store.lookup_keys()[before..].to_vec()
}

#[tokio::test]
async fn chat_preserves_explicit_account_affinity_before_target_conversion() {
    use gateway_core::account::AccountAffinity;
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_scope_old").await;
    let bindings = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    let provider =
        provider_with_affinity_and_base_url(&accounts, Arc::clone(&bindings), server.uri());
    for (source, explicit_session) in [
        ("x-session-id", false),
        ("x-conversation-id", false),
        ("x-session-id", true),
        ("x-conversation-id", true),
    ] {
        let mut protocol_context = hint_context(source, "chat-root");
        if explicit_session {
            protocol_context.insert("session_id".into(), json!("explicit-chat-root"));
        }
        let native = generation(
            json!({"input":"hello","client_metadata":{"turn_id":"chat-turn"}}),
            protocol_context.clone(),
        );
        let expected = affinity(&provider, &native, "key_openai_contract").unwrap();
        if explicit_session {
            let root = generation(
                json!({"input":"hello"}),
                Map::from_iter([("session_id".into(), json!("explicit-chat-root"))]),
            );
            assert_eq!(
                affinity(&provider, &root, "key_openai_contract").as_ref(),
                Some(&expected)
            );
        }
        let chat = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                gateway_protocol::chat_completions::CHAT_PROTOCOL,
                json!({"model":"gpt-5.4","messages":[{"role":"user","content":"hello"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap()
            .with_context(protocol_context),
        ));
        for operation in [&chat, &native] {
            for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
                let attempt = context_with_policy(
                    "req_chat_affinity",
                    CancellationToken::new(),
                    contract_account_scope(),
                    account_policy().with_account_affinity(mode),
                );
                let lookups =
                    selection_keys(&provider, &bindings, operation.clone(), attempt).await;
                assert_eq!(lookups.first(), Some(&expected), "{source} {mode:?}");
            }
            if !explicit_session {
                let lookups = selection_keys(
                    &provider,
                    &bindings,
                    operation.clone(),
                    relaxed_context("req_relaxed_header", CancellationToken::new()),
                )
                .await;
                assert!(lookups.is_empty(), "{source} must not bind in relaxed mode");
                assert_eq!(bindings.alias_count(), 0, "hints must not own turns");
            }
        }
        assert_eq!(
            affinity(&provider, &chat, "key_openai_contract"),
            Some(expected)
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn scheduling_hint_is_stable_across_content_changes_but_keeps_legacy_migration() {
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_scope_old").await;
    let bindings = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    let provider =
        provider_with_affinity_and_base_url(&accounts, Arc::clone(&bindings), server.uri());
    let body = json!({"input":"first","instructions":"old","tools":[]});
    let legacy = generation(body.clone(), Map::new());
    let hinted = generation(body, hint_context("x-session-id", "root"));
    let changed = generation(
        json!({"input":"changed","instructions":"new",
            "tools":[{"type":"function","name":"read_file"}]}),
        hint_context("x-session-id", "root"),
    );
    let client = "key_openai_contract";
    let new_key = affinity(&provider, &hinted, client).expect("hint key");
    // Content fallback includes the routed model; the observation model is not a routing key.
    let old_keys = selection_keys(
        &provider,
        &bindings,
        legacy.clone(),
        context("req_hint_legacy", CancellationToken::new()),
    )
    .await;
    assert_eq!(old_keys.len(), 1);
    let old_key = old_keys[0].clone();
    assert_ne!(new_key, old_key);
    assert_eq!(Some(new_key.clone()), affinity(&provider, &changed, client));
    let keys = selection_keys(
        &provider,
        &bindings,
        hinted.clone(),
        context("req_hint_migration", CancellationToken::new()),
    )
    .await;
    // Historical e5a76755 content key: the new cache-preference namespace must not replace it.
    assert_eq!(
        keys,
        [
            new_key,
            "241a286b14e7cdb3d11c93cd21ba7d1bb38684bd1e1e547a4b41c0c036978e8f".to_owned()
        ]
    );
    let Operation::Generate(legacy) = legacy else {
        unreachable!()
    };
    let Operation::Generate(hinted) = hinted else {
        unreachable!()
    };
    let legacy =
        provider_openai::encode_generate_request(&legacy, "gpt-5.4", &Default::default()).unwrap();
    let hinted =
        provider_openai::encode_generate_request(&hinted, "gpt-5.4", &Default::default()).unwrap();
    assert_eq!(hinted.client_session_id, None);
    assert_eq!(
        serde_json::to_value(&hinted).unwrap(),
        serde_json::to_value(&legacy).unwrap()
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn scheduling_hints_are_isolated_and_thread_only_does_not_invent_a_session() {
    let provider = provider(&Arc::new(MemoryAccountStore::default()));
    let body = json!({"input":"hello"});
    let base = generation(body.clone(), hint_context("x-session-id", "root"));
    let root = affinity(&provider, &base, "client-a").expect("root");
    assert_ne!(Some(root.clone()), affinity(&provider, &base, "client-b"));
    for (source, id) in [("x-conversation-id", "root"), ("x-session-id", "other")] {
        assert_ne!(
            Some(root.clone()),
            affinity(
                &provider,
                &generation(body.clone(), hint_context(source, id)),
                "client-a"
            )
        );
    }
    for thread in ["child-a", "child-b"] {
        let mut explicit = Map::from_iter([("thread_id".to_owned(), json!(thread))]);
        let baseline = generation(body.clone(), explicit.clone());
        assert_eq!(affinity(&provider, &baseline, "client-a"), None);
        explicit.extend(hint_context("x-session-id", "root"));
        assert_eq!(
            affinity(&provider, &generation(body.clone(), explicit), "client-a"),
            Some(root.clone())
        );
    }
}

#[tokio::test]
async fn scheduling_hint_does_not_override_original_explicit_identity_or_previous_response() {
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_scope_old").await;
    let bindings = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    let provider =
        provider_with_affinity_and_base_url(&accounts, Arc::clone(&bindings), server.uri());
    for body in [
        json!({"input":"hello","session_id":"body-session"}),
        json!({"input":"hello","client_metadata":{"session_id":"metadata-session"}}),
        json!({"input":[{"role":"user","content":"hello"}],"previous_response_id":"resp_old"}),
    ] {
        let baseline = generation(body.clone(), Map::new());
        let hinted = generation(body, hint_context("x-session-id", "new-hint"));
        assert_eq!(
            affinity(&provider, &baseline, "client"),
            affinity(&provider, &hinted, "client")
        );
    }
    {
        let mut explicit = Map::from_iter([("session_id".to_owned(), json!("original"))]);
        let baseline = generation(json!({"input":"hello"}), explicit.clone());
        explicit.extend(hint_context("x-session-id", "new-hint"));
        let hinted = generation(json!({"input":"hello"}), explicit);
        let expected = affinity(&provider, &baseline, "key_openai_contract").expect("explicit");
        assert_eq!(
            Some(expected.clone()),
            affinity(&provider, &hinted, "key_openai_contract")
        );
        let keys = selection_keys(
            &provider,
            &bindings,
            hinted,
            context("req_explicit_hint", CancellationToken::new()),
        )
        .await;
        assert_eq!(
            keys,
            [expected],
            "explicit identity must not read a migration key"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn scheduling_hint_works_without_a_content_anchor_and_ignores_wire_body_spoofing() {
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_scope_old").await;
    let bindings = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    let provider =
        provider_with_affinity_and_base_url(&accounts, Arc::clone(&bindings), server.uri());
    let hinted = generation(json!({}), hint_context("x-session-id", "root"));
    let keys = selection_keys(
        &provider,
        &bindings,
        hinted,
        context("req_empty_hint", CancellationToken::new()),
    )
    .await;
    assert_eq!(keys.len(), 1, "no content anchor means no migration lookup");
    let spoofed = generation(
        json!({"input":[{"role":"user","content":"hello"}],"context":{
            "openai_scheduling_session_hint":{"source":"x-session-id","id":"spoof"}}}),
        Map::new(),
    );
    let baseline = generation(
        json!({"input":[{"role":"user","content":"hello"}]}),
        Map::new(),
    );
    assert_eq!(
        affinity(&provider, &spoofed, "client"),
        affinity(&provider, &baseline, "client")
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn scheduling_hint_cannot_override_compact_cache_or_search_identity() {
    let provider = provider(&Arc::new(MemoryAccountStore::default()));
    for body in [
        json!({"session_id":"existing","prompt_cache_key":"cache"}),
        json!({"session_id":"existing","thread_id":"child","prompt_cache_key":"cache"}),
        json!({"prompt_cache_key":"cache"}),
        json!({"prompt_cache_key":"cache","thread_id":"thread-only"}),
    ] {
        let [baseline, _, _] = raw_operations(body.clone(), Map::new());
        let [hinted, _, _] = raw_operations(body, hint_context("x-session-id", "root"));
        let expected = affinity(&provider, &baseline, "client").expect("compact identity");
        assert_eq!(Some(expected), affinity(&provider, &hinted, "client"));
    }
    let body = json!({"id":"search-session"});
    let [_, baseline, _] = raw_operations(body.clone(), Map::new());
    let [_, hinted, _] = raw_operations(body, hint_context("x-session-id", "root"));
    let expected = affinity(&provider, &baseline, "client").expect("search identity");
    assert_eq!(Some(expected), affinity(&provider, &hinted, "client"));
}

#[test]
fn scheduling_hint_keeps_standalone_endpoint_threads_on_their_original_path() {
    let provider = provider(&Arc::new(MemoryAccountStore::default()));
    for (body, mut context) in [
        (json!({"thread_id":"thread-only"}), Map::new()),
        (
            json!({}),
            Map::from_iter([("thread_id".to_owned(), json!("thread-only"))]),
        ),
    ] {
        let baseline = raw_operations(body.clone(), context.clone());
        context.extend(hint_context("x-session-id", "new-root"));
        let hinted = raw_operations(body, context);
        for operation in baseline.into_iter().chain(hinted) {
            assert_eq!(affinity(&provider, &operation, "client"), None);
        }
    }
}

#[test]
fn scheduling_hint_uses_one_namespace_across_generate_and_raw_endpoints() {
    let provider = provider(&Arc::new(MemoryAccountStore::default()));
    let context = hint_context("x-session-id", "root");
    let generate = generation(json!({"input":"hello"}), context.clone());
    let expected = affinity(&provider, &generate, "client").expect("generate affinity");
    for operation in raw_operations(json!({"prompt":"image"}), context) {
        assert_eq!(
            affinity(&provider, &operation, "client"),
            Some(expected.clone())
        );
    }
}

fn initialized_ports(
    accounts: Arc<MemoryAccountStore>,
    bindings: Arc<MemorySessionAffinity>,
) -> ProviderStorePorts {
    let ports = crate::admin::provider_ports();
    ProviderStorePorts::new(
        accounts,
        Arc::new(TestLeaseCoordinator::default()),
        bindings,
        ports.session_exclusions(),
        catalog_cache(),
        ports.artifact_profiles(),
        ports.credential_state(),
        ports.cooldowns(),
        ports.runtime_policy(),
        ports.oauth_pending(),
    )
}

#[tokio::test]
async fn scheduling_hint_preserves_persisted_local_identity_and_account_projection() {
    let accounts = Arc::new(MemoryAccountStore::default());
    create_account(&accounts, "acct_scope_old").await;
    let server = MockServer::start().await;
    // Canonical completion requires a matching response lifecycle start, not only wire delivery.
    let response = format!(
        "event: response.created\ndata: {}\n\n{CAPTURE_COMPLETED_SSE}",
        json!({
            "type": "response.created",
            "response": {
                "id": "resp_scope_capture",
                "model": "gpt-5.4",
                "status": "in_progress"
            }
        })
    );
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("connection", "close")
                .set_body_raw(response, "text/event-stream"),
        )
        .expect(6)
        .mount(&server)
        .await;
    let runtime = tempfile::tempdir().expect("isolated persisted identity");
    let mut config = crate::admin::valid_config();
    config.config.api.base_url = server.uri();
    config.config.resolve_and_validate(runtime.path()).unwrap();
    let body = json!({
        "input":[{"role":"user","content":"hello"}],
        "instructions":"stable prefix",
        "client_metadata":{"x-codex-turn-state":"unowned-state"}
    });
    let mut old_key = None;
    let mut local_identity = None;
    for hinted in [false, true] {
        let bindings = Arc::new(MemorySessionAffinity::default());
        let bundle = provider_openai::initialize(
            config.config.clone(),
            initialized_ports(Arc::clone(&accounts), Arc::clone(&bindings)),
        )
        .await
        .expect("initialize or reload real persisted identity");
        let provider = bundle.core_provider();
        for owner in [None, Some("acct_scope_old"), Some("acct_scope_new")] {
            let mut hints = Map::from_iter([("use_websocket".to_owned(), json!(false))]);
            if hinted {
                hints.extend(hint_context("x-session-id", "local-only"));
            }
            let attempt = owner.map_or_else(
                || context("req_persisted_hint", CancellationToken::new()),
                |owner| context_with_state_owner("req_persisted_hint", owner),
            );
            let before = bindings.lookup_keys().len();
            let mut stream = provider
                .execute(
                    planned_request("openai", generation(body.clone(), hints)),
                    attempt,
                )
                .await
                .expect("prepare account projection");
            if owner.is_none() {
                let keys = bindings.lookup_keys();
                if hinted {
                    assert_eq!(
                        keys.len() - before,
                        2,
                        "new key miss reads actual lc_ legacy"
                    );
                    assert_ne!(Some(keys[before].clone()), old_key);
                    use sha2::{Digest, Sha256};
                    let historical = |domain: &str, value: &str| {
                        hex::encode(Sha256::digest(
                            format!("codex-session-affinity-v1\0{domain}\0{value}").as_bytes(),
                        ))
                    };
                    let local =
                        historical("local-conversation", local_identity.as_deref().unwrap());
                    assert_eq!(
                        keys[before + 1],
                        historical("client-session", &format!("key_openai_contract\0{local}"))
                    );
                } else {
                    assert_eq!(keys.len() - before, 1);
                    old_key = Some(keys[before].clone());
                }
            }
            let conversation = timeout(Duration::from_secs(10), async {
                let mut completed = false;
                let mut conversation = None;
                while let Some(event) = stream.next().await {
                    let event = event.expect("local completed response");
                    completed |= event
                        .canonical_facts()
                        .iter()
                        .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
                    if let Some(state) = event.session_update() {
                        conversation = state.payload()["conversation_id"]
                            .as_str()
                            .map(str::to_owned);
                    }
                }
                assert!(completed);
                conversation.expect("persisted conversation identity")
            })
            .await
            .expect("bounded local response");
            assert!(conversation.starts_with("lc_"));
            if let Some(expected) = &local_identity {
                assert_eq!(&conversation, expected);
            } else {
                local_identity = Some(conversation);
            }
        }
    }
    assert!(runtime.path().join("identity_hmac_secret").is_file());
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 6);
    for (baseline, hinted) in requests[..3].iter().zip(&requests[3..]) {
        assert_eq!(baseline.body, hinted.body);
        for name in [
            "session_id",
            "session-id",
            "conversation_id",
            "conversation-id",
            "user-agent",
            "originator",
            "version",
            "chatgpt-account-id",
            "x-codex-installation-id",
            "x-codex-turn-state",
            "x-codex-turn-metadata",
        ] {
            assert_eq!(
                baseline.headers.get(name),
                hinted.headers.get(name),
                "{name}"
            );
        }
        assert!(!String::from_utf8_lossy(&hinted.body).contains("local-only"));
    }
    server.verify().await;
}

#[tokio::test]
async fn chat_session_follows_the_bound_account_and_only_the_root_migrates_on_model_denial() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    use gateway_core::concurrency::ConcurrencyQueuePolicy;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
        )
        .expect(3)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    let mut accounts = BTreeMap::new();
    for (id, denied) in [("acct_scope_old", "model-b"), ("acct_scope_new", "model-a")] {
        create_account(&store, id).await;
        let access =
            AccountModelAccess::new(AccountModelAccessMode::Denylist, vec![denied.to_owned()])
                .unwrap();
        accounts.insert(
            ProviderAccountId::new(id).unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                .with_model_access(access),
        );
    }
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(accounts)),
        ClientRoutingScope::all_accounts(),
    ));
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases
        .capacity
        .enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
        &store,
        leases,
        server.uri(),
        Arc::default(),
        Arc::default(),
        NonZeroU32::MIN,
    );
    let policy = account_policy().with_queue(ConcurrencyQueuePolicy {
        max_waiting: 1,
        timeout: Duration::from_millis(50),
    });
    for (thread, model, expected) in [
        ("root", "model-a", Some("acct_scope_old")),
        ("child", "model-b", None),
        ("root", "model-b", Some("acct_scope_new")),
        ("child", "shared-model", Some("acct_scope_new")),
    ] {
        let metadata = json!({"session_id":"root","thread_id":thread}).to_string();
        let payload = ProtocolPayload::json_object(
            gateway_protocol::chat_completions::CHAT_PROTOCOL,
            json!({"model":model,"messages":[{"role":"user","content":"hello"}],"stream":true})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap()
        .with_context(Map::from_iter([("turn_metadata".into(), json!(metadata))]));
        let request = planned_request_with_model(
            "openai",
            Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            model,
        );
        let attempt = context_with_policy(
            "req_chat_session",
            CancellationToken::new(),
            scope.clone(),
            policy,
        )
        .with_transport(AttemptTransport::Fallback)
        .with_request_tuning(gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: true,
            ..Default::default()
        });
        let result = provider.execute(request, attempt).await;
        if let Some(expected) = expected {
            let mut stream = result.unwrap();
            assert_eq!(stream.metadata().provider_account_id().as_str(), expected);
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
        } else {
            let error = result
                .err()
                .expect("child must wait for the root to migrate");
            assert_eq!(error.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
            assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        }
    }
    server.verify().await;
}
