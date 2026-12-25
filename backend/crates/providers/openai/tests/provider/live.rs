//! Live 引导模型事实与固定账号重连授权回归

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use gateway_core::account::{ProviderAccountId, ProviderAccountStore};
use gateway_core::engine::provider::{Provider, ProviderRequest};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::live::{LiveGatewayErrorKind, LiveSidebandRequest, LiveSidebandStyle};
use gateway_core::operation::{Operation, ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::routing::{
    ClientRoutingScope, ConfigRevision, FrozenAccountScope, ProviderKind, RoutingContext,
    RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot, UpstreamModelId,
};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

use super::contract::{context, create_account, provider_with_base_url};
use crate::support::{MemoryAccountStore, MemorySessionAffinity, account_policy};

const MODEL: &str = "gpt-live-1-codex";
const ACCOUNT: &str = "acct_provider_contract";
const CALL: &str = "call_live_regression";

fn scope() -> Arc<FrozenAccountScope> {
    Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new(ACCOUNT).unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new()),
        )]))),
        ClientRoutingScope::all_accounts(),
    ))
}

pub(super) fn live_request() -> ProviderRequest {
    live_request_with_headers(Vec::new())
}

fn live_request_with_headers(
    headers: Vec<gateway_core::operation::ProviderHttpHeader>,
) -> ProviderRequest {
    let provider = ProviderKind::new("openai").unwrap();
    let model = UpstreamModelId::new(MODEL).unwrap();
    let operation = Operation::ProviderHttp(
        ProviderHttpRequest::new(
            "realtime-calls",
            ProviderHttpMethod::Post,
            Some("intent=quicksilver&architecture=avas".into()),
            headers,
            RawHttpPayload::new(
                "openai",
                Bytes::from(json!({"sdp":"v=0", "session":{"model":MODEL}}).to_string()),
            )
            .unwrap(),
        )
        .unwrap(),
    );
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        account_policy(),
        vec![provider.clone()],
        Vec::new(),
        Vec::new(),
    )
    .unwrap();
    let plan = snapshot
        .plan_provider_endpoint(
            &provider,
            Some(&model),
            &operation,
            scope(),
            &RoutingContext::default(),
        )
        .unwrap();
    ProviderRequest::new(operation, plan.candidates()[0].clone())
}

async fn bootstrap() -> (Arc<dyn Provider>, Arc<MemoryAccountStore>, MockServer) {
    bootstrap_with_affinity(Arc::default()).await
}

async fn bootstrap_with_affinity(
    affinity: Arc<MemorySessionAffinity>,
) -> (Arc<dyn Provider>, Arc<MemoryAccountStore>, MockServer) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/realtime/calls"))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("location", format!("/v1/live/{CALL}"))
                .insert_header("content-type", "application/sdp")
                .set_body_string("v=0\r\n"),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    let provider =
        crate::admin::initialized_bundle_with_affinity(store.clone(), upstream.uri(), affinity)
            .await
            .core_provider();
    let request = live_request();
    let candidate = request.candidate().clone();
    let mut stream = provider
        .execute(
            request,
            context("req_live_regression", CancellationToken::new()),
        )
        .await
        .expect("live stream");
    assert!(
        stream.metadata().confirms(&candidate),
        "Core must accept the frozen provider/model facts"
    );
    assert!(
        upstream.received_requests().await.unwrap().is_empty(),
        "bootstrap must remain cold before Core accepts metadata"
    );
    while let Some(event) = stream.next().await {
        event.expect("bootstrap response");
    }
    (provider, store, upstream)
}

#[tokio::test]
async fn live_bootstrap_preserves_model_and_metadata() {
    let (_provider, _store, upstream) = bootstrap().await;
    upstream.verify().await;
}

#[tokio::test]
async fn managed_call_never_falls_back_when_the_pool_is_missing() {
    use gateway_core::account::RequestProxySource;
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let direct = MockServer::start().await;
    let provider = crate::admin::initialized_test_provider(store.clone(), direct.uri()).await;
    for source in [RequestProxySource::Mihomo, RequestProxySource::ProxyPool] {
        store.set_request_proxy_source(ACCOUNT, source);
        let error = provider
            .execute(
                live_request(),
                context("req_live_exit", CancellationToken::new()),
            )
            .await
            .err()
            .expect("missing managed pool must fail before dialing");
        assert_eq!(
            error.kind(),
            gateway_core::error::ProviderErrorKind::Unavailable
        );
        assert_eq!(
            error.send_state(),
            gateway_core::upstream::UpstreamSendState::NotSent
        );
    }
    assert!(direct.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn live_followups_fail_closed_when_a_managed_pool_is_unavailable() {
    use gateway_core::account::{OutboundProxy, RequestProxySource};
    use gateway_core::live::LiveHangupRequest;
    let (provider, store, _upstream) = bootstrap().await;
    let fallback = MockServer::start().await;
    store.set_outbound_proxy(ACCOUNT, OutboundProxy::parse(&fallback.uri()).unwrap());
    let gateway = provider.live_gateway().unwrap();
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    let allowed = scope();
    for source in [RequestProxySource::Mihomo, RequestProxySource::ProxyPool] {
        store.set_request_proxy_source(ACCOUNT, source);
        let sideband = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope: &allowed,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        let hangup = gateway
            .hangup(LiveHangupRequest {
                call_id: CALL,
                client_api_key_id: &key,
                content_type: None,
                protocol_headers: Vec::new(),
                body: Bytes::new(),
            })
            .await
            .unwrap_err();
        for error in [sideband, hangup] {
            assert_eq!(error.status(), 503);
            assert_eq!(error.message(), "account_proxy_manager_unavailable");
        }
    }
    assert!(fallback.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn live_sideband_rejects_revoked_scope_without_claiming_call() {
    let (provider, _store, _upstream) = bootstrap().await;
    let gateway = provider.live_gateway().unwrap();
    let absent_account = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::new())),
        ClientRoutingScope::all_accounts(),
    ));
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    // 同一 call 连续拒绝不能遗留 claim，后续请求仍应得到权限错误而不是 busy
    let denied_live = Arc::new(scope().as_ref().clone().with_permissions(
        gateway_core::account::GroupPermissions {
            live: false,
            ..Default::default()
        },
    ));
    let disabled = super::contract::context_for_scope(
        gateway_core::engine::RequestAttemptContext::new(
            gateway_core::engine::ModelRequestId::new("req_live_disabled").unwrap(),
            key.clone(),
        ),
        CancellationToken::new(),
        denied_live.clone(),
    );
    let error = provider
        .execute(live_request(), disabled)
        .await
        .err()
        .unwrap();
    assert_eq!(
        gateway_core::error::GatewayError::from_provider(&error).client_error_code(),
        Some("live_disabled")
    );
    for account_scope in [&absent_account, &denied_live, &absent_account] {
        let error = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), LiveGatewayErrorKind::OwnerMismatch);
        assert_eq!(error.status(), 403);
    }
}

#[tokio::test]
async fn live_sideband_rejects_revoked_model_access_without_claiming_call() {
    let (provider, _store, upstream) = bootstrap().await;
    let gateway = provider.live_gateway().unwrap();
    let restricted = Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new(ACCOUNT).unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                .with_model_access(
                    gateway_core::account::AccountModelAccess::new(
                        gateway_core::account::AccountModelAccessMode::Denylist,
                        vec![MODEL.to_owned()],
                    )
                    .unwrap(),
                ),
        )]))),
        ClientRoutingScope::all_accounts(),
    ));
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    for _ in 0..2 {
        let error = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope: &restricted,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), LiveGatewayErrorKind::OwnerMismatch);
        assert_eq!(error.status(), 403);
    }
    upstream.verify().await;
}

#[tokio::test]
async fn live_sideband_requires_one_group_authorizing_both_call_and_model() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode, GroupPermissions};
    use gateway_core::routing::{AccountGroupId, RoutingGroupSnapshot};

    let (provider, _store, upstream) = bootstrap().await;
    let gateway = provider.live_gateway().unwrap();
    let calls = AccountGroupId::new("grp_11111111111111111111111111111111").unwrap();
    let models = AccountGroupId::new("grp_22222222222222222222222222222222").unwrap();
    let account = ProviderAccountId::new(ACCOUNT).unwrap();
    let kind = ProviderKind::new("openai").unwrap();
    let groups = BTreeSet::from([calls.clone(), models.clone()]);
    let directory = RuntimeAccountDirectory::new(BTreeMap::from([(
        account.clone(),
        RuntimeAccount::new(kind.clone(), groups.clone()),
    )]))
    .with_group_permissions(BTreeMap::from([(
        models.clone(),
        GroupPermissions {
            live: false,
            ..Default::default()
        },
    )]))
    .with_group_model_access(BTreeMap::from([(
        calls.clone(),
        AccountModelAccess::new(AccountModelAccessMode::Denylist, vec![MODEL.into()]).unwrap(),
    )]));
    let scope = FrozenAccountScope::new(
        Arc::new(directory),
        ClientRoutingScope::restricted(
            vec![
                RoutingGroupSnapshot::new(calls, "Calls".into()),
                RoutingGroupSnapshot::new(models, "Models".into()),
            ],
            groups,
            [kind].into(),
        )
        .unwrap(),
    );
    assert!(scope.permissions().live);
    assert!(scope.allows_model(&account, MODEL));
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    for _ in 0..2 {
        let error = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope: &scope,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), LiveGatewayErrorKind::OwnerMismatch);
        assert_eq!(error.status(), 403);
    }
    assert_eq!(upstream.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn live_sideband_rejects_disabled_account_even_before_scope_refresh() {
    let (provider, store, _upstream) = bootstrap().await;
    store
        .set_enabled(&ProviderAccountId::new(ACCOUNT).unwrap(), false)
        .await
        .unwrap();
    let gateway = provider.live_gateway().unwrap();
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    let allowed = scope();
    for _ in 0..2 {
        let error = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope: &allowed,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.status(), 403);
    }
}

#[tokio::test]
async fn live_proxy_failures_return_actionable_errors_and_release_the_call_claim() {
    use gateway_core::{account::OutboundProxy, live::LiveHangupRequest};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    let (provider, store, _upstream) = bootstrap().await;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    store.set_outbound_proxy(
        ACCOUNT,
        OutboundProxy::parse(&format!("http://{}", proxy.local_addr().unwrap())).unwrap(),
    );
    let proxy_task = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut socket, _) = proxy.accept().await.unwrap();
            let head = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut bytes = Vec::new();
                loop {
                    bytes.push(socket.read_u8().await.unwrap());
                    assert!(bytes.len() <= 16384);
                    if bytes.ends_with(b"\r\n\r\n") {
                        break String::from_utf8(bytes).unwrap();
                    }
                }
            })
            .await
            .unwrap();
            assert!(head.starts_with("CONNECT api.openai.com:443 "));
            socket
                .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    });
    let gateway = provider.live_gateway().unwrap();
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    let allowed = scope();
    // 拨号失败释放 claim；第二次仍须到达代理，不能被本地 busy 拦住
    for _ in 0..2 {
        let error = gateway
            .open_sideband(LiveSidebandRequest {
                session_affinity_ttl: std::time::Duration::from_hours(24),
                call_id: CALL,
                client_api_key_id: &key,
                account_scope: &allowed,
                style: LiveSidebandStyle::Live,
                protocol_headers: Vec::new(),
                subprotocols: Vec::new(),
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), LiveGatewayErrorKind::UpstreamUnavailable);
        assert_eq!(error.status(), 503);
        assert_eq!(
            error.message(),
            "The voice connection could not be established."
        );
        assert!(!error.message().contains("407"));
        assert!(error.body().is_none());
    }
    let error = gateway
        .hangup(LiveHangupRequest {
            call_id: CALL,
            client_api_key_id: &key,
            content_type: None,
            body: Bytes::new(),
            protocol_headers: Vec::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.status(), 503);
    assert_eq!(
        error.message(),
        "The voice call request could not be completed."
    );
    assert!(!error.message().contains("api.openai.com"));
    assert!(error.body().is_none());
    proxy_task.await.unwrap();
}

#[tokio::test]
async fn live_bootstrap_rejects_missing_planned_model_before_upstream_send() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let upstream = MockServer::start().await;
    let provider = provider_with_base_url(&store, upstream.uri());
    let request = live_request();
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
            None,
            request.operation(),
            scope(),
            &RoutingContext::default(),
        )
        .unwrap();
    let result = provider
        .execute(
            ProviderRequest::new(request.operation().clone(), plan.candidates()[0].clone()),
            context("req_live_missing_model", CancellationToken::new()),
        )
        .await;
    assert!(result.is_err());
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[cfg(target_os = "linux")]
fn live_protocol_headers() -> Vec<gateway_core::operation::ProviderHttpHeader> {
    [
        ("originator", "foreign-originator"),
        ("User-Agent", "foreign-agent"),
        ("authorization", "Bearer foreign"),
        ("openai-organization", "foreign-org"),
        ("OpenAI-Project", "foreign-project"),
        ("ChatGPT-Account-Id", "foreign-account"),
        ("x-openai-internal-codex-residency", "foreign-region"),
        ("x-oai-attestation", "foreign-attestation"),
        ("x-forwarded-for", "192.0.2.1"),
        ("x-stainless-runtime", "node"),
        ("traceparent", "client-trace"),
        ("tracestate", "client-state"),
        ("ws_request_header_traceparent", "client-ws-trace"),
        ("x-codex-installation-id", "foreign-installation"),
        ("X-OpenAI-Account-Routing-Override", "first-route"),
        ("x-openai-account-routing-override", "second-route"),
        ("x-openai-fedramp", "true"),
        ("x-codex-turn-state", "foreign-turn-state"),
        ("x-codex-routing-hint", "foreign-route"),
        ("openai-alpha", "live-test"),
        ("voice-session-id", "voice-product-session"),
        ("x-session-id", "realtime-api-session"),
        ("x-codex-turn-id", "live-turn-reference"),
        ("session-id", "client-session"),
        ("thread-id", "client-session"),
        ("x-test-business", "first"),
        ("x-test-business", "second"),
        ("x-codex-turn-metadata", r#"{"session_id":"client-session","account_id":"foreign-account","installation_id":"foreign-installation","traceparent":"client-trace","future":true}"#),
    ]
    .into_iter()
    .map(|(name, value)| gateway_core::operation::ProviderHttpHeader::new(name, Bytes::from_static(value.as_bytes())))
    .collect()
}

#[cfg(target_os = "linux")]
fn assert_live_correlation(headers: &reqwest::header::HeaderMap) {
    assert_eq!(headers["voice-session-id"], "voice-product-session");
    assert_eq!(headers["x-session-id"], "realtime-api-session");
    assert_eq!(headers["x-codex-turn-id"], "live-turn-reference");
    let session = headers["session-id"].to_str().unwrap();
    assert_ne!(session, "client-session");
    assert_eq!(hex::decode(session).unwrap().len(), 32);
    let thread = headers["thread-id"].to_str().unwrap();
    assert_ne!(thread, "client-session");
    assert_eq!(hex::decode(thread).unwrap().len(), 32);
    // 官方统一映射域：相同原值保持相等，后续请求复用 bootstrap 的关联 ID。
    assert_eq!(thread, session);
    assert_eq!(headers["openai-alpha"], "live-test");
    assert_eq!(headers["x-openai-fedramp"], "true");
    assert_eq!(
        headers
            .get_all("x-test-business")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    for name in [
        "openai-organization",
        "x-oai-attestation",
        "x-forwarded-for",
        "x-stainless-runtime",
        "x-openai-account-routing-override",
        "x-codex-turn-state",
        "x-codex-routing-hint",
    ] {
        assert!(!headers.contains_key(name), "leaked {name}");
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(headers["x-codex-turn-metadata"].as_bytes()).unwrap();
    assert_eq!(metadata["session_id"], session);
    assert_eq!(metadata["future"], true);
    assert_ne!(metadata["installation_id"], "foreign-installation");
    assert!(metadata.get("account_id").is_none());
    assert_eq!(metadata["traceparent"], "client-trace");
    assert_eq!(headers["traceparent"], "client-trace");
    assert_eq!(headers["tracestate"], "client-state");
    assert_eq!(headers["ws_request_header_traceparent"], "client-ws-trace");
    assert!(!headers.contains_key("x-codex-installation-id"));
}

#[cfg(target_os = "linux")]
fn live_installation_id(headers: &reqwest::header::HeaderMap) -> String {
    let metadata: serde_json::Value =
        serde_json::from_slice(headers["x-codex-turn-metadata"].as_bytes()).unwrap();
    let id = metadata["installation_id"].as_str().unwrap();
    uuid::Uuid::parse_str(id).unwrap();
    id.to_owned()
}

// 自定义 CA 只注入子进程，避免并行测试修改全局 TLS 配置
#[cfg(target_os = "linux")]
#[test]
fn live_call_should_pin_profile_but_reload_credentials_and_proxy() {
    const CHILD: &str = "CPR_LIVE_PROFILE_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(30), async {
                    verify_live_call_identity(false).await;
                    verify_live_call_identity(true).await;
                })
                .await
                .expect("local Live identity verification timed out");
            });
        println!("live-profile-verified");
        return;
    }
    use openssl::{
        asn1::Asn1Time,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        x509::{
            X509, X509NameBuilder,
            extension::{BasicConstraints, SubjectAlternativeName},
        },
    };
    let directory = tempfile::tempdir().unwrap();
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "Live local test").unwrap();
    let name = name.build();
    let mut cert = X509::builder().unwrap();
    cert.set_version(2).unwrap();
    cert.set_subject_name(&name).unwrap();
    cert.set_issuer_name(&name).unwrap();
    cert.set_pubkey(&key).unwrap();
    cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    cert.append_extension(BasicConstraints::new().critical().build().unwrap())
        .unwrap();
    let san = SubjectAlternativeName::new()
        .dns("api.openai.com")
        .build(&cert.x509v3_context(None, None))
        .unwrap();
    cert.append_extension(san).unwrap();
    cert.sign(&key, MessageDigest::sha256()).unwrap();
    let cert = cert.build();
    let ca = directory.path().join("ca.pem");
    std::fs::write(&ca, cert.to_pem().unwrap()).unwrap();
    std::fs::write(directory.path().join("server.der"), cert.to_der().unwrap()).unwrap();
    std::fs::write(
        directory.path().join("key.der"),
        key.private_key_to_pkcs8().unwrap(),
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "provider::live::live_call_should_pin_profile_but_reload_credentials_and_proxy",
            "--nocapture",
        ])
        .env(CHILD, directory.path())
        .env(provider_openai::transport::tls::CODEX_CA_CERT_ENV, &ca)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("live-profile-verified"));
}

#[cfg(target_os = "linux")]
async fn verify_live_call_identity(managed: bool) {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use gateway_core::account::{
        CredentialCasOutcome, CredentialCasUpdate, OutboundProxy, ProviderAccountUpdate,
    };
    use gateway_core::account::{RequestProxySource, ResponsesUpstream};
    use gateway_core::live::LiveHangupRequest;
    use gateway_core::provider_ports::session_proxy::{
        SessionProxyError, SessionProxyLease, SessionProxyOutcome, SessionProxyPool,
    };
    use provider_openai::credential::{CodexCredentialAdmin, ImportCodexOAuthCredential};
    use provider_openai::transport::profile::CodexWireProfile;
    use std::sync::{Mutex, Weak};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    let profile = CodexWireProfile {
        installation_seed: Some("3b11bc82-c666-417d-b9ff-2a34fd040385".to_owned()),
        originator: "codex_cli_rs".to_owned(),
        client_kind: provider_openai::transport::profile::selection::ClientKind::Cli,
        raw_user_agent: Some("codex_cli_rs/0.160.0 (Linux; x86_64) live-test".to_owned()),
        codex_version: "0.160.0".to_owned(),
        residency: Some("us".to_owned()),
        ..crate::transport::test_wire_profile().snapshot()
    };
    let opaque_profile = |profile: &CodexWireProfile| {
        provider_openai::transport::profile::CodexWireProfileState::new(profile.clone())
            .request_snapshot()
            .unwrap()
    };
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, ACCOUNT).await;
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/realtime/calls"))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("location", format!("/v1/live/{CALL}"))
                .set_body_string("v=0\r\n"),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    struct Exit(OutboundProxy);
    impl SessionProxyLease for Exit {
        fn proxy(&self) -> &OutboundProxy {
            &self.0
        }
        fn node_id(&self) -> &str {
            "live-fixture"
        }
        fn report(&self, _: SessionProxyOutcome) {}
    }
    struct Pool {
        proxy: Mutex<OutboundProxy>,
        leases: Mutex<Vec<(String, Weak<Exit>)>>,
    }
    impl SessionProxyPool for Pool {
        fn acquire(
            &self,
            source: RequestProxySource,
            route: ResponsesUpstream,
            scope: &str,
            transient: bool,
        ) -> Result<Arc<dyn SessionProxyLease>, SessionProxyError> {
            assert_eq!(source, RequestProxySource::Mihomo);
            assert_eq!(route, ResponsesUpstream::Codex);
            assert!(!transient);
            let exit = Arc::new(Exit(self.proxy.lock().unwrap().clone()));
            self.leases
                .lock()
                .unwrap()
                .push((scope.to_owned(), Arc::downgrade(&exit)));
            Ok(exit)
        }
    }
    let direct = MockServer::start().await;
    let pool = Arc::new(Pool {
        proxy: Mutex::new(OutboundProxy::parse(&upstream.uri()).unwrap()),
        leases: Mutex::default(),
    });
    let provider = if managed {
        store.set_request_proxy_source(ACCOUNT, RequestProxySource::Mihomo);
        let mut config = crate::admin::valid_config().config;
        config.api.base_url = direct.uri();
        let ports = crate::admin::provider_ports_with_accounts(store.clone())
            .with_session_proxy_pool(pool.clone());
        provider_openai::initialize(config, ports)
            .await
            .unwrap()
            .core_provider()
    } else {
        crate::admin::initialized_test_provider(store.clone(), upstream.uri()).await
    };
    let mut stream = provider
        .clone()
        .execute(
            live_request_with_headers(live_protocol_headers()),
            gateway_core::engine::AttemptContext::new(
                gateway_core::engine::RequestAttemptContext::new(
                    gateway_core::engine::ModelRequestId::new("req_live_frozen_profile").unwrap(),
                    ClientApiKeyId::new("key_openai_contract").unwrap(),
                )
                .with_request_profile(Some(Arc::new(opaque_profile(&profile))))
                .with_openai_request_settings(
                    gateway_core::settings::OpenAiRequestSettings {
                        residency: Some("us".to_owned()),
                        account_routing_override: None,
                        ..Default::default()
                    },
                ),
                std::num::NonZeroU32::new(1).unwrap(),
                std::time::SystemTime::now() + std::time::Duration::from_secs(30),
                crate::support::account_policy(),
                gateway_core::engine::AccountAttemptContext::new(BTreeSet::new(), None, None)
                    .with_account_scope(scope()),
                None,
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    drop(stream);
    let creation = upstream.received_requests().await.unwrap().pop().unwrap();
    assert_live_profile(&creation.headers, &profile, &format!("Bearer at-{ACCOUNT}"));

    assert_live_correlation(&creation.headers);
    let scoped_session = creation.headers["session-id"].clone();
    let scoped_thread = creation.headers["thread-id"].clone();
    let installation_id = live_installation_id(&creation.headers);
    assert_ne!(
        installation_id,
        profile.installation_seed.as_deref().unwrap()
    );

    let mut changed_profile = profile.clone();
    changed_profile.raw_user_agent = Some("changed-key-profile".to_owned());
    changed_profile.originator = "changed-originator".to_owned();
    changed_profile.residency = None;
    changed_profile.installation_seed = Some("a3146f84-64b3-4759-9cf1-a8a001448930".to_owned());
    let current_scope = Arc::new((*scope()).clone().with_request_profiles(BTreeMap::from([(
        ProviderKind::new("openai").unwrap(),
        opaque_profile(&changed_profile),
    )])));
    let key_id = ClientApiKeyId::new("key_openai_contract").unwrap();
    let gateway = provider.live_gateway().unwrap();
    for iteration in 0..3 {
        // 每次使用不同出口与凭据，断言通话只冻结画像，不冻结账号运行状态
        let mut secret = crate::support::secret(&format!("rotated-live-{iteration}"));
        secret.id_token = Some(secrecy::SecretString::from(format!(
            "e30.{}.synthetic",
            URL_SAFE_NO_PAD.encode(
                json!({"https://api.openai.com/auth":{"chatgpt_account_is_fedramp":true}})
                    .to_string()
            )
        )));
        let replacement = CodexCredentialAdmin
            .prepare_import(ImportCodexOAuthCredential {
                account_id: ACCOUNT.to_owned(),
                name: ACCOUNT.to_owned(),
                secret,
                verified_account: crate::support::profile(&format!("chatgpt-{ACCOUNT}")),
                next_refresh_at: None,
                enabled: true,
            })
            .unwrap();
        let account = store.account(ACCOUNT).unwrap();
        let current = store
            .load_credential(account.id(), account.revision())
            .await
            .unwrap();
        let replacement_credential =
            provider_openai::credential::CodexCredentialCodec::preserve_installation_id(
                &replacement.credential,
                &current.credential,
            )
            .unwrap();
        let outcome = store
            .compare_and_swap_credential(
                CredentialCasUpdate::new(
                    account.id().clone(),
                    account.revision(),
                    ProviderAccountUpdate {
                        account_id: account.id().clone(),
                        name: ACCOUNT.to_owned(),
                        email: None,
                        plan_type: None,
                    },
                    replacement_credential,
                    true,
                    None,
                    None,
                )
                .unwrap()
                .preserving_profile(),
            )
            .await
            .unwrap();
        assert!(matches!(outcome, CredentialCasOutcome::Updated(_)));
        assert_eq!(
            store.account(ACCOUNT).unwrap().request_proxy_source(),
            account.request_proxy_source()
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy =
            OutboundProxy::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        if managed {
            *pool.proxy.lock().unwrap() = proxy;
        } else {
            store.set_outbound_proxy(ACCOUNT, proxy);
        }
        let expected = profile.clone();
        let expected_session = scoped_session.clone();
        let expected_thread = scoped_thread.clone();
        let expected_installation_id = installation_id.clone();
        let server = tokio::spawn(async move {
            let mut tls = accept_live_proxy(listener).await;
            if iteration < 2 {
                let socket = crate::transport::accept_codex_test_websocket_with(
                    tls,
                    |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     _response| {
                        assert_eq!(request.uri().path(), format!("/v1/live/{CALL}"));
                        assert_eq!(
                            live_installation_id(request.headers()),
                            expected_installation_id
                        );
                        assert_live_profile(
                            request.headers(),
                            &expected,
                            &format!("Bearer rotated-live-{iteration}"),
                        );
                        assert_live_correlation(request.headers());
                        assert_eq!(request.headers()["session-id"], expected_session);
                        assert_eq!(request.headers()["thread-id"], expected_thread);
                    },
                )
                .await;
                drop(socket);
            } else {
                let head = read_live_head(&mut tls).await;
                assert!(
                    head.starts_with(&format!("POST /v1/realtime/calls/{CALL}/hangup HTTP/1.1"))
                );
                let mut headers = reqwest::header::HeaderMap::new();
                for line in head.split("\r\n").skip(1) {
                    if let Some((name, value)) = line.split_once(':') {
                        headers.append(
                            reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                            reqwest::header::HeaderValue::from_str(value.trim()).unwrap(),
                        );
                    }
                }
                assert_live_profile(
                    &headers,
                    &expected,
                    &format!("Bearer rotated-live-{iteration}"),
                );
                assert_live_correlation(&headers);
                assert_eq!(headers["session-id"], expected_session);
                assert_eq!(headers["thread-id"], expected_thread);
                assert_eq!(live_installation_id(&headers), expected_installation_id);
                tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nX-Test-Response: first\r\nX-Test-Response: \x80second\r\nSet-Cookie: private=1\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        });
        let mut protocol_headers = live_protocol_headers();
        protocol_headers.retain(|h| h.name() != "x-openai-fedramp");
        if iteration < 2 {
            let relay = gateway
                .open_sideband(LiveSidebandRequest {
                    session_affinity_ttl: std::time::Duration::from_hours(24),
                    call_id: CALL,
                    client_api_key_id: &key_id,
                    account_scope: &current_scope,
                    style: LiveSidebandStyle::Live,
                    protocol_headers,
                    subprotocols: Vec::new(),
                })
                .await
                .expect("sideband with frozen profile and current credential");
            if managed {
                assert!(
                    pool.leases
                        .lock()
                        .unwrap()
                        .last()
                        .unwrap()
                        .1
                        .upgrade()
                        .is_some()
                );
            }
            relay.close(None).await;
        } else {
            let outcome = gateway
                .hangup(LiveHangupRequest {
                    call_id: CALL,
                    client_api_key_id: &key_id,
                    content_type: None,
                    protocol_headers,
                    body: Bytes::new(),
                })
                .await
                .expect("hangup through current account proxy");
            assert_eq!(outcome.status, 200);
            assert_eq!(
                outcome
                    .headers
                    .iter()
                    .filter(|header| header.name() == "x-test-response")
                    .map(|header| header.value())
                    .collect::<Vec<_>>(),
                [b"first".as_slice(), b"\x80second".as_slice()]
            );
            assert!(
                outcome
                    .headers
                    .iter()
                    .all(|header| header.name() != "set-cookie")
            );
        }
        server.await.unwrap();
        if managed {
            let leases = pool.leases.lock().unwrap();
            assert_eq!(leases.len(), iteration + 2);
            assert!(
                leases
                    .iter()
                    .all(|(scope, lease)| scope == &leases[0].0 && lease.upgrade().is_none())
            );
        }
    }
    assert!(direct.received_requests().await.unwrap().is_empty());
}

#[cfg(target_os = "linux")]
fn assert_live_profile(
    headers: &reqwest::header::HeaderMap,
    profile: &provider_openai::transport::profile::CodexWireProfile,
    authorization: &str,
) {
    assert_eq!(headers["user-agent"], profile.user_agent());
    assert_eq!(headers["originator"], profile.originator);
    assert_eq!(headers["version"], profile.codex_version);
    assert_eq!(headers["x-openai-internal-codex-residency"], "us");
    assert_eq!(headers["authorization"], authorization);
    assert_eq!(headers["chatgpt-account-id"], format!("chatgpt-{ACCOUNT}"));
    for name in [
        "openai-organization",
        "openai-project",
        "x-oai-attestation",
        "x-codex-routing-hint",
        "x-codex-turn-state",
        "openai-beta",
    ] {
        assert!(
            !headers.contains_key(name),
            "unexpected Live header: {name}"
        );
    }
}

#[cfg(target_os = "linux")]
async fn accept_live_proxy(
    listener: tokio::net::TcpListener,
) -> tokio_rustls::server::TlsStream<tokio::net::TcpStream> {
    use tokio::io::AsyncWriteExt;
    let directory =
        std::path::PathBuf::from(std::env::var_os("CPR_LIVE_PROFILE_TEST_CHILD").unwrap());
    let (mut stream, _) = listener.accept().await.unwrap();
    let connect = read_live_head(&mut stream).await;
    assert!(connect.starts_with("CONNECT api.openai.com:443 HTTP/1.1"));
    stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .unwrap();
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(
                std::fs::read(directory.join("server.der")).unwrap(),
            )],
            rustls::pki_types::PrivateKeyDer::Pkcs8(
                std::fs::read(directory.join("key.der")).unwrap().into(),
            ),
        )
        .unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
        .accept(stream)
        .await
        .unwrap()
}

#[cfg(target_os = "linux")]
async fn read_live_head(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    use tokio::io::AsyncReadExt;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 16_384, "bounded local HTTP header");
        head.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(head).unwrap()
}

#[tokio::test]
async fn another_instance_can_reconnect_but_cannot_steal_a_live_claim() {
    use gateway_core::account::OutboundProxy;
    use tokio::{io::AsyncWriteExt, net::TcpListener};
    let affinity = Arc::new(MemorySessionAffinity::default());
    let (origin, store, upstream) = bootstrap_with_affinity(affinity.clone()).await;
    let peer = crate::admin::initialized_bundle_with_affinity(
        store.clone(),
        upstream.uri(),
        affinity.clone(),
    )
    .await
    .core_provider();
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    store.set_outbound_proxy(
        ACCOUNT,
        OutboundProxy::parse(&format!("http://{}", proxy.local_addr().unwrap())).unwrap(),
    );
    let key = ClientApiKeyId::new("key_openai_contract").unwrap();
    let scope = scope();
    let ttl = std::time::Duration::from_hours(3);
    let open = || LiveSidebandRequest {
        session_affinity_ttl: ttl,
        call_id: CALL,
        client_api_key_id: &key,
        account_scope: &scope,
        style: LiveSidebandStyle::Live,
        protocol_headers: Vec::new(),
        subprotocols: Vec::new(),
    };
    let gateway = origin.live_gateway().unwrap();
    let other = peer.live_gateway().unwrap();
    let mut pending = gateway.open_sideband(open());
    let socket = tokio::select! {
        result=&mut pending=>panic!("unexpected dial result {result:?}"),
        result=tokio::time::timeout(std::time::Duration::from_secs(5), proxy.accept())=>result.unwrap().unwrap().0,
    };
    assert_eq!(affinity.resource_ttls(), vec![ttl]);
    assert_eq!(
        other.open_sideband(open()).await.unwrap_err().kind(),
        LiveGatewayErrorKind::CallBusy
    );
    let wrong = ClientApiKeyId::new("key_other").unwrap();
    assert_eq!(
        other
            .open_sideband(LiveSidebandRequest {
                client_api_key_id: &wrong,
                ..open()
            })
            .await
            .unwrap_err()
            .kind(),
        LiveGatewayErrorKind::OwnerMismatch
    );
    drop(pending);
    drop(socket);
    drop(gateway);
    drop(origin);
    tokio::task::yield_now().await;
    let accept = async {
        let mut socket = proxy.accept().await.unwrap().0;
        assert!(
            read_live_head(&mut socket)
                .await
                .starts_with("CONNECT api.openai.com:443 ")
        );
        socket
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    };
    let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(accept, other.open_sideband(open()))
    })
    .await
    .expect("peer must reach the original account proxy");
    assert_eq!(
        result.unwrap_err().kind(),
        LiveGatewayErrorKind::UpstreamUnavailable
    );
    affinity.expire_resources();
    assert_eq!(
        other.open_sideband(open()).await.unwrap_err().kind(),
        LiveGatewayErrorKind::CallNotFound
    );
}
