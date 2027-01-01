use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::future::BoxFuture;
use gateway_admin::{
    AdminConfig, AdminServices, InitialAdminPassword,
    model::{
        MutationContext, Revision,
        account_groups::{
            AccountGroupAccountSummary, AccountGroupCapacity, AccountGroupColor,
            AccountGroupListQuery, AccountGroupMemberFact, AccountGroupMutation, AccountGroupPage,
            AccountGroupRecord, AccountGroupUsage, DeleteAccountGroup, NewAccountGroup,
            SetAccountGroupEnabled, UpdateAccountGroup,
        },
        accounts::{
            AccountCumulativeCost, AccountListQuery, AccountPage, AccountPageItem,
            AccountRuntimeSnapshot, AccountUpdateResult, AccountUsage, AccountUsageWindowQuery,
            AccountUsageWindowResult, AccountsUpdateResult, BatchUpdateAccounts, DeleteAccounts,
            UpdateAccount,
        },
        auth::{AdminAuditEvent, AdminSession},
        client_distribution::{
            ClientArchitecture, ClientDownloadPackage, ClientDownloadSource,
            CodexDesktopWindowsDownloads,
        },
        client_keys::{
            ClientKeyListQuery, ClientKeyPage, ClientKeyRecord, ClientKeySecret, DeleteClientKey,
            NewClientKey, SetClientKeyEnabled, UpdateClientKey,
        },
        observability::{
            DashboardObservation, DecimalAmount, DiagnosticDimension, DiagnosticObservation,
            DiagnosticObservationPage, DiagnosticPageQuery, OpsError, OpsErrorPage, OpsErrorQuery,
            RequestMetricPoint, RequestMetrics, TimeRange, UsageDetail, UsageFilter,
            UsageListRecord, UsageOverview, UsagePage, UsageQuery,
        },
        provider_credentials::{
            AccountDirectoryItem, AuthorizationCommit, AuthorizationStarted, CompleteAuthorization,
            CredentialDetails, CredentialImportCommit, CredentialImportResult, CredentialListQuery,
            CredentialMutationResult, CredentialPage, CredentialRotationCommit,
            PendingAuthorizationMutation, PrepareCredentialImport, PrepareCredentialRefresh,
            PrepareCredentialRotation, PreparedAuthorizationCommit, PreparedCredentialImport,
            PreparedCredentialRotation, ProviderExport, ProviderExportCredentialInput,
            ProviderModels, ProviderQuota,
        },
        settings::{
            AdminApiKey, AdminApiKeyMutation, ModelMappings, ReplaceRuntimeSettings,
            RotationStrategy, RuntimeSettings,
        },
        system::{SystemOperationAccepted, SystemUpdateDetail, SystemUpdateStatus, SystemVersion},
    },
    ports::{
        client_distribution::ClientDistributionResolver,
        provider::{ProviderAdmin, ProviderAdminError, ProviderAdminErrorKind},
        store::{
            AccountGroupStore, AccountRuntimeStore, AccountStore, AdminAccountStorePorts,
            AdminStoreError, AdminStoreErrorKind, AdminStorePorts, AdminStoreResult, AuthStore,
            ClientKeyStore, ObservabilityStore, ProviderEgressStore, SettingsStore,
        },
        system::{
            SystemOperationError, SystemOperationErrorKind, SystemOperations,
            SystemUpdateEventStream,
        },
    },
};
use gateway_api::admin::AdminSessionState;
use gateway_core::{
    account::{AccountStatusFacts, CredentialState, FastMode, ProviderAccountId, QuotaState},
    engine::probe::{AccountProbe, AccountProbeError, AccountProbeRequest, AccountProbeResult},
    policy::{ClientApiKeyId, RateLimits},
    routing::{ConfigRevision, ProviderKind, PublicModelId, UpstreamModelId},
    runtime::SnapshotControl,
};

mod account_groups;
mod accounts;
mod auth;
mod client_keys;
mod compression;
mod egress;
mod errors;
mod google_profiles;
mod log_cleanup;
mod notifications;
mod observability;
mod outbound_user_agent;
mod proxies;
mod proxy_capacity;
mod quality_ops;
mod relogin;
mod request_capture;
mod reset_credits;
mod settings;
mod system;
mod wire;

pub(super) struct AdminTestFixture {
    pub schedules: Arc<accounts::schedules::MemorySchedules>,
    pub client_key: Arc<Mutex<Option<ClientKeyRecord>>>,
    pub provider_quota: Arc<Mutex<Option<ProviderQuota>>>,
    pub provider_quota_gate: Arc<Mutex<Option<Arc<ProviderQuotaGate>>>>,

    pub services: AdminServices,
    pub auth: Arc<MemoryAuthStore>,
    pub settings: Arc<MemorySettingsStore>,
    pub account: Arc<Mutex<Option<AccountDirectoryItem>>>,
    pub usage_records: Arc<Mutex<Vec<UsageListRecord>>>,
    pub usage_detail: Arc<Mutex<Option<UsageDetail>>>,
    pub metric_observation:
        Arc<Mutex<Option<gateway_admin::model::observability::UsageInsightsObservation>>>,
    pub metric_query: Arc<Mutex<Option<(TimeRange, UsageFilter)>>>,
    pub key_usage_queries: Arc<Mutex<Vec<(TimeRange, String)>>>,
    pub diagnostics: Arc<Mutex<Vec<DiagnosticObservation>>>,
    pub ops_errors: Arc<Mutex<Vec<OpsError>>>,
    pub ops_query: Arc<Mutex<Option<OpsErrorQuery>>>,
    pub dashboard_observation: Arc<Mutex<Option<DashboardObservation>>>,
    pub dashboard_summary_range: Arc<Mutex<Option<TimeRange>>>,
    pub provider_error: Arc<Mutex<Option<ProviderAdminError>>>,
    pub provider_models: Arc<Mutex<Option<ProviderModels>>>,
}

impl AdminTestFixture {
    pub async fn new() -> Self {
        Self::with_system(Arc::new(UnusedSystem)).await
    }

    pub async fn with_system(system: Arc<dyn SystemOperations>) -> Self {
        Self::with_ports(system, None, Arc::new(proxies::SuccessfulProbe)).await
    }

    pub async fn with_egress(egress: Arc<dyn ProviderEgressStore>) -> Self {
        Self::with_ports(
            Arc::new(UnusedSystem),
            Some(egress),
            Arc::new(proxies::SuccessfulProbe),
        )
        .await
    }

    async fn with_ports(
        system: Arc<dyn SystemOperations>,
        egress: Option<Arc<dyn ProviderEgressStore>>,
        proxy_probe: Arc<dyn gateway_admin::ports::proxy::ProxyProbe>,
    ) -> Self {
        Self::with_profile_store(system, egress, proxy_probe, None).await
    }

    async fn with_profile_store(
        system: Arc<dyn SystemOperations>,
        egress: Option<Arc<dyn ProviderEgressStore>>,
        proxy_probe: Arc<dyn gateway_admin::ports::proxy::ProxyProbe>,
        profiles: Option<Arc<dyn gateway_admin::ports::google_profiles::GoogleProfilesStore>>,
    ) -> Self {
        let api_key = Arc::new(Mutex::new(None));
        let auth = Arc::new(MemoryAuthStore::new(api_key.clone()));
        let settings = Arc::new(MemorySettingsStore::new(api_key));
        let client_key = Arc::new(Mutex::new(None));
        let provider_quota = Arc::new(Mutex::new(None));
        let provider_quota_gate = Arc::new(Mutex::new(None));
        let client_keys = Arc::new(MemoryClientKeyStore(client_key.clone()));
        let account_groups = Arc::new(MemoryAccountGroupStore::new());
        let usage_records = Arc::new(Mutex::new(Vec::new()));
        let usage_detail = Arc::new(Mutex::new(None));
        let metric_observation = Arc::new(Mutex::new(None));
        let metric_query = Arc::new(Mutex::new(None));
        let key_usage_queries = Arc::new(Mutex::new(Vec::new()));
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let ops_errors = Arc::new(Mutex::new(Vec::new()));
        let ops_query = Arc::new(Mutex::new(None));
        let dashboard_observation = Arc::new(Mutex::new(None));
        let dashboard_summary_range = Arc::new(Mutex::new(None));
        let provider_error = Arc::new(Mutex::new(None));
        let provider_models = Arc::new(Mutex::new(None));
        let account = Arc::new(Mutex::new(None));
        let unused = Arc::new(UnusedStore {
            account: Arc::clone(&account),
            usage_records: Arc::clone(&usage_records),
            usage_detail: Arc::clone(&usage_detail),
            metric_observation: Arc::clone(&metric_observation),
            metric_query: Arc::clone(&metric_query),
            key_usage_queries: Arc::clone(&key_usage_queries),
            diagnostics: Arc::clone(&diagnostics),
            ops_errors: Arc::clone(&ops_errors),
            ops_query: Arc::clone(&ops_query),
            dashboard_observation: Arc::clone(&dashboard_observation),
            dashboard_summary_range: Arc::clone(&dashboard_summary_range),
        });
        let schedules = Arc::new(accounts::schedules::MemorySchedules::default());
        let stores = AdminStorePorts::new(
            AdminAccountStorePorts::new(
                unused.clone(),
                unused.clone(),
                account_groups.clone(),
                Arc::new(proxies::MemoryProxies::default()),
            ),
            auth.clone(),
            client_keys.clone(),
            unused.clone(),
            unused.clone(),
            settings.clone(),
            gateway_admin::ports::backup::BackupStorePorts::disabled(),
            unused,
        );
        let stores = stores.with_schedules(schedules.clone());
        let stores = match egress {
            Some(egress) => stores.with_egress(egress),
            None => stores,
        };
        let stores = match profiles {
            Some(profiles) => stores.with_google_profiles(profiles),
            None => stores,
        };
        let providers: Vec<Arc<dyn ProviderAdmin>> = vec![
            Arc::new(UnusedProvider::new(
                "openai",
                Arc::clone(&account),
                Arc::clone(&provider_error),
                Arc::clone(&provider_models),
                Arc::clone(&provider_quota),
                Arc::clone(&provider_quota_gate),
            )),
            Arc::new(UnusedProvider::new(
                "xai",
                Arc::clone(&account),
                Arc::clone(&provider_error),
                Arc::clone(&provider_models),
                Arc::clone(&provider_quota),
                Arc::clone(&provider_quota_gate),
            )),
        ];
        let bundle = gateway_admin::initialize(
            AdminConfig {
                session_absolute_ttl_minutes: 30 * 24 * 60,
                session_ttl_minutes: 60,
                default_username: "admin_1".to_owned(),
                default_password: InitialAdminPassword::new("strong-admin-password"),
            },
            stores,
            providers,
            Arc::new(NoopSnapshot),
            gateway_core::runtime::RuntimeSnapshotHandle::default(),
            (Arc::new(NoopProbe), proxy_probe),
            Arc::new(StaticClientDistribution),
            Arc::new(OfflinePricing),
            (
                system,
                Arc::new(gateway_admin::ports::notification::DisabledNotificationDelivery),
            ),
        )
        .await
        .expect("initialize test admin services");
        Self {
            schedules,
            client_key,
            provider_quota,
            provider_quota_gate,
            services: bundle.services(),
            auth,
            settings,
            account,
            usage_records,
            usage_detail,
            metric_observation,
            metric_query,
            key_usage_queries,
            diagnostics,
            ops_errors,
            ops_query,
            dashboard_observation,
            dashboard_summary_range,
            provider_error,
            provider_models,
        }
    }

    pub fn state(&self) -> AdminTestState {
        AdminTestState(self.services.clone())
    }
}

struct StaticClientDistribution;

#[async_trait]
impl ClientDistributionResolver for StaticClientDistribution {
    async fn resolve_codex_desktop_windows(&self, _: bool) -> CodexDesktopWindowsDownloads {
        CodexDesktopWindowsDownloads {
            resolved_at: Utc::now(),
            cached: false,
            warning: None,
            packages: vec![ClientDownloadPackage {
                architecture: ClientArchitecture::X64,
                source: ClientDownloadSource::MicrosoftStore,
                version: Some("26.825.6671.0".to_owned()),
                file_name: "OpenAI.Codex_26.825.6671.0_x64__2p2nqsd0c76g0.msix".to_owned(),
                size_bytes: Some(744_250_000),
                download_url:
                    "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/test"
                        .to_owned(),
                expires_at: Some(Utc::now() + Duration::hours(1)),
            }],
        }
    }
}

#[derive(Clone)]
pub(super) struct AdminTestState(AdminServices);

impl AdminSessionState for AdminTestState {
    async fn platform_icon_names(&self) -> std::io::Result<std::collections::HashSet<String>> {
        Ok(["DeepSeek", "Claude", "Adobe", "Gemini"]
            .map(str::to_owned)
            .into())
    }
    fn admin_services(&self) -> &AdminServices {
        &self.0
    }
}

pub(super) struct MemoryAuthStore {
    password_hash: Mutex<Option<String>>,
    sessions: Mutex<BTreeMap<String, AdminSession>>,
    audits: Mutex<Vec<AdminAuditEvent>>,
    api_key: Arc<Mutex<Option<AdminApiKey>>>,
    fail_audit: AtomicBool,
}

impl MemoryAuthStore {
    fn new(api_key: Arc<Mutex<Option<AdminApiKey>>>) -> Self {
        Self {
            password_hash: Mutex::new(None),
            sessions: Mutex::new(BTreeMap::new()),
            audits: Mutex::new(Vec::new()),
            api_key,
            fail_audit: AtomicBool::new(false),
        }
    }

    pub fn insert_session(&self, session_id: &str) {
        self.sessions.lock().expect("sessions").insert(
            session_id.to_owned(),
            AdminSession {
                admin_user_id: "admin_1".to_owned(),
                absolute_expires_at: None,
                renewal: None,
                expires_at: Utc::now() + Duration::hours(1),
                credential_fingerprint: {
                    use base64::Engine as _;
                    use sha2::Digest as _;
                    let stored = self.password_hash.lock().expect("hash");
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(
                        stored.as_deref().expect("initialized hash").as_bytes(),
                    ))
                },
            },
        );
    }

    pub fn set_api_key(&self, value: &str) {
        *self.api_key.lock().expect("API key") = Some(AdminApiKey::new(value));
    }

    pub fn fail_audit(&self, fail: bool) {
        self.fail_audit.store(fail, Ordering::SeqCst);
    }

    pub fn session_count(&self) -> usize {
        self.sessions.lock().expect("sessions").len()
    }

    pub fn audit_count(&self) -> usize {
        self.audits.lock().expect("audits").len()
    }
}

#[async_trait]
impl AuthStore for MemoryAuthStore {
    async fn compare_exchange_session(
        &self,
        id: &str,
        expected: &AdminSession,
        replacement: Option<&AdminSession>,
    ) -> AdminStoreResult<Option<AdminSession>> {
        let mut sessions = self.sessions.lock().expect("sessions");
        let Some(current) = sessions
            .get_mut(id)
            .filter(|session| session.retained_until() > Utc::now())
        else {
            return Ok(None);
        };
        if current == expected {
            if let Some(replacement) = replacement {
                *current = replacement.clone();
            } else {
                sessions.remove(id);
                return Ok(None);
            }
        }
        Ok(Some(current.clone()))
    }

    async fn change_password(
        &self,
        _: &str,
        expected: &str,
        hash: &str,
        audit: AdminAuditEvent,
    ) -> AdminStoreResult<bool> {
        let mut stored = self.password_hash.lock().expect("hash");
        if self.fail_audit.load(Ordering::SeqCst) {
            return Err(unavailable("auth audit"));
        }
        if stored.as_deref() != Some(expected) {
            return Ok(false);
        }
        *stored = Some(hash.to_owned());
        self.audits.lock().expect("audits").push(audit);
        Ok(true)
    }
    async fn consume_password_change_attempt(
        &self,
        _: &str,
        _: u32,
        _: u64,
    ) -> AdminStoreResult<bool> {
        Ok(true)
    }
    async fn load_password_hash(&self, _: &str) -> AdminStoreResult<Option<String>> {
        Ok(self.password_hash.lock().expect("password hash").clone())
    }

    async fn create_password_hash_if_absent(
        &self,
        _: &str,
        password_hash: &str,
    ) -> AdminStoreResult<bool> {
        let mut stored = self.password_hash.lock().expect("password hash");
        if stored.is_some() {
            return Ok(false);
        }
        *stored = Some(password_hash.to_owned());
        Ok(true)
    }

    async fn load_admin_api_key(&self) -> AdminStoreResult<Option<AdminApiKey>> {
        Ok(self.api_key.lock().expect("API key").clone())
    }

    async fn load_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>> {
        Ok(self
            .sessions
            .lock()
            .expect("sessions")
            .get(session_id)
            .cloned())
    }

    async fn store_session(
        &self,
        session_id: &str,
        session: &AdminSession,
    ) -> AdminStoreResult<()> {
        self.sessions
            .lock()
            .expect("sessions")
            .insert(session_id.to_owned(), session.clone());
        Ok(())
    }

    async fn delete_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>> {
        Ok(self.sessions.lock().expect("sessions").remove(session_id))
    }

    async fn append_audit_event(&self, event: AdminAuditEvent) -> AdminStoreResult<()> {
        if self.fail_audit.load(Ordering::SeqCst) {
            return Err(unavailable("auth audit"));
        }
        self.audits.lock().expect("audits").push(event);
        Ok(())
    }
}

pub(super) struct MemorySettingsStore {
    settings: Mutex<RuntimeSettings>,
    api_key: Arc<Mutex<Option<AdminApiKey>>>,
}

impl MemorySettingsStore {
    fn new(api_key: Arc<Mutex<Option<AdminApiKey>>>) -> Self {
        Self {
            settings: Mutex::new(test_runtime_settings()),
            api_key,
        }
    }

    pub fn set_api_key(&self, value: &str) {
        *self.api_key.lock().expect("API key") = Some(AdminApiKey::new(value));
    }
}

#[async_trait]
impl SettingsStore for MemorySettingsStore {
    async fn load_runtime_settings(&self) -> AdminStoreResult<RuntimeSettings> {
        Ok(self.settings.lock().expect("settings").clone())
    }

    async fn admin_api_key_exists(&self) -> AdminStoreResult<bool> {
        Ok(self.api_key.lock().expect("API key").is_some())
    }

    async fn replace_runtime_settings(
        &self,
        command: ReplaceRuntimeSettings,
        _: &MutationContext,
    ) -> AdminStoreResult<RuntimeSettings> {
        let mut settings = self.settings.lock().expect("settings");
        if command.expected_revision != settings.config_revision {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::StaleRevision,
                "runtime settings",
                "stale settings revision",
            ));
        }
        let mut request_profiles = settings.request_profiles.clone();
        for (provider, update) in &command.request_profile_updates {
            if let Some(profile) = update {
                request_profiles.insert(provider.clone(), profile.clone());
            } else {
                request_profiles.remove(provider);
            }
        }
        let mut provider_settings = settings.provider_settings.clone();
        provider_settings.extend(command.provider_settings.clone());
        let updated = RuntimeSettings {
            provider_settings,
            prompt_rewrite_rules: command
                .prompt_rewrite_rules
                .unwrap_or_else(|| settings.prompt_rewrite_rules.clone()),
            request_profiles,
            codex_privacy_policy: command
                .codex_privacy_policy
                .clone()
                .unwrap_or_else(|| settings.codex_privacy_policy.clone()),
            openai_request_settings: Default::default(),
            openai_websocket_pool: Default::default(),

            account_affinity: command
                .account_affinity
                .unwrap_or(settings.account_affinity),
            migrate_session_on_account_loss: command
                .migrate_session_on_account_loss
                .unwrap_or(settings.migrate_session_on_account_loss),
            require_codex_client: command
                .require_codex_client
                .unwrap_or(settings.require_codex_client),
            session_error_protection: command
                .session_error_protection
                .unwrap_or_else(|| settings.session_error_protection.clone()),
            session_affinity_ttl_hours: command
                .session_affinity_ttl_hours
                .unwrap_or(settings.session_affinity_ttl_hours),
            turn_state_probe_proxy_id: command
                .turn_state_probe_proxy_id
                .unwrap_or_else(|| settings.turn_state_probe_proxy_id.clone()),
            turn_state_probe_concurrency: command
                .turn_state_probe_concurrency
                .unwrap_or(settings.turn_state_probe_concurrency),
            config_revision: next_revision(settings.config_revision),
            turn_state_injection_enabled: command
                .turn_state_injection_enabled
                .unwrap_or(settings.turn_state_injection_enabled),
            excel_default_models: Default::default(),
            turn_state_models: command
                .turn_state_models
                .unwrap_or_else(|| settings.turn_state_models.clone()),
            responses_max_decompressed_body_bytes: command
                .responses_max_decompressed_body_bytes
                .unwrap_or(settings.responses_max_decompressed_body_bytes),
            model_mappings: command.model_mappings,
            refresh_margin_seconds: command.refresh_margin_seconds,
            refresh_concurrency: command.refresh_concurrency,
            max_concurrent_per_account: command.max_concurrent_per_account,
            max_rpm_per_account: command.max_rpm_per_account,
            overload_wait_action: command.overload_wait_action,
            overload_retry_delays_seconds: command.overload_retry_delays_seconds,
            openai_guardian_reserved_concurrency: command
                .openai_guardian_reserved_concurrency
                .unwrap_or(settings.openai_guardian_reserved_concurrency),
            account_warmup_enabled: command
                .account_warmup_enabled
                .unwrap_or(settings.account_warmup_enabled),
            account_warmup_cron: command
                .account_warmup_cron
                .unwrap_or_else(|| settings.account_warmup_cron.clone()),
            account_warmup_model: command
                .account_warmup_model
                .unwrap_or_else(|| settings.account_warmup_model.clone()),
            codex_quota_overdraft_enabled: command
                .codex_quota_overdraft_enabled
                .unwrap_or(settings.codex_quota_overdraft_enabled),
            codex_quota_overdraft_probe_model: command
                .codex_quota_overdraft_probe_model
                .unwrap_or_else(|| settings.codex_quota_overdraft_probe_model.clone()),
            request_interval_ms: command.request_interval_ms,
            quota_reset_window_weights: command.quota_reset_window_weights,
            rotation_strategy: command.rotation_strategy,
            min_codex_desktop_version: command.min_codex_desktop_version,
            min_codex_cli_version: command.min_codex_cli_version,
            usage_retention_days: command.usage_retention_days,
            ops_event_retention_days: command.ops_event_retention_days,
            audit_retention_days: command.audit_retention_days,
            request_tuning: command.request_tuning,
            updated_at: Utc::now(),
        };
        *settings = updated.clone();
        Ok(updated)
    }

    async fn replace_admin_api_key(
        &self,
        key: AdminApiKey,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        *self.api_key.lock().expect("API key") = Some(key);
        let revision = self.settings.lock().expect("settings").config_revision;
        Ok(AdminApiKeyMutation {
            config_revision: next_revision(revision),
            exists: true,
        })
    }

    async fn delete_admin_api_key(
        &self,
        _: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation> {
        *self.api_key.lock().expect("API key") = None;
        let revision = self.settings.lock().expect("settings").config_revision;
        Ok(AdminApiKeyMutation {
            config_revision: next_revision(revision),
            exists: false,
        })
    }
}

pub(super) struct MemoryClientKeyStore(Arc<Mutex<Option<ClientKeyRecord>>>);

pub(super) struct ProviderQuotaGate {
    pub entered: tokio::sync::Semaphore,
    pub release: tokio::sync::Semaphore,
}

pub(super) const PRIMARY_GROUP_ID: &str = "grp_11111111111111111111111111111111";
pub(super) const SECONDARY_GROUP_ID: &str = "grp_22222222222222222222222222222222";

struct MemoryAccountGroupState {
    revision: Revision,
    groups: BTreeMap<gateway_core::routing::AccountGroupId, AccountGroupRecord>,
    monitor: Option<(u64, gateway_admin::model::group_monitor::GroupMonitorReport)>,
}

pub(super) struct MemoryAccountGroupStore {
    state: Mutex<MemoryAccountGroupState>,
}

impl MemoryAccountGroupStore {
    fn new() -> Self {
        let now = Utc::now();
        let primary_id = group_id(PRIMARY_GROUP_ID);
        let secondary_id = group_id(SECONDARY_GROUP_ID);
        let groups = BTreeMap::from([
            (
                primary_id.clone(),
                AccountGroupRecord {
                    model_access: Default::default(),

                    permissions: Default::default(),
                    id: primary_id,
                    name: "Alpha routing".to_owned(),
                    description: Some("Primary traffic".to_owned()),
                    color: group_color("#2563ebff"),
                    enabled: true,
                    disable_fast: false,
                    fast_mode: Default::default(),
                    member_count: 2,
                    provider_counts: BTreeMap::from([
                        ("openai".to_owned(), 1),
                        ("xai".to_owned(), 1),
                    ]),
                    client_key_count: 2,
                    account_summary: account_summary(1, 1, 2),
                    capacity: capacity(Some(0), 1),
                    usage: usage("1.25", "5.5"),
                    created_at: now,
                    updated_at: now,
                },
            ),
            (
                secondary_id.clone(),
                AccountGroupRecord {
                    model_access: Default::default(),

                    permissions: Default::default(),
                    id: secondary_id,
                    name: "Beta routing".to_owned(),
                    description: None,
                    color: group_color("#64748B80"),
                    enabled: false,
                    disable_fast: false,
                    fast_mode: Default::default(),
                    member_count: 0,
                    provider_counts: BTreeMap::new(),
                    client_key_count: 0,
                    account_summary: account_summary(0, 0, 0),
                    capacity: capacity(Some(0), 0),
                    usage: usage("0", "0"),
                    created_at: now,
                    updated_at: now,
                },
            ),
        ]);
        Self {
            state: Mutex::new(MemoryAccountGroupState {
                revision: Revision::new(7).expect("revision"),
                groups,
                monitor: None,
            }),
        }
    }
}

#[async_trait]
impl AccountGroupStore for MemoryAccountGroupStore {
    async fn load_group_monitor(
        &self,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> gateway_admin::ports::store::AdminStoreResult<
        gateway_admin::model::group_monitor::GroupMonitorFacts,
    > {
        let state = self.state.lock().expect("account groups");
        Ok(gateway_admin::model::group_monitor::GroupMonitorFacts {
            config_revision: state.revision.get(),
            groups: state
                .groups
                .values()
                .map(
                    |record| gateway_admin::model::account_groups::AccountGroupRef {
                        id: record.id.clone(),
                        name: record.name.clone(),
                        color: record.color.clone(),
                        enabled: record.enabled,
                    },
                )
                .collect(),
            ..Default::default()
        })
    }

    async fn save_group_monitor(
        &self,
        report: &gateway_admin::model::group_monitor::GroupMonitorReport,
        revision: u64,
    ) -> AdminStoreResult<()> {
        self.state.lock().expect("groups").monitor = Some((revision, report.clone()));
        Ok(())
    }

    async fn read_group_monitor(
        &self,
        ids: &[gateway_core::routing::AccountGroupId],
    ) -> AdminStoreResult<Option<gateway_admin::model::group_monitor::GroupMonitorReport>> {
        let state = self.state.lock().expect("groups");
        if ids.iter().any(|id| !state.groups.contains_key(id)) {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                "monitor",
                "unknown group",
            ));
        }
        let mut result = state
            .monitor
            .as_ref()
            .map(|(revision, report)| {
                let mut report = report.clone();
                report.refreshing = *revision != state.revision.get();
                report.items.retain(|item| ids.contains(&item.group.id));
                report
            })
            .unwrap_or_else(|| gateway_admin::model::group_monitor::GroupMonitorReport {
                generated_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
                refreshing: true,
                pending_group_ids: Vec::new(),
                items: Vec::new(),
            });
        result.pending_group_ids = ids
            .iter()
            .filter(|id| !result.items.iter().any(|item| &item.group.id == *id))
            .cloned()
            .collect();
        result.refreshing |= !result.pending_group_ids.is_empty();
        Ok(Some(result))
    }

    async fn list_account_groups(
        &self,
        query: AccountGroupListQuery,
    ) -> AdminStoreResult<AccountGroupPage> {
        let state = self.state.lock().expect("account groups");
        let search = query.search.as_ref().map(|value| value.to_lowercase());
        let mut matching = state
            .groups
            .values()
            .filter(|record| {
                query
                    .enabled
                    .is_none_or(|enabled| record.enabled == enabled)
            })
            .filter(|record| {
                search.as_ref().is_none_or(|search| {
                    record.name.to_lowercase().contains(search)
                        || record
                            .description
                            .as_ref()
                            .is_some_and(|description| description.to_lowercase().contains(search))
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        matching.sort_by(|left, right| left.name.cmp(&right.name));
        let total = matching.len() as u64;
        let page_size = usize::from(query.page_size.get());
        let offset = usize::try_from(query.page.saturating_sub(1))
            .unwrap_or(usize::MAX)
            .saturating_mul(page_size);
        let items = matching.into_iter().skip(offset).take(page_size).collect();
        Ok(AccountGroupPage {
            config_revision: state.revision,
            items,
            total,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }

    async fn load_account_group_members(
        &self,
        group_ids: &[gateway_core::routing::AccountGroupId],
    ) -> AdminStoreResult<Vec<AccountGroupMemberFact>> {
        if !group_ids.iter().any(|id| id.as_str() == PRIMARY_GROUP_ID) {
            return Ok(Vec::new());
        }
        Ok(vec![
            AccountGroupMemberFact {
                group_id: group_id(PRIMARY_GROUP_ID),
                account_id: "acct_group_ready".to_owned(),
                status: AccountStatusFacts {
                    quota_paused: Default::default(),
                    enabled: true,
                    credential_state: CredentialState::Ready,
                    access_token_expires_at: None,
                    quota: QuotaState::default(),
                    rate_limited_until: None,
                    last_error_reason: None,
                    last_error_message: None,
                },
                total_slots: 1,
            },
            AccountGroupMemberFact {
                group_id: group_id(PRIMARY_GROUP_ID),
                account_id: "acct_group_disabled".to_owned(),
                status: AccountStatusFacts {
                    quota_paused: Default::default(),
                    enabled: false,
                    credential_state: CredentialState::Ready,
                    access_token_expires_at: None,
                    quota: QuotaState::default(),
                    rate_limited_until: None,
                    last_error_reason: None,
                    last_error_message: None,
                },
                total_slots: 1,
            },
        ])
    }

    async fn create_account_group(
        &self,
        command: NewAccountGroup,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation> {
        let mut state = self.state.lock().expect("account groups");
        let now = Utc::now();
        let fast_mode = if command.disable_fast {
            FastMode::Disabled
        } else {
            command.fast_mode
        };
        let record = AccountGroupRecord {
            model_access: command.model_access,
            permissions: command.permissions,
            id: command.id.clone(),
            name: command.name,
            description: command.description,
            color: command.color,
            enabled: true,
            disable_fast: fast_mode == FastMode::Disabled,
            fast_mode,
            member_count: 0,
            provider_counts: BTreeMap::new(),
            client_key_count: 0,
            account_summary: account_summary(0, 0, 0),
            capacity: capacity(Some(0), 0),
            usage: usage("0", "0"),
            created_at: now,
            updated_at: now,
        };
        state.groups.insert(command.id.clone(), record);
        mutation(&mut state, command.id, true)
    }

    async fn update_account_group(
        &self,
        command: UpdateAccountGroup,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation> {
        let mut state = self.state.lock().expect("account groups");
        let record = state
            .groups
            .get_mut(&command.id)
            .ok_or_else(|| not_found("account group"))?;
        record.name = command.name;
        record.description = command.description;
        record.color = command.color;
        let patch = command.permissions;
        let permissions = &mut record.permissions;
        permissions.image_generation = patch
            .image_generation
            .unwrap_or(permissions.image_generation);
        permissions.subagents = patch.subagents.unwrap_or(permissions.subagents);
        permissions.video_understanding = patch
            .video_understanding
            .unwrap_or(permissions.video_understanding);
        permissions.live = patch.live.unwrap_or(permissions.live);
        permissions.transcription = patch.transcription.unwrap_or(permissions.transcription);
        permissions.sound = patch.sound.unwrap_or(permissions.sound);
        if let Some(access) = command.model_access {
            record.model_access = access;
        }
        if let Some(fast_mode) = command.fast_mode.or_else(|| {
            command.disable_fast.map(|disabled| {
                if disabled {
                    FastMode::Disabled
                } else {
                    FastMode::Default
                }
            })
        }) {
            record.fast_mode = fast_mode;
            record.disable_fast = fast_mode == FastMode::Disabled;
        }
        record.updated_at = Utc::now();
        mutation(&mut state, command.id, true)
    }

    async fn set_account_group_enabled(
        &self,
        command: SetAccountGroupEnabled,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation> {
        let mut state = self.state.lock().expect("account groups");
        let record = state
            .groups
            .get_mut(&command.id)
            .ok_or_else(|| not_found("account group"))?;
        record.enabled = command.enabled;
        record.updated_at = Utc::now();
        mutation(&mut state, command.id, true)
    }

    async fn delete_account_group(
        &self,
        command: DeleteAccountGroup,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation> {
        let mut state = self.state.lock().expect("account groups");
        if state.groups.remove(&command.id).is_none() {
            return Err(not_found("account group"));
        }
        mutation(&mut state, command.id, false)
    }
}

fn group_id(value: &str) -> gateway_core::routing::AccountGroupId {
    gateway_core::routing::AccountGroupId::new(value).expect("account group ID")
}

fn mutation(
    state: &mut MemoryAccountGroupState,
    id: gateway_core::routing::AccountGroupId,
    include_record: bool,
) -> AdminStoreResult<AccountGroupMutation> {
    state.revision = next_revision(state.revision);
    Ok(AccountGroupMutation {
        config_revision: state.revision,
        record: include_record.then(|| state.groups.get(&id).expect("group record").clone()),
        id,
    })
}

#[async_trait]
impl ClientKeyStore for MemoryClientKeyStore {
    async fn budget_reference_accounts(
        &self,
        _: &gateway_core::policy::ClientApiKeyId,
        _: &str,
        _: &str,
    ) -> AdminStoreResult<gateway_admin::model::client_keys::BudgetReferenceAccountPage> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "test",
            "unused key operation",
        ))
    }
    async fn client_key_budget_window(
        &self,
        _: &gateway_core::policy::ClientApiKeyId,
        _: gateway_admin::model::client_keys::ClientKeyBudgetWindowPeriod,
    ) -> AdminStoreResult<gateway_admin::model::client_keys::ClientKeyBudgetWindow> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "test",
            "unused key operation",
        ))
    }
    async fn set_client_key_budget_window(
        &self,
        _: gateway_admin::model::client_keys::SetClientKeyBudgetWindow,
        _: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<u64> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "test",
            "unused key operation",
        ))
    }
    async fn get_client_key(
        &self,
        id: &ClientApiKeyId,
    ) -> AdminStoreResult<Option<ClientKeyRecord>> {
        Ok(self.0.lock().unwrap().clone().filter(|key| &key.id == id))
    }
    async fn client_key_budget(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Option<gateway_core::engine::budget::ClientBudgetStatus>> {
        Ok((id.as_str() != "key_missing").then(Default::default))
    }
    async fn batch_update_client_keys(
        &self,
        _: gateway_admin::model::client_keys::BatchUpdateClientKeys,
        _: gateway_admin::ports::store::BatchClientKeyProfileMerger,
        _: &gateway_admin::model::MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::Revision> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "test",
            "unused key operation",
        ))
    }

    async fn reset_client_key_budget(
        &self,
        _: gateway_admin::model::client_keys::ResetClientKeyBudget,
        _: &MutationContext,
    ) -> AdminStoreResult<()> {
        Ok(())
    }
    async fn list_client_key_options(
        &self,
        query: ClientKeyOptionsQuery,
    ) -> AdminStoreResult<ClientKeyOptionsPage> {
        let items = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|key| {
                query
                    .group_id
                    .as_ref()
                    .is_none_or(|id| key.groups.iter().any(|group| &group.id == id))
            })
            .map(|key| gateway_admin::model::client_keys::ClientKeyOption {
                id: key.id.clone(),
                name: key.name.clone(),
                prefix: key.prefix.clone(),
                enabled: key.enabled,
            })
            .collect();
        Ok(ClientKeyOptionsPage {
            items,
            next_cursor: None,
        })
    }

    async fn list_client_keys(&self, _: ClientKeyListQuery) -> AdminStoreResult<ClientKeyPage> {
        Ok(ClientKeyPage {
            config_revision: Revision::new(1).expect("revision"),
            items: Vec::new(),
            total: 0,
            next_cursor: None,
        })
    }

    async fn reveal_client_key(
        &self,
        id: &ClientApiKeyId,
    ) -> AdminStoreResult<Option<ClientKeySecret>> {
        let now = Utc::now();
        Ok(Some(ClientKeySecret::new(
            ClientKeyRecord {
                validity: Default::default(),
                peer_sharing: Default::default(),
                request_profile_overrides: Default::default(),
                budget: Default::default(),
                id: id.clone(),
                name: "revealed".to_owned(),
                label: None,
                groups: Vec::new(),
                provider_kinds: vec![ProviderKind::new("openai").expect("provider kind")],
                prefix: "sk_aaaaaaaaa".to_owned(),
                enabled: true,
                limits: RateLimits::unlimited(),
                last_used_at: None,
                created_at: now,
                updated_at: now,
            },
            format!("sk_{}", "a".repeat(43)),
        )))
    }

    async fn create_client_key(
        &self,
        _: NewClientKey,
        _: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)> {
        Err(unavailable("client key create"))
    }

    async fn update_client_key(
        &self,
        _: UpdateClientKey,
        _: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)> {
        Err(unavailable("client key update"))
    }

    async fn set_client_key_enabled(
        &self,
        _: SetClientKeyEnabled,
        _: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)> {
        Err(unavailable("client key enabled"))
    }

    async fn delete_client_key(
        &self,
        _: DeleteClientKey,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        Err(unavailable("client key delete"))
    }
}

struct UnusedStore {
    account: Arc<Mutex<Option<AccountDirectoryItem>>>,
    usage_records: Arc<Mutex<Vec<UsageListRecord>>>,
    usage_detail: Arc<Mutex<Option<UsageDetail>>>,
    metric_observation:
        Arc<Mutex<Option<gateway_admin::model::observability::UsageInsightsObservation>>>,
    metric_query: Arc<Mutex<Option<(TimeRange, UsageFilter)>>>,
    key_usage_queries: Arc<Mutex<Vec<(TimeRange, String)>>>,
    diagnostics: Arc<Mutex<Vec<DiagnosticObservation>>>,
    ops_errors: Arc<Mutex<Vec<OpsError>>>,
    ops_query: Arc<Mutex<Option<OpsErrorQuery>>>,
    dashboard_observation: Arc<Mutex<Option<DashboardObservation>>>,
    dashboard_summary_range: Arc<Mutex<Option<TimeRange>>>,
}

#[async_trait]
impl AccountStore for UnusedStore {
    async fn list_accounts(
        &self,
        query: AccountListQuery,
        context: gateway_admin::ports::store::AccountListContext<'_>,
    ) -> AdminStoreResult<AccountPage> {
        if query
            .sort
            .iter()
            .any(|sort| sort.field == gateway_admin::model::accounts::AccountSortField::PlanType)
        {
            assert!(context.plan_sort.is_some());
        }
        let account = self
            .account
            .lock()
            .expect("account fixture")
            .clone()
            .ok_or_else(|| unavailable("account list"))?;
        Ok(AccountPage {
            config_revision: Revision::new(1).expect("revision"),
            items: vec![AccountPageItem {
                outbound_proxy_summary: None,
                effective_egress_mode: None,
                connection: account.connection,
                model_cooldowns: account.model_cooldowns,
                platform_icon: None,
                account: account.account,
                projection: account.projection,
                in_flight: account.in_flight,
            }],
            total: 1,
            summary: gateway_admin::model::accounts::AccountSummary {
                quota_paused: Default::default(),
                total: 1,
                normal: 1,
                codex_quality_normal: 0,
                quota_exhausted: 0,
                rate_limited: 0,
                disabled: 0,
                error: 0,
            },
        })
    }

    async fn load_account(
        &self,
        account_id: &str,
        _: AccountRuntimeSnapshot,
    ) -> AdminStoreResult<Option<AccountPageItem>> {
        let account = self
            .account
            .lock()
            .expect("account fixture")
            .clone()
            .ok_or_else(|| unavailable("account"))?;
        Ok(
            (account.account.id == account_id).then_some(AccountPageItem {
                outbound_proxy_summary: None,
                effective_egress_mode: None,
                connection: account.connection,
                model_cooldowns: account.model_cooldowns,
                platform_icon: None,
                account: account.account,
                projection: account.projection,
                in_flight: account.in_flight,
            }),
        )
    }

    async fn load_account_usage(
        &self,
        _: TimeRange,
        _: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        if self.account.lock().expect("account fixture").is_some() {
            Ok(Vec::new())
        } else {
            Err(unavailable("account usage"))
        }
    }

    async fn load_account_health_timeline(
        &self,
        _: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        let account = self.account.lock().expect("account fixture");
        let account = account
            .as_ref()
            .ok_or_else(|| unavailable("account health timeline"))?;
        Ok(account
            .usage
            .iter()
            .filter(|_| {
                !account.health_timeline.is_empty() && account_ids.contains(&account.account.id)
            })
            .map(|usage| {
                let mut usage = usage.clone();
                usage.request_buckets = account.health_timeline.clone();
                usage
            })
            .collect())
    }

    async fn load_account_usage_by_windows(
        &self,
        windows: &[AccountUsageWindowQuery],
    ) -> AdminStoreResult<Vec<AccountUsageWindowResult>> {
        let account = self.account.lock().expect("account fixture");
        let account = account
            .as_ref()
            .ok_or_else(|| unavailable("account quota window usage"))?;
        Ok(windows
            .iter()
            .filter(|window| window.account_id == account.account.id)
            .filter_map(|window| {
                account
                    .usage
                    .as_ref()
                    .map(|usage| AccountUsageWindowResult {
                        account_id: window.account_id.clone(),
                        key: window.key.clone(),
                        usage: usage.clone(),
                    })
            })
            .collect())
    }

    async fn load_quota_forecast_history(
        &self,
        _: &AccountUsageWindowQuery,
    ) -> AdminStoreResult<gateway_admin::model::quota_forecast_sampling::QuotaForecastHistory> {
        Err(unavailable("quota forecast history"))
    }

    async fn load_account_cumulative_costs(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, Vec<AccountCumulativeCost>>> {
        let account = self.account.lock().expect("account fixture");
        let account = account
            .as_ref()
            .ok_or_else(|| unavailable("account cumulative costs"))?;
        Ok(account_ids
            .iter()
            .filter(|id| **id == account.account.id)
            .map(|id| (id.clone(), account.cumulative_costs.clone()))
            .collect())
    }

    async fn list_credentials(
        &self,
        _: &ProviderKind,
        _: CredentialListQuery,
    ) -> AdminStoreResult<CredentialPage> {
        Err(unavailable("credential list"))
    }

    async fn credential_details(
        &self,
        _: &ProviderKind,
        _: &ProviderAccountId,
    ) -> AdminStoreResult<Option<CredentialDetails>> {
        Err(unavailable("credential"))
    }

    async fn credential_export_scopes(
        &self,
        _: &[ProviderAccountId],
    ) -> AdminStoreResult<
        BTreeMap<String, gateway_admin::model::provider_credentials::CredentialExportScope>,
    > {
        Err(unavailable("credential export"))
    }

    async fn load_credentials_for_export(
        &self,
        _: &ProviderKind,
        _: &[(ProviderAccountId, String)],
    ) -> AdminStoreResult<Vec<ProviderExportCredentialInput>> {
        Err(unavailable("credential export"))
    }

    async fn commit_credential_import(
        &self,
        _: CredentialImportCommit,
        _: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        Err(unavailable("credential import"))
    }

    async fn commit_authorization(
        &self,
        _: AuthorizationCommit,
        _: &MutationContext,
    ) -> AdminStoreResult<gateway_admin::model::provider_credentials::AuthorizationCommitResult>
    {
        Err(unavailable("authorization"))
    }

    async fn authorization_receipt(
        &self,
        _key: &gateway_admin::model::provider_credentials::AuthorizationReceiptKey,
    ) -> AdminStoreResult<Option<CredentialMutationResult>> {
        Ok(None)
    }

    async fn commit_credential_rotation(
        &self,
        _: CredentialRotationCommit,
        _: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        Err(unavailable("credential rotation"))
    }

    async fn commit_credential_refresh(
        &self,
        _: CredentialRotationCommit,
        _: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        Err(unavailable("credential refresh"))
    }

    async fn update_account(
        &self,
        _: UpdateAccount,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult> {
        Err(unavailable("account enabled"))
    }

    async fn recover_account(
        &self,
        _: &ProviderAccountId,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult> {
        Err(unavailable("account recovery"))
    }

    async fn batch_update_accounts(
        &self,
        _: BatchUpdateAccounts,
        _: gateway_admin::model::accounts::PreparedQuotaPauses,
        _: &MutationContext,
    ) -> AdminStoreResult<AccountsUpdateResult> {
        Err(unavailable("account batch update"))
    }

    async fn delete_accounts(
        &self,
        _: DeleteAccounts,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        Err(unavailable("account delete"))
    }

    async fn record_credential_export(
        &self,
        _: &[ProviderAccountId],
        _: &MutationContext,
    ) -> AdminStoreResult<()> {
        Err(unavailable("credential export audit"))
    }
}

#[async_trait]
impl AccountRuntimeStore for UnusedStore {
    async fn active_rate_limits(&self) -> AdminStoreResult<AccountRuntimeSnapshot> {
        Ok(AccountRuntimeSnapshot {
            model_cooldowns: BTreeMap::new(),
            error_protections: Default::default(),
            rate_limited_until: BTreeMap::new(),
            in_flight: Some(BTreeMap::new()),
        })
    }

    async fn account_runtime(&self, _: &[String]) -> AdminStoreResult<AccountRuntimeSnapshot> {
        Ok(AccountRuntimeSnapshot {
            model_cooldowns: BTreeMap::new(),
            error_protections: Default::default(),
            rate_limited_until: BTreeMap::new(),
            in_flight: Some(BTreeMap::new()),
        })
    }
}

#[async_trait]
impl ObservabilityStore for UnusedStore {
    async fn client_key_statistics(
        &self,
        range: TimeRange,
        key: &ClientApiKeyId,
        _: gateway_admin::model::observability::KeyUsageMetric,
    ) -> AdminStoreResult<gateway_admin::model::observability::KeyStatisticsOverview> {
        self.key_usage_queries
            .lock()
            .unwrap()
            .push((range, key.as_str().into()));
        Ok(serde_json::from_value(serde_json::json!({
            "totals":{"requests":0,"tokens":null,"costUsd":null,"hasEstimatedCost":false,"hasMissingCost":false},
            "modelCount":0,"series":[]
        })).unwrap())
    }
    async fn client_key_models(
        &self,
        range: TimeRange,
        key: &ClientApiKeyId,
    ) -> AdminStoreResult<Vec<gateway_admin::model::observability::KeyModelRow>> {
        self.key_usage_queries
            .lock()
            .unwrap()
            .push((range, key.as_str().into()));
        Ok(Vec::new())
    }

    async fn usage_metric_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        metric: gateway_admin::model::observability::UsageInsightMetric,
    ) -> AdminStoreResult<gateway_admin::model::observability::UsageInsightsObservation> {
        *self.metric_query.lock().unwrap() = Some((range, filter));
        let mut value = self
            .metric_observation
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| unavailable("usage metric"))?;
        if metric != gateway_admin::model::observability::UsageInsightMetric::Load {
            value.concurrency.clear();
        }
        Ok(value)
    }

    async fn usage_concurrency(
        &self,
        _range: gateway_admin::model::observability::TimeRange,
        _filter: gateway_admin::model::observability::UsageFilter,
    ) -> gateway_admin::ports::store::AdminStoreResult<
        Vec<gateway_admin::model::observability::UsageConcurrencyPoint>,
    > {
        unreachable!()
    }

    async fn diagnostic_errors(
        &self,
        target: &gateway_admin::model::diagnostics::DiagnosticTarget,
        limit: u16,
    ) -> AdminStoreResult<Vec<OpsError>> {
        use gateway_admin::model::diagnostics::DiagnosticTarget;
        Ok(self
            .ops_errors
            .lock()
            .unwrap()
            .iter()
            .filter(|error| match target {
                DiagnosticTarget::Request(id) => error.request_id.as_ref() == Some(id),
                DiagnosticTarget::Operation(id) => {
                    error.source == "ops_event" && error.event_id == *id
                }
            })
            .take(usize::from(limit))
            .cloned()
            .collect())
    }
    async fn dashboard_summary(
        &self,
        range: TimeRange,
        _: DateTime<Utc>,
    ) -> AdminStoreResult<DashboardObservation> {
        *self
            .dashboard_summary_range
            .lock()
            .expect("dashboard summary range") = Some(range);
        self.dashboard_observation
            .lock()
            .expect("dashboard observation")
            .clone()
            .ok_or_else(|| unavailable("dashboard"))
    }

    async fn dashboard_trend(
        &self,
        range: TimeRange,
    ) -> AdminStoreResult<(RequestMetrics, Vec<RequestMetricPoint>)> {
        let observation = self
            .dashboard_observation
            .lock()
            .expect("dashboard observation");
        let observation = observation
            .as_ref()
            .ok_or_else(|| unavailable("dashboard trend"))?;
        Ok((
            observation.requests.clone(),
            observation
                .trend
                .iter()
                .filter(|point| point.bucket_start >= range.start && point.bucket_start < range.end)
                .cloned()
                .collect(),
        ))
    }

    async fn usage_trend(
        &self,
        _: TimeRange,
        _: UsageFilter,
    ) -> AdminStoreResult<Vec<RequestMetricPoint>> {
        Err(unavailable("usage trend"))
    }

    fn usage_calculated_billing_facts(
        &self,
        _: TimeRange,
        _: UsageFilter,
    ) -> gateway_admin::ports::store::UsageCalculatedBillingStream<'_> {
        if self.metric_observation.lock().unwrap().is_some() {
            Box::pin(futures::stream::empty())
        } else {
            Box::pin(futures::stream::once(async {
                Err(unavailable("usage billing facts"))
            }))
        }
    }

    async fn list_usage_records(&self, query: UsageQuery) -> AdminStoreResult<UsagePage> {
        let items = self.usage_records.lock().expect("usage records").clone();
        Ok(UsagePage {
            current_page: query.current_page,
            page_size: query.page_size.get(),
            total: items.len() as u64,
            items,
        })
    }

    async fn usage_record_detail(&self, request_id: &str) -> AdminStoreResult<UsageDetail> {
        self.usage_detail
            .lock()
            .expect("usage detail")
            .clone()
            .filter(|detail| detail.request.id == request_id)
            .ok_or_else(|| unavailable("usage detail"))
    }

    async fn usage_summary(&self, _: TimeRange, _: UsageFilter) -> AdminStoreResult<UsageOverview> {
        Err(unavailable("usage summary"))
    }

    async fn usage_diagnostics(
        &self,
        _: TimeRange,
        _: UsageFilter,
        _: DiagnosticDimension,
        page: Option<DiagnosticPageQuery>,
    ) -> AdminStoreResult<DiagnosticObservationPage> {
        let items = self.diagnostics.lock().expect("diagnostics").clone();
        let total_request_count = items.iter().map(|item| item.request_count).sum();
        let Some(page) = page else {
            return Ok(DiagnosticObservationPage {
                analytics: Some(Default::default()),
                total_request_count,
                page_size: 100,
                current_page: 1,
                has_more: false,
                items: items.into_iter().take(100).collect(),
            });
        };
        let offset = (page.current_page as usize - 1) * usize::from(page.page_size.get());
        let size = usize::from(page.page_size.get());
        Ok(DiagnosticObservationPage {
            analytics: Some(Default::default()),
            total_request_count,
            has_more: items.len() > offset + size,
            items: items.into_iter().skip(offset).take(size).collect(),
            current_page: page.current_page,
            page_size: page.page_size.get(),
        })
    }

    async fn list_ops_errors(&self, query: OpsErrorQuery) -> AdminStoreResult<OpsErrorPage> {
        *self.ops_query.lock().unwrap() = Some(query.clone());
        let items = self.ops_errors.lock().expect("ops errors").clone();
        Ok(OpsErrorPage {
            current_page: query.current_page,
            page_size: query.page_size.get(),
            total: items.len() as u64,
            items,
        })
    }
}

struct UnusedProvider {
    peer_quota: Arc<Mutex<Option<ProviderQuota>>>,
    peer_quota_gate: Arc<Mutex<Option<Arc<ProviderQuotaGate>>>>,
    kind: ProviderKind,
    account: Arc<Mutex<Option<AccountDirectoryItem>>>,
    error: Arc<Mutex<Option<ProviderAdminError>>>,
    models: Arc<Mutex<Option<ProviderModels>>>,
}

impl UnusedProvider {
    fn new(
        kind: &str,
        account: Arc<Mutex<Option<AccountDirectoryItem>>>,
        error: Arc<Mutex<Option<ProviderAdminError>>>,
        models: Arc<Mutex<Option<ProviderModels>>>,
        peer_quota: Arc<Mutex<Option<ProviderQuota>>>,
        peer_quota_gate: Arc<Mutex<Option<Arc<ProviderQuotaGate>>>>,
    ) -> Self {
        Self {
            peer_quota,
            peer_quota_gate,
            kind: ProviderKind::new(kind).expect("provider kind"),
            account,
            error,
            models,
        }
    }
}

#[async_trait]
impl ProviderAdmin for UnusedProvider {
    fn compare_replay(
        &self,
        before: &gateway_admin::model::observability::ReplayAttempt,
        first: &gateway_admin::model::observability::ReplayAttempt,
    ) -> gateway_admin::model::observability::ReplayComparison {
        use gateway_admin::model::observability::{ReplayComparison, ReplayHistory};
        assert_eq!(before.provider_kind, self.kind);
        assert_eq!(first.provider_kind, self.kind);
        ReplayComparison {
            cache_key_equal: Some(
                before.unique_event("test.evidence").unwrap()
                    == first.unique_event("test.evidence").unwrap(),
            ),
            history: Some(ReplayHistory::ToolResult),
        }
    }

    fn cached_daybreak_tiers(
        &self,
        account: &gateway_admin::model::accounts::AccountRecord,
    ) -> Vec<gateway_protocol::request::Daybreak> {
        self.account
            .lock()
            .unwrap()
            .as_ref()
            .filter(|row| row.account.id == account.id)
            .map(|row| row.daybreak.clone())
            .unwrap_or_default()
    }

    fn account_capabilities(
        &self,
        id: &ProviderAccountId,
        _: &str,
    ) -> gateway_admin::model::accounts::ProviderAccountCapabilities {
        self.account
            .lock()
            .unwrap()
            .as_ref()
            .filter(|row| row.account.id == id.as_str())
            .map(|row| row.capabilities)
            .unwrap_or_default()
    }

    fn is_direct_account(&self, authentication_kind: &str) -> bool {
        authentication_kind == "oauth"
    }
    fn peer_model_eligible(
        &self,
        account: &gateway_admin::model::accounts::AccountRecord,
        _: &str,
    ) -> Option<bool> {
        Some(account.authentication_kind == "oauth")
    }
    async fn read_quotas(
        &self,
        requests: &[gateway_admin::model::provider_credentials::ProviderQuotaReadRequest<'_>],
    ) -> Vec<Result<ProviderQuota, ProviderAdminError>> {
        let gate = self.peer_quota_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.entered.add_permits(1);
            gate.release.acquire().await.unwrap().forget();
        }
        let quota = self.peer_quota.lock().unwrap().clone();
        if let Some(quota) = quota {
            return requests.iter().map(|_| Ok(quota.clone())).collect();
        }
        futures::future::join_all(requests.iter().map(|request| async {
            self.quota(
                gateway_admin::model::provider_credentials::ProviderQuotaRequest {
                    account_id: ProviderAccountId::new(request.account.id.clone())
                        .map_err(|_| ProviderAdminError::new(ProviderAdminErrorKind::Invalid))?,
                    refresh: false,
                    rolling_usage: request.rolling_usage.cloned(),
                },
            )
            .await
        }))
        .await
    }

    fn provider_kind(&self) -> &ProviderKind {
        &self.kind
    }

    async fn account_unavailable(&self, _: &ProviderAccountId) {}

    async fn request_turn_state_probe(
        &self,
        _: &ProviderAccountId,
        model: &gateway_core::routing::UpstreamModelId,
    ) -> Result<gateway_admin::model::accounts::TurnStateProbeOutcome, ProviderAdminError> {
        use gateway_admin::model::accounts::TurnStateProbeOutcome;
        Ok(if model.as_str() == "busy-model" {
            TurnStateProbeOutcome::AlreadyRunning
        } else {
            TurnStateProbeOutcome::Queued
        })
    }

    fn connection_test_operation(
        &self,
        _: &gateway_core::routing::UpstreamModelId,
        _: &str,
    ) -> Result<gateway_core::operation::Operation, ProviderAdminError> {
        Err(unsupported_provider())
    }

    fn dashboard_wire_profile(
        &self,
    ) -> Option<gateway_admin::model::observability::DashboardWireProfile> {
        None
    }

    fn calculated_billing(
        &self,
        _: &gateway_admin::model::observability::ProviderBillingInput,
    ) -> Result<
        Option<gateway_admin::model::observability::CalculatedBillingBreakdown>,
        ProviderAdminError,
    > {
        Ok(None)
    }

    async fn prepare_import(
        &self,
        _: PrepareCredentialImport,
    ) -> Result<PreparedCredentialImport, ProviderAdminError> {
        Err(self
            .error
            .lock()
            .expect("provider error")
            .clone()
            .unwrap_or_else(unsupported_provider))
    }

    async fn start_authorization(
        &self,
        _: PendingAuthorizationMutation,
    ) -> Result<AuthorizationStarted, ProviderAdminError> {
        Err(unsupported_provider())
    }

    async fn complete_authorization(
        &self,
        _: CompleteAuthorization,
    ) -> Result<PreparedAuthorizationCommit, ProviderAdminError> {
        Err(unsupported_provider())
    }

    async fn prepare_rotation(
        &self,
        _: PrepareCredentialRotation,
    ) -> Result<PreparedCredentialRotation, ProviderAdminError> {
        Err(unsupported_provider())
    }

    async fn prepare_refresh(
        &self,
        _: PrepareCredentialRefresh,
    ) -> Result<PreparedCredentialRotation, ProviderAdminError> {
        Err(self
            .error
            .lock()
            .expect("provider error")
            .clone()
            .unwrap_or_else(unsupported_provider))
    }

    async fn quota(
        &self,
        request: gateway_admin::model::provider_credentials::ProviderQuotaRequest,
    ) -> Result<ProviderQuota, ProviderAdminError> {
        self.account
            .lock()
            .expect("account fixture")
            .as_ref()
            .filter(|account| {
                account.account.id == request.account_id.as_str()
                    && account.account.provider_kind == self.kind
            })
            .map(|account| account.quota.clone())
            .ok_or_else(unsupported_provider)
    }

    async fn models(
        &self,
        _: &ProviderAccountId,
        _: bool,
    ) -> Result<ProviderModels, ProviderAdminError> {
        self.models
            .lock()
            .expect("provider models")
            .clone()
            .ok_or_else(unsupported_provider)
    }

    async fn model_catalog_document(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<
        gateway_admin::model::provider_credentials::ProviderModelCatalogDocument,
        ProviderAdminError,
    > {
        if let Some(error) = self.error.lock().expect("provider error").clone() {
            return Err(error);
        }
        let matches = self
            .account
            .lock()
            .expect("account fixture")
            .as_ref()
            .is_some_and(|account| {
                account.account.id == account_id.as_str()
                    && account.account.provider_kind == self.kind
            });
        if !matches {
            return Err(unsupported_provider());
        }
        Ok(
            gateway_admin::model::provider_credentials::ProviderModelCatalogDocument {
                document: gateway_core::operation::RawJsonPayload::new(
                    "codex",
                    r#"{"models":[{"slug":"native-selected","unknown":{"null":null,"array":[true,3]}}]}"#.into(),
                )
                .expect("native fixture"),
                model_count: 1,
                observed_at: "2026-09-24T00:00:00Z".parse().expect("observed time"),
            },
        )
    }

    async fn export_credentials(
        &self,
        _: Vec<ProviderExportCredentialInput>,
    ) -> Result<ProviderExport, ProviderAdminError> {
        Err(unsupported_provider())
    }
}

struct NoopSnapshot;

impl SnapshotControl for NoopSnapshot {
    fn publish_committed(&self, _: ConfigRevision) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct NoopProbe;

impl AccountProbe for NoopProbe {
    fn probe(
        &self,
        _: AccountProbeRequest,
    ) -> BoxFuture<'_, Result<AccountProbeResult, AccountProbeError>> {
        Box::pin(async { panic!("unused account probe") })
    }
}

struct UnusedSystem;

#[async_trait]
impl SystemOperations for UnusedSystem {
    async fn version(&self) -> Result<SystemVersion, SystemOperationError> {
        Err(unavailable_system())
    }

    async fn update_detail(
        &self,
        _: gateway_admin::model::system::SystemUpdateCheck,
        _: Option<gateway_admin::model::system::SystemUpdateChannel>,
    ) -> Result<SystemUpdateDetail, SystemOperationError> {
        Err(unavailable_system())
    }

    fn update_events(&self) -> SystemUpdateEventStream {
        Box::pin(futures::stream::empty())
    }

    async fn perform_update(
        &self,
        _: Option<String>,
        _channel: Option<gateway_admin::model::system::SystemUpdateChannel>,
        _: std::sync::Arc<dyn gateway_admin::ports::system::SystemUpdatePreflight>,
    ) -> Result<SystemOperationAccepted, SystemOperationError> {
        Err(unavailable_system())
    }

    async fn update_status(&self) -> Result<SystemUpdateStatus, SystemOperationError> {
        Err(unavailable_system())
    }

    async fn rollback(&self) -> Result<SystemOperationAccepted, SystemOperationError> {
        Err(unavailable_system())
    }

    async fn restart(&self) -> Result<SystemOperationAccepted, SystemOperationError> {
        Err(unavailable_system())
    }
}

fn test_runtime_settings() -> RuntimeSettings {
    let mappings: ModelMappings = BTreeMap::from([
        (
            PublicModelId::new("coding-default").expect("public model"),
            UpstreamModelId::new("gpt-5.4").expect("upstream model"),
        ),
        (
            PublicModelId::new("grok-latest").expect("public model"),
            UpstreamModelId::new("grok-4.5").expect("upstream model"),
        ),
    ]);
    RuntimeSettings {
        provider_settings: Default::default(),
        prompt_rewrite_rules: Vec::new(),
        request_profiles: Default::default(),
        codex_privacy_policy: Default::default(),
        openai_request_settings: Default::default(),
        openai_websocket_pool: Default::default(),

        account_affinity: Default::default(),
        session_affinity_ttl_hours: 24,
        migrate_session_on_account_loss: true,
        require_codex_client: false,
        session_error_protection: Default::default(),
        config_revision: Revision::new(7).expect("revision"),
        turn_state_probe_proxy_id: None,
        turn_state_probe_concurrency: 3,
        turn_state_injection_enabled: false,
        excel_default_models: Default::default(),
        turn_state_models: vec![
            UpstreamModelId::new("gpt-6-astra").expect("turn state model"),
            UpstreamModelId::new("gpt-5.6-sol").expect("turn state model"),
            UpstreamModelId::new("gpt-5.6-terra").expect("turn state model"),
        ],
        responses_max_decompressed_body_bytes: 64 * 1024 * 1024,
        model_mappings: mappings,
        refresh_margin_seconds: 3_600,
        refresh_concurrency: 2,
        max_concurrent_per_account: 3,
        max_rpm_per_account: 0,
        overload_wait_action: gateway_core::settings::OverloadWaitAction::SwitchAccount,
        overload_retry_delays_seconds: vec![30, 60, 120],
        openai_guardian_reserved_concurrency: 0,
        account_warmup_enabled: false,
        account_warmup_cron: "0 8 * * *".to_owned(),
        account_warmup_model: None,
        codex_quota_overdraft_enabled: false,
        codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
        request_interval_ms: 50,
        quota_reset_window_weights: Default::default(),
        rotation_strategy: RotationStrategy::Smart,
        min_codex_desktop_version: None,
        min_codex_cli_version: None,
        usage_retention_days: 31,
        ops_event_retention_days: 30,
        audit_retention_days: 90,
        request_tuning: Default::default(),
        updated_at: Utc::now(),
    }
}

fn next_revision(revision: Revision) -> Revision {
    Revision::new(revision.get().saturating_add(1)).expect("next revision")
}

fn account_summary(available: u64, limited: u64, total: u64) -> AccountGroupAccountSummary {
    AccountGroupAccountSummary {
        available,
        limited,
        total,
    }
}

fn group_color(value: &str) -> AccountGroupColor {
    AccountGroupColor::parse(value).expect("group color")
}

fn capacity(used_slots: Option<u64>, total_slots: u64) -> AccountGroupCapacity {
    AccountGroupCapacity {
        used_slots,
        total_slots,
    }
}

fn usage(today_usd: &str, retained_total_usd: &str) -> AccountGroupUsage {
    AccountGroupUsage {
        today_usd: today_usd.parse::<DecimalAmount>().expect("today cost"),
        retained_total_usd: retained_total_usd
            .parse::<DecimalAmount>()
            .expect("retained total cost"),
    }
}

fn unavailable(resource: &'static str) -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Unavailable,
        resource,
        "unused test port",
    )
}

fn not_found(resource: &'static str) -> AdminStoreError {
    AdminStoreError::new(AdminStoreErrorKind::NotFound, resource, "not found")
}

fn unsupported_provider() -> ProviderAdminError {
    ProviderAdminError::new(ProviderAdminErrorKind::Unsupported)
}

fn unavailable_system() -> SystemOperationError {
    SystemOperationError::new(SystemOperationErrorKind::Internal, "unused test operation")
}

struct OfflinePricing;
#[async_trait::async_trait]
impl gateway_admin::ports::pricing::PricingSource for OfflinePricing {
    async fn fetch(
        &self,
        _scope: &gateway_admin::ports::pricing::PricingSourceScope,
    ) -> Result<gateway_admin::ports::pricing::ExternalPrices, gateway_admin::model::AdminError>
    {
        Err(gateway_admin::model::AdminError::invalid(
            "offline pricing source",
        ))
    }
}

use gateway_admin::model::client_keys::{ClientKeyOptionsPage, ClientKeyOptionsQuery};

#[async_trait::async_trait]
impl gateway_admin::ports::store::QueueStore for UnusedStore {
    async fn accounts(
        &self,
        ids: &[gateway_core::account::ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> Vec<gateway_admin::model::observability::QueueCounts> {
        let waiting = match pool {
            gateway_core::provider_ports::ProviderConcurrencyPool::Shared => Some(2),
            gateway_core::provider_ports::ProviderConcurrencyPool::Reserved => Some(0),
        };
        vec![
            gateway_admin::model::observability::QueueCounts {
                waiting,
                in_flight: None
            };
            ids.len()
        ]
    }

    async fn keys(
        &self,
        ids: &[gateway_core::policy::ClientApiKeyId],
    ) -> Vec<gateway_admin::model::observability::QueueCounts> {
        vec![Default::default(); ids.len()]
    }
}

#[async_trait::async_trait]
impl gateway_admin::ports::store::MigrationStore for UnusedStore {
    async fn preflight(
        &self,
        _: &str,
        _: &[u8],
    ) -> gateway_admin::ports::store::AdminStoreResult<
        gateway_admin::ports::store::MigrationReadiness,
    > {
        panic!("unexpected migration preflight")
    }
}
