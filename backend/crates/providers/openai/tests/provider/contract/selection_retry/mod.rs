//! 验证真实 OpenAI Provider 经 Core 重试收尾时保留上游错误与本地会话边界

use super::*;
use async_trait::async_trait;
use futures::future::BoxFuture;
use gateway_core::engine::admission::{
    ClientAdmissionDecision, ClientAdmissionError, ClientAdmissionPort, ClientAdmissionRecovery,
    ClientAdmissionRequest, ClientAdmissionRestoreResult,
};
use gateway_core::engine::continuation::{NativeContinuationPort, NativeContinuationStoreError};
use gateway_core::engine::execution::{ClientApiKeyUsageSink, DefaultExecutionService};
use gateway_core::engine::execution::{
    ProviderCircuitDecision, ProviderCircuitError, ProviderCircuitPort,
};
use gateway_core::engine::provider::ProviderRegistry;
use gateway_core::engine::{
    AttemptCoordinator, AttemptRecord, EngineError, ExecutionStore, GatewayEngine,
    IntermediateFailure, ModelRequestFinalization, NewModelRequest, RecoveryReport,
};
use gateway_core::error::StoreError;
use gateway_core::policy::{ClientPolicy, PlaintextClientApiKey, RateLimits};
use gateway_core::routing::AccountRoutingSnapshot;
use gateway_core::runtime::RuntimeSnapshotHandle;
use tokio::net::TcpSocket;

mod connection;

struct NoopExecutionStore;

impl ProviderCircuitPort for NoopExecutionStore {
    fn decision<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
        Box::pin(async { Ok(ProviderCircuitDecision::Allow) })
    }
    fn observe_failure<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
        Box::pin(async { Ok(()) })
    }
    fn observe_success<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
struct MemoryContinuations(Mutex<BTreeMap<PreviousResponseId, NativeContinuationPin>>);

impl NativeContinuationPort for MemoryContinuations {
    fn resolve<'a>(
        &'a self,
        key: &'a ClientApiKeyId,
        previous: &'a PreviousResponseId,
    ) -> BoxFuture<'a, Result<Option<NativeContinuationPin>, NativeContinuationStoreError>> {
        Box::pin(async move {
            let pins = self.0.lock().unwrap();
            Ok(pins
                .get(previous)
                .filter(|pin| pin.matches_client(key))
                .cloned())
        })
    }

    fn record<'a>(
        &'a self,
        pin: NativeContinuationPin,
    ) -> BoxFuture<'a, Result<(), NativeContinuationStoreError>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .insert(pin.previous_response_id().clone(), pin);
            Ok(())
        })
    }
}

impl ClientAdmissionPort for NoopExecutionStore {
    fn abandon(&self, _: &ClientApiKeyId, _: &ModelRequestId) {}

    fn admit(
        &self,
        _: ClientAdmissionRequest,
    ) -> BoxFuture<'_, Result<ClientAdmissionDecision, ClientAdmissionError>> {
        Box::pin(async { Ok(ClientAdmissionDecision::Granted) })
    }

    fn release<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<bool, ClientAdmissionError>> {
        Box::pin(async { Ok(true) })
    }

    fn restore(
        &self,
        _: ClientAdmissionRecovery,
    ) -> BoxFuture<'_, Result<ClientAdmissionRestoreResult, ClientAdmissionError>> {
        Box::pin(async { Ok(ClientAdmissionRestoreResult::default()) })
    }
}

impl ClientApiKeyUsageSink for NoopExecutionStore {
    fn record_used(&self, _: &ClientApiKeyId) {}
}

pub(super) fn continuation_service(
    provider: Arc<dyn gateway_core::engine::provider::Provider>,
) -> DefaultExecutionService {
    let client = ClientPolicy::new(
        ClientApiKeyId::new("key_openai_contract").unwrap(),
        PlaintextClientApiKey::new("sk_openai_contract").unwrap(),
        contract_account_scope(),
        true,
        RateLimits::unlimited(),
    );
    let kind = ProviderKind::new("openai").unwrap();
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        account_policy(),
        vec![kind.clone()],
        vec![ProviderModel::new(
            kind,
            UpstreamModelId::new("gpt-5.4").unwrap(),
            ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(32_000))
                .with_upstream_feature_validation(),
        )],
        vec![client],
    )
    .unwrap();
    let snapshot = snapshot
        .with_request_tuning(gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            max_same_account_retries: 2,
            max_retry_after_seconds: 240,
            ..Default::default()
        })
        .with_overload_retry(
            gateway_core::settings::OverloadWaitAction::RetrySameAccount,
            Arc::from([1]),
        );
    DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(NoopExecutionStore),
        ProviderRegistry::new([provider]).unwrap(),
        Arc::new(NoopExecutionStore),
        Arc::new(NoopExecutionStore),
        Arc::new(MemoryContinuations::default()),
        Arc::new(NoopExecutionStore),
    )
}

#[tokio::test]
async fn none_effort_is_recomputed_after_core_rotates_the_selected_account() {
    use super::reasoning_effort::{model_catalog, save_catalog};
    let store = Arc::new(MemoryAccountStore::default());
    let upstream = MockServer::start().await;
    for (id, weight, levels) in [
        ("acct_provider_contract", 100, &["low"][..]),
        ("acct_subagent_b", 1, &["low", "none"][..]),
    ] {
        create_account(&store, id).await;
        store.set_scheduling(id, None, AccountWeight::new(weight).unwrap());
        save_catalog(&store, id, model_catalog(levels)).await;
    }
    Mock::given(method("POST"))
        .and(path("/codex/responses"))
        .respond_with(|request: &wiremock::Request| {
            if request.headers["chatgpt-account-id"] == "chatgpt-acct_provider_contract" {
                ResponseTemplate::new(429).set_body_json(json!({"error":{
                    "type":"rate_limit_error","message":"fixture rate limit"
                }}))
            } else {
                ResponseTemplate::new(200).set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream")
            }
        })
        .expect(2)
        .mount(&upstream)
        .await;
    let (provider, _, catalog) = provider_services_with_profile(
        &store,
        Arc::default(),
        upstream.uri(),
        Arc::default(),
        0,
        wire_profile(),
    );
    catalog.restore().await.unwrap();
    let providers = ProviderRegistry::new([
        Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
    ])
    .unwrap();
    let coordinator =
        AttemptCoordinator::new(GatewayEngine::new(Arc::new(NoopExecutionStore), providers));
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", json!({
            "model":"gpt-5.4","reasoning":{"effort":"none"},
            "input":[{"type":"configuration_update","reasoning":{"effort":"none"}},{"role":"user","content":"hello"}]
        }).as_object().unwrap().clone()).unwrap()
        .with_context(Map::from_iter([("use_websocket".into(), json!(false))])),
    ));
    let plan = execution_plan_with_settings(
        &operation,
        gateway_core::routing::RequestTuning {
            max_account_switches: 1,
            ..Default::default()
        },
    );
    let mut session = coordinator
        .start(
            execution_request("req_effort_rotation", &operation, Duration::from_secs(15)),
            operation,
            plan,
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    session.collect_uncommitted().await.unwrap();
    let requests = upstream.received_requests().await.unwrap();
    assert_eq!(
        requests.len(),
        2,
        "no request-time catalog fetch or extra retries"
    );
    for (request, account, effort) in [
        (&requests[0], "chatgpt-acct_provider_contract", "low"),
        (&requests[1], "chatgpt-acct_subagent_b", "none"),
    ] {
        assert_eq!(request.headers["chatgpt-account-id"], account);
        let sent = captured_request_body(request);
        assert_eq!(sent["reasoning"]["effort"], effort);
        assert_eq!(sent["input"][0]["reasoning"]["effort"], effort);
    }
}

#[async_trait]
impl ExecutionStore for NoopExecutionStore {
    async fn create_model_request(&self, _: NewModelRequest) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_attempt(&self, _: AttemptRecord) -> Result<(), StoreError> {
        Ok(())
    }

    async fn mark_send_state(
        &self,
        _: &ModelRequestId,
        _: UpstreamSendState,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    async fn mark_downstream_committed(
        &self,
        _: &ModelRequestId,
        _: SystemTime,
        _: Option<u16>,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_client_status(&self, _: &ModelRequestId, _: u16) -> Result<(), StoreError> {
        Ok(())
    }

    async fn record_intermediate_failure(&self, _: IntermediateFailure) -> Result<(), StoreError> {
        Ok(())
    }

    async fn finalize_model_request(&self, _: ModelRequestFinalization) -> Result<(), StoreError> {
        Ok(())
    }

    async fn recover_expired(&self, _: SystemTime) -> Result<RecoveryReport, StoreError> {
        Ok(RecoveryReport::default())
    }
}

#[tokio::test]
async fn retry_settings_separate_account_eligibility_from_transient_failures() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let quota = json!({"type":"usage_limit_reached","message":"usage limit reached","resets_at":1_900_000_000});
    let unsupported = json!({"type":"invalid_request_error","code":"model_not_found",
        "message":"The 'gpt-5.4' model is not supported when using Codex with a ChatGPT account."});
    let overloaded = json!({"code":"server_is_overloaded","message":"overloaded"});
    let server_error = json!({"code":"server_error","message":"temporarily unavailable"});
    let rate_limit = json!({"type":"rate_limit_error","message":"rate limited"});
    let spend_limit =
        json!({"code":"project_spend_limit_exceeded","message":"spend limit reached"});
    for (status, detail, retries, rotations, failures, switches) in [
        (429, quota, Some(0), 0, 1, true),
        (400, unsupported, Some(0), 0, 1, true),
        (429, rate_limit, None, 0, 1, false),
        (429, spend_limit, None, 1, 1, false),
        (503, overloaded.clone(), Some(0), 1, 1, true),
        (503, overloaded.clone(), Some(2), 1, 3, true),
        (503, overloaded, None, 0, 4, false),
        (503, server_error.clone(), Some(0), 1, 1, false),
        (503, server_error.clone(), Some(2), 1, 3, false),
        (503, server_error, None, 1, 4, false),
    ] {
        let store = Arc::new(MemoryAccountStore::default());
        for id in ["acct_provider_contract", "acct_subagent_b"] {
            create_account(&store, id).await;
        }
        let upstream = MockServer::start().await;
        let calls = AtomicUsize::new(0);
        let failure = ResponseTemplate::new(status)
            .insert_header("retry-after", "0")
            .set_body_json(json!({"error": detail}));
        Mock::given(method("POST"))
            .and(path("/codex/responses"))
            .respond_with(move |_: &wiremock::Request| {
                if calls.fetch_add(1, Ordering::SeqCst) < failures {
                    failure.clone()
                } else {
                    ResponseTemplate::new(200)
                        .set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream")
                }
            })
            .expect((failures + usize::from(switches)) as u64)
            .mount(&upstream)
            .await;
        let leases = Arc::new(TestLeaseCoordinator::default());
        let provider = provider_with_affinity_and_base_url_and_leases(
            &store,
            Arc::new(MemorySessionAffinity::default()),
            upstream.uri(),
            leases.clone(),
        );
        let providers = ProviderRegistry::new([
            Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
        ])
        .unwrap();
        let coordinator =
            AttemptCoordinator::new(GatewayEngine::new(Arc::new(NoopExecutionStore), providers));
        let operation = http_generate_operation();
        let mut tuning = gateway_core::routing::RequestTuning {
            max_account_switches: rotations,
            ..Default::default()
        };
        if let Some(value) = retries {
            tuning.max_same_account_retries = value;
        }
        let plan = execution_plan_with_settings(&operation, tuning);
        let mut session = coordinator
            .start(
                execution_request("req_retry_limits", &operation, Duration::from_secs(15)),
                operation,
                plan,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let result = session.collect_uncommitted().await;
        assert_eq!(
            result.is_ok(),
            switches,
            "{detail}, retries={retries:?}: {result:?}"
        );
        if !switches {
            assert!(
                matches!(result, Err(EngineError::Provider(error)) if error.upstream_status() == Some(status))
            );
        }
        let attempts = leases.requests.lock().unwrap();
        assert_eq!(attempts.len(), failures + usize::from(switches), "{detail}");
        assert!(
            attempts[..failures]
                .iter()
                .all(|attempt| attempt.account_id() == attempts[0].account_id())
        );
        if switches {
            assert_ne!(attempts[failures].account_id(), attempts[0].account_id());
        }
    }
}

#[tokio::test]
async fn refused_connections_respect_the_same_rotation_limit_over_http_and_websocket() {
    let upstream = MockServer::start().await;
    for websocket in [false, true] {
        for (rotations, child) in [(0, false), (2, false), (2, true)] {
            if child && websocket {
                continue;
            }
            let store = Arc::new(MemoryAccountStore::default());
            // Reserve the port without listening so parallel tests cannot take it over.
            let refused_socket = TcpSocket::new_v4().unwrap();
            refused_socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let endpoint = refused_socket.local_addr().unwrap();
            let proxy =
                gateway_core::account::OutboundProxy::parse(&format!("socks5h://{endpoint}"))
                    .unwrap();
            for id in ["acct_provider_contract", "acct_subagent_b"] {
                create_account(&store, id).await;
                store.set_outbound_proxy(id, proxy.clone());
            }
            let operation = if child {
                Operation::Generate(GenerateRequest::from_protocol_payload(
                    generate_with_session_context(
                        "root",
                        Some("child"),
                        Some(r#"{"subagent_kind":"thread_spawn"}"#),
                    )
                    .protocol_payload()
                    .clone()
                    .with_context(Map::from_iter([("use_websocket".into(), json!(false))])),
                ))
            } else if websocket {
                generate_operation()
            } else {
                http_generate_operation()
            };
            let leases = Arc::new(TestLeaseCoordinator::default());
            let provider = provider_with_affinity_and_base_url_and_leases(
                &store,
                Arc::new(MemorySessionAffinity::default()),
                upstream.uri(),
                Arc::clone(&leases),
            );
            let providers = ProviderRegistry::new([
                Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
            ])
            .unwrap();
            let coordinator = AttemptCoordinator::new(GatewayEngine::new(
                Arc::new(NoopExecutionStore),
                providers,
            ));
            let settings = gateway_core::routing::RequestTuning {
                max_account_switches: rotations,
                max_same_account_retries: 0,
                ..Default::default()
            };
            let plan = execution_plan_with_settings(&operation, settings);
            let mut session = coordinator
                .start(
                    execution_request("req_refused", &operation, Duration::from_secs(15)),
                    operation,
                    plan,
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let result = session.collect_uncommitted().await;
            assert!(
                matches!(result, Err(EngineError::Provider(_))),
                "ws={websocket}, rotations={rotations}: {result:?}"
            );
            let requests = leases.requests.lock().unwrap();
            let accounts: Vec<_> = requests.iter().map(|r| r.account_id()).collect();
            if rotations == 0 {
                assert!((3..=4).contains(&accounts.len()), "{accounts:?}");
            } else {
                assert!(
                    matches!(&result, Err(EngineError::Provider(error)) if error.unreachable_proxy().is_some()),
                    "{result:?}"
                );
                assert_eq!(
                    accounts.len(),
                    2,
                    "ws={websocket}: {accounts:?}, {result:?}"
                );
            }
            assert!(
                accounts.iter().all(|a| *a == accounts[0]),
                "ws={websocket}: {accounts:?}"
            );
        }
    }
    assert!(upstream.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn unreachable_proxy_is_skipped_across_rotations_and_reconsidered_on_the_next_request() {
    use gateway_core::account::OutboundProxy;

    const A: &str = "acct_provider_contract";
    const B: &str = "acct_subagent_a";
    const C: &str = "acct_subagent_b";
    const D: &str = "acct_affinity";
    let store = Arc::new(MemoryAccountStore::default());
    let upstream = MockServer::start().await;
    // 保留端口但暂不监听；下一请求在同一个 socket 上恢复服务，避免端口被抢占。
    let refused_socket = TcpSocket::new_v4().unwrap();
    refused_socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = refused_socket.local_addr().unwrap();
    for (id, weight) in [(A, 100), (B, 90), (C, 80), (D, 70)] {
        create_account(&store, id).await;
        store.set_scheduling(id, None, AccountWeight::new(weight).unwrap());
        if matches!(id, A | B) {
            let proxy = OutboundProxy::parse(&format!("http://{id}@{addr}")).unwrap();
            store.set_outbound_proxy(id, proxy);
        }
    }
    let rate_limit_then_success = || {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        Mock::given(method("POST"))
            .respond_with(move |_: &wiremock::Request| {
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    ResponseTemplate::new(429).set_body_json(json!({
                        "error":{"type":"rate_limit_error","message":"fixture rate limit"}
                    }))
                } else {
                    ResponseTemplate::new(200)
                        .set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream")
                }
            })
            .expect(2)
    };
    rate_limit_then_success().mount(&upstream).await;
    let leases = Arc::new(TestLeaseCoordinator::default());
    let provider = provider_with_affinity_and_base_url_and_leases(
        &store,
        Arc::new(MemorySessionAffinity::default()),
        upstream.uri(),
        Arc::clone(&leases),
    );
    let providers = ProviderRegistry::new([
        Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
    ])
    .unwrap();
    let coordinator =
        AttemptCoordinator::new(GatewayEngine::new(Arc::new(NoopExecutionStore), providers));
    let run = async |id: &'static str| {
        // 每个请求启动独立会话，避免已有的会话亲和优先于测试设置的账号权重
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                Map::from_iter([
                    ("model".into(), json!("gpt-5.4")),
                    ("input".into(), json!("hello")),
                    ("prompt_cache_key".into(), json!(id)),
                ]),
            )
            .unwrap()
            .with_context(Map::from_iter([("use_websocket".into(), json!(false))])),
        ));
        let plan = execution_plan_with_settings(
            &operation,
            gateway_core::routing::RequestTuning {
                max_account_switches: 2,
                ..Default::default()
            },
        );
        let mut session = coordinator
            .start(
                execution_request(id, &operation, Duration::from_secs(15)),
                operation,
                plan,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let result = session.collect_uncommitted().await;
        let accounts = std::mem::take(&mut *leases.requests.lock().unwrap())
            .iter()
            .map(|r| r.account_id().as_str().to_owned())
            .collect::<Vec<_>>();
        assert!(result.is_ok(), "{id}: {result:?}, accounts={accounts:?}");
        accounts
    };
    // C 的限流再次触发换号，B 权重更高也不能换回已失败的入口
    assert_eq!(run("req_proxy_skip").await, [A, A, C, D]);
    let recovered = MockServer::builder()
        .listener(refused_socket.listen(128).unwrap().into_std().unwrap())
        .start()
        .await;
    rate_limit_then_success().mount(&recovered).await;
    // 新请求可重新使用 A；这次 A 只被限流，同一入口的 B 仍是最优账号
    assert_eq!(run("req_proxy_recovered").await, [A, B]);
}

fn execution_plan_with_settings(
    operation: &Operation,
    settings: gateway_core::routing::RequestTuning,
) -> gateway_core::routing::RoutingPlan {
    execution_plan_with_policy(operation, settings, account_policy())
}

fn execution_plan_with_policy(
    operation: &Operation,
    settings: gateway_core::routing::RequestTuning,
    policy: gateway_core::account::AccountSelectionPolicy,
) -> gateway_core::routing::RoutingPlan {
    let kind = ProviderKind::new("openai").unwrap();
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        policy,
        vec![kind.clone()],
        vec![ProviderModel::new(
            kind,
            UpstreamModelId::new("gpt-5.4").unwrap(),
            ModelCapabilities::new(BTreeSet::from([operation.kind()]), Some(32_000))
                .with_upstream_feature_validation(),
        )],
        Vec::new(),
    )
    .unwrap();
    snapshot
        .with_request_tuning(settings)
        .plan(
            &PublicModelId::new("gpt-5.4").unwrap(),
            operation,
            contract_account_scope(),
            &RoutingContext::default(),
        )
        .unwrap()
}

#[tokio::test]
async fn native_queue_timeout_recovers_through_core_and_full_client_replay() {
    use gateway_core::account::{AccountAffinity, AccountSelectionPolicy, RotationStrategy};
    use gateway_core::provider_ports::{ProviderSessionAffinityKey, ProviderSessionAffinityPort};
    use std::sync::atomic::Ordering;

    let owner = ProviderAccountId::new("acct_scope_old").unwrap();
    let spare = ProviderAccountId::new("acct_scope_new").unwrap();
    let kind = ProviderKind::new("openai").unwrap();
    for mode in [
        AccountAffinity::Strict,
        AccountAffinity::Preferred,
        AccountAffinity::Relaxed,
    ] {
        for busy in [true, false] {
            let store = Arc::new(MemoryAccountStore::default());
            create_account(&store, owner.as_str()).await;
            let upstream = MockServer::start().await;
            let affinity = Arc::new(MemorySessionAffinity::default());
            let leases = Arc::new(TestLeaseCoordinator::default());
            leases.capacity.enabled.store(true, Ordering::SeqCst);
            let provider = super::scheduling::waiting_provider_with_affinity_and_limit(
                &store,
                leases.clone(),
                upstream.uri(),
                Arc::default(),
                affinity.clone(),
                NonZeroU32::MIN,
            );
            let full_input = json!([
                {"role":"user","content":"first turn"},
                {"role":"assistant","content":"first answer"},
                {"role":"user","content":"continue"},
            ]);
            let replay = Operation::Generate(GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", json!({
                    "model":"gpt-5.4", "session_id":"queue-replay", "thread_id":"queue-replay", "input":full_input,
                }).as_object().unwrap().clone()).unwrap()
                .with_context(Map::from_iter([("use_websocket".into(), json!(false))])),
            ));
            // Establish a real primary binding without polling the upstream stream.
            drop(
                provider
                    .execute(
                        planned_request("openai", replay.clone()),
                        context("req_queue_seed", CancellationToken::new()),
                    )
                    .await
                    .unwrap(),
            );
            let affinity_key =
                ProviderSessionAffinityKey::try_new(affinity.lookup_keys()[0].clone()).unwrap();
            assert_eq!(
                affinity.load(&kind, &affinity_key).await.unwrap(),
                Some(owner.clone())
            );
            create_account(&store, spare.as_str()).await;
            leases.capacity.set_load(owner.as_str(), 1);
            leases.capacity.set_load(spare.as_str(), u32::from(busy));
            let Operation::Generate(generate) = &replay else {
                unreachable!()
            };
            let mut body = generate.protocol_payload().body().clone();
            body.insert("input".into(), json!("continue"));
            body.insert("previous_response_id".into(), json!("resp_previous"));
            let native = Operation::Generate(GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object("openai", body).unwrap()
                    .with_context(generate.protocol_payload().context().clone()),
            ).with_provider_session_state(ProviderSessionState::new("openai", json!({
                "account_id":owner.as_str(), "continuation_scope":"persisted", "responses_upstream":"codex",
            }).as_object().unwrap().clone()).unwrap()));
            let pin = NativeContinuationPin::new(
                PreviousResponseId::new("resp_previous"),
                PreviousResponseId::new("resp_previous"),
                ClientApiKeyId::new("key_openai_contract").unwrap(),
                kind.clone(),
                owner.clone(),
            );
            let policy = AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                NonZeroU32::MIN,
                Duration::ZERO,
            )
            .with_account_affinity(mode)
            .with_switch_account_on_queue_failure(false);
            let settings = gateway_core::routing::RequestTuning {
                account_busy_wait_enabled: true,
                account_concurrency_wait_timeout_seconds: 1,
                max_account_switches: 1,
                ..Default::default()
            };
            let providers = ProviderRegistry::new([
                Arc::new(provider) as Arc<dyn gateway_core::engine::provider::Provider>
            ])
            .unwrap();
            let coordinator = AttemptCoordinator::new(GatewayEngine::new(
                Arc::new(NoopExecutionStore),
                providers,
            ));
            let plan = execution_plan_with_policy(&native, settings, policy);
            let mut session = coordinator
                .start(
                    execution_request("req_queue_core", &native, Duration::from_secs(10)),
                    native,
                    plan,
                    None,
                    Some(ContinuationBinding::Pinned(pin)),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            // Core, rather than the test, creates the recovery attempt with the same exhausted queue budget.
            let Err(EngineError::Provider(error)) = session.collect_uncommitted().await else {
                panic!("expected a terminal local selection error: {mode:?} busy={busy}");
            };
            assert_eq!(error.kind(), ProviderErrorKind::ConcurrencyQueueTimeout);
            assert_eq!(error.send_state(), UpstreamSendState::NotSent);
            assert_eq!(
                error.client_visible_upstream_error().and_then(|e| e.code()),
                (!busy).then_some("previous_response_not_found")
            );
            assert_eq!(leases.capacity.waits.lock().unwrap().len(), 1);
            assert_eq!(leases.capacity.waiting.load(Ordering::SeqCst), 0);
            assert_eq!(
                leases.capacity.signals.lock().unwrap()[&spare].in_flight,
                u32::from(busy)
            );
            assert!(upstream.received_requests().await.unwrap().is_empty());
            let expected_primary = if busy || mode == AccountAffinity::Preferred {
                &owner
            } else {
                &spare
            };
            assert_eq!(
                affinity.load(&kind, &affinity_key).await.unwrap().as_ref(),
                Some(expected_primary)
            );
            if busy {
                continue;
            }

            Mock::given(method("POST"))
                .and(path("/codex/responses"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_raw(CAPTURE_COMPLETED_SSE, "text/event-stream"),
                )
                .expect(1)
                .mount(&upstream)
                .await;
            leases.requests.lock().unwrap().clear();
            let replay_plan = execution_plan_with_policy(&replay, settings, policy);
            let mut replay_session = coordinator
                .start(
                    execution_request("req_queue_replay", &replay, Duration::from_secs(10)),
                    replay,
                    replay_plan,
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(replay_session.collect_uncommitted().await.is_ok());
            assert_eq!(
                leases.requests.lock().unwrap().last().unwrap().account_id(),
                &spare
            );
            let requests = upstream.received_requests().await.unwrap();
            assert_eq!(requests.len(), 1);
            let sent = captured_request_body(&requests[0]);
            assert!(sent.get("previous_response_id").is_none());
            assert_eq!(sent["input"], full_input);
        }
    }
}
fn execution_request(id: &str, operation: &Operation, timeout: Duration) -> NewModelRequest {
    NewModelRequest {
        admission_decision_ms: None,
        id: ModelRequestId::new(id).unwrap(),
        client_api_key_id: None,
        client_api_key_ref: ClientApiKeyId::new("key_openai_contract").unwrap(),
        config_revision: ConfigRevision::new(1).unwrap(),
        routing: AccountRoutingSnapshot::all(),
        protocol: "openai".to_owned(),
        operation: operation.kind(),
        endpoint: "responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model: Some(PublicModelId::new("gpt-5.4").unwrap()),
        client_ip: None,
        user_agent: None,
        reasoning_effort: None,
        reasoning_preset: None,
        request_kind: None,
        subagent_kind: None,
        compact: false,
        continuation: Default::default(),
        image_generation_requested: false,
        started_at: SystemTime::now(),
        deadline_at: (SystemTime::now() + timeout).into(),
    }
}
