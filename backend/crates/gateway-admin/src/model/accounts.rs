//! 多 Provider 账号目录与连接测试的公共事实。

use std::{
    collections::{BTreeMap, BTreeSet},
    pin::Pin,
    str::FromStr,
};

use chrono::{DateTime, Utc};
use futures::Stream;

use gateway_core::{
    engine::probe::AccountProbeErrorSource, error::GatewayErrorKind, routing::ProviderKind,
    upstream::UpstreamSendState,
};

use super::{
    AdminModelError, PageSize, Revision, account_groups::AccountGroupRef, observability::TimeRange,
};

pub use gateway_core::account::{
    AccountConcurrencyLimit, AccountErrorReason, AccountStatus, AccountStatusFacts,
    AccountStatusProjection, AccountWeight, CredentialState, QuotaAccessState, QuotaEvidence,
    QuotaState, resolve_account_status,
};

#[derive(Debug, Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountConcurrencyPool {
    #[default]
    Shared,
    Reserved,
    Quality,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountConcurrencyItem {
    pub lease_id: String,
    pub detail: Option<gateway_core::provider_ports::ProviderLeaseDetail>,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountConcurrencyPage {
    pub items: Vec<AccountConcurrencyItem>,
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
}

/// 导入时统一应用的账号调度与分组设置；缺省时保留原有导入语义。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountImportSettings {
    pub platform_icon: Option<String>,
    /// Absent preserves the binding; explicit null follows the account route.
    pub credential_proxy_id: Option<Option<String>>,
    /// Internal import exit intent; None retains ordinary document import precedence.
    pub template_proxy_mode: Option<ImportTemplateProxyMode>,
    pub purchase_cost: Option<super::account_purchase::AccountPurchaseUpdate>,
    pub clear_outbound_proxy: bool,
    pub egress_mode: Option<Option<gateway_core::provider_ports::egress::EgressMode>>,
    pub custom_name: Option<String>,
    pub enabled: bool,
    pub turn_state_injection_enabled: Option<bool>,
    pub request_proxy_source:
        Option<gateway_core::provider_ports::session_proxy::RequestProxySource>,
    /// As in batch updates: absent keeps each row, explicit null restores inheritance.
    pub concurrency_limit: Option<Option<AccountConcurrencyLimit>>,
    pub rpm_limit: Option<Option<u32>>,
    pub weight: Option<AccountWeight>,
    pub model_access: Option<gateway_core::account::AccountModelAccess>,
    pub group_ids: Vec<gateway_core::routing::AccountGroupId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportTemplateProxyMode {
    Preserve,
    Replace,
    /// The untouched deployment-default selection: do not change existing routes.
    /// New OpenAI identities without an older workspace get an `unchanged` override.
    DefaultForNew,
}

/// Local display metadata, never provider identity or credential material.
pub fn normalize_custom_name(value: Option<&str>) -> Result<Option<String>, super::AdminError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.chars().any(char::is_control) {
        return Err(super::AdminError::invalid("账号名称不能包含控制字符"));
    }
    if value.len() > 512 {
        return Err(super::AdminError::invalid(
            "账号名称不能超过 512 个 UTF-8 字节",
        ));
    }
    let value = value.trim();
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

/// 账号列表排序字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSortField {
    Name,
    Status,
    PlanType,
    Usage,
    Groups,
    LastUsedAt,
    ReloginCount,
    CreatedAt,
    ExpiresAt,
}

/// 账号列表排序方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// 一组完整的账号排序规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountSort {
    pub field: AccountSortField,
    pub direction: SortDirection,
}

/// 原始套餐查询保持精确匹配；Provider 套餐组由对应 Provider 解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPlanFilter {
    Raw(String),
    ProviderPlans {
        provider_kind: ProviderKind,
        plan_types: Vec<String>,
    },
}

impl From<String> for AccountPlanFilter {
    fn from(value: String) -> Self {
        Self::Raw(value)
    }
}

impl From<&str> for AccountPlanFilter {
    fn from(value: &str) -> Self {
        Self::Raw(value.to_owned())
    }
}

/// 账号列表的存储查询条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountListQuery {
    pub page: u32,
    pub page_size: PageSize,
    pub provider_kind: Option<ProviderKind>,
    pub group_filter: Option<AccountGroupFilter>,
    pub search: Option<String>,
    pub status: Option<AccountStatus>,
    pub plan_type: Option<AccountPlanFilter>,
    /// 按优先级排列，空列表使用默认顺序
    pub sort: Vec<AccountSort>,
}

/// Admin query service 从运行态存储取得的当前账号冷却快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountRuntimeSnapshot {
    /// 模型维度冷却独立于整账号冷却，不能据此阻断其他模型
    pub model_cooldowns:
        BTreeMap<String, Vec<gateway_core::provider_ports::ProviderScopedCooldown>>,
    pub error_protections: BTreeMap<String, gateway_core::provider_ports::AccountProtectionState>,
    pub rate_limited_until: BTreeMap<String, DateTime<Utc>>,
    /// `None` 表示实时 lease 存储不可用；`Some` 中未出现的账号当前使用量为零。
    pub in_flight: Option<BTreeMap<String, u64>>,
}

/// Safe protection reason; credentials, error bodies and Redis fence tokens are excluded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProtectionView {
    pub until: DateTime<Utc>,
    pub requires_probe: bool,
    pub rules: Vec<gateway_core::account::AccountProtectionMatch>,
}

impl From<gateway_core::provider_ports::AccountProtectionState> for AccountProtectionView {
    fn from(state: gateway_core::provider_ports::AccountProtectionState) -> Self {
        Self {
            until: state.until.into(),
            requires_probe: state.requires_probe,
            rules: state.rules,
        }
    }
}

/// Optional account membership filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountGroupFilter {
    Group(gateway_core::routing::AccountGroupId),
    Ungrouped,
}

/// Safe account/model readiness projection; never contains opaque State values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountTurnStateStatus {
    pub enabled: bool,
    pub required_models: Vec<String>,
    pub ready_models: Vec<(String, DateTime<Utc>)>,
    pub models: Vec<AccountTurnStateModelStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTurnStateModelStatus {
    pub model: String,
    pub refresh_status: String,
    pub probe_attempts: u64,
    pub probe_total_attempts: u64,
    pub probe_cooldown_until: Option<DateTime<Utc>>,
    pub probe_retry_from_upstream: Option<bool>,
    pub probe_http_status: Option<u16>,
    pub probe_error_code: Option<String>,
    pub probe_returned_length: Option<u16>,
    pub successful_probe_attempt: Option<u64>,
    pub last_probe_reason: Option<String>,
    pub active: Option<AccountTurnStateSlotStatus>,
    pub standby: Option<AccountTurnStateSlotStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTurnStateSlotStatus {
    pub chars: u16,
    pub captured_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
}

/// 账号公共存储投影；Provider 专属字段不进入此结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub credential_proxy_id: Option<String>,
    pub quota_paused: bool,
    pub quota_settings: gateway_core::account::AccountQuotaSettings,
    pub auto_use_quota_credits: bool,
    pub custom_name: Option<String>,
    pub id: String,
    pub provider_kind: ProviderKind,
    pub groups: Vec<AccountGroupRef>,
    pub name: String,
    pub email: Option<String>,
    pub upstream_user_id: Option<String>,
    pub upstream_account_id: Option<String>,
    pub plan_type: Option<String>,
    pub authentication_kind: String,
    pub credential_revision: Revision,
    pub turn_state_binding_revision: Revision,
    pub relogin_count: u64,
    pub last_relogin_at: Option<DateTime<Utc>>,
    pub has_refresh_token: bool,
    pub access_token_expires_at: Option<DateTime<Utc>>,
    pub next_refresh_at: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub turn_state_injection_enabled: bool,
    pub responses_upstream: gateway_core::account::ResponsesUpstream,
    pub excel_models: gateway_core::account::ExcelModels,
    pub excel_models_follow_global: bool,
    pub excel_cache_creation_as_input: bool,
    pub excel_ignore_encrypted_content: bool,
    pub request_proxy_source: gateway_core::provider_ports::session_proxy::RequestProxySource,
    pub excel_auto_disable_on_403: bool,
    pub excel_403_action: gateway_core::account::Excel403Action,
    pub excel_auto_disabled_at: Option<DateTime<Utc>>,
    pub excel_403_warning_at: Option<DateTime<Utc>>,
    pub quality_monitoring: Option<super::quality_ops::QualityMonitoring>,
    pub excel_mode_disabled_at: Option<DateTime<Utc>>,
    pub effective_excel_models: gateway_core::account::ExcelModels,
    pub concurrency_limit: Option<AccountConcurrencyLimit>,
    pub rpm_limit: Option<u32>,
    pub weight: AccountWeight,
    pub model_access: gateway_core::account::AccountModelAccess,
    pub outbound_proxy_id: Option<String>,
    pub outbound_proxy: Option<gateway_core::account::OutboundProxy>,
    pub outbound_proxy_enabled: bool,
    pub credential_state: CredentialState,
    pub credential_observed_at: DateTime<Utc>,
    pub quota: QuotaState,
    pub last_error_reason: Option<AccountErrorReason>,
    pub last_error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Opaque comparison value for an account selection, not an authorization token.
/// Routine credential rotation must not invalidate a workspace selection.
pub fn monitor_binding(id: &str, user: Option<&str>, workspace: Option<&str>) -> String {
    use sha2::{Digest as _, Sha256};
    let identity = serde_json::json!([id, user, workspace]);
    hex::encode(Sha256::digest(identity.to_string().as_bytes()))
}

impl AccountRecord {
    pub fn monitor_binding(&self) -> String {
        monitor_binding(
            &self.id,
            self.upstream_user_id.as_deref(),
            self.upstream_account_id.as_deref(),
        )
    }

    /// Keep saved bindings for administration; disabled proxies are direct at runtime.
    #[must_use]
    pub fn effective_outbound_proxy(&self) -> Option<&gateway_core::account::OutboundProxy> {
        self.outbound_proxy
            .as_ref()
            .filter(|_| self.outbound_proxy_enabled)
    }
}

/// 单一货币的账号成本聚合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCost {
    pub currency: String,
    pub amount: super::observability::DecimalAmount,
}

/// 单一货币的累计成本；金额范围独立于单次请求和额度窗口。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCumulativeCost {
    pub currency: String,
    pub amount: CumulativeCostAmount,
}

/// `numeric(40,10)` 的非负规范累计金额，不参与现有请求费用计算。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CumulativeCostAmount(String);

impl CumulativeCostAmount {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for CumulativeCostAmount {
    type Err = AdminModelError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let input = input.trim();
        let mut parts = input.split('.');
        let whole = parts.next().unwrap_or_default();
        let fraction = parts.next();
        let valid = !whole.is_empty()
            && whole.len() <= 30
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && parts.next().is_none()
            && fraction.is_none_or(|value| {
                !value.is_empty()
                    && value.len() <= 10
                    && value.bytes().all(|byte| byte.is_ascii_digit())
            });
        if !valid {
            return Err(AdminModelError::InvalidCumulativeCostAmount);
        }
        let whole = whole.trim_start_matches('0');
        let whole = if whole.is_empty() { "0" } else { whole };
        let fraction = fraction.unwrap_or_default().trim_end_matches('0');
        let canonical = if fraction.is_empty() {
            whole.to_owned()
        } else {
            format!("{whole}.{fraction}")
        };
        Ok(Self(canonical))
    }
}

impl std::fmt::Display for CumulativeCostAmount {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// 账号在一个模型上的历史用量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountModelUsage {
    pub model: String,
    pub request_count: u64,
    pub success_count: u64,
    pub health: super::observability::RequestHealth,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub image_input_tokens: Option<u64>,
    pub image_output_tokens: Option<u64>,
    pub image_request_count: u64,
    pub image_request_failed_count: u64,
    pub total_tokens: Option<u64>,
    pub cost_coverage: super::observability::CostCoverage,
    pub costs: Vec<AccountCost>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// 账号在一个小时窗口内的请求数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRequestBucket {
    pub bucket_start: DateTime<Utc>,
    pub request_count: u64,
    pub success_count: u64,
    pub error_count: u64,
    pub non_completion_count: u64,
}

/// 账号历史用量聚合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUsage {
    pub account_id: String,
    pub request_count: u64,
    pub success_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub image_input_tokens: Option<u64>,
    pub image_output_tokens: Option<u64>,
    pub image_request_count: u64,
    pub image_request_failed_count: u64,
    pub total_tokens: Option<u64>,
    pub cost_coverage: super::observability::CostCoverage,
    pub costs: Vec<AccountCost>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub request_buckets: Vec<AccountRequestBucket>,
    pub models: Vec<AccountModelUsage>,
}

/// 某个账号在调用方指定时间窗口内的本地用量查询。
///
/// `key` 只用于把聚合结果关联回调用方的窗口，不承载 Provider 私有语义。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUsageWindowQuery {
    /// 指定时只汇总这些上游模型的请求
    pub models: Option<BTreeSet<String>>,
    pub account_id: String,
    pub key: String,
    pub range: TimeRange,
}

/// 一个账号时间窗口用量查询的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUsageWindowResult {
    pub account_id: String,
    pub key: String,
    pub usage: AccountUsage,
}

/// 账号列表页所需的完整存储事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPage {
    pub config_revision: Revision,
    pub items: Vec<AccountPageItem>,
    pub total: u64,
    pub summary: AccountSummary,
}

/// 账号编辑只读写显式传输偏好，版本号防止旧表单覆盖刷新后的账号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountConnection {
    pub transport: AccountTransport,
    pub credential_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountTransport {
    Http,
    PreferWebsocket,
}

/// 同一状态快照下的账号事实与唯一状态投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPageItem {
    pub outbound_proxy_summary: Option<super::proxies::AccountProxySummary>,
    pub effective_egress_mode: Option<gateway_core::provider_ports::egress::EgressMode>,
    pub connection: Option<AccountConnection>,
    pub model_cooldowns: Vec<gateway_core::provider_ports::ProviderScopedCooldown>,
    pub platform_icon: Option<String>,
    pub account: AccountRecord,
    pub projection: AccountStatusProjection,
    pub in_flight: Option<u64>,
}

/// 统一账号目录的全局状态计数，不受当前筛选和分页影响。
///
/// 管理页五态互斥；暂停账号只计入 disabled，不再计入正常或异常状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountSummary {
    pub quota_paused: u64,
    pub total: u64,
    pub normal: u64,
    /// Codex OAuth accounts without an unrecovered definitive quality failure.
    /// Independent of the mutually exclusive scheduling status counts.
    pub codex_quality_normal: u64,
    pub quota_exhausted: u64,
    pub rate_limited: u64,
    pub disabled: u64,
    pub error: u64,
}

/// 账号可编辑事实的一次性替换命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAccount {
    pub connection: Option<AccountConnection>,
    pub platform_icon: Option<String>,
    /// Absent preserves the binding; explicit null follows the account route.
    pub credential_proxy_id: Option<Option<String>>,
    pub purchase_cost: Option<super::account_purchase::AccountPurchaseUpdate>,
    pub egress_mode: Option<Option<gateway_core::provider_ports::egress::EgressMode>>,
    pub custom_name: Option<Option<String>>,
    pub account_id: String,
    pub enabled: bool,
    pub turn_state_injection_enabled: Option<bool>,
    pub request_proxy_source:
        Option<gateway_core::provider_ports::session_proxy::RequestProxySource>,
    pub concurrency_limit: Option<AccountConcurrencyLimit>,
    pub rpm_limit: Option<Option<u32>>,
    pub weight: AccountWeight,
    pub model_access: Option<gateway_core::account::AccountModelAccess>,
    pub group_ids: Vec<gateway_core::routing::AccountGroupId>,
    pub outbound_proxy: Option<super::proxies::AccountProxySelection>,
}

/// 账号更新结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUpdateResult {
    pub config_revision: Revision,
    pub account_id: gateway_core::account::ProviderAccountId,
}

/// 一批账号可编辑事实的一次性替换命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateAccounts {
    pub platform_icon: Option<String>,
    /// Absent preserves the binding; explicit null follows the account route.
    pub credential_proxy_id: Option<Option<String>>,
    pub quota_settings: Option<gateway_core::account::AccountQuotaSettings>,
    pub auto_use_quota_credits: Option<bool>,
    pub purchase_cost: Option<super::account_purchase::AccountPurchaseUpdate>,
    pub egress_mode: Option<Option<gateway_core::provider_ports::egress::EgressMode>>,
    pub custom_name: Option<Option<String>>,
    pub account_ids: Vec<String>,
    pub enabled: Option<bool>,
    pub turn_state_injection_enabled: Option<bool>,
    pub request_proxy_source:
        Option<gateway_core::provider_ports::session_proxy::RequestProxySource>,
    pub concurrency_limit: Option<Option<AccountConcurrencyLimit>>,
    pub rpm_limit: Option<Option<u32>>,
    pub weight: Option<AccountWeight>,
    pub model_access: Option<gateway_core::account::AccountModelAccess>,
    pub group_ids: Option<Vec<gateway_core::routing::AccountGroupId>>,
    pub outbound_proxy: Option<super::proxies::AccountProxySelection>,
}

/// 批量账号更新结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountsUpdateResult {
    pub config_revision: Revision,
    pub account_ids: Vec<gateway_core::account::ProviderAccountId>,
}

/// 账号连接测试所使用的接口语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionTestEndpoint {
    Responses,
    Completions,
}

impl ConnectionTestEndpoint {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Responses => "responses",
            Self::Completions => "completions",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Responses => "Responses",
            Self::Completions => "Completions",
        }
    }
}

/// 账号连接测试命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountConnectionTest {
    pub account_id: gateway_core::account::ProviderAccountId,
    pub upstream_model: gateway_core::routing::UpstreamModelId,
    pub endpoint: ConnectionTestEndpoint,
    pub input_text: String,
    pub stream: bool,
}

/// 账号批量删除命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteAccounts {
    pub delete_relogin: bool,
    pub account_ids: Vec<String>,
}

/// 账号连接测试的语义事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountConnectionTestEvent {
    Started {
        model: String,
        endpoint: ConnectionTestEndpoint,
    },
    Request {
        model: String,
        input_text: String,
        endpoint: ConnectionTestEndpoint,
        stream: bool,
        store: bool,
    },
    Content {
        text: String,
    },
    Completed {},
    Failed {
        source: AccountProbeErrorSource,
        gateway_error_code: GatewayErrorKind,
        proxy_hint: Option<gateway_core::error::ProxyConnectionHint>,
        send_state: Option<UpstreamSendState>,
        message: String,
        provider_error_code: Option<String>,
        provider_error_type: Option<String>,
        upstream_status: Option<u16>,
        upstream_content_type: Option<String>,
        upstream_body: Option<String>,
    },
}

/// 每次连接测试独占的有限事件流。
pub type AccountConnectionTestEventStream =
    Pin<Box<dyn Stream<Item = AccountConnectionTestEvent> + Send + 'static>>;
/// Manual acquisition only advances scheduling; it does not return opaque State.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStateProbeOutcome {
    Queued,
    AlreadyRunning,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProviderAccountCapabilities {
    pub credential_refresh: bool,
    pub reauthorize: bool,
    pub credential_export: bool,
    pub model_catalog_download: bool,
    pub quota_settings_supported: bool,
    pub quota_credits: bool,
    pub quota: bool,
    pub quota_refresh: bool,
    pub quota_forecast: bool,
    pub devices: bool,
    pub profile: bool,
    pub subscription: bool,
    pub avatar: bool,
    pub reset_credits: bool,
    pub consume_reset_credit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedQuotaPause {
    pub settings: gateway_core::account::AccountQuotaSettings,
    pub previous_settings: gateway_core::account::AccountQuotaSettings,
    pub observed_at: Option<DateTime<Utc>>,
    pub access_observed_at: Option<DateTime<Utc>>,
    pub revision: Revision,
    pub paused: bool,
}
pub type PreparedQuotaPauses = std::collections::BTreeMap<String, PreparedQuotaPause>;
