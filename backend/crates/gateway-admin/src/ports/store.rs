//! 管理控制面所需的持久化能力。
//!
//! 端口按业务资源拆分，方法使用领域模型，不暴露连接池、事务或 Redis client。

use crate::model::client_keys::{
    BudgetReferenceAccountPage, ClientKeyBudgetWindow, ClientKeyBudgetWindowPeriod,
    SetClientKeyBudgetWindow,
};
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use gateway_core::routing::ProviderKind;

use super::backup::BackupStorePorts;
use crate::model::{
    MutationContext, Revision,
    account_groups::{
        AccountGroupListQuery, AccountGroupMemberFact, AccountGroupMutation, AccountGroupPage,
        DeleteAccountGroup, NewAccountGroup, SetAccountGroupEnabled, UpdateAccountGroup,
    },
    accounts::{
        AccountCumulativeCost, AccountListQuery, AccountPage, AccountPageItem,
        AccountRuntimeSnapshot, AccountUpdateResult, AccountUsage, AccountUsageWindowQuery,
        AccountUsageWindowResult, AccountsUpdateResult, BatchUpdateAccounts, DeleteAccounts,
        UpdateAccount,
    },
    auth::{AdminAuditEvent, AdminSession},
    client_keys::{
        ClientKeyListQuery, ClientKeyPage, ClientKeyRecord, ClientKeySecret, DeleteClientKey,
        NewClientKey, SetClientKeyEnabled, UpdateClientKey,
    },
    egress::{ProviderEgressMutation, ReplaceProviderEgress, SetProviderAccountEgress},
    notifications::{
        AlertObservation, ClaimedNotificationDelivery, GroupAlertPolicy, NotificationChannelsView,
        NotificationDeliveryRecord, ReplaceNotificationChannels, StoredNotificationChannels,
    },
    observability::{
        DashboardObservation, DashboardRuntimeSlots, DiagnosticDimension,
        DiagnosticObservationPage, DiagnosticPageQuery, OpsErrorPage, OpsErrorQuery,
        RequestMetricPoint, RequestMetrics, TimeRange, UsageCalculatedBillingFact, UsageDetail,
        UsageFilter, UsageOverview, UsagePage, UsageQuery,
    },
    provider_credentials::{
        AuthorizationCommit, AuthorizationCommitResult, AuthorizationReceiptKey, CredentialDetails,
        CredentialExportScope, CredentialImportCommit, CredentialImportResult, CredentialListQuery,
        CredentialMutationResult, CredentialPage, CredentialRotationCommit,
        ProviderExportCredentialInput,
    },
    quota_forecast_sampling::QuotaForecastHistory,
    quota_learning::{QuotaLearningEstimate, QuotaLearningObservation},
    settings::{AdminApiKey, AdminApiKeyMutation, ReplaceRuntimeSettings, RuntimeSettings},
    user_agent::ProviderUserAgentOverride,
};

/// 管理端可判定的持久化失败类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminStoreErrorKind {
    Invalid,
    NotFound,
    StaleRevision,
    DuplicateName,
    Conflict,
    Unavailable,
}

/// 隐藏数据库实现细节的持久化错误。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{resource} store operation failed: {message}")]
pub struct AdminStoreError {
    source: Option<gateway_core::error::ErrorSource>,
    kind: AdminStoreErrorKind,
    resource: &'static str,
    message: String,
}

impl AdminStoreError {
    #[must_use]
    pub fn with_source(mut self, source: impl Into<gateway_core::error::ErrorSource>) -> Self {
        self.source = Some(source.into());
        self
    }
    #[must_use]
    pub fn new(
        kind: AdminStoreErrorKind,
        resource: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            resource,
            message: message.into(),
            source: None,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> AdminStoreErrorKind {
        self.kind
    }

    #[must_use]
    pub const fn resource(&self) -> &'static str {
        self.resource
    }
}

pub type AdminStoreResult<T> = Result<T, AdminStoreError>;

pub type BatchClientKeyProfileMerger = Box<
    dyn Fn(&mut crate::model::client_keys::ProviderRequestProfileOverrides) -> AdminStoreResult<()>
        + Send
        + Sync,
>;

#[async_trait]
pub trait ProviderEgressStore: Send + Sync {
    async fn load(
        &self,
    ) -> AdminStoreResult<gateway_core::provider_ports::egress::ProviderEgressConfig>;
    async fn replace(
        &self,
        command: ReplaceProviderEgress,
        context: &MutationContext,
    ) -> AdminStoreResult<ProviderEgressMutation>;
    async fn set_account(
        &self,
        command: SetProviderAccountEgress,
        context: &MutationContext,
    ) -> AdminStoreResult<ProviderEgressMutation>;
}

/// 目录查询的运行时快照及可选的套餐排序能力。
#[derive(Default)]
pub struct AccountListContext<'a> {
    pub runtime: AccountRuntimeSnapshot,
    pub plan_sort: Option<&'a dyn super::provider::AccountPlanSort>,
}

impl From<AccountRuntimeSnapshot> for AccountListContext<'_> {
    fn from(runtime: AccountRuntimeSnapshot) -> Self {
        Self {
            runtime,
            plan_sort: None,
        }
    }
}

/// 账号目录与公共账号写操作。
#[async_trait]
pub trait AccountStore: Send + Sync {
    async fn load_turn_state_status(
        &self,
        _account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, crate::model::accounts::AccountTurnStateStatus>> {
        Ok(BTreeMap::new())
    }

    async fn list_accounts(
        &self,
        query: AccountListQuery,
        context: AccountListContext<'_>,
    ) -> AdminStoreResult<AccountPage>;

    async fn load_account(
        &self,
        account_id: &str,
        runtime: AccountRuntimeSnapshot,
    ) -> AdminStoreResult<Option<AccountPageItem>>;

    /// 批量读取指定账号与当前启用分组的交集，分组只用于授权筛选，不加载展示信息
    /// 不加载凭据正文或触发 Provider 查询
    async fn load_accounts_in_enabled_groups(
        &self,
        account_ids: &[gateway_core::account::ProviderAccountId],
        group_ids: &[gateway_core::routing::AccountGroupId],
    ) -> AdminStoreResult<Vec<crate::model::accounts::AccountRecord>> {
        if group_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut accounts = Vec::with_capacity(account_ids.len());
        for id in account_ids {
            if let Some(item) = self
                .load_account(id.as_str(), AccountRuntimeSnapshot::default())
                .await?
                && item
                    .account
                    .groups
                    .iter()
                    .any(|group| group.enabled && group_ids.contains(&group.id))
            {
                let mut account = item.account;
                account.groups.clear();
                accounts.push(account);
            }
        }
        Ok(accounts)
    }

    async fn load_account_usage(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>>;

    /// Account-list fallbacks need totals, not the short hourly health series.
    async fn load_account_usage_summary(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        self.load_account_usage(range, account_ids).await
    }

    async fn load_account_cumulative_costs(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, Vec<AccountCumulativeCost>>>;

    async fn claim_codex_quota_overdraft(
        &self,
    ) -> AdminStoreResult<Option<crate::model::codex_quota_overdraft::CodexQuotaOverdraftClaim>>
    {
        Ok(None)
    }

    async fn finish_codex_quota_overdraft(
        &self,
        _claim: &crate::model::codex_quota_overdraft::CodexQuotaOverdraftClaim,
        _outcome: crate::model::codex_quota_overdraft::CodexQuotaOverdraftOutcome,
    ) -> AdminStoreResult<bool> {
        Ok(false)
    }

    async fn load_codex_quota_overdraft(
        &self,
        _account_ids: &[String],
    ) -> AdminStoreResult<
        BTreeMap<String, crate::model::codex_quota_overdraft::CodexQuotaOverdraftState>,
    > {
        Ok(BTreeMap::new())
    }

    async fn load_account_purchase_costs(
        &self,
        _account_ids: &[String],
    ) -> AdminStoreResult<BTreeMap<String, crate::model::account_purchase::AccountPurchaseView>>
    {
        Ok(BTreeMap::new())
    }

    /// Load the short health timeline using five-minute request buckets.
    ///
    /// Stores that do not provide a specialized projection fall back to the
    /// regular usage query; the PostgreSQL adapter overrides this to keep the
    /// existing hourly dashboard contract unchanged.
    async fn load_account_health_timeline(
        &self,
        range: TimeRange,
        account_ids: &[String],
    ) -> AdminStoreResult<Vec<AccountUsage>> {
        self.load_account_usage(range, account_ids).await
    }

    async fn load_account_usage_by_windows(
        &self,
        windows: &[AccountUsageWindowQuery],
    ) -> AdminStoreResult<Vec<AccountUsageWindowResult>>;

    /// Read bounded observations and cumulative usage from one database snapshot.
    async fn load_quota_forecast_history(
        &self,
        window: &AccountUsageWindowQuery,
    ) -> AdminStoreResult<QuotaForecastHistory>;

    /// Observation-aligned billed usage without loading historical provider documents.
    async fn load_quota_learning_usage(
        &self,
        window: &AccountUsageWindowQuery,
    ) -> AdminStoreResult<crate::model::quota_forecast_sampling::QuotaForecastUsage> {
        Ok(self.load_quota_forecast_history(window).await?.usage)
    }

    /// Persist quota observations and return the Tools-compatible effective
    /// capacity for each observed account/window.
    async fn record_quota_learning(
        &self,
        observations: &[QuotaLearningObservation],
    ) -> AdminStoreResult<Vec<QuotaLearningEstimate>> {
        let _ = observations;
        Ok(Vec::new())
    }

    /// Read shared Plan references after all accounts in the sample have learned.
    /// This does not update baselines or create account bindings.
    async fn load_quota_learning_plan_estimates(
        &self,
        observations: &[QuotaLearningObservation],
    ) -> AdminStoreResult<Vec<QuotaLearningEstimate>> {
        let _ = observations;
        Ok(Vec::new())
    }

    async fn list_credentials(
        &self,
        provider_kind: &gateway_core::routing::ProviderKind,
        query: CredentialListQuery,
    ) -> AdminStoreResult<CredentialPage>;

    async fn credential_details(
        &self,
        provider_kind: &gateway_core::routing::ProviderKind,
        account_id: &gateway_core::account::ProviderAccountId,
    ) -> AdminStoreResult<Option<CredentialDetails>>;

    /// 只读取所选账号的 Provider 和认证方式，缺失的 ID 不在结果中
    async fn credential_export_scopes(
        &self,
        account_ids: &[gateway_core::account::ProviderAccountId],
    ) -> AdminStoreResult<BTreeMap<String, CredentialExportScope>>;

    /// 按请求顺序读取凭据，同时复核每个账号仍属于获准的 Provider 和认证方式
    async fn load_credentials_for_export(
        &self,
        provider_kind: &gateway_core::routing::ProviderKind,
        accounts: &[(gateway_core::account::ProviderAccountId, String)],
    ) -> AdminStoreResult<Vec<ProviderExportCredentialInput>>;

    async fn commit_credential_import(
        &self,
        command: CredentialImportCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult>;

    /// Same import initialization, but atomically refuse any existing identity.
    async fn commit_new_credential_import(
        &self,
        _command: CredentialImportCommit,
        _context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "credential import",
            "create-only import unavailable",
        ))
    }

    /// Create a new workspace for the same verified principal; never overwrite one.
    async fn commit_new_workspace_credential_import(
        &self,
        _command: CredentialImportCommit,
        _context: &MutationContext,
    ) -> AdminStoreResult<CredentialImportResult> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "credential import",
            "workspace create-only import unavailable",
        ))
    }

    async fn commit_authorization(
        &self,
        command: AuthorizationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<AuthorizationCommitResult>;

    async fn authorization_receipt(
        &self,
        key: &AuthorizationReceiptKey,
    ) -> AdminStoreResult<Option<CredentialMutationResult>>;

    async fn commit_credential_rotation(
        &self,
        command: CredentialRotationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult>;

    async fn commit_relogin_workspace_switch(
        &self,
        _command: CredentialRotationCommit,
        _context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "relogin workspace",
            "workspace switching unavailable",
        ))
    }

    async fn commit_credential_refresh(
        &self,
        command: CredentialRotationCommit,
        context: &MutationContext,
    ) -> AdminStoreResult<CredentialMutationResult>;

    async fn update_account(
        &self,
        command: UpdateAccount,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult>;

    async fn recover_account(
        &self,
        account_id: &gateway_core::account::ProviderAccountId,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountUpdateResult>;

    async fn batch_update_accounts(
        &self,
        command: BatchUpdateAccounts,
        pauses: crate::model::accounts::PreparedQuotaPauses,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountsUpdateResult>;

    async fn delete_accounts(
        &self,
        command: DeleteAccounts,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;

    async fn record_credential_export(
        &self,
        account_ids: &[gateway_core::account::ProviderAccountId],
        context: &MutationContext,
    ) -> AdminStoreResult<()>;
}

/// 可丢失账号运行态的管理读端口；跨存储编排由 Admin application service 拥有。
#[async_trait]
pub trait AccountRuntimeStore: Send + Sync {
    async fn account_protections(
        &self,
        _accounts: &[(String, Revision)],
    ) -> AdminStoreResult<BTreeMap<String, gateway_core::provider_ports::AccountProtectionState>>
    {
        Ok(BTreeMap::new())
    }

    async fn due_protections(
        &self,
    ) -> AdminStoreResult<Vec<gateway_core::provider_ports::AccountProtectionState>> {
        Ok(Vec::new())
    }

    async fn finish_protection(
        &self,
        _expected: &gateway_core::provider_ports::AccountProtectionState,
        _postpone: Option<chrono::DateTime<chrono::Utc>>,
    ) -> AdminStoreResult<bool> {
        Ok(false)
    }

    async fn clear_protection(
        &self,
        _account: &str,
        _revision: Revision,
    ) -> AdminStoreResult<bool> {
        Ok(false)
    }

    async fn concurrency(
        &self,
        _account_id: &str,
        _pool: crate::model::accounts::AccountConcurrencyPool,
        _page: u32,
        _page_size: u32,
    ) -> AdminStoreResult<Option<crate::model::accounts::AccountConcurrencyPage>> {
        Ok(None)
    }

    async fn active_rate_limits(&self) -> AdminStoreResult<AccountRuntimeSnapshot>;

    async fn account_runtime(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<AccountRuntimeSnapshot>;

    /// The directory already loaded cooldown and protection state before paging.
    async fn account_in_flight(
        &self,
        account_ids: &[String],
    ) -> AdminStoreResult<Option<std::collections::BTreeMap<String, u64>>> {
        Ok(self.account_runtime(account_ids).await?.in_flight)
    }

    /// Read existing admission leases; unavailable is not zero occupancy.
    async fn client_in_flight(
        &self,
        _client_key_ids: &[String],
    ) -> AdminStoreResult<Option<std::collections::BTreeMap<String, u64>>> {
        Ok(None)
    }
}

/// 管理员密码、会话和安全审计。
#[async_trait]
pub trait AuthStore: Send + Sync {
    async fn load_password_hash(&self, admin_user_id: &str) -> AdminStoreResult<Option<String>>;

    /// 密码比较交换与审计必须在同一个事务中提交。
    async fn change_password(
        &self,
        admin_user_id: &str,
        expected_hash: &str,
        password_hash: &str,
        audit: AdminAuditEvent,
    ) -> AdminStoreResult<bool>;

    async fn consume_password_change_attempt(
        &self,
        admin_user_id: &str,
        limit: u32,
        window_seconds: u64,
    ) -> AdminStoreResult<bool>;

    async fn create_password_hash_if_absent(
        &self,
        admin_user_id: &str,
        password_hash: &str,
    ) -> AdminStoreResult<bool>;

    async fn load_admin_api_key(&self) -> AdminStoreResult<Option<AdminApiKey>>;

    async fn load_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>>;

    async fn store_session(&self, session_id: &str, session: &AdminSession)
    -> AdminStoreResult<()>;

    async fn delete_session(&self, session_id: &str) -> AdminStoreResult<Option<AdminSession>>;
    async fn compare_exchange_session(
        &self,
        session_id: &str,
        expected: &AdminSession,
        replacement: Option<&AdminSession>,
    ) -> AdminStoreResult<Option<AdminSession>>;

    async fn append_audit_event(&self, event: AdminAuditEvent) -> AdminStoreResult<()>;
}

/// Client API Key 管理写入。
#[async_trait]
pub trait ClientKeyStore: Send + Sync {
    async fn list_client_key_options(
        &self,
        query: crate::model::client_keys::ClientKeyOptionsQuery,
    ) -> AdminStoreResult<crate::model::client_keys::ClientKeyOptionsPage>;
    async fn budget_reference_accounts(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
        search: &str,
        after: &str,
    ) -> AdminStoreResult<BudgetReferenceAccountPage>;
    async fn client_key_budget_window(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
        period: ClientKeyBudgetWindowPeriod,
    ) -> AdminStoreResult<ClientKeyBudgetWindow>;
    async fn set_client_key_budget_window(
        &self,
        command: SetClientKeyBudgetWindow,
        context: &MutationContext,
    ) -> AdminStoreResult<u64>;
    async fn get_client_key(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Option<ClientKeyRecord>>;
    async fn client_key_budget(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Option<gateway_core::engine::budget::ClientBudgetStatus>>;

    async fn batch_update_client_keys(
        &self,
        command: crate::model::client_keys::BatchUpdateClientKeys,
        merge_profiles: BatchClientKeyProfileMerger,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;

    async fn reset_client_key_budget(
        &self,
        command: crate::model::client_keys::ResetClientKeyBudget,
        context: &MutationContext,
    ) -> AdminStoreResult<()>;

    async fn list_client_keys(&self, query: ClientKeyListQuery) -> AdminStoreResult<ClientKeyPage>;

    async fn reveal_client_key(
        &self,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Option<ClientKeySecret>>;

    async fn create_client_key(
        &self,
        command: NewClientKey,
        context: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)>;

    async fn update_client_key(
        &self,
        command: UpdateClientKey,
        context: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)>;

    async fn set_client_key_enabled(
        &self,
        command: SetClientKeyEnabled,
        context: &MutationContext,
    ) -> AdminStoreResult<(Revision, ClientKeyRecord)>;

    async fn delete_client_key(
        &self,
        command: DeleteClientKey,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;
}

/// Provider-neutral account group management transactions.
#[async_trait]
pub trait AccountGroupStore: Send + Sync {
    async fn active_group_alerts(&self) -> AdminStoreResult<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    async fn latest_notification_test(
        &self,
    ) -> AdminStoreResult<Option<NotificationDeliveryRecord>> {
        Ok(None)
    }

    async fn load_group_alert_policy(
        &self,
        group_id: &gateway_core::routing::AccountGroupId,
    ) -> AdminStoreResult<GroupAlertPolicy> {
        Ok(GroupAlertPolicy::defaults(group_id.clone(), Utc::now()))
    }

    async fn replace_group_alert_policy(
        &self,
        _policy: GroupAlertPolicy,
        _context: &MutationContext,
    ) -> AdminStoreResult<GroupAlertPolicy> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "group alert policy",
            "not supported",
        ))
    }

    async fn apply_group_alert_observations(
        &self,
        _observations: &[AlertObservation],
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<()> {
        Ok(())
    }

    async fn claim_notification_delivery(
        &self,
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<Option<ClaimedNotificationDelivery>> {
        Ok(None)
    }

    async fn finish_notification_delivery(
        &self,
        _delivery_id: &str,
        _delivered: bool,
        _error: Option<&str>,
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<()> {
        Ok(())
    }

    async fn cancel_notification_delivery(
        &self,
        _delivery_id: &str,
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<()> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "notification cancellation",
            "not supported",
        ))
    }

    async fn enqueue_test_notification(
        &self,
        _delivery: ClaimedNotificationDelivery,
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<String> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "notification test",
            "not supported",
        ))
    }

    async fn recent_notification_deliveries(
        &self,
        _group_id: Option<&gateway_core::routing::AccountGroupId>,
        _limit: u32,
    ) -> AdminStoreResult<Vec<NotificationDeliveryRecord>> {
        Ok(Vec::new())
    }

    async fn load_group_monitor(
        &self,
        observed_at: chrono::DateTime<chrono::Utc>,
    ) -> AdminStoreResult<crate::model::group_monitor::GroupMonitorFacts>;

    async fn save_group_monitor(
        &self,
        report: &crate::model::group_monitor::GroupMonitorReport,
        config_revision: u64,
    ) -> AdminStoreResult<()>;

    async fn read_group_monitor(
        &self,
        group_ids: &[gateway_core::routing::AccountGroupId],
    ) -> AdminStoreResult<Option<crate::model::group_monitor::GroupMonitorReport>>;

    async fn list_account_groups(
        &self,
        query: AccountGroupListQuery,
    ) -> AdminStoreResult<AccountGroupPage>;

    async fn load_account_group_members(
        &self,
        group_ids: &[gateway_core::routing::AccountGroupId],
    ) -> AdminStoreResult<Vec<AccountGroupMemberFact>>;

    async fn create_account_group(
        &self,
        command: NewAccountGroup,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation>;

    async fn update_account_group(
        &self,
        command: UpdateAccountGroup,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation>;

    async fn set_account_group_enabled(
        &self,
        command: SetAccountGroupEnabled,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation>;

    /// 仍有 API Key 引用分组时返回 Conflict
    async fn delete_account_group(
        &self,
        command: DeleteAccountGroup,
        context: &MutationContext,
    ) -> AdminStoreResult<AccountGroupMutation>;
}

/// 逐条读取的已计算费用事实；消费结束或丢弃时释放查询资源。
pub type UsageCalculatedBillingStream<'a> =
    BoxStream<'a, AdminStoreResult<UsageCalculatedBillingFact>>;

/// 用量、趋势、诊断与运维错误的只读能力。
#[async_trait]
pub trait ObservabilityStore: Send + Sync {
    async fn analytics_cache_generation(&self) -> AdminStoreResult<u64> {
        Ok(0)
    }
    fn query_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(120)
    }

    async fn usage_insights_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<crate::model::observability::UsageInsightsObservation> {
        let (overview, trend, concurrency) = futures::try_join!(
            self.usage_summary(range, filter.clone()),
            self.usage_trend(range, filter.clone()),
            self.usage_concurrency(range, filter)
        )?;
        Ok(crate::model::observability::UsageInsightsObservation {
            overview,
            trend,
            concurrency,
            costs: Vec::new(),
        })
    }

    async fn usage_metric_observation(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        metric: crate::model::observability::UsageInsightMetric,
    ) -> AdminStoreResult<crate::model::observability::UsageInsightsObservation> {
        use crate::model::observability::{UsageInsightMetric, UsageInsightsObservation};
        let (overview, trend) = futures::try_join!(
            self.usage_summary(range, filter.clone()),
            self.usage_trend(range, filter.clone()),
        )?;
        let concurrency = if metric == UsageInsightMetric::Load {
            self.usage_concurrency(range, filter).await?
        } else {
            Vec::new()
        };
        Ok(UsageInsightsObservation {
            costs: Vec::new(),
            overview,
            trend,
            concurrency,
        })
    }

    async fn diagnostic_errors(
        &self,
        target: &crate::model::diagnostics::DiagnosticTarget,
        limit: u16,
    ) -> AdminStoreResult<Vec<crate::model::observability::OpsError>> {
        let _ = (target, limit);
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "diagnostic errors",
            "diagnostic export unavailable",
        ))
    }
    async fn account_filter_options(
        &self,
        range: TimeRange,
        search: &str,
    ) -> AdminStoreResult<Vec<crate::model::observability::AccountFilterOption>> {
        let _ = (range, search);
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "observability",
            "account filter options unavailable",
        ))
    }
    /// 返回历史统计区间和指定观测时刻下的实时账号状态。
    async fn dashboard_summary(
        &self,
        range: TimeRange,
        observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<DashboardObservation>;

    /// Reuse one account snapshot for status counts and runtime capacity when supported.
    async fn dashboard_with_runtime_slots(
        &self,
        range: TimeRange,
        observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<(DashboardObservation, Option<DashboardRuntimeSlots>)> {
        futures::try_join!(
            self.dashboard_summary(range, observed_at),
            self.dashboard_runtime_slots(observed_at),
        )
    }

    /// 返回 Dashboard 可选的实时槽位事实。
    ///
    /// 该状态来自可丢失的运行时存储；无实现或运行时存储不可用时返回 `None`，不影响
    /// 持久观测数据的读取。
    async fn dashboard_runtime_slots(
        &self,
        _observed_at: DateTime<Utc>,
    ) -> AdminStoreResult<Option<DashboardRuntimeSlots>> {
        Ok(None)
    }

    async fn dashboard_trend(
        &self,
        range: TimeRange,
    ) -> AdminStoreResult<(RequestMetrics, Vec<RequestMetricPoint>)>;

    /// Calendar comparison reads counters independently of the selected trend window.
    async fn dashboard_card_metrics(
        &self,
        range: TimeRange,
    ) -> AdminStoreResult<crate::model::observability::RequestMetrics> {
        let mut result = crate::model::observability::RequestMetrics::default();
        for point in self.dashboard_trend(range).await?.1 {
            if point.bucket_start < range.start || point.bucket_start >= range.end {
                continue;
            }
            let metrics = point.metrics;
            result.request_count = result.request_count.saturating_add(metrics.request_count);
            result.input_tokens = result.input_tokens.saturating_add(metrics.input_tokens);
            result.output_tokens = result.output_tokens.saturating_add(metrics.output_tokens);
            result.cached_tokens = result.cached_tokens.saturating_add(metrics.cached_tokens);
            result.total_tokens = result.total_tokens.saturating_add(metrics.total_tokens);
        }
        Ok(result)
    }

    async fn client_key_statistics(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
        query: crate::model::observability::KeyUsageMetric,
    ) -> AdminStoreResult<crate::model::observability::KeyStatisticsOverview>;

    async fn client_key_models(
        &self,
        range: TimeRange,
        id: &gateway_core::policy::ClientApiKeyId,
    ) -> AdminStoreResult<Vec<crate::model::observability::KeyModelRow>>;

    async fn usage_trend(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<Vec<RequestMetricPoint>>;

    async fn usage_concurrency(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<Vec<crate::model::observability::UsageConcurrencyPoint>>;

    /// 流式返回可由 Provider 重新校验的已计算费用事实，不保证顺序。
    /// 查询及解码错误由流返回；调用方应逐条聚合，避免收集整个区间。
    fn usage_calculated_billing_facts(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> UsageCalculatedBillingStream<'_>;

    async fn list_usage_records(&self, query: UsageQuery) -> AdminStoreResult<UsagePage>;

    async fn usage_record_detail(&self, request_id: &str) -> AdminStoreResult<UsageDetail>;

    async fn usage_summary(
        &self,
        range: TimeRange,
        filter: UsageFilter,
    ) -> AdminStoreResult<UsageOverview>;

    async fn usage_diagnostics(
        &self,
        range: TimeRange,
        filter: UsageFilter,
        dimension: DiagnosticDimension,
        page: Option<DiagnosticPageQuery>,
    ) -> AdminStoreResult<DiagnosticObservationPage>;

    async fn list_ops_errors(&self, query: OpsErrorQuery) -> AdminStoreResult<OpsErrorPage>;
}

/// Runtime settings 与管理员 API Key 写入。
#[async_trait]
pub trait SettingsStore: Send + Sync {
    async fn load_pricing(&self) -> AdminStoreResult<crate::model::pricing::StoredPricing> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "model pricing",
            "not supported",
        ))
    }
    async fn sync_pricing(
        &self,
        changes: crate::model::pricing::PricingSyncChanges,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        let _ = (changes, context);
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "model pricing",
            "not supported",
        ))
    }
    async fn update_pricing(
        &self,
        command: crate::model::pricing::UpdatePricing,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        let _ = (command, context);
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "model pricing",
            "not supported",
        ))
    }

    async fn load_notification_channels(&self) -> AdminStoreResult<StoredNotificationChannels> {
        Ok(StoredNotificationChannels {
            smtp: crate::model::notifications::StoredSmtpChannel {
                view: crate::model::notifications::SmtpChannelView {
                    enabled: false,
                    host: String::new(),
                    port: 587,
                    security: crate::model::notifications::SmtpSecurity::StartTls,
                    username: None,
                    password_set: false,
                    from_name: None,
                    from_email: None,
                },
                password: None,
            },
            bark: crate::model::notifications::StoredBarkChannel {
                view: crate::model::notifications::BarkChannelView {
                    enabled: false,
                    server_url: "https://api.day.app".to_owned(),
                    device_key_set: false,
                    level: crate::model::notifications::BarkLevel::Active,
                    sound: None,
                    volume: 5,
                    call: false,
                },
                device_key: None,
            },
            updated_at: Utc::now(),
        })
    }

    async fn replace_notification_channels(
        &self,
        _command: ReplaceNotificationChannels,
        _context: &MutationContext,
    ) -> AdminStoreResult<NotificationChannelsView> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "notification channels",
            "not supported",
        ))
    }

    async fn load_runtime_settings(&self) -> AdminStoreResult<RuntimeSettings>;

    async fn admin_api_key_exists(&self) -> AdminStoreResult<bool>;

    async fn replace_runtime_settings(
        &self,
        command: ReplaceRuntimeSettings,
        context: &MutationContext,
    ) -> AdminStoreResult<RuntimeSettings>;

    async fn replace_admin_api_key(
        &self,
        key: AdminApiKey,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation>;

    async fn delete_admin_api_key(
        &self,
        context: &MutationContext,
    ) -> AdminStoreResult<AdminApiKeyMutation>;

    async fn load_user_agent_override(
        &self,
        _provider_kind: &ProviderKind,
    ) -> AdminStoreResult<ProviderUserAgentOverride> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "outbound user-agent",
            "user-agent settings are not supported by this store",
        ))
    }

    async fn replace_user_agent_override(
        &self,
        _provider_kind: &ProviderKind,
        _selection: ProviderUserAgentOverride,
        _context: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        Err(AdminStoreError::new(
            AdminStoreErrorKind::Unavailable,
            "outbound user-agent",
            "user-agent settings are not supported by this store",
        ))
    }
}

/// 账号目录、运行态与分组所需的 Store 能力集合。
#[derive(Clone)]
pub struct AdminAccountStorePorts {
    accounts: Arc<dyn AccountStore>,
    runtime: Arc<dyn AccountRuntimeStore>,
    groups: Arc<dyn AccountGroupStore>,
    proxies: Arc<dyn super::proxy::ProxyStore>,
}

impl AdminAccountStorePorts {
    #[must_use]
    pub fn new(
        accounts: Arc<dyn AccountStore>,
        runtime: Arc<dyn AccountRuntimeStore>,
        groups: Arc<dyn AccountGroupStore>,
        proxies: Arc<dyn super::proxy::ProxyStore>,
    ) -> Self {
        Self {
            accounts,
            runtime,
            groups,
            proxies,
        }
    }
}

/// 在线安装只读取迁移元数据，只有目标版本的迁移进程可以执行修复
#[async_trait]
pub trait MigrationStore: Send + Sync {
    async fn preflight(
        &self,
        release_sha256: &str,
        manifest: &[u8],
    ) -> AdminStoreResult<MigrationReadiness>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationReadiness {
    Ready { repairs: Vec<i64> },
    HistoryConflict { version: i64 },
    SchemaConflict { version: i64, object: String },
}

/// 管理用例所需能力的封闭集合。
///
/// 字段保持私有，每个 getter 只交出一种明确能力。该类型不提供通用拆包入口。
#[derive(Clone)]
pub struct AdminStorePorts {
    account_schedules: Option<Arc<dyn super::account_schedules::AccountScheduleStore>>,
    accounts: AdminAccountStorePorts,
    auth: Arc<dyn AuthStore>,
    client_keys: Arc<dyn ClientKeyStore>,
    queues: Arc<dyn QueueStore>,
    observability: Arc<dyn ObservabilityStore>,
    settings: Arc<dyn SettingsStore>,
    backup: BackupStorePorts,
    migrations: Arc<dyn MigrationStore>,
    egress: Option<Arc<dyn ProviderEgressStore>>,
    google_profiles: Option<Arc<dyn super::google_profiles::GoogleProfilesStore>>,
    relogin: Option<Arc<dyn super::relogin::ReloginStore>>,
    request_capture: Option<Arc<dyn super::request_capture::RequestCaptureStore>>,
    log_cleanup: Option<Arc<dyn super::log_cleanup::LogCleanupStore>>,
    reset_credits: Option<Arc<dyn super::reset_credits::ResetCreditsStore>>,
    quality_ops: Option<Arc<dyn super::quality_ops::QualityOpsStore>>,
}

impl AdminStorePorts {
    pub(crate) fn migrations(&self) -> Arc<dyn MigrationStore> {
        self.migrations.clone()
    }

    pub fn with_schedules(
        mut self,
        store: Arc<dyn super::account_schedules::AccountScheduleStore>,
    ) -> Self {
        self.account_schedules = Some(store);
        self
    }
    pub fn schedules(&self) -> Option<Arc<dyn super::account_schedules::AccountScheduleStore>> {
        self.account_schedules.clone()
    }

    #[must_use]
    pub fn with_reset_credits(
        mut self,
        store: Arc<dyn super::reset_credits::ResetCreditsStore>,
    ) -> Self {
        self.reset_credits = Some(store);
        self
    }

    #[must_use]
    pub fn reset_credits(&self) -> Option<Arc<dyn super::reset_credits::ResetCreditsStore>> {
        self.reset_credits.clone()
    }

    #[must_use]
    pub fn with_log_cleanup(mut self, store: Arc<dyn super::log_cleanup::LogCleanupStore>) -> Self {
        self.log_cleanup = Some(store);
        self
    }

    #[must_use]
    pub fn log_cleanup(&self) -> Option<Arc<dyn super::log_cleanup::LogCleanupStore>> {
        self.log_cleanup.clone()
    }

    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "独立注入各领域端口，更新预检不允许缺省"
    )]
    pub fn new(
        accounts: AdminAccountStorePorts,
        auth: Arc<dyn AuthStore>,
        client_keys: Arc<dyn ClientKeyStore>,
        queues: Arc<dyn QueueStore>,
        observability: Arc<dyn ObservabilityStore>,
        settings: Arc<dyn SettingsStore>,
        backup: BackupStorePorts,
        migrations: Arc<dyn MigrationStore>,
    ) -> Self {
        Self {
            accounts,
            auth,
            client_keys,
            queues,
            observability,
            settings,
            backup,
            migrations,
            account_schedules: None,
            egress: None,
            google_profiles: None,
            relogin: None,
            request_capture: None,
            log_cleanup: None,
            reset_credits: None,
            quality_ops: None,
        }
    }

    #[must_use]
    pub fn accounts(&self) -> Arc<dyn AccountStore> {
        self.accounts.accounts.clone()
    }

    #[must_use]
    pub fn account_runtime(&self) -> Arc<dyn AccountRuntimeStore> {
        self.accounts.runtime.clone()
    }

    #[must_use]
    pub fn account_groups(&self) -> Arc<dyn AccountGroupStore> {
        self.accounts.groups.clone()
    }

    #[must_use]
    pub fn proxies(&self) -> Arc<dyn super::proxy::ProxyStore> {
        self.accounts.proxies.clone()
    }

    #[must_use]
    pub fn auth(&self) -> Arc<dyn AuthStore> {
        self.auth.clone()
    }

    #[must_use]
    pub fn client_keys(&self) -> Arc<dyn ClientKeyStore> {
        self.client_keys.clone()
    }

    #[must_use]
    pub fn queues(&self) -> Arc<dyn QueueStore> {
        self.queues.clone()
    }

    #[must_use]
    pub fn observability(&self) -> Arc<dyn ObservabilityStore> {
        self.observability.clone()
    }

    #[must_use]
    pub fn settings(&self) -> Arc<dyn SettingsStore> {
        self.settings.clone()
    }

    #[must_use]
    pub fn backup(&self) -> BackupStorePorts {
        self.backup.clone()
    }

    #[must_use]
    pub fn with_egress(mut self, egress: Arc<dyn ProviderEgressStore>) -> Self {
        self.egress = Some(egress);
        self
    }

    #[must_use]
    pub fn egress(&self) -> Option<Arc<dyn ProviderEgressStore>> {
        self.egress.clone()
    }

    #[must_use]
    pub fn with_google_profiles(
        mut self,
        store: Arc<dyn super::google_profiles::GoogleProfilesStore>,
    ) -> Self {
        self.google_profiles = Some(store);
        self
    }

    #[must_use]
    pub fn google_profiles(&self) -> Option<Arc<dyn super::google_profiles::GoogleProfilesStore>> {
        self.google_profiles.clone()
    }

    #[must_use]
    pub fn with_relogin(mut self, store: Arc<dyn super::relogin::ReloginStore>) -> Self {
        self.relogin = Some(store);
        self
    }

    #[must_use]
    pub fn relogin(&self) -> Option<Arc<dyn super::relogin::ReloginStore>> {
        self.relogin.clone()
    }

    #[must_use]
    pub fn with_request_capture(
        mut self,
        store: Arc<dyn super::request_capture::RequestCaptureStore>,
    ) -> Self {
        self.request_capture = Some(store);
        self
    }

    #[must_use]
    pub fn request_capture(&self) -> Option<Arc<dyn super::request_capture::RequestCaptureStore>> {
        self.request_capture.clone()
    }

    #[must_use]
    pub fn with_quality_ops(mut self, store: Arc<dyn super::quality_ops::QualityOpsStore>) -> Self {
        self.quality_ops = Some(store);
        self
    }

    #[must_use]
    pub fn quality_ops(&self) -> Option<Arc<dyn super::quality_ops::QualityOpsStore>> {
        self.quality_ops.clone()
    }
}

/// Provider-confirmed cost projection; does not settle billing ledgers.
pub trait UsageBillingProjector: Send + Sync {
    fn project(
        &self,
        fact: &UsageCalculatedBillingFact,
    ) -> Result<crate::model::analytics::UsageBillingProjection, crate::AdminError>;
}

/// 按输入顺序读取已经装配的队列与租约，不参与准入和队位分配
#[async_trait]
pub trait QueueStore: Send + Sync {
    async fn accounts(
        &self,
        ids: &[gateway_core::account::ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> Vec<crate::model::observability::QueueCounts>;

    async fn keys(
        &self,
        ids: &[gateway_core::policy::ClientApiKeyId],
    ) -> Vec<crate::model::observability::QueueCounts>;
}
