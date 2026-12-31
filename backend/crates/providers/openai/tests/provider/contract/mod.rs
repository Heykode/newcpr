use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use gateway_core::account::{
    AccountErrorReason, AccountFeedbackStats, AccountWeight, CredentialState, OpaqueProviderData,
    ProviderAccountId, ProviderAccountStore as _, QuotaAccessChange, QuotaAccessState,
    QuotaEvidence, QuotaObservation, QuotaState,
};
use gateway_core::engine::continuation::{
    ContinuationBinding, NativeContinuationPin, PreviousResponseId,
};
use gateway_core::engine::provider::{Provider as _, ProviderRequest};
use gateway_core::engine::{
    AccountAttemptContext, AttemptContext, AttemptTransport, ClientReplayTrigger,
    ContinuationAttempt, ModelRequestId, ProviderAccountStateOwner, RequestAttemptContext,
};
use gateway_core::error::{
    ContinuationFailure, ContinuationRecoveryDisposition, PreDeliveryRetry, ProviderErrorKind,
};
use gateway_core::event::{GatewayEvent, WebSocketPoolKind};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::metering::Usage;
use gateway_core::operation::{
    CapabilityRequirements, GenerateRequest, ImageRequest, ImageRequestKind, Operation,
    OperationKind, ProtocolPayload, ProviderSessionState, RawJsonPayload, StandaloneSearchRequest,
};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::routing::{
    ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities, ProviderKind,
    ProviderModel, PublicModelId, RoutingContext, RuntimeAccount, RuntimeAccountDirectory,
    RuntimeSnapshot, UpstreamModelId,
};
use gateway_core::upstream::UpstreamSendState;
use provider_openai::config::DEFAULT_STREAM_MAX_RETRIES;
use provider_openai::credential::{
    CodexCookiePolicy, CodexCredentialCatalogService, CodexCredentialQuotaService,
    CodexCredentialSelector, ImportCodexOAuthCredential,
};
use provider_openai::transport::CodexWebSocketPool;
use provider_openai::transport::profile::{CodexWireProfile, CodexWireProfileState};
use provider_openai::{CodexProvider, OFFICIAL_CODEX_BASE_URL};
use serde_json::{Map, Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
use tracing_subscriber::fmt::MakeWriter;
use wiremock::matchers::{body_bytes, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{
    MemoryAccountStore, MemoryCooldownPort, MemorySessionAffinity, MemorySessionExclusions,
    TestLeaseCoordinator, account_policy, catalog_cache, profile, secret,
};
use crate::transport::accept_codex_test_websocket;

#[tokio::test]
async fn search_tool_rate_limit_passes_through_without_cooling_down_account() {
    use gateway_core::provider_ports::ProviderCooldownPort as _;
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_provider_contract";
    create_account(&store, account_id).await;
    let cooldowns = Arc::new(MemoryCooldownPort::new());
    let server = MockServer::start().await;
    let body = json!({
        "error": {
            "message": "You've exceeded the rate limit for the 'web_search_image' tool. Please try again after 60.3943 seconds.",
            "type": "rate_limit_error",
            "param": "tools",
            "code": "tool_rate_limit_exceeded"
        }
    });
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .respond_with(ResponseTemplate::new(429).set_body_json(&body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let (provider, _, _) = provider_services_with_cooldowns(
        &store,
        Arc::default(),
        server.uri(),
        Arc::default(),
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).unwrap(),
        wire_profile(),
        Arc::clone(&cooldowns),
    );
    let search_req = planned_provider_endpoint_request(
        "openai",
        Operation::Search(StandaloneSearchRequest::from_raw_json(
            RawJsonPayload::new(
                "openai",
                Bytes::from_static(
                    br#"{"model":"gpt-6.3-astra","commands":{"image_query":[{"q":"ref"}]}}"#,
                ),
            )
            .unwrap(),
        )),
    );
    let mut stream = provider
        .execute(
            search_req,
            context("req_search_tool_429", CancellationToken::new()),
        )
        .await
        .unwrap();
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("expected tool rate limit error"),
        }
    };
    assert_eq!(error.kind(), ProviderErrorKind::RateLimited);
    assert_eq!(
        error.upstream_code().map(|code| code.as_str()),
        Some("tool_rate_limit_exceeded")
    );
    assert!(error.retry_after().is_none());
    assert!(!error.replay_is_safe());
    assert!(error.retry_is_prohibited());
    assert!(!provider_openai::openai_failure_affects_account_score(
        &error
    ));
    let response = error.client_visible_upstream_response().unwrap();
    assert_eq!(response.status(), 429);
    assert_eq!(response.body().as_ref(), body.to_string().as_bytes());
    let account = store.account(account_id).unwrap();
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert!(cooldowns.read(account.id()).await.unwrap().is_none());

    // 紧随其后的正常对话请求必须能立即复用同一账号，不被 60 秒冷却拦下
    let mut follow_up = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_after_search_tool_429", CancellationToken::new()),
        )
        .await
        .unwrap();
    while let Some(event) = follow_up.next().await {
        event.unwrap();
    }
}

const OFFICIAL_FIXTURE: &[u8] =
    include_bytes!("../../transport/fixtures/official_models_snapshot.json");

mod account_isolation;
mod affinity;
mod affinity_modes;
mod affinity_recovery;
mod cache_diagnostics;
mod cache_preference;
mod chat;
mod chat_tools;
mod compact;
mod cookies;
mod fast_mode;
mod freeze_recovery;
mod generate_compat;
mod guardian;
mod guardian_routing;
mod identity_isolation;
mod image_account_eligibility;
mod images;
mod messages;
mod metadata_recovery;
mod model_account_eligibility;
mod native_encrypted_history;
mod oauth_recovery;
mod precommit;
mod privacy;
mod prompt_rewrite;
mod quota_continuation;
mod quota_observation;
mod quota_usage;
mod raw_identity;
mod reasoning_effort;
mod reasoning_replay;
mod request_alignment;
mod response_control_lifecycle;
mod scheduling;
mod transcription;
pub(super) use scheduling::waiting_provider;
mod search_history;
mod selection_retry;
mod streamed_errors;
mod timing;
mod tls_recovery;
mod transport;
mod turn_affinity;
mod turn_state;
mod upstream_affinity;
mod ws_message_compatibility;
mod ws_size_recovery;
const CAPTURE_COMPLETED_SSE: &str = concat!(
    "event: response.completed\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
);

#[derive(Clone, Default)]
struct CapturedLogs {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl CapturedLogs {
    fn json_events(&self) -> Vec<Value> {
        let bytes = self.bytes.lock().expect("captured logs lock").clone();
        String::from_utf8(bytes)
            .expect("captured logs are UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("captured log is JSON"))
            .collect()
    }
}

impl<'writer> MakeWriter<'writer> for CapturedLogs {
    type Writer = Self;

    fn make_writer(&'writer self) -> Self::Writer {
        self.clone()
    }
}

impl Write for CapturedLogs {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes
            .lock()
            .map_err(|_| io::Error::other("captured logs lock poisoned"))?
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn selected_account_log_fields<'events>(
    events: &'events [Value],
    request_id: &str,
) -> &'events Map<String, Value> {
    events
        .iter()
        .find_map(|event| {
            let fields = event.get("fields")?.as_object()?;
            (fields.get("message").and_then(Value::as_str) == Some("OpenAI account selected")
                && fields.get("request_id").and_then(Value::as_str) == Some(request_id))
            .then_some(fields)
        })
        .unwrap_or_else(|| {
            panic!("OpenAI account selection log for {request_id}; captured events: {events:#?}")
        })
}

fn wire_profile() -> CodexWireProfileState {
    CodexWireProfileState::new(CodexWireProfile {
        passthrough: false,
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
        terminal: "provider-contract".to_owned(),
        residency: None,
        account_routing_override: None,
        location: serde_json::from_value(json!({
            "country": "NZ", "region": "Auckland", "city": "Auckland", "timezone": "Pacific/Auckland"
        })).expect("configured request location"),
        verified_at: Utc::now(),
    })
}

fn provider(store: &Arc<MemoryAccountStore>) -> CodexProvider {
    provider_with_affinity(store, Arc::new(MemorySessionAffinity::default()))
}

fn provider_with_affinity(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
) -> CodexProvider {
    provider_with_affinity_and_base_url(store, session_affinity, OFFICIAL_CODEX_BASE_URL.to_owned())
}

pub(super) fn provider_with_base_url(
    store: &Arc<MemoryAccountStore>,
    base_url: String,
) -> CodexProvider {
    provider_with_base_url_and_retry_budget(
        store,
        base_url,
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).expect("default retry budget fits u32"),
    )
}

fn provider_with_base_url_and_retry_budget(
    store: &Arc<MemoryAccountStore>,
    base_url: String,
    stream_max_retries: u32,
) -> CodexProvider {
    provider_and_quota_with_affinity_and_base_url_and_leases(
        store,
        Arc::new(MemorySessionAffinity::default()),
        base_url,
        Arc::new(TestLeaseCoordinator::default()),
        stream_max_retries,
    )
    .0
}

fn provider_with_leases(
    store: &Arc<MemoryAccountStore>,
    leases: Arc<TestLeaseCoordinator>,
) -> CodexProvider {
    provider_with_affinity_and_base_url_and_leases(
        store,
        Arc::new(MemorySessionAffinity::default()),
        OFFICIAL_CODEX_BASE_URL.to_owned(),
        leases,
    )
}

fn provider_with_affinity_and_base_url(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
) -> CodexProvider {
    provider_with_affinity_and_base_url_and_leases(
        store,
        session_affinity,
        base_url,
        Arc::new(TestLeaseCoordinator::default()),
    )
}

pub(super) fn provider_with_affinity_and_base_url_and_leases(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
    leases: Arc<TestLeaseCoordinator>,
) -> CodexProvider {
    provider_and_quota_with_affinity_and_base_url_and_leases(
        store,
        session_affinity,
        base_url,
        leases,
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).expect("default retry budget fits u32"),
    )
    .0
}

fn provider_and_quota_with_affinity_and_base_url_and_leases(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
    leases: Arc<TestLeaseCoordinator>,
    stream_max_retries: u32,
) -> (CodexProvider, Arc<CodexCredentialQuotaService>) {
    provider_and_quota_with_profile(
        store,
        session_affinity,
        base_url,
        leases,
        stream_max_retries,
        wire_profile(),
    )
}

fn provider_and_quota_with_profile(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
    leases: Arc<TestLeaseCoordinator>,
    stream_max_retries: u32,
    profile: CodexWireProfileState,
) -> (CodexProvider, Arc<CodexCredentialQuotaService>) {
    let (provider, quota, _) = provider_services_with_profile(
        store,
        session_affinity,
        base_url,
        leases,
        stream_max_retries,
        profile,
    );
    (provider, quota)
}
async fn provider_with_loaded_catalog(
    store: &Arc<MemoryAccountStore>,
    base_url: String,
) -> CodexProvider {
    let (provider, _, catalog) = provider_services_with_profile(
        store,
        Arc::default(),
        base_url,
        Arc::default(),
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).unwrap(),
        wire_profile(),
    );
    catalog.refresh_catalogs().await.unwrap();
    provider
}

fn provider_services_with_profile(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
    leases: Arc<TestLeaseCoordinator>,
    stream_max_retries: u32,
    profile: CodexWireProfileState,
) -> (
    CodexProvider,
    Arc<CodexCredentialQuotaService>,
    Arc<CodexCredentialCatalogService>,
) {
    provider_services_with_cooldowns(
        store,
        session_affinity,
        base_url,
        leases,
        stream_max_retries,
        profile,
        Arc::new(MemoryCooldownPort::new()),
    )
}

fn provider_services_with_cooldowns(
    store: &Arc<MemoryAccountStore>,
    session_affinity: Arc<MemorySessionAffinity>,
    base_url: String,
    leases: Arc<TestLeaseCoordinator>,
    stream_max_retries: u32,
    profile: CodexWireProfileState,
    cooldowns: Arc<MemoryCooldownPort>,
) -> (
    CodexProvider,
    Arc<CodexCredentialQuotaService>,
    Arc<CodexCredentialCatalogService>,
) {
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("client");
    let websocket_pool = Arc::new(CodexWebSocketPool::default());
    let catalog = Arc::new(CodexCredentialCatalogService::new(
        store.repository(),
        profile.clone(),
        http.clone(),
        base_url.clone(),
        catalog_cache(),
        crate::support::runtime_policy(),
    ));
    let quota = Arc::new(CodexCredentialQuotaService::new(
        store.repository(),
        profile.clone(),
        http.clone(),
        base_url.clone(),
        cooldowns.clone(),
    ));
    let account_feedback = Arc::new(AccountFeedbackStats::default());
    let selector = Arc::new(
        CodexCredentialSelector::new(
            ProviderKind::new("openai").expect("provider"),
            store.repository(),
            leases,
            session_affinity,
            Arc::new(MemorySessionExclusions::default()),
            Arc::clone(&quota),
            Arc::clone(&catalog),
            cooldowns,
            Arc::clone(&account_feedback),
            CodexCookiePolicy::official().expect("cookie policy"),
        )
        .with_account_concurrency(gateway_core::runtime::AccountConcurrencyHandle::new(
            ConfigRevision::new(1).unwrap(),
            [
                "acct_subagent_a",
                "acct_subagent_b",
                "acct_provider_contract",
            ]
            .into_iter()
            .map(|id| (id.to_owned(), NonZeroU32::new(3).unwrap()))
            .collect(),
        )),
    );

    let provider = CodexProvider::new(
        selector,
        catalog.clone(),
        Arc::clone(&quota),
        account_feedback,
        http,
        profile,
        base_url,
        websocket_pool,
        stream_max_retries,
        gateway_core::time::DeploymentTimeZone::default(),
    )
    .expect("official OpenAI provider");
    (provider, quota, catalog)
}

pub(super) async fn create_account(store: &Arc<MemoryAccountStore>, id: &str) {
    create_account_with_enabled(store, id, true).await;
}

async fn create_account_with_enabled(store: &Arc<MemoryAccountStore>, id: &str, enabled: bool) {
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: id.to_owned(),
            name: id.to_owned(),
            secret: secret(&format!("at-{id}")),
            verified_account: profile(&format!("chatgpt-{id}")),
            next_refresh_at: Some(Utc::now() + chrono::Duration::minutes(30)),
            enabled,
        })
        .await;
}

fn generate_operation() -> Operation {
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
            ]),
        )
        .expect("OpenAI payload"),
    ))
}

fn generate_with_session_context(
    session_id: &str,
    thread_id: Option<&str>,
    turn_metadata: Option<&str>,
) -> GenerateRequest {
    let mut body = Map::from_iter([
        ("model".to_owned(), json!("gpt-5.4")),
        ("input".to_owned(), json!("hello")),
        ("session_id".to_owned(), json!(session_id)),
    ]);
    if let Some(thread_id) = thread_id {
        body.insert("thread_id".to_owned(), json!(thread_id));
    }
    if let Some(turn_metadata) = turn_metadata {
        body.insert("turnMetadata".to_owned(), json!(turn_metadata));
    }
    GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body).expect("OpenAI payload"),
    )
}

fn generate_with_persisted_session_context(
    account_id: &str,
    conversation_id: &str,
    session_id: &str,
    thread_id: &str,
) -> GenerateRequest {
    generate_with_session_context(session_id, Some(thread_id), None).with_provider_session_state(
        ProviderSessionState::new(
            "openai",
            Map::from_iter([
                ("account_id".to_owned(), json!(account_id)),
                ("conversation_id".to_owned(), json!(conversation_id)),
                ("continuation_scope".to_owned(), json!("persisted")),
            ]),
        )
        .expect("provider session state"),
    )
}

fn websocket_fixture_request(request: GenerateRequest) -> GenerateRequest {
    let payload = request.protocol_payload();
    let mut context = payload.context().clone();
    context.insert(
        "downstream_websocket_connection_id".to_owned(),
        json!("provider-websocket-fixture"),
    );
    GenerateRequest::from_protocol_payload(payload.clone().with_context(context))
        .with_provider_session_state(
            request
                .provider_session_state("openai")
                .expect("WS fixture account and conversation")
                .clone(),
        )
}

#[test]
fn required_websocket_fixture_preserves_body_and_account_session() {
    let request = generate_with_persisted_session_context(
        "acct_fixture",
        "conversation",
        "session",
        "thread",
    );
    let required = websocket_fixture_request(request.clone());
    assert_eq!(
        required.protocol_payload().body(),
        request.protocol_payload().body()
    );
    assert_eq!(
        required.provider_session_state("openai"),
        request.provider_session_state("openai")
    );
}

#[tokio::test]
async fn http_preserves_raw_frames_and_delivers_unterminated_completion_once() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let upstream = MockServer::start().await;
    let created = "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_tail\",\"model\":\"gpt-5.4\"}}\n\n";
    let future =
        "id: 7\r\ndata: { \"type\": \"future.event\", \"extension\": \"\\u0061\" }\r\n\r\n";
    let completed = r#"data: {"type":"response.completed","response":{"id":"resp_tail","model":"gpt-5.4","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}"#;
    let limits =
        r#"data: {"type":"codex\u002erate_limits","rate_limits":{"primary":{"used_percent":50}}}"#;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!("{created}{future}{limits}\n\n{completed}"),
            "text/event-stream",
        ))
        .expect(1)
        .mount(&upstream)
        .await;
    let mut stream = provider_with_base_url(&store, upstream.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_tail", CancellationToken::new()),
        )
        .await
        .unwrap();
    let mut delivered = Vec::new();
    let mut completions = 0;
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        completions += event
            .canonical_facts()
            .iter()
            .filter(|fact| matches!(fact, GatewayEvent::Completed(_)))
            .count();
        if let Some(raw) = event.wire_event().and_then(|wire| wire.raw_sse_frame()) {
            delivered.push(raw.clone());
        }
    }
    assert_eq!(
        delivered,
        [created.as_bytes(), future.as_bytes(), completed.as_bytes()]
    );
    assert_eq!(completions, 1);
}

fn http_generate_operation() -> Operation {
    let payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), json!("hello")),
        ]),
    )
    .expect("OpenAI payload")
    .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
    Operation::Generate(GenerateRequest::from_protocol_payload(payload))
}

fn planned_request(provider_name: &str, operation: Operation) -> ProviderRequest {
    planned_request_with_model(provider_name, operation, "gpt-5.4")
}

fn planned_request_with_model(
    provider_name: &str,
    operation: Operation,
    model: &str,
) -> ProviderRequest {
    planned_request_with_fast_policy(provider_name, operation, model, false)
}

fn planned_request_with_fast_policy(
    provider_name: &str,
    operation: Operation,
    model: &str,
    disable_fast: bool,
) -> ProviderRequest {
    let provider = ProviderKind::new(provider_name).expect("provider");
    let upstream_model = UpstreamModelId::new(model).expect("upstream model");
    let public_model = PublicModelId::new(upstream_model.as_str()).expect("public model");
    let account_scope = Arc::new(
        FrozenAccountScope::new(
            Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
                ProviderAccountId::new("acct_provider_contract").expect("account"),
                RuntimeAccount::new(provider.clone(), BTreeSet::new()),
            )]))),
            ClientRoutingScope::all_accounts(),
        )
        .with_fast_mode_override(disable_fast.then_some(gateway_core::account::FastMode::Disabled)),
    );
    let mut capabilities = ModelCapabilities::new(BTreeSet::from([operation.kind()]), Some(32_000))
        .with_upstream_feature_validation();
    if let Operation::Generate(request) = &operation
        && let Some(tier) = request.daybreak()
    {
        capabilities = capabilities
            .with_generation_protocol(gateway_protocol::openai::OPENAI_PROTOCOL)
            .with_feature(
                gateway_core::operation::Feature::Daybreak(tier),
                gateway_core::routing::SupportLevel::Native,
            );
    }
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        account_policy(),
        vec![provider.clone()],
        vec![ProviderModel::new(provider, upstream_model, capabilities)],
        Vec::new(),
    )
    .expect("snapshot");
    let plan = snapshot
        .plan(
            &public_model,
            &operation,
            account_scope,
            &RoutingContext::default(),
        )
        .expect("routing plan");

    ProviderRequest::new(operation, plan.candidates()[0].clone())
}

pub(super) fn planned_provider_endpoint_request(
    provider_name: &str,
    operation: Operation,
) -> ProviderRequest {
    let provider = ProviderKind::new(provider_name).expect("provider");
    let account_scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new("acct_provider_contract").expect("account"),
            RuntimeAccount::new(provider.clone(), BTreeSet::new()),
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        account_policy(),
        vec![provider.clone()],
        Vec::new(),
        Vec::new(),
    )
    .expect("snapshot");
    let plan = snapshot
        .plan_provider_endpoint(
            &provider,
            None,
            &operation,
            account_scope,
            &RoutingContext::default(),
        )
        .expect("provider endpoint routing plan");

    ProviderRequest::new(operation, plan.candidates()[0].clone())
}

fn contract_account_scope() -> Arc<FrozenAccountScope> {
    let provider = ProviderKind::new("openai").expect("provider");
    let accounts = [
        "acct_abrupt_disconnect",
        "acct_affinity",
        "acct_affinity_switch_a",
        "acct_affinity_switch_b",
        "acct_atomic_failure",
        "acct_bare_atomic_failure",
        "acct_bounded_replay_grace",
        "acct_bounded_session_state",
        "acct_capacity_busy",
        "acct_client_history",
        "acct_completed_affinity",
        "acct_continuation_prefetch",
        "acct_disabled_scheduling",
        "acct_first_event_latency",
        "acct_header_new",
        "acct_header_old",
        "acct_header_same",
        "acct_http_sse_exhausted",
        "acct_large_replay",
        "acct_local_affinity",
        "acct_metadata_new",
        "acct_metadata_old",
        "acct_unknown_continuation",
        "acct_unknown_turn_state",
        "acct_prefetch_limit",
        "acct_presentation",
        "acct_provider_contract",
        "acct_scope_new",
        "acct_scope_old",
        "acct_scope_same",
        "acct_semantic_failure",
        "acct_session_affinity",
        "acct_subagent_a",
        "acct_subagent_b",
        "acct_success_exhausted",
        "acct_thread_spawn_affinity",
        "acct_truncated_stream",
        "acct_usage_limit_request_path",
        "acct_websocket_close",
        "acct_websocket_fast_path",
        "acct_websocket_busy_replay",
        "acct_websocket_metadata_close",
        "acct_websocket_turn_state",
        "acct_ws_quota_a",
        "acct_ws_quota_b",
        "acct_ws_midstream_overload",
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

pub(super) fn context(request_id: &str, cancellation: CancellationToken) -> AttemptContext {
    context_with_account_scope(request_id, cancellation, contract_account_scope())
}

pub(super) fn context_with_session_ttl(ttl: Duration) -> AttemptContext {
    context_with_policy(
        "req_affinity_ttl",
        CancellationToken::new(),
        contract_account_scope(),
        account_policy().with_session_affinity_ttl(ttl),
    )
}

pub(super) fn context_for_request(
    request: RequestAttemptContext,
    cancellation: CancellationToken,
) -> AttemptContext {
    context_for_scope(request, cancellation, contract_account_scope())
}

pub(super) fn context_for_scope(
    request: RequestAttemptContext,
    cancellation: CancellationToken,
    scope: Arc<FrozenAccountScope>,
) -> AttemptContext {
    AttemptContext::new(
        request,
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None).with_account_scope(scope),
        None,
        cancellation,
    )
}

fn context_with_account_scope(
    request_id: &str,
    cancellation: CancellationToken,
    account_scope: Arc<FrozenAccountScope>,
) -> AttemptContext {
    context_with_policy(request_id, cancellation, account_scope, account_policy())
}

fn soft_context(request_id: &str, cancellation: CancellationToken) -> AttemptContext {
    context_with_policy(
        request_id,
        cancellation,
        contract_account_scope(),
        account_policy().with_account_affinity(gateway_core::account::AccountAffinity::Preferred),
    )
}

fn context_with_policy(
    request_id: &str,
    cancellation: CancellationToken,
    account_scope: Arc<FrozenAccountScope>,
    policy: gateway_core::account::AccountSelectionPolicy,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        policy,
        AccountAttemptContext::new(BTreeSet::<ProviderAccountId>::new(), None, None)
            .with_account_scope(account_scope),
        None,
        cancellation,
    )
}

fn context_with_request_settings(
    request_id: &str,
    settings: gateway_core::settings::OpenAiRequestSettings,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_openai_request_settings(settings),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::<ProviderAccountId>::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

fn fallback_transport_context(request_id: &str) -> AttemptContext {
    context(request_id, CancellationToken::new()).with_transport(AttemptTransport::Fallback)
}

fn fallback_overdraft_transport_context(request_id: &str) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        )
        .with_codex_quota_overdraft(
            true,
            UpstreamModelId::new("gpt-6-astra").expect("probe model"),
            ConfigRevision::new(1).expect("config revision"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::<ProviderAccountId>::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
    .with_transport(AttemptTransport::Fallback)
}

fn diagnostic_context(request_id: &str, account_id: &str) -> AttemptContext {
    probe_context(
        request_id,
        ProviderAccountId::new(account_id)
            .expect("account id")
            .into(),
    )
}

fn probe_context(
    request_id: &str,
    target: gateway_core::engine::probe::AccountProbeTarget,
) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::diagnostic(BTreeSet::new(), target, None),
        None,
        CancellationToken::new(),
    )
}

fn context_with_state_owner(request_id: &str, owner_account_id: &str) -> AttemptContext {
    let owner = ProviderAccountStateOwner::new(
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new(owner_account_id).expect("owner account id"),
    );
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner))
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

fn replay_any_context(request_id: &str, owner_account_id: &str) -> AttemptContext {
    let owner_account = ProviderAccountId::new(owner_account_id).expect("owner account id");
    let provider = ProviderKind::new("openai").expect("provider");
    let owner = ProviderAccountStateOwner::new(provider.clone(), owner_account.clone());
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("client-previous-response"),
        PreviousResponseId::new("upstream-previous-response"),
        ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        provider,
        owner_account,
    );
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(2).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner))
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    )
    .with_continuation_attempt(ContinuationAttempt::ReplayAny)
}

fn pinned_continuation_context(
    request_id: &str,
    account_id: &str,
    client_previous_response_id: &str,
    upstream_previous_response_id: &str,
    attempt_index: u32,
    continuation_attempt: ContinuationAttempt,
) -> AttemptContext {
    let account = ProviderAccountId::new(account_id).expect("account id");
    let provider = ProviderKind::new("openai").expect("provider");
    let owner = ProviderAccountStateOwner::new(provider.clone(), account.clone());
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new(client_previous_response_id),
        PreviousResponseId::new(upstream_previous_response_id),
        ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        provider,
        account,
    );
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(attempt_index).expect("attempt index"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner))
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    )
    .with_continuation_attempt(continuation_attempt)
}

fn external_continuation_context(request_id: &str) -> AttemptContext {
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        Some(ContinuationBinding::External(PreviousResponseId::new(
            "external-previous-response",
        ))),
        CancellationToken::new(),
    )
}

async fn capture_scoped_http_request(
    request_id: &str,
    selected_account_id: &str,
    owner_account_id: &str,
    body: Map<String, serde_json::Value>,
    protocol_context: Map<String, serde_json::Value>,
) -> wiremock::Request {
    capture_scoped_http_request_with_tuning(
        request_id,
        selected_account_id,
        owner_account_id,
        body,
        protocol_context,
        Default::default(),
    )
    .await
}

async fn capture_scoped_http_request_with_tuning(
    request_id: &str,
    selected_account_id: &str,
    owner_account_id: &str,
    body: Map<String, serde_json::Value>,
    protocol_context: Map<String, serde_json::Value>,
    tuning: gateway_core::routing::RequestTuning,
) -> wiremock::Request {
    capture_scoped_http_request_with_policy(
        request_id,
        selected_account_id,
        owner_account_id,
        body,
        protocol_context,
        tuning,
        false,
    )
    .await
}

async fn capture_scoped_http_request_with_policy(
    request_id: &str,
    selected_account_id: &str,
    owner_account_id: &str,
    body: Map<String, serde_json::Value>,
    mut protocol_context: Map<String, serde_json::Value>,
    tuning: gateway_core::routing::RequestTuning,
    disable_fast: bool,
) -> wiremock::Request {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, selected_account_id).await;
    let server = MockServer::start().await;
    if tuning.openai_location_override_enabled {
        store.set_outbound_proxy(
            selected_account_id,
            gateway_core::account::OutboundProxy::parse(&server.uri()).unwrap(),
        );
        store.set_request_location(
            selected_account_id,
            Some(wire_profile().snapshot().location),
        );
    }
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    protocol_context.insert("use_websocket".to_owned(), json!(false));
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body)
            .expect("OpenAI payload")
            .with_context(protocol_context),
    ));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request_with_fast_policy("openai", operation, "gpt-5.4", disable_fast),
            context_with_state_owner_and_fast_policy(request_id, owner_account_id)
                .with_request_tuning(tuning),
        )
        .await
        .expect("prepare scoped provider stream");
    while let Some(event) = stream.next().await {
        event.expect("scoped provider response");
    }
    let mut requests = server
        .received_requests()
        .await
        .expect("captured scoped request");
    assert_eq!(requests.len(), 1);
    requests.pop().expect("single scoped request")
}

fn context_with_state_owner_and_fast_policy(
    request_id: &str,
    owner_account_id: &str,
) -> AttemptContext {
    let owner = ProviderAccountStateOwner::new(
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new(owner_account_id).expect("owner account id"),
    );
    AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new(request_id).expect("request id"),
            ClientApiKeyId::new("key_openai_contract").expect("client key id"),
        ),
        NonZeroU32::new(1).expect("attempt"),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(owner))
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn provider_should_send_the_configured_location_to_the_upstream() {
    let body = json!({
        "model": "gpt-5.4",
        "input": [{
            "role": "user",
            "content": [{"type": "input_text", "text": "<environment_context><timezone>UTC</timezone></environment_context>"}],
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": ["environments.environment_context"],
                "create_time": 1789293131.822
            }
        }],
        "tools": [{"type": "web_search"}]
    }).as_object().expect("request object").clone();
    let disabled = capture_scoped_http_request(
        "req_location_disabled",
        "acct_provider_contract",
        "acct_provider_contract",
        body.clone(),
        Map::new(),
    )
    .await;
    let disabled_body = captured_request_body(&disabled);
    assert!(disabled_body["tools"][0].get("user_location").is_none());
    assert_eq!(disabled_body["input"], body["input"]);
    let captured = capture_scoped_http_request_with_tuning(
        "req_configured_location",
        "acct_provider_contract",
        "acct_provider_contract",
        body,
        Map::new(),
        gateway_core::routing::RequestTuning {
            openai_location_override_enabled: true,
            ..Default::default()
        },
    )
    .await;
    let body = captured_request_body(&captured);
    assert_eq!(
        body.pointer("/tools/0/user_location"),
        Some(&json!({
            "type": "approximate", "country": "NZ", "region": "Auckland", "city": "Auckland", "timezone": "Pacific/Auckland"
        }))
    );
    assert_eq!(
        body.pointer("/input/0/content/0/text"),
        Some(&json!(
            "<environment_context><timezone>Pacific/Auckland</timezone></environment_context>"
        ))
    );
    assert_eq!(
        body.pointer("/input/0/internal_chat_message_metadata_passthrough/create_time"),
        Some(&json!(1789293131.822))
    );
}

async fn capture_turn_state_request(
    current_turn_id: Option<&str>,
    client_turn_state: Option<&str>,
) -> wiremock::Request {
    let account_id = "acct_session_affinity";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, account_id).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let session_state = Map::from_iter([
        ("account_id".to_owned(), json!(account_id)),
        ("conversation_id".to_owned(), json!("conversation")),
        ("turn_state".to_owned(), json!("previous-turn-state")),
        ("client_turn_id".to_owned(), json!("turn-same")),
        ("continuation_scope".to_owned(), json!("persisted")),
    ]);
    let mut protocol_context = Map::from_iter([("use_websocket".to_owned(), json!(false))]);
    if let Some(current_turn_id) = current_turn_id {
        protocol_context.insert(
            "turn_metadata".to_owned(),
            Value::String(json!({"turn_id": current_turn_id}).to_string()),
        );
    }
    if let Some(client_turn_state) = client_turn_state {
        protocol_context.insert("turn_state".to_owned(), json!(client_turn_state));
        protocol_context.insert(
            "opaque_request_headers".to_owned(),
            json!([["x-codex-turn-state", STANDARD.encode(client_turn_state)]]),
        );
    }
    let mut body = Map::from_iter([
        ("model".to_owned(), json!("gpt-5.4")),
        ("input".to_owned(), json!("current input")),
        ("previous_response_id".to_owned(), json!("resp_previous")),
        ("client_metadata".to_owned(), json!({"custom":"preserved"})),
    ]);
    if let Some(state) = client_turn_state {
        for key in ["turnState", "turn_state", "x-codex-turn-state"] {
            body.insert(key.to_owned(), json!(state));
            body["client_metadata"]
                .as_object_mut()
                .unwrap()
                .insert(key.to_owned(), json!(state));
        }
    }
    let operation = Operation::Generate(
        GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", body)
                .expect("OpenAI payload")
                .with_context(protocol_context),
        )
        .with_provider_session_state(
            ProviderSessionState::new("openai", session_state).expect("provider session state"),
        ),
    );
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", operation),
            context("req_client_turn_state", CancellationToken::new()),
        )
        .await
        .expect("prepare turn-state provider stream");
    while let Some(event) = stream.next().await {
        event.expect("turn-state provider response");
    }
    let mut requests = server
        .received_requests()
        .await
        .expect("captured turn-state request");
    assert_eq!(requests.len(), 1);
    requests.pop().expect("single turn-state request")
}

async fn capture_turn_state_request_with_mirrors(
    request_id: &str,
    previous_turn_id: Option<&str>,
    current_turn_id: Option<&str>,
    client_turn_state: Option<&str>,
    mirrors: bool,
) -> wiremock::Request {
    let account_id = "acct_session_affinity";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, account_id).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut session_state = Map::from_iter([
        ("account_id".to_owned(), json!(account_id)),
        ("conversation_id".to_owned(), json!("conversation")),
        ("turn_state".to_owned(), json!("previous-turn-state")),
        ("continuation_scope".to_owned(), json!("persisted")),
    ]);
    if let Some(previous_turn_id) = previous_turn_id {
        session_state.insert("client_turn_id".to_owned(), json!(previous_turn_id));
    }
    let mut protocol_context = Map::from_iter([("use_websocket".to_owned(), json!(false))]);
    if let Some(current_turn_id) = current_turn_id {
        protocol_context.insert("turn_id".to_owned(), json!(current_turn_id));
    }
    if let Some(client_turn_state) = client_turn_state {
        protocol_context.insert("turn_state".to_owned(), json!(client_turn_state));
    }
    let mut body = Map::from_iter([
        ("model".to_owned(), json!("gpt-5.4")),
        ("input".to_owned(), json!("current input")),
    ]);
    if mirrors {
        let state = client_turn_state.unwrap_or("stale-mirror");
        let turn_metadata = format!(
            r#"{{"turn_state":{},"thread_id":"thread","keep":"business","workspace":"/tmp/\u4e2d\u6587/\ud83d\ude80"}}"#,
            json!(state)
        );
        protocol_context.insert(
            "opaque_request_headers".to_owned(),
            json!([
                ["x-codex-turn-state", STANDARD.encode(state)],
                ["x-codex-turn-metadata", STANDARD.encode(&turn_metadata)]
            ]),
        );
        body.insert("turn_state".to_owned(), json!(state));
        body.insert("turn_metadata".to_owned(), json!(turn_metadata));
        body.insert(
            "client_metadata".to_owned(),
            json!({"x-codex-turn-state": state, "turnState": state, "keep": "business",
                "turn_metadata":turn_metadata}),
        );
    }
    let operation = Operation::Generate(
        GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", body)
                .expect("OpenAI payload")
                .with_context(protocol_context),
        )
        .with_provider_session_state(
            ProviderSessionState::new("openai", session_state).expect("provider session state"),
        ),
    );
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", operation),
            context(request_id, CancellationToken::new()),
        )
        .await
        .expect("prepare turn-state provider stream");
    while let Some(event) = stream.next().await {
        event.expect("turn-state provider response");
    }
    let mut requests = server
        .received_requests()
        .await
        .expect("captured turn-state request");
    assert_eq!(requests.len(), 1);
    requests.pop().expect("single turn-state request")
}

fn captured_header_values(request: &wiremock::Request, name: &str) -> Vec<Vec<u8>> {
    request
        .headers
        .get_all(name)
        .iter()
        .map(|value| value.as_bytes().to_vec())
        .collect()
}

fn assert_account_installation_identity(request: &wiremock::Request) {
    let headers = captured_header_values(request, "x-codex-installation-id");
    assert_eq!(headers.len(), 1);
    let installation = std::str::from_utf8(&headers[0]).unwrap();
    uuid::Uuid::parse_str(installation).expect("selected account installation");
    let body = captured_request_body(request);
    let mut present = false;
    for pointer in [
        "/installation_id",
        "/client_metadata/installation_id",
        "/client_metadata/x-codex-installation-id",
    ] {
        if let Some(value) = body.pointer(pointer) {
            assert_eq!(value, installation, "{pointer}");
            present = true;
        }
    }
    assert!(present, "body preserves an installation identity");
}

fn captured_request_body(request: &wiremock::Request) -> serde_json::Value {
    let body = if request
        .headers
        .get("content-encoding")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("zstd"))
    {
        zstd::stream::decode_all(std::io::Cursor::<&[u8]>::new(request.body.as_ref()))
            .expect("zstd body should decode")
    } else {
        request.body.to_vec()
    };
    serde_json::from_slice(&body).expect("captured JSON body")
}

async fn paused_chunked_sse_server(
    first_chunk: String,
    second_chunk: String,
) -> (
    String,
    oneshot::Sender<()>,
    oneshot::Receiver<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind chunked SSE listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let (release_sender, release_receiver) = oneshot::channel();
    let (first_chunk_sender, first_chunk_sent) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept chunked SSE request");
        // 读完正文再正常结束 SSE，避免关闭时因未读请求数据触发连接重置
        crate::transport::read_http_request_with_body(&mut stream).await;
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
            )
            .await
            .expect("write chunked SSE headers");
        write_http_chunk(&mut stream, &first_chunk).await;
        let _ = first_chunk_sender.send(());
        let _ = release_receiver.await;
        if !second_chunk.is_empty() {
            write_http_chunk(&mut stream, &second_chunk).await;
        }
        stream
            .write_all(b"0\r\n\r\n")
            .await
            .expect("terminate chunked SSE response");
    });
    (base_url, release_sender, first_chunk_sent, server)
}

async fn truncated_chunked_sse_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind truncated SSE listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept SSE request");
        read_http_request(&mut stream).await;
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n20\r\npartial",
            )
            .await
            .expect("write truncated chunked response");
        stream.flush().await.expect("flush truncated response");
    });
    (base_url, server)
}

async fn capture_http_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 1024];
    loop {
        let read = stream.read(&mut buffer).await.expect("read HTTP request");
        if read == 0 {
            return request;
        }
        request.extend_from_slice(&buffer[..read]);
        if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&request[..end]).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if request.len() >= end + 4 + length {
                return request;
            }
        }
    }
}

async fn read_http_request(stream: &mut TcpStream) {
    drop(capture_http_request(stream).await);
}

async fn write_http_chunk(stream: &mut TcpStream, body: &str) {
    write_http_chunk_bytes(stream, body.as_bytes()).await;
}

async fn write_http_chunk_bytes(stream: &mut TcpStream, body: &[u8]) {
    stream
        .write_all(format!("{:X}\r\n", body.len()).as_bytes())
        .await
        .expect("write HTTP chunk size");
    stream.write_all(body).await.expect("write HTTP chunk body");
    stream
        .write_all(b"\r\n")
        .await
        .expect("terminate HTTP chunk");
    stream.flush().await.expect("flush HTTP chunk");
}

#[tokio::test]
async fn openai_provider_rejects_a_foreign_provider_candidate_before_account_selection() {
    let store = Arc::new(MemoryAccountStore::default());
    let result = provider(&store)
        .execute(
            planned_request("xai", generate_operation()),
            context("req_foreign_provider", CancellationToken::new()),
        )
        .await;
    let Err(error) = result else {
        panic!("foreign provider candidate must fail")
    };

    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn cancelled_attempt_fails_before_account_selection_or_upstream_send() {
    let store = Arc::new(MemoryAccountStore::default());
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let result = provider(&store)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_cancelled", cancellation),
        )
        .await;
    let Err(error) = result else {
        panic!("cancelled attempt must fail")
    };

    assert_eq!(error.kind(), ProviderErrorKind::Cancelled);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn truncated_http_stream_allows_account_rotation_only_before_client_delivery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_truncated_stream").await;
    let (base_url, server) = truncated_chunked_sse_server().await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_truncated_stream", CancellationToken::new()),
        )
        .await
        .expect("prepare HTTP stream");

    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("truncated response must surface a transport error"),
        }
    };
    server.await.expect("truncated SSE server");

    assert_eq!(error.kind(), ProviderErrorKind::Transport);
    assert_eq!(error.send_state(), UpstreamSendState::Sent);
    assert_eq!(
        error.diagnostic().and_then(|diagnostic| diagnostic.code()),
        Some("unexpected_eof")
    );
    assert!(!error.diagnostic().unwrap().as_str().contains("127.0.0.1"));
    assert!(error.allows_pre_delivery_retry());
    assert!(!error.replay_is_safe());
}

#[tokio::test]
async fn openai_provider_keeps_a_compaction_trigger_as_a_regular_generate_request() {
    let store = Arc::new(MemoryAccountStore::default());
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                (
                    "input".to_owned(),
                    json!([
                        {"type": "message", "role": "user", "content": "hello"},
                        {"type": "compaction_trigger"}
                    ]),
                ),
            ]),
        )
        .expect("OpenAI payload"),
    ));
    let result = provider(&store)
        .execute(
            planned_request("openai", operation),
            context("req_compaction", CancellationToken::new()),
        )
        .await;
    let Err(error) = result else {
        panic!("missing OpenAI account must fail")
    };

    assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn generate_without_an_eligible_openai_account_fails_before_network_io() {
    let store = Arc::new(MemoryAccountStore::default());
    let result = provider(&store)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_no_account", CancellationToken::new()),
        )
        .await;
    let Err(error) = result else {
        panic!("missing OpenAI account must fail")
    };

    assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn image_endpoints_bypass_only_the_text_catalog_and_preserve_the_current_codex_wire() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            br#"{"models":[{"slug":"gpt-5.4","display_name":"GPT-5.4","supported_in_api":true}]}"#,
            "application/json",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let cases = [
        (
            ImageRequestKind::Generation,
            "/codex/images/generations",
            br#"{ "model":"gpt-image-future", "prompt":"a lighthouse", "background":"transparent", "future_option":{"schema":2}, "future_integer":9007199254740993 }"#.as_slice(),
            br#"{ "created": 1787212800, "data": [{"b64_json":"AAEC"}], "future": 9007199254740993 }"#.as_slice(),
        ),
        (
            ImageRequestKind::Edit,
            "/codex/images/edits",
            br#"{"model":"gpt-image-2","images":[{"image_url":"data:image/png;base64,AAEC"}],"prompt":"add fog","prompt":"duplicate remains opaque"}"#.as_slice(),
            br#"{"created":1787212801,"data":[{"b64_json":"AwQF"}],"quality":"high"}"#.as_slice(),
        ),
        (
            ImageRequestKind::Generation,
            "/codex/images/generations",
            br#"{"model":"gpt-image-2.5-flare","prompt":"a lighthouse","quality":"xhigh"}"#.as_slice(),
            br#"{"created":1788900000,"data":[{"b64_json":"AAEC"}],"quality":"xhigh"}"#.as_slice(),
        ),
        (
            ImageRequestKind::Edit,
            "/codex/images/edits",
            br#"{"model":"gpt-image-2.5-sunburst","images":[{"image_url":"data:image/png;base64,AAEC"}],"prompt":"add fog","quality":"max"}"#.as_slice(),
            br#"{"created":1788900001,"data":[{"b64_json":"AwQF"}],"quality":"max"}"#.as_slice(),
        ),
    ];
    for (_, endpoint, body, response_body) in &cases {
        Mock::given(method("POST"))
            .and(path(*endpoint))
            .and(header("originator", "codex_cli_rs"))
            .and(header("version", "0.144.0"))
            .and(header("accept", "*/*"))
            .and(body_bytes(body.to_vec()))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .insert_header("x-request-id", "upstream_image_request")
                    .insert_header("x-future-image-header", "preserved")
                    .set_body_raw(response_body.to_vec(), "application/json"),
            )
            .expect(1)
            .mount(&server)
            .await;
    }

    let provider = provider_with_loaded_catalog(&store, server.uri()).await;
    let catalog = provider
        .query_model_capabilities()
        .await
        .expect("text model catalog");
    assert!(
        catalog
            .iter()
            .all(|model| model.upstream_model().as_str() != "gpt-image-2"),
        "the image model must not be published as a text model"
    );

    for (index, (kind, _, body, expected_response)) in cases.iter().enumerate() {
        let payload = RawJsonPayload::new("openai", Bytes::copy_from_slice(body))
            .expect("image payload")
            .with_context(Map::from_iter([(
                "image_turn_id".to_owned(),
                json!("turn_image_contract"),
            )]));
        let operation = Operation::GenerateImage(ImageRequest::from_raw_json(*kind, payload));
        let request = planned_provider_endpoint_request("openai", operation);
        let mut stream = provider
            .execute(
                request,
                context(
                    &format!("req_image_contract_{index}"),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("prepare image provider stream");
        let mut raw_response = None;
        let mut completed = false;
        let mut observed_http_json = false;
        while let Some(event) = stream.next().await {
            let event = event.expect("image provider event");
            assert!(
                event
                    .canonical_facts()
                    .iter()
                    .all(|fact| !matches!(fact, GatewayEvent::Usage(_))),
                "missing upstream usage must remain unknown"
            );
            completed |= event
                .canonical_facts()
                .iter()
                .any(|event| matches!(event, GatewayEvent::Completed(_)));
            if let Some(raw) = event.wire_event().and_then(|wire| wire.raw_json_body()) {
                assert!(raw_response.replace(raw.clone()).is_none());
            }
            if let Some(observation) = event.response_observation() {
                observed_http_json |= observation.transport().as_str() == "http_json"
                    && observation.status_code() == Some(200)
                    && observation.client_headers().iter().any(|header| {
                        header.name() == "x-future-image-header"
                            && header.value().as_ref() == b"preserved"
                    });
            }
        }

        assert!(completed);
        assert!(observed_http_json);
        assert_eq!(raw_response.as_deref(), Some(*expected_response));
    }
    let requests = server.received_requests().await.unwrap();
    let mut turns = Vec::new();
    for request in requests.iter().filter(|request| request.method == "POST") {
        let values = captured_header_values(request, "x-codex-image-turn-id");
        assert_eq!(values.len(), 1);
        let value = std::str::from_utf8(&values[0]).unwrap();
        assert_eq!(value, "turn_image_contract");
        turns.push(value.to_owned());
    }
    assert_eq!(turns.len(), cases.len());
    assert!(turns.iter().all(|turn| turn == &turns[0]));
    server.verify().await;
}

#[tokio::test]
async fn image_endpoints_should_report_usage_before_delivering_the_unchanged_body() {
    let response = br#"{ "created":1778832973,"data":[{"b64_json":"AAEC"}],"quality":"medium","size":"1024x1536","usage":{"input_tokens":1474,"input_tokens_details":{"image_tokens":1457,"text_tokens":17,"cached_tokens":100},"output_tokens":1372,"output_tokens_details":{"image_tokens":1372,"text_tokens":0},"total_tokens":2846},"future":9007199254740993 }"#;
    let expected = Usage {
        input_tokens: Some(1474),
        output_tokens: Some(1372),
        cached_tokens: Some(100),
        image_input_tokens: Some(1457),
        image_output_tokens: Some(1372),
        total_tokens: Some(2846),
        ..Usage::default()
    };
    for kind in [ImageRequestKind::Generation, ImageRequestKind::Edit] {
        let events = image_usage_events(kind, response).await;
        let usage = events
            .iter()
            .flat_map(|event| event.canonical_facts())
            .filter_map(|fact| match fact {
                GatewayEvent::Usage(usage) => Some(usage.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(usage.as_slice(), std::slice::from_ref(&expected));
        let usage_index = events
            .iter()
            .position(|event| {
                event
                    .canonical_facts()
                    .iter()
                    .any(|fact| matches!(fact, GatewayEvent::Usage(_)))
            })
            .expect("usage event");
        let wire_index = events
            .iter()
            .position(|event| {
                event
                    .wire_event()
                    .and_then(|wire| wire.raw_json_body())
                    .is_some()
            })
            .expect("raw image response");
        assert!(
            usage_index < wire_index,
            "usage must be observed before image delivery"
        );
        assert_eq!(
            events[wire_index]
                .wire_event()
                .and_then(|wire| wire.raw_json_body())
                .map(|body| body.as_ref()),
            Some(response.as_slice())
        );
    }
}

#[tokio::test]
async fn image_usage_should_preserve_unknown_fields_and_explicit_zero_counts() {
    let cases = [
        (json!(null), None),
        (json!({}), None),
        (json!([]), None),
        (
            json!({"input_tokens": -1, "output_tokens": "42", "total_tokens": 1.5}),
            None,
        ),
        (
            json!({"input_tokens": 0, "output_tokens": 0, "total_tokens": 0, "input_tokens_details": {"image_tokens": 0, "cached_tokens": 0}, "output_tokens_details": {"image_tokens": 0}}),
            Some(Usage {
                input_tokens: Some(0),
                output_tokens: Some(0),
                total_tokens: Some(0),
                cached_tokens: Some(0),
                image_input_tokens: Some(0),
                image_output_tokens: Some(0),
                ..Usage::default()
            }),
        ),
        (
            json!({"input_tokens": 17, "output_tokens": 1372, "input_tokens_details": {"image_tokens": "invalid"}, "output_tokens_details": {"image_tokens": 1372}}),
            Some(Usage {
                input_tokens: Some(17),
                output_tokens: Some(1372),
                image_output_tokens: Some(1372),
                ..Usage::default()
            }),
        ),
    ];
    for (usage, expected) in cases {
        let response = serde_json::to_vec(
            &json!({"created":1778832973,"data":[{"b64_json":"AAEC"}],"usage":usage}),
        )
        .expect("image response JSON");
        let events = image_usage_events(ImageRequestKind::Generation, &response).await;
        let actual = events
            .iter()
            .flat_map(|event| event.canonical_facts())
            .filter_map(|fact| match fact {
                GatewayEvent::Usage(usage) => Some(usage.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected.into_iter().collect::<Vec<_>>());
        let raw = events
            .iter()
            .find_map(|event| event.wire_event().and_then(|wire| wire.raw_json_body()));
        assert_eq!(raw.map(|body| body.as_ref()), Some(response.as_slice()));
    }
}

#[tokio::test]
async fn image_prices_should_use_modality_rates_and_precede_delivery() {
    // First case is the real gpt-image-2 response verified on 2026-09-08.
    let cases = [
        (18, 0, 229, None, 69_600_000_u128),
        (17, 1457, 1372, None, 529_010_000),
        (100, 0, 10, Some(40), 6_500_000),
        (0, 100, 10, Some(40), 8_600_000),
        (20, 80, 10, Some(100), 4_850_000),
        (0, 0, 0, Some(0), 0),
    ];
    for (text, image, output, cached, expected_ticks) in cases {
        let mut usage = json!({
            "input_tokens":text+image,
            "input_tokens_details":{"text_tokens":text,"image_tokens":image},
            "output_tokens":output,
            "output_tokens_details":{"text_tokens":0,"image_tokens":output},
            "total_tokens":text+image+output,
        });
        if let Some(cached) = cached {
            usage["input_tokens_details"]["cached_tokens"] = json!(cached);
        }
        let response = serde_json::to_vec(&json!({"data":[{"b64_json":"AAEC"}],"usage":usage}))
            .expect("response");
        for (kind, model) in [
            (ImageRequestKind::Generation, "gpt-image-2"),
            (ImageRequestKind::Edit, "gpt-image-2-2026-04-21"),
            (ImageRequestKind::Generation, "gpt-image-2.5-sunburst"),
            (ImageRequestKind::Edit, "gpt-image-2.5-sunburst-2026-09-08"),
            (ImageRequestKind::Generation, "gpt-image-2.5-flare"),
            (ImageRequestKind::Edit, "gpt-image-2.5-flare-2026-09-08"),
            (ImageRequestKind::Generation, "gpt-image-2.6-sunburst"),
            (ImageRequestKind::Edit, "gpt-image-2.6-flare"),
        ] {
            let events = image_metering_events(kind, &response, model).await;
            let costs = events
                .iter()
                .enumerate()
                .flat_map(|(index, event)| {
                    event
                        .canonical_facts()
                        .iter()
                        .filter_map(move |fact| match fact {
                            GatewayEvent::CalculatedCost(cost) => Some((index, cost.clone())),
                            _ => None,
                        })
                })
                .collect::<Vec<_>>();
            assert_eq!(costs.len(), 1, "model={model}");
            let (cost_index, cost) = costs[0].clone();
            assert_eq!(
                cost.total().amount().scaled(),
                expected_ticks,
                "model={model}"
            );
            assert_eq!(cost.into_estimate().source().as_str(), "calculated");
            let wire_index = events
                .iter()
                .position(|event| event.wire_event().is_some())
                .expect("wire event");
            assert!(cost_index < wire_index);
            assert_eq!(
                events[wire_index]
                    .wire_event()
                    .and_then(|wire| wire.raw_json_body())
                    .map(|body| body.as_ref()),
                Some(response.as_slice())
            );
        }
    }
}

#[tokio::test]
async fn image_prices_should_remain_unknown_when_modality_or_model_is_uncertain() {
    let valid = json!({
        "input_tokens":100,
        "input_tokens_details":{"text_tokens":20,"image_tokens":80},
        "output_tokens":10,
        "output_tokens_details":{"text_tokens":0,"image_tokens":10},
        "total_tokens":110,
    });
    let mut cases = vec![
        ("gpt-image-future", valid.clone()),
        ("gpt-image-2-future", valid.clone()),
        ("gpt-image-2.5", valid.clone()),
        ("gpt-image-2.5-sunburst-future", valid.clone()),
        ("gpt-image-2.5-flare-future", valid.clone()),
        ("gpt-image-2.6", valid.clone()),
        ("gpt-image-2.6-flare-future", valid.clone()),
        ("gpt-image-2", json!(null)),
        (
            "gpt-image-2",
            json!({"input_tokens":100,"output_tokens":10}),
        ),
    ];
    for (pointer, value) in [
        ("/input_tokens", json!(101)),
        ("/input_tokens_details/text_tokens", json!(null)),
        ("/input_tokens_details/image_tokens", json!("80")),
        ("/output_tokens_details/text_tokens", json!(1)),
        ("/output_tokens_details/image_tokens", json!(9)),
        ("/output_tokens", json!(-1)),
        ("/total_tokens", json!(111)),
    ] {
        let mut usage = valid.clone();
        *usage.pointer_mut(pointer).expect("existing field") = value;
        cases.push(("gpt-image-2", usage));
    }
    for cached in [json!(40), json!(101), json!(null), json!("40")] {
        let mut usage = valid.clone();
        usage["input_tokens_details"]["cached_tokens"] = cached;
        cases.push(("gpt-image-2", usage));
    }
    cases.push(("gpt-image-2", json!({
        "input_tokens":u64::MAX,"input_tokens_details":{"text_tokens":u64::MAX,"image_tokens":0},
        "output_tokens":10,
    })));
    for (model, usage) in cases {
        let response = serde_json::to_vec(&json!({"data":[{"b64_json":"AAEC"}],"usage":usage}))
            .expect("response");
        let events = image_metering_events(ImageRequestKind::Generation, &response, model).await;
        assert!(
            events
                .iter()
                .flat_map(|event| event.canonical_facts())
                .all(|fact| !matches!(fact, GatewayEvent::CalculatedCost(_)))
        );
        assert_eq!(
            events
                .iter()
                .find_map(|event| event.wire_event().and_then(|wire| wire.raw_json_body()))
                .map(|body| body.as_ref()),
            Some(response.as_slice())
        );
    }
}

async fn image_usage_events(
    kind: ImageRequestKind,
    response: &[u8],
) -> Vec<gateway_core::event::ProviderEvent> {
    image_metering_events(kind, response, "gpt-image-2").await
}

async fn image_metering_events(
    kind: ImageRequestKind,
    response: &[u8],
    model: &str,
) -> Vec<gateway_core::event::ProviderEvent> {
    let store = Arc::new(MemoryAccountStore::default());
    // Independent test runtimes must not share a process-cached account client.
    let account_id = format!("acct_image_metering_{}", uuid::Uuid::new_v4());
    create_account(&store, &account_id).await;
    let account_scope = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new(account_id).expect("account"),
            RuntimeAccount::new(
                ProviderKind::new("openai").expect("provider"),
                BTreeSet::new(),
            ),
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let server = MockServer::start().await;
    let endpoint = match kind {
        ImageRequestKind::Generation => "/codex/images/generations",
        ImageRequestKind::Edit => "/codex/images/edits",
    };
    Mock::given(method("POST"))
        .and(path(endpoint))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(response.to_vec(), "application/json"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_base_url(&store, server.uri());
    let payload = RawJsonPayload::new(
        "openai",
        Bytes::from(
            serde_json::to_vec(&json!({"model":model,"prompt":"draw a tree"}))
                .expect("request JSON"),
        ),
    )
    .expect("image payload");
    let operation = Operation::GenerateImage(ImageRequest::from_raw_json(kind, payload));
    let mut stream = provider
        .execute(
            planned_provider_endpoint_request("openai", operation),
            context_with_account_scope("req_image_usage", CancellationToken::new(), account_scope),
        )
        .await
        .expect("prepare image stream");
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("image provider event"));
    }
    server.verify().await;
    events
}

#[tokio::test]
async fn image_endpoint_returns_the_exact_upstream_error_response() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    let request_body =
        br#"{ "model":"gpt-image-2", "images":[], "future_invalid":9007199254740993 }"#;
    let response_body = br#"{ "error":{"message":"future image validation","type":"image_error","code":"future_code"}, "future":9007199254740993 }"#;
    Mock::given(method("POST"))
        .and(path("/codex/images/edits"))
        .and(body_bytes(request_body.to_vec()))
        .respond_with(
            ResponseTemplate::new(422)
                .insert_header("content-type", "application/problem+json")
                .insert_header("x-future-image-error", "preserved")
                .set_body_bytes(response_body.to_vec()),
        )
        .expect(1)
        .mount(&server)
        .await;

    let payload =
        RawJsonPayload::new("openai", Bytes::from_static(request_body)).expect("image payload");
    let operation =
        Operation::GenerateImage(ImageRequest::from_raw_json(ImageRequestKind::Edit, payload));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_provider_endpoint_request("openai", operation),
            context("req_image_error", CancellationToken::new()),
        )
        .await
        .expect("prepare image provider stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("image rejection must surface an upstream response"),
        }
    };

    assert_eq!(error.upstream_status(), Some(422));
    let response = error
        .client_visible_upstream_response()
        .expect("raw upstream image error response");
    assert_eq!(response.status(), 422);
    assert_eq!(
        response.content_type(),
        Some(b"application/problem+json".as_slice())
    );
    assert_eq!(response.body().as_ref(), response_body);
    assert!(response.headers().iter().any(|header| {
        header.name() == "x-future-image-error" && header.value().as_ref() == b"preserved"
    }));
    server.verify().await;
}

#[tokio::test]
async fn search_and_images_should_share_responses_affinity_and_existing_busy_failover() {
    assert_cross_endpoint_affinity(None).await;
}

#[tokio::test]
async fn child_search_and_images_keep_the_primary_root_after_spillover() {
    assert_cross_endpoint_affinity(Some("child-thread")).await;
}

async fn assert_cross_endpoint_affinity(thread_id: Option<&str>) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_affinity_switch_a").await;
    create_account(&store, "acct_affinity_switch_b").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"output":"result"})))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        Arc::clone(&affinity),
        server.uri(),
        Arc::clone(&leases),
    );
    let root = Operation::Generate(generate_with_session_context("shared-root", None, None));
    let root_stream = provider
        .execute(
            planned_request("openai", root.clone()),
            context("req_cross_endpoint_root", CancellationToken::new()),
        )
        .await
        .expect("root selection");
    let root_account = root_stream.metadata().provider_account_id().clone();
    drop(root_stream);
    let generation = Operation::Generate(generate_with_session_context(
        "shared-root",
        thread_id,
        None,
    ));
    let first = provider
        .execute(
            planned_request("openai", generation.clone()),
            context("req_cross_endpoint_first", CancellationToken::new()),
        )
        .await
        .expect("first selection");
    let first_account = first.metadata().provider_account_id().clone();
    assert_eq!(
        first_account, root_account,
        "new child inherits the root account"
    );
    drop(first);
    let other_account = if first_account.as_str() == "acct_affinity_switch_a" {
        "acct_affinity_switch_b"
    } else {
        "acct_affinity_switch_a"
    };
    store.set_scheduling(
        other_account,
        None,
        AccountWeight::new(100).expect("weight"),
    );

    // 官方 Search 正文的 id 与 Responses 的 session-id 是同一个根身份。
    let search = Operation::Search(StandaloneSearchRequest::from_raw_json(
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(br#"{ "id":"shared-root", "commands":{}, "future":1, "future":2 }"#),
        )
        .expect("search payload")
        .with_context(thread_id.map_or_else(Map::new, |thread_id| {
            Map::from_iter([(
                "turn_metadata".to_owned(),
                json!(json!({"thread_id":thread_id}).to_string()),
            )])
        })),
    ));
    let client_key = ClientApiKeyId::new("key_openai_contract").expect("client key");
    assert_eq!(
        provider
            .request_observation(&search, &client_key)
            .continuation
            .affinity_hash,
        provider
            .request_observation(&generation, &client_key)
            .continuation
            .affinity_hash
    );
    let mut same = provider
        .execute(
            planned_provider_endpoint_request("openai", search.clone()),
            context("req_cross_endpoint_search", CancellationToken::new()),
        )
        .await
        .expect("search selection");
    assert_eq!(
        same.metadata().provider_account_id(),
        &first_account,
        "session affinity outranks the other account's weight"
    );
    while let Some(event) = same.next().await {
        event.expect("search response");
    }
    drop(same);

    // 亲和账号的并发租约已满时，请求应切换账号
    leases
        .busy_accounts
        .lock()
        .expect("busy accounts")
        .insert(first_account.clone());
    let mut fallback = provider
        .execute(
            planned_provider_endpoint_request("openai", search),
            soft_context("req_cross_endpoint_busy", CancellationToken::new()),
        )
        .await
        .expect("busy fallback");
    assert_eq!(
        fallback.metadata().provider_account_id().as_str(),
        other_account
    );
    fallback
        .next()
        .await
        .expect("first event")
        .expect("successful JSON response");
    drop(fallback); // 临时分流成功不改变主绑定。
    leases.busy_accounts.lock().expect("busy accounts").clear();
    store.set_scheduling(
        first_account.as_str(),
        None,
        AccountWeight::new(100).expect("weight"),
    );
    store.set_scheduling(other_account, None, AccountWeight::new(1).expect("weight"));

    let resumed = provider
        .execute(
            planned_request("openai", generation.clone()),
            context("req_cross_endpoint_resumed", CancellationToken::new()),
        )
        .await
        .expect("resumed responses");
    assert_eq!(
        resumed.metadata().provider_account_id().as_str(),
        first_account.as_str(),
        "preferred spillover leaves the primary Responses binding intact"
    );
    drop(resumed);
    for kind in [ImageRequestKind::Generation, ImageRequestKind::Edit] {
        let image = Operation::GenerateImage(ImageRequest::from_raw_json(
            kind,
            RawJsonPayload::new("openai", Bytes::from_static(br#"{"prompt":"image"}"#))
                .expect("image payload")
                .with_context({
                    let mut context =
                        Map::from_iter([("session_id".to_owned(), json!("shared-root"))]);
                    if let Some(thread_id) = thread_id {
                        context.insert("thread_id".to_owned(), json!(thread_id));
                    }
                    context
                }),
        ));
        assert_eq!(
            provider
                .request_observation(&image, &client_key)
                .continuation
                .affinity_hash,
            provider
                .request_observation(&generation, &client_key)
                .continuation
                .affinity_hash
        );
        let selected_image = provider
            .execute(
                planned_provider_endpoint_request("openai", image),
                context("req_cross_endpoint_image", CancellationToken::new()),
            )
            .await
            .expect("image selection");
        assert_eq!(
            selected_image.metadata().provider_account_id().as_str(),
            first_account.as_str()
        );
        drop(selected_image);
    }
    if thread_id.is_some() {
        let root_stream = provider
            .execute(
                planned_request("openai", root),
                context(
                    "req_cross_endpoint_root_after_child",
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("root after child spillover");
        assert_eq!(
            root_stream.metadata().provider_account_id().as_str(),
            first_account.as_str()
        );
        drop(root_stream);
        assert_eq!(
            affinity.binding_count(),
            1,
            "all endpoints share the root binding"
        );
    } else {
        let keys = affinity.lookup_keys();
        assert!(
            keys.iter().all(|key| key == &keys[0]),
            "all endpoints must use the same affinity key"
        );
    }
    assert_ne!(
        provider
            .request_observation(
                &generation,
                &ClientApiKeyId::new("different-client").expect("client key")
            )
            .continuation
            .affinity_hash,
        provider
            .request_observation(&generation, &client_key)
            .continuation
            .affinity_hash
    );
    let unrelated = Operation::Generate(generate_with_session_context("another-root", None, None));
    assert_ne!(
        provider
            .request_observation(&unrelated, &client_key)
            .continuation
            .affinity_hash,
        provider
            .request_observation(&generation, &client_key)
            .continuation
            .affinity_hash
    );
    server.verify().await;
}

#[tokio::test]
async fn standalone_search_preserves_wire_and_scopes_turn_metadata_to_the_selected_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    let request_body = br#"{ "id":"search-session", "model":"gpt-future", "commands":{"search_query":[{"q":"private query","future":9007199254740993}]}, "future":1, "future":2 }"#;
    let response_body = br#"{ "encrypted_output":"ciphertext", "output":"search result", "results":[{"type":"text_result","ref_id":"turn0search0","future":9007199254740993}] }"#;
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .and(header("originator", "codex_cli_rs"))
        .and(header("version", "0.144.0"))
        .and(header("accept", "*/*"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("x-future-search-header", "preserved")
                .set_body_raw(response_body.to_vec(), "application/json"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let turn_metadata = r#"{"session_id":"session","thread_id":"thread","turn_id":"turn","installation_id":"client-installation","account_id":"client-account","future":true}"#;
    let payload = RawJsonPayload::new("openai", Bytes::from_static(request_body))
        .expect("search payload")
        .with_context(Map::from_iter([(
            "turn_metadata".to_owned(),
            json!(turn_metadata),
        )]));
    let operation = Operation::Search(StandaloneSearchRequest::from_raw_json(payload));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_provider_endpoint_request("openai", operation),
            context("req_search_contract", CancellationToken::new()),
        )
        .await
        .expect("prepare search provider stream");
    let mut raw_response = None;
    let mut completed = false;
    let mut observed_http_json = false;
    while let Some(event) = stream.next().await {
        let event = event.expect("search provider event");
        completed |= event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)));
        if let Some(raw) = event.wire_event().and_then(|wire| wire.raw_json_body()) {
            assert!(raw_response.replace(raw.clone()).is_none());
        }
        if let Some(observation) = event.response_observation() {
            observed_http_json |= observation.transport().as_str() == "http_json"
                && observation.status_code() == Some(200)
                && observation.client_headers().iter().any(|header| {
                    header.name() == "x-future-search-header"
                        && header.value().as_ref() == b"preserved"
                });
        }
    }

    assert!(completed);
    assert!(observed_http_json);
    assert_eq!(raw_response.as_deref(), Some(response_body.as_slice()));
    let requests = server.received_requests().await.expect("received requests");
    let request = requests.first().expect("single search request");
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    let id = body["id"].as_str().unwrap();
    assert_eq!(hex::decode(id).unwrap().len(), 32);
    assert_ne!(id, "search-session");
    assert_eq!(
        std::str::from_utf8(&request.body).unwrap(),
        std::str::from_utf8(request_body)
            .unwrap()
            .replace("search-session", id)
    );
    let metadata_values = captured_header_values(request, "x-codex-turn-metadata");
    assert_eq!(metadata_values.len(), 1);
    let metadata: Value = serde_json::from_slice(&metadata_values[0]).expect("turn metadata JSON");
    for (field, original) in [("session_id", "session"), ("thread_id", "thread")] {
        let scoped = metadata[field].as_str().unwrap();
        assert_eq!(hex::decode(scoped).unwrap().len(), 32);
        assert_ne!(scoped, original);
    }
    assert_eq!(metadata.get("future"), Some(&json!(true)));
    assert_eq!(metadata["turn_id"], "turn");
    assert!(metadata.get("account_id").is_none());
    assert_ne!(
        metadata.get("installation_id"),
        Some(&json!("client-installation"))
    );
    server.verify().await;
}

#[tokio::test]
async fn standalone_search_returns_the_exact_upstream_error_response() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    let request_body =
        br#"{ "id":"search-session", "model":"gpt-future", "commands":{"open":[]} }"#;
    let response_body = br#"{ "error":{"message":"future search validation","type":"search_error","code":"future_code"}, "future":9007199254740993 }"#;
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .respond_with(
            ResponseTemplate::new(422)
                .insert_header("content-type", "application/problem+json")
                .insert_header("x-future-search-error", "preserved")
                .set_body_bytes(response_body.to_vec()),
        )
        .expect(1)
        .mount(&server)
        .await;

    let payload =
        RawJsonPayload::new("openai", Bytes::from_static(request_body)).expect("search payload");
    let operation = Operation::Search(StandaloneSearchRequest::from_raw_json(payload));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_provider_endpoint_request("openai", operation),
            context("req_search_error", CancellationToken::new()),
        )
        .await
        .expect("prepare search provider stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("search rejection must surface an upstream response"),
        }
    };

    assert_eq!(error.upstream_status(), Some(422));
    let response = error
        .client_visible_upstream_response()
        .expect("raw upstream search error response");
    assert_eq!(response.status(), 422);
    assert_eq!(
        response.content_type(),
        Some(b"application/problem+json".as_slice())
    );
    assert_eq!(response.body().as_ref(), response_body);
    assert!(response.headers().iter().any(|header| {
        header.name() == "x-future-search-error" && header.value().as_ref() == b"preserved"
    }));
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let id = body["id"].as_str().unwrap();
    assert_eq!(hex::decode(id).unwrap().len(), 32);
    assert_eq!(
        std::str::from_utf8(&requests[0].body).unwrap(),
        std::str::from_utf8(request_body)
            .unwrap()
            .replace("search-session", id)
    );
    server.verify().await;
}

#[tokio::test]
async fn capacity_selection_error_preserves_classification_and_retry_after() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_capacity_busy").await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    *leases.busy.lock().expect("lease busy lock") = true;

    let error = match provider_with_leases(&store, leases)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_capacity_busy", CancellationToken::new()),
        )
        .await
    {
        Ok(_) => panic!("busy account selection must fail"),
        Err(error) => error,
    };

    assert_eq!(
        (error.kind(), error.send_state(), error.retry_after()),
        (
            ProviderErrorKind::AccountCapacityUnavailable,
            UpstreamSendState::NotSent,
            Some(Duration::from_millis(25)),
        )
    );
}

#[tokio::test]
async fn selection_infrastructure_errors_have_a_distinct_classification() {
    let store = Arc::new(MemoryAccountStore::default());
    store.fail_provider_listing();

    let error = match provider(&store)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_selection_store_failure", CancellationToken::new()),
        )
        .await
    {
        Ok(_) => panic!("account store failure must fail selection"),
        Err(error) => error,
    };

    assert_eq!(
        (error.kind(), error.send_state()),
        (
            ProviderErrorKind::ProviderInfrastructureUnavailable,
            UpstreamSendState::NotSent,
        )
    );
}

#[tokio::test]
async fn websocket_close_after_delivery_preserves_details_and_reconnects_through_pool() {
    const ACCOUNT_ID: &str = "acct_websocket_close";
    const CONVERSATION_ID: &str = "conversation-websocket-close-after-delivery";
    const SESSION_ID: &str = "committed-websocket-session";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind WebSocket listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let (stream, _) = listener
            .accept()
            .await
            .expect("accept WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("WebSocket request")
            .expect("valid WebSocket request");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.created",
                    "response": {
                        "id": "resp_before_committed_close",
                        "model": "gpt-5.4"
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("start WebSocket response");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.output_text.delta",
                    "delta": "partial output"
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send semantic WebSocket event");
        websocket
            .close(Some(CloseFrame {
                code: CloseCode::Size,
                reason: "message too big".into(),
            }))
            .await
            .expect("close WebSocket");

        let (stream, _) = listener
            .accept()
            .await
            .expect("accept next-turn WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("next-turn WebSocket request")
            .expect("valid next-turn WebSocket request");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.created",
                    "response": {
                        "id": "resp_after_committed_close",
                        "model": "gpt-5.4"
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("start next-turn WebSocket response");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_after_committed_close",
                        "model": "gpt-5.4",
                        "status": "completed",
                        "output": [],
                        "usage": {
                            "input_tokens": 1,
                            "output_tokens": 1,
                            "total_tokens": 2
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("complete next-turn WebSocket request");
    });

    let provider = provider_with_base_url(&store, base_url);
    let first_operation = Operation::Generate(generate_with_persisted_session_context(
        ACCOUNT_ID,
        CONVERSATION_ID,
        SESSION_ID,
        "thread-first",
    ));
    let mut stream = provider
        .execute(
            planned_request("openai", first_operation),
            context("req_websocket_close", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("WebSocket close must surface a provider error"),
        }
    };
    drop(stream);

    assert!(!format!("{error:?}").contains("message too big"));
    assert!(!error.to_string().contains("message too big"));
    assert_eq!(error.kind(), ProviderErrorKind::MessageTooBig);
    assert_eq!(error.upstream_status(), Some(413));
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert!(
        !error.allows_pre_delivery_retry(),
        "a close after the delivery boundary must not request a hidden replay"
    );
    let detail = error
        .client_visible_upstream_error()
        .expect("WebSocket close detail");
    assert_eq!(detail.message(), "message too big");
    assert_eq!(detail.code(), Some("message_too_big"));
    assert_eq!(detail.error_type(), Some("invalid_request_error"));
    assert_eq!(
        error.upstream_code().map(|code| code.as_str()),
        Some("message_too_big")
    );
    let raw: Value = serde_json::from_str(error.raw_upstream_error().unwrap().as_str()).unwrap();
    assert_eq!(raw["code"], 1009);
    assert_eq!(raw["reason"], "message too big");
    assert_eq!(
        store.account(ACCOUNT_ID).unwrap().credential_state(),
        CredentialState::Ready
    );
    assert!(!provider_openai::openai_failure_affects_account_score(
        &error
    ));

    let second_operation = Operation::Generate(generate_with_persisted_session_context(
        ACCOUNT_ID,
        CONVERSATION_ID,
        SESSION_ID,
        "thread-second",
    ));
    let mut next_stream = provider
        .execute(
            planned_request("openai", second_operation),
            context("req_after_committed_close", CancellationToken::new()),
        )
        .await
        .expect("post-delivery close must allow a fresh WebSocket client retry");
    assert_eq!(next_stream.metadata().transport().as_str(), "websocket");
    let mut retry_pool_observation = None;
    while let Some(event) = next_stream.next().await {
        let event = event.expect("next turn WebSocket response");
        if let Some(observation) = event.response_observation()
            && observation.transport().as_str() == "websocket"
        {
            retry_pool_observation = Some(observation.websocket_pool());
        }
    }
    assert_eq!(retry_pool_observation, Some(Some(WebSocketPoolKind::New)));
    server.await.expect("WebSocket server");
}

#[tokio::test]
async fn websocket_fast_path_miss_uses_http_and_keeps_background_preconnect() {
    const ACCOUNT_ID: &str = "acct_websocket_fast_path";
    const CONVERSATION_ID: &str = "conversation-websocket-fast-path";
    const SESSION_ID: &str = "websocket-fast-path-session";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let (preconnect_ready_tx, preconnect_ready_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (websocket_stream, _) = listener
            .accept()
            .await
            .expect("accept background WebSocket opening");
        let websocket = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut websocket = accept_codex_test_websocket(websocket_stream).await;
            assert!(
                timeout(Duration::from_millis(100), websocket.next())
                    .await
                    .is_err(),
                "background preconnect must not send the HTTP-fallback request payload"
            );
            preconnect_ready_tx
                .send(())
                .expect("signal background WebSocket readiness");
            let request = websocket
                .next()
                .await
                .expect("next request should reuse the background WebSocket")
                .expect("valid reused WebSocket request");
            let payload: Value =
                serde_json::from_str(request.to_text().expect("reused WebSocket request text"))
                    .expect("reused WebSocket request JSON");
            assert_eq!(payload.get("type"), Some(&json!("response.create")));
            websocket
                .send(Message::Text(
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_background_preconnect",
                            "model": "gpt-5.4",
                            "status": "completed",
                            "output": [],
                            "usage": {
                                "input_tokens": 1,
                                "output_tokens": 1,
                                "total_tokens": 2
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("complete reused WebSocket request");
        });

        let (mut http, _) = listener
            .accept()
            .await
            .expect("accept HTTP fallback request");
        let request = capture_http_request(&mut http).await;
        assert!(String::from_utf8_lossy(&request).starts_with("POST /codex/responses"));
        http.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nopenai-model: gpt-reported-by-upstream\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{CAPTURE_COMPLETED_SSE}",
                CAPTURE_COMPLETED_SSE.len()
            )
            .as_bytes(),
        )
        .await
        .expect("write HTTP fallback response");
        websocket.await.expect("background WebSocket server");
    });

    let provider = provider_with_base_url(&store, base_url);
    let operation = |thread_id| {
        Operation::Generate(generate_with_persisted_session_context(
            ACCOUNT_ID,
            CONVERSATION_ID,
            SESSION_ID,
            thread_id,
        ))
    };

    let mut first = provider
        .execute(
            planned_request("openai", operation("thread-http-fallback")),
            context("req_fast_path_http", CancellationToken::new()),
        )
        .await
        .expect("prepare first provider stream");
    let mut first_transport = None;
    let mut first_decision = None;
    let mut first_timings = None;
    let mut first_http_version = None;
    while let Some(event) = first.next().await {
        let event = event.expect("fast-path miss must not surface as a provider error");
        if let Some(observation) = event.response_observation() {
            first_transport = Some(observation.transport().as_str().to_owned());
            first_timings = Some(observation.timings());
            first_http_version = observation.http_version();
            if let Some(provider_metadata) = observation.provider_metadata() {
                let metadata: Value = serde_json::from_str(provider_metadata.as_json())
                    .expect("OpenAI provider metadata JSON");
                assert_eq!(metadata["schemaVersion"], 2);
                for field in [
                    "attemptAccountId",
                    "attemptIndex",
                    "compact",
                    "httpVersion",
                    "effectiveModel",
                    "serviceTier",
                    "transportDecisionWaitMs",
                    "wsConnectMs",
                    "upstreamHeadersMs",
                    "firstEventMs",
                    "firstReasoningMs",
                    "firstTextMs",
                    "firstTokenMs",
                    "openaiProcessingMs",
                    "websocketPool",
                    "cfRay",
                ] {
                    assert!(
                        metadata.get(field).is_none(),
                        "duplicate metadata field {field}"
                    );
                }
                assert_eq!(metadata["upstreamStatus"], 200);
                assert!(metadata["requestSummary"].is_object());
                assert!(metadata["upstreamTraceHeaders"].is_array());
                first_decision = metadata
                    .get("transportDecision")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
            }
        }
    }
    assert_eq!(first_transport.as_deref(), Some("http_sse"));
    assert_eq!(first_decision.as_deref(), Some("http2_ws_budget_exhausted"));
    assert!(first_http_version.is_some());
    assert!(
        first_timings
            .expect("typed response timings")
            .first_event_ms
            .is_some()
    );

    preconnect_ready_rx
        .await
        .expect("background WebSocket should become ready");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut second = provider
        .execute(
            planned_request("openai", operation("thread-http-fallback")),
            context("req_background_ws_reuse", CancellationToken::new()),
        )
        .await
        .expect("prepare second provider stream");
    let mut second_transport = None;
    let mut second_pool = None;
    while let Some(event) = second.next().await {
        let event = event.expect("background WebSocket reuse should complete");
        if let Some(observation) = event.response_observation() {
            second_transport = Some(observation.transport().as_str().to_owned());
            second_pool = Some(observation.websocket_pool());
        }
    }
    assert_eq!(second_transport.as_deref(), Some("websocket"));
    assert_eq!(second_pool, Some(Some(WebSocketPoolKind::Reuse)));
    server.await.expect("HTTP and WebSocket upstream server");
}

#[tokio::test]
async fn connection_failure_preserves_io_cause_without_claiming_payload_was_sent() {
    use gateway_core::error::ProxyConnectionHint;
    for (websocket, proxy_hint) in [
        (false, None),
        (true, None),
        (false, Some(ProxyConnectionHint::Unreachable)),
        (false, Some(ProxyConnectionHint::CheckProxy)),
        (true, Some(ProxyConnectionHint::Unreachable)),
        (true, Some(ProxyConnectionHint::TunnelFailed)),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_abrupt_disconnect").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let tunnel_rejected = matches!(
            proxy_hint,
            Some(ProxyConnectionHint::TunnelFailed | ProxyConnectionHint::CheckProxy)
        );
        let rejection = if tunnel_rejected {
            Some(tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert!(
                    capture_http_request(&mut socket)
                        .await
                        .starts_with(b"CONNECT ")
                );
                socket
                    .write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await
                    .unwrap();
            }))
        } else {
            drop(listener);
            None
        };
        if proxy_hint.is_some() {
            store.set_outbound_proxy(
                "acct_abrupt_disconnect",
                gateway_core::account::OutboundProxy::parse(&base_url).unwrap(),
            );
        }
        let operation = if websocket {
            Operation::Generate(generate_with_persisted_session_context(
                "acct_abrupt_disconnect",
                "conversation-refused",
                "session-refused",
                "turn-refused",
            ))
        } else {
            http_generate_operation()
        };
        // HTTP 客户端仅为 HTTPS 目标执行 CONNECT；代理可达但拒绝隧道不能归因为拨号失败
        let upstream = if !websocket && tunnel_rejected {
            "https://upstream.invalid".to_owned()
        } else {
            base_url
        };
        let mut stream = provider_with_base_url(&store, upstream)
            .execute(
                planned_request("openai", operation),
                context("req_connect_refused", CancellationToken::new()),
            )
            .await
            .expect("prepare provider stream");
        let error = loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("closed listener must fail"),
            }
        };
        let diagnostic = error.diagnostic().expect("connection diagnosis");
        assert_eq!(diagnostic.proxy_hint(), proxy_hint);
        assert_eq!(
            error.unreachable_proxy().is_some(),
            proxy_hint == Some(ProxyConnectionHint::Unreachable)
        );
        assert_eq!(
            error.allows_connection_rotation(),
            proxy_hint != Some(ProxyConnectionHint::TunnelFailed)
        );
        if let Some(rejection) = rejection {
            rejection.await.unwrap();
        }
        if matches!(proxy_hint, None | Some(ProxyConnectionHint::Unreachable)) {
            assert_eq!(diagnostic.code(), Some("connection_refused"));
        }
        assert_eq!(diagnostic.stage(), Some("connect"));
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert!(!diagnostic.as_str().contains("after payload send"));
        assert!(!diagnostic.as_str().contains("127.0.0.1"));
    }
}

#[tokio::test]
async fn abrupt_websocket_disconnect_preserves_diagnosis_and_ambiguous_send_state() {
    const ACCOUNT_ID: &str = "acct_abrupt_disconnect";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut websocket = accept_codex_test_websocket(stream).await;
        websocket.next().await.unwrap().unwrap();
        // The peer disappears after receiving the payload, without sending a Close frame.
    });
    let operation = Operation::Generate(websocket_fixture_request(
        generate_with_persisted_session_context(
            ACCOUNT_ID,
            "conversation-abrupt-disconnect",
            "session-abrupt-disconnect",
            "turn-abrupt-disconnect",
        ),
    ));
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", operation),
            context("req_abrupt_disconnect", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("abrupt disconnect must surface a provider error"),
        }
    };
    server.await.unwrap();
    assert_eq!(error.kind(), ProviderErrorKind::Transport);
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert!(!error.allows_connection_rotation());
    assert!(!error.replay_is_safe());
    assert_eq!(error.pre_delivery_retry(), None);
    assert_eq!(
        error.diagnostic().map(|diagnostic| diagnostic.as_str()),
        Some(
            "OpenAI WebSocket disconnected without a closing handshake after payload send; result is ambiguous"
        ),
    );
}

#[tokio::test]
async fn websocket_midstream_error_frame_surfaces_upstream_message_after_delivery() {
    const ACCOUNT_ID: &str = "acct_ws_midstream_overload";
    const RESPONSE_ID: &str = "resp_midstream_overload";
    const OVERLOAD_MESSAGE: &str = "Our servers are currently overloaded. Please try again later.";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept WebSocket");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("WebSocket request")
            .expect("valid WebSocket request");
        // 真实生产观察：OpenAI 在流已开始后发送带原话的 `error` 帧再断连。
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.created",
                    "response": {"id": RESPONSE_ID, "model": "gpt-5.4", "status": "in_progress"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send response.created");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.in_progress",
                    "response": {"id": RESPONSE_ID, "model": "gpt-5.4", "status": "in_progress"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send response.in_progress");
        tokio::time::sleep(Duration::from_millis(1_600)).await;
        websocket
            .send(Message::Text(
                json!({
                    "type": "error",
                    "error": {
                        "type": "service_unavailable_error",
                        "code": "server_is_overloaded",
                        "message": OVERLOAD_MESSAGE,
                        "param": null
                    },
                    "sequence_number": 2
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send error frame");
        // 不发送任何终止事件，直接断开，模拟上游发完错误帧后的真实行为。
    });

    let provider = provider_with_base_url(&store, base_url);
    let mut stream = provider
        .execute(
            planned_request("openai", generate_operation()),
            context("req_ws_midstream_overload", CancellationToken::new()),
        )
        .await
        .expect("prepare midstream-failure stream");
    let mut failure = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("midstream error frame must surface a typed failure"),
        }
    };
    server.abort();

    assert_eq!(
        failure.kind(),
        ProviderErrorKind::UpstreamCapacityUnavailable
    );
    assert_eq!(failure.send_state(), UpstreamSendState::Sent);
    // 交给 Core 的失败必须保留上游原话：客户端只能靠它知道失败原因。
    let visible = failure
        .client_visible_upstream_error()
        .expect("overload frame must carry a client-visible upstream error");
    assert_eq!(visible.code(), Some("server_is_overloaded"));
    assert_eq!(visible.message(), OVERLOAD_MESSAGE);
    // 原始错误帧必须随失败一起交给交付边界（SSE 侧据此翻译成 response.failed）。
    let atomic = failure.take_atomic_client_events();
    let error_frame = atomic
        .iter()
        .find_map(|event| {
            let wire = event.wire_event()?;
            (wire.event_type() == Some("error")).then(|| wire.data().clone())
        })
        .expect("atomic batch must carry the upstream error frame");
    assert_eq!(
        error_frame
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str),
        Some(OVERLOAD_MESSAGE)
    );
}

#[tokio::test]
async fn websocket_idle_timeout_diagnosis_survives_ambiguous_send_wrapping() {
    const ACCOUNT_ID: &str = "acct_abrupt_disconnect";
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server =
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut websocket = accept_codex_test_websocket(stream).await;
            websocket.next().await.unwrap().unwrap();
            websocket.send(Message::Text(json!({
            "type": "response.created", "response": {"id": "resp_idle", "model": "gpt-5.4"},
        }).to_string().into())).await.unwrap();
            websocket
                .send(Message::Text(
                    json!({"type": "response.output_text.delta", "delta": "partial"})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            futures::future::pending::<()>().await;
        });
    let operation = Operation::Generate(websocket_fixture_request(
        generate_with_persisted_session_context(
            ACCOUNT_ID,
            "conversation-idle-timeout",
            "session-idle-timeout",
            "turn-idle-timeout",
        ),
    ));
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", operation),
            context("req_idle_timeout", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    loop {
        let event = stream
            .next()
            .await
            .expect("partial response")
            .expect("valid partial response");
        // Native preludes are delivered immediately; start the idle clock only
        // after the fixture's final data frame has actually been consumed.
        if event.wire_event().and_then(|wire| wire.event_type())
            == Some("response.output_text.delta")
        {
            break;
        }
    }
    tokio::time::pause();
    let pending_error = tokio::spawn(async move {
        loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("idle timeout must surface a provider error"),
            }
        }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(300)).await;
    let error = pending_error.await.expect("idle receive task");
    server.abort();
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert!(!error.replay_is_safe());
    assert_eq!(error.pre_delivery_retry(), None);
    assert_eq!(
        error.diagnostic().and_then(|diagnostic| diagnostic.code()),
        Some("receive_idle_timeout")
    );
    assert_eq!(
        error.diagnostic().and_then(|diagnostic| diagnostic.stage()),
        Some("receive")
    );
    assert_eq!(
        error.diagnostic().map(|diagnostic| diagnostic.as_str()),
        Some("OpenAI WebSocket receive idle timeout after 300s"),
    );
}

#[tokio::test]
async fn ambiguous_websocket_close_reconnects_and_retains_native_continuation() {
    const ACCOUNT_ID: &str = "acct_websocket_close";
    const CONVERSATION_ID: &str = "conversation-websocket-ambiguous-close";
    const SESSION_ID: &str = "sticky-websocket-session";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind WebSocket listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let completed_response = |response_id: &str| {
            Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": response_id,
                        "model": "gpt-5.4",
                        "status": "completed",
                        "output": [],
                        "usage": {
                            "input_tokens": 1,
                            "output_tokens": 1,
                            "total_tokens": 2
                        }
                    }
                })
                .to_string()
                .into(),
            )
        };
        let (stream, _) = listener
            .accept()
            .await
            .expect("accept WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("WebSocket request")
            .expect("valid WebSocket request");
        for event in [
            json!({
                "type": "response.created",
                "response": {"id": "resp_structural", "model": "gpt-5.4"}
            }),
            json!({
                "type": "response.in_progress",
                "response": {"id": "resp_structural", "model": "gpt-5.4"}
            }),
        ] {
            websocket
                .send(Message::Text(event.to_string().into()))
                .await
                .expect("send structural WebSocket event");
        }
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.output_item.added",
                    "output_index": 0,
                    "item": {
                        "id": "msg_structural",
                        "type": "message",
                        "role": "assistant",
                        "status": "in_progress",
                        "content": []
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send structural output event");
        websocket
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await
            .expect("close WebSocket before terminal event");

        let (stream, _) = listener
            .accept()
            .await
            .expect("accept new pooled WebSocket");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("fresh WebSocket request")
            .expect("valid fresh WebSocket request");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.created",
                    "response": {"id": "resp_fresh_retry", "model": "gpt-5.4"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("start fresh WebSocket response");
        websocket
            .send(completed_response("resp_fresh_retry"))
            .await
            .expect("complete fresh WebSocket request");

        let request = websocket
            .next()
            .await
            .expect("same-session continuation request")
            .expect("valid same-session continuation request");
        let payload: Value = serde_json::from_str(
            request
                .to_text()
                .expect("same-session continuation request text"),
        )
        .expect("same-session continuation request JSON");
        assert_eq!(
            payload.get("previous_response_id"),
            Some(&json!("resp_fresh_retry"))
        );
        websocket
            .send(completed_response("resp_external_continuation"))
            .await
            .expect("complete same-session continuation request");

        let (stream, _) = listener
            .accept()
            .await
            .expect("accept other-session WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("other-session WebSocket request")
            .expect("valid other-session WebSocket request");
        websocket
            .send(completed_response("resp_other_session"))
            .await
            .expect("complete other-session WebSocket request");
    });

    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 2);
    let mut saw_websocket_observation = false;
    let operation = Operation::Generate(generate_with_persisted_session_context(
        ACCOUNT_ID,
        CONVERSATION_ID,
        SESSION_ID,
        "thread-first",
    ));
    let mut stream = provider
        .execute(
            planned_request("openai", operation),
            context("req_websocket_normal_close", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(event)) => {
                if let Some(observation) = event.response_observation() {
                    saw_websocket_observation = true;
                    assert_eq!(observation.status_code(), None);
                    if let Some(provider_metadata) = observation.provider_metadata() {
                        let metadata: Value = serde_json::from_str(provider_metadata.as_json())
                            .expect("OpenAI provider metadata JSON");
                        assert_eq!(
                            metadata.get("upstreamStatus").and_then(Value::as_u64),
                            Some(101),
                            "successful upgrade remains provider-owned diagnostics"
                        );
                    }
                }
                if event.has_client_event() {
                    assert_eq!(
                        event.is_replayable_prelude(),
                        matches!(
                            event.wire_event().unwrap().event_type(),
                            Some("response.created" | "response.in_progress")
                        )
                    );
                }
            }
            Some(Err(error)) => break error,
            None => panic!("WebSocket close must surface a provider error"),
        }
    };
    drop(stream);

    assert!(saw_websocket_observation);
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert_eq!(error.pre_delivery_retry(), None);
    assert_eq!(
        error.upstream_code().map(|code| code.as_str()),
        Some("websocket_close_1000")
    );
    assert_eq!(
        error.diagnostic().map(|diagnostic| diagnostic.as_str()),
        Some(
            "OpenAI WebSocket closed before a terminal response (close code 1000); last event type: response.output_item.added"
        )
    );
    let raw_close: Value = serde_json::from_str(
        error
            .raw_upstream_error()
            .expect("raw WebSocket close")
            .as_str(),
    )
    .expect("raw WebSocket close JSON");
    assert_eq!(raw_close.get("type"), Some(&json!("websocket.close")));
    assert_eq!(raw_close.get("code"), Some(&json!(1000)));
    assert_eq!(raw_close.get("reason"), Some(&json!("")));
    assert_eq!(
        raw_close.get("last_event_type"),
        Some(&json!("response.output_item.added"))
    );
    let connection = error
        .connection_observation()
        .expect("normal close should retain its connection lifecycle observation");
    assert_eq!(connection.exit_reason(), "normal_close");
    assert!(connection.age_ms() >= connection.idle_ms());

    let second_operation = Operation::Generate(generate_with_persisted_session_context(
        ACCOUNT_ID,
        CONVERSATION_ID,
        SESSION_ID,
        "thread-second",
    ));
    let mut fresh_stream = provider
        .execute(
            planned_request("openai", second_operation),
            context("req_websocket_fresh_retry", CancellationToken::new()),
        )
        .await
        .expect("same session should prepare a fresh WebSocket stream");
    assert_eq!(fresh_stream.metadata().transport().as_str(), "websocket");
    let mut fresh_pool_observation = None;
    let mut recovered_session = None;
    while let Some(event) = fresh_stream.next().await {
        let event = event.expect("fresh WebSocket response");
        if let Some(update) = event.session_update() {
            recovered_session = Some(update.clone());
        }
        if let Some(observation) = event.response_observation()
            && observation.transport().as_str() == "websocket"
        {
            fresh_pool_observation = Some(observation.websocket_pool());
        }
    }
    assert_eq!(fresh_pool_observation, Some(Some(WebSocketPoolKind::New)));
    let recovered_session = recovered_session.expect("recovered session");
    assert_eq!(
        recovered_session.payload().get("continuation_scope"),
        Some(&json!("connection_local"))
    );
    drop(fresh_stream);

    let continuation_operation = Operation::Generate(
        generate_with_session_context(
            "sticky-websocket-session",
            Some("thread-continuation"),
            None,
        )
        .with_provider_session_state(recovered_session),
    );
    let mut continuation_stream = provider
        .execute(
            planned_request("openai", continuation_operation),
            pinned_continuation_context(
                "req_recovered_continuation",
                ACCOUNT_ID,
                "resp_fresh_retry",
                "resp_fresh_retry",
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
        .expect("recovered pooled socket must support native continuation");
    assert_eq!(
        continuation_stream.metadata().transport().as_str(),
        "websocket"
    );
    while let Some(event) = continuation_stream.next().await {
        event.expect("same-session continuation WebSocket response");
    }
    drop(continuation_stream);

    let other_operation = Operation::Generate(generate_with_session_context(
        "other-websocket-session",
        Some("thread-first"),
        None,
    ));
    let mut other_stream = provider
        .execute(
            planned_request("openai", other_operation),
            context("req_other_session_websocket", CancellationToken::new()),
        )
        .await
        .expect("another session should still prepare a WebSocket stream");
    assert_eq!(other_stream.metadata().transport().as_str(), "websocket");
    while let Some(event) = other_stream.next().await {
        event.expect("other-session WebSocket response");
    }
    drop(other_stream);

    let warmup_operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("warm up")),
                ("session_id".to_owned(), json!("sticky-websocket-session")),
                ("generate".to_owned(), json!(false)),
                ("store".to_owned(), json!(false)),
            ]),
        )
        .expect("warmup payload"),
    ));
    let warmup_stream = provider
        .execute(
            planned_request("openai", warmup_operation),
            context(
                "req_sticky_session_required_warmup",
                CancellationToken::new(),
            ),
        )
        .await
        .expect("required warmup must remain on WebSocket");
    assert_eq!(warmup_stream.metadata().transport().as_str(), "websocket");
    drop(warmup_stream);
    server.await.expect("WebSocket and HTTP server");
}

#[tokio::test]
async fn repeated_websocket_failures_exhaust_budget_then_use_http_and_report_http_failure() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_websocket_close").await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        for code in [1000, 1001, 1011] {
            let (stream, _) = listener.accept().await.expect("accept websocket");
            let mut websocket = accept_codex_test_websocket(stream).await;
            websocket
                .next()
                .await
                .expect("request")
                .expect("valid frame");
            websocket
                .close(Some(CloseFrame {
                    code: CloseCode::from(code),
                    reason: "".into(),
                }))
                .await
                .expect("close websocket");
        }
        for status in [200, 503] {
            let (mut http, _) = listener.accept().await.expect("accept HTTP fallback");
            assert!(
                String::from_utf8_lossy(&capture_http_request(&mut http).await)
                    .starts_with("POST /codex/responses")
            );
            let body = if status == 200 {
                CAPTURE_COMPLETED_SSE
            } else {
                r#"{"error":{"code":"server_error","message":"unavailable"}}"#
            };
            http.write_all(format!("HTTP/1.1 {status} Response\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.expect("HTTP response");
        }
    });
    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 2);
    for index in 0..3 {
        let operation = Operation::Generate(generate_with_persisted_session_context(
            "acct_websocket_close",
            "conversation-repeated-close",
            "repeated-close",
            "turn",
        ));
        let mut stream = provider
            .execute(
                planned_request("openai", operation),
                context(
                    &format!("req_repeated_close_{index}"),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("prepare stream");
        assert_eq!(stream.metadata().transport().as_str(), "websocket");
        let error = loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("close must fail"),
            }
        };
        assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
        assert_eq!(error.pre_delivery_retry(), None);
        assert!(!error.replay_is_safe());
    }
    for index in 0..2 {
        let operation = Operation::Generate(generate_with_persisted_session_context(
            "acct_websocket_close",
            "conversation-repeated-close",
            "repeated-close",
            "turn",
        ));
        let mut stream = provider
            .execute(
                planned_request("openai", operation),
                context(
                    &format!("req_http_after_ws_{index}"),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("prepare HTTP");
        assert_eq!(stream.metadata().transport().as_str(), "http_sse");
        let mut failure = None;
        while let Some(event) = stream.next().await {
            if let Err(error) = event {
                failure = Some(error);
                break;
            }
        }
        if index == 0 {
            assert!(failure.is_none());
        } else {
            let failure = failure.expect("HTTP failure is final transport result");
            assert_eq!(failure.upstream_status(), Some(503));
            assert!(!matches!(
                failure.pre_delivery_retry(),
                Some(
                    PreDeliveryRetry::SameAccountTransportRetry { .. }
                        | PreDeliveryRetry::SameAccountTransportFallback
                )
            ));
        }
    }
    // 持续请求只刷新空闲时间，不能推迟临时降级的恢复期限
    tokio::time::pause();
    for (elapsed, transport, expected) in [
        (240, AttemptTransport::Default, "http_sse"),
        (60, AttemptTransport::Fallback, "http_sse"),
        (0, AttemptTransport::Retry(NonZeroU32::MIN), "http_sse"),
        (0, AttemptTransport::Default, "websocket"),
    ] {
        tokio::time::advance(Duration::from_secs(elapsed)).await;
        let operation = Operation::Generate(generate_with_persisted_session_context(
            "acct_websocket_close",
            "conversation-repeated-close",
            "repeated-close",
            "turn",
        ));
        let stream = provider
            .execute(
                planned_request("openai", operation),
                context("req_retry_after_cooldown", CancellationToken::new())
                    .with_transport(transport),
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().transport().as_str(), expected);
    }
    server.await.expect("server");
}

#[tokio::test]
async fn websocket_upgrade_required_immediately_enables_session_http_fallback() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_websocket_close").await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let (mut opening, _) = listener.accept().await.expect("accept WS opening");
        let request = capture_http_request(&mut opening).await;
        assert!(String::from_utf8_lossy(&request).starts_with("GET /codex/responses"));
        let body = r#"{"error":{"code":"upgrade_required","message":"use HTTP"}}"#;
        opening
            .write_all(
                format!(
                    "HTTP/1.1 426 Upgrade Required\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .expect("write 426 response");

        let (mut http, _) = listener.accept().await.expect("accept sticky HTTP request");
        let request = capture_http_request(&mut http).await;
        assert!(String::from_utf8_lossy(&request).starts_with("POST /codex/responses"));
        http.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{CAPTURE_COMPLETED_SSE}",
                CAPTURE_COMPLETED_SSE.len()
            )
            .as_bytes(),
        )
        .await
        .expect("write HTTP fallback response");
    });

    let provider = provider_with_base_url(&store, base_url);
    let operation = || {
        Operation::Generate(generate_with_session_context(
            "sticky-websocket-session",
            Some("thread-first"),
            None,
        ))
    };
    let mut first = provider
        .execute(
            planned_request("openai", operation()),
            context("req_upgrade_required", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket stream");
    assert!(
        provider
            .recovered_session_transport(first.metadata().transport())
            .is_none()
    );
    let error = loop {
        match first.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("426 opening must surface a fallback signal"),
        }
    };
    assert_eq!(error.upstream_status(), Some(426));
    assert_eq!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountTransportFallback)
    );
    drop(first);

    let mut second = provider
        .execute(
            planned_request("openai", operation()),
            context("req_upgrade_required_next_turn", CancellationToken::new()),
        )
        .await
        .expect("same session should select HTTP");
    assert_eq!(second.metadata().transport().as_str(), "http_sse");
    assert_eq!(
        provider
            .recovered_session_transport(second.metadata().transport())
            .unwrap()
            .as_str(),
        "websocket"
    );
    while let Some(event) = second.next().await {
        event.expect("HTTP fallback response");
    }
    tokio::time::pause();
    for index in 0..3 {
        tokio::time::advance(Duration::from_secs(5 * 60 * 60)).await;
        let stream = provider
            .execute(
                planned_request("openai", operation()),
                context(
                    &format!("req_active_http_session_{index}"),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("prepare active session");
        assert_eq!(stream.metadata().transport().as_str(), "http_sse");
    }
    let unrelated = provider
        .execute(
            planned_request(
                "openai",
                Operation::Generate(generate_with_session_context(
                    "unrelated-session",
                    None,
                    None,
                )),
            ),
            context("req_unrelated_session", CancellationToken::new()),
        )
        .await
        .expect("prepare unrelated session");
    assert_eq!(unrelated.metadata().transport().as_str(), "websocket");
    tokio::time::advance(Duration::from_secs(8 * 60 * 60)).await;
    let expired = provider
        .execute(
            planned_request("openai", operation()),
            context("req_expired_http_session", CancellationToken::new()),
        )
        .await
        .expect("prepare expired session");
    assert_eq!(expired.metadata().transport().as_str(), "websocket");
    server.await.expect("upstream server");
}

#[tokio::test]
async fn fallback_attempt_transport_forces_http_sse_for_a_websocket_request() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_http_sse_exhausted").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", generate_operation()),
            fallback_transport_context("req_fallback_transport_http"),
        )
        .await
        .expect("prepare fallback HTTP stream");
    while let Some(event) = stream.next().await {
        event.expect("fallback HTTP response");
    }
}

#[tokio::test]
async fn fallback_attempt_transport_reuses_the_overdraft_injected_wire() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_http_sse_exhausted").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-6-astra")),
                (
                    "input".to_owned(),
                    json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}]),
                ),
                ("stream".to_owned(), json!(true)),
                ("store".to_owned(), json!(false)),
            ]),
        )
        .expect("OpenAI payload")
        .with_context(Map::from_iter([("use_websocket".into(), json!(true))])),
    ));

    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", operation),
            fallback_overdraft_transport_context("req_overdraft_fallback_http"),
        )
        .await
        .expect("prepare overdraft fallback HTTP stream");
    while let Some(event) = stream.next().await {
        event.expect("overdraft fallback HTTP response");
    }

    let requests = server.received_requests().await.expect("captured request");
    let input = captured_request_body(&requests[0])["input"]
        .as_array()
        .expect("input array")
        .clone();
    assert_eq!(input.len(), 3);
    assert_eq!(input[1]["type"], "custom_tool_call");
    assert_eq!(input[2]["type"], "custom_tool_call_output");
    assert_eq!(input[1]["call_id"], input[2]["call_id"]);
}

#[tokio::test]
async fn downstream_websocket_new_chain_should_override_session_and_attempt_http_fallback() {
    const SESSION_ID: &str = "downstream-required-session";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_http_sse_exhausted").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut opening, _) = listener.accept().await.unwrap();
        let request = capture_http_request(&mut opening).await;
        assert!(String::from_utf8_lossy(&request).starts_with("GET /codex/responses"));
        opening
            .write_all(
                b"HTTP/1.1 426 Upgrade Required\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();

        let (stream, _) = listener.accept().await.unwrap();
        let mut websocket = accept_codex_test_websocket(stream).await;
        for id in ["resp_required_session", "resp_required_attempt"] {
            let request = websocket.next().await.unwrap().unwrap();
            let payload: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
            assert_eq!(payload["store"], false);
            websocket
                .send(Message::Text(
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": id,
                            "model": "gpt-5.4",
                            "status": "completed",
                            "store": false,
                            "output": [],
                            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        }
    });
    let provider = provider_with_base_url(&store, base_url);
    let mut seed = provider
        .execute(
            planned_request(
                "openai",
                Operation::Generate(generate_with_session_context(SESSION_ID, None, None)),
            ),
            context("req_disable_optional_websocket", CancellationToken::new()),
        )
        .await
        .unwrap();
    let error = loop {
        match seed.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("426 opening must enable session HTTP fallback"),
        }
    };
    assert_eq!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountTransportFallback)
    );
    drop(seed);

    for attempt in [
        context("req_required_session", CancellationToken::new()),
        fallback_transport_context("req_required_attempt"),
    ] {
        let payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("store".to_owned(), json!(false)),
                ("session_id".to_owned(), json!(SESSION_ID)),
            ]),
        )
        .unwrap()
        .with_context(Map::from_iter([(
            "downstream_websocket_connection_id".to_owned(),
            json!("ws_required_session"),
        )]));
        let request = GenerateRequest::from_protocol_payload(payload).with_provider_session_state(
            ProviderSessionState::new(
                "openai",
                Map::from_iter([
                    ("account_id".to_owned(), json!("acct_http_sse_exhausted")),
                    ("conversation_id".to_owned(), json!(SESSION_ID)),
                    ("continuation_scope".to_owned(), json!("persisted")),
                ]),
            )
            .unwrap(),
        );
        let mut stream = provider
            .execute(
                planned_request("openai", Operation::Generate(request)),
                attempt,
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().transport().as_str(), "websocket");
        let mut session = None;
        while let Some(event) = stream.next().await {
            let event = event.expect("required WebSocket response");
            if let Some(update) = event.session_update() {
                session = Some(update.clone());
            }
        }
        assert_eq!(
            session.unwrap().payload().get("continuation_scope"),
            Some(&json!("connection_local"))
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn websocket_opening_account_rejection_keeps_replay_safe_without_transport_retry() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_ws_quota_a").await;
    create_account(&store, "acct_ws_quota_b").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut opening, _) = listener.accept().await.unwrap();
        let request = capture_http_request(&mut opening).await;
        assert!(String::from_utf8_lossy(&request).starts_with("GET /codex/responses"));
        // 额度耗尽拒绝通常携带小时级的 retry-after；同账号重试注定再次命中。
        let body = r#"{"error":{"message":"You have reached your usage limit.","type":"rate_limit_error"}}"#;
        opening
            .write_all(
                format!(
                    "HTTP/1.1 429 Too Many Requests\r\nretry-after: 129600\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });

    let provider = provider_with_base_url(&store, base_url);
    let mut stream = provider
        .execute(
            planned_request("openai", generate_operation()),
            context("req_ws_quota_rotation", CancellationToken::new()),
        )
        .await
        .expect("prepare quota-rejected stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("quota rejection must surface as a terminal error"),
        }
    };
    server.await.expect("upstream server");

    assert_eq!(error.kind(), ProviderErrorKind::RateLimited);
    assert_eq!(error.upstream_status(), Some(429));
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(
        error.replay_is_safe(),
        "before-payload rejection is replay safe"
    );
    // 回放安全的账号级拒绝必须把换号决策留给 Core，不得钉死同账号传输重试
    // （旧行为会携带小时级 retry-after 的同账号重试标记，请求必然超时）。
    assert_eq!(error.pre_delivery_retry(), None);
}

#[tokio::test]
async fn websocket_turn_state_metadata_is_exposed_through_response_observation() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_websocket_turn_state").await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind WebSocket listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let (stream, _) = listener
            .accept()
            .await
            .expect("accept WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("WebSocket request")
            .expect("valid WebSocket request");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.metadata",
                    "headers": {
                        "x-codex-turn-state": ["turn-state-from-websocket"]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send response metadata");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_websocket_turn_state",
                        "model": "gpt-5.4",
                        "status": "completed",
                        "output": [],
                        "usage": {
                            "input_tokens": 1,
                            "output_tokens": 1,
                            "total_tokens": 2
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send completed response");
        websocket.close(None).await.expect("close WebSocket");
    });

    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_websocket_turn_state", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    let mut observed_turn_state = false;
    while let Some(event) = stream.next().await {
        let event = event.expect("provider event");
        if let Some(observation) = event.response_observation() {
            observed_turn_state |= observation.client_headers().iter().any(|header| {
                header.name().eq_ignore_ascii_case("x-codex-turn-state")
                    && header.value().as_ref() == b"turn-state-from-websocket"
            });
        }
        if event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)))
        {
            break;
        }
    }
    server.await.expect("WebSocket server");

    assert!(observed_turn_state);
}

#[tokio::test]
async fn websocket_turn_state_metadata_close_does_not_authorize_replay() {
    const ACCOUNT_ID: &str = "acct_websocket_metadata_close";
    const TURN_STATE: &str = "turn-state-before-close";

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind WebSocket listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let server = tokio::spawn(async move {
        let (stream, _) = listener
            .accept()
            .await
            .expect("accept WebSocket connection");
        let mut websocket = accept_codex_test_websocket(stream).await;
        let _request = websocket
            .next()
            .await
            .expect("WebSocket request")
            .expect("valid WebSocket request");
        websocket
            .send(Message::Text(
                json!({
                    "type": "codex.response.metadata",
                    "headers": {"x-codex-turn-state": TURN_STATE}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send response metadata");
        websocket
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await
            .expect("close before terminal response");
    });

    let operation = Operation::Generate(generate_with_persisted_session_context(
        ACCOUNT_ID,
        "conversation-metadata-close",
        "session-metadata-close",
        "turn-metadata-close",
    ));
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", operation),
            context("req_websocket_metadata_close", CancellationToken::new()),
        )
        .await
        .expect("prepare WebSocket provider stream");
    let mut observed_turn_state = false;
    let mut session_update = None;
    let error = loop {
        match stream.next().await {
            Some(Ok(event)) => {
                if let Some(observation) = event.response_observation() {
                    observed_turn_state |= observation.client_headers().iter().any(|header| {
                        header.name().eq_ignore_ascii_case("x-codex-turn-state")
                            && header.value().as_ref() == TURN_STATE.as_bytes()
                    });
                }
                if let Some(update) = event.session_update() {
                    session_update = Some(update.clone());
                }
            }
            Some(Err(error)) => break error,
            None => panic!("metadata close must surface a provider error"),
        }
    };
    server.await.expect("WebSocket server");

    assert!(observed_turn_state);
    assert!(session_update.is_none());
    assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
    assert!(!error.replay_is_safe());
    assert_eq!(error.pre_delivery_retry(), None);
    assert_eq!(
        error.upstream_code().map(|code| code.as_str()),
        Some("websocket_close_1000")
    );
    assert_eq!(
        error.diagnostic().map(|diagnostic| diagnostic.as_str()),
        Some(
            "OpenAI WebSocket closed before a terminal response (close code 1000); last event type: codex.response.metadata"
        )
    );
}

#[tokio::test]
async fn disabled_account_is_excluded_from_normal_scheduling() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account_with_enabled(&store, "acct_disabled_scheduling", false).await;

    let result = provider(&store)
        .execute(
            planned_request("openai", generate_operation()),
            context("req_disabled_scheduling", CancellationToken::new()),
        )
        .await;
    let Err(error) = result else {
        panic!("disabled account must not be scheduled normally")
    };

    assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn opaque_provider_options_do_not_change_openai_account_selection() {
    let store = Arc::new(MemoryAccountStore::default());
    let payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), json!("hello")),
            (
                "provider_options".to_owned(),
                json!({"providers": {"openai": {"transport": "unsupported"}}}),
            ),
        ]),
    )
    .expect("OpenAI payload");
    let generation = GenerateRequest::from_protocol_payload(payload);
    let result = provider(&store)
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            context("req_bad_transport", CancellationToken::new()),
        )
        .await;
    let Err(error) = result else {
        panic!("missing account must fail")
    };

    assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn same_account_scope_preserves_future_protocol_shapes() {
    let request = capture_scoped_http_request(
        "req_scope_same",
        "acct_scope_same",
        "acct_scope_same",
        json!({
            "model": "gpt-5.4",
            "input": "hello",
            "authorization": "client-extension-value",
            "installation_id": "client-installation",
            "turnState": {"future": true},
            "turnMetadata": ["future", "shape"],
            "x-codex-turn-state": 17,
            "x-codex-turn-metadata": false,
            "client_metadata": {
                "token": "client-metadata-extension",
                "x-codex-turn-state": {"future": "metadata"},
                "x-codex-turn-metadata": [1, 2, 3],
                "turnMetadata": {"opaque": true}
            }
        })
        .as_object()
        .expect("request object")
        .clone(),
        Map::new(),
    )
    .await;
    let body: serde_json::Value = captured_request_body(&request);

    assert_eq!(
        body.get("authorization"),
        Some(&json!("client-extension-value"))
    );
    assert_eq!(body.get("turnState"), Some(&json!({"future": true})));
    assert_eq!(body.get("turnMetadata"), Some(&json!(["future", "shape"])));
    assert_eq!(body.get("x-codex-turn-state"), Some(&json!(17)));
    assert_eq!(body.get("x-codex-turn-metadata"), Some(&json!(false)));
    assert_eq!(
        body.pointer("/client_metadata/token"),
        Some(&json!("client-metadata-extension"))
    );
    assert_eq!(
        body.pointer("/client_metadata/x-codex-turn-state"),
        Some(&json!({"future": "metadata"}))
    );
    assert_ne!(
        body.get("installation_id"),
        Some(&json!("client-installation"))
    );
    assert_eq!(
        body.get("installation_id"),
        body.pointer("/client_metadata/x-codex-installation-id")
    );
    assert!(body.pointer("/client_metadata/installation_id").is_none());
    assert!(body["client_metadata"]["x-codex-installation-id"].is_string());
    assert_account_installation_identity(&request);
}

#[tokio::test]
async fn account_switch_drops_parent_response_but_preserves_nested_metadata() {
    for owner in ["acct_scope_new", "acct_scope_old"] {
        let request = capture_scoped_http_request(
            "req_scope_parent",
            "acct_scope_new",
            owner,
            json!({"model":"gpt-5.4","input":"hello","client_metadata":{
                "parent_response_id":"resp_old", "future":{"parent_response_id":"opaque"}
            }})
            .as_object()
            .unwrap()
            .clone(),
            Map::from_iter([(
                "opaque_request_headers".to_owned(),
                json!([
                    [
                        "x-openai-account-routing-override",
                        STANDARD.encode("untrusted")
                    ],
                    ["x-openai-fedramp", STANDARD.encode("untrusted")]
                ]),
            )]),
        )
        .await;
        let body = captured_request_body(&request);
        assert_eq!(
            body["client_metadata"]["future"]["parent_response_id"],
            "opaque"
        );
        if owner == "acct_scope_new" {
            assert_eq!(body["client_metadata"]["parent_response_id"], "resp_old");
        } else {
            assert!(body["client_metadata"].get("parent_response_id").is_none());
        }
        assert!(captured_header_values(&request, "x-openai-account-routing-override").is_empty());
        if owner == "acct_scope_new" {
            assert_eq!(
                captured_header_values(&request, "x-openai-fedramp"),
                vec![b"untrusted".to_vec()]
            );
        } else {
            assert!(captured_header_values(&request, "x-openai-fedramp").is_empty());
        }
    }
}

#[tokio::test]
async fn websocket_interrupt_is_sent_on_owner_socket_and_retires_after_terminal() {
    use gateway_core::engine::response_control::{ResponseControl, ResponseInterruptError};
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_new").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_codex_test_websocket(socket).await;
        assert!(ws.next().await.unwrap().unwrap().is_text());
        ws.send(Message::Text(
            json!({"type":"response.created","response":{
                "id":"resp_interrupt_owner","model":"gpt-5.4","status":"in_progress"
            }})
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let frame = timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let interrupt: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(
            interrupt,
            json!({"type":"response.interrupt","response_id":"resp_interrupt_owner","mode":"discard_partial_items"})
        );
        ws.send(Message::Text(
            json!({"type":"response.incomplete","response":{
                "id":"resp_interrupt_owner","model":"gpt-5.4","status":"incomplete","output":[],
                "incomplete_details":{"reason":"interrupted"},
                "usage":{"input_tokens":1,"output_tokens":0,"total_tokens":1}
            }})
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let next = timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let next: Value = serde_json::from_str(next.to_text().unwrap()).unwrap();
        assert_eq!(next["previous_response_id"], "resp_interrupt_owner");
        ws.send(Message::Text(
            json!({"type":"response.completed","response":{
                "id":"resp_after_interrupt","model":"gpt-5.4","status":"completed","output":[],
                "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}
            }})
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let control = ResponseControl::default();
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_interrupt_owner").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_response_control(Some(control.clone())),
        NonZeroU32::MIN,
        SystemTime::now() + Duration::from_secs(20),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    );
    let provider = provider_with_base_url(&store, base_url);
    let mut stream = provider
        .execute(
            planned_request(
                "openai",
                Operation::Generate(websocket_fixture_request(
                    generate_with_persisted_session_context(
                        "acct_scope_new",
                        "interrupt-conversation",
                        "interrupt-session",
                        "interrupt-thread",
                    ),
                )),
            ),
            attempt,
        )
        .await
        .unwrap();
    let sender = async {
        for _ in 0..200 {
            match control.interrupt("wrong_response") {
                Err(ResponseInterruptError::ResponseMismatch) => {
                    control.interrupt("resp_interrupt_owner").unwrap();
                    control.interrupt("resp_interrupt_owner").unwrap();
                    return;
                }
                Err(ResponseInterruptError::Unavailable) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Ok(()) => panic!("wrong response accepted"),
            }
        }
        panic!("response control never activated");
    };
    let mut session_state = None;
    let receiver = async {
        let mut terminal = false;
        while let Some(event) = stream.next().await {
            let event = event.unwrap();
            if let Some(update) = event.session_update() {
                session_state = Some(update.clone());
            }
            terminal |= event
                .wire_event()
                .is_some_and(|wire| wire.event_type() == Some("response.incomplete"));
        }
        assert!(terminal);
    };
    timeout(Duration::from_secs(15), async {
        tokio::join!(sender, receiver);
    })
    .await
    .unwrap();
    assert_eq!(
        control.interrupt("resp_interrupt_owner"),
        Err(ResponseInterruptError::Unavailable)
    );
    let session_state = session_state.expect("interrupted response publishes continuation");
    assert_eq!(
        session_state.payload()["continuation_scope"],
        "connection_local"
    );
    let continuation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            json!({"model":"gpt-5.4","input":"continue","previous_response_id":"resp_interrupt_owner"})
                .as_object().unwrap().clone(),
        ).unwrap(),
    ).with_provider_session_state(session_state);
    let mut next = provider
        .execute(
            planned_request("openai", Operation::Generate(continuation)),
            pinned_continuation_context(
                "req_after_interrupt",
                "acct_scope_new",
                "resp_interrupt_owner",
                "resp_interrupt_owner",
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
        .unwrap();
    let mut completed = false;
    while let Some(event) = timeout(Duration::from_secs(10), next.next()).await.unwrap() {
        completed |= event
            .unwrap()
            .wire_event()
            .is_some_and(|wire| wire.event_type() == Some("response.completed"));
    }
    assert!(completed);
    server.await.unwrap();
}

#[tokio::test]
async fn advertised_size_fallback_preserves_next_request_websocket_for_oauth_credentials() {
    check_native_size_fallback(true).await;
}

#[tokio::test]
async fn early_size_close_preserves_next_request_websocket_for_oauth_credentials() {
    check_native_size_fallback(false).await;
}

async fn check_native_size_fallback(advertised: bool) {
    for downstream_websocket in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut websocket =
                crate::transport::accept_codex_test_websocket_with(socket, |_, response| {
                    if advertised {
                        response
                            .headers_mut()
                            .insert("x-codex-websocket-max-message-bytes", "1".parse().unwrap());
                    }
                })
                .await;
            if advertised {
                while let Some(Ok(message)) = websocket.next().await {
                    assert!(!message.is_text(), "size fallback must precede upload");
                }
            } else {
                assert!(websocket.next().await.unwrap().unwrap().is_text());
                // Explicit early rejection may arrive after the connection budget.
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(31)).await;
                tokio::time::resume();
                websocket
                    .close(Some(CloseFrame {
                        code: CloseCode::Size,
                        reason: "too large".into(),
                    }))
                    .await
                    .unwrap();
            }
            let (mut http, _) = listener.accept().await.unwrap();
            let request = crate::transport::read_http_request_with_body(&mut http).await;
            assert!(request.starts_with(b"POST "));
            http.write_all(format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    CAPTURE_COMPLETED_SSE.len(), CAPTURE_COMPLETED_SSE,
                ).as_bytes()).await.unwrap();
            drop(http);
            let (socket, _) = listener.accept().await.unwrap();
            let mut websocket =
                crate::transport::accept_codex_test_websocket_with(socket, |_, response| {
                    response.headers_mut().insert(
                        "x-codex-websocket-max-message-bytes",
                        "131072".parse().unwrap(),
                    );
                })
                .await;
            assert!(websocket.next().await.unwrap().unwrap().is_text());
            websocket
                .send(Message::Text(
                    crate::transport::completed_websocket_response("resp_small", 1, 1).into(),
                ))
                .await
                .unwrap();
        });
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let provider = provider_with_base_url(&store, base_url);
        for index in 0..2 {
            let mut payload = ProtocolPayload::json_object(
                "openai",
                Map::from_iter([
                    ("model".to_owned(), json!("gpt-5.4")),
                    ("input".to_owned(), json!([])),
                    ("session_id".to_owned(), json!("size-fallback-session")),
                    ("store".to_owned(), json!(false)),
                ]),
            )
            .unwrap();
            if downstream_websocket {
                payload = payload.with_context(Map::from_iter([(
                    "downstream_websocket_connection_id".to_owned(),
                    json!(format!("ws_size_{index}")),
                )]));
            }
            let mut stream = provider
                .execute(
                    planned_request(
                        "openai",
                        Operation::Generate(
                            GenerateRequest::from_protocol_payload(payload)
                                .with_provider_session_state(
                                    ProviderSessionState::new(
                                        "openai",
                                        Map::from_iter([
                                            (
                                                "account_id".to_owned(),
                                                json!("acct_provider_contract"),
                                            ),
                                            (
                                                "conversation_id".to_owned(),
                                                json!("size-fallback-conversation"),
                                            ),
                                            ("continuation_scope".to_owned(), json!("persisted")),
                                        ]),
                                    )
                                    .unwrap(),
                                ),
                        ),
                    ),
                    context(&format!("req_size_{index}"), CancellationToken::new()),
                )
                .await
                .unwrap();
            let mut completed = false;
            let mut captured_state = None;
            while let Some(event) = stream.next().await {
                let event = event.unwrap();
                if let Some(state) = event.session_update() {
                    assert_eq!(state.prefers_websocket_reconnect(), index == 0);
                    captured_state = Some(state.clone());
                }
                completed |= event
                    .wire_event()
                    .is_some_and(|wire| wire.event_type() == Some("response.completed"));
            }
            assert!(completed);
            if index == 0 {
                let state = captured_state.expect("fallback session state");
                assert_eq!(state.payload()["continuation_scope"], "replay_required");
                let restored: ProviderSessionState =
                    serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
                assert!(
                    !restored.prefers_websocket_reconnect(),
                    "reconnect advice is transient"
                );
                let delta = GenerateRequest::from_protocol_payload(
                    ProtocolPayload::json_object(
                        "openai",
                        json!({
                            "model": "gpt-5.4", "input": "delta", "store": false,
                            "previous_response_id": "resp_scope_capture"
                        })
                        .as_object()
                        .unwrap()
                        .clone(),
                    )
                    .unwrap()
                    .with_context(Map::from_iter([(
                        "downstream_websocket_connection_id".to_owned(),
                        json!("ws_size_0"),
                    )])),
                )
                .with_provider_session_state(state);
                let result = provider
                    .execute(
                        planned_request("openai", Operation::Generate(delta)),
                        pinned_continuation_context(
                            "req_size_delta",
                            "acct_provider_contract",
                            "resp_scope_capture",
                            "resp_scope_capture",
                            1,
                            ContinuationAttempt::Native,
                        ),
                    )
                    .await;
                let Err(error) = result else {
                    panic!("HTTP store:false delta must be rejected before send")
                };
                assert_eq!(error.send_state(), UpstreamSendState::NotSent);
                assert_eq!(
                    error.continuation_recovery_disposition(),
                    Some(ContinuationRecoveryDisposition::ClientReplayRequired)
                );
            }
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn advertised_size_limit_on_reused_connection_requests_client_replay_before_send() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut websocket =
            crate::transport::accept_codex_test_websocket_with(socket, |_, response| {
                response.headers_mut().insert(
                    "x-codex-websocket-max-message-bytes",
                    "2048".parse().unwrap(),
                );
            })
            .await;
        assert!(websocket.next().await.unwrap().unwrap().is_text());
        websocket
            .send(Message::Text(
                crate::transport::completed_websocket_response("resp_size_seed", 1, 1).into(),
            ))
            .await
            .unwrap();
        while let Some(Ok(message)) = websocket.next().await {
            assert!(
                !message.is_text(),
                "oversized continuation must not be uploaded"
            );
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let provider = provider_with_base_url(&store, base_url);
    let mut body = Map::from_iter([
        ("model".to_owned(), json!("gpt-5.4")),
        ("input".to_owned(), json!([])),
        ("session_id".to_owned(), json!("size-native-session")),
        ("store".to_owned(), json!(false)),
    ]);
    let operation = |body: Map<String, Value>, state: Option<ProviderSessionState>| {
        let payload = ProtocolPayload::json_object("openai", body)
            .unwrap()
            .with_context(Map::from_iter([(
                "downstream_websocket_connection_id".to_owned(),
                json!("ws_size_native"),
            )]));
        let mut generate = GenerateRequest::from_protocol_payload(payload);
        generate = generate.with_provider_session_state(state.unwrap_or_else(|| {
            ProviderSessionState::new(
                "openai",
                Map::from_iter([
                    ("account_id".to_owned(), json!("acct_provider_contract")),
                    (
                        "conversation_id".to_owned(),
                        json!("size-native-conversation"),
                    ),
                    ("continuation_scope".to_owned(), json!("persisted")),
                ]),
            )
            .unwrap()
        }));
        Operation::Generate(generate)
    };
    let mut first = provider
        .execute(
            planned_request("openai", operation(body.clone(), None)),
            context("req_size_seed", CancellationToken::new()),
        )
        .await
        .unwrap();
    let mut state = None;
    while let Some(event) = first.next().await {
        if let Some(update) = event.unwrap().session_update() {
            state = Some(update.clone());
        }
    }
    drop(first);
    let state = state.expect("connection-local continuation state");
    assert_eq!(state.payload()["continuation_scope"], "connection_local");
    body.insert("previous_response_id".to_owned(), json!("resp_size_seed"));
    body.insert(
        "input".to_owned(),
        json!([{"type":"function_call_output","call_id":"call_size","output":"x".repeat(4096)}]),
    );
    let mut continuation = provider
        .execute(
            planned_request("openai", operation(body, Some(state))),
            pinned_continuation_context(
                "req_size_continuation",
                "acct_provider_contract",
                "resp_size_seed",
                "resp_size_seed",
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
        .unwrap();
    let error = loop {
        if let Err(error) = continuation.next().await.expect("continuation rejection") {
            break error;
        }
    };
    assert_eq!(
        error.kind(),
        ProviderErrorKind::ContinuationRecoveryRequired
    );
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert_eq!(
        error.continuation_unavailable_reason(),
        Some("transport_payload_too_large")
    );
    assert_eq!(
        error.continuation_recovery_disposition(),
        Some(ContinuationRecoveryDisposition::ClientReplayRequired)
    );
    assert_eq!(
        error.client_visible_upstream_error().unwrap().code(),
        Some("previous_response_not_found")
    );
    assert!(error.upstream_status().is_none());
    assert!(error.raw_upstream_error().is_none());
    assert!(!error.allows_pre_delivery_retry());
    drop(continuation);
    server.await.unwrap();
}

#[tokio::test]
async fn cross_account_scope_removes_only_account_bound_body_fields() {
    let request = capture_scoped_http_request(
        "req_scope_switch",
        "acct_scope_new",
        "acct_scope_old",
        json!({
            "model": "gpt-5.4",
            "input": "hello",
            "authorization": "client-extension-value",
            "conversation": "upstream-account-handle",
            "conversation_id": "client-correlation",
            "session_id": "client-session",
            "x-client-request-id": "client-correlation",
            "installation_id": "client-installation",
            "client_metadata": ["future", "shape"],
            "future_field": {"keep": true}
        })
        .as_object()
        .expect("request object")
        .clone(),
        Map::new(),
    )
    .await;
    let body: serde_json::Value = captured_request_body(&request);

    assert!(body.get("authorization").is_none());
    assert!(body.get("conversation").is_none());
    let projected = body["conversation_id"]
        .as_str()
        .expect("projected conversation");
    assert_ne!(projected, "client-correlation");
    assert_eq!(hex::decode(projected).unwrap().len(), 32);
    assert!(body.get("prompt_cache_key").is_none());
    assert_eq!(request.headers["thread-id"], projected);
    assert_eq!(request.headers["conversation_id"], projected);
    assert_eq!(body["x-client-request-id"], projected);
    assert_eq!(request.headers["x-client-request-id"], projected);
    assert_eq!(
        body.get("client_metadata"),
        Some(&json!(["future", "shape"]))
    );
    assert_eq!(body.get("future_field"), Some(&json!({"keep": true})));
    assert!(body["installation_id"].is_string());
    assert_account_installation_identity(&request);
    assert_ne!(
        body.get("installation_id"),
        Some(&json!("client-installation"))
    );
}

#[tokio::test]
async fn cross_account_body_and_header_use_the_selected_account_identity() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account_with_enabled(&store, "acct_scope_old", false).await;
    create_account(&store, "acct_scope_new").await;
    let repository = store.repository();
    let old = repository
        .load_runtime_credential(&store.account("acct_scope_old").unwrap())
        .await
        .unwrap();
    let selected = repository
        .load_runtime_credential(&store.account("acct_scope_new").unwrap())
        .await
        .unwrap();
    assert_ne!(old.installation_id, selected.installation_id);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let payload = ProtocolPayload::json_object(
        "openai",
        json!({
            "model": "gpt-5.4",
            "input": "hello",
            "installation_id": old.installation_id.as_str(),
            "client_metadata": {
                "installation_id": old.installation_id.as_str(),
                "x-codex-installation-id": old.installation_id.as_str()
            }
        })
        .as_object()
        .unwrap()
        .clone(),
    )
    .unwrap()
    .with_context(Map::from_iter([
        ("use_websocket".to_owned(), json!(false)),
        (
            "opaque_request_headers".to_owned(),
            json!([[
                "x-codex-installation-id",
                STANDARD.encode(&old.installation_id)
            ]]),
        ),
    ]));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request(
                "openai",
                Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            ),
            context_with_state_owner("req_device_switch", "acct_scope_old"),
        )
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    let body = captured_request_body(request);
    assert_account_installation_identity(request);
    for pointer in [
        "/installation_id",
        "/client_metadata/installation_id",
        "/client_metadata/x-codex-installation-id",
    ] {
        assert_eq!(
            body.pointer(pointer).and_then(Value::as_str),
            Some(selected.installation_id.as_str()),
            "{pointer}"
        );
    }
}

#[tokio::test]
async fn cross_account_full_replay_only_omits_unreferenced_encrypted_reasoning() {
    let transcript = json!([
        {
            "type": "reasoning",
            "id": "reasoning-item-id",
            "encrypted_content": "reasoning-ciphertext",
            "summary": []
        },
        {"type":"reasoning","summary":[],"content":[{"type":"reasoning_text","text":"plain"}]},
        {"type":"reasoning","summary":[],"encrypted_content":""},
        {"type":"reasoning","id":"rs_linked","summary":[],"encrypted_content":"linked"},
        {"type":"item_reference","id":"rs_linked"},
        {"type":"reasoning","id":"rs_implicit","summary":[],"encrypted_content":"linked"},
        {"id":"rs_implicit"},
        {
            "type": "compaction",
            "id": "compaction-item-id",
            "encrypted_content": "compaction-ciphertext"
        },
        {
            "type": "agent_message",
            "id": "agent-message-id",
            "content": [
                {"type": "output_text", "text": "visible"},
                {"type": "encrypted_content", "encrypted_content": "nested-ciphertext"}
            ]
        },
        {
            "type": "function_call",
            "id": "function-call-id",
            "call_id": "call-id",
            "name": "tool",
            "arguments": "{}",
            "encrypted_function_args": "function-args-ciphertext"
        }
    ]);
    let request = capture_scoped_http_request(
        "req_scope_transcript",
        "acct_scope_new",
        "acct_scope_old",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), transcript.clone()),
        ]),
        Map::new(),
    )
    .await;
    let body: Value = captured_request_body(&request);

    // 本地明文兼容先把可无损转换的 reasoning_text 移入 summary，换号不应丢失正文。
    let mut expected = transcript.as_array().unwrap()[1..].to_vec();
    expected[0] = json!({"type":"reasoning","summary":[{"type":"summary_text","text":"plain"}]});
    assert_eq!(body["input"], Value::Array(expected));
}

#[tokio::test]
async fn cross_account_scope_sanitizes_only_known_turn_metadata_fields() {
    let request = capture_scoped_http_request(
        "req_scope_metadata",
        "acct_metadata_new",
        "acct_metadata_old",
        json!({
            "model": "gpt-5.4",
            "input": "hello",
            "turnMetadata": r#"{"account_id":"old-account","future":{"keep":true}}"#,
            "turn_metadata": "future-opaque-shape",
            "x-codex-turn-metadata": r#"{"conversation":"old-conversation","safe":17}"#
        })
        .as_object()
        .expect("request object")
        .clone(),
        Map::new(),
    )
    .await;
    let body: serde_json::Value = captured_request_body(&request);
    let turn_metadata = body
        .get("turnMetadata")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
        .expect("sanitized turnMetadata");
    let codex_turn_metadata = body
        .get("x-codex-turn-metadata")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
        .expect("sanitized x-codex-turn-metadata");

    assert_eq!(turn_metadata, json!({"future": {"keep": true}}));
    assert_eq!(codex_turn_metadata, json!({"safe": 17}));
    assert_eq!(
        body.get("turn_metadata"),
        Some(&json!("future-opaque-shape"))
    );
}

#[tokio::test]
async fn websocket_account_scoping_preserves_ascii_turn_metadata_and_unicode_input() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_same").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.expect("accept websocket");
        let mut socket = accept_codex_test_websocket(socket).await;
        let message = socket.next().await.expect("request").expect("valid frame");
        let body: Value = serde_json::from_str(message.to_text().expect("text")).expect("JSON");
        socket.send(Message::Text(json!({
            "type": "response.completed",
            "response": {"id": "resp_ascii_metadata", "model": "gpt-5.4", "status": "completed", "output": []}
        }).to_string().into())).await.expect("complete response");
        body
    });
    // Official Codex keeps embedded turn metadata ASCII even for Unicode workspaces.
    let raw = r#"{"installation_id":"client-installation","workspaces":{"C:\\Workspace\\\u9879\u76ee\\\ud83d\ude80":{"label":"caf\u00e9","literal":"\\u4e2d","quoted":"\"line\n"}}}"#;
    let input = json!([{"role": "user", "content": "中文正文 🚀"}]);
    let payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), input.clone()),
            (
                "client_metadata".to_owned(),
                json!({"x-codex-turn-metadata": raw}),
            ),
        ]),
    )
    .expect("payload")
    .with_context(Map::from_iter([("turn_metadata".to_owned(), json!(raw))]));
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request(
                "openai",
                Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            ),
            context_with_state_owner("req_ascii_metadata", "acct_scope_same"),
        )
        .await
        .expect("provider stream");
    while let Some(event) = stream.next().await {
        event.expect("successful websocket response");
    }
    let body = server.await.expect("server");
    let encoded = body
        .pointer("/client_metadata/x-codex-turn-metadata")
        .and_then(Value::as_str)
        .expect("turn metadata");
    assert!(encoded.is_ascii(), "embedded header JSON must remain ASCII");
    let mut expected: Value = serde_json::from_str(raw).expect("original metadata");
    expected["installation_id"] = body["client_metadata"]["x-codex-installation-id"].clone();
    assert_eq!(
        serde_json::from_str::<Value>(encoded).expect("metadata JSON"),
        expected
    );
    assert_eq!(body["input"], input);
}

#[tokio::test]
async fn http_account_scoping_keeps_unicode_metadata_ascii_in_headers_and_body() {
    for owner in ["acct_scope_same", "acct_scope_old"] {
        let raw = r#"{"installation_id":"client-installation","workspaces":{"/tmp/\u4e2d\u6587/\ud83d\ude80":{"label":"caf\u00e9"}}}"#;
        let request = capture_scoped_http_request(
            "req_ascii_http",
            "acct_scope_same",
            owner,
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("中文正文 🚀")),
                ("turnMetadata".to_owned(), json!(raw)),
                (
                    "client_metadata".to_owned(),
                    json!({"x-codex-turn-metadata": raw}),
                ),
            ]),
            Map::from_iter([
                ("turn_metadata".to_owned(), json!(raw)),
                (
                    "opaque_request_headers".to_owned(),
                    json!([["x-codex-turn-metadata", STANDARD.encode(raw)]]),
                ),
            ]),
        )
        .await;
        let body = captured_request_body(&request);
        let headers = captured_header_values(&request, "x-codex-turn-metadata");
        assert_eq!(headers.len(), 1);
        let mut expected: Value = serde_json::from_str(raw).expect("original metadata");
        expected["installation_id"] = body["client_metadata"]["x-codex-installation-id"].clone();
        for encoded in [
            std::str::from_utf8(&headers[0]).expect("UTF-8 header"),
            body["turnMetadata"].as_str().expect("body turn metadata"),
            body["client_metadata"]["x-codex-turn-metadata"]
                .as_str()
                .expect("client metadata"),
        ] {
            assert!(encoded.is_ascii(), "scoped header JSON must remain ASCII");
            assert_eq!(
                serde_json::from_str::<Value>(encoded).expect("metadata JSON"),
                expected
            );
        }
    }
}

#[tokio::test]
async fn cross_account_continuation_should_require_client_replay_without_an_upstream_probe() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_scope_new").await;
    let server = MockServer::start().await;
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                (
                    "input".to_owned(),
                    json!([{"role": "user", "content": "delta"}]),
                ),
                (
                    "previous_response_id".to_owned(),
                    json!("client-previous-response"),
                ),
                ("authorization".to_owned(), json!("client-extension-secret")),
                (
                    "turnMetadata".to_owned(),
                    json!(r#"{"account_id":"acct_scope_old","safe":true}"#),
                ),
                (
                    "client_metadata".to_owned(),
                    json!({
                        "x-codex-turn-state": "old-account-turn-state",
                        "x-codex-turn-metadata": "old-account-turn-metadata",
                        "future": "keep"
                    }),
                ),
            ]),
        )
        .expect("OpenAI payload")
        .with_context(Map::from_iter([
            ("use_websocket".to_owned(), json!(false)),
            ("turn_id".to_owned(), json!("turn-probe")),
            ("turn_state".to_owned(), json!("old-account-turn-state")),
        ])),
    )
    .with_provider_session_state(
        ProviderSessionState::new(
            "openai",
            Map::from_iter([
                ("account_id".to_owned(), json!("acct_scope_old")),
                ("conversation_id".to_owned(), json!("conversation")),
                ("turn_state".to_owned(), json!("old-account-turn-state")),
                ("client_turn_id".to_owned(), json!("turn-probe")),
                ("continuation_scope".to_owned(), json!("persisted")),
            ]),
        )
        .expect("provider session state"),
    );
    let result = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            replay_any_context("req_cross_account_probe", "acct_scope_old"),
        )
        .await;
    let Err(error) = result else {
        panic!("cross-account continuation must require a full client replay");
    };
    let detail = error
        .client_visible_upstream_error()
        .expect("client replay error detail");
    let requests = server
        .received_requests()
        .await
        .expect("captured upstream requests");

    assert_eq!(
        (
            error.kind(),
            error.send_state(),
            error.continuation_failure(),
            detail.code(),
            detail.error_type(),
        ),
        (
            ProviderErrorKind::ContinuationRecoveryRequired,
            UpstreamSendState::NotSent,
            Some(ContinuationFailure::HistoryUnavailable),
            Some("previous_response_not_found"),
            Some("invalid_request_error"),
        )
    );
    assert!(requests.is_empty());
}

#[tokio::test]
async fn missing_affinity_continuation_should_require_client_replay_without_an_upstream_probe() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_unknown_continuation").await;
    let server = MockServer::start().await;
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                (
                    "input".to_owned(),
                    json!([{"role": "user", "content": "delta"}]),
                ),
                (
                    "previous_response_id".to_owned(),
                    json!("external-previous-response"),
                ),
            ]),
        )
        .expect("OpenAI payload")
        .with_context(Map::from_iter([
            ("use_websocket".to_owned(), json!(false)),
            ("session_id".to_owned(), json!("expired-affinity-session")),
        ])),
    );
    let result = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            external_continuation_context("req_unknown_continuation"),
        )
        .await;
    let Err(error) = result else {
        panic!("unowned continuation must require a full client replay");
    };
    let requests = server
        .received_requests()
        .await
        .expect("captured upstream requests");

    assert_eq!(
        error.kind(),
        ProviderErrorKind::ContinuationRecoveryRequired
    );
    assert_eq!(
        error
            .client_visible_upstream_error()
            .and_then(|detail| detail.code()),
        Some("previous_response_not_found")
    );
    assert!(requests.is_empty());
}

fn request_evidence<'a>(snapshot: &'a Value, stage: &str) -> &'a Value {
    &snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["stage"] == stage)
        .unwrap()["data"]
}

#[tokio::test]
async fn request_evidence_matches_each_stage_after_normalization() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
        )
        .mount(&server)
        .await;

    // 长文本和嵌套扩展仍须透传，诊断只从实际输入项提取计数
    let history = json!([
        {"role":"user", "content":"私有输入\n".repeat(32 * 1024),
         "extension":[{"nested":"中文/aGVsbG8=".repeat(16 * 1024)}, null, 9007199254740993_u64]},
        {"type":"message", "role":"assistant", "content":"answer",
         "prompt_cache_breakpoint":{"mode":"explicit"}},
        {"type":"function_call_output", "call_id":"test", "output":"private-output"},
    ]);
    for (input, messages) in [(json!("private-input"), 1), (json!([]), 0), (history, 2)] {
        let trace = gateway_core::diagnostics::TraceContext::new("req_evidence");
        let payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), input.clone()),
                ("prompt_cache_key".to_owned(), json!("private-cache-key")),
            ]),
        )
        .unwrap()
        .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
        let request = RequestAttemptContext::new(
            ModelRequestId::new("req_evidence").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_trace(trace.clone());
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                ),
                context_for_request(request, CancellationToken::new()),
            )
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        let sent = captured_request_body(server.received_requests().await.unwrap().last().unwrap());
        let snapshot = trace.snapshot().unwrap();
        let before = &request_evidence(&snapshot, "provider.request.input")["input"];
        let after = &request_evidence(&snapshot, "provider.request.outbound")["input"];
        if input.is_string() {
            assert_eq!(
                before,
                &json!({"items":null, "messages":null, "reasoningItems":null, "firstReasoningIndex":null})
            );
            assert_eq!(sent["input"][0]["content"][0]["text"], input);
        } else {
            let mut expected = input;
            if let Some(message) = expected.get_mut(1) {
                message
                    .as_object_mut()
                    .unwrap()
                    .remove("prompt_cache_breakpoint");
            }
            assert_eq!(sent["input"], expected);
            assert_eq!(before, after);
        }
        assert_eq!(
            after,
            &json!({
                "items": sent["input"].as_array().unwrap().len(),
                "messages": messages, "reasoningItems":0, "firstReasoningIndex":null
            })
        );
    }

    // 换号只移除未引用的加密推理项，诊断分别记录处理前后的实际数量
    let mut switched_history = (0..50)
        .map(|index| json!({"role": "user", "content": format!("turn-{index}")}))
        .collect::<Vec<_>>();
    switched_history.insert(
        2,
        json!({
            "type": "reasoning",
            "id": "rs_unreferenced",
            "summary": [],
            "encrypted_content": "switched-ciphertext"
        }),
    );
    let switched_input = Value::Array(switched_history);
    let switched_trace = gateway_core::diagnostics::TraceContext::new("req_switched_evidence");
    let switched_payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), switched_input.clone()),
        ]),
    )
    .unwrap()
    .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
    let switched_owner = ProviderAccountStateOwner::new(
        ProviderKind::new("openai").unwrap(),
        ProviderAccountId::new("acct_previous_owner").unwrap(),
    );
    let switched_ctx = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_switched_evidence").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_trace(switched_trace.clone()),
        NonZeroU32::new(1).unwrap(),
        SystemTime::now() + Duration::from_secs(30),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, Some(switched_owner))
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    );
    let switched_operation =
        Operation::Generate(GenerateRequest::from_protocol_payload(switched_payload));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(planned_request("openai", switched_operation), switched_ctx)
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let switched_sent =
        captured_request_body(server.received_requests().await.unwrap().last().unwrap());
    assert_eq!(switched_sent["input"].as_array().unwrap().len(), 50);
    let switched_snapshot = switched_trace.snapshot().unwrap();
    assert_eq!(
        request_evidence(&switched_snapshot, "provider.request.input")["input"],
        json!({"items":51,"messages":50,"reasoningItems":1,"firstReasoningIndex":2})
    );
    assert_eq!(
        request_evidence(&switched_snapshot, "provider.request.outbound")["input"],
        json!({"items":50,"messages":50,"reasoningItems":0,"firstReasoningIndex":null})
    );

    // 连接池增量续接裁掉历史前缀后，入站与出站阶段分别对应完整输入和增量尾部
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_base = format!("http://{}", listener.local_addr().unwrap());
    let ws_server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_codex_test_websocket(stream).await;
        let first_msg = socket.next().await.unwrap().unwrap();
        let first_frame: Value = serde_json::from_str(first_msg.to_text().unwrap()).unwrap();
        socket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {"id": "resp_ws_turn_1", "model": "gpt-5.4", "status": "completed", "output": []}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let second_msg = socket.next().await.unwrap().unwrap();
        let second_frame: Value = serde_json::from_str(second_msg.to_text().unwrap()).unwrap();
        socket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {"id": "resp_ws_turn_2", "model": "gpt-5.4", "status": "completed", "output": []}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        (first_frame, second_frame)
    });
    let ws_provider = Arc::new(provider_with_base_url(&store, ws_base));
    let full_items = (0..36)
        .map(|index| json!({"role": "user", "content": format!("ws-item-{index}")}))
        .collect::<Vec<_>>();
    let session_state = ProviderSessionState::new(
        "openai",
        Map::from_iter([
            ("account_id".to_owned(), json!("acct_provider_contract")),
            ("conversation_id".to_owned(), json!("conv_ws_evidence")),
            ("continuation_scope".to_owned(), json!("persisted")),
        ]),
    )
    .unwrap();
    for (req_id, turn_items, trace) in [
        (
            "req_ws_turn_1",
            Value::Array(full_items[..16].to_vec()),
            gateway_core::diagnostics::TraceContext::new("req_ws_turn_1"),
        ),
        (
            "req_ws_turn_2",
            Value::Array(full_items.clone()),
            gateway_core::diagnostics::TraceContext::new("req_ws_turn_2"),
        ),
    ] {
        let payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("stream".to_owned(), json!(true)),
                ("store".to_owned(), json!(false)),
                ("input".to_owned(), turn_items.clone()),
            ]),
        )
        .unwrap();
        let operation = Operation::Generate(
            GenerateRequest::from_protocol_payload(payload)
                .with_provider_session_state(session_state.clone()),
        );
        let ctx = context_for_request(
            RequestAttemptContext::new(
                ModelRequestId::new(req_id).unwrap(),
                ClientApiKeyId::new("key_openai_contract").unwrap(),
            )
            .with_trace(trace.clone()),
            CancellationToken::new(),
        );
        let mut stream = Arc::clone(&ws_provider)
            .execute(planned_request("openai", operation), ctx)
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        if req_id == "req_ws_turn_2" {
            let (_, second_frame) = ws_server.await.unwrap();
            assert_eq!(second_frame["previous_response_id"], "resp_ws_turn_1");
            assert_eq!(second_frame["input"].as_array().unwrap(), &full_items[16..]);
            let snapshot = trace.snapshot().unwrap();
            assert_eq!(
                request_evidence(&snapshot, "provider.request.input")["input"]["items"],
                36
            );
            assert_eq!(
                request_evidence(&snapshot, "provider.request.outbound")["input"]["items"],
                20
            );
            break;
        }
    }
}

#[tokio::test]
async fn missing_affinity_full_request_should_preserve_client_turn_state() {
    let trace = gateway_core::diagnostics::TraceContext::new("req_unknown_turn_state");
    let mut input = json!((0..520).map(|index| json!({"role":"user", "content":format!("{index}:{}", "private-transcript".repeat(60))})).collect::<Vec<_>>());
    for index in [65, 518] {
        input[index] = json!({"type":"reasoning","summary":[],"encrypted_content":format!("private-cipher-{index}")});
    }
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_unknown_turn_state").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), input.clone()),
                ("prompt_cache_key".to_owned(), json!("private-cache-key")),
                ("instructions".to_owned(), json!("private-instructions")),
                ("tools".to_owned(), json!([{"type":"function","name":"private_tool","parameters":{"type":"object"}}])),
            ]),
        )
        .expect("OpenAI payload")
        .with_context(Map::from_iter([
            ("use_websocket".to_owned(), json!(false)),
            ("session_id".to_owned(), json!("expired-turn-state-session")),
            ("turn_id".to_owned(), json!("turn-after-affinity-expiry")),
            ("turn_state".to_owned(), json!("unowned-turn-state")),
        ])),
    );
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            context_for_request(
                RequestAttemptContext::new(
                    ModelRequestId::new("req_unknown_turn_state").unwrap(),
                    ClientApiKeyId::new("key_openai_contract").unwrap(),
                )
                .with_trace(trace.clone()),
                CancellationToken::new(),
            ),
        )
        .await
        .expect("prepare full replay stream");
    while let Some(event) = stream.next().await {
        event.expect("full replay response");
    }
    let requests = server
        .received_requests()
        .await
        .expect("captured full replay request");

    assert_eq!(
        captured_header_values(&requests[0], "x-codex-turn-state"),
        vec![b"unowned-turn-state".to_vec()]
    );
    let sent = captured_request_body(&requests[0]);
    assert_eq!(sent["input"], input);
    let snapshot = trace.snapshot().unwrap();
    for stage in ["provider.request.input", "provider.request.outbound"] {
        let data = request_evidence(&snapshot, stage);
        assert_eq!(data["tools"], 1);
        assert_eq!(
            data["input"],
            json!({
                "items":520,"messages":518,"reasoningItems":2,"firstReasoningIndex":65
            })
        );
    }
    assert!(sent["prompt_cache_key"].is_string());
    assert_eq!(
        request_evidence(&snapshot, "provider.request.outbound")["fields"],
        json!({"prompt_cache_key":gateway_core::diagnostics::body_fingerprint(
            &serde_json::to_vec(&sent["prompt_cache_key"]).unwrap()
        )})
    );
    let scope = request_evidence(&snapshot, "provider.request.account_scope");
    assert_eq!(scope["scope"], "unknown");
    assert!(scope["before"]["turnState"].is_object());
    assert_eq!(scope["before"]["turnState"], scope["after"]["turnState"]);
    for private in [
        "private-cache-key",
        "private-transcript",
        "private-cipher",
        "private-instructions",
        "private_tool",
        "unowned-turn-state",
    ] {
        assert!(!snapshot.to_string().contains(private));
    }
}

#[tokio::test]
async fn same_account_continuation_forwards_only_the_current_request_turn_state() {
    // 旧版会话中可能仍有保存的轮次和 token
    for (turn, supplied) in [
        (Some("turn-same"), None),
        (Some("turn-same"), Some("client-turn-state")),
        (Some("turn-new"), Some("client-turn-state")),
        (None, Some("client-turn-state")),
    ] {
        let request = capture_turn_state_request(turn, supplied).await;
        let headers = captured_header_values(&request, "x-codex-turn-state");
        assert_eq!(
            headers,
            supplied
                .map(|value| value.as_bytes())
                .into_iter()
                .collect::<Vec<_>>()
        );
        let body = captured_request_body(&request);
        for key in ["turnState", "turn_state", "x-codex-turn-state"] {
            assert_eq!(body.get(key).and_then(Value::as_str), supplied);
            assert_eq!(
                body["client_metadata"].get(key).and_then(Value::as_str),
                supplied
            );
        }
        assert_eq!(body["input"][0]["content"][0]["text"], "current input");
        assert_eq!(body["client_metadata"]["custom"], "preserved");
    }
}

#[tokio::test]
async fn websocket_body_fields_stay_in_the_body_when_using_http_upstream() {
    let frame = r#"{"request_kind":"turn","tool_namespaces_info":{"workspace":{}}}"#;
    let body = json!({
        "model": "gpt-5.4", "input": "hello",
        "client_metadata": {"x-codex-turn-metadata": frame},
        "betaFeatures": "only-in-body", "includeTimingMetrics": "true"
    });
    let sent = capture_scoped_http_request(
        "req_frame_only",
        "acct_scope_same",
        "acct_scope_same",
        body.as_object().unwrap().clone(),
        Map::from_iter([(
            gateway_protocol::openai::WEBSOCKET_FRAME_CONTEXT_KEY.into(),
            json!(true),
        )]),
    )
    .await;
    for header in [
        "x-codex-turn-metadata",
        "x-codex-beta-features",
        "x-responsesapi-include-timing-metrics",
    ] {
        assert!(!sent.headers.contains_key(header), "{header}");
    }
    let sent_body = captured_request_body(&sent);
    let sent_frame = sent_body["client_metadata"]["x-codex-turn-metadata"]
        .as_str()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(sent_frame).unwrap(),
        serde_json::from_str::<Value>(frame).unwrap()
    );
    for key in ["betaFeatures", "includeTimingMetrics"] {
        assert_eq!(sent_body[key], body[key]);
    }
}

#[tokio::test]
async fn completed_response_session_state_should_not_copy_the_conversation_transcript() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_bounded_session_state").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_bounded_session_state", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut session_payload = None;
    while let Some(event) = stream.next().await {
        let event = event.expect("provider response");
        if let Some(update) = event.session_update() {
            session_payload = Some(update.payload().clone());
        }
    }

    assert!(
        !session_payload
            .expect("completed response session update")
            .contains_key("transcript")
    );
}

#[tokio::test]
async fn account_change_drops_only_account_bound_opaque_headers() {
    let protocol_context = Map::from_iter([(
        "opaque_request_headers".to_owned(),
        json!([
            ["x-codex-turn-state", STANDARD.encode(b"turn-first")],
            ["x-codex-turn-state", STANDARD.encode(b"turn-\x80")],
            [
                "x-codex-turn-metadata",
                STANDARD.encode(br#"{"installation_id":"client-installation","safe":true}"#)
            ],
            ["x-openai-future", STANDARD.encode(b"keep-on-switch")]
        ]),
    )]);
    let body = json!({"model": "gpt-5.4", "input": "hello"})
        .as_object()
        .expect("request object")
        .clone();
    let same_account = capture_scoped_http_request(
        "req_header_same",
        "acct_header_same",
        "acct_header_same",
        body.clone(),
        protocol_context.clone(),
    )
    .await;
    let cross_account = capture_scoped_http_request(
        "req_header_switch",
        "acct_header_new",
        "acct_header_old",
        body,
        protocol_context,
    )
    .await;

    assert_eq!(
        captured_header_values(&same_account, "x-codex-turn-state"),
        vec![b"turn-first".to_vec(), b"turn-\x80".to_vec()]
    );
    assert_eq!(
        captured_header_values(&same_account, "x-openai-future"),
        vec![b"keep-on-switch".to_vec()]
    );
    assert!(captured_header_values(&cross_account, "x-codex-turn-state").is_empty());
    assert!(captured_header_values(&cross_account, "x-codex-turn-metadata").is_empty());
    assert_eq!(
        captured_header_values(&cross_account, "x-openai-future"),
        vec![b"keep-on-switch".to_vec()]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn account_selection_log_should_include_affinity_observation_fields() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_affinity").await;
    let provider = provider_with_affinity(&store, Arc::new(MemorySessionAffinity::default()));
    let captured = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .without_time()
        .with_ansi(false)
        .with_target(false)
        .with_writer(captured.clone())
        .finish();
    // 该 integration test binary 没有其他 subscriber；全局安装可避免并行测试切换
    // thread-local dispatcher 时重建 tracing callsite interest 所产生的竞争。
    tracing::subscriber::set_global_default(subscriber)
        .expect("install affinity observation log subscriber");

    for (request_id, prompt_cache_key, session_id) in [
        (
            "req_affinity_observation_session_first",
            "turn-cache-first",
            Some("stable-observation-session"),
        ),
        (
            "req_affinity_observation_session_second",
            "turn-cache-second",
            Some("stable-observation-session"),
        ),
        (
            "req_affinity_observation_conversation",
            "turn-cache-with-conversation",
            None,
        ),
    ] {
        let mut payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("prompt_cache_key".to_owned(), json!(prompt_cache_key)),
            ]),
        )
        .expect("OpenAI payload");
        if let Some(session_id) = session_id {
            payload = payload.with_context(Map::from_iter([(
                "session_id".to_owned(),
                json!(session_id),
            )]));
        } else {
            payload = payload.with_context(Map::from_iter([(
                "conversation_id".to_owned(),
                json!("root-observation-conversation"),
            )]));
        }
        let generation = GenerateRequest::from_protocol_payload(payload);
        let stream = provider
            .execute(
                planned_request("openai", Operation::Generate(generation)),
                context(request_id, CancellationToken::new()),
            )
            .await
            .expect("prepare affinity observation request");
        drop(stream);
    }

    let events = captured.json_events();
    let first = selected_account_log_fields(&events, "req_affinity_observation_session_first");
    let second = selected_account_log_fields(&events, "req_affinity_observation_session_second");
    for fields in [first, second] {
        assert_eq!(fields["affinity_anchor_source"], "root-session");
        assert_eq!(fields["affinity_anchor"], "stable-observation-session");
        assert_eq!(fields["session_id"], "stable-observation-session");
        assert_eq!(fields["session_id_present"], true);
        let key_hash = fields["affinity_key_hash"]
            .as_str()
            .expect("affinity key hash");
        assert_eq!(key_hash.len(), 12);
        assert!(key_hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    assert_eq!(
        first["affinity_key_hash"], second["affinity_key_hash"],
        "the same session must emit the same affinity hash"
    );

    let conversation =
        selected_account_log_fields(&events, "req_affinity_observation_conversation");
    assert_eq!(
        conversation["affinity_anchor_source"],
        "client-cache-preference"
    );
    assert_eq!(
        conversation["affinity_anchor"],
        conversation["affinity_key_hash"]
    );
    assert_eq!(conversation["session_id"], "");
    assert_eq!(conversation["session_id_present"], false);
    assert_ne!(
        first["affinity_key_hash"], conversation["affinity_key_hash"],
        "different anchors must not share the same affinity hash"
    );

    let request_id = "req_supplementary_affinity_observation";
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([("input".to_owned(), json!("hello"))]),
        )
        .unwrap()
        .with_context(Map::from_iter([(
            "openai_scheduling_session_hint".to_owned(),
            gateway_protocol::openai::OpenAiSchedulingSessionHint::new(
                "x-session-id",
                "synthetic-routing-only",
            )
            .unwrap()
            .to_context_value(),
        )])),
    ));
    let stream = provider
        .execute(
            planned_request("openai", operation),
            context(request_id, CancellationToken::new()),
        )
        .await
        .expect("prepare supplementary observation");
    drop(stream);
    let events = captured.json_events();
    let supplementary = selected_account_log_fields(&events, request_id);
    assert_eq!(
        supplementary["affinity_anchor_source"],
        "supplementary-session"
    );
    assert_eq!(
        supplementary["affinity_anchor"],
        supplementary["affinity_key_hash"]
    );
    assert_eq!(supplementary["session_id"], "");
    assert_eq!(supplementary["session_id_present"], false);
    assert!(
        !serde_json::to_string(supplementary)
            .unwrap()
            .contains("synthetic-routing-only")
    );
}

#[tokio::test]
async fn prompt_cache_key_should_become_an_opaque_session_affinity_lookup_key() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_affinity").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("prompt_cache_key".to_owned(), json!("raw-prompt-cache-key")),
            ]),
        )
        .expect("OpenAI payload"),
    );

    let stream = provider_with_affinity(&store, Arc::clone(&affinity))
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            context("req_affinity_key", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    drop(stream);

    let keys = affinity.lookup_keys();
    assert_eq!(keys.len(), 1);
    assert_ne!(keys[0], "raw-prompt-cache-key");
    assert_eq!(keys[0].len(), 64);
    assert!(keys[0].bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[tokio::test]
async fn subagent_requests_should_share_the_root_session_account_affinity_key() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    create_account(&store, "acct_subagent_b").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .mount(&server)
        .await;
    let provider = provider_with_affinity_and_base_url(&store, Arc::clone(&affinity), server.uri());

    for (request_id, subagent_kind) in [
        ("req_root_affinity", None),
        ("req_subagent_affinity_first", Some("review")),
        ("req_subagent_affinity_second", Some("review")),
    ] {
        let mut body = Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), json!("new task")),
            ("prompt_cache_key".to_owned(), json!("root-session-key")),
        ]);
        if let Some(subagent_kind) = subagent_kind {
            body.insert(
                "client_metadata".to_owned(),
                json!({"x-openai-subagent": subagent_kind}),
            );
        }
        let generation = GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("openai", body)
                .expect("OpenAI payload")
                .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))])),
        );
        let mut stream = provider
            .execute(
                planned_request("openai", Operation::Generate(generation)),
                context(request_id, CancellationToken::new()),
            )
            .await
            .expect("prepare subagent provider stream");
        while let Some(event) = stream.next().await {
            event.expect("subagent response");
        }
        drop(stream);
    }

    let keys = affinity.lookup_keys();
    assert_eq!(keys.len(), 3);
    assert!(
        keys.iter().all(|key| key == &keys[0]),
        "root and derived subagent requests must prefer the same account"
    );
    let requests = server
        .received_requests()
        .await
        .expect("captured root and subagent requests");
    let selected_accounts = requests
        .iter()
        .filter_map(|request| request.headers.get("chatgpt-account-id"))
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>();
    assert_eq!(selected_accounts.len(), 3);
    assert!(
        selected_accounts
            .iter()
            .all(|account| account == &selected_accounts[0]),
        "root and subagents should route to the same preferred account"
    );
}

#[tokio::test]
async fn explicit_session_id_should_override_turn_specific_prompt_cache_keys_for_affinity() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_session_affinity").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = provider_with_affinity(&store, Arc::clone(&affinity));

    for (request_id, prompt_cache_key) in [
        ("req_session_affinity_first", "turn-cache-first"),
        ("req_session_affinity_second", "turn-cache-second"),
    ] {
        let generation = GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                Map::from_iter([
                    ("model".to_owned(), json!("gpt-5.4")),
                    ("input".to_owned(), json!("hello")),
                    ("prompt_cache_key".to_owned(), json!(prompt_cache_key)),
                ]),
            )
            .expect("OpenAI payload")
            .with_context(Map::from_iter([(
                "session_id".to_owned(),
                json!("stable-client-session"),
            )])),
        );

        let stream = provider
            .execute(
                planned_request("openai", Operation::Generate(generation)),
                context(request_id, CancellationToken::new()),
            )
            .await
            .expect("prepare provider stream");
        drop(stream);
    }

    let keys = affinity.lookup_keys();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], keys[1]);
}

#[tokio::test]
async fn affinity_quota_switch_should_clear_old_turn_state_without_a_provider_state_owner() {
    let store = Arc::new(MemoryAccountStore::default());
    let first_account_id = "acct_affinity_switch_a";
    let second_account_id = "acct_affinity_switch_b";
    create_account(&store, first_account_id).await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .expect(3)
        .mount(&server)
        .await;
    let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::clone(&affinity),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).expect("default retry budget fits u32"),
    );
    let session_id = "stable-affinity-switch-session";
    let first_payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), json!("first request")),
            ("session_id".to_owned(), json!(session_id)),
            ("prompt_cache_key".to_owned(), json!(session_id)),
        ]),
    )
    .expect("OpenAI payload")
    .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
    let mut first = provider
        .execute(
            planned_request(
                "openai",
                Operation::Generate(GenerateRequest::from_protocol_payload(first_payload)),
            ),
            context("req_affinity_switch_first", CancellationToken::new()),
        )
        .await
        .expect("prepare first affinity request");
    while let Some(event) = first.next().await {
        event.expect("first affinity response");
    }
    let affinity_keys = affinity.lookup_keys();
    assert!(!affinity_keys.is_empty());
    assert!(affinity_keys.iter().all(|key| key == &affinity_keys[0]));
    assert_eq!(affinity.binding_count(), 1);

    create_account(&store, second_account_id).await;
    let first_account = store.account(first_account_id).expect("first account");
    let observed_at = SystemTime::now();
    store
        .compare_and_swap_quota(QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: first_account.id().clone(),
            expected_revision: first_account.revision(),
            quota: OpaqueProviderData::new(Map::new()),
            observed_at,
            state: QuotaState::exhausted(QuotaEvidence::ProviderDenied, observed_at, None),
        })
        .await
        .expect("seed exhausted affinity account");
    let accounts = [
        store
            .account(first_account_id)
            .expect("first account after quota"),
        store.account(second_account_id).expect("second account"),
    ];
    quota.prepare_scheduling(&accounts).await;

    let second_payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            (
                "input".to_owned(),
                json!([
                    {"type":"reasoning","summary":[],"encrypted_content":"first-cipher"},
                    {"role":"user","content":"second request","prompt_cache_breakpoint":true},
                    {"type":"reasoning","summary":[],"encrypted_content":"second-cipher"}
                ]),
            ),
            ("session_id".to_owned(), json!(session_id)),
            ("prompt_cache_key".to_owned(), json!(session_id)),
            (
                "client_metadata".to_owned(),
                json!({"ws_request_header_oai_client_session":"old-client-session"}),
            ),
        ]),
    )
    .expect("OpenAI payload")
    .with_context(Map::from_iter([
        ("use_websocket".to_owned(), json!(false)),
        ("turn_id".to_owned(), json!("turn-affinity-switch")),
        (
            "turn_state".to_owned(),
            json!("state-created-by-exhausted-account"),
        ),
    ]));
    for request_id in ["req_affinity_switch_second", "req_affinity_switch_third"] {
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(
                        second_payload.clone(),
                    )),
                ),
                context(request_id, CancellationToken::new()),
            )
            .await
            .expect("prepare affinity request");
        while let Some(event) = stream.next().await {
            event.expect("affinity response");
        }
    }

    let requests = server
        .received_requests()
        .await
        .expect("captured affinity requests");
    assert_eq!(requests.len(), 3);
    let first_body = captured_request_body(&requests[0]);
    assert_ne!(first_body["session_id"], session_id);
    assert_eq!(
        hex::decode(first_body["session_id"].as_str().unwrap())
            .unwrap()
            .len(),
        32
    );
    assert_eq!(first_body["prompt_cache_key"], first_body["session_id"]);
    let second_request = &requests[1];
    let body = captured_request_body(second_request);
    assert_eq!(
        body.get("input"),
        Some(&json!([{"role":"user","content":"second request"}]))
    );
    assert!(
        body["client_metadata"]
            .get("ws_request_header_oai_client_session")
            .is_none()
    );
    assert_ne!(body["prompt_cache_key"], first_body["prompt_cache_key"]);
    assert_eq!(body["prompt_cache_key"], body["session_id"]);
    assert_eq!(
        second_request.headers["session-id"],
        body["session_id"].as_str().unwrap()
    );
    assert_ne!(
        second_request.headers["x-client-request-id"],
        first_body["session_id"].as_str().unwrap()
    );
    assert!(captured_header_values(second_request, "x-codex-turn-state").is_empty());
    let expected_account_id = format!("chatgpt-{second_account_id}");
    for request in &requests[1..] {
        assert_eq!(request.headers["chatgpt-account-id"], expected_account_id);
    }
    let third_body = captured_request_body(&requests[2]);
    assert_eq!(
        third_body["input"],
        json!([
            {"type":"reasoning","summary":[],"encrypted_content":"first-cipher"},
            {"role":"user","content":"second request"},
            {"type":"reasoning","summary":[],"encrypted_content":"second-cipher"}
        ])
    );
    assert_eq!(third_body["session_id"], body["session_id"]);
    assert_eq!(
        requests[2].headers["session-id"],
        body["session_id"].as_str().unwrap()
    );
    assert_eq!(third_body["prompt_cache_key"], body["prompt_cache_key"]);
    assert_eq!(
        third_body["client_metadata"]["ws_request_header_oai_client_session"],
        "old-client-session"
    );
}

#[tokio::test]
async fn thread_spawn_children_share_the_root_binding_but_keep_client_and_root_isolation() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_thread_spawn_affinity").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let provider = provider_with_affinity(&store, Arc::clone(&affinity));
    let thread_spawn = r#"{"subagent_kind":"thread_spawn"}"#;
    let client_key = ClientApiKeyId::new("key_openai_contract").expect("client key");
    let mut keys = Vec::new();

    for (request_id, thread_id, turn_metadata) in [
        ("req_thread_spawn_parent", None, None),
        ("req_thread_spawn_root_thread", Some("parent-session"), None),
        (
            "req_thread_spawn_first",
            Some("child-one"),
            Some(thread_spawn),
        ),
        (
            "req_thread_spawn_second",
            Some("child-two"),
            Some(thread_spawn),
        ),
        (
            "req_thread_spawn_repeat",
            Some("child-one"),
            Some(thread_spawn),
        ),
        ("req_thread_spawn_fallback", None, Some(thread_spawn)),
    ] {
        let operation = Operation::Generate(generate_with_session_context(
            "parent-session",
            thread_id,
            turn_metadata,
        ));
        let lookup_count = affinity.lookup_keys().len();
        let stream = provider
            .execute(
                planned_request("openai", operation),
                soft_context(request_id, CancellationToken::new()),
            )
            .await
            .expect("prepare provider stream");
        assert_eq!(
            stream.metadata().provider_account_id().as_str(),
            "acct_thread_spawn_affinity"
        );
        keys.push(affinity.lookup_keys()[lookup_count].clone());
        drop(stream);
    }

    assert_eq!(keys[0], keys[1], "root thread uses the existing root key");
    assert_eq!(
        keys[0], keys[5],
        "unidentified thread retains root fallback"
    );
    assert_eq!(keys[0], keys[2]);
    assert_eq!(keys[2], keys[3]);
    assert_eq!(keys[2], keys[4], "same child reuses the shared root key");
    assert_eq!(affinity.binding_count(), 1);
    for (root, client_key) in [
        ("other-root", client_key),
        (
            "parent-session",
            ClientApiKeyId::new("other-client").expect("client key"),
        ),
    ] {
        let operation = Operation::Generate(generate_with_session_context(
            root,
            Some("child-one"),
            Some(thread_spawn),
        ));
        let lookup_count = affinity.lookup_keys().len();
        let stream = provider
            .execute(
                planned_request("openai", operation),
                AttemptContext::new(
                    RequestAttemptContext::new(
                        ModelRequestId::new("req_thread_spawn_scope").unwrap(),
                        client_key,
                    ),
                    NonZeroU32::MIN,
                    SystemTime::now() + Duration::from_secs(30),
                    account_policy()
                        .with_account_affinity(gateway_core::account::AccountAffinity::Preferred),
                    AccountAttemptContext::new(BTreeSet::new(), None, None)
                        .with_account_scope(contract_account_scope()),
                    None,
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("independent client/root child binding");
        assert_ne!(
            affinity.lookup_keys()[lookup_count],
            keys[2],
            "child identity stays scoped to both root and client"
        );
        drop(stream);
    }
    assert_eq!(affinity.binding_count(), 3);
}

#[tokio::test]
async fn preferred_child_migration_preserves_running_parent_and_late_completion_cannot_restore_old_root()
 {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    let operation = |thread_id: &str| {
        Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                Map::from_iter([
                    ("model".to_owned(), json!("gpt-5.4")),
                    (
                        "input".to_owned(),
                        json!([{"role":"user", "content":"keep the complete transcript"}]),
                    ),
                    ("session_id".to_owned(), json!("parent-session")),
                    ("thread_id".to_owned(), json!(thread_id)),
                    ("turnState".to_owned(), json!("old-account-turn-state")),
                ]),
            )
            .expect("payload")
            .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))])),
        ))
    };
    let created = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_scope_capture\",\"status\":\"in_progress\"}}\n\n";
    let (parent_url, release_parent, parent_started, parent_server) =
        paused_chunked_sse_server(created.to_owned(), CAPTURE_COMPLETED_SSE.to_owned()).await;
    let parent_provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        Arc::clone(&affinity),
        parent_url,
        Arc::clone(&leases),
    );
    let mut parent = parent_provider
        .execute(
            planned_request("openai", operation("parent-session")),
            soft_context("req_parent_running", CancellationToken::new()),
        )
        .await
        .expect("parent selection");
    let root_account = parent.metadata().provider_account_id().clone();
    let child_context = |request_id: &str| {
        AttemptContext::new(
            RequestAttemptContext::new(
                ModelRequestId::new(request_id).unwrap(),
                ClientApiKeyId::new("key_openai_contract").unwrap(),
            ),
            NonZeroU32::MIN,
            SystemTime::now() + Duration::from_secs(30),
            account_policy()
                .with_account_affinity(gateway_core::account::AccountAffinity::Preferred),
            AccountAttemptContext::new(
                BTreeSet::new(),
                None,
                Some(ProviderAccountStateOwner::new(
                    ProviderKind::new("openai").unwrap(),
                    root_account.clone(),
                )),
            )
            .with_account_scope(contract_account_scope()),
            None,
            CancellationToken::new(),
        )
    };
    let parent_task = tokio::spawn(async move {
        let mut completed = false;
        while let Some(event) = parent.next().await {
            let event = event.expect("parent remains successful on its original account");
            completed |= event
                .canonical_facts()
                .iter()
                .any(|event| matches!(event, GatewayEvent::Completed(_)));
        }
        assert!(completed, "parent completion must be observed");
    });
    timeout(Duration::from_secs(5), parent_started)
        .await
        .expect("parent start timeout")
        .expect("parent started");

    store.set_enabled(&root_account, false).await.unwrap();
    create_account(&store, "acct_subagent_b").await;
    store.set_scheduling(
        "acct_subagent_b",
        None,
        AccountWeight::new(100).expect("weight"),
    );
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!("{created}{CAPTURE_COMPLETED_SSE}"),
            "text/event-stream",
        ))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        Arc::clone(&affinity),
        server.uri(),
        Arc::clone(&leases),
    );
    let child = provider
        .execute(
            planned_request("openai", operation("child-one")),
            child_context("req_child_inherit"),
        )
        .await
        .expect("initial child selection");
    assert_eq!(
        child.metadata().provider_account_id().as_str(),
        "acct_subagent_b",
        "a disabled owner is replaced at admission"
    );
    drop(child);

    // A 的运行中请求继续，后续子线程可用 B；A 迟到完成不能恢复旧绑定。
    leases
        .busy_accounts
        .lock()
        .expect("busy accounts")
        .insert(root_account.clone());
    for thread in ["child-one", "cold-child"] {
        let mut child = provider
            .execute(
                planned_request("openai", operation(thread)),
                child_context("req_child_busy"),
            )
            .await
            .expect("child busy fallback");
        assert_eq!(
            child.metadata().provider_account_id().as_str(),
            "acct_subagent_b"
        );
        let mut completed = false;
        while let Some(event) = child.next().await {
            let event = event.expect("child completes on B");
            completed |= event
                .canonical_facts()
                .iter()
                .any(|event| matches!(event, GatewayEvent::Completed(_)));
        }
        assert!(completed, "child completion must be observed");
    }
    assert!(
        !parent_task.is_finished(),
        "child failover must not interrupt the active parent"
    );
    release_parent
        .send(())
        .expect("release parent after child success");
    timeout(Duration::from_secs(5), parent_task)
        .await
        .expect("parent completion timeout")
        .expect("parent task");
    parent_server.await.expect("parent server");
    leases.busy_accounts.lock().expect("busy accounts").clear();

    for (thread, expected) in [
        ("parent-session", "acct_subagent_b"),
        ("child-one", "acct_subagent_b"),
        ("cold-child", "acct_subagent_b"),
        ("new-sibling", "acct_subagent_b"),
    ] {
        let stream = provider
            .execute(
                planned_request("openai", operation(thread)),
                child_context("req_after_parent_completion"),
            )
            .await
            .expect("selection after parent completion");
        assert_eq!(
            stream.metadata().provider_account_id().as_str(),
            expected,
            "thread {thread}"
        );
        drop(stream);
    }
    assert_eq!(
        affinity.binding_count(),
        4,
        "one shared root binding and three successful Guardian parent records"
    );
    let requests = server.received_requests().await.expect("child requests");
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert!(captured_header_values(&request, "x-codex-turn-state").is_empty());
        assert_eq!(
            captured_request_body(&request).get("input"),
            Some(&json!([{"role":"user", "content":"keep the complete transcript"}]))
        );
        assert_eq!(
            request
                .headers
                .get("chatgpt-account-id")
                .and_then(|header| header.to_str().ok()),
            Some("chatgpt-acct_subagent_b")
        );
    }
    server.verify().await;
}

#[tokio::test]
async fn failed_preferred_child_does_not_undo_the_binding_already_migrated_at_admission() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_subagent_a").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let leases = Arc::new(TestLeaseCoordinator::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .respond_with(
            ResponseTemplate::new(500).set_body_json(json!({"error":{"message":"upstream busy"}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        Arc::clone(&affinity),
        server.uri(),
        Arc::clone(&leases),
    );
    for thread in [None, Some("child")] {
        let stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(generate_with_session_context("root", thread, None)),
                ),
                soft_context("req_seed_child_failure", CancellationToken::new()),
            )
            .await
            .expect("initial binding");
        assert_eq!(
            stream.metadata().provider_account_id().as_str(),
            "acct_subagent_a"
        );
        drop(stream);
    }
    create_account(&store, "acct_subagent_b").await;
    leases
        .busy_accounts
        .lock()
        .expect("busy accounts")
        .insert(ProviderAccountId::new("acct_subagent_a").expect("account ID"));
    store
        .set_enabled(&ProviderAccountId::new("acct_subagent_a").unwrap(), false)
        .await
        .unwrap();
    let search = Operation::Search(StandaloneSearchRequest::from_raw_json(
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(br#"{"id":"root","thread_id":"child","commands":{}}"#),
        )
        .expect("search payload"),
    ));
    let mut child = provider
        .execute(
            planned_provider_endpoint_request("openai", search),
            soft_context("req_failed_child", CancellationToken::new()),
        )
        .await
        .expect("child fallback selection");
    assert_eq!(
        child.metadata().provider_account_id().as_str(),
        "acct_subagent_b"
    );
    let error = loop {
        match child.next().await {
            Some(Err(error)) => break error,
            Some(Ok(_)) => {}
            None => panic!("expected upstream failure"),
        }
    };
    assert_eq!(error.upstream_status(), Some(500));
    drop(child);
    leases.busy_accounts.lock().expect("busy accounts").clear();
    for thread in [None, Some("child")] {
        let stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(generate_with_session_context("root", thread, None)),
                ),
                context("req_after_child_failure", CancellationToken::new()),
            )
            .await
            .expect("binding after failure");
        assert_eq!(
            stream.metadata().provider_account_id().as_str(),
            "acct_subagent_b",
            "completion or failure must not restore the old binding"
        );
        drop(stream);
    }
    assert_eq!(affinity.binding_count(), 1);
    server.verify().await;
}

#[tokio::test]
async fn restored_conversation_does_not_create_a_content_account_binding() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_local_affinity").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
            ]),
        )
        .expect("OpenAI payload"),
    )
    .with_provider_session_state(
        ProviderSessionState::new(
            "openai",
            Map::from_iter([
                ("account_id".to_owned(), json!("acct_local_affinity")),
                (
                    "conversation_id".to_owned(),
                    json!("lc_UppercaseBase64ConversationId"),
                ),
                ("continuation_scope".to_owned(), json!("replay_required")),
                ("transcript".to_owned(), json!([])),
            ]),
        )
        .expect("provider session state"),
    );

    let stream = provider_with_affinity(&store, Arc::clone(&affinity))
        .execute(
            planned_request("openai", Operation::Generate(generation)),
            context("req_local_affinity", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    drop(stream);

    let keys = affinity.lookup_keys();
    assert!(keys.is_empty());
    assert_eq!(affinity.binding_count(), 0);
}

#[tokio::test]
async fn completed_response_persists_session_affinity_before_stream_consumer_stops_polling() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_completed_affinity").await;
    let affinity = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_affinity\",\"model\":\"gpt-5.4\",\"service_tier\":\"default\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_affinity\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
                )),
        )
        .mount(&server)
        .await;
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("prompt_cache_key".to_owned(), json!("affinity-key")),
                ("service_tier".to_owned(), json!("priority")),
            ]),
        )
        .expect("OpenAI payload")
        .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))])),
    );
    let mut stream =
        provider_with_affinity_and_base_url(&store, Arc::clone(&affinity), server.uri())
            .execute(
                planned_request("openai", Operation::Generate(generation)),
                context("req_completed_affinity", CancellationToken::new()),
            )
            .await
            .expect("prepare provider stream");

    let mut observed_service_tier = None;
    let mut upstream_service_tier = None;
    while let Some(event) = stream.next().await {
        let event = event.expect("provider event");
        if let Some(observation) = event.response_observation() {
            if let Some(service_tier) = observation.service_tier() {
                observed_service_tier = Some(service_tier.to_owned());
            }
            upstream_service_tier = observation
                .provider_metadata()
                .and_then(|metadata| serde_json::from_str::<Value>(metadata.as_json()).ok())
                .and_then(|metadata| {
                    metadata
                        .get("upstreamServiceTier")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .or(upstream_service_tier);
        }
        if event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)))
        {
            break;
        }
    }
    drop(stream);

    assert_eq!(affinity.binding_count(), 1);
    assert_eq!(observed_service_tier.as_deref(), Some("priority"));
    assert_eq!(upstream_service_tier.as_deref(), Some("default"));
}

#[tokio::test]
async fn response_failed_before_semantic_output_is_atomic_and_persists_quota_lock() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_atomic_failure";
    create_account(&store, account_id).await;
    let (base_url, release, _first_chunk_sent, server) = paused_chunked_sse_server(
        concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_atomic_failure\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\"}}\n\n",
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"status_code\":429,\"retry_after_seconds\":17,\"response\":{\"id\":\"resp_atomic_failure\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"atomic upstream failure\"}}}\n\n"
        )
        .to_owned(),
        String::new(),
    )
    .await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_atomic_failure", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut visible_before_error = 0;
    let mut failure = loop {
        match stream.next().await {
            Some(Ok(event)) => visible_before_error += usize::from(event.has_client_event()),
            Some(Err(error)) => break error,
            None => panic!("response.failed must produce a typed failure"),
        }
    };

    assert_eq!(visible_before_error, 0);
    assert_eq!(failure.kind(), ProviderErrorKind::RateLimited);
    assert_eq!(failure.send_state(), UpstreamSendState::Sent);
    assert_eq!(failure.upstream_status(), Some(429));
    assert!(failure.replay_is_safe());
    assert_eq!(
        failure
            .raw_upstream_error()
            .expect("raw response.failed data")
            .as_str(),
        r#"{"type":"response.failed","status_code":429,"retry_after_seconds":17,"response":{"id":"resp_atomic_failure","status":"failed","error":{"code":"rate_limit_exceeded","message":"atomic upstream failure"}}}"#
    );
    let events = failure.take_atomic_client_events();
    assert_eq!(
        events
            .iter()
            .filter_map(|event| event.wire_event()?.event_type())
            .collect::<Vec<_>>(),
        vec!["response.created", "response.failed"]
    );
    let account = store.account(account_id).expect("rate-limited account");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.quota().access(), QuotaAccessState::Unknown);
    let _ = release.send(());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn official_usage_limit_failure_persists_fact_without_fabricating_usage() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_usage_limit_request_path";
    let reset_at = 1_900_000_000;
    create_account(&store, account_id).await;
    store.enable_quota_credits(account_id);
    let account = store.account(account_id).expect("created account");
    let observed_at = SystemTime::now();
    store
        .compare_and_swap_quota(QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            quota: OpaqueProviderData::new(
                json!({
                    "rate_limit": {
                        "allowed": true,
                        "limit_reached": false,
                        "primary_window": {"used_percent": 99, "reset_at": reset_at},
                        "secondary_window": {"used_percent": 0}
                    }
                })
                .as_object()
                .expect("stale quota object")
                .clone(),
            ),
            observed_at,
            state: QuotaState::allowed(observed_at),
        })
        .await
        .expect("seed stale passive quota");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .and(header("authorization", format!("Bearer at-{account_id}")))
        // 失败后的补查只更新观察时间，即使响应满足恢复条件，
        // 也不能覆盖本次推理刚确认的耗尽；恢复由独立的主动刷新判断。
        .respond_with(
            ResponseTemplate::new(200)
                // 验证后台 usage 同步不能把原始的额度错误响应拖到查询完成之后。
                .set_delay(Duration::from_millis(750))
                .set_body_json(json!({
                    "rate_limit": {
                        "allowed": true,
                        "limit_reached": false,
                        "primary_window": {"used_percent": 0, "reset_at": reset_at + 18_000},
                        "secondary_window": {"used_percent": 0}
                    }
                })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({
            "error": {
                "type": "usage_limit_reached",
                "message": "usage limit reached",
                "resets_at": reset_at
            }
        })))
        .mount(&server)
        .await;

    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_usage_limit_confirm", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let failure = timeout(Duration::from_millis(300), async {
        loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("usage-limit failure must surface a typed failure"),
            }
        }
    })
    .await
    .expect("usage refresh must not block the original quota failure");

    assert_eq!(failure.kind(), ProviderErrorKind::QuotaExhausted);
    let account = store.account(account_id).expect("usage-limit account");
    assert_eq!(account.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(
        account.quota().evidence(),
        Some(QuotaEvidence::UsageLimitReached)
    );
    let projected = store
        .get_quotas(&[account.id().clone()])
        .await
        .expect("read immediate quota projection")
        .into_iter()
        .next()
        .expect("confirmed quota observation");
    let projected_observed_at = projected.observed_at;
    let projected = Value::Object(projected.quota.into_inner());
    assert_eq!(
        projected
            .pointer("/rate_limit/primary_window/used_percent")
            .and_then(Value::as_u64),
        Some(99)
    );
    assert_eq!(
        projected
            .pointer("/rate_limit/secondary_window/used_percent")
            .and_then(Value::as_u64),
        Some(0),
        "request failure must not rewrite the raw display document"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let requests = server.received_requests().await.expect("received requests");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.url.path() == "/api/codex/usage")
            .count(),
        0,
        "usage refresh must wait for the upstream quota settlement delay"
    );

    timeout(Duration::from_secs(5), async {
        loop {
            let observations = store
                .get_quotas(&[account.id().clone()])
                .await
                .expect("quota observations");
            if observations
                .first()
                .is_some_and(|observation| observation.observed_at > projected_observed_at)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("background usage refresh must complete");
    let observation = store
        .get_quotas(&[account.id().clone()])
        .await
        .expect("read refreshed quota")
        .into_iter()
        .next()
        .expect("authoritative quota projection");
    assert!(observation.observed_at > projected_observed_at);
    let quota = Value::Object(observation.quota.into_inner());
    assert_eq!(
        quota
            .pointer("/rate_limit/primary_window/used_percent")
            .and_then(Value::as_u64),
        Some(99)
    );
    assert_eq!(
        quota
            .pointer("/rate_limit/primary_window/reset_at")
            .and_then(Value::as_i64),
        Some(reset_at)
    );
    assert_eq!(
        quota
            .pointer("/rate_limit/secondary_window/used_percent")
            .and_then(Value::as_u64),
        Some(0),
        "a blocked refresh must preserve the raw quota document"
    );
    let requests = server.received_requests().await.expect("received requests");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.url.path() == "/api/codex/usage")
            .count(),
        1
    );
    assert_eq!(
        store
            .account(account_id)
            .expect("account after stale full usage refresh")
            .quota()
            .access(),
        QuotaAccessState::Exhausted,
        "a failure follow-up must preserve access even when the reset recovery condition is met"
    );
}

#[tokio::test]
async fn capacity_http_and_websocket_opening_rejections_use_bounded_business_retry() {
    for use_websocket in [false, true] {
        for status in [400, 429, 503] {
            let store = Arc::new(MemoryAccountStore::default());
            let account_id = "acct_provider_contract";
            create_account(&store, account_id).await;
            let server = MockServer::start().await;
            let body = json!({"error": {
                "code": if status == 503 { Some("server_is_overloaded") } else { None },
                "type": "server_error",
                "message": "Selected model is at capacity. Please try a different model.",
                "extension": {"preserved": true}
            }});
            Mock::given(method(if use_websocket { "GET" } else { "POST" }))
                .and(path("/codex/responses"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("retry-after", "129600")
                        .set_body_json(body.clone()),
                )
                .expect(1)
                .mount(&server)
                .await;
            let operation = if use_websocket {
                generate_operation()
            } else {
                http_generate_operation()
            };
            let mut stream = provider_with_base_url(&store, server.uri())
                .execute(
                    planned_request("openai", operation),
                    context("req_capacity", CancellationToken::new()),
                )
                .await
                .expect("prepare stream");
            let error = loop {
                match stream.next().await {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => break error,
                    None => panic!("expected capacity rejection"),
                }
            };
            assert_eq!(error.kind(), ProviderErrorKind::UpstreamCapacityUnavailable);
            assert_eq!(error.diagnostic().unwrap().as_str(), "上游模型容量不足");
            assert_eq!(error.upstream_status(), Some(status));
            assert!(error.replay_is_safe());
            assert!(
                matches!(error.pre_delivery_retry(), Some(PreDeliveryRetry::SameAccountTransientRetry {
                initial_delay, max_delay, jitter, policy: gateway_core::error::TransientRetryPolicy::RetryThenRotateAccount, on_limit: gateway_core::error::RetryAfterLimitPolicy::UseOverloadAction
            }) if initial_delay == Duration::from_millis(500) && max_delay == Duration::from_secs(8) && jitter.is_zero())
            );
            assert!(provider_openai::openai_failure_affects_account_score(
                &error
            ));
            assert_eq!(
                serde_json::from_str::<Value>(
                    error.raw_upstream_error().expect("original error").as_str()
                )
                .expect("JSON"),
                body
            );
            let response = error
                .client_visible_upstream_response()
                .expect("client response");
            assert_eq!(response.status(), status);
            assert_eq!(response.body().as_ref(), body.to_string().as_bytes());
            let account = store.account(account_id).expect("account");
            assert_eq!(account.quota().access(), QuotaAccessState::Unknown);
            assert_eq!(account.credential_state(), CredentialState::Ready);
        }
    }
}

#[tokio::test]
async fn websocket_usage_limit_rejection_preserves_quota_state_for_account_rotation() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_provider_contract";
    create_account(&store, account_id).await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "129600")
            .set_body_json(json!({"error": {"type": "usage_limit_reached", "message": "limit reached", "resets_at": 1_900_000_000}})))
        .expect(1).mount(&server).await;
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", generate_operation()),
            context("req_ws_quota", CancellationToken::new()),
        )
        .await
        .expect("prepare stream");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("expected quota rejection"),
        }
    };
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.replay_is_safe());
    assert_eq!(error.pre_delivery_retry(), None);
    assert_eq!(error.retry_after(), Some(Duration::from_secs(129_600)));
    assert_eq!(error.kind(), ProviderErrorKind::QuotaExhausted);
    assert_eq!(
        store.account(account_id).expect("account").quota().access(),
        QuotaAccessState::Exhausted
    );
}

#[tokio::test]
async fn capacity_stream_rejection_only_retries_before_semantic_output_on_both_transports() {
    for use_websocket in [false, true] {
        for semantic_output in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            let mut events = vec![
                json!({"type": "response.created", "response": {"id": "resp_capacity", "model": "gpt-5.4"}}),
            ];
            if semantic_output {
                events.push(json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": "hello"}));
            }
            let original = json!({"type": "response.failed", "response": {"id": "resp_capacity", "error": {"code": "server_is_overloaded", "message": "Selected model is at capacity. Please try a different model."}}});
            events.push(original.clone());
            let (base_url, _http_server, websocket_server) = if use_websocket {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
                let base_url = format!("http://{}", listener.local_addr().expect("address"));
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.expect("accept WebSocket");
                    let mut websocket = accept_codex_test_websocket(socket).await;
                    websocket.next().await.expect("request").expect("frame");
                    for event in events {
                        websocket
                            .send(Message::Text(event.to_string().into()))
                            .await
                            .expect("response");
                    }
                });
                (base_url, None, Some(server))
            } else {
                let server = MockServer::start().await;
                let frames = events
                    .iter()
                    .map(|event| {
                        format!(
                            "event: {}\ndata: {event}\n\n",
                            event["type"].as_str().expect("type")
                        )
                    })
                    .collect::<String>();
                Mock::given(method("POST"))
                    .and(path("/codex/responses"))
                    .respond_with(
                        ResponseTemplate::new(200).set_body_raw(frames, "text/event-stream"),
                    )
                    .expect(1)
                    .mount(&server)
                    .await;
                (server.uri(), Some(server), None)
            };
            let operation = if use_websocket {
                generate_operation()
            } else {
                http_generate_operation()
            };
            // Each fixture owns its runtime and must not reuse another test's HTTP client.
            let mut profile = wire_profile().snapshot();
            profile.raw_user_agent =
                Some(format!("capacity-stream-contract/{}", uuid::Uuid::new_v4()));
            let provider = provider_and_quota_with_profile(
                &store,
                Arc::new(MemorySessionAffinity::default()),
                base_url,
                Arc::new(TestLeaseCoordinator::default()),
                u32::try_from(DEFAULT_STREAM_MAX_RETRIES).unwrap(),
                CodexWireProfileState::new(profile),
            )
            .0;
            let mut stream = provider
                .execute(
                    planned_request("openai", operation),
                    context("req_capacity_stream", CancellationToken::new()),
                )
                .await
                .expect("prepare stream");
            let mut client_events = Vec::new();
            let mut error = loop {
                match stream.next().await {
                    Some(Ok(event)) => {
                        if event.has_client_event() {
                            client_events.push(event);
                        }
                    }
                    Some(Err(error)) => break error,
                    None => panic!("expected capacity failure"),
                }
            };
            assert_eq!(
                error.kind(),
                ProviderErrorKind::UpstreamCapacityUnavailable,
                "use_websocket={use_websocket}, semantic_output={semantic_output}: {error:?}"
            );
            assert_eq!(
                error.replay_is_safe(),
                !semantic_output,
                "use_websocket={use_websocket}, semantic_output={semantic_output}, client_events={client_events:?}: {error:?}"
            );
            assert_eq!(error.pre_delivery_retry().is_some(), !semantic_output);
            assert!(provider_openai::openai_failure_affects_account_score(
                &error
            ));
            assert_eq!(
                serde_json::from_str::<Value>(
                    error.raw_upstream_error().expect("raw error").as_str()
                )
                .expect("JSON"),
                original
            );
            if !semantic_output {
                assert!(
                    client_events
                        .iter()
                        .all(|event| event.is_replayable_prelude())
                );
            }
            client_events.extend(error.take_atomic_client_events());
            let wire = client_events
                .last()
                .and_then(|event| event.wire_event())
                .expect("failure wire");
            assert_eq!(wire.data(), &original);
            if let Some(server) = websocket_server {
                server.await.expect("server");
            }
        }
    }
}

#[tokio::test]
async fn ordinary_request_forwards_created_and_preserves_later_failure_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_first_event_latency").await;
    let (base_url, release, _first_chunk_sent, server) = paused_chunked_sse_server(
        concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_first_event\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\"}}\n\n"
        )
        .to_owned(),
        concat!(
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"status_code\":429,\"response\":{\"id\":\"resp_first_event\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"later failure\"}}}\n\n"
        )
        .to_owned(),
    )
    .await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_first_event_latency", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");

    let exposed = timeout(
        Duration::from_secs(1),
        precommit::next_client_event(&mut stream),
    )
    .await
    .expect("created must arrive before the error is released");
    assert!(exposed.is_replayable_prelude());
    assert_eq!(
        exposed.wire_event().unwrap().event_type(),
        Some("response.created")
    );

    release.send(()).expect("release second upstream chunk");
    let mut failure = loop {
        let next = timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("later failure must arrive after release")
            .expect("provider stream must return typed failure");
        match next {
            Ok(event) => assert!(
                !event.has_client_event(),
                "failure attempt leaked downstream"
            ),
            Err(error) => break error,
        }
    };

    assert!(failure.replay_is_safe());
    assert_eq!(
        failure
            .take_atomic_client_events()
            .iter()
            .filter_map(|event| event.wire_event()?.event_type())
            .collect::<Vec<_>>(),
        vec!["response.failed"]
    );
    server.await.expect("chunked SSE server");
}

#[tokio::test]
async fn ordinary_request_releases_structural_events_without_a_grace_wait() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_bounded_replay_grace").await;
    let (base_url, release, _first_chunk_sent, server) = paused_chunked_sse_server(
        concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_bounded_grace\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\"}}\n\n"
        )
        .to_owned(),
        String::new(),
    )
    .await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_bounded_replay_grace", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");

    let first_event = timeout(Duration::from_secs(1), async {
        loop {
            let event = stream
                .next()
                .await
                .expect("provider stream must stay open")
                .expect("provider event");
            if event.has_client_event() {
                return event;
            }
        }
    })
    .await
    .expect("response.created must be released without waiting for a grace period");

    assert_eq!(
        first_event.wire_event().and_then(|wire| wire.event_type()),
        Some("response.created")
    );
    release.send(()).expect("finish upstream response");
    while let Some(event) = stream.next().await {
        event.expect("clean upstream EOF");
    }
    server.await.expect("chunked SSE server");
}

#[tokio::test]
async fn continuation_forwards_created_before_semantic_output() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_continuation_prefetch").await;
    let (base_url, release, _first_chunk_sent, server) = paused_chunked_sse_server(
        concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_continuation\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\"}}\n\n"
        )
        .to_owned(),
        concat!(
            "event: response.content_part.added\n",
            "data: {\"type\":\"response.content_part.added\",\"output_index\":0,\"content_index\":0,\"part\":{\"type\":\"output_text\"}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"hello\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_continuation\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
        )
        .to_owned(),
    )
    .await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_continuation_prefetch", CancellationToken::new())
                .with_continuation_attempt(ContinuationAttempt::Native),
        )
        .await
        .expect("prepare provider stream");

    let first_event = timeout(
        Duration::from_secs(1),
        precommit::next_client_event(&mut stream),
    )
    .await
    .expect("continuation prelude must not wait for content");
    assert!(first_event.is_replayable_prelude());
    assert_eq!(
        first_event.wire_event().unwrap().event_type(),
        Some("response.created")
    );
    release.send(()).expect("release semantic output chunk");
    let content = timeout(
        Duration::from_secs(1),
        precommit::next_client_event(&mut stream),
    )
    .await
    .unwrap();
    assert_eq!(
        content.wire_event().unwrap().event_type(),
        Some("response.content_part.added")
    );
    assert!(!content.is_replayable_prelude());
    while let Some(event) = stream.next().await {
        event.expect("continuation response must complete");
    }
    server.await.expect("chunked SSE server");
}

#[tokio::test]
async fn bare_response_failed_should_remain_an_atomic_replay_safe_failure() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_bare_atomic_failure").await;
    let (base_url, release, _first_chunk_sent, server) = paused_chunked_sse_server(
        concat!(
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"status_code\":429,\"response\":{\"id\":\"resp_bare_failure\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"bare failure\"}}}\n\n"
        )
        .to_owned(),
        String::new(),
    )
    .await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_bare_atomic_failure", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut visible_before_error = 0;
    let mut failure = loop {
        match stream.next().await {
            Some(Ok(event)) => visible_before_error += usize::from(event.has_client_event()),
            Some(Err(error)) => break error,
            None => panic!("bare response.failed must produce a typed failure"),
        }
    };

    assert_eq!(visible_before_error, 0);
    assert!(failure.replay_is_safe());
    let events = failure.take_atomic_client_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].wire_event().and_then(|wire| wire.event_type()),
        Some("response.failed")
    );
    assert!(events[0]
        .canonical_facts()
        .iter()
        .any(|event| matches!(event, GatewayEvent::Started(meta) if meta.response_id() == "resp_bare_failure")));
    let _ = release.send(());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn same_account_previous_response_not_found_should_remain_client_visible() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_client_history").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "event: response.failed\n",
                    "data: {\"type\":\"response.failed\",\"status_code\":400,\"response\":{\"id\":\"resp_history_missing\",\"status\":\"failed\",\"error\":{\"code\":\"previous_response_not_found\",\"message\":\"Previous response was not found. Retrying the full request.\"}}}\n\n"
                )),
        )
        .expect(1)
        .mount(&server)
        .await;
    let payload = ProtocolPayload::json_object(
        "openai",
        Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            (
                "input".to_owned(),
                json!([{"role": "user", "content": "delta"}]),
            ),
            (
                "previous_response_id".to_owned(),
                json!("missing-previous-response"),
            ),
        ]),
    )
    .expect("OpenAI payload")
    .with_context(Map::from_iter([("use_websocket".to_owned(), json!(false))]));
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request(
                "openai",
                Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
            ),
            context_with_state_owner("req_history_missing", "acct_client_history"),
        )
        .await
        .expect("prepare missing-history stream");
    let mut failure = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("previous_response_not_found must produce a typed failure"),
        }
    };

    assert_eq!(
        failure.kind(),
        ProviderErrorKind::ContinuationRecoveryRequired
    );
    assert_eq!(
        failure.continuation_failure(),
        Some(ContinuationFailure::HistoryUnavailable)
    );
    assert!(!failure.replay_is_safe());
    assert_eq!(
        failure
            .upstream_code()
            .map(gateway_core::error::OpaqueUpstreamValue::as_str),
        Some("previous_response_not_found")
    );
    let events = failure.take_atomic_client_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].wire_event().and_then(|wire| wire.event_type()),
        Some("response.failed")
    );
}

#[tokio::test]
async fn exact_websocket_busy_then_replay_scope_relaxation_is_rejected_before_send() {
    const ACCOUNT_ID: &str = "acct_websocket_busy_replay";
    const CONVERSATION_ID: &str = "conversation-websocket-busy-replay";
    const CLIENT_PREVIOUS_RESPONSE_ID: &str = "client-resp-busy-seed";
    const UPSTREAM_PREVIOUS_RESPONSE_ID: &str = "resp_busy_seed";

    fn operation(
        previous_response_id: Option<&str>,
        session_state: ProviderSessionState,
    ) -> Operation {
        let mut body = Map::from_iter([
            ("model".to_owned(), json!("gpt-5.4")),
            ("input".to_owned(), json!("hello")),
        ]);
        if let Some(previous_response_id) = previous_response_id {
            body.insert(
                "previous_response_id".to_owned(),
                json!(previous_response_id),
            );
        }
        Operation::Generate(
            GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", body).expect("OpenAI payload"),
            )
            .with_provider_session_state(session_state),
        )
    }

    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT_ID).await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream listener");
    let base_url = format!(
        "http://{}",
        listener.local_addr().expect("listener address")
    );
    let (release_busy_sender, release_busy_receiver) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept WebSocket");
        let mut websocket = accept_codex_test_websocket(stream).await;

        let seed = websocket
            .next()
            .await
            .expect("seed request")
            .expect("valid seed request");
        let Message::Text(seed) = seed else {
            panic!("seed request must be text");
        };
        let seed: Value = serde_json::from_str(&seed).expect("seed request JSON");
        assert_eq!(seed.get("previous_response_id"), None);
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": UPSTREAM_PREVIOUS_RESPONSE_ID,
                        "model": "gpt-5.4",
                        "status": "completed",
                        "output": [],
                        "usage": {
                            "input_tokens": 1,
                            "output_tokens": 1,
                            "total_tokens": 2
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("complete seed request");

        let busy = websocket
            .next()
            .await
            .expect("busy continuation request")
            .expect("valid busy continuation request");
        let Message::Text(busy) = busy else {
            panic!("busy continuation request must be text");
        };
        let busy: Value = serde_json::from_str(&busy).expect("busy continuation JSON");
        assert_eq!(
            busy.get("previous_response_id").and_then(Value::as_str),
            Some(UPSTREAM_PREVIOUS_RESPONSE_ID)
        );
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.output_text.delta",
                    "delta": "the exact WebSocket is busy"
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send busy stream output");

        release_busy_receiver.await.expect("release busy stream");
        websocket
            .send(Message::Text(
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_busy_finished",
                        "model": "gpt-5.4",
                        "status": "completed",
                        "output": [],
                        "usage": {
                            "input_tokens": 1,
                            "output_tokens": 1,
                            "total_tokens": 2
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("complete busy stream");
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "connection-local replay must not open another upstream connection"
        );
    });
    let provider = provider_with_base_url(&store, base_url);
    let initial_session_state = ProviderSessionState::new(
        "openai",
        Map::from_iter([
            ("account_id".to_owned(), json!(ACCOUNT_ID)),
            ("conversation_id".to_owned(), json!(CONVERSATION_ID)),
            ("continuation_scope".to_owned(), json!("connection_local")),
        ]),
    )
    .expect("initial provider session state");

    let mut seed = provider
        .execute(
            planned_request("openai", operation(None, initial_session_state)),
            context("req_ws_busy_seed", CancellationToken::new()),
        )
        .await
        .expect("prepare seed stream");
    let mut session_state = None;
    while let Some(event) = seed.next().await {
        let event = event.expect("seed event");
        if let Some(update) = event.session_update() {
            session_state = Some(update.clone());
        }
    }
    let session_state = session_state.expect("seed session update");
    assert_eq!(
        session_state
            .payload()
            .get("continuation_scope")
            .and_then(Value::as_str),
        Some("connection_local")
    );

    let continuation = operation(Some(CLIENT_PREVIOUS_RESPONSE_ID), session_state);
    let mut busy = provider
        .execute(
            planned_request("openai", continuation.clone()),
            pinned_continuation_context(
                "req_ws_busy_owner",
                ACCOUNT_ID,
                CLIENT_PREVIOUS_RESPONSE_ID,
                UPSTREAM_PREVIOUS_RESPONSE_ID,
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
        .expect("prepare busy continuation stream");
    loop {
        let event = busy
            .next()
            .await
            .expect("busy stream event")
            .expect("valid busy stream event");
        if event.has_client_event() {
            break;
        }
    }

    let mut exact = provider
        .execute(
            planned_request("openai", continuation.clone()),
            pinned_continuation_context(
                "req_ws_busy_exact",
                ACCOUNT_ID,
                CLIENT_PREVIOUS_RESPONSE_ID,
                UPSTREAM_PREVIOUS_RESPONSE_ID,
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
        .expect("prepare competing exact continuation");
    let exact_error = loop {
        match exact.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("competing exact continuation must fail while its socket is busy"),
        }
    };
    assert_eq!(
        exact_error.kind(),
        ProviderErrorKind::ContinuationRecoveryRequired
    );
    assert_eq!(
        exact_error.continuation_failure(),
        Some(ContinuationFailure::Busy)
    );
    assert_eq!(
        exact_error.continuation_recovery_disposition(),
        Some(ContinuationRecoveryDisposition::ClientReplayRequired)
    );

    for (request_id, attempt_index, attempt) in [
        (
            "req_ws_busy_replay_owner",
            2,
            ContinuationAttempt::ReplayOwner,
        ),
        ("req_ws_busy_replay_any", 3, ContinuationAttempt::ReplayAny),
    ] {
        let result = provider
            .execute(
                planned_request("openai", continuation.clone()),
                pinned_continuation_context(
                    request_id,
                    ACCOUNT_ID,
                    CLIENT_PREVIOUS_RESPONSE_ID,
                    UPSTREAM_PREVIOUS_RESPONSE_ID,
                    attempt_index,
                    attempt,
                ),
            )
            .await;
        let Err(replay_error) = result else {
            panic!("connection-local scope relaxation must fail before stream creation");
        };
        let detail = replay_error
            .client_visible_upstream_error()
            .expect("client-visible replay error");

        assert_eq!(
            (
                replay_error.kind(),
                replay_error.send_state(),
                replay_error.continuation_failure(),
                replay_error.continuation_recovery_disposition(),
                detail.code(),
                detail.error_type(),
                detail.message(),
            ),
            (
                ProviderErrorKind::ContinuationRecoveryRequired,
                UpstreamSendState::NotSent,
                Some(ContinuationFailure::HistoryUnavailable),
                Some(ContinuationRecoveryDisposition::ClientReplayRequired),
                Some("previous_response_not_found"),
                Some("invalid_request_error"),
                "Previous response was not found. Retrying the full request.",
            )
        );
    }

    release_busy_sender.send(()).expect("release busy stream");
    while busy
        .next()
        .await
        .transpose()
        .expect("busy stream event")
        .is_some()
    {}
    server.await.expect("upstream server");
}

#[tokio::test]
async fn continuation_prefetch_over_128_kib_should_commit_wire_without_protocol_failure() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_prefetch_limit").await;
    let padding = "x".repeat(128 * 1024);
    let body = format!(
        "event: response.created\ndata: {}\n\n",
        json!({
            "type": "response.created",
            "response": {
                "id": "resp_prefetch_limit",
                "model": "gpt-5.4",
                "status": "in_progress",
                "padding": padding,
            }
        })
    );
    assert!(body.len() > 128 * 1024);
    let (base_url, release, _first_chunk_sent, server) =
        paused_chunked_sse_server(body, String::new()).await;
    let mut stream = provider_with_base_url(&store, base_url)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_prefetch_limit", CancellationToken::new())
                .with_continuation_attempt(ContinuationAttempt::Native),
        )
        .await
        .expect("prepare provider stream");
    let visible = loop {
        let event = timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("prefetch threshold must release buffered wire")
            .expect("provider stream remains open")
            .expect("threshold cannot create a protocol failure");
        if event.has_client_event() {
            break event;
        }
    };

    assert_eq!(
        visible.wire_event().and_then(|wire| wire.event_type()),
        Some("response.created")
    );
    release.send(()).expect("finish upstream response");
    while let Some(event) = stream.next().await {
        event.expect("clean upstream EOF cannot become a protocol failure");
    }
    server.await.expect("chunked SSE server");
}

#[tokio::test]
async fn response_failed_after_semantic_output_is_exposed_and_not_replay_safe() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_semantic_failure").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_semantic_failure\",\"model\":\"gpt-5.4\",\"status\":\"in_progress\"}}\n\n",
                    "event: response.content_part.added\n",
                    "data: {\"type\":\"response.content_part.added\",\"output_index\":0,\"content_index\":0,\"part\":{\"type\":\"output_text\"}}\n\n",
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"hello\"}\n\n",
                    "event: response.failed\n",
                    "data: {\"type\":\"response.failed\",\"status_code\":429,\"response\":{\"id\":\"resp_semantic_failure\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"failure after output\"}}}\n\n"
                )),
        )
        .mount(&server)
        .await;
    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_semantic_failure", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut wire_types = Vec::new();
    let failure = loop {
        match stream.next().await {
            Some(Ok(event)) => {
                if let Some(event_type) = event.wire_event().and_then(|wire| wire.event_type()) {
                    wire_types.push(event_type.to_owned());
                }
            }
            Some(Err(error)) => break error,
            None => panic!("response.failed must produce a typed failure"),
        }
    };

    assert_eq!(
        wire_types,
        vec![
            "response.created",
            "response.content_part.added",
            "response.output_text.delta",
            "response.failed"
        ]
    );
    assert!(!failure.replay_is_safe());
    assert!(!failure.has_atomic_client_events());
}

#[tokio::test]
async fn disabled_account_diagnostic_success_uses_upstream_without_mutating_health() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_disabled_diagnostic";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("test account");
    store
        .apply_quota_access(QuotaAccessChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, SystemTime::now(), None),
        })
        .await
        .expect("seed quota-exhausted state");
    store
        .set_enabled(account.id(), false)
        .await
        .expect("disable test account");

    let affinity = Arc::new(MemorySessionAffinity::default());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .insert_header("x-codex-active-limit", "codex")
                .insert_header("x-codex-primary-used-percent", "100")
                .insert_header("x-codex-primary-window-minutes", "300")
                .insert_header("x-codex-primary-reset-at", "1900000000")
                .insert_header("x-codex-limit-reached", "true")
                .set_body_string(concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_disabled_diagnostic\",\"model\":\"gpt-5.4\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_disabled_diagnostic\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
                )),
        )
        .mount(&server)
        .await;

    let mut stream =
        provider_with_affinity_and_base_url(&store, Arc::clone(&affinity), server.uri())
            .execute(
                planned_request("openai", http_generate_operation()),
                diagnostic_context("req_disabled_diagnostic", account_id),
            )
            .await
            .expect("disabled diagnostic should prepare a fixed-account stream");
    let mut completed = false;
    while let Some(event) = stream.next().await {
        let event = event.expect("disabled diagnostic upstream response");
        completed |= event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)));
    }

    assert!(completed);
    let account = store
        .account(account_id)
        .expect("disabled test account after test");
    assert!(!account.enabled());
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.quota().access(), QuotaAccessState::Exhausted);
    assert!(!store.has_quota(account_id));
    assert_eq!(affinity.binding_count(), 0);
}

#[tokio::test]
async fn disabled_account_diagnostic_failure_uses_upstream_without_mutating_health() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_disabled_diagnostic_failure";
    create_account_with_enabled(&store, account_id, false).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header("content-type", "application/json")
                .set_body_string(
                    r#"{"error":{"code":"invalid_api_key","message":"credential rejected"}}"#,
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let (provider, _) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).expect("default retry budget fits u32"),
    );
    let mut stream = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            diagnostic_context("req_disabled_diagnostic_failure", account_id),
        )
        .await
        .expect("disabled diagnostic should prepare a fixed-account stream");
    let mut failed = false;
    while let Some(event) = stream.next().await {
        if event.is_err() {
            failed = true;
        }
    }
    assert!(failed, "diagnostic failure should reach the caller");

    let account = store
        .account(account_id)
        .expect("disabled test account after failure");
    assert!(!account.enabled());
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.last_error_reason(), None);
    assert_eq!(account.last_error_message(), None);
    assert!(!store.has_quota(account_id));
}

#[tokio::test]
async fn diagnostic_quota_failures_do_not_schedule_authoritative_usage_refresh() {
    for (diagnostic, code, status, evidence) in [
        (
            true,
            "insufficient_quota",
            402,
            QuotaEvidence::PaymentRequired,
        ),
        (
            true,
            "usage_limit_reached",
            429,
            QuotaEvidence::UsageLimitReached,
        ),
        (
            false,
            "insufficient_quota",
            402,
            QuotaEvidence::PaymentRequired,
        ),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = "acct_provider_contract";
        create_account(&store, account_id).await;
        // 开启点数后，普通失败可补查；诊断失败仍须不产生后台任务。
        store.enable_quota_credits(account_id);
        let account = store.account(account_id).expect("account");
        let observed_at = SystemTime::now() - Duration::from_secs(1);
        let raw_quota = json!({
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": {"used_percent": 99, "reset_at": 1_900_000_000}
            }
        });
        store
            .compare_and_swap_quota(QuotaObservation {
                merge_base: None,
                quota_pause: Default::default(),
                plan_type: None,
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                quota: OpaqueProviderData::new(raw_quota.as_object().expect("quota").clone()),
                observed_at,
                state: QuotaState::allowed(observed_at),
            })
            .await
            .expect("seed display baseline");
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(ResponseTemplate::new(status).set_body_json(json!({
                "error": {"code": code, "type": code, "message": "quota fixture"}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .and(header("authorization", format!("Bearer at-{account_id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "rate_limit": {
                    "allowed": true,
                    "limit_reached": false,
                    "primary_window": {"used_percent": 0, "reset_at": 1_900_018_000}
                }
            })))
            .expect(u64::from(!diagnostic))
            .mount(&server)
            .await;
        let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
            &store,
            Arc::new(MemorySessionAffinity::default()),
            server.uri(),
            Arc::new(TestLeaseCoordinator::default()),
            0,
        );
        quota
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        let attempt = if diagnostic {
            diagnostic_context("req_diagnostic_quota_refresh", account_id)
        } else {
            context("req_ordinary_quota_refresh", CancellationToken::new())
        };
        let mut stream = provider
            .execute(
                planned_request("openai", http_generate_operation()),
                attempt,
            )
            .await
            .expect("prepare quota failure");
        let failures = timeout(Duration::from_secs(5), async {
            let mut failures = Vec::new();
            while let Some(event) = stream.next().await {
                if let Err(error) = event {
                    failures.push(error);
                }
            }
            failures
        })
        .await
        .expect("quota failure must finish independently of usage refresh");
        assert_eq!(failures.len(), 1, "diagnostic={diagnostic}, code={code}");
        assert_eq!(failures[0].kind(), ProviderErrorKind::QuotaExhausted);
        assert_eq!(failures[0].upstream_status(), Some(status));
        let rejected = store.account(account_id).expect("rejected account");
        assert_eq!(rejected.quota().access(), QuotaAccessState::Exhausted);
        assert_eq!(rejected.quota().evidence(), Some(evidence));
        let failure_observed_at = quota
            .read_account(account.id())
            .await
            .expect("read rejected quota")
            .expect("display baseline")
            .observed_at();
        drop(stream);
        drop(provider);
        if diagnostic {
            // A scheduled follow-up owns an Arc even during its settlement delay.
            // Reclaiming the service fences future work, not just current HTTP count.
            assert!(
                Arc::try_unwrap(quota).is_ok(),
                "diagnostic {code} must leave no background quota-refresh owner"
            );
        } else {
            let pending_refresh = Arc::downgrade(&quota);
            drop(quota);
            timeout(Duration::from_secs(8), async {
                while pending_refresh.strong_count() != 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("ordinary failure refresh must finish and release its service");
        }
        let observation = store
            .get_quotas(std::slice::from_ref(account.id()))
            .await
            .expect("settled quota")
            .pop()
            .expect("stored observation");
        if diagnostic {
            assert_eq!(observation.observed_at, failure_observed_at);
        } else {
            assert!(observation.observed_at > failure_observed_at);
        }
        assert_eq!(observation.state.access(), QuotaAccessState::Exhausted);
        assert_eq!(Value::Object(observation.quota.into_inner()), raw_quota);
        let requests = server.received_requests().await.expect("settled requests");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == "/api/codex/usage")
                .count(),
            usize::from(!diagnostic),
            "checked after the quota-refresh ownership fence"
        );
        server.verify().await;
    }
}

#[tokio::test]
async fn quota_limited_account_diagnostic_uses_upstream() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_quota_limited_diagnostic";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("test account");
    let raw_quota = json!({
        "rate_limit": {
            "allowed": false,
            "limit_reached": true,
            "primary_window": {"used_percent": 100, "reset_at": 1_900_000_000}
        }
    });
    let observed_at = SystemTime::now();
    store
        .compare_and_swap_quota(QuotaObservation {
            merge_base: None,
            quota_pause: Default::default(),
            plan_type: None,
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            quota: OpaqueProviderData::new(
                raw_quota
                    .as_object()
                    .expect("quota snapshot object")
                    .clone(),
            ),
            observed_at,
            state: QuotaState::exhausted(QuotaEvidence::ProviderDenied, observed_at, None),
        })
        .await
        .expect("seed quota-limited snapshot");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_quota_limited_diagnostic\",\"model\":\"gpt-5.4\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_quota_limited_diagnostic\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
                )),
        )
        .expect(1)
        .mount(&server)
        .await;
    let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        server.uri(),
        Arc::new(TestLeaseCoordinator::default()),
        u32::try_from(DEFAULT_STREAM_MAX_RETRIES).expect("default retry budget fits u32"),
    );
    quota
        .prepare_scheduling(std::slice::from_ref(&account))
        .await;

    let mut stream = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            diagnostic_context("req_quota_limited_diagnostic", account_id),
        )
        .await
        .expect("quota-limited diagnostic should prepare a fixed-account stream");
    let mut completed = false;
    while let Some(event) = stream.next().await {
        let event = event.expect("quota-limited diagnostic upstream response");
        completed |= event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)));
    }

    assert!(completed);
    let requests = server
        .received_requests()
        .await
        .expect("captured quota-limited diagnostic request");
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn late_success_cannot_clear_credential_failure_observed_after_request_started() {
    use gateway_core::account::AccountStateChange;

    for diagnostic in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = "acct_provider_contract";
        create_account(&store, account_id).await;
        let before = store.account(account_id).expect("account");
        let (base_url, release, started, server) = paused_chunked_sse_server(
            concat!(
                "event: response.created\n",
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\"}}\n\n"
            ).to_owned(),
            CAPTURE_COMPLETED_SSE.to_owned(),
        ).await;
        let provider = provider_with_base_url(&store, base_url);
        let attempt = if diagnostic {
            diagnostic_context("req_late_success", account_id)
        } else {
            context("req_late_success", CancellationToken::new())
        };
        let completion = tokio::spawn(async move {
            let mut stream = provider
                .execute(
                    planned_request("openai", http_generate_operation()),
                    attempt,
                )
                .await
                .expect("prepare request");
            let mut completed = false;
            while let Some(event) = stream.next().await {
                completed |= event
                    .expect("old request still succeeds")
                    .canonical_facts()
                    .iter()
                    .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
            }
            assert!(completed);
        });
        timeout(Duration::from_secs(5), started)
            .await
            .unwrap()
            .unwrap();
        store
            .apply_state_change(AccountStateChange {
                account_id: before.id().clone(),
                expected_revision: before.revision(),
                credential_state: CredentialState::Expired,
                observed_at: SystemTime::now(),
                error_reason: Some(AccountErrorReason::CredentialExpired),
                message: Some("token_revoked".to_owned()),
            })
            .await
            .expect("record a concurrent credential rejection");
        let expired = store.account(account_id).expect("expired account");
        release.send(()).expect("release old successful response");
        timeout(Duration::from_secs(5), completion)
            .await
            .unwrap()
            .unwrap();
        server.await.unwrap();
        assert_eq!(
            store.account(account_id).unwrap(),
            expired,
            "diagnostic={diagnostic}: a late success must not suppress automatic relogin"
        );

        // A new probe issued after the rejection is valid recovery evidence.
        let probe_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(
                    format!("event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\"}}}}\n\n{CAPTURE_COMPLETED_SSE}"),
                    "text/event-stream",
                ),
            )
            .expect(1)
            .mount(&probe_server)
            .await;
        let mut probe = provider_with_base_url(&store, probe_server.uri())
            .execute(
                planned_request("openai", http_generate_operation()),
                diagnostic_context("req_fresh_recovery", account_id),
            )
            .await
            .expect("prepare fresh recovery probe");
        let mut completed = false;
        while let Some(event) = probe.next().await {
            completed |= event
                .expect("fresh recovery succeeds")
                .canonical_facts()
                .iter()
                .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
        }
        assert!(completed);
        let recovered = store.account(account_id).unwrap();
        assert_eq!(recovered.credential_state(), CredentialState::Ready);
        assert_eq!(recovered.last_error_reason(), None);
        assert_eq!(recovered.last_error_message(), None);
        assert_eq!(recovered.revision(), before.revision());
        assert_eq!(recovered.enabled(), before.enabled());
    }
}

#[tokio::test]
async fn successful_response_with_full_subscription_blocks_subsequent_requests() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_success_exhausted";
    create_account(&store, account_id).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .insert_header("x-codex-active-limit", "premium")
                .insert_header("x-codex-primary-used-percent", "100")
                .insert_header("x-codex-primary-window-minutes", "300")
                .insert_header("x-codex-primary-reset-at", "1900000000")
                .insert_header("x-codex-limit-reached", "true")
                .set_body_string(concat!(
                    "event: response.created\n",
                    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_success_exhausted\",\"model\":\"gpt-5.4\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_success_exhausted\",\"model\":\"gpt-5.4\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
                )),
        )
        .mount(&server)
        .await;

    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_success_exhausted", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut completed = false;
    while let Some(event) = stream.next().await {
        let event = event.expect("successful upstream response");
        completed |= event
            .canonical_facts()
            .iter()
            .any(|event| matches!(event, GatewayEvent::Completed(_)));
    }

    assert!(completed);
    assert_eq!(
        store
            .account(account_id)
            .expect("account after successful response")
            .quota()
            .access(),
        QuotaAccessState::Exhausted
    );
    assert!(store.has_quota(account_id));
}

#[tokio::test]
async fn successful_http_sse_rate_limit_event_persists_structured_exhaustion() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_http_sse_exhausted";
    create_account(&store, account_id).await;
    let reset_at = 1_900_000_000_u64;
    let rate_limit_event = json!({
        "type": "codex.rate_limits",
        "credits": {"has_credits": true, "unlimited": false},
        "rate_limits": {
            "allowed": false,
            "limit_reached": true,
            "primary": {
                "used_percent": 42,
                "window_minutes": 300,
                "reset_at": reset_at,
            },
        },
    });
    let completed_event = json!({
        "type": "response.completed",
        "response": {
            "id": "resp_http_sse_exhausted",
            "model": "gpt-5.4",
            "status": "completed",
            "output": [],
            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2},
        },
    });
    let body = format!(
        "event: codex.rate_limits\ndata: {rate_limit_event}\n\nevent: response.completed\ndata: {completed_event}\n\n"
    );
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let mut stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_http_sse_exhausted", CancellationToken::new()),
        )
        .await
        .expect("prepare provider stream");
    let mut completed = false;
    let mut response_metadata = None;
    while let Some(event) = stream.next().await {
        let event = event.expect("successful upstream response");
        if let Some(metadata) = event
            .response_observation()
            .and_then(|o| o.provider_metadata())
        {
            response_metadata = Some(serde_json::from_str::<Value>(metadata.as_json()).unwrap());
        }
        completed |= event
            .wire_event()
            .is_some_and(|wire| wire.event_type() == Some("response.completed"));
    }

    assert!(completed);
    assert_eq!(response_metadata.unwrap()["quotaCreditsUsed"], true);
    assert!(store.has_quota(account_id));
    let account = store
        .account(account_id)
        .expect("account after HTTP SSE response");
    assert_eq!(account.credential_state(), CredentialState::Ready);
    assert_eq!(account.quota().access(), QuotaAccessState::Exhausted);
}

#[test]
fn endpoint_observation_should_read_models_without_rewriting_or_requiring_a_catalog() {
    let store = Arc::new(MemoryAccountStore::default());
    let provider = provider(&store);
    let client_key = ClientApiKeyId::new("key_endpoint_model").expect("client key");
    for model in [
        json!("gpt-image-future"),
        json!("gpt-5.6-sol"),
        json!(null),
        json!(42),
        json!(""),
    ] {
        let body = serde_json::to_vec(&json!({"model":model,"future":9007199254740993_u64}))
            .expect("body");
        let payload =
            RawJsonPayload::new("openai", Bytes::copy_from_slice(&body)).expect("payload");
        let operations = [
            Operation::GenerateImage(ImageRequest::from_raw_json(
                ImageRequestKind::Generation,
                payload.clone(),
            )),
            Operation::GenerateImage(ImageRequest::from_raw_json(
                ImageRequestKind::Edit,
                payload.clone(),
            )),
            Operation::Search(StandaloneSearchRequest::from_raw_json(payload)),
        ];
        for operation in operations {
            let observation = provider.request_observation(&operation, &client_key);
            assert_eq!(
                observation
                    .requested_model
                    .as_ref()
                    .map(PublicModelId::as_str),
                model.as_str().filter(|model| !model.is_empty()),
            );
            let payload = match &operation {
                Operation::GenerateImage(request) => request.payload(),
                Operation::Search(request) => request.payload(),
                _ => unreachable!(),
            };
            assert_eq!(payload.body().as_ref(), body.as_slice());
        }
    }
}

#[test]
fn request_observation_ignores_future_session_state_without_rewriting_the_protocol_body() {
    let store = Arc::new(MemoryAccountStore::default());
    let generation = GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-test")),
                ("previous_response_id".to_owned(), json!("resp_opaque")),
            ]),
        )
        .expect("OpenAI payload"),
    )
    .with_provider_session_state(
        ProviderSessionState::new(
            "openai",
            Map::from_iter([("future_session_shape".to_owned(), json!([1, 2, 3]))]),
        )
        .expect("provider session state"),
    );
    let operation = Operation::Generate(generation);

    let client_key_id = ClientApiKeyId::new("key_openai_observation").expect("client key");
    let _observation = provider(&store).request_observation(&operation, &client_key_id);

    let Operation::Generate(generation) = &operation else {
        panic!("operation should remain a generate request");
    };
    assert_eq!(
        generation
            .protocol_payload()
            .body()
            .get("previous_response_id"),
        Some(&json!("resp_opaque"))
    );
}

#[tokio::test]
async fn provider_compiles_catalog_presentation_for_codex_models() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_presentation").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_raw(OFFICIAL_FIXTURE.to_vec(), "application/json"),
        )
        .mount(&server)
        .await;
    let provider = provider_with_loaded_catalog(&store, server.uri()).await;

    let capabilities = provider
        .query_model_capabilities()
        .await
        .expect("capabilities");

    assert_eq!(capabilities.len(), 1);
    assert_eq!(capabilities[0].upstream_model().as_str(), "gpt-5.4");
    let presentation = capabilities[0]
        .presentation()
        .expect("Codex model presentation");
    assert_eq!(presentation.display_name(), Some("GPT-5.4"));
    assert_eq!(
        presentation.description(),
        Some("Frontier agentic coding model.")
    );
    assert_eq!(presentation.supported_reasoning_efforts(), ["low", "high"]);
    assert_eq!(presentation.default_reasoning_effort(), Some("low"));
    assert_eq!(presentation.context_window_tokens(), Some(272_000));
    assert_eq!(presentation.max_context_window_tokens(), Some(272_000));
    assert!(presentation.image_input());
    assert!(presentation.agent_tools());
    assert!(presentation.parallel_tool_calls());
    assert!(presentation.search_tool());
    assert!(presentation.image_detail_original());
    assert!(presentation.verbosity());
    assert!(!presentation.hidden());
    assert_eq!(
        presentation.service_tiers(),
        [gateway_core::routing::ModelServiceTier::new(
            "priority",
            "Fast",
            "Priority processing."
        )]
    );

    let scope = FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new("acct_presentation").expect("account"),
            RuntimeAccount::new(
                ProviderKind::new("openai").expect("provider"),
                BTreeSet::new(),
            ),
        )]))),
        ClientRoutingScope::all_accounts(),
    );
    let native = provider
        .query_client_model_catalog(
            &ClientApiKeyId::new("key_catalog").unwrap(),
            &scope,
            "codex",
            "0.154.0",
        )
        .await
        .expect("native catalog")
        .expect("supported");
    let original: Value = serde_json::from_slice(OFFICIAL_FIXTURE).expect("fixture");
    let document: Value =
        serde_json::from_slice(native[0].content.native().expect("native model").body())
            .expect("document");
    assert_eq!(document, original["models"][0]);
    assert!(
        server
            .received_requests()
            .await
            .expect("requests")
            .iter()
            .all(|request| request.url.query() != Some("client_version=0.154.0"))
    );
}

#[tokio::test]
async fn provider_preserves_independent_catalog_context_windows() {
    for (context_window, max_context_window) in [
        (Some(272_000), Some(872_000)),
        (Some(272_000), None),
        (None, Some(872_000)),
        (None, None),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_context_windows").await;
        let server = MockServer::start().await;
        let mut model = json!({"slug": "gpt-5.6-terra", "display_name": "GPT-5.6-Terra"});
        if let Some(context_window) = context_window {
            model["context_window"] = json!(context_window);
        }
        if let Some(max_context_window) = max_context_window {
            model["max_context_window"] = json!(max_context_window);
        }
        Mock::given(method("GET"))
            .and(path("/codex/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"models": [model]})))
            .expect(1)
            .mount(&server)
            .await;
        let provider = provider_with_loaded_catalog(&store, server.uri()).await;

        let capabilities = provider
            .query_model_capabilities()
            .await
            .expect("catalog model capabilities");
        assert_eq!(capabilities.len(), 1);
        assert_eq!(capabilities[0].upstream_model().as_str(), "gpt-5.6-terra");
        let presentation = capabilities[0].presentation().expect("model presentation");

        assert_eq!(
            (
                presentation.context_window_tokens(),
                presentation.max_context_window_tokens(),
            ),
            (context_window, max_context_window),
        );
    }
}

#[tokio::test]
async fn provider_routes_catalog_model_when_supported_in_api_is_false() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_non_api_model").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_raw(
                    br#"{"models":[{"slug":"gpt-5.6-sol-wm","display_name":"GPT-5.6-Sol-WM","supported_in_api":false,"visibility":"hide"}]}"#,
                    "application/json",
                ),
        )
        .mount(&server)
        .await;
    let provider = provider_with_loaded_catalog(&store, server.uri()).await;

    let capabilities = provider
        .query_model_capabilities()
        .await
        .expect("catalog model capabilities");
    let model = capabilities.first().expect("catalog model");

    assert!(
        model
            .capabilities()
            .match_requirements(&CapabilityRequirements::new(OperationKind::Generate))
            .is_some()
    );
}

#[tokio::test]
async fn completed_websocket_response_resets_consecutive_failure_budget() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_websocket_close").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let mut active = None;
        for succeeds in [false, true, false, false, true] {
            if active.is_none() {
                let (stream, _) = listener.accept().await.expect("accept WS");
                active = Some(accept_codex_test_websocket(stream).await);
            }
            let ws = active.as_mut().expect("active connection");
            ws.next().await.expect("request").expect("valid frame");
            if succeeds {
                ws.send(Message::Text(json!({"type":"response.created","response":{"id":"resp_budget_reset","model":"gpt-5.4"}}).to_string().into())).await.expect("created response");
                ws.send(Message::Text(json!({"type":"response.completed","response":{"id":"resp_budget_reset","model":"gpt-5.4","status":"completed","output":[]}}).to_string().into())).await.expect("complete response");
            } else {
                ws.close(None).await.expect("close connection");
                active = None;
            }
        }
    });
    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 2);
    for (index, succeeds) in [false, true, false, false, true].into_iter().enumerate() {
        let operation = Operation::Generate(generate_with_persisted_session_context(
            "acct_websocket_close",
            "conversation-budget-reset",
            "budget-reset",
            "turn",
        ));
        let mut stream = provider
            .execute(
                planned_request("openai", operation),
                context(
                    &format!("req_reset_budget_{index}"),
                    CancellationToken::new(),
                ),
            )
            .await
            .expect("prepare request");
        assert_eq!(
            stream.metadata().transport().as_str(),
            "websocket",
            "request {index}"
        );
        let mut failed = false;
        let mut completed = false;
        while let Some(event) = stream.next().await {
            if let Ok(event) = &event {
                completed |= event
                    .canonical_facts()
                    .iter()
                    .any(|fact| matches!(fact, GatewayEvent::Completed(_)));
            }
            if event.is_err() {
                failed = true;
                break;
            }
        }
        assert_eq!(failed, !succeeds);
        assert_eq!(completed, succeeds);
    }
    server.await.expect("server");
}

#[tokio::test]
async fn connection_limit_rejection_requests_one_provider_retry_and_reconnects_in_pool() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_websocket_close").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        for first in [true, false] {
            let (stream, _) = listener.accept().await.expect("accept WS");
            if first {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let mut ws = accept_codex_test_websocket(stream).await;
            ws.next().await.expect("request").expect("valid frame");
            let event = if first {
                json!({"type":"error","status":400,"headers":{"x-request-id":"req-limit-retry"},"error":{"code":"websocket_connection_limit_reached","type":"invalid_request_error","message":"connection expired"}})
            } else {
                json!({"type":"response.completed","response":{"id":"resp_reconnected","model":"gpt-5.4","status":"completed","output":[]}})
            };
            if !first {
                ws.send(Message::Text(json!({"type":"response.created","response":{"id":"resp_reconnected","model":"gpt-5.4"}}).to_string().into())).await.expect("created response");
            }
            ws.send(Message::Text(event.to_string().into()))
                .await
                .expect("send response");
        }
    });
    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 1);
    let operation = || {
        Operation::Generate(websocket_fixture_request(
            generate_with_persisted_session_context(
                "acct_websocket_close",
                "conversation-rejected",
                "rejected",
                "turn",
            ),
        ))
    };
    let mut stream = provider
        .execute(
            planned_request("openai", operation()),
            context("req_rejected", CancellationToken::new()),
        )
        .await
        .expect("prepare request");
    let error = loop {
        match stream.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("expected rejection"),
        }
    };
    assert_eq!(error.send_state(), UpstreamSendState::Sent);
    assert!(error.replay_is_safe());
    assert!(
        matches!(error.pre_delivery_retry(), Some(PreDeliveryRetry::SameAccountTransportRetry { retry_index, .. }) if retry_index.get() == 1)
    );
    assert_eq!(error.upstream_status(), Some(400));
    assert_eq!(
        error.upstream_request_id().map(|id| id.as_str()),
        Some("req-limit-retry")
    );
    let visible = error
        .client_visible_upstream_error()
        .expect("original limit error");
    assert_eq!(visible.message(), "connection expired");
    assert_eq!(visible.error_type(), Some("invalid_request_error"));
    assert!(
        error
            .raw_upstream_error()
            .expect("original frame")
            .as_str()
            .contains("req-limit-retry")
    );
    drop(stream);
    let retry_context = context("req_rejected", CancellationToken::new()).with_transport(
        AttemptTransport::Retry(NonZeroU32::new(1).expect("retry index")),
    );
    let mut retry = provider
        .execute(planned_request("openai", operation()), retry_context)
        .await
        .expect("prepare retry");
    let mut pooled = false;
    while let Some(event) = retry.next().await {
        let event = event.expect("retry succeeds");
        pooled |= event.response_observation().is_some_and(|observation| {
            observation.websocket_pool() == Some(WebSocketPoolKind::New)
        });
    }
    assert!(pooled);
    server.await.expect("server");
}

#[tokio::test]
async fn error_body_read_failure_preserves_http_sse_response_facts_without_replay() {
    assert_error_body_read_failure(false).await;
}

#[tokio::test]
async fn error_body_read_failure_preserves_http_json_response_facts_without_replay() {
    assert_error_body_read_failure(true).await;
}

async fn assert_error_body_read_failure(image: bool) {
    for status in [401, 429, 503] {
        for chunked in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_provider_contract").await;
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
            let base_url = format!("http://{}", listener.local_addr().expect("address"));
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept HTTP");
                read_http_request(&mut stream).await;
                let framing = if chunked {
                    "transfer-encoding: chunked"
                } else {
                    "content-length: 4096"
                };
                stream
                    .write_all(format!(
                        "HTTP/1.1 {status} Error\r\n{framing}\r\ncontent-type: application/json\r\nx-request-id: req-body-truncated\r\nretry-after: 99\r\nconnection: close\r\n\r\n"
                    ).as_bytes())
                    .await
                    .expect("headers");
                if chunked {
                    stream.write_all(b"1000\r\n").await.expect("chunk size");
                }
                stream
                    .write_all(b"{\"error\":{\"message\":\"synthetic-private-body")
                    .await
                    .expect("partial body");
                stream.shutdown().await.expect("truncate response");
            });
            let provider = provider_with_base_url_and_retry_budget(&store, base_url, 0);
            let request = if image {
                let payload = RawJsonPayload::new(
                    "openai",
                    Bytes::from_static(br#"{"model":"gpt-image-2","prompt":"test"}"#),
                )
                .expect("image payload");
                planned_provider_endpoint_request(
                    "openai",
                    Operation::GenerateImage(ImageRequest::from_raw_json(
                        ImageRequestKind::Generation,
                        payload,
                    )),
                )
            } else {
                planned_request("openai", http_generate_operation())
            };
            let mut stream = provider
                .execute(
                    request,
                    context("req_body_read_failure", CancellationToken::new()),
                )
                .await
                .expect("prepare");
            let mut observation = None;
            let error = timeout(Duration::from_secs(5), async {
                loop {
                    match stream.next().await {
                        Some(Ok(event)) => {
                            if let Some(current) = event.response_observation() {
                                observation = Some(current.clone());
                            }
                        }
                        Some(Err(error)) => break error,
                        None => panic!("expected body read failure"),
                    }
                }
            })
            .await
            .expect("bounded body read");
            server.await.expect("server");
            assert_eq!(
                error.upstream_status(),
                Some(status),
                "image={image}, chunked={chunked}"
            );
            assert_eq!(
                error.upstream_request_id().map(|id| id.as_str()),
                Some("req-body-truncated")
            );
            assert_eq!(error.kind(), ProviderErrorKind::Transport);
            assert_eq!(error.send_state(), UpstreamSendState::Ambiguous);
            assert!(!error.replay_is_safe());
            assert!(error.pre_delivery_retry().is_none());
            assert!(error.retry_after().is_none());
            assert!(error.client_visible_upstream_response().is_none());
            assert!(error.raw_upstream_error().is_none());
            let diagnostic = error.diagnostic().expect("body read diagnostic");
            assert_eq!(diagnostic.stage(), Some("receive"));
            assert_eq!(diagnostic.code(), Some("body_read_failed"));
            assert!(!diagnostic.as_str().contains("synthetic-private"));
            let observation = observation.expect("known HTTP response facts");
            assert_eq!(observation.status_code(), Some(status));
            assert_eq!(
                observation.request_id().map(|id| id.as_str()),
                Some("req-body-truncated")
            );
        }
    }
}

#[tokio::test]
async fn websocket_failure_headers_override_opening_id_without_changing_raw_events() {
    for (headers, expected) in [
        (
            json!({"X-Request-Id": "req-current-error", "authorization": "synthetic-private-token"}),
            "req-current-error",
        ),
        (
            json!({"x-request-id": "", "x-oai-request-id": "é", "X-OpenAI-Request-ID": "req-openai", "x-ms-request-id": "req-ms"}),
            "req-openai",
        ),
        (
            json!({"x-openai-request-id": " ", "X-Ms-Request-Id": "req-ms"}),
            "req-ms",
        ),
        (json!({"x-ms-request-id": 123}), "123"),
    ] {
        assert_websocket_failure_headers(headers, Some(expected), false).await;
    }
}

#[tokio::test]
async fn websocket_failure_without_valid_headers_does_not_claim_opening_request_id() {
    for headers in [
        Value::Null,
        json!({}),
        json!({"x-request-id": " "}),
        json!({"x-request-id": ["invalid"], "x-oai-request-id": "\r\ninvalid"}),
        json!({"x-openai-request-id": {"invalid": true}, "x-ms-request-id": "é"}),
    ] {
        assert_websocket_failure_headers(headers, None, false).await;
    }
}

#[tokio::test]
async fn reused_websocket_response_failed_uses_current_request_id() {
    for name in ["X-Oai-Request-Id", "X-OpenAI-Request-ID", "X-Ms-Request-Id"] {
        assert_websocket_failure_headers(
            json!({"x-request-id": "", (name): "req-reused-error"}),
            Some("req-reused-error"),
            true,
        )
        .await;
    }
}

async fn assert_websocket_failure_headers(headers: Value, request_id: Option<&str>, reuse: bool) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    let upstream_error = json!({
        "code":"invalid_request","type":"invalid_request_error","message":"synthetic failure"
    });
    let raw = if reuse {
        json!({
            "type":"response.failed", "status_code":400, "headers":headers,
            "response":{"id":"resp-failed","status":"failed","error":upstream_error}
        })
    } else {
        json!({"type":"error", "status":400, "headers":headers, "error":upstream_error})
    }
    .to_string();
    let server_raw = raw.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept WS");
        let mut ws = crate::transport::accept_codex_test_websocket_with(stream, |_, response| {
            response
                .headers_mut()
                .insert("x-request-id", "req-opening".parse().expect("ID"));
        })
        .await;
        if reuse {
            ws.next()
                .await
                .expect("first request")
                .expect("valid frame");
            ws.send(Message::Text(
                json!({
                    "type":"response.created","response":{"id":"resp-initial","model":"gpt-5.4"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("created");
            ws.send(Message::Text(json!({
                "type":"response.completed","response":{"id":"resp-initial","model":"gpt-5.4","status":"completed","output":[]}
            }).to_string().into())).await.expect("completed");
        }
        ws.next().await.expect("request").expect("valid frame");
        ws.send(Message::Text(
            json!({
                "type":"response.metadata","headers":{"x-request-id":"req-metadata"}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("metadata");
        ws.send(Message::Text(server_raw.into()))
            .await
            .expect("error frame");
    });
    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 0);
    let operation = || {
        Operation::Generate(websocket_fixture_request(
            generate_with_persisted_session_context(
                "acct_provider_contract",
                "conversation-error-headers",
                "session-error-headers",
                "thread",
            ),
        ))
    };
    if reuse {
        let mut first = provider
            .execute(
                planned_request("openai", operation()),
                context("req_ws_initial", CancellationToken::new()),
            )
            .await
            .expect("prepare first request");
        timeout(Duration::from_secs(5), async {
            while let Some(event) = first.next().await {
                event.expect("successful first request");
            }
        })
        .await
        .expect("bounded first request");
    }
    let mut stream = provider
        .execute(
            planned_request("openai", operation()),
            context("req_ws_headers", CancellationToken::new()),
        )
        .await
        .expect("prepare");
    let mut observation = None;
    let mut delivered = Vec::new();
    let mut error = timeout(Duration::from_secs(5), async {
        loop {
            match stream.next().await {
                Some(Ok(event)) => {
                    if event.has_client_event() {
                        assert!(event.is_replayable_prelude());
                        delivered.push(event.clone());
                    }
                    if let Some(current) = event.response_observation() {
                        observation = Some(current.clone());
                    }
                }
                Some(Err(error)) => break error,
                None => panic!("expected error"),
            }
        }
    })
    .await
    .expect("bounded failure");
    server.await.expect("server");
    assert_eq!(
        error.upstream_request_id().map(|id| id.as_str()),
        request_id
    );
    let observation = observation.expect("failure observation");
    assert_eq!(observation.status_code(), Some(400));
    let metadata: Value = serde_json::from_str(
        observation
            .provider_metadata()
            .expect("provider facts")
            .as_json(),
    )
    .expect("metadata JSON");
    assert_eq!(metadata["websocketOpeningRequestId"], "req-opening");
    assert_eq!(observation.request_id().map(|id| id.as_str()), request_id);
    if reuse {
        assert_eq!(observation.websocket_pool(), Some(WebSocketPoolKind::Reuse));
    }
    assert_eq!(error.upstream_status(), Some(400));
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(error.send_state(), UpstreamSendState::Sent);
    assert!(!error.replay_is_safe());
    assert_eq!(error.raw_upstream_error().expect("raw error").as_str(), raw);
    assert_eq!(delivered.len(), 1);
    let mut events = delivered;
    events.extend(error.take_atomic_client_events());
    let event_type = if reuse { "response.failed" } else { "error" };
    assert_eq!(
        events
            .iter()
            .filter_map(|event| event.wire_event()?.event_type())
            .collect::<Vec<_>>(),
        vec!["response.metadata", event_type],
        "metadata is immediate and original failure is delivered once in order",
    );
    let wire = events
        .iter()
        .filter_map(|event| event.wire_event())
        .find(|wire| wire.event_type() == Some(event_type))
        .expect("raw frame");
    assert!(wire.raw_sse_frame().is_none());
    assert_eq!(wire.raw_websocket_message(), Some(raw.as_str()));
    let metadata = events[0].wire_event().expect("metadata frame");
    assert_eq!(
        metadata.raw_websocket_message(),
        Some(r#"{"type":"response.metadata","headers":{"x-request-id":"req-metadata"}}"#)
    );
}

#[tokio::test]
async fn connection_limit_payload_survives_exhausted_retry_budget() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base_url = format!("http://{}", listener.local_addr().expect("address"));
    let raw = r#"{ "type":"error", "status":400, "headers":{"x-request-id":"req-limit-final","retry-after":"600"}, "error":{"code":"websocket_connection_limit_reached","type":"invalid_request_error","message":"synthetic expired connection"}, "retry_after_seconds":99, "future":9007199254740993 }"#;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept WS");
        let mut ws = accept_codex_test_websocket(stream).await;
        ws.next().await.expect("request").expect("valid frame");
        ws.send(Message::Text(raw.into()))
            .await
            .expect("limit frame");
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "Provider reports recovery intent, never sends a hidden retry"
        );
    });
    let provider = provider_with_base_url_and_retry_budget(&store, base_url, 0);
    let operation =
        || Operation::Generate(generate_with_session_context("session-limit", None, None));
    let mut stream = provider
        .execute(
            planned_request("openai", operation()),
            context("req_limit_final", CancellationToken::new()),
        )
        .await
        .expect("prepare");
    let mut observation = None;
    let error = timeout(Duration::from_secs(5), async {
        loop {
            match stream.next().await {
                Some(Ok(event)) => {
                    assert!(!event.has_client_event(), "lifetime preflight stays atomic");
                    if let Some(current) = event.response_observation() {
                        observation = Some(current.clone());
                    }
                }
                Some(Err(error)) => break error,
                None => panic!("expected limit rejection"),
            }
        }
    })
    .await
    .expect("bounded rejection");
    server.await.expect("server");
    assert_eq!(error.kind(), ProviderErrorKind::RateLimited);
    assert_eq!(error.send_state(), UpstreamSendState::Sent);
    assert!(error.replay_is_safe());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountTransportFallback)
    ));
    assert!(
        error.retry_after().is_none(),
        "raw retry hint must not alter existing lifetime recovery policy"
    );
    assert_eq!(error.upstream_status(), Some(400));
    assert_eq!(
        error.upstream_request_id().map(|id| id.as_str()),
        Some("req-limit-final")
    );
    assert_eq!(error.raw_upstream_error().expect("raw frame").as_str(), raw);
    let visible = error
        .client_visible_upstream_error()
        .expect("original structured error");
    assert_eq!(visible.message(), "synthetic expired connection");
    assert_eq!(visible.error_type(), Some("invalid_request_error"));
    assert!(
        !error
            .diagnostic()
            .expect("safe diagnostic")
            .as_str()
            .contains("synthetic expired")
    );
    assert!(error.client_visible_upstream_response().is_none());
    let observation = observation.expect("failure observation");
    assert_eq!(observation.status_code(), Some(400));
    assert_eq!(
        observation.request_id().map(|id| id.as_str()),
        Some("req-limit-final")
    );
    drop(stream);
    tokio::time::pause();
    for expected in ["http_sse", "websocket"] {
        tokio::time::advance(Duration::from_mins(5)).await;
        let stream = provider
            .execute(
                planned_request("openai", operation()),
                context("req_limit_later", CancellationToken::new()),
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().transport().as_str(), expected);
    }
}

#[tokio::test]
async fn usage_limit_failure_recovers_with_credits_without_replaying_the_failed_request() {
    for enabled in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = "acct_provider_contract";
        create_account(&store, account_id).await;
        if enabled {
            store.enable_quota_credits(account_id);
        }
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "rate_limit": {
                    "allowed": false,
                    "limit_reached": true,
                    "primary_window": {"used_percent": 100, "reset_at": 1_900_000_000}
                },
                "credits": {"has_credits": true, "unlimited": false, "balance": "20"}
            })))
            .expect(if enabled { 1 } else { 0 })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({
            "error": {"type": "usage_limit_reached", "message": "usage limit reached", "resets_at": 1_900_000_000}
        })))
        .expect(1)
        .mount(&server)
        .await;
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", http_generate_operation()),
                context("req_usage_limit_credits", CancellationToken::new()),
            )
            .await
            .expect("provider stream");
        let failure = loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("quota failure must reach the caller"),
            }
        };
        assert_eq!(failure.kind(), ProviderErrorKind::QuotaExhausted);
        assert!(
            store
                .account(account_id)
                .expect("account")
                .quota()
                .is_exhausted()
        );

        if !enabled {
            tokio::time::sleep(Duration::from_millis(3100)).await;
            assert!(store.account(account_id).unwrap().quota().is_exhausted());
            assert!(stream.next().await.is_none());
            server.verify().await;
            continue;
        }
        timeout(Duration::from_secs(5), async {
            while store
                .account(account_id)
                .expect("account")
                .quota()
                .is_exhausted()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("credits restore access after background refresh");
        assert!(stream.next().await.is_none());
        let account = store.account(account_id).expect("recovered account");
        assert_eq!(account.quota().access(), QuotaAccessState::Allowed);
        assert_eq!(account.credential_state(), CredentialState::Ready);
        let quota = store.quota_json(account_id).expect("persisted credits");
        assert_eq!(quota.pointer("/credits/has_credits"), Some(&json!(true)));
        assert_eq!(
            quota.pointer("/rate_limits_by_limit_id/codex/primary_window/used_percent"),
            Some(&json!(100))
        );
        assert!(quota.get("_quota_recovery").is_none());
        server.verify().await;
    }
}

#[tokio::test]
async fn image_quota_headers_keep_the_codex_weekly_window_and_access_state() {
    for (kind, endpoint) in [
        (ImageRequestKind::Generation, "/codex/images/generations"),
        (ImageRequestKind::Edit, "/codex/images/edits"),
    ] {
        for (status, active) in [
            (200, "imagegen_premium"),
            (400, "imagegen_premium"),
            (200, "image_gen"),
            (400, "image_gen"),
            (200, "premium"),
            (400, "premium"),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            let account_id = "acct_provider_contract";
            create_account(&store, account_id).await;
            let account = store.account(account_id).expect("account");
            let server = MockServer::start().await;
            let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
                &store,
                Arc::new(MemorySessionAffinity::default()),
                server.uri(),
                Arc::new(TestLeaseCoordinator::default()),
                0,
            );
            let core_headers = [
                ("x-codex-active-limit", "codex"),
                ("x-codex-primary-used-percent", "95"),
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-reset-at", "1900604800"),
                ("x-codex-allowed", "true"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()));
            quota
                .synchronize_passive_headers(
                    &account,
                    &core_headers,
                    SystemTime::now(),
                    provider_openai::credential::QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .expect("initial weekly quota");
            let initial = quota.read_account(account.id()).await.unwrap().unwrap();
            let response = br#"{"data":[{"b64_json":"AAEC"}]}"#;
            let (used, minutes, reset) = if active == "premium" {
                ("97", "10080", "1900604800")
            } else {
                ("0", "1440", "1900000000")
            };
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("x-codex-active-limit", active)
                        .insert_header("x-codex-primary-used-percent", used)
                        .insert_header("x-codex-primary-window-minutes", minutes)
                        .insert_header("x-codex-primary-reset-at", reset)
                        .insert_header("x-codex-secondary-used-percent", "0")
                        .insert_header("x-codex-secondary-window-minutes", "0")
                        .insert_header("x-codex-secondary-reset-at", "")
                        .set_body_raw(response.as_slice(), "application/json"),
                )
                .expect(1)
                .mount(&server)
                .await;
            let payload = RawJsonPayload::new(
                "openai",
                Bytes::from_static(br#"{"model":"gpt-image-2.6-flare","prompt":"a tree"}"#),
            )
            .unwrap();
            let operation = Operation::GenerateImage(ImageRequest::from_raw_json(kind, payload));
            let mut stream = provider
                .execute(
                    planned_provider_endpoint_request("openai", operation),
                    context("req_image_quota", CancellationToken::new()),
                )
                .await
                .expect("image stream");
            let mut delivered = None;
            let mut rejected = false;
            while let Some(event) = stream.next().await {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => {
                        assert_eq!(status, 400);
                        assert_eq!(error.upstream_status(), Some(400));
                        rejected = true;
                        continue;
                    }
                };
                if let Some(body) = event.wire_event().and_then(|wire| wire.raw_json_body()) {
                    delivered = Some(body.clone());
                }
            }
            assert_eq!(rejected, status == 400);
            assert_eq!(
                delivered.as_deref(),
                (status == 200).then_some(response.as_slice())
            );

            let snapshot = quota.read_account(account.id()).await.unwrap().unwrap();
            let core = snapshot
                .windows()
                .iter()
                .find(|window| window.is_account_wide())
                .unwrap();
            if active == "premium" {
                // 次级头提供了 0% 但没有周期，不能把它当成第二个周窗口。
                let windows = snapshot.windows();
                assert!(windows.iter().all(|window| window.is_account_wide()));
                assert_eq!(
                    windows
                        .iter()
                        .filter(|window| window.window_seconds() == Some(604_800))
                        .count(),
                    1
                );
                assert_eq!(core.key(), initial.windows()[0].key());
                assert_eq!(core.window_seconds(), Some(604_800));
                assert_eq!(core.used_percent(), Some(97.0));
                server.verify().await;
                continue;
            }
            let image = snapshot
                .windows()
                .iter()
                .find(|window| window.source() == active)
                .unwrap();
            assert_eq!(core, &initial.windows()[0]);
            assert_eq!(image.window_seconds(), Some(86_400));
            assert_eq!(image.used_percent(), Some(0.0));
            assert!(!image.is_account_wide());
            assert_eq!(store.account(account_id).unwrap().quota(), initial.quota());

            quota
                .synchronize_passive_headers(
                    &account,
                    &core_headers,
                    SystemTime::now(),
                    provider_openai::credential::QuotaRefreshAuthority::ObserveAccess,
                )
                .await
                .expect("next Codex quota observation");
            let refreshed = quota.read_account(account.id()).await.unwrap().unwrap();
            assert_eq!(refreshed.windows(), snapshot.windows());
            server.verify().await;
        }
    }
}

#[tokio::test]
async fn general_quota_settings_filter_new_requests_until_every_window_recovers() {
    let store = Arc::new(MemoryAccountStore::default());
    let limited = "acct_provider_contract";
    let backup = "acct_scope_new";
    create_account(&store, limited).await;
    create_account(&store, backup).await;
    store.set_quota_settings(
        limited,
        serde_json::from_value(
            json!({"codex:18000s": {"limitPercent": 99, "warmup": null}, "codex:604800s": {"limitPercent": 95, "warmup": null}}),
        )
        .unwrap(),
    );
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(CAPTURE_COMPLETED_SSE),
        )
        .mount(&server)
        .await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    let (provider, quota) = provider_and_quota_with_affinity_and_base_url_and_leases(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        server.uri(),
        leases.clone(),
        0,
    );
    for (index, (short, weekly, blocked)) in
        [(99.0, 96.0, true), (0.0, 95.0, true), (98.99, 94.99, false)]
            .into_iter()
            .enumerate()
    {
        let account = store.account(limited).unwrap();
        let usage = Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "rate_limit": {"primary_window":{"limit_window_seconds":18000,"used_percent":short},"secondary_window":{"limit_window_seconds":604800,"used_percent":weekly}},
                "code_review_rate_limit":{"primary_window":{"limit_window_seconds":18000,"used_percent":100}}
            })))
            .mount_as_scoped(&server).await;
        quota.refresh_account(account.id()).await.unwrap();
        drop(usage);
        let request = planned_request("openai", http_generate_operation());
        let pinned = pinned_continuation_context(
            &format!("req_pin_{index}"),
            limited,
            "client-previous",
            "upstream-previous",
            1,
            ContinuationAttempt::Native,
        );
        let before = leases.requests.lock().unwrap().len();
        let result = provider.execute(request, pinned).await;
        if blocked {
            let Err(error) = result else {
                panic!("a paused owner cannot serve native continuation")
            };
            assert_eq!(error.send_state(), UpstreamSendState::NotSent);
            assert_eq!(leases.requests.lock().unwrap().len(), before);
            drop(
                provider
                    .execute(
                        planned_request("openai", http_generate_operation()),
                        context(&format!("req_fallback_{index}"), CancellationToken::new()),
                    )
                    .await
                    .unwrap(),
            );
            assert_eq!(
                leases
                    .requests
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .account_id()
                    .as_str(),
                backup
            );
        } else {
            drop(
                result.expect(
                    "recovered general quota can serve the owner despite a full named bucket",
                ),
            );
            assert_eq!(
                leases
                    .requests
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .account_id()
                    .as_str(),
                limited
            );
        }
    }
}

#[test]
fn request_observation_only_inherits_native_openai_session_configuration() {
    let store = Arc::new(MemoryAccountStore::default());
    let provider = provider(&store);
    let client = ClientApiKeyId::new("key_session_observation").unwrap();
    for (owner, effort, expected) in [
        ("openai", json!("high"), Some("high")),
        ("openai", json!(64), Some("64")),
        ("openai", json!(0), Some("0")),
        ("openai", json!(false), None),
        ("xai", json!("high"), None),
    ] {
        let state = ProviderSessionState::new(
            owner,
            json!({
                "account_id":"acct_observation", "conversation_id":"session",
                "reasoning_effort_override":effort, "continuation_scope":"persisted"
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap();
        let operation = Operation::Generate(
            GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object(
                    "openai",
                    json!({"previous_response_id":"resp_previous"})
                        .as_object()
                        .unwrap()
                        .clone(),
                )
                .unwrap(),
            )
            .with_provider_session_state(state),
        );
        assert_eq!(
            provider
                .request_observation(&operation, &client)
                .previous_reasoning_effort_override
                .as_deref(),
            expected
        );
    }
}

mod correlation;

#[tokio::test]
async fn bare_sse_error_without_status_preserves_request_and_capacity_classification() {
    for (detail, expected_kind) in [
        (
            json!({"type":"invalid_request_error","code":null,"param":"input",
                "message":"Response input messages must contain the word 'json' in some form to use 'text.format' of type 'json_object'."}),
            ProviderErrorKind::InvalidRequest,
        ),
        (
            json!({"type":"server_error","message":"An internal server error occurred."}),
            ProviderErrorKind::Unavailable,
        ),
        (
            json!({"type":"invalid_request_error","code":"server_is_overloaded","message":"overloaded"}),
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
    ] {
        let frame = json!({"type":"error","error":detail});
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                format!("event: error\ndata: {frame}\n\n"),
                "text/event-stream",
            ))
            .expect(1)
            .mount(&server)
            .await;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", http_generate_operation()),
                context("req_bare_sse_error", CancellationToken::new()),
            )
            .await
            .unwrap();
        let (mut events, mut error) = precommit::stream_failure(&mut stream).await;
        assert_eq!(error.kind(), expected_kind, "{frame}");
        assert_eq!(error.upstream_status(), None);
        if expected_kind == ProviderErrorKind::InvalidRequest {
            assert!(error.retry_is_prohibited());
            let visible = error.client_visible_upstream_error().unwrap();
            assert_eq!(visible.error_type(), Some("invalid_request_error"));
            assert_eq!(Some(visible.message()), frame["error"]["message"].as_str());
        }
        events.extend(error.take_atomic_client_events());
        assert_eq!(events.last().unwrap().wire_event().unwrap().data(), &frame);
    }
}

#[tokio::test]
async fn client_replay_rotation_without_session_identity_does_not_select_or_send() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let server = MockServer::start().await;
    for trigger in [
        ClientReplayTrigger::RetryAfterExceeded,
        ClientReplayTrigger::AccountQueueTimeout,
    ] {
        let error = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", generate_operation()),
                pinned_continuation_context(
                    "req_unbound_rotation",
                    "acct_provider_contract",
                    "client-previous",
                    "upstream-previous",
                    2,
                    ContinuationAttempt::RotateForClientReplay(trigger),
                ),
            )
            .await
            .err()
            .expect("client replay requires a session identity");
        assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

async fn exhaust_account_quota(store: &Arc<MemoryAccountStore>, account_id: &str) {
    let account = store.account(account_id).expect("test account");
    store
        .apply_quota_access(QuotaAccessChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            state: QuotaState::exhausted(QuotaEvidence::UsageLimitReached, SystemTime::now(), None),
        })
        .await
        .expect("exhaust account quota");
}

fn required_websocket_operation() -> Operation {
    let payload = ProtocolPayload::json_object(
        "openai",
        json!({"model":"gpt-5.4","input":"hello","store":false,"stream":true})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap()
    .with_context(Map::from_iter([
        ("use_websocket".to_owned(), json!(true)),
        (
            "downstream_websocket_connection_id".to_owned(),
            json!("test-connection"),
        ),
    ]));
    Operation::Generate(GenerateRequest::from_protocol_payload(payload))
}

#[tokio::test]
async fn websocket_transport_batches_keep_order_and_only_reload_the_winner() {
    use std::sync::atomic::Ordering;
    for wait in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let provider_kind = ProviderKind::new("openai").unwrap();
        let mut accounts = BTreeMap::new();
        for n in 0..129 {
            let id = format!("acct_batch_{n:03}");
            create_account(&store, &id).await;
            store.set_http_transport(&id);
            accounts.insert(
                ProviderAccountId::new(id).unwrap(),
                RuntimeAccount::new(provider_kind.clone(), BTreeSet::new()),
            );
        }
        // The fixture's live capacity map grants slots to this account. It
        // sorts after all HTTP-only accounts, in the second preflight batch.
        let winner = "acct_subagent_b";
        create_account(&store, winner).await;
        accounts.insert(
            ProviderAccountId::new(winner).unwrap(),
            RuntimeAccount::new(provider_kind, BTreeSet::new()),
        );
        let scope = Arc::new(FrozenAccountScope::new(
            Arc::new(RuntimeAccountDirectory::new(accounts)),
            ClientRoutingScope::all_accounts(),
        ));
        let server = MockServer::start().await;
        let provider = provider_with_base_url(&store, server.uri());
        let attempt = context_with_account_scope("req_batch_ws", CancellationToken::new(), scope)
            .with_request_tuning(gateway_core::routing::RequestTuning {
                account_busy_wait_enabled: wait,
                ..Default::default()
            });
        let before = store.credential_loads.load(Ordering::SeqCst);
        let stream = provider
            .execute(
                planned_request("openai", required_websocket_operation()),
                attempt,
            )
            .await
            .unwrap();
        assert_eq!(stream.metadata().provider_account_id().as_str(), winner);
        assert_eq!(*store.credential_batches.lock().unwrap(), [128, 2]);
        assert_eq!(store.credential_loads.load(Ordering::SeqCst) - before, 131);
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn websocket_batch_retries_a_prefix_change_before_a_later_store_failure() {
    use std::sync::atomic::Ordering;
    for wait in [false, true] {
        for prefix_changed in [false, true] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_subagent_a").await;
            create_account(&store, "acct_subagent_b").await;
            if prefix_changed {
                let changed = store.clone();
                *store.before_credential_load.lock().unwrap() = Some(Box::new(move || {
                    changed.set_quota_paused("acct_subagent_a", true);
                }));
            }
            *store.batch_error.lock().unwrap() =
                Some((1, gateway_core::error::StoreErrorKind::Unavailable));
            let server = MockServer::start().await;
            let provider = provider_with_base_url(&store, server.uri());
            let result = provider
                .execute(
                    planned_request("openai", required_websocket_operation()),
                    context("req_prefix", CancellationToken::new()).with_request_tuning(
                        gateway_core::routing::RequestTuning {
                            account_busy_wait_enabled: wait,
                            ..Default::default()
                        },
                    ),
                )
                .await;
            if prefix_changed {
                let stream = result.unwrap_or_else(|e| panic!("wait={wait}: {e:?}"));
                assert_eq!(
                    stream.metadata().provider_account_id().as_str(),
                    "acct_subagent_b"
                );
            } else {
                let error = result
                    .err()
                    .expect("an unchanged prefix cannot hide a store error");
                assert_eq!(
                    error.kind(),
                    ProviderErrorKind::ProviderInfrastructureUnavailable
                );
                assert_eq!(error.send_state(), UpstreamSendState::NotSent);
                assert_eq!(*store.credential_batches.lock().unwrap(), [2]);
                assert_eq!(store.credential_loads.load(Ordering::SeqCst), 1);
            }
            assert_eq!(store.credential_batches.lock().unwrap().first(), Some(&2));
            assert!(server.received_requests().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn websocket_batch_rechecks_remaining_accounts_after_disable_and_delete() {
    use futures::FutureExt;
    for wait in [false, true] {
        let store = Arc::new(MemoryAccountStore::default());
        let first = "acct_scope_same";
        let deleted = "acct_subagent_a";
        let winner = "acct_subagent_b";
        for id in [first, deleted, winner] {
            create_account(&store, id).await;
        }
        let changed = store.clone();
        *store.before_credential_load.lock().unwrap() = Some(Box::new(move || {
            changed
                .set_enabled(&ProviderAccountId::new(first).unwrap(), false)
                .now_or_never()
                .unwrap()
                .unwrap();
            changed
                .delete_account(&ProviderAccountId::new(deleted).unwrap())
                .now_or_never()
                .unwrap()
                .unwrap();
        }));
        let server = MockServer::start().await;
        let leases = Arc::new(TestLeaseCoordinator::default());
        let provider = provider_with_affinity_and_base_url_and_leases(
            &store,
            Arc::default(),
            server.uri(),
            leases.clone(),
        );
        let stream = provider
            .execute(
                planned_request("openai", required_websocket_operation()),
                context("req_deleted", CancellationToken::new()).with_request_tuning(
                    gateway_core::routing::RequestTuning {
                        account_busy_wait_enabled: wait,
                        ..Default::default()
                    },
                ),
            )
            .await
            .unwrap_or_else(|e| panic!("wait={wait}: {e:?}"));
        assert_eq!(stream.metadata().provider_account_id().as_str(), winner);
        assert_eq!(*store.credential_batches.lock().unwrap(), [3]);
        assert_eq!(leases.requests.lock().unwrap().len(), 1);
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn websocket_transport_snapshot_conflicts_retry_before_acquiring_a_lease() {
    use std::sync::atomic::Ordering;
    for wait in [false, true] {
        for (conflicts, after_acquire) in [(3, false), (4, false), (3, true)] {
            if after_acquire && !wait {
                continue;
            }
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_subagent_a").await;
            let server = MockServer::start().await;
            let leases = Arc::new(TestLeaseCoordinator::default());
            if after_acquire {
                let refreshed = store.clone();
                *leases.capacity.after_acquire.lock().unwrap() = Some(Box::new(move || {
                    refreshed.credential_conflicts.store(1, Ordering::SeqCst);
                }));
            }
            let provider = provider_with_affinity_and_base_url_and_leases(
                &store,
                Arc::default(),
                server.uri(),
                leases.clone(),
            );
            store
                .credential_conflicts
                .store(conflicts, Ordering::SeqCst);
            let result = provider
                .execute(
                    planned_request("openai", required_websocket_operation()),
                    context("req_ws_snapshot", CancellationToken::new()).with_request_tuning(
                        gateway_core::routing::RequestTuning {
                            account_busy_wait_enabled: wait,
                            ..Default::default()
                        },
                    ),
                )
                .await;
            if conflicts == 3 && !after_acquire {
                let stream = result.unwrap_or_else(|e| panic!("wait={wait}: {e:?}"));
                assert_eq!(
                    stream.metadata().provider_account_id().as_str(),
                    "acct_subagent_a"
                );
                assert_eq!(leases.requests.lock().unwrap().len(), 1);
            } else {
                let error = result
                    .err()
                    .expect("the fourth snapshot conflict must fail");
                assert_eq!(
                    error.kind(),
                    ProviderErrorKind::ProviderInfrastructureUnavailable
                );
                assert_eq!(error.send_state(), UpstreamSendState::NotSent);
                assert_eq!(
                    store.credential_loads.load(Ordering::SeqCst),
                    4 + usize::from(after_acquire)
                );
                assert_eq!(
                    leases.requests.lock().unwrap().len(),
                    usize::from(after_acquire)
                );
                assert!(
                    leases
                        .capacity
                        .signals
                        .lock()
                        .unwrap()
                        .values()
                        .all(|signal| signal.in_flight == 0)
                );
                assert!(server.received_requests().await.unwrap().is_empty());
            }
        }
    }
}

#[tokio::test]
async fn websocket_selection_distinguishes_http_only_accounts_from_exhausted_quota() {
    for wait in [false, true] {
        for (http_exhausted, compatible) in [
            (false, None),
            (false, Some(false)),
            (true, Some(false)),
            (false, Some(true)),
        ] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, "acct_subagent_a").await;
            store.set_http_transport("acct_subagent_a");
            if http_exhausted {
                exhaust_account_quota(&store, "acct_subagent_a").await;
            }
            if let Some(available) = compatible {
                create_account(&store, "acct_subagent_b").await;
                if !available {
                    exhaust_account_quota(&store, "acct_subagent_b").await;
                }
            }
            let server = MockServer::start().await;
            let leases = Arc::new(TestLeaseCoordinator::default());
            let provider = provider_with_affinity_and_base_url_and_leases(
                &store,
                Arc::default(),
                server.uri(),
                leases.clone(),
            );
            let result = provider
                .execute(
                    planned_request("openai", required_websocket_operation()),
                    context("req_http_ws_chain", CancellationToken::new()).with_request_tuning(
                        gateway_core::routing::RequestTuning {
                            account_busy_wait_enabled: wait,
                            ..Default::default()
                        },
                    ),
                )
                .await;
            if compatible == Some(true) {
                let stream = result.expect("compatible OAuth remains available");
                assert_eq!(
                    stream.metadata().provider_account_id().as_str(),
                    "acct_subagent_b"
                );
                continue;
            }
            let error = result
                .err()
                .expect("connection-local chains require WebSocket");
            if http_exhausted {
                assert_eq!(error.kind(), ProviderErrorKind::AccountPoolQuotaExhausted);
            } else {
                assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
                let gateway = gateway_core::error::GatewayError::from_provider(&error);
                assert_eq!(
                    gateway.client_error_code(),
                    Some("websocket_account_unavailable")
                );
                assert!(gateway.client_message().contains("HTTP/SSE"));
                assert_eq!(
                    gateway.client_message().contains("exhausted their quota"),
                    compatible == Some(false)
                );
            }
            assert_eq!(error.send_state(), UpstreamSendState::NotSent);
            assert!(leases.requests.lock().unwrap().is_empty());
            assert!(server.received_requests().await.unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn exhausted_account_pool_returns_usage_limit_before_http_or_websocket_network_io() {
    let store = Arc::new(MemoryAccountStore::default());
    for id in ["acct_provider_contract", "acct_scope_new"] {
        create_account(&store, id).await;
        exhaust_account_quota(&store, id).await;
    }
    // 范围外的可用账号不能掩盖当前 Client Key 的额度耗尽
    create_account(&store, "acct_outside_scope").await;
    let server = MockServer::start().await;
    let provider = provider_with_base_url(&store, server.uri());
    for operation in [http_generate_operation(), generate_operation()] {
        let Err(error) = provider
            .execute(
                planned_request("openai", operation),
                context("req_exhausted_pool", CancellationToken::new()),
            )
            .await
        else {
            panic!("exhausted pool must fail before opening an upstream stream");
        };
        assert_eq!(error.kind(), ProviderErrorKind::AccountPoolQuotaExhausted);
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert_eq!(error.upstream_status(), None);
        let gateway = gateway_core::error::GatewayError::from_provider(&error);
        assert_eq!(gateway.kind().as_str(), "account_pool_quota_exhausted");
        assert_eq!(gateway.quota_reset_at(), None);
        assert_eq!(gateway.retry_after(), None);
        assert_eq!(
            gateway.diagnostic().map(|diagnostic| diagnostic.as_str()),
            Some("网关可选账号的额度均已用完")
        );
        assert!(error.client_visible_upstream_error().is_none());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn exhausted_account_pool_does_not_mask_a_remaining_healthy_account() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    exhaust_account_quota(&store, "acct_provider_contract").await;
    create_account(&store, "acct_scope_new").await;
    let server = MockServer::start().await;
    let stream = provider_with_base_url(&store, server.uri())
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_partial_exhaustion", CancellationToken::new()),
        )
        .await
        .expect("remaining account is selected");
    assert_eq!(
        stream.metadata().provider_account_id().as_str(),
        "acct_scope_new"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn exhausted_account_pool_classification_preserves_other_unavailability_causes() {
    for enabled in [true, false] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account_with_enabled(&store, "acct_provider_contract", enabled).await;
        exhaust_account_quota(&store, "acct_provider_contract").await;
        if enabled {
            create_account(&store, "acct_scope_new").await;
            let account = store.account("acct_scope_new").expect("test account");
            store
                .apply_state_change(gateway_core::account::AccountStateChange {
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    credential_state: CredentialState::Expired,
                    observed_at: SystemTime::now(),
                    error_reason: None,
                    message: None,
                })
                .await
                .expect("expire other account");
        }
        let Err(error) = provider(&store)
            .execute(
                planned_request("openai", http_generate_operation()),
                context("req_mixed_unavailability", CancellationToken::new()),
            )
            .await
        else {
            panic!("unavailable accounts cannot execute");
        };
        assert_eq!(error.kind(), ProviderErrorKind::NoEligibleAccount);
    }
}

#[tokio::test]
async fn exhausted_pinned_account_keeps_quota_cause_for_native_continuation_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    exhaust_account_quota(&store, "acct_provider_contract").await;
    create_account(&store, "acct_scope_new").await;
    let Err(error) = provider(&store)
        .execute(
            planned_request("openai", http_generate_operation()),
            pinned_continuation_context(
                "req_exhausted_pin",
                "acct_provider_contract",
                "client-previous",
                "upstream-previous",
                1,
                ContinuationAttempt::Native,
            ),
        )
        .await
    else {
        panic!("native continuation cannot use the other account before recovery");
    };
    assert_eq!(error.kind(), ProviderErrorKind::AccountPoolQuotaExhausted);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
}

#[tokio::test]
async fn http_account_scoping_matches_installation_header_and_metadata() {
    for owner in ["acct_scope_same", "acct_scope_old"] {
        let raw = r#"{"installation_id":"client-installation","future":true}"#;
        let request = capture_scoped_http_request(
            "req_installation_http",
            "acct_scope_same",
            owner,
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("installation_id".to_owned(), json!("client-installation")),
                (
                    "client_metadata".to_owned(),
                    json!({
                        "x-codex-installation-id": "client-installation",
                        "x-codex-turn-metadata": raw
                    }),
                ),
            ]),
            Map::from_iter([
                ("turn_metadata".to_owned(), json!(raw)),
                (
                    "opaque_request_headers".to_owned(),
                    json!([
                        [
                            "x-codex-installation-id",
                            STANDARD.encode(b"client-installation")
                        ],
                        ["x-codex-turn-metadata", STANDARD.encode(raw)]
                    ]),
                ),
            ]),
        )
        .await;
        let body = captured_request_body(&request);
        let installation_id = body["client_metadata"]["x-codex-installation-id"]
            .as_str()
            .expect("account installation ID");
        assert_ne!(installation_id, "client-installation");
        assert!(uuid::Uuid::parse_str(installation_id).is_ok());
        assert_eq!(body["installation_id"], installation_id);
        assert_eq!(
            captured_header_values(&request, "x-codex-installation-id"),
            [installation_id.as_bytes()]
        );
        let headers = captured_header_values(&request, "x-codex-turn-metadata");
        assert_eq!(headers.len(), 1);
        for encoded in [
            std::str::from_utf8(&headers[0]).expect("header metadata"),
            body["client_metadata"]["x-codex-turn-metadata"]
                .as_str()
                .expect("body metadata"),
        ] {
            assert_eq!(
                serde_json::from_str::<Value>(encoded).expect("turn metadata JSON"),
                json!({"installation_id": installation_id, "future": true}),
            );
        }
    }
}

#[tokio::test]
async fn websocket_account_scoping_matches_installation_header_and_metadata() {
    for owner in ["acct_scope_same", "acct_scope_old"] {
        let raw = r#"{"installation_id":"client-installation","future":true}"#;
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_scope_same").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let base_url = format!("http://{}", listener.local_addr().expect("address"));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept websocket");
            let mut received_headers = None;
            let mut socket =
                crate::transport::accept_codex_test_websocket_with(socket, |request, _| {
                    received_headers = Some(request.headers().clone());
                })
                .await;
            let message = socket.next().await.expect("request").expect("valid frame");
            let body: Value = serde_json::from_str(message.to_text().expect("text")).expect("JSON");
            socket
                .send(Message::Text(
                    json!({
                        "type": "response.completed",
                        "response": {"id": "resp_installation", "model": "gpt-5.4", "status": "completed", "output": []}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("complete response");
            (received_headers.expect("opening headers"), body)
        });
        let payload = ProtocolPayload::json_object(
            "openai",
            Map::from_iter([
                ("model".to_owned(), json!("gpt-5.4")),
                ("input".to_owned(), json!("hello")),
                ("installation_id".to_owned(), json!("client-installation")),
                (
                    "client_metadata".to_owned(),
                    json!({
                        "x-codex-installation-id": "client-installation",
                        "x-codex-turn-metadata": raw
                    }),
                ),
            ]),
        )
        .expect("payload")
        .with_context(Map::from_iter([
            ("turn_metadata".to_owned(), json!(raw)),
            (
                "opaque_request_headers".to_owned(),
                json!([
                    [
                        "x-codex-installation-id",
                        STANDARD.encode(b"client-installation")
                    ],
                    ["x-codex-turn-metadata", STANDARD.encode(raw)]
                ]),
            ),
        ]));
        let provider = provider_with_base_url(&store, base_url);
        let mut stream = provider
            .execute(
                planned_request(
                    "openai",
                    Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
                ),
                context_with_state_owner("req_installation_ws", owner),
            )
            .await
            .expect("provider stream");
        while let Some(event) = stream.next().await {
            event.expect("successful websocket response");
        }
        let (header, body) = server.await.expect("server");
        let installation_id = body["client_metadata"]["x-codex-installation-id"]
            .as_str()
            .expect("account installation ID");
        assert_ne!(installation_id, "client-installation");
        assert!(uuid::Uuid::parse_str(installation_id).is_ok());
        assert_eq!(body["installation_id"], installation_id);
        assert_eq!(header["x-codex-installation-id"], installation_id);
        for encoded in [
            header["x-codex-turn-metadata"]
                .to_str()
                .expect("header metadata"),
            body["client_metadata"]["x-codex-turn-metadata"]
                .as_str()
                .expect("body metadata"),
        ] {
            assert_eq!(
                serde_json::from_str::<Value>(encoded).expect("turn metadata JSON"),
                json!({"installation_id": installation_id, "future": true}),
            );
        }
    }
}
