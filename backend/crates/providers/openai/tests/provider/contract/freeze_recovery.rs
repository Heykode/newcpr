//! 验证真实响应头只写回一次，流内失败不重复处理 Cookie

use super::*;
use gateway_core::engine::probe::AccountProbeTarget;

fn cookie_provider(store: &Arc<MemoryAccountStore>, base_url: String) -> Arc<CodexProvider> {
    let profile = wire_profile();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let leases = Arc::new(TestLeaseCoordinator::default());
    let cooldowns = Arc::new(MemoryCooldownPort::new());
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
    let feedback = Arc::new(AccountFeedbackStats::default());
    let selector = Arc::new(CodexCredentialSelector::new(
        ProviderKind::new("openai").unwrap(),
        store.repository(),
        leases,
        Arc::new(MemorySessionAffinity::default()),
        Arc::new(MemorySessionExclusions::default()),
        Arc::clone(&quota),
        Arc::clone(&catalog),
        cooldowns,
        Arc::clone(&feedback),
        // 测试仅允许本机模拟上游，生产 Cookie 白名单不放宽
        CodexCookiePolicy::new(["cf_clearance", "oai-did"], ["127.0.0.1"]).unwrap(),
    ));
    Arc::new(
        CodexProvider::new(
            selector,
            catalog,
            quota,
            feedback,
            http,
            profile,
            base_url,
            Arc::new(CodexWebSocketPool::default()),
            0,
            gateway_core::time::DeploymentTimeZone::default(),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn automatic_recovery_uses_the_lowest_advertised_effort_only() {
    for (levels, expected) in [
        (Some(vec!["high", "minimal", "low"]), json!("minimal")),
        (Some(vec!["medium", "low"]), json!("low")),
        (Some(vec!["low", "none"]), json!("none")),
        (Some(vec![]), Value::Null),
        (None, json!("none")),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let id = "acct_provider_contract";
        create_account(&store, id).await;
        let levels = levels.map(|levels| {
            levels
                .into_iter()
                .map(|effort| json!({"effort":effort}))
                .collect::<Vec<_>>()
        });
        super::reasoning_effort::save_catalog(
            &store,
            id,
            json!({"models":[
                {"slug":"gpt-5.4","display_name":"target","supported_reasoning_levels":levels}
            ]}),
        )
        .await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
            )
            .expect(2)
            .mount(&server)
            .await;
        let (provider, _, catalog) = provider_services_with_profile(
            &store,
            Arc::default(),
            server.uri(),
            Arc::default(),
            0,
            wire_profile(),
        );
        catalog.restore().await.unwrap();
        let account = store.account(id).unwrap().id().clone();
        for target in [
            AccountProbeTarget::FreezeRecovery(account.clone()),
            AccountProbeTarget::ConnectionTest(account),
        ] {
            let mut stream = provider
                .execute(
                    planned_request("openai", http_generate_operation()),
                    probe_context("req_model_quota_effort", target),
                )
                .await
                .unwrap();
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
        }
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            captured_request_body(&requests[0])["reasoning"]["effort"],
            expected
        );
        assert_eq!(
            captured_request_body(&requests[1])["reasoning"]["effort"],
            Value::Null
        );
    }
}

#[tokio::test]
async fn freeze_recovery_receives_upstream_outcome_without_rotating_response_cookies() {
    let completed_sse = format!(
        "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_scope_capture\",\"model\":\"gpt-5.4\"}}}}\n\n{CAPTURE_COMPLETED_SSE}"
    );
    for (status, content_type, body) in [
        (
            400,
            "application/json",
            r#"{"error":{"message":"invalid model","type":"invalid_request_error"}}"#,
        ),
        (200, "text/event-stream", completed_sse.as_str()),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        let account_id = "acct_provider_contract";
        create_account(&store, account_id).await;
        let original = store.account(account_id).unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("content-type", content_type)
                    .insert_header("set-cookie", "oai-did=changed; Path=/; Max-Age=3600")
                    .set_body_string(body),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut stream = cookie_provider(&store, server.uri())
            .execute(
                planned_request("openai", http_generate_operation()),
                probe_context(
                    "req_freeze_recovery",
                    AccountProbeTarget::FreezeRecovery(original.id().clone()),
                ),
            )
            .await
            .unwrap();
        let mut completed = false;
        let mut rejected = None;
        while let Some(event) = stream.next().await {
            match event {
                Ok(event) => {
                    completed |= event
                        .canonical_facts()
                        .iter()
                        .any(|fact| matches!(fact, GatewayEvent::Completed(_)))
                }
                Err(error) => {
                    assert_eq!(status, 400, "expected a completed probe: {error:?}");
                    rejected = error.upstream_status();
                    break;
                }
            }
        }
        assert_eq!(completed, status == 200);
        assert_eq!(rejected, (status == 400).then_some(400));
        assert_eq!(
            store.account(account_id).unwrap().revision(),
            original.revision()
        );
    }
}
