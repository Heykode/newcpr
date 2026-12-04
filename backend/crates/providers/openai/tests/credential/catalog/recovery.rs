//! 官方目录退避和慢速响应合同，使用本地账号身份与出口。
use super::*;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn failed_catalog_write_keeps_the_snapshot_and_retries_without_account_backoff() {
    let store = Arc::new(MemoryAccountStore::default());
    let account = seed_account(&store, "acct_write").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(SequencedCatalogResponder {
            calls: Arc::new(AtomicUsize::new(0)),
            bodies: [
                br#"{"models":[{"slug":"before","display_name":"Before"}]}"#,
                br#"{"models":[{"slug":"after","display_name":"After"}]}"#,
            ],
        })
        .expect(3)
        .mount(&server)
        .await;
    let service = service_with_catalog_cache(&store, server.uri(), catalog_cache());
    service.refresh_catalogs().await.unwrap();
    service.observe_response_etag(&account, "updated").unwrap();
    store.fail_catalog_write.store(true, Ordering::SeqCst);
    assert!(matches!(
        service.refresh_catalogs().await,
        Err(CodexCredentialCatalogError::Store(_))
    ));
    assert_eq!(
        service.cached_account_models(&account).unwrap().unwrap(),
        ["before"]
    );
    store.fail_catalog_write.store(false, Ordering::SeqCst);
    service.refresh_catalogs().await.unwrap();
    assert_eq!(
        service.cached_account_models(&account).unwrap().unwrap(),
        ["after"]
    );
    server.verify().await;
}

#[tokio::test]
async fn manual_catalog_recovery_releases_backoff_and_keeps_a_newer_etag() {
    let store = Arc::new(MemoryAccountStore::default());
    let account = seed_account(&store, "acct_manual").await;
    let healthy = seed_account(&store, "acct_healthy").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .and(header("chatgpt-account-id", "chatgpt-acct_manual"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", r#""v1""#)
                .set_body_raw(OFFICIAL_FIXTURE, "application/json"),
        )
        .expect(4)
        .mount(&server)
        .await;
    let service = service_with_catalog_cache(&store, server.uri(), catalog_cache());
    service.refresh_catalogs().await.unwrap();
    assert!(service.observe_response_etag(&account, "v2").unwrap());
    assert!(
        service
            .observe_response_etag(&healthy, "healthy-change")
            .unwrap()
    );
    service.wait_for_refresh().await;
    service.refresh_catalogs().await.unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    assert!(service.cached_account_models(&account).unwrap().is_none());
    service.refresh_account_catalog(account.id()).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        service.wait_for_refresh(),
    )
    .await
    .unwrap();
    service.refresh_catalogs().await.unwrap();
    assert!(!service.observe_response_etag(&account, "v2").unwrap());
    server.verify().await;
}

#[tokio::test]
async fn periodic_failure_arms_an_idle_catalog_worker_without_an_etag() {
    use std::time::Duration;
    let store = Arc::new(MemoryAccountStore::default());
    let account = seed_account(&store, "acct_periodic").await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(OFFICIAL_FIXTURE, "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    let service = service_with_catalog_cache(&store, server.uri(), catalog_cache());
    let wake = service.wait_for_refresh();
    tokio::pin!(wake);
    tokio::select! {
        biased;
        () = &mut wake => panic!("idle worker woke without a due account"),
        result = service.refresh_catalogs() => result.unwrap(),
    }
    tokio::time::pause();
    assert!(
        tokio::time::timeout(Duration::from_secs(59), &mut wake)
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(2), wake)
        .await
        .expect("periodic failure must arm the retry");
    tokio::time::resume();
    service.refresh_catalogs().await.unwrap();
    assert!(service.cached_account_models(&account).unwrap().is_some());
    server.verify().await;
}

async fn accept_catalog_request(listener: &TcpListener) -> TcpStream {
    let (socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("expected an upstream catalog request")
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("GET /codex/models?"));
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            return reader.into_inner();
        }
    }
}

const PARTIAL_CATALOG: &[u8] = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{";

async fn stalled_catalog<T>(
    listener: &TcpListener,
    request: impl Future<Output = T>,
    partial_body: bool,
) -> (T, u64) {
    tokio::pin!(request);
    let mut socket = tokio::select! {
        _ = &mut request => panic!("catalog request ended before reaching the upstream"),
        socket = accept_catalog_request(listener) => socket,
    };
    if partial_body {
        socket.write_all(PARTIAL_CATALOG).await.unwrap();
    }
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(35), request)
        .await
        .expect("stalled catalog request must release the connection");
    let elapsed = start.elapsed().as_secs();
    tokio::time::resume();
    (result, elapsed)
}

async fn send_slow_catalog(listener: &TcpListener) {
    let mut socket = accept_catalog_request(listener).await;
    socket.write_all(PARTIAL_CATALOG).await.unwrap();
    for chunk in [
        br#""models":"#.as_slice(),
        b"[",
        br#"{"slug":"#,
        br#""slow","#,
        br#""display_name":"#,
        br#""Slow"}"#,
        b"]}",
    ] {
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(20)).await;
        tokio::time::resume();
        socket.write_all(chunk).await.unwrap();
    }
}

#[tokio::test]
async fn discovery_times_out_but_a_due_retry_can_publish_a_slow_catalog() {
    let store = Arc::new(MemoryAccountStore::default());
    let account = seed_account(&store, "acct_slow_retry").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let service = service_with_catalog_cache(&store, url, catalog_cache());

    let (scan, elapsed) = stalled_catalog(&listener, service.refresh_catalogs(), true).await;
    scan.unwrap();
    assert!((14..=15).contains(&elapsed));
    assert!(service.cached_account_models(&account).unwrap().is_none());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    let (retry, ()) = tokio::join!(service.refresh_catalogs(), send_slow_catalog(&listener));
    retry.unwrap();
    assert_eq!(
        service.cached_account_models(&account).unwrap().unwrap(),
        ["slow"]
    );
}

#[tokio::test]
async fn manual_refresh_tracks_body_progress_and_keeps_the_catalog_on_stall() {
    let store = Arc::new(MemoryAccountStore::default());
    let account = seed_account(&store, "acct_slow_manual").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let service = service_with_catalog_cache(&store, url, catalog_cache());
    let (miss, elapsed) = stalled_catalog(
        &listener,
        service.cached_or_refresh_account_catalog(&account),
        true,
    )
    .await;
    assert!(matches!(
        miss,
        Err(CodexCredentialCatalogError::Upstream { .. })
    ));
    assert!((14..=15).contains(&elapsed));

    let (refresh, ()) = tokio::join!(
        service.refresh_account_catalog(account.id()),
        send_slow_catalog(&listener)
    );
    assert_eq!(refresh.unwrap().models(), ["slow"]);
    for partial_body in [false, true] {
        let (refresh, elapsed) = stalled_catalog(
            &listener,
            service.refresh_account_catalog(account.id()),
            partial_body,
        )
        .await;
        assert!(matches!(
            refresh,
            Err(CodexCredentialCatalogError::Upstream { .. })
        ));
        assert!((29..=30).contains(&elapsed));
        assert_eq!(
            service.cached_account_models(&account).unwrap().unwrap(),
            ["slow"]
        );
    }
}
