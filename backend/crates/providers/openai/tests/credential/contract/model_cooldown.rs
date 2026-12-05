use super::*;
use gateway_core::provider_ports::{
    ProviderCooldown, ProviderCooldownScope, ProviderScopedCooldown,
};
use gateway_core::routing::UpstreamModelId;

#[tokio::test]
async fn shorter_account_cooldown_cannot_unmask_an_active_model_cooldown_during_selection() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "test-first");
    create_account(&store, "acct_second", "test-second");
    store.set_scheduling("acct_first", None, AccountWeight::new(100).unwrap());
    let account = store.account("acct_first").unwrap();
    let cooldowns = MemoryCooldownPort::new();
    let account_cooldowns = cooldowns.cooldowns.clone();
    let revision = account.revision();
    let cooldowns = Arc::new(cooldowns.with_read_hook(Arc::new(move |id| {
        let account_cooldowns = account_cooldowns.clone();
        Box::pin(async move {
            if id.as_str() == "acct_first" {
                account_cooldowns.lock().unwrap().insert(
                    id.clone(),
                    ProviderCooldown::new(
                        id,
                        revision,
                        SystemTime::now() + Duration::from_millis(100),
                    ),
                );
            } else {
                // 后续候选的读取跨过账号冷却期限，模型冷却仍必须阻止高权重账号
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Ok(())
        })
    })));
    cooldowns
        .put_scoped_if_later(ProviderScopedCooldown::new(
            account.id().clone(),
            revision,
            ProviderCooldownScope::upstream_model(UpstreamModelId::new("gpt-5.4").unwrap()),
            SystemTime::now() + Duration::from_secs(60),
        ))
        .await
        .unwrap();
    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        cooldowns.clone(),
    );
    let request_url = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
    let attempt = attempt(BTreeSet::new());
    let selected = selector
        .select(&SelectCodexCredential {
            guardian: false,
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &attempt,
            session_affinity_key: None,
        })
        .await
        .unwrap();
    assert!(cooldowns.cooldowns.lock().unwrap()[account.id()].until() < SystemTime::now());
    assert_eq!(selected.account_id().as_str(), "acct_second");
}

#[tokio::test]
async fn model_cooldown_survives_success_and_only_blocks_the_matching_account_and_model() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "test-first");
    create_account(&store, "acct_second", "test-second");
    let account = store.account("acct_first").unwrap();
    let cooldowns = Arc::new(MemoryCooldownPort::new());
    let scope = ProviderCooldownScope::upstream_model(UpstreamModelId::new("gpt-5.4").unwrap());
    let until = SystemTime::now() + Duration::from_secs(60);
    cooldowns
        .put_scoped_if_later(
            ProviderScopedCooldown::new(
                account.id().clone(),
                account.revision(),
                scope.clone(),
                until,
            )
            .with_rate_limited_until(Some(until)),
        )
        .await
        .unwrap();
    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        cooldowns.clone(),
    );
    selector
        .record_success(
            &account,
            account.revision(),
            &store.authentication(account.id()),
            SystemTime::now(),
        )
        .await;
    let request_url = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
    let new_session = attempt(BTreeSet::new());
    let request = SelectCodexCredential {
        guardian: false,
        upstream_model: "gpt-5.4",
        request_url: &request_url,
        attempt: &new_session,
        session_affinity_key: None,
    };
    let selected = selector.select(&request).await.unwrap();
    assert_eq!(selected.account_id().as_str(), "acct_second");
    drop(selected);
    let same_account = attempt_with_required(BTreeSet::new(), Some(account.id().clone()));
    let other_model = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.5",
            attempt: &same_account,
            ..request
        })
        .await
        .unwrap();
    assert_eq!(other_model.account_id(), account.id());
    assert!(
        cooldowns
            .read_scoped(account.id(), &scope)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn pinned_model_cooldown_returns_retry_after_without_rotating_or_entering_capacity_queue() {
    for waiting in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "test-original");
        create_account(&store, "acct_primary", "test-free");
        let account = store.account("acct_original").unwrap();
        let cooldowns = Arc::new(MemoryCooldownPort::new());
        let scope = ProviderCooldownScope::upstream_model(UpstreamModelId::new("gpt-5.4").unwrap());
        let until = SystemTime::now() + Duration::from_secs(60);
        cooldowns
            .put_scoped_if_later(
                ProviderScopedCooldown::new(
                    account.id().clone(),
                    account.revision(),
                    scope.clone(),
                    until,
                )
                .with_rate_limited_until(Some(until)),
            )
            .await
            .unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases
            .capacity
            .enabled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let selector = selector_with_runtime(
            &store,
            leases.clone(),
            Arc::new(MemorySessionAffinity::default()),
            Arc::new(AccountFeedbackStats::default()),
            cooldowns.clone(),
        )
        .with_account_concurrency(capacity_handle(&["acct_original", "acct_primary"], 1));
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_model_wait").unwrap(),
                ClientApiKeyId::new("key_codex_contract").unwrap(),
            ),
            NonZeroU32::new(1).unwrap(),
            SystemTime::now() + Duration::from_secs(5),
            account_policy().with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
                max_waiting: 1,
                timeout: Duration::from_secs(2),
            }),
            AccountAttemptContext::new(BTreeSet::new(), Some(account.id().clone()), None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        )
        .with_request_tuning(gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: waiting,
            ..Default::default()
        });
        let request_url = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
        let request = SelectCodexCredential {
            guardian: false,
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &attempt,
            session_affinity_key: None,
        };
        selector
            .record_success(
                &account,
                account.revision(),
                &store.authentication(account.id()),
                SystemTime::now(),
            )
            .await;
        let error = selector.select(&request).await.unwrap_err();
        let error = if waiting {
            match error {
                CredentialSelectionError::PinnedAccount {
                    source,
                    owner_lost: false,
                } => *source,
                error => panic!("waiting selection must preserve the pinned owner: {error:?}"),
            }
        } else {
            error
        };
        assert!(
            matches!(error, CredentialSelectionError::CapacityUnavailable { retry_after: Some(duration) } if duration > Duration::from_secs(55) && duration <= Duration::from_secs(60)),
            "{error:?}"
        );
        assert!(leases.capacity.waits.lock().unwrap().is_empty());
        cooldowns
            .clear_scoped(account.id(), &scope, account.revision())
            .await
            .unwrap();
        let selected = selector.select(&request).await.unwrap();
        assert_eq!(selected.account_id(), account.id());
    }
}
