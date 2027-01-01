use std::sync::Mutex;

use async_trait::async_trait;

use gateway_admin::{
    model::system::{
        SystemOperationAccepted, SystemOperationState, SystemOperationStatus, SystemUpdateDetail,
        SystemUpdateStatus, SystemVersion,
    },
    ports::{
        store::{
            AdminStoreError, AdminStoreErrorKind, AdminStoreResult, MigrationReadiness,
            MigrationStore,
        },
        system::{
            SystemOperationError, SystemOperationErrorKind, SystemOperations,
            SystemUpdateEventStream, SystemUpdatePreflight,
        },
    },
};

#[derive(Default)]
struct RecordingSystemOperations {
    target: Mutex<Option<Option<String>>>,
    preflight: Mutex<Option<std::sync::Arc<dyn SystemUpdatePreflight>>>,
    failure: Option<SystemOperationError>,
}

#[async_trait]
impl SystemOperations for RecordingSystemOperations {
    async fn version(&self) -> Result<SystemVersion, SystemOperationError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        Ok(SystemVersion {
            version: "1.0.0".to_owned(),
            instance_id: "test-instance".to_owned(),
            restart_supported: false,
            git_sha: "unknown".to_owned(),
            build_time: "unknown".to_owned(),
            deployment_mode: "source".to_owned(),
            update_channel: "stable".to_owned(),
            latest_version: None,
            has_update: false,
            update_cached: false,
            update_warning: None,
        })
    }

    async fn update_detail(
        &self,
        _: gateway_admin::model::system::SystemUpdateCheck,
        _: Option<gateway_admin::model::system::SystemUpdateChannel>,
    ) -> Result<SystemUpdateDetail, SystemOperationError> {
        Ok(SystemUpdateDetail {
            policy: gateway_admin::model::system::SystemUpdatePolicy {
                channel: gateway_admin::model::system::SystemUpdateChannel::Stable,
                available_channels: vec![gateway_admin::model::system::SystemUpdateChannel::Stable],
            },
            retry_at: None,
            current_version: "1.0.0".to_owned(),
            latest_version: None,
            has_update: false,
            deployment_mode: "source".to_owned(),
            build_type: "source".to_owned(),
            release_url: None,
            notes: None,
            cached: false,
            update_supported: false,
            unsupported_reason: Some("source build".to_owned()),
            warning: None,
        })
    }

    fn update_events(&self) -> SystemUpdateEventStream {
        Box::pin(futures::stream::empty())
    }

    async fn perform_update(
        &self,
        target_version: Option<String>,
        _channel: Option<gateway_admin::model::system::SystemUpdateChannel>,
        preflight: std::sync::Arc<dyn SystemUpdatePreflight>,
    ) -> Result<SystemOperationAccepted, SystemOperationError> {
        *self.preflight.lock().unwrap() = Some(preflight);
        *self.target.lock().expect("target") = Some(target_version.clone());
        Ok(SystemOperationAccepted::Update {
            operation_id: "operation-update".to_owned(),
            deployment_mode: "source".to_owned(),
            message: "accepted".to_owned(),
            target_version: target_version.unwrap_or_else(|| "latest".to_owned()),
        })
    }

    async fn update_status(&self) -> Result<SystemUpdateStatus, SystemOperationError> {
        Ok(SystemUpdateStatus {
            need_restart: false,
            previous_version: None,
            current_version: Some("1.0.0".to_owned()),
            operation: SystemOperationState {
                operation_id: None,
                kind: None,
                status: SystemOperationStatus::Idle,
                target_version: None,
                message: None,
                error: None,
                started_at: None,
                finished_at: None,
            },
        })
    }

    async fn rollback(&self) -> Result<SystemOperationAccepted, SystemOperationError> {
        Ok(SystemOperationAccepted::Rollback {
            operation_id: "operation-rollback".to_owned(),
            message: "accepted".to_owned(),
            need_restart: true,
        })
    }

    async fn restart(&self) -> Result<SystemOperationAccepted, SystemOperationError> {
        Ok(SystemOperationAccepted::Restart {
            operation_id: "operation-restart".to_owned(),
            message: "accepted".to_owned(),
        })
    }
}

struct Migrations;

#[async_trait]
impl MigrationStore for Migrations {
    async fn preflight(
        &self,
        identity: &str,
        manifest: &[u8],
    ) -> AdminStoreResult<MigrationReadiness> {
        assert_eq!(identity, "fixture");
        match manifest {
            b"ready" => Ok(MigrationReadiness::Ready { repairs: vec![] }),
            b"repairs" => Ok(MigrationReadiness::Ready {
                repairs: vec![14, 102],
            }),
            b"history" => Ok(MigrationReadiness::HistoryConflict { version: 7 }),
            b"schema" => Ok(MigrationReadiness::SchemaConflict {
                version: 8,
                object: "example".into(),
            }),
            b"invalid" => Err(AdminStoreError::new(
                AdminStoreErrorKind::Invalid,
                "migrations",
                "private reason",
            )),
            _ => Err(super::unavailable("migrations")),
        }
    }
}

#[tokio::test]
async fn system_passes_database_preflight_and_safe_notices_to_host() {
    let operations = std::sync::Arc::new(RecordingSystemOperations::default());
    let mut harness = super::AdminHarness::new().system(operations.clone());
    harness.migrations = std::sync::Arc::new(Migrations);
    let services = harness.build().await;
    services
        .system()
        .perform_update(Some("1.2.3".into()), None)
        .await
        .unwrap();
    let check = operations.preflight.lock().unwrap().take().unwrap();
    assert_eq!(
        check.validate_update("fixture", b"ready").await.unwrap(),
        None
    );
    let notice = check
        .validate_update("fixture", b"repairs")
        .await
        .unwrap()
        .unwrap();
    assert!(notice.contains("0014、0102"));
    for (input, kind, hint) in [
        ("invalid", SystemOperationErrorKind::Invalid, "更换发行包"),
        ("offline", SystemOperationErrorKind::Internal, "数据库连接"),
        ("history", SystemOperationErrorKind::Conflict, "0007"),
        ("schema", SystemOperationErrorKind::Conflict, "example"),
    ] {
        let error = check
            .validate_update("fixture", input.as_bytes())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind);
        assert!(error.message().contains(hint));
        assert!(!error.message().contains("private reason"));
    }
}

#[tokio::test]
async fn system_failure_should_preserve_safe_message_source_and_redaction_marker() {
    let operations = std::sync::Arc::new(RecordingSystemOperations {
        failure: Some(
            SystemOperationError::new(
                gateway_admin::ports::system::SystemOperationErrorKind::Upstream,
                "更新包下载失败",
            )
            .with_source(std::io::Error::other("native transport diagnostic"))
            .redact_sensitive_context(),
        ),
        ..RecordingSystemOperations::default()
    });
    let services = super::AdminHarness::new().system(operations).build().await;
    let error = services.system().version().await.expect_err("host failure");
    assert_eq!(
        error.kind(),
        gateway_admin::model::AdminErrorKind::BadGateway
    );
    assert_eq!(error.message(), "更新包下载失败");
    assert!(!format!("{error} {error:?}").contains("native transport diagnostic"));
    let details = error.error_details().expect("host error details");
    assert!(details.as_str().contains("native transport diagnostic"));
    let details: serde_json::Value = serde_json::from_str(details.as_str()).expect("details JSON");
    assert_eq!(details["redacted"], true);
}

#[tokio::test]
async fn system_update_should_normalize_blank_target_to_latest() {
    let operations = std::sync::Arc::new(RecordingSystemOperations::default());
    let services = super::AdminHarness::new()
        .system(operations.clone())
        .build()
        .await;
    services
        .system()
        .perform_update(Some("   ".to_owned()), None)
        .await
        .expect("perform update");

    assert_eq!(*operations.target.lock().expect("target"), Some(None));
}
