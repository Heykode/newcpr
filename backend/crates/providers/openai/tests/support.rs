//! Codex Provider 测试用内存 ports；不依赖 SQL、Redis 或 secret 加密。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use futures::future::BoxFuture;
use gateway_core::account::{
    AccountConcurrencyLimit, AccountErrorReason, AccountRuntimeSignals, AccountStateChange,
    AccountWeight, CredentialCasOutcome, CredentialCasUpdate, CredentialCasUpdateParts,
    CredentialRevision, CredentialState, LoadedCredential, NewProviderAccount, OpaqueProviderData,
    ProviderAccount, ProviderAccountId, ProviderAccountStore, ProviderAccountUpdate,
    ProviderRefreshQuery, QuotaAccessChange, QuotaObservation, QuotaObservationTouch, QuotaState,
    QuotaWriteOutcome,
};
use gateway_core::error::{StoreError, StoreErrorKind};
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{
    BindingToken, ProviderCatalogCacheKey, ProviderCatalogCachePort, ProviderCooldown,
    ProviderCooldownPort, ProviderCooldownScope, ProviderLeaseAcquisition, ProviderLeaseGuard,
    ProviderLeasePort, ProviderLeaseRequest, ProviderRefreshPolicy, ProviderRuntimePolicyPort,
    ProviderSchedulingLeaseRequest, ProviderSchedulingState, ProviderScopedCooldown,
    ProviderSessionAffinityBinding, ProviderSessionAffinityKey, ProviderSessionAffinityPort,
    ProviderSessionAlias, ProviderSessionExclusionPort, ProviderSessionExclusions,
    ProviderStoreError, ProviderWaitLease, ProviderWaitLeaseAcquisition, ProviderWaitLeaseRequest,
    ProviderWaitPromotion,
};
use gateway_core::provider_ports::{ProviderResourceStore, ResourceUpdate};
use gateway_core::routing::ProviderKind;
use provider_openai::credential::{
    CodexAccountProfile, CodexCredentialAdmin, CodexCredentialRepository, CodexOAuthSecret,
    ImportCodexOAuthCredential,
};
use secrecy::SecretString;
use tokio::sync::oneshot;

pub(crate) fn quota_header_observations(
    headers: &[(String, String)],
    observed_at: SystemTime,
) -> [provider_openai::transport::CodexRateLimitObservation; 1] {
    [
        provider_openai::transport::CodexRateLimitObservation::from_headers(headers, observed_at)
            .expect("quota headers"),
    ]
}

#[derive(Clone)]
struct StoredAccount {
    account: ProviderAccount,
    credential: gateway_core::account::PlaintextCredential,
    quota: Option<QuotaObservation>,
    state_observed_at: Option<SystemTime>,
}

#[derive(Default)]
pub(crate) struct StorePause(Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>);

impl StorePause {
    pub(crate) fn hold(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (signal, reached) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        *self.0.lock().unwrap() = Some((signal, resume));
        (reached, release)
    }

    async fn wait(&self) {
        let pause = self.0.lock().unwrap().take();
        if let Some((signal, resume)) = pause {
            signal.send(()).unwrap();
            resume.await.unwrap();
        }
    }
}

#[derive(Default)]
pub(crate) struct MemoryAccountStore {
    pub(crate) planned_weekly_resets: Mutex<BTreeMap<ProviderAccountId, SystemTime>>,
    pub(crate) planned_reset_reads: AtomicUsize,
    pub(crate) planned_reset_delay: Mutex<Option<Duration>>,
    pub(crate) after_cookie_commit: StorePause,
    pub(crate) before_catalog_write: StorePause,
    pub(crate) after_catalog_write: StorePause,
    pub(crate) before_scoped_read: StorePause,
    warmup_states: Mutex<BTreeMap<ProviderAccountId, gateway_core::account::QuotaWarmupState>>,
    catalogs: Mutex<
        BTreeMap<
            ProviderAccountId,
            (
                gateway_core::account::AccountCatalogObservation,
                bytes::Bytes,
            ),
        >,
    >,
    accounts: Mutex<BTreeMap<ProviderAccountId, StoredAccount>>,
    next_current_credential_read: Mutex<Option<oneshot::Receiver<()>>>,
    quota_reads: AtomicUsize,
    next_quota_read: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    fail_provider_listing: AtomicBool,
    provider_list_reads: AtomicUsize,
    pub(crate) before_provider_list: Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>,
    pub(crate) before_credential_load: Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>,
    pub(crate) credential_conflicts: AtomicUsize,
    pub(crate) credential_error: Mutex<Option<StoreErrorKind>>,
    pub(crate) maintenance_unavailable: AtomicBool,
    pub(crate) credential_loads: AtomicUsize,
    pub(crate) credential_batches: Mutex<Vec<usize>>,
    pub(crate) batch_error: Mutex<Option<(usize, StoreErrorKind)>>,
    pub(crate) pause_account_read: AtomicBool,
    pub(crate) account_reads: AtomicUsize,
    pub(crate) fail_state_write: AtomicBool,
    pub(crate) fail_catalog_write: AtomicBool,
    pub(crate) pause_state_write: AtomicBool,
    pub(crate) state_write_started: tokio::sync::Notify,
    pub(crate) state_write_gate: tokio::sync::Notify,
}

impl MemoryAccountStore {
    pub(crate) fn set_non_oauth_account(&self, id: &str) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        let account = &stored.account;
        stored.account = ProviderAccount::new(
            account.id().clone(),
            account.provider().clone(),
            id.to_owned(),
            None,
            "api_key".to_owned(),
            account.revision(),
            None,
        );
    }

    pub(crate) fn set_http_transport(&self, id: &str) {
        use provider_openai::credential::{
            CodexCredentialCodec, CodexCredentialData, ResponsesTransport,
        };

        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        let mut data = CodexCredentialCodec::decode_complete(&stored.credential).unwrap();
        let CodexCredentialData::OAuth(oauth) = &mut data;
        oauth.transport = ResponsesTransport::Http;
        stored.credential = CodexCredentialCodec::encode_complete(data).unwrap();
    }

    pub(crate) fn authentication(
        &self,
        account: &ProviderAccountId,
    ) -> provider_openai::credential::CodexRuntimeAuthentication {
        let accounts = self.accounts.lock().unwrap();
        provider_openai::credential::CodexCredentialCodec::decode(
            &accounts.get(account).unwrap().credential,
        )
        .unwrap()
        .authentication
    }

    pub(crate) fn hold_next_current_credential_read(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        *self.next_current_credential_read.lock().unwrap() = Some(held);
        release
    }

    pub(crate) fn set_quota_paused(&self, id: &str, paused: bool) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored
            .account
            .clone()
            .with_quota_settings(stored.account.quota_settings().clone(), paused);
    }

    pub(crate) fn mark_overdraft_passed(&self, id: &str) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored
            .account
            .clone()
            .with_codex_quota_overdraft_passed(true);
    }

    pub(crate) fn hold_next_quota_read(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (read, ready) = oneshot::channel();
        let (release, held) = oneshot::channel();
        *self.next_quota_read.lock().unwrap() = Some((read, held));
        (ready, release)
    }

    pub(crate) fn set_quota_settings(
        &self,
        id: &str,
        limits: gateway_core::account::AccountQuotaSettings,
    ) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_quota_settings(limits, false);
    }

    pub(crate) fn enable_quota_credits(&self, id: &str) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_auto_use_quota_credits(true);
    }

    pub(crate) fn set_rpm_limit(&self, id: &str, limit: u32) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_rpm_limit(Some(limit));
    }

    pub(crate) fn provider_list_reads(&self) -> usize {
        self.provider_list_reads.load(Ordering::SeqCst)
    }
    pub(crate) fn account_reads(&self) -> usize {
        self.account_reads.load(Ordering::SeqCst)
    }

    pub(crate) fn set_outbound_proxy(&self, id: &str, proxy: gateway_core::account::OutboundProxy) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_outbound_proxy(Some(proxy));
    }

    pub(crate) fn set_request_proxy_source(
        &self,
        id: &str,
        source: gateway_core::account::RequestProxySource,
    ) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_request_proxy_source(source);
    }

    pub(crate) fn set_request_location(
        &self,
        id: &str,
        location: Option<gateway_core::account::RequestLocation>,
    ) {
        let mut accounts = self.accounts.lock().unwrap();
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .unwrap();
        stored.account = stored.account.clone().with_request_location(location);
    }

    pub(crate) fn repository(self: &Arc<Self>) -> CodexCredentialRepository {
        CodexCredentialRepository::new(self.clone())
    }

    pub(crate) async fn seed_oauth_credential(&self, input: ImportCodexOAuthCredential) {
        let account = CodexCredentialAdmin
            .prepare_import(input)
            .expect("prepare test OAuth credential");
        self.create_account(account)
            .await
            .expect("seed test OAuth credential");
    }

    pub(crate) fn account(&self, id: &str) -> Option<ProviderAccount> {
        let id = ProviderAccountId::new(id).ok()?;
        self.accounts
            .lock()
            .expect("account store lock")
            .get(&id)
            .map(|stored| stored.account.clone())
    }

    pub(crate) fn set_scheduling(
        &self,
        id: &str,
        concurrency_limit: Option<AccountConcurrencyLimit>,
        weight: AccountWeight,
    ) {
        let id = ProviderAccountId::new(id).expect("valid account ID");
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts.get_mut(&id).expect("seeded account");
        stored.account = stored
            .account
            .clone()
            .with_scheduling(concurrency_limit, weight);
    }

    pub(crate) fn set_responses_upstream(
        &self,
        id: &str,
        upstream: gateway_core::account::ResponsesUpstream,
    ) {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .expect("seeded account");
        stored.account = stored.account.clone().with_responses_upstream(upstream);
    }

    pub(crate) fn set_excel_encrypted_content_policy(
        &self,
        id: &str,
        enabled: bool,
        models: Vec<String>,
    ) {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&ProviderAccountId::new(id).unwrap())
            .expect("seeded account");
        stored.account = stored
            .account
            .clone()
            .with_excel_ignore_encrypted_content(enabled)
            .with_excel_models(gateway_core::account::ExcelModels::try_from(models).unwrap());
    }

    pub(crate) fn quota_reads(&self) -> usize {
        self.quota_reads.load(Ordering::SeqCst)
    }

    pub(crate) fn has_quota(&self, id: &str) -> bool {
        let Some(id) = ProviderAccountId::new(id).ok() else {
            return false;
        };
        self.accounts
            .lock()
            .expect("account store lock")
            .get(&id)
            .is_some_and(|stored| stored.quota.is_some())
    }

    pub(crate) fn quota_json(&self, id: &str) -> Option<serde_json::Value> {
        let id = ProviderAccountId::new(id).ok()?;
        self.accounts
            .lock()
            .expect("account store lock")
            .get(&id)
            .and_then(|stored| stored.quota.as_ref())
            .map(|observation| {
                serde_json::Value::Object(observation.quota.expose_to_provider().clone())
            })
    }

    pub(crate) fn fail_provider_listing(&self) {
        self.fail_provider_listing.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl ProviderAccountStore for MemoryAccountStore {
    async fn credential_refresh_proxy(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<gateway_core::account::OutboundProxy>, StoreError> {
        if self.maintenance_unavailable.load(Ordering::SeqCst) {
            return Err(store_error(StoreErrorKind::Unavailable));
        }
        Ok(account.outbound_proxy().cloned())
    }

    async fn load_quota_warmup_state(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<gateway_core::account::QuotaWarmupState>, StoreError> {
        let accounts = self.accounts.lock().unwrap();
        if accounts
            .get(account.id())
            .is_none_or(|stored| stored.account.revision() != account.revision())
        {
            return Ok(None);
        }
        Ok(Some(
            self.warmup_states
                .lock()
                .unwrap()
                .get(account.id())
                .cloned()
                .unwrap_or_default(),
        ))
    }

    async fn compare_and_swap_quota_warmup_state(
        &self,
        update: gateway_core::account::QuotaWarmupStateUpdate<'_>,
    ) -> Result<bool, StoreError> {
        let accounts = self.accounts.lock().unwrap();
        let Some(stored) = accounts.get(update.account.id()) else {
            return Ok(false);
        };
        if stored.account.revision() != update.account.revision()
            || !stored.account.enabled()
            || stored.account.quota_settings() != update.account.quota_settings()
            || stored.account.auto_use_quota_credits() != update.account.auto_use_quota_credits()
            || stored.account.credential_state() != update.account.credential_state()
            || stored.account.quota().access() != update.account.quota().access()
            || stored.account.quota().observed_at() != update.account.quota().observed_at()
            || stored.account.quota_paused() != update.account.quota_paused()
            || stored.quota.as_ref().map(|quota| quota.observed_at)
                != update.expected_quota_observed_at
        {
            return Ok(false);
        }
        let mut states = self.warmup_states.lock().unwrap();
        let state = states.entry(update.account.id().clone()).or_default();
        if state.version != update.expected_version {
            return Ok(false);
        }
        state.version += 1;
        state.data = update.data;
        Ok(true)
    }

    async fn load_account_catalogs(
        &self,
        provider: &ProviderKind,
    ) -> Result<Vec<gateway_core::account::StoredAccountCatalog>, StoreError> {
        let accounts = self.accounts.lock().unwrap();
        let mut groups = BTreeMap::<bytes::Bytes, Vec<_>>::new();
        for (id, (observation, document)) in self.catalogs.lock().unwrap().iter() {
            if accounts.get(id).is_some_and(|row| {
                row.account.provider() == provider
                    && row.account.enabled()
                    && matches!(
                        row.account.credential_state(),
                        CredentialState::Ready | CredentialState::Unknown
                    )
                    && row
                        .account
                        .access_token_expires_at()
                        .is_none_or(|ts| ts > SystemTime::now())
                    && row.account.revision() == observation.revision
                    && row.account.plan_type() == observation.plan.as_deref()
            }) {
                groups
                    .entry(document.clone())
                    .or_default()
                    .push(observation.clone());
            }
        }
        Ok(groups
            .into_iter()
            .map(
                |(document, accounts)| gateway_core::account::StoredAccountCatalog {
                    accounts,
                    document,
                },
            )
            .collect())
    }
    async fn save_account_catalog(
        &self,
        observation: &gateway_core::account::AccountCatalogObservation,
        document: &[u8],
    ) -> Result<bool, StoreError> {
        if self.fail_catalog_write.load(Ordering::SeqCst) {
            return Err(store_error(StoreErrorKind::Unavailable));
        }
        self.before_catalog_write.wait().await;
        {
            let rows = self.accounts.lock().unwrap();
            if !rows.get(&observation.account_id).is_some_and(|a| {
                a.account.revision() == observation.revision
                    && a.account.plan_type() == observation.plan.as_deref()
            }) {
                return Ok(false);
            }
            self.catalogs.lock().unwrap().insert(
                observation.account_id.clone(),
                (observation.clone(), bytes::Bytes::copy_from_slice(document)),
            );
        }
        self.after_catalog_write.wait().await;
        Ok(true)
    }

    async fn list_for_provider_accounts(
        &self,
        provider: &ProviderKind,
        account_ids: &[ProviderAccountId],
    ) -> Result<Vec<ProviderAccount>, StoreError> {
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(hook) = self.before_provider_list.lock().unwrap().take() {
            hook();
        }
        self.provider_list_reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_provider_listing.load(Ordering::SeqCst) {
            return Err(StoreError::caused_by(
                StoreErrorKind::Unavailable,
                std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "PRIVATE_DATABASE_CAUSE",
                ),
            ));
        }
        self.before_scoped_read.wait().await;
        // 与 Postgres 实现的调度列表语义一致：停用账号不进入常规候选
        let accounts = self.accounts.lock().unwrap();
        Ok(account_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| accounts.get(id))
            .filter(|stored| stored.account.provider() == provider && stored.account.enabled())
            .map(|stored| stored.account.clone())
            .collect())
    }

    async fn create_account(&self, input: NewProviderAccount) -> Result<(), StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        if accounts.contains_key(input.account.id()) {
            return Err(store_error(StoreErrorKind::Conflict));
        }
        accounts.insert(
            input.account.id().clone(),
            StoredAccount {
                account: input.account,
                credential: input.credential,
                quota: None,
                state_observed_at: None,
            },
        );
        Ok(())
    }

    async fn get_account(
        &self,
        account: &ProviderAccountId,
    ) -> Result<Option<ProviderAccount>, StoreError> {
        self.account_reads.fetch_add(1, Ordering::SeqCst);
        if self.pause_account_read.load(Ordering::SeqCst) {
            futures::future::pending::<()>().await;
        }
        Ok(self
            .accounts
            .lock()
            .expect("account store lock")
            .get(account)
            .map(|stored| stored.account.clone()))
    }

    async fn list_accounts(&self) -> Result<Vec<ProviderAccount>, StoreError> {
        Ok(self
            .accounts
            .lock()
            .expect("account store lock")
            .values()
            .map(|stored| stored.account.clone())
            .collect())
    }

    async fn list_for_provider(
        &self,
        provider: &ProviderKind,
        include_disabled: bool,
    ) -> Result<Vec<ProviderAccount>, StoreError> {
        self.provider_list_reads.fetch_add(1, Ordering::SeqCst);
        let hook = self.before_provider_list.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        if self.fail_provider_listing.load(Ordering::SeqCst) {
            return Err(StoreError::caused_by(
                StoreErrorKind::Unavailable,
                std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "PRIVATE_DATABASE_CAUSE",
                ),
            ));
        }
        Ok(self
            .accounts
            .lock()
            .expect("account store lock")
            .values()
            .filter(|stored| {
                stored.account.provider() == provider
                    && (include_disabled || stored.account.enabled())
            })
            .map(|stored| stored.account.clone())
            .collect())
    }

    async fn list_refresh_candidates(
        &self,
        query: ProviderRefreshQuery,
    ) -> Result<Vec<LoadedCredential>, StoreError> {
        let mut candidates = self
            .accounts
            .lock()
            .expect("account store lock")
            .values()
            .filter(|stored| query.contains(&stored.account))
            .map(|stored| LoadedCredential {
                account: stored.account.clone(),
                credential: stored.credential.clone(),
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|loaded| {
            (
                loaded.account.access_token_expires_at(),
                loaded.account.id().clone(),
            )
        });
        candidates.truncate(query.limit().get() as usize);
        Ok(candidates)
    }

    async fn load_credential(
        &self,
        account: &ProviderAccountId,
        expected_revision: CredentialRevision,
    ) -> Result<LoadedCredential, StoreError> {
        self.credential_loads.fetch_add(1, Ordering::SeqCst);
        if let Some(kind) = *self.credential_error.lock().unwrap() {
            return Err(store_error(kind));
        }
        let hook = self.before_credential_load.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        if self
            .credential_conflicts
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                count.checked_sub(1)
            })
            .is_ok()
        {
            return Err(store_error(StoreErrorKind::Conflict));
        }
        let loaded = self.load_current_credential(account).await?;
        if loaded.account.revision() != expected_revision {
            return Err(store_error(StoreErrorKind::Conflict));
        }
        Ok(loaded)
    }

    async fn load_credentials(
        &self,
        provider: &ProviderKind,
        accounts: &[(&ProviderAccountId, CredentialRevision)],
    ) -> Result<gateway_core::account::CredentialBatch, StoreError> {
        self.credential_batches.lock().unwrap().push(accounts.len());
        let failure = self.batch_error.lock().unwrap().take();
        let mut batch = gateway_core::account::CredentialBatch {
            loaded: Vec::new(),
            first_error: None,
        };
        for (index, &(id, revision)) in accounts.iter().enumerate() {
            if let Some((_, kind)) = failure.filter(|(at, _)| *at == index) {
                batch.first_error = Some(store_error(kind));
                break;
            }
            match self.load_credential(id, revision).await {
                Ok(row) => {
                    assert_eq!(row.account.provider(), provider);
                    batch.loaded.push(row);
                }
                Err(error) => {
                    batch.first_error = Some(error);
                    break;
                }
            }
        }
        Ok(batch)
    }

    async fn load_current_credential(
        &self,
        account: &ProviderAccountId,
    ) -> Result<LoadedCredential, StoreError> {
        let held = self.next_current_credential_read.lock().unwrap().take();
        if let Some(held) = held {
            held.await.expect("release current credential read");
        }
        let accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get(account)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        Ok(LoadedCredential {
            account: stored.account.clone(),
            credential: stored.credential.clone(),
        })
    }

    async fn compare_and_swap_credential(
        &self,
        update: CredentialCasUpdate,
    ) -> Result<CredentialCasOutcome, StoreError> {
        let CredentialCasUpdateParts {
            preserve_catalog_etag: _,
            account_id,
            expected_revision,
            profile,
            preserve_profile,
            preserve_turn_state_binding,
            preserve_access_token_expiry,
            credential,
            has_refresh_token,
            access_token_expires_at,
            next_refresh_at,
            account_state,
        } = update.into_parts();
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        if stored.account.revision() != expected_revision {
            return Ok(CredentialCasOutcome::Conflict);
        }
        let access_token_expires_at = if preserve_access_token_expiry {
            stored.account.access_token_expires_at()
        } else {
            access_token_expires_at
        };
        let next = expected_revision
            .next()
            .map_err(|_| store_error(StoreErrorKind::Conflict))?;
        let credential_state = account_state
            .as_ref()
            .map_or(stored.account.credential_state(), |state| {
                state.credential_state
            });
        let last_error_reason = account_state.as_ref().map_or_else(
            || stored.account.last_error_reason(),
            |state| state.error_reason,
        );
        let last_error_message = account_state.as_ref().map_or_else(
            || stored.account.last_error_message().map(str::to_owned),
            |state| state.message.clone(),
        );
        let state_observed_at = account_state.as_ref().map(|state| state.observed_at);
        let binding = if preserve_turn_state_binding && preserve_profile {
            stored.account.turn_state_binding_revision()
        } else {
            next
        };
        stored.account = rebuild_account(
            &stored.account,
            AccountRebuild {
                revision: next,
                enabled: stored.account.enabled(),
                credential_state,
                quota: stored.account.quota(),
                last_error_reason,
                last_error_message,
                access_token_expires_at,
                has_refresh_token,
                next_refresh_at,
                profile: (!preserve_profile).then_some((
                    profile.name,
                    profile.email,
                    profile.plan_type,
                )),
            },
        )
        .with_turn_state_binding_revision(binding);
        stored.credential = credential;
        if !preserve_profile {
            stored.quota = None;
        }
        if let Some(observed_at) = state_observed_at {
            stored.state_observed_at = Some(observed_at);
        }
        Ok(CredentialCasOutcome::Updated(next))
    }

    async fn compare_and_swap_session_data(
        &self,
        account: &ProviderAccount,
        credential: gateway_core::account::PlaintextCredential,
    ) -> Result<Option<gateway_core::account::SessionDataRevision>, StoreError> {
        let outcome = {
            let mut accounts = self.accounts.lock().unwrap();
            let Some(stored) = accounts.get_mut(account.id()) else {
                return Ok(None);
            };
            if stored.account.revision() != account.revision() {
                return Ok(None);
            }
            let same_plan = stored.account.plan_type() == account.plan_type();
            let next = account
                .revision()
                .next()
                .map_err(|_| store_error(StoreErrorKind::Conflict))?;
            stored.account = rebuild_account(
                &stored.account,
                AccountRebuild {
                    revision: next,
                    enabled: stored.account.enabled(),
                    credential_state: stored.account.credential_state(),
                    quota: stored.account.quota(),
                    last_error_reason: stored.account.last_error_reason(),
                    last_error_message: stored.account.last_error_message().map(str::to_owned),
                    access_token_expires_at: stored.account.access_token_expires_at(),
                    has_refresh_token: stored.account.has_refresh_token(),
                    next_refresh_at: stored.account.next_refresh_at(),
                    profile: None,
                },
            )
            .with_turn_state_binding_revision(stored.account.turn_state_binding_revision());
            stored.credential = credential;
            if same_plan {
                let mut catalogs = self.catalogs.lock().unwrap();
                if let Some((observation, _)) = catalogs.get_mut(account.id())
                    && observation.revision == account.revision()
                    && observation.plan.as_deref() == account.plan_type()
                {
                    observation.revision = next;
                }
            }
            gateway_core::account::SessionDataRevision {
                revision: next,
                same_plan,
            }
        };
        self.after_cookie_commit.wait().await;
        Ok(Some(outcome))
    }

    async fn planned_weekly_resets(
        &self,
        accounts: &[ProviderAccountId],
    ) -> Result<BTreeMap<ProviderAccountId, SystemTime>, StoreError> {
        self.planned_reset_reads.fetch_add(1, Ordering::SeqCst);
        let delay = *self.planned_reset_delay.lock().unwrap();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        Ok(self
            .planned_weekly_resets
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| accounts.contains(id))
            .map(|(id, at)| (id.clone(), *at))
            .collect())
    }

    async fn get_quotas(
        &self,
        accounts: &[ProviderAccountId],
    ) -> Result<Vec<QuotaObservation>, StoreError> {
        self.quota_reads.fetch_add(1, Ordering::SeqCst);
        let result = {
            let stored = self.accounts.lock().expect("account store lock");
            accounts
                .iter()
                .filter_map(|account| stored.get(account)?.quota.clone())
                .collect()
        };
        let held = self.next_quota_read.lock().unwrap().take();
        if let Some((read, held)) = held {
            read.send(()).unwrap();
            held.await.expect("release quota read");
        }
        Ok(result)
    }

    async fn compare_and_swap_quota(
        &self,
        mut observation: QuotaObservation,
    ) -> Result<QuotaWriteOutcome, StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&observation.account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        if stored.account.revision() != observation.expected_revision {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        let current_version = stored.quota.as_ref().map(|quota| quota.observed_at);
        let access_at = stored.account.quota().observed_at();
        let delayed = observation.merge_base.is_some()
            && observation.quota_pause.is_some()
            && observation.state.observed_at().is_some_and(|at| {
                at < observation.observed_at && access_at.is_none_or(|prior| at > prior)
            });
        if observation
            .merge_base
            .is_some_and(|base| base.observed_at != current_version)
            || observation.quota_pause.as_ref().is_some_and(|decision| {
                &decision.limits != stored.account.quota_settings()
                    || decision.expected_access_observed_at != access_at
            })
            || (current_version == Some(observation.observed_at)
                && (observation.merge_base.is_some() || observation.quota_pause.is_some())
                && !delayed)
        {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        if stored
            .quota
            .as_ref()
            .is_some_and(|quota| quota.observed_at > observation.observed_at)
        {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        // PostgreSQL fences access independently from the quota document clock.
        if observation.state.observed_at().is_none_or(|observed_at| {
            stored
                .account
                .quota()
                .observed_at()
                .is_some_and(|current| current > observed_at)
        }) {
            observation.state = stored.account.quota();
        }
        let quota = observation.state;
        let mut replacement = AccountRebuild::preserving(&stored.account).with_quota(quota);
        if let Some(plan_type) = &observation.plan_type {
            replacement.profile = Some((
                stored.account.name().to_owned(),
                stored.account.email().map(str::to_owned),
                Some(plan_type.clone()),
            ));
        }
        let paused = observation
            .quota_pause
            .as_ref()
            .map_or(stored.account.quota_paused(), |v| v.paused);
        stored.quota = Some(observation);
        stored.account = rebuild_account(&stored.account, replacement)
            .with_quota_settings(stored.account.quota_settings().clone(), paused);
        Ok(QuotaWriteOutcome::Updated)
    }

    async fn touch_quota_observation(
        &self,
        touch: QuotaObservationTouch,
    ) -> Result<QuotaWriteOutcome, StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&touch.account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        if stored.account.revision() != touch.expected_revision {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        let Some(quota) = &mut stored.quota else {
            return Ok(QuotaWriteOutcome::Conflict);
        };
        if quota.observed_at > touch.observed_at {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        quota.observed_at = touch.observed_at;
        Ok(QuotaWriteOutcome::Updated)
    }

    async fn apply_quota_access(
        &self,
        change: QuotaAccessChange,
    ) -> Result<QuotaWriteOutcome, StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&change.account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        if stored.account.revision() != change.expected_revision {
            return Ok(QuotaWriteOutcome::Conflict);
        }
        stored.account = rebuild_account(
            &stored.account,
            AccountRebuild::preserving(&stored.account).with_quota(change.state),
        );
        if let Some(observation) = &mut stored.quota {
            observation.state = change.state;
        }
        Ok(QuotaWriteOutcome::Updated)
    }

    async fn expire_access_token(
        &self,
        account: &ProviderAccount,
        observed_at: SystemTime,
    ) -> Result<bool, StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let Some(stored) = accounts.get_mut(account.id()) else {
            return Ok(false);
        };
        if stored.account.revision() != account.revision()
            || stored
                .state_observed_at
                .is_some_and(|current| current > observed_at)
        {
            return Ok(false);
        }
        let mut facts = AccountRebuild::preserving(&stored.account);
        facts.access_token_expires_at = Some(
            facts
                .access_token_expires_at
                .map_or(observed_at, |at| at.min(observed_at)),
        );
        stored.account = rebuild_account(&stored.account, facts);
        Ok(true)
    }

    async fn apply_state_change(&self, change: AccountStateChange) -> Result<(), StoreError> {
        if self.pause_state_write.load(Ordering::SeqCst) {
            self.state_write_started.notify_one();
            self.state_write_gate.notified().await;
        }
        if self.fail_state_write.load(Ordering::SeqCst) {
            return Err(store_error(StoreErrorKind::Unavailable));
        }
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&change.account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        if stored.account.revision() != change.expected_revision {
            return Err(store_error(StoreErrorKind::Conflict));
        }
        if stored
            .state_observed_at
            .is_some_and(|current| current > change.observed_at)
        {
            return Err(store_error(StoreErrorKind::Conflict));
        }
        stored.account = rebuild_account(
            &stored.account,
            AccountRebuild {
                revision: stored.account.revision(),
                enabled: stored.account.enabled(),
                credential_state: change.credential_state,
                quota: stored.account.quota(),
                last_error_reason: change.error_reason,
                last_error_message: change.message,
                access_token_expires_at: stored.account.access_token_expires_at(),
                has_refresh_token: stored.account.has_refresh_token(),
                next_refresh_at: stored.account.next_refresh_at(),
                profile: None,
            },
        );
        stored.state_observed_at = Some(change.observed_at);
        Ok(())
    }

    async fn update_account(&self, update: ProviderAccountUpdate) -> Result<(), StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(&update.account_id)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        stored.account = rebuild_account(
            &stored.account,
            AccountRebuild {
                revision: stored.account.revision(),
                enabled: stored.account.enabled(),
                credential_state: stored.account.credential_state(),
                quota: stored.account.quota(),
                last_error_reason: stored.account.last_error_reason(),
                last_error_message: stored.account.last_error_message().map(str::to_owned),
                access_token_expires_at: stored.account.access_token_expires_at(),
                has_refresh_token: stored.account.has_refresh_token(),
                next_refresh_at: stored.account.next_refresh_at(),
                profile: Some((update.name, update.email, update.plan_type)),
            },
        );
        Ok(())
    }

    async fn set_enabled(
        &self,
        account: &ProviderAccountId,
        enabled: bool,
    ) -> Result<(), StoreError> {
        let mut accounts = self.accounts.lock().expect("account store lock");
        let stored = accounts
            .get_mut(account)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        stored.account = rebuild_account(
            &stored.account,
            AccountRebuild {
                revision: stored.account.revision(),
                enabled,
                credential_state: stored.account.credential_state(),
                quota: stored.account.quota(),
                last_error_reason: stored.account.last_error_reason(),
                last_error_message: stored.account.last_error_message().map(str::to_owned),
                access_token_expires_at: stored.account.access_token_expires_at(),
                has_refresh_token: stored.account.has_refresh_token(),
                next_refresh_at: stored.account.next_refresh_at(),
                profile: None,
            },
        );
        Ok(())
    }

    async fn delete_account(&self, account: &ProviderAccountId) -> Result<(), StoreError> {
        self.accounts
            .lock()
            .expect("account store lock")
            .remove(account)
            .ok_or_else(|| store_error(StoreErrorKind::InvalidData))?;
        Ok(())
    }
}

const fn store_error(kind: StoreErrorKind) -> StoreError {
    StoreError::new(kind)
}

struct AccountRebuild {
    revision: CredentialRevision,
    enabled: bool,
    credential_state: CredentialState,
    quota: QuotaState,
    last_error_reason: Option<AccountErrorReason>,
    last_error_message: Option<String>,
    access_token_expires_at: Option<SystemTime>,
    has_refresh_token: bool,
    next_refresh_at: Option<SystemTime>,
    profile: Option<(String, Option<String>, Option<String>)>,
}

impl AccountRebuild {
    fn preserving(account: &ProviderAccount) -> Self {
        Self {
            revision: account.revision(),
            enabled: account.enabled(),
            credential_state: account.credential_state(),
            quota: account.quota(),
            last_error_reason: account.last_error_reason(),
            last_error_message: account.last_error_message().map(str::to_owned),
            access_token_expires_at: account.access_token_expires_at(),
            has_refresh_token: account.has_refresh_token(),
            next_refresh_at: account.next_refresh_at(),
            profile: None,
        }
    }

    fn with_quota(mut self, quota: QuotaState) -> Self {
        self.quota = quota;
        self
    }
}

fn rebuild_account(current: &ProviderAccount, rebuild: AccountRebuild) -> ProviderAccount {
    let (name, email, plan_type) = rebuild.profile.unwrap_or_else(|| {
        (
            current.name().to_owned(),
            current.email().map(str::to_owned),
            current.plan_type().map(str::to_owned),
        )
    });
    ProviderAccount::new(
        current.id().clone(),
        current.provider().clone(),
        name,
        current.upstream_user_id().map(str::to_owned),
        current.authentication_kind().to_owned(),
        rebuild.revision,
        rebuild.access_token_expires_at,
    )
    .with_profile(
        email,
        current.upstream_account_id().map(str::to_owned),
        plan_type,
    )
    .with_account_facts(
        rebuild.enabled,
        rebuild.credential_state,
        rebuild.quota,
        rebuild.last_error_reason,
        rebuild.last_error_message,
    )
    .with_scheduling(current.concurrency_limit(), current.weight())
    .with_rpm_limit(current.rpm_limit())
    .with_auto_use_quota_credits(current.auto_use_quota_credits())
    .with_quota_settings(current.quota_settings().clone(), current.quota_paused())
    .with_turn_state_injection_enabled(current.turn_state_injection_enabled())
    .with_turn_state_binding_revision(current.turn_state_binding_revision())
    .with_outbound_proxy(current.outbound_proxy().cloned())
    .with_request_proxy_source(current.request_proxy_source())
    .with_request_location(current.request_location().cloned())
    .with_refresh_schedule(rebuild.has_refresh_token, rebuild.next_refresh_at)
}

#[derive(Default)]
pub(crate) struct TestLeaseCoordinator {
    pub(crate) requests: Mutex<Vec<ProviderSchedulingLeaseRequest>>,
    pub(crate) busy: Mutex<bool>,
    pub(crate) busy_accounts: Mutex<BTreeSet<ProviderAccountId>>,
    round_robin_cursor: Mutex<u64>,
    refresh_accounts: Arc<Mutex<BTreeSet<ProviderAccountId>>>,
    quota_accounts: Arc<Mutex<BTreeSet<ProviderAccountId>>>,
    pub(crate) capacity: Arc<TestCapacityState>,
    pub(crate) reserved_capacity: Arc<TestCapacityState>,
}

struct TestRefreshGuard {
    accounts: Arc<Mutex<BTreeSet<ProviderAccountId>>>,
    account: ProviderAccountId,
}

impl Drop for TestRefreshGuard {
    fn drop(&mut self) {
        self.accounts.lock().unwrap().remove(&self.account);
    }
}

impl gateway_core::provider_ports::ProviderLeaseGuard for TestRefreshGuard {
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            drop(self);
            Ok(())
        })
    }
}

impl TestLeaseCoordinator {
    fn capacity_for_pool(
        &self,
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> &Arc<TestCapacityState> {
        match pool {
            gateway_core::provider_ports::ProviderConcurrencyPool::Shared => &self.capacity,
            gateway_core::provider_ports::ProviderConcurrencyPool::Reserved => {
                &self.reserved_capacity
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct TestCapacityState {
    pub(crate) enabled: AtomicBool,
    pub(crate) signals: Mutex<BTreeMap<ProviderAccountId, AccountRuntimeSignals>>,
    pub(crate) waits: Mutex<Vec<ProviderWaitLeaseRequest>>,
    active_waits: Mutex<BTreeMap<ProviderAccountId, u32>>,
    pub(crate) waiting: AtomicUsize,
    pub(crate) promotions: AtomicUsize,
    pub(crate) promotion_requests: Mutex<Vec<ProviderSchedulingLeaseRequest>>,
    pub(crate) signal_reads: AtomicUsize,
    pub(crate) state_reads: AtomicUsize,
    pub(crate) full: AtomicBool,
    pub(crate) fail_signals: AtomicBool,
    pub(crate) fail_wait: AtomicBool,
    pub(crate) expire: AtomicBool,
    pub(crate) pause_signals: AtomicBool,
    pub(crate) race_busy: AtomicBool,
    pub(crate) next_rpm_retry: Mutex<Option<Duration>>,
    pub(crate) pause_acquire_reply: AtomicBool,
    pub(crate) safe_acquires: AtomicUsize,
    pub(crate) after_acquire: Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>,
    pub(crate) after_state_load: Mutex<Option<Box<dyn FnOnce() + Send + Sync>>>,
}

impl TestCapacityState {
    pub(crate) fn set_load(&self, id: &str, in_flight: u32) {
        self.signals
            .lock()
            .unwrap()
            .entry(ProviderAccountId::new(id).unwrap())
            .or_insert_with(empty_capacity_signals)
            .in_flight = in_flight;
    }

    fn acquire(
        self: &Arc<Self>,
        request: &ProviderSchedulingLeaseRequest,
    ) -> Option<Box<dyn ProviderLeaseGuard>> {
        let mut signals = self.signals.lock().unwrap();
        let signal = signals
            .entry(request.account_id().clone())
            .or_insert_with(empty_capacity_signals);
        if self.race_busy.load(Ordering::SeqCst)
            || signal.in_flight >= request.max_concurrent().get()
            || signal.last_started_at.is_some_and(|at| {
                SystemTime::now().duration_since(at).unwrap_or_default()
                    < request.request_interval()
            })
        {
            return None;
        }
        signal.in_flight += 1;
        signal.last_started_at = Some(SystemTime::now());
        drop(signals);
        if let Some(hook) = self.after_acquire.lock().unwrap().take() {
            hook();
        }
        Some(Box::new(TestCapacityExecution {
            state: Arc::clone(self),
            id: request.account_id().clone(),
        }))
    }
}

fn empty_capacity_signals() -> AccountRuntimeSignals {
    AccountRuntimeSignals {
        shift_usage: None,
        in_flight: 0,
        recent_requests: 0,
        last_started_at: None,
        quota_reset_at: None,
        quota_reset_windows: None,
        quota_remaining_rank: None,
        rate_limited_until: None,
        failure_rate_basis_points: None,
        first_output_latency_ms: None,
    }
}

struct TestCapacityExecution {
    state: Arc<TestCapacityState>,
    id: ProviderAccountId,
}
impl ProviderLeaseGuard for TestCapacityExecution {
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            drop(self);
            Ok(())
        })
    }
}

impl Drop for TestCapacityExecution {
    fn drop(&mut self) {
        let mut signals = self.state.signals.lock().unwrap();
        if let Some(signal) = signals.get_mut(&self.id) {
            signal.in_flight = signal.in_flight.saturating_sub(1);
        }
    }
}

struct TestCapacityWait {
    state: Arc<TestCapacityState>,
    id: ProviderAccountId,
    active: bool,
}
impl TestCapacityWait {
    fn deactivate(&mut self) {
        if self.active {
            self.state.waiting.fetch_sub(1, Ordering::SeqCst);
            let mut counts = self.state.active_waits.lock().unwrap();
            let count = counts.get_mut(&self.id).expect("active waiter count");
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.id);
            }
            self.active = false;
        }
    }
}
impl Drop for TestCapacityWait {
    fn drop(&mut self) {
        self.deactivate();
    }
}
impl ProviderWaitLease for TestCapacityWait {
    fn try_promote(
        &mut self,
        request: ProviderSchedulingLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderWaitPromotion, ProviderStoreError>> {
        Box::pin(async move {
            self.state.promotions.fetch_add(1, Ordering::SeqCst);
            self.state
                .promotion_requests
                .lock()
                .unwrap()
                .push(request.clone());
            if self.state.expire.load(Ordering::SeqCst) {
                return Ok(ProviderWaitPromotion::Expired);
            }
            if let Some(guard) = self.state.acquire(&request) {
                self.deactivate();
                Ok(ProviderWaitPromotion::Acquired(guard))
            } else {
                Ok(ProviderWaitPromotion::Busy { retry_after: None })
            }
        })
    }
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            drop(self);
            Ok(())
        })
    }
}

impl ProviderLeasePort for TestLeaseCoordinator {
    fn try_acquire_scheduling(
        &self,
        request: ProviderSchedulingLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            let capacity = self.capacity_for_pool(request.concurrency_pool());
            capacity.safe_acquires.fetch_add(1, Ordering::SeqCst);
            self.requests.lock().unwrap().push(request.clone());
            if request.rpm_limit() > 0
                && let Some(delay) = capacity.next_rpm_retry.lock().unwrap().take()
            {
                return Ok(ProviderLeaseAcquisition::Busy {
                    retry_after: Some(delay),
                });
            }
            let acquired = match capacity.acquire(&request) {
                Some(guard) => ProviderLeaseAcquisition::Acquired(guard),
                None => ProviderLeaseAcquisition::Busy { retry_after: None },
            };
            if capacity.pause_acquire_reply.load(Ordering::SeqCst) {
                futures::future::pending::<()>().await;
            }
            Ok(acquired)
        })
    }

    fn load_state<'a>(
        &'a self,
        client_api_key_id: &'a ClientApiKeyId,
        provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        self.load_state_for_pool(
            client_api_key_id,
            provider_kind,
            accounts,
            Default::default(),
        )
    }

    fn load_state_for_pool<'a>(
        &'a self,
        _client_api_key_id: &'a ClientApiKeyId,
        _provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        Box::pin(async move {
            let capacity = self.capacity_for_pool(pool);
            capacity.state_reads.fetch_add(1, Ordering::SeqCst);
            let signals = accounts
                .iter()
                .map(|account| {
                    (
                        account.clone(),
                        capacity
                            .signals
                            .lock()
                            .unwrap()
                            .get(account)
                            .cloned()
                            .unwrap_or(AccountRuntimeSignals {
                                shift_usage: None,
                                in_flight: 0,
                                recent_requests: 0,
                                last_started_at: None,
                                quota_reset_at: None,
                                quota_reset_windows: None,
                                quota_remaining_rank: None,
                                rate_limited_until: None,
                                failure_rate_basis_points: None,
                                first_output_latency_ms: None,
                            }),
                    )
                })
                .collect();
            let mut cursor = self
                .round_robin_cursor
                .lock()
                .expect("round robin cursor lock");
            let current = *cursor;
            *cursor = cursor.wrapping_add(1);
            if let Some(hook) = capacity.after_state_load.lock().unwrap().take() {
                hook();
            }
            Ok(ProviderSchedulingState::new(signals, current))
        })
    }

    fn load_signals<'a>(
        &'a self,
        provider: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, AccountRuntimeSignals>, ProviderStoreError>>
    {
        self.load_signals_for_pool(provider, accounts, Default::default())
    }

    fn load_signals_for_pool<'a>(
        &'a self,
        _provider: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, AccountRuntimeSignals>, ProviderStoreError>>
    {
        Box::pin(async move {
            let capacity = self.capacity_for_pool(pool);
            capacity.signal_reads.fetch_add(1, Ordering::SeqCst);
            if capacity.pause_signals.load(Ordering::SeqCst) {
                futures::future::pending::<()>().await;
            }
            if capacity.fail_signals.load(Ordering::SeqCst) {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "test signals",
                ));
            }
            let signals = capacity.signals.lock().unwrap();
            Ok(accounts
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        signals
                            .get(id)
                            .cloned()
                            .unwrap_or_else(empty_capacity_signals),
                    )
                })
                .collect())
        })
    }

    fn load_waiting_counts_for_pool<'a>(
        &'a self,
        _provider: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, u32>, ProviderStoreError>> {
        Box::pin(async move {
            let counts = self.capacity_for_pool(pool).active_waits.lock().unwrap();
            Ok(accounts
                .iter()
                .map(|id| (id.clone(), counts.get(id).copied().unwrap_or(0)))
                .collect())
        })
    }

    fn try_acquire_wait(
        &self,
        request: ProviderWaitLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderWaitLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            let capacity = self.capacity_for_pool(request.concurrency_pool());
            let id = request.account_id().clone();
            let max_waiting = request.max_waiting().get();
            capacity.waits.lock().unwrap().push(request);
            if capacity.fail_wait.load(Ordering::SeqCst) {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "test wait",
                ));
            }
            let mut active = capacity.active_waits.lock().unwrap();
            if capacity.full.load(Ordering::SeqCst)
                || active.get(&id).copied().unwrap_or(0) >= max_waiting
            {
                return Ok(ProviderWaitLeaseAcquisition::Full);
            }
            *active.entry(id.clone()).or_default() += 1;
            drop(active);
            capacity.waiting.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderWaitLeaseAcquisition::Acquired(Box::new(
                TestCapacityWait {
                    state: Arc::clone(capacity),
                    id,
                    active: true,
                },
            )))
        })
    }

    fn try_acquire(
        &self,
        request: ProviderLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            if let ProviderLeaseRequest::Refresh(request) = &request {
                let account = request.account_id().clone();
                let accounts = if request.is_quota() {
                    &self.quota_accounts
                } else {
                    &self.refresh_accounts
                };
                return Ok(if accounts.lock().unwrap().insert(account.clone()) {
                    ProviderLeaseAcquisition::Acquired(Box::new(TestRefreshGuard {
                        accounts: Arc::clone(accounts),
                        account,
                    }))
                } else {
                    ProviderLeaseAcquisition::Busy { retry_after: None }
                });
            }
            if matches!(request, ProviderLeaseRequest::RefreshCapacity(_)) {
                return Ok(ProviderLeaseAcquisition::Acquired(Box::new(())));
            }
            let ProviderLeaseRequest::Scheduling(request) = request else {
                panic!("expected scheduling lease request");
            };
            let capacity = self.capacity_for_pool(request.concurrency_pool());
            if capacity.enabled.load(Ordering::SeqCst) {
                self.requests.lock().unwrap().push(request.clone());
                return Ok(match capacity.acquire(&request) {
                    Some(guard) => ProviderLeaseAcquisition::Acquired(guard),
                    None => ProviderLeaseAcquisition::Busy { retry_after: None },
                });
            }
            let account_busy = self
                .busy_accounts
                .lock()
                .expect("busy account lock")
                .contains(request.account_id());
            self.requests
                .lock()
                .expect("lease requests lock")
                .push(request);
            if *self.busy.lock().expect("lease busy lock") || account_busy {
                Ok(ProviderLeaseAcquisition::Busy {
                    retry_after: Some(Duration::from_millis(25)),
                })
            } else {
                Ok(ProviderLeaseAcquisition::Acquired(Box::new(())))
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct MemorySessionAffinity {
    resources: Mutex<BTreeMap<String, TestResource>>,
    pub(crate) before_admission: StorePause,
    pub(crate) resource_reads: AtomicUsize,

    cursors: Mutex<HashMap<(String, String), u64>>,
    operation_delay: Duration,
    delayed_operation: Option<&'static str>,
    bindings: Mutex<BTreeMap<(String, String), ProviderSessionAffinityBinding>>,
    aliases: Mutex<BTreeMap<(String, String), ProviderSessionAlias>>,
    lookups: Mutex<Vec<String>>,
    claim_ttls: Mutex<Vec<Duration>>,
    renewal_ttls: Mutex<Vec<Duration>>,
    bind_keys: Mutex<Vec<String>>,
    fail_next_lookup: AtomicBool,
    claim_barrier: Option<Arc<tokio::sync::Barrier>>,
}

impl MemorySessionAffinity {
    pub(crate) fn with_operation_delay(operation_delay: Duration) -> Self {
        Self {
            operation_delay,
            ..Self::default()
        }
    }

    pub(crate) fn with_delayed_operation(operation: &'static str, delay: Duration) -> Self {
        Self {
            operation_delay: delay,
            delayed_operation: Some(operation),
            ..Self::default()
        }
    }

    async fn delay_operation(&self, operation: &str) {
        if !self.operation_delay.is_zero()
            && self
                .delayed_operation
                .is_none_or(|selected| selected == operation)
        {
            tokio::time::sleep(self.operation_delay).await;
        }
    }

    pub(crate) fn bind_keys(&self) -> Vec<String> {
        self.bind_keys.lock().expect("affinity bind lock").clone()
    }

    pub(crate) fn with_claim_barrier(parties: usize) -> Self {
        Self {
            claim_barrier: Some(Arc::new(tokio::sync::Barrier::new(parties))),
            ..Self::default()
        }
    }

    pub(crate) fn fail_next_lookup(&self) {
        self.fail_next_lookup.store(true, Ordering::SeqCst);
    }

    pub(crate) fn renewal_ttls(&self) -> Vec<Duration> {
        self.renewal_ttls.lock().expect("affinity TTL lock").clone()
    }

    pub(crate) fn claim_ttls(&self) -> Vec<Duration> {
        self.claim_ttls
            .lock()
            .expect("affinity claim TTL lock")
            .clone()
    }

    pub(crate) fn lookup_keys(&self) -> Vec<String> {
        self.lookups.lock().expect("session affinity lock").clone()
    }

    pub(crate) fn binding_count(&self) -> usize {
        self.bindings.lock().expect("session affinity lock").len()
    }

    pub(crate) fn alias_count(&self) -> usize {
        self.aliases.lock().expect("session alias lock").len()
    }

    pub(crate) fn seed_binding(
        &self,
        provider_kind: &ProviderKind,
        key: &str,
        account_id: ProviderAccountId,
    ) {
        self.bindings.lock().expect("session affinity lock").insert(
            (provider_kind.as_str().to_owned(), key.to_owned()),
            ProviderSessionAffinityBinding::legacy(account_id),
        );
    }
}

struct TestResource {
    value: Vec<u8>,
    ttl: Duration,
    token: Option<String>,
}

impl MemorySessionAffinity {
    pub(crate) fn resource_ttls(&self) -> Vec<Duration> {
        self.resources
            .lock()
            .unwrap()
            .values()
            .map(|entry| entry.ttl)
            .collect()
    }

    pub(crate) fn expire_resources(&self) {
        self.resources.lock().unwrap().clear();
    }
}

impl ProviderResourceStore for MemorySessionAffinity {
    fn load_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, ProviderStoreError>> {
        Box::pin(async move {
            assert_eq!(provider.as_str(), "openai");
            self.resource_reads.fetch_add(1, Ordering::SeqCst);
            self.delay_operation("load_resource").await;
            Ok(self
                .resources
                .lock()
                .unwrap()
                .get(key.expose_to_store())
                .map(|entry| entry.value.clone()))
        })
    }

    fn update_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        update: ResourceUpdate<'a>,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            assert_eq!(provider.as_str(), "openai");
            let mut resources = self.resources.lock().unwrap();
            let key = key.expose_to_store();
            let Some(entry) = resources.get_mut(key) else {
                if let ResourceUpdate::Create { value, ttl } = update {
                    resources.insert(
                        key.to_owned(),
                        TestResource {
                            value: value.to_vec(),
                            ttl,
                            token: None,
                        },
                    );
                    return Ok(true);
                }
                return Ok(false);
            };
            match update {
                ResourceUpdate::Touch { expected, ttl } if expected == entry.value => {
                    entry.ttl = ttl
                }
                ResourceUpdate::Replace { expected, value } if expected == entry.value => {
                    entry.value = value.to_vec()
                }
                ResourceUpdate::ReplaceWithTtl {
                    expected,
                    value,
                    ttl,
                } if expected == entry.value => {
                    entry.value = value.to_vec();
                    entry.ttl = ttl;
                }
                ResourceUpdate::Remove { expected } if expected == entry.value => {
                    resources.remove(key);
                }
                ResourceUpdate::Claim {
                    expected,
                    ttl,
                    token,
                    ..
                } if expected == entry.value && entry.token.is_none() => {
                    entry.token = Some(token.to_owned());
                    entry.ttl = ttl;
                }
                ResourceUpdate::Renew {
                    expected,
                    ttl,
                    token,
                    ..
                } if expected == entry.value && entry.token.as_deref() == Some(token) => {
                    entry.ttl = ttl
                }
                ResourceUpdate::Release {
                    expected,
                    ttl,
                    token,
                } if expected == entry.value && entry.token.as_deref() == Some(token) => {
                    entry.token = None;
                    entry.ttl = ttl;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })
    }
}

impl ProviderSessionAffinityPort for MemorySessionAffinity {
    fn resources(&self) -> &dyn ProviderResourceStore {
        self
    }

    fn round_robin_cursor<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ClientApiKeyId,
    ) -> BoxFuture<'a, Result<u64, ProviderStoreError>> {
        Box::pin(async move {
            Ok(*self
                .cursors
                .lock()
                .unwrap()
                .get(&(provider.as_str().to_owned(), key.as_str().to_owned()))
                .unwrap_or(&0))
        })
    }
    fn admit_account<'a>(
        &'a self,
        provider: &'a ProviderKind,
        admission: gateway_core::provider_ports::ProviderAccountAdmission<'a>,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            use gateway_core::provider_ports::ProviderAccountAdmission;
            self.before_admission.wait().await;
            let claim = admission.session();
            if let Some(claim) = claim {
                self.delay_operation(if claim.expected.is_none() {
                    "claim"
                } else {
                    "renew"
                })
                .await;
                if claim.expected.is_none()
                    && let Some(barrier) = &self.claim_barrier
                {
                    barrier.wait().await;
                }
            }
            let mut bindings = self.bindings.lock().unwrap();
            let mut cursors = self.cursors.lock().unwrap();
            let key = claim.map(|claim| {
                (
                    provider.as_str().to_owned(),
                    claim.key.expose_to_store().to_owned(),
                )
            });
            if let (Some(claim), Some(key)) = (claim, &key)
                && bindings.get(key) != claim.expected
            {
                return Ok(false);
            }
            if let ProviderAccountAdmission::RoundRobin {
                client_key, cursor, ..
            } = admission
            {
                let cursor_key = (provider.as_str().to_owned(), client_key.as_str().to_owned());
                if *cursors.get(&cursor_key).unwrap_or(&0) != cursor {
                    return Ok(false);
                }
                cursors.insert(cursor_key, cursor.wrapping_add(1));
            }
            if let (Some(claim), Some(key)) = (claim, key) {
                bindings.insert(key, claim.binding.clone());
                if claim.expected.is_none() {
                    self.claim_ttls.lock().unwrap().push(claim.ttl);
                } else {
                    self.renewal_ttls.lock().unwrap().push(claim.ttl);
                }
            }
            Ok(true)
        })
    }

    fn admit_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: Option<&'a ProviderSessionAffinityBinding>,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation(if expected.is_none() { "claim" } else { "renew" })
                .await;
            if expected.is_none()
                && let Some(barrier) = &self.claim_barrier
            {
                barrier.wait().await;
            }
            let k = (
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            );
            let mut bindings = self.bindings.lock().expect("session affinity lock");
            if bindings.get(&k) != expected {
                return Ok(None);
            }
            let binding = expected
                .filter(|b| b.account_id() == account_id)
                .cloned()
                .unwrap_or_else(|| {
                    ProviderSessionAffinityBinding::new(
                        account_id.clone(),
                        BindingToken::generate(),
                    )
                });
            bindings.insert(k, binding.clone());
            if expected.is_none() {
                self.claim_ttls.lock().expect("claim TTL").push(ttl);
            } else {
                self.renewal_ttls.lock().expect("renew TTL").push(ttl);
            }
            Ok(Some(binding))
        })
    }

    fn load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderAccountId>, ProviderStoreError>> {
        Box::pin(async move {
            self.lookups
                .lock()
                .expect("session affinity lookup lock")
                .push(key.expose_to_store().to_owned());
            if self.fail_next_lookup.swap(false, Ordering::SeqCst) {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "test affinity lookup failure",
                ));
            }
            Ok(self
                .bindings
                .lock()
                .expect("session affinity lock")
                .get(&(
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .cloned()
                .map(|binding| binding.account_id().clone()))
        })
    }

    fn bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        account_id: &'a ProviderAccountId,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            self.bind_keys
                .lock()
                .expect("affinity bind lock")
                .push(key.expose_to_store().to_owned());
            self.bindings.lock().expect("session affinity lock").insert(
                (
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ),
                ProviderSessionAffinityBinding::legacy(account_id.clone()),
            );
            Ok(())
        })
    }

    fn claim_or_load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate_account_id: &'a ProviderAccountId,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>> {
        Box::pin(async move {
            if let Some(barrier) = &self.claim_barrier {
                barrier.wait().await;
            }
            let mut bindings = self.bindings.lock().expect("session affinity lock");
            Ok(bindings
                .entry((
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .or_insert_with(|| {
                    ProviderSessionAffinityBinding::new(
                        candidate_account_id.clone(),
                        BindingToken::generate(),
                    )
                })
                .clone()
                .account_id()
                .clone())
        })
    }

    fn compare_and_bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected_account_id: &'a ProviderAccountId,
        replacement_account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>> {
        Box::pin(async move {
            let binding_key = (
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            );
            let mut bindings = self.bindings.lock().expect("session affinity lock");
            if bindings
                .get(&binding_key)
                .is_none_or(|current| current.account_id() == expected_account_id)
            {
                bindings.insert(
                    binding_key,
                    ProviderSessionAffinityBinding::legacy(replacement_account_id.clone()),
                );
                self.renewal_ttls
                    .lock()
                    .expect("affinity TTL lock")
                    .push(ttl);
                return Ok(replacement_account_id.clone());
            }
            bindings
                .get(&binding_key)
                .map(|binding| binding.account_id().clone())
                .ok_or_else(|| {
                    ProviderStoreError::new(
                        gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                        "resolve in-memory provider session affinity",
                    )
                })
        })
    }

    fn load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("load_binding").await;
            self.lookups
                .lock()
                .expect("session affinity lookup lock")
                .push(key.expose_to_store().to_owned());
            if self.fail_next_lookup.swap(false, Ordering::SeqCst) {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "test affinity lookup failure",
                ));
            }
            Ok(self
                .bindings
                .lock()
                .expect("session affinity lock")
                .get(&(
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .cloned())
        })
    }

    fn load_alias<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        alias: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAlias>, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("load_alias").await;
            Ok(self
                .aliases
                .lock()
                .expect("session alias lock")
                .get(&(
                    provider_kind.as_str().to_owned(),
                    alias.expose_to_store().to_owned(),
                ))
                .cloned())
        })
    }

    fn bind_alias<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        alias: &'a ProviderSessionAffinityKey,
        session: &'a ProviderSessionAlias,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("bind_alias").await;
            let alias_key = (
                provider_kind.as_str().to_owned(),
                alias.expose_to_store().to_owned(),
            );
            let mut aliases = self.aliases.lock().expect("session alias lock");
            if aliases.get(&alias_key).is_none_or(|current| {
                current.session_key() == session.session_key()
                    && current.root_session_key() == session.root_session_key()
            }) {
                aliases.entry(alias_key).or_insert_with(|| session.clone());
                self.renewal_ttls
                    .lock()
                    .expect("affinity TTL lock")
                    .push(ttl);
                Ok(true)
            } else {
                Ok(false)
            }
        })
    }

    fn claim_or_load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("claim").await;
            if let Some(barrier) = &self.claim_barrier {
                barrier.wait().await;
            }
            let mut bindings = self.bindings.lock().expect("session affinity lock");
            self.claim_ttls.lock().unwrap().push(ttl);
            Ok(bindings
                .entry((
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .or_insert_with(|| candidate.clone())
                .clone())
        })
    }

    fn renew_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("renew").await;
            let bindings = self.bindings.lock().unwrap();
            let matches = bindings.get(&(
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            )) == Some(expected);
            if matches {
                self.renewal_ttls.lock().unwrap().push(ttl);
            }
            Ok(matches)
        })
    }

    fn compare_and_bind_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: &'a ProviderSessionAffinityBinding,
        replacement: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>> {
        Box::pin(async move {
            self.delay_operation("compare_and_bind").await;
            let binding_key = (
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            );
            let mut bindings = self.bindings.lock().expect("session affinity lock");
            if bindings
                .get(&binding_key)
                .is_none_or(|current| current == expected)
            {
                bindings.insert(binding_key, replacement.clone());
                self.renewal_ttls
                    .lock()
                    .expect("affinity TTL lock")
                    .push(ttl);
                return Ok(replacement.clone());
            }
            bindings.get(&binding_key).cloned().ok_or_else(|| {
                ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "resolve in-memory provider session affinity binding",
                )
            })
        })
    }

    fn clear<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            Ok(self
                .bindings
                .lock()
                .expect("session affinity lock")
                .remove(&(
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .is_some())
        })
    }
}

#[derive(Default)]
pub(crate) struct MemorySessionExclusions {
    read_delay: Duration,
    states: Mutex<BTreeMap<(String, String), ProviderSessionExclusions>>,
    revision: AtomicUsize,
    pub(crate) lookups: Mutex<Vec<ProviderSessionAffinityKey>>,
    pub(crate) fail_reads: AtomicBool,
}

impl MemorySessionExclusions {
    pub(crate) fn with_read_delay(read_delay: Duration) -> Self {
        Self {
            read_delay,
            ..Self::default()
        }
    }
}

impl ProviderSessionExclusionPort for MemorySessionExclusions {
    fn load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionExclusions>, ProviderStoreError>> {
        Box::pin(async move {
            self.lookups.lock().unwrap().push(key.clone());
            if !self.read_delay.is_zero() {
                tokio::time::sleep(self.read_delay).await;
            }
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(ProviderStoreError::new(
                    gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                    "test session exclusions",
                ));
            }
            Ok(self
                .states
                .lock()
                .expect("session exclusion lock")
                .get(&(
                    provider_kind.as_str().to_owned(),
                    key.expose_to_store().to_owned(),
                ))
                .cloned())
        })
    }

    fn record_failure<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        account_id: &'a ProviderAccountId,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionExclusions, ProviderStoreError>> {
        Box::pin(async move {
            let key = (
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            );
            let mut states = self.states.lock().expect("session exclusion lock");
            let mut excluded_accounts = states
                .get(&key)
                .map(|state| state.excluded_accounts().clone())
                .unwrap_or_default();
            excluded_accounts.insert(account_id.clone());
            let state = ProviderSessionExclusions::new(
                excluded_accounts,
                self.revision.fetch_add(1, Ordering::SeqCst).to_string(),
            );
            states.insert(key, state.clone());
            Ok(state)
        })
    }

    fn clear<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected_revision: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let key = (
                provider_kind.as_str().to_owned(),
                key.expose_to_store().to_owned(),
            );
            let mut states = self.states.lock().expect("session exclusion lock");
            if states
                .get(&key)
                .is_some_and(|state| state.revision() == expected_revision)
            {
                states.remove(&key);
                Ok(true)
            } else {
                Ok(false)
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct MemoryCatalogCache {
    values: Mutex<BTreeMap<String, OpaqueProviderData>>,
}

impl ProviderCatalogCachePort for MemoryCatalogCache {
    fn replace<'a>(
        &'a self,
        key: &'a ProviderCatalogCacheKey,
        catalog: &'a OpaqueProviderData,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            self.values
                .lock()
                .expect("catalog cache")
                .insert(key.scope().as_str().to_owned(), catalog.clone());
            Ok(())
        })
    }

    fn read<'a>(
        &'a self,
        key: &'a ProviderCatalogCacheKey,
    ) -> BoxFuture<'a, Result<Option<OpaqueProviderData>, ProviderStoreError>> {
        Box::pin(async move {
            Ok(self
                .values
                .lock()
                .expect("catalog cache")
                .get(key.scope().as_str())
                .cloned())
        })
    }
}

pub(crate) fn catalog_cache() -> Arc<dyn ProviderCatalogCachePort> {
    Arc::new(MemoryCatalogCache::default())
}

pub(crate) fn profile(account_id: &str) -> CodexAccountProfile {
    let now = chrono::Utc::now();
    CodexAccountProfile {
        oauth_subject: format!("subject-{account_id}"),
        poid: Some(format!("poid-{account_id}")),
        chatgpt_account_id: account_id.to_owned(),
        chatgpt_user_id: format!("user-{account_id}"),
        email: Some(format!("{account_id}@example.com")),
        plan_type: Some("pro".to_owned()),
        access_token_expires_at: Some(now + chrono::Duration::hours(1)),
    }
}

pub(crate) struct RequestProfileRuntimePolicy(
    pub(crate) std::sync::Mutex<gateway_core::account::OpaqueProviderData>,
);

impl gateway_core::provider_ports::ProviderRuntimePolicyPort for RequestProfileRuntimePolicy {
    fn load_request_profile<'a>(
        &'a self,
        provider: &'a ProviderKind,
    ) -> futures::future::BoxFuture<
        'a,
        Result<
            Option<gateway_core::account::OpaqueProviderData>,
            gateway_core::provider_ports::ProviderStoreError,
        >,
    > {
        assert_eq!(provider.as_str(), "openai");
        let profile = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(Some(profile)) })
    }

    fn load_refresh_policy(
        &self,
    ) -> futures::future::BoxFuture<
        '_,
        Result<
            gateway_core::provider_ports::ProviderRefreshPolicy,
            gateway_core::provider_ports::ProviderStoreError,
        >,
    > {
        Box::pin(async { crate::support::runtime_policy().load_refresh_policy().await })
    }
}

pub(crate) struct StaticRuntimePolicy;

impl ProviderRuntimePolicyPort for StaticRuntimePolicy {
    fn load_refresh_policy(
        &self,
    ) -> BoxFuture<'_, Result<ProviderRefreshPolicy, ProviderStoreError>> {
        Box::pin(async {
            ProviderRefreshPolicy::try_new(
                Duration::from_secs(60 * 60),
                NonZeroU32::new(2).expect("positive concurrency"),
            )
        })
    }
}

pub(crate) fn runtime_policy() -> Arc<dyn ProviderRuntimePolicyPort> {
    Arc::new(StaticRuntimePolicy)
}

pub(crate) fn fedramp_secret(access_token: &str) -> CodexOAuthSecret {
    use base64::Engine as _;
    let mut credential = secret(access_token);
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(br#"{"https://api.openai.com/auth":{"chatgpt_account_is_fedramp":true}}"#);
    credential.id_token = Some(format!("header.{claims}.signature").into());
    credential
}

pub(crate) fn secret(access_token: &str) -> CodexOAuthSecret {
    CodexOAuthSecret {
        pat_fedramp: false,
        access_token: SecretString::from(access_token.to_owned()),
        refresh_token: Some(SecretString::from(format!("rt-{access_token}"))),
        id_token: None,
    }
}

pub(crate) fn account_policy() -> gateway_core::account::AccountSelectionPolicy {
    gateway_core::account::AccountSelectionPolicy::new(
        gateway_core::account::RotationStrategy::Smart,
        NonZeroU32::new(2).expect("nonzero concurrency"),
        Duration::from_millis(10),
    )
}

/// In-memory account and model cooldowns with credential revision isolation.
type CooldownReadHook =
    dyn Fn(ProviderAccountId) -> BoxFuture<'static, Result<(), ProviderStoreError>> + Send + Sync;
#[derive(Clone, Default)]
pub(crate) struct MemoryCooldownPort {
    before_read: Option<Arc<CooldownReadHook>>,
    pub(crate) protection: Option<gateway_core::provider_ports::AccountProtectionState>,
    pub(crate) cooldowns: Arc<Mutex<BTreeMap<ProviderAccountId, ProviderCooldown>>>,
    pub(crate) protection_results: Arc<Mutex<Vec<(ProviderAccountId, bool)>>>,
    pub(crate) scoped:
        Arc<Mutex<BTreeMap<(ProviderAccountId, ProviderCooldownScope), ProviderScopedCooldown>>>,
}

impl MemoryCooldownPort {
    pub(crate) fn with_read_hook(mut self, hook: Arc<CooldownReadHook>) -> Self {
        self.before_read = Some(hook);
        self
    }

    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record(&self, cooldown: ProviderCooldown) -> bool {
        let mut cooldowns = self.cooldowns.lock().expect("cooldown lock");
        let current = cooldowns.get(cooldown.account_id());
        if current
            .is_some_and(|current| current.credential_revision() > cooldown.credential_revision())
            || cooldown.until() <= SystemTime::now()
        {
            return false;
        }
        let should_write = current.is_none_or(|current| {
            current.credential_revision() < cooldown.credential_revision()
                || current.until() < cooldown.until()
        });
        let retained = if should_write {
            cooldown
        } else {
            current.unwrap().clone()
        };
        cooldowns.insert(
            retained.account_id().clone(),
            retained.with_observation_token(Some(uuid::Uuid::new_v4().to_string())),
        );
        should_write
    }
}

impl ProviderCooldownPort for MemoryCooldownPort {
    fn read_protection<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        revision: CredentialRevision,
    ) -> BoxFuture<
        'a,
        Result<Option<gateway_core::provider_ports::AccountProtectionState>, ProviderStoreError>,
    > {
        Box::pin(async move {
            Ok(self
                .protection
                .as_ref()
                .filter(|p| p.account_id == *account_id && p.credential_revision == revision)
                .cloned())
        })
    }

    fn begin_protection<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        revision: CredentialRevision,
        fingerprint: &'a str,
        _: gateway_core::routing::ConfigRevision,
    ) -> BoxFuture<
        'a,
        Result<Option<gateway_core::provider_ports::AccountProtectionGuard>, ProviderStoreError>,
    > {
        Box::pin(async move {
            Ok(Some(gateway_core::provider_ports::AccountProtectionGuard {
                account_id: account_id.clone(),
                credential_revision: revision,
                policy_generation: fingerprint.to_owned(),
                reset_generation: "test".into(),
                evidence_version: 0,
            }))
        })
    }

    fn record_protection_success<'a>(
        &'a self,
        guard: &'a gateway_core::provider_ports::AccountProtectionGuard,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.protection_results
                .lock()
                .unwrap()
                .push((guard.account_id.clone(), true));
            Ok(true)
        })
    }

    fn record_protection_failure<'a>(
        &'a self,
        guard: &'a gateway_core::provider_ports::AccountProtectionGuard,
        _: &'a gateway_core::account::AccountErrorProtection,
        _: &'a [gateway_core::account::AccountProtectionMatch],
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            self.protection_results
                .lock()
                .unwrap()
                .push((guard.account_id.clone(), false));
            Ok(true)
        })
    }

    fn clear_if_observed<'a>(
        &'a self,
        observed: &'a ProviderCooldown,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let mut cooldowns = self.cooldowns.lock().expect("cooldown lock");
            let matches = cooldowns.get(observed.account_id()).is_some_and(|current| {
                current.credential_revision() == observed.credential_revision()
                    && current.until() == observed.until()
                    && observed.observation_token().is_some()
                    && current.observation_token() == observed.observation_token()
            });
            if matches {
                cooldowns.remove(observed.account_id());
            }
            Ok(matches)
        })
    }

    fn put_if_later(
        &self,
        cooldown: ProviderCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async move { Ok(self.record(cooldown)) })
    }

    fn read<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCooldown>, ProviderStoreError>> {
        Box::pin(async move {
            if let Some(hook) = &self.before_read {
                hook(account_id.clone()).await?;
            }
            Ok(self
                .cooldowns
                .lock()
                .expect("cooldown lock")
                .get(account_id)
                .cloned())
        })
    }

    fn clear<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn put_scoped_if_later(
        &self,
        cooldown: ProviderScopedCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let mut scoped = self.scoped.lock().expect("scoped cooldown lock");
            let key = (cooldown.account_id().clone(), cooldown.scope().clone());
            let current = scoped.get(&key);
            if cooldown.until() <= SystemTime::now()
                || current.is_some_and(|current| {
                    current.credential_revision() > cooldown.credential_revision()
                })
            {
                return Ok(false);
            }
            let changed = current.is_none_or(|current| {
                current.credential_revision() < cooldown.credential_revision()
                    || current.until() < cooldown.until()
            });
            if changed {
                scoped.insert(key, cooldown);
            }
            Ok(changed)
        })
    }

    fn read_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
    ) -> BoxFuture<'a, Result<Option<ProviderScopedCooldown>, ProviderStoreError>> {
        Box::pin(async move {
            Ok(self
                .scoped
                .lock()
                .expect("scoped cooldown lock")
                .get(&(account_id.clone(), scope.clone()))
                .cloned())
        })
    }

    fn clear_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
        through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async move {
            let mut scoped = self.scoped.lock().unwrap();
            let key = (account_id.clone(), scope.clone());
            if scoped
                .get(&key)
                .is_some_and(|cooldown| cooldown.credential_revision() > through_revision)
            {
                return Ok(false);
            }
            Ok(scoped.remove(&key).is_some())
        })
    }

    fn clear_all<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }
}

pub(crate) async fn seed_account_catalog(
    store: &MemoryAccountStore,
    id: &str,
    protocol: u8,
    catalog: serde_json::Value,
) {
    use gateway_core::account::AccountCatalogObservation;
    let account = store.account(id).unwrap();
    let mut document = vec![protocol];
    serde_json::to_writer(&mut document, &catalog).unwrap();
    assert!(
        store
            .save_account_catalog(
                &AccountCatalogObservation {
                    account_id: account.id().clone(),
                    revision: account.revision(),
                    plan: account.plan_type().map(str::to_owned),
                    etag: None,
                    observed_at: SystemTime::now(),
                },
                &document
            )
            .await
            .unwrap()
    );
}
