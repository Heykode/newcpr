use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use gateway_core::engine::KeyLimitRejection;
use gateway_core::engine::admission::KeyLimit;
use gateway_core::engine::budget::{ClientBudgetCharge, ClientBudgetError, ClientBudgetPort};
use gateway_core::error::GatewayError;

#[derive(Default)]
struct RecordingCaptures(AtomicUsize);

impl gateway_core::diagnostics::request_capture::RequestCaptureFactory for RecordingCaptures {
    fn start(
        &self,
        _: &str,
        _: &str,
        _: &[&str],
    ) -> Option<Arc<dyn gateway_core::diagnostics::request_capture::RequestCaptureObserver>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
}

#[test]
fn ordinary_requests_cannot_opt_out_of_capture_using_quality_metadata() {
    let captures = Arc::new(RecordingCaptures::default());
    let service =
        queue_service(Arc::new(QueueAdmissions::default()), 1).with_captures(captures.clone());
    let mut request = request(&service, ClientTransport::HttpJson);
    request.operation = Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object(
            "openai",
            serde_json::json!({
                "model": "gpt-start", "input": "fixture",
                "request_kind": "account_quality_check", "quality_check": true,
                "client_metadata": {
                    "x-codex-turn-metadata": "{\"request_kind\":\"account_quality_check\"}"
                }
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap(),
    ));
    let started = block_on(service.start(request)).unwrap();
    assert_eq!(captures.0.load(Ordering::SeqCst), 1);
    drop(started);
}

#[derive(Default)]
struct Admissions {
    active: Arc<AtomicBool>,
    limits: Mutex<Vec<RateLimits>>,
    release_gate: Mutex<Option<oneshot::Receiver<()>>>,
    releases: AtomicUsize,
}

impl ClientAdmissionPort for Admissions {
    fn admit(
        &self,
        request: ClientAdmissionRequest,
    ) -> BoxFuture<'_, Result<ClientAdmissionDecision, ClientAdmissionError>> {
        Box::pin(async move {
            self.limits.lock().unwrap().push(request.limits);
            assert!(!self.active.swap(true, Ordering::SeqCst));
            Ok(ClientAdmissionDecision::Granted)
        })
    }
    fn release<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<bool, ClientAdmissionError>> {
        Box::pin(async {
            self.releases.fetch_add(1, Ordering::SeqCst);
            let gate = self.release_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.await.expect("release gate");
            }
            Ok(self.active.swap(false, Ordering::SeqCst))
        })
    }
    fn restore(
        &self,
        _: ClientAdmissionRecovery,
    ) -> BoxFuture<'_, Result<ClientAdmissionRestoreResult, ClientAdmissionError>> {
        Box::pin(async { Ok(ClientAdmissionRestoreResult::default()) })
    }
}

#[derive(Default)]
struct Budget {
    reject: bool,
    stall_admission: bool,
    active: Arc<AtomicBool>,
    charges: Mutex<Vec<ClientBudgetCharge>>,
    settlement_gate: Mutex<Option<oneshot::Receiver<()>>>,
    settlements: AtomicUsize,
    fail_settlement: bool,
}

impl ClientBudgetPort for Budget {
    fn admit(&self, _: ClientApiKeyId) -> BoxFuture<'_, Result<(), GatewayError>> {
        Box::pin(async {
            if self.stall_admission {
                futures::future::pending::<()>().await;
            }
            assert!(self.active.load(Ordering::SeqCst));
            if self.reject {
                Err(
                    GatewayError::new(GatewayErrorKind::RateLimited, "budget exhausted")
                        .with_client_code("key_daily_budget_exceeded"),
                )
            } else {
                Ok(())
            }
        })
    }
    fn settle(&self, charge: ClientBudgetCharge) -> BoxFuture<'_, Result<(), ClientBudgetError>> {
        Box::pin(async move {
            self.settlements.fetch_add(1, Ordering::SeqCst);
            assert!(
                self.active.load(Ordering::SeqCst),
                "settle before releasing the concurrent request slot"
            );
            let gate = self.settlement_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.await.expect("settlement gate");
            }
            assert!(self.active.load(Ordering::SeqCst));
            self.charges.lock().unwrap().push(charge);
            if self.fail_settlement {
                Err(ClientBudgetError(None))
            } else {
                Ok(())
            }
        })
    }
}

fn service(admissions: Arc<Admissions>, budget: Arc<Budget>) -> DefaultExecutionService {
    DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        admissions,
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    )
    .with_budget(budget)
}

#[derive(Default)]
struct QueueAdmissions {
    waiting: gateway_core::concurrency::ConcurrencyWaitQueue<ClientApiKeyId>,
    busy: AtomicBool,
    acquired: AtomicBool,
    rate_limited: AtomicBool,
    delay_granted_reply: AtomicBool,
    attempts: AtomicUsize,
    grants: AtomicUsize,
}

impl QueueAdmissions {
    fn remove(&self, key: &ClientApiKeyId) -> bool {
        let removed = self.acquired.swap(false, Ordering::SeqCst);
        if removed {
            self.waiting.notify_capacity_available(key);
        }
        removed
    }
}

impl ClientAdmissionPort for QueueAdmissions {
    fn admission_wait_queue(
        &self,
    ) -> gateway_core::concurrency::ConcurrencyWaitQueue<ClientApiKeyId> {
        self.waiting.clone()
    }

    fn admit(
        &self,
        request: ClientAdmissionRequest,
    ) -> BoxFuture<'_, Result<ClientAdmissionDecision, ClientAdmissionError>> {
        Box::pin(async move {
            use gateway_core::engine::admission::ClientAdmissionRejection;
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.rate_limited.load(Ordering::SeqCst) {
                return Ok(ClientAdmissionDecision::Rejected(
                    ClientAdmissionRejection::RateLimited,
                ));
            }
            if self.busy.load(Ordering::SeqCst)
                || self.acquired.load(Ordering::SeqCst)
                || !request.allow_concurrency_acquire
            {
                return Ok(ClientAdmissionDecision::Rejected(
                    ClientAdmissionRejection::ConcurrencyLimited,
                ));
            }
            assert!(!self.acquired.swap(true, Ordering::SeqCst));
            self.grants.fetch_add(1, Ordering::SeqCst);
            if self.delay_granted_reply.load(Ordering::SeqCst) {
                futures::future::pending::<()>().await;
            }
            Ok(ClientAdmissionDecision::Granted)
        })
    }
    fn release<'a>(
        &'a self,
        key: &'a ClientApiKeyId,
        _: &'a ModelRequestId,
    ) -> BoxFuture<'a, Result<bool, ClientAdmissionError>> {
        Box::pin(async move { Ok(self.remove(key)) })
    }
    fn abandon(&self, key: &ClientApiKeyId, _: &ModelRequestId) {
        self.remove(key);
    }
    fn restore(
        &self,
        _: ClientAdmissionRecovery,
    ) -> BoxFuture<'_, Result<ClientAdmissionRestoreResult, ClientAdmissionError>> {
        Box::pin(async { Ok(ClientAdmissionRestoreResult::default()) })
    }
}

fn queue_service(admissions: Arc<QueueAdmissions>, max_waiting: u32) -> DefaultExecutionService {
    queue_service_with_snapshots(admissions, max_waiting).0
}

fn queue_service_with_snapshots(
    admissions: Arc<QueueAdmissions>,
    max_waiting: u32,
) -> (DefaultExecutionService, RuntimeSnapshotHandle) {
    queue_service_with_store(admissions, max_waiting, Arc::default())
}

fn queue_service_with_store(
    admissions: Arc<QueueAdmissions>,
    max_waiting: u32,
    store: Arc<TrackingExecutionStore>,
) -> (DefaultExecutionService, RuntimeSnapshotHandle) {
    let snapshots = RuntimeSnapshotHandle::new(
        start_snapshot_with_policy(
            1,
            true,
            RateLimits {
                max_concurrency: 1,
                ..RateLimits::unlimited()
            },
        )
        .with_request_tuning(gateway_core::routing::RequestTuning {
            max_waiting_per_key: max_waiting,
            key_concurrency_wait_timeout_seconds: 1,
            ..Default::default()
        }),
    );
    let service = DefaultExecutionService::new(
        snapshots.clone(),
        store,
        ProviderRegistry::default(),
        admissions,
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    (service, snapshots)
}

#[test]
fn session_protection_freezes_at_execution_and_refreshes_on_the_next_request() {
    use gateway_core::account::SessionErrorProtection;
    use gateway_core::engine::session_protection::{
        SessionFailureLimits, SessionProtectionKey, SessionProtectionState, SessionProtectionStore,
    };

    struct FrozenSessions {
        revisions: Mutex<Vec<u64>>,
        first_read: Mutex<Option<oneshot::Receiver<()>>>,
    }

    impl SessionProtectionStore for FrozenSessions {
        fn load<'a>(
            &'a self,
            key: &'a SessionProtectionKey,
        ) -> BoxFuture<'a, Result<SessionProtectionState, StoreError>> {
            let gate = self.first_read.lock().unwrap().take();
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.await.unwrap();
                }
                self.revisions.lock().unwrap().push(key.revision);
                Ok(SessionProtectionState::Frozen(Duration::from_secs(5)))
            })
        }

        fn failure<'a>(
            &'a self,
            _: &'a SessionProtectionKey,
            _: uuid::Uuid,
            _: SessionFailureLimits,
        ) -> BoxFuture<'a, Result<bool, StoreError>> {
            panic!("a frozen session must not reach the provider")
        }

        fn success<'a>(
            &'a self,
            _: &'a SessionProtectionKey,
            _: uuid::Uuid,
        ) -> BoxFuture<'a, Result<(), StoreError>> {
            panic!("a frozen session must not be cleared")
        }
    }

    let (release, gate) = oneshot::channel();
    let sessions = Arc::new(FrozenSessions {
        revisions: Mutex::default(),
        first_read: Mutex::new(Some(gate)),
    });
    let (service, snapshots) = queue_service_with_snapshots(Arc::default(), 1);
    let service = service.with_session_protection(sessions.clone());
    let publish = |revision, version| {
        snapshots.publish(
            start_snapshot_with_policy(revision, true, RateLimits::unlimited())
                .with_session_error_protection(
                    SessionErrorProtection {
                        enabled: true,
                        ..Default::default()
                    },
                    version,
                ),
        );
    };
    let authenticated = || {
        let mut start = request(&service, ClientTransport::HttpJson);
        let Operation::Generate(generate) = start.operation else {
            unreachable!()
        };
        start.operation =
            Operation::Generate(generate.with_client_session_id(Some("session-test".into())));
        start
    };
    block_on(async {
        publish(2, 17);
        let mut first = service.start(authenticated());
        assert!(futures::poll!(first.as_mut()).is_pending());
        let next = authenticated();
        publish(3, 18);
        let error = service
            .start(next)
            .await
            .err()
            .expect("new session rejected");
        assert_eq!(error.client_error_code(), Some("session_frozen"));
        release.send(()).unwrap();
        let error = first.await.err().expect("in-flight session rejected");
        assert_eq!(error.client_error_code(), Some("session_frozen"));
    });
    assert_eq!(*sessions.revisions.lock().unwrap(), [18, 17]);
}

#[test]
fn key_queue_rejects_a_stale_policy_before_grant_and_rechecks_new_requests() {
    block_on(async {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.busy.store(true, Ordering::SeqCst);
        let (service, snapshots) = queue_service_with_snapshots(admissions.clone(), 2);
        let mut pending = service.start(request(&service, ClientTransport::HttpJson));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        snapshots.publish(start_snapshot_with_policy(
            2,
            false,
            RateLimits::unlimited(),
        ));
        admissions.busy.store(false, Ordering::SeqCst);
        assert!(
            matches!(pending.await, Err(e) if e.kind() == GatewayErrorKind::RuntimeConfigurationUnavailable)
        );
        assert!(matches!(
            service.authenticate("sk_start_test"),
            Err(ClientAuthenticationError::InvalidKey)
        ));
        assert_eq!(admissions.grants.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn key_queue_keeps_access_when_only_unrelated_settings_change() {
    block_on(async {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.busy.store(true, Ordering::SeqCst);
        let (service, snapshots) = queue_service_with_snapshots(admissions.clone(), 2);
        let mut pending = service.start(request(&service, ClientTransport::WebSocket));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        snapshots.publish(start_snapshot_with_policy(
            2,
            true,
            RateLimits {
                max_concurrency: 1,
                ..RateLimits::unlimited()
            },
        ));
        admissions.busy.store(false, Ordering::SeqCst);
        let started = pending.await.expect("unchanged policy");
        assert_eq!(admissions.grants.load(Ordering::SeqCst), 1);
        started.session.detach_finalize().await;
    });
}

#[test]
fn key_queue_rechecks_only_the_bound_groups_and_their_accounts() {
    use gateway_core::account::GroupPermissions;
    use gateway_core::account::duty::DailyShift;
    use gateway_core::routing::{AccountGroupId, RoutingGroupSnapshot};

    let snapshot = |revision, change: &str| {
        let group = AccountGroupId::new("grp_11111111111111111111111111111111").unwrap();
        let other = AccountGroupId::new("grp_22222222222222222222222222222222").unwrap();
        let provider = ProviderKind::new("openai").unwrap();
        let membership = if change == "removed" { &other } else { &group };
        let mut directory = RuntimeAccountDirectory::new(
            [(
                ProviderAccountId::new("acct_start").unwrap(),
                RuntimeAccount::new(provider.clone(), [membership.clone()].into()),
            )]
            .into(),
        );
        if matches!(change, "other" | "bound" | "swap_before" | "swap_after") {
            let id = if matches!(change, "other" | "swap_before") {
                other.clone()
            } else {
                group.clone()
            };
            directory = directory.with_group_permissions(
                [(
                    id,
                    GroupPermissions {
                        transcription: false,
                        ..Default::default()
                    },
                )]
                .into(),
            );
        }
        if matches!(change, "bound_shift" | "other_shift") {
            let id = if change == "bound_shift" {
                &group
            } else {
                &other
            };
            directory.schedules.groups.insert(
                id.to_string(),
                vec![DailyShift {
                    id: "shift".into(),
                    start: 60,
                    end: 120,
                }],
            );
        }
        let mut groups = vec![RoutingGroupSnapshot::new(group.clone(), "A".into())];
        if matches!(change, "swap_before" | "swap_after") {
            groups.push(RoutingGroupSnapshot::new(other, "B".into()));
        }
        let enabled = groups.iter().map(|g| g.id().clone()).collect();
        let binding = ClientRoutingScope::restricted(groups, enabled, [provider].into()).unwrap();
        let directory = Arc::new(directory);
        start_snapshot_with_scope(
            revision,
            true,
            RateLimits {
                max_concurrency: 1,
                ..RateLimits::unlimited()
            },
            Arc::new(FrozenAccountScope::new(directory.clone(), binding)),
        )
        .with_account_directory(directory)
        .with_request_tuning(gateway_core::routing::RequestTuning {
            max_waiting_per_key: 2,
            key_concurrency_wait_timeout_seconds: 1,
            ..Default::default()
        })
    };
    for (before, change, allowed) in [
        ("original", "bound", false),
        ("original", "removed", false),
        ("original", "bound_shift", false),
        ("swap_before", "swap_after", false),
        ("original", "other", true),
        ("original", "other_shift", true),
    ] {
        block_on(async {
            let admissions = Arc::new(QueueAdmissions::default());
            admissions.busy.store(true, Ordering::SeqCst);
            let (service, snapshots) = queue_service_with_snapshots(admissions.clone(), 2);
            snapshots.publish(snapshot(2, before));
            let mut pending = service.start(request(&service, ClientTransport::HttpJson));
            assert!(futures::poll!(pending.as_mut()).is_pending());
            snapshots.publish(snapshot(3, change));
            admissions.busy.store(false, Ordering::SeqCst);
            let result = pending.await;
            if allowed {
                result
                    .expect("unrelated group changed")
                    .session
                    .detach_finalize()
                    .await;
            } else {
                assert!(
                    matches!(result, Err(e) if e.kind() == GatewayErrorKind::RuntimeConfigurationUnavailable)
                );
                assert_eq!(admissions.grants.load(Ordering::SeqCst), 0);
            }
        });
    }
}

#[test]
fn key_queue_admits_after_capacity_returns_for_all_client_transports() {
    for transport in [
        ClientTransport::HttpJson,
        ClientTransport::HttpSse,
        ClientTransport::WebSocket,
    ] {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.busy.store(true, Ordering::SeqCst);
        let service = queue_service(admissions.clone(), 2);
        futures::executor::block_on(async {
            let start = service.start(request(&service, transport));
            let free = async {
                futures_timer::Delay::new(Duration::from_millis(30)).await;
                admissions.busy.store(false, Ordering::SeqCst);
            };
            let (started, ()) = futures::join!(start, free);
            let started = started.unwrap();
            assert!(admissions.attempts.load(Ordering::SeqCst) >= 2);
            assert_eq!(admissions.grants.load(Ordering::SeqCst), 1);
            drop(started);
        });
    }
}

#[test]
fn key_queue_reclaims_cancelled_positions_and_wakes_only_the_next_request() {
    use futures::FutureExt as _;
    block_on(async {
        for at_head in [true, false] {
            let admissions = Arc::new(QueueAdmissions::default());
            let store = Arc::new(TrackingExecutionStore::default());
            let (service, _) = queue_service_with_store(admissions.clone(), 2, store.clone());
            let start = || service.start(request(&service, ClientTransport::HttpSse));
            let running = start().await.unwrap();
            let mut other = start();
            let mut cancelled = start();
            if !at_head {
                assert!(futures::poll!(other.as_mut()).is_pending());
            }
            assert!(futures::poll!(cancelled.as_mut()).is_pending());
            if at_head {
                assert!(futures::poll!(other.as_mut()).is_pending());
            }
            assert!(
                matches!(start().now_or_never(), Some(Err(e)) if e.kind() == GatewayErrorKind::ConcurrencyQueueFull)
            );
            drop(cancelled);
            let mut replacement = start();
            assert!(futures::poll!(replacement.as_mut()).is_pending());
            drop(running);
            assert!(futures::poll!(replacement.as_mut()).is_pending());
            let first = other
                .now_or_never()
                .expect("release must wake the queue head")
                .unwrap();
            assert!(futures::poll!(replacement.as_mut()).is_pending());
            drop(first);
            drop(
                replacement
                    .now_or_never()
                    .expect("next release wakes successor")
                    .unwrap(),
            );
            assert_eq!(admissions.grants.load(Ordering::SeqCst), 3);
            let rejected = store.key_rejections.lock().unwrap();
            assert_eq!(rejected.len(), 1);
            assert_eq!(rejected[0].limit, KeyLimit::QueueFull);
            assert_eq!(rejected[0].request.client_transport, "http_sse");
        }
    });
}

#[test]
fn shutdown_cancels_the_budget_check_before_key_queue_entry() {
    block_on(async {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.busy.store(true, Ordering::SeqCst);
        let service = queue_service(admissions.clone(), 1).with_budget(Arc::new(Budget {
            stall_admission: true,
            ..Default::default()
        }));
        let mut pending = service.start(request(&service, ClientTransport::HttpJson));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        let mut shutdown = std::pin::pin!(service.shutdown_executions());
        assert!(futures::poll!(shutdown.as_mut()).is_pending());
        assert!(
            matches!(futures::poll!(pending.as_mut()), std::task::Poll::Ready(Err(e)) if e.kind() == GatewayErrorKind::Cancelled)
        );
        assert!(futures::poll!(shutdown.as_mut()).is_ready());
        assert_eq!(admissions.grants.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn key_queue_disabled_and_rpm_rejections_do_not_wait() {
    for (max_waiting, rpm) in [(0, false), (2, true)] {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.busy.store(true, Ordering::SeqCst);
        admissions.rate_limited.store(rpm, Ordering::SeqCst);
        let store = Arc::new(TrackingExecutionStore::default());
        let (service, _) = queue_service_with_store(admissions.clone(), max_waiting, store.clone());
        let (transport, kind, limit) = if rpm {
            (
                ClientTransport::HttpJson,
                GatewayErrorKind::KeyRateLimited,
                KeyLimit::Rate,
            )
        } else {
            (
                ClientTransport::WebSocket,
                GatewayErrorKind::KeyConcurrencyLimited,
                KeyLimit::Concurrency,
            )
        };
        let error = block_on(service.start(request(&service, transport)))
            .err()
            .unwrap();
        assert_eq!(error.kind(), kind);
        let rejected = store.key_rejections.lock().unwrap();
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].limit, limit);
        assert_eq!(rejected[0].name_snapshot.as_deref(), Some("queue-test"));
        let snapshot = &rejected[0].request;
        assert_eq!(error.observed_request_id(), Some(&snapshot.id));
        assert_eq!(snapshot.client_transport, transport.as_str());
        assert_eq!(
            snapshot.requested_model.as_ref().unwrap().as_str(),
            "gpt-start"
        );
        assert!(snapshot.admission_decision_ms.is_some());
        assert_eq!(store.creates.load(Ordering::SeqCst), 0);
        assert!(store.attempts.lock().unwrap().is_empty());
        assert_eq!(admissions.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(admissions.grants.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn key_limits_exclude_probes_and_budget_rejections() {
    let admissions = Arc::new(QueueAdmissions::default());
    let store = Arc::new(TrackingExecutionStore::default());
    let (service, _) = queue_service_with_store(admissions.clone(), 1, store.clone());
    admissions.rate_limited.store(true, Ordering::SeqCst);
    let probe = block_on(service.start(request(&service, ClientTransport::InternalProbe)));
    assert!(
        matches!(probe, Err(e) if e.kind() == GatewayErrorKind::KeyRateLimited
        && e.observed_request_id().is_none())
    );
    admissions.rate_limited.store(false, Ordering::SeqCst);
    admissions.busy.store(true, Ordering::SeqCst);
    let service = service.with_budget(Arc::new(Budget {
        reject: true,
        active: Arc::new(AtomicBool::new(true)),
        ..Default::default()
    }));
    let budget = block_on(service.start(request(&service, ClientTransport::HttpJson)));
    assert!(
        matches!(budget, Err(e) if e.kind() == GatewayErrorKind::RateLimited
        && e.observed_request_id().is_none())
    );
    assert!(store.key_rejections.lock().unwrap().is_empty());
}

#[test]
fn shutdown_waits_for_both_pending_admission_and_running_execution() {
    block_on(async {
        let admissions = Arc::new(QueueAdmissions::default());
        let service = queue_service(admissions.clone(), 2);
        let running = service
            .start(request(&service, ClientTransport::HttpJson))
            .await
            .unwrap();
        admissions.busy.store(true, Ordering::SeqCst);
        let mut pending = service.start(request(&service, ClientTransport::HttpSse));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        assert_eq!(admissions.attempts.load(Ordering::SeqCst), 2);

        let mut shutdown = std::pin::pin!(service.shutdown_executions());
        assert!(futures::poll!(shutdown.as_mut()).is_pending());
        assert!(matches!(pending.await, Err(error) if error.kind() == GatewayErrorKind::Cancelled));
        assert!(admissions.acquired.load(Ordering::SeqCst));
        assert!(futures::poll!(shutdown.as_mut()).is_pending());
        drop(running);
        assert!(futures::poll!(shutdown.as_mut()).is_ready());
        assert!(!admissions.acquired.load(Ordering::SeqCst));
    });
}

#[test]
fn shutdown_releases_capacity_granted_before_the_admission_reply() {
    block_on(async {
        let admissions = Arc::new(QueueAdmissions::default());
        admissions.delay_granted_reply.store(true, Ordering::SeqCst);
        let service = queue_service(admissions.clone(), 1);
        let mut pending = service.start(request(&service, ClientTransport::WebSocket));
        assert!(futures::poll!(pending.as_mut()).is_pending());
        assert!(admissions.acquired.load(Ordering::SeqCst));
        let mut shutdown = std::pin::pin!(service.shutdown_executions());
        assert!(futures::poll!(shutdown.as_mut()).is_pending());
        assert!(matches!(pending.await, Err(error) if error.kind() == GatewayErrorKind::Cancelled));
        assert!(!admissions.acquired.load(Ordering::SeqCst));
        assert!(futures::poll!(shutdown.as_mut()).is_ready());
    });
}

#[test]
fn cancelling_an_unobserved_admission_result_releases_owned_capacity() {
    use futures::FutureExt as _;
    let admissions = Arc::new(QueueAdmissions::default());
    admissions.delay_granted_reply.store(true, Ordering::SeqCst);
    let service = queue_service(admissions.clone(), 1);
    assert!(
        service
            .start(request(&service, ClientTransport::HttpSse))
            .now_or_never()
            .is_none()
    );
    assert_eq!(admissions.grants.load(Ordering::SeqCst), 1);
    assert!(!admissions.acquired.load(Ordering::SeqCst));
    admissions
        .delay_granted_reply
        .store(false, Ordering::SeqCst);
    let next =
        futures::executor::block_on(service.start(request(&service, ClientTransport::HttpSse)))
            .unwrap();
    assert_eq!(admissions.grants.load(Ordering::SeqCst), 2);
    drop(next);
    assert!(!admissions.acquired.load(Ordering::SeqCst));
}

#[test]
fn key_queue_timeout_and_cancelled_request_return_capacity() {
    use futures::FutureExt as _;
    let admissions = Arc::new(QueueAdmissions::default());
    admissions.busy.store(true, Ordering::SeqCst);
    let store = Arc::new(TrackingExecutionStore::default());
    let (service, _) = queue_service_with_store(admissions.clone(), 1, store.clone());
    assert!(
        service
            .start(request(&service, ClientTransport::HttpJson))
            .now_or_never()
            .is_none()
    );
    let result =
        futures::executor::block_on(service.start(request(&service, ClientTransport::HttpJson)));
    assert!(
        matches!(result, Err(error) if error.kind() == GatewayErrorKind::ConcurrencyQueueTimeout)
    );
    assert_eq!(admissions.grants.load(Ordering::SeqCst), 0);
    let rejected = store.key_rejections.lock().unwrap();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].limit, KeyLimit::QueueTimeout);
    assert!(rejected[0].request.admission_decision_ms.unwrap() > 0);
}

fn request(service: &DefaultExecutionService, transport: ClientTransport) -> StartExecution {
    StartExecution {
        client: service.authenticate("sk_start_test").unwrap(),
        public_model: PublicModelId::new("gpt-start").unwrap(),
        operation: start_operation(),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            transport,
            stream: transport != ClientTransport::HttpJson,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }
}

#[test]
fn budget_rejection_releases_client_concurrency_without_creating_a_charge() {
    let admissions = Arc::new(Admissions::default());
    let budget = Arc::new(Budget {
        reject: true,
        active: admissions.active.clone(),
        charges: Mutex::default(),
        ..Default::default()
    });
    let service = service(admissions.clone(), budget.clone());
    for transport in [
        ClientTransport::HttpJson,
        ClientTransport::HttpSse,
        ClientTransport::WebSocket,
    ] {
        let result = block_on(service.start(request(&service, transport)));
        assert!(
            matches!(result, Err(error) if error.client_error_code() == Some("key_daily_budget_exceeded"))
        );
        assert!(!admissions.active.load(Ordering::SeqCst));
        assert!(budget.charges.lock().unwrap().is_empty());
    }
}

#[test]
fn reused_client_uses_updated_limits_for_each_execution() {
    let snapshots = RuntimeSnapshotHandle::new(start_snapshot());
    let admissions = Arc::new(Admissions::default());
    let service = DefaultExecutionService::new(
        snapshots.clone(),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        admissions.clone(),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service.authenticate("sk_start_test").unwrap();
    let limited = RateLimits {
        max_concurrency: 1,
        requests_per_minute: 1,
    };
    for (revision, limits) in [(2, limited), (3, RateLimits::unlimited())] {
        snapshots.publish(start_snapshot_with_policy(revision, true, limits));
        let mut next = request(&service, ClientTransport::WebSocket);
        next.client = client.clone();
        let started = block_on(service.start(next)).expect("new execution");
        block_on(started.session.detach_finalize());
    }
    assert_eq!(
        *admissions.limits.lock().unwrap(),
        vec![limited, RateLimits::unlimited()]
    );
}

#[test]
fn reused_client_should_use_stale_snapshot_but_reject_disabled_key() {
    let snapshots = RuntimeSnapshotHandle::new(start_snapshot());
    let admissions = Arc::new(Admissions::default());
    let service = DefaultExecutionService::new(
        snapshots.clone(),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        admissions.clone(),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let mut next = request(&service, ClientTransport::WebSocket);
    snapshots.suspend();
    let started = block_on(service.start(next)).expect("stale snapshot grace");
    block_on(started.session.detach_finalize());
    assert_eq!(admissions.limits.lock().unwrap().len(), 1);

    let snapshots = RuntimeSnapshotHandle::new(start_snapshot());
    let admissions = Arc::new(Admissions::default());
    let service = DefaultExecutionService::new(
        snapshots.clone(),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        admissions.clone(),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    next = request(&service, ClientTransport::WebSocket);
    snapshots.publish(start_snapshot_with_policy(
        2,
        false,
        RateLimits::unlimited(),
    ));
    let result = block_on(service.start(next));
    assert!(matches!(
        result,
        Err(error) if error.kind() == GatewayErrorKind::Unauthorized
    ));
    assert!(admissions.limits.lock().unwrap().is_empty());
}

#[test]
fn cancellation_and_pre_send_failure_settle_zero_and_release_concurrency_for_all_transports() {
    let admissions = Arc::new(Admissions::default());
    let budget = Arc::new(Budget {
        reject: false,
        active: admissions.active.clone(),
        charges: Mutex::default(),
        ..Default::default()
    });
    let service = service(admissions.clone(), budget.clone());
    for transport in [
        ClientTransport::HttpJson,
        ClientTransport::HttpSse,
        ClientTransport::WebSocket,
    ] {
        for detach in [true, false] {
            let mut started = block_on(service.start(request(&service, transport))).unwrap();
            assert!(admissions.active.load(Ordering::SeqCst));
            if detach {
                block_on(started.session.detach_finalize());
            } else {
                assert!(block_on(started.session.next_event()).is_err());
                block_on(started.session.detach_finalize());
            }
            assert!(!admissions.active.load(Ordering::SeqCst));
        }
    }
    let charges = budget.charges.lock().unwrap();
    assert_eq!(
        charges.len(),
        6,
        "one settlement per request, including detached finalized sessions"
    );
    assert!(
        charges
            .iter()
            .all(|charge| charge.amount_usd == gateway_core::metering::Decimal::ZERO)
    );
}

fn early_failure_service(
    store: Arc<TrackingExecutionStore>,
    admissions: Arc<Admissions>,
    budget: Arc<Budget>,
) -> DefaultExecutionService {
    DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        store,
        ProviderRegistry::new([Arc::new(LocalFailingProvider) as Arc<dyn Provider>]).unwrap(),
        admissions,
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    )
    .with_budget(budget)
}

fn assert_early_failure_recorded(
    store: &TrackingExecutionStore,
    request_id: &ModelRequestId,
    transport: ClientTransport,
) {
    assert_eq!(store.creates.load(Ordering::SeqCst), 1);
    assert_eq!(store.finalizes.load(Ordering::SeqCst), 1);
    assert!(store.attempts.lock().unwrap().is_empty());
    let requests = store.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.id, *request_id);
    assert_eq!(request.client_api_key_ref.as_str(), "key_start_test");
    assert_eq!(
        request.client_api_key_id.as_ref(),
        Some(&request.client_api_key_ref)
    );
    assert_eq!(request.protocol, "openai");
    assert_eq!(request.endpoint, "/v1/responses");
    assert_eq!(request.client_transport, transport.as_str());
    assert_eq!(request.operation, OperationKind::Generate);
    assert_eq!(
        request.requested_model.as_ref().map(PublicModelId::as_str),
        Some("gpt-start")
    );
    let finalizations = store.finalizations.lock().unwrap();
    assert_eq!(finalizations.len(), 1);
    let finalization = &finalizations[0];
    assert_eq!(finalization.request_id, *request_id);
    assert_eq!(finalization.outcome, ExecutionOutcome::Failed);
    assert_eq!(finalization.send_state, UpstreamSendState::NotSent);
    assert_eq!(finalization.attempt_count, 0);
    assert!(finalization.downstream_committed_at.is_none());
    assert!(finalization.upstream_request_id.is_none());
    assert!(finalization.upstream_response_id.is_none());
    assert!(finalization.upstream_status_code.is_none());
    assert!(finalization.upstream_transport.is_none());
    assert!(finalization.http_version.is_none());
    assert!(finalization.websocket_pool.is_none());
    assert!(finalization.provider_metadata_json.is_none());
    assert_eq!(
        finalization
            .error
            .as_ref()
            .expect("original failure")
            .kind(),
        GatewayErrorKind::Unsupported,
        "detached cancellation must not replace the original provider failure"
    );
    assert_eq!(finalization.usage, Default::default());
    assert!(finalization.cost.total().is_none());
}

fn assert_zero_cleanup_completed(
    admissions: &Admissions,
    budget: &Budget,
    store: &TrackingExecutionStore,
    request_id: &ModelRequestId,
) {
    assert!(!admissions.active.load(Ordering::SeqCst));
    assert_eq!(admissions.releases.load(Ordering::SeqCst), 1);
    assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
    let charges = budget.charges.lock().unwrap();
    assert_eq!(charges.len(), 1);
    assert_eq!(charges[0].request_id, *request_id);
    assert_eq!(charges[0].key_id.as_str(), "key_start_test");
    assert_eq!(charges[0].amount_usd, Decimal::ZERO);
    assert_eq!(
        charges[0].completed_at,
        store.finalizations.lock().unwrap()[0].completed_at,
        "settlement must retain the original failure completion time"
    );
}

#[test]
fn early_provider_failure_records_request_and_settles_zero_for_all_transports() {
    block_on(async {
        for transport in [
            ClientTransport::HttpJson,
            ClientTransport::HttpSse,
            ClientTransport::WebSocket,
        ] {
            let store = Arc::new(TrackingExecutionStore::default());
            let admissions = Arc::new(Admissions::default());
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                ..Default::default()
            });
            let service = early_failure_service(store.clone(), admissions.clone(), budget.clone());
            let mut started = service.start(request(&service, transport)).await.unwrap();
            assert!(admissions.active.load(Ordering::SeqCst));
            assert_eq!(store.creates.load(Ordering::SeqCst), 0);
            let error = if transport == ClientTransport::HttpJson {
                started.session.collect_uncommitted().await.unwrap_err()
            } else {
                started.session.next_event().await.unwrap_err()
            };
            assert!(matches!(
                error,
                EngineError::Provider(error)
                    if error.kind() == ProviderErrorKind::Unsupported
                        && error.send_state() == UpstreamSendState::NotSent
            ));
            assert!(started.session.is_finalized());
            assert_early_failure_recorded(&store, &started.request_id, transport);
            assert_zero_cleanup_completed(&admissions, &budget, &store, &started.request_id);
            assert!(started.session.next_event().await.unwrap().is_none());
            started.session.detach_finalize().await;
            assert_early_failure_recorded(&store, &started.request_id, transport);
            assert_zero_cleanup_completed(&admissions, &budget, &store, &started.request_id);
        }
    });
}

#[test]
fn detached_early_failure_resumes_cancelled_store_write_and_settles_once_for_all_transports() {
    block_on(async {
        for transport in [
            ClientTransport::HttpJson,
            ClientTransport::HttpSse,
            ClientTransport::WebSocket,
        ] {
            for suspend_create in [true, false] {
                let (complete_write, write_gate) = oneshot::channel();
                let store = Arc::new(TrackingExecutionStore::default());
                if suspend_create {
                    *store.create_gate.lock().unwrap() = Some(write_gate);
                } else {
                    *store.finalize_gate.lock().unwrap() = Some(write_gate);
                }
                let (complete_release, release_gate) = oneshot::channel();
                let admissions = Arc::new(Admissions {
                    release_gate: Mutex::new(Some(release_gate)),
                    ..Default::default()
                });
                let (complete_settlement, settlement_gate) = oneshot::channel();
                let budget = Arc::new(Budget {
                    active: admissions.active.clone(),
                    settlement_gate: Mutex::new(Some(settlement_gate)),
                    ..Default::default()
                });
                let service =
                    early_failure_service(store.clone(), admissions.clone(), budget.clone());
                let mut started = service.start(request(&service, transport)).await.unwrap();
                let mut next = started.session.next_event();
                assert!(futures::poll!(next.as_mut()).is_pending());
                drop(next);
                assert!(!started.session.is_finalized());
                assert_eq!(store.creates.load(Ordering::SeqCst), 1);
                assert_eq!(
                    store.finalizes.load(Ordering::SeqCst),
                    usize::from(!suspend_create)
                );
                assert_eq!(
                    store.requests.lock().unwrap().len(),
                    usize::from(!suspend_create)
                );
                assert!(store.finalizations.lock().unwrap().is_empty());
                assert_eq!(budget.settlements.load(Ordering::SeqCst), 0);
                assert_eq!(admissions.releases.load(Ordering::SeqCst), 0);
                assert!(admissions.active.load(Ordering::SeqCst));

                let mut shutdown = std::pin::pin!(service.shutdown_executions());
                assert!(futures::poll!(shutdown.as_mut()).is_pending());
                let mut detached = started.session.detach_finalize();
                assert!(futures::poll!(detached.as_mut()).is_pending());
                assert_eq!(store.creates.load(Ordering::SeqCst), 1);
                assert_eq!(
                    store.finalizes.load(Ordering::SeqCst),
                    usize::from(!suspend_create)
                );
                // receiver 已从 Store 替身取走；只有延续原 future 才能继续接收此信号。
                assert!(futures::poll!(shutdown.as_mut()).is_pending());
                complete_write
                    .send(())
                    .expect("detached cleanup retains the original store write");
                assert!(futures::poll!(detached.as_mut()).is_pending());
                assert_early_failure_recorded(&store, &started.request_id, transport);
                assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
                assert!(budget.charges.lock().unwrap().is_empty());
                assert_eq!(admissions.releases.load(Ordering::SeqCst), 0);
                assert!(admissions.active.load(Ordering::SeqCst));

                assert!(futures::poll!(shutdown.as_mut()).is_pending());
                complete_settlement.send(()).expect("original settlement");
                assert!(futures::poll!(detached.as_mut()).is_pending());
                assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
                {
                    let charges = budget.charges.lock().unwrap();
                    assert_eq!(charges.len(), 1);
                    assert_eq!(charges[0].amount_usd, Decimal::ZERO);
                }
                assert_eq!(admissions.releases.load(Ordering::SeqCst), 1);
                assert!(admissions.active.load(Ordering::SeqCst));
                assert!(futures::poll!(shutdown.as_mut()).is_pending());
                complete_release
                    .send(())
                    .expect("original admission release");
                detached.await;
                assert!(futures::poll!(shutdown.as_mut()).is_ready());
                assert_early_failure_recorded(&store, &started.request_id, transport);
                assert_zero_cleanup_completed(&admissions, &budget, &store, &started.request_id);
            }
        }
    });
}

struct ChargedProvider {
    fail: bool,
    observed_http: bool,
}

fn known_charge() -> Decimal {
    "1.25".parse().unwrap()
}

#[async_trait]
impl Provider for ChargedProvider {
    fn recovered_session_transport(
        &self,
        transport: &UpstreamTransport,
    ) -> Option<UpstreamTransport> {
        (transport.as_str() == "http_sse").then(|| UpstreamTransport::new("websocket").unwrap())
    }

    fn name(&self) -> &'static str {
        "openai"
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
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let candidate = request.candidate();
        let metadata = ProviderCallMetadata::new(
            candidate.provider().clone(),
            candidate.upstream_model().unwrap().clone(),
            ProviderAccountId::new("acct_start").unwrap(),
            UpstreamTransport::new("websocket").unwrap(),
        );
        let response = ResponseMeta::new("resp_cleanup", "gpt-start");
        let terminal = if self.fail {
            Err(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                UpstreamSendState::Sent,
            ))
        } else {
            Ok(GatewayEvent::Completed(response.clone()).into())
        };
        let mut started: ProviderEvent = GatewayEvent::Started(response).into();
        if self.observed_http {
            started.attach_observation(gateway_core::event::ProviderResponseObservation::new(
                UpstreamTransport::new("http_sse").unwrap(),
            ));
        }
        let events: Vec<Result<ProviderEvent, ProviderError>> = vec![
            Ok(started),
            Ok(GatewayEvent::ProviderCost(
                ProviderReportedCost::from_usd_ticks(known_charge().scaled()).unwrap(),
            )
            .into()),
            terminal,
        ];
        Ok(ProviderStream::new(
            metadata,
            futures::stream::iter(events),
            (),
        ))
    }
}

fn charged_service(
    admissions: Arc<Admissions>,
    budget: Option<Arc<Budget>>,
    fail: bool,
) -> DefaultExecutionService {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::new([Arc::new(ChargedProvider {
            fail,
            observed_http: false,
        }) as Arc<dyn Provider>])
        .unwrap(),
        admissions,
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    match budget {
        Some(budget) => service.with_budget(budget),
        None => service,
    }
}

async fn consume_charged_prefix(session: &mut dyn ExecutionSession) {
    let first = session.next_event().await.unwrap().unwrap();
    assert_eq!(
        first.commit_requirement(),
        CommitRequirement::CommitBeforeDelivery
    );
    session.commit_downstream(None).await.unwrap();
    let cost = session.next_event().await.unwrap().unwrap();
    assert_eq!(
        cost.commit_requirement(),
        CommitRequirement::AlreadyCommitted
    );
}

fn assert_cleanup_completed(admissions: &Admissions, budget: &Budget, request_id: &ModelRequestId) {
    assert!(!admissions.active.load(Ordering::SeqCst));
    assert_eq!(admissions.releases.load(Ordering::SeqCst), 1);
    assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
    let charges = budget.charges.lock().unwrap();
    assert_eq!(charges.len(), 1);
    assert_eq!(charges[0].request_id, *request_id);
    assert_eq!(charges[0].key_id.as_str(), "key_start_test");
    assert_eq!(charges[0].amount_usd, known_charge());
}

#[test]
fn recovery_uses_the_observed_transport_only_on_success() {
    block_on(async {
        for (observed_http, fail) in [(false, false), (true, false), (true, true)] {
            let store = Arc::new(TrackingExecutionStore::default());
            let service = DefaultExecutionService::new(
                RuntimeSnapshotHandle::new(start_snapshot()),
                store.clone(),
                ProviderRegistry::new([Arc::new(ChargedProvider {
                    fail,
                    observed_http,
                }) as Arc<dyn Provider>])
                .unwrap(),
                Arc::new(Admissions::default()),
                Arc::new(UnusedCircuits),
                Arc::new(UnusedContinuation),
                Arc::new(RecordingClientApiKeyUsage::default()),
            );
            let mut started = service
                .start(request(&service, ClientTransport::HttpSse))
                .await
                .unwrap();
            consume_charged_prefix(started.session.as_mut()).await;
            let terminal = started.session.next_event().await;
            assert_eq!(terminal.is_err(), fail);
            if !fail {
                assert!(started.session.next_event().await.unwrap().is_none());
            }
            started.session.detach_finalize().await;
            let records = store.finalizations.lock().unwrap();
            assert_eq!(records.len(), 1);
            let recovery = records[0].session_transport_recovery.as_ref();
            assert_eq!(
                recovery.map(|value| (value.provider.as_str(), value.failed_transport.as_str())),
                (observed_http && !fail).then_some(("openai", "websocket"))
            );
            // No observation leaves the original attempt transport in the store.
            assert_eq!(
                records[0].upstream_transport.as_deref(),
                observed_http.then_some("http_sse")
            );
        }
    });
}

#[test]
fn shutdown_cancels_charged_execution_and_rejects_new_admission() {
    block_on(async {
        let admissions = Arc::new(Admissions::default());
        let budget = Arc::new(Budget {
            active: admissions.active.clone(),
            ..Default::default()
        });
        let service = charged_service(admissions.clone(), Some(budget.clone()), false);
        let transport = ClientTransport::HttpSse;
        let mut started = service.start(request(&service, transport)).await.unwrap();
        consume_charged_prefix(started.session.as_mut()).await;

        let mut shutdown = std::pin::pin!(service.shutdown_executions());
        assert!(futures::poll!(shutdown.as_mut()).is_pending());
        let late = service.start(request(&service, transport)).await;
        assert!(matches!(late, Err(error) if error.kind() == GatewayErrorKind::Cancelled));
        assert_eq!(admissions.limits.lock().unwrap().len(), 1);
        assert!(matches!(
            started.session.next_event().await,
            Err(EngineError::Cancelled)
        ));
        assert_cleanup_completed(&admissions, &budget, &started.request_id);
        drop(started);
        assert!(futures::poll!(shutdown.as_mut()).is_ready());
        assert!(futures::poll!(std::pin::pin!(service.shutdown_executions())).is_ready());
    });
}

#[test]
fn normal_completion_settles_known_charge_once_for_all_transports() {
    block_on(async {
        for transport in [
            ClientTransport::HttpJson,
            ClientTransport::HttpSse,
            ClientTransport::WebSocket,
        ] {
            let admissions = Arc::new(Admissions::default());
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                ..Default::default()
            });
            let service = charged_service(admissions.clone(), Some(budget.clone()), false);
            let mut started = service.start(request(&service, transport)).await.unwrap();
            if transport == ClientTransport::HttpJson {
                assert_eq!(
                    started.session.collect_uncommitted().await.unwrap().len(),
                    3
                );
                assert!(!started.session.is_finalized());
                started.session.commit_downstream(Some(200)).await.unwrap();
            } else {
                consume_charged_prefix(started.session.as_mut()).await;
                assert!(started.session.next_event().await.unwrap().is_some());
            }
            assert!(started.session.next_event().await.unwrap().is_none());
            assert!(started.session.is_finalized());
            started.session.detach_finalize().await;
            assert_cleanup_completed(&admissions, &budget, &started.request_id);
        }
    });
}

#[test]
fn settlement_survives_cancelled_event_wait_and_resumes_without_restart() {
    block_on(async {
        for fail in [false, true] {
            let admissions = Arc::new(Admissions::default());
            let (release, gate) = oneshot::channel();
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                settlement_gate: Mutex::new(Some(gate)),
                ..Default::default()
            });
            let service = charged_service(admissions.clone(), Some(budget.clone()), fail);
            let mut started = service
                .start(request(&service, ClientTransport::WebSocket))
                .await
                .unwrap();
            consume_charged_prefix(started.session.as_mut()).await;
            if !fail {
                assert!(started.session.next_event().await.unwrap().is_some());
            }
            for _ in 0..2 {
                let mut terminal = started.session.next_event();
                assert!(futures::poll!(terminal.as_mut()).is_pending());
                drop(terminal);
                assert!(!started.session.is_finalized());
                assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
                assert!(budget.charges.lock().unwrap().is_empty());
                assert_eq!(admissions.releases.load(Ordering::SeqCst), 0);
            }
            release
                .send(())
                .expect("the original settlement is still alive");
            assert!(started.session.next_event().await.unwrap().is_none());
            assert!(started.session.is_finalized());
            started.session.detach_finalize().await;
            assert_cleanup_completed(&admissions, &budget, &started.request_id);
        }
    });
}

#[test]
fn detached_cleanup_settles_cancelled_execution_and_resumes_existing_settlement() {
    block_on(async {
        for cancel_event_wait in [false, true] {
            let admissions = Arc::new(Admissions::default());
            let (release, gate) = oneshot::channel();
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                settlement_gate: Mutex::new(Some(gate)),
                ..Default::default()
            });
            let service = charged_service(admissions.clone(), Some(budget.clone()), false);
            let mut started = service
                .start(request(&service, ClientTransport::WebSocket))
                .await
                .unwrap();
            consume_charged_prefix(started.session.as_mut()).await;
            if cancel_event_wait {
                started.session.cancel();
                let mut terminal = started.session.next_event();
                assert!(futures::poll!(terminal.as_mut()).is_pending());
                drop(terminal);
                assert!(!started.session.is_finalized());
            }
            let mut detached = started.session.detach_finalize();
            assert!(futures::poll!(detached.as_mut()).is_pending());
            assert_eq!(budget.settlements.load(Ordering::SeqCst), 1);
            assert_eq!(admissions.releases.load(Ordering::SeqCst), 0);
            release
                .send(())
                .expect("detached cleanup retains settlement");
            detached.await;
            assert_cleanup_completed(&admissions, &budget, &started.request_id);
        }
    });
}

#[test]
fn cancelled_release_resumes_without_repeating_settlement_with_or_without_budget() {
    block_on(async {
        for with_budget in [false, true] {
            let (release, gate) = oneshot::channel();
            let admissions = Arc::new(Admissions {
                release_gate: Mutex::new(Some(gate)),
                ..Default::default()
            });
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                ..Default::default()
            });
            let service = charged_service(
                admissions.clone(),
                with_budget.then(|| budget.clone()),
                false,
            );
            let mut started = service
                .start(request(&service, ClientTransport::HttpSse))
                .await
                .unwrap();
            consume_charged_prefix(started.session.as_mut()).await;
            assert!(started.session.next_event().await.unwrap().is_some());
            let mut terminal = started.session.next_event();
            assert!(futures::poll!(terminal.as_mut()).is_pending());
            drop(terminal);
            assert!(!started.session.is_finalized());
            assert!(admissions.active.load(Ordering::SeqCst));
            assert_eq!(
                budget.settlements.load(Ordering::SeqCst),
                usize::from(with_budget)
            );
            let mut detached = started.session.detach_finalize();
            assert!(futures::poll!(detached.as_mut()).is_pending());
            assert_eq!(admissions.releases.load(Ordering::SeqCst), 1);
            release
                .send(())
                .expect("the original release is still alive");
            detached.await;
            if with_budget {
                assert_cleanup_completed(&admissions, &budget, &started.request_id);
            } else {
                assert!(!admissions.active.load(Ordering::SeqCst));
                assert_eq!(admissions.releases.load(Ordering::SeqCst), 1);
                assert!(budget.charges.lock().unwrap().is_empty());
            }
        }
    });
}

#[test]
fn cancelled_buffered_commit_keeps_settlement_for_detached_cleanup() {
    block_on(async {
        let admissions = Arc::new(Admissions::default());
        let (release, gate) = oneshot::channel();
        let budget = Arc::new(Budget {
            active: admissions.active.clone(),
            settlement_gate: Mutex::new(Some(gate)),
            ..Default::default()
        });
        let service = charged_service(admissions.clone(), Some(budget.clone()), false);
        let mut started = service
            .start(request(&service, ClientTransport::HttpJson))
            .await
            .unwrap();
        assert_eq!(
            started.session.collect_uncommitted().await.unwrap().len(),
            3
        );
        let mut commit = started.session.commit_downstream(Some(200));
        assert!(futures::poll!(commit.as_mut()).is_pending());
        drop(commit);
        assert!(!started.session.is_finalized());
        release
            .send(())
            .expect("buffered commit retains settlement");
        started.session.detach_finalize().await;
        assert_cleanup_completed(&admissions, &budget, &started.request_id);
    });
}

#[test]
fn delivery_failure_cleanup_resumes_each_write_and_settles_once_for_all_transports() {
    block_on(async {
        for transport in [
            ClientTransport::HttpJson,
            ClientTransport::HttpSse,
            ClientTransport::WebSocket,
        ] {
            for blocked_stage in ["finalization", "settlement", "release"] {
                let (release, gate) = oneshot::channel();
                let mut gate = Some(gate);
                let store = Arc::new(TrackingExecutionStore {
                    finalize_gate: Mutex::new(if blocked_stage == "finalization" {
                        gate.take()
                    } else {
                        None
                    }),
                    ..Default::default()
                });
                let admissions = Arc::new(Admissions {
                    release_gate: Mutex::new(if blocked_stage == "release" {
                        gate.take()
                    } else {
                        None
                    }),
                    ..Default::default()
                });
                let budget = Arc::new(Budget {
                    active: admissions.active.clone(),
                    settlement_gate: Mutex::new(gate.take()),
                    ..Default::default()
                });
                let service = DefaultExecutionService::new(
                    RuntimeSnapshotHandle::new(start_snapshot()),
                    store.clone(),
                    ProviderRegistry::new([Arc::new(ChargedProvider {
                        fail: false,
                        observed_http: false,
                    }) as Arc<dyn Provider>])
                    .unwrap(),
                    admissions.clone(),
                    Arc::new(UnusedCircuits),
                    Arc::new(UnusedContinuation),
                    Arc::new(RecordingClientApiKeyUsage::default()),
                )
                .with_budget(budget.clone());
                let mut started = service.start(request(&service, transport)).await.unwrap();
                let buffered = transport == ClientTransport::HttpJson;
                if buffered {
                    assert_eq!(
                        started.session.collect_uncommitted().await.unwrap().len(),
                        3
                    );
                    started.session.record_client_status(500).await.unwrap();
                } else {
                    assert!(started.session.next_event().await.unwrap().is_some());
                    started.session.commit_downstream(Some(200)).await.unwrap();
                    assert!(started.session.next_event().await.unwrap().is_some());
                }
                let mut failure = started.session.fail_delivery(
                    GatewayError::new(
                        GatewayErrorKind::UpstreamUnavailable,
                        "response conversion failed",
                    )
                    .with_client_code("incompatible_upstream_response"),
                );
                assert!(futures::poll!(failure.as_mut()).is_pending());
                drop(failure);
                assert!(!started.session.is_finalized());
                let mut detached = started.session.detach_finalize();
                assert!(futures::poll!(detached.as_mut()).is_pending());
                assert_eq!(store.finalizes.load(Ordering::SeqCst), 1);
                release.send(()).expect("original cleanup write retained");
                detached.await;
                assert_cleanup_completed(&admissions, &budget, &started.request_id);
                assert_eq!(store.finalizes.load(Ordering::SeqCst), 1);
                let finalizations = store.finalizations.lock().unwrap();
                assert_eq!(finalizations.len(), 1);
                let finalization = &finalizations[0];
                assert_eq!(
                    finalization.outcome,
                    if buffered {
                        ExecutionOutcome::Failed
                    } else {
                        ExecutionOutcome::Incomplete
                    }
                );
                assert_eq!(
                    finalization.client_status_code,
                    Some(if buffered { 500 } else { 200 })
                );
                assert_eq!(finalization.send_state, UpstreamSendState::Sent);
                let error = finalization.error.as_ref().unwrap();
                assert_eq!(error.kind(), GatewayErrorKind::UpstreamUnavailable);
                assert_eq!(
                    error.client_error_code(),
                    Some("incompatible_upstream_response")
                );
                assert_eq!(finalization.cost.total().unwrap().amount(), known_charge());
            }
        }
    });
}

#[test]
fn settlement_failure_keeps_provider_error_and_releases_concurrency_once() {
    block_on(async {
        for fail_settlement in [false, true] {
            let admissions = Arc::new(Admissions::default());
            let budget = Arc::new(Budget {
                active: admissions.active.clone(),
                fail_settlement,
                ..Default::default()
            });
            let service = charged_service(admissions.clone(), Some(budget.clone()), true);
            let mut started = service
                .start(request(&service, ClientTransport::WebSocket))
                .await
                .unwrap();
            consume_charged_prefix(started.session.as_mut()).await;
            assert!(matches!(
                started.session.next_event().await,
                Err(EngineError::Provider(error)) if error.kind() == ProviderErrorKind::InvalidRequest
            ));
            assert!(started.session.is_finalized());
            started.session.detach_finalize().await;
            // Store 端口已接管精确费用后，结算错误不能改写 Provider 错误或触发第二次结算。
            assert_cleanup_completed(&admissions, &budget, &started.request_id);
        }
    });
}

use async_trait::async_trait;

#[test]
fn stalled_operational_diagnostics_do_not_hold_admission_or_replace_provider_failure() {
    use futures::FutureExt;
    for stall in [false, true] {
        let admissions = Arc::new(Admissions::default());
        let budget = Arc::new(Budget {
            active: admissions.active.clone(),
            fail_settlement: true,
            ..Default::default()
        });
        let store = Arc::new(TrackingExecutionStore {
            stall_operational_diagnostics: stall,
            ..Default::default()
        });
        let service = early_failure_service(store.clone(), admissions.clone(), budget.clone());
        let mut started =
            block_on(service.start(request(&service, ClientTransport::WebSocket))).unwrap();
        let outcome = started
            .session
            .next_event()
            .now_or_never()
            .expect("diagnostics must not wait");
        assert!(matches!(outcome, Err(EngineError::Provider(_))));
        assert_zero_cleanup_completed(&admissions, &budget, &store, &started.request_id);
        let failures = store.operational_failures.lock().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].operation, "settle_client_budget");
        assert!(failures[0].details.is_some());
    }
}
use bytes::Bytes;
use futures::{channel::oneshot, executor::block_on, future::BoxFuture};
use gateway_core::account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy};
use gateway_core::engine::admission::{
    ClientAdmissionDecision, ClientAdmissionError, ClientAdmissionPort, ClientAdmissionRecovery,
    ClientAdmissionRequest, ClientAdmissionRestoreResult,
};
use gateway_core::engine::continuation::{
    NativeContinuationPin, NativeContinuationPort, NativeContinuationStoreError, PreviousResponseId,
};
use gateway_core::engine::execution::{
    ClientApiKeyUsageSink, ClientAuthenticationError, ClientTransport, DefaultExecutionService,
    ExecutionRequestMetadata, ExecutionService, ExecutionSession, ProviderCircuitDecision,
    ProviderCircuitError, ProviderCircuitPort, StartExecution, StartProviderExecution,
    provider_failure_affects_circuit, provider_uses_global_circuit,
};
use gateway_core::engine::probe::{AccountProbe, AccountProbeErrorSource, AccountProbeRequest};
use gateway_core::engine::provider::{
    Provider, ProviderCallMetadata, ProviderCatalogGeneration, ProviderModelCapabilities,
    ProviderRegistry, ProviderRequest, ProviderRequestObservation, ProviderStream,
};
use gateway_core::engine::{
    AttemptContext, AttemptRecord, CommitRequirement, EngineError, ExecutionOutcome,
    ExecutionStore, IntermediateFailure, ModelRequestFinalization, ModelRequestId, NewModelRequest,
    ProbeFailure, RecoveryReport,
};
use gateway_core::error::{
    ClientVisibleUpstreamResponse, GatewayErrorKind, ProviderError, ProviderErrorKind, StoreError,
    StoreErrorKind,
};
use gateway_core::event::{GatewayEvent, ProviderEvent, ResponseMeta};
use gateway_core::metering::{Decimal, ProviderReportedCost};
use gateway_core::operation::{
    GenerateRequest, ImageRequest, ImageRequestKind, Operation, OperationKind, ProtocolPayload,
    RawJsonPayload,
};
use gateway_core::policy::{ClientApiKeyId, ClientPolicy, PlaintextClientApiKey, RateLimits};
use gateway_core::routing::{
    ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities, ProviderKind,
    ProviderModel, PublicModelId, RuntimeAccount, RuntimeAccountDirectory, RuntimeSnapshot,
    UpstreamModelId,
};
use gateway_core::runtime::RuntimeSnapshotHandle;
use gateway_core::upstream::{UpstreamSendState, UpstreamTransport};
use serde_json::json;

#[test]
fn only_provider_attributable_failures_should_affect_circuit() {
    assert!(provider_failure_affects_circuit(ProviderErrorKind::Timeout));
    assert!(provider_failure_affects_circuit(
        ProviderErrorKind::Transport
    ));
    assert!(!provider_failure_affects_circuit(
        ProviderErrorKind::RateLimited
    ));
    assert!(!provider_failure_affects_circuit(
        ProviderErrorKind::InvalidRequest
    ));
    assert!(!provider_failure_affects_circuit(
        ProviderErrorKind::ContinuationRecoveryRequired
    ));
    assert!(!provider_failure_affects_circuit(
        ProviderErrorKind::UpstreamCapacityUnavailable
    ));
}

#[test]
fn openai_should_not_use_a_shared_provider_circuit() {
    assert!(!provider_uses_global_circuit(
        &ProviderKind::new("openai").expect("OpenAI provider")
    ));
    assert!(provider_uses_global_circuit(
        &ProviderKind::new("xai").expect("xAI provider")
    ));
}

#[test]
fn openai_request_start_should_skip_shared_provider_circuit_lookup() {
    let decisions = Arc::new(AtomicUsize::new(0));
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(CountingCircuits {
            decisions: Arc::clone(&decisions),
        }),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");

    let started = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::new("gpt-start").expect("public model"),
        operation: start_operation(),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }))
    .expect("OpenAI request should start without a shared circuit lookup");

    assert_eq!(decisions.load(Ordering::SeqCst), 0);
    block_on(started.session.detach_finalize());
}

#[test]
fn account_probes_report_unavailable_configuration_before_contacting_a_provider() {
    let store = Arc::new(TrackingExecutionStore::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::default(),
        store.clone(),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let request = AccountProbeRequest {
        target: ProviderAccountId::new("acct_probe").unwrap().into(),
        provider_kind: ProviderKind::new("openai").unwrap(),
        upstream_model: UpstreamModelId::new("gpt-probe").unwrap(),
        operation: probe_operation(),
    };
    let errors = [
        block_on(service.probe(request.clone())).unwrap_err(),
        block_on(service.quality_check(request, gateway_core::lifecycle::CancellationToken::new()))
            .unwrap_err(),
    ];
    for error in &errors {
        assert_eq!(error.source(), AccountProbeErrorSource::Gateway);
        assert_eq!(error.send_state(), None);
        assert!(!error.is_upstream_overloaded());
    }
    assert_eq!(
        errors.map(|error| error.kind()),
        [GatewayErrorKind::RuntimeConfigurationUnavailable; 2]
    );
    assert!(!store.touched.load(Ordering::SeqCst));
}

#[test]
fn account_probe_should_not_write_to_the_persistent_execution_store() {
    let store = Arc::new(TrackingExecutionStore::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(probe_snapshot()),
        store.clone(),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );

    let error = block_on(
        service.probe(AccountProbeRequest {
            target: ProviderAccountId::new("acct_probe")
                .expect("account ID")
                .into(),
            provider_kind: ProviderKind::new("openai").expect("provider kind"),
            upstream_model: UpstreamModelId::new("gpt-probe").expect("model ID"),
            operation: probe_operation(),
        }),
    )
    .expect_err("empty Provider registry should stop the probe after it starts");

    assert_eq!(error.kind(), GatewayErrorKind::NoAvailableProvider);
    assert_eq!(error.source(), AccountProbeErrorSource::Gateway);
    assert_eq!(error.send_state(), None);
    assert!(!store.touched.load(Ordering::SeqCst));
}

#[test]
fn diagnostic_probe_keeps_its_local_model_policy_exemption() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};
    let snapshot = probe_snapshot().with_account_directory(Arc::new(RuntimeAccountDirectory::new(
        BTreeMap::from([(
            ProviderAccountId::new("acct_probe").unwrap(),
            RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                .with_model_access(
                    AccountModelAccess::new(
                        AccountModelAccessMode::Denylist,
                        vec!["gpt-probe".to_owned()],
                    )
                    .unwrap(),
                ),
        )]),
    )));
    let profile = gateway_core::account::OpaqueProviderData::new(
        serde_json::json!({"identity":"global-probe"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let snapshot = snapshot.with_request_profiles(BTreeMap::from([(
        ProviderKind::new("openai").unwrap(),
        profile.clone(),
    )]));
    let providers =
        ProviderRegistry::new([Arc::new(ProfileCheckingProvider(profile)) as Arc<dyn Provider>])
            .unwrap();
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(TrackingExecutionStore::default()),
        providers,
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let error = block_on(service.probe(AccountProbeRequest {
        target: ProviderAccountId::new("acct_probe").unwrap().into(),
        provider_kind: ProviderKind::new("openai").unwrap(),
        upstream_model: UpstreamModelId::new("gpt-probe").unwrap(),
        operation: probe_operation(),
    }))
    .expect_err("provider fixture rejects after planning");
    assert_eq!(error.source(), AccountProbeErrorSource::Provider);
    assert_eq!(error.send_state(), Some(UpstreamSendState::NotSent));
}

#[test]
fn quality_check_uses_normal_fixed_account_and_persists_without_client_charges() {
    use gateway_core::account::{AccountModelAccess, AccountModelAccessMode};

    struct QualityProvider {
        complete: bool,
        probe: bool,
        retest: bool,
    }
    #[async_trait]
    impl Provider for QualityProvider {
        fn name(&self) -> &'static str {
            "openai"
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
            assert!(!context.is_diagnostic_required_account());
            assert!(context.is_quality_check());
            assert_eq!(context.is_quality_retest(), self.retest || self.probe);
            assert_eq!(context.is_native_quality_probe(), self.probe);
            assert_eq!(context.required_account().unwrap().as_str(), "acct_start");
            let scope = context.account_scope().expect("quality account scope");
            assert!(scope.allows_model(context.required_account().unwrap(), "gpt-start"));
            assert!(
                !scope.allows_model(&ProviderAccountId::new("acct_other").unwrap(), "gpt-start",)
            );
            assert!(!scope.allows_model(
                &ProviderAccountId::new("acct_missing").unwrap(),
                "gpt-start",
            ));
            if self.probe {
                let Operation::Generate(generate) = request.operation() else {
                    panic!("generate");
                };
                let step = generate.quality_probe().expect("trusted quality step");
                assert!(step.begin());
                step.observe(
                    gateway_core::operation::quality_probe::StateProbeShot {
                        changed: step.is_continuation().then_some(true),
                        ..Default::default()
                    },
                    None,
                );
            }
            let model = request.candidate().upstream_model().unwrap().clone();
            let metadata = ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                model.clone(),
                ProviderAccountId::new("acct_start").unwrap(),
                UpstreamTransport::new("http_sse").unwrap(),
            );
            let response = ResponseMeta::new("quality-response", model.as_str());
            let terminal = response.clone().with_finish_reason(if self.complete {
                gateway_core::event::FinishReason::Stop
            } else {
                gateway_core::event::FinishReason::Length
            });
            let events: Vec<Result<ProviderEvent, ProviderError>> = vec![
                Ok(GatewayEvent::Started(response).into()),
                Ok(
                    GatewayEvent::ContentAdded(gateway_core::event::ContentItem::new(
                        0,
                        gateway_core::event::ContentKind::Text,
                    ))
                    .into(),
                ),
                Ok(GatewayEvent::TextDelta(gateway_core::event::TextDelta {
                    content_index: 0,
                    text: "fixture ".into(),
                })
                .into()),
                Ok(GatewayEvent::TextDelta(gateway_core::event::TextDelta {
                    content_index: 0,
                    text: "answer".into(),
                })
                .into()),
                Ok(GatewayEvent::Completed(terminal).into()),
            ];
            Ok(ProviderStream::new(
                metadata,
                futures::stream::iter(events),
                (),
            ))
        }
    }
    let cases = [
        (true, false, false),
        (false, false, false),
        (true, false, true),
        (false, false, true),
        (true, true, true),
        (false, true, true),
    ]
    .into_iter()
    .flat_map(|(complete, probe, retest)| {
        [
            AccountModelAccess::all(),
            AccountModelAccess::new(AccountModelAccessMode::Allowlist, vec!["gpt-other".into()])
                .unwrap(),
            AccountModelAccess::new(AccountModelAccessMode::Denylist, vec!["gpt-start".into()])
                .unwrap(),
        ]
        .map(|policy| (complete, probe, retest, policy))
    });
    for (complete, probe, retest, model_access) in cases {
        let store = Arc::new(TrackingExecutionStore::default());
        let captures = Arc::new(RecordingCaptures::default());
        let providers = ProviderRegistry::new([Arc::new(QualityProvider {
            complete,
            probe,
            retest,
        }) as Arc<dyn Provider>])
        .unwrap();
        let target = ProviderAccountId::new("acct_start").unwrap();
        let ordinary_allowed = model_access.allows("gpt-start");
        let snapshot = start_snapshot().with_account_directory(Arc::new(
            RuntimeAccountDirectory::new(BTreeMap::from([
                (
                    target.clone(),
                    RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                        .with_model_access(model_access.clone()),
                ),
                (
                    ProviderAccountId::new("acct_other").unwrap(),
                    RuntimeAccount::new(ProviderKind::new("openai").unwrap(), BTreeSet::new())
                        .with_model_access(
                            AccountModelAccess::new(
                                AccountModelAccessMode::Denylist,
                                vec!["gpt-start".into()],
                            )
                            .unwrap(),
                        ),
                ),
            ])),
        ));
        let ordinary_scope = snapshot.all_account_scope();
        assert_eq!(
            snapshot.contains_public_model_for_scope(
                &PublicModelId::new("gpt-start").unwrap(),
                &ordinary_scope,
            ),
            ordinary_allowed,
        );
        let service = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot),
            store.clone(),
            providers,
            Arc::new(UnusedAdmissions),
            Arc::new(UnusedCircuits),
            Arc::new(UnusedContinuation),
            Arc::new(RecordingClientApiKeyUsage::default()),
        )
        .with_captures(captures.clone());
        let request = AccountProbeRequest {
            target: ProviderAccountId::new("acct_start").unwrap().into(),
            provider_kind: ProviderKind::new("openai").unwrap(),
            upstream_model: UpstreamModelId::new("gpt-start").unwrap(),
            operation: start_operation(),
        };
        if probe {
            let report = block_on(
                service.state_probe(request, gateway_core::lifecycle::CancellationToken::new()),
            );
            assert_eq!(
                report.verdict,
                if complete {
                    gateway_core::operation::quality_probe::StateProbeVerdict::Degraded
                } else {
                    gateway_core::operation::quality_probe::StateProbeVerdict::Inconclusive
                }
            );
        } else {
            let cancellation = gateway_core::lifecycle::CancellationToken::new();
            let result = block_on(if retest {
                service.quality_retest(request, cancellation)
            } else {
                service.quality_check(request, cancellation)
            });
            if complete {
                assert_eq!(result.unwrap().text.concat(), "fixture answer");
            } else {
                assert_eq!(
                    result.unwrap_err().kind(),
                    GatewayErrorKind::UpstreamUnavailable
                );
            }
        }
        let requests = store.requests.lock().unwrap();
        let expected = if probe && complete { 2 } else { 1 };
        assert_eq!(requests.len(), expected);
        for request in requests.iter() {
            assert_eq!(
                request
                    .deadline_at
                    .at()
                    .unwrap()
                    .duration_since(request.started_at)
                    .unwrap(),
                Duration::from_secs(if probe { 60 } else { 120 }),
            );
        }
        assert!(requests[0].client_api_key_id.is_none());
        assert_eq!(
            requests[0].request_kind.as_deref(),
            Some("account_quality_check")
        );
        assert_eq!(store.finalizations.lock().unwrap().len(), expected);
        assert_eq!(captures.0.load(Ordering::SeqCst), 0);
        assert_eq!(
            ordinary_scope.allows_model(&target, "gpt-start"),
            ordinary_allowed
        );
        assert_eq!(
            ordinary_scope
                .directory()
                .account(&target)
                .unwrap()
                .model_access(),
            &model_access,
        );
    }
}

#[test]
fn probe_failures_should_be_observable_without_a_model_request_row() {
    let store = Arc::new(TrackingExecutionStore::default());
    let providers = ProviderRegistry::new([
        Arc::new(FailingProvider { include_body: true }) as Arc<dyn Provider>
    ])
    .expect("provider registry");
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(probe_snapshot()),
        store.clone(),
        providers,
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );

    let error = block_on(
        service.probe(AccountProbeRequest {
            target: ProviderAccountId::new("acct_probe")
                .expect("account ID")
                .into(),
            provider_kind: ProviderKind::new("openai").expect("provider kind"),
            upstream_model: UpstreamModelId::new("gpt-probe").expect("model ID"),
            operation: probe_operation(),
        }),
    )
    .expect_err("the provider rejects every probe");

    assert_eq!(error.kind(), GatewayErrorKind::UpstreamUnavailable);
    assert_eq!(error.source(), AccountProbeErrorSource::Upstream);
    assert_eq!(error.send_state(), Some(UpstreamSendState::NotSent));
    let upstream = error
        .upstream_response()
        .expect("probe must preserve its request-local upstream response");
    assert_eq!(upstream.status(), 502);
    assert_eq!(
        upstream.content_type(),
        Some(b"application/json".as_slice())
    );
    assert_eq!(
        upstream.body(),
        Some(&Bytes::from_static(
            br#"{"error":{"message":"source upstream failure"}}"#
        )),
    );
    assert!(!format!("{error:?}").contains("source upstream failure"));
    assert!(!store.touched.load(Ordering::SeqCst));
    assert_eq!(store.probe_failures(), vec!["transport".to_owned()]);
}

#[test]
fn provider_local_probe_failure_should_remain_distinct_from_upstream() {
    let store = Arc::new(TrackingExecutionStore::default());
    let providers = ProviderRegistry::new([Arc::new(LocalFailingProvider) as Arc<dyn Provider>])
        .expect("provider registry");
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(probe_snapshot()),
        store,
        providers,
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );

    let error = block_on(
        service.probe(AccountProbeRequest {
            target: ProviderAccountId::new("acct_probe")
                .expect("account ID")
                .into(),
            provider_kind: ProviderKind::new("openai").expect("provider kind"),
            upstream_model: UpstreamModelId::new("gpt-probe").expect("model ID"),
            operation: probe_operation(),
        }),
    )
    .expect_err("the Provider rejects the probe before sending it");

    assert_eq!(error.source(), AccountProbeErrorSource::Provider);
    assert_eq!(error.send_state(), Some(UpstreamSendState::NotSent));
    assert!(error.upstream_response().is_none());
    assert_eq!(
        error.proxy_hint(),
        Some(gateway_core::error::ProxyConnectionHint::InvalidConfiguration)
    );
}

#[test]
fn probe_observation_store_failure_preserves_the_provider_error() {
    let store = Arc::new(TrackingExecutionStore {
        fail_probe_observation: AtomicBool::new(true),
        ..TrackingExecutionStore::default()
    });
    let providers = ProviderRegistry::new([Arc::new(FailingProvider {
        include_body: false,
    }) as Arc<dyn Provider>])
    .expect("provider registry");
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(probe_snapshot()),
        store.clone(),
        providers,
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );

    let error = block_on(
        service.probe(AccountProbeRequest {
            target: ProviderAccountId::new("acct_probe")
                .expect("account ID")
                .into(),
            provider_kind: ProviderKind::new("openai").expect("provider kind"),
            upstream_model: UpstreamModelId::new("gpt-probe").expect("model ID"),
            operation: probe_operation(),
        }),
    )
    .expect_err("the provider error must survive observation failure");

    assert_eq!(error.kind(), GatewayErrorKind::UpstreamUnavailable);
    assert!(!store.touched.load(Ordering::SeqCst));
    assert!(store.probe_failures().is_empty());
    let upstream = error.upstream_response().unwrap();
    assert_eq!(upstream.status(), 403);
    assert!(upstream.body().is_none());
    assert!(upstream.content_type().is_none());
}

struct FailingProvider {
    include_body: bool,
}

struct NativeCatalogProvider {
    fail: bool,
    protocol: &'static str,
}

#[async_trait]
impl Provider for NativeCatalogProvider {
    fn name(&self) -> &'static str {
        "openai"
    }
    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }
    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }
    async fn query_client_model_catalog(
        &self,
        _key: &gateway_core::policy::ClientApiKeyId,
        scope: &FrozenAccountScope,
        protocol: &str,
        version: &str,
    ) -> Result<
        Option<Vec<gateway_core::routing::ProviderModelDescriptor>>,
        gateway_core::routing::ProviderCatalogUnavailable,
    > {
        assert!(scope.allows(&ProviderAccountId::new("acct_start").expect("account")));
        assert!(!scope.allows(&ProviderAccountId::new("acct_other").expect("account")));
        assert_eq!(protocol, self.protocol);
        assert_eq!(version, if protocol == "codex" { "0.154.0" } else { "" });
        if self.fail {
            return Err(gateway_core::routing::ProviderCatalogUnavailable);
        }
        Ok(Some(
            ["gpt-new", "gpt-start"]
                .into_iter()
                .map(|id| gateway_core::routing::ProviderModelDescriptor {
                    model: UpstreamModelId::new(id).expect("id"),
                    feature_sources: BTreeMap::from([
                        (
                            gateway_core::operation::Feature::Daybreak(
                                gateway_protocol::request::Daybreak::Blue,
                            ),
                            vec![ProviderAccountId::new("acct_start").unwrap()],
                        ),
                        (
                            gateway_core::operation::Feature::Daybreak(
                                gateway_protocol::request::Daybreak::Red,
                            ),
                            vec![ProviderAccountId::new("acct_other").unwrap()],
                        ),
                    ]),
                    content: gateway_core::routing::ProviderModelContent::Native(
                        RawJsonPayload::new(
                            protocol,
                            serde_json::to_vec(&json!({"slug":id,"future":null}))
                                .expect("JSON")
                                .into(),
                        )
                        .expect("payload"),
                    ),
                })
                .collect(),
        ))
    }
    async fn execute(
        &self,
        _: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        panic!("catalog must not use metered execution")
    }
}

#[test]
fn client_catalog_only_projects_published_features_from_authorized_accounts() {
    use gateway_core::operation::Feature;
    use gateway_protocol::request::Daybreak;
    let blue = Feature::Daybreak(Daybreak::Blue);
    let red = Feature::Daybreak(Daybreak::Red);
    let original = start_snapshot();
    let kind = ProviderKind::new("openai").unwrap();
    for published in [vec![red], vec![blue, red]] {
        let mut caps = ModelCapabilities::new([OperationKind::Generate].into(), None);
        for &tier in &published {
            caps = caps.with_feature(tier, gateway_core::routing::SupportLevel::Native);
        }
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).unwrap(),
            AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                std::num::NonZeroU32::new(1).unwrap(),
                Duration::from_millis(1),
            ),
            vec![kind.clone()],
            vec![ProviderModel::new(
                kind.clone(),
                UpstreamModelId::new("gpt-start").unwrap(),
                caps,
            )],
            original.client_policies().cloned().collect(),
        )
        .unwrap()
        .with_model_mappings(BTreeMap::from([(
            "alias".to_owned(),
            "gpt-start".to_owned(),
        )]));
        let service = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot),
            Arc::new(TrackingExecutionStore::default()),
            ProviderRegistry::new([Arc::new(NativeCatalogProvider {
                fail: false,
                protocol: "codex",
            }) as Arc<dyn Provider>])
            .unwrap(),
            Arc::new(UnusedAdmissions),
            Arc::new(UnusedCircuits),
            Arc::new(UnusedContinuation),
            Arc::new(RecordingClientApiKeyUsage::default()),
        );
        let client = service.authenticate("sk_start_test").unwrap();
        let entries = block_on(service.client_model_catalog(&client, "codex", "0.154.0")).unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            let gateway_core::routing::PublicModelDescriptor::Native { features, .. } = entry
            else {
                panic!("native")
            };
            assert_eq!(
                features,
                published.iter().copied().filter(|f| *f == blue).collect()
            );
        }
    }
}

#[test]
fn client_catalog_forwards_scope_maps_whole_objects_and_omits_unroutable_models() {
    for (protocol, version, fail) in [
        ("codex", "0.154.0", false),
        ("codex", "0.154.0", true),
        ("genai", "", false),
        ("genai", "", true),
    ] {
        let snapshot = start_snapshot().with_model_mappings(BTreeMap::from([
            ("alias".to_owned(), "gpt-start".to_owned()),
            ("missing-alias".to_owned(), "unavailable-model".to_owned()),
        ]));
        let service = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(snapshot),
            Arc::new(TrackingExecutionStore::default()),
            ProviderRegistry::new([
                Arc::new(NativeCatalogProvider { fail, protocol }) as Arc<dyn Provider>
            ])
            .expect("registry"),
            Arc::new(UnusedAdmissions),
            Arc::new(UnusedCircuits),
            Arc::new(UnusedContinuation),
            Arc::new(RecordingClientApiKeyUsage::default()),
        );
        let client = service.authenticate("sk_start_test").expect("authenticate");
        let result = block_on(service.client_model_catalog(&client, protocol, version));
        if fail {
            assert!(
                result.is_err(),
                "native failure cannot use the global synthesized catalog"
            );
            continue;
        }
        let models = result.expect("models");
        let pairs = models
            .iter()
            .map(|entry| {
                let gateway_core::routing::PublicModelDescriptor::Native { model, payload, .. } =
                    entry
                else {
                    panic!("native required")
                };
                assert_eq!(payload.protocol(), protocol);
                (model.as_str(), payload.body())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            pairs.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["gpt-start", "alias"]
        );
        assert_eq!(pairs[0].1, pairs[1].1, "Core preserves alias payload bytes");
    }
}

#[test]
fn client_catalog_fallback_uses_only_authorized_reasoning_members() {
    use gateway_core::routing::{
        AccountModelMetadata, ModelPresentation, PublicModelDescriptor, ReasoningModelVariant,
    };
    let provider = ProviderKind::new("openai").unwrap();
    let account = ProviderAccountId::new("acct_start").unwrap();
    let other = ProviderAccountId::new("acct_other").unwrap();
    let caps = || ModelCapabilities::new([OperationKind::Generate].into(), None);
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).unwrap(),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            std::num::NonZeroU32::new(1).unwrap(),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        vec![
            ProviderModel::new(
                provider.clone(),
                UpstreamModelId::new("family").unwrap(),
                caps().with_reasoning_variants(BTreeMap::from([
                    (
                        "medium".into(),
                        ReasoningModelVariant {
                            model: UpstreamModelId::new("family-medium").unwrap(),
                            accounts: [account.clone()].into(),
                        },
                    ),
                    (
                        "high".into(),
                        ReasoningModelVariant {
                            model: UpstreamModelId::new("family-high").unwrap(),
                            accounts: [other.clone()].into(),
                        },
                    ),
                ])),
            )
            .with_presentation(
                ModelPresentation::default()
                    .with_reasoning(Some("high".into()), vec!["medium".into(), "high".into()]),
            ),
            ProviderModel::new(
                provider.clone(),
                UpstreamModelId::new("family-medium").unwrap(),
                caps().with_account_metadata(BTreeMap::from([(
                    account,
                    AccountModelMetadata {
                        agent_listing: Default::default(),
                        context_window_tokens: Some(1000),
                        max_context_window_tokens: Some(1500),
                        image_input: true,
                        description: Some("Scoped model".into()),
                        max_output_tokens: Some(100),
                    },
                )])),
            ),
            ProviderModel::new(
                provider.clone(),
                UpstreamModelId::new("family-high").unwrap(),
                caps().with_account_metadata(BTreeMap::from([(
                    other,
                    AccountModelMetadata::default(),
                )])),
            ),
        ],
        vec![ClientPolicy::new(
            ClientApiKeyId::new("key_catalog_scope").unwrap(),
            PlaintextClientApiKey::new("sk_catalog_scope").unwrap(),
            account_scope(&provider, "acct_start"),
            true,
            RateLimits::unlimited(),
        )],
    )
    .unwrap()
    .with_model_mappings(BTreeMap::from([("alias".into(), "family".into())]));
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::new([
            Arc::new(FailingProvider { include_body: true }) as Arc<dyn Provider>
        ])
        .unwrap(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service.authenticate("sk_catalog_scope").unwrap();
    let models = block_on(service.client_model_catalog(&client, "codex", "0.154.0")).unwrap();
    assert_eq!(models.len(), 2);
    for model in models {
        let PublicModelDescriptor::Adapted(profile) = model else {
            panic!("adapted catalog expected")
        };
        assert!(["family", "alias"].contains(&profile.model().as_str()));
        let presentation = profile.presentation();
        assert_eq!(presentation.supported_reasoning_efforts(), ["medium"]);
        assert_eq!(presentation.default_reasoning_effort(), Some("medium"));
        assert_eq!(presentation.context_window_tokens(), Some(1000));
        assert_eq!(presentation.max_context_window_tokens(), Some(1500));
        assert!(presentation.image_input());
        assert_eq!(presentation.description(), Some("Scoped model"));
    }
}

#[async_trait]
impl Provider for FailingProvider {
    fn name(&self) -> &'static str {
        "openai"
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
        _request: ProviderRequest,
        _context: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        if !self.include_body {
            return Err(ProviderError::new(
                ProviderErrorKind::PermissionDenied,
                UpstreamSendState::Sent,
            )
            .with_status(403));
        }
        Err(
            ProviderError::new(ProviderErrorKind::Transport, UpstreamSendState::NotSent)
                .with_client_visible_upstream_response(ClientVisibleUpstreamResponse::new(
                    502,
                    Some(b"application/json".to_vec()),
                    Bytes::from_static(br#"{"error":{"message":"source upstream failure"}}"#),
                )),
        )
    }
}

struct LocalFailingProvider;

#[async_trait]
impl Provider for LocalFailingProvider {
    fn name(&self) -> &'static str {
        "openai"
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
        _: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        Err(
            ProviderError::new(ProviderErrorKind::Unsupported, UpstreamSendState::NotSent)
                .with_diagnostic(
                    gateway_core::error::ProviderDiagnostic::new(
                        "Unsupported account proxy configuration",
                    )
                    .with_proxy_hint(
                        gateway_core::error::ProxyConnectionHint::InvalidConfiguration,
                    ),
                ),
        )
    }
}

struct ColdFailingProvider {
    requested_model: Option<PublicModelId>,
}

#[async_trait]
impl Provider for ColdFailingProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }

    fn request_observation(&self, _: &Operation, _: &ClientApiKeyId) -> ProviderRequestObservation {
        ProviderRequestObservation {
            requested_model: self.requested_model.clone(),
            ..Default::default()
        }
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        request: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let metadata = ProviderCallMetadata::for_provider_endpoint(
            request.candidate().provider().clone(),
            ProviderAccountId::new("acct_usage").expect("account"),
            UpstreamTransport::new("http_json").expect("transport"),
        );
        Ok(ProviderStream::new(
            metadata,
            futures::stream::once(async {
                Err(ProviderError::new(
                    ProviderErrorKind::Transport,
                    UpstreamSendState::NotSent,
                ))
            }),
            (),
        ))
    }
}

#[test]
fn successful_authentication_should_record_client_key_usage() {
    let usage = Arc::new(RecordingClientApiKeyUsage::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(client_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        usage.clone(),
    );

    service
        .authenticate("sk_usage_test")
        .expect("successful authentication");

    assert_eq!(usage.recorded(), vec!["key_usage_test".to_owned()]);
}

#[test]
fn provider_endpoint_should_persist_its_real_v1_endpoint() {
    assert_provider_endpoint_observation(None);
    assert_provider_endpoint_observation(Some("gpt-image-2"));
}

fn assert_provider_endpoint_observation(model: Option<&str>) {
    let store = Arc::new(TrackingExecutionStore::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(client_snapshot()),
        store.clone(),
        ProviderRegistry::new([Arc::new(ColdFailingProvider {
            requested_model: model.map(|model| PublicModelId::new(model).expect("model")),
        }) as Arc<dyn Provider>])
        .expect("provider registry"),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_usage_test")
        .expect("authenticated client");
    let operation = Operation::GenerateImage(ImageRequest::from_raw_json(
        ImageRequestKind::Generation,
        RawJsonPayload::new(
            "openai",
            Bytes::from_static(br#"{"model":"gpt-image-2","prompt":"hello"}"#),
        )
        .expect("image payload"),
    ));

    let mut started = block_on(service.start_provider_endpoint(StartProviderExecution {
        upstream_model: None,
        client,
        provider: ProviderKind::new("openai").expect("provider"),
        operation,
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/images/generations".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }))
    .expect("provider endpoint request should start without a text catalog entry");

    let error = block_on(started.session.collect_uncommitted())
        .expect_err("the cold provider stops execution after persistence");
    assert_eq!(
        store.model_request_endpoints(),
        vec!["/v1/images/generations".to_owned()],
        "execution error: {error:?}"
    );
    assert_eq!(store.requested_models(), vec![model.map(str::to_owned)]);
    let upstream_models = store.upstream_models();
    assert!(!upstream_models.is_empty());
    assert!(upstream_models.iter().all(Option::is_none));
}

#[test]
fn circuit_store_failure_should_fail_open_during_request_start() {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(FailingDecisionCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");

    let started = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::new("gpt-start").expect("public model"),
        operation: start_operation(),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }))
    .expect("recoverable circuit state must not reject the request");

    assert!(!started.session.is_finalized());
}

#[test]
fn slow_circuit_store_should_time_out_and_fail_open_during_request_start() {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(PendingDecisionCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");
    let started_at = Instant::now();

    let started = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::new("gpt-start").expect("public model"),
        operation: start_operation(),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }))
    .expect("slow recoverable circuit state must not reject the request");

    assert!(started_at.elapsed() < Duration::from_secs(2));
    assert!(!started.session.is_finalized());
}

#[test]
fn known_catalog_should_reject_a_model_that_the_provider_did_not_publish() {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");
    let model = "gpt-future-not-in-catalog";

    let result = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::from_client_wire(model).expect("client model"),
        operation: start_operation_for_model(model),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }));
    let Err(error) = result else {
        panic!("a known provider catalog must be authoritative for model availability");
    };

    assert_eq!(
        (error.kind(), error.client_message()),
        (
            GatewayErrorKind::ModelNotFound,
            "Model unavailable for this API key. Check the model name.",
        )
    );
}

#[test]
fn compact_start_should_reject_an_unpublished_model_before_admission() {
    let store = Arc::new(TrackingExecutionStore::default());
    let admissions = Arc::new(Admissions::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        store.clone(),
        ProviderRegistry::default(),
        admissions.clone(),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let result =
        block_on(service.start(compact_start_request(&service, "gpt-future-not-in-catalog")));
    let Err(error) = result else {
        panic!("compact must not bypass the model catalog");
    };
    assert_eq!(error.kind(), GatewayErrorKind::ModelNotFound);
    assert!(
        admissions
            .limits
            .lock()
            .expect("admission limits")
            .is_empty()
    );
    assert!(!store.touched.load(Ordering::SeqCst));
}

#[test]
fn compact_start_should_reject_a_key_without_an_enabled_account_group() {
    use gateway_core::routing::{AccountGroupId, RoutingGroupSnapshot};

    let provider = ProviderKind::new("openai").expect("provider");
    let group = AccountGroupId::new("grp_11111111111111111111111111111111").expect("group");
    let directory = Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
        ProviderAccountId::new("acct_start").expect("account"),
        RuntimeAccount::new(provider.clone(), BTreeSet::from([group.clone()])),
    )])));
    let scope = Arc::new(FrozenAccountScope::new(
        directory,
        ClientRoutingScope::restricted(
            vec![RoutingGroupSnapshot::new(
                group,
                "Disabled group".to_owned(),
            )],
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .expect("restricted scope"),
    ));
    let snapshot = RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("revision"),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            std::num::NonZeroU32::new(1).expect("concurrency"),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        vec![ProviderModel::new(
            provider,
            UpstreamModelId::new("gpt-start").expect("model"),
            ModelCapabilities::new(BTreeSet::from([OperationKind::Compact]), None),
        )],
        vec![ClientPolicy::new(
            ClientApiKeyId::new("key_start_test").expect("key"),
            PlaintextClientApiKey::new("sk_start_test").expect("plaintext key"),
            scope,
            true,
            RateLimits::unlimited(),
        )],
    )
    .expect("snapshot");
    let store = Arc::new(TrackingExecutionStore::default());
    let admissions = Arc::new(Admissions::default());
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        store.clone(),
        ProviderRegistry::default(),
        admissions.clone(),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let result = block_on(service.start(compact_start_request(&service, "gpt-start")));
    let Err(error) = result else {
        panic!("compact must not escape the client's account scope");
    };
    assert_eq!(error.kind(), GatewayErrorKind::NoAvailableProvider);
    assert!(
        admissions
            .limits
            .lock()
            .expect("admission limits")
            .is_empty()
    );
    assert!(!store.touched.load(Ordering::SeqCst));
}

fn compact_start_request(service: &DefaultExecutionService, model: &str) -> StartExecution {
    use gateway_core::operation::{CompactRequest, RawJsonPayload};

    let body = json!({"model":model,"input":[]});
    StartExecution {
        client: service.authenticate("sk_start_test").expect("client"),
        public_model: PublicModelId::from_client_wire(model).expect("model"),
        operation: Operation::Compact(CompactRequest::from_raw_json(
            RawJsonPayload::new(
                "openai",
                bytes::Bytes::from(serde_json::to_vec(&body).expect("compact JSON")),
            )
            .expect("payload"),
        )),
        metadata: ExecutionRequestMetadata {
            protocol: "openai".to_owned(),
            endpoint: "/v1/responses/compact".to_owned(),
            transport: ClientTransport::HttpJson,
            stream: false,
            client_ip: None,
            user_agent: None,
            previous_response_id: None,
        },
    }
}

#[test]
fn continuation_owned_by_another_client_api_key_should_fail_closed() {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(RejectedContinuation::OwnershipMismatch),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");

    let result = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::new("gpt-start").expect("public model"),
        operation: start_operation(),
        metadata: execution_metadata_with_continuation(),
    }));
    let Err(error) = result else {
        panic!("cross-client continuation must be rejected");
    };

    assert_eq!(error.kind(), GatewayErrorKind::PolicyDenied);
}

#[test]
fn invalid_continuation_record_should_not_be_forwarded_as_an_external_handle() {
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(start_snapshot()),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::default(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(RejectedContinuation::InvalidData),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let client = service
        .authenticate("sk_start_test")
        .expect("authenticated client");

    let result = block_on(service.start(StartExecution {
        client,
        public_model: PublicModelId::new("gpt-start").expect("public model"),
        operation: start_operation(),
        metadata: execution_metadata_with_continuation(),
    }));
    let Err(error) = result else {
        panic!("invalid continuation state must be rejected");
    };

    assert_eq!(error.kind(), GatewayErrorKind::Internal);
}

fn execution_metadata_with_continuation() -> ExecutionRequestMetadata {
    ExecutionRequestMetadata {
        protocol: "openai".to_owned(),
        endpoint: "/v1/responses".to_owned(),
        transport: ClientTransport::HttpJson,
        stream: false,
        client_ip: None,
        user_agent: None,
        previous_response_id: Some(PreviousResponseId::new("response-private")),
    }
}

#[derive(Default)]
struct RecordingClientApiKeyUsage {
    ids: Mutex<Vec<String>>,
}

impl RecordingClientApiKeyUsage {
    fn recorded(&self) -> Vec<String> {
        self.ids.lock().expect("recorded API Key IDs").clone()
    }
}

impl ClientApiKeyUsageSink for RecordingClientApiKeyUsage {
    fn record_used(&self, key_id: &ClientApiKeyId) {
        self.ids
            .lock()
            .expect("recorded API Key IDs")
            .push(key_id.as_str().to_owned());
    }
}

#[derive(Default)]
struct TrackingExecutionStore {
    key_rejections: Mutex<Vec<KeyLimitRejection>>,
    touched: AtomicBool,
    probe_failures: Mutex<Vec<String>>,
    requests: Mutex<Vec<NewModelRequest>>,
    attempts: Mutex<Vec<AttemptRecord>>,
    finalizations: Mutex<Vec<ModelRequestFinalization>>,
    create_gate: Mutex<Option<oneshot::Receiver<()>>>,
    finalize_gate: Mutex<Option<oneshot::Receiver<()>>>,
    creates: AtomicUsize,
    finalizes: AtomicUsize,
    fail_probe_observation: AtomicBool,
    operational_failures: Mutex<Vec<gateway_core::diagnostics::OperationalFailure>>,
    stall_operational_diagnostics: bool,
}

impl TrackingExecutionStore {
    fn touch(&self) {
        self.touched.store(true, Ordering::SeqCst);
    }

    fn probe_failures(&self) -> Vec<String> {
        self.probe_failures
            .lock()
            .expect("probe failures lock")
            .clone()
    }

    fn model_request_endpoints(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("model requests lock")
            .iter()
            .map(|request| request.endpoint.clone())
            .collect()
    }

    fn requested_models(&self) -> Vec<Option<String>> {
        self.requests
            .lock()
            .expect("model requests lock")
            .iter()
            .map(|request| {
                request
                    .requested_model
                    .as_ref()
                    .map(|model| model.as_str().to_owned())
            })
            .collect()
    }

    fn upstream_models(&self) -> Vec<Option<String>> {
        self.attempts
            .lock()
            .expect("attempts lock")
            .iter()
            .map(|attempt| {
                attempt
                    .upstream_model_id
                    .as_ref()
                    .map(|model| model.as_str().to_owned())
            })
            .collect()
    }
}

#[async_trait]
impl ExecutionStore for TrackingExecutionStore {
    async fn record_key_limit_rejection(
        &self,
        rejection: KeyLimitRejection,
    ) -> Result<(), StoreError> {
        self.key_rejections.lock().unwrap().push(rejection);
        Ok(())
    }

    async fn record_operational_failure(
        &self,
        failure: gateway_core::diagnostics::OperationalFailure,
    ) -> Result<(), StoreError> {
        self.operational_failures.lock().unwrap().push(failure);
        if self.stall_operational_diagnostics {
            futures::future::pending::<()>().await;
        }
        Ok(())
    }
    async fn create_model_request(&self, request: NewModelRequest) -> Result<(), StoreError> {
        self.touch();
        self.creates.fetch_add(1, Ordering::SeqCst);
        let gate = self.create_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.await.expect("create model request gate");
        }
        self.requests
            .lock()
            .expect("model requests lock")
            .push(request);
        Ok(())
    }

    async fn record_attempt(&self, attempt: AttemptRecord) -> Result<(), StoreError> {
        self.touch();
        self.attempts.lock().expect("attempts lock").push(attempt);
        Ok(())
    }

    async fn mark_send_state(
        &self,
        _: &ModelRequestId,
        _: UpstreamSendState,
    ) -> Result<(), StoreError> {
        self.touch();
        Ok(())
    }

    async fn mark_downstream_committed(
        &self,
        _: &ModelRequestId,
        _: SystemTime,
        _: Option<u16>,
    ) -> Result<(), StoreError> {
        self.touch();
        Ok(())
    }

    async fn record_client_status(&self, _: &ModelRequestId, _: u16) -> Result<(), StoreError> {
        self.touch();
        Ok(())
    }

    async fn record_intermediate_failure(&self, _: IntermediateFailure) -> Result<(), StoreError> {
        self.touch();
        Ok(())
    }

    async fn record_probe_failure(&self, failure: ProbeFailure) -> Result<(), StoreError> {
        if self.fail_probe_observation.load(Ordering::SeqCst) {
            return Err(StoreError::new(StoreErrorKind::Unavailable));
        }
        self.probe_failures
            .lock()
            .expect("probe failures lock")
            .push(failure.error.kind().as_str().to_owned());
        Ok(())
    }

    async fn finalize_model_request(
        &self,
        finalization: ModelRequestFinalization,
    ) -> Result<(), StoreError> {
        self.touch();
        self.finalizes.fetch_add(1, Ordering::SeqCst);
        let gate = self.finalize_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.await.expect("finalize model request gate");
        }
        self.finalizations
            .lock()
            .expect("finalizations lock")
            .push(finalization);
        Ok(())
    }

    async fn recover_expired(&self, _: SystemTime) -> Result<RecoveryReport, StoreError> {
        self.touch();
        Ok(RecoveryReport::default())
    }
}

struct UnusedAdmissions;

impl ClientAdmissionPort for UnusedAdmissions {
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

struct UnusedCircuits;

impl ProviderCircuitPort for UnusedCircuits {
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

struct CountingCircuits {
    decisions: Arc<AtomicUsize>,
}

impl ProviderCircuitPort for CountingCircuits {
    fn decision<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
        self.decisions.fetch_add(1, Ordering::SeqCst);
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

struct FailingDecisionCircuits;

impl ProviderCircuitPort for FailingDecisionCircuits {
    fn decision<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
        Box::pin(async { Err(ProviderCircuitError) })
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

struct PendingDecisionCircuits;

impl ProviderCircuitPort for PendingDecisionCircuits {
    fn decision<'a>(
        &'a self,
        _: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
        Box::pin(futures::future::pending())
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

struct UnusedContinuation;

impl NativeContinuationPort for UnusedContinuation {
    fn resolve<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a PreviousResponseId,
    ) -> BoxFuture<'a, Result<Option<NativeContinuationPin>, NativeContinuationStoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn record<'a>(
        &'a self,
        _: NativeContinuationPin,
    ) -> BoxFuture<'a, Result<(), NativeContinuationStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

enum RejectedContinuation {
    OwnershipMismatch,
    InvalidData,
}

impl NativeContinuationPort for RejectedContinuation {
    fn resolve<'a>(
        &'a self,
        _: &'a ClientApiKeyId,
        _: &'a PreviousResponseId,
    ) -> BoxFuture<'a, Result<Option<NativeContinuationPin>, NativeContinuationStoreError>> {
        Box::pin(async move {
            Err(match self {
                Self::OwnershipMismatch => NativeContinuationStoreError::ownership_mismatch(),
                Self::InvalidData => NativeContinuationStoreError::invalid_data("invalid record"),
            })
        })
    }

    fn record<'a>(
        &'a self,
        _: NativeContinuationPin,
    ) -> BoxFuture<'a, Result<(), NativeContinuationStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

fn account_scope(provider: &ProviderKind, account_id: &str) -> Arc<FrozenAccountScope> {
    Arc::new(FrozenAccountScope::new(
        Arc::new(RuntimeAccountDirectory::new(BTreeMap::from([(
            ProviderAccountId::new(account_id).expect("account ID"),
            RuntimeAccount::new(provider.clone(), BTreeSet::new()),
        )]))),
        ClientRoutingScope::all_accounts(),
    ))
}

fn probe_snapshot() -> RuntimeSnapshot {
    let provider = ProviderKind::new("openai").expect("provider kind");
    let capabilities =
        ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(16_000));
    RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("config revision"),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            std::num::NonZeroU32::new(1).expect("concurrency"),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        vec![ProviderModel::new(
            provider,
            UpstreamModelId::new("gpt-probe").expect("model ID"),
            capabilities,
        )],
        Vec::new(),
    )
    .expect("probe snapshot")
}

fn client_snapshot() -> RuntimeSnapshot {
    let provider = ProviderKind::new("openai").expect("provider kind");
    RuntimeSnapshot::new(
        ConfigRevision::new(1).expect("config revision"),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            std::num::NonZeroU32::new(1).expect("concurrency"),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        Vec::new(),
        vec![ClientPolicy::new(
            ClientApiKeyId::new("key_usage_test").expect("client API key ID"),
            PlaintextClientApiKey::new("sk_usage_test").expect("plaintext client API key"),
            account_scope(&provider, "acct_usage"),
            true,
            RateLimits::unlimited(),
        )],
    )
    .expect("client snapshot")
}

fn start_snapshot() -> RuntimeSnapshot {
    start_snapshot_with_policy(1, true, RateLimits::unlimited())
}

fn start_snapshot_with_policy(revision: u64, enabled: bool, limits: RateLimits) -> RuntimeSnapshot {
    start_snapshot_with_image_policy(revision, enabled, limits, true)
}

fn start_snapshot_with_image_policy(
    revision: u64,
    enabled: bool,
    limits: RateLimits,
    allowed: bool,
) -> RuntimeSnapshot {
    let provider = ProviderKind::new("openai").expect("provider kind");
    start_snapshot_with_scope(
        revision,
        enabled,
        limits,
        Arc::new(
            account_scope(&provider, "acct_start")
                .as_ref()
                .clone()
                .with_image_generation(allowed),
        ),
    )
}

fn start_snapshot_with_scope(
    revision: u64,
    enabled: bool,
    limits: RateLimits,
    scope: Arc<FrozenAccountScope>,
) -> RuntimeSnapshot {
    let provider = ProviderKind::new("openai").expect("provider kind");
    let capabilities =
        ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(16_000))
            .with_feature(
                gateway_core::operation::Feature::Tools,
                gateway_core::routing::SupportLevel::Native,
            )
            .with_feature(
                gateway_core::operation::Feature::Vision,
                gateway_core::routing::SupportLevel::Native,
            );
    RuntimeSnapshot::new(
        ConfigRevision::new(revision).expect("config revision"),
        AccountSelectionPolicy::new(
            RotationStrategy::Smart,
            std::num::NonZeroU32::new(1).expect("concurrency"),
            Duration::from_millis(1),
        ),
        vec![provider.clone()],
        vec![ProviderModel::new(
            provider,
            UpstreamModelId::new("gpt-start").expect("model ID"),
            capabilities,
        )],
        vec![
            ClientPolicy::new(
                ClientApiKeyId::new("key_start_test").expect("client API key ID"),
                PlaintextClientApiKey::new("sk_start_test").expect("plaintext client API key"),
                scope,
                enabled,
                limits,
            )
            .with_name_snapshot(Some("queue-test".into())),
        ],
    )
    .expect("start snapshot")
}

fn probe_operation() -> Operation {
    let body = json!({
        "model": "gpt-probe",
        "input": [{"type": "message", "role": "user", "content": "ping"}],
    });
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("request object").clone())
            .expect("OpenAI payload"),
    ))
}

#[test]
fn image_policy_rejects_generation_before_admission_but_preserves_image_input() {
    for transport in [
        ClientTransport::HttpJson,
        ClientTransport::HttpSse,
        ClientTransport::WebSocket,
    ] {
        let admissions = Arc::new(Admissions::default());
        let store = Arc::new(TrackingExecutionStore::default());
        let service = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(start_snapshot_with_image_policy(
                1,
                true,
                RateLimits::unlimited(),
                false,
            )),
            store.clone(),
            ProviderRegistry::new([
                Arc::new(FailingProvider { include_body: true }) as Arc<dyn Provider>
            ])
            .unwrap(),
            admissions.clone(),
            Arc::new(UnusedCircuits),
            Arc::new(UnusedContinuation),
            Arc::new(RecordingClientApiKeyUsage::default()),
        );
        let mut start = request(&service, transport);
        start.operation = Operation::Generate(GenerateRequest::from_protocol_payload(
            ProtocolPayload::json_object(
                "openai",
                json!({"model":"gpt-start", "input":"draw", "tools":[{"type":"image_generation"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap(),
        ));
        let Err(error) = block_on(service.start(start)) else {
            panic!("image generation must be denied")
        };
        assert_eq!(error.kind(), GatewayErrorKind::PolicyDenied);
        assert!(admissions.limits.lock().unwrap().is_empty());
        assert!(!store.touched.load(Ordering::SeqCst));
        let mut start = request(&service, transport);
        start.operation = Operation::Generate(GenerateRequest::from_protocol_payload(ProtocolPayload::json_object("openai", json!({"model":"gpt-start", "input":[{"role":"user","content":[{"type":"input_image","image_url":"https://fixture.invalid/image.png"}]}]}).as_object().unwrap().clone()).unwrap()));
        let started = block_on(service.start(start)).expect("ordinary image input remains allowed");
        drop(started);
    }
}

struct RetryTestProvider {
    calls: Mutex<Vec<Vec<ProviderAccountId>>>,
}

#[async_trait]
impl Provider for RetryTestProvider {
    fn name(&self) -> &'static str {
        "openai"
    }
    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }
    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(vec![])
    }
    async fn execute(
        &self,
        request: ProviderRequest,
        attempt: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let mut calls = self.calls.lock().unwrap();
        calls.push(
            attempt
                .account_scope()
                .unwrap()
                .allowed_account_ids()
                .cloned()
                .collect(),
        );
        if calls.len() > 1 {
            return Err(ProviderError::new(
                ProviderErrorKind::NoEligibleAccount,
                UpstreamSendState::NotSent,
            ));
        }
        let candidate = request.candidate();
        let metadata = ProviderCallMetadata::new(
            candidate.provider().clone(),
            candidate.upstream_model().cloned().unwrap(),
            calls[0][0].clone(),
            UpstreamTransport::new("http").unwrap(),
        );
        Ok(ProviderStream::new(
            metadata,
            futures::stream::iter([Err(ProviderError::new(
                ProviderErrorKind::Transport,
                UpstreamSendState::NotSent,
            )
            .with_replay_safe())]),
            (),
        ))
    }
}

#[test]
fn generation_and_retry_use_only_groups_authorizing_the_entire_operation() {
    use gateway_core::account::GroupPermissions;
    use gateway_core::routing::{AccountGroupId, RoutingGroupSnapshot};
    let images = AccountGroupId::new("grp_11111111111111111111111111111111").unwrap();
    let agents = AccountGroupId::new("grp_22222222222222222222222222222222").unwrap();
    let openai = ProviderKind::new("openai").unwrap();
    let first = ProviderAccountId::new("acct_openai").unwrap();
    let second = ProviderAccountId::new("acct_subagent").unwrap();
    let directory = RuntimeAccountDirectory::new(
        [
            (
                first.clone(),
                RuntimeAccount::new(openai.clone(), [images.clone()].into()),
            ),
            (
                second.clone(),
                RuntimeAccount::new(openai.clone(), [agents.clone()].into()),
            ),
        ]
        .into(),
    )
    .with_group_permissions(
        [
            (
                images.clone(),
                GroupPermissions {
                    subagents: false,
                    ..Default::default()
                },
            ),
            (
                agents.clone(),
                GroupPermissions {
                    image_generation: false,
                    ..Default::default()
                },
            ),
        ]
        .into(),
    );
    let scope = ClientRoutingScope::restricted(
        vec![
            RoutingGroupSnapshot::new(images.clone(), "Images".to_owned()),
            RoutingGroupSnapshot::new(agents.clone(), "Agents".to_owned()),
        ],
        [images, agents].into(),
        [openai].into(),
    )
    .unwrap();
    let directory = Arc::new(directory);
    let snapshot = start_snapshot_with_scope(
        1,
        true,
        RateLimits::unlimited(),
        Arc::new(FrozenAccountScope::new(Arc::clone(&directory), scope)),
    )
    .with_account_directory(directory);
    let handle = RuntimeSnapshotHandle::new(snapshot);
    for (image, agent, expected) in [
        (false, false, vec![first.clone(), second.clone()]),
        (true, false, vec![first]),
        (false, true, vec![second]),
        (true, true, vec![]),
    ] {
        for transport in [
            ClientTransport::HttpJson,
            ClientTransport::HttpSse,
            ClientTransport::WebSocket,
        ] {
            block_on(async {
                let provider = Arc::new(RetryTestProvider {
                    calls: Mutex::default(),
                });
                let service = DefaultExecutionService::new(
                    handle.clone(),
                    Arc::new(TrackingExecutionStore::default()),
                    ProviderRegistry::new([provider.clone() as Arc<dyn Provider>]).unwrap(),
                    Arc::new(Admissions::default()),
                    Arc::new(UnusedCircuits),
                    Arc::new(UnusedContinuation),
                    Arc::new(RecordingClientApiKeyUsage::default()),
                );
                let mut input = request(&service, transport);
                let mut body = json!({"model":"gpt-start","input":"test"});
                if image {
                    body["tools"] = json!([{"type":"image_generation"}]);
                }
                if agent {
                    body["client_metadata"] = json!({"x-openai-subagent":"collab_spawn"});
                }
                input.operation = Operation::Generate(GenerateRequest::from_protocol_payload(
                    ProtocolPayload::json_object("openai", body.as_object().unwrap().clone())
                        .unwrap(),
                ));
                let result = service.start(input).await;
                if expected.is_empty() {
                    assert!(
                        matches!(result, Err(error) if error.kind() == GatewayErrorKind::PolicyDenied)
                    );
                    assert!(provider.calls.lock().unwrap().is_empty());
                } else {
                    let mut started = result
                        .unwrap_or_else(|error| panic!("image={image}, agent={agent}: {error:?}"));
                    assert!(started.session.collect_uncommitted().await.is_err());
                    assert_eq!(
                        *provider.calls.lock().unwrap(),
                        [expected.clone(), expected.clone()]
                    );
                }
            });
        }
    }
}

fn start_operation() -> Operation {
    start_operation_for_model("gpt-start")
}

fn start_operation_for_model(model: &str) -> Operation {
    let body = json!({
        "model": model,
        "input": [{"type": "message", "role": "user", "content": "ping"}],
    });
    Operation::Generate(GenerateRequest::from_protocol_payload(
        ProtocolPayload::json_object("openai", body.as_object().expect("request object").clone())
            .expect("OpenAI payload"),
    ))
}

mod failure_isolation {
    use super::*;
    use gateway_core::event::{GatewayEvent, ProviderEvent, ResponseMeta};

    #[derive(Default)]
    struct BlockedCircuits {
        decisions: AtomicUsize,
        failures: AtomicUsize,
        successes: AtomicUsize,
    }

    impl ProviderCircuitPort for BlockedCircuits {
        fn decision<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<ProviderCircuitDecision, ProviderCircuitError>> {
            self.decisions.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(ProviderCircuitDecision::BlockedUntil(
                    SystemTime::now() + Duration::from_secs(60),
                ))
            })
        }

        fn observe_failure<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
            self.failures.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }

        fn observe_success<'a>(
            &'a self,
            _: &'a ProviderKind,
        ) -> BoxFuture<'a, Result<(), ProviderCircuitError>> {
            self.successes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    struct FailThenSucceed {
        failure: ProviderErrorKind,
        selected: Mutex<Vec<ProviderAccountId>>,
        contexts: Mutex<Vec<AttemptContext>>,
    }

    #[async_trait]
    impl Provider for FailThenSucceed {
        fn name(&self) -> &'static str {
            "openai"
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
            let mut selected = self.selected.lock().unwrap();
            let first = selected.is_empty();
            let account =
                ProviderAccountId::new(if first { "acct_failed" } else { "acct_start" }).unwrap();
            if context.is_diagnostic_required_account() {
                assert_eq!(context.required_account(), Some(&account));
            }
            assert!(!context.excluded_accounts().contains(&account));
            selected.push(account.clone());
            self.contexts.lock().unwrap().push(context);
            let model = request.candidate().upstream_model().unwrap().clone();
            let metadata = ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                model.clone(),
                account,
                UpstreamTransport::new("http_sse").unwrap(),
            );
            let events = if first {
                vec![Err(ProviderError::new(
                    self.failure,
                    UpstreamSendState::NotSent,
                ))]
            } else {
                let response = ResponseMeta::new("resp_healthy", model.as_str());
                vec![
                    Ok(ProviderEvent::canonical(GatewayEvent::Started(
                        response.clone(),
                    ))),
                    Ok(ProviderEvent::canonical(GatewayEvent::Completed(response))),
                ]
            };
            Ok(ProviderStream::new(
                metadata,
                futures::stream::iter(events),
                (),
            ))
        }
    }

    fn complete_ordinary_request(service: &DefaultExecutionService) -> ModelRequestId {
        let mut started =
            block_on(service.start(request(service, ClientTransport::HttpJson))).unwrap();
        let events = block_on(started.session.collect_uncommitted())
            .expect("ordinary request must complete successfully");
        assert!(events.iter().any(|event| {
            event
                .canonical_facts()
                .iter()
                .any(|fact| matches!(fact, GatewayEvent::Completed(_)))
        }));
        block_on(started.session.commit_downstream(Some(200))).unwrap();
        block_on(started.session.detach_finalize());
        started.request_id
    }

    fn verify_isolation(diagnostic: bool) {
        for failure in [
            ProviderErrorKind::Transport,
            ProviderErrorKind::Timeout,
            ProviderErrorKind::Protocol,
            ProviderErrorKind::Unavailable,
        ] {
            let provider = ProviderKind::new("openai").unwrap();
            let scope = Arc::new(FrozenAccountScope::new(
                Arc::new(RuntimeAccountDirectory::new(
                    ["acct_failed", "acct_start"]
                        .into_iter()
                        .map(|id| {
                            (
                                ProviderAccountId::new(id).unwrap(),
                                RuntimeAccount::new(provider.clone(), BTreeSet::new()),
                            )
                        })
                        .collect(),
                )),
                ClientRoutingScope::all_accounts(),
            ));
            let snapshot = RuntimeSnapshot::new(
                ConfigRevision::new(1).unwrap(),
                AccountSelectionPolicy::new(
                    RotationStrategy::Smart,
                    std::num::NonZeroU32::new(1).unwrap(),
                    Duration::from_millis(1),
                ),
                vec![provider.clone()],
                vec![ProviderModel::new(
                    provider.clone(),
                    UpstreamModelId::new("gpt-start").unwrap(),
                    ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), Some(16_000)),
                )],
                vec![ClientPolicy::new(
                    ClientApiKeyId::new("key_start_test").unwrap(),
                    PlaintextClientApiKey::new("sk_start_test").unwrap(),
                    scope,
                    true,
                    RateLimits::unlimited(),
                )],
            )
            .unwrap();
            let upstream = Arc::new(FailThenSucceed {
                failure,
                selected: Mutex::default(),
                contexts: Mutex::default(),
            });
            let circuits = Arc::new(BlockedCircuits::default());
            let service = DefaultExecutionService::new(
                RuntimeSnapshotHandle::new(snapshot),
                Arc::new(TrackingExecutionStore::default()),
                ProviderRegistry::new([upstream.clone() as Arc<dyn Provider>]).unwrap(),
                Arc::new(UnusedAdmissions),
                circuits.clone(),
                Arc::new(UnusedContinuation),
                Arc::new(RecordingClientApiKeyUsage::default()),
            );
            if diagnostic {
                let error = block_on(service.probe(AccountProbeRequest {
                    target: ProviderAccountId::new("acct_failed").unwrap().into(),
                    provider_kind: provider,
                    upstream_model: UpstreamModelId::new("gpt-start").unwrap(),
                    operation: start_operation(),
                }))
                .expect_err("a fixed-account diagnostic must not recover through another account");
                assert_eq!(error.send_state(), Some(UpstreamSendState::NotSent));
                assert_eq!(
                    *upstream.selected.lock().unwrap(),
                    [ProviderAccountId::new("acct_failed").unwrap()]
                );
            }
            let successful_request = complete_ordinary_request(&service);
            assert_eq!(
                *upstream.selected.lock().unwrap(),
                ["acct_failed", "acct_start"].map(|id| ProviderAccountId::new(id).unwrap())
            );
            {
                let contexts = upstream.contexts.lock().unwrap();
                assert_eq!(contexts.len(), 2);
                assert_eq!(contexts[0].attempt_index().get(), 1);
                assert_eq!(contexts[0].is_diagnostic_required_account(), diagnostic);
                assert!(!contexts[0].is_quality_retest());
                assert!(!contexts[0].is_native_quality_probe());
                assert_eq!(contexts[1].request_id(), &successful_request);
                assert!(!contexts[1].is_diagnostic_required_account());
                assert!(!contexts[1].is_quality_retest());
                assert!(!contexts[1].is_native_quality_probe());
                assert!(contexts[1].required_account().is_none());
                if diagnostic {
                    assert_ne!(contexts[0].request_id(), contexts[1].request_id());
                    assert_eq!(contexts[1].attempt_index().get(), 1);
                    assert!(contexts[1].excluded_accounts().is_empty());
                } else {
                    assert_eq!(contexts[0].request_id(), contexts[1].request_id());
                    assert_eq!(contexts[1].attempt_index().get(), 2);
                    assert_eq!(
                        contexts[1].excluded_accounts(),
                        &BTreeSet::from([ProviderAccountId::new("acct_failed").unwrap()])
                    );
                }
            }
            let followup_request = complete_ordinary_request(&service);
            assert_ne!(successful_request, followup_request);
            assert_eq!(
                *upstream.selected.lock().unwrap(),
                ["acct_failed", "acct_start", "acct_start"]
                    .map(|id| ProviderAccountId::new(id).unwrap())
            );
            let contexts = upstream.contexts.lock().unwrap();
            assert_eq!(contexts.len(), 3);
            assert_eq!(contexts[2].request_id(), &followup_request);
            assert_eq!(contexts[2].attempt_index().get(), 1);
            assert!(contexts[2].excluded_accounts().is_empty());
            assert_eq!(circuits.decisions.load(Ordering::SeqCst), 0);
            assert_eq!(circuits.failures.load(Ordering::SeqCst), 0);
            assert_eq!(circuits.successes.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn diagnostic_failure_does_not_publish_global_circuit_or_block_another_account() {
        verify_isolation(true);
    }

    #[test]
    fn ordinary_failure_does_not_publish_global_circuit_or_block_another_account() {
        verify_isolation(false);
    }
}

mod quality_trace {
    use super::*;
    use gateway_core::diagnostics::TraceContext;
    use tracing::{
        Event, Metadata, Subscriber,
        span::{Attributes, Id, Record},
    };

    struct LogCount(Arc<AtomicUsize>);

    #[derive(Default)]
    struct QualityTraceProvider(Mutex<Option<TraceContext>>);

    #[async_trait]
    impl Provider for QualityTraceProvider {
        fn name(&self) -> &'static str {
            "openai"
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
            _: ProviderRequest,
            context: AttemptContext,
        ) -> Result<ProviderStream, ProviderError> {
            assert!(context.is_quality_check());
            *self.0.lock().unwrap() = Some(context.trace());
            Err(ProviderError::new(
                ProviderErrorKind::QuotaExhausted,
                UpstreamSendState::Sent,
            ))
        }
    }

    fn quality_trace() -> TraceContext {
        let provider = Arc::new(QualityTraceProvider::default());
        let scope = account_scope(&ProviderKind::new("openai").unwrap(), "acct_start");
        let service = DefaultExecutionService::new(
            RuntimeSnapshotHandle::new(
                start_snapshot().with_account_directory(Arc::clone(scope.directory())),
            ),
            Arc::new(TrackingExecutionStore::default()),
            ProviderRegistry::new([provider.clone() as Arc<dyn Provider>]).unwrap(),
            Arc::new(UnusedAdmissions),
            Arc::new(UnusedCircuits),
            Arc::new(UnusedContinuation),
            Arc::new(RecordingClientApiKeyUsage::default()),
        );
        block_on(service.quality_check(
            AccountProbeRequest {
                target: ProviderAccountId::new("acct_start").unwrap().into(),
                provider_kind: ProviderKind::new("openai").unwrap(),
                upstream_model: UpstreamModelId::new("gpt-start").unwrap(),
                operation: start_operation(),
            },
            gateway_core::lifecycle::CancellationToken::new(),
        ))
        .expect_err("synthetic quality quota failure");
        provider.0.lock().unwrap().take().expect("quality trace")
    }

    impl Subscriber for LogCount {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, _: &Event<'_>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    #[test]
    fn quality_audit_preserves_facts_without_trace_or_wire_logs() {
        const CHILD: &str = "GATEWAY_CORE_QUALITY_TRACE_TEST";
        if std::env::var_os(CHILD).is_none() {
            let thread = std::thread::current();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread.name().unwrap()])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "isolated quality trace test failed: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let logs = Arc::new(AtomicUsize::new(0));
        tracing::subscriber::with_default(LogCount(logs.clone()), || {
            {
                let ordinary = TraceContext::new("req_ordinary_trace");
                ordinary.capture_request("client.request.body", b"{}");
                assert_eq!(ordinary.snapshot().unwrap()["wireDumpEnabled"], true);
            }
            assert!(
                logs.swap(0, Ordering::SeqCst) > 0,
                "positive logging control"
            );
            {
                let quality = quality_trace();
                let exchange = quality.attempt(1).exchange("http_sse");
                exchange.capture_request("client.request.body", br#"{"input":"synthetic prompt"}"#);
                exchange.headers(
                    "upstream.response.headers",
                    json!({"status":429}),
                    [("x-request-id", b"fixture-upstream-id".as_slice())],
                );
                exchange.record_provider_failure(&ProviderError::new(
                    ProviderErrorKind::QuotaExhausted,
                    UpstreamSendState::Sent,
                ));
                quality.record("request.finished", json!({"outcome":"Failed"}));
                let snapshot = quality.snapshot().unwrap();
                assert_eq!(snapshot["wireDumpEnabled"], false);
                assert_eq!(snapshot["wireFrames"], 0);
                assert!(
                    snapshot["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|event| event["stage"] == "attempt.failed")
                );
                assert!(snapshot["totalEvents"].as_u64().unwrap() >= 4);
            }
            assert_eq!(logs.load(Ordering::SeqCst), 0, "including clone/drop logs");
            {
                let quality = quality_trace();
                quality.record_provider_failure(&ProviderError::new(
                    ProviderErrorKind::ProviderInfrastructureUnavailable,
                    UpstreamSendState::NotSent,
                ));
            }
            assert_eq!(
                logs.load(Ordering::SeqCst),
                1,
                "real probe dependency failure"
            );
            tracing::warn!("fixture infrastructure failure remains visible");
            assert_eq!(logs.load(Ordering::SeqCst), 2);
        });
    }
}

#[test]
fn quality_overload_code_survives_http_and_stream_failures_in_both_modes() {
    struct FailingQualityProvider {
        code: &'static str,
        streaming: bool,
    }
    #[async_trait]
    impl Provider for FailingQualityProvider {
        fn name(&self) -> &'static str {
            "openai"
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
            assert!(context.is_quality_check());
            let error = ProviderError::new(
                ProviderErrorKind::Unavailable,
                gateway_core::upstream::UpstreamSendState::Sent,
            )
            .with_client_visible_upstream_error(
                gateway_core::error::ClientVisibleUpstreamError::new(
                    "synthetic upstream failure",
                    Some(self.code.into()),
                    None,
                ),
            );
            if !self.streaming {
                return Err(error);
            }
            let metadata = ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                request.candidate().upstream_model().unwrap().clone(),
                ProviderAccountId::new("acct_start").unwrap(),
                UpstreamTransport::new("http_sse").unwrap(),
            );
            Ok(ProviderStream::new(
                metadata,
                futures::stream::iter(vec![Err(error)]),
                (),
            ))
        }
    }
    for code in [
        "server_is_overloaded",
        "server_error",
        "usage_limit_reached",
        "token_revoked",
    ] {
        for streaming in [false, true] {
            let providers =
                ProviderRegistry::new([
                    Arc::new(FailingQualityProvider { code, streaming }) as Arc<dyn Provider>
                ])
                .unwrap();
            let scope = account_scope(&ProviderKind::new("openai").unwrap(), "acct_start");
            let service = DefaultExecutionService::new(
                RuntimeSnapshotHandle::new(
                    start_snapshot().with_account_directory(Arc::clone(scope.directory())),
                ),
                Arc::new(TrackingExecutionStore::default()),
                providers,
                Arc::new(UnusedAdmissions),
                Arc::new(UnusedCircuits),
                Arc::new(UnusedContinuation),
                Arc::new(RecordingClientApiKeyUsage::default()),
            );
            let request = AccountProbeRequest {
                target: ProviderAccountId::new("acct_start").unwrap().into(),
                provider_kind: ProviderKind::new("openai").unwrap(),
                upstream_model: UpstreamModelId::new("gpt-start").unwrap(),
                operation: start_operation(),
            };
            let error = block_on(service.quality_retest(
                request.clone(),
                gateway_core::lifecycle::CancellationToken::new(),
            ))
            .unwrap_err();
            assert_eq!(
                error.is_upstream_overloaded(),
                code == "server_is_overloaded",
                "code={code}, streaming={streaming}, error={error:?}"
            );
            let report = block_on(
                service.state_probe(request, gateway_core::lifecycle::CancellationToken::new()),
            );
            assert_eq!(
                report.reason
                    == gateway_core::operation::quality_probe::StateProbeReason::UpstreamOverloaded,
                code == "server_is_overloaded"
            );
            assert_eq!(
                report.verdict,
                gateway_core::operation::quality_probe::StateProbeVerdict::Inconclusive
            );
        }
    }
}

#[test]
fn quality_stream_preserves_terminal_provider_kind() {
    struct TerminalFailureProvider;

    #[async_trait]
    impl Provider for TerminalFailureProvider {
        fn name(&self) -> &'static str {
            "openai"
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
            assert!(context.is_quality_check());
            let metadata = ProviderCallMetadata::new(
                request.candidate().provider().clone(),
                request.candidate().upstream_model().unwrap().clone(),
                ProviderAccountId::new("acct_start").unwrap(),
                UpstreamTransport::new("websocket").unwrap(),
            );
            Ok(ProviderStream::new(
                metadata,
                futures::stream::iter([Err(ProviderError::new(
                    ProviderErrorKind::QuotaExhausted,
                    UpstreamSendState::Sent,
                ))]),
                (),
            ))
        }
    }

    let scope = account_scope(&ProviderKind::new("openai").unwrap(), "acct_start");
    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(
            start_snapshot().with_account_directory(Arc::clone(scope.directory())),
        ),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::new([Arc::new(TerminalFailureProvider) as Arc<dyn Provider>]).unwrap(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let error = block_on(service.quality_retest(
        AccountProbeRequest {
            target: ProviderAccountId::new("acct_start").unwrap().into(),
            provider_kind: ProviderKind::new("openai").unwrap(),
            upstream_model: UpstreamModelId::new("gpt-start").unwrap(),
            operation: start_operation(),
        },
        gateway_core::lifecycle::CancellationToken::new(),
    ))
    .unwrap_err();
    assert_eq!(
        error.provider_error_kind(),
        Some(ProviderErrorKind::QuotaExhausted)
    );
}

#[test]
fn request_observation_is_stable_across_candidate_order_and_respects_session_ownership() {
    for order in [["alpha", "beta"], ["beta", "alpha"]] {
        for (protocol, state_owner, body, expected) in [
            (
                "openai",
                None,
                json!({"reasoning":{"effort":"medium"}}),
                "medium",
            ),
            (
                "anthropic",
                None,
                json!({"output_config":{"effort":" Future-Level "}}),
                "Future-Level",
            ),
            (
                "openai",
                Some("beta"),
                json!({"previous_response_id":"resp_previous","reasoning":{"effort":"medium"}}),
                "high",
            ),
            (
                "openai",
                Some("unavailable"),
                json!({"previous_response_id":"resp_previous","reasoning":{"effort":"medium"}}),
                "medium",
            ),
            (
                "openai",
                Some("beta"),
                json!({"previous_response_id":"resp_previous","reasoning":{"effort":"medium"},"input":[{"type":"configuration_update","reasoning":{}}]}),
                "medium",
            ),
        ] {
            let kinds: Vec<_> = order
                .iter()
                .map(|name| ProviderKind::new(*name).unwrap())
                .collect();
            let directory = RuntimeAccountDirectory::new(
                kinds
                    .iter()
                    .map(|kind| {
                        (
                            ProviderAccountId::new(format!("acct_{}", kind.as_str())).unwrap(),
                            RuntimeAccount::new(kind.clone(), BTreeSet::new()),
                        )
                    })
                    .collect(),
            );
            let snapshot = RuntimeSnapshot::new(
                ConfigRevision::new(1).unwrap(),
                AccountSelectionPolicy::new(
                    RotationStrategy::Smart,
                    std::num::NonZeroU32::MIN,
                    Duration::ZERO,
                ),
                kinds.clone(),
                kinds
                    .into_iter()
                    .map(|kind| {
                        ProviderModel::new(
                            kind,
                            UpstreamModelId::new("gpt-start").unwrap(),
                            ModelCapabilities::new(BTreeSet::from([OperationKind::Generate]), None)
                                .with_upstream_feature_validation(),
                        )
                    })
                    .collect(),
                vec![ClientPolicy::new(
                    ClientApiKeyId::new("key_start_test").unwrap(),
                    PlaintextClientApiKey::new("sk_start_test").unwrap(),
                    Arc::new(FrozenAccountScope::new(
                        Arc::new(directory),
                        ClientRoutingScope::all_accounts(),
                    )),
                    true,
                    RateLimits::unlimited(),
                )],
            )
            .unwrap();
            let store = Arc::new(TrackingExecutionStore::default());
            let service =
                DefaultExecutionService::new(
                    RuntimeSnapshotHandle::new(snapshot),
                    store.clone(),
                    ProviderRegistry::new(order.map(|name| {
                        Arc::new(SessionObservationProvider(name)) as Arc<dyn Provider>
                    }))
                    .unwrap(),
                    Arc::new(Admissions::default()),
                    Arc::new(UnusedCircuits),
                    Arc::new(UnusedContinuation),
                    Arc::new(RecordingClientApiKeyUsage::default()),
                );
            let mut generate = GenerateRequest::from_protocol_payload(
                ProtocolPayload::json_object(protocol, body.as_object().unwrap().clone())
                    .unwrap()
                    .with_context(serde_json::Map::from_iter([(
                        "turn_metadata".to_owned(),
                        json!("{\"request_kind\":\"review\"}"),
                    )])),
            );
            if let Some(owner) = state_owner {
                let state = gateway_core::operation::ProviderSessionState::new(
                    owner,
                    serde_json::Map::from_iter([("effort".to_owned(), json!("high"))]),
                )
                .unwrap();
                generate = generate.with_provider_session_state(state);
            }
            let mut start = request(&service, ClientTransport::HttpJson);
            start.operation = Operation::Generate(generate);
            start.metadata.protocol = protocol.to_owned();
            let started = block_on(service.start(start)).expect("request observation is recorded");
            block_on(started.session.detach_finalize());
            let requests = store.requests.lock().unwrap();
            let recorded = requests.first().expect("logical request");
            assert_eq!(
                recorded.reasoning_effort.as_deref(),
                Some(expected),
                "order={order:?}, state={state_owner:?}"
            );
            assert_eq!(
                recorded.request_kind.as_deref(),
                (protocol == "openai").then_some("review")
            );
        }
    }
}

struct SessionObservationProvider(&'static str);

#[async_trait]
impl Provider for SessionObservationProvider {
    fn name(&self) -> &'static str {
        self.0
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }

    fn request_observation(
        &self,
        operation: &Operation,
        _: &ClientApiKeyId,
    ) -> ProviderRequestObservation {
        ProviderRequestObservation {
            previous_reasoning_effort_override: operation
                .provider_session_state(self.0)
                .and_then(|state| state.payload().get("effort"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            ..Default::default()
        }
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        _: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::new(
            ProviderErrorKind::Unavailable,
            UpstreamSendState::NotSent,
        ))
    }
}

struct ProfileCheckingProvider(gateway_core::account::OpaqueProviderData);

#[async_trait]
impl Provider for ProfileCheckingProvider {
    fn name(&self) -> &'static str {
        "openai"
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
        assert_eq!(context.request_profile(), Some(&self.0));
        Arc::new(LocalFailingProvider)
            .execute(request, context)
            .await
    }
}

struct DirectModelProvider {
    parent: ProviderAccountId,
}

#[async_trait]
impl Provider for DirectModelProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn catalog_generation(&self) -> ProviderCatalogGeneration {
        ProviderCatalogGeneration::default()
    }

    async fn query_model_capabilities(
        &self,
    ) -> Result<Vec<ProviderModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }

    fn direct_account_model(
        &self,
        _: &PublicModelId,
        _: &Operation,
        _: Option<&gateway_core::operation::ProviderSessionState>,
        _: &RuntimeSnapshot,
    ) -> Option<UpstreamModelId> {
        Some(UpstreamModelId::new("review").unwrap())
    }

    async fn allows_direct_model_scope(
        &self,
        _: &Operation,
        _: &ClientApiKeyId,
        scope: &FrozenAccountScope,
        _: gateway_core::account::AccountSelectionPolicy,
    ) -> Result<bool, ProviderError> {
        Ok(scope.allows(&self.parent))
    }

    async fn execute(
        &self,
        request: ProviderRequest,
        _: AttemptContext,
    ) -> Result<ProviderStream, ProviderError> {
        let candidate = request.candidate();
        assert!(candidate.account_scope().allows(&self.parent));
        let model = candidate.upstream_model().unwrap();
        let metadata = ProviderCallMetadata::new(
            candidate.provider().clone(),
            model.clone(),
            self.parent.clone(),
            UpstreamTransport::new("websocket").unwrap(),
        );
        let response = ResponseMeta::new("resp_direct_model", model.as_str());
        Ok(ProviderStream::new(
            metadata,
            futures::stream::iter([
                Ok(GatewayEvent::Started(response.clone()).into()),
                Ok(GatewayEvent::Completed(response).into()),
            ]),
            (),
        ))
    }
}

#[test]
fn direct_model_uses_the_original_route_when_the_parent_is_outside_its_scope() {
    block_on(async {
        let kind = ProviderKind::new("openai").unwrap();
        let key = ProviderAccountId::new("acct_text_only").unwrap();
        let oauth = ProviderAccountId::new("acct_oauth").unwrap();
        let scope = FrozenAccountScope::new(
            Arc::new(RuntimeAccountDirectory::new(
                [
                    (
                        key.clone(),
                        RuntimeAccount::new(kind.clone(), BTreeSet::new()).with_model_access(
                            gateway_core::account::AccountModelAccess::new(
                                gateway_core::account::AccountModelAccessMode::Denylist,
                                vec!["review".into()],
                            )
                            .unwrap(),
                        ),
                    ),
                    (
                        oauth.clone(),
                        RuntimeAccount::new(kind.clone(), BTreeSet::new()),
                    ),
                ]
                .into(),
            )),
            ClientRoutingScope::all_accounts(),
        );
        let snapshot = RuntimeSnapshot::new(
            ConfigRevision::new(1).unwrap(),
            AccountSelectionPolicy::new(
                RotationStrategy::Smart,
                std::num::NonZeroU32::MIN,
                Duration::ZERO,
            ),
            vec![kind.clone()],
            ["gpt-start", "review"]
                .map(|model| {
                    ProviderModel::new(
                        kind.clone(),
                        UpstreamModelId::new(model).unwrap(),
                        ModelCapabilities::new([OperationKind::Generate].into(), None)
                            .with_upstream_feature_validation(),
                    )
                })
                .into(),
            vec![ClientPolicy::new(
                ClientApiKeyId::new("key_start_test").unwrap(),
                PlaintextClientApiKey::new("sk_start_test").unwrap(),
                Arc::new(scope),
                true,
                RateLimits::unlimited(),
            )],
        )
        .unwrap();
        let snapshots = RuntimeSnapshotHandle::new(snapshot);
        for (parent, expected) in [(key, "gpt-start"), (oauth, "review")] {
            let store = Arc::new(TrackingExecutionStore::default());
            let service = DefaultExecutionService::new(
                snapshots.clone(),
                store.clone(),
                ProviderRegistry::new([
                    Arc::new(DirectModelProvider { parent }) as Arc<dyn Provider>
                ])
                .unwrap(),
                Arc::new(Admissions::default()),
                Arc::new(UnusedCircuits),
                Arc::new(UnusedContinuation),
                Arc::new(RecordingClientApiKeyUsage::default()),
            );
            let mut started = service
                .start(request(&service, ClientTransport::WebSocket))
                .await
                .unwrap();
            assert!(started.session.next_event().await.unwrap().is_some());
            started.session.detach_finalize().await;
            let attempts = store.attempts.lock().unwrap();
            assert_eq!(attempts.len(), 1);
            assert_eq!(
                attempts[0].upstream_model_id.as_ref().unwrap().as_str(),
                expected
            );
        }
    });
}

#[test]
fn fixed_account_probe_reaches_the_provider_for_a_model_absent_from_its_public_catalog() {
    use gateway_core::error::RoutingError;

    let provider = ProviderKind::new("openai").unwrap();
    let account = ProviderAccountId::new("acct_probe").unwrap();
    let model = "unlisted-probe-model";
    let snapshot = probe_snapshot();
    let ordinary = snapshot.plan(
        &PublicModelId::new(model).unwrap(),
        &probe_operation(),
        account_scope(&provider, account.as_str()),
        &Default::default(),
    );
    assert!(matches!(ordinary, Err(RoutingError::ModelNotFound { .. })));

    let service = DefaultExecutionService::new(
        RuntimeSnapshotHandle::new(snapshot),
        Arc::new(TrackingExecutionStore::default()),
        ProviderRegistry::new([Arc::new(LocalFailingProvider) as Arc<dyn Provider>]).unwrap(),
        Arc::new(UnusedAdmissions),
        Arc::new(UnusedCircuits),
        Arc::new(UnusedContinuation),
        Arc::new(RecordingClientApiKeyUsage::default()),
    );
    let error = block_on(service.probe(AccountProbeRequest {
        target: account.into(),
        provider_kind: provider,
        upstream_model: UpstreamModelId::new(model).unwrap(),
        operation: probe_operation(),
    }))
    .expect_err("the fixed provider reports its own connection failure");
    assert_eq!(error.source(), AccountProbeErrorSource::Provider);
}

use gateway_core::{engine::provider::NativeResponseTranslator, event::ProtocolWireEvent};
struct EofResponseTranslator {
    protocol: &'static str,
}

impl NativeResponseTranslator for EofResponseTranslator {
    fn source_protocol(&self) -> &str {
        "native-test"
    }
    fn target_protocol(&self) -> &str {
        "openai"
    }
    fn translate(
        &mut self,
        _: &ProtocolWireEvent,
    ) -> Result<Vec<ProtocolWireEvent>, ProviderError> {
        Ok(Vec::new())
    }
    fn finish(&mut self) -> Result<Vec<ProtocolWireEvent>, ProviderError> {
        Ok(vec![
            ProtocolWireEvent::json(
                self.protocol,
                None,
                json!({"type":"response.output_item.done"}),
            )
            .unwrap(),
            ProtocolWireEvent::json(self.protocol, None, json!({"type":"response.completed"}))
                .unwrap(),
        ])
    }
}

#[test]
fn eof_translation_preserves_terminal_facts_and_validates_output_protocol() {
    for protocol in ["openai", "foreign"] {
        let metadata = ProviderCallMetadata::new(
            ProviderKind::new("fixture").unwrap(),
            UpstreamModelId::new("model").unwrap(),
            ProviderAccountId::new("acct_fixture").unwrap(),
            UpstreamTransport::new("http").unwrap(),
        );
        let mut stream = ProviderStream::new(metadata, futures::stream::empty(), ())
            .with_native_response_translator(EofResponseTranslator { protocol });
        let result = stream.translate_native_response(
            ProviderEvent::canonical(GatewayEvent::Completed(ResponseMeta::new(
                "response", "model",
            ))),
            true,
        );
        if protocol == "foreign" {
            assert!(result.is_err());
            continue;
        }
        let events = result.unwrap();
        assert_eq!(events.len(), 2);
        assert!(events[0].canonical_facts().is_empty());
        assert!(matches!(
            events[1].canonical_facts(),
            [GatewayEvent::Completed(_)]
        ));
    }
}
