use super::*;

fn preferred_context(request_id: &str, scope: Arc<FrozenAccountScope>) -> AttemptContext {
    preferred_context_with_ttl(request_id, scope, Duration::from_secs(24 * 3600))
}
fn preferred_context_with_ttl(
    request_id: &str,
    scope: Arc<FrozenAccountScope>,
    ttl: Duration,
) -> AttemptContext {
    preferred_context_with_policy(
        request_id,
        scope,
        account_policy()
            .with_account_affinity(gateway_core::account::AccountAffinity::Preferred)
            .with_session_affinity_ttl(ttl),
    )
}
fn preferred_context_with_policy(
    request_id: &str,
    scope: Arc<FrozenAccountScope>,
    policy: gateway_core::account::AccountSelectionPolicy,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(5),
        policy,
        AccountAttemptContext::new(BTreeSet::new(), None, None).with_account_scope(scope),
        None,
        CancellationToken::new(),
    )
}

fn turn_request(root: &str, turn: &str) -> Operation {
    Operation::Generate(GenerateRequest::from_protocol_payload(ProtocolPayload::json_object("openai", json!({"model":"gpt-5.4", "input":"hello", "client_metadata":{"session_id":root,"thread_id":root,"turn_id":turn}}).as_object().unwrap().clone()).unwrap()))
}

#[tokio::test]
async fn preferred_session_migrates_when_the_primary_leaves_the_last_authorized_group() {
    use gateway_core::account::AccountAffinity;
    use gateway_core::routing::{AccountGroupId, RoutingGroupSnapshot};

    let store = Arc::new(MemoryAccountStore::default());
    let primary = ProviderAccountId::new("acct_subagent_a").unwrap();
    let fallback = ProviderAccountId::new("acct_subagent_b").unwrap();
    create_account(&store, primary.as_str()).await;
    let server = MockServer::start().await;
    let provider = provider_with_affinity_and_base_url(&store, Arc::default(), server.uri());
    let openai = ProviderKind::new("openai").unwrap();
    let first = AccountGroupId::new("grp_11111111111111111111111111111111").unwrap();
    let shared = AccountGroupId::new("grp_22222222222222222222222222222222").unwrap();
    let other = AccountGroupId::new("grp_33333333333333333333333333333333").unwrap();
    let key = ClientRoutingScope::restricted(
        vec![
            RoutingGroupSnapshot::new(first.clone(), "First".into()),
            RoutingGroupSnapshot::new(shared.clone(), "Shared".into()),
        ],
        [first.clone(), shared.clone()].into(),
        [openai.clone()].into(),
    )
    .unwrap();
    let scope = |group: &AccountGroupId| {
        FrozenAccountScope::new(
            Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
                (
                    primary.clone(),
                    RuntimeAccount::new(openai.clone(), [group.clone()].into()),
                ),
                (
                    fallback.clone(),
                    RuntimeAccount::new(openai.clone(), [first.clone()].into()),
                ),
            ]))),
            key.clone(),
        )
    };
    let policy = account_policy().with_account_affinity(AccountAffinity::Preferred);
    let select = async |scope, policy| {
        provider
            .clone()
            .execute(
                planned_request("openai", turn_request("root", "group-change")),
                preferred_context_with_policy("req_group_change", Arc::new(scope), policy),
            )
            .await
            .unwrap()
            .metadata()
            .provider_account_id()
            .clone()
    };
    assert_eq!(select(scope(&first), policy).await, primary);
    create_account(&store, fallback.as_str()).await;

    // 另一个启用组仍授权主账号，本次请求排除它只应临时分流
    assert_eq!(
        select(
            scope(&shared).restricted_to_accounts(&[fallback.clone()].into()),
            policy
        )
        .await,
        fallback
    );
    assert_eq!(select(scope(&shared), policy).await, primary);

    // 禁止迁移时仍按当前权限选号，保留原绑定
    let protected = policy.with_migrate_session_on_account_loss(false);
    assert_eq!(select(scope(&other), protected).await, fallback);
    assert_eq!(select(scope(&first), policy).await, primary);

    assert_eq!(select(scope(&other), policy).await, fallback);
    assert_eq!(select(scope(&first), policy).await, fallback);
}

#[tokio::test]
async fn preferred_primary_migration_distinguishes_temporary_and_persistent_unavailability() {
    use gateway_core::account::{
        AccountAffinity, AccountRuntimeSignals, AccountSelectionPolicy, AccountStateChange,
        RotationStrategy,
    };

    for (reason, migrated) in [
        ("concurrency", false),
        ("quota_soon", false),
        ("quota_just_reset", false),
        ("disabled", true),
        ("deleted", true),
        ("expired", true),
        ("invalid", true),
        ("banned", true),
        ("quota_unknown", true),
        ("quota_later", true),
        ("quota_stale", true),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_subagent_a").await;
        let leases = Arc::new(TestLeaseCoordinator::default());
        let server = MockServer::start().await;
        let provider = provider_with_affinity_and_base_url_and_leases(
            &store,
            Arc::new(MemorySessionAffinity::default()),
            server.uri(),
            leases.clone(),
        );
        let policy = AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        )
        .with_account_affinity(AccountAffinity::Preferred);
        let select = |policy| {
            provider.execute(
                planned_request("openai", turn_request("root", "availability-turn")),
                preferred_context_with_policy(
                    "req_primary_availability",
                    contract_account_scope(),
                    policy,
                ),
            )
        };
        drop(select(policy).await.unwrap());
        create_account(&store, "acct_subagent_b").await;
        let primary = ProviderAccountId::new("acct_subagent_a").unwrap();
        let account = store.account(primary.as_str()).unwrap();
        let now = SystemTime::now();
        match reason {
            "concurrency" => {
                leases.capacity.signals.lock().unwrap().insert(
                    primary.clone(),
                    AccountRuntimeSignals {
                        shift_usage: None,
                        in_flight: 2,
                        recent_requests: 0,
                        last_started_at: None,
                        quota_reset_at: None,
                        quota_reset_windows: None,
                        quota_remaining_rank: None,
                        rate_limited_until: None,
                        failure_rate_basis_points: None,
                        first_output_latency_ms: None,
                    },
                );
            }
            "disabled" => store.set_enabled(&primary, false).await.unwrap(),
            "deleted" => store.delete_account(&primary).await.unwrap(),
            "expired" | "invalid" | "banned" => {
                let state = CredentialState::parse(reason).unwrap();
                store
                    .apply_state_change(AccountStateChange {
                        account_id: primary.clone(),
                        expected_revision: account.revision(),
                        credential_state: state,
                        observed_at: now,
                        error_reason: state.error_reason(),
                        message: None,
                    })
                    .await
                    .unwrap();
            }
            _ => {
                let reset = match reason {
                    "quota_soon" => Some(now + Duration::from_secs(10)),
                    "quota_just_reset" => Some(now - Duration::from_secs(10)),
                    "quota_later" => Some(now + Duration::from_secs(3600)),
                    "quota_stale" => Some(now - Duration::from_secs(3600)),
                    _ => None,
                };
                store
                    .apply_quota_access(QuotaAccessChange {
                        account_id: primary.clone(),
                        expected_revision: account.revision(),
                        state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, now, reset),
                    })
                    .await
                    .unwrap();
            }
        }
        let protected = policy.with_migrate_session_on_account_loss(false);
        let lost = matches!(
            reason,
            "deleted" | "disabled" | "expired" | "invalid" | "banned"
        );
        if lost {
            let error = select(protected).await.err().expect("lost owner");
            assert_eq!(
                error.kind(),
                ProviderErrorKind::SessionPolicyRestricted,
                "{reason}"
            );
            assert!(error.retry_is_prohibited());
            assert_eq!(
                error.client_visible_upstream_error().unwrap().code(),
                Some("session_migration_blocked")
            );
        }
        let fallback = tokio::time::timeout(
            Duration::from_millis(500),
            select(if lost { policy } else { protected }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            fallback.metadata().provider_account_id().as_str(),
            "acct_subagent_b",
            "{reason}"
        );
        drop(fallback);
        leases.capacity.signals.lock().unwrap().clear();
        if reason == "deleted" {
            create_account(&store, primary.as_str()).await;
        }
        store.set_enabled(&primary, true).await.unwrap();
        store
            .apply_state_change(AccountStateChange {
                account_id: primary.clone(),
                expected_revision: store.account(primary.as_str()).unwrap().revision(),
                credential_state: CredentialState::Ready,
                observed_at: SystemTime::now(),
                error_reason: None,
                message: None,
            })
            .await
            .unwrap();
        store
            .apply_quota_access(QuotaAccessChange {
                account_id: primary.clone(),
                expected_revision: store.account(primary.as_str()).unwrap().revision(),
                state: QuotaState::allowed(SystemTime::now()),
            })
            .await
            .unwrap();
        assert_eq!(
            select(policy)
                .await
                .unwrap()
                .metadata()
                .provider_account_id()
                .as_str(),
            if migrated {
                "acct_subagent_b"
            } else {
                "acct_subagent_a"
            },
            "{reason}",
        );
    }
}

#[tokio::test]
async fn preferred_spillover_stays_stable_and_concurrent_migration_claims_one_primary() {
    use gateway_core::account::AccountRuntimeSignals;

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    let affinity = Arc::new(MemorySessionAffinity::with_operation_delay(
        Duration::from_millis(5),
    ));
    let server = MockServer::start().await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        affinity.clone(),
        server.uri(),
        leases.clone(),
    );
    let select = || {
        provider.execute(
            planned_request("openai", turn_request("root", "stable-spillover")),
            preferred_context("req_stable_spillover", contract_account_scope()),
        )
    };
    drop(select().await.unwrap());
    create_account(&store, "acct_subagent_b").await;
    create_account(&store, "acct_provider_contract").await;
    let primary = ProviderAccountId::new("acct_subagent_a").unwrap();
    leases.capacity.signals.lock().unwrap().insert(
        primary.clone(),
        AccountRuntimeSignals {
            shift_usage: None,
            in_flight: 100,
            recent_requests: 0,
            last_started_at: None,
            quota_reset_at: None,
            quota_reset_windows: None,
            quota_remaining_rank: None,
            rate_limited_until: None,
            failure_rate_basis_points: None,
            first_output_latency_ms: None,
        },
    );
    let fallback = select()
        .await
        .unwrap()
        .metadata()
        .provider_account_id()
        .clone();
    assert_ne!(fallback, primary);
    for _ in 0..4 {
        assert_eq!(
            select().await.unwrap().metadata().provider_account_id(),
            &fallback
        );
    }
    leases
        .busy_accounts
        .lock()
        .unwrap()
        .insert(fallback.clone());
    let alternate = select()
        .await
        .unwrap()
        .metadata()
        .provider_account_id()
        .clone();
    assert_ne!(alternate, fallback);
    assert_ne!(alternate, primary);
    leases.busy_accounts.lock().unwrap().clear();
    assert_eq!(
        select().await.unwrap().metadata().provider_account_id(),
        &fallback
    );
    leases.capacity.signals.lock().unwrap().clear();
    assert_eq!(
        select().await.unwrap().metadata().provider_account_id(),
        &primary
    );

    store.set_enabled(&primary, false).await.unwrap();
    let (first, second) = tokio::join!(select(), select());
    let migrated = first.unwrap().metadata().provider_account_id().clone();
    assert_ne!(migrated, primary);
    assert_eq!(second.unwrap().metadata().provider_account_id(), &migrated);
    store.set_enabled(&primary, true).await.unwrap();
    assert_eq!(
        select().await.unwrap().metadata().provider_account_id(),
        &migrated
    );
    assert_eq!(affinity.binding_count(), 1);
}

#[tokio::test]
async fn queued_session_rechecks_owner_loss_before_switching_accounts() {
    use futures::FutureExt as _;
    use gateway_core::account::{AccountAffinity, AccountSelectionPolicy, RotationStrategy};
    use gateway_core::provider_ports::{ProviderSessionAffinityKey, ProviderSessionAffinityPort};
    use std::sync::atomic::Ordering;

    for (mode, child, after_acquire, migrate) in [
        (AccountAffinity::Strict, false, false, false),
        (AccountAffinity::Strict, true, false, false),
        (AccountAffinity::Preferred, false, false, false),
        (AccountAffinity::Preferred, false, true, false),
        (AccountAffinity::Strict, false, false, true),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_scope_old").await;
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        let server = MockServer::start().await;
        let affinity = Arc::new(MemorySessionAffinity::default());
        let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
            &store,
            leases.clone(),
            server.uri(),
            Arc::default(),
            affinity.clone(),
            NonZeroU32::MIN,
        );
        let policy =
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO)
                .with_account_affinity(mode)
                .with_migrate_session_on_account_loss(migrate);
        let select = |session: &str, child: bool| {
            let thread = child.then_some("child");
            let operation =
                Operation::Generate(generate_with_session_context(session, thread, None));
            provider.execute(
                planned_request("openai", operation),
                preferred_context_with_policy("req_queued_loss", contract_account_scope(), policy)
                    .with_request_tuning(gateway_core::routing::RequestTuning {
                        account_busy_wait_enabled: true,
                        ..Default::default()
                    }),
            )
        };
        let primary = select("root", false)
            .await
            .unwrap()
            .metadata()
            .provider_account_id()
            .clone();
        let key = ProviderSessionAffinityKey::try_new(affinity.lookup_keys()[0].clone()).unwrap();
        let kind = ProviderKind::new("openai").unwrap();
        assert_eq!(
            affinity.load(&kind, &key).await.unwrap().as_ref(),
            Some(&primary)
        );
        create_account(&store, "acct_scope_new").await;
        leases.capacity.set_load(primary.as_str(), 1);
        leases.capacity.set_load("acct_scope_new", 1);
        let waiting = select("root", child);
        tokio::pin!(waiting);
        tokio::select! {
            result = &mut waiting => panic!("expected queue: {:?}", result.err()),
            () = async {
                while leases.capacity.waiting.load(Ordering::SeqCst) == 0 {
                    tokio::task::yield_now().await;
                }
            } => {},
            () = tokio::time::sleep(Duration::from_secs(2)) => panic!("queue was not entered"),
        }
        if after_acquire {
            let store = store.clone();
            let primary = primary.clone();
            *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || {
                store
                    .set_enabled(&primary, false)
                    .now_or_never()
                    .unwrap()
                    .unwrap();
            }));
        } else {
            store.set_enabled(&primary, false).await.unwrap();
        }
        leases.capacity.set_load("acct_scope_new", 0);
        let result = timeout(Duration::from_secs(2), waiting).await.unwrap();
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        if migrate {
            assert_eq!(
                result.unwrap().metadata().provider_account_id().as_str(),
                "acct_scope_new"
            );
            continue;
        }
        let error = result.err().expect("must not migrate the bound session");
        assert_eq!(error.kind(), ProviderErrorKind::SessionPolicyRestricted);
        assert!(error.retry_is_prohibited());
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert_eq!(
            error.client_visible_upstream_error().unwrap().code(),
            Some("session_migration_blocked")
        );
        assert_eq!(
            affinity.load(&kind, &key).await.unwrap().as_ref(),
            Some(&primary)
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        assert_eq!(
            select("other", false)
                .await
                .unwrap()
                .metadata()
                .provider_account_id()
                .as_str(),
            "acct_scope_new"
        );
        store.set_enabled(&primary, true).await.unwrap();
        leases.capacity.set_load(primary.as_str(), 0);
        leases.capacity.set_load("acct_scope_new", 1);
        let restored = select("root", false).await.unwrap();
        assert_eq!(restored.metadata().provider_account_id(), &primary);
    }
}

#[tokio::test]
async fn disabled_account_blocks_only_bound_sessions_until_reenabled() {
    use gateway_core::account::{AccountAffinity, AccountSelectionPolicy, RotationStrategy};

    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_subagent_a").await;
        let server = MockServer::start().await;
        let provider = provider_with_affinity_and_base_url(
            &store,
            Arc::new(MemorySessionAffinity::default()),
            server.uri(),
        );
        let policy =
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO)
                .with_account_affinity(mode)
                .with_migrate_session_on_account_loss(false);
        let select = |session, turn| {
            provider.execute(
                planned_request("openai", turn_request(session, turn)),
                preferred_context_with_policy("req_account_loss", contract_account_scope(), policy),
            )
        };
        let primary = select("original", "first")
            .await
            .unwrap()
            .metadata()
            .provider_account_id()
            .clone();
        store.set_enabled(&primary, false).await.unwrap();
        create_account(&store, "acct_subagent_b").await;
        for turn in ["next", "retry"] {
            let error = select("original", turn)
                .await
                .err()
                .expect("old session must stop");
            assert_eq!(error.kind(), ProviderErrorKind::SessionPolicyRestricted);
        }
        assert!(server.received_requests().await.unwrap().is_empty());
        let other = select("other", "new").await.unwrap();
        assert_ne!(other.metadata().provider_account_id(), &primary);
        drop(other);
        store.set_enabled(&primary, true).await.unwrap();
        let recovered = select("original", "recovered").await.unwrap();
        assert_eq!(recovered.metadata().provider_account_id(), &primary);
    }
}
