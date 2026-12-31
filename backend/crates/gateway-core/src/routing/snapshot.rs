//! RuntimeSnapshot 事实、编译、原子发布与版本收敛规则。

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;

use crate::account::{AccountSelectionPolicy, ProviderAccountId, RotationStrategy};
use crate::operation::{Operation, OperationKind};
use crate::policy::{
    ClientApiKeyId, ClientPolicy, CodexClientMinVersions, CodexClientVersion,
    PlaintextClientApiKey, RateLimits,
};
use crate::runtime::AccountConcurrencySnapshot;
use crate::validation::RoutingError;

use super::{
    AccountGroupId, ClientRoutingScope, ConfigRevision, FrozenAccountScope, ModelCapabilities,
    ProviderCandidate, ProviderCatalogGeneration, ProviderCatalogPort, ProviderKind, ProviderModel,
    PublicModelId, RoutingContext, RoutingGroupSnapshot, RoutingPlan, RuntimeAccount,
    RuntimeAccountDirectory, UpstreamModelId,
};

const MAXIMUM_SNAPSHOT_STABILITY_ATTEMPTS: usize = 4;

/// Store 在一个一致性读取中提供的调度设置事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSettingsFacts {
    prompt_rewrite_rules: Arc<[crate::settings::prompt_rewrite::PromptRewriteRule]>,
    codex_privacy_policy: crate::settings::privacy::CodexPrivacyPolicy,
    pricing: crate::metering::PricingOverrides,
    request_profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    session_error_protection: crate::account::SessionErrorProtection,
    session_error_protection_revision: u64,
    migrate_session_on_account_loss: bool,
    require_codex_client: bool,
    account_error_protection: crate::account::AccountErrorProtection,
    responses_max_decompressed_body_bytes: u64,
    request_location: Option<crate::account::RequestLocation>,
    overload_wait_action: crate::settings::OverloadWaitAction,
    overload_retry_delays_seconds: Arc<[u32]>,
    openai_request_settings: crate::settings::OpenAiRequestSettings,
    openai_websocket_pool: crate::settings::OpenAiWebSocketPoolSettings,
    max_concurrent_per_account: u32,
    max_rpm_per_account: u32,
    openai_guardian_reserved_concurrency: u32,
    session_affinity_ttl_hours: u32,
    account_affinity: crate::account::AccountAffinity,
    codex_quota_overdraft_enabled: bool,
    codex_quota_overdraft_probe_model: String,
    request_interval_ms: u64,
    rotation_strategy: String,
    quota_reset_window_weights: crate::account::QuotaResetConfig,
    model_mappings: BTreeMap<String, String>,
    min_codex_desktop_version: Option<String>,
    min_codex_cli_version: Option<String>,
    request_tuning: super::RequestTuning,
    turn_state_injection_enabled: bool,
    turn_state_models: Vec<String>,
    turn_state_probe_proxy: Option<crate::account::OutboundProxy>,
    turn_state_probe_concurrency: u32,
}

impl SnapshotSettingsFacts {
    #[must_use]
    pub const fn with_max_rpm_per_account(mut self, limit: u32) -> Self {
        self.max_rpm_per_account = limit;
        self
    }

    #[must_use]
    pub fn with_prompt_rewrite_rules(
        mut self,
        rules: Vec<crate::settings::prompt_rewrite::PromptRewriteRule>,
    ) -> Self {
        self.prompt_rewrite_rules = rules.into();
        self
    }

    #[must_use]
    pub const fn with_migrate_session_on_account_loss(mut self, enabled: bool) -> Self {
        self.migrate_session_on_account_loss = enabled;
        self
    }

    #[must_use]
    pub const fn with_require_codex_client(mut self, required: bool) -> Self {
        self.require_codex_client = required;
        self
    }

    #[must_use]
    pub fn with_session_error_protection(
        mut self,
        policy: crate::account::SessionErrorProtection,
        revision: u64,
    ) -> Self {
        self.session_error_protection = policy;
        self.session_error_protection_revision = revision;
        self
    }

    #[must_use]
    pub fn with_codex_privacy_policy(
        mut self,
        policy: crate::settings::privacy::CodexPrivacyPolicy,
    ) -> Self {
        self.codex_privacy_policy = policy;
        self
    }

    #[must_use]
    pub fn with_pricing(mut self, pricing: crate::metering::PricingOverrides) -> Self {
        self.pricing = pricing;
        self
    }

    #[must_use]
    pub fn with_openai_runtime_settings(
        mut self,
        request: crate::settings::OpenAiRequestSettings,
        pool: crate::settings::OpenAiWebSocketPoolSettings,
    ) -> Self {
        self.openai_request_settings = request;
        self.openai_websocket_pool = pool;
        self
    }

    #[must_use]
    pub fn openai_websocket_pool(&self) -> crate::settings::OpenAiWebSocketPoolSettings {
        self.openai_websocket_pool
    }

    #[must_use]
    pub fn with_openai_request_settings(
        mut self,
        guardian: bool,
        country: crate::account::OpenAiRequestCountry,
    ) -> Self {
        self.openai_request_settings.oauth_guardian_review_model = guardian;
        self.openai_request_settings.request_country = country;
        self
    }

    #[must_use]
    pub const fn with_quota_reset_window_weights(
        mut self,
        weights: crate::account::QuotaResetConfig,
    ) -> Self {
        self.quota_reset_window_weights = weights;
        self
    }

    #[must_use]
    pub fn with_request_profiles(
        mut self,
        profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    ) -> Self {
        self.request_profiles = profiles;
        self
    }

    #[must_use]
    pub fn with_account_error_protection(
        mut self,
        policy: crate::account::AccountErrorProtection,
    ) -> Self {
        self.account_error_protection = policy;
        self
    }

    #[must_use]
    pub const fn with_responses_max_decompressed_body_bytes(mut self, bytes: u64) -> Self {
        self.responses_max_decompressed_body_bytes = bytes;
        self
    }

    #[must_use]
    pub fn with_request_location(
        mut self,
        location: Option<crate::account::RequestLocation>,
    ) -> Self {
        self.request_location = location;
        self
    }

    #[must_use]
    pub fn new(
        max_concurrent_per_account: u32,
        request_interval_ms: u64,
        rotation_strategy: impl Into<String>,
        model_mappings: BTreeMap<String, String>,
        min_codex_desktop_version: Option<String>,
        min_codex_cli_version: Option<String>,
    ) -> Self {
        Self {
            pricing: Default::default(),
            codex_privacy_policy: Default::default(),
            prompt_rewrite_rules: Arc::default(),
            request_profiles: BTreeMap::new(),
            migrate_session_on_account_loss: true,
            require_codex_client: false,
            session_error_protection: Default::default(),
            session_error_protection_revision: 1,
            account_error_protection: Default::default(),
            responses_max_decompressed_body_bytes:
                super::DEFAULT_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES,
            max_concurrent_per_account,
            max_rpm_per_account: 0,
            openai_guardian_reserved_concurrency: 0,
            session_affinity_ttl_hours: crate::account::DEFAULT_SESSION_AFFINITY_TTL_HOURS,
            account_affinity: crate::account::AccountAffinity::Strict,
            codex_quota_overdraft_enabled: false,
            codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
            request_location: None,
            overload_wait_action: crate::settings::OverloadWaitAction::SwitchAccount,
            overload_retry_delays_seconds: Arc::from([30, 60, 120]),
            openai_request_settings: Default::default(),
            openai_websocket_pool: Default::default(),
            request_interval_ms,
            rotation_strategy: rotation_strategy.into(),
            quota_reset_window_weights: Default::default(),
            model_mappings,
            min_codex_desktop_version,
            min_codex_cli_version,
            request_tuning: super::RequestTuning::default(),
            turn_state_injection_enabled: false,
            turn_state_probe_proxy: None,
            turn_state_probe_concurrency: super::DEFAULT_TURN_STATE_PROBE_CONCURRENCY,
            turn_state_models: vec![
                "gpt-6-astra".to_owned(),
                "gpt-5.6-sol".to_owned(),
                "gpt-5.6-terra".to_owned(),
            ],
        }
    }

    #[must_use]
    pub fn with_overload_retry(
        mut self,
        action: crate::settings::OverloadWaitAction,
        delays_seconds: Vec<u32>,
    ) -> Self {
        self.overload_wait_action = action;
        self.overload_retry_delays_seconds = delays_seconds.into();
        self
    }

    #[must_use]
    pub const fn with_request_tuning(mut self, request_tuning: super::RequestTuning) -> Self {
        self.request_tuning = request_tuning;
        self
    }

    #[must_use]
    pub fn with_openai_turn_state_policy(mut self, enabled: bool, models: Vec<String>) -> Self {
        self.turn_state_injection_enabled = enabled;
        self.turn_state_models = models;
        self
    }

    #[must_use]
    pub fn with_turn_state_probe_proxy(
        mut self,
        proxy: Option<crate::account::OutboundProxy>,
    ) -> Self {
        self.turn_state_probe_proxy = proxy;
        self
    }

    #[must_use]
    pub const fn with_turn_state_probe_concurrency(mut self, concurrency: u32) -> Self {
        self.turn_state_probe_concurrency = concurrency;
        self
    }

    #[must_use]
    pub const fn with_openai_guardian_reserved_concurrency(mut self, reserved: u32) -> Self {
        self.openai_guardian_reserved_concurrency = reserved;
        self
    }

    #[must_use]
    pub const fn with_session_affinity_ttl_hours(mut self, hours: u32) -> Self {
        self.session_affinity_ttl_hours = hours;
        self
    }

    #[must_use]
    pub const fn with_account_affinity(mut self, mode: crate::account::AccountAffinity) -> Self {
        self.account_affinity = mode;
        self
    }

    #[must_use]
    pub fn with_codex_quota_overdraft(mut self, enabled: bool, probe_model: String) -> Self {
        self.codex_quota_overdraft_enabled = enabled;
        self.codex_quota_overdraft_probe_model = probe_model;
        self
    }
}

/// Store 读取到的一个启用 Client API Key 策略事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotClientPolicyFacts {
    name: Option<Arc<str>>,
    validity: crate::policy::ClientKeyValidity,
    peer_sharing: crate::policy::ClientPeerSharing,
    request_profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    key_id: ClientApiKeyId,
    plaintext_key: PlaintextClientApiKey,
    group_ids: Vec<AccountGroupId>,
    limits: RateLimits,
}

impl SnapshotClientPolicyFacts {
    #[must_use]
    pub fn with_name(mut self, name: String) -> Self {
        self.name = Some(name.into());
        self
    }

    #[must_use]
    pub const fn with_validity(mut self, validity: crate::policy::ClientKeyValidity) -> Self {
        self.validity = validity;
        self
    }

    #[must_use]
    pub const fn with_peer_sharing(mut self, sharing: crate::policy::ClientPeerSharing) -> Self {
        self.peer_sharing = sharing;
        self
    }

    #[must_use]
    pub fn with_request_profiles(
        mut self,
        profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    ) -> Self {
        self.request_profiles = profiles;
        self
    }

    #[must_use]
    pub fn new(
        key_id: ClientApiKeyId,
        plaintext_key: PlaintextClientApiKey,
        group_ids: Vec<AccountGroupId>,
        limits: RateLimits,
    ) -> Self {
        Self {
            name: None,
            validity: crate::policy::ClientKeyValidity::default(),
            peer_sharing: crate::policy::ClientPeerSharing::default(),
            key_id,
            request_profiles: BTreeMap::new(),
            plaintext_key,
            group_ids,
            limits,
        }
    }
}

/// Store 读取到的账号分组事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotAccountGroupFacts {
    model_access: crate::account::AccountModelAccess,
    permissions: crate::account::GroupPermissions,
    id: AccountGroupId,
    name: String,
    enabled: bool,
    fast_mode: crate::account::FastMode,
}

impl SnapshotAccountGroupFacts {
    #[must_use]
    pub const fn with_subagents(mut self, allowed: bool) -> Self {
        self.permissions.subagents = allowed;
        self
    }
    #[must_use]
    pub fn with_model_access(mut self, model_access: crate::account::AccountModelAccess) -> Self {
        self.model_access = model_access;
        self
    }

    #[must_use]
    pub const fn with_permissions(mut self, permissions: crate::account::GroupPermissions) -> Self {
        self.permissions = permissions;
        self
    }
    #[must_use]
    pub const fn with_image_generation(mut self, allowed: bool) -> Self {
        self.permissions.image_generation = allowed;
        self
    }
    #[must_use]
    pub fn new(id: AccountGroupId, name: String, enabled: bool) -> Self {
        Self {
            permissions: Default::default(),
            model_access: crate::account::AccountModelAccess::all(),
            id,
            name,
            enabled,
            fast_mode: crate::account::FastMode::Default,
        }
    }

    #[must_use]
    pub const fn with_disable_fast(mut self, disable_fast: bool) -> Self {
        self.fast_mode = if disable_fast {
            crate::account::FastMode::Disabled
        } else {
            crate::account::FastMode::Default
        };
        self
    }

    #[must_use]
    pub const fn with_fast_mode(mut self, fast_mode: crate::account::FastMode) -> Self {
        self.fast_mode = fast_mode;
        self
    }
}

/// Store 读取到的账号及其固有 Provider 事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotProviderAccountFacts {
    account_id: ProviderAccountId,
    provider_kind: String,
    authentication_kind: String,
    concurrency_limit: Option<u32>,
    excel_models: BTreeSet<String>,
    model_access: crate::account::AccountModelAccess,
}

impl SnapshotProviderAccountFacts {
    #[must_use]
    pub fn new(account_id: ProviderAccountId, provider_kind: impl Into<String>) -> Self {
        Self {
            account_id,
            provider_kind: provider_kind.into(),
            authentication_kind: String::new(),
            concurrency_limit: None,
            excel_models: BTreeSet::new(),
            model_access: crate::account::AccountModelAccess::all(),
        }
    }

    #[must_use]
    pub fn with_authentication_kind(mut self, kind: impl Into<String>) -> Self {
        self.authentication_kind = kind.into();
        self
    }

    pub fn with_excel_models(mut self, models: BTreeSet<String>) -> Self {
        self.excel_models = models;
        self
    }

    #[must_use]
    pub const fn with_concurrency_limit(mut self, concurrency_limit: Option<u32>) -> Self {
        self.concurrency_limit = concurrency_limit;
        self
    }

    #[must_use]
    pub fn with_model_access(mut self, model_access: crate::account::AccountModelAccess) -> Self {
        self.model_access = model_access;
        self
    }
}

/// Store 读取到的一条分组成员关系。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotAccountGroupMemberFacts {
    group_id: AccountGroupId,
    account_id: ProviderAccountId,
}

impl SnapshotAccountGroupMemberFacts {
    #[must_use]
    pub const fn new(group_id: AccountGroupId, account_id: ProviderAccountId) -> Self {
        Self {
            group_id,
            account_id,
        }
    }
}

/// 一次一致性读取产生的全部 RuntimeSnapshot 持久事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFacts {
    schedules: crate::account::duty::AccountSchedules,
    config_revision: ConfigRevision,
    observed_current_revision: ConfigRevision,
    settings: SnapshotSettingsFacts,
    client_policies: Vec<SnapshotClientPolicyFacts>,
    account_groups: Vec<SnapshotAccountGroupFacts>,
    provider_accounts: Vec<SnapshotProviderAccountFacts>,
    group_memberships: Vec<SnapshotAccountGroupMemberFacts>,
}

impl SnapshotFacts {
    #[must_use]
    pub fn new(
        config_revision: ConfigRevision,
        observed_current_revision: ConfigRevision,
        settings: SnapshotSettingsFacts,
        client_policies: Vec<SnapshotClientPolicyFacts>,
        account_groups: Vec<SnapshotAccountGroupFacts>,
        provider_accounts: Vec<SnapshotProviderAccountFacts>,
        group_memberships: Vec<SnapshotAccountGroupMemberFacts>,
    ) -> Self {
        Self {
            config_revision,
            observed_current_revision,
            schedules: Default::default(),
            settings,
            client_policies,
            account_groups,
            provider_accounts,
            group_memberships,
        }
    }

    #[must_use]
    pub const fn config_revision(&self) -> ConfigRevision {
        self.config_revision
    }

    #[must_use]
    pub fn with_schedules(mut self, schedules: crate::account::duty::AccountSchedules) -> Self {
        self.schedules = schedules;
        self
    }

    #[must_use]
    pub const fn observed_current_revision(&self) -> ConfigRevision {
        self.observed_current_revision
    }
}

/// 不泄漏持久化实现细节的 Snapshot store 错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("runtime snapshot store is unavailable")]
pub struct SnapshotStoreError;

impl SnapshotStoreError {
    #[must_use]
    pub const fn unavailable() -> Self {
        Self
    }
}

/// RuntimeSnapshot 持久事实的数据库中立端口。
pub trait SnapshotStorePort: Send + Sync {
    fn load_snapshot_facts(&self) -> BoxFuture<'_, Result<SnapshotFacts, SnapshotStoreError>>;

    fn current_config_revision(&self) -> BoxFuture<'_, Result<ConfigRevision, SnapshotStoreError>>;
}

/// 快照未发布时可安全记录的稳定错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeSnapshotCompileError {
    #[error("runtime snapshot store is unavailable")]
    StoreUnavailable,
    #[error("runtime configuration changed while the snapshot was loading")]
    RevisionChanged,
    #[error("runtime snapshot contains invalid frozen data")]
    InvalidData,
    #[error("provider model catalog changed while the snapshot was compiling")]
    CatalogChanged,
}

/// Store 一致性事实与 Provider 实时目录的唯一快照编译器。
#[derive(Clone)]
pub struct RuntimeSnapshotCompiler {
    privacy_compiler: Option<Arc<dyn crate::settings::privacy::PrivacyPolicyCompiler>>,
    store: Arc<dyn SnapshotStorePort>,
    catalogs: Arc<dyn ProviderCatalogPort>,
}

impl RuntimeSnapshotCompiler {
    #[must_use]
    pub fn with_privacy_compiler(
        mut self,
        compiler: Arc<dyn crate::settings::privacy::PrivacyPolicyCompiler>,
    ) -> Self {
        self.privacy_compiler = Some(compiler);
        self
    }

    #[must_use]
    pub const fn new(
        store: Arc<dyn SnapshotStorePort>,
        catalogs: Arc<dyn ProviderCatalogPort>,
    ) -> Self {
        Self {
            store,
            catalogs,
            privacy_compiler: None,
        }
    }

    pub(crate) fn store(&self) -> Arc<dyn SnapshotStorePort> {
        Arc::clone(&self.store)
    }

    pub(crate) fn provider_catalog_generations(
        &self,
    ) -> BTreeMap<ProviderKind, ProviderCatalogGeneration> {
        self.catalogs.catalog_generations()
    }

    /// 读取一个 revision，并为已注册 Provider 查询实时模型目录。
    pub async fn compile(&self) -> Result<RuntimeSnapshot, RuntimeSnapshotCompileError> {
        self.compile_inner(None, true).await
    }

    /// Publish committed configuration without querying remote model catalogs.
    pub(crate) async fn compile_with_cached_catalog(
        &self,
        previous: &RuntimeSnapshot,
    ) -> Result<RuntimeSnapshot, RuntimeSnapshotCompileError> {
        self.compile_inner(Some(previous), false).await
    }

    /// Refresh each catalog, retaining only its last known model facts on failure.
    pub(crate) async fn compile_with_catalog_fallback(
        &self,
        previous: &RuntimeSnapshot,
    ) -> Result<RuntimeSnapshot, RuntimeSnapshotCompileError> {
        self.compile_inner(Some(previous), true).await
    }

    async fn compile_inner(
        &self,
        previous: Option<&RuntimeSnapshot>,
        refresh_catalog: bool,
    ) -> Result<RuntimeSnapshot, RuntimeSnapshotCompileError> {
        let mut instability = RuntimeSnapshotCompileError::CatalogChanged;
        for _ in 0..MAXIMUM_SNAPSHOT_STABILITY_ATTEMPTS {
            let facts = self
                .store
                .load_snapshot_facts()
                .await
                .map_err(|_| RuntimeSnapshotCompileError::StoreUnavailable)?;
            if facts.config_revision != facts.observed_current_revision {
                // Reload all facts after a concurrent commit, never mix revisions.
                instability = RuntimeSnapshotCompileError::RevisionChanged;
                continue;
            }
            let catalog_generations = self.catalogs.catalog_generations();
            let provider_kinds = catalog_generations.keys().cloned().collect();
            let snapshot = compile_runtime_snapshot(
                facts,
                self.catalogs.as_ref(),
                provider_kinds,
                previous,
                refresh_catalog,
                self.privacy_compiler.as_deref(),
            )
            .await?;
            let observed_generations = self.catalogs.catalog_generations();
            if catalog_generations == observed_generations {
                return Ok(snapshot.with_provider_catalog_generations(
                    if previous.is_some() && !refresh_catalog {
                        BTreeMap::new()
                    } else {
                        observed_generations
                    },
                ));
            }
            instability = RuntimeSnapshotCompileError::CatalogChanged;
        }
        Err(instability)
    }
}

async fn compile_runtime_snapshot(
    facts: SnapshotFacts,
    catalogs: &dyn ProviderCatalogPort,
    provider_kinds: Vec<ProviderKind>,
    previous: Option<&RuntimeSnapshot>,
    refresh_catalog: bool,
    privacy_compiler: Option<&dyn crate::settings::privacy::PrivacyPolicyCompiler>,
) -> Result<RuntimeSnapshot, RuntimeSnapshotCompileError> {
    facts
        .settings
        .openai_request_settings
        .validate()
        .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?;
    facts
        .settings
        .openai_websocket_pool
        .validate()
        .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?;
    let registered_providers = provider_kinds.iter().cloned().collect::<BTreeSet<_>>();

    // Only read failures retain model facts; a successful empty catalog withdraws them.
    let mut provider_models = Vec::new();
    let mut catalog_accounts = BTreeMap::new();
    let mut exhaustive_provider_catalogs = BTreeSet::new();
    for provider in &provider_kinds {
        let models = if refresh_catalog || previous.is_none() {
            catalogs.query_model_capabilities(provider).await.ok()
        } else {
            None
        };
        if let Some(previous) = previous.filter(|_| models.is_none()) {
            if let Some(accounts) = previous.model_catalog_accounts.get(provider) {
                catalog_accounts.insert(provider.clone(), Arc::clone(accounts));
            }
            if previous.exhaustive_provider_catalogs.contains(provider) {
                exhaustive_provider_catalogs.insert(provider.clone());
            }
            if let Some(models) = previous.provider_models.get(provider) {
                provider_models.extend(models.iter().map(|(model, capabilities)| {
                    let compiled =
                        ProviderModel::new(provider.clone(), model.clone(), capabilities.clone());
                    match previous
                        .provider_model_presentations
                        .get(provider)
                        .and_then(|presentations| presentations.get(model))
                    {
                        Some(presentation) => compiled.with_presentation(presentation.clone()),
                        None => compiled,
                    }
                }));
            }
            continue;
        }
        let Some(models) = models else {
            continue;
        };
        if catalogs.model_catalog_is_exhaustive(provider) {
            exhaustive_provider_catalogs.insert(provider.clone());
        }
        let mut sources = BTreeMap::new();
        provider_models.extend(models.into_iter().map(|model| {
            if let Some(accounts) = model.catalog_accounts() {
                sources.insert(model.upstream_model().as_str().to_owned(), accounts.clone());
            }
            let compiled = ProviderModel::new(
                provider.clone(),
                model.upstream_model().clone(),
                model.capabilities().clone(),
            );
            match model.presentation().cloned() {
                Some(presentation) => compiled.with_presentation(presentation),
                None => compiled,
            }
        }));
        if !sources.is_empty() {
            catalog_accounts.insert(provider.clone(), Arc::new(sources));
        }
    }

    let mut groups = BTreeMap::new();
    for group in facts.account_groups {
        if group.name.trim() != group.name
            || group.name.is_empty()
            || group.name.chars().count() > 100
            || group.name.chars().any(char::is_control)
            || groups.insert(group.id.clone(), group).is_some()
        {
            return Err(RuntimeSnapshotCompileError::InvalidData);
        }
    }

    let mut account_groups = BTreeMap::<ProviderAccountId, BTreeSet<AccountGroupId>>::new();
    let mut accounts = BTreeMap::new();
    let default_concurrency = NonZeroU32::new(facts.settings.max_concurrent_per_account)
        .ok_or(RuntimeSnapshotCompileError::InvalidData)?;
    let mut account_limits = BTreeMap::new();
    for account in facts.provider_accounts {
        let limit = match account.concurrency_limit {
            Some(limit) => {
                NonZeroU32::new(limit).ok_or(RuntimeSnapshotCompileError::InvalidData)?
            }
            None => default_concurrency,
        };
        account_limits.insert(account.account_id.as_str().to_owned(), limit);
        let provider_kind = ProviderKind::new(account.provider_kind)
            .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?;
        if !registered_providers.contains(&provider_kind)
            || accounts
                .insert(
                    account.account_id.clone(),
                    RuntimeAccount::new(provider_kind, BTreeSet::new())
                        .with_authentication_kind(account.authentication_kind)
                        .with_excel_models(account.excel_models)
                        .with_model_access(account.model_access),
                )
                .is_some()
        {
            return Err(RuntimeSnapshotCompileError::InvalidData);
        }
        account_groups.insert(account.account_id, BTreeSet::new());
    }
    let mut memberships = BTreeSet::new();
    for membership in facts.group_memberships {
        if !groups.contains_key(&membership.group_id)
            || !accounts.contains_key(&membership.account_id)
            || !memberships.insert((membership.group_id.clone(), membership.account_id.clone()))
        {
            return Err(RuntimeSnapshotCompileError::InvalidData);
        }
        account_groups
            .get_mut(&membership.account_id)
            .ok_or(RuntimeSnapshotCompileError::InvalidData)?
            .insert(membership.group_id);
    }
    for (account_id, group_ids) in account_groups {
        let account = accounts
            .get_mut(&account_id)
            .ok_or(RuntimeSnapshotCompileError::InvalidData)?;
        *account = RuntimeAccount::new(account.provider_kind().clone(), group_ids)
            .with_authentication_kind(account.authentication_kind())
            .with_model_access(account.model_access().clone())
            .with_excel_models(account.excel_models().clone());
    }
    let account_directory = Arc::new(
        RuntimeAccountDirectory::new(accounts)
            .with_schedules(facts.schedules)
            .with_group_model_access(
                groups
                    .iter()
                    .map(|(id, group)| (id.clone(), group.model_access.clone()))
                    .collect(),
            )
            .with_group_permissions(
                groups
                    .values()
                    .filter(|group| {
                        group.enabled
                            && group.permissions != crate::account::GroupPermissions::default()
                    })
                    .map(|group| (group.id.clone(), group.permissions))
                    .collect(),
            )
            .with_group_fast_modes(
                groups
                    .iter()
                    .filter(|(_, group)| {
                        group.enabled && group.fast_mode != crate::account::FastMode::Default
                    })
                    .map(|(id, group)| (id.clone(), group.fast_mode))
                    .collect(),
            ),
    );

    let decompressed_body_limit =
        usize::try_from(facts.settings.responses_max_decompressed_body_bytes)
            .ok()
            .and_then(std::num::NonZeroUsize::new)
            .filter(|bytes| {
                bytes.get()
                    <= usize::try_from(super::MAX_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES)
                        .unwrap_or(usize::MAX)
            })
            .ok_or(RuntimeSnapshotCompileError::InvalidData)?;

    if facts.settings.session_error_protection_revision == 0
        || facts.settings.session_error_protection.validate().is_err()
    {
        return Err(RuntimeSnapshotCompileError::InvalidData);
    }
    let model_mappings = facts.settings.model_mappings;
    let request_tuning = facts.settings.request_tuning;
    if request_tuning.max_same_account_retries >= super::DEFAULT_MAX_REQUEST_ATTEMPTS {
        return Err(RuntimeSnapshotCompileError::InvalidData);
    }
    let min_client_versions = CodexClientMinVersions::new(
        facts
            .settings
            .min_codex_desktop_version
            .as_deref()
            .map(CodexClientVersion::parse)
            .transpose()
            .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?,
        facts
            .settings
            .min_codex_cli_version
            .as_deref()
            .map(CodexClientVersion::parse)
            .transpose()
            .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?,
    );
    let rotation_strategy = RotationStrategy::parse(facts.settings.rotation_strategy.as_str())
        .ok_or(RuntimeSnapshotCompileError::InvalidData)?;
    let turn_state_models = facts
        .settings
        .turn_state_models
        .into_iter()
        .map(UpstreamModelId::new)
        .collect::<Result<BTreeSet<_>, _>>()
        .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?;
    if turn_state_models.is_empty()
        || turn_state_models.len() > 64
        || !(1..=super::MAX_TURN_STATE_PROBE_CONCURRENCY)
            .contains(&facts.settings.turn_state_probe_concurrency)
    {
        return Err(RuntimeSnapshotCompileError::InvalidData);
    }
    let turn_state_policy = super::OpenAiTurnStatePolicy::new(
        facts.settings.turn_state_injection_enabled,
        turn_state_models,
    )
    .with_probe_proxy(facts.settings.turn_state_probe_proxy)
    .with_probe_concurrency(facts.settings.turn_state_probe_concurrency);
    let codex_quota_overdraft_probe_model =
        UpstreamModelId::new(facts.settings.codex_quota_overdraft_probe_model)
            .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?;
    let selection_policy = AccountSelectionPolicy::new(
        rotation_strategy,
        default_concurrency,
        Duration::from_millis(facts.settings.request_interval_ms),
    )
    .with_max_rpm_per_account(facts.settings.max_rpm_per_account)
    .with_switch_account_on_queue_failure(request_tuning.switch_account_on_queue_failure)
    .with_queue(crate::concurrency::ConcurrencyQueuePolicy {
        max_waiting: if request_tuning.account_busy_wait_enabled {
            request_tuning.max_waiting_per_account
        } else {
            0
        },
        timeout: Duration::from_secs(request_tuning.account_concurrency_wait_timeout_seconds),
    })
    .with_smart_scheduling(request_tuning.smart_scheduling)
    .with_quota_reset_window_weights(facts.settings.quota_reset_window_weights)
    .with_account_affinity(facts.settings.account_affinity)
    .with_migrate_session_on_account_loss(facts.settings.migrate_session_on_account_loss)
    .with_session_affinity_ttl(
        crate::account::parse_session_affinity_ttl_hours(facts.settings.session_affinity_ttl_hours)
            .ok_or(RuntimeSnapshotCompileError::InvalidData)?,
    )
    .with_openai_guardian_reserved_concurrency(facts.settings.openai_guardian_reserved_concurrency);
    let mut client_policies = Vec::with_capacity(facts.client_policies.len());
    for policy in facts.client_policies {
        let account_scope = if policy.group_ids.is_empty() {
            FrozenAccountScope::new(
                Arc::clone(&account_directory),
                ClientRoutingScope::all_accounts(),
            )
        } else {
            let mut seen = BTreeSet::new();
            let mut bound_groups = Vec::with_capacity(policy.group_ids.len());
            let mut enabled_group_ids = BTreeSet::new();
            for group_id in policy.group_ids {
                if !seen.insert(group_id.clone()) {
                    return Err(RuntimeSnapshotCompileError::InvalidData);
                }
                let group = groups
                    .get(&group_id)
                    .ok_or(RuntimeSnapshotCompileError::InvalidData)?;
                bound_groups.push(RoutingGroupSnapshot::new(
                    group.id.clone(),
                    group.name.clone(),
                ));
                if group.enabled {
                    enabled_group_ids.insert(group_id);
                }
            }
            bound_groups.sort_by(|left, right| left.id().cmp(right.id()));
            let provider_kinds = account_directory.providers_for_groups(&enabled_group_ids);
            FrozenAccountScope::new(
                Arc::clone(&account_directory),
                ClientRoutingScope::restricted(bound_groups, enabled_group_ids, provider_kinds)
                    .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?,
            )
        };
        let mut request_profiles = facts.settings.request_profiles.clone();
        for (provider, profile) in policy.request_profiles {
            let resolved = crate::request_profiles::resolve_key_profile(
                &profile,
                request_profiles.get(&provider),
            )
            .into_owned();
            request_profiles.insert(provider, resolved);
        }
        client_policies.push(
            ClientPolicy::new(
                policy.key_id,
                policy.plaintext_key,
                Arc::new(account_scope.with_request_profiles(request_profiles)),
                true,
                policy.limits,
            )
            .with_name_snapshot(policy.name)
            .with_peer_sharing(policy.peer_sharing)
            .with_validity(policy.validity),
        );
    }

    let prompt_rewrite_rules = facts.settings.prompt_rewrite_rules;
    let prompt_rewrite = if let Some(previous) =
        previous.filter(|prior| prior.prompt_rewrite_rules == prompt_rewrite_rules)
    {
        Arc::clone(&previous.prompt_rewrite)
    } else {
        Arc::new(
            crate::settings::prompt_rewrite::CompiledPromptRewrite::new(Arc::clone(
                &prompt_rewrite_rules,
            ))
            .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?,
        )
    };
    let privacy_policy = facts.settings.codex_privacy_policy;
    let privacy = if let Some(previous) =
        previous.filter(|previous| previous.privacy_policy.as_deref() == Some(&privacy_policy))
    {
        previous.privacy.clone()
    } else if privacy_policy == crate::settings::privacy::CodexPrivacyPolicy::default() {
        None
    } else {
        Some(
            privacy_compiler
                .ok_or(RuntimeSnapshotCompileError::InvalidData)?
                .compile(&privacy_policy)
                .map_err(|_| RuntimeSnapshotCompileError::InvalidData)?,
        )
    };
    // 仍校验非默认草稿；关闭或没有启用规则时不进入出站管线。
    let privacy = privacy
        .filter(|_| privacy_policy.enabled && privacy_policy.rules.iter().any(|rule| rule.enabled));

    RuntimeSnapshot::new(
        facts.config_revision,
        selection_policy,
        provider_kinds,
        provider_models,
        client_policies,
    )
    .map_err(|_| RuntimeSnapshotCompileError::InvalidData)
    .map(|snapshot| {
        snapshot
            .with_overload_retry(
                facts.settings.overload_wait_action,
                facts.settings.overload_retry_delays_seconds,
            )
            .with_responses_max_decompressed_body_bytes(decompressed_body_limit)
            .with_model_mappings(model_mappings)
            .with_account_directory(account_directory)
            .with_exhaustive_provider_catalogs(exhaustive_provider_catalogs)
            .with_model_catalog_accounts(catalog_accounts)
            .with_min_codex_client_versions(min_client_versions)
            .with_pricing(facts.settings.pricing)
            .with_compiled_privacy(privacy_policy, privacy)
            .with_compiled_prompt_rewrite(prompt_rewrite_rules, prompt_rewrite)
            .with_require_codex_client(facts.settings.require_codex_client)
            .with_session_error_protection(
                facts.settings.session_error_protection,
                facts.settings.session_error_protection_revision,
            )
            .with_account_error_protection(facts.settings.account_error_protection)
            .with_request_profiles(facts.settings.request_profiles)
            .with_request_tuning(request_tuning)
            .with_openai_turn_state_policy(turn_state_policy)
            .with_codex_quota_overdraft(
                facts.settings.codex_quota_overdraft_enabled,
                codex_quota_overdraft_probe_model,
            )
            .with_request_location(facts.settings.request_location)
            .with_openai_runtime_settings(
                facts.settings.openai_request_settings,
                facts.settings.openai_websocket_pool,
            )
            .with_account_concurrency_limits(account_limits)
    })
}

type ModelCatalogAccounts =
    BTreeMap<ProviderKind, Arc<BTreeMap<String, BTreeSet<ProviderAccountId>>>>;

/// 数据面使用的不可变配置快照。
#[derive(Debug, Clone)]
pub struct RuntimeSnapshot {
    prompt_rewrite_rules: Arc<[crate::settings::prompt_rewrite::PromptRewriteRule]>,
    prompt_rewrite: Arc<crate::settings::prompt_rewrite::CompiledPromptRewrite>,
    privacy_policy: Option<Arc<crate::settings::privacy::CodexPrivacyPolicy>>,
    privacy: Option<Arc<dyn crate::settings::privacy::CompiledPrivacyPolicy>>,
    pricing: Arc<crate::metering::PricingOverrides>,
    request_profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    require_codex_client: bool,
    session_error_protection: Option<Arc<crate::account::CompiledSessionProtection>>,
    account_error_protection: Arc<crate::account::CompiledAccountErrorProtection>,
    codex_quota_overdraft_enabled: bool,
    codex_quota_overdraft_probe_model: UpstreamModelId,
    responses_max_decompressed_body_bytes: std::num::NonZeroUsize,
    request_location: Option<crate::account::RequestLocation>,
    overload_wait_action: crate::settings::OverloadWaitAction,
    overload_retry_delays_seconds: Arc<[u32]>,
    openai_request_settings: crate::settings::OpenAiRequestSettings,
    openai_websocket_pool: crate::settings::OpenAiWebSocketPoolSettings,
    revision: ConfigRevision,
    account_selection_policy: AccountSelectionPolicy,
    providers: Arc<BTreeSet<ProviderKind>>,
    provider_models: Arc<BTreeMap<ProviderKind, BTreeMap<UpstreamModelId, ModelCapabilities>>>,
    provider_model_presentations:
        Arc<BTreeMap<ProviderKind, BTreeMap<UpstreamModelId, super::ModelPresentation>>>,
    model_mappings: Arc<BTreeMap<String, String>>,
    provider_catalog_generations: Arc<BTreeMap<ProviderKind, ProviderCatalogGeneration>>,
    exhaustive_provider_catalogs: Arc<BTreeSet<ProviderKind>>,
    model_catalog_accounts: Arc<ModelCatalogAccounts>,
    account_directory: Arc<RuntimeAccountDirectory>,
    client_policies: Arc<BTreeMap<ClientApiKeyId, ClientPolicy>>,
    min_codex_client_versions: CodexClientMinVersions,
    request_tuning: super::RequestTuning,
    openai_turn_state_policy: super::OpenAiTurnStatePolicy,
    account_concurrency: Arc<AccountConcurrencySnapshot>,
}

impl RuntimeSnapshot {
    #[must_use]
    pub fn with_overload_retry(
        mut self,
        action: crate::settings::OverloadWaitAction,
        delays: Arc<[u32]>,
    ) -> Self {
        self.overload_wait_action = action;
        self.overload_retry_delays_seconds = delays;
        self
    }

    #[must_use]
    pub fn session_affinity_ttl(&self) -> std::time::Duration {
        self.account_selection_policy.session_affinity_ttl()
    }

    fn with_compiled_prompt_rewrite(
        mut self,
        rules: Arc<[crate::settings::prompt_rewrite::PromptRewriteRule]>,
        compiled: Arc<crate::settings::prompt_rewrite::CompiledPromptRewrite>,
    ) -> Self {
        self.prompt_rewrite_rules = rules;
        self.prompt_rewrite = compiled;
        self
    }

    #[must_use]
    pub fn with_privacy(
        mut self,
        privacy: Option<Arc<dyn crate::settings::privacy::CompiledPrivacyPolicy>>,
    ) -> Self {
        self.privacy = privacy;
        self.privacy_policy = None;
        self
    }

    fn with_compiled_privacy(
        mut self,
        policy: crate::settings::privacy::CodexPrivacyPolicy,
        privacy: Option<Arc<dyn crate::settings::privacy::CompiledPrivacyPolicy>>,
    ) -> Self {
        self.privacy_policy = Some(Arc::new(policy));
        self.privacy = privacy;
        self
    }

    #[must_use]
    pub fn with_pricing(mut self, pricing: crate::metering::PricingOverrides) -> Self {
        self.pricing = Arc::new(pricing);
        self
    }

    #[must_use]
    pub const fn oauth_guardian_review_model(&self) -> bool {
        self.openai_request_settings.oauth_guardian_review_model
    }
    #[must_use]
    pub fn with_openai_runtime_settings(
        mut self,
        request: crate::settings::OpenAiRequestSettings,
        pool: crate::settings::OpenAiWebSocketPoolSettings,
    ) -> Self {
        self.openai_request_settings = request;
        self.openai_websocket_pool = pool;
        self
    }

    #[must_use]
    pub fn openai_websocket_pool(&self) -> crate::settings::OpenAiWebSocketPoolSettings {
        self.openai_websocket_pool
    }

    #[must_use]
    pub fn with_openai_request_settings(
        mut self,
        guardian: bool,
        country: crate::account::OpenAiRequestCountry,
    ) -> Self {
        self.openai_request_settings.oauth_guardian_review_model = guardian;
        self.openai_request_settings.request_country = country;
        self
    }

    #[must_use]
    pub fn with_request_profiles(
        mut self,
        profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    ) -> Self {
        self.request_profiles = profiles;
        self
    }

    #[must_use]
    pub fn with_account_error_protection(
        mut self,
        policy: crate::account::AccountErrorProtection,
    ) -> Self {
        self.account_error_protection = Arc::new(policy.compile());
        self
    }
    #[must_use]
    pub fn account_error_protection(&self) -> Arc<crate::account::CompiledAccountErrorProtection> {
        Arc::clone(&self.account_error_protection)
    }

    #[must_use]
    pub const fn responses_max_decompressed_body_bytes(&self) -> usize {
        self.responses_max_decompressed_body_bytes.get()
    }

    #[must_use]
    pub const fn with_responses_max_decompressed_body_bytes(
        mut self,
        bytes: std::num::NonZeroUsize,
    ) -> Self {
        self.responses_max_decompressed_body_bytes = bytes;
        self
    }

    #[must_use]
    pub fn with_codex_quota_overdraft(
        mut self,
        enabled: bool,
        probe_model: UpstreamModelId,
    ) -> Self {
        self.codex_quota_overdraft_enabled = enabled;
        self.codex_quota_overdraft_probe_model = probe_model;
        self
    }

    #[must_use]
    pub const fn codex_quota_overdraft_enabled(&self) -> bool {
        self.codex_quota_overdraft_enabled
    }

    #[must_use]
    pub const fn codex_quota_overdraft_probe_model(&self) -> &UpstreamModelId {
        &self.codex_quota_overdraft_probe_model
    }

    #[must_use]
    pub fn request_location(&self) -> Option<&crate::account::RequestLocation> {
        self.request_location.as_ref()
    }

    #[must_use]
    pub fn with_request_location(
        mut self,
        location: Option<crate::account::RequestLocation>,
    ) -> Self {
        self.request_location = location;
        self
    }

    /// 校验 Provider、实时模型目录和 Client API Key，并构建快照。
    pub fn new(
        revision: ConfigRevision,
        account_selection_policy: AccountSelectionPolicy,
        providers: Vec<ProviderKind>,
        provider_models: Vec<ProviderModel>,
        client_policies: Vec<ClientPolicy>,
    ) -> Result<Self, RoutingError> {
        let mut provider_set = BTreeSet::new();
        for provider in providers {
            if !provider_set.insert(provider.clone()) {
                return Err(RoutingError::DuplicateEntity {
                    entity: "provider",
                    id: provider.to_string(),
                });
            }
        }

        let mut exhaustive_provider_catalogs = BTreeSet::new();
        let mut model_map =
            BTreeMap::<ProviderKind, BTreeMap<UpstreamModelId, ModelCapabilities>>::new();
        let mut presentation_map =
            BTreeMap::<ProviderKind, BTreeMap<UpstreamModelId, super::ModelPresentation>>::new();
        for model in provider_models {
            let ProviderModel {
                provider,
                upstream_model,
                capabilities,
                presentation,
            } = model;
            exhaustive_provider_catalogs.insert(provider.clone());
            if !provider_set.contains(&provider) {
                return Err(RoutingError::NotFound {
                    entity: "provider",
                    id: provider.to_string(),
                });
            }
            let models = model_map.entry(provider.clone()).or_default();
            if models
                .insert(upstream_model.clone(), capabilities)
                .is_some()
            {
                return Err(RoutingError::DuplicateEntity {
                    entity: "provider model",
                    id: upstream_model.to_string(),
                });
            }
            if let Some(presentation) = presentation {
                presentation_map
                    .entry(provider)
                    .or_default()
                    .insert(upstream_model, presentation);
            }
        }

        let mut client_policy_map = BTreeMap::new();
        for policy in client_policies {
            let id = policy.key_id().clone();
            if client_policy_map.insert(id.clone(), policy).is_some() {
                return Err(RoutingError::DuplicateEntity {
                    entity: "client API key",
                    id: id.to_string(),
                });
            }
        }
        client_policy_map.retain(|_, policy| policy.enabled());

        Ok(Self {
            privacy_policy: None,
            prompt_rewrite_rules: Arc::default(),
            prompt_rewrite: Arc::default(),
            privacy: None,
            pricing: Arc::default(),
            request_profiles: BTreeMap::new(),
            account_error_protection: Arc::new(
                crate::account::AccountErrorProtection::default().compile(),
            ),
            codex_quota_overdraft_enabled: false,
            codex_quota_overdraft_probe_model: UpstreamModelId::new("gpt-6-astra")
                .expect("valid default overdraft probe model"),
            responses_max_decompressed_body_bytes: std::num::NonZeroUsize::new(
                super::DEFAULT_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES as usize,
            )
            .expect("positive default limit"),
            revision,
            request_location: None,
            overload_wait_action: crate::settings::OverloadWaitAction::SwitchAccount,
            overload_retry_delays_seconds: Arc::from([30, 60, 120]),
            openai_request_settings: Default::default(),
            openai_websocket_pool: Default::default(),
            session_error_protection: None,
            require_codex_client: false,
            account_selection_policy,
            providers: Arc::new(provider_set),
            provider_models: Arc::new(model_map),
            provider_model_presentations: Arc::new(presentation_map),
            model_mappings: Arc::new(BTreeMap::new()),
            provider_catalog_generations: Arc::new(BTreeMap::new()),
            exhaustive_provider_catalogs: Arc::new(exhaustive_provider_catalogs),
            model_catalog_accounts: Arc::default(),
            account_directory: Arc::new(RuntimeAccountDirectory::default()),
            client_policies: Arc::new(client_policy_map),
            min_codex_client_versions: CodexClientMinVersions::default(),
            request_tuning: super::RequestTuning::defaults(),
            openai_turn_state_policy: super::OpenAiTurnStatePolicy::default(),
            account_concurrency: Arc::new(AccountConcurrencySnapshot::new(
                revision,
                BTreeMap::new(),
            )),
        })
    }

    #[must_use]
    pub fn with_model_mappings(mut self, mappings: BTreeMap<String, String>) -> Self {
        self.model_mappings = Arc::new(mappings);
        self
    }

    #[must_use]
    pub const fn with_require_codex_client(mut self, required: bool) -> Self {
        self.require_codex_client = required;
        self
    }

    #[must_use]
    pub fn with_session_error_protection(
        mut self,
        policy: crate::account::SessionErrorProtection,
        revision: u64,
    ) -> Self {
        self.session_error_protection = policy.enabled.then(|| {
            let rules = crate::account::CompiledProtectionRules::new(&policy.rules);
            Arc::new(crate::account::CompiledSessionProtection {
                policy,
                revision,
                rules,
            })
        });
        self
    }

    pub(crate) fn session_protection(
        &self,
    ) -> Option<&Arc<crate::account::CompiledSessionProtection>> {
        self.session_error_protection.as_ref()
    }

    #[must_use]
    pub const fn require_codex_client(&self) -> bool {
        self.require_codex_client
    }

    fn with_model_catalog_accounts(mut self, accounts: ModelCatalogAccounts) -> Self {
        self.model_catalog_accounts = Arc::new(accounts);
        self
    }

    #[must_use]
    pub fn with_account_directory(mut self, directory: Arc<RuntimeAccountDirectory>) -> Self {
        self.account_directory = directory;
        self
    }

    #[must_use]
    pub fn with_min_codex_client_versions(mut self, versions: CodexClientMinVersions) -> Self {
        self.min_codex_client_versions = versions;
        self
    }

    #[must_use]
    pub const fn with_request_tuning(mut self, request_tuning: super::RequestTuning) -> Self {
        self.request_tuning = request_tuning;
        self.account_selection_policy = self
            .account_selection_policy
            .with_switch_account_on_queue_failure(request_tuning.switch_account_on_queue_failure)
            .with_queue(crate::concurrency::ConcurrencyQueuePolicy {
                max_waiting: if request_tuning.account_busy_wait_enabled {
                    request_tuning.max_waiting_per_account
                } else {
                    0
                },
                timeout: Duration::from_secs(
                    request_tuning.account_concurrency_wait_timeout_seconds,
                ),
            })
            .with_smart_scheduling(request_tuning.smart_scheduling);
        self
    }

    #[must_use]
    pub fn with_openai_turn_state_policy(mut self, policy: super::OpenAiTurnStatePolicy) -> Self {
        self.openai_turn_state_policy = policy;
        self
    }

    #[must_use]
    pub fn with_account_concurrency_limits(mut self, limits: BTreeMap<String, NonZeroU32>) -> Self {
        self.account_concurrency = Arc::new(AccountConcurrencySnapshot::new(self.revision, limits));
        self
    }

    #[must_use]
    pub fn account_concurrency(&self) -> Arc<AccountConcurrencySnapshot> {
        Arc::clone(&self.account_concurrency)
    }

    #[must_use]
    fn with_exhaustive_provider_catalogs(mut self, providers: BTreeSet<ProviderKind>) -> Self {
        self.exhaustive_provider_catalogs = Arc::new(providers);
        self
    }

    #[must_use]
    pub fn account_schedule_duty(
        &self,
        id: &ProviderAccountId,
        now: std::time::SystemTime,
        shift_usage: Option<crate::account::duty::ShiftUsage>,
    ) -> Option<crate::account::duty::ScheduleDuty> {
        self.account_directory.schedules.duty(
            id,
            self.account_directory.account(id)?,
            now,
            shift_usage,
        )
    }

    #[must_use]
    pub fn all_account_scope(&self) -> Arc<FrozenAccountScope> {
        Arc::new(FrozenAccountScope::new(
            Arc::clone(&self.account_directory),
            ClientRoutingScope::all_accounts(),
        ))
    }

    #[must_use]
    fn with_provider_catalog_generations(
        mut self,
        generations: BTreeMap<ProviderKind, ProviderCatalogGeneration>,
    ) -> Self {
        self.provider_catalog_generations = Arc::new(generations);
        self
    }

    #[must_use]
    pub fn provider_catalog_generations(
        &self,
    ) -> &BTreeMap<ProviderKind, ProviderCatalogGeneration> {
        &self.provider_catalog_generations
    }

    #[must_use]
    pub const fn revision(&self) -> ConfigRevision {
        self.revision
    }

    #[must_use]
    pub const fn request_tuning(&self) -> super::RequestTuning {
        self.request_tuning
    }

    #[must_use]
    pub fn openai_turn_state_policy(&self) -> &super::OpenAiTurnStatePolicy {
        &self.openai_turn_state_policy
    }

    /// 返回目录发现模型与设置映射的并集，仅用于公开模型展示。
    #[must_use]
    pub fn public_models_for_provider(&self, provider: &ProviderKind) -> Vec<PublicModelId> {
        let mut models = BTreeSet::new();
        if let Some(discovered) = self.provider_models.get(provider) {
            models.extend(
                discovered
                    .keys()
                    .filter_map(|model| PublicModelId::new(model.as_str().to_owned()).ok()),
            );
        }
        models.extend(
            self.model_mappings
                .keys()
                .filter_map(|model| PublicModelId::new(model.clone()).ok()),
        );
        models.into_iter().collect()
    }

    /// 返回 Provider 已明确声明画像的公开模型；没有画像时不猜测 Provider 语义。
    #[must_use]
    pub fn public_model_profiles_for_provider(
        &self,
        provider: &ProviderKind,
    ) -> Vec<super::PublicModelProfile> {
        let Some(presentations) = self.provider_model_presentations.get(provider) else {
            return Vec::new();
        };
        let mut profiles = BTreeMap::new();
        for (model, presentation) in presentations {
            if let Ok(public_model) = PublicModelId::new(model.as_str().to_owned()) {
                profiles.insert(public_model, presentation);
            }
        }
        // 映射覆盖同名模型时，只展示目标画像，包括目标没有画像的情况
        for alias in self.model_mappings.keys() {
            let Ok(public_model) = PublicModelId::new(alias.clone()) else {
                continue;
            };
            let target = self.mapped_model(alias);
            if let Some(presentation) = presentations.get(target.as_str()) {
                profiles.insert(public_model, presentation);
            } else {
                profiles.remove(&public_model);
            }
        }
        profiles
            .into_iter()
            .map(|(model, presentation)| {
                super::PublicModelProfile::new(model, presentation.clone())
            })
            .collect()
    }

    #[must_use]
    pub fn public_models(&self) -> Vec<PublicModelId> {
        self.providers
            .iter()
            .flat_map(|provider| self.public_models_for_provider(provider))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// 协议目录复用执行路由的能力与范围判断，不公布当前入口无法调用的模型
    #[must_use]
    pub fn public_models_for_operation(
        &self,
        scope: &Arc<FrozenAccountScope>,
        operation: &Operation,
    ) -> Vec<PublicModelId> {
        let requirements = operation.capability_requirements();
        self.public_models_for_scope(scope)
            .into_iter()
            .filter(|model| {
                if self
                    .plan(
                        model,
                        operation,
                        Arc::clone(scope),
                        &RoutingContext::default(),
                    )
                    .is_ok()
                {
                    return true;
                }
                // 目录查询没有指定档位，只需一个获准的成员账号支持该操作
                let target = self.mapped_model(model.as_str());
                scope.provider_kinds().iter().any(|provider| {
                    let Some(group) = self.model_group(provider, &target) else {
                        return false;
                    };
                    if !self.contains_public_model_for_provider(model, provider)
                        || group.match_operation(operation, &requirements).is_none()
                    {
                        return false;
                    }
                    group.reasoning_variants.values().any(|variant| {
                        let Some(member) = self
                            .provider_models
                            .get(provider)
                            .and_then(|models| models.get(&variant.model))
                        else {
                            return false;
                        };
                        let accounts = member.operation_accounts(operation.kind());
                        member.match_operation(operation, &requirements).is_some()
                            && Self::variant_accounts(provider, variant, scope).any(|account| {
                                accounts.is_none_or(|allowed| allowed.contains(account))
                            })
                    })
                })
            })
            .collect()
    }

    /// 合并冻结账号范围内实际存在 Provider 的公开模型。
    /// 分组编辑器使用成员账号的实际模型，可编辑已停用或已限制模型的分组
    #[must_use]
    pub fn upstream_models_for_group(&self, group: &AccountGroupId) -> Vec<UpstreamModelId> {
        let mut models = BTreeSet::new();
        for (account_id, account) in self.account_directory.accounts_in_group(group) {
            let provider = account.provider_kind();
            if !self.providers.contains(provider) {
                continue;
            }
            let access = account.model_access();
            if access.mode() == crate::account::AccountModelAccessMode::Allowlist {
                // 原生图片、Search 和透传模型可能只有账号白名单明确声明了 ID
                models.extend(
                    access
                        .models()
                        .iter()
                        .filter_map(|id| UpstreamModelId::new(id.clone()).ok()),
                );
            }
            let sources = self.model_catalog_accounts.get(provider);
            if let Some(catalog) = self.provider_models.get(provider) {
                models.extend(
                    catalog
                        .keys()
                        .filter(|model| {
                            access.allows(model.as_str())
                                && sources
                                    .and_then(|sources| sources.get(model.as_str()))
                                    .is_none_or(|sources| sources.contains(account_id))
                        })
                        .cloned(),
                );
            }
        }
        models.into_iter().collect()
    }

    /// 检查单个账号对公开模型的冻结资格，包括本地目录来源和 AGY 思考变体。
    #[must_use]
    pub fn allows_public_model_for_account(
        &self,
        public_model: &PublicModelId,
        scope: &FrozenAccountScope,
        account: &ProviderAccountId,
    ) -> bool {
        let Some(entry) = scope.directory().account(account) else {
            return false;
        };
        let provider = entry.provider_kind();
        if !self.contains_public_model_for_provider(public_model, provider) {
            return false;
        }
        let upstream = self.mapped_model(public_model.as_str());
        if let Some(group) = self.model_group(provider, &upstream) {
            return group.reasoning_variants.values().any(|variant| {
                variant.accounts.contains(account)
                    && scope.allows_model(account, variant.model.as_str())
            });
        }
        scope.allows_model(account, &upstream)
            && self
                .model_catalog_accounts
                .get(provider)
                .and_then(|models| models.get(&upstream))
                .is_none_or(|accounts| accounts.contains(account))
    }

    pub fn public_models_for_scope(&self, scope: &FrozenAccountScope) -> Vec<PublicModelId> {
        scope
            .provider_kinds()
            .iter()
            .flat_map(|provider| {
                self.public_models_for_provider(provider)
                    .into_iter()
                    .filter(|model| self.catalog_model_allowed_for_scope(provider, model, scope))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// 复用执行计划筛选目录来源，保留元数据供客户端投影，不按展示状态裁剪模型
    #[must_use]
    pub fn model_metadata_for_operation(
        &self,
        scope: &Arc<FrozenAccountScope>,
        operation: &Operation,
    ) -> Vec<super::ExecutableModelMetadata<'_>> {
        let mut entries = Vec::new();
        for model in self.public_models_for_scope(scope) {
            let Ok(plan) = self.plan(
                &model,
                operation,
                Arc::clone(scope),
                &RoutingContext::default(),
            ) else {
                continue;
            };
            let mut sources = Vec::new();
            for candidate in plan.candidates() {
                let Some((target, capabilities)) = candidate.upstream_model().and_then(|target| {
                    self.provider_models
                        .get(candidate.provider())?
                        .get_key_value(target)
                }) else {
                    continue;
                };
                if capabilities.account_metadata.is_empty() {
                    sources.push(super::ModelMetadataSource {
                        target,
                        metadata: None,
                    });
                } else {
                    sources.extend(capabilities.account_metadata.iter().filter_map(
                        |(account, metadata)| {
                            candidate
                                .account_scope()
                                .allows_model(account, target.as_str())
                                .then_some(super::ModelMetadataSource {
                                    target,
                                    metadata: Some(metadata),
                                })
                        },
                    ));
                }
            }
            if !sources.is_empty() {
                entries.push(super::ExecutableModelMetadata { model, sources });
            }
        }
        entries
    }

    /// 合并冻结账号范围内实际存在 Provider 的公开模型画像。
    #[must_use]
    pub fn public_model_profiles_for_scope(
        &self,
        scope: &FrozenAccountScope,
    ) -> Vec<super::PublicModelProfile> {
        let mut profiles = BTreeMap::new();
        for provider in scope.provider_kinds() {
            for profile in self.profiles_for_provider_scope(provider, scope, None) {
                if !self.catalog_model_allowed_for_scope(provider, profile.model(), scope) {
                    continue;
                }
                profiles
                    .entry(profile.model().clone())
                    .or_insert_with(|| profile.presentation().clone());
            }
        }
        profiles
            .into_iter()
            .map(|(model, presentation)| super::PublicModelProfile::new(model, presentation))
            .collect()
    }

    pub(crate) fn profiles_for_provider_scope(
        &self,
        provider: &ProviderKind,
        scope: &FrozenAccountScope,
        protocol: Option<&str>,
    ) -> Vec<super::PublicModelProfile> {
        let mut profiles = self.public_model_profiles_for_provider(provider);
        if let Some(protocol) = protocol {
            profiles.retain(|profile| {
                let target = self.mapped_model(profile.model.as_str());
                self.provider_models
                    .get(provider)
                    .and_then(|models| models.get(target.as_str()))
                    .is_some_and(|model| {
                        model.supports_generation_protocol(protocol)
                            && model
                                .operation_accounts(OperationKind::Generate)
                                .is_none_or(|accounts| {
                                    accounts.iter().any(|id| scope.allows_model(id, &target))
                                })
                    })
            });
        }
        profiles.retain_mut(|profile| {
            let target = self.mapped_model(profile.model.as_str());
            let Some(group) = self.model_group(provider, &target) else {
                return self.catalog_model_allowed_for_scope(provider, profile.model(), scope);
            };
            let models = &self.provider_models[provider];
            let mut members = group
                .reasoning_variants
                .values()
                .flat_map(|variant| {
                    let model = models.get(&variant.model);
                    Self::variant_accounts(provider, variant, scope)
                        .map(move |id| model.and_then(|m| m.account_metadata.get(id)))
                })
                .peekable();
            if members.peek().is_none() {
                return false;
            }
            profile.presentation.apply_member_metadata(members);
            true
        });
        // 映射后的画像也按路由选中的分组成员裁剪，默认档位必须能在当前范围执行
        profiles.retain_mut(|profile| {
            let Some(group) =
                self.model_group(provider, &self.mapped_model(profile.model.as_str()))
            else {
                return true;
            };
            let presentation = &mut profile.presentation;
            presentation.supported_reasoning_efforts.retain(|effort| {
                group
                    .reasoning_variants
                    .get(effort)
                    .is_some_and(|variant| self.variant_allowed(provider, variant, scope))
            });
            let efforts = &presentation.supported_reasoning_efforts;
            if !presentation
                .default_reasoning_effort
                .as_ref()
                .is_some_and(|default| efforts.contains(default))
            {
                presentation.default_reasoning_effort = efforts.first().cloned();
            }
            !efforts.is_empty()
        });
        profiles
    }

    /// 已知模型只属于明确声明它的 Provider；未知模型仍可由非完整目录透传
    #[must_use]
    pub fn contains_public_model_for_provider(
        &self,
        public_model: &PublicModelId,
        provider: &ProviderKind,
    ) -> bool {
        if !self.providers.contains(provider) {
            return false;
        }
        let Ok(upstream_model) =
            UpstreamModelId::from_client_wire(self.mapped_model(public_model.as_str()))
        else {
            return false;
        };
        self.provider_models
            .get(provider)
            .is_some_and(|models| models.contains_key(&upstream_model))
            || (!self.exhaustive_provider_catalogs.contains(provider)
                && !self.is_known_upstream_model(&upstream_model))
    }

    fn is_known_upstream_model(&self, upstream_model: &UpstreamModelId) -> bool {
        self.provider_models
            .values()
            .any(|models| models.contains_key(upstream_model))
    }

    #[must_use]
    pub fn contains_public_model_for_scope(
        &self,
        public_model: &PublicModelId,
        scope: &FrozenAccountScope,
    ) -> bool {
        scope.provider_kinds().iter().any(|provider| {
            self.contains_public_model_for_provider(public_model, provider)
                && self.catalog_model_allowed_for_scope(provider, public_model, scope)
        })
    }

    pub(crate) fn supports_native_feature(
        &self,
        provider: &ProviderKind,
        model: &UpstreamModelId,
        feature: crate::operation::Feature,
    ) -> bool {
        self.provider_models
            .get(provider)
            .and_then(|models| models.get(model))
            .and_then(|capabilities| capabilities.features.get(&feature))
            == Some(&super::SupportLevel::Native)
    }

    fn model_group(&self, provider: &ProviderKind, model: &str) -> Option<&ModelCapabilities> {
        self.provider_models
            .get(provider)?
            .get(model)
            .filter(|capabilities| !capabilities.reasoning_variants.is_empty())
    }

    fn variant_allowed(
        &self,
        provider: &ProviderKind,
        variant: &super::ReasoningModelVariant,
        scope: &FrozenAccountScope,
    ) -> bool {
        Self::variant_accounts(provider, variant, scope)
            .next()
            .is_some()
    }

    fn variant_accounts<'a>(
        provider: &'a ProviderKind,
        variant: &'a super::ReasoningModelVariant,
        scope: &'a FrozenAccountScope,
    ) -> impl Iterator<Item = &'a ProviderAccountId> {
        variant.accounts.iter().filter(move |account| {
            scope
                .directory()
                .account(account)
                .is_some_and(|entry| entry.provider_kind() == provider)
                && scope.allows_model(account, variant.model.as_str())
        })
    }

    pub(crate) fn catalog_model_allowed_for_scope(
        &self,
        provider: &ProviderKind,
        public_model: &PublicModelId,
        scope: &FrozenAccountScope,
    ) -> bool {
        let upstream = self.mapped_model(public_model.as_str());
        if let Some(group) = self.model_group(provider, &upstream) {
            return group
                .reasoning_variants
                .values()
                .any(|variant| self.variant_allowed(provider, variant, scope));
        }
        let eligible = |account: &ProviderAccountId| {
            scope.directory().account(account).is_some_and(|entry| {
                entry.provider_kind() == provider
                    && (provider.as_str() != "openai" || entry.uses_native_upstream(&upstream))
            }) && scope.allows_model(account, &upstream)
        };
        match self
            .model_catalog_accounts
            .get(provider)
            .and_then(|models| models.get(&upstream))
        {
            Some(accounts) => accounts.iter().any(eligible),
            None => scope.allowed_account_ids().any(eligible),
        }
    }

    #[must_use]
    pub fn mapped_model(&self, requested: &str) -> String {
        let original = requested;
        let mut current = original.to_owned();
        let mut seen = BTreeSet::new();
        for _ in 0..20 {
            let Some(target) = self.model_mappings.get(&current).map(String::as_str) else {
                return current;
            };
            if !seen.insert(current.clone()) || seen.contains(target) {
                return original.to_owned();
            }
            current = target.to_owned();
        }
        original.to_owned()
    }

    pub fn client_policies(&self) -> impl Iterator<Item = &ClientPolicy> {
        self.client_policies.values()
    }

    pub(crate) fn matches_client_policy(&self, policy: &ClientPolicy) -> bool {
        self.client_policies
            .get(policy.key_id())
            .is_some_and(|current| current.matches_admission(policy))
    }

    #[must_use]
    pub const fn min_codex_client_versions(&self) -> &CodexClientMinVersions {
        &self.min_codex_client_versions
    }

    pub fn plan(
        &self,
        public_model: &PublicModelId,
        operation: &Operation,
        account_scope: Arc<FrozenAccountScope>,
        context: &RoutingContext,
    ) -> Result<RoutingPlan, RoutingError> {
        self.plan_inner(public_model, operation, account_scope, context, true, None)
    }

    /// Choose a single native target before attempts; retries retain that model and scope.
    #[expect(
        clippy::too_many_arguments,
        reason = "routing inputs plus frozen native-model target and continuation owner"
    )]
    pub fn plan_with_direct_account_model(
        &self,
        public_model: &PublicModelId,
        operation: &Operation,
        scope: Arc<FrozenAccountScope>,
        context: &RoutingContext,
        provider: &ProviderKind,
        target: &UpstreamModelId,
        continuation_owner: Option<&ProviderAccountId>,
    ) -> Result<RoutingPlan, RoutingError> {
        if self.model_mappings.contains_key(public_model.as_str()) {
            return self.plan(public_model, operation, scope, context);
        }
        let sources = self
            .model_catalog_accounts
            .get(provider)
            .and_then(|models| models.get(target.as_str()));
        let accounts: BTreeSet<_> = scope
            .allowed_account_ids()
            .filter(|id| {
                scope.directory().account(id).is_some_and(|account| {
                    account.provider_kind() == provider
                        && account.uses_native_upstream(target.as_str())
                }) && scope.allows_model(id, target.as_str())
                    && sources.is_none_or(|accounts| accounts.contains(*id))
            })
            .cloned()
            .collect();
        if !accounts.is_empty()
            && continuation_owner.is_none_or(|owner| accounts.contains(owner))
            && let Ok(plan) = self.plan_inner(
                public_model,
                operation,
                Arc::new(scope.restricted_to_accounts(&accounts)),
                context,
                true,
                Some(target),
            )
        {
            return Ok(plan);
        }
        self.plan(public_model, operation, scope, context)
    }

    /// Fixed-account administration keeps its existing local model-policy exemption.
    pub(crate) fn plan_diagnostic(
        &self,
        public_model: &PublicModelId,
        operation: &Operation,
        context: &RoutingContext,
    ) -> Result<RoutingPlan, RoutingError> {
        // 探测没有 Client Key，沿用同一发布快照的全局画像
        let scope = self
            .all_account_scope()
            .as_ref()
            .clone()
            .with_request_profiles(self.request_profiles.clone());
        self.plan_inner(
            public_model,
            operation,
            Arc::new(scope),
            context,
            false,
            None,
        )
    }

    fn plan_inner(
        &self,
        public_model: &PublicModelId,
        operation: &Operation,
        account_scope: Arc<FrozenAccountScope>,
        context: &RoutingContext,
        enforce_account_model_policy: bool,
        direct_model: Option<&UpstreamModelId>,
    ) -> Result<RoutingPlan, RoutingError> {
        let requirements = operation.capability_requirements();
        let mut candidates = Vec::new();

        if context.required_provider.is_none() && account_scope.provider_kinds().is_empty() {
            return Err(RoutingError::EmptyAccountScope);
        }

        let requested_model = public_model.as_str();
        let mapped_model = self.mapped_model(requested_model);
        let upstream_model = if let Some(model) = direct_model {
            Ok(model.clone())
        } else if self.model_mappings.contains_key(requested_model) {
            UpstreamModelId::new(mapped_model)
        } else {
            UpstreamModelId::from_client_wire(mapped_model)
        }
        .map_err(|_| RoutingError::InvalidIdentifier)?;
        if !self.model_mappings.contains_key(requested_model)
            && enforce_account_model_policy
            && direct_model.is_none()
            && operation.is_native_web_search()
            && let Some(search) = self.native_web_search_candidates(
                &upstream_model,
                operation.protocol(),
                &account_scope,
                context,
                requirements.requested_output_tokens(),
            )
        {
            return Ok(self.model_plan(operation, account_scope, search?));
        }
        let grouped = self.providers.iter().any(|provider| {
            self.model_group(provider, upstream_model.as_str())
                .is_some()
        });
        if !grouped
            && enforce_account_model_policy
            && account_scope.groups_deny_model(Some(upstream_model.as_str()))
        {
            return Err(RoutingError::GroupModelDenied);
        }
        // Ownership is global; filtering the owner cannot turn a known model into passthrough.
        let known_model = self.is_known_upstream_model(&upstream_model);

        let providers = context.required_provider.as_ref().map_or_else(
            || account_scope.provider_kinds().clone(),
            |provider| BTreeSet::from([provider.clone()]),
        );
        let search = operation.requires_web_search();
        let mut invalid_variant = false;
        let mut group_model_denied = false;
        let mut search_unavailable = false;
        for provider in &providers {
            if !self.providers.contains(provider) {
                continue;
            }
            if context
                .required_provider
                .as_ref()
                .is_some_and(|expected| expected != provider)
                || context.blocked_providers.contains(provider)
            {
                continue;
            }
            let group = self.model_group(provider, upstream_model.as_str());
            let group_search_targets = group
                .and_then(|group| group.dedicated_web_search.as_deref())
                .filter(|_| operation.is_native_web_search());
            let mut search_variants = None;
            let source = if let Some(group) = group {
                if group.match_operation(operation, &requirements).is_none() {
                    continue;
                }
                if group_search_targets.is_some() {
                    // 独立搜索只执行搜索型号，任一获准的具体成员都能证明同账号的分组资格
                    search_variants = Some(group.reasoning_variants.values());
                    None
                } else {
                    let effort = operation.requested_reasoning_effort();
                    let Some(variant) = effort
                        .as_ref()
                        .and_then(|level| group.reasoning_variants.get(level))
                    else {
                        invalid_variant = true;
                        continue;
                    };
                    Some((&variant.model, Some(&variant.accounts)))
                }
            } else {
                Some((&upstream_model, None))
            };
            let sources = source.into_iter().chain(
                search_variants
                    .into_iter()
                    .flatten()
                    .map(|variant| (&variant.model, Some(&variant.accounts))),
            );
            let mut targets = BTreeMap::<_, BTreeSet<_>>::new();
            for (upstream_model, accounts) in sources {
                if accounts.is_some_and(BTreeSet::is_empty) {
                    continue;
                }
                let mut candidate_scope = accounts.map_or_else(
                    || Arc::clone(&account_scope),
                    |accounts| Arc::new(account_scope.restricted_to_accounts(accounts)),
                );
                if enforce_account_model_policy
                    && candidate_scope.groups_deny_model(Some(upstream_model.as_str()))
                {
                    group_model_denied = true;
                    continue;
                }
                // 强制 Provider 路由也不能扩大 Key 授权；管理诊断的目标账号由探测入口固定
                if enforce_account_model_policy
                    && !candidate_scope.allows_provider_model(provider, upstream_model.as_str())
                {
                    continue;
                }
                let capabilities = self
                    .provider_models
                    .get(provider)
                    .and_then(|models| models.get(upstream_model));
                // 原生入口不能借同名模型、发现型目录的匿名透传或插件声明跨协议分派
                if operation.requires_native_protocol()
                    && capabilities.and_then(|model| model.generation_protocol)
                        != Some(operation.protocol())
                {
                    continue;
                }
                // 直连模型需要原生能力，不能借用插件为同名模型声明的账号与能力。
                if direct_model.is_some() && capabilities.is_none() {
                    continue;
                }
                if enforce_account_model_policy
                    && let Some(accounts) =
                        capabilities.and_then(|model| model.operation_accounts(operation.kind()))
                {
                    let narrowed = candidate_scope.restricted_to_accounts(accounts);
                    if !narrowed.allows_provider_model(provider, upstream_model.as_str()) {
                        continue;
                    }
                    candidate_scope = Arc::new(narrowed);
                }
                let emulated_features = match capabilities {
                    Some(capabilities) => {
                        let Some(emulated) = capabilities.match_operation(operation, &requirements)
                        else {
                            continue;
                        };
                        emulated
                    }
                    // Fixed-account diagnostics ask the provider directly; disabled accounts
                    // may never have contributed their models to the public catalog.
                    None if enforce_account_model_policy
                        && (known_model
                            || self.exhaustive_provider_catalogs.contains(provider)) =>
                    {
                        continue;
                    }
                    None => BTreeSet::new(),
                };
                // 原生输出上限属于具体型号与账号，适配器账号沿用自己的能力合同
                if let (Some(requested), Some(model)) =
                    (requirements.requested_output_tokens(), capabilities)
                {
                    let mut excluded = model
                        .account_metadata
                        .iter()
                        .filter_map(|(id, metadata)| {
                            (metadata
                                .max_output_tokens
                                .is_some_and(|limit| requested > limit)
                                && candidate_scope.allows(id))
                            .then_some(id)
                        })
                        .peekable();
                    if excluded.peek().is_some() {
                        let mut narrowed = candidate_scope.as_ref().clone();
                        narrowed.exclude_accounts(excluded.cloned());
                        if !narrowed.allows_provider_model(provider, upstream_model.as_str()) {
                            continue;
                        }
                        candidate_scope = Arc::new(narrowed);
                    }
                }
                if let Some(model) = capabilities
                    && let Some(search_models) = group_search_targets
                        .or(model.dedicated_web_search.as_deref().filter(|_| search))
                {
                    // 仅目录中同时拥有请求型号和搜索目标的账号可执行本次搜索
                    for account in model.account_metadata.keys() {
                        if !candidate_scope.allows_model(account, upstream_model.as_str()) {
                            continue;
                        }
                        let Some(target) = search_models.get(account) else {
                            search_unavailable = true;
                            continue;
                        };
                        if !candidate_scope.allows_model_pair(
                            account,
                            upstream_model.as_str(),
                            target.as_str(),
                        ) {
                            group_model_denied |=
                                candidate_scope.groups_deny_model(Some(target.as_str()));
                            continue;
                        }
                        if !self.search_target_fits(
                            provider,
                            account,
                            target,
                            requirements.requested_output_tokens(),
                        ) {
                            continue;
                        }
                        targets
                            .entry((target, emulated_features.clone()))
                            .or_default()
                            .insert(account.clone());
                    }
                    continue;
                }
                candidates.push(ProviderCandidate {
                    dedicated_web_search: false,
                    requires_direct_authentication: direct_model.is_some(),
                    provider: provider.clone(),
                    upstream_model: Some(upstream_model.clone()),
                    model_presentation: self
                        .provider_model_presentations
                        .get(provider)
                        .and_then(|models| models.get(upstream_model))
                        .cloned(),
                    emulated_features,
                    account_scope: candidate_scope,
                });
            }
            for ((target, emulated_features), accounts) in targets {
                candidates.push(ProviderCandidate {
                    dedicated_web_search: true,
                    requires_direct_authentication: direct_model.is_some(),
                    provider: provider.clone(),
                    upstream_model: Some(target.clone()),
                    model_presentation: self
                        .provider_model_presentations
                        .get(provider)
                        .and_then(|models| models.get(target))
                        .cloned(),
                    emulated_features,
                    account_scope: Arc::new(account_scope.restricted_to_accounts(&accounts)),
                });
            }
        }

        if !known_model && candidates.len() > 1 {
            return Err(RoutingError::NoCapableProvider {
                model: public_model.as_str().to_owned(),
            });
        }

        if candidates.is_empty() {
            if group_model_denied {
                return Err(RoutingError::GroupModelDenied);
            }
            if search_unavailable {
                return Err(RoutingError::WebSearchUnavailable);
            }
            if invalid_variant {
                return Err(RoutingError::InvalidReasoningVariant);
            }
            // 模型存在性必须包含被熔断的 Provider；目录未知时不能断言模型不存在。
            let mut scoped_providers = providers.intersection(&self.providers).peekable();
            if scoped_providers.peek().is_some()
                && scoped_providers.all(|provider| {
                    self.exhaustive_provider_catalogs.contains(provider)
                        && !self.contains_public_model_for_provider(public_model, provider)
                })
            {
                return Err(RoutingError::ModelNotFound {
                    model: public_model.as_str().to_owned(),
                    mapped_model: self.mapped_model(public_model.as_str()),
                });
            }
            return Err(RoutingError::NoCapableProvider {
                model: public_model.as_str().to_owned(),
            });
        }

        Ok(self.model_plan(operation, account_scope, candidates))
    }

    fn search_target_fits(
        &self,
        provider: &ProviderKind,
        account: &ProviderAccountId,
        target: &UpstreamModelId,
        requested_tokens: Option<u64>,
    ) -> bool {
        let limit = self
            .provider_models
            .get(provider)
            .and_then(|models| models.get(target))
            .and_then(|model| model.account_metadata.get(account))
            .and_then(|meta| meta.max_output_tokens);
        requested_tokens
            .zip(limit)
            .is_none_or(|(requested, limit)| requested <= limit)
    }

    /// 辅助型号只标识搜索操作，账号与分组的模型权限按实际搜索目标判断
    fn native_web_search_candidates(
        &self,
        requested_model: &UpstreamModelId,
        protocol: &str,
        scope: &FrozenAccountScope,
        context: &RoutingContext,
        requested_tokens: Option<u64>,
    ) -> Option<Result<Vec<ProviderCandidate>, RoutingError>> {
        let mut candidates = None;
        let mut group_denied = false;
        for provider in scope.provider_kinds() {
            if !self.providers.contains(provider)
                || context
                    .required_provider
                    .as_ref()
                    .is_some_and(|required| required != provider)
                || context.blocked_providers.contains(provider)
            {
                continue;
            }
            let Some(models) = self.provider_models.get(provider) else {
                continue;
            };
            // 当前范围已有原生型号时仍走普通路由，其他协议的同名模型不能接管 GenAI
            if models.get(requested_model).is_some_and(|model| {
                model.generation_protocol == Some(protocol)
                    && model.operations.contains_key(&OperationKind::Generate)
                    && model
                        .operation_accounts(OperationKind::Generate)
                        .is_none_or(|accounts| accounts.iter().any(|account| scope.allows(account)))
            }) {
                return None;
            }
            let Some(targets) = models.values().find_map(|model| {
                model
                    .dedicated_web_search
                    .as_deref()
                    .filter(|_| model.native_web_search_helper == Some(requested_model.as_str()))
            }) else {
                continue;
            };
            let candidates = candidates.get_or_insert_with(Vec::new);
            let mut accounts_by_target = BTreeMap::<_, BTreeSet<_>>::new();
            for (account, target) in targets {
                if scope
                    .directory()
                    .account(account)
                    .is_none_or(|entry| entry.provider_kind() != provider)
                    || !scope.allows(account)
                {
                    continue;
                }
                if !scope.allows_model(account, target.as_str()) {
                    group_denied |= scope.groups_deny_model(Some(target.as_str()));
                    continue;
                }
                if self.search_target_fits(provider, account, target, requested_tokens) {
                    accounts_by_target
                        .entry(target)
                        .or_default()
                        .insert(account.clone());
                }
            }
            for (target, accounts) in accounts_by_target {
                candidates.push(ProviderCandidate {
                    dedicated_web_search: true,
                    requires_direct_authentication: false,
                    provider: provider.clone(),
                    upstream_model: Some(target.clone()),
                    model_presentation: self
                        .provider_model_presentations
                        .get(provider)
                        .and_then(|models| models.get(target))
                        .cloned(),
                    emulated_features: BTreeSet::new(),
                    account_scope: Arc::new(scope.restricted_to_accounts(&accounts)),
                });
            }
        }
        candidates.map(|candidates| {
            if !candidates.is_empty() {
                Ok(candidates)
            } else if group_denied {
                Err(RoutingError::GroupModelDenied)
            } else {
                Err(RoutingError::WebSearchUnavailable)
            }
        })
    }

    fn model_plan(
        &self,
        operation: &Operation,
        account_scope: Arc<FrozenAccountScope>,
        candidates: Vec<ProviderCandidate>,
    ) -> RoutingPlan {
        RoutingPlan {
            pricing: Arc::clone(&self.pricing),
            privacy: self.privacy.clone(),
            prompt_rewrite: Arc::clone(&self.prompt_rewrite),
            account_error_protection: Arc::clone(&self.account_error_protection),
            codex_quota_overdraft_enabled: self.codex_quota_overdraft_enabled,
            codex_quota_overdraft_probe_model: self.codex_quota_overdraft_probe_model.clone(),
            config_revision: self.revision,
            account_selection_policy: self.account_selection_policy,
            operation: operation.kind(),
            max_attempts: self.request_tuning.max_attempts(),
            overload_wait_action: self.overload_wait_action,
            overload_retry_delays_seconds: Arc::clone(&self.overload_retry_delays_seconds),
            request_tuning: self.request_tuning,
            request_location: self.request_location.clone(),
            openai_request_settings: self.openai_request_settings.clone(),
            account_scope,
            candidates: Arc::from(candidates),
        }
    }

    /// 为 Provider 自有、且不属于文本模型目录的端点冻结请求计划。
    ///
    /// 端点 adapter 已经确定 Provider
    /// 非模型 HTTP 端点不读取文本模型目录；Token
    /// 计数端点仍必须匹配冻结账号范围及该模型声明的计数能力
    pub fn plan_provider_endpoint(
        &self,
        provider: &ProviderKind,
        upstream_model: Option<&UpstreamModelId>,
        operation: &Operation,
        account_scope: Arc<FrozenAccountScope>,
        context: &RoutingContext,
    ) -> Result<RoutingPlan, RoutingError> {
        let available = !account_scope.provider_kinds().is_empty()
            && account_scope.provider_kinds().contains(provider)
            && self.providers.contains(provider)
            && context
                .required_provider
                .as_ref()
                .is_none_or(|required| required == provider)
            && !context.blocked_providers.contains(provider);
        if available
            && upstream_model
                .is_some_and(|model| account_scope.groups_deny_model(Some(model.as_str())))
        {
            return Err(RoutingError::GroupModelDenied);
        }
        if !available
            || upstream_model
                .is_some_and(|model| !account_scope.allows_provider_model(provider, model.as_str()))
        {
            return Err(RoutingError::NoCapableProviderEndpoint {
                provider: provider.as_str().to_owned(),
            });
        }
        // CountTokens 必须绑定目标模型；其余端点可选携带上游模型——Provider 原生
        // 端点（如 live 语音）借此让账号模型权限参与路由检查。
        let model_binding_valid = if matches!(operation.kind(), OperationKind::CountTokens) {
            upstream_model.is_some()
        } else {
            true
        };
        let mut candidate_scope = Arc::clone(&account_scope);
        let model_capable = upstream_model.is_none_or(|model| {
            let Some(capabilities) = self
                .provider_models
                .get(provider)
                .and_then(|models| models.get(model))
            else {
                return !self.exhaustive_provider_catalogs.contains(provider);
            };
            if capabilities
                .match_operation(operation, &operation.capability_requirements())
                .is_none()
            {
                return false;
            }
            if let Some(accounts) = capabilities.operation_accounts(operation.kind()) {
                candidate_scope = Arc::new(account_scope.restricted_to_accounts(accounts));
                return candidate_scope.allows_provider_model(provider, model.as_str());
            }
            true
        });
        if !model_binding_valid || !model_capable {
            return Err(RoutingError::UnsupportedProviderEndpoint {
                provider: provider.as_str().to_owned(),
                operation: operation.kind().as_str(),
            });
        }
        let candidate = ProviderCandidate {
            dedicated_web_search: false,
            requires_direct_authentication: false,
            provider: provider.clone(),
            model_presentation: None,
            upstream_model: upstream_model.cloned(),
            emulated_features: BTreeSet::new(),
            account_scope: candidate_scope,
        };
        Ok(RoutingPlan {
            pricing: Arc::clone(&self.pricing),
            privacy: self.privacy.clone(),
            prompt_rewrite: Arc::clone(&self.prompt_rewrite),
            account_error_protection: Arc::clone(&self.account_error_protection),
            codex_quota_overdraft_enabled: self.codex_quota_overdraft_enabled,
            codex_quota_overdraft_probe_model: self.codex_quota_overdraft_probe_model.clone(),
            config_revision: self.revision,
            account_selection_policy: self.account_selection_policy,
            operation: operation.kind(),
            max_attempts: self.request_tuning.max_attempts(),
            overload_wait_action: self.overload_wait_action,
            overload_retry_delays_seconds: Arc::clone(&self.overload_retry_delays_seconds),
            request_tuning: self.request_tuning,
            request_location: self.request_location.clone(),
            openai_request_settings: self.openai_request_settings.clone(),
            account_scope,
            candidates: Arc::from([candidate]),
        })
    }
}
