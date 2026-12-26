use super::*;
use gateway_core::account::{AccountAffinity, AccountSelectionPolicy, RotationStrategy};
use gateway_core::provider_ports::{ProviderSessionAffinityKey, ProviderSessionAffinityPort};
use std::sync::atomic::Ordering;

fn mode_context(mode: AccountAffinity) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_affinity_mode").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy().with_account_affinity(mode),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn preferred_spillover_completion_preserves_primary_and_returns_to_it() {
    let (provider, affinity, leases, upstream) = fixture().await;
    let key = ProviderSessionAffinityKey::try_new(affinity.lookup_keys()[0].clone()).unwrap();
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!("event: response.created\ndata: {}\n\n{CAPTURE_COMPLETED_SSE}", json!({"type":"response.created","response":{"id":"resp_scope_capture","model":"gpt-5.4","status":"in_progress"}})),
            "text/event-stream",
        ))
        .expect(3)
        .mount(&upstream).await;
    for (busy, expected) in [
        (false, "acct_subagent_a"),
        (true, "acct_subagent_b"),
        (false, "acct_subagent_a"),
    ] {
        leases.busy_accounts.lock().unwrap().clear();
        if busy {
            leases
                .busy_accounts
                .lock()
                .unwrap()
                .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
        }
        let mut stream = provider
            .execute(
                generate("root", Some("child"), Some("preferred-turn")),
                mode_context(AccountAffinity::Preferred),
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().provider_account_id().as_str(), expected);
        let mut completed = false;
        while let Some(event) = stream.next().await {
            let event = event.expect("successful response");
            completed |= event
                .wire_event()
                .is_some_and(|wire| wire.event_type() == Some("response.completed"));
        }
        assert!(completed);
        let bound = affinity
            .load(&ProviderKind::new("openai").unwrap(), &key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            bound.as_str(),
            "acct_subagent_a",
            "successful spillover must not become the primary"
        );
        assert_eq!(
            affinity.binding_count(),
            2,
            "one primary plus the existing Guardian parent observation"
        );
        assert_eq!(
            affinity.claim_ttls().len(),
            1,
            "child never claims an independent primary"
        );
    }
    assert!(
        !affinity.renewal_ttls().is_empty(),
        "spilling over still renews the primary lifetime"
    );
    upstream.verify().await;
}

#[tokio::test]
async fn preferred_native_owner_does_not_spill_over_when_busy() {
    let (provider, affinity, leases, upstream) = fixture().await;
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_b").unwrap());
    let error = provider
        .execute(
            generate("root", Some("child"), None),
            native_context(AccountAffinity::Preferred),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), ProviderErrorKind::AccountCapacityUnavailable);
    assert_eq!(affinity.binding_count(), 1);
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn preferred_busy_wait_path_uses_ready_alternative_without_sticky_queue() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_old").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let upstream = MockServer::start().await;
    let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        upstream.uri(),
        Arc::new(MemorySessionExclusions::default()),
        affinity.clone(),
        NonZeroU32::MIN,
    );
    drop(
        provider
            .execute(
                generate("root", None, None),
                mode_context(AccountAffinity::Preferred),
            )
            .await
            .unwrap(),
    );
    let key = ProviderSessionAffinityKey::try_new(affinity.lookup_keys()[0].clone()).unwrap();
    create_account(&store, "acct_scope_new").await;
    leases.capacity.set_load("acct_scope_old", 1);
    leases.capacity.set_load("acct_scope_new", 0);
    leases
        .capacity
        .signals
        .lock()
        .unwrap()
        .get_mut(&ProviderAccountId::new("acct_scope_old").unwrap())
        .unwrap()
        .last_started_at = None;
    let attempt = mode_context(AccountAffinity::Preferred).with_request_tuning(
        gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: true,
            ..Default::default()
        },
    );
    let stream = timeout(
        Duration::from_secs(1),
        provider.execute(generate("root", Some("child"), None), attempt),
    )
    .await
    .expect("ready alternative is immediate")
    .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_scope_new"
    );
    assert!(leases.capacity.waits.lock().unwrap().is_empty());
    assert_eq!(
        affinity
            .load(&ProviderKind::new("openai").unwrap(), &key)
            .await
            .unwrap()
            .unwrap()
            .as_str(),
        "acct_scope_old"
    );
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn preferred_concurrent_first_claims_share_one_primary() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    create_account(&store, "acct_subagent_b").await;
    let affinity = Arc::new(MemorySessionAffinity::with_claim_barrier(12));
    let upstream = MockServer::start().await;
    let provider = provider_with_affinity_and_base_url(&store, affinity.clone(), upstream.uri());
    let results = timeout(
        Duration::from_secs(5),
        futures::future::join_all((0..12).map(|_| {
            provider.execute(
                generate("root", Some("child"), None),
                mode_context(AccountAffinity::Preferred),
            )
        })),
    )
    .await
    .unwrap();
    let mut owners = BTreeSet::new();
    for result in results {
        owners.insert(result.unwrap().metadata().provider_account_id().clone());
    }
    assert_eq!(owners.len(), 1);
    assert_eq!(affinity.binding_count(), 1);
}

#[tokio::test]
async fn preferred_json_success_does_not_rebind_root_or_turn_alias() {
    let (provider, affinity, leases, upstream) = fixture().await;
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("preferred-json")),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    Mock::given(method("POST"))
        .and(path("/codex/responses/compact"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"compact_preferred","object":"response.compaction","output":[{"type":"compaction","encrypted_content":"opaque-test-state"}],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}})))
        .expect(1).mount(&upstream).await;
    let compact = Operation::Compact(gateway_core::operation::CompactRequest::from_raw_json(
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(
                br#"{"model":"gpt-5.4","session_id":"root","thread_id":"child","input":[]}"#,
            ),
        )
        .unwrap(),
    ));
    let mut stream = provider
        .execute(
            planned_request("openai", compact),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    let mut events = 0;
    while let Some(event) = stream.next().await {
        event.expect("compact success");
        events += 1;
    }
    assert!(events > 0);
    leases.busy_accounts.lock().unwrap().clear();
    let root = provider
        .execute(
            generate("root", Some("child"), Some("preferred-json")),
            mode_context(AccountAffinity::Strict),
        )
        .await
        .unwrap();
    assert_eq!(
        root.metadata().provider_account_id().as_str(),
        "acct_subagent_a"
    );
    assert_eq!(affinity.binding_count(), 1);
    assert_eq!(affinity.alias_count(), 1);
    upstream.verify().await;
}

fn native_context(mode: AccountAffinity) -> AttemptContext {
    let account = ProviderAccountId::new("acct_subagent_b").unwrap();
    let provider_kind = ProviderKind::new("openai").unwrap();
    let client_key = ClientApiKeyId::new("key_openai_contract").unwrap();
    let owner = ProviderAccountStateOwner::new(provider_kind.clone(), account.clone());
    let pin = NativeContinuationPin::new(
        PreviousResponseId::new("resp_client"),
        PreviousResponseId::new("resp_upstream"),
        client_key.clone(),
        provider_kind,
        account,
    );
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_native_preferred").unwrap(),
            client_key,
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy().with_account_affinity(mode),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner))
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::Pinned(pin)),
        CancellationToken::new(),
    )
    .with_continuation_attempt(ContinuationAttempt::Native)
}

fn generate(root: &str, child: Option<&str>, turn: Option<&str>) -> ProviderRequest {
    let generation = generate_with_session_context(root, child, None);
    let mut metadata = Map::from_iter([("use_websocket".to_owned(), json!(false))]);
    if let Some(turn) = turn {
        metadata.insert("turn_id".to_owned(), json!(turn));
    }
    planned_request(
        "openai",
        Operation::Generate(GenerateRequest::from_protocol_payload(
            generation.protocol_payload().clone().with_context(metadata),
        )),
    )
}

async fn fixture() -> (
    CodexProvider,
    Arc<MemorySessionAffinity>,
    Arc<TestLeaseCoordinator>,
    MockServer,
) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    let upstream = MockServer::start().await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        affinity.clone(),
        upstream.uri(),
        leases.clone(),
    );
    let root = provider
        .execute(
            generate("root", None, None),
            mode_context(AccountAffinity::Strict),
        )
        .await
        .unwrap();
    assert_eq!(
        root.metadata().provider_account_id().as_str(),
        "acct_subagent_a"
    );
    drop(root);
    create_account(&store, "acct_subagent_b").await;
    store.set_scheduling("acct_subagent_b", None, AccountWeight::new(100).unwrap());
    (provider, affinity, leases, upstream)
}

#[tokio::test]
async fn child_model_access_timeout_is_explained_without_changing_affinity_modes() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        affinity.clone(),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
    );
    drop(
        provider
            .execute(
                generate("root", None, None),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    let root_key = affinity.lookup_keys()[0].clone();
    let mut verified_account = profile("chatgpt-acct_subagent_b");
    verified_account.plan_type = Some("free".to_owned());
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: "acct_subagent_b".to_owned(),
            name: "test model account".to_owned(),
            secret: secret("at-acct_subagent_b"),
            verified_account,
            next_refresh_at: Some(Utc::now() + chrono::Duration::minutes(30)),
            enabled: true,
        })
        .await;
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
            (
                ProviderAccountId::new("acct_subagent_a").unwrap(),
                RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                    .with_model_access(
                        gateway_core::account::AccountModelAccess::new(
                            gateway_core::account::AccountModelAccessMode::Denylist,
                            vec!["gpt-5.4".to_owned()],
                        )
                        .unwrap(),
                    ),
            ),
            (
                ProviderAccountId::new("acct_subagent_b").unwrap(),
                RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
            ),
        ]))),
        ClientRoutingScope::all_accounts(),
    ));
    let scoped = |mode| {
        context_with_policy(
            "req_preferred_model_access",
            CancellationToken::new(),
            scope.clone(),
            account_policy().with_account_affinity(mode),
        )
    };
    for wait in [false, true] {
        for (scope, reason) in [
            (
                scope.clone(),
                "The parent session's account does not allow the requested model.",
            ),
            (
                Arc::new(FrozenAccountScope::new(
                    Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
                        ProviderAccountId::new("acct_subagent_b").unwrap(),
                        RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
                    )]))),
                    ClientRoutingScope::all_accounts(),
                )),
                "The parent session's account cannot serve this request.",
            ),
        ] {
            let strict = provider
                .execute(
                    generate("root", Some("strict-child"), None),
                    context_with_policy(
                        "req_strict_model_access",
                        CancellationToken::new(),
                        scope,
                        account_policy().with_account_affinity(AccountAffinity::Strict),
                    )
                    .with_request_tuning(
                        gateway_core::routing::RequestTuning {
                            account_busy_wait_enabled: wait,
                            account_concurrency_wait_timeout_seconds: 1,
                            ..Default::default()
                        },
                    ),
                )
                .await
                .err()
                .unwrap();
            assert_eq!(strict.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
            assert!(strict.retry_is_prohibited());
            assert_eq!(strict.send_state(), UpstreamSendState::NotSent);
            let gateway = gateway_core::error::GatewayError::from_provider(&strict);
            assert_eq!(
                gateway.client_message(),
                format!("{reason} Timed out waiting for the session to switch accounts.")
            );
            assert!(
                strict
                    .error_details()
                    .unwrap()
                    .contains(gateway.client_message())
            );
            assert_eq!(affinity.binding_count(), 1);
            assert!(server.received_requests().await.unwrap().is_empty());
        }
    }
    let preferred = provider
        .execute(
            generate("root", Some("preferred-child"), None),
            scoped(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        preferred.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    drop(preferred);
    assert_eq!(
        affinity
            .load(
                &ProviderKind::new("openai").unwrap(),
                &ProviderSessionAffinityKey::try_new(root_key.clone()).unwrap()
            )
            .await
            .unwrap()
            .unwrap()
            .as_str(),
        "acct_subagent_a"
    );
    let child = provider
        .execute(
            generate("root", Some("child"), None),
            scoped(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        child.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    let bound = affinity
        .load(
            &ProviderKind::new("openai").unwrap(),
            &ProviderSessionAffinityKey::try_new(root_key).unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bound.as_str(), "acct_subagent_a");
    assert_eq!(affinity.binding_count(), 1);
    server.verify().await;
}

#[tokio::test]
async fn child_turn_alias_accepts_siblings_across_modes_but_rejects_another_root() {
    let (provider, affinity, leases, _upstream) = fixture().await;
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    let child = provider
        .execute(
            generate("root", Some("child"), Some("turn-mode")),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        child.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    drop(child);
    leases.busy_accounts.lock().unwrap().clear();
    for (mode, expected) in [
        (AccountAffinity::Strict, "acct_subagent_a"),
        (AccountAffinity::Preferred, "acct_subagent_a"),
    ] {
        for body in [
            json!({"prompt":"square"}),
            json!({"prompt":"square", "session_id":"root"}),
            json!({"prompt":"square", "session_id":"root", "thread_id":"child"}),
            json!({"prompt":"square", "session_id":"root", "thread_id":"other-child"}),
        ] {
            let image = Operation::GenerateImage(ImageRequest::from_raw_json(
                ImageRequestKind::Generation,
                RawJsonPayload::new("openai", Bytes::from(body.to_string()))
                    .unwrap()
                    .with_context(Map::from_iter([(
                        "image_turn_id".to_owned(),
                        json!("turn-mode"),
                    )])),
            ));
            let stream = provider
                .execute(
                    planned_provider_endpoint_request("openai", image),
                    mode_context(mode),
                )
                .await
                .unwrap();
            assert_eq!(stream.metadata().provider_account_id().as_str(), expected);
            drop(stream);
        }
        let sibling = provider
            .execute(
                generate("root", Some("other-child"), Some("turn-mode")),
                mode_context(mode),
            )
            .await
            .expect("upstream turn aliases identify the shared root, not one child");
        assert_eq!(sibling.metadata().provider_account_id().as_str(), expected);
        drop(sibling);
    }
    assert_eq!(affinity.alias_count(), 1);
    assert_eq!(affinity.binding_count(), 1);
    let error = provider
        .execute(
            generate("another-root", Some("child"), Some("turn-mode")),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
}

#[tokio::test]
async fn strict_child_turn_alias_does_not_force_follow_only_after_switching_to_preferred() {
    let (provider, affinity, leases, upstream) = fixture().await;
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("turn-legacy")),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    let stream = provider
        .execute(
            generate("root", Some("child"), Some("turn-legacy")),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_a"
    );
    drop(stream);
    assert_eq!(affinity.binding_count(), 1);
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    leases.capacity.set_load("acct_subagent_a", 3);
    let selected = provider
        .execute(
            generate("root", Some("child"), Some("turn-legacy")),
            mode_context(AccountAffinity::Preferred).with_request_tuning(
                gateway_core::routing::RequestTuning {
                    account_concurrency_wait_timeout_seconds: 1,
                    ..Default::default()
                },
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        selected.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    drop(selected);
    assert_eq!(
        leases
            .capacity
            .waiting
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn strict_mode_child_alias_reclaims_one_shared_root_after_expiry() {
    let (provider, affinity, _leases, upstream) = fixture().await;
    let root = ProviderSessionAffinityKey::try_new(affinity.lookup_keys()[0].clone()).unwrap();
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("turn-lost-root")),
                mode_context(AccountAffinity::Preferred),
            )
            .await
            .unwrap(),
    );
    affinity
        .clear(&ProviderKind::new("openai").unwrap(), &root)
        .await
        .unwrap();
    let stream = provider
        .execute(
            generate("root", Some("child"), Some("turn-lost-root")),
            mode_context(AccountAffinity::Strict),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    drop(stream);
    assert_eq!(
        affinity.binding_count(),
        1,
        "the reclaimed root is the only primary binding"
    );
    let child = provider
        .execute(
            generate("root", Some("child"), Some("turn-lost-root")),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        child.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn preferred_search_and_compact_return_to_the_same_root_binding() {
    let (provider, affinity, leases, _upstream) = fixture().await;
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    drop(
        provider
            .execute(
                generate("root", Some("child"), None),
                mode_context(AccountAffinity::Preferred),
            )
            .await
            .unwrap(),
    );
    leases.busy_accounts.lock().unwrap().clear();
    let search = Operation::Search(StandaloneSearchRequest::from_raw_json(
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(br#"{"id":"root","thread_id":"child","query":"test"}"#),
        )
        .unwrap(),
    ));
    let stream = provider
        .execute(
            planned_provider_endpoint_request("openai", search),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_a"
    );
    drop(stream);
    let compact = Operation::Compact(gateway_core::operation::CompactRequest::from_raw_json(
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(
                br#"{"model":"gpt-5.4","session_id":"root","thread_id":"child","input":[]}"#,
            ),
        )
        .unwrap(),
    ));
    let stream = provider
        .execute(
            planned_request("openai", compact),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_a"
    );
    drop(stream);
    assert_eq!(affinity.binding_count(), 1);
}

#[tokio::test]
async fn soft_affinity_restored_owner_still_overrides_root_and_turn_alias() {
    let (provider, _affinity, _leases, _upstream) = fixture().await;
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("turn-restored")),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    let generation =
        generate_with_persisted_session_context("acct_subagent_b", "lc_restored", "root", "child");
    let payload = generation
        .protocol_payload()
        .clone()
        .with_context(Map::from_iter([
            ("turn_id".to_owned(), json!("turn-restored")),
            ("use_websocket".to_owned(), json!(false)),
        ]));
    let restored = GenerateRequest::from_protocol_payload(payload)
        .with_provider_session_state(generation.provider_session_state("openai").unwrap().clone());
    {
        let mode = AccountAffinity::Preferred;
        let stream = provider
            .execute(
                planned_request("openai", Operation::Generate(restored.clone())),
                native_context(mode),
            )
            .await
            .unwrap();
        assert_eq!(
            stream.metadata().provider_account_id().as_str(),
            "acct_subagent_b"
        );
        drop(stream);
    }
}

#[tokio::test]
async fn preferred_native_owner_still_wins_over_a_strict_child_turn() {
    let (provider, _affinity, _leases, _upstream) = fixture().await;
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("turn-native")),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    let attempt = native_context(AccountAffinity::Preferred);
    let stream = provider
        .execute(
            generate("root", Some("child"), Some("turn-native")),
            attempt,
        )
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
}

#[tokio::test]
async fn live_turn_uses_the_shared_root_after_preferred_spillover() {
    use gateway_core::operation::{
        ProviderHttpHeader, ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload,
    };
    let (provider, affinity, leases, _upstream) = fixture().await;
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    drop(
        provider
            .execute(
                generate("root", Some("child"), Some("turn-live")),
                mode_context(AccountAffinity::Preferred),
            )
            .await
            .unwrap(),
    );
    leases.busy_accounts.lock().unwrap().clear();
    for (mode, expected) in [
        (AccountAffinity::Preferred, "acct_subagent_a"),
        (AccountAffinity::Strict, "acct_subagent_a"),
    ] {
        let operation = Operation::ProviderHttp(
            ProviderHttpRequest::new(
                "realtime-calls",
                ProviderHttpMethod::Post,
                None,
                vec![ProviderHttpHeader::new(
                    "x-client-turn-id",
                    Bytes::from_static(b"turn-live"),
                )],
                RawHttpPayload::new(
                    "openai",
                    Bytes::from_static(br#"{"sdp":"v=0","session":{"model":"gpt-live-1-codex"}}"#),
                )
                .unwrap(),
            )
            .unwrap(),
        );
        let provider_kind = ProviderKind::new("openai").unwrap();
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).unwrap(),
            account_policy(),
            vec![provider_kind.clone()],
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        let plan = snapshot
            .plan_provider_endpoint(
                &provider_kind,
                Some(&UpstreamModelId::new("gpt-live-1-codex").unwrap()),
                &operation,
                contract_account_scope(),
                &RoutingContext::default(),
            )
            .unwrap();
        let stream = provider
            .execute(
                ProviderRequest::new(operation, plan.candidates()[0].clone()),
                mode_context(mode),
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().provider_account_id().as_str(), expected);
        drop(stream);
    }
    assert_eq!(affinity.binding_count(), 1);
}

#[tokio::test]
async fn preferred_capacity_wait_uses_ready_accounts_without_a_sticky_queue() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_old").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let upstream = MockServer::start().await;
    let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        upstream.uri(),
        Arc::new(MemorySessionExclusions::default()),
        affinity.clone(),
        NonZeroU32::MIN,
    );
    drop(
        provider
            .execute(
                generate("root", None, None),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    create_account(&store, "acct_scope_new").await;
    leases.capacity.set_load("acct_scope_old", 1);
    leases.capacity.set_load("acct_scope_new", 0);
    // Exercise capacity saturation, not the seed request's interval cooldown.
    leases
        .capacity
        .signals
        .lock()
        .unwrap()
        .get_mut(&ProviderAccountId::new("acct_scope_old").unwrap())
        .unwrap()
        .last_started_at = None;
    leases.capacity.full.store(true, Ordering::SeqCst);
    let attempt = mode_context(AccountAffinity::Preferred).with_request_tuning(
        gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: true,
            ..Default::default()
        },
    );
    let stream = provider
        .execute(generate("root", Some("child"), None), attempt)
        .await
        .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_scope_new"
    );
    drop(stream);
    assert!(leases.capacity.waits.lock().unwrap().is_empty());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(affinity.binding_count(), 1);
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn preferred_compact_forwarding_preserves_business_body_and_rebuilds_account_identity() {
    let (provider, _affinity, leases, upstream) = fixture().await;
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(ProviderAccountId::new("acct_subagent_a").unwrap());
    let body = Bytes::from_static(br#"{ "model":"gpt-5.4","session_id":"root","thread_id":"child","input":[{"role":"user","content":"retain history"}],"account_id":"stale-account","installation_id":"stale-device","turnState":"stale-turn","future":9007199254740993 }"#);
    Mock::given(method("POST"))
        .and(path("/codex/responses/compact"))
        .and(header("authorization", "Bearer at-acct_subagent_b"))
        .and(header("chatgpt-account-id", "chatgpt-acct_subagent_b"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"output":[{"type":"compaction","encrypted_content":"synthetic-result"}]}),
        ))
        .expect(1)
        .mount(&upstream)
        .await;
    let compact = Operation::Compact(gateway_core::operation::CompactRequest::from_raw_json(
        RawJsonPayload::new("openai", body.clone()).unwrap(),
    ));
    let mut stream = provider
        .execute(
            planned_request("openai", compact),
            mode_context(AccountAffinity::Preferred),
        )
        .await
        .unwrap();
    let mut completed = 0;
    while let Some(event) = stream.next().await {
        completed += event
            .unwrap()
            .canonical_facts()
            .iter()
            .filter(|fact| matches!(fact, GatewayEvent::Completed(_)))
            .count();
    }
    assert_eq!(completed, 1);
    let requests = upstream.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let sent: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_ne!(sent["session_id"], "root");
    assert_ne!(sent["thread_id"], "child");
    assert_eq!(
        hex::decode(sent["session_id"].as_str().unwrap())
            .unwrap()
            .len(),
        32
    );
    assert_eq!(
        hex::decode(sent["thread_id"].as_str().unwrap())
            .unwrap()
            .len(),
        32
    );
    assert_eq!(sent["input"][0]["content"], "retain history");
    assert_eq!(sent["future"], json!(9007199254740993u64));
    assert!(sent.get("account_id").is_none());
    assert!(sent.get("turnState").is_none());
    assert_ne!(sent["installation_id"], "stale-device");
    assert!(
        std::str::from_utf8(&body).unwrap().contains("stale-device"),
        "input copy is not mutated"
    );
    upstream.verify().await;
}

#[tokio::test]
async fn strict_child_waits_for_root_request_interval_without_switching_accounts() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_old").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let upstream = MockServer::start().await;
    let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        upstream.uri(),
        Arc::new(MemorySessionExclusions::default()),
        affinity.clone(),
        NonZeroU32::MIN,
    );
    drop(
        provider
            .execute(
                generate("root", None, None),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    create_account(&store, "acct_scope_new").await;
    leases.capacity.set_load("acct_scope_old", 0);
    leases.capacity.set_load("acct_scope_new", 0);
    leases
        .capacity
        .signals
        .lock()
        .unwrap()
        .get_mut(&ProviderAccountId::new("acct_scope_old").unwrap())
        .unwrap()
        .last_started_at = Some(SystemTime::now());
    let attempt = context_with_policy(
        "req_strict_interval",
        CancellationToken::new(),
        contract_account_scope(),
        AccountSelectionPolicy::new(
            RotationStrategy::Sticky,
            NonZeroU32::MIN,
            Duration::from_millis(250),
        )
        .with_account_affinity(AccountAffinity::Strict),
    )
    .with_request_tuning(gateway_core::routing::RequestTuning {
        account_busy_wait_enabled: true,
        ..Default::default()
    });
    let stream = timeout(
        Duration::from_secs(3),
        provider.execute(generate("root", Some("child"), None), attempt),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_scope_old"
    );
    drop(stream);
    assert_eq!(leases.capacity.waits.lock().unwrap().len(), 1);
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(affinity.binding_count(), 1);
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn responses_turn_alias_rejects_root_child_role_changes_across_modes() {
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        for child_first in [false, true] {
            let (provider, affinity, _leases, upstream) = fixture().await;
            drop(
                provider
                    .execute(
                        generate("root", child_first.then_some("child"), Some("role-turn")),
                        mode_context(mode),
                    )
                    .await
                    .unwrap(),
            );
            let error = provider
                .execute(
                    generate("root", (!child_first).then_some("child"), Some("role-turn")),
                    mode_context(mode),
                )
                .await
                .err()
                .expect("official Responses rejects a changed follow-only identity");
            assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
            assert_eq!(error.send_state(), UpstreamSendState::NotSent);
            assert_eq!(affinity.alias_count(), 1);
            assert!(upstream.received_requests().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn responses_turn_alias_uses_logical_metadata_independently_of_transport_turn() {
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        for same_logical_turn in [false, true] {
            let (provider, affinity, _leases, upstream) = fixture().await;
            let request = |root: &str, logical_turn: &str, transport_turn: &str| {
                let payload = ProtocolPayload::json_object(
                    "openai",
                    json!({
                        "model": "gpt-5.4", "input": "hello", "session_id": root,
                        "client_metadata": {"turn_id": logical_turn}
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                )
                .unwrap()
                .with_context(Map::from_iter([
                    ("turn_id".to_owned(), json!(transport_turn)),
                    ("use_websocket".to_owned(), json!(false)),
                ]));
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                )
            };
            drop(
                provider
                    .execute(
                        request("root", "logical-turn-a", "transport-turn-a"),
                        mode_context(mode),
                    )
                    .await
                    .unwrap(),
            );
            let (logical, transport) = if same_logical_turn {
                ("logical-turn-a", "transport-turn-b")
            } else {
                ("logical-turn-b", "transport-turn-a")
            };
            let result = provider
                .execute(
                    request("another-root", logical, transport),
                    mode_context(mode),
                )
                .await;
            if same_logical_turn {
                let error = result
                    .err()
                    .expect("one logical turn cannot belong to different roots");
                assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
                assert_eq!(error.send_state(), UpstreamSendState::NotSent);
                assert_eq!(affinity.alias_count(), 1);
            } else {
                drop(result.expect("different logical turns may reuse a transport header"));
                assert_eq!(affinity.alias_count(), 2);
            }
            assert!(upstream.received_requests().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn quota_pause_preserves_strict_child_owner_and_other_modes_can_use_backup() {
    for wait in [false, true] {
        for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_scope_old").await;
            let affinity = Arc::new(MemorySessionAffinity::default());
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            let upstream = MockServer::start().await;
            let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
                &store,
                leases.clone(),
                upstream.uri(),
                Arc::default(),
                affinity,
                NonZeroU32::MIN,
            );
            drop(
                provider
                    .execute(generate("quota-root", None, None), mode_context(mode))
                    .await
                    .unwrap(),
            );
            create_account(&store, "acct_scope_new").await;
            store.set_quota_paused("acct_scope_old", true);
            let result = provider
                .execute(
                    generate("quota-root", Some("child"), None),
                    mode_context(mode).with_request_tuning(gateway_core::routing::RequestTuning {
                        account_busy_wait_enabled: wait,
                        account_concurrency_wait_timeout_seconds: 1,
                        ..Default::default()
                    }),
                )
                .await;
            if mode == AccountAffinity::Strict {
                let error = result.err().expect("strict child cannot migrate root");
                assert_eq!(error.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
                assert!(error.retry_is_prohibited());
                assert_eq!(error.send_state(), UpstreamSendState::NotSent);
                assert_eq!(
                    gateway_core::error::GatewayError::from_provider(&error).client_message(),
                    "The parent session's account is paused by its quota limit. Timed out waiting for the session to switch accounts."
                );
                assert_eq!(leases.requests.lock().unwrap().len(), 1);
                assert_eq!(leases.capacity.promotions.load(Ordering::SeqCst), 0);
            } else {
                assert_eq!(
                    result.unwrap().metadata().provider_account_id().as_str(),
                    "acct_scope_new"
                );
            }
            assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
            assert!(upstream.received_requests().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn strict_child_wait_rechecks_quota_pause_and_releases_queue_slot() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_old").await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let upstream = MockServer::start().await;
    let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        upstream.uri(),
        Arc::default(),
        Arc::default(),
        NonZeroU32::MIN,
    );
    drop(
        provider
            .execute(
                generate("quota-root", None, None),
                mode_context(AccountAffinity::Strict),
            )
            .await
            .unwrap(),
    );
    leases.capacity.set_load("acct_scope_old", 1);
    for paused in [true, false] {
        store.set_quota_paused("acct_scope_old", !paused);
        let waiting = provider.execute(
            generate("quota-root", Some("child"), None),
            mode_context(AccountAffinity::Strict).with_request_tuning(
                gateway_core::routing::RequestTuning {
                    account_busy_wait_enabled: true,
                    account_concurrency_wait_timeout_seconds: 1,
                    ..Default::default()
                },
            ),
        );
        tokio::pin!(waiting);
        tokio::select! {
            result = &mut waiting => panic!("expected queue: {:?}",result.err()),
            () = async { while leases.capacity.waiting.load(Ordering::SeqCst) == 0 { tokio::task::yield_now().await; } } => {},
        }
        store.set_quota_paused("acct_scope_old", paused);
        let error = timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert!(error.retry_is_prohibited());
        let gateway = gateway_core::error::GatewayError::from_provider(&error);
        assert_eq!(gateway.client_message().contains("quota limit"), paused);
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    }
    assert_eq!(leases.capacity.waits.lock().unwrap().len(), 2);
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn strict_child_waits_for_quota_recovery_or_parent_migration() {
    let store = Arc::new(MemoryAccountStore::default());
    let primary = "acct_subagent_a";
    let spare = "acct_subagent_b";
    create_account(&store, primary).await;
    store.set_quota_settings(
        primary,
        serde_json::from_value(json!({"codex:18000s": {"limitPercent": 95}})).unwrap(),
    );
    let server = MockServer::start().await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::default(),
        server.uri(),
        leases.clone(),
        0,
    );
    let observe = async |used: u8| {
        quota
            .synchronize_passive_headers(
                &store.account(primary).unwrap(),
                &[
                    ("x-codex-primary-used-percent".into(), used.to_string()),
                    ("x-codex-primary-window-minutes".into(), "300".into()),
                ],
                SystemTime::now(),
                provider_openai::credential::QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        assert_eq!(store.account(primary).unwrap().quota_paused(), used >= 95);
    };
    let run = async |id: &str, child: Option<&str>, cancel: CancellationToken| {
        let attempt = context_with_policy(
            id,
            cancel,
            contract_account_scope(),
            account_policy().with_account_affinity(AccountAffinity::Strict),
        )
        .with_request_tuning(gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: false,
            max_waiting_per_account: 1,
            account_concurrency_wait_timeout_seconds: 3,
            ..Default::default()
        });
        provider
            .execute(generate("quota-root", child, None), attempt)
            .await
            .map(|stream| stream.metadata().provider_account_id().clone())
    };
    assert_eq!(
        run("req_seed", None, CancellationToken::new())
            .await
            .unwrap()
            .as_str(),
        primary
    );
    create_account(&store, spare).await;
    observe(96).await;
    let cancel = CancellationToken::new();
    let mut pending = std::pin::pin!(run("req_cancel", Some("child"), cancel.clone()));
    assert!(
        timeout(Duration::from_millis(160), pending.as_mut())
            .await
            .is_err()
    );
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
    let full = run("req_full", Some("child"), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(full.kind(), ProviderErrorKind::ConcurrencyQueueFull);
    assert!(full.retry_is_prohibited());
    assert_eq!(full.send_state(), UpstreamSendState::NotSent);
    cancel.cancel();
    assert_eq!(
        pending.await.unwrap_err().kind(),
        ProviderErrorKind::Cancelled
    );
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(leases.requests.lock().unwrap().len(), 1);

    let mut waiting = std::pin::pin!(run("req_resume", Some("child"), CancellationToken::new()));
    assert!(
        timeout(Duration::from_millis(160), waiting.as_mut())
            .await
            .is_err()
    );
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
    observe(10).await;
    assert_eq!(waiting.await.unwrap().as_str(), primary);
    observe(96).await;
    let mut waiting = std::pin::pin!(run("req_follow", Some("child"), CancellationToken::new()));
    assert!(
        timeout(Duration::from_millis(160), waiting.as_mut())
            .await
            .is_err()
    );
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
    assert_eq!(
        run("req_migrate", None, CancellationToken::new())
            .await
            .unwrap()
            .as_str(),
        spare
    );
    assert_eq!(waiting.await.unwrap().as_str(), spare);
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert!(server.received_requests().await.unwrap().is_empty());
}
