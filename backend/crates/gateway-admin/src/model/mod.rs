//! 管理控制面使用的 Command、Result 与稳定值对象。

use std::num::{NonZeroU16, NonZeroU64};

pub mod account_devices;
pub mod account_groups;
pub mod account_purchase;
pub mod account_schedules;
pub mod accounts;
pub mod auth;
pub mod backup;
pub mod client_distribution;
pub mod client_keys;
pub mod codex_quota_overdraft;
pub mod credential_file;
pub mod diagnostics;
pub mod egress;
pub mod google_profiles;
pub mod group_monitor;
pub mod group_monitor_quota;
pub mod import_tasks;
pub mod log_cleanup;
pub mod mihomo;
pub mod notifications;
pub mod observability;
pub mod peer_link;
pub mod provider_credentials;
pub mod proxies;
pub mod quality_ops;
pub mod quota_forecast;
pub mod quota_forecast_sampling;
pub mod quota_learning;
pub mod relogin;
pub mod relogin_input;
pub mod relogin_maintenance;
pub mod relogin_templates;
pub mod request_capture;
pub mod reset_credits;
pub mod seat_recovery;
pub mod settings;

/// 按 UTC 整天回溯，未启用按天清理或窗口覆盖全部可表示时间时没有截止点
#[must_use]
pub fn retention_cutoff(
    now: chrono::DateTime<chrono::Utc>,
    days: u32,
) -> Option<chrono::DateTime<chrono::Utc>> {
    if days == 0 {
        return None;
    }
    now.checked_sub_days(chrono::Days::new(u64::from(days)))
}

pub mod system;
pub mod team_desk;
pub mod team_mail;
pub mod team_maintenance;
pub mod user_agent;

/// 管理用例对外返回的稳定错误分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminErrorKind {
    Invalid,
    Unauthorized,
    NotFound,
    Conflict,
    RateLimited,
    BadGateway,
    UpstreamResultUnknown,
    Unavailable,
    Internal,
}

/// 不携带基础设施细节、可安全返回给管理员的管理用例错误。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct AdminError {
    source: Option<gateway_core::error::ErrorSource>,
    sensitive_context_redacted: bool,
    kind: AdminErrorKind,
    message: String,
}

// Diagnostic causes do not change the public error identity used by read models.
impl PartialEq for AdminError {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.message == other.message
    }
}

impl Eq for AdminError {}

impl AdminError {
    #[must_use]
    pub fn with_source(mut self, source: impl Into<gateway_core::error::ErrorSource>) -> Self {
        self.source = Some(source.into());
        self
    }

    #[must_use]
    pub fn redact_sensitive_context(mut self) -> Self {
        self.sensitive_context_redacted = true;
        self
    }

    #[must_use]
    pub fn error_details(&self) -> Option<gateway_core::error::ErrorDetails> {
        gateway_core::error::ErrorDetails::capture(
            self.source.as_ref(),
            None,
            self.sensitive_context_redacted,
        )
    }
    #[must_use]
    pub fn new(kind: AdminErrorKind, message: impl Into<String>) -> Self {
        Self {
            source: None,
            sensitive_context_redacted: false,
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> AdminErrorKind {
        self.kind
    }

    /// 返回已脱敏、可公开给管理员的文案。
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::Invalid, message)
    }

    #[must_use]
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::Invalid, message)
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::NotFound, message)
    }

    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::Conflict, message)
    }

    #[must_use]
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::BadGateway, message)
    }

    #[must_use]
    pub fn upstream_result_unknown(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::UpstreamResultUnknown, message)
    }

    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::Unavailable, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(AdminErrorKind::Internal, message)
    }
}

/// PostgreSQL 中所有正整数 revision 的管理层表示。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Revision(NonZeroU64);

impl Revision {
    /// 创建正整数 revision。
    ///
    /// # Errors
    ///
    /// `value` 为零时返回 [`AdminModelError::ZeroRevision`]。
    pub fn new(value: u64) -> Result<Self, AdminModelError> {
        NonZeroU64::new(value)
            .map(Self)
            .ok_or(AdminModelError::ZeroRevision)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// 管理列表统一使用的受限页大小。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageSize(NonZeroU16);

impl PageSize {
    pub const MAX: u16 = 200;

    /// 创建 1 至 200 的页大小。
    ///
    /// # Errors
    ///
    /// `value` 不在有效范围时返回 [`AdminModelError::InvalidPageSize`]。
    pub fn new(value: u16) -> Result<Self, AdminModelError> {
        if value > Self::MAX {
            return Err(AdminModelError::InvalidPageSize(value));
        }
        NonZeroU16::new(value)
            .map(Self)
            .ok_or(AdminModelError::InvalidPageSize(value))
    }

    #[must_use]
    pub const fn get(self) -> u16 {
        self.0.get()
    }
}

/// 可审计管理写操作的发起者。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MutationActor {
    AdminSession { admin_user_id: String },
    AdminApiKey,
    System,
}

/// 管理写操作必须携带的审计上下文。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MutationContext {
    pub actor: MutationActor,
    pub request_id: String,
}

/// 领域值对象构造失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdminModelError {
    #[error("revision must be greater than zero")]
    ZeroRevision,
    #[error("page size {0} is outside 1..=200")]
    InvalidPageSize(u16),
    #[error("client key page size must be inside 1..=65535")]
    InvalidClientKeyPageSize,
    #[error("request outcome must be 1..=256 bytes without control characters")]
    InvalidRequestOutcome,
    #[error("time range must be positive and no longer than 366 days")]
    InvalidTimeRange,
    #[error("decimal amount is not a non-negative numeric(20,10) value")]
    InvalidDecimalAmount,
    #[error("cumulative cost amount is not a non-negative numeric(40,10) value")]
    InvalidCumulativeCostAmount,
    #[error("latency percentile must be finite and non-negative")]
    InvalidLatencyPercentile,
}

pub mod analytics;

pub mod pricing;
