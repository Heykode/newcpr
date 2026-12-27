use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::Utc;
use gateway_core::account::{
    AccountAttemptFeedback, AccountConcurrencyLimit, AccountEligibilityPolicy,
    AccountFeedbackStats, AccountRuntimeSignals, AccountSelectionPolicy, AccountWeight,
    CredentialCasOutcome, CredentialRevision, CredentialState, OpaqueProviderData,
    ProviderAccountId, ProviderAccountStore, ProviderAccountUpdate, QuotaAccessState,
    QuotaObservation, QuotaState, QuotaWriteOutcome, RotationStrategy,
};
use gateway_core::engine::provider::{Provider, ProviderRequest};
use gateway_core::engine::{
    AccountAttemptContext, AttemptContext, ModelRequestId, RequestAttemptContext,
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::operation::{GenerateRequest, Operation, OperationKind, ProtocolPayload};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{
    ProviderCooldownPort, ProviderCooldownScope, ProviderLeaseAcquisition, ProviderLeasePort,
    ProviderLeaseRequest, ProviderSchedulingLeaseRequest, ProviderSchedulingState,
    ProviderStoreError,
};
use gateway_core::routing::{
    ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities, ProviderModel,
    PublicModelId, RoutingContext, RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot,
    UpstreamModelId,
};
use provider_xai::{
    GrokAccountSessionSelector, GrokBillingRequest, GrokBillingTransport,
    GrokBillingTransportError, GrokBillingTransportErrorKind, GrokBillingTransportFuture,
    GrokCatalogScope, GrokCredentialAdmin, GrokCredentialCatalogCache, GrokCredentialCatalogSeed,
    GrokCredentialFailure, GrokCredentialRepository, GrokPlanCatalog, GrokSessionSelection,
    GrokSessionSelector, GrokSessionSelectorError, RotateManagedGrokCredential,
    UpdateGrokCredentialState,
};

use crate::support::{
    MemoryCooldownPort, MemoryGrokCatalogCache, MemoryProviderAccountStore, account_id,
    create_input, seed_input,
};

struct SchedulingCoordinator {
    signals: Mutex<BTreeMap<ProviderAccountId, AccountRuntimeSignals>>,
    scheduling_reads: AtomicU64,
    denied: Mutex<BTreeSet<ProviderAccountId>>,
    requests: Mutex<Vec<ProviderSchedulingLeaseRequest>>,
    enforce_interval: std::sync::atomic::AtomicBool,
}

struct UnavailableBillingTransport;

#[derive(Default)]
struct DiagnosticSelectionCapture(Mutex<Option<GrokSessionSelection>>);

impl GrokSessionSelector for DiagnosticSelectionCapture {
    fn select(&self, request: GrokSessionSelection) -> provider_xai::GrokSessionSelectorFuture<'_> {
        *self.0.lock().expect("captured selection") = Some(request);
        Box::pin(async { Err(GrokSessionSelectorError::NoEligibleSession) })
    }

    fn record_failure<'a>(
        &'a self,
        _: &'a provider_xai::SelectedGrokSession,
        _: GrokCredentialFailure,
    ) -> provider_xai::GrokCredentialFeedbackFuture<'a> {
        panic!("capturing selection must not report an upstream failure");
    }
}

struct NoDiagnosticUpstream;

impl provider_xai::GrokInferenceTransport for NoDiagnosticUpstream {
    fn execute(
        &self,
        _: provider_xai::GrokInferenceRequest,
    ) -> provider_xai::GrokInferenceTransportFuture<'_> {
        panic!("capturing selection must not call inference");
    }
}

impl provider_xai::GrokModelCatalogTransport for NoDiagnosticUpstream {
    fn execute(
        &self,
        _: provider_xai::GrokModelCatalogRequest,
    ) -> provider_xai::GrokModelCatalogTransportFuture<'_> {
        panic!("capturing selection must not fetch a catalog");
    }
}

#[async_trait::async_trait]
impl provider_xai::GrokCredentialRecovery for NoDiagnosticUpstream {
    async fn recover_unauthorized(
        &self,
        _: &ProviderAccountId,
        _: CredentialRevision,
    ) -> provider_xai::GrokCredentialRecoveryOutcome {
        panic!("capturing selection must not refresh credentials");
    }
}

impl GrokBillingTransport for UnavailableBillingTransport {
    fn execute(&self, _: GrokBillingRequest) -> GrokBillingTransportFuture<'_> {
        Box::pin(async {
            Err(GrokBillingTransportError::new(
                GrokBillingTransportErrorKind::Unavailable,
            ))
        })
    }
}

impl ProviderLeasePort for SchedulingCoordinator {
    fn load_state<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a gateway_core::routing::ProviderKind,
        _: &'a [ProviderAccountId],
    ) -> futures::future::BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        Box::pin(async move {
            Ok(ProviderSchedulingState::new(
                self.signals.lock().expect("signals").clone(),
                self.scheduling_reads.fetch_add(1, Ordering::SeqCst),
            ))
        })
    }

    fn try_acquire(
        &self,
        request: ProviderLeaseRequest,
    ) -> futures::future::BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            let ProviderLeaseRequest::Scheduling(request) = request else {
                panic!("expected scheduling lease request");
            };
            let mut denied = self
                .denied
                .lock()
                .expect("denied")
                .contains(request.account_id());
            if !denied
                && self
                    .enforce_interval
                    .load(std::sync::atomic::Ordering::SeqCst)
            {
                let mut signals = self.signals.lock().unwrap();
                let signal = signals.get_mut(request.account_id()).unwrap();
                let now = SystemTime::now();
                denied = signal.last_started_at.is_some_and(|last| {
                    now.duration_since(last).unwrap_or_default() < request.request_interval()
                });
                if !denied {
                    signal.last_started_at = Some(now);
                }
            }
            self.requests.lock().expect("requests").push(request);
            Ok(if denied {
                ProviderLeaseAcquisition::Busy {
                    retry_after: Some(Duration::from_millis(25)),
                }
            } else {
                ProviderLeaseAcquisition::Acquired(Box::new(()))
            })
        })
    }
}

struct SelectorFixture {
    store: Arc<MemoryProviderAccountStore>,
    cache: Arc<MemoryGrokCatalogCache>,
    selector: GrokAccountSessionSelector,
    coordinator: Arc<SchedulingCoordinator>,
    cooldowns: Arc<MemoryCooldownPort>,
    feedback: Arc<AccountFeedbackStats>,
    affinity: Arc<crate::support::TestSessionAffinity>,
}

impl SelectorFixture {
    async fn new(suffixes: &[&str]) -> Self {
        let store = MemoryProviderAccountStore::shared();
        let account_store: Arc<dyn ProviderAccountStore> = store.clone();
        let repository = GrokCredentialRepository::new(account_store);
        let cache = MemoryGrokCatalogCache::shared();
        let mut signals = BTreeMap::new();
        for suffix in suffixes {
            let input = create_input(suffix, &format!("subject-{suffix}"));
            seed_input(&store, &input).await.expect("create account");
            repository
                .update_state(&UpdateGrokCredentialState {
                    account_id: input.account_id.clone(),
                    expected_revision: CredentialRevision::new(1).expect("revision"),
                    credential_state: CredentialState::Ready,
                    error_reason: None,
                    error_message: None,
                    observed_at: Utc::now(),
                })
                .await
                .expect("ready account");
            let account = store.account(&input.account_id).expect("created account");
            cache
                .replace(GrokPlanCatalog::new(
                    GrokCatalogScope::for_account(&account).expect("catalog scope"),
                    Utc::now(),
                    GrokCredentialCatalogSeed::new(["grok-4.5", "grok-4.6"], None)
                        .expect("catalog"),
                ))
                .await
                .expect("cache catalog");
            signals.insert(
                input.account_id,
                AccountRuntimeSignals {
                    in_flight: 0,
                    recent_requests: 0,
                    last_started_at: None,
                    quota_reset_at: None,
                    shift_usage: None,
                    quota_reset_windows: None,
                    quota_remaining_rank: None,
                    rate_limited_until: None,
                    failure_rate_basis_points: None,
                    first_output_latency_ms: None,
                },
            );
        }
        let coordinator = Arc::new(SchedulingCoordinator {
            signals: Mutex::new(signals),
            scheduling_reads: AtomicU64::default(),
            denied: Mutex::new(BTreeSet::new()),
            requests: Mutex::new(Vec::new()),
            enforce_interval: std::sync::atomic::AtomicBool::new(false),
        });
        let cooldowns = Arc::new(MemoryCooldownPort::default());
        let catalog_cache: Arc<dyn GrokCredentialCatalogCache> = cache.clone();
        let lease_port: Arc<dyn ProviderLeasePort> = coordinator.clone();
        let quota = Arc::new(crate::support::grok_quota_service(
            repository.clone(),
            Arc::new(UnavailableBillingTransport),
        ));
        let feedback = Arc::new(AccountFeedbackStats::default());
        let affinity = Arc::new(crate::support::TestSessionAffinity::default());
        let selector = GrokAccountSessionSelector::new(
            gateway_core::routing::ProviderKind::new("xai").expect("provider"),
            repository.clone(),
            catalog_cache,
            quota,
            lease_port,
            cooldowns.clone(),
            Arc::clone(&feedback),
            affinity.clone(),
        );
        Self {
            store,
            cache,
            selector,
            coordinator,
            cooldowns,
            feedback,
            affinity,
        }
    }

    fn request(&self, excluded: BTreeSet<ProviderAccountId>) -> GrokSessionSelection {
        self.request_with_required(excluded, None)
    }

    async fn diagnostic_request(
        &self,
        required: ProviderAccountId,
        excluded: BTreeSet<ProviderAccountId>,
    ) -> GrokSessionSelection {
        // The eligibility setter is crate-private; obtain it through the public Provider boundary.
        let request = self.request_with_required(excluded.clone(), Some(required.clone()));
        let capture = Arc::new(DiagnosticSelectionCapture::default());
        let repository = GrokCredentialRepository::new(self.store.clone());
        let catalog = Arc::new(crate::support::grok_catalog_service(
            repository,
            Arc::new(NoDiagnosticUpstream),
            self.cache.clone(),
        ));
        let provider = provider_xai::GrokBuildProvider::new(
            capture.clone(),
            Arc::new(NoDiagnosticUpstream),
            catalog,
            Arc::new(NoDiagnosticUpstream),
            self.feedback.clone(),
            crate::support::xai_wire_profile(),
        )
        .expect("provider");
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                serde_json::json!({
                    "model": "grok-4.5",
                    "input": "synthetic diagnostic",
                    "stream": true
                })
                .as_object()
                .expect("request body")
                .clone(),
            )
            .expect("protocol payload"),
        ));
        let kind = gateway_core::routing::ProviderKind::new("xai").expect("provider kind");
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).expect("revision"),
            request.account_selection_policy(),
            vec![kind.clone()],
            vec![ProviderModel::new(
                kind,
                request.upstream_model().clone(),
                ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(131_072)),
            )],
            vec![],
        )
        .expect("routing snapshot");
        let plan = snapshot
            .plan(
                &PublicModelId::new("grok-4.5").expect("public model"),
                &operation,
                Arc::clone(request.account_scope()),
                &RoutingContext::default(),
            )
            .expect("routing plan");
        let context = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_xai_diagnostic_selection").expect("request"),
                request.client_api_key_id().clone(),
            ),
            std::num::NonZeroU32::new(1).expect("attempt"),
            request.deadline(),
            request.account_selection_policy(),
            AccountAttemptContext::diagnostic(excluded, required.clone(), None),
            None,
            CancellationToken::new(),
        );
        assert!(
            provider
                .execute(
                    ProviderRequest::new(operation, plan.candidates()[0].clone()),
                    context
                )
                .await
                .is_err()
        );
        let captured = capture
            .0
            .lock()
            .expect("capture")
            .take()
            .expect("selection");
        assert_eq!(captured.required_account(), Some(&required));
        assert_eq!(
            captured.eligibility(),
            AccountEligibilityPolicy::BypassForDiagnostic
        );
        captured
    }

    fn request_with_required(
        &self,
        excluded: BTreeSet<ProviderAccountId>,
        required_account: Option<ProviderAccountId>,
    ) -> GrokSessionSelection {
        self.request_with_policy(excluded, required_account, RotationStrategy::Smart)
    }

    fn request_with_policy(
        &self,
        excluded: BTreeSet<ProviderAccountId>,
        required_account: Option<ProviderAccountId>,
        strategy: RotationStrategy,
    ) -> GrokSessionSelection {
        self.request_for_model_with_policy("grok-4.5", excluded, required_account, strategy)
    }

    fn request_for_model(
        &self,
        upstream_model: &str,
        required_account: Option<ProviderAccountId>,
    ) -> GrokSessionSelection {
        self.request_for_model_with_policy(
            upstream_model,
            BTreeSet::new(),
            required_account,
            RotationStrategy::Smart,
        )
    }

    fn request_for_model_with_policy(
        &self,
        upstream_model: &str,
        excluded: BTreeSet<ProviderAccountId>,
        required_account: Option<ProviderAccountId>,
        strategy: RotationStrategy,
    ) -> GrokSessionSelection {
        let provider = gateway_core::routing::ProviderKind::new("xai").expect("provider");
        let accounts = self
            .coordinator
            .signals
            .lock()
            .expect("signals")
            .keys()
            .cloned()
            .map(|account_id| {
                (
                    account_id,
                    RuntimeAccount::new(provider.clone(), BTreeSet::new()),
                )
            })
            .collect::<BTreeMap<_, _>>();
        GrokSessionSelection::new(
            UpstreamModelId::new(upstream_model).expect("model"),
            excluded,
            required_account,
            AccountSelectionPolicy::new(
                strategy,
                std::num::NonZeroU32::new(2).expect("limit"),
                Duration::ZERO,
            ),
            SystemTime::now() + Duration::from_secs(30),
            Arc::new(FrozenAccountScope::new(
                Arc::new(RuntimeAccountDirectory::new(accounts)),
                ClientRoutingScope::all_accounts(),
            )),
            ClientApiKeyId::new("key_xai_selector").expect("client key"),
        )
    }

    async fn seed_quota(&self, id: &ProviderAccountId, used_percent: f64, reset_after: Duration) {
        let reset_at = (Utc::now()
            + chrono::Duration::from_std(reset_after).expect("valid reset duration"))
        .to_rfc3339();
        let document = serde_json::json!({
            "config": {
                "creditUsagePercent": used_percent,
                "currentPeriod": {
                    "type": "USAGE_PERIOD_TYPE_WEEKLY",
                    "start": Utc::now().to_rfc3339(),
                    "end": reset_at
                }
            }
        });
        let outcome = self
            .store
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: Default::default(),
                plan_type: None,
                account_id: id.clone(),
                expected_revision: CredentialRevision::new(1).expect("revision"),
                quota: OpaqueProviderData::new(document.as_object().expect("quota object").clone()),
                observed_at: SystemTime::now(),
                state: QuotaState::unknown(),
            })
            .await
            .expect("persist quota");
        assert_eq!(outcome, QuotaWriteOutcome::Updated);
    }
}

#[tokio::test]
async fn empty_frozen_scope_does_not_read_the_full_provider_pool() {
    let fixture = SelectorFixture::new(&["outside"]).await;
    fixture.coordinator.signals.lock().unwrap().clear();
    fixture.store.fail_provider_listing();
    for required in [None, Some(account_id("outside"))] {
        let request = fixture.request_with_required(BTreeSet::new(), required);
        assert!(matches!(
            fixture.selector.select(request).await,
            Err(GrokSessionSelectorError::NoEligibleSession)
        ));
    }
}

#[tokio::test]
async fn required_account_overrides_smart_selection_without_fallback() {
    let fixture = SelectorFixture::new(&["required-busy", "required-idle"]).await;
    fixture
        .coordinator
        .signals
        .lock()
        .expect("signals")
        .get_mut(&account_id("required-busy"))
        .expect("busy signal")
        .in_flight = 1;
    let required = account_id("required-busy");
    let session = fixture
        .selector
        .select(fixture.request_with_required(BTreeSet::new(), Some(required.clone())))
        .await
        .expect("required session");
    assert_eq!(session.account_id(), &required);

    fixture
        .coordinator
        .denied
        .lock()
        .expect("denied")
        .insert(required.clone());
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_with_required(BTreeSet::new(), Some(required)))
            .await,
        Err(GrokSessionSelectorError::CapacityUnavailable { .. })
    ));
}

#[tokio::test]
async fn diagnostic_disabled_required_account_is_selected_without_enabling_it() {
    let fixture = SelectorFixture::new(&["diagnostic-disabled", "diagnostic-other"]).await;
    let required = account_id("diagnostic-disabled");
    fixture
        .store
        .set_enabled(&required, false)
        .await
        .expect("disable");
    let before = fixture.store.account(&required).expect("disabled account");
    let request = fixture
        .diagnostic_request(required.clone(), BTreeSet::new())
        .await;
    let session = fixture
        .selector
        .select(request)
        .await
        .expect("disabled diagnostic");
    assert_eq!(session.account_id(), &required);
    fixture.selector.record_success(&session).await;
    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::Unauthorized)
        .await;
    let after = fixture
        .store
        .account(&required)
        .expect("account after diagnostic");
    assert!(!after.enabled());
    assert_eq!(after.credential_state(), before.credential_state());
    assert_eq!(after.quota(), before.quota());
    assert!(fixture.cooldowns.cooldown(&required).is_none());
    let requests = fixture.coordinator.requests.lock().expect("leases");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].account_id(), &required);
}

#[tokio::test]
async fn diagnostic_bypass_is_not_available_to_normal_required_disabled_selection() {
    let fixture = SelectorFixture::new(&["diagnostic-disabled", "diagnostic-other"]).await;
    let required = account_id("diagnostic-disabled");
    fixture
        .store
        .set_enabled(&required, false)
        .await
        .expect("disable");
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_with_required(BTreeSet::new(), Some(required)))
            .await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .is_empty()
    );
}

#[tokio::test]
async fn diagnostic_missing_required_account_cannot_fall_back_to_enabled_accounts() {
    let fixture = SelectorFixture::new(&["diagnostic-other"]).await;
    let request = fixture
        .diagnostic_request(account_id("diagnostic-missing"), BTreeSet::new())
        .await;
    assert!(matches!(
        fixture.selector.select(request).await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .is_empty()
    );
}

#[tokio::test]
async fn diagnostic_required_account_from_another_provider_is_rejected() {
    let fixture = SelectorFixture::new(&["diagnostic-other"]).await;
    let input = create_input("diagnostic-foreign", "subject-diagnostic-foreign");
    let mut foreign = crate::support::prepare_input(&input).expect("synthetic account");
    foreign.account = gateway_core::account::ProviderAccount::new(
        input.account_id.clone(),
        gateway_core::routing::ProviderKind::new("openai").expect("other provider"),
        input.name.clone(),
        Some("subject-diagnostic-foreign".to_owned()),
        "oauth".to_owned(),
        CredentialRevision::new(1).expect("revision"),
        None,
    );
    fixture
        .store
        .create_account(foreign)
        .await
        .expect("foreign account");
    let request = fixture
        .diagnostic_request(input.account_id, BTreeSet::new())
        .await;
    assert!(matches!(
        fixture.selector.select(request).await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .is_empty()
    );
}

#[tokio::test]
async fn fixed_diagnostic_reads_only_the_requested_account_but_normal_listing_still_fails_closed() {
    let fixture = SelectorFixture::new(&["diagnostic-disabled", "diagnostic-other"]).await;
    let required = account_id("diagnostic-disabled");
    fixture
        .store
        .set_enabled(&required, false)
        .await
        .expect("disable");
    let request = fixture
        .diagnostic_request(required.clone(), BTreeSet::new())
        .await;
    fixture.store.fail_provider_listing();
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request(BTreeSet::new()))
            .await,
        Err(GrokSessionSelectorError::Unavailable)
    ));
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .is_empty()
    );
    let selected = fixture.selector.select(request).await.unwrap();
    assert_eq!(selected.account_id(), &required);
    assert!(!fixture.store.account(&required).unwrap().enabled());
}

#[tokio::test]
async fn diagnostic_excluded_required_account_cannot_fall_back_to_enabled_accounts() {
    let fixture = SelectorFixture::new(&["diagnostic-disabled", "diagnostic-other"]).await;
    let required = account_id("diagnostic-disabled");
    fixture
        .store
        .set_enabled(&required, false)
        .await
        .expect("disable");
    let request = fixture
        .diagnostic_request(required.clone(), BTreeSet::from([required]))
        .await;
    assert!(matches!(
        fixture.selector.select(request).await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .is_empty()
    );
}

#[tokio::test]
async fn diagnostic_disabled_required_account_still_requires_a_scheduling_lease() {
    let fixture = SelectorFixture::new(&["diagnostic-disabled", "diagnostic-other"]).await;
    let required = account_id("diagnostic-disabled");
    fixture
        .store
        .set_enabled(&required, false)
        .await
        .expect("disable");
    fixture
        .coordinator
        .denied
        .lock()
        .expect("denied")
        .insert(required.clone());
    let request = fixture
        .diagnostic_request(required.clone(), BTreeSet::new())
        .await;
    assert!(matches!(
        fixture.selector.select(request).await,
        Err(GrokSessionSelectorError::CapacityUnavailable { .. })
    ));
    let requests = fixture.coordinator.requests.lock().expect("leases");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].account_id(), &required);
    assert!(!fixture.store.account(&required).expect("account").enabled());
}

#[tokio::test]
async fn selector_uses_the_account_concurrency_override_for_the_redis_lease() {
    let fixture = SelectorFixture::new(&["concurrency-override"]).await;
    let account = account_id("concurrency-override");
    fixture.store.set_scheduling(
        &account,
        Some(AccountConcurrencyLimit::new(7).expect("concurrency override")),
        AccountWeight::DEFAULT,
    );

    fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("select account");

    let requests = fixture.coordinator.requests.lock().expect("requests");
    assert_eq!(requests[0].max_concurrent().get(), 7);
}

#[tokio::test]
async fn unauthorized_feedback_records_runtime_cooldown_without_persisting_account_state() {
    let fixture = SelectorFixture::new(&["feedback-a", "feedback-b"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::Unauthorized)
        .await;
    assert_eq!(
        fixture
            .store
            .account(&selected)
            .expect("selected")
            .credential_state(),
        CredentialState::Ready
    );
    let other = [account_id("feedback-a"), account_id("feedback-b")]
        .into_iter()
        .find(|id| id != &selected)
        .expect("other account");
    assert_eq!(
        fixture
            .store
            .account(&other)
            .expect("other")
            .credential_state(),
        CredentialState::Ready
    );
    assert!(
        fixture
            .cooldowns
            .cooldown(&selected)
            .is_some_and(|cooldown| cooldown.until() > SystemTime::now())
    );
}

#[tokio::test]
async fn account_scoped_cooldown_survives_credential_rotation() {
    let fixture = SelectorFixture::new(&["revision-fence"]).await;
    let id = account_id("revision-fence");
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(60)),
            },
        )
        .await;

    let current = fixture
        .store
        .load_credential(&id, CredentialRevision::new(1).expect("revision"))
        .await
        .expect("current credential");
    let prepared = GrokCredentialAdmin
        .prepare_rotation(&RotateManagedGrokCredential {
            current,
            secret: provider_xai::GrokOAuthSecret {
                access_token: provider_xai::SecretValue::new("new-access"),
                refresh_token: provider_xai::SecretValue::new("new-refresh"),
                id_token: None,
                scope: provider_xai::OFFICIAL_SCOPES.join(" "),
            },
            verified_account: crate::support::profile("subject-revision-fence"),
        })
        .expect("rotate");
    assert!(matches!(
        fixture
            .store
            .compare_and_swap_credential(prepared.credential)
            .await
            .expect("persist rotation"),
        CredentialCasOutcome::Updated(revision) if revision.get() == 2
    ));

    // 账号级限流冷却跨凭据轮换保留：轮换后仍被冷却排除。
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request(BTreeSet::new()))
            .await,
        Err(GrokSessionSelectorError::AccountCoolingDown { .. })
    ));
    let account = fixture.store.account(&id).expect("rotated account");
    assert_eq!(account.revision().get(), 2);
    assert_eq!(account.credential_state(), CredentialState::Ready);
}

#[tokio::test]
async fn rate_limit_feedback_persists_the_grok2api_cooldown_state() {
    let fixture = SelectorFixture::new(&["rate-limit", "available"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(5)),
            },
        )
        .await;
    let account = fixture.store.account(&selected).expect("account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert!(
        fixture
            .cooldowns
            .cooldown(&selected)
            .is_some_and(|cooldown| cooldown.until() > SystemTime::now())
    );
    let next = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("runtime cooldown should leave the other account available");
    assert_ne!(next.account_id(), &selected);
}

#[tokio::test]
async fn successful_request_clears_the_persisted_cooldown_state() {
    let fixture = SelectorFixture::new(&["cooldown-success"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(5)),
            },
        )
        .await;

    fixture.selector.record_success(&session).await;

    let account = fixture
        .store
        .account(session.account_id())
        .expect("account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
}

#[tokio::test]
async fn payment_required_feedback_writes_short_account_cooldown_without_persisting_exhaustion() {
    let fixture = SelectorFixture::new(&["payment-required", "available"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::PaymentRequired {
                retry_after: Some(Duration::from_secs(5)),
            },
        )
        .await;

    // bare 402 无结构化 quota code：只写短期账号 runtime cooldown，
    // 不持久化 QuotaExhausted（避免长期错误状态）。
    assert_eq!(
        fixture
            .store
            .account(&selected)
            .expect("selected account")
            .credential_state(),
        CredentialState::Ready
    );
    assert!(
        fixture
            .cooldowns
            .cooldown(&selected)
            .is_some_and(|cooldown| cooldown.until() > SystemTime::now())
    );
    let next = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("another account remains available");
    assert_ne!(next.account_id(), &selected);
}

#[tokio::test]
async fn model_quota_feedback_writes_model_scoped_cooldown_without_blocking_other_models() {
    let fixture = SelectorFixture::new(&["model-quota", "available"]).await;
    let failed_model = UpstreamModelId::new("grok-4.5").expect("failed model");
    let session = fixture
        .selector
        .select(fixture.request_for_model(failed_model.as_str(), None))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::ModelQuotaExhausted {
                upstream_model: failed_model.clone(),
                retry_after: None,
            },
        )
        .await;

    let account = fixture.store.account(&selected).expect("selected account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    let minimum_until = SystemTime::now() + Duration::from_secs(9 * 60);
    let scope = ProviderCooldownScope::upstream_model(failed_model);
    // model-scoped cooldown：目标模型被排除，账号级无 cooldown。
    assert!(
        fixture
            .cooldowns
            .scoped_cooldown(&selected, &scope)
            .is_some_and(|cooldown| cooldown.until() > minimum_until)
    );
    assert!(fixture.cooldowns.cooldown(&selected).is_none());
    // 失败模型不可选（ModelCoolingDown 由 model-scoped cooldown 派生）。
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_for_model("grok-4.5", Some(selected.clone())))
            .await,
        Err(GrokSessionSelectorError::ModelCoolingDown {
            retry_after: Some(_)
        })
    ));
    // 另一模型不受 model cooldown 影响：同一账号在 grok-4.6 下仍可选。
    let other_model = fixture
        .selector
        .select(fixture.request_for_model("grok-4.6", Some(selected.clone())))
        .await
        .expect("model-scoped cooldown must not block other models");
    assert_eq!(other_model.account_id(), &selected);
    let available = fixture
        .selector
        .select(fixture.request_for_model("grok-4.5", None))
        .await
        .expect("the other account can still serve the model");
    assert_ne!(available.account_id(), &selected);
    fixture
        .selector
        .record_failure(
            &available,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(1800)),
            },
        )
        .await;
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_for_model("grok-4.5", None))
            .await,
        Err(GrokSessionSelectorError::ModelCoolingDown { .. })
    ));
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_for_model("grok-4.5", Some(available.account_id().clone())))
            .await,
        Err(GrokSessionSelectorError::AccountCoolingDown { .. })
    ));
}

#[tokio::test]
async fn model_access_feedback_reports_model_cooldown_without_blocking_the_account() {
    let fixture = SelectorFixture::new(&["model-access"]).await;
    let model = UpstreamModelId::new("grok-4.5").expect("model");
    let session = fixture
        .selector
        .select(fixture.request_for_model(model.as_str(), None))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::ModelAccessDenied {
                upstream_model: model,
                retry_after: None,
            },
        )
        .await;

    assert_eq!(
        fixture
            .store
            .account(session.account_id())
            .expect("account")
            .credential_state(),
        CredentialState::Ready
    );
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request_for_model("grok-4.5", None))
            .await,
        Err(GrokSessionSelectorError::ModelCoolingDown {
            retry_after: Some(_)
        })
    ));
}

#[tokio::test]
async fn interrupted_stream_feedback_persists_the_grok2api_cooldown_state() {
    let fixture = SelectorFixture::new(&["stream-interrupted"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::StreamInterrupted)
        .await;

    let account = fixture
        .store
        .account(session.account_id())
        .expect("account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert!(
        fixture
            .cooldowns
            .cooldown(session.account_id())
            .is_some_and(|cooldown| cooldown.until() > SystemTime::now())
    );
    let retry_after = match fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
    {
        Err(GrokSessionSelectorError::AccountCoolingDown { retry_after }) => retry_after,
        other => panic!("expected AccountCoolingDown, got {other:?}"),
    };
    let retry_after = retry_after.expect("retry_after");
    assert!(retry_after <= Duration::from_secs(30));
}

#[tokio::test]
async fn quota_feedback_uses_common_quota_exhausted_state() {
    let fixture = SelectorFixture::new(&["quota"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::QuotaExhausted)
        .await;
    assert_eq!(
        fixture
            .store
            .account(session.account_id())
            .expect("account")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
}

#[tokio::test]
async fn quota_feedback_should_follow_the_account_across_a_credential_rotation() {
    let fixture = SelectorFixture::new(&["quota-rotation"]).await;
    let id = account_id("quota-rotation");
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let current = fixture
        .store
        .load_credential(&id, CredentialRevision::new(1).expect("revision"))
        .await
        .expect("current credential");
    let prepared = GrokCredentialAdmin
        .prepare_rotation(&RotateManagedGrokCredential {
            current,
            secret: provider_xai::GrokOAuthSecret {
                access_token: provider_xai::SecretValue::new("new-access"),
                refresh_token: provider_xai::SecretValue::new("new-refresh"),
                id_token: None,
                scope: provider_xai::OFFICIAL_SCOPES.join(" "),
            },
            verified_account: crate::support::profile("subject-quota-rotation"),
        })
        .expect("rotate");
    fixture
        .store
        .compare_and_swap_credential(prepared.credential)
        .await
        .expect("persist rotation");

    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::FreeQuotaExhausted)
        .await;

    assert_eq!(
        fixture
            .store
            .account(&id)
            .expect("account")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
}

#[tokio::test]
async fn ordinary_success_clears_confirmed_exhaustion() {
    let fixture = SelectorFixture::new(&["quota-success"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    fixture
        .selector
        .record_failure(&session, GrokCredentialFailure::FreeQuotaExhausted)
        .await;
    fixture.selector.record_success(&session).await;

    assert_eq!(
        fixture
            .store
            .account(session.account_id())
            .expect("account")
            .quota()
            .access(),
        QuotaAccessState::Allowed
    );
}

#[tokio::test]
async fn excluded_account_is_never_selected_again() {
    let fixture = SelectorFixture::new(&["excluded"]).await;
    let excluded = BTreeSet::from([account_id("excluded")]);
    assert!(matches!(
        fixture.selector.select(fixture.request(excluded)).await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
}

#[tokio::test]
async fn capacity_denial_returns_minimum_retry_without_upstream_send() {
    let fixture = SelectorFixture::new(&["denied-a", "denied-b"]).await;
    fixture
        .coordinator
        .denied
        .lock()
        .expect("denied")
        .extend([account_id("denied-a"), account_id("denied-b")]);
    assert!(matches!(
        fixture
            .selector
            .select(fixture.request(BTreeSet::new()))
            .await,
        Err(GrokSessionSelectorError::CapacityUnavailable {
            retry_after: Some(value)
        }) if value == Duration::from_millis(25)
    ));
}

#[tokio::test]
async fn smart_strategy_prefers_lower_in_flight_account() {
    let fixture = SelectorFixture::new(&["busy", "idle"]).await;
    fixture
        .coordinator
        .signals
        .lock()
        .expect("signals")
        .get_mut(&account_id("busy"))
        .expect("busy signal")
        .in_flight = 1;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    assert_eq!(session.account_id(), &account_id("idle"));
}

#[tokio::test]
async fn stale_catalog_revision_does_not_block_transparent_request() {
    let fixture = SelectorFixture::new(&["catalog-stale"]).await;
    let id = account_id("catalog-stale");
    let current = fixture
        .store
        .load_credential(&id, CredentialRevision::new(1).expect("revision"))
        .await
        .expect("current credential");
    let prepared = GrokCredentialAdmin
        .prepare_rotation(&RotateManagedGrokCredential {
            current,
            secret: provider_xai::GrokOAuthSecret {
                access_token: provider_xai::SecretValue::new("new-access"),
                refresh_token: provider_xai::SecretValue::new("new-refresh"),
                id_token: None,
                scope: provider_xai::OFFICIAL_SCOPES.join(" "),
            },
            verified_account: crate::support::profile("subject-catalog-stale"),
        })
        .expect("rotate");
    assert!(matches!(
        fixture
            .store
            .compare_and_swap_credential(prepared.credential)
            .await
            .expect("persist rotation"),
        CredentialCasOutcome::Updated(revision) if revision.get() == 2
    ));
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("stale auxiliary catalog must not block selection");
    assert_eq!(session.account_id(), &id);
}

#[tokio::test]
async fn explicit_catalog_non_membership_excludes_only_unsupported_account() {
    let fixture = SelectorFixture::new(&["aaa-unsupported", "zzz-supported"]).await;
    let supported_id = account_id("zzz-supported");
    let supported = fixture
        .store
        .account(&supported_id)
        .expect("supported account");
    fixture
        .store
        .update_account(ProviderAccountUpdate {
            account_id: supported_id.clone(),
            name: supported.name().to_owned(),
            email: supported.email().map(str::to_owned),
            plan_type: Some("premium".to_owned()),
        })
        .await
        .expect("move supported account to another plan");
    let unsupported = fixture
        .store
        .account(&account_id("aaa-unsupported"))
        .expect("unsupported account");
    let supported = fixture
        .store
        .account(&supported_id)
        .expect("supported account");
    fixture
        .cache
        .replace(GrokPlanCatalog::new(
            GrokCatalogScope::for_account(&unsupported).expect("catalog scope"),
            Utc::now(),
            GrokCredentialCatalogSeed::new(["grok-other"], None).expect("catalog"),
        ))
        .await
        .expect("replace catalog");
    fixture
        .cache
        .replace(GrokPlanCatalog::new(
            GrokCatalogScope::for_account(&supported).expect("catalog scope"),
            Utc::now(),
            GrokCredentialCatalogSeed::new(["grok-4.5"], None).expect("catalog"),
        ))
        .await
        .expect("cache supported plan");

    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("supported account");

    assert_eq!(session.account_id(), &account_id("zzz-supported"));
}

#[tokio::test]
async fn smart_strategy_uses_fresh_provider_quota_after_load_ties() {
    let fixture = SelectorFixture::new(&["aaa-low-quota", "zzz-high-quota"]).await;
    fixture
        .seed_quota(&account_id("aaa-low-quota"), 90.0, Duration::from_secs(600))
        .await;
    fixture
        .seed_quota(
            &account_id("zzz-high-quota"),
            10.0,
            Duration::from_secs(600),
        )
        .await;

    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("quota-ranked account");

    assert_eq!(session.account_id(), &account_id("zzz-high-quota"));
}

#[tokio::test]
async fn smart_strategy_uses_common_account_health_feedback() {
    let fixture = SelectorFixture::new(&["aaa-unhealthy", "zzz-healthy"]).await;
    let provider = gateway_core::routing::ProviderKind::new("xai").expect("provider");
    let unhealthy = account_id("aaa-unhealthy");
    for _ in 0..4 {
        fixture.feedback.report(
            &provider,
            &unhealthy,
            AccountAttemptFeedback::Failed {
                first_output_ms: None,
            },
        );
    }

    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("healthy account");

    assert_eq!(session.account_id(), &account_id("zzz-healthy"));
}

#[tokio::test]
async fn smart_strategy_never_reuses_quota_projection_after_credential_rotation() {
    let fixture = SelectorFixture::new(&["aaa-stale-high", "zzz-current-known"]).await;
    let stale = account_id("aaa-stale-high");
    fixture
        .seed_quota(&stale, 5.0, Duration::from_secs(600))
        .await;
    fixture
        .seed_quota(
            // 剩余 75% 低于旧观测的 95%，但高于观测失效后的未知额度中性值。
            &account_id("zzz-current-known"),
            25.0,
            Duration::from_secs(600),
        )
        .await;
    let first = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("initial quota-ranked account");
    assert_eq!(first.account_id(), &stale);
    drop(first);

    let current = fixture
        .store
        .load_credential(&stale, CredentialRevision::new(1).expect("revision"))
        .await
        .expect("current credential");
    let prepared = GrokCredentialAdmin
        .prepare_rotation(&RotateManagedGrokCredential {
            current,
            secret: provider_xai::GrokOAuthSecret {
                access_token: provider_xai::SecretValue::new("rotated-access"),
                refresh_token: provider_xai::SecretValue::new("rotated-refresh"),
                id_token: None,
                scope: provider_xai::OFFICIAL_SCOPES.join(" "),
            },
            verified_account: crate::support::profile("subject-aaa-stale-high"),
        })
        .expect("rotate");
    let outcome = fixture
        .store
        .compare_and_swap_credential(prepared.credential)
        .await
        .expect("persist rotation");
    assert!(matches!(outcome, CredentialCasOutcome::Updated(revision) if revision.get() == 2));

    let selected = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("current quota-ranked account");

    assert_eq!(selected.account_id(), &account_id("zzz-current-known"));
}

#[tokio::test]
async fn quota_reset_strategy_uses_provider_reported_earliest_reset() {
    let fixture = SelectorFixture::new(&["aaa-later-reset", "zzz-earlier-reset"]).await;
    fixture
        .seed_quota(
            &account_id("aaa-later-reset"),
            10.0,
            Duration::from_secs(1_200),
        )
        .await;
    fixture
        .seed_quota(
            &account_id("zzz-earlier-reset"),
            90.0,
            Duration::from_secs(600),
        )
        .await;
    let request =
        fixture.request_with_policy(BTreeSet::new(), None, RotationStrategy::QuotaResetPriority);

    let session = fixture
        .selector
        .select(request)
        .await
        .expect("reset-ranked account");

    assert_eq!(session.account_id(), &account_id("zzz-earlier-reset"));
}

#[tokio::test]
async fn deleting_account_clears_all_account_and_model_scoped_cooldowns() {
    // 删除账号后其 account/model scoped cooldown key 全部清除。
    let fixture = SelectorFixture::new(&["clear-cooldowns", "available"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    let model = UpstreamModelId::new("grok-4.5").expect("model");
    // 写 account cooldown + model scoped cooldown。
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(60)),
            },
        )
        .await;
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::ModelQuotaExhausted {
                upstream_model: model.clone(),
                retry_after: Some(Duration::from_secs(3600)),
            },
        )
        .await;
    assert!(fixture.cooldowns.cooldown(&selected).is_some());
    assert!(
        fixture
            .cooldowns
            .scoped_cooldown(
                &selected,
                &ProviderCooldownScope::upstream_model(model.clone())
            )
            .is_some()
    );

    // 删除账号（clear_all 清全部）。
    fixture
        .cooldowns
        .clear_all(&selected)
        .await
        .expect("clear all cooldowns");
    assert!(fixture.cooldowns.cooldown(&selected).is_none());
    assert!(
        fixture
            .cooldowns
            .scoped_cooldown(
                &selected,
                &ProviderCooldownScope::upstream_model(model.clone())
            )
            .is_none()
    );
}

#[tokio::test]
async fn bare_402_cooldown_expires_and_account_recovers_without_persisted_exhaustion() {
    // bare 402 只写短期 account cooldown，不持久化
    // QuotaExhausted；退避到期后账号自动恢复可选。
    let fixture = SelectorFixture::new(&["payment-recover", "available"]).await;
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("session");
    let selected = session.account_id().clone();
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::PaymentRequired {
                retry_after: Some(Duration::from_secs(1)),
            },
        )
        .await;

    // 退避活跃期间该账号被排除，另一账号可选。
    assert_eq!(
        fixture
            .store
            .account(&selected)
            .expect("account")
            .credential_state(),
        CredentialState::Ready,
        "bare 402 must not persist QuotaExhausted"
    );
    let next = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("another account available during cooldown");
    assert_ne!(next.account_id(), &selected);

    // 等短 cooldown 到期。
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let recovered = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .expect("account recovers after cooldown expiry");
    assert_eq!(recovered.account_id(), &selected);
}

#[tokio::test]
async fn catalog_rejects_unlisted_models_but_does_not_share_unknown_plan_entitlements() {
    let fixture = SelectorFixture::new(&["catalog-account"]).await;
    let id = account_id("catalog-account");
    let account = fixture.store.account(&id).unwrap();
    let seed = GrokCredentialCatalogSeed::new(["grok-4.5"], None).unwrap();
    fixture
        .cache
        .replace(GrokPlanCatalog::new(
            GrokCatalogScope::for_account(&account).unwrap(),
            Utc::now(),
            seed.clone(),
        ))
        .await
        .unwrap();
    let request = || {
        fixture.request_for_model_with_policy(
            "grok-unlisted",
            BTreeSet::new(),
            None,
            RotationStrategy::Smart,
        )
    };
    assert!(matches!(
        fixture.selector.select(request()).await,
        Err(GrokSessionSelectorError::NoEligibleSession)
    ));
    assert!(fixture.coordinator.requests.lock().unwrap().is_empty());
    fixture
        .store
        .update_account(ProviderAccountUpdate {
            account_id: id.clone(),
            name: account.name().to_owned(),
            email: account.email().map(str::to_owned),
            plan_type: None,
        })
        .await
        .unwrap();
    let account = fixture.store.account(&id).unwrap();
    fixture
        .cache
        .replace(GrokPlanCatalog::new(
            GrokCatalogScope::for_account(&account).unwrap(),
            Utc::now(),
            seed,
        ))
        .await
        .unwrap();
    let session = fixture.selector.select(request()).await.unwrap();
    assert_eq!(session.account_id(), &id);
}

fn queue_request(fixture: &SelectorFixture, timeout: Duration) -> GrokSessionSelection {
    let request = fixture.request(BTreeSet::new());
    GrokSessionSelection::new(
        request.upstream_model().clone(),
        BTreeSet::new(),
        None,
        request
            .account_selection_policy()
            .with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
                max_waiting: 1,
                timeout,
            })
            .with_smart_scheduling(
                gateway_core::account::scheduling::SmartSchedulingConfig::new(
                    [1.0, 0.8, 1.0, 0.5, 1.0, 1.0],
                    false,
                )
                .unwrap(),
            ),
        request.deadline(),
        request.account_scope().clone(),
        request.client_api_key_id().clone(),
    )
}

#[tokio::test]
async fn smart_queue_weight_changes_the_selected_wait_queue_and_respects_required_account() {
    use futures::FutureExt;
    for queue_weight in [0.0, 0.2] {
        let fixture = SelectorFixture::new(&["healthy", "unhealthy"]).await;
        let healthy = account_id("healthy");
        for signal in fixture.coordinator.signals.lock().unwrap().values_mut() {
            signal.in_flight = 2;
        }
        for _ in 0..4 {
            fixture.feedback.report(
                &gateway_core::routing::ProviderKind::new("xai").unwrap(),
                &account_id("unhealthy"),
                AccountAttemptFeedback::Failed {
                    first_output_ms: None,
                },
            );
        }
        let make_request = |required| {
            let request = fixture.request(BTreeSet::new());
            GrokSessionSelection::new(
                request.upstream_model().clone(),
                BTreeSet::new(),
                required,
                request
                    .account_selection_policy()
                    .with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
                        max_waiting: 2,
                        timeout: Duration::from_secs(2),
                    })
                    .with_smart_scheduling(
                        gateway_core::account::scheduling::SmartSchedulingConfig::new(
                            [0.0, 0.0, 1.0, 0.0, 0.0, queue_weight],
                            false,
                        )
                        .unwrap(),
                    ),
                request.deadline(),
                request.account_scope().clone(),
                request.client_api_key_id().clone(),
            )
        };
        let mut head = fixture.selector.select(make_request(Some(healthy.clone())));
        assert!(head.as_mut().now_or_never().is_none());
        let mut next = fixture.selector.select(make_request(None));
        assert!(next.as_mut().now_or_never().is_none());
        let mut probe = fixture.selector.select(make_request(Some(healthy.clone())));
        match probe.as_mut().now_or_never() {
            Some(Err(GrokSessionSelectorError::QueueRejected(
                gateway_core::concurrency::QueueRejection::Full,
            ))) => assert!(queue_weight > 0.0),
            None => assert_eq!(queue_weight, 0.0),
            other => panic!("unexpected queue probe: {other:?}"),
        }
        drop(probe);
        // 其他账号先空闲不能解除 required account 限制
        fixture
            .coordinator
            .signals
            .lock()
            .unwrap()
            .get_mut(&account_id("unhealthy"))
            .unwrap()
            .in_flight = 0;
        // 普通请求即使排在固定账号请求之后，也能在晋升前取得其他账号的空位
        assert_eq!(next.await.unwrap().account_id(), &account_id("unhealthy"));
        assert!(head.as_mut().now_or_never().is_none());
        fixture
            .coordinator
            .signals
            .lock()
            .unwrap()
            .get_mut(&healthy)
            .unwrap()
            .in_flight = 0;
        assert_eq!(head.await.unwrap().account_id(), &healthy);
    }
}

#[tokio::test]
async fn saturated_account_snapshot_queues_and_rechecks_live_capacity() {
    use futures::FutureExt;
    let fixture = SelectorFixture::new(&["queue"]).await;
    let id = account_id("queue");
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .in_flight = 2;
    let mut first = fixture
        .selector
        .select(queue_request(&fixture, Duration::from_secs(2)));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(
        fixture.coordinator.requests.lock().unwrap().is_empty(),
        "a full snapshot must wait before attempting a lease"
    );
    let rejected = fixture
        .selector
        .select(queue_request(&fixture, Duration::from_secs(2)))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        rejected,
        GrokSessionSelectorError::QueueRejected(gateway_core::concurrency::QueueRejection::Full)
    ));
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .in_flight = 0;
    let selected = first.await.unwrap();
    assert_eq!(selected.account_id(), &id);
}

fn interval_request(
    fixture: &SelectorFixture,
    max_waiting: u32,
    timeout: Duration,
) -> GrokSessionSelection {
    let base = fixture.request(BTreeSet::new());
    GrokSessionSelection::new(
        base.upstream_model().clone(),
        BTreeSet::new(),
        None,
        AccountSelectionPolicy::new(
            RotationStrategy::Sticky,
            std::num::NonZeroU32::new(30).unwrap(),
            Duration::from_millis(50),
        )
        .with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
            max_waiting,
            timeout,
        }),
        base.deadline(),
        base.account_scope().clone(),
        base.client_api_key_id().clone(),
    )
}

#[tokio::test]
async fn request_interval_waits_with_spare_capacity_before_acquiring_a_lease() {
    let fixture = SelectorFixture::new(&["interval"]).await;
    let id = account_id("interval");
    let started = SystemTime::now();
    {
        let mut signals = fixture.coordinator.signals.lock().unwrap();
        let signal = signals.get_mut(&id).unwrap();
        signal.in_flight = 1;
        signal.last_started_at = Some(started);
    }
    let mut pending =
        fixture
            .selector
            .select(interval_request(&fixture, 10, Duration::from_secs(2)));
    assert!(futures::poll!(&mut pending).is_pending());
    assert!(fixture.coordinator.requests.lock().unwrap().is_empty());
    assert_eq!(pending.await.unwrap().account_id(), &id);
    assert!(started.elapsed().unwrap() >= Duration::from_millis(50));
    assert_eq!(fixture.coordinator.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn request_interval_respects_opt_out_queue_full_cancel_timeout_and_releases_position() {
    let fixture = SelectorFixture::new(&["interval"]).await;
    let id = account_id("interval");
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .last_started_at = Some(SystemTime::now() + Duration::from_secs(10));
    assert!(matches!(
        fixture
            .selector
            .select(interval_request(&fixture, 0, Duration::from_secs(2)))
            .await,
        Err(GrokSessionSelectorError::CapacityUnavailable { .. })
    ));
    let cancelled = CancellationToken::new();
    let mut pending = fixture.selector.select(
        interval_request(&fixture, 1, Duration::from_secs(2)).with_cancellation(cancelled.clone()),
    );
    assert!(futures::poll!(&mut pending).is_pending());
    assert!(matches!(
        fixture
            .selector
            .select(interval_request(&fixture, 1, Duration::from_secs(2)))
            .await,
        Err(GrokSessionSelectorError::QueueRejected(
            gateway_core::concurrency::QueueRejection::Full
        ))
    ));
    cancelled.cancel();
    assert!(matches!(
        futures::poll!(&mut pending),
        std::task::Poll::Ready(Err(GrokSessionSelectorError::Cancelled))
    ));
    assert!(matches!(
        fixture
            .selector
            .select(interval_request(&fixture, 1, Duration::from_millis(20)))
            .await,
        Err(GrokSessionSelectorError::QueueRejected(
            gateway_core::concurrency::QueueRejection::Timeout
        ))
    ));
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .last_started_at = None;
    assert_eq!(
        fixture
            .selector
            .select(interval_request(&fixture, 1, Duration::from_secs(2)))
            .await
            .unwrap()
            .account_id(),
        &id
    );
}

#[tokio::test]
async fn request_interval_serializes_a_burst_and_respects_atomic_lease_races() {
    let fixture = SelectorFixture::new(&["interval"]).await;
    let id = account_id("interval");
    fixture
        .coordinator
        .enforce_interval
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let runs = (0..5).map(|_| async {
        let session = fixture
            .selector
            .select(interval_request(&fixture, 10, Duration::from_secs(3)))
            .await
            .unwrap();
        let started = fixture.coordinator.signals.lock().unwrap()[&id]
            .last_started_at
            .unwrap();
        (session, started)
    });
    let mut held = futures::future::join_all(runs).await;
    held.sort_by_key(|(_, started)| *started);
    for pair in held.windows(2) {
        assert!(pair[1].1.duration_since(pair[0].1).unwrap() >= Duration::from_millis(50));
    }
    drop(held);
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .last_started_at = None;
    fixture
        .coordinator
        .denied
        .lock()
        .unwrap()
        .insert(id.clone());
    // 原子准入竞争后，只剩比轮询周期短的等待预算。
    let mut pending =
        fixture
            .selector
            .select(interval_request(&fixture, 10, Duration::from_millis(80)));
    assert!(futures::poll!(&mut pending).is_pending());
    fixture.coordinator.denied.lock().unwrap().clear();
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .last_started_at = Some(SystemTime::now());
    assert_eq!(pending.await.unwrap().account_id(), &id);
}

#[tokio::test]
async fn request_interval_queue_failure_switch_preserves_fixed_owner() {
    let fixture = SelectorFixture::new(&["first", "spare"]).await;
    let first = account_id("first");
    let spare = account_id("spare");
    for (enabled, pinned) in [(true, false), (true, true), (false, false)] {
        let base = interval_request(&fixture, 1, Duration::from_millis(20));
        let req = GrokSessionSelection::new(
            base.upstream_model().clone(),
            BTreeSet::new(),
            pinned.then_some(first.clone()),
            base.account_selection_policy()
                .with_switch_account_on_queue_failure(enabled),
            base.deadline(),
            base.account_scope().clone(),
            base.client_api_key_id().clone(),
        );
        for signal in fixture.coordinator.signals.lock().unwrap().values_mut() {
            signal.last_started_at = Some(SystemTime::now() + Duration::from_secs(10));
        }
        let mut pending = fixture.selector.select(req);
        assert!(futures::poll!(&mut pending).is_pending());
        fixture
            .coordinator
            .signals
            .lock()
            .unwrap()
            .get_mut(&spare)
            .unwrap()
            .last_started_at = None;
        if enabled && !pinned {
            assert_eq!(pending.await.unwrap().account_id(), &spare);
        } else {
            assert!(matches!(
                pending.await,
                Err(GrokSessionSelectorError::QueueRejected(
                    gateway_core::concurrency::QueueRejection::Timeout
                ))
            ));
        }
    }
}

#[tokio::test]
async fn request_interval_spillover_keeps_only_the_preferred_primary_binding() {
    use gateway_core::account::AccountAffinity;
    for mode in [AccountAffinity::Strict, AccountAffinity::Preferred] {
        let fixture = SelectorFixture::new(&["first", "spare"]).await;
        let primary = fixture
            .selector
            .select(affinity_request(&fixture, mode, false))
            .await
            .unwrap();
        let primary_id = primary.account_id().clone();
        fixture
            .coordinator
            .signals
            .lock()
            .unwrap()
            .get_mut(&primary_id)
            .unwrap()
            .last_started_at = Some(SystemTime::now() + Duration::from_secs(10));
        let affinity = affinity_request(&fixture, mode, true);
        let base = interval_request(&fixture, 10, Duration::from_secs(2));
        let request = GrokSessionSelection::new(
            base.upstream_model().clone(),
            BTreeSet::new(),
            None,
            base.account_selection_policy().with_account_affinity(mode),
            base.deadline(),
            base.account_scope().clone(),
            base.client_api_key_id().clone(),
        )
        .with_affinity(affinity.affinity().cloned());
        let spillover = fixture.selector.select(request).await.unwrap();
        assert_ne!(spillover.account_id(), &primary_id);
        let binding = fixture.affinity.bindings.lock().unwrap();
        assert_eq!(
            binding.values().next().unwrap().0.account_id(),
            if mode == AccountAffinity::Preferred {
                &primary_id
            } else {
                spillover.account_id()
            }
        );
    }
}

#[tokio::test]
async fn account_queue_timeout_reselects_only_if_enabled_and_not_pinned() {
    use futures::FutureExt;
    let fixture = SelectorFixture::new(&["first", "spare"]).await;
    let first = account_id("first");
    let spare = account_id("spare");
    for (enabled, pinned) in [(true, false), (true, true), (false, false)] {
        let base = queue_request(&fixture, Duration::from_millis(30));
        let req = GrokSessionSelection::new(
            base.upstream_model().clone(),
            BTreeSet::new(),
            pinned.then_some(first.clone()),
            base.account_selection_policy()
                .with_switch_account_on_queue_failure(enabled),
            base.deadline(),
            base.account_scope().clone(),
            base.client_api_key_id().clone(),
        );
        for signal in fixture.coordinator.signals.lock().unwrap().values_mut() {
            signal.in_flight = 2;
        }
        let mut pending = fixture.selector.select(req);
        assert!(pending.as_mut().now_or_never().is_none());
        fixture
            .coordinator
            .signals
            .lock()
            .unwrap()
            .get_mut(&spare)
            .unwrap()
            .in_flight = 0;
        if enabled && !pinned {
            assert_eq!(pending.await.unwrap().account_id(), &spare);
        } else {
            assert!(matches!(
                pending.await,
                Err(GrokSessionSelectorError::QueueRejected(
                    gateway_core::concurrency::QueueRejection::Timeout
                ))
            ));
        }
    }
}

#[tokio::test]
async fn account_queue_cancel_reclaims_capacity_and_does_not_wait_for_upstream_cooldown() {
    use futures::FutureExt;
    let fixture = SelectorFixture::new(&["queue-cancel"]).await;
    let id = account_id("queue-cancel");
    let session = fixture
        .selector
        .select(fixture.request(BTreeSet::new()))
        .await
        .unwrap();
    fixture
        .coordinator
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .in_flight = 2;
    let mut pending = fixture
        .selector
        .select(queue_request(&fixture, Duration::from_secs(2)));
    assert!(pending.as_mut().now_or_never().is_none());
    drop(pending);
    let timeout = fixture
        .selector
        .select(queue_request(&fixture, Duration::from_millis(20)))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        timeout,
        GrokSessionSelectorError::QueueRejected(gateway_core::concurrency::QueueRejection::Timeout)
    ));
    fixture
        .selector
        .record_failure(
            &session,
            GrokCredentialFailure::RateLimited {
                retry_after: Some(Duration::from_secs(60)),
            },
        )
        .await;
    let error = fixture
        .selector
        .select(queue_request(&fixture, Duration::from_secs(2)))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        error,
        GrokSessionSelectorError::AccountCoolingDown { .. }
    ));
}

#[tokio::test]
async fn model_access_excludes_a_required_xai_account_before_acquiring_a_lease() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    let fixture = SelectorFixture::new(&["model-restricted", "model-allowed"]).await;
    let restricted = account_id("model-restricted");
    let allowed = account_id("model-allowed");
    let provider = gateway_core::routing::ProviderKind::new("xai").expect("provider");
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
            (
                restricted.clone(),
                RuntimeAccount::new(provider.clone(), BTreeSet::new()).with_model_access(
                    AccountModelAccess::new(
                        AccountModelAccessMode::Denylist,
                        vec!["grok-4.5".to_owned()],
                    )
                    .expect("policy"),
                ),
            ),
            (
                allowed.clone(),
                RuntimeAccount::new(provider, BTreeSet::new()),
            ),
        ]))),
        ClientRoutingScope::all_accounts(),
    ));
    for (required, succeeds) in [(Some(restricted), false), (None, true)] {
        let request = GrokSessionSelection::new(
            UpstreamModelId::new("grok-4.5").expect("model"),
            BTreeSet::new(),
            required,
            AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                std::num::NonZeroU32::new(2).expect("limit"),
                Duration::ZERO,
            )
            .with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
                max_waiting: 1,
                timeout: Duration::from_secs(2),
            }),
            SystemTime::now() + Duration::from_secs(30),
            Arc::clone(&scope),
            ClientApiKeyId::new("key_xai_selector").expect("key"),
        );
        use futures::FutureExt;
        if succeeds {
            fixture
                .coordinator
                .denied
                .lock()
                .unwrap()
                .insert(allowed.clone());
        }
        let mut pending = fixture.selector.select(request);
        if succeeds {
            assert!(pending.as_mut().now_or_never().is_none());
            fixture.coordinator.denied.lock().unwrap().clear();
        }
        let result = pending.await;
        if succeeds {
            assert_eq!(
                result.expect("select allowed account").account_id(),
                &allowed
            );
        } else {
            assert!(matches!(
                result,
                Err(GrokSessionSelectorError::NoEligibleSession)
            ));
        }
    }
    assert!(
        fixture
            .coordinator
            .requests
            .lock()
            .expect("leases")
            .iter()
            .all(|lease| lease.account_id() == &allowed)
    );
}

fn affinity_request(
    fixture: &SelectorFixture,
    mode: gateway_core::account::AccountAffinity,
    queue: bool,
) -> GrokSessionSelection {
    affinity_request_with_migration(fixture, mode, queue, true, Some("same-session"))
}

fn affinity_request_with_migration(
    fixture: &SelectorFixture,
    mode: gateway_core::account::AccountAffinity,
    queue: bool,
    migrate: bool,
    session: Option<&str>,
) -> GrokSessionSelection {
    use gateway_core::operation::{GenerateRequest, ProtocolPayload};
    let request = fixture.request(BTreeSet::new());
    let mut body = serde_json::json!({"model":"grok-4.5", "input":"hello"});
    if let Some(session) = session {
        body["prompt_cache_key"] = serde_json::json!(session);
    }
    let generate = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            gateway_protocol::openai::OPENAI_PROTOCOL,
            body.as_object().unwrap().clone(),
        )
        .unwrap(),
    );
    let encoded = provider_xai::GrokResponsesRequest::encode(
        &generate,
        "grok-4.5",
        request.client_api_key_id(),
    )
    .unwrap();
    GrokSessionSelection::new(
        request.upstream_model().clone(),
        BTreeSet::new(),
        None,
        request
            .account_selection_policy()
            .with_account_affinity(mode)
            .with_migrate_session_on_account_loss(migrate)
            .with_session_affinity_ttl(Duration::from_secs(7200))
            .with_queue(gateway_core::concurrency::ConcurrencyQueuePolicy {
                max_waiting: u32::from(queue),
                timeout: Duration::from_millis(20),
            }),
        SystemTime::now() + Duration::from_secs(2),
        request.account_scope().clone(),
        request.client_api_key_id().clone(),
    )
    .with_affinity(encoded.affinity().cloned())
}

#[tokio::test]
async fn round_robin_only_advances_for_a_new_assignment() {
    use gateway_core::account::AccountAffinity;

    let fixture = SelectorFixture::new(&["a", "b"]).await;
    let select = |session| {
        let request =
            fixture.request_with_policy(BTreeSet::new(), None, RotationStrategy::RoundRobin);
        let identity = affinity_request_with_migration(
            &fixture,
            AccountAffinity::Strict,
            false,
            true,
            Some(session),
        );
        fixture
            .selector
            .select(request.with_affinity(identity.affinity().cloned()))
    };
    let first = select("session-1").await.unwrap();
    let repeat = select("session-1").await.unwrap();
    assert_eq!(repeat.account_id(), first.account_id());
    let next = select("session-2").await.unwrap();
    assert_ne!(next.account_id(), first.account_id());
    let select_unbound = |required| {
        fixture.selector.select(fixture.request_with_policy(
            BTreeSet::new(),
            required,
            RotationStrategy::RoundRobin,
        ))
    };
    let pinned = select_unbound(Some(next.account_id().clone()))
        .await
        .unwrap();
    assert_eq!(pinned.account_id(), next.account_id());
    fixture
        .affinity
        .reject_next_claim
        .store(true, Ordering::SeqCst);
    let unbound = select_unbound(None).await.unwrap();
    assert_eq!(unbound.account_id(), first.account_id());
    let other = select_unbound(None).await.unwrap();
    assert_eq!(other.account_id(), next.account_id());
}

#[tokio::test]
async fn preferred_affinity_keeps_primary_binding_during_temporary_capacity_spillover() {
    use gateway_core::account::AccountAffinity;
    let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
    let primary = fixture
        .selector
        .select(affinity_request(
            &fixture,
            AccountAffinity::Preferred,
            false,
        ))
        .await
        .unwrap();
    let primary_id = primary.account_id().clone();
    fixture
        .coordinator
        .denied
        .lock()
        .unwrap()
        .insert(primary_id.clone());
    let overflow = fixture
        .selector
        .select(affinity_request(
            &fixture,
            AccountAffinity::Preferred,
            false,
        ))
        .await
        .unwrap();
    assert_ne!(overflow.account_id(), &primary_id);
    {
        let bindings = fixture.affinity.bindings.lock().unwrap();
        let (binding, ttl) = bindings.values().next().unwrap();
        assert_eq!(binding.account_id(), &primary_id);
        assert_eq!(*ttl, Duration::from_secs(7200));
    }
    fixture.coordinator.denied.lock().unwrap().clear();
    let recovered = fixture
        .selector
        .select(affinity_request(
            &fixture,
            AccountAffinity::Preferred,
            false,
        ))
        .await
        .unwrap();
    assert_eq!(recovered.account_id(), &primary_id);
}

#[tokio::test]
async fn strict_affinity_waits_for_busy_primary_instead_of_using_a_free_account() {
    use gateway_core::account::AccountAffinity;
    let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
    let primary = fixture
        .selector
        .select(affinity_request(&fixture, AccountAffinity::Strict, true))
        .await
        .unwrap();
    fixture
        .coordinator
        .denied
        .lock()
        .unwrap()
        .insert(primary.account_id().clone());
    let error = fixture
        .selector
        .select(affinity_request(&fixture, AccountAffinity::Strict, true))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        error,
        GrokSessionSelectorError::QueueRejected(gateway_core::concurrency::QueueRejection::Timeout)
    ));
    assert_eq!(
        fixture
            .affinity
            .claims
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn strict_affinity_without_queue_rebinds_when_primary_is_busy() {
    use gateway_core::account::AccountAffinity;
    let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
    let first = fixture
        .selector
        .select(affinity_request(&fixture, AccountAffinity::Strict, false))
        .await
        .unwrap();
    fixture
        .coordinator
        .denied
        .lock()
        .unwrap()
        .insert(first.account_id().clone());
    let next = fixture
        .selector
        .select(affinity_request(&fixture, AccountAffinity::Strict, false))
        .await
        .unwrap();
    assert_ne!(first.account_id(), next.account_id());
    assert_eq!(
        fixture
            .affinity
            .bindings
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .0
            .account_id(),
        next.account_id()
    );
}

#[tokio::test]
async fn matching_opening_messages_do_not_prevent_reselection_after_account_loss() {
    use gateway_core::account::AccountAffinity::{Preferred, Strict};

    for mode in [Preferred, Strict] {
        let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
        let select = || {
            fixture.selector.select(affinity_request_with_migration(
                &fixture, mode, false, false, None,
            ))
        };
        let first = select().await.unwrap();
        let primary = first.account_id().clone();
        drop(first);
        assert_eq!(fixture.affinity.bindings.lock().unwrap().len(), 1);
        fixture.store.set_enabled(&primary, false).await.unwrap();
        let next = select().await.unwrap();
        let spare = next.account_id().clone();
        assert_ne!(spare, primary);
        drop(next);
        fixture.store.set_enabled(&primary, true).await.unwrap();
        assert_eq!(select().await.unwrap().account_id(), &spare);
    }
}

#[tokio::test]
async fn unavailable_primary_migrates_binding_and_conflicted_claim_retries() {
    use gateway_core::account::AccountAffinity;
    let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
    let first = fixture
        .selector
        .select(affinity_request(
            &fixture,
            AccountAffinity::Preferred,
            false,
        ))
        .await
        .unwrap();
    fixture
        .store
        .set_enabled(first.account_id(), false)
        .await
        .unwrap();
    let protected = affinity_request_with_migration(
        &fixture,
        AccountAffinity::Preferred,
        false,
        false,
        Some("same-session"),
    );
    assert!(matches!(
        fixture.selector.select(protected).await,
        Err(GrokSessionSelectorError::SessionMigrationBlocked)
    ));
    fixture
        .affinity
        .reject_next_claim
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let next = fixture
        .selector
        .select(affinity_request(
            &fixture,
            AccountAffinity::Preferred,
            false,
        ))
        .await
        .unwrap();
    assert_ne!(first.account_id(), next.account_id());
    assert_eq!(
        fixture
            .affinity
            .bindings
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .0
            .account_id(),
        next.account_id()
    );
    assert_eq!(
        fixture
            .affinity
            .claims
            .load(std::sync::atomic::Ordering::SeqCst),
        3
    );
}

#[tokio::test]
async fn spillover_clears_tracing_for_explicit_sessions_and_content_preferences() {
    assert_spillover(true).await;
    assert_spillover(false).await;
}

async fn assert_spillover(explicit: bool) {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use futures::StreamExt;
    use provider_xai::{
        GrokInferenceRequest, GrokInferenceResponse, GrokInferenceTransport,
        GrokInferenceTransportFuture,
    };
    use serde_json::json;
    #[derive(Default)]
    struct Transport(Mutex<Vec<GrokInferenceRequest>>);
    impl GrokInferenceTransport for Transport {
        fn execute(&self, request: GrokInferenceRequest) -> GrokInferenceTransportFuture<'_> {
            self.0.lock().unwrap().push(request);
            Box::pin(async {
                const RESPONSE: &[u8] = concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_affinity\",\"model\":\"grok-4.5\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_affinity\",\"model\":\"grok-4.5\",\"status\":\"completed\",\"output\":[]}}\n\n",
                ).as_bytes();
                Ok(GrokInferenceResponse::new(
                    Box::pin(futures::stream::iter([Ok(bytes::Bytes::from_static(
                        RESPONSE,
                    ))])),
                    gateway_core::event::UpstreamHttpVersion::Http2,
                    200,
                    None,
                ))
            })
        }
    }
    let fixture = SelectorFixture::new(&["affinity-a", "affinity-b"]).await;
    let scope = fixture.request(BTreeSet::new()).account_scope().clone();
    let transport = Arc::new(Transport::default());
    let provider = provider_xai::GrokBuildProvider::new(
        Arc::new(fixture.selector),
        transport.clone(),
        Arc::new(crate::support::grok_catalog_service(
            GrokCredentialRepository::new(fixture.store.clone()),
            Arc::new(NoDiagnosticUpstream),
            fixture.cache,
        )),
        Arc::new(NoDiagnosticUpstream),
        fixture.feedback,
        crate::support::xai_wire_profile(),
    )
    .unwrap();
    let kind = gateway_core::routing::ProviderKind::new("xai").unwrap();
    let policy = AccountSelectionPolicy::new(
        RotationStrategy::Smart,
        std::num::NonZeroU32::new(2).unwrap(),
        Duration::ZERO,
    )
    .with_account_affinity(gateway_core::account::AccountAffinity::Preferred);
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        policy,
        vec![kind.clone()],
        vec![ProviderModel::new(
            kind,
            UpstreamModelId::new("grok-4.5").unwrap(),
            ModelCapabilities::new([OperationKind::Generate].into(), None),
        )],
        vec![],
    )
    .unwrap();
    let mut primary = None;
    for (index, deny_primary) in [false, true, false].into_iter().enumerate() {
        *fixture.coordinator.denied.lock().unwrap() = if deny_primary {
            [primary.clone().unwrap()].into()
        } else {
            BTreeSet::new()
        };
        let body = if explicit {
            json!({"model":"grok-4.5", "input":format!("turn {index}"), "prompt_cache_key":"shared-session"})
        } else {
            json!({"model":"grok-4.5", "input":"hello"})
        };
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                .unwrap()
                .with_context(
                    json!({"opaque_request_headers":[
                        ["traceparent", STANDARD.encode(b"trace")],
                        ["baggage", STANDARD.encode(b"account")],
                        ["x-compactions-remaining", STANDARD.encode(b"1")]
                    ]})
                    .as_object()
                    .unwrap()
                    .clone(),
                ),
        ));
        let plan = snapshot
            .plan(
                &PublicModelId::new("grok-4.5").unwrap(),
                &operation,
                scope.clone(),
                &RoutingContext::default(),
            )
            .unwrap();
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new(format!("req_affinity_{index}")).unwrap(),
                ClientApiKeyId::new("key_affinity").unwrap(),
            ),
            std::num::NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(5),
            policy,
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(scope.clone()),
            None,
            CancellationToken::new(),
        );
        let stream = provider
            .execute(
                ProviderRequest::new(operation, plan.candidates()[0].clone()),
                attempt,
            )
            .await
            .unwrap();
        let selected = stream.metadata().provider_account_id();
        assert_eq!(
            selected == primary.get_or_insert_with(|| selected.clone()),
            !deny_primary
        );
        for event in stream.collect::<Vec<_>>().await {
            event.unwrap_or_else(|error| panic!("affinity turn {index}: {error:?}"));
        }
        let requests = transport.0.lock().unwrap();
        for name in ["traceparent", "baggage"] {
            assert_eq!(
                requests[index].headers().iter().any(|h| h.name() == name),
                !deny_primary
            );
        }
        assert!(
            requests[index]
                .headers()
                .iter()
                .any(|h| h.name() == "x-compactions-remaining" && h.value().as_ref() == b"1")
        );
    }
}

#[tokio::test]
async fn model_capacity_only_spares_other_models_for_multi_agent_requests() {
    for (model, model_scoped) in [("grok-4.5", false), ("grok-4.5-multi-agent", true)] {
        let fixture = SelectorFixture::new(&["capacity"]).await;
        let account = fixture.store.account(&account_id("capacity")).unwrap();
        fixture
            .cache
            .replace(GrokPlanCatalog::new(
                GrokCatalogScope::for_account(&account).unwrap(),
                Utc::now(),
                GrokCredentialCatalogSeed::new([model, "grok-4.6"], None).unwrap(),
            ))
            .await
            .unwrap();
        let session = fixture
            .selector
            .select(fixture.request_for_model(model, None))
            .await
            .unwrap();
        fixture
            .selector
            .record_failure(
                &session,
                GrokCredentialFailure::ModelCapacity {
                    upstream_model: UpstreamModelId::new(model).unwrap(),
                },
            )
            .await;
        let blocked = fixture
            .selector
            .select(fixture.request_for_model(model, None))
            .await;
        let other = fixture
            .selector
            .select(fixture.request_for_model("grok-4.6", None))
            .await;
        if model_scoped {
            assert!(matches!(
                blocked,
                Err(GrokSessionSelectorError::ModelCoolingDown { .. })
            ));
            assert_eq!(other.unwrap().account_id(), account.id());
        } else {
            for result in [blocked, other] {
                assert!(matches!(
                    result,
                    Err(GrokSessionSelectorError::AccountCoolingDown { .. })
                ));
            }
        }
    }
}
