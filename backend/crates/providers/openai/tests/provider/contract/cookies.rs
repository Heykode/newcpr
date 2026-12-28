//! 验证真实响应头只写回一次，流内失败不重复处理 Cookie

use super::*;
use gateway_core::account::FastMode;

fn cookie_services(
    store: &Arc<MemoryAccountStore>,
    base_url: String,
) -> (
    Arc<CodexProvider>,
    Arc<CodexCredentialSelector>,
    Arc<CodexCredentialCatalogService>,
) {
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
    let provider = Arc::new(
        CodexProvider::new(
            selector.clone(),
            catalog.clone(),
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
    );
    (provider, selector, catalog)
}

async fn send_fast(provider: &Arc<CodexProvider>, request: &str) {
    let mut stream = Arc::clone(provider)
        .execute(
            super::fast_mode::fast_request(http_generate_operation(), FastMode::Enabled, true),
            context(request, CancellationToken::new()),
        )
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
}

#[tokio::test]
async fn credential_cookie_capture_and_deletion_keep_confirmed_fast_without_refetching() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_provider_contract";
    create_account(&store, id).await;
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/codex/models")).respond_with(ResponseTemplate::new(200)
        .set_body_json(json!({"models":[{"slug":"gpt-5.4","display_name":"Test","service_tiers":[{"id":"priority","name":"Fast","description":"Fast"}]}]}))).expect(1).mount(&server).await;
    let (provider, selector, catalog) = cookie_services(&store, server.uri());
    let scope = contract_account_scope();
    catalog.refresh_catalogs().await.unwrap();
    let before = catalog.client_model_catalog(&scope).await.unwrap();
    let original = store.account(id).unwrap();
    let completed = json!({"type":"response.completed","response":{
        "id":"resp_cookie_catalog","model":"gpt-5.4","status":"completed","output":[]}});
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!("event: response.completed\ndata: {completed}\n\n")),
        )
        .expect(3)
        .mount(&server)
        .await;

    let origin = url::Url::parse(&server.uri()).unwrap();
    // 让下一条请求在数据库已提交、内存尚未发布的窗口入场，不靠 sleep 命中竞态
    let (committed, resume) = store.after_cookie_commit.hold();
    let cookie = ["oai-did=fixture; Path=/; Max-Age=3600".to_owned()];
    let writer = selector.capture_response_cookies(&original, None, &origin, &cookie);
    let reader = async {
        committed.await.unwrap();
        let invalidate = catalog.invalidate_accounts(std::slice::from_ref(original.id()));
        tokio::pin!(invalidate);
        assert!(futures::poll!(&mut invalidate).is_pending());
        let read = catalog.client_model_catalog(&scope);
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
        let next_request = send_fast(&provider, "req_racing_cookie");
        tokio::pin!(next_request);
        assert!(futures::poll!(&mut next_request).is_pending());
        resume.send(()).unwrap();
        invalidate.await.unwrap();
        assert_eq!(read.await.unwrap(), before);
        next_request.await;
    };
    let (captured, ()) = tokio::join!(writer, reader);
    assert!(captured.unwrap().credential_revision.is_some());
    for (i, request) in ["req_after_capture", "req_after_clear"]
        .into_iter()
        .enumerate()
    {
        let account = store.account(id).unwrap();
        assert_eq!(
            account.revision().get(),
            original.revision().get() + 1 + i as u64
        );
        assert_eq!(catalog.client_model_catalog(&scope).await.unwrap(), before);
        send_fast(&provider, request).await;
        if i == 0 {
            selector
                .capture_response_cookies(
                    &account,
                    None,
                    &origin,
                    &["oai-did=; Max-Age=0; Path=/".to_owned()],
                )
                .await
                .unwrap();
        }
    }
    catalog.refresh_catalogs().await.unwrap();
    let (_, _, restarted) = cookie_services(&store, server.uri());
    restarted.restore().await.unwrap();
    assert_eq!(
        restarted.client_model_catalog(&scope).await.unwrap(),
        before
    );
    let sent = server.received_requests().await.unwrap();
    assert_eq!(
        sent.iter().filter(|r| r.method.as_str() == "GET").count(),
        1
    );
    let tiers: Vec<_> = sent
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .map(|r| captured_request_body(r)["service_tier"].clone())
        .collect();
    assert_eq!(
        tiers,
        [json!("priority"), json!("priority"), json!("priority")]
    );
    server.verify().await;
}

#[tokio::test]
async fn cookie_update_fences_a_late_catalog_write_without_losing_confirmed_models() {
    use provider_openai::credential::CodexCredentialCatalogError;
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_provider_contract";
    create_account(&store, id).await;
    let server = MockServer::start().await;
    let (_, selector, catalog) = cookie_services(&store, server.uri());
    let captured: std::sync::atomic::AtomicUsize = Default::default();
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(move |_: &wiremock::Request| {
            let slug = match captured.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => "confirmed",
                1 => "stale",
                _ => "retried",
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"models":[{"slug":slug,"display_name":slug}]}))
        })
        .expect(3)
        .mount(&server)
        .await;
    catalog.refresh_catalogs().await.unwrap();
    let original = store.account(id).unwrap();
    let (held, release) = store.before_catalog_write.hold();
    let racing = catalog.refresh_account_catalog(original.id());
    let rotate = async {
        held.await.unwrap();
        selector
            .capture_response_cookies(
                &original,
                None,
                &url::Url::parse(&server.uri()).unwrap(),
                &["oai-did=synthetic; Path=/; Max-Age=3600".to_owned()],
            )
            .await
            .unwrap();
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(racing, rotate);
    assert!(matches!(
        result,
        Err(CodexCredentialCatalogError::ConcurrentUpdate)
    ));
    let current = store.account(id).unwrap();
    assert_eq!(
        catalog.cached_account_models(&current).unwrap().unwrap(),
        ["confirmed"]
    );
    assert_eq!(
        catalog
            .refresh_account_catalog(current.id())
            .await
            .unwrap()
            .models(),
        ["retried"]
    );
    server.verify().await;
}

#[tokio::test]
async fn cookie_capture_does_not_discard_another_accounts_concurrent_catalog() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_cookie_primary";
    let peer_id = "acct_cookie_peer";
    create_account(&store, id).await;
    create_account(&store, peer_id).await;
    let server = MockServer::start().await;
    let (_, selector, catalog) = cookie_services(&store, server.uri());
    let calls = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(move |_: &wiremock::Request| {
            let slug = if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                "first"
            } else {
                "updated"
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"models":[{"slug":slug,"display_name":slug}]}))
        })
        .expect(3)
        .mount(&server)
        .await;
    catalog.refresh_catalogs().await.unwrap();
    let old = store.account(id).unwrap();
    let peer = store.account(peer_id).unwrap();
    let (held, resume) = store.before_catalog_write.hold();
    let refresh = catalog.refresh_account_catalog(peer.id());
    let capture = async {
        held.await.unwrap();
        selector
            .capture_response_cookies(
                &old,
                None,
                &url::Url::parse(&server.uri()).unwrap(),
                &["oai-did=synthetic; Path=/".into()],
            )
            .await
            .unwrap();
        resume.send(()).unwrap();
    };
    let (refreshed, ()) = tokio::join!(refresh, capture);
    assert_eq!(refreshed.unwrap().models(), ["updated"]);
    assert_eq!(
        catalog.cached_account_models(&peer).unwrap().unwrap(),
        ["updated"]
    );
    server.verify().await;
}

#[tokio::test]
async fn persisted_catalog_refresh_survives_cookie_updates_before_publication() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_provider_contract";
    create_account(&store, id).await;
    let server = MockServer::start().await;
    let requests = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(move |_: &wiremock::Request| {
            let slug = match requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => "initial",
                _ => "updated",
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"models":[{"slug":slug,"display_name":slug}]}))
        })
        .expect(2)
        .mount(&server)
        .await;
    let (_, selector, catalog) = cookie_services(&store, server.uri());
    catalog.refresh_catalogs().await.unwrap();
    let original = store.account(id).unwrap();
    let (persisted, release) = store.after_catalog_write.hold();
    let refresh = catalog.refresh_account_catalog(original.id());
    let rotate = async {
        persisted.await.unwrap();
        let origin = url::Url::parse(&server.uri()).unwrap();
        for value in ["first", "second"] {
            selector
                .capture_response_cookies(
                    &store.account(id).unwrap(),
                    None,
                    &origin,
                    &[format!("oai-did={value}; Path=/")],
                )
                .await
                .unwrap();
        }
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(refresh, rotate);
    assert_eq!(result.unwrap().models(), ["updated"]);
    let current = store.account(id).unwrap();
    assert_eq!(current.revision().get(), original.revision().get() + 2);
    let (_, _, restored) = cookie_services(&store, server.uri());
    restored.restore().await.unwrap();
    for service in [&catalog, &restored] {
        assert_eq!(
            service.cached_account_models(&current).unwrap().unwrap(),
            ["updated"]
        );
        assert!(service.cached_account_models(&original).unwrap().is_none());
    }
    server.verify().await;
}

#[tokio::test]
async fn standalone_search_replays_cloudflare_cookies_without_rotating_the_credential() {
    let store = Arc::new(MemoryAccountStore::default());
    let id = "acct_provider_contract";
    create_account(&store, id).await;
    let original = store.account(id).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/codex/alpha/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header(
                    "set-cookie",
                    "cf_clearance=fixture; Path=/codex; Max-Age=3600",
                )
                .set_body_json(json!({"output":"result"})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let (provider, _, _) = cookie_services(&store, server.uri());
    for request_id in ["req_search_first", "req_search_next"] {
        let payload = RawJsonPayload::new(
            "openai",
            Bytes::from_static(br#"{"commands":{"search_query":[{"q":"test"}]}}"#),
        )
        .unwrap();
        let operation = Operation::Search(StandaloneSearchRequest::from_raw_json(payload));
        let mut stream = provider
            .clone()
            .execute(
                planned_provider_endpoint_request("openai", operation),
                context(request_id, CancellationToken::new()),
            )
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.expect("search event");
        }
    }
    let sent = server.received_requests().await.unwrap();
    assert!(!sent[0].headers.contains_key("cookie"));
    assert_eq!(sent[1].headers["cookie"], "cf_clearance=fixture");
    let current = store.account(id).unwrap();
    assert_eq!(current.revision(), original.revision());
    assert!(
        store
            .repository()
            .load_complete_data(&current)
            .await
            .unwrap()
            .cookies()
            .is_empty()
    );
}
