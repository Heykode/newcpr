//! OpenAI 额度事实边界与展示快照回归。

mod bucket_warmup;
mod credits;
mod passive_observation;
mod plan_sync;
mod recovery;
mod refresh_timing;
mod reset_recovery;
mod scheduling;
mod slots;
mod snapshot;
mod subscription;
mod warmup;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{TimeZone as _, Utc};
use gateway_core::account::{
    AccountStateChange, AccountStatus, CredentialState, ProviderAccount, ProviderAccountStore as _,
    QuotaAccessChange, QuotaAccessState, QuotaEvidence, QuotaState,
};
use gateway_core::provider_ports::ProviderUserAgentOverride;
use gateway_protocol::openai::events::parse_rate_limits_event;
use provider_openai::OFFICIAL_CODEX_BASE_URL;
use provider_openai::credential::{
    CodexCredentialQuotaError, CodexCredentialQuotaService, ImportCodexOAuthCredential,
    QuotaRefreshAuthority,
};
use provider_openai::transport::CodexRateLimitObservation;
use provider_openai::transport::profile::{CodexWireProfile, CodexWireProfileState};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{MemoryAccountStore, profile, secret};

fn wire_profile() -> CodexWireProfileState {
    CodexWireProfileState::new(CodexWireProfile {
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
        terminal: "quota-contract".to_owned(),
        passthrough: false,
        residency: None,
        account_routing_override: None,
        location: Default::default(),
        verified_at: Utc
            .with_ymd_and_hms(2026, 7, 18, 0, 0, 0)
            .single()
            .expect("fixture time"),
    })
}

fn quota_service(store: &Arc<MemoryAccountStore>) -> CodexCredentialQuotaService {
    quota_service_with_base_url(
        store,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        OFFICIAL_CODEX_BASE_URL.to_owned(),
    )
}

pub(super) fn quota_service_with_base_url(
    store: &Arc<MemoryAccountStore>,
    http: reqwest::Client,
    base_url: String,
) -> CodexCredentialQuotaService {
    CodexCredentialQuotaService::new(
        store.repository(),
        wire_profile(),
        http,
        base_url,
        Arc::new(crate::support::MemoryCooldownPort::new()),
    )
    .with_initial_sync_delays(Arc::new(|| Duration::ZERO))
}

async fn create_account(store: &Arc<MemoryAccountStore>, account_id: &str) {
    create_account_with_enabled(store, account_id, true).await;
}

async fn create_account_with_enabled(
    store: &Arc<MemoryAccountStore>,
    account_id: &str,
    enabled: bool,
) {
    store
        .seed_oauth_credential(ImportCodexOAuthCredential {
            account_id: account_id.to_owned(),
            name: account_id.to_owned(),
            secret: secret(&format!("token-{account_id}")),
            verified_account: profile(&format!("chatgpt-{account_id}")),
            next_refresh_at: Some(Utc::now() + chrono::Duration::minutes(30)),
            enabled,
        })
        .await;
}

async fn persist_credential_state(
    store: &MemoryAccountStore,
    account: &ProviderAccount,
    credential_state: CredentialState,
) {
    store
        .apply_state_change(AccountStateChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            credential_state,
            observed_at: SystemTime::now(),
            error_reason: credential_state.error_reason(),
            message: None,
        })
        .await
        .expect("persist credential state");
}

async fn persist_quota_state(
    store: &MemoryAccountStore,
    account: &ProviderAccount,
    state: QuotaState,
) {
    store
        .apply_quota_access(QuotaAccessChange {
            account_id: account.id().clone(),
            expected_revision: account.revision(),
            state,
        })
        .await
        .expect("persist quota state");
}

fn exhausted_quota(reset_at: Option<SystemTime>) -> QuotaState {
    QuotaState::exhausted(
        QuotaEvidence::UsageLimitReached,
        SystemTime::now(),
        reset_at,
    )
}

async fn global_qx_service(
    server: &MockServer,
) -> (Arc<MemoryAccountStore>, CodexCredentialQuotaService, String) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_qx_desktop").await;
    let profile = wire_profile();
    let desktop_ua = profile.desktop_snapshot().user_agent();
    profile
        .apply_user_agent_override(&ProviderUserAgentOverride::Custom {
            user_agent: provider_openai::transport::profile::qx::DEFAULT_USER_AGENT.to_owned(),
        })
        .expect("global QX selection");
    let global_ua = profile.snapshot().user_agent();
    assert_ne!(global_ua, desktop_ua);
    let service = CodexCredentialQuotaService::new(
        store.repository(),
        profile,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        format!("{}/backend-api", server.uri()),
        Arc::new(crate::support::MemoryCooldownPort::new()),
    )
    .with_initial_sync_delays(Arc::new(|| Duration::ZERO));
    (store, service, global_ua)
}

fn assert_global_account_request(request: &wiremock::Request, desktop_ua: &str) {
    assert_eq!(request.headers["user-agent"], desktop_ua);
    assert_eq!(
        request.headers["authorization"],
        "Bearer token-acct_qx_desktop"
    );
    assert_eq!(
        request.headers["chatgpt-account-id"],
        "chatgpt-acct_qx_desktop"
    );
    for name in [
        "cookie",
        "originator",
        "version",
        "x-codex-installation-id",
        "session-id",
        "session_id",
        "thread-id",
        "conversation_id",
        "x-client-request-id",
        "x-codex-window-id",
        "x-codex-turn-state",
        "x-codex-turn-metadata",
        "x-codex-beta-features",
    ] {
        assert!(!request.headers.contains_key(name), "unexpected {name}");
    }
}

#[tokio::test]
async fn quota_refresh_uses_the_selected_global_profile() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/usage"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "__cf_bm=synthetic-quota-cookie; Path=/")
                .set_body_json(json!({
                    "rate_limit": {
                        "allowed": true,
                        "primary_window": {"used_percent": 8, "reset_at": 1_900_000_000}
                    }
                })),
        )
        .expect(2)
        .mount(&server)
        .await;
    let (store, service, desktop_ua) = global_qx_service(&server).await;
    let account = store.account("acct_qx_desktop").expect("account");

    // A second service refresh must not replay the auxiliary response's Cookie.
    for _ in 0..2 {
        let snapshot = service
            .refresh_account(account.id())
            .await
            .expect("quota refresh");
        assert_eq!(snapshot.fact().remaining_percent(), Some(92));
    }
    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_global_account_request(request, &desktop_ua);
    }
    server.verify().await;
}

#[tokio::test]
async fn reset_credits_uses_the_selected_global_profile() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/rate-limit-reset-credits"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "available_count": 1,
            "credits": [{"id": "credit_1", "status": "available"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/wham/rate-limit-reset-credits/consume"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "code": "reset",
            "credit": {"id": "credit_1", "reset_type": "codex_rate_limits"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let (store, service, desktop_ua) = global_qx_service(&server).await;
    let account = store.account("acct_qx_desktop").expect("account");
    let credits = service
        .list_reset_credits(account.id())
        .await
        .expect("list");
    assert_eq!(credits.available_count, 1);
    let redeem_request_id =
        uuid::Uuid::parse_str("8fbf302d-11df-4bd5-82e4-08e4b3df7874").expect("UUID");
    let result = service
        .consume_reset_credit(account.id(), Some("credit_1"), redeem_request_id)
        .await
        .expect("consume");
    assert_eq!(result.code, "reset");
    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_global_account_request(request, &desktop_ua);
    }
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).expect("consume body"),
        json!({"credit_id": "credit_1", "redeem_request_id": redeem_request_id.to_string()})
    );
    server.verify().await;
}

#[tokio::test]
async fn successful_inference_at_the_subscription_limit_stops_further_scheduling() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_passive_allowed";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    persist_quota_state(&store, &account, exhausted_quota(None)).await;
    let service = quota_service(&store);
    let headers = vec![
        ("x-codex-active-limit".to_owned(), "codex".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "100".to_owned()),
        ("x-codex-limit-reached".to_owned(), "true".to_owned()),
    ];

    assert!(
        service
            .synchronize_passive_headers(
                &account,
                &headers,
                SystemTime::now(),
                QuotaRefreshAuthority::ObserveAccess
            )
            .await
            .expect("passive quota")
    );
    let current = store.account(account_id).expect("updated account");
    let snapshot = service
        .read_account(account.id())
        .await
        .expect("read quota")
        .expect("quota snapshot");

    assert_eq!(snapshot.fact().remaining_percent(), Some(0));
    assert_eq!(snapshot.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(current.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(
        current.status_projection(SystemTime::now(), None).status,
        AccountStatus::QuotaExhausted
    );
}

#[tokio::test]
async fn passive_quota_updates_keep_core_and_model_specific_buckets_independent() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_independent_passive_buckets";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    let service = quota_service(&store);
    let initial_headers = vec![
        ("x-codex-active-limit".to_owned(), "codex".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "81".to_owned()),
        (
            "x-codex-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-used-percent".to_owned(),
            "0".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-bengalfox-limit-name".to_owned(),
            "GPT-5.3-Codex-Spark".to_owned(),
        ),
    ];
    service
        .synchronize_passive_headers(
            &account,
            &initial_headers,
            SystemTime::now(),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .expect("initial passive quota");

    let spark_headers = vec![
        // 生产响应会把当前具名桶同时复制到旧版 `x-codex-*` 默认头；这个
        // 兼容别名不能覆盖已有的账号 core 桶。
        ("x-codex-active-limit".to_owned(), "codex".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "1".to_owned()),
        (
            "x-codex-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-primary-reset-at".to_owned(),
            "1900000100".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-used-percent".to_owned(),
            "1".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-reset-at".to_owned(),
            "1900000100".to_owned(),
        ),
        (
            "x-codex-bengalfox-limit-name".to_owned(),
            "GPT-5.3-Codex-Spark".to_owned(),
        ),
    ];
    service
        .synchronize_passive_headers(
            &account,
            &spark_headers,
            SystemTime::now(),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .expect("Spark passive quota");

    let snapshot = service
        .read_account(account.id())
        .await
        .expect("read Spark quota")
        .expect("Spark quota snapshot");
    let core = snapshot
        .windows()
        .iter()
        .find(|window| window.source() == "codex")
        .expect("core quota window");
    let spark = snapshot
        .windows()
        .iter()
        .find(|window| window.source() == "codex_bengalfox")
        .expect("Spark quota window");
    assert_eq!(core.used_percent(), Some(81.0));
    assert_eq!(spark.used_percent(), Some(1.0));

    let core_headers = vec![
        // 文本响应的活动标记不是独立额度头，通用周窗口仍应更新原来的账号额度
        ("x-codex-active-limit".to_owned(), "premium".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "82".to_owned()),
        (
            "x-codex-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
    ];
    service
        .synchronize_passive_headers(
            &account,
            &core_headers,
            SystemTime::now(),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .expect("core passive quota");

    let snapshot = service
        .read_account(account.id())
        .await
        .expect("read core quota")
        .expect("core quota snapshot");
    let core = snapshot
        .windows()
        .iter()
        .find(|window| window.source() == "codex")
        .expect("core quota window");
    let spark = snapshot
        .windows()
        .iter()
        .find(|window| window.source() == "codex_bengalfox")
        .expect("Spark quota window");
    assert_eq!(core.used_percent(), Some(82.0));
    assert_eq!(spark.used_percent(), Some(1.0));

    let persisted = store.quota_json(account_id).expect("persisted quota");
    let by_limit_id = persisted
        .get("rate_limits_by_limit_id")
        .and_then(serde_json::Value::as_object)
        .expect("rate-limit map");
    assert_eq!(
        by_limit_id.keys().map(String::as_str).collect::<Vec<_>>(),
        ["codex", "codex_bengalfox"]
    );
    assert!(persisted.get("rate_limit").is_none());
    assert!(persisted.get("additional_rate_limits").is_none());
}

#[tokio::test]
async fn matching_primary_does_not_hide_a_distinct_general_weekly_window() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_shared_primary";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let now = SystemTime::now();
    // 先是仅通用桶有周窗口，然后两桶都有周窗口，再验证完整镜像和空占位不覆盖通用桶。
    for (step, (general, minutes, named, expected)) in [
        ("97", "10080", None, 97.0),
        ("98", "10080", Some("11"), 98.0),
        ("11", "10080", Some("11"), 98.0),
        ("0", "0", None, 98.0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut headers = vec![
            ("x-codex-active-limit".into(), "image_gen".into()),
            ("x-codex-primary-used-percent".into(), "0".into()),
            ("x-image-gen-primary-used-percent".into(), "0".into()),
            ("x-codex-secondary-used-percent".into(), general.into()),
            ("x-codex-secondary-window-minutes".into(), minutes.into()),
        ];
        if let Some(named) = named {
            headers.push(("x-image-gen-secondary-used-percent".into(), named.into()));
            headers.push((
                "x-image-gen-secondary-window-minutes".into(),
                "10080".into(),
            ));
        }
        let rate_limits =
            gateway_protocol::openai::events::parse_image_rate_limit_headers(&headers).unwrap();
        service
            .synchronize_passive_rate_limits(
                &account,
                &[CodexRateLimitObservation {
                    rate_limits,
                    observed_at: now - Duration::from_secs(4 - step as u64),
                }],
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
            .unwrap();
        let saved = store.quota_json(id).unwrap();
        let buckets = &saved["rate_limits_by_limit_id"];
        assert_eq!(
            buckets["codex"]["secondary_window"]["used_percent"],
            json!(expected),
            "step {step}"
        );
        assert_eq!(
            buckets["image_gen"]["primary_window"]["used_percent"],
            json!(0.0)
        );
        assert!(saved["_cpr_bucket_last_used_at"].get("codex").is_none());
    }
}

#[tokio::test]
async fn websocket_additional_rate_limit_resolves_by_name_without_touching_core() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_websocket_additional_limit";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    let service = quota_service(&store);
    let initial_headers = vec![
        ("x-codex-active-limit".to_owned(), "codex".to_owned()),
        ("x-codex-primary-used-percent".to_owned(), "84".to_owned()),
        (
            "x-codex-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-primary-reset-at".to_owned(),
            "1900000000".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-used-percent".to_owned(),
            "0".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-window-minutes".to_owned(),
            "10080".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-reset-at".to_owned(),
            "1900000100".to_owned(),
        ),
        (
            "x-codex-bengalfox-limit-name".to_owned(),
            "GPT-5.3-Codex-Spark".to_owned(),
        ),
    ];
    service
        .synchronize_passive_headers(
            &account,
            &initial_headers,
            SystemTime::now(),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .expect("initial quota metadata");

    let event = json!({
        "type": "codex.rate_limits",
        "plan_type": "pro",
        "rate_limits": {
            "allowed": true,
            "limit_reached": false,
            "primary": {
                "used_percent": 96,
                "window_minutes": 10080,
                "reset_at": 1900000100
            },
            "secondary": null
        },
        "additional_rate_limits": {
            "GPT-5.3-Codex-Spark": {
                "allowed": true,
                "limit_reached": false,
                "primary": {
                    "used_percent": 96,
                    "window_minutes": 10080,
                    "reset_at": 1900000100
                },
                "secondary": null
            }
        },
        "credits": null
    });
    let observation = CodexRateLimitObservation {
        rate_limits: parse_rate_limits_event(&event).expect("WebSocket rate-limit event"),
        observed_at: SystemTime::now(),
    };
    service
        .synchronize_passive_rate_limits(
            &account,
            std::slice::from_ref(&observation),
            QuotaRefreshAuthority::ObserveAccess,
        )
        .await
        .expect("WebSocket passive quota");

    let persisted = store.quota_json(account_id).expect("persisted quota");
    let by_limit_id = persisted["rate_limits_by_limit_id"]
        .as_object()
        .expect("rate-limit map");
    assert_eq!(
        by_limit_id["codex"]["primary_window"]["used_percent"],
        json!(84.0)
    );
    assert_eq!(
        by_limit_id["codex_bengalfox"]["primary_window"]["used_percent"],
        json!(96.0)
    );
    assert_eq!(
        service
            .scheduling_signals(&account)
            .unwrap()
            .shift_usage()
            .map(|usage| usage.used_percent),
        Some(0)
    );
    assert_eq!(persisted["active_limit"], json!("codex_bengalfox"));
    assert_eq!(by_limit_id.len(), 2);
}

#[tokio::test]
async fn quota_refresh_persists_explicit_provider_denial() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_explicit_quota_denial";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .and(header(
            "authorization",
            format!("Bearer token-{account_id}"),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {
                "allowed": false,
                "primary_window": {"used_percent": 8, "reset_at": 1_900_000_000}
            }
        })))
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        server.uri(),
    );

    let snapshot = service
        .refresh_account(account.id())
        .await
        .expect("refresh quota");
    let current = store.account(account_id).expect("updated account");

    assert_eq!(snapshot.fact().remaining_percent(), Some(92));
    assert_eq!(snapshot.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(
        snapshot.quota().evidence(),
        Some(QuotaEvidence::ProviderDenied)
    );
    assert_eq!(
        current.status_projection(SystemTime::now(), None).status,
        AccountStatus::QuotaExhausted
    );
    let persisted = store.quota_json(account_id).expect("persisted quota");
    assert!(
        persisted
            .get("rate_limits_by_limit_id")
            .and_then(|limits| limits.get("codex"))
            .is_some()
    );
    assert!(persisted.get("rate_limit").is_none());
}

#[tokio::test]
async fn quota_endpoint_auth_rejections_do_not_reclassify_credentials_or_quota() {
    for status in [401, 403, 429, 503] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = format!("acct_quota_rejection_{status}");
        create_account(&store, &account_id).await;
        let account = store.account(&account_id).expect("account");
        persist_quota_state(&store, &account, exhausted_quota(None)).await;
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let service = quota_service_with_base_url(
            &store,
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("client"),
            server.uri(),
        );

        assert!(matches!(
            service.refresh_account(account.id()).await,
            Err(CodexCredentialQuotaError::Upstream { .. })
        ));
        let current = store.account(&account_id).expect("preserved account");
        assert_eq!(current.credential_state(), CredentialState::Ready);
        assert_eq!(current.quota().access(), QuotaAccessState::Exhausted);
    }
}

#[tokio::test]
async fn quota_rejection_preserves_status_and_bounded_codes_without_touching_account() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_quota_rejection_detail";
    create_account(&store, account_id).await;
    let mut before = store.account(account_id).unwrap();
    let server = MockServer::start().await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    for (body, expected) in [
        (
            json!({"error":{"code":"token_revoked"}}),
            Some("token_revoked"),
        ),
        (json!({"code":"outer_code"}), Some("outer_code")),
        (
            json!({"error":{"code":"  token_revoked "},"code":"outer"}),
            Some("token_revoked"),
        ),
        (json!({"error":{"code":"raw free text"}}), None),
        (json!({"error":{"code":"x".repeat(65)}}), None),
        (json!({"error":{"code":"错误码"}}), None),
        (json!({"error":{"code":123}}), None),
    ] {
        if before
            .access_token_expires_at()
            .is_some_and(|expiry| expiry <= SystemTime::now())
        {
            gateway_core::account::ProviderAccountStore::delete_account(
                store.as_ref(),
                before.id(),
            )
            .await
            .unwrap();
            create_account(&store, account_id).await;
            before = store.account(account_id).unwrap();
        }
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(401).set_body_json(body))
            .mount(&server)
            .await;
        match service.refresh_account(before.id()).await {
            Err(CodexCredentialQuotaError::Upstream { status, code, .. }) => {
                assert_eq!(status, Some(401));
                assert_eq!(code.as_deref(), expected);
            }
            other => panic!("expected upstream rejection: {other:?}"),
        }
        let current = store.account(account_id).unwrap();
        if expected == Some("token_revoked") {
            assert!(current.access_token_expires_at().unwrap() <= SystemTime::now());
            assert_eq!(current.revision(), before.revision());
            assert_eq!(current.credential_state(), before.credential_state());
            assert_eq!(current.quota(), before.quota());
            assert_eq!(current.last_error_message(), before.last_error_message());
            assert_eq!(current.next_refresh_at(), before.next_refresh_at());
            before = current;
        } else {
            assert_eq!(current, before);
        }
        store
            .repository()
            .load_runtime_credential(&before)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn payment_required_is_authoritative_quota_exhaustion_without_fabricated_usage() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_payment_required";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(402).set_body_json(json!({
            "detail": {"code": "billing_required"}
        })))
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        server.uri(),
    );

    assert!(service.refresh_account(account.id()).await.is_err());
    let current = store.account(account_id).expect("updated account");
    assert_eq!(current.quota().access(), QuotaAccessState::Exhausted);
    assert_eq!(
        current.quota().evidence(),
        Some(QuotaEvidence::PaymentRequired)
    );
    assert!(!store.has_quota(account_id));
}

#[tokio::test]
async fn manual_and_periodic_quota_refresh_share_a_guard_independent_of_oauth() {
    use gateway_core::provider_ports::{
        ProviderLeaseAcquisition, ProviderLeasePort, ProviderLeaseRequest,
        ProviderRefreshLeaseRequest,
    };
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_quota_guard";
    create_account(&store, account_id).await;
    let account = store.account(account_id).unwrap();
    let leases = Arc::new(crate::support::TestLeaseCoordinator::default());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {"allowed": true, "primary_window": {"used_percent": 1}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    )
    .with_leases(leases.clone());
    let acquire = |request| leases.try_acquire(ProviderLeaseRequest::Refresh(request));
    let ProviderLeaseAcquisition::Acquired(_oauth) = acquire(ProviderRefreshLeaseRequest::new(
        account.id().clone(),
        account.revision(),
    ))
    .await
    .unwrap() else {
        panic!("expected an independent OAuth guard")
    };
    let ProviderLeaseAcquisition::Acquired(held) =
        acquire(ProviderRefreshLeaseRequest::quota(&account))
            .await
            .unwrap()
    else {
        panic!("expected a quota guard")
    };
    assert!(matches!(
        service.refresh_account(account.id()).await,
        Err(CodexCredentialQuotaError::Store { .. })
    ));
    let summary = service.synchronize().await.unwrap();
    assert_eq!((summary.transient, summary.updated), (1, 0));
    assert!(server.received_requests().await.unwrap().is_empty());
    held.release().await.unwrap();
    service.refresh_account(account.id()).await.unwrap();
    assert!(store.has_quota(account_id));
    assert!(matches!(
        acquire(ProviderRefreshLeaseRequest::quota(&account))
            .await
            .unwrap(),
        ProviderLeaseAcquisition::Acquired(_)
    ));
}

#[tokio::test]
async fn quota_refresh_preserves_disabled_and_credential_error_facts() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_disabled_credential_error";
    create_account_with_enabled(&store, account_id, false).await;
    let account = store.account(account_id).expect("account");
    persist_credential_state(&store, &account, CredentialState::Expired).await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {"allowed": true, "primary_window": {"used_percent": 1}}
        })))
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        server.uri(),
    );

    service
        .refresh_account(account.id())
        .await
        .expect("refresh quota");
    let current = store.account(account_id).expect("updated account");

    assert!(!current.enabled());
    assert_eq!(current.credential_state(), CredentialState::Expired);
    assert_eq!(current.quota().access(), QuotaAccessState::Allowed);
    assert_eq!(
        current.status_projection(SystemTime::now(), None).status,
        AccountStatus::Disabled
    );
}

#[tokio::test]
async fn quota_retry_rejects_feedback_from_an_older_credential_revision() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_old_quota_response";
    create_account(&store, id).await;
    let original = store.account(id).unwrap();
    let loaded = store
        .load_credential(original.id(), original.revision())
        .await
        .unwrap();
    let service = quota_service(&store);
    let observations = crate::support::quota_header_observations(
        &[
            ("x-codex-primary-used-percent".into(), "95".into()),
            ("x-codex-primary-window-minutes".into(), "300".into()),
        ],
        SystemTime::now(),
    );
    store
        .compare_and_swap_session_data(&original, loaded.credential)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !service
            .synchronize_passive_rate_limits(
                &original,
                &observations,
                QuotaRefreshAuthority::ObserveAccess
            )
            .await
            .unwrap()
    );
    assert!(store.quota_json(id).is_none());
}

#[tokio::test]
async fn refresh_rechecks_a_limit_saved_during_the_quota_read() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_changed_threshold";
    create_account(&store, id).await;
    let account = store.account(id).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {"primary_window": {"limit_window_seconds": 18000, "used_percent": 95}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(&store, reqwest::Client::new(), server.uri());
    let (read, commit) = store.hold_next_quota_read();
    let mut refresh = std::pin::pin!(service.refresh_account(account.id()));
    tokio::select! {
        result = &mut refresh => panic!("refresh completed before configuration: {result:?}"),
        ready = read => ready.unwrap(),
    }
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({"codex:18000s": {"limitPercent": 95}})).unwrap(),
    );
    commit.send(()).unwrap();
    refresh.await.unwrap();
    assert!(store.account(id).unwrap().quota_paused());
}

#[tokio::test]
async fn concurrent_named_usage_preserves_newly_paused_general_window() {
    check_concurrent_named_usage(false).await;
    check_concurrent_named_usage(true).await;
}

async fn check_concurrent_named_usage(named_first: bool) {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_concurrent_threshold";
    create_account(&store, id).await;
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({"codex:18000s": {"limitPercent": 95, "warmup": null}}))
            .unwrap(),
    );
    let account = store.account(id).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rate_limit": {"primary_window": {"limit_window_seconds": 18000, "used_percent": 96}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    let named = [
        (
            "x-codex-bengalfox-primary-used-percent".to_owned(),
            "13".to_owned(),
        ),
        (
            "x-codex-bengalfox-primary-window-minutes".to_owned(),
            "300".to_owned(),
        ),
    ];
    // 刷新先发起，两次读取都看到空快照，按两种顺序提交
    let (read, commit_refresh) = store.hold_next_quota_read();
    let mut refresh = std::pin::pin!(service.refresh_account(account.id()));
    tokio::select! {
        result = &mut refresh => panic!("refresh finished before merge: {result:?}"),
        ready = read => ready.unwrap(),
    }
    let (read, commit_passive) = store.hold_next_quota_read();
    let mut passive = std::pin::pin!(service.synchronize_passive_headers(
        &account,
        &named,
        SystemTime::now(),
        QuotaRefreshAuthority::ObserveAccess
    ));
    tokio::select! {
        result = &mut passive => panic!("passive write finished before merge: {result:?}"),
        ready = read => ready.unwrap(),
    }
    if named_first {
        commit_passive.send(()).unwrap();
        assert!(passive.await.unwrap());
        commit_refresh.send(()).unwrap();
        refresh.await.unwrap();
    } else {
        commit_refresh.send(()).unwrap();
        refresh.await.unwrap();
        assert!(store.account(id).unwrap().quota_paused());
        commit_passive.send(()).unwrap();
        assert!(passive.await.unwrap());
    }

    assert!(store.account(id).unwrap().quota_paused());
    let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
    for (source, percent) in [("codex", 96.0), ("codex_bengalfox", 13.0)] {
        assert!(
            snapshot
                .windows()
                .iter()
                .any(|w| w.source() == source && w.used_percent() == Some(percent))
        );
    }
}

#[tokio::test]
async fn delayed_general_feedback_keeps_newer_metadata_and_recovers_only_on_new_usage() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_late_general";
    create_account(&store, id).await;
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({"codex:18000s": {"limitPercent": 95}})).unwrap(),
    );
    let account = store.account(id).unwrap();
    let latest = SystemTime::now();
    let general = |age, used| {
        crate::support::quota_header_observations(
            &[
                ("x-codex-plan-type".into(), "plus".into()),
                ("x-codex-primary-used-percent".into(), format!("{used}")),
                ("x-codex-primary-window-minutes".into(), "300".into()),
                ("x-codex-bengalfox-primary-used-percent".into(), "7".into()),
                (
                    "x-codex-bengalfox-primary-window-minutes".into(),
                    "300".into(),
                ),
            ],
            latest - Duration::from_secs(age),
        )
    };
    let named = crate::support::quota_header_observations(
        &[
            ("x-codex-plan-type".into(), "pro".into()),
            ("x-codex-bengalfox-primary-used-percent".into(), "13".into()),
            (
                "x-codex-bengalfox-primary-window-minutes".into(),
                "300".into(),
            ),
        ],
        latest,
    );
    let service = quota_service(&store);
    let initial = [general(5, 94), named].concat();
    assert!(
        service
            .synchronize_passive_rate_limits(
                &account,
                &initial,
                QuotaRefreshAuthority::ObserveAccess
            )
            .await
            .unwrap()
    );
    for (age, used, applied, paused) in [
        (3, 95, true, true),
        (4, 94, false, true),
        (1, 94, true, false),
        (2, 96, false, false),
    ] {
        let service = quota_service(&store);
        assert_eq!(
            service
                .synchronize_passive_rate_limits(
                    &account,
                    &general(age, used),
                    QuotaRefreshAuthority::ObserveAccess
                )
                .await
                .unwrap(),
            applied
        );
        let current = store.account(id).unwrap();
        assert_eq!(current.quota_paused(), paused);
        assert_eq!(current.plan_type(), Some("pro"));
        let snapshot = service.read_account(account.id()).await.unwrap().unwrap();
        assert_eq!(snapshot.observed_at(), latest);
        assert!(snapshot.windows().iter().any(|window| {
            window.source() == "codex_bengalfox" && window.used_percent() == Some(13.0)
        }));
    }
}

#[tokio::test]
async fn partial_update_in_the_same_stream_keeps_the_other_windows_limit() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_partial_stream";
    create_account(&store, id).await;
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({
            "codex:18000s": {"limitPercent": 95},
            "codex:604800s": {"limitPercent": 98}
        }))
        .unwrap(),
    );
    let account = store.account(id).unwrap();
    let service = quota_service(&store);
    let reading = |minutes, used| CodexRateLimitObservation {
        observed_at: SystemTime::now(),
        rate_limits: parse_rate_limits_event(&json!({
            "type": "codex.rate_limits",
            "rate_limits": {"primary": {"used_percent": used, "window_minutes": minutes}}
        }))
        .unwrap(),
    };
    let stream = [reading(300, 95), reading(10080, 97)];
    service
        .synchronize_passive_rate_limits(&account, &stream, QuotaRefreshAuthority::ObserveAccess)
        .await
        .unwrap();
    assert!(store.account(id).unwrap().quota_paused());
    let recovered = [reading(300, 94)];
    service
        .synchronize_passive_rate_limits(&account, &recovered, QuotaRefreshAuthority::ObserveAccess)
        .await
        .unwrap();
    assert!(!store.account(id).unwrap().quota_paused());
}

#[tokio::test]
async fn missing_window_keeps_its_confirmed_limit_across_refresh_and_restart() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_partial_threshold";
    create_account(&store, id).await;
    store.set_quota_settings(
        id,
        serde_json::from_value(json!({"codex:604800s": {"limitPercent": 95, "warmup": null}}))
            .unwrap(),
    );
    let server = MockServer::start().await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    for (rate, blocked) in [
        (
            json!({"secondary_window":{"limit_window_seconds":604800,"used_percent":95}}),
            true,
        ),
        (
            json!({"primary_window":{"limit_window_seconds":18000,"used_percent":8}}),
            true,
        ),
        (
            json!({"secondary_window":{"limit_window_seconds":604800,"used_percent":0}}),
            false,
        ),
    ] {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/codex/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "rate_limit": rate,
                "_cpr_weekly_readings": [{"percent": 100, "expires_at": null}]
            })))
            .mount(&server)
            .await;
        if blocked {
            service
                .refresh_account(store.account(id).unwrap().id())
                .await
                .unwrap();
        } else {
            let result = service.synchronize().await.unwrap();
            assert_eq!(result.updated, 1);
        }
        let account = store.account(id).unwrap();
        let restarted = quota_service(&store);
        restarted
            .prepare_scheduling(std::slice::from_ref(&account))
            .await;
        assert_eq!(
            account.status_projection(SystemTime::now(), None).status == AccountStatus::QuotaPaused,
            blocked
        );
        for source in [&service, &restarted] {
            assert_eq!(
                source
                    .scheduling_signals(&account)
                    .and_then(|q| q.shift_usage().map(|usage| usage.used_percent)),
                Some(0)
            );
        }
    }
}

#[tokio::test]
async fn manual_quota_revocation_expires_only_the_access_token_and_preserves_diagnostics() {
    let store = Arc::new(MemoryAccountStore::default());
    let account_id = "acct_quota_rejection_detail";
    create_account(&store, account_id).await;
    let account = store.account(account_id).expect("account");
    persist_quota_state(&store, &account, exhausted_quota(None)).await;
    let before = store.account(account_id).expect("account before rejection");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": {
                "code": "token_revoked",
                "message": "Encountered invalidated oauth token for user, failing request"
            }
        })))
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client"),
        server.uri(),
    );

    match service.refresh_account(account.id()).await {
        Err(CodexCredentialQuotaError::Upstream { status, code, .. }) => {
            assert_eq!(status, Some(401));
            assert_eq!(code.as_deref(), Some("token_revoked"));
        }
        other => panic!("expected upstream rejection, got {other:?}"),
    }
    let current = store.account(account_id).expect("account after revocation");
    assert_eq!(current.revision(), before.revision());
    assert_eq!(current.quota(), before.quota());
    assert_eq!(current.credential_state(), before.credential_state());
    assert_eq!(current.next_refresh_at(), before.next_refresh_at());
    assert!(current.has_refresh_token());
    let status = current.status_projection(SystemTime::now(), None);
    assert_eq!(status.status, AccountStatus::Error);
    assert_eq!(
        status.error_reason,
        Some(gateway_core::account::AccountErrorReason::AccessTokenExpired)
    );
}

#[tokio::test]
async fn quota_background_operations_use_current_global_identity_and_recover_from_invalid_profile()
{
    use gateway_core::account::OpaqueProviderData;
    let server = MockServer::start().await;
    for (endpoint, body) in [
        (
            "/api/codex/usage",
            json!({"rate_limit":{"allowed":true,"primary_window":{"used_percent":10}}}),
        ),
        (
            "/api/codex/rate-limit-reset-credits",
            json!({"available_count":0,"credits":[]}),
        ),
        (
            "/api/codex/rate-limit-reset-credits/consume",
            json!({"code":"reset","credit":{"id":"test-credit","reset_type":"codex_rate_limits"}}),
        ),
    ] {
        Mock::given(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
    }
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_global_identity").await;
    let account = store.account("acct_global_identity").unwrap();
    let document =
        |value: serde_json::Value| OpaqueProviderData::new(value.as_object().unwrap().clone());
    let policy = Arc::new(crate::support::RequestProfileRuntimePolicy(
        std::sync::Mutex::new(document(json!({"mode":"custom","userAgent":"invalid"}))),
    ));
    let service = CodexCredentialQuotaService::new(
        store.repository(),
        wire_profile(),
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
        Arc::new(crate::support::MemoryCooldownPort::new()),
    )
    .with_runtime_policy(policy.clone())
    .with_initial_sync_delays(Arc::new(|| Duration::ZERO));
    assert!(matches!(
        service.synchronize().await,
        Err(CodexCredentialQuotaError::Profile(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
    for os in ["27.0.1", "27.0.2"] {
        let ua = format!("codex_cli_rs/0.170.0 (Mac OS {os}; arm64) global-test");
        *policy.0.lock().unwrap() = document(json!({"mode":"custom","userAgent":ua}));
        let before = server.received_requests().await.unwrap().len();
        if os == "27.0.1" {
            assert_eq!(service.synchronize().await.unwrap().updated, 1);
        } else {
            service.refresh_account(account.id()).await.unwrap();
        }
        service.list_reset_credits(account.id()).await.unwrap();
        service
            .consume_reset_credit(account.id(), Some("test-credit"), uuid::Uuid::new_v4())
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len() - before, 3);
        for request in &requests[before..] {
            assert_eq!(request.headers["user-agent"], ua);
            for name in [
                "originator",
                "oai-did",
                "x-openai-web-frontend",
                "oai-app-brand",
                "x-openai-codex-pricing-chooser",
            ] {
                assert!(!request.headers.contains_key(name), "unexpected {name}");
            }
        }
    }
}

#[tokio::test]
async fn shutdown_interrupts_pending_usage_and_preserves_completed_observations() {
    let store = Arc::new(MemoryAccountStore::default());
    for id in ["acct_quota_a", "acct_quota_b", "acct_quota_c"] {
        create_account(&store, id).await;
    }
    let server = MockServer::start().await;
    let second = Arc::new(tokio::sync::Notify::new());
    let received = second.clone();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let usage = json!({"rate_limit":{"allowed":true,"primary_window":{"used_percent":10,"limit_window_seconds":18000,"reset_at":2_000_000_000}}});
    Mock::given(method("GET"))
        .and(path("/api/codex/usage"))
        .respond_with(move |_: &wiremock::Request| {
            let response = ResponseTemplate::new(200).set_body_json(&usage);
            if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                received.notify_one();
                return response.set_delay(Duration::from_secs(60));
            }
            response
        })
        .mount(&server)
        .await;
    let service = quota_service_with_base_url(
        &store,
        reqwest::Client::builder().no_proxy().build().unwrap(),
        server.uri(),
    );
    let cancellation = gateway_core::lifecycle::CancellationToken::new();
    let cycle = service.synchronize_until(SystemTime::now(), &cancellation);
    let stop = async {
        second.notified().await;
        cancellation.cancel();
    };
    let (summary, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(cycle, stop) })
            .await
            .expect("shutdown while upstream is pending");
    assert_eq!(summary.unwrap().updated, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    let ids = ["acct_quota_a", "acct_quota_b", "acct_quota_c"]
        .map(|id| store.account(id).unwrap().id().clone());
    let observed = store.get_quotas(&ids).await.unwrap();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].account_id, ids[0]);
    assert_eq!(service.synchronize().await.unwrap().updated, 2);
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
    assert_eq!(store.get_quotas(&ids).await.unwrap().len(), 3);
}
