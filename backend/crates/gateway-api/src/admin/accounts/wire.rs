//! 账号管理请求、响应与查询 wire contract。

use super::*;
use gateway_core::time::DeploymentTimeZone;

#[derive(Debug, Clone)]
pub struct AccountProxyUpdate(pub Option<gateway_core::account::OutboundProxy>);

impl<'de> Deserialize<'de> for AccountProxyUpdate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.is_empty() {
            return Ok(Self(None));
        }
        gateway_core::account::OutboundProxy::parse(&value)
            .map(|proxy| Self(Some(proxy)))
            .map_err(serde::de::Error::custom)
    }
}

pub(super) fn proxy_selection(
    id: Option<String>,
) -> Result<Option<gateway_admin::model::proxies::AccountProxySelection>, WireValidationError> {
    use gateway_admin::model::proxies::AccountProxySelection;
    let Some(id) = id else { return Ok(None) };
    if id.is_empty() {
        return Ok(Some(AccountProxySelection::Direct));
    }
    if id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(WireValidationError::new("outboundProxyId"));
    }
    Ok(Some(AccountProxySelection::Saved(id)))
}

/// 账号列表查询参数。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListQuery {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub provider: Option<String>,
    pub group_id: Option<String>,
    pub search: Option<String>,
    pub status: Option<String>,
    pub plan_type: Option<String>,
    pub sort_by: Option<String>,
    pub sort_direction: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ApplyAccountTemplateRequest {
    pub account_ids: Vec<String>,
    pub template: gateway_admin::model::relogin_templates::ReloginTemplateSelection,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchUpdateAccountsRequest {
    pub platform_icon: Option<String>,
    // Older editors can send these alongside ordinary settings in the same patch.
    // None of them count as an update or enter the command.
    #[serde(rename = "responsesUpstream")]
    _retired_route: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelModels")]
    _retired_models: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelModelsFollowGlobal")]
    _retired_follow_global: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelCacheCreationAsInput")]
    _retired_cache_creation: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelIgnoreEncryptedContent")]
    _retired_encrypted: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelAutoDisableOn403")]
    _retired_auto_disable: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excel403Action")]
    _retired_action: Option<serde::de::IgnoredAny>,
    #[serde(rename = "excelRecovery")]
    _retired_recovery: Option<serde::de::IgnoredAny>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub credential_proxy_id: Option<Option<String>>,
    pub quota_settings: Option<gateway_core::account::AccountQuotaSettings>,
    pub auto_use_quota_credits: Option<bool>,
    pub purchase_cost: Option<gateway_admin::model::account_purchase::AccountPurchaseUpdate>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub egress_mode: Option<Option<gateway_core::provider_ports::egress::EgressMode>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub custom_name: Option<Option<String>>,
    pub outbound_proxy_id: Option<String>,
    pub account_ids: Vec<String>,
    pub enabled: Option<bool>,
    pub turn_state_injection_enabled: Option<bool>,
    pub request_proxy_source:
        Option<gateway_core::provider_ports::session_proxy::RequestProxySource>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub concurrency_limit: Option<Option<u64>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    pub rpm_limit: Option<Option<u32>>,
    pub weight: Option<u64>,
    pub model_access: Option<gateway_core::account::AccountModelAccess>,
    pub group_ids: Option<Vec<String>>,
}

pub(super) fn deserialize_optional_nullable<'de, D, T>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BatchUpdatedAccountsData {
    account_ids: Vec<String>,
    config_revision: u64,
}

impl From<AccountsUpdateResult> for BatchUpdatedAccountsData {
    fn from(result: AccountsUpdateResult) -> Self {
        Self {
            account_ids: result
                .account_ids
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
            config_revision: result.config_revision.get(),
        }
    }
}

impl BatchUpdateAccountsRequest {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        if let Some(cost) = &self.purchase_cost {
            cost.validate()
                .map_err(|_| WireValidationError::new("purchaseCost"))?;
        }
        if let Some(value) = &self.custom_name {
            super::credentials::parse_custom_name(value.as_deref())?;
        }
        if self.account_ids.is_empty()
            || self.account_ids.len() > MAX_ACCOUNT_GROUP_BATCH
            || self
                .account_ids
                .iter()
                .any(|id| require_account_id(id, "accountIds").is_err())
            || self.account_ids.iter().collect::<BTreeSet<_>>().len() != self.account_ids.len()
        {
            return Err(WireValidationError::new("accountIds"));
        }
        if let Some(group_ids) = &self.group_ids {
            validate_wire_group_ids(group_ids)?;
        }
        if let Some(concurrency_limit) = self.concurrency_limit {
            parse_concurrency_limit(concurrency_limit)?;
        }
        if let Some(weight) = self.weight {
            parse_account_weight(weight)?;
        }
        proxy_selection(self.outbound_proxy_id.clone())?;
        if self.platform_icon.is_none()
            && self.quota_settings.is_none()
            && self.auto_use_quota_credits.is_none()
            && self.purchase_cost.is_none()
            && self.custom_name.is_none()
            && self.egress_mode.is_none()
            && self.enabled.is_none()
            && self.turn_state_injection_enabled.is_none()
            && self.request_proxy_source.is_none()
            && self.concurrency_limit.is_none()
            && self.rpm_limit.is_none()
            && self.weight.is_none()
            && self.model_access.is_none()
            && self.group_ids.is_none()
            && self.outbound_proxy_id.is_none()
            && self.credential_proxy_id.is_none()
        {
            return Err(WireValidationError::new("fields"));
        }
        Ok(())
    }

    pub(super) fn into_command(self) -> Result<BatchUpdateAccounts, WireValidationError> {
        self.validate()?;
        Ok(BatchUpdateAccounts {
            platform_icon: self.platform_icon,
            credential_proxy_id: self.credential_proxy_id,
            quota_settings: self.quota_settings,
            auto_use_quota_credits: self.auto_use_quota_credits,
            purchase_cost: self.purchase_cost,
            egress_mode: self.egress_mode,
            custom_name: self
                .custom_name
                .map(|value| super::credentials::parse_custom_name(value.as_deref()))
                .transpose()?,
            outbound_proxy: proxy_selection(self.outbound_proxy_id)?,
            account_ids: self.account_ids,
            enabled: self.enabled,
            turn_state_injection_enabled: self.turn_state_injection_enabled,
            request_proxy_source: self.request_proxy_source,
            concurrency_limit: self
                .concurrency_limit
                .map(parse_concurrency_limit)
                .transpose()?,
            rpm_limit: self.rpm_limit,
            weight: self.weight.map(parse_account_weight).transpose()?,
            model_access: self.model_access,
            group_ids: self
                .group_ids
                .map(|group_ids| validate_wire_group_ids(&group_ids))
                .transpose()?,
        })
    }
}

impl ListQuery {
    /// 解析并校验全部 wire 字段，生成 Admin 查询命令。
    pub fn validate(self) -> Result<AccountListQuery, WireValidationError> {
        let page = self.page.unwrap_or(1);
        if page == 0 {
            return Err(WireValidationError::new("page"));
        }
        let page_size = self.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if page_size == 0 || page_size > MAX_PAGE_SIZE {
            return Err(WireValidationError::new("pageSize"));
        }
        let provider_kind = parse_provider(self.provider.as_deref().unwrap_or("all"))?;
        let group_filter = match self.group_id.as_deref().map(str::trim) {
            None | Some("") => None,
            Some("ungrouped") => Some(AccountGroupFilter::Ungrouped),
            Some(value) => Some(AccountGroupFilter::Group(
                AccountGroupId::new(value.to_owned())
                    .map_err(|_| WireValidationError::new("groupId"))?,
            )),
        };
        let search = self
            .search
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if search.as_deref().is_some_and(|value| {
            value.len() > MAX_SEARCH_BYTES || value.chars().any(char::is_control)
        }) {
            return Err(WireValidationError::new("search"));
        }
        let status = match self.status.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(value) => Some(
                DomainAccountStatus::parse(&value.to_ascii_lowercase())
                    .ok_or_else(|| WireValidationError::new("status"))?,
            ),
        };
        let plan_type = self
            .plan_type
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if plan_type.as_deref().is_some_and(|value| {
            value.len() > MAX_SEARCH_BYTES || value.chars().any(char::is_control)
        }) {
            return Err(WireValidationError::new("planType"));
        }
        let sort = parse_sort(self.sort_by.as_deref(), self.sort_direction.as_deref())?;
        Ok(AccountListQuery {
            page,
            page_size: PageSize::new(
                u16::try_from(page_size).map_err(|_| WireValidationError::new("pageSize"))?,
            )
            .map_err(|_| WireValidationError::new("pageSize"))?,
            provider_kind,
            group_filter,
            search,
            status,
            plan_type: plan_type.map(Into::into),
            sort,
        })
    }
}

fn parse_provider(value: &str) -> Result<Option<ProviderKind>, WireValidationError> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("all") {
        return Ok(None);
    }
    ProviderKind::new(value.to_owned())
        .map(Some)
        .map_err(|_| WireValidationError::new("provider"))
}

fn parse_sort(
    fields: Option<&str>,
    directions: Option<&str>,
) -> Result<Vec<AccountSort>, WireValidationError> {
    let (fields, directions) = match (fields, directions) {
        (None, None) => return Ok(Vec::new()),
        (Some(fields), Some(directions)) => (fields, directions),
        _ => return Err(WireValidationError::new("sort")),
    };
    let mut sort = Vec::<AccountSort>::new();
    let mut directions = directions.split(',');
    for field in fields.split(',') {
        let field = parse_sort_field(field).ok_or_else(|| WireValidationError::new("sortBy"))?;
        if sort.iter().any(|rule| rule.field == field) {
            return Err(WireValidationError::new("sortBy"));
        }
        let direction = directions
            .next()
            .ok_or_else(|| WireValidationError::new("sort"))?;
        let direction = parse_sort_direction(direction)
            .ok_or_else(|| WireValidationError::new("sortDirection"))?;
        sort.push(AccountSort { field, direction });
    }
    if directions.next().is_some() {
        return Err(WireValidationError::new("sort"));
    }
    Ok(sort)
}

fn parse_sort_field(value: &str) -> Option<AccountSortField> {
    match value.trim() {
        "name" => Some(AccountSortField::Name),
        "status" => Some(AccountSortField::Status),
        "planType" => Some(AccountSortField::PlanType),
        "usage" => Some(AccountSortField::Usage),
        "groups" => Some(AccountSortField::Groups),
        "lastUsedAt" => Some(AccountSortField::LastUsedAt),
        "reloginCount" => Some(AccountSortField::ReloginCount),
        "addedAt" | "createdAt" => Some(AccountSortField::CreatedAt),
        "expiresAt" => Some(AccountSortField::ExpiresAt),
        _ => None,
    }
}

fn parse_sort_direction(value: &str) -> Option<SortDirection> {
    match value.trim().to_ascii_lowercase().as_str() {
        "asc" => Some(SortDirection::Asc),
        "desc" => Some(SortDirection::Desc),
        _ => None,
    }
}

/// 账号列表响应数据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPageData {
    pub items: Vec<AccountView>,
    pub page: PageMeta,
    pub summary: AccountSummaryView,
}

/// 账号概览计数。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummaryView {
    pub total: u64,
    pub normal: u64,
    pub codex_quality_normal: u64,
    pub quota_paused: u64,
    pub quota_exhausted: u64,
    pub rate_limited: u64,
    pub disabled: u64,
    pub error: u64,
}

/// 一条安全账号视图。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<gateway_admin::model::accounts::AccountConnection>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub daybreak: Vec<gateway_protocol::request::Daybreak>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_duty: Option<gateway_core::account::duty::ScheduleDuty>,
    pub platform_icon: Option<String>,
    pub capabilities: AccountCapabilitiesView,
    pub credential_proxy_id: Option<String>,
    pub quota_settings: gateway_core::account::AccountQuotaSettings,
    pub quota_settings_supported: bool,
    pub auto_use_quota_credits: bool,
    pub error_protection: Option<gateway_admin::model::accounts::AccountProtectionView>,
    pub custom_name: Option<String>,
    pub outbound_proxy_id: Option<String>,
    pub outbound_proxy_endpoint: Option<String>,
    pub outbound_proxy_summary: Option<gateway_admin::model::proxies::AccountProxySummary>,
    pub effective_egress_mode: Option<gateway_core::provider_ports::egress::EgressMode>,
    pub id: String,
    pub name: String,
    pub provider: String,
    pub groups: Vec<AccountGroupRefView>,
    pub resource_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_binding: Option<String>,
    pub email: Option<String>,
    pub account_id: Option<String>,
    pub user_id: Option<String>,
    pub label: Option<String>,
    pub plan_type: Option<String>,
    /// 后端生成的套餐展示名称；缺失套餐时为“未知套餐”。
    pub plan_type_display: String,
    pub authentication_kind: String,
    pub has_refresh_token: bool,
    pub relogin_count: u64,
    pub last_relogin_at: Option<String>,
    pub status: String,
    /// `status == "error"` 时的具体原因；其余状态为 `null`。
    pub error_reason: Option<String>,
    /// 最近一次失败的上游错误描述；仅错误状态存在。
    pub error_message: Option<String>,
    pub enabled: bool,
    pub turn_state_injection_enabled: bool,
    pub request_proxy_source: gateway_core::provider_ports::session_proxy::RequestProxySource,
    pub quality_monitoring: Option<gateway_admin::model::quality_ops::QualityMonitoring>,
    pub turn_state: Option<AccountTurnStateView>,
    pub in_flight: Option<u64>,
    pub health_timeline: Vec<AccountHealthBucketView>,
    pub concurrency_limit: Option<u32>,
    pub rpm_limit: Option<u32>,
    pub effective_concurrency_limit: u32,
    pub weight: u16,
    pub model_access: gateway_core::account::AccountModelAccess,
    pub access_token_expires_at: Option<String>,
    pub access_token_expires_at_display: Option<String>,
    pub refresh_token_expires_at: Option<String>,
    pub next_refresh_at: Option<String>,
    pub added_at: String,
    pub added_at_display: String,
    pub updated_at: String,
    pub updated_at_display: String,
    pub quota: AccountQuotaView,
    pub usage: AccountUsageView,
    pub cumulative_costs: Vec<CurrencyCostView>,
    pub purchase_cost: Option<gateway_admin::model::account_purchase::AccountPurchaseView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTurnStateView {
    pub enabled: bool,
    pub required_models: Vec<String>,
    pub ready_models: Vec<AccountTurnStateModelView>,
    pub models: Vec<AccountTurnStateModelStatusView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTurnStateModelView {
    pub model: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTurnStateModelStatusView {
    pub model: String,
    pub refresh_status: String,
    pub probe_attempts: u64,
    pub probe_total_attempts: u64,
    pub probe_cooldown_until: Option<String>,
    pub probe_retry_from_upstream: Option<bool>,
    pub probe_http_status: Option<u16>,
    pub probe_error_code: Option<String>,
    pub probe_returned_length: Option<u16>,
    pub successful_probe_attempt: Option<u64>,
    pub last_probe_reason: Option<String>,
    pub active: Option<AccountTurnStateSlotView>,
    pub standby: Option<AccountTurnStateSlotView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTurnStateSlotView {
    pub chars: u16,
    pub captured_at: Option<String>,
    pub expires_at: String,
}

/// Capacity estimates are display-only, not account balances or billing facts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaForecastData {
    pub account_id: String,
    pub generated_at: String,
    pub forecasts: Vec<AccountQuotaForecastView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaForecastView {
    pub period: &'static str,
    pub target_days: f64,
    pub extrapolated: bool,
    pub source: Option<QuotaForecastSourceView>,
    pub unavailable_reason: Option<&'static str>,
    pub low_sample: bool,
    pub incomplete_cost: bool,
    pub incomplete_tokens: bool,
    pub estimated_tokens: Option<u64>,
    pub estimated_tokens_display: String,
    pub estimated_usd: Option<f64>,
    pub estimated_usd_display: String,
    pub remaining_tokens: Option<u64>,
    pub remaining_tokens_display: String,
    pub remaining_usd: Option<f64>,
    pub remaining_usd_display: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaForecastSourceView {
    pub label: String,
    pub used_percent: Option<f64>,
    pub used_percent_display: String,
    pub observed_at: Option<String>,
    pub observed_at_display: String,
    pub reset_at: String,
    pub tokens_display: String,
    pub usd_display: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountHealthBucketView {
    pub key: String,
    pub start_at: String,
    pub request_count: u64,
    pub success_count: u64,
    pub error_count: u64,
    pub in_flight_count: u64,
    pub non_completion_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountGroupRefView {
    pub id: String,
    pub name: String,
    pub color: String,
    pub enabled: bool,
}

/// Provider quota 安全视图。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaView {
    pub model_rate_limits: Vec<AccountModelRateLimitView>,
    pub paused_windows: Vec<String>,
    pub refreshed_at_display: String,
    pub refreshed_at_relative: Option<crate::time::RelativeTimeView>,
    pub limit_reached: bool,
    /// 429 临时限流（Redis 冷却）到期时间展示；非限流中为 `null`。
    pub rate_limited_until: Option<String>,
    pub windows: Vec<AccountQuotaWindowView>,
    pub credits: Option<AccountQuotaCreditsView>,
    pub overdraft: Option<CodexQuotaOverdraftView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexQuotaOverdraftView {
    pub status: String,
    pub quota_window: String,
    pub probe_model: String,
    pub attempts: u32,
    pub attempt_limit: u32,
    pub reason_code: Option<String>,
    pub tested_at: Option<String>,
    pub retry_at: Option<String>,
    pub recover_at: Option<String>,
    pub windows: Vec<CodexQuotaOverdraftWindowView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexQuotaOverdraftWindowView {
    pub window_key: String,
    pub active: bool,
    pub started_at: Option<String>,
    pub recover_at: Option<String>,
    pub stats: Option<CodexQuotaOverdraftStatsView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexQuotaOverdraftStatsView {
    pub requests: u64,
    pub requests_display: String,
    pub tokens: u64,
    pub tokens_display: String,
    pub cost_usd: String,
    pub cost_usd_display: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaCreditsView {
    pub has_credits: bool,
    pub unlimited: bool,
    pub balance: Option<String>,
}

/// 一个 quota 时间窗口。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaWindowView {
    pub account_wide: bool,
    pub key: String,
    pub group: String,
    pub limit_id: Option<String>,
    pub limit_name: Option<String>,
    pub role: Option<String>,
    pub window_seconds: Option<u64>,
    pub label_display: String,
    pub window_label_display: String,
    pub used_percent: Option<f64>,
    pub used_percent_display: String,
    pub limit_reached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_usage: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_denied_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_denied_until_display: Option<String>,
    pub reset_at: Option<DateTime<Utc>>,
    pub reset_at_display: String,
}

/// 账号观测用量。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsageView {
    pub window_kind: &'static str,
    pub window_label_display: String,
    pub quota_window: Option<AccountUsageQuotaWindowView>,
    pub request_count: Option<u64>,
    pub request_count_display: String,
    pub input_tokens: Option<u64>,
    pub input_tokens_display: String,
    pub output_tokens: Option<u64>,
    pub output_tokens_display: String,
    pub cached_tokens: Option<u64>,
    pub cached_tokens_display: String,
    pub reasoning_tokens: Option<u64>,
    pub reasoning_tokens_display: String,
    pub image_input_tokens: Option<u64>,
    pub image_input_tokens_display: String,
    pub image_output_tokens: Option<u64>,
    pub image_output_tokens_display: String,
    pub image_request_count: Option<u64>,
    pub image_request_count_display: String,
    pub image_request_failed_count: Option<u64>,
    pub image_request_failed_count_display: String,
    pub total_tokens: Option<u64>,
    pub total_tokens_display: String,
    pub created_tokens: Option<u64>,
    pub created_tokens_display: String,
    pub read_tokens: Option<u64>,
    pub read_tokens_display: String,
    pub last_used_at: Option<String>,
    pub last_used_at_display: String,
    pub cost_estimate_status: String,
    pub known_cost_count: Option<u64>,
    pub partial_cost_count: Option<u64>,
    pub unknown_cost_count: Option<u64>,
    pub costs: Vec<CurrencyCostView>,
    pub models: Vec<ModelUsageView>,
}

/// 与账号本轮消费配对的额度窗口，不是历史预测。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsageQuotaWindowView {
    pub key: String,
    pub period: &'static str,
    pub used_percent: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub estimated_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
}

/// 凭据在单个上游模型上的观测用量。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageView {
    pub model: String,
    pub request_count: u64,
    pub request_count_display: String,
    pub success_rate: Option<f64>,
    pub success_rate_display: String,
    pub input_tokens: Option<u64>,
    pub input_tokens_display: String,
    pub output_tokens: Option<u64>,
    pub output_tokens_display: String,
    pub cached_tokens: Option<u64>,
    pub cached_tokens_display: String,
    pub image_input_tokens: Option<u64>,
    pub image_input_tokens_display: String,
    pub image_output_tokens: Option<u64>,
    pub image_output_tokens_display: String,
    pub image_request_count: u64,
    pub image_request_count_display: String,
    pub image_request_failed_count: u64,
    pub image_request_failed_count_display: String,
    pub total_tokens: Option<u64>,
    pub total_tokens_display: String,
    pub billing_amount_usd: Option<String>,
    pub billing_amount_usd_display: String,
    pub cost_estimate_status: String,
    pub known_cost_count: u64,
    pub partial_cost_count: u64,
    pub unknown_cost_count: u64,
    pub costs: Vec<CurrencyCostView>,
    pub last_used_at: Option<String>,
    pub last_used_at_display: String,
}

/// 单一货币的可查询成本。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyCostView {
    pub currency: String,
    pub estimated_amount: String,
    pub estimated_amount_display: String,
}

/// 账号详情类 GET 的固定 ID query。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountIdQuery {
    pub account_id: String,
}

impl AccountIdQuery {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")
    }

    pub(super) fn into_id(self) -> Result<ProviderAccountId, WireValidationError> {
        self.validate()?;
        ProviderAccountId::new(self.account_id).map_err(|_| WireValidationError::new("accountId"))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AccountSubscriptionQuery {
    pub account_id: String,
    pub expected_proxy_id: Option<String>,
}

/// 头像 GET 的固定 query；`version` 只参与浏览器缓存键，不进入上游请求。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountProfileAvatarQuery {
    pub account_id: String,
    pub version: Option<String>,
}

impl AccountProfileAvatarQuery {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")?;
        if self.version.as_deref().is_some_and(|version| {
            version.is_empty()
                || version.len() > MAX_AVATAR_VERSION_BYTES
                || !version.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }) {
            return Err(WireValidationError::new("version"));
        }
        Ok(())
    }

    pub(super) fn into_id(self) -> Result<ProviderAccountId, WireValidationError> {
        self.validate()?;
        ProviderAccountId::new(self.account_id).map_err(|_| WireValidationError::new("accountId"))
    }
}

/// 敏感导出的固定 query；IDs 使用逗号分隔，禁止隐式导出全部账号。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountExportQuery {
    pub account_ids: String,
    pub confirm: String,
}

impl AccountExportQuery {
    pub fn into_ids(self) -> Result<Vec<ProviderAccountId>, WireValidationError> {
        if self.confirm != "export_sensitive_accounts" {
            return Err(WireValidationError::new("confirm"));
        }
        let ids = self
            .account_ids
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if ids.is_empty()
            || ids.len() > 200
            || ids
                .iter()
                .any(|id| require_account_id(id, "accountIds").is_err())
        {
            return Err(WireValidationError::new("accountIds"));
        }
        let unique = ids.iter().collect::<BTreeSet<_>>();
        if unique.len() != ids.len() {
            return Err(WireValidationError::new("accountIds"));
        }
        ids.into_iter()
            .map(|id| {
                ProviderAccountId::new(id).map_err(|_| WireValidationError::new("accountIds"))
            })
            .collect()
    }
}

/// 账号运行期动作。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountActionRequest {
    pub account_id: String,
}

impl AccountActionRequest {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")
    }

    pub(super) fn into_id(self) -> Result<ProviderAccountId, WireValidationError> {
        self.validate()?;
        ProviderAccountId::new(self.account_id).map_err(|_| WireValidationError::new("accountId"))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountTurnStateProbeRequest {
    pub account_id: String,
    pub model_id: String,
}

impl AccountTurnStateProbeRequest {
    pub(super) fn into_target(
        self,
    ) -> Result<(ProviderAccountId, UpstreamModelId), WireValidationError> {
        require_account_id(&self.account_id, "accountId")?;
        if self.model_id.trim().is_empty()
            || self.model_id.len() > MAX_ID_BYTES
            || self.model_id.chars().any(char::is_control)
        {
            return Err(WireValidationError::new("modelId"));
        }
        Ok((
            ProviderAccountId::new(self.account_id)
                .map_err(|_| WireValidationError::new("accountId"))?,
            UpstreamModelId::new(self.model_id).map_err(|_| WireValidationError::new("modelId"))?,
        ))
    }
}

#[derive(Debug, Serialize)]
pub struct AccountTurnStateProbeData {
    pub status: &'static str,
}

/// 主动额度重置卡消费请求。幂等键由 UI 生成并在不确定重试时复用，与官方一致。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountResetCreditConsumeRequest {
    pub account_id: String,
    #[serde(default)]
    pub credit_id: Option<String>,
    pub redeem_request_id: String,
}

impl AccountResetCreditConsumeRequest {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")?;
        if self.credit_id.as_deref().is_some_and(|value| {
            let value = value.trim();
            value.is_empty() || value.len() > 512 || value.chars().any(char::is_control)
        }) {
            return Err(WireValidationError::new("creditId"));
        }
        let value = self.redeem_request_id.trim();
        let redeem_request_id =
            Uuid::parse_str(value).map_err(|_| WireValidationError::new("redeemRequestId"))?;
        if redeem_request_id.get_version() != Some(Version::Random)
            || redeem_request_id.hyphenated().to_string() != value
        {
            return Err(WireValidationError::new("redeemRequestId"));
        }
        Ok(())
    }

    pub(super) fn into_command(self) -> Result<ConsumeProviderResetCredit, WireValidationError> {
        self.validate()?;
        Ok(ConsumeProviderResetCredit {
            account_id: ProviderAccountId::new(self.account_id)
                .map_err(|_| WireValidationError::new("accountId"))?,
            credit_id: self.credit_id.map(|value| value.trim().to_owned()),
            redeem_request_id: Uuid::parse_str(&self.redeem_request_id)
                .map_err(|_| WireValidationError::new("redeemRequestId"))?,
        })
    }
}

/// 手工 OAuth 刷新会变更持久 credential。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountRefreshRequest {
    pub account_id: String,
}

impl AccountRefreshRequest {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")
    }

    pub(super) fn into_command(self) -> Result<ProviderAccountId, WireValidationError> {
        self.validate()?;
        ProviderAccountId::new(self.account_id).map_err(|_| WireValidationError::new("accountId"))
    }
}

/// 连接测试 query；测试仍经唯一 Core/Provider 模型请求路径执行。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountTestQuery {
    pub account_id: String,
    pub model_id: String,
    #[serde(default = "default_connection_test_interface")]
    pub interface: String,
    #[serde(default = "default_connection_test_stream")]
    pub stream: bool,
    #[serde(default = "default_connection_test_prompt")]
    pub prompt: String,
}

impl AccountTestQuery {
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_account_id(&self.account_id, "accountId")?;
        if self.model_id.trim().is_empty()
            || self.model_id.len() > MAX_ID_BYTES
            || self.model_id.chars().any(char::is_control)
        {
            return Err(WireValidationError::new("modelId"));
        }
        if !matches!(self.interface.as_str(), "responses" | "completions") {
            return Err(WireValidationError::new("interface"));
        }
        if self.prompt.trim().is_empty()
            || self.prompt.len() > MAX_CONNECTION_TEST_PROMPT_BYTES
            || self
                .prompt
                .chars()
                .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
        {
            return Err(WireValidationError::new("prompt"));
        }
        Ok(())
    }

    pub(super) fn into_command(
        self,
    ) -> Result<gateway_admin::model::accounts::AccountConnectionTest, WireValidationError> {
        self.validate()?;
        let endpoint = match self.interface.as_str() {
            "responses" => gateway_admin::model::accounts::ConnectionTestEndpoint::Responses,
            "completions" => gateway_admin::model::accounts::ConnectionTestEndpoint::Completions,
            _ => return Err(WireValidationError::new("interface")),
        };
        Ok(gateway_admin::model::accounts::AccountConnectionTest {
            account_id: ProviderAccountId::new(self.account_id)
                .map_err(|_| WireValidationError::new("accountId"))?,
            upstream_model: UpstreamModelId::new(self.model_id)
                .map_err(|_| WireValidationError::new("modelId"))?,
            endpoint,
            input_text: self.prompt,
            stream: self.stream,
        })
    }
}

fn default_connection_test_interface() -> String {
    "responses".to_owned()
}

fn default_connection_test_stream() -> bool {
    true
}

fn default_connection_test_prompt() -> String {
    "Reply with exactly OK.".to_owned()
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountModelView {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub daybreak: Vec<gateway_protocol::request::Daybreak>,
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountModelsData {
    pub models: Vec<AccountModelView>,
    pub observed_at: Option<String>,
    pub observed_at_display: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountModelCatalogData {
    pub model_count: usize,
    pub observed_at: String,
    pub catalog: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedModelCatalogDocument;

impl TryFrom<gateway_admin::model::provider_credentials::ProviderModelCatalogDocument>
    for AccountModelCatalogData
{
    type Error = UnsupportedModelCatalogDocument;

    fn try_from(
        result: gateway_admin::model::provider_credentials::ProviderModelCatalogDocument,
    ) -> Result<Self, Self::Error> {
        if result.document.protocol() != "codex" {
            return Err(UnsupportedModelCatalogDocument);
        }
        let catalog = serde_json::from_slice(result.document.body())
            .map_err(|_| UnsupportedModelCatalogDocument)?;
        Ok(Self {
            model_count: result.model_count,
            observed_at: result.observed_at.to_rfc3339(),
            catalog,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRefreshData {
    pub account: AccountView,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountQuotaData {
    pub account: AccountView,
}

/// 个人资料、累计统计与订阅的统一响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPersonalInfoData {
    pub profile: Option<AccountProfileStatisticsData>,
    pub profile_error: Option<String>,
    pub subscription: Option<AccountSubscriptionData>,
}

impl From<(AccountPersonalInfo, DeploymentTimeZone)> for AccountPersonalInfoData {
    fn from((info, timezone): (AccountPersonalInfo, DeploymentTimeZone)) -> Self {
        let (profile, profile_error) = match info.profile {
            Ok(profile) => (Some(AccountProfileStatisticsData::from(profile)), None),
            Err(error) => (None, Some(error.message().to_owned())),
        };
        Self {
            profile,
            profile_error,
            subscription: info
                .subscription
                .map(|item| AccountSubscriptionData::from((item, timezone))),
        }
    }
}

/// 按需读取的订阅安全字段，不暴露原始上游响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSubscriptionData {
    pub starts_at: Option<String>,
    pub starts_at_display: Option<String>,
    pub expires_at: Option<String>,
    pub expires_at_display: Option<String>,
    pub plan_type: Option<String>,
    pub plan_type_display: Option<String>,
    pub is_active: Option<bool>,
    pub is_delinquent: Option<bool>,
    pub delinquent_since: Option<String>,
    pub delinquent_since_display: Option<String>,
    pub grace_ends_at: Option<String>,
    pub grace_ends_at_display: Option<String>,
    pub will_renew: Option<bool>,
    pub billing_period: Option<String>,
    pub billing_currency: Option<String>,
    pub observed_at: String,
    pub observed_at_display: String,
}

impl From<(ProviderSubscription, DeploymentTimeZone)> for AccountSubscriptionData {
    fn from((subscription, timezone): (ProviderSubscription, DeploymentTimeZone)) -> Self {
        let display = |value| timezone_datetime(value, timezone);
        Self {
            starts_at: subscription.starts_at.map(|value| value.to_rfc3339()),
            starts_at_display: subscription.starts_at.as_ref().map(display),
            expires_at: subscription.expires_at.map(|value| value.to_rfc3339()),
            expires_at_display: subscription.expires_at.as_ref().map(display),
            plan_type: subscription.plan_type,
            plan_type_display: subscription.plan_type_display,
            is_active: subscription.is_active,
            is_delinquent: subscription.is_delinquent,
            delinquent_since: subscription
                .delinquent_since
                .map(|value| value.to_rfc3339()),
            delinquent_since_display: subscription.delinquent_since.as_ref().map(display),
            grace_ends_at: subscription.grace_ends_at.map(|value| value.to_rfc3339()),
            grace_ends_at_display: subscription.grace_ends_at.as_ref().map(display),
            will_renew: subscription.will_renew,
            billing_period: subscription.billing_period,
            billing_currency: subscription.billing_currency,
            observed_at: subscription.observed_at.to_rfc3339(),
            observed_at_display: display(&subscription.observed_at),
        }
    }
}

/// Provider 官方个人资料统计响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileStatisticsData {
    pub display_name: Option<String>,
    pub username: Option<String>,
    pub image_url: Option<String>,
    pub has_stats_error: bool,
    pub summary: AccountProfileStatisticsSummaryView,
    pub daily_usage: Option<Vec<AccountProfileDailyUsageView>>,
    pub activity_insights: AccountProfileActivityInsightsView,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileStatisticsSummaryView {
    pub total_text_tokens: Option<u64>,
    pub peak_tokens: Option<u64>,
    pub longest_task_duration_ms: Option<u64>,
    pub current_streak_days: Option<u64>,
    pub longest_streak_days: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileDailyUsageView {
    pub date: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileActivityInsightsView {
    pub fast_mode_percent: Option<f64>,
    pub reasoning_effort: Option<String>,
    pub reasoning_effort_percent: Option<f64>,
    pub skills_explored: Option<u64>,
    pub total_skills_used: Option<u64>,
    pub total_threads: Option<u64>,
    pub invocations: Option<Vec<AccountProfileInvocationView>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfileInvocationView {
    #[serde(rename = "type")]
    pub invocation_type: String,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
    pub skill_id: Option<String>,
    pub skill_name: Option<String>,
    pub usage_count: Option<u64>,
}

impl From<ProviderProfileStatistics> for AccountProfileStatisticsData {
    fn from(statistics: ProviderProfileStatistics) -> Self {
        Self {
            display_name: statistics.display_name,
            username: statistics.username,
            image_url: statistics.image_url,
            has_stats_error: statistics.has_stats_error,
            summary: profile_statistics_summary_view(statistics.summary),
            daily_usage: statistics
                .daily_usage
                .map(|daily| daily.into_iter().map(profile_daily_usage_view).collect()),
            activity_insights: profile_activity_insights_view(statistics.activity_insights),
        }
    }
}

const fn profile_statistics_summary_view(
    summary: ProviderProfileStatisticsSummary,
) -> AccountProfileStatisticsSummaryView {
    AccountProfileStatisticsSummaryView {
        total_text_tokens: summary.total_text_tokens,
        peak_tokens: summary.peak_tokens,
        longest_task_duration_ms: summary.longest_task_duration_ms,
        current_streak_days: summary.current_streak_days,
        longest_streak_days: summary.longest_streak_days,
    }
}

fn profile_daily_usage_view(daily: ProviderProfileDailyUsage) -> AccountProfileDailyUsageView {
    AccountProfileDailyUsageView {
        date: daily.date.to_string(),
        tokens: daily.tokens,
    }
}

fn profile_activity_insights_view(
    insights: ProviderProfileActivityInsights,
) -> AccountProfileActivityInsightsView {
    AccountProfileActivityInsightsView {
        fast_mode_percent: insights.fast_mode_percent,
        reasoning_effort: insights.reasoning_effort,
        reasoning_effort_percent: insights.reasoning_effort_percent,
        skills_explored: insights.skills_explored,
        total_skills_used: insights.total_skills_used,
        total_threads: insights.total_threads,
        invocations: insights.invocations.map(|invocations| {
            invocations
                .into_iter()
                .map(profile_invocation_view)
                .collect()
        }),
    }
}

fn profile_invocation_view(invocation: ProviderProfileInvocation) -> AccountProfileInvocationView {
    AccountProfileInvocationView {
        invocation_type: invocation.invocation_type,
        plugin_id: invocation.plugin_id,
        plugin_name: invocation.plugin_name,
        skill_id: invocation.skill_id,
        skill_name: invocation.skill_name,
        usage_count: invocation.usage_count,
    }
}

/// 主动额度重置卡列表响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountResetCreditsData {
    pub available_count: u64,
    pub credits: Vec<AccountResetCreditView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<gateway_admin::model::reset_credits::ResetPending>,
}

/// 一张安全主动额度重置卡视图。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountResetCreditView {
    pub id: String,
    pub status: Option<String>,
    pub title: Option<String>,
    pub expires_at: Option<String>,
    pub reset_type: Option<String>,
}

/// 主动额度重置卡消费响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountResetCreditResultData {
    pub code: String,
    pub credit: Option<AccountResetCreditView>,
}

impl From<ProviderResetCredit> for AccountResetCreditView {
    fn from(credit: ProviderResetCredit) -> Self {
        Self {
            id: credit.id,
            status: credit.status,
            title: credit.title,
            expires_at: credit.expires_at.map(|value| value.to_rfc3339()),
            reset_type: credit.reset_type,
        }
    }
}

impl From<ProviderResetCredits> for AccountResetCreditsData {
    fn from(credits: ProviderResetCredits) -> Self {
        Self {
            pending: None,
            available_count: credits.available_count,
            credits: credits
                .credits
                .into_iter()
                .map(AccountResetCreditView::from)
                .collect(),
        }
    }
}

impl From<ProviderResetCreditResult> for AccountResetCreditResultData {
    fn from(result: ProviderResetCreditResult) -> Self {
        Self {
            code: result.code,
            credit: result.credit.map(AccountResetCreditView::from),
        }
    }
}

/// Provider-owned 明文导出文档；Debug 永远不输出内部 JSON。
#[derive(Serialize)]
#[serde(transparent)]
pub struct AccountExportData(Value);

impl AccountExportData {
    #[must_use]
    pub const fn new(value: Value) -> Self {
        Self(value)
    }

    pub(super) fn from_result(
        bundle: AccountExportBundle,
        timezone: gateway_core::time::DeploymentTimeZone,
    ) -> Self {
        let filename = format!(
            "cpr-accounts-{}.json",
            timezone.local(bundle.exported_at).format("%Y-%m-%d")
        );
        let local_accounts = bundle.local_accounts.into_iter().map(|item| {
            serde_json::json!({
                "id": item.id, "provider": item.provider.as_str(), "index": item.index, "status": item.status,
                "createdAt": timezone.local(item.created_at).to_rfc3339(),
                "updatedAt": timezone.local(item.updated_at).to_rfc3339(),
            })
        }).collect::<Vec<_>>();
        let relogin = bundle
            .relogin
            .into_iter()
            .map(|entry| {
                serde_json::json!({
                    "accountId": entry.account_id.to_string(),
                    "email": entry.email,
                    "password": entry.password,
                    "mfaSecret": entry.mfa_secret,
                })
            })
            .collect::<Vec<_>>();
        let documents = bundle
            .documents
            .into_iter()
            .map(|document| {
                let provider = document.provider_kind.to_string();
                let mut data = provider_document_value(document.document);
                // 仅展开标准账号列表，其他 Provider 文档保持原样
                if let Some(object) = data.as_object_mut()
                    && object.len() == 1
                    && object.get("accounts").is_some_and(Value::is_array)
                {
                    object.insert("provider".into(), Value::String(provider));
                    return data;
                }
                serde_json::json!({"provider": provider, "document": data})
            })
            .collect::<Vec<_>>();
        Self::new(serde_json::json!({
            "version": 1,
            "exportedAt": bundle.exported_at.to_rfc3339(),
            "fileName": filename,
            "localAccounts": local_accounts,
            "documents": documents,
            "relogin": relogin,
        }))
    }
}

impl fmt::Debug for AccountExportData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccountExportData(<redacted>)")
    }
}

pub struct AccountConnectionTestEvent {
    pub data: Value,
}

impl From<DomainConnectionTestEvent> for AccountConnectionTestEvent {
    fn from(event: DomainConnectionTestEvent) -> Self {
        let data = match event {
            DomainConnectionTestEvent::Started { model, endpoint } => serde_json::json!({
                "type": "test_start",
                "model": model,
                "interface": endpoint.as_str(),
                "text": format!("正在连接上游 {}", endpoint.label())
            }),
            DomainConnectionTestEvent::Request {
                model,
                input_text,
                endpoint,
                stream,
                store,
            } => {
                let payload = match endpoint {
                    gateway_admin::model::accounts::ConnectionTestEndpoint::Responses => {
                        serde_json::json!({
                            "model": model,
                            "input": [{
                                "role": "user",
                                "content": [{ "type": "input_text", "text": input_text }]
                            }],
                            "stream": stream,
                            "store": store
                        })
                    }
                    gateway_admin::model::accounts::ConnectionTestEndpoint::Completions => {
                        serde_json::json!({
                            "model": model,
                            "prompt": input_text,
                            "stream": stream
                        })
                    }
                };
                serde_json::json!({
                    "type": "request",
                    "interface": endpoint.as_str(),
                    "payload": payload
                })
            }
            DomainConnectionTestEvent::Content { text } => {
                serde_json::json!({ "type": "content", "text": text })
            }
            DomainConnectionTestEvent::Completed {} => serde_json::json!({
                "type": "test_complete",
                "success": true,
            }),
            DomainConnectionTestEvent::Failed {
                source,
                gateway_error_code,
                proxy_hint,
                send_state,
                message,
                provider_error_code,
                provider_error_type,
                upstream_status,
                upstream_content_type,
                upstream_body,
            } => serde_json::json!({
                "type": "error",
                "source": source.as_str(),
                "gatewayErrorCode": gateway_error_code.as_str(),
                "proxyHint": proxy_hint.map(gateway_core::error::ProxyConnectionHint::as_str),
                "sendState": send_state.map(gateway_core::upstream::UpstreamSendState::as_str),
                "error": message,
                "providerErrorCode": provider_error_code,
                "providerErrorType": provider_error_type,
                "upstreamStatus": upstream_status,
                "upstreamContentType": upstream_content_type,
                "upstreamBody": upstream_body
            }),
        };
        Self { data }
    }
}

#[cfg(test)]
mod account_export_data_tests {
    use super::*;
    use gateway_admin::model::provider_credentials::{
        AccountExportRelogin, ProviderDocument, ProviderExport,
    };
    use gateway_core::{
        account::{OpaqueProviderData, ProviderAccountId},
        routing::ProviderKind,
    };

    #[test]
    fn selected_export_keeps_relogin_material_in_the_same_redacted_document() {
        let secret = "JBSWY3DPEHPK3PXP";
        let bundle = AccountExportBundle {
            exported_at: Utc::now(),
            local_accounts: vec![
                gateway_admin::model::provider_credentials::AccountExportMetadata {
                    id: "acct_export".into(),
                    provider: ProviderKind::new("openai").unwrap(),
                    index: 0,
                    status: "active",
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                },
            ],
            documents: vec![ProviderExport {
                provider_kind: ProviderKind::new("openai").unwrap(),
                account_ids: vec![ProviderAccountId::new("acct_export").unwrap()],
                document: ProviderDocument::new(OpaqueProviderData::new(Map::from_iter([(
                    "sourceFormat".to_owned(),
                    Value::String("cpr".to_owned()),
                )]))),
            }],
            relogin: vec![AccountExportRelogin {
                account_id: ProviderAccountId::new("acct_export").unwrap(),
                email: "export@example.invalid".to_owned(),
                password: "secret-password".to_owned(),
                mfa_secret: secret.to_owned(),
            }],
        };
        let data = AccountExportData::from_result(bundle, Default::default());
        assert!(!format!("{data:?}").contains(secret));
        let value = serde_json::to_value(data).unwrap();
        assert_eq!(value["documents"][0]["provider"], "openai");
        assert_eq!(value["version"], 1);
        assert!(
            value["fileName"]
                .as_str()
                .unwrap()
                .starts_with("cpr-accounts-")
        );
        assert_eq!(value["localAccounts"][0]["id"], "acct_export");
        assert_eq!(value["localAccounts"][0]["status"], "active");
        assert!(value["localAccounts"][0].get("credentials").is_none());
        assert_eq!(value["relogin"][0]["accountId"], "acct_export");
        assert_eq!(value["relogin"][0]["mfaSecret"], secret);
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCapabilitiesView {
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
    pub automatic_reset: bool,
    pub consume_reset_credit: bool,
}

impl AccountCapabilitiesView {
    pub(super) fn for_account(
        value: gateway_admin::model::accounts::ProviderAccountCapabilities,
        account: &gateway_admin::model::accounts::AccountRecord,
    ) -> Self {
        let openai = account.provider_kind.as_str() == "openai";
        let native = account.responses_upstream == gateway_core::account::ResponsesUpstream::Codex;
        Self {
            credential_refresh: value.credential_refresh,
            reauthorize: value.reauthorize,
            credential_export: value.credential_export,
            model_catalog_download: value.model_catalog_download && (!openai || native),
            quota: value.quota,
            quota_refresh: value.quota_refresh,
            quota_forecast: value.quota_forecast,
            devices: value.devices,
            profile: value.profile,
            subscription: value.subscription,
            avatar: value.avatar,
            reset_credits: value.reset_credits,
            automatic_reset: openai && native && account.authentication_kind == "oauth",
            quota_settings_supported: value.quota_settings_supported,
            quota_credits: value.quota_credits,
            consume_reset_credit: value.consume_reset_credit,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountModelRateLimitView {
    pub model: String,
    pub until: String,
    pub until_display: String,
}
