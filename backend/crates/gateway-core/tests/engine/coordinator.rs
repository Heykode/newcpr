//! 单行 `model_requests`、账号重试与下游提交屏障测试。

use std::collections::{BTreeSet, VecDeque};
use std::num::NonZeroU32;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use futures::channel::oneshot;
use futures::executor::block_on;

use gateway_core::account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy};
use gateway_core::engine::continuation::{
    ContinuationBinding, NativeContinuationPin, PreviousResponseId,
};
use gateway_core::engine::execution::gateway_error_from_engine;
use gateway_core::engine::provider::{
    Provider, ProviderCallMetadata, ProviderRegistry, ProviderRequest, ProviderStream,
};
use gateway_core::engine::{
    AttemptContext, AttemptCoordinator, AttemptRecord, AttemptTransport, ClientReplayTrigger,
    CommitRequirement, ContinuationAttempt, EngineError, ExecutionOutcome, ExecutionStore,
    GatewayEngine, IntermediateFailure, ModelRequestFinalization, ModelRequestId, NewModelRequest,
    ProviderAttemptOutcome, RecoveryReport,
};
use gateway_core::error::{
    ClientVisibleUpstreamError, ClientVisibleUpstreamResponse, ContinuationFailure,
    ContinuationRecoveryDisposition, GatewayError, GatewayErrorKind, OpaqueUpstreamValue,
    ProviderError, ProviderErrorKind, RawUpstreamError, StoreError, StoreErrorKind,
};
use gateway_core::event::{
    ContentItem, ContentKind, GatewayEvent, ProtocolWireEvent, ProviderEvent,
    ProviderResponseHeader, ProviderResponseObservation, ProviderResponseTimings, ResponseMeta,
    ToolCallDelta, UpstreamHttpVersion, WebSocketPoolKind,
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::metering::{CalculatedCost, CostSource, ProviderReportedCost, Usage};
use gateway_core::operation::{GenerateRequest, Operation, ProtocolPayload, ProviderSessionState};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::routing::{
    AccountRoutingSnapshot, ClientRoutingScope, ConfigRevision, FrozenAccountScope,
    ModelCapabilities, ProviderCatalogGeneration, ProviderKind, ProviderModel,
    ProviderModelCapabilities, PublicModelId, RoutingContext, RoutingPlan, RuntimeAccount,
    RuntimeAccountDirectory, RuntimeSnapshot, UpstreamModelId,
};
use gateway_core::settings::OverloadWaitAction;
use gateway_core::upstream::{UpstreamSendState, UpstreamTransport};
use serde_json::{Map, Value, json};

mod replay_preludes {
    use super::*;

    fn prelude() -> ProviderEvent {
        ProviderEvent::canonical_with_wire(
            vec![GatewayEvent::Started(ResponseMeta::new(
                "response-prelude",
                "gpt-5",
            ))],
            ProtocolWireEvent::json(
                "openai",
                Some("response.created".into()),
                json!({"type":"response.created","response":{"id":"response-prelude","output":[]}}),
            )
            .unwrap(),
        )
        .with_replayable_prelude()
    }

    struct PreludeTranslator {
        allow: bool,
        frames: usize,
    }

    impl gateway_core::engine::provider::NativeResponseTranslator for PreludeTranslator {
        fn source_protocol(&self) -> &str {
            "openai"
        }

        fn target_protocol(&self) -> &str {
            "translated"
        }

        fn translate(
            &mut self,
            _: &ProtocolWireEvent,
        ) -> Result<Vec<ProtocolWireEvent>, ProviderError> {
            Ok((0..self.frames)
                .map(|_| ProtocolWireEvent::json("translated", None, json!({})).unwrap())
                .collect())
        }

        fn preserves_replayable_prelude(&self, _: &ProtocolWireEvent) -> bool {
            self.allow
        }
    }

    #[test]
    fn only_approved_one_to_one_nonterminal_translations_keep_the_replay_window() {
        for (allow, frames, terminal, replayable) in [
            (true, 1, false, true),
            (false, 1, false, false),
            (true, 2, false, false),
            (true, 1, true, false),
            (true, 0, false, false),
        ] {
            let metadata = ProviderCallMetadata::new(
                ProviderKind::new("fixture").unwrap(),
                UpstreamModelId::new("model").unwrap(),
                ProviderAccountId::new("acct_fixture").unwrap(),
                UpstreamTransport::new("http_sse").unwrap(),
            );
            let mut stream = ProviderStream::new(metadata, futures::stream::empty(), ())
                .with_native_response_translator(PreludeTranslator { allow, frames });
            let events = stream
                .translate_native_response(prelude(), terminal)
                .unwrap();
            // 零输出仍须保留原事件的 canonical facts，但不能继承重放资格
            assert_eq!(events.len(), frames.max(1));
            assert!(events.last().unwrap().has_canonical_facts());
            for event in events {
                assert_eq!(event.is_replayable_prelude(), replayable);
            }
        }
    }

    #[test]
    fn committed_http_response_can_retry_after_only_replaceable_preludes() {
        for close_barrier in [false, true] {
            let operation = generate_operation();
            let route_plan = plan(&operation);
            let mut items = vec![Ok(prelude())];
            if close_barrier {
                items.push(Ok(ProviderEvent::wire(
                    ProtocolWireEvent::json(
                        "openai",
                        Some("response.future_progress".into()),
                        json!({"type":"response.future_progress"}),
                    )
                    .unwrap(),
                )));
                // A later prelude cannot reopen a closed replay boundary.
                items.push(Ok(prelude()));
            }
            items.push(Err(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            )
            .with_status(429)
            .with_replay_safe()));
            let (coordinator, store, provider) = coordinator(vec![
                Script::ObservedStream {
                    account_id: "acct_first",
                    items,
                },
                Script::Stream {
                    account_id: "acct_second",
                    items: complete_stream(None),
                },
            ]);
            let mut request =
                model_request(&operation, SystemTime::now() + Duration::from_secs(30));
            let started_at = SystemTime::now() - Duration::from_secs(2);
            request.started_at = started_at;
            let mut session = block_on(coordinator.start(
                request,
                operation,
                route_plan,
                None,
                None,
                CancellationToken::new(),
            ))
            .unwrap();
            let first = block_on(session.next_event()).unwrap().unwrap();
            assert_eq!(
                first.commit_requirement(),
                CommitRequirement::CommitBeforeDelivery
            );
            block_on(session.commit_downstream(Some(200))).unwrap();
            if close_barrier {
                for _ in 0..2 {
                    assert_eq!(
                        block_on(session.next_event())
                            .unwrap()
                            .unwrap()
                            .commit_requirement(),
                        CommitRequirement::AlreadyCommitted
                    );
                }
                assert!(matches!(
                    block_on(session.next_event()),
                    Err(EngineError::Provider(_))
                ));
                assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            } else {
                let mut remaining = Vec::new();
                while let Some(event) = block_on(session.next_event()).unwrap() {
                    assert_eq!(
                        event.commit_requirement(),
                        CommitRequirement::AlreadyCommitted
                    );
                    remaining.extend(event.into_provider_events());
                }
                let contexts = provider.contexts.lock().unwrap();
                assert_eq!(contexts.len(), 2);
                for attempt in contexts.iter() {
                    assert_eq!(attempt.request_started_at(), started_at);
                }
                assert_eq!(
                    remaining
                        .iter()
                        .flat_map(ProviderEvent::canonical_facts)
                        .filter(|event| matches!(event, GatewayEvent::Completed(_)))
                        .count(),
                    1
                );
                let state = store.state.lock().unwrap();
                assert_eq!(state.intermediate_failures, 1);
                assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
            }
        }
    }
}

mod client_retry {
    use super::*;
    use gateway_core::engine::client_retry::{ClientRetryKey, ClientRetryStore};
    use gateway_core::error::TransientRetryPolicy;
    use gateway_core::operation::ClientTurn;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct RetryMarkers {
        entries: Mutex<BTreeMap<String, ModelRequestId>>,
        unavailable: bool,
        stalled: bool,
    }

    fn retry_marker_key(key: &ClientRetryKey) -> String {
        format!(
            "{}/{}/{}",
            key.client_key_id.as_str(),
            key.turn.thread_id(),
            key.turn.turn_id()
        )
    }

    impl ClientRetryStore for RetryMarkers {
        fn load<'a>(
            &'a self,
            key: &'a ClientRetryKey,
        ) -> futures::future::BoxFuture<'a, Result<Option<ModelRequestId>, StoreError>> {
            Box::pin(async move {
                if self.stalled {
                    return futures::future::pending().await;
                }
                if self.unavailable {
                    return Err(StoreError::new(StoreErrorKind::Unavailable));
                }
                Ok(self
                    .entries
                    .lock()
                    .unwrap()
                    .get(&retry_marker_key(key))
                    .cloned())
            })
        }

        fn record_failure<'a>(
            &'a self,
            key: &'a ClientRetryKey,
            version: &'a ModelRequestId,
            ttl: Duration,
        ) -> futures::future::BoxFuture<'a, Result<(), StoreError>> {
            Box::pin(async move {
                assert_eq!(ttl, Duration::from_secs(300));
                if self.stalled {
                    return futures::future::pending().await;
                }
                if self.unavailable {
                    return Err(StoreError::new(StoreErrorKind::Unavailable));
                }
                self.entries
                    .lock()
                    .unwrap()
                    .insert(retry_marker_key(key), version.clone());
                Ok(())
            })
        }

        fn clear_failure<'a>(
            &'a self,
            key: &'a ClientRetryKey,
            expected: &'a ModelRequestId,
        ) -> futures::future::BoxFuture<'a, Result<(), StoreError>> {
            Box::pin(async move {
                if self.stalled {
                    return futures::future::pending().await;
                }
                if self.unavailable {
                    return Err(StoreError::new(StoreErrorKind::Unavailable));
                }
                let mut entries = self.entries.lock().unwrap();
                if entries.get(&retry_marker_key(key)) == Some(expected) {
                    entries.remove(&retry_marker_key(key));
                }
                Ok(())
            })
        }
    }

    fn retry_turn_operation(thread: &str, turn: &str) -> Operation {
        let Operation::Generate(request) = generate_operation() else {
            unreachable!()
        };
        Operation::Generate(
            request.with_client_turn(ClientTurn::new(thread.to_owned(), turn.to_owned())),
        )
    }

    fn retry_failure() -> Script {
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unavailable,
                UpstreamSendState::Sent,
            )
            .with_status(503)
            .with_replay_safe()
            .with_transient_retry_policy(
                Duration::ZERO,
                Duration::ZERO,
                Duration::ZERO,
                TransientRetryPolicy::RetryThenReturnError,
            ))],
        }
    }

    fn retry_coordinator(
        scripts: Vec<Script>,
        markers: Arc<RetryMarkers>,
    ) -> (AttemptCoordinator<FakeStore>, Arc<ScriptedProvider>) {
        let provider = Arc::new(ScriptedProvider::new(scripts));
        let mut registry = ProviderRegistry::builder();
        registry.register(provider.clone()).unwrap();
        let engine = GatewayEngine::new(Arc::new(FakeStore::default()), registry.build())
            .with_client_retry(markers);
        (AttemptCoordinator::new(engine), provider)
    }

    fn retry_session(
        coordinator: &AttemptCoordinator<FakeStore>,
        id: &str,
        operation: Operation,
        client: &str,
    ) -> gateway_core::engine::ResponseExecutionSession<FakeStore> {
        let mut request = model_request(&operation, SystemTime::now() + Duration::from_secs(30));
        request.id = ModelRequestId::new(id).unwrap();
        request.client_api_key_ref = ClientApiKeyId::new(client).unwrap();
        block_on(coordinator.start(
            request,
            operation.clone(),
            transient_retry_plan(&operation, 5),
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap()
    }

    #[test]
    fn client_retry_should_skip_repeated_budget_and_clear_before_completed_delivery() {
        let markers = Arc::new(RetryMarkers::default());
        let mut scripts = (0..7).map(|_| retry_failure()).collect::<Vec<_>>();
        scripts.push(Script::HangingStream {
            account_id: "acct_first",
            items: complete_stream(None),
        });
        scripts.extend([
            retry_failure(),
            retry_failure(),
            Script::Stream {
                account_id: "acct_first",
                items: complete_stream(None),
            },
        ]);
        let (coordinator, provider) = retry_coordinator(scripts, markers.clone());
        let operation = retry_turn_operation("thread", "turn");
        for (id, expected) in [("req_initial", 6), ("req_retry", 7)] {
            let mut session = retry_session(&coordinator, id, operation.clone(), "key_client_1");
            assert!(block_on(session.collect_uncommitted()).is_err());
            assert_eq!(provider.contexts.lock().unwrap().len(), expected);
        }
        let mut recovered = retry_session(
            &coordinator,
            "req_recovered",
            operation.clone(),
            "key_client_1",
        );
        block_on(recovered.next_event()).unwrap().unwrap();
        block_on(recovered.commit_downstream(Some(200))).unwrap();
        let completed = block_on(recovered.next_event()).unwrap().unwrap();
        assert!(completed.into_provider_events().iter().any(|event| {
            event
                .canonical_facts()
                .iter()
                .any(|fact| matches!(fact, GatewayEvent::Completed(_)))
        }));
        assert!(markers.entries.lock().unwrap().is_empty());
        assert!(!recovered.is_finalized());
        // 输入可以随工具结果改变，正常续请求沿用同轮次但重新获得网关预算
        let mut followup = retry_session(&coordinator, "req_followup", operation, "key_client_1");
        block_on(followup.collect_uncommitted()).unwrap();
        block_on(followup.commit_downstream(Some(200))).unwrap();
        assert_eq!(provider.contexts.lock().unwrap().len(), 11);
        block_on(recovered.cancel_and_finalize()).unwrap();
    }

    #[test]
    fn client_retry_should_record_atomic_failure_before_delivering_its_events() {
        let markers = Arc::new(RetryMarkers::default());
        let (coordinator, provider) = retry_coordinator(
            vec![
                Script::Stream {
                    account_id: "acct_first",
                    items: vec![
                        Ok(GatewayEvent::Started(ResponseMeta::new("resp", "gpt-5"))),
                        Err(
                            atomic_response_failed("resp", "failed").with_transient_retry_policy(
                                Duration::ZERO,
                                Duration::ZERO,
                                Duration::ZERO,
                                TransientRetryPolicy::RetryThenReturnError,
                            ),
                        ),
                    ],
                },
                retry_failure(),
            ],
            markers.clone(),
        );
        let operation = retry_turn_operation("thread", "turn");
        let mut first = retry_session(
            &coordinator,
            "req_atomic",
            operation.clone(),
            "key_client_1",
        );
        block_on(first.next_event()).unwrap().unwrap();
        block_on(first.commit_downstream(Some(200))).unwrap();
        block_on(first.next_event()).unwrap().unwrap();
        assert_eq!(
            markers
                .entries
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_str(),
            "req_atomic"
        );
        // 不驱动旧请求 EOF，新请求此时已经必须看到失败标记
        let mut retry = retry_session(&coordinator, "req_atomic_retry", operation, "key_client_1");
        assert!(block_on(retry.collect_uncommitted()).is_err());
        assert_eq!(provider.contexts.lock().unwrap().len(), 2);
        block_on(first.cancel_and_finalize()).unwrap();
        assert_eq!(
            markers
                .entries
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_str(),
            "req_atomic_retry"
        );
    }

    #[test]
    fn client_retry_late_success_should_keep_a_newer_failure() {
        let markers = Arc::new(RetryMarkers::default());
        markers.entries.lock().unwrap().insert(
            "key_client_1/thread/turn".to_owned(),
            ModelRequestId::new("req_old").unwrap(),
        );
        let (coordinator, _) = retry_coordinator(
            vec![
                Script::HangingStream {
                    account_id: "acct_first",
                    items: complete_stream(None),
                },
                retry_failure(),
            ],
            markers.clone(),
        );
        let operation = retry_turn_operation("thread", "turn");
        let mut slow = retry_session(&coordinator, "req_slow", operation.clone(), "key_client_1");
        block_on(slow.next_event()).unwrap().unwrap();
        block_on(slow.commit_downstream(Some(200))).unwrap();
        let mut newer = retry_session(&coordinator, "req_newer", operation, "key_client_1");
        assert!(block_on(newer.collect_uncommitted()).is_err());
        block_on(slow.next_event()).unwrap().unwrap();
        assert_eq!(
            markers
                .entries
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_str(),
            "req_newer"
        );
        block_on(slow.cancel_and_finalize()).unwrap();
    }

    #[test]
    fn client_retry_should_isolate_client_thread_and_turn_and_ignore_missing_identity() {
        for (client, operation) in [
            ("key_other", retry_turn_operation("thread", "turn")),
            ("key_client_1", retry_turn_operation("other", "turn")),
            ("key_client_1", retry_turn_operation("thread", "other")),
            ("key_client_1", generate_operation()),
        ] {
            let markers = Arc::new(RetryMarkers::default());
            markers.entries.lock().unwrap().insert(
                "key_client_1/thread/turn".to_owned(),
                ModelRequestId::new("req_old").unwrap(),
            );
            let (coordinator, provider) = retry_coordinator(
                vec![
                    retry_failure(),
                    Script::Stream {
                        account_id: "acct_first",
                        items: complete_stream(None),
                    },
                ],
                markers.clone(),
            );
            let mut session = retry_session(&coordinator, "req_distinct", operation, client);
            block_on(session.collect_uncommitted()).unwrap();
            block_on(session.commit_downstream(Some(200))).unwrap();
            assert_eq!(provider.contexts.lock().unwrap().len(), 2);
            assert_eq!(markers.entries.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn client_retry_store_failure_or_timeout_should_preserve_original_retries_and_error() {
        for stalled in [false, true] {
            let markers = Arc::new(RetryMarkers {
                unavailable: !stalled,
                stalled,
                ..Default::default()
            });
            let (coordinator, provider) =
                retry_coordinator((0..6).map(|_| retry_failure()).collect(), markers);
            let started = std::time::Instant::now();
            let mut session = retry_session(
                &coordinator,
                "req_unavailable",
                retry_turn_operation("thread", "turn"),
                "key_client_1",
            );
            let Err(EngineError::Provider(error)) = block_on(session.collect_uncommitted()) else {
                panic!("original upstream failure");
            };
            assert_eq!(error.upstream_status(), Some(503));
            assert_eq!(provider.contexts.lock().unwrap().len(), 6);
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }

    #[test]
    fn client_retry_should_preserve_other_retry_policies_and_not_mark_their_failures() {
        for seeded in [false, true] {
            let markers = Arc::new(RetryMarkers::default());
            if seeded {
                markers.entries.lock().unwrap().insert(
                    "key_client_1/thread/turn".to_owned(),
                    ModelRequestId::new("req_old").unwrap(),
                );
            }
            let failure = || {
                ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
                    .with_status(429)
                    .with_replay_safe()
                    .with_transient_retry_policy(
                        Duration::ZERO,
                        Duration::ZERO,
                        Duration::ZERO,
                        TransientRetryPolicy::RetryThenRotateAccount,
                    )
            };
            let scripts = vec![
                Script::Stream {
                    account_id: "acct_first",
                    items: vec![Err(failure())],
                },
                // 已提交输出后的失败直接交回客户端，不应创建或刷新本策略标记
                Script::Stream {
                    account_id: "acct_first",
                    items: vec![
                        Ok(GatewayEvent::Started(ResponseMeta::new("resp", "gpt-5"))),
                        Err(failure()),
                    ],
                },
            ];
            let (coordinator, provider) = retry_coordinator(scripts, markers.clone());
            let mut session = retry_session(
                &coordinator,
                "req_other_policy",
                retry_turn_operation("thread", "turn"),
                "key_client_1",
            );
            block_on(session.next_event()).unwrap().unwrap();
            block_on(session.commit_downstream(Some(200))).unwrap();
            assert!(block_on(session.next_event()).is_err());
            assert_eq!(provider.contexts.lock().unwrap().len(), 2);
            let entries = markers.entries.lock().unwrap();
            assert_eq!(entries.len(), usize::from(seeded));
            if seeded {
                assert_eq!(entries.values().next().unwrap().as_str(), "req_old");
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FinalState {
    error_kind: Option<GatewayErrorKind>,
    error_message: Option<String>,
    diagnostic_trace_json: Option<String>,
    outcome: ExecutionOutcome,
    send_state: UpstreamSendState,
    attempt_count: u32,
    committed: bool,
    client_status_code: Option<u16>,
    total_tokens: Option<u64>,
    image_input_tokens: Option<u64>,
    image_output_tokens: Option<u64>,
    image_generation_succeeded: Option<bool>,
    provider_error_code: Option<String>,
    raw_upstream_error: Option<String>,
    error_details: Option<String>,
    retry_after_ms: Option<u64>,
    latency_ms: Option<u64>,
    client_response_id: Option<String>,
    upstream_response_id: Option<String>,
    upstream_transport: Option<String>,
    http_version: Option<String>,
    websocket_pool: Option<String>,
    service_tier: Option<String>,
    upstream_request_id: Option<String>,
    upstream_status_code: Option<u16>,
    transport_decision_wait_ms: Option<u64>,
    connect_ms: Option<u64>,
    headers_ms: Option<u64>,
    first_event_ms: Option<u64>,
    first_reasoning_ms: Option<u64>,
    first_text_ms: Option<u64>,
    first_token_ms: Option<u64>,
    provider_processing_ms: Option<u64>,
    provider_metadata_json: Option<String>,
    cost_source: CostSource,
    cost_ticks: Option<u128>,
    cost_breakdown: Option<gateway_core::metering::CalculatedCostBreakdown>,
}

#[derive(Default)]
struct StoreState {
    created: usize,
    attempts: Vec<AttemptRecord>,
    send_states: Vec<UpstreamSendState>,
    commits: usize,
    committed_statuses: Vec<Option<u16>>,
    recorded_statuses: Vec<u16>,
    intermediate_failures: usize,
    intermediate_status_codes: Vec<Option<u16>>,
    intermediate_request_ids: Vec<Option<String>>,
    finalizations: Vec<FinalState>,
}

#[derive(Default)]
struct FakeStore {
    state: Mutex<StoreState>,
    failures: BTreeSet<StoreWriteFailure>,
    create_gate: Mutex<Option<oneshot::Receiver<()>>>,
    intermediate_gate: Mutex<Option<oneshot::Receiver<()>>>,
    send_state_gate: Mutex<Option<oneshot::Receiver<()>>>,
    finalize_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StoreWriteFailure {
    Create,
    Commit,
    Finalize,
}

impl FakeStore {
    fn failing(failure: StoreWriteFailure) -> Self {
        Self {
            failures: BTreeSet::from([failure]),
            ..Self::default()
        }
    }

    fn fails(&self, failure: StoreWriteFailure) -> Result<(), StoreError> {
        if self.failures.contains(&failure) {
            Err(StoreError::new(StoreErrorKind::Unavailable))
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl ExecutionStore for FakeStore {
    async fn create_model_request(&self, _request: NewModelRequest) -> Result<(), StoreError> {
        self.fails(StoreWriteFailure::Create)?;
        self.state.lock().expect("store lock").created += 1;
        let gate = self.create_gate.lock().expect("create gate lock").take();
        if let Some(gate) = gate {
            gate.await.expect("create released");
        }
        Ok(())
    }

    async fn record_attempt(&self, attempt: AttemptRecord) -> Result<(), StoreError> {
        self.state
            .lock()
            .expect("store lock")
            .attempts
            .push(attempt);
        Ok(())
    }

    async fn mark_send_state(
        &self,
        _request_id: &ModelRequestId,
        state: UpstreamSendState,
    ) -> Result<(), StoreError> {
        self.state
            .lock()
            .expect("store lock")
            .send_states
            .push(state);
        let gate = self
            .send_state_gate
            .lock()
            .expect("send state gate lock")
            .take();
        if let Some(gate) = gate {
            gate.await.expect("send state released");
        }
        Ok(())
    }

    async fn mark_downstream_committed(
        &self,
        _request_id: &ModelRequestId,
        _committed_at: SystemTime,
        client_status_code: Option<u16>,
    ) -> Result<(), StoreError> {
        self.fails(StoreWriteFailure::Commit)?;
        let mut state = self.state.lock().expect("store lock");
        state.commits += 1;
        state.committed_statuses.push(client_status_code);
        Ok(())
    }

    async fn record_client_status(
        &self,
        _request_id: &ModelRequestId,
        client_status_code: u16,
    ) -> Result<(), StoreError> {
        self.state
            .lock()
            .expect("store lock")
            .recorded_statuses
            .push(client_status_code);
        Ok(())
    }

    async fn record_intermediate_failure(
        &self,
        failure: IntermediateFailure,
    ) -> Result<(), StoreError> {
        let gate = self.intermediate_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.await.expect("intermediate failure released");
        }
        let mut state = self.state.lock().expect("store lock");
        state.intermediate_failures += 1;
        state
            .intermediate_status_codes
            .push(failure.upstream_status_code);
        state
            .intermediate_request_ids
            .push(failure.upstream_request_id);
        Ok(())
    }

    async fn finalize_model_request(
        &self,
        finalization: ModelRequestFinalization,
    ) -> Result<(), StoreError> {
        self.fails(StoreWriteFailure::Finalize)?;
        self.state
            .lock()
            .expect("store lock")
            .finalizations
            .push(FinalState {
                error_kind: finalization.error.as_ref().map(|error| error.kind()),
                error_message: finalization
                    .error
                    .as_ref()
                    .map(|error| error.safe_message().to_owned()),
                diagnostic_trace_json: finalization.diagnostic_trace_json,
                outcome: finalization.outcome,
                send_state: finalization.send_state,
                attempt_count: finalization.attempt_count,
                committed: finalization.downstream_committed_at.is_some(),
                client_status_code: finalization.client_status_code,
                total_tokens: finalization.usage.total_tokens,
                image_input_tokens: finalization.usage.image_input_tokens,
                image_output_tokens: finalization.usage.image_output_tokens,
                image_generation_succeeded: finalization.image_generation_succeeded,
                provider_error_code: finalization.provider_error_code,
                raw_upstream_error: finalization.raw_upstream_error,
                error_details: finalization.error_details,
                retry_after_ms: finalization.retry_after_ms,
                latency_ms: finalization.timings.latency_ms,
                client_response_id: finalization.client_response_id,
                upstream_response_id: finalization.upstream_response_id,
                upstream_transport: finalization.upstream_transport,
                http_version: finalization.http_version,
                websocket_pool: finalization.websocket_pool,
                service_tier: finalization.service_tier,
                upstream_request_id: finalization.upstream_request_id,
                upstream_status_code: finalization.upstream_status_code,
                transport_decision_wait_ms: finalization.timings.transport_decision_wait_ms,
                connect_ms: finalization.timings.connect_ms,
                headers_ms: finalization.timings.headers_ms,
                first_event_ms: finalization.timings.first_event_ms,
                first_reasoning_ms: finalization.timings.first_reasoning_ms,
                first_text_ms: finalization.timings.first_text_ms,
                first_token_ms: finalization.timings.first_token_ms,
                provider_processing_ms: finalization.timings.provider_processing_ms,
                provider_metadata_json: finalization.provider_metadata_json,
                cost_source: finalization.cost.source(),
                cost_ticks: finalization
                    .cost
                    .total()
                    .map(|total| total.amount().scaled()),
                cost_breakdown: finalization.cost.breakdown().cloned(),
            });
        let gate = self
            .finalize_gate
            .lock()
            .expect("finalize gate lock")
            .take();
        if let Some(gate) = gate {
            gate.await.expect("finalize released");
        }
        Ok(())
    }

    async fn recover_expired(&self, _now: SystemTime) -> Result<RecoveryReport, StoreError> {
        Ok(RecoveryReport::default())
    }
}

enum Script {
    Prepared(Box<ProviderStream>),
    Stream {
        account_id: &'static str,
        items: Vec<Result<GatewayEvent, ProviderError>>,
    },
    /// 产出 `items` 后永久悬挂的流；用于逼出会话级 deadline。
    HangingStream {
        account_id: &'static str,
        items: Vec<Result<GatewayEvent, ProviderError>>,
    },
    ObservedStream {
        account_id: &'static str,
        items: Vec<Result<ProviderEvent, ProviderError>>,
    },
    TranslatedStream {
        items: Vec<Result<ProviderEvent, ProviderError>>,
    },
    Error(ProviderError),
    WaitExpired(ProviderError),
    Waiting,
    Pending,
}

struct ScriptedProvider {
    reasoning_efforts: Mutex<VecDeque<Option<String>>>,
    name: &'static str,
    scripts: Mutex<VecDeque<Script>>,
    contexts: Mutex<Vec<AttemptContext>>,
    operations: Mutex<Vec<Operation>>,
    released_leases: Arc<AtomicUsize>,
    profile_resolutions: AtomicUsize,
}

struct TrackedLease(Arc<AtomicUsize>);

impl Drop for TrackedLease {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl ScriptedProvider {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            name: "openai",
            reasoning_efforts: Mutex::default(),
            scripts: Mutex::new(scripts.into()),
            contexts: Mutex::new(Vec::new()),
            operations: Mutex::new(Vec::new()),
            released_leases: Arc::new(AtomicUsize::new(0)),
            profile_resolutions: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn resolve_request_profile(
        &self,
    ) -> Result<Option<gateway_core::account::OpaqueProviderData>, ProviderError> {
        let generation = self.profile_resolutions.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some(gateway_core::account::OpaqueProviderData::new(
            Map::from_iter([("generation".to_owned(), json!(generation))]),
        )))
    }

    fn name(&self) -> &'static str {
        self.name
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        request: ProviderRequest,
        context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        self.operations
            .lock()
            .expect("operations lock")
            .push(request.operation().clone());
        self.contexts.lock().expect("contexts lock").push(context);
        let script = self
            .scripts
            .lock()
            .expect("scripts lock")
            .pop_front()
            .expect("one script per provider call");
        match script {
            Script::Prepared(stream) => Ok(*stream),
            Script::Waiting => {
                self.contexts
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .account_wait_budget()
                    .unwrap()
                    .enter(gateway_core::engine::AccountWaitMode::Sticky)
                    .unwrap();
                let _registration = TrackedLease(Arc::clone(&self.released_leases));
                futures::future::pending().await
            }
            Script::WaitExpired(error) => {
                self.contexts
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .account_wait_budget()
                    .expect("shared request budget")
                    .expire();
                Err(error)
            }
            Script::TranslatedStream { items } => {
                let metadata = ProviderCallMetadata::new(
                    request.candidate().provider().clone(),
                    request.candidate().upstream_model().cloned().unwrap(),
                    ProviderAccountId::new("acct_one").unwrap(),
                    UpstreamTransport::new("http_sse").unwrap(),
                );
                Ok(ProviderStream::new(
                    metadata,
                    Box::pin(futures::stream::iter(items)),
                    TrackedLease(Arc::clone(&self.released_leases)),
                )
                .with_native_response_translator(ChatTranslator(
                    gateway_protocol::chat_completions::responses::ChatStreamEncoder::new(
                        gateway_protocol::chat_completions::ChatIdentity {
                            id: "chatcmpl_fixture".into(),
                            created: 1,
                            model: "gpt-5".into(),
                        },
                        true,
                    ),
                )))
            }
            Script::Error(error) => Err(error),
            Script::Pending => futures::future::pending().await,
            Script::Stream { account_id, items } => {
                let candidate = request.candidate();
                let metadata = ProviderCallMetadata::new(
                    candidate.provider().clone(),
                    candidate
                        .upstream_model()
                        .cloned()
                        .expect("model route candidate"),
                    ProviderAccountId::new(account_id).expect("account id"),
                    UpstreamTransport::new("http_sse").expect("transport"),
                )
                .with_default_reasoning_effort(
                    self.reasoning_efforts.lock().unwrap().pop_front().flatten(),
                )
                .with_upstream_request_id(OpaqueUpstreamValue::new("upstream-request"));
                Ok(ProviderStream::new(
                    metadata,
                    Box::pin(futures::stream::iter(
                        items.into_iter().map(canonical_provider_event),
                    )),
                    TrackedLease(Arc::clone(&self.released_leases)),
                ))
            }
            Script::HangingStream { account_id, items } => {
                let candidate = request.candidate();
                let metadata = ProviderCallMetadata::new(
                    candidate.provider().clone(),
                    candidate
                        .upstream_model()
                        .cloned()
                        .expect("model route candidate"),
                    ProviderAccountId::new(account_id).expect("account id"),
                    UpstreamTransport::new("http_sse").expect("transport"),
                );
                Ok(ProviderStream::new(
                    metadata,
                    Box::pin(
                        futures::stream::iter(items.into_iter().map(canonical_provider_event))
                            .chain(futures::stream::pending()),
                    ),
                    TrackedLease(Arc::clone(&self.released_leases)),
                ))
            }
            Script::ObservedStream { account_id, items } => {
                let candidate = request.candidate();
                let metadata = ProviderCallMetadata::new(
                    candidate.provider().clone(),
                    candidate
                        .upstream_model()
                        .cloned()
                        .expect("model route candidate"),
                    ProviderAccountId::new(account_id).expect("account id"),
                    UpstreamTransport::new("websocket").expect("planned transport"),
                );
                Ok(ProviderStream::new(
                    metadata,
                    Box::pin(futures::stream::iter(items)),
                    (),
                ))
            }
        }
    }
}

fn generate_operation() -> Operation {
    let body = json!({
        "model": "gpt-5",
        "input": [{"type": "message", "role": "user", "content": "hello"}],
    });
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("request object").clone())
            .expect("OpenAI payload"),
    ))
}

fn image_generate_operation() -> Operation {
    let body = json!({
        "model": "gpt-5",
        "input": [{"type": "message", "role": "user", "content": "draw"}],
        "tools": [{"type": "image_generation"}],
    });
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("request object").clone())
            .expect("OpenAI payload"),
    ))
}

fn complete_stream(total_tokens: Option<u64>) -> Vec<Result<GatewayEvent, ProviderError>> {
    let mut events = vec![Ok(GatewayEvent::Started(ResponseMeta::new(
        "response-1",
        "gpt-5",
    )))];
    if total_tokens.is_some() {
        events.push(Ok(GatewayEvent::Usage(Usage {
            total_tokens,
            ..Usage::new()
        })));
    }
    events.push(Ok(GatewayEvent::Completed(ResponseMeta::new(
        "response-1",
        "gpt-5",
    ))));
    events
}

fn canonical_provider_event(
    event: Result<GatewayEvent, ProviderError>,
) -> Result<ProviderEvent, ProviderError> {
    event.map(ProviderEvent::canonical)
}

fn atomic_response_failed(response_id: &str, marker: &str) -> ProviderError {
    let started = ProviderEvent::canonical_with_wire(
        vec![GatewayEvent::Started(ResponseMeta::new(
            response_id,
            "gpt-5",
        ))],
        ProtocolWireEvent::json(
            "openai",
            Some("response.created".to_owned()),
            json!({
                "type": "response.created",
                "response": {"id": response_id, "model": "gpt-5", "status": "in_progress"}
            }),
        )
        .expect("started wire"),
    );
    let failed = ProviderEvent::wire(
        ProtocolWireEvent::json(
            "openai",
            Some("response.failed".to_owned()),
            json!({
                "type": "response.failed",
                "response": {
                    "id": response_id,
                    "status": "failed",
                    "error": {"code": "rate_limit_exceeded", "message": marker}
                }
            }),
        )
        .expect("failed wire"),
    );
    ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
        .with_status(429)
        .with_replay_safe()
        .with_atomic_client_events(vec![started, failed])
}

fn bare_atomic_response_failed(response_id: &str) -> ProviderError {
    let failed = ProviderEvent::canonical_with_wire(
        vec![GatewayEvent::Started(ResponseMeta::new(
            response_id,
            "fallback-model",
        ))],
        ProtocolWireEvent::json(
            "openai",
            Some("response.failed".to_owned()),
            json!({
                "type": "response.failed",
                "response": {
                    "id": response_id,
                    "status": "failed",
                    "error": {"code": "rate_limit_exceeded", "message": "bare failure"}
                }
            }),
        )
        .expect("bare failed wire"),
    );
    ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
        .with_status(429)
        .with_replay_safe()
        .with_atomic_client_events(vec![failed])
}

fn atomic_history_unavailable(response_id: &str) -> ProviderError {
    let failed = ProviderEvent::wire(
        ProtocolWireEvent::json(
            "openai",
            Some("response.failed".to_owned()),
            json!({
                "type": "response.failed",
                "response": {
                    "id": response_id,
                    "status": "failed",
                    "error": {
                        "code": "previous_response_not_found",
                        "message": "Previous response was not found. Retrying the full request."
                    }
                }
            }),
        )
        .expect("history unavailable wire"),
    );
    ProviderError::new(
        ProviderErrorKind::ContinuationRecoveryRequired,
        UpstreamSendState::Sent,
    )
    .with_status(400)
    .with_continuation_failure(ContinuationFailure::HistoryUnavailable)
    .with_atomic_client_events(vec![failed])
}

fn image_stream(image_output_tokens: Option<u64>) -> Vec<Result<GatewayEvent, ProviderError>> {
    let mut usage = Usage::new();
    usage.input_tokens = Some(12);
    usage.output_tokens = Some(5);
    usage.image_input_tokens = Some(31);
    usage.image_output_tokens = image_output_tokens;
    usage.total_tokens = Some(17);
    vec![
        Ok(GatewayEvent::Started(ResponseMeta::new(
            "response-image",
            "gpt-5",
        ))),
        Ok(GatewayEvent::Usage(usage)),
        Ok(GatewayEvent::Completed(ResponseMeta::new(
            "response-image",
            "gpt-5",
        ))),
    ]
}

fn plan(operation: &Operation) -> RoutingPlan {
    plan_with_policy(
        operation,
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).expect("account concurrency"),
            Duration::from_millis(50),
        ),
    )
}

fn plan_with_policy(
    operation: &Operation,
    account_selection_policy: AccountSelectionPolicy,
) -> RoutingPlan {
    plan_with_tuning(
        operation,
        account_selection_policy,
        gateway_core::routing::RequestTuning::defaults(),
    )
}

fn plan_with_tuning(
    operation: &Operation,
    account_selection_policy: AccountSelectionPolicy,
    tuning: gateway_core::routing::RequestTuning,
) -> RoutingPlan {
    plan_with_extra_accounts(operation, account_selection_policy, tuning, &[])
}

fn plan_with_extra_accounts(
    operation: &Operation,
    account_selection_policy: AccountSelectionPolicy,
    tuning: gateway_core::routing::RequestTuning,
    extra: &[&str],
) -> RoutingPlan {
    plan_with_overload(
        operation,
        account_selection_policy,
        tuning,
        extra,
        OverloadWaitAction::SwitchAccount,
        vec![30, 60, 120],
    )
}

fn plan_with_overload(
    operation: &Operation,
    account_selection_policy: AccountSelectionPolicy,
    tuning: gateway_core::routing::RequestTuning,
    extra: &[&str],
    action: OverloadWaitAction,
    delays: Vec<u32>,
) -> RoutingPlan {
    let provider = ProviderKind::new("openai").expect("provider");
    let public_model = PublicModelId::new("gpt-5").expect("public model");
    let capabilities = ModelCapabilities::new(BTreeSet::from([operation.kind()]), Some(32_000))
        .with_upstream_feature_validation();
    let directory = Arc::new(RuntimeAccountDirectory::new(
        [
            "acct_failed",
            "acct_first",
            "acct_image",
            "acct_observation_mismatch",
            "acct_observed",
            "acct_one",
            "acct_only",
            "acct_other",
            "acct_required",
            "acct_second",
            "acct_tool",
            "acct_two",
            "acct_wrong",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .map(|id| {
            (
                ProviderAccountId::new(id).expect("account"),
                RuntimeAccount::new(provider.clone(), BTreeSet::new()),
            )
        })
        .collect(),
    ));
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("config revision"),
        account_selection_policy,
        vec![provider.clone()],
        vec![ProviderModel::new(
            provider.clone(),
            UpstreamModelId::new("gpt-5").expect("upstream model"),
            capabilities,
        )],
        Vec::new(),
    )
    .expect("snapshot")
    .with_request_tuning(tuning)
    .with_overload_retry(action, delays.into())
    .with_account_directory(Arc::clone(&directory));
    snapshot
        .plan(
            &public_model,
            operation,
            Arc::new(FrozenAccountScope::new(
                directory,
                ClientRoutingScope::all_accounts(),
            )),
            &RoutingContext {
                required_provider: Some(provider),
                ..RoutingContext::default()
            },
        )
        .expect("routing plan")
}

fn model_request(operation: &Operation, deadline: SystemTime) -> NewModelRequest {
    let client_key = ClientApiKeyId::new("key_client_1").expect("client key id");
    NewModelRequest {
        admission_decision_ms: None,
        id: ModelRequestId::new("req_core_1").expect("request id"),
        client_api_key_id: Some(client_key.clone()),
        client_api_key_ref: client_key,
        config_revision: ConfigRevision::new(1).expect("config revision"),
        routing: AccountRoutingSnapshot::all(),
        protocol: "openai".to_owned(),
        operation: operation.kind(),
        endpoint: "responses".to_owned(),
        client_transport: "http_sse".to_owned(),
        requested_model: Some(PublicModelId::new("gpt-5").expect("model")),
        client_ip: Some("127.0.0.1".parse().expect("client IP")),
        user_agent: Some("gateway-core-test".to_owned()),
        reasoning_effort: Some("medium".to_owned()),
        reasoning_preset: Some("balanced".to_owned()),
        request_kind: Some("responses".to_owned()),
        subagent_kind: None,
        compact: false,
        continuation: Default::default(),
        image_generation_requested: operation.image_generation_requested(),
        started_at: SystemTime::now(),
        deadline_at: deadline.into(),
    }
}

fn coordinator(
    scripts: Vec<Script>,
) -> (
    AttemptCoordinator<FakeStore>,
    Arc<FakeStore>,
    Arc<ScriptedProvider>,
) {
    let store = Arc::new(FakeStore::default());
    coordinator_with_store(scripts, store)
}

fn coordinator_with_store(
    scripts: Vec<Script>,
    store: Arc<FakeStore>,
) -> (
    AttemptCoordinator<FakeStore>,
    Arc<FakeStore>,
    Arc<ScriptedProvider>,
) {
    let provider = Arc::new(ScriptedProvider::new(scripts));
    let mut registry = ProviderRegistry::builder();
    registry
        .register(provider.clone())
        .expect("register provider");
    let engine = GatewayEngine::new(store.clone(), registry.build());
    (AttemptCoordinator::new(engine), store, provider)
}

fn terminal_non_idempotent_failure(
    items: Vec<Result<GatewayEvent, ProviderError>>,
    continuation: Option<ContinuationBinding>,
) -> (Arc<FakeStore>, Arc<ScriptedProvider>) {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items,
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        continuation,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted()).expect_err("failure must be terminal");
    assert!(matches!(
        error,
        gateway_core::engine::EngineError::Provider(_)
    ));
    (store, provider)
}

#[test]
fn attempt_reasoning_effort_preserves_explicit_values_and_replaces_catalog_defaults() {
    for explicit in [None, Some("high")] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, store, provider) = coordinator(vec![
            Script::Stream {
                account_id: "acct_one",
                items: vec![Err(ProviderError::new(
                    ProviderErrorKind::Unauthorized,
                    UpstreamSendState::Sent,
                )
                .with_replay_safe())],
            },
            Script::Stream {
                account_id: "acct_two",
                items: complete_stream(Some(12)),
            },
        ]);
        *provider.reasoning_efforts.lock().unwrap() = VecDeque::from([Some("low".into()), None]);
        let mut request = model_request(&operation, SystemTime::now() + Duration::from_secs(30));
        request.reasoning_effort = explicit.map(str::to_owned);
        let mut session = block_on(coordinator.start(
            request,
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        block_on(session.collect_uncommitted()).unwrap();
        block_on(session.commit_downstream(Some(200))).unwrap();
        let state = store.state.lock().unwrap();
        assert_eq!(state.attempts.len(), 2);
        assert_eq!(
            state.attempts[0].reasoning_effort.as_deref(),
            explicit.or(Some("low"))
        );
        assert_eq!(state.attempts[1].reasoning_effort.as_deref(), explicit);
    }
}

#[test]
fn success_updates_one_model_request_and_persists_usage() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(Some(12)),
    }]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let events = block_on(session.collect_uncommitted()).expect("collect response");
    assert_eq!(events.len(), 3);
    let started_id = match &events[0].canonical_facts()[0] {
        GatewayEvent::Started(metadata) => metadata.response_id(),
        event => panic!("unexpected first event: {event:?}"),
    };
    let completed_id = match &events[2].canonical_facts()[0] {
        GatewayEvent::Completed(metadata) => metadata.response_id(),
        event => panic!("unexpected final event: {event:?}"),
    };
    assert_eq!(started_id, "response-1");
    assert_eq!(started_id, completed_id);
    assert!(!session.is_finalized());
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    assert!(session.is_finalized());
    assert_eq!(
        session.provider_attempt_outcomes(),
        &[ProviderAttemptOutcome::Succeeded {
            provider_kind: ProviderKind::new("openai").expect("provider"),
        }]
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.created, 1);
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.commits, 1);
    assert_eq!(state.committed_statuses, vec![Some(200)]);
    assert_eq!(state.intermediate_failures, 0);
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.outcome, ExecutionOutcome::Succeeded);
    assert_eq!(finalization.send_state, UpstreamSendState::Sent);
    assert_eq!(finalization.attempt_count, 1);
    assert!(finalization.committed);
    assert_eq!(finalization.client_status_code, Some(200));
    assert_eq!(finalization.total_tokens, Some(12));
    assert!(finalization.latency_ms.is_some());
    assert_eq!(finalization.client_response_id.as_deref(), Some(started_id));
    assert_eq!(
        finalization.upstream_response_id.as_deref(),
        Some("response-1")
    );
}

#[test]
fn deferred_non_delivery_preserves_commit_usage_and_attempt_boundaries() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let mut items = vec![Ok(ProviderEvent::wire(
        ProtocolWireEvent::raw_sse("openai", Bytes::from_static(b": keep-alive\n\n")).unwrap(),
    ))];
    items.extend(
        complete_stream(Some(12))
            .into_iter()
            .map(canonical_provider_event),
    );
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_one",
        items,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    let comment = block_on(session.next_event()).unwrap().unwrap();
    assert_eq!(
        comment.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::DownstreamCommitRequired)
    ));
    session.defer_downstream_commit().unwrap();
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    assert_eq!(store.state.lock().unwrap().commits, 0);
    let started = block_on(session.next_event()).unwrap().unwrap();
    assert_eq!(
        started.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    block_on(session.commit_downstream(Some(200))).unwrap();
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    while block_on(session.next_event()).unwrap().is_some() {}
    let state = store.state.lock().unwrap();
    assert_eq!(state.commits, 1);
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert_eq!(state.finalizations[0].total_tokens, Some(12));
    assert_eq!(state.finalizations[0].client_status_code, Some(200));
}

#[test]
fn deferred_non_delivery_can_cancel_without_success_or_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_one",
        items: vec![Ok(ProviderEvent::wire(
            ProtocolWireEvent::raw_sse("openai", Bytes::from_static(b": keep-alive\n\n")).unwrap(),
        ))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(block_on(session.next_event()).unwrap().is_some());
    session.defer_downstream_commit().unwrap();
    block_on(session.cancel_and_finalize()).unwrap();
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    let state = store.state.lock().unwrap();
    assert_eq!(state.commits, 0);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
    assert!(!state.finalizations[0].committed);
}

#[test]
fn deferred_comment_does_not_prevent_safe_account_rotation_before_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![
                Ok(ProviderEvent::wire(
                    ProtocolWireEvent::raw_sse("openai", Bytes::from_static(b": keep-alive\n\n"))
                        .unwrap(),
                )),
                Err(
                    ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
                        .with_status(429)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(Some(12)),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(block_on(session.next_event()).unwrap().is_some());
    session.defer_downstream_commit().unwrap();
    assert!(block_on(session.next_event()).unwrap().is_some());
    block_on(session.commit_downstream(Some(200))).unwrap();
    while block_on(session.next_event()).unwrap().is_some() {}
    assert_eq!(provider.contexts.lock().unwrap().len(), 2);
    let state = store.state.lock().unwrap();
    assert_eq!(state.commits, 1);
    assert_eq!(state.attempts.len(), 2);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert_eq!(state.finalizations[0].total_tokens, Some(12));
}

#[test]
fn completed_buffered_result_cannot_be_deferred() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(Some(12)),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    block_on(session.collect_uncommitted()).unwrap();
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    block_on(session.commit_downstream(Some(200))).unwrap();
    assert!(session.is_finalized());
}

#[test]
fn completed_stream_event_cannot_be_deferred_before_upstream_eof() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(None),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(block_on(session.next_event()).unwrap().is_some());
    session.defer_downstream_commit().unwrap();
    let completed = block_on(session.next_event()).unwrap().unwrap();
    assert_eq!(
        completed.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    assert_eq!(store.state.lock().unwrap().commits, 0);
    block_on(session.cancel_and_finalize()).unwrap();
    assert!(session.is_finalized());
}

#[test]
fn observation_store_failures_never_block_successful_delivery() {
    for failure in [
        StoreWriteFailure::Create,
        StoreWriteFailure::Commit,
        StoreWriteFailure::Finalize,
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let store = Arc::new(FakeStore::failing(failure));
        let (coordinator, _, provider) = coordinator_with_store(
            vec![Script::Stream {
                account_id: "acct_one",
                items: complete_stream(None),
            }],
            store,
        );
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .expect("start execution");

        let events = block_on(session.collect_uncommitted())
            .unwrap_or_else(|error| panic!("{failure:?} blocked collection: {error}"));
        assert_eq!(events.len(), 2);
        block_on(session.commit_downstream(Some(200)))
            .unwrap_or_else(|error| panic!("{failure:?} blocked commit: {error}"));
        assert!(session.is_finalized());
        assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    }
}

#[test]
fn terminal_provider_error_preserves_request_local_upstream_response() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let raw_body = Bytes::from_static(b"{\"upstream\":\"unchanged\"}\x00");
    let provider_error =
        ProviderError::new(ProviderErrorKind::InvalidRequest, UpstreamSendState::Sent)
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                422,
                Some(b"application/problem+json".to_vec()),
                raw_body.clone(),
            ));
    let (coordinator, _, _) = coordinator(vec![Script::Error(provider_error)]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let error = block_on(session.collect_uncommitted()).expect_err("provider rejection");
    let EngineError::Provider(error) = error else {
        panic!("expected provider error");
    };
    let response = error
        .client_visible_upstream_response()
        .expect("request-local upstream response");

    assert_eq!(response.status(), 422);
    assert_eq!(response.body(), &raw_body);
}

#[test]
fn success_preserves_opaque_upstream_response_id_and_builds_native_pin() {
    let response_id = format!("resp_{}\0opaque", "x".repeat(4_096));
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: vec![
            Ok(GatewayEvent::Started(ResponseMeta::new(
                response_id.clone(),
                "gpt-5",
            ))),
            Ok(GatewayEvent::Completed(ResponseMeta::new(
                response_id.clone(),
                "gpt-5",
            ))),
        ],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("collect opaque response");
    let provider_state = ProviderSessionState::new("openai", Map::new()).expect("provider state");
    let pin = session
        .native_continuation_pin(&provider_state)
        .expect("native continuation pin");
    assert_eq!(pin.previous_response_id().as_str(), response_id);
    assert_eq!(pin.upstream_response_id().as_str(), response_id);

    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");
    assert_eq!(
        state.finalizations[0].client_response_id,
        Some(response_id.clone())
    );
    assert_eq!(
        state.finalizations[0].upstream_response_id,
        Some(response_id)
    );
}

#[test]
fn canonical_identity_change_and_empty_terminal_id_are_observational() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: vec![
            Ok(GatewayEvent::Started(ResponseMeta::new(
                "response-created",
                "gpt-5",
            ))),
            Ok(GatewayEvent::Completed(ResponseMeta::new("", "gpt-5"))),
        ],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("identity observation cannot fail delivery");
    let provider_state = ProviderSessionState::new("openai", Map::new()).expect("provider state");
    let pin = session
        .native_continuation_pin(&provider_state)
        .expect("empty opaque response ID remains recordable");
    assert_eq!(pin.previous_response_id().as_str(), "");
    assert_eq!(pin.upstream_response_id().as_str(), "");

    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");
    assert_eq!(
        state.finalizations[0].client_response_id.as_deref(),
        Some("")
    );
    assert_eq!(
        state.finalizations[0].upstream_response_id.as_deref(),
        Some("")
    );
}

fn finalized_image_request(image_output_tokens: Option<u64>) -> FinalState {
    let operation = image_generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_image",
        items: image_stream(image_output_tokens),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start image execution");
    block_on(session.collect_uncommitted()).expect("collect image response");
    block_on(session.commit_downstream(Some(200))).expect("commit image response");

    store.state.lock().expect("store lock").finalizations[0].clone()
}

#[test]
fn image_request_with_output_should_persist_success_and_image_tokens() {
    let finalization = finalized_image_request(Some(9));

    assert_eq!(
        (
            finalization.image_generation_succeeded,
            finalization.image_input_tokens,
            finalization.image_output_tokens,
        ),
        (Some(true), Some(31), Some(9))
    );
}

#[test]
fn image_request_without_output_should_persist_failure() {
    let finalization = finalized_image_request(None);

    assert_eq!(finalization.image_generation_succeeded, Some(false));
}

#[test]
fn failed_image_request_should_persist_failure() {
    let operation = image_generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_image",
        items: vec![Err(ProviderError::new(
            ProviderErrorKind::Protocol,
            UpstreamSendState::Sent,
        ))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start image execution");
    block_on(session.collect_uncommitted()).expect_err("image request should fail");
    let state = store.state.lock().expect("store lock");

    assert_eq!(
        state.finalizations[0].image_generation_succeeded,
        Some(false)
    );
}

#[test]
fn failure_request_id_prefers_error_then_response_observation() {
    for error_request_id in [None, Some("upstream-error")] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let observation = ProviderResponseObservation::new(
            UpstreamTransport::new("http_sse").expect("transport"),
        )
        .with_status_code(200)
        .with_request_id(OpaqueUpstreamValue::new("upstream-opening"));
        let mut error =
            ProviderError::new(ProviderErrorKind::InvalidRequest, UpstreamSendState::Sent)
                .with_status(400);
        if let Some(request_id) = error_request_id {
            error = error.with_upstream_request_id(OpaqueUpstreamValue::new(request_id));
        }
        let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_observed",
            items: vec![Ok(ProviderEvent::observation(observation)), Err(error)],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .expect("start execution");

        assert!(matches!(
            block_on(session.collect_uncommitted()),
            Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::InvalidRequest
        ));
        let state = store.state.lock().expect("store lock");
        let finalization = &state.finalizations[0];
        assert_eq!(
            finalization.upstream_request_id.as_deref(),
            Some(error_request_id.unwrap_or("upstream-opening"))
        );
        assert_eq!(finalization.upstream_status_code, Some(400));
    }
}

#[test]
fn response_observation_is_persisted_but_never_delivered() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let observation = ProviderResponseObservation::new(
        UpstreamTransport::new("http_sse").expect("actual transport"),
    )
    .with_http_version(UpstreamHttpVersion::Http2)
    .with_websocket_pool(WebSocketPoolKind::New)
    .with_status_code(200)
    .with_request_id(OpaqueUpstreamValue::new("upstream-observed"))
    .try_with_service_tier("priority")
    .expect("service tier")
    .with_timings(ProviderResponseTimings {
        transport_decision_wait_ms: Some(7),
        connect_ms: Some(11),
        headers_ms: Some(13),
        first_event_ms: Some(17),
        ..ProviderResponseTimings::default()
    });
    let mut items = vec![Ok(ProviderEvent::observation(observation))];
    items.extend(
        complete_stream(Some(21))
            .into_iter()
            .map(canonical_provider_event),
    );
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_observed",
        items,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let events = block_on(session.collect_uncommitted()).expect("collect response");
    assert_eq!(events.len(), 3);
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let state = store.state.lock().expect("store lock");
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.upstream_transport.as_deref(), Some("http_sse"));
    assert_eq!(finalization.http_version.as_deref(), Some("HTTP/2"));
    assert_eq!(finalization.websocket_pool.as_deref(), Some("new"));
    assert_eq!(finalization.service_tier.as_deref(), Some("priority"));
    assert_eq!(
        finalization.upstream_request_id.as_deref(),
        Some("upstream-observed")
    );
    assert_eq!(finalization.upstream_status_code, Some(200));
    assert_eq!(finalization.transport_decision_wait_ms, Some(7));
    assert_eq!(finalization.connect_ms, Some(11));
    assert_eq!(finalization.headers_ms, Some(13));
    assert_eq!(finalization.first_event_ms, Some(17));
}

#[test]
fn mismatched_response_observation_should_not_interrupt_client_events() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let first = ProviderEvent::observation(ProviderResponseObservation::new(
        UpstreamTransport::new("websocket").expect("first transport"),
    ));
    let mismatched = ProviderEvent::observation(ProviderResponseObservation::new(
        UpstreamTransport::new("http_sse").expect("mismatched transport"),
    ));
    let mut items = vec![Ok(first), Ok(mismatched)];
    items.extend(
        complete_stream(None)
            .into_iter()
            .map(canonical_provider_event),
    );
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_observation_mismatch",
        items,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let events = block_on(session.collect_uncommitted()).expect("client events survive");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    assert_eq!(events.len(), 2);
    assert_eq!(
        store.state.lock().expect("store lock").finalizations[0]
            .upstream_transport
            .as_deref(),
        Some("websocket")
    );
}

#[test]
fn response_observation_should_persist_provider_metadata_and_output_timings() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let metadata = gateway_core::event::ProviderResponseMetadata::new(
        serde_json::json!({"effectiveModel": "gpt-test", "firstTokenMs": 23}).to_string(),
    )
    .expect("provider metadata object");
    let observation = ProviderResponseObservation::new(
        UpstreamTransport::new("websocket").expect("actual transport"),
    )
    .with_timings(ProviderResponseTimings {
        first_event_ms: Some(11),
        first_reasoning_ms: Some(17),
        first_text_ms: Some(19),
        first_token_ms: Some(17),
        provider_processing_ms: Some(5),
        ..ProviderResponseTimings::default()
    })
    .with_provider_metadata(metadata);
    let mut items = vec![Ok(ProviderEvent::observation(observation))];
    items.extend(
        complete_stream(Some(21))
            .into_iter()
            .map(canonical_provider_event),
    );
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_observed",
        items,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let state = store.state.lock().expect("store lock");
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.first_event_ms, Some(11));
    assert_eq!(finalization.first_reasoning_ms, Some(17));
    assert_eq!(finalization.first_text_ms, Some(19));
    assert_eq!(finalization.first_token_ms, Some(17));
    assert_eq!(finalization.provider_processing_ms, Some(5));
    assert_eq!(
        finalization.provider_metadata_json.as_deref(),
        Some("{\"effectiveModel\":\"gpt-test\",\"firstTokenMs\":23}")
    );
}

#[test]
fn empty_tool_call_delta_should_not_preempt_provider_first_token_timing() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let transport = UpstreamTransport::new("websocket").expect("actual transport");
    let initial_observation = ProviderResponseObservation::new(transport.clone());
    let output_observation =
        ProviderResponseObservation::new(transport).with_timings(ProviderResponseTimings {
            first_token_ms: Some(37),
            ..ProviderResponseTimings::default()
        });
    let items = vec![
        Ok(ProviderEvent::observation(initial_observation)),
        Ok(ProviderEvent::canonical(GatewayEvent::Started(
            ResponseMeta::new("response-tool", "gpt-5"),
        ))),
        Ok(ProviderEvent::canonical(GatewayEvent::ContentAdded(
            ContentItem::new(0, ContentKind::ToolCall),
        ))),
        Ok(ProviderEvent::canonical(GatewayEvent::ToolCallDelta(
            ToolCallDelta {
                content_index: 0,
                call_id: "call-tool".to_owned(),
                name: Some("apply_patch".to_owned()),
                arguments_delta: String::new(),
            },
        ))),
        Ok(ProviderEvent::observation(output_observation)),
        Ok(ProviderEvent::canonical(GatewayEvent::Completed(
            ResponseMeta::new("response-tool", "gpt-5"),
        ))),
    ];
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_tool",
        items,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let state = store.state.lock().expect("store lock");
    assert_eq!(state.finalizations[0].first_token_ms, Some(37));
}

#[test]
fn unknown_wire_event_before_response_identity_is_discarded_with_retried_attempt() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let unknown = ProtocolWireEvent::json(
        "openai",
        Some("response.future_event".to_owned()),
        serde_json::json!({"type": "response.future_event", "opaque": true}),
    )
    .expect("wire event");
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![
                Ok(ProviderEvent::wire(unknown)),
                Err(
                    ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("retry response");
    block_on(session.commit_downstream(Some(200))).expect("commit winning response");

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    assert!(provider.scripts.lock().expect("scripts lock").is_empty());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn discarded_attempt_observation_does_not_leak_into_retry_result() {
    check_discarded_attempt_observation(false, true);
}

#[test]
fn atomic_failure_observation_does_not_leak_into_retry_result() {
    check_discarded_attempt_observation(true, true);
}

#[test]
fn atomic_failure_observation_fills_missing_error_identity_and_status() {
    check_discarded_attempt_observation(true, false);
}

fn check_discarded_attempt_observation(atomic: bool, explicit_error_identity: bool) {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let first_observation = ProviderResponseObservation::new(
        UpstreamTransport::new("websocket").expect("first transport"),
    )
    .with_http_version(UpstreamHttpVersion::Http11)
    .with_status_code(503)
    .with_request_id(OpaqueUpstreamValue::new("discarded-request"))
    .with_timings(ProviderResponseTimings {
        transport_decision_wait_ms: Some(7),
        connect_ms: Some(11),
        headers_ms: Some(13),
        first_event_ms: Some(987_654),
        provider_processing_ms: Some(41),
        ..ProviderResponseTimings::default()
    });
    let second_observation = ProviderResponseObservation::new(
        UpstreamTransport::new("http_sse").expect("second transport"),
    )
    .with_http_version(UpstreamHttpVersion::Http2)
    .with_status_code(200)
    .with_request_id(OpaqueUpstreamValue::new("winning-request"));
    let mut second_items = vec![Ok(ProviderEvent::observation(second_observation))];
    second_items.extend(
        complete_stream(None)
            .into_iter()
            .map(canonical_provider_event),
    );
    let observation_event = ProviderEvent::observation(first_observation);
    let mut failure = ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
        .with_replay_safe()
        .with_diagnostic(
            gateway_core::error::ProviderDiagnostic::new("response event idle timeout after 300s")
                .with_classification("receive", "receive_idle_timeout"),
        );
    if explicit_error_identity {
        failure = failure
            .with_status(504)
            .with_upstream_request_id(OpaqueUpstreamValue::new("discarded-error"));
    }
    let first_items = if atomic {
        vec![Err(
            failure.with_atomic_client_events(vec![observation_event])
        )]
    } else {
        vec![Ok(observation_event), Err(failure)]
    };
    let (coordinator, store, _) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: first_items,
        },
        Script::ObservedStream {
            account_id: "acct_second",
            items: second_items,
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("retry response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let state = store.state.lock().expect("store lock");
    let finalization = &state.finalizations[0];
    let trace: Value =
        serde_json::from_str(finalization.diagnostic_trace_json.as_deref().unwrap()).unwrap();
    let events = trace["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["stage"] == "attempt.failed" && event["attemptIndex"] == 1)
    );
    assert!(
        events
            .iter()
            .any(|event| event["stage"] == "attempt.started" && event["attemptIndex"] == 2)
    );
    let failed = events
        .iter()
        .find(|event| event["stage"] == "attempt.failed")
        .unwrap();
    assert_eq!(
        failed["data"]["diagnostic"],
        serde_json::json!({
            "stage": "receive", "code": "receive_idle_timeout", "message": "response event idle timeout after 300s"
        })
    );
    assert_eq!(events.last().unwrap()["stage"], "request.finished");

    assert_eq!(finalization.upstream_transport.as_deref(), Some("http_sse"));
    assert_eq!(finalization.http_version.as_deref(), Some("HTTP/2"));
    assert_eq!(
        finalization.upstream_request_id.as_deref(),
        Some("winning-request")
    );
    assert_eq!(finalization.upstream_status_code, Some(200));
    assert_eq!(finalization.transport_decision_wait_ms, None);
    assert_eq!(finalization.connect_ms, None);
    assert_eq!(finalization.headers_ms, None);
    assert_eq!(finalization.provider_processing_ms, None);
    assert!(
        finalization
            .first_event_ms
            .is_some_and(|elapsed| elapsed < 987_654)
    );
    assert_eq!(
        state.intermediate_status_codes,
        vec![Some(if explicit_error_identity { 504 } else { 503 })]
    );
    assert_eq!(
        state.intermediate_request_ids,
        vec![Some(
            if explicit_error_identity {
                "discarded-error"
            } else {
                "discarded-request"
            }
            .to_owned()
        )]
    );
}

#[test]
fn websocket_success_keeps_client_http_status_absent() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(None),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(None)).expect("commit WebSocket response");

    let state = store.state.lock().expect("store lock");
    assert_eq!(state.committed_statuses, vec![None]);
    assert_eq!(state.finalizations[0].client_status_code, None);
}

#[test]
fn success_without_response_observation_persists_no_upstream_status() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(None),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let state = store.state.lock().expect("store lock");
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert_eq!(state.finalizations[0].upstream_status_code, None);
}

#[test]
fn missing_attempt_is_classified_internal_not_no_available_provider() {
    assert_eq!(
        gateway_error_from_engine(&EngineError::EmptyRoutingPlan).kind(),
        GatewayErrorKind::NoAvailableProvider
    );
    assert_eq!(
        gateway_error_from_engine(&EngineError::NoActiveAttempt).kind(),
        GatewayErrorKind::Internal
    );
}

#[test]
fn authenticated_native_continuation_reaches_every_attempt_context() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(None),
    }]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-secret-id"),
        PreviousResponseId::new("provider-native-id"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_one").expect("account"),
    );

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");
    let _events = block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(
        contexts[0]
            .continuation()
            .expect("continuation")
            .pinned()
            .expect("pinned continuation")
            .previous_response_id()
            .as_str(),
        "previous-secret-id"
    );
    assert_eq!(
        contexts[0]
            .continuation()
            .expect("continuation")
            .pinned()
            .expect("pinned continuation")
            .upstream_response_id()
            .as_str(),
        "provider-native-id"
    );
    let owner = contexts[0]
        .account_state_owner()
        .expect("continuation account-state owner");
    assert!(owner.matches(
        &ProviderKind::new("openai").expect("provider"),
        &ProviderAccountId::new("acct_one").expect("account"),
    ));
}

#[test]
fn streaming_native_continuation_delivers_started_event_before_later_output() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: complete_stream(None),
    }]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_one").expect("account"),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");

    let first = block_on(session.next_event())
        .expect("first event")
        .expect("started event");
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    let events = first.into_provider_events();
    assert!(matches!(
        events.as_slice(),
        [event]
            if matches!(event.canonical_facts(), [GatewayEvent::Started(_)])
    ));

    block_on(session.commit_downstream(Some(200))).expect("commit started event");
    while block_on(session.next_event())
        .expect("remaining event")
        .is_some()
    {}
}

#[test]
fn native_continuation_uses_provider_defined_owner_then_cross_account_recovery() {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate operation");
    };
    let mut payload = Map::new();
    payload.insert("transcript".to_owned(), Value::Array(Vec::new()));
    let operation = Operation::Generate(generate.with_provider_session_state(
        ProviderSessionState::new("openai", payload).expect("provider session state"),
    ));
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_one",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "response-native",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
                        .with_continuation_failure(ContinuationFailure::HistoryUnavailable)
                        .with_continuation_recovery_disposition(
                            ContinuationRecoveryDisposition::ProviderReplayAllowed,
                        )
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_one",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_two",
            items: complete_stream(None),
        },
    ]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-secret-id"),
        PreviousResponseId::new("provider-native-id"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_one").expect("account"),
    );

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("provider-defined recovery succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 3);
    assert_eq!(
        contexts[0].continuation_attempt(),
        ContinuationAttempt::Native
    );
    assert_eq!(
        contexts[1].continuation_attempt(),
        ContinuationAttempt::ReplayOwner
    );
    assert_eq!(
        contexts[2].continuation_attempt(),
        ContinuationAttempt::ReplayAny
    );
    assert!(
        contexts[2]
            .excluded_accounts()
            .contains(&ProviderAccountId::new("acct_one").expect("account"))
    );
}

#[test]
fn native_capacity_above_wait_limit_rotates_before_requesting_client_replay() {
    use OverloadWaitAction::{ReturnError, SwitchAccount};
    for (seconds, replacement, rotations, committed_prelude, action, expected_attempts) in [
        (309, true, 1, false, SwitchAccount, 2),
        (317, true, 1, true, SwitchAccount, 2),
        (309, false, 1, false, SwitchAccount, 2),
        (240, true, 1, false, SwitchAccount, 1),
        (309, true, 0, false, SwitchAccount, 1),
        (309, true, 1, false, ReturnError, 1),
        (317, true, 1, true, ReturnError, 1),
    ] {
        let Operation::Generate(generate) = generate_operation() else {
            unreachable!()
        };
        let operation =
            Operation::Generate(generate.with_provider_session_state(
                ProviderSessionState::new("openai", Map::new()).unwrap(),
            ));
        let route_plan = plan_with_overload(
            &operation,
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
            gateway_core::routing::RequestTuning {
                max_account_switches: rotations,
                max_retry_after_seconds: 240,
                ..gateway_core::routing::RequestTuning::defaults()
            },
            &[],
            action,
            vec![30, 60, 120],
        );
        let original_body = Bytes::from(json!({"error": {"code": "server_is_overloaded", "headers": {"retry-after": seconds.to_string(), "retry-after-ms": (seconds * 1000).to_string()}}}).to_string());
        let original = transient_rejection()
            .with_retry_after(Duration::from_secs(seconds))
            .with_raw_upstream_error(gateway_core::error::RawUpstreamError::new(
                String::from_utf8(original_body.to_vec()).unwrap(),
            ))
            .with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::ClientReplayRequired,
            );
        let original = if committed_prelude {
            let event = json!({"type":"response.failed", "response":{"error":{
                "headers":{"Retry-After":seconds.to_string(), "Retry-After-Ms":"317001", "x-private":"omit"}
            }}});
            original.with_atomic_client_events(vec![ProviderEvent::wire(
                ProtocolWireEvent::json("openai", Some("response.failed".to_owned()), event)
                    .unwrap(),
            )])
        } else {
            original.with_client_visible_upstream_response(
                ClientVisibleUpstreamResponse::new(503, None, original_body.clone()).with_headers(
                    vec![gateway_core::event::ProviderResponseHeader::new(
                        "Retry-After-Ms",
                        Bytes::from_static(b"309001"),
                    )],
                ),
            )
        };
        let recovery = if replacement {
            ProviderError::new(
                ProviderErrorKind::ContinuationRecoveryRequired,
                UpstreamSendState::NotSent,
            )
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                400,
                None,
                Bytes::from_static(b"{}"),
            ))
            .with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::ClientReplayRequired,
            )
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "Resend full history.",
                Some("previous_response_not_found".to_owned()),
                Some("invalid_request_error".to_owned()),
            ))
        } else {
            ProviderError::new(
                ProviderErrorKind::NoEligibleAccount,
                UpstreamSendState::NotSent,
            )
        };
        let mut items = Vec::new();
        if committed_prelude {
            items.push(Ok(ProviderEvent::canonical(GatewayEvent::Started(
                ResponseMeta::new("response-1", "gpt-5"),
            ))
            .with_replayable_prelude()));
        }
        items.push(Err(original));
        let (coordinator, store, provider) = coordinator(vec![
            Script::ObservedStream {
                account_id: "acct_one",
                items,
            },
            Script::Error(recovery),
        ]);
        let continuation = NativeContinuationPin::new(
            PreviousResponseId::new("client-previous"),
            PreviousResponseId::new("upstream-previous"),
            ClientApiKeyId::new("key_client_1").unwrap(),
            ProviderKind::new("openai").unwrap(),
            ProviderAccountId::new("acct_one").unwrap(),
        )
        .with_scope(gateway_core::engine::continuation::NativeContinuationScope::ConnectionLocal);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            Some(ContinuationBinding::Pinned(continuation)),
            CancellationToken::new(),
        ))
        .unwrap();
        if committed_prelude {
            block_on(session.next_event()).unwrap().unwrap();
            block_on(session.commit_downstream(Some(200))).unwrap();
        }
        if committed_prelude && action == ReturnError {
            // 响应头已提交时，直接交付上游原始失败事件
            let batch = block_on(session.next_event()).unwrap().unwrap();
            assert_eq!(
                batch.commit_requirement(),
                CommitRequirement::AlreadyCommitted
            );
            let events = batch.into_provider_events();
            assert_eq!(events.len(), 1);
            let failed = events[0].wire_event().unwrap();
            assert_eq!(failed.event_type(), Some("response.failed"));
            assert_eq!(
                failed.data()["response"]["error"]["headers"]["Retry-After"],
                seconds.to_string()
            );
        }
        let mut collection = Box::pin(session.next_event());
        let std::task::Poll::Ready(Err(EngineError::Provider(error))) =
            block_on(async { futures::poll!(&mut collection) })
        else {
            panic!("native capacity recovery must not wait on the old account");
        };
        drop(collection);
        assert_eq!(error.kind(), ProviderErrorKind::UpstreamCapacityUnavailable);
        assert_eq!(error.send_state(), UpstreamSendState::Sent);
        assert_eq!(error.retry_after(), Some(Duration::from_secs(seconds)));
        assert_eq!(
            error.raw_upstream_error().unwrap().as_str().as_bytes(),
            original_body.as_ref()
        );
        assert_eq!(
            error
                .client_visible_upstream_error()
                .and_then(|detail| detail.code()),
            (replacement && expected_attempts == 2).then_some("previous_response_not_found")
        );
        if replacement && expected_attempts == 2 {
            let response = error.client_visible_upstream_response().unwrap();
            assert_eq!(response.status(), 400);
            let headers: Vec<_> = response
                .headers()
                .iter()
                .map(|header| (header.name().to_ascii_lowercase(), header.value().as_ref()))
                .collect();
            assert_eq!(
                headers,
                vec![
                    ("retry-after".to_owned(), seconds.to_string().as_bytes()),
                    (
                        "retry-after-ms".to_owned(),
                        if committed_prelude {
                            b"317001"
                        } else {
                            b"309001"
                        }
                    ),
                ]
            );
        }
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), expected_attempts);
        if contexts.len() == 2 {
            assert_eq!(
                contexts[1].continuation_attempt(),
                ContinuationAttempt::RotateForClientReplay(ClientReplayTrigger::RetryAfterExceeded)
            );
            assert!(
                contexts[1]
                    .excluded_accounts()
                    .contains(&ProviderAccountId::new("acct_one").unwrap())
            );
            assert!(contexts[1].required_account().is_none());
        }
        assert_eq!(
            store.state.lock().unwrap().finalizations[0].attempt_count,
            1
        );
    }
}

#[test]
fn native_queue_timeout_requests_full_history_only_after_replacement_admission() {
    use ProviderErrorKind::{ConcurrencyQueueFull, ConcurrencyQueueTimeout, NoEligibleAccount};
    for (kind, replay_allowed, rotations, spare, fixed, expected_selections) in [
        (ConcurrencyQueueTimeout, true, 1, true, false, 2),
        (ConcurrencyQueueTimeout, true, 1, false, false, 2),
        (ConcurrencyQueueTimeout, true, 0, true, false, 1),
        (ConcurrencyQueueTimeout, false, 1, true, false, 1),
        (ConcurrencyQueueTimeout, true, 1, true, true, 1),
        (ConcurrencyQueueFull, true, 1, true, false, 1),
    ] {
        let Operation::Generate(generate) = generate_operation() else {
            unreachable!()
        };
        let operation =
            Operation::Generate(generate.with_provider_session_state(
                ProviderSessionState::new("openai", Map::new()).unwrap(),
            ));
        let plan = plan_with_tuning(
            &operation,
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
            gateway_core::routing::RequestTuning {
                max_account_switches: rotations,
                ..Default::default()
            },
        );
        let mut original = ProviderError::new(kind, UpstreamSendState::NotSent);
        if replay_allowed {
            original = original.with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::ClientReplayRequired,
            );
        }
        let replacement = if spare {
            ProviderError::new(
                ProviderErrorKind::ContinuationRecoveryRequired,
                UpstreamSendState::NotSent,
            )
            .with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::ClientReplayRequired,
            )
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "Resend full history.",
                Some("previous_response_not_found".to_owned()),
                Some("invalid_request_error".to_owned()),
            ))
        } else {
            ProviderError::new(NoEligibleAccount, UpstreamSendState::NotSent)
        };
        let (coordinator, store, provider) =
            coordinator(vec![Script::Error(original), Script::Error(replacement)]);
        let owner = ProviderAccountId::new("acct_one").unwrap();
        let pin = NativeContinuationPin::new(
            PreviousResponseId::new("client-previous"),
            PreviousResponseId::new("upstream-previous"),
            ClientApiKeyId::new("key_client_1").unwrap(),
            ProviderKind::new("openai").unwrap(),
            owner.clone(),
        );
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            plan,
            fixed.then(|| owner.clone()),
            Some(ContinuationBinding::Pinned(pin)),
            CancellationToken::new(),
        ))
        .unwrap();
        let Err(EngineError::Provider(error)) = block_on(session.collect_uncommitted()) else {
            panic!("expected a local selection error");
        };
        assert_eq!(error.kind(), kind);
        assert_eq!(error.send_state(), UpstreamSendState::NotSent);
        assert_eq!(
            error.client_visible_upstream_error().and_then(|e| e.code()),
            (spare && expected_selections == 2).then_some("previous_response_not_found")
        );
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), expected_selections);
        if let Some(probe) = contexts.get(1) {
            assert_eq!(
                probe.continuation_attempt(),
                ContinuationAttempt::RotateForClientReplay(
                    ClientReplayTrigger::AccountQueueTimeout
                )
            );
            assert!(probe.excluded_accounts().contains(&owner));
        }
        assert_eq!(
            store.state.lock().unwrap().finalizations[0].attempt_count,
            0
        );
    }
}

#[test]
fn native_continuation_client_replay_required_is_terminal() {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate operation");
    };
    let operation = Operation::Generate(generate.with_provider_session_state(
        ProviderSessionState::new("openai", Map::new()).expect("provider session state"),
    ));
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_one",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::ContinuationRecoveryRequired,
                UpstreamSendState::NotSent,
            )
            .with_continuation_failure(ContinuationFailure::HistoryUnavailable)
            .with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::ClientReplayRequired,
            ))],
        },
        Script::Stream {
            account_id: "acct_one",
            items: complete_stream(None),
        },
    ]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-secret-id"),
        PreviousResponseId::new("provider-native-id"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_one").expect("account"),
    );

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("client replay requirement must stop proxy recovery");

    assert!(matches!(error, EngineError::Provider(_)));
    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 1);
    assert_eq!(
        contexts[0].continuation_attempt(),
        ContinuationAttempt::Native
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].attempt_count, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
}

#[test]
fn native_continuation_exact_retry_keeps_scope_and_account() {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate operation");
    };
    let operation = Operation::Generate(generate.with_provider_session_state(
        ProviderSessionState::new("openai", Map::new()).expect("provider session state"),
    ));
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_one",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unavailable,
                UpstreamSendState::NotSent,
            )
            .with_continuation_failure(ContinuationFailure::Busy)
            .with_continuation_recovery_disposition(
                ContinuationRecoveryDisposition::RetryExactConnection,
            ))],
        },
        Script::Stream {
            account_id: "acct_one",
            items: complete_stream(None),
        },
    ]);
    let account = ProviderAccountId::new("acct_one").expect("account");
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-secret-id"),
        PreviousResponseId::new("provider-native-id"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        account.clone(),
    );

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("exact continuation retry succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert!(
        contexts
            .iter()
            .all(|context| context.continuation_attempt() == ContinuationAttempt::Native)
    );
    assert_eq!(contexts[1].required_account(), Some(&account));
}

#[test]
fn unavailable_native_continuation_uses_provider_recovery_with_the_configured_account_policy() {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate operation");
    };
    let operation = Operation::Generate(generate.with_provider_session_state(
        ProviderSessionState::new("openai", Map::new()).expect("provider session state"),
    ));
    let policy = AccountSelectionPolicy::new(
        RotationStrategy::RoundRobin,
        NonZeroU32::new(2).expect("account concurrency"),
        Duration::from_millis(50),
    );
    let route_plan = plan_with_policy(&operation, policy);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Error(ProviderError::new(
            ProviderErrorKind::NoEligibleAccount,
            UpstreamSendState::NotSent,
        )),
        Script::Stream {
            account_id: "acct_two",
            items: complete_stream(None),
        },
    ]);
    let original = ProviderAccountId::new("acct_one").expect("account");
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        original.clone(),
    );

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("provider-defined recovery succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert_eq!(
        contexts[0].continuation_attempt(),
        ContinuationAttempt::Native
    );
    assert_eq!(
        contexts[1].continuation_attempt(),
        ContinuationAttempt::ReplayAny
    );
    assert_eq!(
        contexts[1].account_selection_policy().strategy(),
        RotationStrategy::RoundRobin
    );
    assert!(contexts[1].excluded_accounts().contains(&original));
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn local_prepare_recovery_is_independent_of_queue_clock_and_stream_disposition() {
    for disposition in [
        ContinuationRecoveryDisposition::RetryExactConnection,
        ContinuationRecoveryDisposition::ClientReplayRequired,
    ] {
        for kind in [
            ProviderErrorKind::AccountCapacityUnavailable,
            ProviderErrorKind::NoEligibleAccount,
            ProviderErrorKind::AccountPoolQuotaExhausted,
            ProviderErrorKind::QuotaExhausted,
        ] {
            for expired in [false, true] {
                assert_account_wait_native_exit(
                    ProviderError::new(kind, UpstreamSendState::NotSent)
                        .with_continuation_recovery_disposition(disposition),
                    expired,
                    1,
                    true,
                );
            }
        }
    }
}

#[test]
fn queue_rejection_does_not_reopen_native_recovery() {
    for kind in [
        ProviderErrorKind::ConcurrencyQueueFull,
        ProviderErrorKind::ConcurrencyQueueTimeout,
    ] {
        assert_account_wait_native_exit_stops(
            ProviderError::new(kind, UpstreamSendState::NotSent),
            true,
        );
    }
}

#[test]
fn local_prepare_recovery_respects_account_switch_budget() {
    for kind in [
        ProviderErrorKind::AccountPoolQuotaExhausted,
        ProviderErrorKind::QuotaExhausted,
    ] {
        assert_account_wait_native_exit(
            ProviderError::new(kind, UpstreamSendState::NotSent),
            true,
            0,
            true,
        );
    }
    assert_account_wait_native_exit(
        ProviderError::new(
            ProviderErrorKind::AccountCapacityUnavailable,
            UpstreamSendState::NotSent,
        ),
        true,
        0,
        false,
    );
}

#[test]
fn eligibility_is_not_replay_permission_for_sent_or_ambiguous_native_preparation() {
    for kind in [
        ProviderErrorKind::AccountPoolQuotaExhausted,
        ProviderErrorKind::QuotaExhausted,
    ] {
        for state in [UpstreamSendState::Sent, UpstreamSendState::Ambiguous] {
            assert_account_wait_native_exit(ProviderError::new(kind, state), false, 0, false);
        }
    }
}

#[test]
fn prohibited_local_quota_failure_cannot_reopen_native_recovery() {
    assert_account_wait_native_exit_stops(
        ProviderError::new(
            ProviderErrorKind::QuotaExhausted,
            UpstreamSendState::NotSent,
        )
        .with_retry_prohibited(),
        false,
    );
}

fn assert_account_wait_native_exit_stops(error: ProviderError, expire: bool) {
    assert_account_wait_native_exit(error, expire, 1, false);
}

fn assert_account_wait_native_exit(
    error: ProviderError,
    expire: bool,
    max_switches: u32,
    recover: bool,
) {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate");
    };
    let operation = Operation::Generate(
        generate
            .with_provider_session_state(ProviderSessionState::new("openai", Map::new()).unwrap()),
    );
    let tuning = gateway_core::routing::RequestTuning {
        account_busy_wait_enabled: true,
        max_account_switches: max_switches,
        ..Default::default()
    };
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        ),
        tuning,
    );
    let first = if expire {
        Script::WaitExpired(error)
    } else {
        Script::Error(error)
    };
    let (coordinator, store, provider) = coordinator(vec![
        first,
        Script::Stream {
            account_id: "acct_two",
            items: complete_stream(None),
        },
    ]);
    let original = ProviderAccountId::new("acct_one").unwrap();
    let pin = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_client_1").unwrap(),
        ProviderKind::new("openai").unwrap(),
        original.clone(),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(60)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(pin)),
        CancellationToken::new(),
    ))
    .unwrap();
    if recover {
        block_on(session.collect_uncommitted())
            .expect("local preparation can recover without reentering the queue");
        block_on(session.commit_downstream(Some(200))).unwrap();
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), 2);
        assert_eq!(
            contexts[1].continuation_attempt(),
            ContinuationAttempt::ReplayAny
        );
        assert!(contexts[1].excluded_accounts().contains(&original));
        assert_eq!(
            contexts[1].account_wait_budget().unwrap().is_exhausted(),
            expire
        );
        assert_eq!(store.state.lock().unwrap().attempts.len(), 1);
        return;
    }
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(_))
    ));
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(
        contexts.len(),
        1,
        "account wait exits cannot create cross-owner attempts"
    );
    assert_eq!(
        contexts[0].continuation_attempt(),
        ContinuationAttempt::Native
    );
    assert_eq!(
        contexts[0]
            .continuation()
            .and_then(ContinuationBinding::pinned)
            .unwrap()
            .account(),
        &original
    );
    assert!(
        store.state.lock().unwrap().attempts.is_empty(),
        "local capacity failure is not an upstream attempt"
    );
}

#[test]
fn account_wait_context_shares_the_same_budget_across_account_retries() {
    let operation = generate_operation();
    let tuning = gateway_core::routing::RequestTuning {
        account_busy_wait_enabled: true,
        ..Default::default()
    };
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        ),
        tuning,
    );
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unauthorized,
                UpstreamSendState::Sent,
            )
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(60)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    block_on(session.collect_uncommitted()).unwrap();
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 2);
    let first = contexts[0].account_wait_budget().unwrap();
    let second = contexts[1].account_wait_budget().unwrap();
    assert!(Arc::ptr_eq(first, second));
    assert_eq!(contexts[0].deadline(), contexts[1].deadline());
    assert_eq!(contexts[0].request_tuning(), tuning);
    first.expire();
    assert!(second.is_exhausted());
}

#[test]
fn account_wait_cancellation_drops_registration_without_sending_or_counting_attempts() {
    block_on(async {
        let operation = generate_operation();
        let route_plan = plan_with_tuning(
            &operation,
            AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                NonZeroU32::new(2).unwrap(),
                Duration::ZERO,
            ),
            gateway_core::routing::RequestTuning {
                account_busy_wait_enabled: true,
                ..Default::default()
            },
        );
        let (coordinator, store, provider) = coordinator(vec![Script::Waiting]);
        let cancellation = CancellationToken::new();
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(60)),
                operation,
                route_plan,
                None,
                None,
                cancellation.clone(),
            )
            .await
            .unwrap();
        let mut next = Box::pin(session.next_event());
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 0);
        cancellation.cancel();
        assert!(matches!(next.await, Err(EngineError::Cancelled)));
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        assert!(session.provider_attempt_outcomes().is_empty());
        let state = store.state.lock().unwrap();
        assert!(state.attempts.is_empty());
        assert_eq!(
            state.finalizations[0].send_state,
            UpstreamSendState::NotSent
        );
        assert_eq!(state.finalizations[0].attempt_count, 0);
    });
}

#[test]
fn account_wait_request_deadline_drops_registration_without_provider_failure() {
    let operation = generate_operation();
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            NonZeroU32::new(2).unwrap(),
            Duration::ZERO,
        ),
        gateway_core::routing::RequestTuning {
            account_busy_wait_enabled: true,
            ..Default::default()
        },
    );
    let (coordinator, _, provider) = coordinator(vec![Script::Waiting]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_millis(300)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Deadline)
    ));
    assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
    assert!(session.provider_attempt_outcomes().is_empty());
}

#[test]
fn continuation_history_failure_without_replay_proof_is_delivered_without_hidden_retry() {
    let Operation::Generate(generate) = generate_operation() else {
        panic!("generate operation");
    };
    let operation = Operation::Generate(generate.with_provider_session_state(
        ProviderSessionState::new("openai", Map::new()).expect("provider session state"),
    ));
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_one",
            items: vec![Err(atomic_history_unavailable("response-history-missing"))],
        },
        Script::Stream {
            account_id: "acct_two",
            items: complete_stream(None),
        },
    ]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-response"),
        PreviousResponseId::new("upstream-response"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_one").expect("account"),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .expect("start execution");

    let terminal = block_on(session.next_event())
        .expect("history failure remains deliverable")
        .expect("terminal history failure batch");
    assert_eq!(
        terminal.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    let events = terminal.into_provider_events();
    let failure = events
        .iter()
        .filter_map(ProviderEvent::wire_event)
        .find(|wire| wire.event_type() == Some("response.failed"))
        .expect("raw response.failed event");
    assert_eq!(
        failure
            .data()
            .pointer("/response/error/code")
            .and_then(Value::as_str),
        Some("previous_response_not_found")
    );
    block_on(session.commit_downstream(Some(200))).expect("commit terminal history failure");
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Provider(_))
    ));

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 1);
    assert_eq!(
        contexts[0].continuation_attempt(),
        ContinuationAttempt::Native
    );
}

#[test]
fn diagnostic_account_reaches_provider_and_matching_metadata_succeeds() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_required",
        items: complete_stream(None),
    }]);
    let required = ProviderAccountId::new("acct_required").expect("account id");
    let mut session = block_on(coordinator.start_diagnostic(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        required.clone(),
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("required account succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 1);
    assert_eq!(contexts[0].required_account(), Some(&required));
    assert!(contexts[0].is_diagnostic_required_account());
}

#[test]
fn provider_metadata_for_another_account_fails_closed() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_wrong",
            items: complete_stream(None),
        },
        Script::Stream {
            account_id: "acct_required",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(ProviderAccountId::new("acct_required").expect("account id")),
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("different account metadata must fail closed");

    assert!(matches!(
        error,
        gateway_core::engine::EngineError::RequiredAccountMismatch
    ));
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    assert_eq!(provider.scripts.lock().expect("scripts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert!(state.attempts.is_empty());
    assert_eq!(state.created, 1);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].attempt_count, 0);
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
    assert_eq!(
        state.finalizations[0].error_kind,
        Some(GatewayErrorKind::Internal)
    );
}

#[test]
fn required_account_disables_account_retry_after_stream_creation() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_required",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unavailable,
                UpstreamSendState::NotSent,
            )
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_other",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(ProviderAccountId::new("acct_required").expect("account id")),
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("required account must not rotate after failure");

    assert!(matches!(
        error,
        gateway_core::engine::EngineError::Provider(_)
    ));
    assert_eq!(
        session.provider_attempt_outcomes(),
        &[ProviderAttemptOutcome::Failed {
            provider_kind: ProviderKind::new("openai").expect("provider"),
            error_kind: ProviderErrorKind::Unavailable,
        }]
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    assert_eq!(provider.scripts.lock().expect("scripts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
}

#[test]
fn latest_provider_reported_cost_is_persisted_as_known_usd_total() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let events = vec![
        Ok(GatewayEvent::Started(ResponseMeta::new(
            "native-cost",
            "gpt-5",
        ))),
        Ok(GatewayEvent::ProviderCost(
            ProviderReportedCost::from_usd_ticks(10).expect("first cost"),
        )),
        Ok(GatewayEvent::ProviderCost(
            ProviderReportedCost::from_usd_ticks(25).expect("latest cost"),
        )),
        Ok(GatewayEvent::Completed(ResponseMeta::new(
            "native-cost",
            "gpt-5",
        ))),
    ];
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: events,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");
    assert_eq!(
        state.finalizations[0].cost_source,
        CostSource::ProviderReported
    );
    assert_eq!(state.finalizations[0].cost_ticks, Some(25));
}

#[test]
fn calculated_cost_is_persisted_when_provider_does_not_report_cost() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let events = vec![
        Ok(GatewayEvent::Started(ResponseMeta::new(
            "calculated-cost",
            "grok-4.5",
        ))),
        Ok(GatewayEvent::CalculatedCost(cost_with_saved_breakdown(123))),
        Ok(GatewayEvent::Completed(ResponseMeta::new(
            "calculated-cost",
            "grok-4.5",
        ))),
    ];
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: events,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");

    assert_eq!(state.finalizations[0].cost_source, CostSource::Calculated);
    assert_eq!(state.finalizations[0].cost_ticks, Some(123));
    assert!(
        state.finalizations[0]
            .cost_breakdown
            .as_ref()
            .unwrap()
            .long_context_billing_applied()
    );
}

fn cost_with_saved_breakdown(ticks: u128) -> CalculatedCost {
    use gateway_core::metering::{
        CalculatedCostAmounts, CalculatedCostBreakdown, CalculatedCostRates,
    };
    let total = CalculatedCost::from_usd_ticks(ticks).unwrap().total();
    let zero = CalculatedCost::from_usd_ticks(0).unwrap().total();
    CalculatedCostBreakdown::new(
        CalculatedCostAmounts::new(total, zero, zero, zero, total, total),
        CalculatedCostRates::new(total, total, zero, zero),
        None,
        100,
    )
    .with_long_context_billing(true)
    .calculated_cost()
}

#[test]
fn internal_metering_survives_wire_success_failure_and_cancellation_without_double_charging() {
    use gateway_core::event::ProviderMeteringCheckpoint;
    for ending in ["success", "failure", "cancel"] {
        let checkpoint = |total| {
            ProviderEvent::metering(ProviderMeteringCheckpoint::new(
                Usage {
                    total_tokens: Some(total),
                    ..Usage::new()
                },
                Some(CalculatedCost::from_usd_ticks(u128::from(total)).unwrap()),
            ))
        };
        let wire = |kind: &str, facts| {
            ProviderEvent::canonical_with_wire(
                facts,
                ProtocolWireEvent::json("openai", Some(kind.into()), json!({"type":kind})).unwrap(),
            )
        };
        let mut items = vec![
            Ok(checkpoint(12)),
            Ok(wire(
                "response.created",
                vec![GatewayEvent::Started(ResponseMeta::new("repair", "gpt-5"))],
            )),
            Ok(checkpoint(24)),
            Ok(checkpoint(24)),
            Ok(wire(
                "response.output_text.delta",
                vec![GatewayEvent::TextDelta(gateway_core::event::TextDelta {
                    content_index: 0,
                    text: "corrected".into(),
                })],
            )),
        ];
        if ending == "failure" {
            items.push(Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::Sent,
            )));
        } else {
            items.push(Ok(wire(
                "response.completed",
                vec![
                    GatewayEvent::Usage(Usage {
                        total_tokens: Some(24),
                        ..Usage::new()
                    }),
                    GatewayEvent::Completed(ResponseMeta::new("repair", "gpt-5")),
                ],
            )));
        }
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, store, provider) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_one",
            items,
        }]);
        let cancellation = CancellationToken::new();
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            cancellation.clone(),
        ))
        .unwrap();
        for expected in ["response.created", "response.output_text.delta"] {
            let delivered = block_on(session.next_event())
                .unwrap()
                .unwrap()
                .into_provider_events();
            assert_eq!(delivered.len(), 1, "checkpoint must not reach the client");
            assert_eq!(
                delivered[0].wire_event().unwrap().event_type(),
                Some(expected)
            );
            if expected == "response.created" {
                block_on(session.commit_downstream(Some(200))).unwrap();
            }
        }
        match ending {
            "success" => {
                assert!(block_on(session.next_event()).unwrap().is_some());
                assert!(block_on(session.next_event()).unwrap().is_none());
            }
            "cancel" => {
                cancellation.cancel();
                assert!(matches!(
                    block_on(session.next_event()),
                    Err(EngineError::Cancelled)
                ));
            }
            _ => assert!(matches!(
                block_on(session.next_event()),
                Err(EngineError::Provider(_))
            )),
        }
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        assert_eq!(session.budget_charge().amount_usd.scaled(), 24);
        let state = store.state.lock().unwrap();
        assert_eq!(state.finalizations.len(), 1);
        assert_eq!(state.finalizations[0].total_tokens, Some(24));
        assert_eq!(state.finalizations[0].cost_ticks, Some(24));
    }
}

#[test]
fn internal_metering_does_not_start_client_timing_or_commit_on_failure() {
    use gateway_core::event::ProviderMeteringCheckpoint;
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_one",
        items: vec![
            Ok(ProviderEvent::metering(ProviderMeteringCheckpoint::new(
                Usage {
                    total_tokens: Some(12),
                    ..Usage::new()
                },
                Some(CalculatedCost::from_usd_ticks(12).unwrap()),
            ))),
            Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::Sent,
            )),
        ],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(ProviderAccountId::new("acct_one").unwrap()),
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(block_on(session.collect_uncommitted()).is_err());
    let state = store.state.lock().unwrap();
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.total_tokens, Some(12));
    assert_eq!(finalization.first_event_ms, None);
    assert_eq!(finalization.first_token_ms, None);
    assert!(!finalization.committed);
}

#[test]
fn provider_reported_cost_should_not_be_replaced_by_calculated_cost() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let events = vec![
        Ok(GatewayEvent::Started(ResponseMeta::new(
            "reported-cost",
            "grok-4.5",
        ))),
        Ok(GatewayEvent::CalculatedCost(cost_with_saved_breakdown(10))),
        Ok(GatewayEvent::ProviderCost(
            ProviderReportedCost::from_usd_ticks(25).expect("provider cost"),
        )),
        Ok(GatewayEvent::CalculatedCost(cost_with_saved_breakdown(999))),
        Ok(GatewayEvent::Completed(ResponseMeta::new(
            "reported-cost",
            "grok-4.5",
        ))),
    ];
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: events,
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("collect response");
    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");

    assert_eq!(
        (
            state.finalizations[0].cost_source,
            state.finalizations[0].cost_ticks
        ),
        (CostSource::ProviderReported, Some(25))
    );
    assert!(state.finalizations[0].cost_breakdown.is_none());
}

#[test]
fn discarded_attempt_cost_never_leaks_into_retry_result() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "discarded",
                    "gpt-5",
                ))),
                Ok(GatewayEvent::CalculatedCost(cost_with_saved_breakdown(888))),
                Ok(GatewayEvent::ProviderCost(
                    ProviderReportedCost::from_usd_ticks(999).expect("discarded cost"),
                )),
                Err(
                    ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("retry succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.finalizations[0].cost_source, CostSource::Unavailable);
    assert_eq!(state.finalizations[0].cost_ticks, None);
    assert!(state.finalizations[0].cost_breakdown.is_none());
    assert_eq!(
        session.budget_charge().amount_usd.scaled(),
        999,
        "missing final usage cannot erase a charged retry"
    );
}

#[test]
fn key_budget_accumulates_only_observed_retry_costs() {
    for (first_cost, first_send, expected) in [
        (Some(999), UpstreamSendState::Sent, 1122),
        (
            Some(gateway_core::metering::Decimal::MAX.scaled()),
            UpstreamSendState::Sent,
            gateway_core::metering::Decimal::MAX.scaled(),
        ),
        (None, UpstreamSendState::Sent, 123),
        (None, UpstreamSendState::NotSent, 123),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let mut first = Vec::new();
        if first_send != UpstreamSendState::NotSent {
            first.push(Ok(GatewayEvent::Started(ResponseMeta::new(
                "resp_first",
                "gpt-5",
            ))));
        }
        if let Some(cost) = first_cost {
            first.push(Ok(GatewayEvent::ProviderCost(
                ProviderReportedCost::from_usd_ticks(cost).unwrap(),
            )));
        }
        first.push(Err(ProviderError::new(
            ProviderErrorKind::Unavailable,
            first_send,
        )
        .with_replay_safe()));
        let (coordinator, _, _) = coordinator(vec![
            Script::Stream {
                account_id: "acct_first",
                items: first,
            },
            Script::Stream {
                account_id: "acct_second",
                items: vec![
                    Ok(GatewayEvent::Started(ResponseMeta::new(
                        "resp_done",
                        "gpt-5",
                    ))),
                    Ok(GatewayEvent::ProviderCost(
                        ProviderReportedCost::from_usd_ticks(123).unwrap(),
                    )),
                    Ok(GatewayEvent::Completed(ResponseMeta::new(
                        "resp_done",
                        "gpt-5",
                    ))),
                ],
            },
        ]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        block_on(session.collect_uncommitted()).unwrap();
        block_on(session.commit_downstream(Some(200))).unwrap();
        let charge = session.budget_charge();
        assert_eq!(charge.amount_usd.scaled(), expected);
        assert_eq!(
            session.budget_charge().completed_at,
            charge.completed_at,
            "final settlement time stays stable"
        );
    }
}

#[test]
fn key_budget_settles_post_send_failures_from_observed_cost_without_replaying() {
    for send_state in [UpstreamSendState::Sent, UpstreamSendState::Ambiguous] {
        for cost in [None, Some(123)] {
            for committed in [false, true] {
                let operation = generate_operation();
                let route_plan = plan(&operation);
                let mut items = vec![Ok(GatewayEvent::Started(ResponseMeta::new(
                    "response-interrupted",
                    "gpt-5",
                )))];
                if let Some(cost) = cost {
                    items.push(Ok(GatewayEvent::ProviderCost(
                        ProviderReportedCost::from_usd_ticks(cost).unwrap(),
                    )));
                }
                items.push(Err(ProviderError::new(
                    ProviderErrorKind::Transport,
                    send_state,
                )));
                let (coordinator, _, provider) = coordinator(vec![Script::Stream {
                    account_id: "acct_first",
                    items,
                }]);
                let mut session = block_on(coordinator.start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                    operation,
                    route_plan,
                    None,
                    None,
                    CancellationToken::new(),
                ))
                .unwrap();
                if committed {
                    block_on(session.next_event()).unwrap().unwrap();
                    block_on(session.commit_downstream(Some(200))).unwrap();
                    loop {
                        match block_on(session.next_event()) {
                            Ok(Some(_)) => {}
                            Err(EngineError::Provider(_)) => break,
                            other => panic!("expected terminal transport error, got {other:?}"),
                        }
                    }
                } else {
                    assert!(matches!(
                        block_on(session.collect_uncommitted()),
                        Err(EngineError::Provider(_))
                    ));
                }
                assert!(session.is_finalized());
                assert_eq!(
                    session.budget_charge().amount_usd.scaled(),
                    cost.unwrap_or(0),
                    "send={send_state:?}, committed={committed}, cost={cost:?}"
                );
                assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            }
        }
    }
}

#[test]
fn request_profile_is_recaptured_for_each_new_execution() {
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    for _ in 0..2 {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        block_on(session.collect_uncommitted()).unwrap();
        block_on(session.commit_downstream(Some(200))).unwrap();
    }
    assert_eq!(provider.profile_resolutions.load(Ordering::SeqCst), 2);
    let contexts = provider.contexts.lock().unwrap();
    assert_ne!(contexts[0].request_profile(), contexts[1].request_profile());
    assert_eq!(
        contexts[0].request_profile().unwrap().expose_to_provider()["generation"],
        1
    );
    assert_eq!(
        contexts[1].request_profile().unwrap().expose_to_provider()["generation"],
        2
    );
}

#[test]
fn pre_commit_failure_excludes_account_and_retries_same_target() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "discarded-response",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::Unauthorized, UpstreamSendState::Sent)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let events = block_on(session.collect_uncommitted()).expect("second account succeeds");
    assert_eq!(events.len(), 2);
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert_eq!(provider.profile_resolutions.load(Ordering::SeqCst), 1);
    assert_eq!(contexts[0].request_profile(), contexts[1].request_profile());
    assert!(contexts[0].request_profile().is_some());
    assert!(contexts[0].account_state_owner().is_none());
    assert!(
        contexts[1]
            .account_state_owner()
            .is_some_and(|owner| owner.matches(
                &ProviderKind::new("openai").expect("provider"),
                &ProviderAccountId::new("acct_first").expect("account"),
            ))
    );
    assert!(
        contexts[1]
            .excluded_accounts()
            .contains(&ProviderAccountId::new("acct_first").expect("account id"))
    );
    assert_eq!(
        contexts[1].account_selection_policy().strategy(),
        RotationStrategy::Smart
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.created, 1);
    assert_eq!(state.attempts.len(), 2);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn recovered_credential_retries_the_same_account_exactly_once() {
    let operation = generate_operation();
    // 同账号凭据恢复不依赖换号预算
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        },
    );
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unauthorized,
                UpstreamSendState::Sent,
            )
            .with_status(401)
            .with_replay_safe()
            .with_same_account_retry())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let (release, gate) = oneshot::channel();
    *store.intermediate_gate.lock().unwrap() = Some(gate);
    block_on(async {
        let mut collect = Box::pin(session.collect_uncommitted());
        assert!(futures::poll!(collect.as_mut()).is_pending());
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        collect.await.expect("recovered account succeeds");
    });
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    let account = ProviderAccountId::new("acct_first").expect("account");
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[1].required_account(), Some(&account));
    assert!(!contexts[1].excluded_accounts().contains(&account));
    assert!(contexts[1].credential_recovery_attempted());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 2);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn retryable_error_after_credential_recovery_switches_account_instead_of_terminating() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unauthorized,
                UpstreamSendState::Sent,
            )
            .with_status(401)
            .with_replay_safe()
            .with_same_account_retry())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            )
            .with_status(429)
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("third attempt succeeds on another account");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    let first = ProviderAccountId::new("acct_first").expect("account");
    assert_eq!(contexts.len(), 3);
    assert_eq!(contexts[1].required_account(), Some(&first));
    assert!(contexts[1].credential_recovery_attempted());
    // recovery 钉账号只绑定 replay attempt；replay 上的 429 之后必须能换号。
    assert_eq!(contexts[2].required_account(), None);
    assert!(contexts[2].excluded_accounts().contains(&first));
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 3);
    assert_eq!(state.intermediate_failures, 2);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn non_idempotent_explicit_429_rejection_rotates_account_before_output() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            )
            .with_status(429)
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("second account succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert!(
        contexts[1]
            .excluded_accounts()
            .contains(&ProviderAccountId::new("acct_first").expect("account id"))
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 2);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn rate_limited_account_exhaustion_survives_a_later_empty_selection() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::RateLimited,
                UpstreamSendState::Sent,
            )
            .with_status(429)
            .with_upstream_code(OpaqueUpstreamValue::new("rate_limit_exceeded"))
            .with_retry_after(Duration::from_secs(30))
            .with_replay_safe())],
        },
        Script::Error(ProviderError::new(
            ProviderErrorKind::NoEligibleAccount,
            UpstreamSendState::NotSent,
        )),
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("exhausted account must remain a rate-limit response");
    let gateway_core::engine::EngineError::Provider(error) = error else {
        panic!("expected provider error")
    };

    assert_eq!(error.kind(), ProviderErrorKind::RateLimited);
    assert_eq!(error.upstream_status(), Some(429));
    assert_eq!(
        error.upstream_code().map(OpaqueUpstreamValue::as_str),
        Some("rate_limit_exceeded")
    );
    assert_eq!(error.retry_after(), Some(Duration::from_secs(30)));
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.created, 1);
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations.len(), 1);
    // attempt-1 已把 sent 落库；attempt-2 空选路终态不得降级回 not_sent。
    assert_eq!(state.finalizations[0].send_state, UpstreamSendState::Sent);
    assert_eq!(state.finalizations[0].upstream_status_code, Some(429));
    assert_eq!(
        state.finalizations[0].provider_error_code.as_deref(),
        Some("rate_limit_exceeded")
    );
}

#[test]
fn non_idempotent_sent_failure_without_provider_proof_is_not_retried() {
    let (store, provider) = terminal_non_idempotent_failure(
        vec![Err(ProviderError::new(
            ProviderErrorKind::RateLimited,
            UpstreamSendState::Sent,
        ))],
        None,
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 0);
}

#[test]
fn explicit_429_with_ambiguous_send_state_is_not_retried() {
    let (store, provider) = terminal_non_idempotent_failure(
        vec![Err(ProviderError::new(
            ProviderErrorKind::RateLimited,
            UpstreamSendState::Ambiguous,
        )
        .with_status(429)
        .with_replay_safe())],
        None,
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::Ambiguous
    );
    assert_eq!(state.intermediate_failures, 0);
}

#[test]
fn size_recovery_preserves_same_account_and_ambiguous_send_fact() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let size_error = || {
        ProviderError::new(
            ProviderErrorKind::MessageTooBig,
            UpstreamSendState::Ambiguous,
        )
    };
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(size_error().with_pre_delivery_transport_retry(
                NonZeroU32::new(1).unwrap(),
                Duration::ZERO,
            ))],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(size_error().with_pre_delivery_transport_fallback())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    block_on(session.collect_uncommitted()).unwrap();
    block_on(session.commit_downstream(Some(200))).unwrap();
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 3);
    assert_eq!(
        contexts[1].transport(),
        AttemptTransport::Retry(NonZeroU32::new(1).unwrap())
    );
    assert_eq!(contexts[2].transport(), AttemptTransport::Fallback);
    for attempt in &contexts[1..] {
        assert_eq!(
            attempt.required_account(),
            Some(&ProviderAccountId::new("acct_first").unwrap())
        );
    }
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert_eq!(state.finalizations[0].attempt_count, 3);
}

#[test]
fn size_error_without_transport_directive_does_not_authorize_replay() {
    let (store, provider) = terminal_non_idempotent_failure(
        vec![Err(ProviderError::new(
            ProviderErrorKind::MessageTooBig,
            UpstreamSendState::Ambiguous,
        ))],
        None,
    );
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    let state = store.state.lock().unwrap();
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::Ambiguous
    );
    assert_eq!(state.intermediate_failures, 0);
}

#[test]
fn size_recovery_directive_cannot_replay_after_semantic_output() {
    let (store, provider) = terminal_non_idempotent_failure(
        vec![
            Ok(GatewayEvent::TextDelta(gateway_core::event::TextDelta {
                content_index: 0,
                text: "already delivered".into(),
            })),
            Err(ProviderError::new(
                ProviderErrorKind::MessageTooBig,
                UpstreamSendState::Ambiguous,
            )
            .with_pre_delivery_transport_fallback()),
        ],
        None,
    );
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    assert_eq!(store.state.lock().unwrap().intermediate_failures, 0);
}

#[test]
fn explicit_429_after_structural_event_should_retry_before_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "response-started",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
                        .with_status(429)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    block_on(session.collect_uncommitted()).expect("second account succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit response");

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 2);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn atomic_response_failed_should_rotate_account_before_stream_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let mut failure = atomic_response_failed("response-first-failed", "first account failure");
    let mut events = failure.take_atomic_client_events();
    events.insert(
        0,
        ProviderEvent::observation(
            ProviderResponseObservation::new(UpstreamTransport::new("http_sse").unwrap())
                .with_status_code(200)
                .with_request_id(OpaqueUpstreamValue::new("upstream-failed-attempt")),
        ),
    );
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![Err(failure.with_atomic_client_events(events))],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let first = block_on(session.next_event())
        .expect("second account should produce the first delivery")
        .expect("started event");
    let delivered = first.into_provider_events();
    assert!(delivered.iter().flat_map(ProviderEvent::canonical_facts).any(
        |event| matches!(event, GatewayEvent::Started(meta) if meta.response_id() == "response-1")
    ));
    assert!(
        !delivered
            .iter()
            .filter_map(ProviderEvent::wire_event)
            .any(|wire| {
                wire.data().pointer("/response/id").and_then(Value::as_str)
                    == Some("response-first-failed")
            })
    );
    block_on(session.commit_downstream(Some(200))).expect("commit second account");
    while block_on(session.next_event())
        .expect("successful stream")
        .is_some()
    {}

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.commits, 1);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(
        state.intermediate_request_ids,
        [Some("upstream-failed-attempt".to_owned())]
    );
    assert_eq!(state.intermediate_status_codes, [Some(429)]);
    assert_eq!(
        state.finalizations[0].upstream_request_id.as_deref(),
        Some("upstream-request")
    );
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn bare_atomic_response_failed_should_rotate_before_the_first_delivery() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![Err(bare_atomic_response_failed("response-bare-failed"))],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let first = block_on(session.next_event())
        .expect("second account should replace the bare failure")
        .expect("second account started event");
    assert!(first
        .into_provider_events()
        .iter()
        .flat_map(ProviderEvent::canonical_facts)
        .any(|event| matches!(event, GatewayEvent::Started(meta) if meta.response_id() == "response-1")));
    block_on(session.commit_downstream(Some(200))).expect("commit second account");
    while block_on(session.next_event())
        .expect("successful stream")
        .is_some()
    {}

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn exhausted_atomic_response_failed_should_deliver_only_the_last_failure_once() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let scripts = (1..=route_plan.max_attempts().get())
        .map(|attempt| {
            let response_id = format!("response-attempt-{attempt}-failed");
            let marker = if attempt == route_plan.max_attempts().get() {
                "last upstream failure".to_owned()
            } else {
                format!("discarded failure {attempt}")
            };
            Script::ObservedStream {
                account_id: "acct_failed",
                items: vec![Err(atomic_response_failed(&response_id, &marker))],
            }
        })
        .collect::<Vec<_>>();
    let expected_attempts = route_plan.max_attempts().get();
    let expected_last_response = format!("response-attempt-{expected_attempts}-failed");
    let (coordinator, store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let terminal = block_on(session.next_event())
        .expect("last failure remains deliverable")
        .expect("terminal failure batch");
    assert_eq!(
        terminal.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    let events = terminal.into_provider_events();
    let failures = events
        .iter()
        .filter_map(ProviderEvent::wire_event)
        .filter(|wire| wire.event_type() == Some("response.failed"))
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert_eq!(
        failures[0]
            .data()
            .pointer("/response/id")
            .and_then(Value::as_str),
        Some(expected_last_response.as_str())
    );
    assert!(
        failures[0]
            .data()
            .to_string()
            .contains("last upstream failure")
    );
    assert!(matches!(
        session.defer_downstream_commit(),
        Err(EngineError::InvalidDeliveryState)
    ));
    block_on(session.commit_downstream(Some(200))).expect("commit original terminal failure");
    let error = block_on(session.next_event()).expect_err("typed failure finalizes the request");
    assert!(matches!(error, EngineError::Provider(_)));
    assert!(session.is_finalized());

    assert_eq!(
        provider.contexts.lock().expect("contexts lock").len(),
        usize::try_from(expected_attempts).expect("attempt count fits usize")
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(
        state.intermediate_failures,
        usize::try_from(expected_attempts - 1).expect("attempt count fits usize")
    );
    assert_eq!(state.commits, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert!(state.finalizations[0].committed);
}

#[test]
fn empty_selection_after_atomic_failure_should_deliver_the_last_upstream_wire() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let mut failure = bare_atomic_response_failed("response-only-failed");
    let mut events = failure.take_atomic_client_events();
    events.insert(
        0,
        ProviderEvent::observation(
            ProviderResponseObservation::new(UpstreamTransport::new("http_sse").unwrap())
                .with_request_id(OpaqueUpstreamValue::new("restored-failure-request")),
        ),
    );
    events.push(ProviderEvent::canonical(GatewayEvent::ProviderCost(
        ProviderReportedCost::from_usd_ticks(500).unwrap(),
    )));
    let failure = failure.with_atomic_client_events(events);
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_only",
            items: vec![Err(failure)],
        },
        Script::Error(ProviderError::new(
            ProviderErrorKind::NoEligibleAccount,
            UpstreamSendState::NotSent,
        )),
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let terminal = block_on(session.next_event())
        .expect("last account failure remains deliverable")
        .expect("terminal failure batch");
    let events = terminal.into_provider_events();
    let failure = events
        .iter()
        .filter_map(ProviderEvent::wire_event)
        .find(|wire| wire.event_type() == Some("response.failed"))
        .expect("last upstream response.failed");
    assert_eq!(
        failure
            .data()
            .pointer("/response/id")
            .and_then(Value::as_str),
        Some("response-only-failed")
    );
    block_on(session.commit_downstream(Some(200))).expect("commit terminal failure");
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Provider(_))
    ));

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    assert_eq!(
        session.budget_charge().amount_usd.scaled(),
        500,
        "restoring a discarded failure must not charge its usage twice"
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(
        state.intermediate_request_ids,
        [Some("restored-failure-request".to_owned())]
    );
    // No attempt is active after selection exhaustion; its diagnostics belong
    // to the recorded intermediate attempt, not a synthetic new account.
    assert_eq!(state.finalizations[0].upstream_request_id, None);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert_eq!(
        state.finalizations[0].client_response_id.as_deref(),
        Some("response-only-failed")
    );
    assert_eq!(
        state.finalizations[0].upstream_response_id.as_deref(),
        Some("response-only-failed")
    );
}

#[test]
fn atomic_response_failed_keeps_collect_uncommitted_error_semantics() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_required",
        items: vec![Err(atomic_response_failed(
            "response-required-failed",
            "required account failure",
        ))],
    }]);
    let required = ProviderAccountId::new("acct_required").expect("required account");
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(required),
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let error = block_on(session.collect_uncommitted())
        .expect_err("non-streaming collection must keep returning the typed failure");
    assert!(matches!(error, EngineError::Provider(_)));
    assert!(session.is_finalized());
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.commits, 0);
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
}

#[test]
fn native_continuation_explicit_429_is_not_retried() {
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("previous-secret-id"),
        PreviousResponseId::new("provider-native-id"),
        ClientApiKeyId::new("key_client_1").expect("client key"),
        ProviderKind::new("openai").expect("provider"),
        ProviderAccountId::new("acct_first").expect("account"),
    );
    let (store, provider) = terminal_non_idempotent_failure(
        vec![Err(ProviderError::new(
            ProviderErrorKind::RateLimited,
            UpstreamSendState::Sent,
        )
        .with_status(429)
        .with_replay_safe())],
        Some(ContinuationBinding::Pinned(continuation)),
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 0);
}

#[test]
fn external_continuation_explicit_429_is_not_retried() {
    let opaque_response_id = format!("resp_{}\0opaque", "x".repeat(257));
    let continuation = ContinuationBinding::External(PreviousResponseId::new(opaque_response_id));
    let (store, provider) = terminal_non_idempotent_failure(
        vec![Err(ProviderError::new(
            ProviderErrorKind::RateLimited,
            UpstreamSendState::Sent,
        )
        .with_status(429)
        .with_replay_safe())],
        Some(continuation),
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    assert!(
        provider.contexts.lock().expect("contexts lock")[0]
            .account_state_owner()
            .is_none()
    );
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 0);
}

#[test]
fn ambiguous_send_state_stops_retry() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::Ambiguous,
            )
            .with_replay_safe())],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error =
        block_on(session.collect_uncommitted()).expect_err("ambiguous send cannot be replayed");

    assert!(matches!(
        error,
        gateway_core::engine::EngineError::Provider(_)
    ));
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.intermediate_failures, 0);
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.outcome, ExecutionOutcome::Failed);
    assert_eq!(finalization.send_state, UpstreamSendState::Ambiguous);
    assert_eq!(session.budget_charge().amount_usd.scaled(), 0);
    assert_eq!(finalization.attempt_count, 1);
    assert!(!finalization.committed);
    assert!(finalization.latency_ms.is_some());
}

#[test]
fn ambiguous_pre_delivery_retry_marker_does_not_rotate_account() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let checkpoint = ProviderSessionState::new(
        "openai",
        Map::from_iter([("checkpoint".to_owned(), json!("opaque-state"))]),
    )
    .expect("provider checkpoint");
    let mut checkpoint_event = ProviderEvent::observation(ProviderResponseObservation::new(
        UpstreamTransport::new("websocket").expect("transport"),
    ));
    checkpoint_event.attach_session_update(checkpoint);
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![
                Ok(checkpoint_event),
                Err(
                    ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
                        .with_pre_delivery_retry(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("ambiguous payload state must suppress provider-requested replay");

    assert!(matches!(error, EngineError::Provider(_)));
    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].attempt_count, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
}

#[test]
fn ambiguous_transport_retry_keeps_the_account_without_claiming_replay_safety() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let checkpoint = ProviderSessionState::new(
        "openai",
        Map::from_iter([("checkpoint".to_owned(), json!("opaque-state"))]),
    )
    .expect("provider checkpoint");
    let mut checkpoint_event = ProviderEvent::observation(ProviderResponseObservation::new(
        UpstreamTransport::new("websocket").expect("transport"),
    ));
    checkpoint_event.attach_session_update(checkpoint);
    let retry_index = NonZeroU32::new(1).expect("retry index");
    let (coordinator, store, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![
                Ok(checkpoint_event),
                Err(
                    ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
                        .with_pre_delivery_transport_retry(retry_index, Duration::ZERO),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("bounded transport recovery succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit winning response");
    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert_eq!(
        contexts[1].transport(),
        AttemptTransport::Retry(retry_index)
    );
    assert_eq!(
        contexts[1].required_account(),
        Some(&ProviderAccountId::new("acct_first").unwrap())
    );
    assert!(contexts[1].excluded_accounts().is_empty());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].attempt_count, 2);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert!(state.send_states.contains(&UpstreamSendState::Ambiguous));
    assert_eq!(state.finalizations[0].send_state, UpstreamSendState::Sent);
}

#[test]
fn pre_delivery_transport_fallback_retries_the_same_account_with_fallback_transport() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_pre_delivery_transport_fallback())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("same-account fallback succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit winning response");

    let original = ProviderAccountId::new("acct_first").expect("account id");
    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[0].transport(), AttemptTransport::Default);
    assert_eq!(contexts[1].transport(), AttemptTransport::Fallback);
    assert_eq!(contexts[1].required_account(), Some(&original));
    assert!(!contexts[1].excluded_accounts().contains(&original));
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

#[test]
fn provider_owned_transport_retries_keep_the_same_account_until_fallback() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let retry_one = NonZeroU32::new(1).expect("non-zero retry index");
    let retry_two = NonZeroU32::new(2).expect("non-zero retry index");
    let transport_error =
        || ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(
                transport_error().with_pre_delivery_transport_retry(retry_one, Duration::ZERO)
            )],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(
                transport_error().with_pre_delivery_transport_retry(retry_two, Duration::ZERO)
            )],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transport_error().with_pre_delivery_transport_fallback())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("fallback succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit winning response");

    let original = ProviderAccountId::new("acct_first").expect("account id");
    let contexts = provider.contexts.lock().expect("contexts lock");
    assert_eq!(contexts.len(), 4);
    assert_eq!(provider.profile_resolutions.load(Ordering::SeqCst), 1);
    assert!(
        contexts
            .iter()
            .all(|context| context.request_profile() == contexts[0].request_profile())
    );
    assert_eq!(contexts[0].transport(), AttemptTransport::Default);
    assert_eq!(contexts[1].transport(), AttemptTransport::Retry(retry_one));
    assert_eq!(contexts[2].transport(), AttemptTransport::Retry(retry_two));
    assert_eq!(contexts[3].transport(), AttemptTransport::Fallback);
    for context in contexts.iter().skip(1) {
        assert_eq!(context.required_account(), Some(&original));
        assert!(!context.excluded_accounts().contains(&original));
    }
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 3);
    assert_eq!(state.finalizations[0].attempt_count, 4);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
}

fn transient_rejection() -> ProviderError {
    ProviderError::new(
        ProviderErrorKind::UpstreamCapacityUnavailable,
        UpstreamSendState::Sent,
    )
    .with_replay_safe()
    .with_transient_retry_and_limit_policy(
        Duration::ZERO,
        Duration::ZERO,
        Duration::ZERO,
        gateway_core::error::TransientRetryPolicy::RetryThenRotateAccount,
        gateway_core::error::RetryAfterLimitPolicy::UseOverloadAction,
    )
}

fn transient_retry_plan(operation: &Operation, retries: u32) -> RoutingPlan {
    plan_with_tuning(
        operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_same_account_retries: retries,
            ..Default::default()
        },
    )
}

fn retry_after_plan(operation: &Operation, limit: u32) -> RoutingPlan {
    plan_with_tuning(
        operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_retry_after_seconds: limit,
            ..gateway_core::routing::RequestTuning::default()
        },
    )
}

#[test]
fn zero_retry_after_limit_preserves_zero_and_missing_server_advice() {
    for advice in [None, Some(Duration::ZERO)] {
        let operation = generate_operation();
        let plan = retry_after_plan(&operation, 0);
        let mut rejection = transient_rejection();
        if let Some(delay) = advice {
            rejection = rejection.with_retry_after(delay);
        }
        let (coordinator, _, provider) = coordinator(vec![
            Script::Stream {
                account_id: "acct_first",
                items: vec![Err(rejection)],
            },
            Script::Stream {
                account_id: "acct_first",
                items: complete_stream(None),
            },
        ]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        block_on(session.collect_uncommitted()).unwrap();
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), 2);
        assert_eq!(
            contexts[1].required_account().unwrap().as_str(),
            "acct_first"
        );
    }
}

#[test]
fn native_overload_retry_spends_the_same_account_budget_on_the_exact_connection() {
    let Operation::Generate(generate) = generate_operation() else {
        unreachable!()
    };
    let operation = Operation::Generate(
        generate
            .with_provider_session_state(ProviderSessionState::new("openai", Map::new()).unwrap()),
    );
    let route_plan = plan_with_overload(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            max_same_account_retries: 1,
            ..Default::default()
        },
        &[],
        OverloadWaitAction::RetrySameAccount,
        vec![1, 2],
    );
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("client-previous"),
        PreviousResponseId::new("upstream-previous"),
        ClientApiKeyId::new("key_client_1").unwrap(),
        ProviderKind::new("openai").unwrap(),
        ProviderAccountId::new("acct_one").unwrap(),
    );
    let (coordinator, _, provider) = coordinator(
        [
            ContinuationRecoveryDisposition::RetryExactConnection,
            ContinuationRecoveryDisposition::ClientReplayRequired,
        ]
        .into_iter()
        .map(|disposition| Script::ObservedStream {
            account_id: "acct_one",
            items: vec![Err(transient_rejection()
                .with_retry_after(Duration::from_secs(350))
                .with_continuation_recovery_disposition(disposition))],
        })
        .collect(),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .unwrap();
    let trace = session.trace();
    let Err(EngineError::Provider(error)) = block_on(session.collect_uncommitted()) else {
        panic!("expected the final overload");
    };
    assert_eq!(error.retry_after(), Some(Duration::from_secs(350)));
    let snapshot = trace.snapshot().unwrap();
    let decision = snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["stage"] == "retry.decided")
        .unwrap();
    assert_eq!(decision["data"]["delayMs"], 1000);
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 2);
    let rejected = |seconds| transient_rejection().with_retry_after(Duration::from_secs(seconds));
    assert!(contexts[0].continuation_backoff_enabled());
    assert!(!contexts[0].allows_continuation_backoff(&rejected(240)));
    assert!(contexts[0].allows_continuation_backoff(&rejected(241)));
    assert!(!contexts[1].continuation_backoff_enabled());
    assert!(!contexts[1].allows_continuation_backoff(&rejected(241)));
    assert_eq!(
        contexts[1].continuation_attempt(),
        ContinuationAttempt::Native
    );
    assert_eq!(contexts[1].required_account().unwrap().as_str(), "acct_one");
}

#[test]
fn successful_same_account_retry_does_not_forward_overload_headers_or_events() {
    let operation = generate_operation();
    let route_plan = plan_with_overload(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        Default::default(),
        &[],
        OverloadWaitAction::RetrySameAccount,
        vec![0],
    );
    let observation = |headers| {
        ProviderEvent::observation(
            ProviderResponseObservation::new(UpstreamTransport::new("http_sse").unwrap())
                .with_client_headers(headers),
        )
    };
    let rejected = transient_rejection()
        .with_retry_after(Duration::from_secs(350))
        .with_atomic_client_events(vec![ProviderEvent::wire(
            ProtocolWireEvent::json("openai", Some("response.failed".to_owned()),
                json!({"type":"response.failed","response":{"error":{"headers":{"retry-after":"350"}}}})).unwrap(),
        )]);
    let mut success = vec![Ok(observation(vec![ProviderResponseHeader::new(
        "x-request-id",
        Bytes::from_static(b"success"),
    )]))];
    success.extend(
        complete_stream(None)
            .into_iter()
            .map(canonical_provider_event),
    );
    let (coordinator, _, provider) = coordinator(vec![
        Script::ObservedStream {
            account_id: "acct_first",
            items: vec![
                Ok(observation(vec![
                    ProviderResponseHeader::new("retry-after", Bytes::from_static(b"350")),
                    ProviderResponseHeader::new("retry-after-ms", Bytes::from_static(b"350000")),
                ])),
                Err(rejected),
            ],
        },
        Script::ObservedStream {
            account_id: "acct_first",
            items: success,
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let events = block_on(session.collect_uncommitted()).unwrap();
    assert_eq!(provider.contexts.lock().unwrap().len(), 2);
    assert!(!events.is_empty());
    assert!(events.iter().all(|event| {
        event
            .wire_event()
            .is_none_or(|wire| wire.event_type() != Some("response.failed"))
    }));
    let headers = session.response_headers();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].name(), "x-request-id");
    assert_eq!(headers[0].value().as_ref(), b"success");
}

#[test]
fn overload_retry_uses_ordered_delays_and_keeps_the_original_advice_on_exhaustion() {
    let operation = generate_operation();
    let route_plan = plan_with_overload(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        },
        &[],
        OverloadWaitAction::RetrySameAccount,
        vec![1, 2],
    );
    let advised = Duration::from_secs(350);
    let scripts = (0..4)
        .map(|_| Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection().with_retry_after(advised))],
        })
        .collect();
    let (coordinator, _, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let trace = session.trace();
    let Err(EngineError::Provider(source)) = block_on(session.collect_uncommitted()) else {
        panic!("expected the terminal capacity rejection");
    };
    assert_eq!(source.retry_after(), Some(advised));
    let snapshot = trace.snapshot().unwrap();
    let delays: Vec<_> = snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["stage"] == "retry.decided")
        .map(|event| {
            assert_eq!(event["data"]["retryAfterExceeded"], true);
            event["data"]["delayMs"].as_u64()
        })
        .collect();
    assert_eq!(delays, [Some(1000), Some(2000), Some(2000), None]);
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 4);
    for context in &contexts[1..] {
        assert_eq!(context.required_account().unwrap().as_str(), "acct_first");
    }
}

#[test]
fn retry_after_at_or_below_the_configured_limit_keeps_the_full_wait() {
    for (limit, seconds) in [(240, 240), (60, 60), (400, 308)] {
        let operation = generate_operation();
        let route_plan = retry_after_plan(&operation, limit);
        let (coordinator, _, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(
                transient_rejection().with_retry_after(Duration::from_secs(seconds))
            )],
        }]);
        let cancellation = CancellationToken::new();
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(600)),
            operation,
            route_plan,
            None,
            None,
            cancellation.clone(),
        ))
        .unwrap();
        let trace = session.trace().clone();
        let mut collection = Box::pin(session.collect_uncommitted());
        assert!(block_on(async { futures::poll!(&mut collection) }).is_pending());
        let trace = trace.snapshot().unwrap();
        let retry = trace["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "retry.decided")
            .unwrap();
        assert_eq!(retry["data"]["delayMs"], seconds * 1000);
        assert_eq!(retry["data"]["retryAfterExceeded"], false);
        drop(collection);
        let mut collection = Box::pin(session.collect_uncommitted());
        assert!(block_on(async { futures::poll!(&mut collection) }).is_pending());
        cancellation.cancel();
        assert!(matches!(block_on(collection), Err(EngineError::Cancelled)));
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    }
}

#[test]
fn interrupted_backoff_uses_only_the_remaining_delay_and_preserves_the_pin() {
    let operation = generate_operation();
    let route_plan = retry_after_plan(&operation, 240);
    let delay = Duration::from_millis(100);
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection().with_retry_after(delay))],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let mut first = Box::pin(session.collect_uncommitted());
    assert!(block_on(async { futures::poll!(&mut first) }).is_pending());
    drop(first);
    std::thread::sleep(delay);
    let mut resumed = Box::pin(session.collect_uncommitted());
    assert!(matches!(
        block_on(async { futures::poll!(&mut resumed) }),
        std::task::Poll::Ready(Ok(_))
    ));
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 2);
    assert_eq!(
        contexts[1].required_account().unwrap().as_str(),
        "acct_first"
    );
}

#[test]
fn retry_after_above_the_configured_limit_rotates_without_waiting() {
    for (limit, seconds) in [(240, 241), (240, 308), (60, 61), (0, 1)] {
        for rejection in [
            transient_rejection(),
            ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
                .with_pre_delivery_transport_fallback(),
            ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
                .with_pre_delivery_transport_retry(NonZeroU32::MIN, Duration::from_secs(seconds)),
        ] {
            let operation = generate_operation();
            let route_plan = retry_after_plan(&operation, limit);
            let (coordinator, _, provider) = coordinator(vec![
                Script::Stream {
                    account_id: "acct_first",
                    items: vec![Err(rejection.with_retry_after(Duration::from_secs(seconds)))],
                },
                Script::Stream {
                    account_id: "acct_second",
                    items: complete_stream(None),
                },
            ]);
            let mut session = block_on(coordinator.start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                operation,
                route_plan,
                None,
                None,
                CancellationToken::new(),
            ))
            .unwrap();
            let mut collection = Box::pin(session.collect_uncommitted());
            assert!(matches!(
                block_on(async { futures::poll!(&mut collection) }),
                std::task::Poll::Ready(Ok(_))
            ));
            drop(collection);
            let contexts = provider.contexts.lock().unwrap();
            assert_eq!(contexts.len(), 2);
            assert_eq!(contexts[1].required_account(), None);
            assert!(
                contexts[1]
                    .excluded_accounts()
                    .contains(&ProviderAccountId::new("acct_first").unwrap())
            );
        }
    }
}

#[test]
fn excessive_retry_after_preserves_the_error_when_rotation_is_unavailable_or_disallowed() {
    for (rejection, rotation_allowed) in [
        (transient_rejection(), true),
        (
            transient_rejection().with_transient_retry_policy(
                Duration::ZERO,
                Duration::ZERO,
                Duration::ZERO,
                gateway_core::error::TransientRetryPolicy::RetryThenReturnError,
            ),
            false,
        ),
        (
            ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
                .with_pre_delivery_transport_retry(NonZeroU32::MIN, Duration::from_secs(308)),
            false,
        ),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let original = Bytes::from_static(
            br#"{"error":{"code":"server_is_overloaded","headers":{"retry-after":"308"}}}"#,
        );
        let expected_kind = rejection.kind();
        let rejection = rejection
            .with_retry_after(Duration::from_secs(308))
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                503,
                Some(b"application/json".to_vec()),
                original.clone(),
            ));
        let mut scripts = vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(rejection)],
        }];
        if rotation_allowed {
            scripts.push(Script::Error(ProviderError::new(
                ProviderErrorKind::NoEligibleAccount,
                UpstreamSendState::NotSent,
            )));
        }
        let (coordinator, _, provider) = coordinator(scripts);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let mut collection = Box::pin(session.collect_uncommitted());
        let result = block_on(async { futures::poll!(&mut collection) });
        let std::task::Poll::Ready(Err(EngineError::Provider(error))) = result else {
            panic!("must return the original failure without waiting")
        };
        assert_eq!(error.kind(), expected_kind);
        assert_eq!(error.retry_after(), Some(Duration::from_secs(308)));
        assert_eq!(
            error.client_visible_upstream_response().unwrap().body(),
            &original
        );
        assert_eq!(
            provider.contexts.lock().unwrap().len(),
            if rotation_allowed { 2 } else { 1 }
        );
    }
}

#[test]
fn connection_recovery_keeps_required_account_and_stops_after_three_retries() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let scripts = (0..4)
        .map(|_| Script::Stream {
            account_id: "acct_required",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_connection_retry(AttemptTransport::Fallback))],
        })
        .collect();
    let (coordinator, store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(ProviderAccountId::new("acct_required").unwrap()),
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(_))
    ));
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 4);
    for context in contexts.iter().skip(1) {
        assert_eq!(
            context.required_account().unwrap().as_str(),
            "acct_required"
        );
        assert_eq!(context.transport(), AttemptTransport::Fallback);
        assert!(context.excluded_accounts().is_empty());
    }
    assert_eq!(
        store.state.lock().unwrap().finalizations[0].attempt_count,
        4
    );
}

#[test]
fn connection_recovery_retries_original_then_rotates_or_falls_back() {
    for no_alternative in [false, true] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let failure = || Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_connection_retry(AttemptTransport::Fallback))],
        };
        let mut scripts = vec![failure(), failure()];
        if no_alternative {
            scripts.push(Script::Error(ProviderError::new(
                ProviderErrorKind::NoEligibleAccount,
                UpstreamSendState::NotSent,
            )));
        }
        scripts.push(Script::Stream {
            account_id: if no_alternative {
                "acct_first"
            } else {
                "acct_second"
            },
            items: image_stream(None),
        });
        let (coordinator, _store, provider) = coordinator(scripts);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        block_on(session.collect_uncommitted()).unwrap();
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), if no_alternative { 4 } else { 3 });
        assert_eq!(
            contexts[1].required_account().unwrap().as_str(),
            "acct_first"
        );
        assert!(contexts[2].required_account().is_none());
        assert!(
            contexts[2]
                .excluded_accounts()
                .iter()
                .any(|id| id.as_str() == "acct_first")
        );
        assert_eq!(contexts[2].transport(), AttemptTransport::Fallback);
        if no_alternative {
            assert_eq!(
                contexts[3].required_account().unwrap().as_str(),
                "acct_first"
            );
            assert!(contexts[3].excluded_accounts().is_empty());
        }
    }
}

#[test]
fn connection_recovery_respects_zero_account_switch_budget() {
    let operation = generate_operation();
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        },
    );
    let scripts = (0..4)
        .map(|_| Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_connection_retry(AttemptTransport::Fallback))],
        })
        .collect();
    let (coordinator, _store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(_))
    ));
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 4);
    for context in contexts.iter().skip(1) {
        assert_eq!(context.required_account().unwrap().as_str(), "acct_first");
        assert!(context.excluded_accounts().is_empty());
    }
}

#[test]
fn connection_recovery_releases_lease_and_stops_on_cancel_or_deadline() {
    block_on(async {
        for (cancel, timeout, interval_ms) in [
            (true, Duration::from_secs(30), 50),
            (false, Duration::from_millis(100), 50),
            (true, Duration::from_secs(30), 350),
            (false, Duration::from_millis(100), 350),
        ] {
            let operation = generate_operation();
            let route_plan = plan_with_policy(
                &operation,
                AccountSelectionPolicy::new(
                    RotationStrategy::Smart,
                    NonZeroU32::new(2).unwrap(),
                    Duration::from_millis(interval_ms),
                ),
            );
            let failure =
                ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
                    .with_connection_retry(AttemptTransport::Fallback);
            let (coordinator, store, provider) = coordinator(vec![Script::Stream {
                account_id: "acct_first",
                items: vec![Err(failure)],
            }]);
            let cancellation = CancellationToken::new();
            let mut session = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + timeout),
                    operation,
                    route_plan,
                    None,
                    None,
                    cancellation.clone(),
                )
                .await
                .unwrap();
            let mut collection = Box::pin(session.collect_uncommitted());
            assert!(futures::poll!(collection.as_mut()).is_pending());
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
            {
                let state = store.state.lock().unwrap();
                assert_eq!(state.send_states, [UpstreamSendState::NotSent]);
                assert_eq!(state.intermediate_failures, 1);
                assert!(state.finalizations.is_empty());
            }
            let (outcome, error_kind) = if cancel {
                cancellation.cancel();
                assert!(matches!(collection.await, Err(EngineError::Cancelled)));
                (ExecutionOutcome::Cancelled, GatewayErrorKind::Cancelled)
            } else {
                assert!(matches!(collection.await, Err(EngineError::Deadline)));
                (ExecutionOutcome::Failed, GatewayErrorKind::Timeout)
            };
            assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
            let state = store.state.lock().unwrap();
            assert_eq!(state.finalizations.len(), 1);
            let finalization = &state.finalizations[0];
            assert_eq!(finalization.attempt_count, 1);
            assert_eq!(finalization.outcome, outcome);
            assert_eq!(finalization.error_kind, Some(error_kind));
            assert!(!finalization.committed);
            // Interruption after an attempt conservatively raises the request watermark.
            assert_eq!(
                state.send_states,
                [UpstreamSendState::NotSent, UpstreamSendState::Ambiguous]
            );
            assert_eq!(finalization.send_state, UpstreamSendState::Ambiguous);
        }
    });
}

#[test]
fn connection_recovery_never_replays_sent_ambiguous_or_prohibited_requests() {
    for (send_state, prohibited) in [
        (UpstreamSendState::Sent, false),
        (UpstreamSendState::Ambiguous, false),
        (UpstreamSendState::NotSent, true),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        // A connection-retry directive is not proof that a sent payload can be replayed.
        let mut error = ProviderError::new(ProviderErrorKind::Transport, send_state)
            .with_connection_retry(AttemptTransport::Fallback);
        if prohibited {
            error = error.with_retry_prohibited();
        }
        let (coordinator, _, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(error)],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(matches!(
            block_on(session.collect_uncommitted()),
            Err(EngineError::Provider(_))
        ));
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    }
}

#[test]
fn connection_recovery_preserves_original_failure_when_window_expires_during_selection() {
    check_retained_connection_failure(false);
}

#[test]
fn connection_recovery_preserves_original_failure_when_reselection_times_out() {
    check_retained_connection_failure(true);
}

fn check_retained_connection_failure(during_prepare: bool) {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let original = ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
        .with_upstream_code(OpaqueUpstreamValue::new("original_connect_failure"))
        .with_connection_retry(AttemptTransport::Fallback);
    let exhausted = ProviderError::new(ProviderErrorKind::Timeout, UpstreamSendState::NotSent)
        .with_retry_prohibited()
        .with_source(gateway_core::engine::connection::ConnectionBudgetExhausted);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_required",
            items: vec![Err(original)],
        },
        if during_prepare {
            Script::Error(exhausted)
        } else {
            Script::Stream {
                account_id: "acct_required",
                items: vec![Err(exhausted)],
            }
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        Some(ProviderAccountId::new("acct_required").unwrap()),
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let Err(EngineError::Provider(error)) = block_on(session.collect_uncommitted()) else {
        panic!("expected the retained connection failure");
    };
    assert_eq!(error.kind(), ProviderErrorKind::Transport);
    assert!(error.retry_is_prohibited());
    assert_eq!(
        error.upstream_code().unwrap().as_str(),
        "original_connect_failure"
    );
    assert_eq!(provider.contexts.lock().unwrap().len(), 2);
    assert_eq!(
        provider.released_leases.load(Ordering::SeqCst),
        if during_prepare { 1 } else { 2 }
    );
    assert_eq!(store.state.lock().unwrap().finalizations.len(), 1);
    assert_eq!(
        store.state.lock().unwrap().finalizations[0]
            .provider_error_code
            .as_deref(),
        Some("original_connect_failure")
    );
}

#[test]
fn connection_recovery_cannot_relax_native_continuation_ownership() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_one",
        items: vec![Err(ProviderError::new(
            ProviderErrorKind::Transport,
            UpstreamSendState::NotSent,
        )
        .with_replay_safe()
        .with_connection_retry(AttemptTransport::Fallback))],
    }]);
    let continuation = NativeContinuationPin::new(
        PreviousResponseId::new("resp_client"),
        PreviousResponseId::new("resp_native"),
        ClientApiKeyId::new("key_client_1").unwrap(),
        ProviderKind::new("openai").unwrap(),
        ProviderAccountId::new("acct_one").unwrap(),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        Some(ContinuationBinding::Pinned(continuation)),
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(_))
    ));
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
}

#[test]
fn explicit_retry_prohibition_overrides_rotation_transient_and_transport_recovery() {
    for error in [
        ProviderError::new(ProviderErrorKind::QuotaExhausted, UpstreamSendState::Sent)
            .with_replay_safe(),
        ProviderError::new(ProviderErrorKind::Unsupported, UpstreamSendState::Sent)
            .with_replay_safe()
            .with_account_model_unsupported(),
        transient_rejection(),
        transient_rejection().with_pre_delivery_transport_fallback(),
        transient_rejection().with_pre_delivery_retry(),
        ProviderError::new(
            ProviderErrorKind::MessageTooBig,
            UpstreamSendState::Ambiguous,
        )
        .with_pre_delivery_transport_fallback(),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, store, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(error.with_retry_prohibited())],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(
            matches!(block_on(session.collect_uncommitted()), Err(EngineError::Provider(error)) if error.retry_is_prohibited())
        );
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        assert_eq!(
            store.state.lock().unwrap().finalizations[0].attempt_count,
            1
        );
    }
}

#[test]
fn transient_server_error_exhaustion_returns_last_error_without_rotating() {
    use gateway_core::error::TransientRetryPolicy;
    let operation = generate_operation();
    let route_plan = transient_retry_plan(&operation, 2);
    let scripts = (0..3)
        .map(|_| Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Unavailable,
                UpstreamSendState::Sent,
            )
            .with_replay_safe()
            .with_transient_retry_policy(
                Duration::ZERO,
                Duration::ZERO,
                Duration::ZERO,
                TransientRetryPolicy::RetryThenReturnError,
            ))],
        })
        .collect();
    let (coordinator, store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(
        matches!(block_on(session.collect_uncommitted()), Err(EngineError::Provider(error))
        if error.kind() == ProviderErrorKind::Unavailable)
    );
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 3);
    for context in contexts.iter().skip(1) {
        assert_eq!(context.required_account().unwrap().as_str(), "acct_first");
        assert!(context.excluded_accounts().is_empty());
    }
    assert_eq!(
        store.state.lock().unwrap().finalizations[0].attempt_count,
        3
    );
}

#[test]
fn endpoint_connect_retries_do_not_spend_the_business_budget() {
    let operation = generate_operation();
    let route_plan = transient_retry_plan(&operation, 1);
    let connect = ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
        .with_replay_safe()
        .with_endpoint_connect_retry(&[Duration::ZERO]);
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(connect)],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    block_on(session.collect_uncommitted()).unwrap();
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 3);
    for context in &contexts[1..] {
        assert_eq!(context.required_account().unwrap().as_str(), "acct_first");
        assert!(context.excluded_accounts().is_empty());
    }
}

#[test]
fn transient_policies_share_one_account_budget_and_keep_the_last_exhaustion_action() {
    use gateway_core::error::TransientRetryPolicy::RetryThenReturnError;
    for rotate in [false, true] {
        let operation = generate_operation();
        let route_plan = transient_retry_plan(&operation, 1);
        let capacity = transient_rejection();
        let service = ProviderError::new(ProviderErrorKind::Unavailable, UpstreamSendState::Sent)
            .with_status(503)
            .with_replay_safe()
            .with_transient_retry_policy(
                Duration::ZERO,
                Duration::ZERO,
                Duration::ZERO,
                RetryThenReturnError,
            );
        let failures = if rotate {
            [service, capacity]
        } else {
            [capacity, service]
        };
        let mut scripts = failures
            .into_iter()
            .map(|error| Script::Stream {
                account_id: "acct_first",
                items: vec![Err(error)],
            })
            .collect::<Vec<_>>();
        if rotate {
            scripts.push(Script::Stream {
                account_id: "acct_second",
                items: complete_stream(None),
            });
        }
        let (coordinator, _, provider) = coordinator(scripts);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let result = block_on(session.collect_uncommitted());
        if rotate {
            result.unwrap();
        } else {
            assert!(
                matches!(result, Err(EngineError::Provider(error)) if error.upstream_status() == Some(503))
            );
        }
        let contexts = provider.contexts.lock().unwrap();
        assert_eq!(contexts.len(), 2 + usize::from(rotate));
        assert_eq!(
            contexts[1].required_account().unwrap().as_str(),
            "acct_first"
        );
        if rotate {
            assert!(contexts[2].required_account().is_none());
            assert!(
                contexts[2]
                    .excluded_accounts()
                    .contains(&ProviderAccountId::new("acct_first").unwrap())
            );
        }
    }
}

#[test]
fn retry_after_is_not_truncated_to_local_backoff_cap() {
    for error in [
        transient_rejection(),
        transient_rejection().with_pre_delivery_transport_fallback(),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, _, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(error.with_retry_after(Duration::from_secs(30)))],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_millis(20)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(matches!(
            block_on(session.collect_uncommitted()),
            Err(EngineError::Deadline)
        ));
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    }
}

#[test]
fn transient_retries_back_off_on_the_same_account_then_rotate_with_a_fresh_budget() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let mut scripts = (0..4)
        .map(|_| Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection())],
        })
        .collect::<Vec<_>>();
    scripts.push(Script::Stream {
        account_id: "acct_second",
        items: vec![Err(transient_rejection())],
    });
    scripts.push(Script::Stream {
        account_id: "acct_second",
        items: complete_stream(None),
    });
    let (coordinator, store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("second account succeeds");
    block_on(session.commit_downstream(Some(200))).expect("commit");
    let first = ProviderAccountId::new("acct_first").expect("account");
    let second = ProviderAccountId::new("acct_second").expect("account");
    let contexts = provider.contexts.lock().expect("contexts");
    assert_eq!(contexts.len(), 6);
    for context in &contexts[1..4] {
        assert_eq!(context.required_account(), Some(&first));
        assert!(!context.excluded_accounts().contains(&first));
    }
    assert_eq!(contexts[4].required_account(), None);
    assert!(contexts[4].excluded_accounts().contains(&first));
    assert_eq!(contexts[5].required_account(), Some(&second));
    assert!(!contexts[5].excluded_accounts().contains(&second));
    assert!(
        contexts
            .iter()
            .all(|context| context.transport() == AttemptTransport::Default)
    );
    assert_eq!(
        store.state.lock().expect("store").finalizations[0].attempt_count,
        6
    );
}

#[test]
fn transient_retries_consume_the_total_routing_budget() {
    let operation = generate_operation();
    let route_plan = transient_retry_plan(&operation, 31);
    let max_attempts = route_plan.max_attempts();
    let scripts = (0..max_attempts.get())
        .map(|_| Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection())],
        })
        .collect();
    let (coordinator, store, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(_))
    ));
    assert_eq!(
        provider.contexts.lock().expect("contexts").len(),
        max_attempts.get() as usize
    );
    assert_eq!(
        store.state.lock().expect("store").finalizations[0].attempt_count,
        max_attempts.get()
    );
}

#[test]
fn transient_retry_intent_does_not_supply_replay_proof_or_override_ambiguous_send() {
    for (send_state, prove_safe) in [
        (UpstreamSendState::Sent, false),
        (UpstreamSendState::Ambiguous, true),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let mut error = ProviderError::new(ProviderErrorKind::Unavailable, send_state)
            .with_transient_retry(Duration::ZERO, Duration::ZERO);
        if prove_safe {
            error = error.with_replay_safe();
        }
        let (coordinator, _, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(error)],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .expect("start execution");
        assert!(matches!(
            block_on(session.collect_uncommitted()),
            Err(EngineError::Provider(_))
        ));
        assert_eq!(provider.contexts.lock().expect("contexts").len(), 1);
    }
}

#[test]
fn transient_backoff_obeys_request_deadline() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: vec![Err(transient_rejection().with_transient_retry(
            Duration::from_secs(60),
            Duration::from_secs(60),
        ))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_millis(100)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Deadline)
    ));
    assert_eq!(provider.contexts.lock().expect("contexts").len(), 1);
}

#[test]
fn interrupted_retry_preparation_keeps_the_required_account_and_transport() {
    for (error, transport) in [
        (
            ProviderError::new(ProviderErrorKind::Unauthorized, UpstreamSendState::Sent)
                .with_status(401)
                .with_replay_safe()
                .with_same_account_retry(),
            AttemptTransport::Default,
        ),
        (
            ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
                .with_pre_delivery_transport_fallback(),
            AttemptTransport::Fallback,
        ),
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, store, provider) = coordinator(vec![
            Script::Stream {
                account_id: "acct_first",
                items: vec![Err(error)],
            },
            Script::Pending,
            Script::Stream {
                account_id: "acct_first",
                items: complete_stream(None),
            },
        ]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let mut next = Box::pin(session.next_event());
        assert!(block_on(async { futures::poll!(&mut next) }).is_pending());
        assert_eq!(provider.contexts.lock().unwrap().len(), 2);
        drop(next);
        block_on(session.next_event()).unwrap().unwrap();
        let contexts = provider.contexts.lock().unwrap();
        let account = ProviderAccountId::new("acct_first").unwrap();
        assert_eq!(contexts[2].required_account(), Some(&account));
        assert_eq!(contexts[2].transport(), transport);
        assert_eq!(store.state.lock().unwrap().attempts.len(), 2);
    }
}

#[test]
fn transient_retry_keeps_http_fallback_for_the_pinned_account() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_pre_delivery_transport_fallback())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    block_on(session.collect_uncommitted()).expect("fallback succeeds after backoff");
    let contexts = provider.contexts.lock().expect("contexts");
    assert_eq!(contexts.len(), 3);
    assert_eq!(contexts[2].transport(), AttemptTransport::Fallback);
}

#[test]
fn transient_retry_is_suppressed_for_required_accounts_and_committed_output() {
    for committed in [false, true] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let mut items = Vec::new();
        if committed {
            items.push(Ok(GatewayEvent::Started(ResponseMeta::new(
                "response-visible",
                "gpt-5",
            ))));
        }
        items.push(Err(transient_rejection()));
        let (coordinator, _, provider) = coordinator(vec![Script::Stream {
            account_id: "acct_first",
            items,
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            (!committed).then(|| ProviderAccountId::new("acct_first").expect("account")),
            None,
            CancellationToken::new(),
        ))
        .expect("start execution");
        if committed {
            block_on(session.next_event())
                .expect("first event")
                .expect("visible event");
            block_on(session.commit_downstream(Some(200))).expect("commit output");
        }
        assert!(matches!(
            block_on(session.next_event()),
            Err(EngineError::Provider(_))
        ));
        assert_eq!(provider.contexts.lock().expect("contexts").len(), 1);
    }
}

#[test]
fn transient_backoff_can_be_cancelled_before_the_next_attempt() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, _, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: vec![Err(transient_rejection().with_transient_retry(
            Duration::from_secs(60),
            Duration::from_secs(60),
        ))],
    }]);
    let cancellation = CancellationToken::new();
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        cancellation.clone(),
    ))
    .expect("start execution");
    let cancel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancellation.cancel();
    });
    assert!(matches!(
        block_on(session.collect_uncommitted()),
        Err(EngineError::Cancelled)
    ));
    cancel.join().expect("cancel task");
    assert_eq!(provider.contexts.lock().expect("contexts").len(), 1);
}

#[test]
fn final_session_restriction_keeps_original_upstream_error() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let upstream = ProviderError::new(
        ProviderErrorKind::InvalidRequest,
        UpstreamSendState::NotSent,
    )
    .with_pre_delivery_retry()
    .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
        "original policy message",
        Some("cyber_policy".into()),
        None,
    ));
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(upstream)],
        },
        Script::Error(
            ProviderError::new(
                ProviderErrorKind::SessionPolicyRestricted,
                UpstreamSendState::NotSent,
            )
            .with_retry_prohibited(),
        ),
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let EngineError::Provider(error) = block_on(session.collect_uncommitted()).err().unwrap()
    else {
        panic!("provider failure expected");
    };
    assert_eq!(error.kind(), ProviderErrorKind::InvalidRequest);
    assert_eq!(
        error.client_visible_upstream_error().unwrap().message(),
        "original policy message"
    );
    assert_eq!(provider.contexts.lock().unwrap().len(), 2);
}

#[test]
fn final_capacity_exhaustion_returns_the_last_retryable_upstream_failure() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let raw_body = Bytes::from_static(b"{\"error\":\"last upstream body\"}\x00");
    let upstream_error =
        ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
            .with_pre_delivery_retry()
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "message too big",
                Some("1009".to_owned()),
                Some("websocket_close_error".to_owned()),
            ))
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                502,
                Some(b"application/json".to_vec()),
                raw_body.clone(),
            ));
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(upstream_error)],
        },
        Script::Error(ProviderError::new(
            ProviderErrorKind::AccountCapacityUnavailable,
            UpstreamSendState::NotSent,
        )),
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("empty selection must return the retained upstream failure");
    let EngineError::Provider(error) = error else {
        panic!("expected retained provider error");
    };

    assert_eq!(error.kind(), ProviderErrorKind::Transport);
    let detail = error
        .client_visible_upstream_error()
        .expect("structured upstream detail");
    assert_eq!(detail.message(), "message too big");
    assert_eq!(detail.code(), Some("1009"));
    assert_eq!(detail.error_type(), Some("websocket_close_error"));
    let response = error
        .client_visible_upstream_response()
        .expect("original upstream response");
    assert_eq!(response.status(), 502);
    assert_eq!(response.body(), &raw_body);

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
}

#[test]
fn final_capacity_exhaustion_returns_the_local_capacity_failure() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let raw_body = Bytes::from_static(b"{\"error\":\"stale upstream auth body\"}\x00");
    let upstream_error =
        ProviderError::new(ProviderErrorKind::Unauthorized, UpstreamSendState::NotSent)
            .with_pre_delivery_retry()
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "stale upstream auth failure",
                Some("invalid_api_key".to_owned()),
                Some("invalid_request_error".to_owned()),
            ))
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                401,
                Some(b"application/json".to_vec()),
                raw_body,
            ));
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(upstream_error)],
        },
        Script::Error(ProviderError::new(
            ProviderErrorKind::AccountCapacityUnavailable,
            UpstreamSendState::NotSent,
        )),
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("empty selection must return the local capacity failure");
    let EngineError::Provider(error) = error else {
        panic!("expected local capacity provider error");
    };

    assert_eq!(error.kind(), ProviderErrorKind::AccountCapacityUnavailable);
    assert!(error.client_visible_upstream_error().is_none());
    assert!(error.client_visible_upstream_response().is_none());

    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
}

#[test]
fn final_account_exhaustion_discards_retryable_unauthorized_atomic_events() {
    for local_kind in [
        ProviderErrorKind::AccountCapacityUnavailable,
        ProviderErrorKind::NoEligibleAccount,
        ProviderErrorKind::AccountPoolQuotaExhausted,
        ProviderErrorKind::QuotaExhausted,
    ] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let failure =
            ProviderError::new(ProviderErrorKind::Unauthorized, UpstreamSendState::Sent)
                .with_status(401)
                .with_pre_delivery_retry()
                .with_atomic_client_events(vec![ProviderEvent::canonical_with_wire(
                vec![GatewayEvent::Started(ResponseMeta::new("stale-auth-response", "gpt-5"))],
                ProtocolWireEvent::json(
                    "openai",
                    Some("response.failed".to_owned()),
                    json!({
                        "type": "response.failed",
                        "response": {
                            "id": "stale-auth-response",
                            "status": "failed",
                            "error": {"code": "invalid_api_key", "message": "stale auth failure"}
                        }
                    }),
                )
                .expect("unauthorized failure wire"),
            )]);
        let observation = ProviderResponseObservation::new(
            UpstreamTransport::new("websocket").expect("transport"),
        )
        .with_status_code(401)
        .with_request_id(OpaqueUpstreamValue::new("stale-auth-request"));
        let (coordinator, store, provider) = coordinator(vec![
            Script::ObservedStream {
                account_id: "acct_first",
                items: vec![Ok(ProviderEvent::observation(observation)), Err(failure)],
            },
            Script::Error(ProviderError::new(local_kind, UpstreamSendState::NotSent)),
        ]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .expect("start execution");

        let error = block_on(session.next_event())
            .expect_err("local exhaustion must not expose retained unauthorized wire events");
        let EngineError::Provider(error) = error else {
            panic!("expected local scheduling provider error");
        };
        assert_eq!(error.kind(), local_kind);
        assert!(error.upstream_status().is_none());
        assert!(error.client_visible_upstream_error().is_none());
        assert!(error.client_visible_upstream_response().is_none());
        assert!(session.is_finalized());
        assert!(
            block_on(session.next_event())
                .expect("finalized session")
                .is_none()
        );
        assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);

        let state = store.state.lock().expect("store lock");
        assert_eq!(state.commits, 0);
        assert_eq!(state.intermediate_failures, 1);
        assert_eq!(state.intermediate_status_codes, vec![Some(401)]);
        assert_eq!(
            state.intermediate_request_ids,
            vec![Some("stale-auth-request".to_owned())]
        );
        assert_eq!(state.finalizations.len(), 1);
        let finalized = &state.finalizations[0];
        assert_eq!(finalized.outcome, ExecutionOutcome::Failed);
        assert_eq!(finalized.send_state, UpstreamSendState::Sent);
        assert_eq!(finalized.attempt_count, 1);
        assert!(!finalized.committed);
        assert!(finalized.upstream_status_code.is_none());
        assert!(finalized.client_response_id.is_none());
        assert!(finalized.upstream_response_id.is_none());
        assert!(finalized.upstream_request_id.is_none());
    }
}

#[test]
fn provider_infrastructure_failure_does_not_restore_the_last_upstream_failure() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let upstream_error =
        ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
            .with_pre_delivery_retry()
            .with_client_visible_upstream_error(ClientVisibleUpstreamError::new(
                "upstream marker",
                Some("upstream_marker".to_owned()),
                Some("upstream_error".to_owned()),
            ))
            .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                502,
                Some(b"application/json".to_vec()),
                Bytes::from_static(b"{\"error\":\"upstream marker\"}"),
            ));
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(upstream_error)],
        },
        Script::Error(ProviderError::new(
            ProviderErrorKind::ProviderInfrastructureUnavailable,
            UpstreamSendState::NotSent,
        )),
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("provider infrastructure failure must remain terminal");
    let EngineError::Provider(error) = error else {
        panic!("expected provider error");
    };

    assert_eq!(
        error.kind(),
        ProviderErrorKind::ProviderInfrastructureUnavailable
    );
    assert!(error.client_visible_upstream_error().is_none());
    assert!(error.client_visible_upstream_response().is_none());
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 2);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
}

#[test]
fn pre_delivery_retry_marker_is_ignored_after_downstream_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "response-visible",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Ambiguous)
                        .with_pre_delivery_transport_fallback(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let first = block_on(session.next_event())
        .expect("first event")
        .expect("visible event");
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    block_on(session.commit_downstream(Some(200))).expect("commit first event");
    let error = block_on(session.next_event()).expect_err("committed output cannot be replayed");

    assert!(matches!(error, EngineError::Provider(_)));
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert!(state.finalizations[0].committed);
}

#[test]
fn structural_event_before_replay_safe_failure_should_switch_account_before_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "response-1",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::Sent)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let first = block_on(session.next_event())
        .expect("first event")
        .expect("started event");
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    assert_eq!(first.into_provider_events().len(), 1);
    block_on(session.commit_downstream(Some(200))).expect("commit first event");
    block_on(session.next_event()).expect_err("committed stream failure must not be replayed");
    assert_eq!(
        session.provider_attempt_outcomes(),
        &[ProviderAttemptOutcome::Failed {
            provider_kind: ProviderKind::new("openai").expect("provider"),
            error_kind: ProviderErrorKind::Transport,
        }]
    );
    assert_eq!(provider.contexts.lock().expect("contexts lock").len(), 1);
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.commits, 1);
    assert_eq!(state.intermediate_failures, 0);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert!(state.finalizations[0].committed);
    assert_eq!(state.finalizations[0].client_status_code, Some(200));
}

#[test]
fn cancellation_before_pending_delivery_commit_reaches_terminal_state() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: complete_stream(None),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let first = block_on(session.next_event())
        .expect("first event")
        .expect("started event");
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );

    let (release, gate) = oneshot::channel();
    *store.send_state_gate.lock().unwrap() = Some(gate);
    block_on(async {
        let mut cancel = Box::pin(session.cancel_and_finalize());
        assert!(futures::poll!(cancel.as_mut()).is_pending());
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        cancel.await.expect("cancel finalization");
    });

    assert!(session.is_finalized());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.commits, 0);
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
    assert_eq!(
        state.finalizations[0].error_kind,
        Some(GatewayErrorKind::Cancelled)
    );
    assert!(!state.finalizations[0].committed);
    assert_eq!(session.budget_charge().amount_usd.scaled(), 0);
}

#[test]
fn lease_cancellation_preserves_reason_in_final_record() {
    use gateway_core::lifecycle::{CancellationReason, LeaseFailure, RequestLeaseKind};
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: complete_stream(None),
    }]);
    let token = CancellationToken::new();
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        token.clone(),
    ))
    .expect("start execution");
    let reason = CancellationReason::Lease {
        kind: RequestLeaseKind::Credential,
        failure: LeaseFailure::Lost,
    };
    token.cancel_with_reason(reason);
    block_on(session.cancel_and_finalize()).expect("cancel finalization");
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
    assert_eq!(
        state.finalizations[0].error_message.as_deref(),
        Some(reason.message())
    );
}

#[test]
fn delivery_failure_retains_upstream_facts_and_usage_without_becoming_cancellation() {
    for (buffered, committed, client_status) in [
        (true, false, 500),
        (true, false, 502),
        (false, false, 502),
        (false, true, 200),
    ] {
        let operation = generate_operation();
        let observation =
            ProviderResponseObservation::new(UpstreamTransport::new("http_sse").unwrap())
                .with_status_code(200)
                .with_http_version(UpstreamHttpVersion::Http2)
                .with_request_id(OpaqueUpstreamValue::new("upstream-delivery"));
        let terminal = ProviderEvent::canonical_with_wire(
            vec![
                GatewayEvent::Started(ResponseMeta::new("response-delivery", "gpt-5")),
                GatewayEvent::Usage(Usage {
                    total_tokens: Some(21),
                    ..Usage::new()
                }),
                GatewayEvent::ProviderCost(ProviderReportedCost::from_usd_ticks(500).unwrap()),
                GatewayEvent::Completed(ResponseMeta::new("response-delivery", "gpt-5")),
            ],
            ProtocolWireEvent::json(
                "openai",
                Some("response.completed".to_owned()),
                json!({"type":"response.completed"}),
            )
            .unwrap(),
        );
        let (coordinator, store, provider) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_observed",
            items: vec![Ok(ProviderEvent::observation(observation)), Ok(terminal)],
        }]);
        let cancellation = CancellationToken::new();
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation.clone(),
            plan(&operation),
            None,
            None,
            cancellation.clone(),
        ))
        .unwrap();
        if buffered {
            assert_eq!(block_on(session.collect_uncommitted()).unwrap().len(), 1);
        } else {
            assert!(block_on(session.next_event()).unwrap().is_some());
        }
        if committed {
            block_on(session.commit_downstream(Some(client_status))).unwrap();
        } else {
            block_on(session.record_client_status(client_status)).unwrap();
        }
        let error = GatewayError::new(
            GatewayErrorKind::UpstreamUnavailable,
            "upstream response could not be converted to the requested format",
        )
        .with_client_code("incompatible_upstream_response");
        block_on(session.fail_delivery(error.clone())).unwrap();
        let charge = session.budget_charge();
        block_on(session.fail_delivery(error)).unwrap();
        block_on(session.cancel_and_finalize()).unwrap();
        assert!(block_on(session.next_event()).unwrap().is_none());
        assert!(cancellation.is_cancelled());
        assert!(session.is_finalized());
        assert_eq!(session.budget_charge().completed_at, charge.completed_at);
        assert_eq!(charge.amount_usd.scaled(), 500);
        assert!(
            session
                .provider_attempt_outcomes()
                .iter()
                .all(|outcome| !matches!(outcome, ProviderAttemptOutcome::Failed { .. })),
            "local delivery failures do not create provider health failures"
        );
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        let state = store.state.lock().unwrap();
        assert_eq!(state.commits, usize::from(committed));
        assert_eq!(state.finalizations.len(), 1);
        let finalization = &state.finalizations[0];
        assert_eq!(
            finalization.outcome,
            if committed {
                ExecutionOutcome::Incomplete
            } else {
                ExecutionOutcome::Failed
            }
        );
        assert_eq!(
            finalization.error_kind,
            Some(GatewayErrorKind::UpstreamUnavailable)
        );
        assert_eq!(finalization.client_status_code, Some(client_status));
        assert_eq!(finalization.upstream_status_code, Some(200));
        assert_eq!(
            finalization.upstream_request_id.as_deref(),
            Some("upstream-delivery")
        );
        assert_eq!(
            finalization.upstream_response_id.as_deref(),
            Some("response-delivery")
        );
        assert_eq!(finalization.upstream_transport.as_deref(), Some("http_sse"));
        assert_eq!(finalization.http_version.as_deref(), Some("HTTP/2"));
        assert_eq!(finalization.send_state, UpstreamSendState::Sent);
        assert_eq!(finalization.total_tokens, Some(21));
        assert_eq!(finalization.cost_ticks, Some(500));
    }
}

#[test]
fn delivery_failure_keeps_pending_provider_error_and_raw_upstream_facts() {
    for committed in [false, true] {
        let operation = generate_operation();
        let failure = ProviderError::new(ProviderErrorKind::RateLimited, UpstreamSendState::Sent)
            .with_status(429)
            .with_upstream_code(OpaqueUpstreamValue::new("quota_original"))
            .with_upstream_request_id(OpaqueUpstreamValue::new("request-original"))
            .with_raw_upstream_error(RawUpstreamError::new("original upstream error"))
            .with_source(std::io::Error::other("protected-provider-cause"))
            .with_atomic_client_events(vec![ProviderEvent::wire(
                ProtocolWireEvent::json(
                    "openai",
                    Some("response.failed".to_owned()),
                    json!({"type":"response.failed","response":{"id":"response-original"}}),
                )
                .unwrap(),
            )]);
        let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_required",
            items: vec![Err(failure)],
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation.clone(),
            plan(&operation),
            Some(ProviderAccountId::new("acct_required").unwrap()),
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(block_on(session.next_event()).unwrap().is_some());
        if committed {
            block_on(session.commit_downstream(Some(200))).unwrap();
        } else {
            block_on(session.record_client_status(502)).unwrap();
        }
        block_on(session.fail_delivery(GatewayError::new(
            GatewayErrorKind::UpstreamUnavailable,
            "response conversion failed",
        )))
        .unwrap();
        block_on(session.cancel_and_finalize()).unwrap();
        assert!(session.is_finalized());
        let state = store.state.lock().unwrap();
        assert_eq!(state.finalizations.len(), 1);
        let finalization = &state.finalizations[0];
        assert_eq!(finalization.error_kind, Some(GatewayErrorKind::RateLimited));
        assert_eq!(
            finalization.provider_error_code.as_deref(),
            Some("quota_original")
        );
        assert_eq!(
            finalization.raw_upstream_error.as_deref(),
            Some("original upstream error")
        );
        let details: Value =
            serde_json::from_str(finalization.error_details.as_deref().unwrap()).unwrap();
        assert_eq!(details["upstream"], "original upstream error");
        assert_eq!(details["causes"]["messages"][0], "protected-provider-cause");
        assert!(
            !finalization
                .diagnostic_trace_json
                .as_deref()
                .unwrap_or_default()
                .contains("protected-provider-cause")
        );
        assert_eq!(finalization.upstream_status_code, Some(429));
        assert_eq!(
            finalization.upstream_request_id.as_deref(),
            Some("request-original")
        );
        assert_eq!(
            finalization.client_status_code,
            Some(if committed { 200 } else { 502 })
        );
        assert_eq!(
            finalization.outcome,
            if committed {
                ExecutionOutcome::Incomplete
            } else {
                ExecutionOutcome::Failed
            }
        );
    }
}

#[test]
fn delivery_failure_resumes_started_success_or_cancellation_without_replacing_it() {
    block_on(async {
        for cancelled in [false, true] {
            let (release, gate) = oneshot::channel();
            let store = Arc::new(FakeStore::default());
            let operation = generate_operation();
            let (coordinator, store, _) = coordinator_with_store(
                vec![Script::Stream {
                    account_id: "acct_one",
                    items: complete_stream(Some(21)),
                }],
                store,
            );
            let mut session = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                    operation.clone(),
                    plan(&operation),
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(session.collect_uncommitted().await.unwrap().len(), 3);
            assert!(store.state.lock().unwrap().finalizations.is_empty());
            // Gate the terminal write under test, not an unrelated setup failure.
            *store.finalize_gate.lock().unwrap() = Some(gate);
            if cancelled {
                session.record_client_status(499).await.unwrap();
            }
            let mut original: futures::future::BoxFuture<'_, Result<(), EngineError>> = if cancelled
            {
                Box::pin(session.cancel_and_finalize())
            } else {
                Box::pin(session.commit_downstream(Some(200)))
            };
            assert!(futures::poll!(original.as_mut()).is_pending());
            drop(original);
            let mut failure = Box::pin(session.fail_delivery(GatewayError::new(
                GatewayErrorKind::UpstreamUnavailable,
                "response conversion failed",
            )));
            assert!(futures::poll!(failure.as_mut()).is_pending());
            release.send(()).unwrap();
            failure.await.unwrap();
            assert!(session.is_finalized());
            let state = store.state.lock().unwrap();
            assert_eq!(state.finalizations.len(), 1);
            let finalization = &state.finalizations[0];
            assert_eq!(
                finalization.outcome,
                if cancelled {
                    ExecutionOutcome::Cancelled
                } else {
                    ExecutionOutcome::Succeeded
                }
            );
            assert_eq!(
                finalization.error_kind,
                cancelled.then_some(GatewayErrorKind::Cancelled)
            );
            assert_eq!(
                finalization.client_status_code,
                Some(if cancelled { 499 } else { 200 })
            );
            assert_eq!(finalization.total_tokens, Some(21));
        }
    });
}

#[test]
fn no_eligible_account_before_stream_records_failure_without_fabricating_an_attempt() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Error(ProviderError::new(
        ProviderErrorKind::NoEligibleAccount,
        UpstreamSendState::NotSent,
    ))]);

    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let error = block_on(session.collect_uncommitted())
        .expect_err("provider failed before returning metadata");

    assert!(matches!(
        error,
        gateway_core::engine::EngineError::Provider(ref error)
            if error.kind() == ProviderErrorKind::NoEligibleAccount
    ));
    assert!(session.provider_attempt_outcomes().is_empty());
    assert!(session.is_finalized());
    block_on(session.record_client_status(503)).expect("HTTP error status");
    block_on(session.cancel_and_finalize()).expect("repeated finalization");
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.created, 1);
    assert!(state.attempts.is_empty());
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.recorded_statuses, [503]);
    let finalization = &state.finalizations[0];
    assert_eq!(finalization.outcome, ExecutionOutcome::Failed);
    assert_eq!(finalization.attempt_count, 0);
    assert_eq!(finalization.send_state, UpstreamSendState::NotSent);
    assert_eq!(
        finalization.error_kind,
        Some(GatewayErrorKind::NoAvailableProvider)
    );
    assert_eq!(finalization.upstream_transport, None);
    assert_eq!(finalization.total_tokens, None);
    assert_eq!(finalization.cost_ticks, None);
    assert_eq!(session.budget_charge().amount_usd.scaled(), 0);
    let trace: Value =
        serde_json::from_str(finalization.diagnostic_trace_json.as_deref().unwrap()).unwrap();
    let events = trace["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["stage"] == "attempt.failed")
    );
    assert_eq!(events.last().unwrap()["stage"], "request.finished");
}

#[test]
fn expired_deadline_finalizes_without_calling_provider() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![]);
    let deadline = SystemTime::now() - Duration::from_secs(1);
    let mut request = model_request(&operation, deadline);
    request.started_at = deadline - Duration::from_secs(30);

    let error = match block_on(coordinator.start(
        request,
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    )) {
        Ok(_) => panic!("deadline already elapsed"),
        Err(error) => error,
    };

    assert!(matches!(error, gateway_core::engine::EngineError::Deadline));
    assert!(provider.contexts.lock().expect("contexts lock").is_empty());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.created, 1);
    assert!(state.attempts.is_empty());
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].attempt_count, 0);
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
    assert_eq!(
        state.finalizations[0].error_kind,
        Some(GatewayErrorKind::Timeout)
    );
}

#[test]
fn preparation_failures_preserve_the_error_when_observation_writes_fail() {
    for failure in [
        None,
        Some(StoreWriteFailure::Create),
        Some(StoreWriteFailure::Finalize),
    ] {
        let operation = generate_operation();
        let store = Arc::new(failure.map_or_else(FakeStore::default, FakeStore::failing));
        let (coordinator, store, provider) = coordinator_with_store(
            vec![Script::Error(ProviderError::new(
                ProviderErrorKind::ProviderInfrastructureUnavailable,
                UpstreamSendState::NotSent,
            ))],
            store,
        );
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation.clone(),
            plan(&operation),
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();

        assert!(matches!(
            block_on(session.next_event()),
            Err(EngineError::Provider(ref error))
                if error.kind() == ProviderErrorKind::ProviderInfrastructureUnavailable
        ));
        assert!(session.is_finalized());
        let charge = session.budget_charge();
        block_on(session.cancel_and_finalize()).unwrap();
        assert!(block_on(session.next_event()).unwrap().is_none());
        assert_eq!(session.budget_charge().completed_at, charge.completed_at);
        assert_eq!(charge.amount_usd.scaled(), 0);
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        let state = store.state.lock().unwrap();
        assert!(state.attempts.is_empty());
        assert_eq!(
            state.created,
            usize::from(failure != Some(StoreWriteFailure::Create))
        );
        assert_eq!(state.finalizations.len(), usize::from(failure.is_none()));
    }
}

#[test]
fn interrupted_early_finalization_resumes_the_same_write_and_keeps_the_original_failure() {
    block_on(async {
        for create in [true, false] {
            for detach in [true, false] {
                let (release, gate) = oneshot::channel();
                let store = Arc::new(if create {
                    FakeStore {
                        create_gate: Mutex::new(Some(gate)),
                        ..FakeStore::default()
                    }
                } else {
                    FakeStore {
                        finalize_gate: Mutex::new(Some(gate)),
                        ..FakeStore::default()
                    }
                });
                let operation = generate_operation();
                let (coordinator, store, provider) = coordinator_with_store(
                    vec![Script::Error(ProviderError::new(
                        ProviderErrorKind::NoEligibleAccount,
                        UpstreamSendState::NotSent,
                    ))],
                    store,
                );
                let mut session = coordinator
                    .start(
                        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                        operation.clone(),
                        plan(&operation),
                        None,
                        None,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                for _ in 0..2 {
                    let mut next = Box::pin(session.next_event());
                    assert!(futures::poll!(next.as_mut()).is_pending());
                    drop(next);
                    assert!(!session.is_finalized());
                    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
                }
                let completed_at = session.budget_charge().completed_at;
                release
                    .send(())
                    .expect("original write must still be alive");
                if detach {
                    session.cancel_and_finalize().await.unwrap();
                } else {
                    assert!(session.next_event().await.unwrap().is_none());
                }
                assert!(session.is_finalized());
                session.cancel_and_finalize().await.unwrap();
                assert_eq!(session.budget_charge().completed_at, completed_at);
                let state = store.state.lock().unwrap();
                assert_eq!(state.created, 1);
                assert!(state.attempts.is_empty());
                assert_eq!(state.finalizations.len(), 1);
                assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
                assert_eq!(
                    state.finalizations[0].error_kind,
                    Some(GatewayErrorKind::NoAvailableProvider)
                );
                let trace: Value = serde_json::from_str(
                    state.finalizations[0]
                        .diagnostic_trace_json
                        .as_deref()
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(
                    trace["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["stage"] == "request.finished")
                        .count(),
                    1
                );
            }
        }
    });
}

#[test]
fn cancellation_before_or_during_preparation_records_a_zero_attempt_terminal_request() {
    block_on(async {
        for before_start in [true, false] {
            let operation = generate_operation();
            let (coordinator, store, provider) = coordinator(vec![Script::Pending]);
            let cancellation = CancellationToken::new();
            if before_start {
                cancellation.cancel();
            }
            let result = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                    operation.clone(),
                    plan(&operation),
                    None,
                    None,
                    cancellation.clone(),
                )
                .await;
            if before_start {
                assert!(matches!(result, Err(EngineError::Cancelled)));
                assert!(provider.contexts.lock().unwrap().is_empty());
            } else {
                let mut session = result.unwrap();
                let mut next = Box::pin(session.next_event());
                assert!(futures::poll!(next.as_mut()).is_pending());
                cancellation.cancel();
                assert!(matches!(next.await, Err(EngineError::Cancelled)));
                assert!(session.is_finalized());
                session.cancel_and_finalize().await.unwrap();
                assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            }
            let state = store.state.lock().unwrap();
            assert_eq!(state.created, 1);
            assert!(state.attempts.is_empty());
            assert_eq!(state.finalizations.len(), 1);
            assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
            assert_eq!(
                state.finalizations[0].send_state,
                UpstreamSendState::NotSent
            );
            assert_eq!(state.finalizations[0].attempt_count, 0);
        }
    });
}

#[test]
fn deadline_during_preparation_records_failure_without_an_upstream_attempt() {
    let operation = generate_operation();
    let (coordinator, store, provider) = coordinator(vec![Script::Pending]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_millis(300)),
        operation.clone(),
        plan(&operation),
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Deadline)
    ));
    assert!(session.provider_attempt_outcomes().is_empty());
    assert!(session.is_finalized());
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    let state = store.state.lock().unwrap();
    assert_eq!(state.created, 1);
    assert!(state.attempts.is_empty());
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(
        state.finalizations[0].error_kind,
        Some(GatewayErrorKind::Timeout)
    );
    assert_eq!(state.finalizations[0].attempt_count, 0);
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
}

#[test]
fn pre_stream_send_facts_cannot_be_rewritten_as_a_zero_attempt_not_sent_request() {
    for send_state in [UpstreamSendState::Sent, UpstreamSendState::Ambiguous] {
        let operation = generate_operation();
        let (coordinator, store, _) = coordinator(vec![Script::Error(ProviderError::new(
            ProviderErrorKind::Transport,
            send_state,
        ))]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation.clone(),
            plan(&operation),
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(matches!(
            block_on(session.next_event()),
            Err(EngineError::Provider(ref error)) if error.send_state() == send_state
        ));
        assert!(session.is_finalized());
        block_on(session.cancel_and_finalize()).unwrap();
        let state = store.state.lock().unwrap();
        assert_eq!(state.created, 0);
        assert!(state.attempts.is_empty());
        assert!(state.finalizations.is_empty());
    }
}

#[test]
fn failed_first_attempt_write_is_not_replaced_with_a_fabricated_zero_attempt_record() {
    let operation = generate_operation();
    let (coordinator, store, _) = coordinator_with_store(
        vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::Sent,
            ))],
        }],
        Arc::new(FakeStore::failing(StoreWriteFailure::Create)),
    );
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation.clone(),
        plan(&operation),
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Provider(_))
    ));
    assert!(session.is_finalized());
    let state = store.state.lock().unwrap();
    assert_eq!(state.created, 0);
    assert!(state.finalizations.is_empty());
}

#[test]
fn interrupted_first_attempt_write_never_restarts_selection_or_creates_a_zero_attempt_request() {
    block_on(async {
        for cancel in [true, false] {
            let (release, gate) = oneshot::channel();
            let operation = generate_operation();
            let (coordinator, store, provider) = coordinator_with_store(
                vec![Script::Stream {
                    account_id: "acct_first",
                    items: complete_stream(None),
                }],
                Arc::new(FakeStore {
                    create_gate: Mutex::new(Some(gate)),
                    ..FakeStore::default()
                }),
            );
            let mut session = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                    operation.clone(),
                    plan(&operation),
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let mut next = Box::pin(session.next_event());
            assert!(futures::poll!(next.as_mut()).is_pending());
            drop(next);
            assert_eq!(store.state.lock().unwrap().created, 1);
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 0);
            // 首写属于可丢弃观测；丢失返回确认后不臆测入库成功，也不能退回零次重新创建。
            assert!(release.send(()).is_err());
            if cancel {
                session.cancel_and_finalize().await.unwrap();
            } else {
                session.collect_uncommitted().await.unwrap();
                session.commit_downstream(Some(200)).await.unwrap();
            }
            assert!(session.is_finalized());
            assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            let trace = session.trace().snapshot().unwrap();
            let events = trace["events"].as_array().unwrap();
            assert_eq!(events.last().unwrap()["data"]["attempts"], 1);
            let state = store.state.lock().unwrap();
            assert_eq!(state.created, 1);
            assert!(state.finalizations.is_empty());
            drop(state);
            drop(session);
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        }
    });
}

#[test]
fn rejected_cold_stream_releases_its_lease_before_waiting_for_observation_writes() {
    block_on(async {
        let (release, gate) = oneshot::channel();
        let operation = generate_operation();
        let (coordinator, store, provider) = coordinator_with_store(
            vec![Script::Stream {
                account_id: "acct_wrong",
                items: complete_stream(None),
            }],
            Arc::new(FakeStore {
                create_gate: Mutex::new(Some(gate)),
                ..FakeStore::default()
            }),
        );
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                operation.clone(),
                plan(&operation),
                Some(ProviderAccountId::new("acct_required").unwrap()),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mut next = Box::pin(session.next_event());
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        assert!(matches!(
            next.await,
            Err(EngineError::RequiredAccountMismatch)
        ));
        let state = store.state.lock().unwrap();
        assert_eq!(state.created, 1);
        assert!(state.attempts.is_empty());
        assert_eq!(state.finalizations[0].attempt_count, 0);
    });
}

#[test]
fn charged_terminal_write_resumes_without_replacing_success_failure_or_send_facts() {
    block_on(async {
        for failed in [true, false] {
            for cancel in [true, false] {
                let (release, gate) = oneshot::channel();
                let operation = generate_operation();
                let mut items = vec![
                    Ok(GatewayEvent::Started(ResponseMeta::new(
                        "charged-response",
                        "gpt-5",
                    ))),
                    Ok(GatewayEvent::ProviderCost(
                        ProviderReportedCost::from_usd_ticks(25).unwrap(),
                    )),
                ];
                items.push(if failed {
                    Err(ProviderError::new(
                        ProviderErrorKind::Unavailable,
                        UpstreamSendState::Sent,
                    ))
                } else {
                    Ok(GatewayEvent::Completed(ResponseMeta::new(
                        "charged-response",
                        "gpt-5",
                    )))
                });
                let (coordinator, store, provider) = coordinator_with_store(
                    vec![Script::Stream {
                        account_id: "acct_first",
                        items,
                    }],
                    Arc::new(FakeStore {
                        finalize_gate: Mutex::new(Some(gate)),
                        ..FakeStore::default()
                    }),
                );
                let mut session = coordinator
                    .start(
                        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                        operation.clone(),
                        plan(&operation),
                        None,
                        None,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                if failed {
                    let mut collect = Box::pin(session.collect_uncommitted());
                    assert!(futures::poll!(collect.as_mut()).is_pending());
                } else {
                    session.collect_uncommitted().await.unwrap();
                    assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
                    let mut commit = Box::pin(session.commit_downstream(Some(200)));
                    assert!(futures::poll!(commit.as_mut()).is_pending());
                }
                assert!(!session.is_finalized());
                let charge = session.budget_charge();
                assert_eq!(charge.amount_usd.scaled(), 25);
                release
                    .send(())
                    .expect("the original finalization still owns its gate");
                if cancel {
                    session.cancel_and_finalize().await.unwrap();
                } else {
                    assert!(session.next_event().await.unwrap().is_none());
                }
                assert!(session.is_finalized());
                assert_eq!(session.budget_charge().amount_usd, charge.amount_usd);
                assert_eq!(session.budget_charge().completed_at, charge.completed_at);
                assert_eq!(provider.contexts.lock().unwrap().len(), 1);
                let state = store.state.lock().unwrap();
                assert_eq!(state.created, 1);
                assert_eq!(state.attempts.len(), 1);
                assert_eq!(state.finalizations.len(), 1);
                let finalization = &state.finalizations[0];
                assert_eq!(finalization.attempt_count, 1);
                assert_eq!(finalization.send_state, UpstreamSendState::Sent);
                assert_eq!(finalization.cost_ticks, Some(25));
                assert_eq!(
                    finalization.outcome,
                    if failed {
                        ExecutionOutcome::Failed
                    } else {
                        ExecutionOutcome::Succeeded
                    }
                );
            }
        }
    });
}

#[test]
fn interrupted_terminal_send_state_write_resumes_without_restarting_cleanup() {
    block_on(async {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let (coordinator, store, _) = coordinator(vec![Script::HangingStream {
            account_id: "acct_first",
            items: vec![Ok(GatewayEvent::Started(ResponseMeta::new(
                "response-1",
                "gpt-5",
            )))],
        }]);
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(60)),
                operation,
                route_plan,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        session.next_event().await.unwrap().unwrap();
        session.commit_downstream(Some(200)).await.unwrap();
        let before = store.state.lock().unwrap().send_states.len();
        let (release, gate) = oneshot::channel();
        *store.send_state_gate.lock().unwrap() = Some(gate);
        session.cancel();

        let mut waiting = Box::pin(session.next_event());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        drop(waiting);
        release
            .send(())
            .expect("terminal write remains session-owned");
        session.cancel_and_finalize().await.unwrap();

        assert!(session.is_finalized());
        let state = store.state.lock().unwrap();
        assert_eq!(state.send_states.len(), before + 1);
        assert_eq!(state.finalizations.len(), 1);
        assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
        assert_eq!(state.finalizations[0].send_state, UpstreamSendState::Sent);
        assert!(state.finalizations[0].committed);
    });
}

#[test]
fn interrupted_stream_failure_releases_lease_and_keeps_single_attempt() {
    block_on(async {
        for cancel in [false, true] {
            let operation = generate_operation();
            let (coordinator, store, provider) = coordinator(vec![Script::Stream {
                account_id: "acct_first",
                items: vec![
                    Ok(GatewayEvent::Started(ResponseMeta::new(
                        "response-1",
                        "gpt-5",
                    ))),
                    Err(ProviderError::new(
                        ProviderErrorKind::Unavailable,
                        UpstreamSendState::Sent,
                    )
                    .with_retry_prohibited()),
                ],
            }]);
            let mut session = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(60)),
                    operation.clone(),
                    plan(&operation),
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            session.next_event().await.unwrap().unwrap();
            session.commit_downstream(Some(200)).await.unwrap();
            let (release, gate) = oneshot::channel();
            *store.send_state_gate.lock().unwrap() = Some(gate);
            let mut waiting = Box::pin(session.next_event());
            assert!(futures::poll!(waiting.as_mut()).is_pending());
            drop(waiting);
            let trace = session.trace();
            assert!(trace.snapshot().unwrap()["stageCounts"]["retry.decided"].is_null());
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
            if cancel {
                session.cancel_and_finalize().await.unwrap();
            } else {
                release
                    .send(())
                    .expect("failure write survives cancelled poll");
                assert!(session.next_event().await.is_err());
            }
            assert!(session.is_finalized());
            let snapshot = trace.snapshot().unwrap();
            assert_eq!(snapshot["stageCounts"]["retry.decided"], 1);
            let decision = snapshot["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["stage"] == "retry.decided")
                .unwrap();
            assert_eq!(decision["data"]["retryable"], false);
            assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            let state = store.state.lock().unwrap();
            assert_eq!(state.finalizations.len(), 1);
            assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
            assert_eq!(state.finalizations[0].send_state, UpstreamSendState::Sent);
            assert_eq!(
                state.finalizations[0].error_kind,
                Some(GatewayErrorKind::UpstreamUnavailable)
            );
            drop(state);
            drop(session);
            assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        }
    });
}

#[test]
fn deadline_after_commit_is_incomplete_without_provider_circuit_failure() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![Script::HangingStream {
        account_id: "acct_first",
        items: vec![Ok(GatewayEvent::Started(ResponseMeta::new(
            "response-1",
            "gpt-5",
        )))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_millis(300)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");
    let first = block_on(session.next_event())
        .expect("first event")
        .expect("started event");
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    block_on(session.commit_downstream(Some(200))).expect("commit started event");

    let error = block_on(session.next_event()).expect_err("deadline elapses mid-stream");
    assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);

    assert!(matches!(error, EngineError::Deadline));
    // 网关自身请求预算到期不是上游超时；已在交付中的长流集中到期
    // 不得作为 provider Timeout 计入熔断。
    assert!(session.provider_attempt_outcomes().is_empty());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert!(state.finalizations[0].committed);
}

#[test]
fn deadline_before_first_event_records_no_provider_circuit_failure() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::HangingStream {
        account_id: "acct_first",
        items: Vec::new(),
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_millis(300)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("start execution");

    let error = block_on(session.next_event()).expect_err("deadline elapses before first event");

    assert!(matches!(error, EngineError::Deadline));
    assert!(session.provider_attempt_outcomes().is_empty());
    let state = store.state.lock().expect("store lock");
    assert_eq!(state.attempts.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
    assert!(!state.finalizations[0].committed);
}

#[test]
fn prepare_quota_reselection_uses_current_cause_across_providers() {
    use gateway_core::routing::RequestTuning;
    use std::collections::BTreeMap;
    for (kind, pinned, permitted) in [
        (ProviderErrorKind::AccountPoolQuotaExhausted, false, true),
        (ProviderErrorKind::AccountPoolQuotaExhausted, true, false),
        (ProviderErrorKind::AccountCapacityUnavailable, false, false),
        (ProviderErrorKind::NoEligibleAccount, false, false),
    ] {
        let operation = generate_operation();
        let openai = ProviderKind::new("openai").unwrap();
        let xai = ProviderKind::new("xai").unwrap();
        let first = ProviderAccountId::new("acct_first").unwrap();
        let second = ProviderAccountId::new("acct_second").unwrap();
        let directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([
            (
                first.clone(),
                RuntimeAccount::new(openai.clone(), BTreeSet::new()),
            ),
            (second, RuntimeAccount::new(xai.clone(), BTreeSet::new())),
        ])));
        let providers = vec![openai, xai];
        let models = providers
            .iter()
            .map(|provider| {
                ProviderModel::new(
                    provider.clone(),
                    UpstreamModelId::new("gpt-5").unwrap(),
                    ModelCapabilities::new(BTreeSet::from([operation.kind()]), Some(32_000))
                        .with_upstream_feature_validation(),
                )
            })
            .collect();
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).unwrap(),
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
            providers,
            models,
            Vec::new(),
        )
        .unwrap()
        .with_request_tuning(RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        })
        .with_account_directory(directory.clone());
        let plan = snapshot
            .plan(
                &PublicModelId::new("gpt-5").unwrap(),
                &operation,
                Arc::new(FrozenAccountScope::new(
                    directory,
                    ClientRoutingScope::all_accounts(),
                )),
                &RoutingContext::default(),
            )
            .unwrap();
        assert_eq!(plan.candidates().len(), 2);
        let original = Arc::new(ScriptedProvider::new(vec![
            Script::Stream {
                account_id: "acct_first",
                items: vec![Err(ProviderError::new(
                    ProviderErrorKind::Unavailable,
                    UpstreamSendState::NotSent,
                )
                .with_same_account_retry())],
            },
            Script::Error(ProviderError::new(kind, UpstreamSendState::NotSent)),
        ]));
        let alternate = Arc::new(ScriptedProvider {
            name: "xai",
            ..ScriptedProvider::new(vec![Script::Stream {
                account_id: "acct_second",
                items: complete_stream(None),
            }])
        });
        let mut registry = ProviderRegistry::builder();
        registry.register(original.clone()).unwrap();
        registry.register(alternate.clone()).unwrap();
        let store = Arc::new(FakeStore::default());
        let coordinator =
            AttemptCoordinator::new(GatewayEngine::new(store.clone(), registry.build()));
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            plan,
            pinned.then_some(first),
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let result = block_on(session.collect_uncommitted());
        assert_eq!(original.contexts.lock().unwrap().len(), 2);
        assert_eq!(
            result.is_ok(),
            permitted,
            "{kind:?}, pinned={pinned}: {result:?}"
        );
        assert_eq!(
            alternate.contexts.lock().unwrap().len(),
            usize::from(permitted)
        );
        let state = store.state.lock().unwrap();
        assert_eq!(state.attempts.len(), 1 + usize::from(permitted));
        let last = state.attempts.last().unwrap();
        assert_eq!(
            last.provider_kind.as_str(),
            if permitted { "xai" } else { "openai" }
        );
        assert_eq!(
            last.provider_account_ref.as_ref().unwrap().as_str(),
            if permitted {
                "acct_second"
            } else {
                "acct_first"
            }
        );
        if !permitted {
            assert!(
                matches!(result, Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::Unavailable)
            );
        }
    }
}

#[test]
fn quota_and_model_reselection_neither_spend_nor_reset_fault_switches() {
    let operation = generate_operation();
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 1,
            max_same_account_retries: 2,
            ..Default::default()
        },
    );
    let rejected = |kind| ProviderError::new(kind, UpstreamSendState::Sent).with_replay_safe();
    let failures = [
        ("acct_first", rejected(ProviderErrorKind::QuotaExhausted)),
        ("acct_second", rejected(ProviderErrorKind::RateLimited)),
        (
            "acct_other",
            rejected(ProviderErrorKind::Unsupported).with_account_model_unsupported(),
        ),
        ("acct_one", rejected(ProviderErrorKind::QuotaExhausted)),
        (
            "acct_two",
            rejected(ProviderErrorKind::RateLimited).with_status(429),
        ),
    ];
    let scripts = failures
        .into_iter()
        .map(|(account_id, error)| Script::Stream {
            account_id,
            items: vec![Err(error)],
        })
        .collect();
    let (coordinator, _, provider) = coordinator(scripts);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let trace = session.trace();
    assert!(matches!(block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::RateLimited && error.upstream_status() == Some(429)));
    let contexts = provider.contexts.lock().unwrap();
    assert_eq!(contexts.len(), 5);
    for (index, context) in contexts.iter().enumerate() {
        assert_eq!(context.excluded_accounts().len(), index);
    }
    let snapshot = trace.snapshot().unwrap();
    let decisions = snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["stage"] == "retry.decided")
        .map(|event| &event["data"])
        .collect::<Vec<_>>();
    assert_eq!(decisions.len(), 5);
    for (decision, (spent, reason)) in decisions.iter().zip([
        (0, Some("quota_exhausted")),
        (0, None),
        (1, Some("account_model_unsupported")),
        (1, Some("quota_exhausted")),
        (1, None),
    ]) {
        assert_eq!(decision["maxSameAccountRetries"], 2);
        assert_eq!(decision["accountRotations"], spent);
        assert_eq!(decision["accountRotationExempt"], reason.is_some());
        assert_eq!(decision["accountRotationExemption"], json!(reason));
    }
}

#[test]
fn quota_reselection_with_zero_switches_obeys_the_configured_total_routing_limit() {
    const ACCOUNTS: [&str; 33] = [
        "acct_00", "acct_01", "acct_02", "acct_03", "acct_04", "acct_05", "acct_06", "acct_07",
        "acct_08", "acct_09", "acct_10", "acct_11", "acct_12", "acct_13", "acct_14", "acct_15",
        "acct_16", "acct_17", "acct_18", "acct_19", "acct_20", "acct_21", "acct_22", "acct_23",
        "acct_24", "acct_25", "acct_26", "acct_27", "acct_28", "acct_29", "acct_30", "acct_31",
        "acct_32",
    ];
    for limit in [1, 3, 32] {
        let operation = generate_operation();
        let route_plan = plan_with_extra_accounts(
            &operation,
            AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
            gateway_core::routing::RequestTuning {
                max_account_switches: 0,
                max_request_attempts: limit,
                ..Default::default()
            },
            &ACCOUNTS,
        );
        let scripts = ACCOUNTS
            .into_iter()
            .map(|account_id| Script::Stream {
                account_id,
                items: vec![Err(ProviderError::new(
                    ProviderErrorKind::QuotaExhausted,
                    UpstreamSendState::Sent,
                )
                .with_status(429)
                .with_replay_safe())],
            })
            .collect();
        let (coordinator, store, provider) = coordinator(scripts);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        assert!(matches!(block_on(session.collect_uncommitted()),
        Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::QuotaExhausted && error.upstream_status() == Some(429)));
        assert_eq!(provider.contexts.lock().unwrap().len(), limit as usize);
        let state = store.state.lock().unwrap();
        assert_eq!(state.finalizations.len(), 1);
        assert_eq!(state.finalizations[0].attempt_count, limit);
    }
}

#[test]
fn account_switch_budget_preserves_last_upstream_response() {
    let operation = generate_operation();
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        },
    );
    let raw = Bytes::from_static(
        br#"{"error":{"code":"model_not_supported","message":"model unavailable"}}"#,
    );
    let failure = ProviderError::new(ProviderErrorKind::Unsupported, UpstreamSendState::Sent)
        .with_pre_delivery_retry()
        .with_status(400)
        .with_raw_upstream_error(RawUpstreamError::new("retained failure"))
        .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
            400,
            Some(b"application/json".to_vec()),
            raw.clone(),
        ));
    let (coordinator, store, provider) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: vec![Err(failure)],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let error = block_on(session.collect_uncommitted()).unwrap_err();
    let EngineError::Provider(error) = error else {
        panic!("expected retained provider error: {error:?}");
    };
    assert_eq!(
        error.client_visible_upstream_response().unwrap().body(),
        &raw
    );
    assert_eq!(error.upstream_status(), Some(400));
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].upstream_status_code, Some(400));
    assert_eq!(state.finalizations[0].attempt_count, 1);
    assert_eq!(
        state.finalizations[0].raw_upstream_error.as_deref(),
        Some("retained failure")
    );
}

#[test]
fn account_switch_budget_delivers_retained_atomic_failure_once() {
    let operation = generate_operation();
    let route_plan = plan_with_tuning(
        &operation,
        AccountSelectionPolicy::new(RotationStrategy::Smart, NonZeroU32::MIN, Duration::ZERO),
        gateway_core::routing::RequestTuning {
            max_account_switches: 0,
            ..Default::default()
        },
    );
    let (coordinator, store, provider) = coordinator(vec![Script::ObservedStream {
        account_id: "acct_first",
        items: vec![Err(atomic_response_failed(
            "resp_retained",
            "retained terminal error",
        ))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let delivery = block_on(session.next_event()).unwrap().unwrap();
    assert_eq!(
        delivery.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    let events = delivery.into_provider_events();
    let failures = events
        .iter()
        .filter_map(ProviderEvent::wire_event)
        .filter(|wire| wire.event_type() == Some("response.failed"))
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].data()["response"]["id"], "resp_retained");
    block_on(session.commit_downstream(Some(200))).unwrap();
    assert!(matches!(
        block_on(session.next_event()),
        Err(EngineError::Provider(_))
    ));
    assert!(session.is_finalized());
    assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].attempt_count, 1);
    assert_eq!(state.finalizations[0].upstream_status_code, Some(429));
}

#[test]
fn transport_keepalive_preserves_pre_output_recovery_and_first_business_commit() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![Err(transient_rejection())],
        },
        Script::Stream {
            account_id: "acct_first",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("session");
    let transport = session.response_commit();
    transport.record(Some(200));
    let first_commit = transport.committed_at();
    let event = block_on(session.next_event())
        .expect("recovery")
        .expect("event");
    assert_eq!(
        event.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    block_on(session.commit_downstream(Some(200))).expect("business commit");
    while block_on(session.next_event())
        .expect("remaining stream")
        .is_some()
    {}
    assert_eq!(transport.committed_at(), first_commit);
    assert_eq!(provider.contexts.lock().unwrap().len(), 2);
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
    assert_eq!(state.finalizations[0].client_status_code, Some(200));
    assert!(state.finalizations[0].committed);
}

#[test]
fn atomic_http_failure_uses_wire_only_after_downstream_data_or_keepalive() {
    for (prelude, keepalive) in [(false, false), (true, false), (false, true)] {
        let operation = generate_operation();
        let route_plan = plan(&operation);
        let detail = json!({"code":"invalid_value", "message":"Invalid input."});
        let wire = json!({"type":"error","status":400,"error":detail});
        let mut items = Vec::new();
        if prelude {
            items.push(Ok(ProviderEvent::canonical(GatewayEvent::Started(
                ResponseMeta::new("response-1", "gpt-5"),
            ))
            .with_replayable_prelude()));
        }
        items.push(Err(ProviderError::new(
            ProviderErrorKind::InvalidRequest,
            UpstreamSendState::Sent,
        )
        .with_status(400)
        .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
            400,
            Some(b"application/json".to_vec()),
            Bytes::from(json!({"error":detail}).to_string()),
        ))
        .with_atomic_client_events(vec![ProviderEvent::wire(
            ProtocolWireEvent::json("openai", Some("error".into()), wire.clone()).unwrap(),
        )])));
        let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_first",
            items,
        }]);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let transport = session.response_commit();
        if prelude {
            block_on(session.next_event()).unwrap().unwrap();
            block_on(session.commit_downstream(Some(200))).unwrap();
        }
        if keepalive {
            assert!(transport.record(Some(200)));
        }
        if prelude || keepalive {
            let batch = block_on(session.next_event()).unwrap().unwrap();
            let events = batch.into_provider_events();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].wire_event().unwrap().data(), &wire);
            if keepalive {
                block_on(session.commit_downstream(Some(200))).unwrap();
            }
        }
        let EngineError::Provider(error) = block_on(session.next_event()).unwrap_err() else {
            panic!("expected the upstream bad request");
        };
        assert_eq!(
            error.client_visible_upstream_response().unwrap().status(),
            400
        );
        assert!(session.is_finalized());
        assert_eq!(transport.record(Some(200)), prelude || keepalive);
        let state = store.state.lock().unwrap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.finalizations.len(), 1);
        assert_eq!(state.finalizations[0].committed, prelude || keepalive);
        assert_eq!(state.finalizations[0].upstream_status_code, Some(400));
    }
}

#[test]
fn transport_keepalive_records_late_failure_as_incomplete_http_200() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: vec![Err(ProviderError::new(
            ProviderErrorKind::Timeout,
            UpstreamSendState::Sent,
        )
        .with_status(504))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("session");
    session.response_commit().record(Some(200));
    block_on(session.next_event()).expect_err("upstream failure");
    block_on(session.record_client_status(504))
        .expect("late logical status cannot replace HTTP 200");
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Incomplete);
    assert_eq!(state.finalizations[0].client_status_code, Some(200));
    assert_eq!(state.finalizations[0].upstream_status_code, Some(504));
    assert!(state.finalizations[0].committed);
    assert!(state.recorded_statuses.is_empty());
}

#[test]
fn transport_keepalive_cancellation_retains_commit_without_inventing_a_send() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, provider) = coordinator(Vec::new());
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .expect("session");
    session.response_commit().record(Some(200));
    block_on(session.cancel_and_finalize()).expect("cancel");
    assert!(provider.contexts.lock().unwrap().is_empty());
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations.len(), 1);
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Cancelled);
    assert_eq!(state.finalizations[0].client_status_code, Some(200));
    assert_eq!(
        state.finalizations[0].send_state,
        UpstreamSendState::NotSent
    );
    assert!(state.finalizations[0].committed);
}

#[test]
fn transport_keepalive_cannot_change_an_already_finalized_failure_to_http_200() {
    let operation = generate_operation();
    let route_plan = plan(&operation);
    let (coordinator, store, _) = coordinator(vec![Script::Stream {
        account_id: "acct_first",
        items: vec![Err(ProviderError::new(
            ProviderErrorKind::Timeout,
            UpstreamSendState::Sent,
        )
        .with_status(504))],
    }]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        route_plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    let transport = session.response_commit();
    block_on(session.next_event()).expect_err("original failure");
    assert!(!transport.record(Some(200)));
    assert!(transport.committed_at().is_none());
    block_on(session.record_client_status(504)).unwrap();
    let state = store.state.lock().unwrap();
    assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Failed);
    assert!(!state.finalizations[0].committed);
    assert_eq!(state.recorded_statuses, vec![504]);
}

struct ChatTranslator(gateway_protocol::chat_completions::responses::ChatStreamEncoder);
impl gateway_core::engine::provider::NativeResponseTranslator for ChatTranslator {
    fn source_protocol(&self) -> &str {
        "openai"
    }
    fn target_protocol(&self) -> &str {
        "chat_completions"
    }
    fn translate(
        &mut self,
        event: &ProtocolWireEvent,
    ) -> Result<Vec<ProtocolWireEvent>, ProviderError> {
        let protocol_error =
            || ProviderError::new(ProviderErrorKind::Protocol, UpstreamSendState::Sent);
        self.0
            .push_event(event.event_type(), event.data())
            .map_err(|_| protocol_error())?
            .into_iter()
            .map(|value| {
                ProtocolWireEvent::json(
                    "chat_completions",
                    value["type"].as_str().map(str::to_owned),
                    value,
                )
                .map_err(|_| protocol_error())
            })
            .collect()
    }
}

#[test]
fn native_translation_failure_after_commit_releases_lease_without_replay() {
    block_on(async {
        let body = json!({"model":"gpt-5","max_tokens":128,"messages":[{"role":"user","content":"hello"}]});
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("chat_completions", body.as_object().unwrap().clone())
                .unwrap(),
        ));
        let route_plan = plan(&operation);
        let wire = |kind: &str| {
            ProtocolWireEvent::json("openai", Some(kind.to_owned()), json!({"type":kind,"response":{"id":"resp_one","model":"gpt-5","status":"in_progress","output":[]}})).unwrap()
        };
        let (coordinator, _, provider) = coordinator(vec![Script::TranslatedStream {
            items: vec![
                Ok(ProviderEvent::canonical_with_wire(
                    vec![GatewayEvent::Started(ResponseMeta::new(
                        "resp_one", "gpt-5",
                    ))],
                    wire("response.created"),
                )),
                // The native translator requires an item in this event.
                Ok(ProviderEvent::wire(wire("response.output_item.added"))),
            ],
        }]);
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                operation,
                route_plan,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let first = session.next_event().await.unwrap().unwrap();
        assert_eq!(
            first.commit_requirement(),
            CommitRequirement::CommitBeforeDelivery
        );
        session.commit_downstream(Some(200)).await.unwrap();
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 0);
        assert!(matches!(
            session.next_event().await.unwrap_err(),
            EngineError::Provider(error)
                if error.kind() == ProviderErrorKind::Protocol
                    && error.send_state() == UpstreamSendState::Sent
        ));
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    });
}

#[test]
fn translated_chat_preserves_source_usage_when_observation_writes_fail() {
    for failure in [
        None,
        Some(StoreWriteFailure::Commit),
        Some(StoreWriteFailure::Finalize),
    ] {
        let store = Arc::new(failure.map_or_else(FakeStore::default, FakeStore::failing));
        let body = json!({"model":"gpt-5","max_tokens":128,"messages":[{"role":"user","content":"hello"}]});
        let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object("chat_completions", body.as_object().unwrap().clone())
                .unwrap(),
        ));
        let route_plan = plan(&operation);
        let meta = ResponseMeta::new("resp_translated", "gpt-5");
        let source = json!({"type":"response.completed","response":{"id":"resp_translated","model":"gpt-5","status":"completed","output":[{"type":"message","id":"msg_one","role":"assistant","content":[{"type":"output_text","text":"hello"}]}],"usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}}});
        let event = ProviderEvent::canonical_with_wire(
            vec![
                GatewayEvent::Started(meta.clone()),
                GatewayEvent::Usage(Usage {
                    input_tokens: Some(10),
                    output_tokens: Some(3),
                    total_tokens: Some(13),
                    ..Usage::new()
                }),
                GatewayEvent::Completed(meta),
            ],
            ProtocolWireEvent::json("openai", Some("response.completed".into()), source).unwrap(),
        );
        let (coordinator, _, provider) = coordinator_with_store(
            vec![Script::TranslatedStream {
                items: vec![Ok(event)],
            }],
            store.clone(),
        );
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let events = block_on(session.collect_uncommitted()).unwrap();
        assert!(
            events.len() > 1,
            "one source terminal expands before finalization"
        );
        assert_eq!(
            events
                .iter()
                .filter_map(ProviderEvent::wire_event)
                .filter(|wire| wire
                    .data()
                    .pointer("/choices/0/finish_reason")
                    .and_then(Value::as_str)
                    == Some("stop"))
                .count(),
            1
        );
        assert_eq!(
            events
                .last()
                .unwrap()
                .canonical_facts()
                .iter()
                .filter(|fact| matches!(fact, GatewayEvent::Completed(_)))
                .count(),
            1
        );
        let result = block_on(session.commit_downstream(Some(200)));
        result.expect("observation persistence does not block delivery");
        assert!(session.is_finalized());
        if failure.is_none() {
            let state = store.state.lock().unwrap();
            assert_eq!(state.finalizations.len(), 1);
            assert_eq!(state.finalizations[0].total_tokens, Some(13));
            assert_eq!(state.finalizations[0].outcome, ExecutionOutcome::Succeeded);
        }
        drop(session);
        assert_eq!(provider.released_leases.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn no_more_retry_skips_same_account_wait_even_when_retry_after_is_short() {
    let advised = Duration::from_secs(30);
    for (rejection, rotates) in [
        (
            transient_rejection()
                .with_same_account_retry_blocked()
                .with_retry_after(advised),
            true,
        ),
        (
            transient_rejection()
                .with_transient_retry_policy(
                    Duration::ZERO,
                    Duration::ZERO,
                    Duration::ZERO,
                    gateway_core::error::TransientRetryPolicy::RetryThenReturnError,
                )
                .with_same_account_retry_blocked()
                .with_retry_after(advised),
            false,
        ),
    ] {
        let operation = generate_operation();
        let route_plan = retry_after_plan(&operation, 240);
        let mut scripts = vec![Script::Stream {
            account_id: "acct_first",
            items: vec![Err(rejection)],
        }];
        if rotates {
            scripts.push(Script::Stream {
                account_id: "acct_second",
                items: complete_stream(None),
            });
        }
        let (coordinator, _, provider) = coordinator(scripts);
        let mut session = block_on(coordinator.start(
            model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
            operation,
            route_plan,
            None,
            None,
            CancellationToken::new(),
        ))
        .unwrap();
        let trace = session.trace().clone();
        let mut collection = Box::pin(session.collect_uncommitted());
        let polled = block_on(async { futures::poll!(&mut collection) });
        let trace = trace.snapshot().unwrap();
        let retry = trace["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["stage"] == "retry.decided")
            .unwrap();
        assert_eq!(retry["data"]["sameAccountRetryBlocked"], true);
        assert_eq!(retry["data"]["transientRetry"], false);
        assert_eq!(retry["data"]["retryAfterExceeded"], false);
        if rotates {
            assert!(matches!(polled, std::task::Poll::Ready(Ok(_))));
            drop(collection);
            let contexts = provider.contexts.lock().unwrap();
            assert_eq!(contexts.len(), 2);
            assert_eq!(contexts[1].required_account(), None);
            assert!(
                contexts[1]
                    .excluded_accounts()
                    .contains(&ProviderAccountId::new("acct_first").unwrap())
            );
        } else {
            assert!(matches!(
                polled,
                std::task::Poll::Ready(Err(EngineError::Provider(error)))
                    if error.retry_after() == Some(advised)
            ));
            assert_eq!(provider.contexts.lock().unwrap().len(), 1);
        }
    }
}

#[test]
fn prompt_rules_reach_each_coordinator_retry_without_mutating_the_source_operation() {
    use futures::future::BoxFuture;
    use gateway_core::routing::snapshot::{
        RuntimeSnapshotCompiler, SnapshotFacts, SnapshotProviderAccountFacts,
        SnapshotSettingsFacts, SnapshotStoreError, SnapshotStorePort,
    };
    use std::collections::BTreeMap;

    struct Facts(SnapshotFacts);
    impl SnapshotStorePort for Facts {
        fn load_snapshot_facts(&self) -> BoxFuture<'_, Result<SnapshotFacts, SnapshotStoreError>> {
            Box::pin(async { Ok(self.0.clone()) })
        }
        fn current_config_revision(
            &self,
        ) -> BoxFuture<'_, Result<ConfigRevision, SnapshotStoreError>> {
            Box::pin(async { Ok(self.0.config_revision()) })
        }
    }
    struct Catalog;
    impl gateway_core::routing::ProviderCatalogPort for Catalog {
        fn catalog_generations(&self) -> BTreeMap<ProviderKind, ProviderCatalogGeneration> {
            [(
                ProviderKind::new("openai").unwrap(),
                ProviderCatalogGeneration::default(),
            )]
            .into()
        }
        fn query_model_capabilities(
            &self,
            _: &ProviderKind,
        ) -> BoxFuture<
            '_,
            Result<
                Vec<ProviderModelCapabilities>,
                gateway_core::routing::ProviderCatalogUnavailable,
            >,
        > {
            Box::pin(async {
                Ok(vec![ProviderModelCapabilities::new(
                    UpstreamModelId::new("gpt-5").unwrap(),
                    ModelCapabilities::new(
                        [gateway_core::operation::OperationKind::Generate].into(),
                        None,
                    ),
                )])
            })
        }
    }
    let rules = serde_json::from_value(json!([
        {"name":"Other provider","providers":["xai"],"matchMode":"prefix","pattern":"Old","replacement":"Wrong"},
        {"name":"Codex","providers":["openai"],"matchMode":"prefix","pattern":"Old","replacement":"Old updated"}
    ])).unwrap();
    let revision = ConfigRevision::new(1).unwrap();
    let facts = SnapshotFacts::new(
        revision,
        revision,
        SnapshotSettingsFacts::new(2, 0, "smart", BTreeMap::new(), None, None)
            .with_prompt_rewrite_rules(rules),
        vec![],
        vec![],
        ["acct_first", "acct_second"]
            .into_iter()
            .map(|id| {
                SnapshotProviderAccountFacts::new(ProviderAccountId::new(id).unwrap(), "openai")
            })
            .collect(),
        vec![],
    );
    let snapshot =
        block_on(RuntimeSnapshotCompiler::new(Arc::new(Facts(facts)), Arc::new(Catalog)).compile())
            .unwrap();
    let body = json!({"model":"gpt-5","instructions":"Old rule","input":"Keep user"});
    let operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().unwrap().clone()).unwrap(),
    ));
    let plan = snapshot
        .plan(
            &PublicModelId::new("gpt-5").unwrap(),
            &operation,
            snapshot.all_account_scope(),
            &Default::default(),
        )
        .unwrap();
    let (coordinator, _, provider) = coordinator(vec![
        Script::Stream {
            account_id: "acct_first",
            items: vec![
                Ok(GatewayEvent::Started(ResponseMeta::new(
                    "discarded",
                    "gpt-5",
                ))),
                Err(
                    ProviderError::new(ProviderErrorKind::Unauthorized, UpstreamSendState::Sent)
                        .with_replay_safe(),
                ),
            ],
        },
        Script::Stream {
            account_id: "acct_second",
            items: complete_stream(None),
        },
    ]);
    let mut session = block_on(coordinator.start(
        model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
        operation,
        plan,
        None,
        None,
        CancellationToken::new(),
    ))
    .unwrap();
    block_on(session.collect_uncommitted()).unwrap();
    block_on(session.commit_downstream(Some(200))).unwrap();
    let contexts = provider.contexts.lock().unwrap();
    let operations = provider.operations.lock().unwrap();
    assert_eq!(contexts.len(), 2);
    for (context, operation) in contexts.iter().zip(operations.iter()) {
        let Operation::Generate(source) = operation else {
            panic!("expected generation")
        };
        assert_eq!(source.protocol_payload().body(), body.as_object().unwrap());
        let mut outbound = operation.clone();
        context.rewrite_generation_prompt(&mut outbound);
        let Operation::Generate(outbound) = outbound else {
            panic!("expected generation")
        };
        assert_eq!(
            outbound.protocol_payload().body()["instructions"],
            "Old updated rule"
        );
        assert_eq!(outbound.protocol_payload().body()["input"], "Keep user");
    }
}

#[test]
fn rejected_canonical_event_does_not_contribute_metering() {
    block_on(async {
        let operation = generate_operation();
        let meta = ResponseMeta::new("duplicate", "gpt-5");
        let event = ProviderEvent::canonical(GatewayEvent::Started(meta.clone()))
            .with_fact(GatewayEvent::CalculatedCost(
                CalculatedCost::from_usd_ticks(25).unwrap(),
            ))
            .with_fact(GatewayEvent::Started(meta));
        let (coordinator, store, _) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_first",
            items: vec![Ok(event)],
        }]);
        let route = plan(&operation);
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                operation,
                route,
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(
            session.next_event().await,
            Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::Protocol
        ));
        assert_eq!(session.budget_charge().amount_usd.scaled(), 0);
        assert_eq!(
            store.state.lock().unwrap().finalizations[0].cost_ticks,
            None
        );
    });
}

#[test]
fn cancelling_the_first_send_write_keeps_the_entire_validated_event() {
    block_on(async {
        let (release, gate) = oneshot::channel();
        let operation = generate_operation();
        let meta = ResponseMeta::new("charged", "gpt-5");
        let event = ProviderEvent::canonical(GatewayEvent::Started(meta.clone()))
            .with_fact(GatewayEvent::Usage(Usage {
                total_tokens: Some(7),
                ..Usage::new()
            }))
            .with_fact(GatewayEvent::CalculatedCost(
                CalculatedCost::from_usd_ticks(25).unwrap(),
            ))
            .with_fact(GatewayEvent::Completed(meta));
        let (coordinator, store, provider) = coordinator(vec![Script::ObservedStream {
            account_id: "acct_first",
            items: vec![Ok(event)],
        }]);
        let mut session = coordinator
            .start(
                model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                operation.clone(),
                plan(&operation),
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        *store.send_state_gate.lock().unwrap() = Some(gate);
        let mut next = Box::pin(session.next_event());
        assert!(futures::poll!(next.as_mut()).is_pending());
        drop(next);
        session.cancel_and_finalize().await.unwrap();
        assert!(release.is_canceled());
        assert_eq!(session.budget_charge().amount_usd.scaled(), 25);
        let state = store.state.lock().unwrap();
        assert_eq!(state.finalizations.len(), 1);
        let result = &state.finalizations[0];
        assert_eq!(result.outcome, ExecutionOutcome::Cancelled);
        assert_eq!(result.send_state, UpstreamSendState::Sent);
        assert_eq!(result.total_tokens, Some(7));
        assert_eq!(result.cost_ticks, Some(25));
        assert!(!result.committed);
        assert_eq!(provider.contexts.lock().unwrap().len(), 1);
    });
}

#[test]
fn cancelling_during_protection_feedback_keeps_validated_terminal_metering_once() {
    use super::account_protection::{Feedback, policy};
    use gateway_core::account::CredentialRevision;

    block_on(async {
        for (stalled, expected, source) in [
            (false, ExecutionOutcome::Succeeded, CostSource::Calculated),
            (
                true,
                ExecutionOutcome::Succeeded,
                CostSource::ProviderReported,
            ),
            (true, ExecutionOutcome::Cancelled, CostSource::Calculated),
            (
                true,
                ExecutionOutcome::Incomplete,
                CostSource::ProviderReported,
            ),
        ] {
            let feedback = Arc::new(if stalled {
                Feedback::stalled()
            } else {
                Feedback::default()
            });
            let metadata = ProviderCallMetadata::new(
                ProviderKind::new("openai").unwrap(),
                UpstreamModelId::new("gpt-5").unwrap(),
                ProviderAccountId::new("acct_first").unwrap(),
                UpstreamTransport::new("http_sse").unwrap(),
            )
            .with_credential_revision(CredentialRevision::new(1).unwrap());
            let meta = ResponseMeta::new("charged", "gpt-5");
            let mut facts = vec![GatewayEvent::Usage(Usage {
                total_tokens: Some(7),
                ..Usage::new()
            })];
            let ticks = if source == CostSource::ProviderReported {
                facts.push(GatewayEvent::ProviderCost(
                    ProviderReportedCost::from_usd_ticks(40).unwrap(),
                ));
                40
            } else {
                25
            };
            facts.push(GatewayEvent::CalculatedCost(
                CalculatedCost::from_usd_ticks(25).unwrap(),
            ));
            facts.push(GatewayEvent::Completed(meta.clone()));
            let completed = ProviderEvent::canonical_with_wire(
                facts,
                ProtocolWireEvent::json("openai", Some("response.completed".into()), json!({}))
                    .unwrap(),
            );
            let events = futures::stream::iter([
                Ok(ProviderEvent::canonical(GatewayEvent::Started(meta))),
                Ok(completed),
            ]);
            let stream = ProviderStream::new(metadata, events, ())
                .with_account_error_protection(feedback.clone(), Arc::new(policy().compile()), 1)
                .await;
            let (coordinator, store, provider) =
                coordinator(vec![Script::Prepared(Box::new(stream))]);
            let operation = generate_operation();
            let mut session = coordinator
                .start(
                    model_request(&operation, SystemTime::now() + Duration::from_secs(30)),
                    operation.clone(),
                    plan(&operation),
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(session.next_event().await.unwrap().is_some());
            session.commit_downstream(Some(200)).await.unwrap();
            if expected == ExecutionOutcome::Succeeded {
                assert!(session.next_event().await.unwrap().is_some());
                assert!(session.next_event().await.unwrap().is_none());
            } else {
                let mut next = Box::pin(session.next_event());
                assert!(futures::poll!(next.as_mut()).is_pending());
                assert_eq!(feedback.successes.load(Ordering::SeqCst), 1);
                drop(next);
                if expected == ExecutionOutcome::Incomplete {
                    session
                        .fail_delivery(GatewayError::new(
                            GatewayErrorKind::Internal,
                            "downstream delivery failed",
                        ))
                        .await
                        .unwrap();
                } else {
                    session.cancel_and_finalize().await.unwrap();
                }
            }
            session.cancel_and_finalize().await.unwrap();
            assert_eq!(session.budget_charge().amount_usd.scaled(), ticks);
            let state = store.state.lock().unwrap();
            assert_eq!(state.finalizations.len(), 1);
            let result = &state.finalizations[0];
            assert_eq!(result.outcome, expected);
            assert_eq!(result.send_state, UpstreamSendState::Sent);
            assert_eq!(result.total_tokens, Some(7));
            assert_eq!(result.cost_source, source);
            assert_eq!(result.cost_ticks, Some(ticks));
            assert_eq!(provider.contexts.lock().unwrap().len(), 1);
            assert_eq!(feedback.successes.load(Ordering::SeqCst), 1);
        }
    });
}
