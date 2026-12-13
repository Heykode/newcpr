use super::precommit::stream_failure;
use super::*;
use gateway_core::error::TransientRetryPolicy;

#[tokio::test]
async fn refused_http_connection_requests_bounded_same_account_recovery() {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let mut stream = provider_with_base_url(&store, base)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_connection_refused", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.replay_is_safe());
    assert!(!error.retry_is_prohibited());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountConnectionRetry {
            transport: AttemptTransport::Fallback
        })
    ));
}

pub(super) fn isolated_native_tls() -> bool {
    const CHILD: &str = "CPR_TEST_TLS_RECOVERY_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, "1")
        .env_remove(provider_openai::transport::tls::CODEX_CA_CERT_ENV)
        .env_remove(provider_openai::transport::tls::SSL_CERT_FILE_ENV)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    true
}

#[derive(Clone, Copy)]
pub(super) enum HandshakeFailure {
    #[cfg(target_os = "linux")]
    Eof,
    #[cfg(target_os = "linux")]
    Reset,
    Alert,
}

pub(super) async fn reject_handshake(mut socket: TcpStream, failure: HandshakeFailure) {
    let mut header = [0_u8; 5];
    socket.read_exact(&mut header).await.unwrap();
    assert_eq!(header[0], 22);
    let mut hello = vec![0; usize::from(u16::from_be_bytes([header[3], header[4]]))];
    socket.read_exact(&mut hello).await.unwrap();
    assert_eq!(hello[0], 1, "expected ClientHello");
    match failure {
        #[cfg(target_os = "linux")]
        HandshakeFailure::Eof => socket.shutdown().await.unwrap(),
        #[cfg(target_os = "linux")]
        HandshakeFailure::Reset => socket.set_zero_linger().unwrap(),
        HandshakeFailure::Alert => {
            socket.write_all(&[21, 3, 3, 0, 2, 2, 40]).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    }
}

async fn handshake_failure(
    failure: HandshakeFailure,
    via_proxy: bool,
) -> gateway_core::error::ProviderError {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = if via_proxy {
        store.set_outbound_proxy(
            "acct_provider_contract",
            gateway_core::account::OutboundProxy::parse(&format!("http://{addr}")).unwrap(),
        );
        "https://upstream.invalid".to_owned()
    } else {
        format!("https://localhost:{}", addr.port())
    };
    let server = tokio::spawn(async move {
        let (mut socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        if via_proxy {
            assert!(
                capture_http_request(&mut socket)
                    .await
                    .starts_with(b"CONNECT ")
            );
            socket
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
        }
        reject_handshake(socket, failure).await;
    });
    let mut stream = provider_with_base_url(&store, base)
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_tls_recovery", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    error
}

#[tokio::test]
async fn handshake_alert_never_requests_recovery() {
    if isolated_native_tls() {
        return;
    }
    let error = handshake_failure(HandshakeFailure::Alert, false).await;
    #[cfg(target_os = "linux")]
    assert!(error.error_details().unwrap().contains("handshake failure"));
    assert!(error.retry_is_prohibited());
    assert!(error.pre_delivery_retry().is_none());
}

#[tokio::test]
async fn untrusted_certificate_never_requests_recovery() {
    if isolated_native_tls() {
        return;
    }
    for source_bound in [false, true] {
        check_untrusted_certificate(source_bound).await;
    }
}

async fn check_untrusted_certificate(source_bound: bool) {
    use openssl::{
        asn1::Asn1Time,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        ssl::{SslAcceptor, SslMethod},
        x509::{X509, X509NameBuilder},
    };
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "localhost").unwrap();
    let name = name.build();
    let mut certificate = X509::builder().unwrap();
    certificate.set_version(2).unwrap();
    certificate.set_subject_name(&name).unwrap();
    certificate.set_issuer_name(&name).unwrap();
    certificate.set_pubkey(&key).unwrap();
    certificate
        .set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    certificate
        .set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    certificate.sign(&key, MessageDigest::sha256()).unwrap();
    let mut acceptor = SslAcceptor::mozilla_intermediate(SslMethod::tls()).unwrap();
    acceptor.set_private_key(&key).unwrap();
    acceptor.set_certificate(&certificate.build()).unwrap();
    let acceptor = acceptor.build();
    let listener = std::net::TcpListener::bind(if source_bound {
        "[::1]:0"
    } else {
        "127.0.0.1:0"
    })
    .unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = TcpListener::from_std(listener).unwrap();
    let base = if source_bound {
        format!("https://{}", listener.local_addr().unwrap())
    } else {
        format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        )
    };
    let server = tokio::spawn(async move {
        let (socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut stream = tokio_openssl::SslStream::new(
            openssl::ssl::Ssl::new(acceptor.context()).unwrap(),
            socket,
        )
        .unwrap();
        assert!(
            timeout(
                Duration::from_secs(5),
                std::pin::Pin::new(&mut stream).accept()
            )
            .await
            .unwrap()
            .is_err()
        );
    });
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, "acct_provider_contract").await;
    let mut provider = provider_with_base_url(&store, base);
    if source_bound {
        provider = provider.with_egress_runtime(
            crate::transport::fixed_loopback_egress(&["provider_contract"]).await,
        );
    }
    let mut stream = provider
        .execute(
            planned_request("openai", http_generate_operation()),
            context("req_tls_certificate", CancellationToken::new()),
        )
        .await
        .unwrap();
    let (_, error) = timeout(
        Duration::from_secs(5),
        super::precommit::stream_failure(&mut stream),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.retry_is_prohibited());
    assert!(error.pre_delivery_retry().is_none());
}

// The native TLS backend differs on macOS; this exception specifically targets
// the production Linux OpenSSL EOF, not arbitrary platform handshake errors.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_handshake_eof_is_replay_safe_and_bounded() {
    if isolated_native_tls() {
        return;
    }
    let error = handshake_failure(HandshakeFailure::Eof, false).await;
    assert!(error.error_details().unwrap().contains("unexpected EOF"));
    assert!(error.replay_is_safe());
    assert!(!error.retry_is_prohibited());
    assert!(matches!(
        error.pre_delivery_retry(),
        Some(PreDeliveryRetry::SameAccountConnectionRetry {
            transport: AttemptTransport::Fallback
        })
    ));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_handshake_reset_retries_same_account_without_excluding_the_proxy() {
    use gateway_core::error::ProxyConnectionHint;
    if isolated_native_tls() {
        return;
    }
    for via_proxy in [false, true] {
        let error = handshake_failure(HandshakeFailure::Reset, via_proxy).await;
        let diagnostic = error.diagnostic().unwrap();
        assert_eq!(diagnostic.stage(), Some("connect"));
        assert_eq!(diagnostic.code(), Some("tcp_reset"));
        assert_eq!(
            diagnostic.proxy_hint(),
            via_proxy.then_some(ProxyConnectionHint::CheckProxy)
        );
        assert!(error.unreachable_proxy().is_none());
        assert!(error.replay_is_safe());
        assert!(!error.retry_is_prohibited());
        assert!(matches!(
            error.pre_delivery_retry(),
            Some(PreDeliveryRetry::SameAccountConnectionRetry {
                transport: AttemptTransport::Fallback
            })
        ));
    }
}

fn overload_event(no_more_retry: bool) -> Value {
    let mut headers = json!({"retry-after": "30", "retry-after-ms": "30000"});
    if no_more_retry {
        headers["x-retry-metadata"] = json!("NO_MORE_RETRY");
    }
    json!({
        "type": "error",
        "error": {
            "type": "service_unavailable_error",
            "code": "server_is_overloaded",
            "message": "Our servers are currently overloaded. Please try again later.",
            "headers": headers
        }
    })
}

#[tokio::test]
async fn upstream_no_more_retry_blocks_same_account_recovery_for_a_short_retry_after() {
    for (name, websocket, status, body, content_type, blocked, policy, kind) in [
        (
            "sse-capacity",
            false,
            200,
            format!("event: error\ndata: {}\n\n", overload_event(true)),
            "text/event-stream",
            true,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
        (
            "sse-capacity-without-signal",
            false,
            200,
            format!("event: error\ndata: {}\n\n", overload_event(false)),
            "text/event-stream",
            false,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
        (
            "http-server-error",
            false,
            503,
            json!({"error":{"code":"server_error","type":"server_error","message":"retry later","headers":{"x-retry-metadata":"NO_MORE_RETRY","retry-after":"30"}}}).to_string(),
            "application/json",
            true,
            TransientRetryPolicy::RetryThenReturnError,
            ProviderErrorKind::Unavailable,
        ),
        (
            "websocket-capacity",
            true,
            503,
            json!({"error":{"code":"server_is_overloaded","type":"server_error","message":"Selected model is at capacity. Please try a different model.","headers":{"x-retry-metadata":"NO_MORE_RETRY","retry-after":"30"}}}).to_string(),
            "application/json",
            true,
            TransientRetryPolicy::RetryThenRotateAccount,
            ProviderErrorKind::UpstreamCapacityUnavailable,
        ),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        create_account(&store, "acct_provider_contract").await;
        let server = MockServer::start().await;
        let mut response = ResponseTemplate::new(status).insert_header("content-type", content_type);
        if status != 200 {
            response = response.insert_header("retry-after", "30");
        }
        Mock::given(method(if websocket { "GET" } else { "POST" }))
            .and(path("/codex/responses"))
            .respond_with(response.set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;
        let operation = if websocket {
            generate_operation()
        } else {
            http_generate_operation()
        };
        let mut stream = provider_with_base_url(&store, server.uri())
            .execute(
                planned_request("openai", operation),
                context("req_no_more_retry", CancellationToken::new()),
            )
            .await
            .unwrap();
        let (_, error) = stream_failure(&mut stream).await;
        assert_eq!(error.kind(), kind, "{name}");
        assert_eq!(error.same_account_retry_blocked(), blocked, "{name}");
        assert!(!error.retry_is_prohibited(), "{name}");
        assert_eq!(error.retry_after(), Some(Duration::from_secs(30)), "{name}");
        assert!(
            matches!(
                error.pre_delivery_retry(),
                Some(PreDeliveryRetry::SameAccountTransientRetry {
                    policy: actual,
                    ..
                }) if actual == policy
            ),
            "{name} preserved the exhaustion policy: {:?}",
            error.pre_delivery_retry()
        );
        server.verify().await;
    }
}
