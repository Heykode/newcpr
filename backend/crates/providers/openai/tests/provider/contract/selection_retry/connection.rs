use super::super::scheduling::waiting_provider_with_affinity_and_limit;
use super::super::tls_recovery::{HandshakeFailure, isolated_native_tls, reject_handshake};
use super::*;
use gateway_core::account::{AccountSelectionPolicy, RotationStrategy};
use gateway_core::engine::connection::{ConnectionBudget, ConnectionBudgetExhausted};
use gateway_core::error::ProviderError;
use gateway_core::routing::RequestTuning;
use std::sync::atomic::Ordering;

const FIRST: &str = "acct_scope_old";
const SPARE: &str = "acct_scope_new";

#[tokio::test]
async fn compact_connect_retries_keep_their_own_limit_and_respect_total_attempts() {
    use gateway_core::operation::CompactRequest;

    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, FIRST).await;
    for (business, total, expected) in [(0, 4, 3), (31, 4, 3), (0, 2, 2)] {
        let leases = Arc::new(TestLeaseCoordinator::default());
        let provider = provider_with_affinity_and_base_url_and_leases(
            &store,
            Arc::default(),
            format!("http://{}", socket.local_addr().unwrap()),
            leases.clone(),
        );
        let providers = ProviderRegistry::new([
            Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
        ])
        .unwrap();
        let coordinator =
            AttemptCoordinator::new(GatewayEngine::new(Arc::new(NoopExecutionStore), providers));
        let operation = Operation::Compact(CompactRequest::from_raw_json(
            RawJsonPayload::new(
                "openai",
                Bytes::from_static(br#"{"model":"gpt-5.4","input":[]}"#),
            )
            .unwrap(),
        ));
        let plan = execution_plan_with_settings(
            &operation,
            RequestTuning {
                max_same_account_retries: business,
                max_request_attempts: total,
                max_account_switches: 0,
                ..Default::default()
            },
        );
        let mut request =
            execution_request("req_compact_connect", &operation, Duration::from_secs(10));
        request.endpoint = "responses/compact".to_owned();
        request.client_transport = "http_json".to_owned();
        request.compact = true;
        let mut session = coordinator
            .start(
                request,
                operation,
                plan,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let Err(EngineError::Provider(error)) = session.collect_uncommitted().await else {
            panic!("expected an unsent connection failure");
        };
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert_eq!(
            error.diagnostic().unwrap().code(),
            Some("connection_refused")
        );
        let requests = leases.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            expected,
            "business={business}, total={total}"
        );
        assert!(requests.iter().all(|r| r.account_id().as_str() == FIRST));
    }
}

async fn recover(
    base: String,
    source_bound: bool,
    interval: Duration,
) -> (ProviderError, Vec<String>) {
    let store = Arc::new(MemoryAccountStore::default());
    for (id, weight) in [(FIRST, 100), (SPARE, 1)] {
        create_account(&store, id).await;
        store.set_scheduling(id, None, AccountWeight::new(weight).unwrap());
    }
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    let mut provider = waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        base,
        Arc::default(),
        Arc::default(),
        NonZeroU32::MIN,
    );
    if source_bound {
        provider = provider.with_egress_runtime(
            crate::transport::fixed_loopback_egress(&["scope_old", "scope_new"]).await,
        );
    }
    let providers = ProviderRegistry::new([
        Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
    ])
    .unwrap();
    let coordinator =
        AttemptCoordinator::new(GatewayEngine::new(Arc::new(NoopExecutionStore), providers));
    let operation = http_generate_operation();
    let plan = execution_plan_with_policy(
        &operation,
        RequestTuning {
            max_account_switches: 1,
            account_busy_wait_enabled: false,
            ..Default::default()
        },
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, interval),
    );
    let mut session = coordinator
        .start(
            execution_request("req_connect", &operation, Duration::from_secs(8)),
            operation,
            plan,
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let Err(EngineError::Provider(error)) = session.collect_uncommitted().await else {
        panic!("expected a provider failure");
    };
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(leases.capacity.waits.lock().unwrap().is_empty());
    assert!(
        leases
            .capacity
            .signals
            .lock()
            .unwrap()
            .values()
            .all(|s| s.in_flight == 0)
    );
    let accounts = leases
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.account_id().as_str().to_owned())
        .collect();
    (error, accounts)
}

#[tokio::test]
async fn connection_recovery_honors_own_interval_without_enabling_queueing() {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let (error, accounts) = recover(base, false, Duration::from_millis(350)).await;
    assert_eq!(accounts, [FIRST, FIRST, SPARE, SPARE]);
    assert_eq!(
        error.diagnostic().unwrap().code(),
        Some("connection_refused")
    );
}

#[tokio::test]
async fn connection_recovery_unreachable_interval_still_allows_a_ready_spare() {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let (error, accounts) = recover(base, false, Duration::from_secs(31)).await;
    assert_eq!(accounts, [FIRST, SPARE]);
    assert_eq!(
        error.diagnostic().unwrap().code(),
        Some("connection_refused")
    );
}

async fn bound_handshake(failure: HandshakeFailure) -> (ProviderError, Vec<String>) {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let base = format!("https://{}", listener.local_addr().unwrap());
    let mut attempts = 0;
    let serve = async {
        loop {
            let (socket, peer) = listener.accept().await.unwrap();
            assert!(peer.ip().is_ipv6());
            reject_handshake(socket, failure).await;
            attempts += 1;
        }
    };
    let result = tokio::select! {
        () = serve => unreachable!(),
        result = recover(base, true, Duration::ZERO) => result,
    };
    assert_eq!(attempts, result.1.len());
    result
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn connection_recovery_bound_ipv6_reset_retries_before_rotating() {
    if isolated_native_tls() {
        return;
    }
    let (error, accounts) = bound_handshake(HandshakeFailure::Reset).await;
    assert_eq!(accounts, [FIRST, FIRST, SPARE, SPARE]);
    assert_eq!(error.diagnostic().unwrap().code(), Some("tcp_reset"));
    assert!(error.unreachable_proxy().is_none());
}

#[tokio::test]
async fn connection_recovery_bound_ipv6_alert_does_not_rotate() {
    if isolated_native_tls() {
        return;
    }
    let (error, accounts) = bound_handshake(HandshakeFailure::Alert).await;
    assert_eq!(accounts, [FIRST]);
    assert!(error.retry_is_prohibited());
    assert!(error.pre_delivery_retry().is_none());
    assert_eq!(error.kind(), ProviderErrorKind::Transport);
}

#[tokio::test(start_paused = true)]
async fn connection_recovery_bounds_responses_selection_and_releases_waiters() {
    check_selection_timeout(http_generate_operation()).await;
}

#[tokio::test(start_paused = true)]
async fn connection_recovery_bounds_chat_selection_and_releases_waiters() {
    check_selection_timeout(super::super::chat::chat_operation(false, json!({}))).await;
}

async fn check_selection_timeout(operation: Operation) {
    let store = Arc::new(MemoryAccountStore::default());
    create_account(&store, FIRST).await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    leases.capacity.enabled.store(true, Ordering::SeqCst);
    leases.capacity.set_load(FIRST, 1);
    let provider = waiting_provider_with_affinity_and_limit(
        &store,
        leases.clone(),
        "http://127.0.0.1:1".to_owned(),
        Arc::default(),
        Arc::default(),
        NonZeroU32::MIN,
    );
    let budget = ConnectionBudget::with_clock(|| tokio::time::Instant::now().into_std());
    budget.begin().unwrap();
    tokio::time::advance(Duration::from_millis(29_900)).await;
    let attempt = AttemptContext::new(
        RequestAttemptContext::new(
            ModelRequestId::new("req_reselect").unwrap(),
            ClientApiKeyId::new("key_openai_contract").unwrap(),
        )
        .with_connection_budget(budget.clone()),
        NonZeroU32::new(2).unwrap(),
        SystemTime::now() + Duration::from_secs(60),
        account_policy(),
        AccountAttemptContext::new(BTreeSet::new(), None, None)
            .with_account_scope(contract_account_scope()),
        None,
        CancellationToken::new(),
    )
    .with_request_tuning(RequestTuning {
        account_busy_wait_enabled: true,
        account_concurrency_wait_timeout_seconds: 60,
        ..Default::default()
    });
    let selection = provider.execute(planned_request("openai", operation), attempt);
    let mut selection = Box::pin(selection);
    assert!(futures::poll!(&mut selection).is_pending());
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 1);
    let Err(error) = timeout(Duration::from_millis(250), selection)
        .await
        .expect("selection exceeded the remaining startup window")
    else {
        panic!("unexpected credential");
    };
    assert_eq!(error.kind(), ProviderErrorKind::Timeout);
    assert_eq!(error.send_state(), UpstreamSendState::NotSent);
    assert!(error.retry_is_prohibited());
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .is::<ConnectionBudgetExhausted>()
    );
    assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(budget.remaining_openings(), 3);
}
