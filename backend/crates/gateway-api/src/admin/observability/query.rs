//! 查询 wire 类型、校验与领域命令映射。

use super::*;

/// 观测列表默认页大小。
pub const DEFAULT_PAGE_SIZE: u16 = 50;
/// 观测列表允许的最大页大小。
pub const MAX_PAGE_SIZE: u16 = 100;

/// Dashboard 查询参数。
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DashboardQuery {
    pub kind: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

impl DashboardQuery {
    /// 解析 dashboard 趋势类型。
    pub fn trend_kind(&self) -> Result<TrendKind, WireValidationError> {
        TrendKind::parse(self.kind.as_deref())
    }
}

/// 逻辑请求列表、汇总和洞察查询参数。
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageQuery {
    pub record_status: Option<String>,
    pub error_origin: Option<String>,
    #[serde(flatten)]
    pub details: RequestSearchQuery,
    #[serde(default, deserialize_with = "super::search::query_number")]
    pub current_page: Option<u32>,
    #[serde(default, deserialize_with = "super::search::query_number")]
    pub page_size: Option<u16>,
    pub kind: Option<String>,
    pub outcome: Option<String>,
    pub client_api_key_id: Option<String>,
    pub provider: Option<String>,
    pub request_id: Option<String>,
    pub account_id: Option<String>,
    pub route: Option<String>,
    pub model: Option<String>,
    #[serde(default, deserialize_with = "super::search::query_number")]
    pub status_code: Option<i64>,
    pub transport: Option<String>,
    #[serde(default, deserialize_with = "super::search::query_number")]
    pub attempt_index: Option<i64>,
    pub response_id: Option<String>,
    pub upstream_request_id: Option<String>,
    pub search: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

impl UsageQuery {
    /// 记录状态和错误来源只用于明细列表，不参与汇总与图表。
    pub fn validate_analytics(&self) -> Result<(), WireValidationError> {
        if self.record_status.is_some() {
            return Err(WireValidationError::new("recordStatus"));
        }
        if self.error_origin.is_some() {
            return Err(WireValidationError::new("errorOrigin"));
        }
        Ok(())
    }

    /// 校验 Element Plus 风格的页码分页字段。
    pub fn validate_pagination(&self) -> Result<(u32, u16), WireValidationError> {
        let current_page = self.current_page.unwrap_or(1);
        if current_page == 0 {
            return Err(WireValidationError::new("currentPage"));
        }
        let page_size = self.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if page_size == 0 || page_size > MAX_PAGE_SIZE {
            return Err(WireValidationError::new("pageSize"));
        }
        Ok((current_page, page_size))
    }
}

/// 详情查询参数。
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetailQuery {
    pub id: String,
}

impl DetailQuery {
    /// 校验详情 ID，错误不回显输入值。
    pub fn validate(&self) -> Result<(), WireValidationError> {
        require_text(&self.id, "id")
    }
}

/// 诊断聚合查询参数。
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiagnosticsQuery {
    #[serde(flatten)]
    pub details: RequestSearchQuery,
    pub account_id: Option<String>,
    pub client_api_key_id: Option<String>,
    pub request_id: Option<String>,
    pub route: Option<String>,
    pub transport: Option<String>,
    pub response_id: Option<String>,
    pub upstream_request_id: Option<String>,
    pub dimension: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub status_code: Option<i64>,
    pub search: Option<String>,
    pub current_page: Option<u32>,
    pub page_size: Option<u16>,
}

impl DiagnosticsQuery {
    /// 解析诊断维度。
    pub fn dimension(&self) -> Result<DiagnosticDimension, WireValidationError> {
        DiagnosticDimension::parse(self.dimension.as_deref())
    }

    pub fn page(
        &self,
        dimension: DiagnosticDimension,
    ) -> Result<Option<domain::DiagnosticPageQuery>, WireValidationError> {
        if dimension != DiagnosticDimension::KeyModel {
            if self.current_page.is_some() || self.page_size.is_some() {
                return Err(WireValidationError::new("dimension"));
            }
            return Ok(None);
        }
        let current_page = self.current_page.unwrap_or(1);
        let page_size = self.page_size.unwrap_or(20);
        if current_page == 0 {
            return Err(WireValidationError::new("currentPage"));
        }
        if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
            return Err(WireValidationError::new("pageSize"));
        }
        Ok(Some(domain::DiagnosticPageQuery {
            current_page,
            page_size: DomainPageSize::new(page_size)
                .map_err(|_| WireValidationError::new("pageSize"))?,
        }))
    }
}

/// 运维错误查询参数。
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpsQuery {
    #[serde(flatten)]
    pub details: RequestSearchQuery,
    pub current_page: Option<u32>,
    pub page_size: Option<u16>,
    pub kind: Option<String>,
    pub route: Option<String>,
    pub client_api_key_id: Option<String>,
    pub provider: Option<String>,
    pub request_id: Option<String>,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub status_code: Option<i64>,
    pub transport: Option<String>,
    pub attempt_index: Option<i64>,
    pub response_id: Option<String>,
    pub upstream_request_id: Option<String>,
    pub search: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

impl OpsQuery {
    /// 校验 Element Plus 风格的页码分页字段。
    pub fn validate_pagination(&self) -> Result<(u32, u16), WireValidationError> {
        let current_page = self.current_page.unwrap_or(1);
        if current_page == 0 {
            return Err(WireValidationError::new("currentPage"));
        }
        let page_size = self.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if page_size == 0 || page_size > MAX_PAGE_SIZE {
            return Err(WireValidationError::new("pageSize"));
        }
        Ok((current_page, page_size))
    }
}

/// Dashboard 趋势类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrendKind {
    Usage,
    Latency,
    Errors,
}

impl TrendKind {
    /// 从 query 值解析趋势类型。
    pub fn parse(value: Option<&str>) -> Result<Self, WireValidationError> {
        match trimmed(value) {
            None | Some("usage") => Ok(Self::Usage),
            Some("latency") => Ok(Self::Latency),
            Some("errors") => Ok(Self::Errors),
            Some(_) => Err(WireValidationError::new("kind")),
        }
    }
}

/// 诊断聚合维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticDimension {
    Model,
    KeyModel,
    Account,
    ApiKey,
    Provider,
    Transport,
    Failure,
    Status,
}

impl DiagnosticDimension {
    /// 从 query 值解析诊断维度。
    pub fn parse(value: Option<&str>) -> Result<Self, WireValidationError> {
        match trimmed(value) {
            None | Some("model") => Ok(Self::Model),
            Some("keyModel") => Ok(Self::KeyModel),
            Some("account") => Ok(Self::Account),
            Some("apiKey" | "api_key") => Ok(Self::ApiKey),
            Some("provider") => Ok(Self::Provider),
            Some("transport") => Ok(Self::Transport),
            Some("failureClass" | "failure_class") => Ok(Self::Failure),
            Some("status") => Ok(Self::Status),
            Some(_) => Err(WireValidationError::new("dimension")),
        }
    }

    /// 返回终态响应中的稳定维度名称。
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::KeyModel => "keyModel",
            Self::Account => "account",
            Self::ApiKey => "apiKey",
            Self::Provider => "provider",
            Self::Transport => "transport",
            Self::Failure => "failureClass",
            Self::Status => "status",
        }
    }
}

/// 解析 RFC3339 时间；错误不回显原始值。
pub fn parse_datetime(value: Option<&str>) -> Result<Option<DateTime<Utc>>, WireValidationError> {
    let Some(value) = trimmed(value) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(value)
        .map(|value| Some(value.with_timezone(&Utc)))
        .map_err(|_| WireValidationError::new("timeRange"))
}

/// 解析 HTTP 状态码。
pub fn parse_status(value: Option<i64>) -> Result<Option<u16>, WireValidationError> {
    parse_status_field(value, "statusCode")
}

pub(super) fn parse_status_field(
    value: Option<i64>,
    field: &'static str,
) -> Result<Option<u16>, WireValidationError> {
    value
        .map(|value| {
            u16::try_from(value)
                .ok()
                .filter(|value| (100..=599).contains(value))
                .ok_or_else(|| WireValidationError::new(field))
        })
        .transpose()
}

/// 解析尝试序号。
pub fn parse_attempt_index(value: Option<i64>) -> Result<Option<u32>, WireValidationError> {
    value
        .map(|value| {
            u32::try_from(value)
                .ok()
                .filter(|value| *value > 0 && *value <= i32::MAX as u32)
                .ok_or_else(|| WireValidationError::new("attemptIndex"))
        })
        .transpose()
}

pub(crate) fn require_text(value: &str, field: &'static str) -> Result<(), WireValidationError> {
    if value.trim().is_empty() {
        Err(WireValidationError::new(field))
    } else {
        Ok(())
    }
}

pub(crate) fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

pub(crate) fn domain_trend_kind(kind: TrendKind) -> domain::TrendKind {
    match kind {
        TrendKind::Usage => domain::TrendKind::Usage,
        TrendKind::Latency => domain::TrendKind::Latency,
        TrendKind::Errors => domain::TrendKind::Errors,
    }
}

pub(crate) fn domain_diagnostic_dimension(
    dimension: DiagnosticDimension,
) -> domain::DiagnosticDimension {
    match dimension {
        DiagnosticDimension::Model => domain::DiagnosticDimension::Model,
        DiagnosticDimension::KeyModel => domain::DiagnosticDimension::KeyModel,
        DiagnosticDimension::Account => domain::DiagnosticDimension::Account,
        DiagnosticDimension::ApiKey => domain::DiagnosticDimension::ApiKey,
        DiagnosticDimension::Provider => domain::DiagnosticDimension::Provider,
        DiagnosticDimension::Transport => domain::DiagnosticDimension::Transport,
        DiagnosticDimension::Failure => domain::DiagnosticDimension::Failure,
        DiagnosticDimension::Status => domain::DiagnosticDimension::Status,
    }
}

pub(crate) fn request_outcome(
    value: Option<String>,
) -> Result<Option<domain::RequestOutcome>, WireValidationError> {
    non_empty(value)
        .map(|value| {
            domain::RequestOutcome::new(value).map_err(|_| WireValidationError::new("outcome"))
        })
        .transpose()
}

pub(crate) fn usage_range(
    start: Option<&str>,
    end: Option<&str>,
) -> Result<domain::TimeRange, WireValidationError> {
    let end = parse_datetime(end)?.unwrap_or_else(Utc::now);
    let start = parse_datetime(start)?.unwrap_or(end - Duration::days(7));
    domain::TimeRange::new(start, end).map_err(|_| WireValidationError::new("timeRange"))
}

pub(crate) fn dashboard_today_range_with_timezone(
    start: Option<&str>,
    end: Option<&str>,
    timezone: gateway_core::time::DeploymentTimeZone,
) -> Result<domain::TimeRange, WireValidationError> {
    let end = parse_datetime(end)?.unwrap_or_else(Utc::now);
    let start = match parse_datetime(start)? {
        Some(start) => start,
        None => timezone
            .day_start(end)
            .ok_or_else(|| WireValidationError::new("timeRange"))?,
    };
    domain::TimeRange::new(start, end).map_err(|_| WireValidationError::new("timeRange"))
}

pub(crate) fn usage_filter(query: &UsageQuery) -> Result<domain::UsageFilter, WireValidationError> {
    let outcome = query.outcome.clone().or_else(|| {
        non_empty(query.kind.clone()).filter(|value| {
            matches!(
                value.as_str(),
                "running" | "succeeded" | "failed" | "cancelled" | "incomplete"
            )
        })
    });
    Ok(domain::UsageFilter {
        details: query.details.filter()?,
        client_api_key_ref: non_empty(query.client_api_key_id.clone()),
        request_id: non_empty(query.request_id.clone()),
        provider_account_ref: non_empty(query.account_id.clone()),
        operation: non_empty(query.route.clone()),
        provider_kind: non_empty(query.provider.clone()),
        model: non_empty(query.model.clone()),
        outcome: request_outcome(outcome)?,
        status_code: parse_status(query.status_code)?,
        transport: non_empty(query.transport.clone()),
        attempt_index: parse_attempt_index(query.attempt_index)?,
        response_id: non_empty(query.response_id.clone()),
        upstream_request_id: non_empty(query.upstream_request_id.clone()),
        search: non_empty(query.search.clone()),
    })
}

pub(crate) fn usage_command(query: &UsageQuery) -> Result<domain::UsageQuery, WireValidationError> {
    let (current_page, page_size) = query.validate_pagination()?;
    let page_size_value =
        DomainPageSize::new(page_size).map_err(|_| WireValidationError::new("pageSize"))?;
    Ok(domain::UsageQuery {
        record_status: match (
            query.record_status.as_deref(),
            query.error_origin.as_deref(),
        ) {
            (None | Some("success"), None) => domain::UsageRecordStatus::Success,
            (Some("all"), None) => domain::UsageRecordStatus::All,
            (Some("error"), origin) => domain::UsageRecordStatus::Error(match origin {
                None => None,
                Some("proxy") => Some(domain::UsageErrorOrigin::Proxy),
                Some("upstream") => Some(domain::UsageErrorOrigin::Upstream),
                Some("connection") => Some(domain::UsageErrorOrigin::Connection),
                Some("unknown") => Some(domain::UsageErrorOrigin::Unknown),
                Some(_) => return Err(WireValidationError::new("errorOrigin")),
            }),
            (None | Some("success" | "all"), Some(_)) => {
                return Err(WireValidationError::new("errorOriginRecordStatus"));
            }
            (Some(_), _) => return Err(WireValidationError::new("recordStatus")),
        },
        range: usage_range(query.start_time.as_deref(), query.end_time.as_deref())?,
        filter: usage_filter(query)?,
        current_page,
        page_size: page_size_value,
    })
}

pub(crate) fn ops_command(query: &OpsQuery) -> Result<domain::OpsErrorQuery, WireValidationError> {
    let (current_page, page_size) = query.validate_pagination()?;
    let page_size_value =
        DomainPageSize::new(page_size).map_err(|_| WireValidationError::new("pageSize"))?;
    let status_code = parse_status(query.status_code)?;
    Ok(domain::OpsErrorQuery {
        range: usage_range(query.start_time.as_deref(), query.end_time.as_deref())?,
        filter: domain::OpsErrorFilter {
            details: query.details.filter()?,
            client_api_key_ref: non_empty(query.client_api_key_id.clone()),
            request_id: non_empty(query.request_id.clone()),
            provider_kind: non_empty(query.provider.clone()),
            provider_account_ref: non_empty(query.account_id.clone()),
            operation: non_empty(query.route.clone()).or_else(|| non_empty(query.kind.clone())),
            model: non_empty(query.model.clone()),
            transport: non_empty(query.transport.clone()),
            attempt_index: parse_attempt_index(query.attempt_index)?,
            response_id: non_empty(query.response_id.clone()),
            upstream_request_id: non_empty(query.upstream_request_id.clone()),
            status_code,
            search: non_empty(query.search.clone()),
        },
        current_page,
        page_size: page_size_value,
    })
}

pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
/// 卡片内的指标选择与时间、Provider 范围
#[derive(Clone)]
pub struct UsageMetricQuery<T> {
    pub metric: T,
    pub query: UsageQuery,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for UsageMetricQuery<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // 双层 flatten 与 deny_unknown_fields 会把合法筛选判作未知字段。
        let mut fields = serde_json::Map::<String, Value>::deserialize(deserializer)?;
        let metric = fields
            .remove("metric")
            .ok_or_else(|| serde::de::Error::missing_field("metric"))?;
        Ok(Self {
            metric: T::deserialize(metric).map_err(serde::de::Error::custom)?,
            query: UsageQuery::deserialize(Value::Object(fields))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl<T> UsageMetricQuery<T> {
    pub fn into_parts(self) -> (UsageQuery, T) {
        (self.query, self.metric)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsagePerformanceMetricKind {
    Scheduling,
    Latency,
    FirstToken,
    Throughput,
    Load,
}

impl From<UsagePerformanceMetricKind> for domain::UsageInsightMetric {
    fn from(value: UsagePerformanceMetricKind) -> Self {
        match value {
            UsagePerformanceMetricKind::Scheduling => Self::Scheduling,
            UsagePerformanceMetricKind::Latency => Self::Latency,
            UsagePerformanceMetricKind::FirstToken => Self::FirstToken,
            UsagePerformanceMetricKind::Throughput => Self::Throughput,
            UsagePerformanceMetricKind::Load => Self::Load,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageCostMetricKind {
    Cost,
    Savings,
    Cache,
}

impl From<UsageCostMetricKind> for domain::UsageInsightMetric {
    fn from(value: UsageCostMetricKind) -> Self {
        match value {
            UsageCostMetricKind::Cost => Self::Cost,
            UsageCostMetricKind::Savings => Self::Savings,
            UsageCostMetricKind::Cache => Self::Cache,
        }
    }
}
