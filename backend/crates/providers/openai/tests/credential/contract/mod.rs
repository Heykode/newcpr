mod cloudflare;
mod model_cooldown;
mod recent_load;
mod scheduling_projection;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures::executor::block_on;
use futures::future::BoxFuture;
use gateway_core::account::{
    AccountAffinity, AccountAttemptFeedback, AccountConcurrencyLimit, AccountErrorReason,
    AccountFeedbackStats, AccountSelectionPolicy, AccountStateChange, AccountWeight,
    CredentialState, OpaqueProviderData, ProviderAccount, ProviderAccountId,
    ProviderAccountStore as _, ProviderDeviceCodec, QuotaAccessChange, QuotaAccessState,
    QuotaEvidence, QuotaObservation, QuotaState, QuotaWriteOutcome, RotationStrategy,
};
use gateway_core::engine::continuation::{
    ContinuationBinding, NativeContinuationPin, PreviousResponseId,
};
use gateway_core::engine::{
    AccountAttemptContext, AttemptContext, ModelRequestId, RequestAttemptContext,
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{
    ProviderCooldownPort, ProviderLeaseAcquisition, ProviderLeaseGuard, ProviderLeasePort,
    ProviderLeaseRequest, ProviderSchedulingState, ProviderSessionAffinityKey,
    ProviderSessionAffinityPort, ProviderStoreError,
};
use gateway_core::routing::{
    ClientRoutingScope, FrozenAccountScope, ProviderKind, RuntimeAccount, RuntimeAccountDirectory,
};
use provider_openai::OFFICIAL_CODEX_BASE_URL;
use provider_openai::credential::{
    CodexAccountFailure, CodexCookiePolicy, CodexCredentialCatalogService, CodexCredentialCodec,
    CodexCredentialQuotaService, CodexCredentialSelector, CodexDeviceCodec,
    CodexRuntimeAuthentication, CredentialSelectionError, ImportCodexOAuthCredential,
    SelectCodexCredential,
};
use provider_openai::transport::profile::{CodexWireProfile, CodexWireProfileState};
use secrecy::ExposeSecret;
use serde_json::json;
use url::Url;

use crate::support::{
    MemoryAccountStore, MemoryCooldownPort, MemorySessionAffinity, MemorySessionExclusions,
    TestLeaseCoordinator, account_policy, catalog_cache, profile, secret,
};

fn oauth_auth(token: &str) -> CodexRuntimeAuthentication {
    CodexRuntimeAuthentication::OAuth(secret(token))
}

fn create_account(store: &Arc<MemoryAccountStore>, id: &str, token: &str) {
    block_on(store.seed_oauth_credential(ImportCodexOAuthCredential {
        account_id: id.to_owned(),
        name: id.to_owned(),
        secret: secret(token),
        verified_account: profile(&format!("chatgpt-{id}")),
        next_refresh_at: Some(chrono::Utc::now() + chrono::Duration::minutes(30)),
        enabled: true,
    }));
}

fn contract_account_scope() -> Arc<FrozenAccountScope> {
    let provider = ProviderKind::new("openai").expect("provider");
    let accounts = [
        "acct_available",
        "acct_fallback",
        "acct_fallback_signal",
        "acct_first",
        "acct_missing",
        "acct_original",
        "acct_original_signal",
        "acct_other",
        "acct_primary",
        "acct_second",
    ]
    .into_iter()
    .map(|id| {
        (
            ProviderAccountId::new(id).expect("account"),
            RuntimeAccount::new(provider.clone(), BTreeSet::new()),
        )
    })
    .collect::<BTreeMap<_, _>>();
    Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(accounts)),
        ClientRoutingScope::all_accounts(),
    ))
}

fn attempt(excluded_accounts: BTreeSet<ProviderAccountId>) -> AttemptContext {
    attempt_with_required(excluded_accounts, None)
}

fn attempt_with_required(
    excluded_accounts: BTreeSet<ProviderAccountId>,
    required_account: Option<ProviderAccountId>,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_codex_contract").expect("request id"),
            ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(excluded_accounts, required_account, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

fn round_robin_attempt() -> AttemptContext {
    attempt_with_rotation(RotationStrategy::RoundRobin)
}

fn attempt_with_rotation(strategy: RotationStrategy) -> AttemptContext {
    attempt_with_policy(AccountSelectionPolicy::new(
        strategy,
        NonZeroU32::new(2).expect("concurrency"),
        Duration::ZERO,
    ))
}

fn attempt_with_policy(policy: AccountSelectionPolicy) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_codex_round_robin").expect("request id"),
            ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        policy,
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

pub(super) fn selector(
    store: &Arc<MemoryAccountStore>,
    leases: Arc<TestLeaseCoordinator>,
) -> CodexCredentialSelector {
    selector_with_affinity(store, leases, Arc::new(MemorySessionAffinity::default()))
}

fn selector_with_affinity(
    store: &Arc<MemoryAccountStore>,
    leases: Arc<impl ProviderLeasePort + 'static>,
    session_affinity: Arc<MemorySessionAffinity>,
) -> CodexCredentialSelector {
    selector_with_runtime(
        store,
        leases,
        session_affinity,
        Arc::new(AccountFeedbackStats::default()),
        Arc::new(MemoryCooldownPort::new()),
    )
}

fn selector_with_runtime(
    store: &Arc<MemoryAccountStore>,
    leases: Arc<impl ProviderLeasePort + 'static>,
    session_affinity: Arc<MemorySessionAffinity>,
    account_feedback: Arc<AccountFeedbackStats>,
    cooldowns: Arc<dyn ProviderCooldownPort>,
) -> CodexCredentialSelector {
    let profile = CodexWireProfileState::new(CodexWireProfile {
        installation_seed: None,
        client_kind: provider_openai::transport::profile::selection::ClientKind::Cli,
        raw_user_agent: None,
        originator: "codex_cli_rs".to_owned(),
        codex_version: "0.144.0".to_owned(),
        desktop_version: "1.0.0".to_owned(),
        desktop_build: "1".to_owned(),
        chromium_major: None,
        os_type: "linux".to_owned(),
        os_version: "6.8".to_owned(),
        arch: "x86_64".to_owned(),
        terminal: "selector-contract".to_owned(),
        passthrough: false,
        residency: None,
        account_routing_override: None,
        location: Default::default(),
        verified_at: chrono::Utc::now(),
    });
    let http = reqwest::Client::builder().build().expect("HTTP client");
    let quota = Arc::new(CodexCredentialQuotaService::new(
        store.repository(),
        profile.clone(),
        http.clone(),
        OFFICIAL_CODEX_BASE_URL.to_owned(),
        cooldowns.clone(),
    ));
    let catalog = Arc::new(CodexCredentialCatalogService::new(
        store.repository(),
        profile,
        http,
        OFFICIAL_CODEX_BASE_URL.to_owned(),
        catalog_cache(),
        crate::support::runtime_policy(),
    ));
    CodexCredentialSelector::new(
        ProviderKind::new("openai").expect("provider"),
        store.repository(),
        leases,
        session_affinity,
        Arc::new(MemorySessionExclusions::default()),
        quota,
        catalog,
        cooldowns,
        account_feedback,
        CodexCookiePolicy::official().expect("official cookie policy"),
    )
}

fn persist_credential_state(
    store: &MemoryAccountStore,
    account: &ProviderAccount,
    credential_state: CredentialState,
) {
    block_on(store.apply_state_change(AccountStateChange {
        account_id: account.id().clone(),
        expected_revision: account.revision(),
        credential_state,
        observed_at: SystemTime::now(),
        error_reason: credential_state.error_reason(),
        message: None,
    }))
    .expect("persist credential state");
}

fn persist_quota_exhaustion(
    store: &MemoryAccountStore,
    account: &ProviderAccount,
    reset_at: Option<SystemTime>,
) {
    block_on(store.apply_quota_access(QuotaAccessChange {
        account_id: account.id().clone(),
        expected_revision: account.revision(),
        state: QuotaState::exhausted(
            QuotaEvidence::UsageLimitReached,
            SystemTime::now(),
            reset_at,
        ),
    }))
    .expect("persist quota exhaustion");
}

#[test]
fn codec_persists_tokens_as_plaintext_provider_json() {
    let encoded = CodexCredentialCodec::encode_new(
        &secret("literal-access-token"),
        &profile("chatgpt-literal"),
        Vec::new(),
    )
    .expect("encode plaintext credential");
    assert_eq!(
        encoded
            .expose_to_provider()
            .get("access_token")
            .and_then(serde_json::Value::as_str),
        Some("literal-access-token")
    );
    assert_eq!(
        encoded
            .expose_to_provider()
            .get("refresh_token")
            .and_then(serde_json::Value::as_str),
        Some("rt-literal-access-token")
    );
    let mut keys = encoded
        .expose_to_provider()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "access_token",
            "cookies",
            "installation_id",
            "principal",
            "refresh_token",
            "schema_version",
        ]
    );
}

#[test]
fn codec_reimport_preserves_existing_installation_id_for_the_same_principal() {
    let existing = CodexCredentialCodec::encode_new(
        &secret("existing-access-token"),
        &profile("chatgpt-stable-installation"),
        Vec::new(),
    )
    .expect("existing credential");
    let incoming = CodexCredentialCodec::encode_new(
        &secret("incoming-access-token"),
        &profile("chatgpt-stable-installation"),
        Vec::new(),
    )
    .expect("incoming credential");
    let existing_id = CodexCredentialCodec::decode_complete(&existing)
        .expect("existing data")
        .installation_id()
        .to_owned();

    let preserved = CodexCredentialCodec::preserve_installation_id(&incoming, &existing)
        .expect("preserve installation ID");
    let preserved = CodexCredentialCodec::decode_complete(&preserved).expect("preserved data");

    assert_eq!(preserved.installation_id(), existing_id);
    assert_eq!(
        preserved.oauth().expect("OAuth data").access_token,
        "incoming-access-token"
    );
}

#[test]
fn device_registry_codec_restores_only_installation_and_preserves_new_material() {
    let incoming = CodexCredentialCodec::encode_new(
        &secret("newly-authorized"),
        &profile("current-principal"),
        Vec::new(),
    )
    .expect("incoming credential");
    let installation = uuid::Uuid::new_v4().to_string();
    let restored = CodexDeviceCodec
        .with_installation_id(&incoming, &installation)
        .expect("restore durable installation");
    let expected = CodexCredentialCodec::decode_complete(&incoming).expect("incoming data");
    let restored_data = CodexCredentialCodec::decode_complete(&restored).expect("restored data");
    assert_eq!(
        CodexDeviceCodec.installation_id(&restored).expect("device"),
        installation,
    );
    let mut expected_json = serde_json::to_value(expected).expect("expected JSON");
    expected_json["installation_id"] = json!(installation);
    assert_eq!(
        serde_json::to_value(restored_data).expect("restored JSON"),
        expected_json,
    );
    assert!(
        CodexDeviceCodec
            .with_installation_id(&incoming, "invalid-device")
            .is_err()
    );
}

#[test]
fn codec_reimport_preserves_installation_id_without_principal_validation() {
    let existing = CodexCredentialCodec::encode_new(
        &secret("existing-access-token"),
        &profile("chatgpt-existing-principal"),
        Vec::new(),
    )
    .expect("existing credential");
    let incoming = CodexCredentialCodec::encode_new(
        &secret("incoming-access-token"),
        &profile("chatgpt-incoming-principal"),
        Vec::new(),
    )
    .expect("incoming credential");

    let existing_id = CodexCredentialCodec::decode_complete(&existing)
        .expect("existing data")
        .installation_id()
        .to_owned();
    let preserved = CodexCredentialCodec::preserve_installation_id(&incoming, &existing)
        .expect("preserve installation ID");
    let preserved = CodexCredentialCodec::decode_complete(&preserved).expect("preserved data");

    assert_eq!(preserved.installation_id(), existing_id);
    assert_eq!(
        preserved.oauth().expect("OAuth data").access_token,
        "incoming-access-token"
    );
}

#[test]
fn repository_round_trips_plaintext_runtime_secret() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    let runtime = block_on(store.repository().load_runtime_credential(&account))
        .expect("load runtime credential");
    let oauth = runtime.authentication.oauth().expect("OAuth credential");
    assert_eq!(oauth.access_token.expose_secret(), "at-primary");
    assert_eq!(
        oauth
            .refresh_token
            .as_ref()
            .expect("refresh token")
            .expose_secret(),
        "rt-at-primary"
    );
}

#[tokio::test]
async fn selector_rechecks_expiry_after_credential_read_before_leasing() {
    use futures::FutureExt;
    let store = Arc::new(MemoryAccountStore::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, leases.clone());
    let expires_at = SystemTime::now() + Duration::from_secs(1);
    let mut verified = profile("chatgpt-acct_primary");
    verified.access_token_expires_at = Some(expires_at.into());
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: "acct_primary".to_owned(),
            name: "acct_primary".to_owned(),
            secret: secret("at-primary"),
            verified_account: verified,
            next_refresh_at: None,
            enabled: true,
        })
        .await;
    let attempt = attempt(BTreeSet::new());
    let request = SelectCodexCredential {
        upstream_model: "gpt-5.4",
        request_url: &Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap(),
        attempt: &attempt,
        session_affinity_key: None,
        guardian: false,
    };
    let resume = store.hold_next_current_credential_read();
    let mut selection = Box::pin(selector.select(&request));
    assert!(selection.as_mut().now_or_never().is_none());
    assert_eq!(
        store
            .credential_loads
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    tokio::time::sleep(
        expires_at
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    )
    .await;
    resume.send(()).unwrap();
    assert!(matches!(
        selection.await,
        Err(CredentialSelectionError::NoEligibleCredential)
    ));
    assert!(leases.requests.lock().unwrap().is_empty());
}

#[test]
fn selector_uses_frozen_global_account_policy_for_lease() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let attempt = attempt(BTreeSet::new());
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");

    assert_eq!(lease.account_id().as_str(), "acct_primary");
    let installation_id = lease.installation_id();
    assert_eq!(
        uuid::Uuid::parse_str(installation_id)
            .expect("installation UUID")
            .get_version_num(),
        4
    );
    let runtime = block_on(store.repository().load_runtime_credential(lease.account()))
        .expect("runtime credential");
    assert_eq!(runtime.installation_id, installation_id);
    let requests = leases.requests.lock().expect("lease requests lock");
    assert_eq!(
        requests[0].provider_kind(),
        &ProviderKind::new("openai").expect("provider")
    );
    assert_eq!(requests[0].account_id(), lease.account_id());
    assert_eq!(
        requests[0].credential_revision(),
        lease.account().revision()
    );
    assert_eq!(requests[0].max_concurrent().get(), 2);
    assert_eq!(requests[0].request_interval(), Duration::from_millis(10));
    assert_eq!(requests[0].deadline(), attempt.deadline());
}

#[test]
fn excel_route_fence_excludes_codex_retries_and_unselected_models() {
    use gateway_core::account::ResponsesUpstream;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "fixture-primary");
    create_account(&store, "acct_other", "fixture-other");
    store.set_responses_upstream("acct_primary", ResponsesUpstream::Excel);
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let url = Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
    let attempt = attempt(BTreeSet::new());
    assert!(attempt.freeze_provider_route("excel"));
    let result = block_on(selector.select(&SelectCodexCredential {
        upstream_model: "gpt-5.6-sol",
        request_url: &url,
        attempt: &attempt,
        session_affinity_key: None,
        guardian: false,
    }));
    assert!(matches!(
        result,
        Err(CredentialSelectionError::NoEligibleCredential)
    ));
    assert!(!attempt.freeze_provider_route("codex"));
    store.set_responses_upstream("acct_primary", ResponsesUpstream::Codex);
    assert!(
        block_on(selector.select(&SelectCodexCredential {
            upstream_model: "gpt-5.6-sol",
            request_url: &url,
            attempt: &attempt,
            session_affinity_key: None,
            guardian: false,
        }))
        .is_err()
    );
    store.set_responses_upstream("acct_primary", ResponsesUpstream::Excel);
    assert!(
        block_on(selector.select(&SelectCodexCredential {
            upstream_model: "unverified-model",
            request_url: &url,
            attempt: &attempt,
            session_affinity_key: None,
            guardian: false,
        }))
        .is_err()
    );
}

#[tokio::test]
async fn excel_model_routes_match_with_and_without_capacity_wait() {
    use std::sync::atomic::Ordering;
    for waiting in [false, true] {
        for (model, route) in [("gpt-5.4", "codex"), ("gpt-5.6-sol", "excel")] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_primary", "fixture-primary");
            store.set_responses_upstream(
                "acct_primary",
                gateway_core::account::ResponsesUpstream::Excel,
            );
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            let selector = selector(&store, leases)
                .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
            let url = Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
            let mut attempt = attempt(BTreeSet::new());
            if waiting {
                attempt = attempt.with_request_tuning(capacity_tuning());
            }
            let result = selector
                .select(&SelectCodexCredential {
                    upstream_model: model,
                    request_url: &url,
                    attempt: &attempt,
                    session_affinity_key: None,
                    guardian: false,
                })
                .await;
            if route == "excel" {
                assert!(result.is_err());
            } else {
                let lease = result.unwrap();
                assert_eq!(lease.account_id().as_str(), "acct_primary");
                assert_eq!(attempt.provider_route(), Some(route), "waiting={waiting}");
            }
        }
    }
}

#[test]
fn selector_uses_the_account_concurrency_override_for_the_redis_lease() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    store.set_scheduling(
        "acct_primary",
        Some(AccountConcurrencyLimit::new(7).expect("concurrency override")),
        AccountWeight::DEFAULT,
    );
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let attempt = attempt(BTreeSet::new());

    block_on(selector.select(&SelectCodexCredential {
        upstream_model: "gpt-5.4",
        request_url:
            &Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL"),
        attempt: &attempt,
        session_affinity_key: None,
        guardian: false,
    }))
    .expect("select account");

    let requests = leases.requests.lock().expect("lease requests lock");
    assert_eq!(requests[0].max_concurrent().get(), 7);
}

#[tokio::test]
async fn selector_round_robin_cursor_advances_across_requests() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let mut selected = Vec::new();

    for _ in 0..4 {
        let attempt = round_robin_attempt();
        let lease = selector
            .select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &request_url,
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            })
            .await
            .expect("select round robin account");
        selected.push(lease.account_id().as_str().to_owned());
    }

    assert_eq!(
        selected,
        ["acct_first", "acct_second", "acct_first", "acct_second"]
    );
}

#[tokio::test]
async fn selector_should_claim_the_initial_session_account_before_upstream_send() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let affinity = Arc::new(MemorySessionAffinity::default());
    let selector = selector_with_affinity(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::clone(&affinity),
    );
    let provider = ProviderKind::new("openai").expect("provider");
    let key = ProviderSessionAffinityKey::try_new("initial-claim").expect("affinity key");
    let request_attempt = attempt(BTreeSet::new());

    let selected = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                .expect("request URL"),
            attempt: &request_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select initial account");

    assert_eq!(
        affinity
            .load(&provider, &key)
            .await
            .expect("load claimed affinity"),
        Some(selected.account_id().clone())
    );
}

#[tokio::test]
async fn record_success_should_not_overwrite_a_newer_session_winner() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let affinity = Arc::new(MemorySessionAffinity::default());
    let selector = selector_with_affinity(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::clone(&affinity),
    );
    let provider = ProviderKind::new("openai").expect("provider");
    let key = ProviderSessionAffinityKey::try_new("late-success").expect("affinity key");
    let first = store.account("acct_first").expect("first account");
    let second = ProviderAccountId::new("acct_second").expect("second account");
    affinity
        .bind(&provider, &key, &second, Duration::from_secs(60))
        .await
        .expect("seed newer affinity");

    selector
        .record_success(
            &first,
            first.revision(),
            &store.authentication(first.id()),
            SystemTime::now(),
        )
        .await;

    assert_eq!(
        affinity
            .load(&provider, &key)
            .await
            .expect("load preserved affinity"),
        Some(second)
    );
}

#[tokio::test]
async fn selector_should_reuse_and_renew_the_account_bound_to_the_same_session() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let affinity = Arc::new(MemorySessionAffinity::default());
    let selector = selector_with_affinity(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::clone(&affinity),
    );
    let key = ProviderSessionAffinityKey::try_new("same-session").expect("affinity key");
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let first_attempt = attempt(BTreeSet::new());
    let first = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &first_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select first account");
    let admission_renewals = affinity.renewal_ttls();
    assert!(
        admission_renewals.is_empty(),
        "initial claim already sets the TTL"
    );
    assert_eq!(
        affinity.claim_ttls(),
        vec![Duration::from_secs(24 * 60 * 60)]
    );
    selector
        .record_success(
            first.account(),
            (first.account()).revision(),
            &store.authentication((first.account()).id()),
            SystemTime::now(),
        )
        .await;
    assert_eq!(
        affinity.renewal_ttls(),
        admission_renewals,
        "same-owner completion does not extend retention"
    );
    let first_account = first.account_id().clone();

    let second_attempt = attempt(BTreeSet::new());
    let second = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &second_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select bound account");

    assert_eq!(
        (
            second.account_id().as_str(),
            second.affinity_hit(),
            second.escape_reason(),
            second.account_switch(),
        ),
        (first_account.as_str(), true, None, false)
    );
    assert_eq!(
        affinity
            .load(&ProviderKind::new("openai").expect("provider"), &key)
            .await
            .expect("load affinity"),
        Some(first_account)
    );
    assert_eq!(
        affinity.renewal_ttls(),
        vec![Duration::from_secs(24 * 60 * 60)],
        "only admission renews a same-owner binding; completion does not renew it again"
    );
}

#[tokio::test]
async fn admitted_requests_use_their_frozen_binding_retention() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    let affinity = Arc::new(MemorySessionAffinity::default());
    let selector = selector_with_affinity(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::clone(&affinity),
    );
    let key = ProviderSessionAffinityKey::try_new("frozen-retention").unwrap();
    let request_url = Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
    let old_policy = account_policy().with_session_affinity_ttl(Duration::from_secs(48 * 3600));
    let new_policy = account_policy().with_session_affinity_ttl(Duration::from_secs(720 * 3600));
    for policy in [old_policy, new_policy, old_policy] {
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_frozen_retention").unwrap(),
                ClientApiKeyId::new("key_codex_contract").unwrap(),
            ),
            NonZeroU32::new(1).unwrap(),
            SystemTime::now() + Duration::from_secs(30),
            policy,
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        );
        let lease = selector
            .select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &request_url,
                attempt: &attempt,
                session_affinity_key: Some(&key),
                guardian: false,
            })
            .await
            .unwrap();
        drop(lease);
    }
    assert_eq!(
        affinity.claim_ttls(),
        vec![old_policy.session_affinity_ttl()]
    );
    assert_eq!(
        affinity.renewal_ttls(),
        vec![
            new_policy.session_affinity_ttl(),
            old_policy.session_affinity_ttl(),
        ]
    );
}

#[tokio::test]
async fn strict_queue_disabled_migrates_busy_owner_before_send() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases
        .busy_accounts
        .lock()
        .expect("busy account lock")
        .insert(ProviderAccountId::new("acct_first").expect("account"));
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = ProviderKind::new("openai").expect("provider");
    let key = ProviderSessionAffinityKey::try_new("busy-session").expect("affinity key");
    let bound = ProviderAccountId::new("acct_first").expect("bound account");
    affinity
        .bind(&provider, &key, &bound, Duration::from_secs(60))
        .await
        .expect("seed affinity");
    let selector = selector_with_affinity(&store, leases, Arc::clone(&affinity));
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let request_attempt = attempt(BTreeSet::new());

    let result = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &request_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await;
    let selected = result.expect("official Strict permits migration when the queue is disabled");
    assert_eq!(selected.account_id().as_str(), "acct_second");
    assert_eq!(
        affinity.load(&provider, &key).await.unwrap(),
        Some(selected.account_id().clone())
    );
    drop(selected);
    // Core only supplies this exclusion after an eligible error and within its switch budget.
    let retry = attempt(BTreeSet::from([bound.clone()]));
    let selected = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &retry,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .unwrap();
    assert_eq!(selected.account_id().as_str(), "acct_second");
    assert_eq!(
        affinity.load(&provider, &key).await.unwrap(),
        Some(selected.account_id().clone()),
        "migration is committed at admission before send"
    );
    selector
        .record_success(
            &store.account("acct_first").unwrap(),
            store.account("acct_first").unwrap().revision(),
            &store.authentication(store.account("acct_first").unwrap().id()),
            SystemTime::now(),
        )
        .await;
    assert_eq!(
        affinity.load(&provider, &key).await.unwrap(),
        Some(selected.account_id().clone()),
        "late completion must not restore the old owner"
    );
    drop(selected);
    let next_attempt = attempt(BTreeSet::new());
    let next = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &next_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .unwrap();
    assert_eq!(next.account_id().as_str(), "acct_second");
}

#[tokio::test]
async fn selector_should_prefer_session_over_weight_and_soft_health() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    store.set_scheduling(
        "acct_second",
        None,
        AccountWeight::new(100).expect("weight"),
    );
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = ProviderKind::new("openai").expect("provider");
    let key = ProviderSessionAffinityKey::try_new("unhealthy-session").expect("affinity key");
    let bound = ProviderAccountId::new("acct_first").expect("bound account");
    affinity
        .bind(&provider, &key, &bound, Duration::from_secs(60))
        .await
        .expect("seed affinity");
    let account_feedback = Arc::new(AccountFeedbackStats::default());
    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        affinity,
        Arc::clone(&account_feedback),
        Arc::new(MemoryCooldownPort::new()),
    );
    for _ in 0..4 {
        account_feedback.report(
            &provider,
            &bound,
            AccountAttemptFeedback::Failed {
                first_output_ms: None,
            },
        );
    }
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let request_attempt = attempt(BTreeSet::new());

    let selected = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &request_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select bound account");

    assert_eq!(
        (
            selected.account_id().as_str(),
            selected.affinity_hit(),
            selected.escape_reason(),
            selected.account_switch(),
        ),
        ("acct_first", true, None, false)
    );
}

#[tokio::test]
async fn selector_should_escape_a_quota_exhausted_affinity_account() {
    check_quota_exhausted_affinity(false, false).await;
    check_quota_exhausted_affinity(true, false).await;
    check_quota_exhausted_affinity(true, true).await;
}

async fn check_quota_exhausted_affinity(overdraft: bool, paused: bool) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let first = store.account("acct_first").expect("first account");
    persist_quota_exhaustion(&store, &first, None);
    if overdraft {
        store.mark_overdraft_passed("acct_first");
    }
    if paused {
        store.set_quota_paused("acct_first", true);
    }
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = ProviderKind::new("openai").expect("provider");
    let key = ProviderSessionAffinityKey::try_new("quota-session").expect("affinity key");
    affinity
        .bind(&provider, &key, first.id(), Duration::from_secs(60))
        .await
        .expect("seed affinity");
    let selector =
        selector_with_affinity(&store, Arc::new(TestLeaseCoordinator::default()), affinity);
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let request_attempt =
        attempt(BTreeSet::new()).with_codex_quota_overdraft_eligibility(overdraft);

    let selected = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &request_url,
            attempt: &request_attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select fallback account");

    assert_eq!(
        (
            selected.account_id().as_str(),
            selected.affinity_hit(),
            selected.escape_reason(),
            selected.account_switch(),
        ),
        if overdraft && !paused {
            ("acct_first", true, None, false)
        } else {
            ("acct_second", false, Some("quota_exhausted"), true)
        }
    );
}

#[test]
fn selector_honors_attempt_local_account_exclusion() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt(BTreeSet::from([
        ProviderAccountId::new("acct_first").expect("account id")
    ]));
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select non-excluded account");
    assert_eq!(lease.account_id().as_str(), "acct_second");
}

#[test]
fn selector_uses_only_the_required_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let required = ProviderAccountId::new("acct_second").expect("account id");
    let attempt = attempt_with_required(BTreeSet::new(), Some(required.clone()));
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select required account");
    assert_eq!(lease.account_id(), &required);
}

#[test]
fn unavailable_required_account_never_falls_back() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_available", "at-available");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt_with_required(
        BTreeSet::new(),
        Some(ProviderAccountId::new("acct_missing").expect("account id")),
    );
    let error =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect_err("missing required account must not fall back");
    assert!(matches!(
        error,
        CredentialSelectionError::NoEligibleCredential
    ));
}

#[tokio::test]
async fn diagnostic_required_account_boundaries_never_select_an_enabled_alternative() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_available", "at-available");
    let disabled = ProviderAccountId::new("acct_primary").expect("disabled account");
    store.set_enabled(&disabled, false).await.expect("disable");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let diagnostic = |required, excluded| {
        AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_diagnostic_boundary").expect("request"),
                ClientApiKeyId::new("key_codex_contract").expect("key"),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            account_policy(),
            AccountAttemptContext::diagnostic(excluded, required, None),
            None,
            CancellationToken::new(),
        )
    };
    let cases = [
        (
            "missing diagnostic account",
            diagnostic(
                ProviderAccountId::new("acct_missing").expect("missing account"),
                BTreeSet::new(),
            ),
        ),
        (
            "excluded diagnostic account",
            diagnostic(disabled.clone(), BTreeSet::from([disabled.clone()])),
        ),
        (
            "ordinary required disabled account",
            attempt_with_required(BTreeSet::new(), Some(disabled.clone())),
        ),
    ];
    for (case, attempt) in cases {
        assert!(
            matches!(
                capacity_select(&selector, &attempt, None).await,
                Err(CredentialSelectionError::NoEligibleCredential)
            ),
            "{case}"
        );
        assert!(leases.requests.lock().expect("leases").is_empty(), "{case}");
    }
    assert!(!store.account(disabled.as_str()).expect("account").enabled());
}

#[test]
fn selector_returns_capacity_error_when_every_redis_lease_is_busy() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    *leases.busy.lock().expect("lease busy lock") = true;
    let selector = selector(&store, leases);
    let attempt = attempt(BTreeSet::new());
    let error =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect_err("busy lease must reject selection");
    assert!(matches!(
        error,
        CredentialSelectionError::CapacityUnavailable {
            retry_after: Some(_)
        }
    ));
}

#[test]
fn credential_expired_failure_marks_unified_account_expired() {
    let store = Arc::new(MemoryAccountStore::default());
    let mut token_only = secret("at-primary");
    token_only.refresh_token = None;
    block_on(store.seed_oauth_credential(ImportCodexOAuthCredential {
        account_id: "acct_primary".to_owned(),
        name: "acct_primary".to_owned(),
        secret: token_only,
        verified_account: profile("chatgpt-acct_primary"),
        next_refresh_at: None,
        enabled: true,
    }));
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt(BTreeSet::new());
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");
    block_on(selector.record_failure(
        lease.account(),
        &store.authentication((lease.account()).id()),
        lease.cloudflare_cookies(),
        CodexAccountFailure::CredentialExpired,
        None,
    ))
    .expect("record credential expiry");
    assert_eq!(
        store
            .account("acct_primary")
            .expect("account")
            .credential_state(),
        CredentialState::Expired
    );
    let account = store.account("acct_primary").expect("expired account");
    assert_eq!(
        account.last_error_reason(),
        Some(AccountErrorReason::CredentialExpired)
    );
    assert_eq!(account.last_error_message(), None);
}

#[test]
fn terminal_refresh_expiry_survives_later_business_and_diagnostic_rejections() {
    for diagnostic in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let account = store.account("acct_primary").unwrap();
        block_on(store.expire_access_token(&account, SystemTime::now())).unwrap();
        block_on(store.apply_state_change(AccountStateChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            credential_state: CredentialState::Expired,
            observed_at: SystemTime::now(),
            error_reason: Some(AccountErrorReason::CredentialExpired),
            message: Some("refresh_token_invalidated".to_owned()),
        }))
        .unwrap();
        let terminal = store.account("acct_primary").unwrap();
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
        let authentication = store.authentication(terminal.id());
        if diagnostic {
            block_on(selector.record_diagnostic_failure(
                &terminal,
                &authentication,
                None,
                CodexAccountFailure::CredentialExpired,
                Some("token_revoked".to_owned()),
            ))
            .unwrap();
        } else {
            block_on(selector.record_failure(
                &terminal,
                &authentication,
                None,
                CodexAccountFailure::CredentialExpired,
                Some("token_revoked".to_owned()),
            ))
            .unwrap();
        }
        assert_eq!(store.account("acct_primary").unwrap(), terminal);
    }
}

#[test]
fn expired_access_recovery_keeps_a_failure_reason_without_an_upstream_message() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").unwrap();
    block_on(store.expire_access_token(&account, SystemTime::now())).unwrap();
    let expired = store.account("acct_primary").unwrap();
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    block_on(selector.record_failure(
        &expired,
        &store.authentication(expired.id()),
        None,
        CodexAccountFailure::CredentialExpired,
        None,
    ))
    .unwrap();
    let retained = store.account("acct_primary").unwrap();
    assert_eq!(retained.credential_state(), CredentialState::Ready);
    assert_eq!(
        retained.last_error_reason(),
        Some(AccountErrorReason::AccessTokenExpired)
    );
    assert!(retained.last_error_message().is_some());
}

#[test]
fn credential_expired_failure_keeps_expired_oauth_for_bounded_refresh_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    let mut expired_profile = profile("chatgpt-acct_primary");
    expired_profile.access_token_expires_at =
        Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    block_on(store.seed_oauth_credential(ImportCodexOAuthCredential {
        account_id: "acct_primary".to_owned(),
        name: "acct_primary".to_owned(),
        secret: secret("at-primary"),
        verified_account: expired_profile,
        next_refresh_at: Some(chrono::Utc::now() + chrono::Duration::minutes(10)),
        enabled: true,
    }));
    let account = store.account("acct_primary").expect("account");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    block_on(selector.record_failure(
        &account,
        &store.authentication(account.id()),
        None,
        CodexAccountFailure::CredentialExpired,
        Some("token_expired".to_owned()),
    ))
    .expect("record credential expiry");

    let retained = store
        .account("acct_primary")
        .expect("account retained for refresh");
    assert_eq!(retained.credential_state(), CredentialState::Ready);
    assert!(retained.access_token_expires_at().unwrap() <= SystemTime::now());
    assert!(retained.enabled());
    assert_eq!(
        retained.last_error_reason(),
        Some(AccountErrorReason::AccessTokenExpired)
    );
    assert_eq!(retained.last_error_message(), Some("token_expired"));
}

#[test]
fn rate_limited_failure_records_runtime_cooldown_without_changing_persisted_facts() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let cooldowns = Arc::new(MemoryCooldownPort::new());
    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        Arc::clone(&cooldowns) as Arc<dyn ProviderCooldownPort>,
    );
    let attempt = attempt(BTreeSet::new());
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");

    block_on(selector.record_failure(
        lease.account(),
        &store.authentication((lease.account()).id()),
        lease.cloudflare_cookies(),
        CodexAccountFailure::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        },
        None,
    ))
    .expect("record rate-limit failure");

    let account = store.account("acct_primary").expect("account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.quota().access(), QuotaAccessState::Unknown);
    assert!(
        store.quota_json("acct_primary").is_none(),
        "429 must not synthesize quota window"
    );
    let cooldown = block_on(cooldowns.read(account.id())).expect("read cooldown");
    assert!(
        cooldown.is_some_and(|cooling| cooling.until() > SystemTime::now()),
        "429 must record a Redis cooldown expiring in the future"
    );
}

#[tokio::test]
async fn plan_change_restores_selection_after_an_incomplete_quota_refresh() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").unwrap();
    let server = MockServer::start().await;
    let refresh = async |plan: &str, window: serde_json::Value| {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "plan_type": plan, "rate_limit": {"allowed": true, "primary_window": window}
            })))
            .mount(&server)
            .await;
        super::quota::quota_service_with_base_url(&store, reqwest::Client::new(), server.uri())
            .refresh_account(account.id())
            .await
            .unwrap();
    };
    let reset = chrono::Utc::now().timestamp() + 3600;
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let request = SelectCodexCredential {
        guardian: false,
        upstream_model: "gpt-5.4",
        request_url: &Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap(),
        attempt: &attempt(BTreeSet::new()),
        session_affinity_key: None,
    };
    refresh(
        "plus",
        json!({"limit_window_seconds":18000,"reset_at":reset,"used_percent":99}),
    )
    .await;
    let selected = selector.select(&request).await.unwrap();
    selector
        .record_failure(
            selected.account(),
            &oauth_auth("at-primary"),
            None,
            CodexAccountFailure::UsageLimitExhausted {
                reset_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(reset as u64)),
                window_minutes: Some(300),
            },
            None,
        )
        .await
        .unwrap();
    drop(selected);

    refresh("prolite", json!({"limit_window_seconds":604800})).await;
    assert_eq!(
        store.account("acct_primary").unwrap().plan_type(),
        Some("prolite")
    );
    assert!(matches!(
        selector.select(&request).await,
        Err(CredentialSelectionError::QuotaExhausted { .. })
    ));

    refresh(
        "prolite",
        json!({"limit_window_seconds":604800,"used_percent":0}),
    )
    .await;
    assert_eq!(
        selector.select(&request).await.unwrap().account_id(),
        account.id()
    );
}

#[tokio::test]
async fn usage_limit_exhaustion_marks_quota_exhausted_without_usage_probe() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    selector
        .record_failure(
            &account,
            &store.authentication(account.id()),
            None,
            CodexAccountFailure::UsageLimitExhausted {
                window_minutes: None,
                reset_at: Some(SystemTime::now() + Duration::from_secs(30)),
            },
            None,
        )
        .await
        .expect("record usage-limit exhaustion");

    let account = store.account("acct_primary").expect("persisted account");
    assert_eq!(account.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(
        account.quota().evidence(),
        Some(QuotaEvidence::UsageLimitReached)
    );
    assert_eq!(store.quota_reads(), 0);
}

#[test]
fn rate_limited_failure_does_not_downgrade_persisted_quota_exhaustion() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    persist_quota_exhaustion(&store, &account, None);
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    block_on(selector.record_failure(
        &account,
        &store.authentication(account.id()),
        None,
        CodexAccountFailure::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        },
        None,
    ))
    .expect("record rate-limit failure");

    assert_eq!(
        store
            .account("acct_primary")
            .expect("persisted account")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
}

#[test]
fn rate_limited_failure_does_not_consult_stale_quota_snapshot() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    let cooldowns = Arc::new(MemoryCooldownPort::new());
    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        Arc::clone(&cooldowns) as Arc<dyn ProviderCooldownPort>,
    );

    block_on(selector.record_failure(
        &account,
        &store.authentication(account.id()),
        None,
        CodexAccountFailure::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        },
        None,
    ))
    .expect("record rate-limit failure");

    assert_eq!(
        store
            .account("acct_primary")
            .expect("persisted account")
            .credential_state(),
        CredentialState::Ready
    );
    // 429 临时限流写入 Redis 冷却，不读写 quota JSON。
    assert_eq!(store.quota_reads(), 0);
    let cooldown = block_on(cooldowns.read(account.id())).expect("read cooldown");
    assert!(
        cooldown.is_some_and(|cooling| cooling.until() > SystemTime::now()),
        "429 must record a Redis cooldown"
    );
}

#[test]
fn rate_limited_failure_does_not_overwrite_stale_authentication_state() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    persist_credential_state(&store, &account, CredentialState::Invalid);
    let current = store.account("acct_primary").expect("invalid account");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    block_on(selector.record_failure(
        &current,
        &store.authentication(current.id()),
        None,
        CodexAccountFailure::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        },
        None,
    ))
    .expect("record rate-limit failure");

    assert_eq!(
        store
            .account("acct_primary")
            .expect("persisted account")
            .credential_state(),
        CredentialState::Invalid
    );
}

#[test]
fn successful_upstream_response_recovers_non_quota_terminal_states() {
    for stale in [
        CredentialState::Expired,
        CredentialState::Invalid,
        CredentialState::Banned,
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let account = store.account("acct_primary").expect("account");
        persist_credential_state(&store, &account, stale);
        let current = store.account("acct_primary").expect("stale account");
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

        block_on(selector.record_success(
            &current,
            current.revision(),
            &store.authentication(current.id()),
            SystemTime::now(),
        ));

        assert_eq!(
            store
                .account("acct_primary")
                .expect("recovered account")
                .credential_state(),
            CredentialState::Ready,
            "stale state {stale:?}",
        );
    }
}

#[tokio::test]
async fn success_recovery_cannot_overwrite_failure_between_reload_and_state_write() {
    use std::sync::atomic::Ordering;

    for diagnostic in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let account = store.account("acct_primary").unwrap();
        persist_credential_state(&store, &account, CredentialState::Expired);
        let started_at = SystemTime::now();
        let selector = Arc::new(selector(&store, Arc::new(TestLeaseCoordinator::default())));
        store.pause_state_write.store(true, Ordering::SeqCst);
        let authentication = store.authentication(account.id());
        let pending = tokio::spawn(async move {
            if diagnostic {
                selector
                    .record_diagnostic_success(
                        &account,
                        account.revision(),
                        &authentication,
                        started_at,
                    )
                    .await;
            } else {
                selector
                    .record_success(&account, account.revision(), &authentication, started_at)
                    .await;
            }
        });
        tokio::time::timeout(Duration::from_secs(1), store.state_write_started.notified())
            .await
            .unwrap();
        store.pause_state_write.store(false, Ordering::SeqCst);
        let current = store.account("acct_primary").unwrap();
        store
            .apply_state_change(AccountStateChange {
                account_id: current.id().clone(),
                expected_revision: current.revision(),
                credential_state: CredentialState::Expired,
                observed_at: SystemTime::now(),
                error_reason: Some(AccountErrorReason::CredentialExpired),
                message: Some("token_revoked".to_owned()),
            })
            .await
            .unwrap();
        let expired = store.account("acct_primary").unwrap();
        store.state_write_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            store.account("acct_primary").unwrap(),
            expired,
            "diagnostic={diagnostic}"
        );
    }
}

#[tokio::test]
async fn diagnostic_success_clears_ready_errors_only_on_the_selected_account() {
    for enabled in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        for id in ["acct_primary", "acct_other"] {
            create_account(&store, id, "at-primary");
            let account = store.account(id).expect("account");
            store
                .apply_state_change(AccountStateChange {
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    credential_state: CredentialState::Ready,
                    observed_at: SystemTime::now(),
                    error_reason: Some(AccountErrorReason::AccessTokenExpired),
                    message: Some("token_expired".to_owned()),
                })
                .await
                .expect("seed recoverable error");
        }
        let account_id = ProviderAccountId::new("acct_primary").expect("account ID");
        store
            .set_enabled(&account_id, enabled)
            .await
            .expect("set account enabled flag");
        let before = store.account("acct_primary").expect("selected account");
        let other = store.account("acct_other").expect("other account");
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

        selector
            .record_diagnostic_success(
                &before,
                before.revision(),
                &store.authentication(before.id()),
                SystemTime::now(),
            )
            .await;

        let after = store.account("acct_primary").expect("diagnosed account");
        assert_eq!(after.enabled(), enabled);
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.credential_state(), CredentialState::Ready);
        assert_eq!(after.last_error_reason(), None);
        assert_eq!(after.last_error_message(), None);
        assert_eq!(store.account("acct_other").expect("other account"), other);
        assert_eq!(store.quota_reads(), 0);
    }
}

#[tokio::test]
async fn diagnostic_success_cannot_overwrite_newer_credential_revision() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let before = store.account("acct_primary").expect("account");
    let data = store
        .repository()
        .load_complete_data(&before)
        .await
        .expect("load credentials");
    store
        .repository()
        .compare_and_swap_data(&before, data)
        .await
        .expect("advance credential revision");
    let current = store.account("acct_primary").expect("current account");
    persist_credential_state(&store, &current, CredentialState::Invalid);
    let current = store.account("acct_primary").expect("invalid account");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    selector
        .record_diagnostic_success(
            &before,
            before.revision(),
            &store.authentication(before.id()),
            SystemTime::now(),
        )
        .await;

    assert_eq!(
        store.account("acct_primary").expect("fenced account"),
        current
    );
}

#[test]
fn elapsed_quota_reset_remains_blocked_until_authoritative_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let account = store.account("acct_primary").expect("account");
    persist_quota_exhaustion(
        &store,
        &account,
        Some(SystemTime::now() - Duration::from_secs(1)),
    );
    let blocked = store.account("acct_primary").expect("blocked account");
    assert!(blocked.quota().is_exhausted());
    assert_eq!(
        blocked
            .status_projection(SystemTime::now(), None)
            .status
            .as_str(),
        "quota_exhausted"
    );
}

#[test]
fn rate_limited_failures_for_distinct_accounts_do_not_conflict() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let first = store.account("acct_first").expect("first account");
    let second = store.account("acct_second").expect("second account");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));

    block_on(async {
        let first_auth = store.authentication(first.id());
        let second_auth = store.authentication(second.id());
        let (first_result, second_result) = futures::join!(
            selector.record_failure(
                &first,
                &first_auth,
                None,
                CodexAccountFailure::RateLimited {
                    retry_after: Some(Duration::from_secs(30))
                },
                None
            ),
            selector.record_failure(
                &second,
                &second_auth,
                None,
                CodexAccountFailure::RateLimited {
                    retry_after: Some(Duration::from_secs(30))
                },
                None
            ),
        );
        first_result.expect("record first account failure");
        second_result.expect("record second account failure");
    });

    assert_eq!(
        [
            store
                .account("acct_first")
                .expect("persisted first account")
                .credential_state(),
            store
                .account("acct_second")
                .expect("persisted second account")
                .credential_state(),
        ],
        [CredentialState::Ready; 2]
    );
}

#[test]
fn native_continuation_surfaces_the_original_accounts_quota_status_to_the_coordinator() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original", "at-original");
    create_account(&store, "acct_fallback", "at-fallback");
    let strict_selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let original = store.account("acct_original").expect("original account");
    block_on(strict_selector.record_failure(
        &original,
        &store.authentication(original.id()),
        None,
        CodexAccountFailure::QuotaExhausted,
        None,
    ))
    .expect("mark original account exhausted");

    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        Arc::new(MemoryCooldownPort::new()),
    );
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ProviderKind::new("openai").expect("provider"),
        original.id().clone(),
    );
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_native_continuation").expect("request id"),
            ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    );
    let error =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect_err("the selector must surface the unavailable native account");

    assert!(matches!(
        error,
        CredentialSelectionError::QuotaExhausted { reset_at: None }
    ));
}

#[test]
fn native_continuation_surfaces_the_original_accounts_quota_signal_to_the_coordinator() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original_signal", "at-original-signal");
    create_account(&store, "acct_fallback_signal", "at-fallback-signal");
    let original = store
        .account("acct_original_signal")
        .expect("original account");
    let quota = json!({
        "rate_limit": {
            "allowed": false,
            "limit_reached": true,
            "primary_window": {"used_percent": 98}
        }
    });
    let observed_at = SystemTime::now();
    let outcome = block_on(store.compare_and_swap_quota(QuotaObservation {
        merge_base: None,
        quota_pause: Default::default(),
        plan_type: None,
        account_id: original.id().clone(),
        expected_revision: original.revision(),
        quota: OpaqueProviderData::new(quota.as_object().expect("quota object").clone()),
        observed_at,
        state: QuotaState::exhausted(QuotaEvidence::ProviderDenied, observed_at, None),
    }))
    .expect("persist quota signal");
    assert!(matches!(outcome, QuotaWriteOutcome::Updated));

    let selector = selector_with_runtime(
        &store,
        Arc::new(TestLeaseCoordinator::default()),
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(AccountFeedbackStats::default()),
        Arc::new(MemoryCooldownPort::new()),
    );
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ProviderKind::new("openai").expect("provider"),
        original.id().clone(),
    );
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_native_continuation_signal").expect("request id"),
            ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    );
    let error =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect_err("the selector must surface the quota-limited native account");

    assert!(matches!(
        error,
        CredentialSelectionError::QuotaExhausted { reset_at: None }
    ));
}

#[test]
fn identity_verification_failure_isolates_only_selected_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_other", "at-other");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt(BTreeSet::new());
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");

    block_on(selector.record_failure(
        lease.account(),
        &store.authentication((lease.account()).id()),
        lease.cloudflare_cookies(),
        CodexAccountFailure::IdentityVerificationRequired,
        None,
    ))
    .expect("record identity verification failure");

    assert_eq!(
        store
            .account(lease.account_id().as_str())
            .expect("selected account")
            .credential_state(),
        CredentialState::Invalid
    );
    let other = if lease.account_id().as_str() == "acct_primary" {
        "acct_other"
    } else {
        "acct_primary"
    };
    assert_eq!(
        store
            .account(other)
            .expect("other account")
            .credential_state(),
        CredentialState::Ready
    );
}

#[test]
fn cloudflare_challenge_does_not_change_persisted_account_facts() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt(BTreeSet::new());
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");

    block_on(selector.record_failure(
        lease.account(),
        &store.authentication((lease.account()).id()),
        lease.cloudflare_cookies(),
        CodexAccountFailure::CloudflareChallenge { retry_after: None },
        None,
    ))
    .expect("record challenge");

    assert_eq!(
        store
            .account("acct_primary")
            .expect("account")
            .credential_state(),
        CredentialState::Ready
    );
    block_on(selector.record_success(
        lease.account(),
        (lease.account()).revision(),
        &store.authentication((lease.account()).id()),
        SystemTime::now(),
    ));
}

#[test]
fn repeated_cloudflare_path_block_marks_only_the_affected_account_invalid() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_other", "at-other");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let attempt = attempt_with_required(
        BTreeSet::new(),
        Some(ProviderAccountId::new("acct_primary").expect("account id")),
    );
    let lease =
        block_on(
            selector.select(&SelectCodexCredential {
                upstream_model: "gpt-5.4",
                request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("request URL"),
                attempt: &attempt,
                session_affinity_key: None,
                guardian: false,
            }),
        )
        .expect("select account");

    for _ in 0..3 {
        block_on(selector.record_failure(
            lease.account(),
            &store.authentication((lease.account()).id()),
            lease.cloudflare_cookies(),
            CodexAccountFailure::CloudflarePathBlocked,
            None,
        ))
        .expect("record path block");
    }

    assert_eq!(
        store
            .account("acct_primary")
            .expect("affected account")
            .credential_state(),
        CredentialState::Invalid
    );
    assert_eq!(
        store
            .account("acct_other")
            .expect("other account")
            .credential_state(),
        CredentialState::Ready
    );
}

#[test]
fn routine_cookie_saves_preserve_binding_and_identical_headers_are_noops() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "synthetic-cookie");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let origin = Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
    let original = store.account("acct_primary").unwrap();
    let installation = block_on(store.repository().load_complete_data(&original))
        .unwrap()
        .installation_id()
        .to_owned();
    let header = "oai-did=synthetic-one; Path=/; Domain=chatgpt.com; Secure";
    for index in 0..20 {
        let account = store.account("acct_primary").unwrap();
        let result = block_on(selector.capture_response_cookies(
            &account,
            None,
            &origin,
            &[header.to_owned()],
        ))
        .unwrap();
        assert_eq!(result.credential_revision, (index == 0).then_some(2));
    }
    let current = store.account("acct_primary").unwrap();
    assert_eq!(current.revision().get(), 2);
    assert_eq!(
        current.turn_state_binding_revision(),
        original.turn_state_binding_revision()
    );
    let result = block_on(selector.capture_response_cookies(
        &current,
        None,
        &origin,
        &["oai-did=synthetic-two; Path=/; Domain=chatgpt.com; Secure; Max-Age=3600".to_owned()],
    ))
    .unwrap();
    assert_eq!(result.credential_revision, Some(3));
    let current = store.account("acct_primary").unwrap();
    assert_eq!(
        current.turn_state_binding_revision(),
        original.turn_state_binding_revision()
    );
    assert_eq!(
        block_on(store.repository().load_complete_data(&current))
            .unwrap()
            .installation_id(),
        installation
    );
    // A stale response must not overwrite the Cookie already committed.
    assert!(
        block_on(
            selector.capture_response_cookies(&original, None, &origin, &[header.to_owned()],)
        )
        .is_err()
    );
    block_on(selector.capture_response_cookies(
        &current,
        None,
        &origin,
        &["__Secure-next-auth.session-token=synthetic-login; Path=/; Secure".to_owned()],
    ))
    .unwrap();
    let changed = store.account("acct_primary").unwrap();
    assert_eq!(changed.revision().get(), 4);
    assert_eq!(
        changed.turn_state_binding_revision(),
        original.turn_state_binding_revision()
    );
}

#[test]
fn cookie_capture_deduplicates_scopes_and_preserves_unrelated_cookie_order() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "synthetic-cookie-order");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let origin = Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap();
    let original = store.account("acct_primary").unwrap();
    let header = "oai-did=synthetic-one; Path=/; Domain=chatgpt.com; Secure";
    block_on(
        selector.capture_response_cookies(
            &original,
            None,
            &origin,
            &[
                header.to_owned(),
                "__Secure-authjs.session-token=synthetic-other; Path=/; Domain=chatgpt.com; Secure"
                    .into(),
            ],
        ),
    )
    .unwrap();
    let account = store.account("acct_primary").unwrap();
    let mut data = block_on(store.repository().load_complete_data(&account)).unwrap();
    let duplicate = data.cookies()[0].clone();
    data.cookies_mut().unwrap().push(duplicate);
    block_on(store.repository().compare_and_swap_data(&account, data)).unwrap();
    let account = store.account("acct_primary").unwrap();
    assert!(
        block_on(selector.capture_response_cookies(&account, None, &origin, &[header.into()]))
            .unwrap()
            .credential_revision
            .is_some()
    );
    let account = store.account("acct_primary").unwrap();
    let mut data = block_on(store.repository().load_complete_data(&account)).unwrap();
    assert_eq!(
        data.cookies()
            .iter()
            .map(|cookie| cookie.name.as_str())
            .collect::<Vec<_>>(),
        ["oai-did", "__Secure-authjs.session-token"]
    );
    assert!(
        block_on(selector.capture_response_cookies(&account, None, &origin, &[header.into()]))
            .unwrap()
            .credential_revision
            .is_none()
    );
    let duplicate = data.cookies()[0].clone();
    let mut scoped = duplicate.clone();
    scoped.path = "/backend-api".into();
    data.cookies_mut().unwrap().extend([scoped, duplicate]);
    block_on(store.repository().compare_and_swap_data(&account, data)).unwrap();
    let account = store.account("acct_primary").unwrap();
    let deletion = "oai-did=; Path=/; Domain=chatgpt.com; Secure; Max-Age=0";
    block_on(selector.capture_response_cookies(&account, None, &origin, &[deletion.into()]))
        .unwrap();
    let account = store.account("acct_primary").unwrap();
    let data = block_on(store.repository().load_complete_data(&account)).unwrap();
    assert_eq!(
        data.cookies()
            .iter()
            .map(|cookie| (cookie.name.as_str(), cookie.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("__Secure-authjs.session-token", "/"),
            ("oai-did", "/backend-api")
        ]
    );
}

#[test]
fn state_binding_changes_for_tokens_device_principal_client_and_scope() {
    for field in [
        "access_token",
        "refresh_token",
        "id_token",
        "installation_id",
        "principal",
        "oauth_client_id",
        "oauth_scope",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "synthetic-binding");
        let account = store.account("acct_primary").unwrap();
        let mut data = block_on(store.repository().load_complete_data(&account)).unwrap();
        let oauth = data.oauth_mut().unwrap();
        match field {
            "access_token" => oauth.access_token = "synthetic-new".into(),
            "refresh_token" => oauth.refresh_token = Some("synthetic-new".into()),
            "id_token" => oauth.id_token = Some("synthetic-new".into()),
            "installation_id" => oauth.installation_id = uuid::Uuid::new_v4().to_string(),
            "principal" => oauth.principal.as_mut().unwrap().poid = Some("synthetic-other".into()),
            "oauth_client_id" => oauth.client_id = Some("synthetic-client".into()),
            "oauth_scope" => oauth.scopes = Some(vec!["synthetic-scope".into()]),
            _ => unreachable!(),
        }
        block_on(store.repository().compare_and_swap_data(&account, data)).unwrap();
        let changed = store.account("acct_primary").unwrap();
        assert_ne!(
            changed.turn_state_binding_revision(),
            account.turn_state_binding_revision(),
            "{field}"
        );
    }
}

#[test]
fn state_binding_ignores_cookie_material_updates() {
    for name in ["__cf_bm", "__Secure-next-auth.session-token", "oai-did"] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "synthetic-cookie-binding");
        let account = store.account("acct_primary").unwrap();
        let mut data = block_on(store.repository().load_complete_data(&account)).unwrap();
        data.cookies_mut()
            .unwrap()
            .push(provider_openai::credential::CodexCookie {
                name: name.into(),
                value: "synthetic-cookie".into(),
                domain: "chatgpt.com".into(),
                path: "/".into(),
                host_only: name != "__cf_bm",
                secure: true,
                expires_at: None,
            });
        block_on(store.repository().compare_and_swap_data(&account, data)).unwrap();
        let changed = store.account("acct_primary").unwrap();
        assert_ne!(changed.revision(), account.revision(), "{name}");
        assert_eq!(
            changed.turn_state_binding_revision(),
            account.turn_state_binding_revision(),
            "{name}"
        );
    }
}

#[test]
fn response_cookie_rotation_returns_a_current_account_for_later_fenced_writes() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");
    let attempt = attempt_with_required(
        BTreeSet::new(),
        Some(ProviderAccountId::new("acct_primary").expect("account id")),
    );
    let lease = block_on(selector.select(&SelectCodexCredential {
        upstream_model: "gpt-5.4",
        request_url: &request_url,
        attempt: &attempt,
        session_affinity_key: None,
        guardian: false,
    }))
    .expect("select account");

    let outcome = block_on(selector.capture_response_cookies(
        lease.account(), None,
        &request_url,
        &["__Secure-authjs.session-token=updated; Path=/; Domain=chatgpt.com; Secure; Max-Age=3600".to_owned()],
    ))
    .expect("capture response cookie");
    let current = block_on(selector.current_account(lease.account_id())).expect("current account");

    assert_eq!(outcome.credential_revision, Some(current.revision().get()));
    assert_ne!(current.revision(), lease.account().revision());
    block_on(selector.record_failure(
        &current,
        &store.authentication(current.id()),
        None,
        CodexAccountFailure::QuotaExhausted,
        None,
    ))
    .expect("record failure with current revision");
    assert_eq!(
        store
            .account("acct_primary")
            .expect("updated account")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
}

fn capacity_tuning() -> gateway_core::routing::RequestTuning {
    gateway_core::routing::RequestTuning {
        account_busy_wait_enabled: true,
        ..Default::default()
    }
}

fn capacity_handle(ids: &[&str], limit: u32) -> gateway_core::runtime::AccountConcurrencyHandle {
    gateway_core::runtime::AccountConcurrencyHandle::new(
        gateway_core::routing::ConfigRevision::new(1).unwrap(),
        ids.iter()
            .map(|id| ((*id).to_owned(), NonZeroU32::new(limit).unwrap()))
            .collect(),
    )
}

async fn wait_until_queued(leases: &TestLeaseCoordinator) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while leases
            .capacity
            .waiting
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("selector reaches the account queue");
}

async fn capacity_select(
    selector: &CodexCredentialSelector,
    attempt: &AttemptContext,
    affinity: Option<&ProviderSessionAffinityKey>,
) -> Result<provider_openai::credential::CodexCredentialLease, CredentialSelectionError> {
    selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap(),
            attempt,
            session_affinity_key: affinity,
            guardian: false,
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn cancelled_or_timed_out_session_claim_returns_the_only_lease() {
    use std::sync::atomic::Ordering;

    for cancel in [true, false] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_first", "test-first");
        let account = ProviderAccountId::new("acct_first").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load(account.as_str(), 0);
        let affinity = Arc::new(MemorySessionAffinity::with_claim_barrier(2));
        let selector = selector_with_affinity(&store, leases.clone(), affinity.clone())
            .with_account_concurrency(capacity_handle(&["acct_first"], 1));
        let key = ProviderSessionAffinityKey::try_new("pending-claim").unwrap();
        let context = round_robin_attempt();
        let mut pending = Box::pin(capacity_select(&selector, &context, Some(&key)));
        assert!(futures::poll!(&mut pending).is_pending());
        let in_flight = || leases.capacity.signals.lock().unwrap()[&account].in_flight;
        assert_eq!(in_flight(), 1);
        if cancel {
            context.cancellation().cancel();
            assert!(matches!(
                pending.await,
                Err(CredentialSelectionError::Cancelled)
            ));
        } else {
            assert!(matches!(
                pending.await,
                Err(CredentialSelectionError::SessionBound(_))
            ));
        }
        assert_eq!(affinity.binding_count(), 0);
        assert_eq!(in_flight(), 0);
        let selected = capacity_select(&selector, &round_robin_attempt(), None)
            .await
            .expect("reuse the only slot");
        assert_eq!(selected.account_id(), &account);
        assert_eq!(in_flight(), 1);
    }
}

async fn mismatched_oauth_store() -> Arc<MemoryAccountStore> {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "test-first");
    let original = store.account("acct_first").unwrap();
    let loaded = store.load_current_credential(original.id()).await.unwrap();
    store
        .repository()
        .decode_runtime_credential(&loaded)
        .unwrap();
    let with_kind = |kind: &str| {
        ProviderAccount::new(
            original.id().clone(),
            original.provider().clone(),
            original.name().to_owned(),
            original.upstream_user_id().map(str::to_owned),
            kind.to_owned(),
            original.revision(),
            original.access_token_expires_at(),
        )
        .with_profile(
            original.email().map(str::to_owned),
            original.upstream_account_id().map(str::to_owned),
            original.plan_type().map(str::to_owned),
        )
        .with_account_facts(
            true,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        )
        .with_refresh_schedule(original.has_refresh_token(), original.next_refresh_at())
    };
    assert_eq!(with_kind("oauth"), original);
    let account = with_kind("unknown");
    store.delete_account(original.id()).await.unwrap();
    store
        .create_account(gateway_core::account::NewProviderAccount {
            model_access: Some(account.model_access().clone()),
            account,
            credential: loaded.credential,
        })
        .await
        .unwrap();
    store
}

#[tokio::test]
async fn runtime_rejects_mismatched_oauth_account_kind() {
    let store = mismatched_oauth_store().await;
    let account = store.account("acct_first").unwrap();
    assert!(matches!(
        store.repository().load_runtime_credential(&account).await,
        Err(provider_openai::credential::CredentialRepositoryError::InvalidCredentialData(_))
    ));
}

#[tokio::test]
async fn selector_excludes_mismatched_oauth_account_before_leasing() {
    let store = mismatched_oauth_store().await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, leases.clone());
    let result = capacity_select(&selector, &round_robin_attempt(), None).await;
    assert!(matches!(
        result,
        Err(CredentialSelectionError::NoEligibleCredential)
    ));
    assert!(leases.requests.lock().unwrap().is_empty());
    assert_eq!(
        store
            .credential_loads
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[tokio::test(start_paused = true)]
async fn binding_storage_deadlines_cover_direct_and_wait_admission() {
    for wait in [false, true] {
        for operation in ["load_binding", "claim", "renew"] {
            for delay in [250, 750] {
                let store = Arc::new(MemoryAccountStore::default());
                create_account(&store, "acct_primary", "at-primary");
                let leases = Arc::new(TestLeaseCoordinator::default());
                leases
                    .capacity
                    .enabled
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                leases.capacity.set_load("acct_primary", 0);
                let affinity = Arc::new(MemorySessionAffinity::with_delayed_operation(
                    operation,
                    Duration::from_millis(delay),
                ));
                let key = ProviderSessionAffinityKey::try_new("binding-deadline").unwrap();
                if operation == "renew" {
                    affinity.seed_binding(
                        &ProviderKind::new("openai").unwrap(),
                        key.expose_to_store(),
                        ProviderAccountId::new("acct_primary").unwrap(),
                    );
                }
                let selector =
                    selector_with_affinity(&store, Arc::clone(&leases), Arc::clone(&affinity))
                        .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
                let attempt = attempt(BTreeSet::new()).with_request_tuning(
                    gateway_core::routing::RequestTuning {
                        account_busy_wait_enabled: wait,
                        ..Default::default()
                    },
                );
                let result = capacity_select(&selector, &attempt, Some(&key)).await;
                if delay == 250 {
                    drop(result.expect("500ms budget permits storage jitter"));
                } else {
                    assert!(
                        matches!(result, Err(CredentialSelectionError::SessionBound(_))),
                        "wait={wait}, operation={operation}: {result:?}"
                    );
                    assert_eq!(affinity.binding_count(), usize::from(operation == "renew"));
                }
                assert_eq!(
                    leases.capacity.signals.lock().unwrap()
                        [&ProviderAccountId::new("acct_primary").unwrap()]
                        .in_flight,
                    0
                );
            }
        }
    }
}

#[tokio::test]
async fn binding_renewal_race_reloads_the_winner_on_both_admission_paths() {
    for wait in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        create_account(&store, "acct_other", "at-winner");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases
            .capacity
            .enabled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        leases.capacity.set_load("acct_primary", 0);
        leases.capacity.set_load("acct_other", 0);
        let affinity = Arc::new(MemorySessionAffinity::default());
        let key = ProviderSessionAffinityKey::try_new("binding-race").unwrap();
        let provider = ProviderKind::new("openai").unwrap();
        affinity.seed_binding(
            &provider,
            key.expose_to_store(),
            ProviderAccountId::new("acct_primary").unwrap(),
        );
        *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new({
            let affinity = Arc::clone(&affinity);
            let key = key.clone();
            move || {
                affinity.seed_binding(
                    &provider,
                    key.expose_to_store(),
                    ProviderAccountId::new("acct_other").unwrap(),
                )
            }
        }));
        let selector = selector_with_affinity(&store, Arc::clone(&leases), Arc::clone(&affinity))
            .with_account_concurrency(capacity_handle(&["acct_primary", "acct_other"], 1));
        let attempt =
            attempt(BTreeSet::new()).with_request_tuning(gateway_core::routing::RequestTuning {
                account_busy_wait_enabled: wait,
                ..Default::default()
            });
        let selected = capacity_select(&selector, &attempt, Some(&key))
            .await
            .expect("binding race must reselect the current winner");
        assert_eq!(
            selected.account().id().as_str(),
            "acct_other",
            "wait={wait}"
        );
        drop(selected);
        assert!(
            leases
                .capacity
                .signals
                .lock()
                .unwrap()
                .values()
                .all(|signal| signal.in_flight == 0)
        );
    }
}

async fn corrupt_credential(store: &MemoryAccountStore, id: &str) {
    use gateway_core::account::{NewProviderAccount, PlaintextCredential};

    let account = store.account(id).expect("account");
    store.delete_account(account.id()).await.unwrap();
    store
        .create_account(NewProviderAccount {
            account,
            credential: PlaintextCredential::new(Default::default()),
            model_access: None,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn corrupt_candidate_is_skipped_before_admitting_the_healthy_binding() {
    use std::sync::atomic::Ordering;

    for waiting in [false, true] {
        for bound in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_original", "at-original");
            create_account(&store, "acct_other", "at-other");
            store.set_scheduling("acct_original", None, AccountWeight::new(100).unwrap());
            store.set_scheduling("acct_other", None, AccountWeight::new(1).unwrap());
            corrupt_credential(&store, "acct_original").await;
            let original = store.account("acct_original").unwrap();
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            let affinity = Arc::new(MemorySessionAffinity::default());
            let provider = ProviderKind::new("openai").unwrap();
            let key = ProviderSessionAffinityKey::try_new("corrupt-candidate").unwrap();
            if bound {
                affinity
                    .bind(&provider, &key, original.id(), Duration::from_secs(60))
                    .await
                    .unwrap();
            }
            let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity.clone())
                .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 2));
            let mut attempt = attempt(BTreeSet::new());
            if waiting {
                attempt = attempt.with_request_tuning(capacity_tuning());
            }
            let lease = capacity_select(&selector, &attempt, Some(&key))
                .await
                .expect("healthy candidate must remain selectable");
            assert_eq!(lease.account_id().as_str(), "acct_other");
            assert_eq!(store.account("acct_original"), Some(original.clone()));
            assert_eq!(affinity.renewal_ttls().len(), usize::from(bound));
            assert_eq!(
                affinity.load(&provider, &key).await.unwrap(),
                Some(lease.account_id().clone())
            );
            if bound {
                assert_eq!(lease.escape_reason(), Some("hard_unavailable"));
                assert!(lease.account_switch());
                assert!(!lease.affinity_hit());
            }
            assert_eq!(
                leases.requests.lock().unwrap().len(),
                if waiting { 2 } else { 1 }
            );
            assert_eq!(
                leases
                    .capacity
                    .signals
                    .lock()
                    .unwrap()
                    .get(original.id())
                    .map_or(0, |signals| signals.in_flight),
                0
            );
            assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
            drop(lease);
            assert!(
                leases
                    .capacity
                    .signals
                    .lock()
                    .unwrap()
                    .values()
                    .all(|signal| signal.in_flight == 0)
            );
        }
    }
}

#[tokio::test]
async fn corrupt_required_native_and_replay_owner_candidates_never_switch_accounts() {
    use std::sync::atomic::Ordering;

    for waiting in [false, true] {
        for pin in ["required", "native", "replay_owner"] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_original", "at-original");
            create_account(&store, "acct_other", "at-other");
            corrupt_credential(&store, "acct_original").await;
            let original = store.account("acct_original").unwrap();
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            let affinity = Arc::new(MemorySessionAffinity::default());
            let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity.clone())
                .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 2));
            let mut attempt = if pin != "required" {
                AttemptContext::new(
                    RequestAttemptContext::new(
                        ModelRequestId::new("req_corrupt_native").unwrap(),
                        ClientApiKeyId::new("key_codex_contract").unwrap(),
                    ),
                    NonZeroU32::MIN,
                    SystemTime::now() + Duration::from_secs(30),
                    account_policy(),
                    AccountAttemptContext::new(
                        BTreeSet::new(),
                        None,
                        (pin == "replay_owner").then(|| {
                            gateway_core::engine::ProviderAccountStateOwner::new(
                                ProviderKind::new("openai").unwrap(),
                                original.id().clone(),
                            )
                        }),
                    )
                    .with_account_scope(contract_account_scope()),
                    Some(ContinuationBinding::Pinned(NativeContinuationPin::new(
                        PreviousResponseId::new("previous-response"),
                        PreviousResponseId::new("upstream-response"),
                        ClientApiKeyId::new("key_codex_contract").unwrap(),
                        ProviderKind::new("openai").unwrap(),
                        original.id().clone(),
                    ))),
                    CancellationToken::new(),
                )
                .with_continuation_attempt(if pin == "replay_owner" {
                    gateway_core::engine::ContinuationAttempt::ReplayOwner
                } else {
                    gateway_core::engine::ContinuationAttempt::Native
                })
            } else {
                attempt_with_required(BTreeSet::new(), Some(original.id().clone()))
            };
            if waiting {
                attempt = attempt.with_request_tuning(capacity_tuning());
            }
            let key = ProviderSessionAffinityKey::try_new("corrupt-pinned").unwrap();
            let error = capacity_select(&selector, &attempt, Some(&key))
                .await
                .expect_err("corruption must not relax a fixed owner");
            match error {
                CredentialSelectionError::PinnedAccount { source, owner_lost } if waiting => {
                    assert!(!owner_lost);
                    assert!(matches!(
                        *source,
                        CredentialSelectionError::InvalidCredential(_)
                    ));
                }
                CredentialSelectionError::InvalidCredential(_) if !waiting => {}
                error => panic!("unexpected pinned failure: {error}"),
            }
            assert_eq!(store.account("acct_original"), Some(original));
            assert_eq!(affinity.binding_count(), 0);
            let requests = leases.requests.lock().unwrap();
            assert_eq!(requests.len(), usize::from(waiting));
            if waiting {
                assert_eq!(requests[0].account_id().as_str(), "acct_original");
            }
            assert!(
                leases
                    .capacity
                    .signals
                    .lock()
                    .unwrap()
                    .values()
                    .all(|signal| signal.in_flight == 0)
            );
        }
    }
}

#[tokio::test]
async fn corrupt_candidates_do_not_exhaust_the_snapshot_rescan_budget() {
    use std::sync::atomic::Ordering;

    let broken = [
        "acct_original",
        "acct_primary",
        "acct_fallback",
        "acct_first",
    ];
    for waiting in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        for (index, id) in broken.iter().enumerate() {
            create_account(&store, id, "at-corrupt-candidate");
            store.set_scheduling(
                id,
                None,
                AccountWeight::new(100 - u16::try_from(index).unwrap()).unwrap(),
            );
            corrupt_credential(&store, id).await;
        }
        create_account(&store, "acct_other", "at-other");
        store.set_scheduling("acct_other", None, AccountWeight::new(1).unwrap());
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        let selector =
            selector(&store, Arc::clone(&leases)).with_account_concurrency(capacity_handle(
                &[
                    "acct_original",
                    "acct_primary",
                    "acct_fallback",
                    "acct_first",
                    "acct_other",
                ],
                2,
            ));
        let mut attempt = attempt(BTreeSet::new());
        if waiting {
            attempt = attempt.with_request_tuning(capacity_tuning());
        }
        let lease = capacity_select(&selector, &attempt, None).await.unwrap();
        assert_eq!(lease.account_id().as_str(), "acct_other");
        assert_eq!(
            leases.requests.lock().unwrap().len(),
            if waiting { 5 } else { 1 }
        );
        assert_eq!(leases.capacity.state_reads.load(Ordering::SeqCst), 1);
        drop(lease);
        assert!(
            leases
                .capacity
                .signals
                .lock()
                .unwrap()
                .values()
                .all(|signal| signal.in_flight == 0)
        );
    }
}

#[tokio::test]
async fn immediate_snapshot_conflict_reloads_facts_before_reserving_capacity() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original", "fixture");
    let changed = Arc::clone(&store);
    *store.before_credential_load.lock().unwrap() = Some(Box::new(move || {
        changed.set_scheduling(
            "acct_original",
            Some(AccountConcurrencyLimit::new(1).unwrap()),
            AccountWeight::new(75).unwrap(),
        );
    }));
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let attempt = attempt(BTreeSet::new());
    let lease = capacity_select(&selector, &attempt, None).await.unwrap();
    assert_eq!(lease.account().weight(), AccountWeight::new(75).unwrap());
    assert_eq!(store.credential_loads.load(Ordering::SeqCst), 2);
    assert_eq!(leases.requests.lock().unwrap().len(), 1);
    assert_eq!(leases.requests.lock().unwrap()[0].max_concurrent().get(), 1);
}

#[tokio::test]
async fn quota_observation_only_update_does_not_restart_selection() {
    use std::sync::atomic::Ordering;
    for during_acquire in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "fixture");
        let account = store.account("acct_original").unwrap();
        let observed = SystemTime::now();
        store
            .apply_quota_access(QuotaAccessChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                state: QuotaState::allowed(observed),
            })
            .await
            .unwrap();
        let changed = Arc::clone(&store);
        let advance: Box<dyn FnOnce() + Send + Sync> = Box::new(move || {
            block_on(changed.apply_quota_access(QuotaAccessChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                state: QuotaState::allowed(observed + Duration::from_secs(1)),
            }))
            .unwrap();
        });
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        if during_acquire {
            *leases.capacity.after_acquire.lock().unwrap() = Some(advance);
        } else {
            *store.before_credential_load.lock().unwrap() = Some(advance);
        }
        let selector = selector(&store, Arc::clone(&leases));
        let lease = capacity_select(&selector, &attempt(BTreeSet::new()), None)
            .await
            .unwrap();
        assert_eq!(lease.account_id().as_str(), "acct_original");
        assert_eq!(leases.requests.lock().unwrap().len(), 1);
        assert_eq!(store.credential_loads.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn waiting_snapshot_conflicts_allow_three_retries_and_preserve_the_error() {
    use std::sync::atomic::Ordering;
    for conflicts in [3, 4] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "fixture");
        store
            .credential_conflicts
            .store(conflicts, Ordering::SeqCst);
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        let selector = selector(&store, Arc::clone(&leases))
            .with_account_concurrency(capacity_handle(&["acct_original"], 2));
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        let result = capacity_select(&selector, &attempt, None).await;
        if conflicts == 3 {
            assert_eq!(result.unwrap().account_id().as_str(), "acct_original");
        } else {
            assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountSnapshotChanged)
            ));
        }
        assert_eq!(store.credential_loads.load(Ordering::SeqCst), 4);
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        assert!(
            leases
                .capacity
                .signals
                .lock()
                .unwrap()
                .values()
                .all(|signal| signal.in_flight == 0)
        );
    }
}

#[tokio::test]
async fn exhausted_queue_clock_allows_immediate_admission_but_cannot_start_another_wait() {
    use std::sync::atomic::Ordering;
    for busy in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "fixture");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        if busy {
            leases.capacity.set_load("acct_original", 2);
        }
        let selector = selector(&store, Arc::clone(&leases))
            .with_account_concurrency(capacity_handle(&["acct_original"], 2));
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        attempt.account_wait_budget().unwrap().expire();
        let result = capacity_select(&selector, &attempt, None).await;
        if busy {
            assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountWait(
                    provider_openai::credential::AccountWaitFailure::Timeout
                ))
            ));
        } else {
            assert_eq!(result.unwrap().account_id().as_str(), "acct_original");
        }
        assert!(leases.capacity.waits.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn immediate_snapshot_conflict_is_bounded_without_consuming_a_lease() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original", "fixture");
    store.credential_conflicts.store(10, Ordering::SeqCst);
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let error = capacity_select(&selector, &attempt(BTreeSet::new()), None)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        CredentialSelectionError::AccountSnapshotChanged
    ));
    assert_eq!(store.credential_loads.load(Ordering::SeqCst), 4);
    assert!(leases.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn immediate_selection_rechecks_disable_during_lease_acquisition() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original", "fixture");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let changed = Arc::clone(&store);
    *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || {
        block_on(changed.set_enabled(&ProviderAccountId::new("acct_original").unwrap(), false))
            .unwrap();
    }));
    let affinity = Arc::new(MemorySessionAffinity::default());
    let selector = selector_with_affinity(&store, Arc::clone(&leases), Arc::clone(&affinity));
    let key = ProviderSessionAffinityKey::try_new("disable-during-acquire").unwrap();
    let result = capacity_select(&selector, &attempt(BTreeSet::new()), Some(&key)).await;
    assert!(matches!(
        result,
        Err(CredentialSelectionError::NoEligibleCredential)
    ));
    assert_eq!(leases.requests.lock().unwrap().len(), 1);
    assert_eq!(
        leases.capacity.signals.lock().unwrap()[&ProviderAccountId::new("acct_original").unwrap()]
            .in_flight,
        0
    );
    assert_eq!(affinity.binding_count(), 0);
}

#[tokio::test]
async fn immediate_saturation_and_lease_race_without_hint_remain_capacity_errors() {
    use std::sync::atomic::Ordering;
    for race in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "fixture");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases
            .capacity
            .set_load("acct_original", if race { 0 } else { 2 });
        leases.capacity.race_busy.store(race, Ordering::SeqCst);
        let selector = selector(&store, Arc::clone(&leases));
        let error = capacity_select(&selector, &attempt(BTreeSet::new()), None)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            CredentialSelectionError::CapacityUnavailable { retry_after: None }
        ));
    }
}

#[tokio::test]
async fn strict_binding_precedes_smart_switchback_weight_on_both_paths() {
    use gateway_core::account::scheduling::SmartSchedulingConfig;
    for waiting in [false, true] {
        for (switchback, required, expected) in [
            (false, false, "acct_original"),
            (true, false, "acct_original"),
            (true, true, "acct_original"),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_original", "original-fixture");
            create_account(&store, "acct_other", "other-fixture");
            store.set_scheduling("acct_original", None, AccountWeight::new(1).unwrap());
            store.set_scheduling("acct_other", None, AccountWeight::new(90).unwrap());
            let leases = Arc::new(TestLeaseCoordinator::default());
            let affinity = Arc::new(MemorySessionAffinity::default());
            let key = ProviderSessionAffinityKey::try_new("smart-switchback").unwrap();
            affinity
                .bind(
                    &ProviderKind::new("openai").unwrap(),
                    &key,
                    &ProviderAccountId::new("acct_original").unwrap(),
                    Duration::from_secs(60),
                )
                .await
                .unwrap();
            let selector = selector_with_affinity(&store, leases, affinity)
                .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 2));
            let tuning = gateway_core::routing::RequestTuning {
                account_busy_wait_enabled: waiting,
                smart_scheduling: SmartSchedulingConfig::new(
                    [1.0, 0.8, 1.0, 0.5, 0.0, 0.0],
                    switchback,
                )
                .unwrap(),
                ..Default::default()
            };
            let attempt = attempt_with_required(
                BTreeSet::new(),
                required.then(|| ProviderAccountId::new("acct_original").unwrap()),
            )
            .with_request_tuning(tuning);
            let lease = capacity_select(&selector, &attempt, Some(&key))
                .await
                .unwrap();
            assert_eq!(
                lease.account_id().as_str(),
                expected,
                "waiting={waiting}, switchback={switchback}, required={required}"
            );
        }
    }
}

#[tokio::test]
async fn capacity_wait_corrupt_promotions_preserve_rescans_deadline_and_cleanup() {
    use gateway_core::engine::AccountWaitMode;
    use std::sync::atomic::Ordering;

    let ids = [
        "acct_original",
        "acct_primary",
        "acct_fallback",
        "acct_other",
    ];
    for entry in ["fallback", "sticky", "raced-sticky", "ready-sticky"] {
        for ending in ["success", "cancel-wait", "cancel-promoted"] {
            let store = Arc::new(MemoryAccountStore::default());
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            for (index, id) in ids.iter().enumerate() {
                create_account(&store, id, "at-wait-candidate");
                store.set_scheduling(
                    id,
                    None,
                    AccountWeight::new(100 - u16::try_from(index).unwrap()).unwrap(),
                );
                if index < 3 {
                    corrupt_credential(&store, id).await;
                }
                leases.capacity.set_load(id, 1);
            }
            let original_accounts = ids.map(|id| store.account(id).unwrap());
            if entry == "raced-sticky" {
                // The original is Ready in the snapshot, but loses execution admission.
                leases.capacity.set_load(ids[0], 0);
                leases.capacity.race_busy.store(true, Ordering::SeqCst);
            } else if entry == "ready-sticky" {
                // The original becomes Ready between the Busy snapshot and wait entry.
                let capacity = Arc::clone(&leases.capacity);
                *leases.capacity.after_state_load.lock().unwrap() = Some(Box::new(move || {
                    capacity.set_load("acct_original", 0);
                }));
            }
            let bound = entry != "fallback";
            let affinity = Arc::new(MemorySessionAffinity::default());
            let provider = ProviderKind::new("openai").unwrap();
            let key = ProviderSessionAffinityKey::try_new("corrupt-wait-promotion").unwrap();
            if bound {
                affinity
                    .bind(
                        &provider,
                        &key,
                        original_accounts[0].id(),
                        Duration::from_secs(60),
                    )
                    .await
                    .unwrap();
            }
            let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity.clone())
                .with_account_concurrency(capacity_handle(&ids, 1));
            let attempt = attempt(BTreeSet::new()).with_request_tuning(
                gateway_core::routing::RequestTuning {
                    account_concurrency_wait_timeout_seconds: 5,
                    ..capacity_tuning()
                },
            );
            let selected = capacity_select(&selector, &attempt, Some(&key));
            tokio::pin!(selected);
            let first_queued = usize::from(entry == "ready-sticky");
            let mut deadline = None;
            for (index, id) in ids.iter().enumerate().skip(first_queued) {
                let queued = index + 1 - first_queued;
                tokio::select! {
                    result = &mut selected => {
                        panic!("{entry}/{ending}: must reach queue {queued}: {result:?}");
                    }
                    () = async {
                        tokio::time::timeout(Duration::from_secs(2), async {
                            while leases.capacity.waits.lock().unwrap().len() < queued
                                || leases.capacity.waiting.load(Ordering::SeqCst) == 0
                            {
                                tokio::task::yield_now().await;
                            }
                        })
                        .await
                        .expect("next candidate reaches its own queue");
                    } => {}
                }
                assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
                {
                    let waits = leases.capacity.waits.lock().unwrap();
                    assert_eq!(waits.len(), queued, "{entry}/{ending}");
                    let wait = &waits[queued - 1];
                    assert_eq!(wait.account_id().as_str(), *id, "{entry}/{ending}");
                    assert_eq!(
                        wait.mode(),
                        if index == 0 && bound {
                            AccountWaitMode::Sticky
                        } else {
                            AccountWaitMode::Fallback
                        },
                    );
                    assert_eq!(*deadline.get_or_insert(wait.deadline()), wait.deadline());
                    assert!(wait.deadline() < attempt.deadline().at().expect("finite deadline"));
                }
                {
                    let signals = leases.capacity.signals.lock().unwrap();
                    for skipped in &original_accounts[..index] {
                        assert_eq!(
                            signals[skipped.id()].in_flight,
                            0,
                            "{entry}/{ending}: corrupt promotion must release execution",
                        );
                    }
                }
                assert!(affinity.renewal_ttls().is_empty());
                assert_eq!(affinity.binding_count(), usize::from(bound));
                if index < 3 {
                    // Only the queued target is freed, so each bad credential uses try_promote.
                    leases.capacity.race_busy.store(false, Ordering::SeqCst);
                    leases.capacity.set_load(id, 0);
                }
            }
            assert_eq!(
                leases.capacity.safe_acquires.load(Ordering::SeqCst),
                match entry {
                    "raced-sticky" => 2,
                    "ready-sticky" => 1,
                    _ => 0,
                },
                "queued corrupt candidates must not use the ready acquisition path",
            );
            assert!(leases.capacity.promotions.load(Ordering::SeqCst) >= 3 - first_queued);
            assert_eq!(leases.capacity.state_reads.load(Ordering::SeqCst), 1);

            if ending == "cancel-wait" {
                attempt.cancellation().cancel();
            } else {
                if ending == "cancel-promoted" {
                    let store = Arc::clone(&store);
                    *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || {
                        store.pause_account_read.store(true, Ordering::SeqCst);
                    }));
                }
                leases.capacity.set_load(ids[3], 0);
                if ending == "cancel-promoted" {
                    tokio::select! {
                        result = &mut selected => panic!("must pause after promotion: {result:?}"),
                        () = async {
                            tokio::time::timeout(Duration::from_secs(2), async {
                                while leases.capacity.waiting.load(Ordering::SeqCst) != 0 {
                                    tokio::task::yield_now().await;
                                }
                            })
                            .await
                            .expect("healthy candidate promotes before cancellation");
                        } => {}
                    }
                    assert!(store.pause_account_read.load(Ordering::SeqCst));
                    assert_eq!(
                        leases.capacity.signals.lock().unwrap()[original_accounts[3].id()]
                            .in_flight,
                        1,
                    );
                    attempt.cancellation().cancel();
                }
            }
            let result = tokio::time::timeout(Duration::from_secs(2), selected)
                .await
                .expect("selection terminates");
            if ending == "success" {
                let lease = result.expect("three corrupt promotions must not consume rescans");
                assert_eq!(lease.account_id().as_str(), ids[3]);
                assert_eq!(lease.capacity_snapshot().unwrap().used_slots(), 1);
                if bound {
                    assert_eq!(lease.escape_reason(), Some("hard_unavailable"));
                    assert!(lease.account_switch());
                    assert!(!lease.affinity_hit());
                }
                drop(lease);
            } else {
                assert!(matches!(result, Err(CredentialSelectionError::Cancelled)));
            }
            store.pause_account_read.store(false, Ordering::SeqCst);
            assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
            assert_eq!(
                affinity.load(&provider, &key).await.unwrap(),
                if ending == "success" {
                    Some(original_accounts[3].id().clone())
                } else if bound {
                    Some(original_accounts[0].id().clone())
                } else {
                    None
                },
            );
            assert_eq!(
                affinity.renewal_ttls().len(),
                usize::from(bound && ending == "success")
            );
            for (index, account) in original_accounts.iter().enumerate() {
                assert_eq!(store.account(ids[index]).as_ref(), Some(account));
                assert_eq!(
                    leases.capacity.signals.lock().unwrap()[account.id()].in_flight,
                    u32::from(index == 3 && ending == "cancel-wait"),
                    "cleanup must release only this request's execution ownership",
                );
            }
        }
    }
}

#[tokio::test]
async fn corrupt_candidate_skip_never_admits_disabled_or_out_of_scope_accounts() {
    for waiting in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "at-original");
        create_account(&store, "acct_other", "at-other");
        create_account(&store, "acct_outside_frozen_scope", "at-outside");
        corrupt_credential(&store, "acct_original").await;
        let disabled = ProviderAccountId::new("acct_other").unwrap();
        store.set_enabled(&disabled, false).await.unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        let selector =
            selector(&store, Arc::clone(&leases)).with_account_concurrency(capacity_handle(
                &["acct_original", "acct_other", "acct_outside_frozen_scope"],
                2,
            ));
        let mut attempt = attempt(BTreeSet::new());
        if waiting {
            attempt = attempt.with_request_tuning(capacity_tuning());
        }
        assert!(matches!(
            capacity_select(&selector, &attempt, None).await,
            Err(CredentialSelectionError::NoEligibleCredential)
        ));
        let requests = leases.requests.lock().unwrap();
        assert_eq!(requests.len(), usize::from(waiting));
        if waiting {
            assert_eq!(requests[0].account_id().as_str(), "acct_original");
        }
        assert!(!store.account("acct_other").unwrap().enabled());
    }
}

#[tokio::test]
async fn disabled_corrupt_diagnostic_does_not_fall_back_or_enable_the_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_other", "at-other");
    corrupt_credential(&store, "acct_primary").await;
    let id = ProviderAccountId::new("acct_primary").unwrap();
    store.set_enabled(&id, false).await.unwrap();
    let original = store.account("acct_primary").unwrap();
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_corrupt_diagnostic").unwrap(),
            ClientApiKeyId::new("key_codex_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::diagnostic(BTreeSet::new(), id, None),
        None,
        CancellationToken::new(),
    );
    assert!(matches!(
        capacity_select(&selector, &attempt, None).await,
        Err(CredentialSelectionError::InvalidCredential(_))
    ));
    assert_eq!(store.account("acct_primary"), Some(original));
    let requests = leases.requests.lock().unwrap();
    assert!(
        requests.is_empty(),
        "invalid credential must not reserve diagnostic capacity"
    );
}

#[tokio::test]
async fn capacity_wait_sticky_holds_original_before_an_idle_alternative_and_does_not_advance_rr() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_original", "at-original");
    create_account(&store, "acct_other", "at-other");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load("acct_original", 1);
    let affinity = Arc::new(MemorySessionAffinity::default());
    let key = ProviderSessionAffinityKey::try_new("wait-original").unwrap();
    affinity
        .bind(
            &ProviderKind::new("openai").unwrap(),
            &key,
            &ProviderAccountId::new("acct_original").unwrap(),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity)
        .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 1));
    let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, Some(&key));
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must wait for original: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    assert!(leases.requests.lock().unwrap().is_empty());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
    {
        let waits = leases.capacity.waits.lock().unwrap();
        assert_eq!(
            waits[0].mode(),
            gateway_core::engine::AccountWaitMode::Sticky
        );
        assert_eq!(waits[0].max_waiting().get(), 10);
        assert!(waits[0].deadline() <= attempt.deadline().at().expect("finite deadline"));
    }
    leases.capacity.set_load("acct_original", 0);
    let lease = selected.await.unwrap();
    assert_eq!(lease.account_id().as_str(), "acct_original");
    assert!(lease.affinity_hit());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(leases.capacity.state_reads.load(Ordering::SeqCst), 1);
    assert!(leases.capacity.signal_reads.load(Ordering::SeqCst) >= 3);
    assert_eq!(lease.capacity_snapshot().unwrap().used_slots(), 1);
    assert_eq!(lease.capacity_snapshot().unwrap().total_slots(), 2);
    drop(lease);
    assert_eq!(
        leases.capacity.signals.lock().unwrap()[&ProviderAccountId::new("acct_original").unwrap()]
            .in_flight,
        0
    );
}

#[tokio::test]
async fn capacity_wait_fallback_accepts_busy_snapshot_and_busy_without_retry_hint() {
    use std::sync::atomic::Ordering;
    for race in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        create_account(&store, "acct_other", "at-other");
        persist_credential_state(
            &store,
            &store.account("acct_other").unwrap(),
            CredentialState::Invalid,
        );
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_primary", u32::from(!race));
        leases.capacity.race_busy.store(race, Ordering::SeqCst);
        let selector = selector(&store, Arc::clone(&leases))
            .with_account_concurrency(capacity_handle(&["acct_primary", "acct_other"], 1));
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        let selected = capacity_select(&selector, &attempt, None);
        tokio::pin!(selected);
        tokio::select! {
            result = &mut selected => panic!("busy must queue: {result:?}"),
            () = wait_until_queued(&leases) => {}
        }
        {
            let waits = leases.capacity.waits.lock().unwrap();
            assert_eq!(waits.len(), 1);
            assert_eq!(
                waits[0].mode(),
                gateway_core::engine::AccountWaitMode::Fallback
            );
            assert_eq!(waits[0].max_waiting().get(), 10);
        }
        leases.capacity.set_load("acct_primary", 0);
        leases.capacity.race_busy.store(false, Ordering::SeqCst);
        let lease = selected.await.unwrap();
        assert_eq!(lease.account_id().as_str(), "acct_primary");
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    }
}

fn interval_wait_attempt(
    interval: Duration,
    tuning: gateway_core::routing::RequestTuning,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(format!("req_fallback_interval_{}", uuid::Uuid::new_v4())).unwrap(),
            ClientApiKeyId::new("key_codex_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        AccountSelectionPolicy::new(RotationStrategy::Sticky, NonZeroU32::MIN, interval),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(tuning)
}

#[tokio::test]
async fn capacity_wait_fallback_interval_rechecks_and_releases() {
    use gateway_core::engine::AccountWaitMode;
    use provider_openai::credential::AccountWaitFailure;
    use std::sync::atomic::Ordering;

    for scenario in [
        "ready",
        "busy",
        "busy-to-interval",
        "interval-to-busy",
        "contention",
        "disabled",
        "invalid",
        "cooldown",
        "cancel",
        "full",
        "timeout",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        create_account(&store, "acct_other", "at-other");
        persist_credential_state(
            &store,
            &store.account("acct_other").unwrap(),
            CredentialState::Invalid,
        );
        let id = ProviderAccountId::new("acct_primary").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load(
            "acct_primary",
            u32::from(matches!(scenario, "busy" | "busy-to-interval")),
        );
        leases
            .capacity
            .full
            .store(scenario == "full", Ordering::SeqCst);
        let started = SystemTime::now();
        leases
            .capacity
            .signals
            .lock()
            .unwrap()
            .get_mut(&id)
            .unwrap()
            .last_started_at = (scenario != "busy-to-interval").then_some(started);
        let cooldowns = Arc::new(MemoryCooldownPort::new());
        let selector = selector_with_runtime(
            &store,
            Arc::clone(&leases),
            Arc::new(MemorySessionAffinity::default()),
            Arc::new(AccountFeedbackStats::default()),
            cooldowns,
        )
        .with_account_concurrency(capacity_handle(&["acct_primary", "acct_other"], 1));
        let interval = Duration::from_millis(250);
        let attempt = interval_wait_attempt(
            interval,
            gateway_core::routing::RequestTuning {
                max_waiting_per_account: 7,
                account_concurrency_wait_timeout_seconds: 1,
                ..capacity_tuning()
            },
        );
        let selected = capacity_select(&selector, &attempt, None);
        tokio::pin!(selected);
        let mut earliest_start = started + interval;
        if scenario != "full" {
            tokio::select! {
                result = &mut selected => panic!("interval must queue ({scenario}): {result:?}"),
                () = wait_until_queued(&leases) => {}
            }
            assert!(
                leases.requests.lock().unwrap().is_empty(),
                "no early execution"
            );
            match scenario {
                "busy" => leases.capacity.set_load("acct_primary", 0),
                "interval-to-busy" => {
                    leases.capacity.set_load("acct_primary", 1);
                    tokio::select! {
                        result = &mut selected => panic!("capacity must remain enforced: {result:?}"),
                        () = tokio::time::sleep(Duration::from_millis(300)) => {}
                    }
                    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
                    leases.capacity.set_load("acct_primary", 0);
                }
                "contention" | "timeout" | "busy-to-interval" => {
                    let next_start = SystemTime::now()
                        + if scenario == "timeout" {
                            Duration::from_secs(5)
                        } else {
                            Duration::from_millis(100)
                        };
                    leases
                        .capacity
                        .signals
                        .lock()
                        .unwrap()
                        .get_mut(&id)
                        .unwrap()
                        .last_started_at = Some(next_start);
                    earliest_start = next_start + interval;
                    leases.capacity.set_load("acct_primary", 0);
                }
                "disabled" => store.set_enabled(&id, false).await.unwrap(),
                "invalid" => persist_credential_state(
                    &store,
                    &store.account("acct_primary").unwrap(),
                    CredentialState::Invalid,
                ),
                "cooldown" => selector
                    .record_failure(
                        &store.account("acct_primary").unwrap(),
                        &store.authentication(store.account("acct_primary").unwrap().id()),
                        None,
                        CodexAccountFailure::RateLimited {
                            retry_after: Some(Duration::from_secs(30)),
                        },
                        None,
                    )
                    .await
                    .unwrap(),
                "cancel" => attempt.cancellation().cancel(),
                _ => {}
            }
        }
        let result = tokio::time::timeout(Duration::from_secs(3), selected)
            .await
            .unwrap();
        match scenario {
            "cancel" => assert!(matches!(result, Err(CredentialSelectionError::Cancelled))),
            "full" => assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountWait(
                    AccountWaitFailure::QueueFull
                ))
            )),
            "timeout" => assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountWait(
                    AccountWaitFailure::Timeout
                ))
            )),
            "disabled" | "invalid" | "cooldown" => assert!(matches!(
                result,
                Err(CredentialSelectionError::NoEligibleCredential)
            )),
            _ => {
                let lease = result.unwrap();
                assert_eq!(lease.account_id(), &id);
                assert!(
                    SystemTime::now() >= earliest_start,
                    "must respect the latest interval"
                );
                assert_eq!(leases.capacity.signals.lock().unwrap()[&id].in_flight, 1);
                drop(lease);
            }
        }
        let waits = leases.capacity.waits.lock().unwrap();
        assert_eq!(
            waits.len(),
            1,
            "{scenario}: do not restart the queue/deadline"
        );
        assert_eq!(waits[0].mode(), AccountWaitMode::Fallback);
        assert_eq!(waits[0].max_waiting().get(), 7);
        assert!(waits[0].deadline() <= started + Duration::from_secs(2));
        assert_eq!(
            leases.capacity.waiting.load(Ordering::SeqCst),
            0,
            "{scenario}"
        );
        assert_eq!(
            leases.capacity.signals.lock().unwrap()[&id].in_flight,
            0,
            "{scenario}"
        );
    }
}

#[tokio::test]
async fn capacity_wait_fallback_interval_preserves_ready_priority_and_opt_out() {
    use std::sync::atomic::Ordering;
    for waiting in [false, true] {
        for ready_alternative in [false, true] {
            if waiting && !ready_alternative {
                continue;
            }
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_primary", "at-primary");
            store.set_scheduling("acct_primary", None, AccountWeight::new(90).unwrap());
            if ready_alternative {
                create_account(&store, "acct_other", "at-other");
            }
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            leases.capacity.set_load("acct_primary", 0);
            leases
                .capacity
                .signals
                .lock()
                .unwrap()
                .get_mut(&ProviderAccountId::new("acct_primary").unwrap())
                .unwrap()
                .last_started_at = Some(SystemTime::now());
            let selector = selector(&store, Arc::clone(&leases))
                .with_account_concurrency(capacity_handle(&["acct_primary", "acct_other"], 1));
            let attempt = interval_wait_attempt(
                Duration::from_secs(10),
                gateway_core::routing::RequestTuning {
                    account_busy_wait_enabled: waiting,
                    ..capacity_tuning()
                },
            );
            let result = capacity_select(&selector, &attempt, None).await;
            if ready_alternative {
                assert_eq!(result.unwrap().account_id().as_str(), "acct_other");
            } else {
                assert!(matches!(
                    result,
                    Err(CredentialSelectionError::NoEligibleCredential)
                ));
            }
            assert!(leases.capacity.waits.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn capacity_wait_fallback_interval_serializes_a_burst_without_requeueing() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let id = ProviderAccountId::new("acct_primary").unwrap();
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load("acct_primary", 0);
    let started = SystemTime::now();
    leases
        .capacity
        .signals
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .last_started_at = Some(started);
    let selector = selector(&store, Arc::clone(&leases))
        .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
    let interval = Duration::from_millis(100);
    let attempts = (0..4)
        .map(|_| interval_wait_attempt(interval, capacity_tuning()))
        .collect::<Vec<_>>();
    let results = tokio::time::timeout(
        Duration::from_secs(3),
        futures::future::join_all(attempts.iter().map(|attempt| async {
            let lease = capacity_select(&selector, attempt, None).await.unwrap();
            assert_eq!(lease.account_id(), &id);
            let acquired_at = leases.capacity.signals.lock().unwrap()[&id]
                .last_started_at
                .unwrap();
            drop(lease);
            acquired_at
        })),
    )
    .await
    .unwrap();
    let mut times = vec![started];
    times.extend(results);
    times.sort();
    assert!(
        times
            .windows(2)
            .all(|pair| pair[1].duration_since(pair[0]).unwrap() >= interval)
    );
    assert_eq!(leases.capacity.waits.lock().unwrap().len(), 4);
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(leases.capacity.signals.lock().unwrap()[&id].in_flight, 0);
}

#[tokio::test]
async fn capacity_wait_never_classifies_non_capacity_blockers_as_busy() {
    use std::sync::atomic::Ordering;
    for blocked in [
        "disabled",
        "invalid",
        "quota",
        "excluded",
        "cooldown",
        "missing-live",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let id = ProviderAccountId::new("acct_primary").unwrap();
        let account = store.account("acct_primary").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_primary", 1);
        let mut exclusions = BTreeSet::new();
        let cooldowns = Arc::new(MemoryCooldownPort::new());
        let expected_reset = SystemTime::now() + Duration::from_secs(3600);
        match blocked {
            "disabled" => store.set_enabled(&id, false).await.unwrap(),
            "invalid" => persist_credential_state(&store, &account, CredentialState::Invalid),
            "quota" => persist_quota_exhaustion(&store, &account, Some(expected_reset)),
            "excluded" => {
                exclusions.insert(id.clone());
            }
            "cooldown" => {
                let recorder = selector_with_runtime(
                    &store,
                    Arc::clone(&leases),
                    Arc::new(MemorySessionAffinity::default()),
                    Arc::new(AccountFeedbackStats::default()),
                    cooldowns.clone(),
                );
                recorder
                    .record_failure(
                        &account,
                        &store.authentication(account.id()),
                        None,
                        CodexAccountFailure::RateLimited {
                            retry_after: Some(Duration::from_secs(60)),
                        },
                        None,
                    )
                    .await
                    .unwrap();
            }
            _ => {}
        }
        let selector = selector_with_runtime(
            &store,
            Arc::clone(&leases),
            Arc::new(MemorySessionAffinity::default()),
            Arc::new(AccountFeedbackStats::default()),
            cooldowns,
        )
        .with_account_concurrency(capacity_handle(
            if blocked == "missing-live" {
                &[]
            } else {
                &["acct_primary"]
            },
            1,
        ));
        let attempt = attempt(exclusions).with_request_tuning(capacity_tuning());
        let error = capacity_select(&selector, &attempt, None)
            .await
            .expect_err("a blocked account cannot be leased");
        if blocked == "quota" {
            assert!(
                matches!(error, CredentialSelectionError::QuotaExhausted { reset_at: Some(at) } if at == expected_reset)
            );
        } else {
            assert!(
                matches!(error, CredentialSelectionError::NoEligibleCredential),
                "{blocked}: {error:?}"
            );
        }
        assert!(
            leases.capacity.waits.lock().unwrap().is_empty(),
            "{blocked}"
        );
    }
}

#[tokio::test]
async fn capacity_wait_queue_full_preserves_strict_and_required_owners() {
    use std::sync::atomic::Ordering;
    for required in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "at-original");
        create_account(&store, "acct_other", "at-other");
        let original = ProviderAccountId::new("acct_original").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_original", 1);
        leases.capacity.full.store(true, Ordering::SeqCst);
        let affinity = Arc::new(MemorySessionAffinity::default());
        let key = ProviderSessionAffinityKey::try_new("full-original").unwrap();
        affinity
            .bind(
                &ProviderKind::new("openai").unwrap(),
                &key,
                &original,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity)
            .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 1));
        let attempt = attempt_with_required(BTreeSet::new(), required.then_some(original))
            .with_request_tuning(capacity_tuning());
        let selected = capacity_select(&selector, &attempt, Some(&key)).await;
        if required {
            assert!(matches!(
                selected,
                Err(CredentialSelectionError::PinnedAccount {
                    owner_lost: false,
                    ..
                })
            ));
        } else {
            assert!(matches!(
                selected,
                Err(CredentialSelectionError::AccountWait(
                    provider_openai::credential::AccountWaitFailure::QueueFull
                ))
            ));
        }
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        assert_eq!(leases.capacity.waits.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn required_owner_interval_wait_preserves_shared_deadline() {
    use std::sync::atomic::Ordering;
    for scenario in [
        "ready",
        "full",
        "too-long",
        "busy",
        "cancel",
        "rotated-start",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "at-original");
        create_account(&store, "acct_other", "at-other");
        let original = ProviderAccountId::new("acct_original").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases
            .capacity
            .set_load("acct_original", u32::from(scenario == "busy"));
        leases.capacity.set_load("acct_other", 0);
        leases
            .capacity
            .full
            .store(scenario == "full", Ordering::SeqCst);
        leases
            .capacity
            .signals
            .lock()
            .unwrap()
            .get_mut(&original)
            .unwrap()
            .last_started_at = Some(SystemTime::now());
        let affinity = Arc::new(MemorySessionAffinity::default());
        let key = ProviderSessionAffinityKey::try_new("interval-original").unwrap();
        affinity
            .bind(
                &ProviderKind::new("openai").unwrap(),
                &key,
                &original,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity)
            .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 1));
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_interval_affinity").unwrap(),
                ClientApiKeyId::new("key_codex_contract").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            gateway_core::account::AccountSelectionPolicy::new(
                gateway_core::account::RotationStrategy::Smart,
                NonZeroU32::new(2).unwrap(),
                if scenario == "too-long" {
                    Duration::from_secs(20)
                } else {
                    Duration::from_millis(250)
                },
            ),
            AccountAttemptContext::new(BTreeSet::new(), Some(original.clone()), None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        )
        .with_request_tuning(gateway_core::routing::RequestTuning {
            account_concurrency_wait_timeout_seconds: 1,
            ..capacity_tuning()
        });
        let selected = capacity_select(&selector, &attempt, Some(&key));
        tokio::pin!(selected);
        if matches!(
            scenario,
            "ready" | "busy" | "disabled" | "invalid" | "cancel" | "rotated-start"
        ) {
            tokio::select! {
                result = &mut selected => panic!("interval must queue ({scenario}): {result:?}"),
                () = wait_until_queued(&leases) => {}
            }
            assert!(
                leases.requests.lock().unwrap().is_empty(),
                "no early execution"
            );
            match scenario {
                "busy" => leases.capacity.set_load("acct_original", 0),
                "disabled" => store.set_enabled(&original, false).await.unwrap(),
                "invalid" => persist_credential_state(
                    &store,
                    &store.account("acct_original").unwrap(),
                    CredentialState::Invalid,
                ),
                "cancel" => attempt.cancellation().cancel(),
                "rotated-start" => {
                    leases
                        .capacity
                        .signals
                        .lock()
                        .unwrap()
                        .get_mut(&original)
                        .unwrap()
                        .last_started_at = Some(SystemTime::now() + Duration::from_secs(20));
                }
                _ => {}
            }
        }
        let result = tokio::time::timeout(Duration::from_secs(2), selected)
            .await
            .unwrap();
        let result = result.map_err(|error| match error {
            CredentialSelectionError::PinnedAccount { source, .. } => *source,
            error => error,
        });
        if scenario == "cancel" {
            assert!(matches!(result, Err(CredentialSelectionError::Cancelled)));
        } else if scenario == "full" {
            assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountWait(
                    provider_openai::credential::AccountWaitFailure::QueueFull
                ))
            ));
        } else if matches!(scenario, "too-long" | "rotated-start") {
            assert!(matches!(
                result,
                Err(CredentialSelectionError::AccountWait(
                    provider_openai::credential::AccountWaitFailure::Timeout
                ))
            ));
        } else {
            let lease = result.unwrap();
            assert_eq!(
                lease.account_id().as_str(),
                if matches!(scenario, "ready" | "busy") {
                    "acct_original"
                } else {
                    "acct_other"
                },
                "{scenario}"
            );
            if matches!(scenario, "ready" | "busy") {
                assert!(lease.affinity_hit());
            }
        }
        assert_eq!(
            leases.capacity.waiting.load(Ordering::SeqCst),
            0,
            "{scenario}"
        );
        if matches!(scenario, "too-long" | "rotated-start") {
            assert!(
                attempt
                    .account_wait_budget()
                    .unwrap()
                    .is_exhausted_at(std::time::Instant::now())
            );
        }
    }
}

#[tokio::test]
async fn capacity_wait_disabled_and_diagnostic_preserve_the_legacy_path() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, Arc::clone(&leases));
    let legacy = attempt(BTreeSet::new());
    capacity_select(&selector, &legacy, None).await.unwrap();
    let diagnostic = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_diagnostic_wait").unwrap(),
            ClientApiKeyId::new("key_codex_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::diagnostic(
            BTreeSet::new(),
            ProviderAccountId::new("acct_primary").unwrap(),
            None,
        ),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(capacity_tuning());
    capacity_select(&selector, &diagnostic, None).await.unwrap();
    assert_eq!(leases.capacity.signal_reads.load(Ordering::SeqCst), 0);
    assert!(leases.capacity.waits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn capacity_wait_cancellation_interrupts_signal_io_and_releases_the_waiter() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load("acct_primary", 1);
    let selector = selector(&store, Arc::clone(&leases))
        .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
    let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, None);
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must wait: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    leases.capacity.pause_signals.store(true, Ordering::SeqCst);
    let before = leases.capacity.signal_reads.load(Ordering::SeqCst);
    tokio::select! {
        result = &mut selected => panic!("must remain pending: {result:?}"),
        () = async {
            while leases.capacity.signal_reads.load(Ordering::SeqCst) == before { tokio::task::yield_now().await; }
        } => {}
    }
    attempt.cancellation().cancel();
    let result = tokio::time::timeout(Duration::from_millis(200), selected)
        .await
        .unwrap();
    assert!(matches!(result, Err(CredentialSelectionError::Cancelled)));
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn capacity_wait_expiry_and_storage_failures_are_closed() {
    use std::sync::atomic::Ordering;
    for failure in ["signals", "enqueue", "expired", "no-publication"] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_primary", 1);
        leases
            .capacity
            .fail_signals
            .store(failure == "signals", Ordering::SeqCst);
        leases
            .capacity
            .fail_wait
            .store(failure == "enqueue", Ordering::SeqCst);
        leases
            .capacity
            .expire
            .store(failure == "expired", Ordering::SeqCst);
        let handle = if failure == "no-publication" {
            Default::default()
        } else {
            capacity_handle(&["acct_primary"], 1)
        };
        let selector = selector(&store, Arc::clone(&leases)).with_account_concurrency(handle);
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        let result = capacity_select(&selector, &attempt, None).await;
        assert!(result.is_err(), "{failure}");
        assert!(leases.requests.lock().unwrap().is_empty());
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        if failure == "expired" {
            assert!(attempt.account_wait_budget().unwrap().is_exhausted());
        }
    }
}

#[tokio::test]
async fn capacity_wait_live_increase_ignores_old_request_limits_and_never_republishes_them() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load("acct_primary", 1);
    let live = capacity_handle(&["acct_primary"], 1);
    let selector = selector(&store, Arc::clone(&leases)).with_account_concurrency(live.clone());
    let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, None);
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must respect live limit one: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    live.publish(
        gateway_core::routing::ConfigRevision::new(2).unwrap(),
        BTreeMap::from([("acct_primary".to_owned(), NonZeroU32::new(2).unwrap())]),
    );
    let lease = selected.await.unwrap();
    assert_eq!(lease.capacity_snapshot().unwrap().used_slots(), 2);
    assert_eq!(live.load().unwrap().unwrap().revision().get(), 2);
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn capacity_wait_rechecks_deletion_disable_and_credential_rotation_after_promotion() {
    use std::sync::atomic::Ordering;
    for change in ["delete", "disable", "rotate", "lower-limit"] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let id = ProviderAccountId::new("acct_primary").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_primary", 1);
        let live = capacity_handle(&["acct_primary"], 1);
        let selector = selector(&store, Arc::clone(&leases)).with_account_concurrency(live.clone());
        let attempt = round_robin_attempt().with_request_tuning(capacity_tuning());
        let selected = capacity_select(&selector, &attempt, None);
        tokio::pin!(selected);
        tokio::select! {
            result = &mut selected => panic!("must wait: {result:?}"),
            () = wait_until_queued(&leases) => {}
        }
        let store_for_hook = Arc::clone(&store);
        *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || match change {
            "delete" => block_on(store_for_hook.delete_account(&id)).unwrap(),
            "disable" => block_on(store_for_hook.set_enabled(&id, false)).unwrap(),
            "rotate" => {
                let account = store_for_hook.account("acct_primary").unwrap();
                let repository = store_for_hook.repository();
                let mut data = block_on(repository.load_complete_data(&account)).unwrap();
                data.oauth_mut().unwrap().access_token = "at-rotated".to_owned();
                block_on(repository.compare_and_swap_data(&account, data)).unwrap();
            }
            "lower-limit" => {
                live.publish(
                    gateway_core::routing::ConfigRevision::new(2).unwrap(),
                    BTreeMap::new(),
                );
            }
            _ => unreachable!(),
        }));
        leases.capacity.set_load("acct_primary", 0);
        let result = selected.await;
        if change == "rotate" {
            let lease = result.unwrap();
            assert_eq!(
                lease
                    .authentication()
                    .oauth()
                    .unwrap()
                    .access_token
                    .expose_secret(),
                "at-rotated"
            );
            drop(lease);
        } else {
            assert!(result.is_err(), "{change}");
        }
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        assert_eq!(
            leases.capacity.signals.lock().unwrap()
                [&ProviderAccountId::new("acct_primary").unwrap()]
                .in_flight,
            0,
            "{change}"
        );
    }
}

#[tokio::test]
async fn capacity_wait_final_validation_failure_does_not_claim_or_renew_affinity() {
    use std::sync::atomic::Ordering;
    for bound in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let leases = Arc::new(TestLeaseCoordinator::default());
        let affinity = Arc::new(MemorySessionAffinity::default());
        let key = ProviderSessionAffinityKey::try_new("final-check-affinity").unwrap();
        let id = ProviderAccountId::new("acct_primary").unwrap();
        if bound {
            affinity.seed_binding(
                &ProviderKind::new("openai").unwrap(),
                "final-check-affinity",
                id.clone(),
            );
        }
        let selector = selector_with_affinity(&store, Arc::clone(&leases), Arc::clone(&affinity))
            .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
        let store_for_acquire = Arc::clone(&store);
        *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || {
            let store_for_list = Arc::clone(&store_for_acquire);
            *store_for_acquire.before_provider_list.lock().unwrap() = Some(Box::new(move || {
                block_on(store_for_list.set_enabled(&id, false)).unwrap();
            }));
        }));
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        assert!(
            capacity_select(&selector, &attempt, Some(&key))
                .await
                .is_err()
        );
        assert_eq!(affinity.binding_count(), usize::from(bound));
        assert!(
            affinity.renewal_ttls().is_empty(),
            "failed final validation cannot renew a binding"
        );
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
        assert_eq!(
            leases.capacity.signals.lock().unwrap()
                [&ProviderAccountId::new("acct_primary").unwrap()]
                .in_flight,
            0
        );
    }
}

#[tokio::test]
async fn capacity_wait_frozen_universe_does_not_add_new_imports_during_reselection() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.set_load("acct_primary", 1);
    let live = capacity_handle(&["acct_primary"], 1);
    let selector = selector(&store, Arc::clone(&leases)).with_account_concurrency(live.clone());
    // A real request snapshot predates this import and cannot already authorize its ID.
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new("acct_primary").unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_frozen_import").unwrap(),
            ClientApiKeyId::new("key_codex_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None).with_account_scope(scope),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, None);
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must queue: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    create_account(&store, "acct_other", "at-new-import");
    live.publish(
        gateway_core::routing::ConfigRevision::new(2).unwrap(),
        BTreeMap::from([
            ("acct_primary".to_owned(), NonZeroU32::MIN),
            ("acct_other".to_owned(), NonZeroU32::MIN),
        ]),
    );
    store
        .set_enabled(&ProviderAccountId::new("acct_primary").unwrap(), false)
        .await
        .unwrap();
    assert!(matches!(
        selected.await,
        Err(CredentialSelectionError::NoEligibleCredential)
    ));
    assert!(leases.requests.lock().unwrap().is_empty());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn capacity_wait_cancel_safe_fast_acquire_does_not_consult_a_full_wait_queue() {
    use std::sync::atomic::Ordering;
    for cancel in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.full.store(true, Ordering::SeqCst);
        leases
            .capacity
            .pause_acquire_reply
            .store(cancel, Ordering::SeqCst);
        let selector = selector(&store, Arc::clone(&leases))
            .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
        let attempt = attempt(BTreeSet::new()).with_request_tuning(capacity_tuning());
        if cancel {
            let selected = capacity_select(&selector, &attempt, None);
            tokio::pin!(selected);
            tokio::select! {
                result = &mut selected => panic!("wait for acquire reply: {result:?}"),
                () = async {
                    while leases.capacity.safe_acquires.load(Ordering::SeqCst) == 0 { tokio::task::yield_now().await; }
                } => {}
            }
            attempt.cancellation().cancel();
            assert!(matches!(
                selected.await,
                Err(CredentialSelectionError::Cancelled)
            ));
        } else {
            drop(capacity_select(&selector, &attempt, None).await.unwrap());
        }
        assert_eq!(leases.capacity.safe_acquires.load(Ordering::SeqCst), 1);
        assert!(leases.capacity.waits.lock().unwrap().is_empty());
        assert_eq!(
            leases.capacity.signals.lock().unwrap()
                [&ProviderAccountId::new("acct_primary").unwrap()]
                .in_flight,
            0
        );
    }
}

#[tokio::test]
async fn capacity_wait_total_deadline_interrupts_account_io_and_exhausts_shared_budget() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.set_load("acct_primary", 1);
    let selector = selector(&store, Arc::clone(&leases))
        .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_short_wait").unwrap(),
            ClientApiKeyId::new("key_codex_contract").unwrap(),
        ),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_millis(300),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, None);
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must queue: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    let before = store.account_reads.load(Ordering::SeqCst);
    store.pause_account_read.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(1), selected)
        .await
        .unwrap();
    assert!(matches!(
        result,
        Err(CredentialSelectionError::AccountWait(
            provider_openai::credential::AccountWaitFailure::Timeout
        ))
    ));
    assert!(store.account_reads.load(Ordering::SeqCst) > before);
    assert!(attempt.account_wait_budget().unwrap().is_exhausted());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    store.pause_account_read.store(false, Ordering::SeqCst);
    let next = attempt_with_required(
        BTreeSet::new(),
        Some(ProviderAccountId::new("acct_primary").unwrap()),
    )
    .with_request_tuning(capacity_tuning())
    .with_account_wait_budget(Arc::clone(attempt.account_wait_budget().unwrap()));
    let queued_before = leases.capacity.waits.lock().unwrap().len();
    assert!(matches!(
        capacity_select(&selector, &next, None).await,
        Err(CredentialSelectionError::PinnedAccount {
            owner_lost: false,
            ..
        })
    ));
    assert_eq!(leases.capacity.waits.lock().unwrap().len(), queued_before);
}

#[tokio::test]
async fn capacity_wait_owner_that_becomes_ready_before_enqueue_bypasses_the_full_queue() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.set_load("acct_primary", 1);
    leases.capacity.full.store(true, Ordering::SeqCst);
    let capacity = Arc::clone(&leases.capacity);
    *leases.capacity.after_state_load.lock().unwrap() = Some(Box::new(move || {
        capacity.set_load("acct_primary", 0);
    }));
    let selector = selector(&store, Arc::clone(&leases))
        .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
    let attempt = attempt_with_required(
        BTreeSet::new(),
        Some(ProviderAccountId::new("acct_primary").unwrap()),
    )
    .with_request_tuning(capacity_tuning());
    let lease = capacity_select(&selector, &attempt, None).await.unwrap();
    assert_eq!(lease.account_id().as_str(), "acct_primary");
    assert_eq!(leases.capacity.safe_acquires.load(Ordering::SeqCst), 1);
    assert!(leases.capacity.waits.lock().unwrap().is_empty());
}

fn model_restricted_attempt(
    required: Option<ProviderAccountId>,
    excluded: BTreeSet<ProviderAccountId>,
) -> AttemptContext {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    let provider = ProviderKind::new("openai").expect("provider");
    let scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
            (
                ProviderAccountId::new("acct_primary").expect("plus"),
                RuntimeAccount::new(provider.clone(), BTreeSet::new()).with_model_access(
                    AccountModelAccess::new(
                        AccountModelAccessMode::Allowlist,
                        vec!["test-luna".to_owned()],
                    )
                    .expect("plus policy"),
                ),
            ),
            (
                ProviderAccountId::new("acct_other").expect("pro"),
                RuntimeAccount::new(provider, BTreeSet::new()).with_model_access(
                    AccountModelAccess::new(
                        AccountModelAccessMode::Denylist,
                        vec!["test-luna".to_owned()],
                    )
                    .expect("pro policy"),
                ),
            ),
        ]))),
        ClientRoutingScope::all_accounts(),
    ));
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_model_access").expect("request"),
            ClientApiKeyId::new("key_codex_contract").expect("key"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(excluded, required, None).with_account_scope(scope),
        None,
        CancellationToken::new(),
    )
}

#[test]
fn model_access_routes_luna_and_other_models_to_separate_accounts_even_with_unknown_catalog() {
    for (model, expected) in [("test-luna", "acct_primary"), ("gpt-5.4", "acct_other")] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        create_account(&store, "acct_other", "at-other");
        let leases = Arc::new(TestLeaseCoordinator::default());
        let selector = selector(&store, leases);
        let attempt = model_restricted_attempt(None, BTreeSet::new());
        let lease = block_on(selector.select(&SelectCodexCredential {
            upstream_model: model,
            request_url:
                &Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("URL"),
            attempt: &attempt,
            session_affinity_key: None,
            guardian: false,
        }))
        .expect("eligible account");
        assert_eq!(lease.account_id().as_str(), expected);
    }
}

#[test]
fn model_access_never_escapes_to_a_forbidden_account_after_failover_or_required_binding() {
    for (required, excluded) in [
        (
            None,
            BTreeSet::from([ProviderAccountId::new("acct_other").expect("pro")]),
        ),
        (
            Some(ProviderAccountId::new("acct_primary").expect("plus")),
            BTreeSet::new(),
        ),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        create_account(&store, "acct_other", "at-other");
        let leases = Arc::new(TestLeaseCoordinator::default());
        let selector = selector(&store, Arc::clone(&leases));
        let attempt = model_restricted_attempt(required, excluded);
        let result = block_on(selector.select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url:
                &Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("URL"),
            attempt: &attempt,
            session_affinity_key: None,
            guardian: false,
        }));
        assert!(matches!(
            result,
            Err(CredentialSelectionError::NoEligibleCredential)
        ));
        assert!(
            leases.requests.lock().expect("requests").is_empty(),
            "forbidden accounts must not acquire a lease"
        );
    }
}

#[tokio::test]
async fn model_access_overrides_soft_session_affinity() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_other", "at-other");
    let affinity = Arc::new(MemorySessionAffinity::default());
    let key = ProviderSessionAffinityKey::try_new("model-access-session").expect("key");
    affinity
        .bind(
            &ProviderKind::new("openai").expect("provider"),
            &key,
            &ProviderAccountId::new("acct_primary").expect("account"),
            Duration::from_secs(3600),
        )
        .await
        .expect("bind");
    let selector =
        selector_with_affinity(&store, Arc::new(TestLeaseCoordinator::default()), affinity);
    let attempt = model_restricted_attempt(None, BTreeSet::new());
    let lease = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &Url::parse("https://chatgpt.com/backend-api/codex/responses")
                .expect("URL"),
            attempt: &attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await
        .expect("select pro");
    assert_eq!(lease.account_id().as_str(), "acct_other");
}

#[tokio::test]
async fn model_access_queue_waits_for_allowed_account_without_using_free_forbidden_account() {
    use std::sync::atomic::Ordering;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    create_account(&store, "acct_other", "at-other");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let allowed = ProviderAccountId::new("acct_other").expect("allowed account");
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load("acct_other", 1);
    let selector = selector(&store, Arc::clone(&leases))
        .with_account_concurrency(capacity_handle(&["acct_primary", "acct_other"], 1));
    let attempt =
        model_restricted_attempt(None, BTreeSet::new()).with_request_tuning(capacity_tuning());
    let selected = capacity_select(&selector, &attempt, None);
    tokio::pin!(selected);
    tokio::select! {
        result = &mut selected => panic!("must wait for allowed account: {result:?}"),
        () = wait_until_queued(&leases) => {}
    }
    assert!(leases.requests.lock().unwrap().is_empty());
    leases.capacity.set_load("acct_other", 0);
    assert_eq!(selected.await.unwrap().account_id(), &allowed);
    assert!(
        leases
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|lease| lease.account_id() == &allowed)
    );
}

#[tokio::test]
async fn pinned_interval_wait_preserves_owner_and_releases_on_cancel_or_full() {
    use std::sync::atomic::Ordering;
    for scenario in [
        "ready", "cancel", "full", "disabled", "moved", "busy", "timeout",
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "at-original");
        create_account(&store, "acct_other", "at-other");
        let original = ProviderAccountId::new("acct_original").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases
            .capacity
            .set_load("acct_original", u32::from(scenario == "busy"));
        leases.capacity.set_load("acct_other", 0);
        leases
            .capacity
            .full
            .store(scenario == "full", Ordering::SeqCst);
        leases
            .capacity
            .signals
            .lock()
            .unwrap()
            .get_mut(&original)
            .unwrap()
            .last_started_at = Some(SystemTime::now());
        let selector = selector(&store, Arc::clone(&leases))
            .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 1));
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_pinned_interval").unwrap(),
                ClientApiKeyId::new("key_codex_contract").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            gateway_core::account::AccountSelectionPolicy::new(
                gateway_core::account::RotationStrategy::Sticky,
                NonZeroU32::MIN,
                Duration::from_millis(250),
            ),
            AccountAttemptContext::new(BTreeSet::new(), Some(original.clone()), None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        )
        .with_request_tuning(gateway_core::routing::RequestTuning {
            account_concurrency_wait_timeout_seconds: 1,
            ..capacity_tuning()
        });
        let selected = capacity_select(&selector, &attempt, None);
        tokio::pin!(selected);
        if scenario != "full" {
            tokio::select! {
                result = &mut selected => panic!("pinned interval must wait: {result:?}"),
                () = wait_until_queued(&leases) => {}
            }
            assert!(leases.requests.lock().unwrap().is_empty());
            if scenario == "busy" {
                leases.capacity.set_load("acct_original", 0);
            }
            if matches!(scenario, "moved" | "timeout") {
                leases
                    .capacity
                    .signals
                    .lock()
                    .unwrap()
                    .get_mut(&original)
                    .unwrap()
                    .last_started_at = Some(
                    SystemTime::now()
                        + Duration::from_millis(if scenario == "timeout" { 2000 } else { 100 }),
                );
            }
            if scenario == "cancel" {
                attempt.cancellation().cancel();
            }
            if scenario == "disabled" {
                store.set_enabled(&original, false).await.unwrap();
            }
        }
        let result = tokio::time::timeout(Duration::from_secs(2), selected)
            .await
            .unwrap();
        if matches!(scenario, "ready" | "moved" | "busy") {
            assert_eq!(result.unwrap().account_id(), &original);
        } else {
            assert!(result.is_err(), "{scenario}");
        }
        assert_eq!(
            leases.capacity.waiting.load(Ordering::SeqCst),
            0,
            "{scenario}"
        );
        assert_eq!(leases.capacity.waits.lock().unwrap().len(), 1, "{scenario}");
    }
}

#[tokio::test]
async fn strict_interval_alone_can_migrate_to_a_ready_account() {
    for becomes_ready_while_waiting in [false, true] {
        use std::sync::atomic::Ordering;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_original", "at-original");
        create_account(&store, "acct_other", "at-other");
        let original = ProviderAccountId::new("acct_original").unwrap();
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases.capacity.set_load("acct_original", 0);
        leases
            .capacity
            .set_load("acct_other", u32::from(becomes_ready_while_waiting));
        leases
            .capacity
            .signals
            .lock()
            .unwrap()
            .get_mut(&original)
            .unwrap()
            .last_started_at = Some(SystemTime::now());
        let affinity = Arc::new(MemorySessionAffinity::default());
        let key = ProviderSessionAffinityKey::try_new("interval-only-migration").unwrap();
        let provider = ProviderKind::new("openai").unwrap();
        affinity
            .bind(&provider, &key, &original, Duration::from_secs(60))
            .await
            .unwrap();
        let selector = selector_with_affinity(&store, leases.clone(), affinity.clone())
            .with_account_concurrency(capacity_handle(&["acct_original", "acct_other"], 1));
        let attempt = AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new("req_interval_migration").unwrap(),
                ClientApiKeyId::new("key_codex_contract").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            gateway_core::account::AccountSelectionPolicy::new(
                gateway_core::account::RotationStrategy::Smart,
                NonZeroU32::new(2).unwrap(),
                Duration::from_secs(20),
            ),
            AccountAttemptContext::new(BTreeSet::new(), None, None)
                .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        )
        .with_request_tuning(capacity_tuning());
        let mut selection = Box::pin(capacity_select(&selector, &attempt, Some(&key)));
        if becomes_ready_while_waiting {
            assert!(
                tokio::time::timeout(Duration::from_millis(30), selection.as_mut())
                    .await
                    .is_err()
            );
            leases.capacity.set_load("acct_other", 0);
        }
        let selected = tokio::time::timeout(Duration::from_secs(2), selection)
            .await
            .expect("interval-only waiting must discover a newly ready account")
            .unwrap();
        assert_eq!(selected.account_id().as_str(), "acct_other");
        assert_eq!(
            affinity.load(&provider, &key).await.unwrap(),
            Some(selected.account_id().clone())
        );
        if !becomes_ready_while_waiting {
            assert!(leases.capacity.waits.lock().unwrap().is_empty());
        }
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn strict_round_robin_rotates_each_new_session_across_eligible_accounts() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_fallback", "at-fallback");
    create_account(&store, "acct_first", "at-first");
    create_account(&store, "acct_second", "at-second");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector_with_affinity(
        &store,
        Arc::clone(&leases),
        Arc::new(MemorySessionAffinity::default()),
    );
    let request_url =
        Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("request URL");

    assert_eq!(
        select_strict_round_robin_session(&selector, &request_url, "session-1").await,
        "acct_fallback"
    );
    for _ in 0..5 {
        assert_eq!(
            select_strict_round_robin_session(&selector, &request_url, "session-1").await,
            "acct_fallback"
        );
    }
    assert_eq!(
        select_strict_round_robin_session(&selector, &request_url, "session-2").await,
        "acct_first"
    );
    assert_eq!(
        select_strict_round_robin_session(&selector, &request_url, "session-1").await,
        "acct_fallback"
    );
    assert_eq!(
        select_strict_round_robin_session(&selector, &request_url, "session-3").await,
        "acct_second"
    );
    assert_eq!(
        select_strict_round_robin_session(&selector, &request_url, "session-4").await,
        "acct_fallback"
    );
}

#[tokio::test]
async fn round_robin_wait_path_commits_only_before_queue_registration() {
    use std::sync::atomic::Ordering;

    for scenario in ["immediate", "ready_before_enqueue", "promoted"] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "at-primary");
        let leases = Arc::new(TestLeaseCoordinator::default());
        leases.capacity.enabled.store(true, Ordering::SeqCst);
        leases
            .capacity
            .set_load("acct_primary", u32::from(scenario != "immediate"));
        if scenario == "ready_before_enqueue" {
            let capacity = Arc::clone(&leases.capacity);
            *leases.capacity.after_state_load.lock().unwrap() = Some(Box::new(move || {
                capacity.set_load("acct_primary", 0);
            }));
        }
        let affinity = Arc::new(MemorySessionAffinity::default());
        let selector = selector_with_affinity(&store, Arc::clone(&leases), affinity.clone())
            .with_account_concurrency(capacity_handle(&["acct_primary"], 1));
        let attempt = round_robin_attempt().with_request_tuning(capacity_tuning());
        let selected = capacity_select(&selector, &attempt, None);
        tokio::pin!(selected);
        if scenario == "promoted" {
            tokio::select! {
                result = &mut selected => panic!("must enter queue: {result:?}"),
                () = wait_until_queued(&leases) => {}
            }
            assert_eq!(
                affinity
                    .round_robin_cursor(
                        &ProviderKind::new("openai").unwrap(),
                        attempt.client_api_key_ref(),
                    )
                    .await
                    .unwrap(),
                0
            );
            leases.capacity.set_load("acct_primary", 0);
        }
        let lease = tokio::time::timeout(Duration::from_secs(2), selected)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.account_id().as_str(), "acct_primary");
        assert_eq!(
            affinity
                .round_robin_cursor(
                    &ProviderKind::new("openai").unwrap(),
                    attempt.client_api_key_ref(),
                )
                .await
                .unwrap(),
            u64::from(scenario != "promoted"),
            "{scenario}"
        );
        assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    }
}

async fn select_strict_round_robin_session(
    selector: &CodexCredentialSelector,
    request_url: &Url,
    key: &str,
) -> String {
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_codex_round_robin_session").expect("request id"),
            ClientApiKeyId::new("key_codex_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        AccountSelectionPolicy::new(
            RotationStrategy::RoundRobin,
            NonZeroU32::new(2).expect("concurrency"),
            Duration::ZERO,
        )
        .with_account_affinity(AccountAffinity::Strict),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    );
    let affinity_key = ProviderSessionAffinityKey::try_new(key).expect("affinity key");
    selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url,
            attempt: &attempt,
            session_affinity_key: Some(&affinity_key),
            guardian: false,
        })
        .await
        .expect("select round robin session")
        .account_id()
        .as_str()
        .to_owned()
}

// Record only completed releases, not asynchronous cleanup triggered by Drop.
#[derive(Clone, Default)]
struct ClaimLeases(Arc<std::sync::Mutex<Vec<&'static str>>>);

impl ProviderLeaseGuard for ClaimLeases {
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push("release");
            Ok(())
        })
    }
}

impl ProviderLeasePort for ClaimLeases {
    fn load_state<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ProviderKind,
        _: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push("read");
            Ok(ProviderSchedulingState::new(BTreeMap::new(), 0))
        })
    }

    fn try_acquire(
        &self,
        _: ProviderLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push("acquire");
            Ok(ProviderLeaseAcquisition::Acquired(Box::new(self.clone())))
        })
    }
}

#[tokio::test]
async fn round_robin_counts_concurrent_first_requests_as_one_session() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "test-first");
    create_account(&store, "acct_second", "test-second");
    let leases = Arc::new(ClaimLeases::default());
    let affinity = Arc::new(MemorySessionAffinity::with_claim_barrier(2));
    let selector = selector_with_affinity(&store, leases.clone(), affinity.clone());
    let url = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
    let mut winners = Vec::new();
    for key in ["session-1", "session-2"] {
        let (a, b) = tokio::join!(biased;
            select_strict_round_robin_session(&selector, &url, key),
            select_strict_round_robin_session(&selector, &url, key),
        );
        assert_eq!(a, b);
        assert_eq!(
            *leases.0.lock().unwrap(),
            [
                "read", "acquire", "read", "acquire", "release", "read", "acquire"
            ]
        );
        leases.0.lock().unwrap().clear();
        winners.push(a);
    }
    assert_eq!(affinity.binding_count(), 2);
    assert_ne!(winners[0], winners[1]);
}

#[tokio::test]
async fn busy_leases_do_not_consume_the_next_round_robin_assignment() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first", "test-first");
    create_account(&store, "acct_second", "test-second");
    let leases = Arc::new(TestLeaseCoordinator::default());
    let selector = selector(&store, leases.clone());
    let url = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
    let attempt = round_robin_attempt();
    let key = ProviderSessionAffinityKey::try_new("busy-session").unwrap();
    *leases.busy.lock().unwrap() = true;
    let result = selector
        .select(&SelectCodexCredential {
            upstream_model: "gpt-5.4",
            request_url: &url,
            attempt: &attempt,
            session_affinity_key: Some(&key),
            guardian: false,
        })
        .await;
    assert!(
        matches!(
            result,
            Err(CredentialSelectionError::CapacityUnavailable { .. })
        ),
        "{result:?}"
    );
    *leases.busy.lock().unwrap() = false;
    assert_eq!(
        select_strict_round_robin_session(&selector, &url, "available").await,
        "acct_first"
    );
}

#[test]
fn oauth_recovery_rejects_unexpired_access_token_before_refresh() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let sent = store.account("acct_primary").unwrap();
    block_on(selector.record_failure(
        &sent,
        &store.authentication(sent.id()),
        None,
        CodexAccountFailure::CredentialExpired,
        None,
    ))
    .unwrap();
    let current = store.account("acct_primary").unwrap();
    assert_eq!(current.credential_state(), CredentialState::Ready);
    assert!(current.access_token_expires_at().unwrap() <= SystemTime::now());
    assert_eq!(current.revision(), sent.revision());
}

#[test]
fn credential_expired_failure_refreshes_an_unexpired_oauth_token_once() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "at-primary");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let reject = |account: &ProviderAccount, token: &str| {
        block_on(selector.record_failure(
            account,
            &oauth_auth(token),
            None,
            CodexAccountFailure::CredentialExpired,
            None,
        ))
        .expect("record rejected access token");
        store.account("acct_primary").expect("account")
    };

    // 未到期的访问令牌被拒后只提前到期，凭据版本与状态留给 OAuth 续期处理
    let before = store.account("acct_primary").expect("account");
    let deferred = reject(&before, "at-primary");
    assert_eq!(deferred.credential_state(), CredentialState::Ready);
    assert_eq!(deferred.revision(), before.revision());
    let status = deferred.status_projection(SystemTime::now(), None);
    assert_eq!(status.status, gateway_core::account::AccountStatus::Error);
    assert_eq!(
        status.error_reason,
        Some(AccountErrorReason::AccessTokenExpired)
    );

    // 同一令牌的并发拒绝不消耗续期机会，续期后的令牌再被拒才写入过期
    assert_eq!(
        reject(&before, "at-primary").credential_state(),
        CredentialState::Ready
    );
    // 同版本成功须中断连续风控失败，但不能证明被拒的 AT 已经续期
    let path_block = || {
        block_on(selector.record_failure(
            &before,
            &oauth_auth("at-primary"),
            None,
            CodexAccountFailure::CloudflarePathBlocked,
            None,
        ))
        .unwrap();
    };
    path_block();
    path_block();
    block_on(selector.record_success(
        &before,
        before.revision(),
        &oauth_auth("at-primary"),
        SystemTime::now(),
    ));
    path_block();
    assert_eq!(
        store.account("acct_primary").unwrap().credential_state(),
        CredentialState::Ready
    );
    // 旧请求自己的 Cookie 写回推进了反馈版本，但它使用的仍是被拒的 AT
    block_on(selector.capture_response_cookies(
        &before,
        None,
        &Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap(),
        &["oai-did=test; Path=/; Secure; HttpOnly; Max-Age=3600".to_owned()],
    ))
    .unwrap();
    let with_cookie = store.account("acct_primary").unwrap();
    assert!(with_cookie.revision() > before.revision());
    block_on(selector.record_success(
        &with_cookie,
        before.revision(),
        &oauth_auth("at-primary"),
        SystemTime::now(),
    ));
    block_on(store.repository().rotate_refreshed_oauth_secret(
        &with_cookie,
        secret("at-refreshed"),
        Some(SystemTime::now() + Duration::from_secs(3600)),
        None,
    ))
    .expect("rotate access token");
    let refreshed = store.account("acct_primary").expect("refreshed account");
    // 旧令牌迟到的成功、401 均不能清掉新令牌的恢复限制
    block_on(selector.record_success(
        &before,
        before.revision(),
        &oauth_auth("at-primary"),
        SystemTime::now(),
    ));
    reject(&before, "at-primary");
    for _ in 0..2 {
        assert_eq!(
            reject(&refreshed, "at-refreshed").credential_state(),
            CredentialState::Expired
        );
        assert!(
            !store
                .account("acct_primary")
                .unwrap()
                .needs_authentication_refresh()
        );
    }
}

#[test]
fn successful_request_across_cookie_revision_only_rearms_the_same_access_token() {
    for token_changed in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "initial");
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
        let current = || store.account("acct_primary").unwrap();
        let reject = |account: &ProviderAccount, token: &str| {
            block_on(selector.record_failure(
                account,
                &oauth_auth(token),
                None,
                CodexAccountFailure::CredentialExpired,
                None,
            ))
            .unwrap();
        };
        let rotate = |access_token| {
            block_on(store.repository().rotate_refreshed_oauth_secret(
                &current(),
                secret(access_token),
                Some(SystemTime::now() + Duration::from_secs(3600)),
                None,
            ))
            .unwrap();
        };
        reject(&current(), "initial");
        rotate("renewed");
        let block_path = |token: &str| {
            block_on(selector.record_failure(
                &current(),
                &oauth_auth(token),
                None,
                CodexAccountFailure::CloudflarePathBlocked,
                None,
            ))
            .unwrap();
        };
        block_path("renewed");
        let in_flight = current();
        // 一条并发响应更新 Cookie，另一条流随后用原请求快照报告成功
        let cookie = block_on(selector.capture_response_cookies(
            &in_flight,
            None,
            &Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap(),
            &["oai-did=test; Path=/; Secure; HttpOnly; Max-Age=3600".to_owned()],
        ))
        .unwrap();
        assert!(cookie.credential_revision.is_some());
        if token_changed {
            rotate("replacement");
        }
        let current_token = if token_changed {
            "replacement"
        } else {
            "renewed"
        };
        let sent_auth = oauth_auth("renewed");
        let release = store.hold_next_current_credential_read();
        let mut success = std::pin::pin!(selector.record_success(
            &in_flight,
            in_flight.revision(),
            &sent_auth,
            SystemTime::now()
        ));
        assert!(futures::FutureExt::now_or_never(success.as_mut()).is_none());
        block_path(current_token);
        release.send(()).unwrap();
        block_on(success);
        reject(&current(), current_token);
        let after = current();
        if token_changed {
            assert_eq!(after.credential_state(), CredentialState::Expired);
        } else {
            assert_eq!(after.credential_state(), CredentialState::Ready);
            assert!(after.access_token_expires_at().unwrap() <= SystemTime::now());
        }
        // 同一 AT 的成功只中断核对开始前的失败，真正旧 AT 的成功不打断任何失败
        block_path(current_token);
        if !token_changed {
            assert_eq!(current().credential_state(), CredentialState::Ready);
            block_path(current_token);
        }
        assert_eq!(current().credential_state(), CredentialState::Invalid);
    }
}

#[test]
fn success_does_not_clear_a_rejection_recorded_while_verifying_the_token() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_primary", "original");
    let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
    let current = || store.account("acct_primary").unwrap();
    let reject = |token: &str| {
        block_on(selector.record_failure(
            &current(),
            &oauth_auth(token),
            None,
            CodexAccountFailure::CredentialExpired,
            None,
        ))
        .unwrap();
    };
    reject("original");
    block_on(store.repository().rotate_refreshed_oauth_secret(
        &current(),
        secret("renewed"),
        Some(SystemTime::now() + Duration::from_secs(3600)),
        None,
    ))
    .unwrap();
    let sent = current();
    let auth = oauth_auth("renewed");
    block_on(selector.capture_response_cookies(
        &sent,
        None,
        &Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap(),
        &["oai-did=test; Path=/; Secure".to_owned()],
    ))
    .unwrap();

    let release = store.hold_next_current_credential_read();
    let mut success =
        std::pin::pin!(selector.record_success(&sent, sent.revision(), &auth, SystemTime::now()));
    assert!(futures::FutureExt::now_or_never(success.as_mut()).is_none());
    reject("renewed");
    assert_eq!(current().credential_state(), CredentialState::Expired);
    release.send(()).unwrap();
    block_on(success);

    // 早先的成功不能重新放开续期：同一 AT 再次被拒时，到期时间仍应在未来
    reject("renewed");
    assert!(current().access_token_expires_at().unwrap() > SystemTime::now());
}

#[test]
fn cookie_revision_success_breaks_consecutive_path_blocks_only_for_the_current_token() {
    for rotate in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "old-at");
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
        let current = || store.account("acct_primary").unwrap();
        let block = |token| {
            block_on(selector.record_failure(
                &current(),
                &oauth_auth(token),
                None,
                CodexAccountFailure::CloudflarePathBlocked,
                None,
            ))
            .unwrap()
        };
        block("old-at");
        block("old-at");
        let sent = current();
        let cookie = block_on(selector.capture_response_cookies(
            &sent,
            None,
            &Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap(),
            &["oai-did=test; Path=/; Secure".to_owned()],
        ))
        .unwrap();
        assert!(cookie.credential_revision.is_some());
        if rotate {
            block_on(store.repository().rotate_refreshed_oauth_secret(
                &current(),
                secret("new-at"),
                Some(SystemTime::now() + Duration::from_secs(3600)),
                None,
            ))
            .unwrap();
        }
        block_on(selector.record_success(
            &sent,
            sent.revision(),
            &oauth_auth("old-at"),
            SystemTime::now(),
        ));
        block(if rotate { "new-at" } else { "old-at" });
        assert_eq!(
            current().credential_state(),
            if rotate {
                CredentialState::Invalid
            } else {
                CredentialState::Ready
            }
        );
    }
}

#[test]
fn cookie_lease_does_not_swallow_a_rejected_access_token() {
    for cookie_commits_first in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_primary", "old-at");
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
        let sent = store.account("acct_primary").unwrap();
        let origin = Url::parse(OFFICIAL_CODEX_BASE_URL).unwrap();
        let headers = ["oai-did=test; Path=/; Secure".to_owned()];
        let release = (!cookie_commits_first).then(|| store.hold_next_current_credential_read());
        let mut capture =
            std::pin::pin!(selector.capture_response_cookies(&sent, None, &origin, &headers));
        if let Some(release) = release {
            assert!(futures::FutureExt::now_or_never(capture.as_mut()).is_none());
            block_on(selector.record_failure(
                &sent,
                &oauth_auth("old-at"),
                None,
                CodexAccountFailure::CredentialExpired,
                None,
            ))
            .unwrap();
            release.send(()).unwrap();
        }
        assert!(block_on(capture).unwrap().credential_revision.is_some());
        if cookie_commits_first {
            block_on(selector.record_failure(
                &sent,
                &oauth_auth("old-at"),
                None,
                CodexAccountFailure::CredentialExpired,
                None,
            ))
            .unwrap();
        }
        let current = store.account("acct_primary").unwrap();
        assert!(current.access_token_expires_at().unwrap() <= SystemTime::now());
        assert_eq!(current.credential_state(), CredentialState::Ready);
    }
}

#[tokio::test]
async fn quota_selection_uses_overall_balance_only_for_unclassified_windows() {
    let now = SystemTime::now();
    let epoch = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (period, expected) in [(18000, "acct_first"), (86400, "acct_second")] {
        let store = Arc::new(MemoryAccountStore::default());
        // The first account has more short-term quota but less overall quota.
        for (id, token, used, weekly_used) in [
            ("acct_first", "at-first", 10, 99),
            ("acct_second", "at-second", 50, 20),
        ] {
            create_account(&store, id, token);
            let account = store.account(id).unwrap();
            let document = json!({"rate_limit": {
                "allowed": true,
                "primary_window": {
                    "limit_window_seconds": period,
                    "reset_at": epoch + 3600,
                    "used_percent": used,
                },
                "secondary_window": {
                    "limit_window_seconds": 604800,
                    "reset_at": epoch + 48 * 3600,
                    "used_percent": weekly_used,
                }
            }});
            store
                .compare_and_swap_quota(QuotaObservation {
                    merge_base: None,
                    quota_pause: None,
                    plan_type: None,
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    quota: OpaqueProviderData::new(document.as_object().unwrap().clone()),
                    observed_at: now,
                    state: QuotaState::allowed(now),
                })
                .await
                .unwrap();
        }
        let selector = selector(&store, Arc::new(TestLeaseCoordinator::default()));
        let policy = AccountSelectionPolicy::new(
            RotationStrategy::QuotaResetPriority,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        )
        .with_quota_reset_window_weights(
            gateway_core::account::QuotaResetConfig::new([0.0; 3], 30).unwrap(),
        );
        let attempt = attempt_with_policy(policy);
        let lease = capacity_select(&selector, &attempt, None).await.unwrap();
        assert_eq!(lease.account_id().as_str(), expected, "period={period}");
    }
}

#[tokio::test]
async fn quota_selection_uses_the_current_planned_credit_deadline() {
    let store = Arc::new(MemoryAccountStore::default());
    let now = SystemTime::now();
    let hour = Duration::from_secs(3600);
    for (id, token, reset) in [
        ("acct_first", "at-first", now + hour * 4),
        ("acct_second", "at-second", now + hour * 2),
    ] {
        create_account(&store, id, token);
        let account = store.account(id).unwrap();
        let document = json!({"rate_limit": {
            "allowed": true,
            "primary_window": {
                "limit_window_seconds": 604800,
                "reset_at": reset.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(),
                "used_percent": if id == "acct_first" {80} else {10},
            },
            "secondary_window": {
                "limit_window_seconds": 18000,
                "reset_at": (now + hour).duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(),
                "used_percent": if id == "acct_first" {10} else {99},
            }
        }});
        store
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: None,
                plan_type: None,
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                quota: OpaqueProviderData::new(document.as_object().unwrap().clone()),
                observed_at: now,
                state: QuotaState::allowed(now),
            })
            .await
            .unwrap();
    }
    let feedback = Arc::new(AccountFeedbackStats::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases
        .capacity
        .enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let selector = selector_with_runtime(
        &store,
        leases,
        Arc::new(MemorySessionAffinity::default()),
        feedback.clone(),
        Arc::new(MemoryCooldownPort::new()),
    )
    .with_account_concurrency(capacity_handle(&["acct_first", "acct_second"], 2));
    let policy = |minutes| {
        AccountSelectionPolicy::new(
            RotationStrategy::QuotaResetPriority,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        )
        .with_quota_reset_window_weights(
            gateway_core::account::QuotaResetConfig::new([0.0, 1.0, 0.0], minutes).unwrap(),
        )
    };
    for (deadline, delay, minutes, expected) in [
        (now + hour, None, 0, "acct_first"),
        (now - hour, None, 0, "acct_second"),
        (now + hour, Some(Duration::from_secs(60)), 0, "acct_second"),
        (now + hour, None, 30, "acct_first"),
        (now + hour, None, 90, "acct_second"),
    ] {
        *store.planned_reset_delay.lock().unwrap() = delay;
        store
            .planned_weekly_resets
            .lock()
            .unwrap()
            .insert(ProviderAccountId::new("acct_first").unwrap(), deadline);
        let attempt = attempt_with_policy(policy(minutes));
        let lease = capacity_select(&selector, &attempt, None).await.unwrap();
        assert_eq!(lease.account_id().as_str(), expected);
    }
    let at = std::time::Instant::now();
    let provider = ProviderKind::new("openai").unwrap();
    let second = ProviderAccountId::new("acct_second").unwrap();
    for _ in 0..20 {
        feedback.record_request_at(&provider, &second, "gpt-5.4", at, at);
    }
    for waiting in [false, true] {
        let mut attempt = attempt_with_policy(policy(90));
        if waiting {
            attempt = attempt.with_request_tuning(capacity_tuning());
        }
        let lease = capacity_select(&selector, &attempt, None).await.unwrap();
        assert_eq!(
            lease.account_id().as_str(),
            "acct_first",
            "waiting={waiting}"
        );
    }
}
