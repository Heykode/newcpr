//! 系统管理用例。

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    model::{
        AdminError, AdminErrorKind,
        system::{
            FileLogMetrics, SystemOperationAccepted, SystemUpdateChannel, SystemUpdateCheck,
            SystemUpdateDetail, SystemUpdateStatus, SystemVersion,
        },
    },
    ports::{
        store::{AdminStoreErrorKind, MigrationReadiness, MigrationStore},
        system::{
            SystemOperationError, SystemOperationErrorKind, SystemOperations,
            SystemUpdateEventStream, SystemUpdatePreflight,
        },
    },
};

/// API 消费的系统管理服务。
#[async_trait]
pub trait SystemService: Send + Sync {
    fn file_log_metrics(&self) -> Vec<FileLogMetrics>;
    async fn version(&self) -> Result<SystemVersion, AdminError>;
    async fn update_detail(
        &self,
        check: SystemUpdateCheck,
        channel: Option<SystemUpdateChannel>,
    ) -> Result<SystemUpdateDetail, AdminError>;
    fn update_events(&self) -> SystemUpdateEventStream;
    async fn perform_update(
        &self,
        target_version: Option<String>,
        channel: Option<SystemUpdateChannel>,
    ) -> Result<SystemOperationAccepted, AdminError>;
    async fn update_status(&self) -> Result<SystemUpdateStatus, AdminError>;
    async fn rollback(&self) -> Result<SystemOperationAccepted, AdminError>;
    async fn restart(&self) -> Result<SystemOperationAccepted, AdminError>;
}

/// 保持 Host 能力窄边界的默认系统用例。
pub(crate) struct DefaultSystemService {
    operations: Arc<dyn SystemOperations>,
    preflight: Arc<dyn SystemUpdatePreflight>,
}

impl DefaultSystemService {
    #[must_use]
    pub(crate) fn new(
        operations: Arc<dyn SystemOperations>,
        migrations: Arc<dyn MigrationStore>,
    ) -> Self {
        Self {
            operations,
            preflight: Arc::new(UpdatePreflight(migrations)),
        }
    }
}

struct UpdatePreflight(Arc<dyn MigrationStore>);

#[async_trait]
impl SystemUpdatePreflight for UpdatePreflight {
    async fn validate_update(
        &self,
        release_sha256: &str,
        manifest: &[u8],
    ) -> Result<Option<String>, SystemOperationError> {
        let readiness = self
            .0
            .preflight(release_sha256, manifest)
            .await
            .map_err(|error| {
                let failure = if error.kind() == AdminStoreErrorKind::Invalid {
                    SystemOperationError::new(
                        SystemOperationErrorKind::Invalid,
                        "更新包的数据库迁移清单无效，请更换发行包",
                    )
                } else {
                    SystemOperationError::new(
                        SystemOperationErrorKind::Internal,
                        "无法完成数据库升级检查，请检查数据库连接和权限后重试",
                    )
                };
                failure.with_source(error)
            })?;
        match readiness {
            MigrationReadiness::Ready { repairs } => Ok((!repairs.is_empty()).then(|| {
                let versions = repairs
                    .iter()
                    .map(|v| format!("{v:04}"))
                    .collect::<Vec<_>>()
                    .join("、");
                format!("目标版本将在启动时复核并修复迁移 {versions} 所需的数据库结构")
            })),
            MigrationReadiness::HistoryConflict { version } => Err(SystemOperationError::new(
                SystemOperationErrorKind::Conflict,
                format!(
                    "数据库迁移 {version:04} 的记录与目标版本不一致，已停止更新，请核对迁移记录和发行版本"
                ),
            )),
            MigrationReadiness::SchemaConflict { version, object } => {
                Err(SystemOperationError::new(
                    SystemOperationErrorKind::Conflict,
                    format!(
                        "数据库对象 {object} 不符合迁移 {version:04} 的结构要求，已停止更新，请核对数据库结构或等待修复版本"
                    ),
                ))
            }
        }
    }
}

#[async_trait]
impl SystemService for DefaultSystemService {
    fn file_log_metrics(&self) -> Vec<FileLogMetrics> {
        self.operations.file_log_metrics()
    }

    async fn version(&self) -> Result<SystemVersion, AdminError> {
        self.operations.version().await.map_err(map_system_error)
    }

    async fn update_detail(
        &self,
        check: SystemUpdateCheck,
        channel: Option<SystemUpdateChannel>,
    ) -> Result<SystemUpdateDetail, AdminError> {
        self.operations
            .update_detail(check, channel)
            .await
            .map_err(map_system_error)
    }

    fn update_events(&self) -> SystemUpdateEventStream {
        self.operations.update_events()
    }

    async fn perform_update(
        &self,
        target_version: Option<String>,
        channel: Option<SystemUpdateChannel>,
    ) -> Result<SystemOperationAccepted, AdminError> {
        let target_version = target_version
            .map(|version| version.trim().to_owned())
            .filter(|version| !version.is_empty());
        self.operations
            .perform_update(target_version, channel, self.preflight.clone())
            .await
            .map_err(map_system_error)
    }

    async fn update_status(&self) -> Result<SystemUpdateStatus, AdminError> {
        self.operations
            .update_status()
            .await
            .map_err(map_system_error)
    }

    async fn rollback(&self) -> Result<SystemOperationAccepted, AdminError> {
        self.operations.rollback().await.map_err(map_system_error)
    }

    async fn restart(&self) -> Result<SystemOperationAccepted, AdminError> {
        self.operations.restart().await.map_err(map_system_error)
    }
}

fn map_system_error(error: SystemOperationError) -> AdminError {
    let kind = match error.kind() {
        SystemOperationErrorKind::Invalid => AdminErrorKind::Invalid,
        SystemOperationErrorKind::Conflict => AdminErrorKind::Conflict,
        SystemOperationErrorKind::Upstream => AdminErrorKind::BadGateway,
        SystemOperationErrorKind::Internal => AdminErrorKind::Internal,
    };
    let failure = AdminError::new(kind, error.message());
    let failure = if error.sensitive_context_redacted() {
        failure.redact_sensitive_context()
    } else {
        failure
    };
    failure.with_source(error)
}
