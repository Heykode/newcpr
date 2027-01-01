//! Host 为系统管理用例提供的进程与操作系统能力。

use std::pin::Pin;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::Stream;

use crate::model::system::{
    FileLogMetrics, SystemOperationAccepted, SystemUpdateChannel, SystemUpdateCheck,
    SystemUpdateDetail, SystemUpdateEvent, SystemUpdateStatus, SystemVersion,
};

/// Host 系统操作失败类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemOperationErrorKind {
    Invalid,
    Conflict,
    Upstream,
    Internal,
}

/// 不泄漏路径、命令行或发布凭据的系统操作错误。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct SystemOperationError {
    kind: SystemOperationErrorKind,
    message: String,
    retry_at: Option<DateTime<Utc>>,
    source: Option<gateway_core::error::ErrorSource>,
    sensitive_context_redacted: bool,
}

impl SystemOperationError {
    #[must_use]
    pub fn new(kind: SystemOperationErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            retry_at: None,
            source: None,
            sensitive_context_redacted: false,
        }
    }

    #[must_use]
    pub fn with_retry_at(mut self, retry_at: DateTime<Utc>) -> Self {
        self.retry_at = Some(retry_at);
        self
    }

    #[must_use]
    pub const fn retry_at(&self) -> Option<DateTime<Utc>> {
        self.retry_at
    }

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
    pub const fn sensitive_context_redacted(&self) -> bool {
        self.sensitive_context_redacted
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
    pub const fn kind(&self) -> SystemOperationErrorKind {
        self.kind
    }

    /// 返回 Host 已完成脱敏的客户端安全消息。
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// 每个订阅者独占的系统事件流。
pub type SystemUpdateEventStream = Pin<Box<dyn Stream<Item = SystemUpdateEvent> + Send + 'static>>;

#[async_trait]
pub trait SystemUpdatePreflight: Send + Sync {
    async fn validate_update(
        &self,
        release_sha256: &str,
        manifest: &[u8],
    ) -> Result<Option<String>, SystemOperationError>;
}

/// 版本、自更新、回滚和重启能力；实现唯一归 gateway-host。
#[async_trait]
pub trait SystemOperations: Send + Sync {
    /// 未启用文件日志的宿主没有可报告的通道
    fn file_log_metrics(&self) -> Vec<FileLogMetrics> {
        Vec::new()
    }

    async fn version(&self) -> Result<SystemVersion, SystemOperationError>;

    async fn update_detail(
        &self,
        check: SystemUpdateCheck,
        channel: Option<SystemUpdateChannel>,
    ) -> Result<SystemUpdateDetail, SystemOperationError>;

    fn update_events(&self) -> SystemUpdateEventStream;

    async fn perform_update(
        &self,
        target_version: Option<String>,
        channel: Option<SystemUpdateChannel>,
        preflight: std::sync::Arc<dyn SystemUpdatePreflight>,
    ) -> Result<SystemOperationAccepted, SystemOperationError>;

    async fn update_status(&self) -> Result<SystemUpdateStatus, SystemOperationError>;

    async fn rollback(&self) -> Result<SystemOperationAccepted, SystemOperationError>;

    async fn restart(&self) -> Result<SystemOperationAccepted, SystemOperationError>;
}
