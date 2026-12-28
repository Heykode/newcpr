use std::num::NonZeroU32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeZone as _, Utc};
use futures::future::BoxFuture;
use gateway_core::account::{
    AccountErrorReason, AccountStateChange, AccountStatus, CredentialState, ProviderAccountId,
    ProviderAccountStore, QuotaAccessChange, QuotaEvidence, QuotaState, QuotaWriteOutcome,
};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{
    ProviderCredentialState, ProviderCredentialStatePort, ProviderLeaseAcquisition,
    ProviderLeasePort, ProviderLeaseRequest, ProviderRefreshPolicy, ProviderRuntimePolicyPort,
    ProviderSchedulingState, ProviderStoreError,
};
use gateway_core::routing::ProviderKind;
use provider_openai::credential::token_client::{
    OpenAiTokenClient, RefreshFailure, RefreshReason, TokenClientConfig, TokenPair, TokenRefresher,
};
use provider_openai::credential::{
    CodexCredentialCodec, CodexCredentialRefreshOutcome, CodexCredentialRefreshService,
    ImportCodexOAuthCredential,
};
use secrecy::{ExposeSecret as _, SecretString};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{MemoryAccountStore, profile, secret};

struct SingleUseRefresher {
    calls: AtomicUsize,
    response: Mutex<Option<TokenPair>>,
}

impl SingleUseRefresher {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            response: Mutex::new(Some(TokenPair {
                access_token: Some("refreshed-access-token".to_owned()),
                refresh_token: None,
                id_token: None,
            })),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn with_id_token(id_token: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            response: Mutex::new(Some(TokenPair {
                access_token: Some("refreshed-access-token".to_owned()),
                refresh_token: None,
                id_token: Some(id_token.to_owned()),
            })),
        })
    }

    fn with_access_token(access_token: String) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            response: Mutex::new(Some(TokenPair {
                access_token: Some(access_token),
                refresh_token: None,
                id_token: None,
            })),
        })
    }

    fn without_rotated_tokens() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            response: Mutex::new(Some(TokenPair {
                access_token: None,
                refresh_token: None,
                id_token: None,
            })),
        })
    }
}

#[async_trait]
impl TokenRefresher for SingleUseRefresher {
    async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.response
            .lock()
            .expect("refresh response lock")
            .take()
            .ok_or_else(|| RefreshFailure::Transport {
                message: Some("test refresh response is exhausted".to_owned()),
                upstream: None,
            })
    }
}

struct FailingRefresher {
    failure: RefreshFailure,
}

#[async_trait]
impl TokenRefresher for FailingRefresher {
    async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
        Err(self.failure.clone())
    }
}

#[derive(Default)]
struct RefreshLeases {
    rotate_before_acquire: Option<Arc<MemoryAccountStore>>,
}

impl ProviderLeasePort for RefreshLeases {
    fn load_state<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ProviderKind,
        _: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        Box::pin(async { panic!("scheduled credential refresh does not load scheduling state") })
    }

    fn try_acquire(
        &self,
        request: ProviderLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            match request {
                ProviderLeaseRequest::Refresh(request) => {
                    if let Some(store) = &self.rotate_before_acquire {
                        let current = store.account(request.account_id().as_str()).unwrap();
                        store
                            .repository()
                            .rotate_refreshed_oauth_secret(
                                &current,
                                secret("another-refresh"),
                                current.access_token_expires_at(),
                                None,
                            )
                            .await
                            .unwrap();
                    }
                    Ok(ProviderLeaseAcquisition::Acquired(Box::new(())))
                }
                ProviderLeaseRequest::RefreshCapacity(_) => {
                    Ok(ProviderLeaseAcquisition::Acquired(Box::new(())))
                }
                ProviderLeaseRequest::Scheduling(_) => {
                    panic!("scheduled credential refresh must not acquire a scheduling lease")
                }
            }
        })
    }
}

struct RefreshCredentialState;

impl ProviderCredentialStatePort for RefreshCredentialState {
    fn replace(&self, _: ProviderCredentialState) -> BoxFuture<'_, Result<(), ProviderStoreError>> {
        Box::pin(async { Ok(()) })
    }

    fn read<'a>(
        &'a self,
        _: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCredentialState>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn clear<'a>(
        &'a self,
        _: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn record_refresh_backoff<'a>(
        &'a self,
        _: &'a ProviderAccountId,
        _: Duration,
    ) -> BoxFuture<'a, Result<u32, ProviderStoreError>> {
        Box::pin(async { Ok(1) })
    }

    fn clear_refresh_backoff<'a>(
        &'a self,
        _: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

struct MutableRuntimePolicy {
    policy: Mutex<ProviderRefreshPolicy>,
}

struct FixedRefreshAttempt(u32);

impl ProviderCredentialStatePort for FixedRefreshAttempt {
    fn replace(
        &self,
        state: ProviderCredentialState,
    ) -> BoxFuture<'_, Result<(), ProviderStoreError>> {
        RefreshCredentialState.replace(state)
    }

    fn read<'a>(
        &'a self,
        account: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCredentialState>, ProviderStoreError>> {
        RefreshCredentialState.read(account)
    }

    fn clear<'a>(
        &'a self,
        account: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        RefreshCredentialState.clear(account)
    }

    fn record_refresh_backoff<'a>(
        &'a self,
        _: &'a ProviderAccountId,
        _: Duration,
    ) -> BoxFuture<'a, Result<u32, ProviderStoreError>> {
        Box::pin(async { Ok(self.0) })
    }

    fn clear_refresh_backoff<'a>(
        &'a self,
        account: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>> {
        RefreshCredentialState.clear_refresh_backoff(account)
    }
}

#[tokio::test]
async fn rejected_oauth_refresh_defers_then_becomes_terminal_without_changing_manual_intent() {
    for attempt in [1, 6] {
        let store = Arc::new(MemoryAccountStore::default());
        seed_refreshable_account(
            &store,
            "acct_retry_rejected",
            SystemTime::now() + Duration::from_secs(86_400),
            None,
        )
        .await;
        let account = store.account("acct_retry_rejected").unwrap();
        store
            .apply_state_change(AccountStateChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                credential_state: CredentialState::Expired,
                observed_at: SystemTime::now(),
                error_reason: Some(AccountErrorReason::AccessTokenExpired),
                message: Some("authentication rejected".into()),
            })
            .await
            .unwrap();
        let service = CodexCredentialRefreshService::new(
            store.repository(),
            Arc::new(FailingRefresher {
                failure: RefreshFailure::RetryableTransport {
                    message: "synthetic timeout".into(),
                },
            }),
            Arc::new(RefreshLeases::default()),
            Arc::new(FixedRefreshAttempt(attempt)),
            MutableRuntimePolicy::new(Duration::from_secs(60)),
        );
        let outcomes = service.refresh_due().await.unwrap();
        let current = store.account("acct_retry_rejected").unwrap();
        assert!(current.enabled());
        assert_eq!(current.credential_state(), CredentialState::Expired);
        if attempt == 1 {
            assert!(matches!(
                outcomes.as_slice(),
                [CodexCredentialRefreshOutcome::Transient { .. }]
            ));
            assert!(current.needs_authentication_refresh());
            assert!(current.next_refresh_at().unwrap() > SystemTime::now());
        } else {
            assert!(matches!(
                outcomes.as_slice(),
                [CodexCredentialRefreshOutcome::Invalidated { .. }]
            ));
            assert!(!current.needs_authentication_refresh());
            assert_eq!(
                current.last_error_reason(),
                Some(AccountErrorReason::CredentialExpired)
            );
        }
        assert!(service.refresh_due().await.unwrap().is_empty());
    }
}

impl MutableRuntimePolicy {
    fn new(margin: Duration) -> Arc<Self> {
        Arc::new(Self {
            policy: Mutex::new(refresh_policy(margin)),
        })
    }

    fn set_margin(&self, margin: Duration) {
        *self.policy.lock().expect("runtime policy lock") = refresh_policy(margin);
    }
}

impl ProviderRuntimePolicyPort for MutableRuntimePolicy {
    fn load_refresh_policy(
        &self,
    ) -> BoxFuture<'_, Result<ProviderRefreshPolicy, ProviderStoreError>> {
        Box::pin(async { Ok(*self.policy.lock().expect("runtime policy lock")) })
    }
}

fn refresh_policy(margin: Duration) -> ProviderRefreshPolicy {
    ProviderRefreshPolicy::try_new(margin, NonZeroU32::new(1).expect("positive concurrency"))
        .expect("valid refresh policy")
}

fn refresh_service(
    store: &Arc<MemoryAccountStore>,
    refresher: Arc<SingleUseRefresher>,
    runtime_policy: Arc<MutableRuntimePolicy>,
) -> CodexCredentialRefreshService {
    CodexCredentialRefreshService::new(
        store.repository(),
        refresher,
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        runtime_policy,
    )
}

#[tokio::test]
async fn refresh_route_failure_defers_without_exchange_or_invalidating_credentials() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_route";
    seed_refreshable_account(
        &store,
        id,
        SystemTime::now() - Duration::from_secs(9000),
        None,
    )
    .await;
    let before = store.account(id).unwrap();
    seed_refreshable_account(
        &store,
        "acct_route_expired",
        SystemTime::now() + Duration::from_secs(9000),
        None,
    )
    .await;
    let expired = store.account("acct_route_expired").unwrap();
    store
        .apply_state_change(AccountStateChange {
            account_id: expired.id().clone(),
            expected_revision: expired.revision(),
            credential_state: CredentialState::Expired,
            observed_at: SystemTime::now(),
            error_reason: Some(AccountErrorReason::AccessTokenExpired),
            message: None,
        })
        .await
        .unwrap();
    let expired_before = store.account("acct_route_expired").unwrap();
    store.maintenance_unavailable.store(true, Ordering::SeqCst);
    let refresher = SingleUseRefresher::new();
    let service = refresh_service(
        &store,
        Arc::clone(&refresher),
        MutableRuntimePolicy::new(Duration::from_secs(60)),
    );
    let outcomes = service.refresh_due().await.unwrap();
    assert_eq!(outcomes.len(), 2);
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, CodexCredentialRefreshOutcome::Transient { .. }))
    );
    let after = store.account(id).unwrap();
    assert_eq!(after, before);
    assert_eq!(store.account("acct_route_expired").unwrap(), expired_before);
    assert_eq!(refresher.calls(), 0);
    assert!(service.refresh_due().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejected_unexpired_oauth_is_blocked_until_refresh_and_keeps_manual_pause() {
    for enabled in [true, false] {
        let store = Arc::new(MemoryAccountStore::default());
        let id = "acct_rejected";
        seed_refreshable_account(
            &store,
            id,
            SystemTime::now() + Duration::from_secs(24 * 60 * 60),
            None,
        )
        .await;
        let account = store.account(id).unwrap();
        store
            .apply_state_change(AccountStateChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                credential_state: CredentialState::Expired,
                observed_at: SystemTime::now(),
                error_reason: Some(AccountErrorReason::AccessTokenExpired),
                message: Some("upstream rejected authentication".into()),
            })
            .await
            .unwrap();
        store.set_enabled(account.id(), enabled).await.unwrap();
        let account = store.account(id).unwrap();
        assert_ne!(
            account.status_projection(SystemTime::now(), None).status,
            AccountStatus::Normal
        );
        let refresher = SingleUseRefresher::new();
        let service = refresh_service(
            &store,
            Arc::clone(&refresher),
            MutableRuntimePolicy::new(Duration::from_secs(60)),
        );
        let outcomes = service.refresh_due().await.unwrap();
        assert_eq!(refresher.calls(), 1);
        assert_eq!(outcomes.len(), 1);
        let current = store.account(id).unwrap();
        assert_eq!(current.enabled(), enabled);
        assert_eq!(current.credential_state(), CredentialState::Ready);
        assert_eq!(current.last_error_reason(), None);
        if enabled {
            assert_eq!(current.credential_state(), CredentialState::Ready);
            assert_eq!(current.last_error_reason(), None);
            assert_eq!(
                current.status_projection(SystemTime::now(), None).status,
                AccountStatus::Normal
            );
        }
    }
}

async fn seed_refreshable_account(
    store: &Arc<MemoryAccountStore>,
    account_id: &str,
    access_token_expires_at: SystemTime,
    retry_not_before: Option<SystemTime>,
) {
    let mut verified_account = profile(&format!("chatgpt-{account_id}"));
    verified_account.access_token_expires_at = Some(DateTime::<Utc>::from(access_token_expires_at));
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: account_id.to_owned(),
            name: account_id.to_owned(),
            secret: secret(&format!("access-{account_id}")),
            verified_account,
            next_refresh_at: retry_not_before.map(DateTime::<Utc>::from),
            enabled: true,
        })
        .await;
}

#[tokio::test]
async fn shutdown_preserves_inflight_token_rotation_and_skips_queued_accounts() {
    struct RotatingRefresher(gateway_core::lifecycle::CancellationToken);
    #[async_trait]
    impl TokenRefresher for RotatingRefresher {
        async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
            self.0.cancel();
            tokio::task::yield_now().await;
            Ok(TokenPair {
                access_token: Some("new-access".to_owned()),
                refresh_token: Some("new-refresh".to_owned()),
                id_token: None,
            })
        }
    }

    let store = Arc::new(MemoryAccountStore::default());
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(RotatingRefresher(cancellation.clone())),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        MutableRuntimePolicy::new(Duration::from_secs(300)),
    );
    for id in ["acct_rotation_a", "acct_rotation_b"] {
        seed_refreshable_account(&store, id, SystemTime::now(), None).await;
    }
    let outcomes = service.refresh_due_until(&cancellation).await.unwrap();
    let [CodexCredentialRefreshOutcome::Refreshed { account_id, .. }] = outcomes.as_slice() else {
        panic!("only the started exchange should finish");
    };
    let account = store.account(account_id).expect("refreshed account");
    let stored = store
        .load_credential(account.id(), account.revision())
        .await
        .expect("stored rotation");
    let runtime = CodexCredentialCodec::decode(&stored.credential).expect("runtime credential");
    assert_eq!(
        runtime
            .authentication
            .oauth()
            .expect("OAuth credential")
            .refresh_token
            .as_ref()
            .expect("rotated refresh token")
            .expose_secret(),
        "new-refresh"
    );
}

#[tokio::test]
async fn automatic_refresh_preserves_the_account_client_scope() {
    struct AccountScopedRefresher(Mutex<Vec<ProviderAccountId>>);

    #[async_trait]
    impl TokenRefresher for AccountScopedRefresher {
        async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
            panic!("existing accounts must use the account-scoped refresh entry point")
        }

        async fn refresh_for_account(
            &self,
            account_id: &ProviderAccountId,
            _: &str,
            _: RefreshReason,
            proxy: Option<&gateway_core::account::OutboundProxy>,
        ) -> Result<TokenPair, RefreshFailure> {
            assert!(proxy.is_none());
            self.0.lock().unwrap().push(account_id.clone());
            Ok(TokenPair {
                access_token: Some("synthetic-scoped-access".to_owned()),
                refresh_token: None,
                id_token: None,
            })
        }
    }

    let store = Arc::new(MemoryAccountStore::default());
    seed_refreshable_account(
        &store,
        "acct_refresh_scope",
        SystemTime::now() + Duration::from_secs(30),
        None,
    )
    .await;
    let refresher = Arc::new(AccountScopedRefresher(Mutex::new(Vec::new())));
    let policy = MutableRuntimePolicy::new(Duration::from_secs(60));
    let automatic = CodexCredentialRefreshService::new(
        store.repository(),
        refresher.clone(),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        policy.clone(),
    );
    let outcomes = automatic.refresh_due().await.unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed { .. }]
    ));
    let account = store.account("acct_refresh_scope").unwrap();
    assert_eq!(*refresher.0.lock().unwrap(), vec![account.id().clone()]);
}

#[tokio::test]
async fn scheduled_refresh_rotates_disabled_accounts_without_enabling_them() {
    let store = Arc::new(MemoryAccountStore::default());
    let refresher = SingleUseRefresher::new();
    let service = refresh_service(
        &store,
        Arc::clone(&refresher),
        MutableRuntimePolicy::new(Duration::from_secs(5 * 60)),
    );
    let id = "acct_disabled_refresh";
    seed_refreshable_account(&store, id, SystemTime::now(), None).await;
    let before = store.account(id).expect("seeded account");
    store
        .set_enabled(before.id(), false)
        .await
        .expect("disable");

    let outcomes = service.refresh_due().await.expect("refresh cycle");
    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed { account_id, .. }] if account_id == id
    ));
    assert_eq!(refresher.calls(), 1);
    let after = store.account(id).expect("refreshed account");
    assert!(!after.enabled());
    assert_eq!(after.quota(), before.quota());
    assert!(after.revision().get() > before.revision().get());
    assert_eq!(
        after.status_projection(SystemTime::now(), None).status,
        AccountStatus::Disabled
    );
}

#[tokio::test]
async fn disabled_refresh_terminal_failure_stops_future_refreshes() {
    let store = Arc::new(MemoryAccountStore::default());
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(FailingRefresher {
            failure: RefreshFailure::InvalidGrant {
                message: None,
                upstream: None,
            },
        }),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        MutableRuntimePolicy::new(Duration::from_secs(5 * 60)),
    );
    let id = "acct_disabled_rejected";
    seed_refreshable_account(&store, id, SystemTime::now(), None).await;
    let account = store.account(id).expect("seeded account");
    store
        .set_enabled(account.id(), false)
        .await
        .expect("disable");
    assert!(matches!(
        service
            .refresh_due()
            .await
            .expect("refresh cycle")
            .as_slice(),
        [CodexCredentialRefreshOutcome::Invalidated { .. }]
    ));
    let after = store.account(id).expect("rejected account");
    assert!(!after.enabled());
    assert_eq!(after.credential_state(), CredentialState::Expired);
    assert!(service.refresh_due().await.expect("next cycle").is_empty());
}

#[tokio::test]
async fn scheduled_refresh_scans_twice_the_margin_but_obeys_each_accounts_stable_window() {
    let margin = Duration::from_secs(300);
    let frozen = refresh_policy(margin);
    let account_id = (0..100)
        .map(|index| ProviderAccountId::new(format!("acct_refresh_jitter_{index}")).unwrap())
        .find(|id| {
            let window = frozen.account_refresh_window(id);
            window > margin + Duration::from_secs(60)
                && window < margin.saturating_mul(2) - Duration::from_secs(60)
        })
        .expect("stable account window away from boundaries");
    let window = frozen.account_refresh_window(&account_id);
    for due in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let policy = MutableRuntimePolicy::new(margin);
        let refresher = SingleUseRefresher::new();
        let service = refresh_service(&store, refresher.clone(), policy);
        let remaining = if due {
            window - Duration::from_secs(30)
        } else {
            window + Duration::from_secs(30)
        };
        assert!(remaining > margin && remaining < margin.saturating_mul(2));
        seed_refreshable_account(
            &store,
            account_id.as_str(),
            SystemTime::now() + remaining,
            None,
        )
        .await;
        let outcomes = service.refresh_due().await.unwrap();
        assert_eq!(outcomes.len(), usize::from(due));
        assert_eq!(refresher.calls(), usize::from(due));
        if due {
            assert!(matches!(
                outcomes.as_slice(),
                [CodexCredentialRefreshOutcome::Refreshed { .. }]
            ));
        } else {
            assert!(service.refresh_due().await.unwrap().is_empty());
            assert_eq!(
                refresher.calls(),
                0,
                "repeated scans cannot redraw the window"
            );
        }
    }
}

#[tokio::test]
async fn scheduled_refresh_uses_the_current_margin_without_persisting_a_normal_schedule() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(1));
    let refresher = SingleUseRefresher::new();
    let service = refresh_service(&store, Arc::clone(&refresher), Arc::clone(&policy));
    let account_id = "acct_dynamic_margin";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(120))
            .expect("test expiry"),
        None,
    )
    .await;

    assert!(
        service
            .refresh_due()
            .await
            .expect("refresh cycle below margin")
            .is_empty()
    );
    assert_eq!(refresher.calls(), 0);
    assert!(
        store
            .account(account_id)
            .expect("seeded account")
            .next_refresh_at()
            .is_none()
    );

    policy.set_margin(Duration::from_secs(5 * 60));
    let outcomes = service
        .refresh_due()
        .await
        .expect("refresh cycle inside margin");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed {
            account_id: refreshed_account_id,
            ..
        }] if refreshed_account_id == account_id
    ));
    assert_eq!(refresher.calls(), 1);
    assert!(
        store
            .account(account_id)
            .expect("refreshed account")
            .next_refresh_at()
            .is_none()
    );
}

#[tokio::test]
async fn scheduled_refresh_rotates_tokens_while_quota_is_exhausted() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let service = refresh_service(&store, SingleUseRefresher::new(), policy);
    let account_id = "acct_exhausted_quota_refresh";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(120))
            .expect("test expiry"),
        None,
    )
    .await;
    let account = store.account(account_id).expect("seeded account");
    assert_eq!(
        store
            .apply_quota_access(QuotaAccessChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                state: QuotaState::exhausted(
                    QuotaEvidence::UsageLimitReached,
                    SystemTime::now(),
                    None,
                ),
            })
            .await
            .expect("persist exhausted quota"),
        QuotaWriteOutcome::Updated
    );

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed {
            account_id: refreshed_account_id,
            ..
        }] if refreshed_account_id == account_id
    ));
    let account = store.account(account_id).expect("refreshed account");
    assert!(account.quota().is_exhausted());
    let loaded = store
        .load_credential(account.id(), account.revision())
        .await
        .expect("refreshed credential");
    let runtime = CodexCredentialCodec::decode(&loaded.credential).expect("runtime credential");
    let oauth = runtime.authentication.oauth().expect("OAuth credential");
    assert_eq!(oauth.access_token.expose_secret(), "refreshed-access-token");
    let expected_refresh_token = format!("rt-access-{account_id}");
    assert_eq!(
        oauth
            .refresh_token
            .as_ref()
            .map(SecretString::expose_secret),
        Some(expected_refresh_token.as_str())
    );
}

struct RefreshEgressStore {
    loads: AtomicUsize,
    fail_after_initial_load: bool,
}

impl gateway_core::provider_ports::egress::ProviderEgressStorePort for RefreshEgressStore {
    fn load(
        &self,
    ) -> BoxFuture<
        '_,
        Result<Arc<gateway_core::provider_ports::egress::ProviderEgressConfig>, ProviderStoreError>,
    > {
        Box::pin(async {
            let count = self.loads.fetch_add(1, Ordering::SeqCst);
            if count > 0 && self.fail_after_initial_load {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "refresh egress test",
                ));
            }
            Ok(Arc::new(Default::default()))
        })
    }

    fn ensure_fixed_affinity(
        &self,
        _: &ProviderAccountId,
    ) -> BoxFuture<'_, Result<Option<std::net::Ipv6Addr>, ProviderStoreError>> {
        Box::pin(async { panic!("refresh service must not allocate affinity itself") })
    }
}

#[tokio::test]
async fn successful_refresh_reloads_egress_without_turning_publication_failure_into_token_failure()
{
    for fail_after_initial_load in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let egress_store = Arc::new(RefreshEgressStore {
            loads: AtomicUsize::new(0),
            fail_after_initial_load,
        });
        let runtime =
            provider_openai::transport::egress::CodexEgressRuntime::load(egress_store.clone())
                .await
                .expect("initial egress load");
        let refresher = SingleUseRefresher::new();
        let service = refresh_service(
            &store,
            Arc::clone(&refresher),
            MutableRuntimePolicy::new(Duration::from_secs(300)),
        )
        .with_egress_runtime(runtime);
        let account_id = "acct_refresh_egress_publication";
        seed_refreshable_account(
            &store,
            account_id,
            SystemTime::now() + Duration::from_secs(120),
            None,
        )
        .await;

        let outcomes = service.refresh_due().await.expect("credential refresh");

        assert!(matches!(
            outcomes.as_slice(),
            [CodexCredentialRefreshOutcome::Refreshed { .. }]
        ));
        assert_eq!(refresher.calls(), 1);
        assert_eq!(egress_store.loads.load(Ordering::SeqCst), 2);
        let account = store.account(account_id).expect("refreshed account");
        let loaded = store
            .load_credential(account.id(), account.revision())
            .await
            .expect("persisted rotated credential");
        let credential = CodexCredentialCodec::decode(&loaded.credential).unwrap();
        assert_eq!(
            credential
                .authentication
                .oauth()
                .unwrap()
                .access_token
                .expose_secret(),
            "refreshed-access-token"
        );
    }
}

#[tokio::test]
async fn scheduled_refresh_persists_the_original_upstream_error_message() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let upstream_message = "Refresh token has already been used.";
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(FailingRefresher {
            failure: RefreshFailure::InvalidGrant {
                message: Some(upstream_message.to_owned()),
                upstream: None,
            },
        }),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        policy,
    );
    let account_id = "acct_invalid_refresh_token";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(120))
            .expect("test expiry"),
        None,
    )
    .await;

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Invalidated {
            account_id: invalidated_account_id,
        }] if invalidated_account_id == account_id
    ));
    assert_eq!(
        store
            .account(account_id)
            .expect("invalidated account")
            .last_error_message(),
        Some(upstream_message)
    );
}

fn http_refresh_service(
    store: &Arc<MemoryAccountStore>,
    server: &MockServer,
    policy: Arc<MutableRuntimePolicy>,
) -> CodexCredentialRefreshService {
    CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(OpenAiTokenClient::new(
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test HTTP client"),
            TokenClientConfig {
                client_id: "test-public-client".to_owned(),
                token_endpoint: format!("{}/oauth/token", server.uri()),
            },
            provider_openai::OpenAiConfig::default().wire_profile_state(),
        )),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        policy,
    )
}

#[tokio::test]
async fn early_access_token_rejection_uses_unauthorized_recovery_reason() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(wiremock::matchers::body_partial_json(serde_json::json!({
            "refresh_reason": "unauthorized_recovery"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "replacement"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_rejected_early";
    let mut verified_account = profile("rejected-workspace");
    let deadline = Utc::now().timestamp() + 3600;
    verified_account.access_token_expires_at = DateTime::from_timestamp(deadline, 0);
    let claims = URL_SAFE_NO_PAD.encode(serde_json::json!({"exp": deadline}).to_string());
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: account_id.into(),
            name: account_id.into(),
            secret: secret(&format!("header.{claims}.signature")),
            verified_account,
            next_refresh_at: None,
            enabled: true,
        })
        .await;
    let account = store.account(account_id).unwrap();
    let service = http_refresh_service(
        &store,
        &server,
        MutableRuntimePolicy::new(Duration::from_secs(300)),
    );
    assert!(service.refresh_due().await.unwrap().is_empty());
    assert!(
        store
            .expire_access_token(&account, SystemTime::now())
            .await
            .unwrap()
    );
    let outcomes = service.refresh_due().await.unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed { .. }]
    ));
}

#[tokio::test]
async fn scheduled_refresh_persists_retryable_message_inside_the_two_hour_window() {
    for (status, code) in [
        (503, "temporarily_unavailable"),
        (401, "invalid_refresh_token"),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
        let upstream_message = "Upstream refresh endpoint is unavailable.";
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(wiremock::matchers::body_partial_json(
                serde_json::json!({"refresh_reason":"proactive_expiry"}),
            ))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(serde_json::json!({
                    "error": {
                        "message": upstream_message,
                        "type": "server_error",
                        "code": code
                    }
                })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let service = http_refresh_service(&store, &server, policy);
        let account_id = "acct_retryable_unavailable";
        let expires_at = SystemTime::now()
            .checked_sub(Duration::from_secs(30 * 60))
            .expect("expired access token");
        seed_refreshable_account(&store, account_id, expires_at, None).await;

        let outcomes = service.refresh_due().await.expect("refresh cycle");

        assert!(matches!(
            outcomes.as_slice(),
            [CodexCredentialRefreshOutcome::Transient {
                account_id: deferred_account_id,
            }] if deferred_account_id == account_id
        ));
        let account = store.account(account_id).expect("deferred account");
        assert_eq!(account.credential_state(), CredentialState::Ready);
        assert_eq!(
            account.last_error_reason(),
            Some(AccountErrorReason::AccessTokenExpired)
        );
        assert_eq!(account.last_error_message(), Some(upstream_message));
        let retry_at = account.next_refresh_at().expect("next refresh attempt");
        assert!(retry_at > SystemTime::now());
        assert!(
            retry_at
                <= expires_at
                    .checked_add(Duration::from_secs(2 * 60 * 60))
                    .expect("recovery deadline")
        );
        let projection = account.status_projection(SystemTime::now(), None);
        assert_eq!(projection.status, AccountStatus::Error);
        assert_eq!(projection.error_message.as_deref(), Some(upstream_message));
    }
}

#[tokio::test]
async fn scheduled_refresh_marks_explicit_expiration_terminal_immediately() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let upstream_message = "Invalid refresh token.";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {
                "message": upstream_message,
                "type": "invalid_request_error",
                "code": "refresh_token_expired"
            }
        })))
        .expect(1)
        .mount(&server)
        .await;
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(OpenAiTokenClient::new(
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test HTTP client"),
            TokenClientConfig {
                client_id: "test-public-client".to_owned(),
                token_endpoint: format!("{}/oauth/token", server.uri()),
            },
            provider_openai::OpenAiConfig::default().wire_profile_state(),
        )),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        policy,
    );
    let account_id = "acct_unauthorized_terminal";
    let expires_at = SystemTime::now()
        .checked_sub(Duration::from_secs(30 * 60))
        .expect("expired access token");
    seed_refreshable_account(&store, account_id, expires_at, None).await;

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Invalidated {
            account_id: invalidated_account_id,
        }] if invalidated_account_id == account_id
    ));
    let account = store.account(account_id).expect("invalidated account");
    assert_eq!(account.credential_state(), CredentialState::Expired);
    assert_eq!(
        account.last_error_reason(),
        Some(AccountErrorReason::CredentialExpired)
    );
    assert_eq!(account.last_error_message(), Some(upstream_message));
    assert!(
        service
            .refresh_due()
            .await
            .expect("next refresh cycle")
            .is_empty()
    );
}

#[tokio::test]
async fn scheduled_refresh_uses_the_final_message_after_the_two_hour_window() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let upstream_message = "Invalid refresh token.";
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        Arc::new(FailingRefresher {
            failure: RefreshFailure::Transport {
                message: Some(upstream_message.to_owned()),
                upstream: None,
            },
        }),
        Arc::new(RefreshLeases::default()),
        Arc::new(RefreshCredentialState),
        policy,
    );
    let account_id = "acct_exhausted_unauthorized";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_sub(Duration::from_secs(2 * 60 * 60 + 60))
            .expect("expired recovery window"),
        None,
    )
    .await;

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Invalidated {
            account_id: invalidated_account_id,
        }] if invalidated_account_id == account_id
    ));
    let account = store.account(account_id).expect("invalidated account");
    assert_eq!(account.credential_state(), CredentialState::Expired);
    assert_eq!(account.last_error_message(), Some(upstream_message));
}

#[tokio::test]
async fn scheduled_refresh_success_clears_a_deferred_failure_message() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let account_id = "acct_recovered_after_backoff";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_sub(Duration::from_secs(60))
            .expect("expired access token"),
        None,
    )
    .await;
    let account = store.account(account_id).expect("seeded account");
    store
        .apply_state_change(AccountStateChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            credential_state: CredentialState::Ready,
            observed_at: SystemTime::now(),
            error_reason: Some(AccountErrorReason::AccessTokenExpired),
            message: Some("Invalid refresh token.".to_owned()),
        })
        .await
        .expect("seed deferred failure");
    let service = refresh_service(&store, SingleUseRefresher::new(), policy);

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed {
            account_id: refreshed_account_id,
            ..
        }] if refreshed_account_id == account_id
    ));
    let account = store.account(account_id).expect("refreshed account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.last_error_reason(), None);
    assert_eq!(account.last_error_message(), None);
}

#[tokio::test]
async fn scheduled_refresh_persists_a_returned_id_token() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let refresher = SingleUseRefresher::with_id_token("header.rotated-id.signature");
    let service = refresh_service(&store, refresher, policy);
    let account_id = "acct_rotated_id_token";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(120))
            .expect("test expiry"),
        None,
    )
    .await;

    service.refresh_due().await.expect("refresh cycle");

    let account = store.account(account_id).expect("refreshed account");
    let loaded = store
        .load_credential(account.id(), account.revision())
        .await
        .expect("refreshed credential");
    let runtime = CodexCredentialCodec::decode(&loaded.credential).expect("runtime credential");
    assert_eq!(
        runtime
            .authentication
            .oauth()
            .and_then(|oauth| oauth.id_token.as_ref())
            .map(SecretString::expose_secret),
        Some("header.rotated-id.signature")
    );
}

#[tokio::test]
async fn scheduled_refresh_uses_the_rotated_access_token_jwt_expiration() {
    let expires_at = Utc
        .timestamp_opt(2_000_000_000, 0)
        .single()
        .expect("valid test timestamp");
    let payload = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&serde_json::json!({"exp": expires_at.timestamp()}))
            .expect("test JWT payload"),
    );
    let refresher = SingleUseRefresher::with_access_token(format!(
        "unverified-header.{payload}.unverified-signature"
    ));
    let store = Arc::new(MemoryAccountStore::default());
    let service = refresh_service(
        &store,
        refresher,
        MutableRuntimePolicy::new(Duration::from_secs(5 * 60)),
    );
    let account_id = "acct_rotated_access_expiration";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(120))
            .expect("test expiry"),
        None,
    )
    .await;

    service.refresh_due().await.expect("refresh cycle");

    assert_eq!(
        store
            .account(account_id)
            .expect("refreshed account")
            .access_token_expires_at()
            .map(DateTime::<Utc>::from),
        Some(expires_at)
    );
}

#[tokio::test]
async fn scheduled_refresh_preserves_the_stored_token_set_when_rotation_fields_are_omitted() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let refresher = SingleUseRefresher::without_rotated_tokens();
    let service = refresh_service(&store, refresher, policy);
    let account_id = "acct_omitted_token_rotation";
    let expires_at = SystemTime::now()
        .checked_add(Duration::from_secs(120))
        .expect("test expiry");
    seed_refreshable_account(&store, account_id, expires_at, None).await;

    service.refresh_due().await.expect("refresh cycle");

    let account = store.account(account_id).expect("refreshed account");
    assert_eq!(account.access_token_expires_at(), Some(expires_at));
    let loaded = store
        .load_credential(account.id(), account.revision())
        .await
        .expect("refreshed credential");
    let runtime = CodexCredentialCodec::decode(&loaded.credential).expect("runtime credential");
    let oauth = runtime.authentication.oauth().expect("OAuth credential");
    assert_eq!(
        oauth.access_token.expose_secret(),
        format!("access-{account_id}")
    );
    let expected_refresh_token = format!("rt-access-{account_id}");
    assert_eq!(
        oauth
            .refresh_token
            .as_ref()
            .map(SecretString::expose_secret),
        Some(expected_refresh_token.as_str())
    );
}

#[tokio::test]
async fn scheduled_refresh_respects_retry_not_before_until_it_has_elapsed() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let refresher = SingleUseRefresher::new();
    let service = refresh_service(&store, Arc::clone(&refresher), policy);
    let expires_at = SystemTime::now()
        .checked_add(Duration::from_secs(120))
        .expect("test expiry");
    seed_refreshable_account(
        &store,
        "acct_future_retry",
        expires_at,
        Some(
            SystemTime::now()
                .checked_add(Duration::from_secs(60))
                .expect("future retry"),
        ),
    )
    .await;

    assert!(
        service
            .refresh_due()
            .await
            .expect("refresh cycle before retry")
            .is_empty()
    );
    assert_eq!(refresher.calls(), 0);

    seed_refreshable_account(
        &store,
        "acct_elapsed_retry",
        expires_at,
        Some(
            SystemTime::now()
                .checked_sub(Duration::from_secs(1))
                .expect("past retry"),
        ),
    )
    .await;
    let outcomes = service
        .refresh_due()
        .await
        .expect("refresh cycle after retry");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed {
            account_id,
            ..
        }] if account_id == "acct_elapsed_retry"
    ));
    assert_eq!(refresher.calls(), 1);
}

#[tokio::test]
async fn quota_revocation_overrides_exhaustion_until_scheduled_refresh_replaces_the_token() {
    let store = Arc::new(MemoryAccountStore::default());
    let policy = MutableRuntimePolicy::new(Duration::from_secs(5 * 60));
    let service = refresh_service(&store, SingleUseRefresher::new(), policy);
    let account_id = "acct_exhausted_quota_refresh";
    seed_refreshable_account(
        &store,
        account_id,
        SystemTime::now()
            .checked_add(Duration::from_secs(24 * 3600))
            .expect("test expiry"),
        None,
    )
    .await;
    let account = store.account(account_id).expect("seeded account");
    assert_eq!(
        store
            .apply_quota_access(QuotaAccessChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                state: QuotaState::exhausted(
                    QuotaEvidence::UsageLimitReached,
                    SystemTime::now(),
                    None,
                ),
            })
            .await
            .expect("persist exhausted quota"),
        QuotaWriteOutcome::Updated
    );

    let before = store.account(account_id).expect("exhausted account");
    assert_eq!(
        before.status_projection(SystemTime::now(), None).status,
        AccountStatus::QuotaExhausted
    );
    assert!(service.refresh_due().await.unwrap().is_empty());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_raw(r#"{"detail":{"code":"token_revoked"}}"#, "text/plain"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let quota = super::quota::quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    assert_eq!(quota.synchronize().await.unwrap().revoked, 1);
    let revoked = store.account(account_id).expect("revoked account");
    let status = revoked.status_projection(SystemTime::now(), None);
    assert_eq!(status.status, AccountStatus::Error);
    assert_eq!(
        status.error_reason,
        Some(AccountErrorReason::AccessTokenExpired)
    );
    assert_eq!(revoked.quota(), before.quota());
    assert_eq!(revoked.revision(), before.revision());

    let outcomes = service.refresh_due().await.expect("refresh cycle");

    assert!(matches!(
        outcomes.as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed {
            account_id: refreshed_account_id,
            ..
        }] if refreshed_account_id == account_id
    ));
    let account = store.account(account_id).expect("refreshed account");
    assert!(account.quota().is_exhausted());
    assert_eq!(
        account.status_projection(SystemTime::now(), None).status,
        AccountStatus::QuotaExhausted
    );
    assert!(
        !store
            .expire_access_token(&before, SystemTime::now())
            .await
            .unwrap()
    );
    let loaded = store
        .load_credential(account.id(), account.revision())
        .await
        .expect("refreshed credential");
    let runtime = CodexCredentialCodec::decode(&loaded.credential).expect("runtime credential");
    let oauth = runtime.authentication.oauth().expect("OAuth credential");
    assert_eq!(oauth.access_token.expose_secret(), "refreshed-access-token");
    let expected_refresh_token = format!("rt-access-{account_id}");
    assert_eq!(
        oauth
            .refresh_token
            .as_ref()
            .map(SecretString::expose_secret),
        Some(expected_refresh_token.as_str())
    );
}

#[tokio::test]
async fn quota_revocation_during_oauth_refresh_preserves_terminal_and_retry_results() {
    for (background_quota, retryable) in [(false, false), (true, false), (true, true)] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = "acct_quota_during_refresh";
        seed_refreshable_account(
            &store,
            account_id,
            SystemTime::now() + Duration::from_secs(60),
            None,
        )
        .await;
        let account = store.account(account_id).expect("account");
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "error": {"code": "token_revoked"}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let quota = super::quota::quota_service_with_base_url(
            &store,
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("client"),
            server.uri(),
        );
        let service = CodexCredentialRefreshService::new(
            store.repository(),
            Arc::new(QuotaRejectionDuringRefresh {
                quota,
                account_id: account.id().clone(),
                background_quota,
                failure: if retryable {
                    RefreshFailure::Transport {
                        message: None,
                        upstream: None,
                    }
                } else {
                    RefreshFailure::InvalidGrant {
                        message: Some("refresh token invalidated".to_owned()),
                        upstream: None,
                    }
                },
            }),
            Arc::new(RefreshLeases::default()),
            Arc::new(RefreshCredentialState),
            MutableRuntimePolicy::new(Duration::from_secs(5 * 60)),
        );
        let outcomes = service.refresh_due().await.expect("refresh cycle");
        let current = store.account(account_id).expect("account after refresh");
        if retryable {
            assert!(matches!(
                outcomes.as_slice(),
                [CodexCredentialRefreshOutcome::Transient { .. }]
            ));
            assert!(current.next_refresh_at().is_some());
            assert_eq!(current.credential_state(), CredentialState::Ready);
            assert_eq!(
                current
                    .status_projection(SystemTime::now(), None)
                    .error_reason,
                Some(AccountErrorReason::AccessTokenExpired)
            );
        } else {
            assert!(matches!(
                outcomes.as_slice(),
                [CodexCredentialRefreshOutcome::Invalidated { .. }]
            ));
            assert_eq!(current.credential_state(), CredentialState::Expired);
            assert_eq!(
                current.last_error_message(),
                Some("refresh token invalidated")
            );
        }
    }
}

struct QuotaRejectionDuringRefresh {
    quota: provider_openai::credential::CodexCredentialQuotaService,
    account_id: ProviderAccountId,
    background_quota: bool,
    failure: RefreshFailure,
}

#[async_trait]
impl TokenRefresher for QuotaRejectionDuringRefresh {
    async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
        // 模拟 RT 请求在途时，手动或周期额度查询先收到 401
        if self.background_quota {
            assert_eq!(
                self.quota.synchronize().await.expect("quota cycle").revoked,
                1
            );
        } else {
            assert!(self.quota.refresh_account(&self.account_id).await.is_err());
        }
        Err(self.failure.clone())
    }
}

struct PausedRefresher {
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[async_trait]
impl TokenRefresher for PausedRefresher {
    async fn refresh(&self, _: &str, _: RefreshReason) -> Result<TokenPair, RefreshFailure> {
        self.entered.notify_one();
        self.resume.notified().await;
        Ok(TokenPair {
            access_token: Some("rotated-access".to_owned()),
            refresh_token: Some("rotated-refresh".to_owned()),
            id_token: None,
        })
    }
}

#[tokio::test]
async fn cookie_feedback_during_token_exchange_cannot_discard_rotated_tokens() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_cookie_refresh";
    seed_refreshable_account(&store, id, SystemTime::now(), None).await;
    let leases = Arc::new(crate::support::TestLeaseCoordinator::default());
    let selector = super::contract::selector(&store, leases.clone());
    let origin = url::Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
    let headers = vec!["oai-did=initial; Path=/; Secure; HttpOnly; Max-Age=3600".to_owned()];
    selector
        .capture_response_cookies(&store.account(id).unwrap(), None, &origin, &headers)
        .await
        .unwrap();
    let before = store.account(id).unwrap();
    let refresher = Arc::new(PausedRefresher {
        entered: Default::default(),
        resume: Default::default(),
    });
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        refresher.clone(),
        leases,
        Arc::new(RefreshCredentialState),
        MutableRuntimePolicy::new(Duration::from_secs(300)),
    );
    let refresh = tokio::spawn(async move { service.refresh_due().await });
    refresher.entered.notified().await;
    let capture = selector
        .capture_response_cookies(
            &before,
            None,
            &origin,
            &["oai-did=concurrent; Path=/; Secure; HttpOnly; Max-Age=3600".to_owned()],
        )
        .await
        .unwrap();
    assert_eq!(capture.credential_revision, None);
    selector
        .record_failure(
            &before,
            &provider_openai::credential::CodexRuntimeAuthentication::OAuth(secret(&format!(
                "access-{id}"
            ))),
            None,
            provider_openai::credential::CodexAccountFailure::CloudflareChallenge {
                retry_after: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(store.account(id).unwrap().revision(), before.revision());
    refresher.resume.notify_one();
    assert!(matches!(
        refresh.await.unwrap().unwrap().as_slice(),
        [CodexCredentialRefreshOutcome::Refreshed { .. }]
    ));
    let after = store.account(id).unwrap();
    let data = store.repository().load_complete_data(&after).await.unwrap();
    let oauth = data.oauth().unwrap();
    assert_eq!(oauth.access_token, "rotated-access");
    assert_eq!(oauth.refresh_token.as_deref(), Some("rotated-refresh"));
    assert_eq!(oauth.cookies[0].value, "initial");
    // 提交后释放租约，后续响应仍能更新 Cookie
    let capture = selector
        .capture_response_cookies(&after, None, &origin, &headers)
        .await
        .unwrap();
    assert!(capture.credential_revision.is_some());
}

#[tokio::test]
async fn scheduled_refresh_rechecks_revision_after_acquiring_the_lease() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_refresh_snapshot";
    seed_refreshable_account(&store, id, SystemTime::now(), None).await;
    let refresher = SingleUseRefresher::new();
    let service = CodexCredentialRefreshService::new(
        store.repository(),
        refresher.clone(),
        Arc::new(RefreshLeases {
            rotate_before_acquire: Some(store.clone()),
        }),
        Arc::new(RefreshCredentialState),
        MutableRuntimePolicy::new(Duration::from_secs(300)),
    );
    assert_eq!(
        service.refresh_due().await.unwrap(),
        vec![CodexCredentialRefreshOutcome::Stale {
            account_id: id.to_owned()
        }]
    );
    assert_eq!(refresher.calls(), 0);
    let data = store
        .repository()
        .load_complete_data(&store.account(id).unwrap())
        .await
        .unwrap();
    assert_eq!(
        data.oauth().unwrap().refresh_token.as_deref(),
        Some("rt-another-refresh")
    );
}
