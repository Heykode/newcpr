use super::accounts::{FakeAccountStore, FakeProviderAdmin, StaticSettingsStore, account_record};
use super::*;
use gateway_core::{
    account::{AccountErrorProtection, CredentialRevision},
    lifecycle::CancellationToken,
    provider_ports::{
        AccountProtectionState, ModelQuotaProbe, ProviderCooldownScope, ProviderScopedCooldown,
    },
    task::{DaemonTask, WorkerContribution, WorkerRunnable},
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct PolicyStore(bool);
#[async_trait]
impl SettingsStore for PolicyStore {
    async fn load_runtime_settings(&self) -> AdminStoreResult<RuntimeSettings> {
        let mut settings = StaticSettingsStore.load_runtime_settings().await?;
        settings.request_tuning.account_error_protection = Some(AccountErrorProtection {
            enabled: self.0,
            ..Default::default()
        });
        Ok(settings)
    }
    async fn admin_api_key_exists(&self) -> AdminStoreResult<bool> {
        unreachable!()
    }
    async fn replace_runtime_settings(
        &self,
        _: ReplaceRuntimeSettings,
        _: &MutationContext,
    ) -> AdminStoreResult<RuntimeSettings> {
        unreachable!()
    }
    async fn replace_admin_api_key(
        &self,
        _: AdminApiKey,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        unreachable!()
    }
    async fn delete_admin_api_key(
        &self,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        unreachable!()
    }
}

#[derive(Default)]
struct ProtectionRuntime {
    pending: Mutex<Option<ProviderScopedCooldown>>,
    claim: Mutex<Option<AccountProtectionState>>,
    finishes: Mutex<Vec<bool>>,
}
#[async_trait]
impl AccountRuntimeStore for ProtectionRuntime {
    async fn active_rate_limits(&self) -> AdminStoreResult<AccountRuntimeSnapshot> {
        Ok(Default::default())
    }
    async fn account_runtime(&self, _: &[String]) -> AdminStoreResult<AccountRuntimeSnapshot> {
        Ok(AccountRuntimeSnapshot {
            model_cooldowns: std::collections::BTreeMap::from([(
                "acct_test".into(),
                self.pending_model_probes().await?,
            )]),
            ..Default::default()
        })
    }
    async fn pending_model_probes(&self) -> AdminStoreResult<Vec<ProviderScopedCooldown>> {
        Ok(self.pending.lock().unwrap().iter().cloned().collect())
    }
    async fn finish_model_probe(
        &self,
        expected: &ProviderScopedCooldown,
        next: Option<ModelQuotaProbe>,
    ) -> AdminStoreResult<bool> {
        let mut current = self.pending.lock().unwrap();
        if current.as_ref() != Some(expected) {
            return Ok(false);
        }
        *current = next.map(|probe| expected.clone().with_quota_probe(Some(probe)));
        Ok(true)
    }
    async fn due_protections(&self) -> AdminStoreResult<Vec<AccountProtectionState>> {
        Ok(self.claim.lock().unwrap().take().into_iter().collect())
    }
    async fn finish_protection(
        &self,
        _: &AccountProtectionState,
        postpone: Option<DateTime<Utc>>,
    ) -> AdminStoreResult<bool> {
        self.finishes.lock().unwrap().push(postpone.is_some());
        Ok(true)
    }
}

struct ModelProbe(Option<GatewayErrorKind>);

impl AccountProbe for ModelProbe {
    fn probe(
        &self,
        request: AccountProbeRequest,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        assert_eq!(request.target.account_id().as_str(), "acct_test");
        if matches!(
            request.target,
            gateway_core::engine::probe::AccountProbeTarget::FreezeRecovery(_)
        ) {
            assert_eq!(request.upstream_model.as_str(), "snapshot-model");
        }
        Box::pin(async {
            if let Some(kind) = self.0 {
                return Err(GatewayError::new(kind, "probe failed").into());
            }
            Ok(AccountProbeResult {
                text: vec!["OK".into()],
            })
        })
    }
}

fn pending_quota(enabled: bool) -> (Arc<FakeAccountStore>, Arc<ProtectionRuntime>) {
    let store = FakeAccountStore::new("openai", super::accounts::events());
    let mut account = account_record("openai");
    account.authentication_kind = "siwc".into();
    account.enabled = enabled;
    store.set_accounts(vec![account]);
    let runtime = Arc::new(ProtectionRuntime::default());
    let epoch = std::time::SystemTime::UNIX_EPOCH;
    *runtime.pending.lock().unwrap() = Some(
        ProviderScopedCooldown::new(
            ProviderAccountId::new("acct_test").unwrap(),
            CredentialRevision::new(1).unwrap(),
            ProviderCooldownScope::upstream_model(
                gateway_core::routing::UpstreamModelId::new("snapshot-model").unwrap(),
            ),
            epoch,
        )
        .with_quota_probe(Some(ModelQuotaProbe::schedule(epoch, 0, None))),
    );
    (store, runtime)
}

struct BlockedModelProbe(AtomicUsize);

fn recovery_task(bundle: &mut gateway_admin::AdminBundle) -> Box<dyn DaemonTask> {
    let runnable = bundle
        .take_worker_contributions()
        .into_iter()
        .find_map(|worker| match worker {
            WorkerContribution::Registration(r) if r.id.owner() == "admin_error_protection" => {
                Some(r.runnable)
            }
            _ => None,
        })
        .unwrap();
    let WorkerRunnable::Daemon { task, .. } = runnable else {
        panic!("daemon")
    };
    task
}

impl AccountProbe for BlockedModelProbe {
    fn probe(
        &self,
        request: AccountProbeRequest,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        assert_eq!(request.target.account_id().as_str(), "acct_test");
        assert_eq!(request.upstream_model.as_str(), "snapshot-model");
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

#[tokio::test(start_paused = true)]
async fn concurrent_model_quota_workers_claim_once_and_leave_a_retry_after_cancellation() {
    let (store, runtime) = pending_quota(true);
    let probe = Arc::new(BlockedModelProbe(AtomicUsize::new(0)));
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let mut bundle = AdminHarness::new()
            .accounts(store.clone())
            .account_runtime(runtime.clone())
            .settings(Arc::new(PolicyStore(false)))
            .provider(FakeProviderAdmin::new("openai", super::accounts::events()))
            .probe(probe.clone())
            .build_bundle()
            .await;
        tasks.push(recovery_task(&mut bundle));
    }
    let cancel = CancellationToken::new();
    let mut workers = Vec::new();
    let retry_delay = std::time::Duration::from_secs(60);
    let earliest = std::time::SystemTime::now() + retry_delay;
    for task in tasks {
        let child = cancel.clone();
        workers.push(tokio::spawn(async move {
            task.run(child.into()).await.unwrap();
        }));
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(probe.0.load(Ordering::SeqCst), 1);
    }
    let latest = std::time::SystemTime::now() + retry_delay;
    cancel.cancel();
    for worker in workers {
        worker.await.unwrap();
    }
    assert_eq!(probe.0.load(Ordering::SeqCst), 1);
    let retry = runtime.pending_model_probes().await.unwrap()[0]
        .quota_probe()
        .unwrap();
    assert_eq!(retry.step, 0);
    assert!((earliest..=latest).contains(&retry.at));
}

#[tokio::test(start_paused = true)]
async fn model_quota_recovery_is_independent_of_error_protection_and_never_switches_model() {
    for (enabled, failure, expected) in [
        (true, Some(GatewayErrorKind::QuotaExhausted), Some((1, 900))),
        (
            true,
            Some(GatewayErrorKind::UpstreamUnavailable),
            Some((0, 60)),
        ),
        (false, None, Some((0, 60))),
        (true, None, None),
    ] {
        let (store, runtime) = pending_quota(enabled);
        let mut bundle = AdminHarness::new()
            .accounts(store)
            .account_runtime(runtime.clone())
            .settings(Arc::new(PolicyStore(false)))
            .provider(FakeProviderAdmin::new("openai", super::accounts::events()))
            .probe(Arc::new(ModelProbe(failure)))
            .build_bundle()
            .await;
        let task = recovery_task(&mut bundle);
        let cancel = CancellationToken::new();
        let child = cancel.clone();
        let start = std::time::SystemTime::now();
        let worker = tokio::spawn(async move {
            task.run(child.into()).await.unwrap();
        });
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
        worker.await.unwrap();
        let next = runtime
            .pending
            .lock()
            .unwrap()
            .as_ref()
            .and_then(ProviderScopedCooldown::quota_probe);
        assert_eq!(
            next.map(|p| (p.step, p.at.duration_since(start).unwrap().as_secs())),
            expected
        );
        assert!(runtime.finishes.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn manual_success_only_recovers_the_exact_model() {
    use futures::StreamExt as _;
    use gateway_admin::model::accounts::{
        AccountConnectionTest, AccountConnectionTestEvent, ConnectionTestEndpoint,
    };
    let (store, runtime) = pending_quota(true);
    let services = AdminHarness::new()
        .accounts(store)
        .account_runtime(runtime.clone())
        .provider(FakeProviderAdmin::new("openai", super::accounts::events()))
        .probe(Arc::new(ModelProbe(None)))
        .build()
        .await;
    for model in ["other-model", "snapshot-model"] {
        let events = services
            .accounts()
            .test_connection(AccountConnectionTest {
                account_id: ProviderAccountId::new("acct_test").unwrap(),
                upstream_model: gateway_core::routing::UpstreamModelId::new(model).unwrap(),
                endpoint: ConnectionTestEndpoint::Responses,
                input_text: "Reply with OK only.".into(),
                stream: true,
            })
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(matches!(
            events.last(),
            Some(AccountConnectionTestEvent::Completed {})
        ));
        assert_eq!(
            runtime.pending.lock().unwrap().is_some(),
            model == "other-model"
        );
    }
}

struct ProtectionProbe {
    mode: &'static str,
    started: AtomicBool,
    dropped: AtomicBool,
}
struct ProbeDrop<'a>(&'a AtomicBool);
impl Drop for ProbeDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
impl AccountProbe for ProtectionProbe {
    fn probe(
        &self,
        request: AccountProbeRequest,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async move {
            assert_eq!(request.target.account_id().as_str(), "acct_test");
            assert!(matches!(
                request.target,
                gateway_core::engine::probe::AccountProbeTarget::FreezeRecovery(_)
            ));
            assert_eq!(request.upstream_model.as_str(), "fixture-model");
            self.started.store(true, Ordering::SeqCst);
            let _drop = ProbeDrop(&self.dropped);
            match self.mode {
                "success" => Ok(AccountProbeResult {
                    text: vec!["OK".into()],
                }),
                "pending" | "cancel" => std::future::pending().await,
                _ => Err(
                    GatewayError::new(GatewayErrorKind::UpstreamUnavailable, "synthetic").into(),
                ),
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn recovery_preserves_disabled_accounts_and_handles_probe_outcomes_and_cancellation() {
    for (mode, should_probe, expected) in [
        ("success", true, Some(false)),
        ("failure", true, Some(true)),
        ("pending", true, Some(true)),
        ("cancel", true, None),
        ("disabled", false, None),
        ("revision", false, Some(false)),
        ("policy_off", false, Some(false)),
    ] {
        let log = Arc::new(Mutex::new(vec![]));
        let store = FakeAccountStore::new("openai", log.clone());
        let mut account = account_record("openai");
        account.enabled = mode != "disabled";
        store.set_accounts(vec![account]);
        let runtime = Arc::new(ProtectionRuntime::default());
        *runtime.claim.lock().unwrap() = Some(AccountProtectionState {
            account_id: ProviderAccountId::new("acct_test").unwrap(),
            credential_revision: CredentialRevision::new(if mode == "revision" { 2 } else { 1 })
                .unwrap(),
            generation: "synthetic-generation".into(),
            until: std::time::SystemTime::now(),
            duration_seconds: 300,
            requires_probe: true,
            probe_model: Some("fixture-model".into()),
            rules: vec![],
        });
        let probe = Arc::new(ProtectionProbe {
            mode,
            started: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        });
        let mut bundle = AdminHarness::new()
            .accounts(store)
            .account_runtime(runtime.clone())
            .settings(Arc::new(PolicyStore(mode != "policy_off")))
            .provider(FakeProviderAdmin::new("openai", log))
            .probe(probe.clone())
            .build_bundle()
            .await;
        let task = recovery_task(&mut bundle);
        let cancel = CancellationToken::new();
        let child = cancel.clone();
        let worker = tokio::spawn(async move {
            task.run(child.into()).await.unwrap();
        });
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(probe.started.load(Ordering::SeqCst), should_probe, "{mode}");
        if mode == "pending" {
            tokio::time::advance(std::time::Duration::from_secs(46)).await;
        }
        if mode == "cancel" {
            cancel.cancel();
        }
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            *runtime.finishes.lock().unwrap(),
            expected.into_iter().collect::<Vec<_>>(),
            "{mode}"
        );
        if should_probe {
            assert!(probe.dropped.load(Ordering::SeqCst), "{mode}");
        }
        cancel.cancel();
        worker.await.unwrap();
    }
}
