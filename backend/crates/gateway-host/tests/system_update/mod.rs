use std::fs;
mod channels;
mod discovery;
mod swap_paths;
use gateway_admin::model::system::SystemUpdateCheck;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use flate2::{Compression, write::GzEncoder};
use futures::StreamExt as _;
use gateway_admin::model::system::{
    SystemOperationAccepted, SystemOperationKind, SystemOperationStatus, SystemUpdateEventLevel,
    SystemUpdateStatus,
};
use gateway_admin::ports::system::{SystemOperationErrorKind, SystemOperations};
use gateway_core::lifecycle::CancellationToken;
use gateway_host::system_update::{
    ProcessSystemOperations, SystemUpdateConfig, validate_download_url,
};
use sha2::{Digest as _, Sha256};
use tar::{Builder, EntryType, Header};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TARGET_VERSION: &str = "1.9.9";

struct Ready;

struct RejectMigration;

#[async_trait::async_trait]
impl gateway_admin::ports::system::SystemUpdatePreflight for RejectMigration {
    async fn validate_update(
        &self,
        identity: &str,
        manifest: &[u8],
    ) -> Result<Option<String>, gateway_admin::ports::system::SystemOperationError> {
        let binary = hex::encode(Sha256::digest(b"new-binary"));
        assert_eq!(
            identity,
            hex::encode(Sha256::digest(format!("{TARGET_VERSION}:{binary}")))
        );
        assert_eq!(manifest, b"fixture-manifest");
        Err(gateway_admin::ports::system::SystemOperationError::new(
            SystemOperationErrorKind::Conflict,
            "migration conflict",
        ))
    }
}

#[tokio::test]
async fn migration_preflight_rejects_invalid_archive_before_replacement() {
    for (kind, reason) in [
        (ArchiveKind::MissingManifest, "缺少数据库迁移清单"),
        (ArchiveKind::DuplicateManifest, "迁移清单重复或大小无效"),
        (ArchiveKind::OversizedManifest, "迁移清单重复或大小无效"),
    ] {
        let server = MockServer::start().await;
        let fixture = Fixture::new();
        fixture
            .mount_release(&server, TARGET_VERSION, kind, ChecksumKind::Valid)
            .await;
        let status = complete_update(&fixture.service(&server), TARGET_VERSION).await;
        assert_eq!(status.operation.status, SystemOperationStatus::Failed);
        assert!(status.operation.error.unwrap().contains(reason));
        assert_eq!(fs::read(fixture.executable()).unwrap(), b"old-binary");
        assert_eq!(
            fs::read(fixture.web().join("index.html")).unwrap(),
            b"old-web"
        );
    }
}

#[tokio::test]
async fn migration_preflight_failure_preserves_program_and_web_files() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    service
        .perform_update(Some(TARGET_VERSION.into()), None, Arc::new(RejectMigration))
        .await
        .unwrap();
    let status = wait_for_update(&service).await;
    assert_eq!(status.operation.status, SystemOperationStatus::Failed);
    assert_eq!(
        status.operation.error.as_deref(),
        Some("migration conflict")
    );
    assert_eq!(fs::read(fixture.executable()).unwrap(), b"old-binary");
    assert_eq!(
        fs::read(fixture.web().join("index.html")).unwrap(),
        b"old-web"
    );
}

#[async_trait::async_trait]
impl gateway_admin::ports::system::SystemUpdatePreflight for Ready {
    async fn validate_update(
        &self,
        identity: &str,
        manifest: &[u8],
    ) -> Result<Option<String>, gateway_admin::ports::system::SystemOperationError> {
        assert_eq!(identity.len(), 64);
        assert_eq!(manifest, b"fixture-manifest");
        Ok(None)
    }
}
const CROSS_MAJOR_VERSION: &str = "2.0.0";

#[tokio::test]
async fn download_failure_should_not_publish_download_url_in_events_or_status() {
    for diagnostics_result in [None, Some(false), Some(true)] {
        let server = MockServer::start().await;
        let fixture = Fixture::new();
        fixture
            .mount_custom_release(
                &server,
                &format!("{}/archive?token=private-download-sentinel", server.uri()),
                None,
            )
            .await;
        Mock::given(method("GET"))
            .and(path("/archive"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", "https://untrusted.example/archive"),
            )
            .mount(&server)
            .await;
        let service = fixture.service(&server);
        let diagnostics = Arc::new(RecordingDiagnostics {
            reject: diagnostics_result == Some(true),
            ..RecordingDiagnostics::default()
        });
        if diagnostics_result.is_some() {
            service.set_diagnostics(diagnostics.clone());
        }
        let events = service.update_events();
        let status = complete_update(&service, TARGET_VERSION).await;
        assert_eq!(status.operation.status, SystemOperationStatus::Failed);
        assert_eq!(status.operation.error.as_deref(), Some("更新包下载失败"));
        let events = events.collect::<Vec<_>>().await;
        let terminal = events.last().expect("terminal event");
        assert!(terminal.terminal);
        assert_eq!(
            Some(terminal.message.as_str()),
            status.operation.error.as_deref()
        );
        assert!(
            events
                .iter()
                .all(|event| !event.message.contains("private-download-sentinel"))
        );
        assert!(
            !fs::read_to_string(fixture.state())
                .expect("persisted state")
                .contains("private-download-sentinel")
        );
        if diagnostics_result.is_some() {
            let failures = diagnostics.failures.lock().expect("diagnostic failures");
            assert_eq!(failures.len(), 1);
            let failure = &failures[0];
            assert_eq!(failure.operation, "install");
            assert_eq!(failure.correlation_id, status.operation.operation_id);
            let details = failure.details.as_ref().expect("download failure details");
            assert!(!details.as_str().contains("private-download-sentinel"));
            assert!(!details.as_str().contains(&server.uri()));
            let details: serde_json::Value =
                serde_json::from_str(details.as_str()).expect("details JSON");
            assert_eq!(details["redacted"], true);
            assert!(
                details["causes"]["messages"]
                    .as_array()
                    .is_some_and(|messages| !messages.is_empty())
            );
        }
    }
}

#[tokio::test]
async fn update_detail_should_record_decode_failure_while_returning_safe_warning() {
    let server = MockServer::start().await;
    mount_index(&server, fixture_index(TARGET_VERSION)).await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/repos/owner/repository/releases/tags/v{TARGET_VERSION}"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_string("not release JSON"))
        .mount(&server)
        .await;
    let fixture = Fixture::new();
    let service = fixture.service(&server);
    let diagnostics = Arc::new(RecordingDiagnostics::default());
    service.set_diagnostics(diagnostics.clone());

    let detail = service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("failure detail");
    assert_eq!(detail.warning.as_deref(), Some("GitHub 发行信息格式无效"));
    let failures = diagnostics.failures.lock().expect("diagnostic failures");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].operation, "check_release");
    let details = failures[0].details.as_ref().expect("decoding details");
    assert!(details.as_str().contains("expected ident"));
    assert!(!details.as_str().contains(&server.uri()));
}

#[tokio::test]
async fn invalid_update_state_should_keep_raw_details_out_of_public_error() {
    use std::error::Error as _;

    let fixture = Fixture::new();
    fs::write(
        fixture.state(),
        r#"{"operation":{"status":"private-state-sentinel"}}"#,
    )
    .expect("invalid state");
    let service = fixture.service_for_url("http://127.0.0.1:1/repos");
    let error = service.update_status().await.expect_err("invalid state");

    assert_eq!(error.kind(), SystemOperationErrorKind::Internal);
    assert_eq!(error.message(), "系统更新状态文件损坏");
    assert!(!format!("{error} {error:?}").contains("private-state-sentinel"));
    let source = error.source().expect("state decoding error");
    assert!(source.is::<serde_json::Error>());
    assert!(source.to_string().contains("private-state-sentinel"));
}

#[derive(Default)]
struct RecordingDiagnostics {
    failures: std::sync::Mutex<Vec<gateway_core::diagnostics::OperationalFailure>>,
    reject: bool,
}

#[async_trait::async_trait]
impl gateway_core::diagnostics::OperationalDiagnostics for RecordingDiagnostics {
    async fn record_failure(
        &self,
        failure: gateway_core::diagnostics::OperationalFailure,
    ) -> Result<(), gateway_core::error::StoreError> {
        self.failures
            .lock()
            .expect("diagnostic failures")
            .push(failure);
        if self.reject {
            Err(gateway_core::error::StoreError::new(
                gateway_core::error::StoreErrorKind::Unavailable,
            ))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn restart_should_not_shutdown_when_replacement_spawn_fails() {
    let fixture = Fixture::new();
    let mut config = fixture.config("http://127.0.0.1:1/repos");
    config.self_restart_enabled = true;
    config.executable_path = Some(fixture.root.path().join("missing"));
    let shutdown = CancellationToken::new();
    let service = ProcessSystemOperations::new(shutdown.clone(), config);

    assert!(service.restart().await.is_err());
    assert!(!shutdown.is_cancelled());
}

#[tokio::test]
async fn restart_should_request_process_restart_inside_docker() {
    let fixture = Fixture::new();
    let mut config = fixture.config("http://127.0.0.1:1/repos");
    config.self_restart_enabled = true;
    config.deployment_mode = "docker".to_owned();
    let shutdown = CancellationToken::new();
    let service = ProcessSystemOperations::new(shutdown.clone(), config);
    service.restart().await.expect("restart accepted");
    assert_eq!(
        service
            .restart()
            .await
            .expect_err("duplicate restart rejected")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
    assert_eq!(
        service
            .rollback()
            .await
            .expect_err("rollback during restart rejected")
            .kind(),
        SystemOperationErrorKind::Conflict
    );

    tokio::time::timeout(Duration::from_secs(2), shutdown.cancelled())
        .await
        .expect("shutdown requested");
    assert_eq!(
        service
            .restart()
            .await
            .expect_err("shutdown remains exclusive")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
}

#[tokio::test]
async fn restart_should_wait_for_service_release_before_starting_replacement() {
    let fixture = Fixture::new();
    let replacement_marker = fixture.root.path().join("replacement-ran");
    fixture.write_executable("#!/bin/sh\n: > \"${0%/*}/replacement-waiting\"\ncat >/dev/null\n: > \"${0%/*}/replacement-ran\"\n");
    let mut config = fixture.config("http://127.0.0.1:1/repos");
    config.self_restart_enabled = true;
    let shutdown = CancellationToken::new();
    let service = ProcessSystemOperations::new(shutdown.clone(), config);

    assert_eq!(
        service
            .restart()
            .await
            .expect("replacement scheduled")
            .kind(),
        SystemOperationKind::Restart
    );
    tokio::time::timeout(Duration::from_secs(2), shutdown.cancelled())
        .await
        .expect("shutdown requested after spawn");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fixture.root.path().join("replacement-waiting").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replacement waiting for old service");
    assert!(
        !replacement_marker.exists(),
        "new service must wait for resource release"
    );
    drop(service);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !replacement_marker.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replacement executed before fixture cleanup");
}

#[tokio::test]
async fn restart_should_conflict_while_another_system_operation_is_running() {
    let fixture = Fixture::new();
    // 裸 TCP 监听不回包：update 持有操作锁后停在 release 拉取阶段，accept
    // 信号保证断言时锁一定已被占用。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("release listener");
    let api_base = format!("http://{}/repos", listener.local_addr().expect("addr"));
    let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
    let upstream = tokio::spawn(async move {
        let connection = listener.accept().await;
        let _ = connected_tx.send(());
        tokio::time::sleep(Duration::from_secs(30)).await;
        drop(connection);
    });
    let mut config = fixture.config(&api_base);
    config.self_restart_enabled = true;
    config.deployment_mode = "docker".to_owned();
    let shutdown = CancellationToken::new();
    let service = Arc::new(ProcessSystemOperations::new(shutdown.clone(), config));
    let update = tokio::spawn({
        let service = Arc::clone(&service);
        async move {
            service
                .perform_update(
                    Some(TARGET_VERSION.to_owned()),
                    None,
                    std::sync::Arc::new(Ready),
                )
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), connected_rx)
        .await
        .expect("update reaches release fetch while holding the operation lock")
        .expect("connected signal");

    let error = service.restart().await.expect_err("restart during update");
    assert_eq!(error.kind(), SystemOperationErrorKind::Conflict);
    assert!(!shutdown.is_cancelled());

    update.await.expect("request").expect("accepted");
    assert!(fixture.lock().exists());
    upstream.abort();
    assert_eq!(
        wait_for_update(&service).await.operation.status,
        SystemOperationStatus::Failed
    );
    service.restart().await.expect("restart after lock release");
}

#[tokio::test]
async fn rollback_should_restore_binary_web_and_version_state() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(fixture.web(), fs::Permissions::from_mode(0o555)).unwrap();
    }
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::create_dir_all(fixture.web().join("assets")).unwrap();
        fs::write(fixture.web().join("assets/new.js"), "new asset").unwrap();
        fs::set_permissions(
            fixture.web().join("assets"),
            fs::Permissions::from_mode(0o550),
        )
        .unwrap();
        fs::set_permissions(fixture.web(), fs::Permissions::from_mode(0o555)).unwrap();
    }
    service.rollback().await.expect("rollback");

    assert_eq!(
        fs::read(fixture.executable()).expect("binary"),
        b"old-binary"
    );
    assert_eq!(
        fs::read(fixture.web().join("index.html")).expect("web"),
        b"old-web"
    );
    assert_eq!(
        service
            .update_status()
            .await
            .expect("status")
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(fixture.web()).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }
    // The rolled-back backup is also read-only, including nested assets.
    // A subsequent update must clean it without changing the restored backup modes.
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );
    assert_eq!(
        fs::read(fixture.web().join("index.html")).unwrap(),
        b"new-web"
    );
}

#[tokio::test]
async fn update_detail_should_fallback_to_cache_when_refresh_fetch_fails() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture.mount_release_once(&server, TARGET_VERSION).await;
    let service = fixture.service(&server);
    service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("prime cache");

    assert_eq!(
        service
            .update_detail(
                gateway_admin::model::system::SystemUpdateCheck::Refresh,
                None
            )
            .await
            .expect("cached fallback")
            .latest_version
            .as_deref(),
        Some(TARGET_VERSION)
    );
}

#[tokio::test]
async fn update_detail_should_offer_indexed_prerelease_on_requested_beta_channel() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    mount_release_json(
        &server,
        "1.1.0-beta.1",
        available_assets("1.1.0-beta.1"),
        None,
    )
    .await;
    let config = fixture.config(&format!("{}/repos", server.uri()));
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);

    let detail = service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            Some(gateway_admin::model::system::SystemUpdateChannel::Beta),
        )
        .await
        .expect("detail");
    assert_eq!(detail.latest_version.as_deref(), Some("1.1.0-beta.1"));
    assert!(detail.has_update);
    let paths: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect();
    assert_eq!(
        paths,
        [
            INDEX_PATH,
            "/repos/owner/repository/releases/tags/v1.1.0-beta.1"
        ]
    );
}

#[tokio::test]
async fn update_detail_should_reject_untrusted_github_api_base() {
    let fixture = Fixture::new();
    let service = ProcessSystemOperations::new(
        CancellationToken::new(),
        fixture.config("https://api.github.example/repos"),
    );

    let detail = service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("safe rejection");
    assert!(!detail.update_supported);
    assert!(detail.warning.is_some() || detail.unsupported_reason.is_some());
}

#[tokio::test]
async fn update_detail_should_keep_source_build_local_without_network_requests() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture.mount_release_once(&server, TARGET_VERSION).await;
    let mut config = fixture.config(&format!("{}/repos", server.uri()));
    config.build_type = "source".to_owned();
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);

    let detail = service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("detail");
    assert_eq!(
        (detail.latest_version, detail.update_supported),
        (None, false)
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn update_detail_should_use_cached_release_when_not_refreshed() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture.mount_release_once(&server, TARGET_VERSION).await;
    let service = fixture.service(&server);
    service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("prime cache");

    assert!(
        service
            .update_detail(
                gateway_admin::model::system::SystemUpdateCheck::Detail,
                None
            )
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn current_release_notes_remain_visible_without_an_available_update() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture.mount_release_once(&server, "1.0.0").await;
    let service = fixture.service(&server);
    let detail = service
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .unwrap();
    assert!(!detail.has_update);
    assert_eq!(detail.notes.as_deref(), Some("notes"));
    assert!(detail.release_url.is_some());
}

#[tokio::test]
async fn update_detail_should_withhold_cross_major_release() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release_once(&server, CROSS_MAJOR_VERSION)
        .await;

    let detail = fixture
        .service(&server)
        .update_detail(
            gateway_admin::model::system::SystemUpdateCheck::Refresh,
            None,
        )
        .await
        .expect("detail");
    assert!(detail.latest_version.is_none());
    assert!(!detail.has_update);
    let paths: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect();
    assert_eq!(paths, [INDEX_PATH]);
}

#[tokio::test]
async fn update_should_reject_cross_major_target_before_fetching_release() {
    let fixture = Fixture::new();
    let service = ProcessSystemOperations::new(
        CancellationToken::new(),
        fixture.config("http://127.0.0.1:1/repos"),
    );

    let error = service
        .perform_update(
            Some(CROSS_MAJOR_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await
        .expect_err("cross-major target must be rejected");
    assert_eq!(error.kind(), SystemOperationErrorKind::Conflict);
    assert_eq!(
        fs::read(fixture.executable()).expect("binary"),
        b"old-binary"
    );
}

#[tokio::test]
async fn update_events_should_close_after_terminal_update_log() {
    let fixture = Fixture::new();
    let mut config = fixture.config("https://api.github.com/repos");
    config.build_type = "source".to_owned();
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);
    let mut events = service.update_events();
    let _ = service
        .perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await;
    let first = events.next().await.expect("terminal event");

    assert_eq!(first.level, SystemUpdateEventLevel::Error);
    assert!(events.next().await.is_none());
}

#[tokio::test]
async fn update_events_should_open_authenticated_sse_stream() {
    let fixture = Fixture::new();
    let mut config = fixture.config("https://api.github.com/repos");
    config.build_type = "source".to_owned();
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);
    let mut stream = service.update_events();
    let _ = service
        .perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await;

    assert!(stream.next().await.is_some());
}

#[tokio::test]
async fn update_events_should_preserve_complete_release_stage_sequence() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    let events = service.update_events();
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );
    let steps = events
        .map(|event| event.step.expect("release update step"))
        .collect::<Vec<_>>()
        .await;

    assert_eq!(
        steps,
        [
            "release",
            "prepare",
            "asset",
            "asset",
            "verify",
            "prepare",
            "download",
            "download",
            "download",
            "checksum",
            "checksum",
            "extract",
            "extract",
            "preflight",
            "preflight",
            "replace",
            "replace",
            "done",
        ]
    );
}

#[tokio::test]
async fn update_events_should_report_download_bytes_and_percent() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    let events = service.update_events();
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );
    let progress = events
        .filter_map(
            |event| async move { event.progress_percent.map(|value| (value, event.message)) },
        )
        .collect::<Vec<_>>()
        .await;

    assert!(progress.iter().any(|(percent, message)| {
        *percent == 100 && message.starts_with("已下载 ") && message.ends_with(" (100%)")
    }));
}

#[tokio::test]
async fn update_should_fail_when_release_checksum_is_missing() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Missing,
        )
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[tokio::test]
async fn update_should_fail_when_release_checksum_mismatches() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Mismatch,
        )
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[tokio::test]
async fn update_should_reject_insecure_release_archive() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_custom_release(&server, "http://github.com/archive", None)
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[tokio::test]
async fn update_should_reject_release_archive_from_untrusted_host() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_custom_release(&server, "https://evil.example/archive", None)
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[test]
fn update_should_trust_github_release_asset_redirect_host() {
    assert!(
        validate_download_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/archive",
            "https://api.github.com/repos",
        )
        .is_ok()
    );
}

#[tokio::test]
async fn update_should_reject_release_archive_with_unsafe_path() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::UnsafePath,
            ChecksumKind::Valid,
        )
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[tokio::test]
async fn update_should_reject_untrusted_github_api_base() {
    let fixture = Fixture::new();
    let service = ProcessSystemOperations::new(
        CancellationToken::new(),
        fixture.config("https://api.github.example/repos"),
    );
    let error = service
        .perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await
        .expect_err("untrusted API rejected");

    assert_eq!(error.kind(), SystemOperationErrorKind::Conflict);
}

#[tokio::test]
async fn update_should_reject_when_confirmed_target_differs_from_remote_latest() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(&server, "1.9.8", ArchiveKind::Safe, ChecksumKind::Valid)
        .await;

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
}

#[tokio::test]
async fn update_should_remove_stale_file_lock_and_continue() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    fs::write(fixture.lock(), "stale").expect("lock");
    fs::File::open(fixture.lock())
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .expect("old mtime");

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded,
    );
}

#[tokio::test]
async fn update_should_replace_local_release_files_with_latest_asset() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );

    assert_eq!(
        fs::read(fixture.executable()).expect("binary"),
        b"new-binary"
    );
    assert_eq!(
        fs::read(fixture.web().join("index.html")).expect("web"),
        b"new-web"
    );
}

#[tokio::test]
async fn inherited_serving_directory_is_used_for_update_and_rollback() {
    for fail_binary_backup in [false, true] {
        let server = MockServer::start().await;
        let fixture = Fixture::new();
        fixture
            .mount_release(
                &server,
                TARGET_VERSION,
                ArchiveKind::Safe,
                ChecksumKind::Valid,
            )
            .await;
        let served = fixture.root.path().join("custom-web");
        fs::create_dir(&served).unwrap();
        fs::write(served.join("index.html"), "served-old").unwrap();
        let mut host: gateway_host::HostConfig = serde_json::from_value(serde_json::json!({
            "listen": {"host": "127.0.0.1", "port": 8080},
            "runtime_data_dir": "runtime",
            "logging": {
                "level": "info", "stdout": true,
                "file": {"enabled": false, "directory": "logs", "max_file_size_mb": 10}
            }
        }))
        .unwrap();
        host.system_update = fixture.config(&format!("{}/repos", server.uri()));
        host.system_update.web_dist_dir = None;
        host.resolve_and_validate(fixture.root.path(), &served)
            .unwrap();
        if fail_binary_backup {
            fs::create_dir(fixture.executable().with_extension("backup")).unwrap();
        }
        let service = ProcessSystemOperations::new(CancellationToken::new(), host.system_update);
        let result = complete_update(&service, TARGET_VERSION).await;
        assert_eq!(
            result.operation.status == SystemOperationStatus::Failed,
            fail_binary_backup
        );
        assert_eq!(
            fs::read_to_string(served.join("index.html")).unwrap(),
            if fail_binary_backup {
                "served-old"
            } else {
                "new-web"
            }
        );
        assert_eq!(
            fs::read(fixture.web().join("index.html")).unwrap(),
            b"old-web"
        );
    }
}

#[tokio::test]
async fn update_should_replace_web_assets_across_filesystems() {
    let Ok(external) = tempfile::tempdir_in("/dev/shm") else {
        return;
    };
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let mut config = fixture.config(&format!("{}/repos", server.uri()));
    let web_dist = external.path().join("dist");
    config.web_dist_dir = Some(web_dist.clone());
    fs::create_dir_all(&web_dist).expect("web dir");
    fs::write(web_dist.join("index.html"), "old-web").expect("web");
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);
    assert_eq!(
        complete_update(&service, TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Succeeded
    );

    assert_eq!(
        fs::read(web_dist.join("index.html")).expect("web"),
        b"new-web"
    );
}

#[tokio::test]
async fn update_should_restore_web_assets_when_binary_backup_fails() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(fixture.web(), fs::Permissions::from_mode(0o555)).unwrap();
    }
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    fs::create_dir(fixture.executable().with_extension("backup")).expect("blocking backup dir");

    assert_eq!(
        complete_update(&fixture.service(&server), TARGET_VERSION)
            .await
            .operation
            .status,
        SystemOperationStatus::Failed,
    );
    assert_eq!(
        fs::read(fixture.web().join("index.html")).expect("web"),
        b"old-web"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(fixture.web()).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }
}

#[tokio::test]
async fn update_status_should_read_local_update_state() {
    let fixture = Fixture::new();
    fs::write(
        fixture.state(),
        r#"{"previousVersion":"1.0.0","currentVersion":"2.0.0","operation":{"operationId":"x","kind":"update","status":"succeeded","targetVersion":"2.0.0","message":"done","error":null,"startedAt":"2026-07-19T00:00:00Z","finishedAt":"2026-07-19T00:01:00Z"}}"#,
    )
    .expect("state");
    let service = ProcessSystemOperations::new(
        CancellationToken::new(),
        fixture.config("https://api.github.com/repos"),
    );

    assert_eq!(
        service
            .update_status()
            .await
            .expect("status")
            .previous_version
            .as_deref(),
        Some("1.0.0")
    );
}

#[tokio::test]
async fn version_should_return_backend_build_metadata() {
    let fixture = Fixture::new();
    let mut config = fixture.config("https://api.github.com/repos");
    config.version = "2.3.4".to_owned();
    config.git_sha = "abc123".to_owned();
    config.update_repository = None;
    let service = ProcessSystemOperations::new(CancellationToken::new(), config);
    let version = service.version().await.expect("version");

    assert_eq!(
        (version.version.as_str(), version.git_sha.as_str()),
        ("2.3.4", "abc123")
    );
}

#[tokio::test]
async fn accepted_update_should_survive_a_lost_http_response() {
    let upstream = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &upstream,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    Mock::given(method("GET"))
        .and(path("/archive"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(release_archive(ArchiveKind::Safe))
                .set_delay(Duration::from_secs(2)),
        )
        .with_priority(1)
        .mount(&upstream)
        .await;
    let service = Arc::new(fixture.service(&upstream));
    let handler_service = Arc::clone(&service);
    let accepted = Arc::new(tokio::sync::Notify::new());
    let handler_accepted = Arc::clone(&accepted);
    let router = axum::Router::new().route(
        "/update",
        axum::routing::post(move || {
            let service = Arc::clone(&handler_service);
            let accepted = Arc::clone(&handler_accepted);
            async move {
                service
                    .perform_update(
                        Some(TARGET_VERSION.to_owned()),
                        None,
                        std::sync::Arc::new(Ready),
                    )
                    .await
                    .expect("accepted");
                accepted.notify_one();
                // 模拟受理响应丢失，客户端断开会取消此 HTTP handler。
                std::future::pending::<String>().await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    let client = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("http://{address}/update"))
            .send()
            .await
    });
    tokio::time::timeout(Duration::from_secs(1), accepted.notified())
        .await
        .expect("accepted before slow download finishes");
    client.abort();
    let _ = client.await;
    assert_eq!(
        service
            .update_status()
            .await
            .expect("running status")
            .operation
            .status,
        SystemOperationStatus::Running
    );
    assert_eq!(
        service
            .perform_update(
                Some(TARGET_VERSION.to_owned()),
                None,
                std::sync::Arc::new(Ready)
            )
            .await
            .expect_err("duplicate update")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
    assert_eq!(
        service
            .rollback()
            .await
            .expect_err("rollback during update")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
    let status = wait_for_update(&service).await;
    assert_eq!(status.operation.status, SystemOperationStatus::Succeeded);
    assert!(status.need_restart);
    assert_eq!(
        fs::read(fixture.executable()).expect("binary"),
        b"new-binary"
    );
    assert!(!fixture.lock().exists());
    assert_eq!(
        service
            .perform_update(
                Some(TARGET_VERSION.to_owned()),
                None,
                std::sync::Arc::new(Ready)
            )
            .await
            .expect_err("restart required")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
    let mut restarted_config = fixture.config(&format!("{}/repos", upstream.uri()));
    restarted_config.version = TARGET_VERSION.to_owned();
    let restarted = ProcessSystemOperations::new(CancellationToken::new(), restarted_config);
    assert!(
        !restarted
            .update_status()
            .await
            .expect("restarted status")
            .need_restart
    );
    server.abort();
}

#[tokio::test]
async fn host_shutdown_should_finish_an_accepted_update_and_release_its_lock() {
    let upstream = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &upstream,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let cancellation = CancellationToken::new();
    let service = ProcessSystemOperations::new(
        cancellation.clone(),
        fixture.config(&format!("{}/repos", upstream.uri())),
    );
    // 在后台任务第一次 poll 之前触发关闭，覆盖受理后的生命周期交接。
    service
        .perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await
        .expect("accepted");
    cancellation.cancel();
    let status = wait_for_update(&service).await;
    assert_eq!(status.operation.status, SystemOperationStatus::Failed);
    assert!(status.operation.error.expect("reason").contains("中断"));
    assert!(!fixture.lock().exists());
    assert_eq!(
        fs::read(fixture.executable()).expect("binary"),
        b"old-binary"
    );
}

#[test]
fn dropped_update_task_should_persist_failure_even_before_its_first_poll() {
    let fixture = Fixture::new();
    let service = fixture.service_for_url("http://127.0.0.1:1/repos");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(service.perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        ))
        .expect("accepted");
    drop(runtime);
    let status: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.state()).expect("state")).expect("JSON");
    assert_eq!(status["operation"]["status"], "failed");
    assert!(status["operation"]["finishedAt"].is_string());
    assert!(!fixture.lock().exists());
}

#[tokio::test]
async fn status_should_recover_abandoned_running_state_without_stealing_a_live_lock() {
    let fixture = Fixture::new();
    fs::write(fixture.state(), r#"{"currentVersion":"1.0.0","operation":{"operationId":"abandoned","kind":"update","status":"running","targetVersion":"1.9.9"}}"#).expect("state");
    fs::write(fixture.lock(), "another process").expect("live lock");
    let service = fixture.service_for_url("http://127.0.0.1:1/repos");
    assert_eq!(
        service
            .update_status()
            .await
            .expect("locked status")
            .operation
            .status,
        SystemOperationStatus::Running
    );
    fs::remove_file(fixture.lock()).expect("release abandoned lock");
    let status = service.update_status().await.expect("recovered status");
    assert_eq!(status.operation.status, SystemOperationStatus::Failed);
    assert!(status.operation.finished_at.is_some());
    assert_eq!(status.operation.operation_id.as_deref(), Some("abandoned"));
}

#[tokio::test]
async fn terminal_event_should_only_be_visible_after_status_is_persisted() {
    let upstream = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &upstream,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Mismatch,
        )
        .await;
    let service = fixture.service(&upstream);
    let mut events = service.update_events();
    let SystemOperationAccepted::Update { operation_id, .. } = service
        .perform_update(
            Some(TARGET_VERSION.to_owned()),
            None,
            std::sync::Arc::new(Ready),
        )
        .await
        .expect("accepted")
    else {
        panic!("update")
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.next().await {
            assert_eq!(event.operation_id.as_deref(), Some(operation_id.as_str()));
            if event.terminal {
                let status = service.update_status().await.expect("terminal status");
                assert_eq!(status.operation.status, SystemOperationStatus::Failed);
                assert!(status.operation.finished_at.is_some());
                return;
            }
        }
        panic!("missing terminal event");
    })
    .await
    .expect("terminal event");
}

async fn wait_for_update(service: &ProcessSystemOperations) -> SystemUpdateStatus {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = service.update_status().await.expect("update status");
            if status.operation.status != SystemOperationStatus::Running {
                assert!(status.operation.finished_at.is_some(), "terminal timestamp");
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("update reaches terminal state")
}

async fn complete_update(service: &ProcessSystemOperations, target: &str) -> SystemUpdateStatus {
    let SystemOperationAccepted::Update { operation_id, .. } = service
        .perform_update(Some(target.to_owned()), None, std::sync::Arc::new(Ready))
        .await
        .expect("update accepted")
    else {
        panic!("expected update operation")
    };
    let status = wait_for_update(service).await;
    assert_eq!(
        status.operation.operation_id.as_deref(),
        Some(operation_id.as_str())
    );
    status
}

struct Fixture {
    root: tempfile::TempDir,
}

#[cfg(unix)]
impl Drop for Fixture {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;

        // 发行包和回滚备份可能包含只读目录，断言完成后让 TempDir 能删除里面的文件
        // 只遍历夹具内的目录，不跟随符号链接，也不更改文件或硬链接的权限
        let mut dirs = vec![self.root.path().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let path = entry.path();
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
                    dirs.push(path);
                }
            }
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("system update root");
        let fixture = Self { root };
        fixture.write_executable("old-binary");
        fs::create_dir_all(fixture.web()).expect("web dir");
        fs::write(fixture.web().join("index.html"), "old-web").expect("web");
        fixture
    }

    fn executable(&self) -> PathBuf {
        self.root.path().join("codex-proxy-rs")
    }

    fn web(&self) -> PathBuf {
        self.root.path().join("web/dist")
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("update-state.json")
    }

    fn lock(&self) -> PathBuf {
        self.root.path().join("update.lock")
    }

    fn write_executable(&self, content: &str) {
        fs::write(self.executable(), content).expect("binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(self.executable(), fs::Permissions::from_mode(0o755))
                .expect("permissions");
        }
    }

    fn config(&self, api_base: &str) -> SystemUpdateConfig {
        SystemUpdateConfig {
            version: "1.0.0".to_owned(),
            git_sha: "test-sha".to_owned(),
            build_time: "2026-07-19T00:00:00Z".to_owned(),
            deployment_mode: "binary".to_owned(),
            build_type: "release".to_owned(),
            update_channel: "stable".to_owned(),
            update_repository: Some("owner/repository".to_owned()),
            github_api_base: api_base.to_owned(),
            executable_path: Some(self.executable()),
            web_dist_dir: Some(self.web()),
            update_state_file: self.state(),
            update_lock_file: self.lock(),
            update_temp_dir: self.root.path().join("tmp"),
            self_restart_enabled: false,
        }
    }

    fn service(&self, server: &MockServer) -> ProcessSystemOperations {
        self.service_for_url(&format!("{}/repos", server.uri()))
    }

    fn service_for_url(&self, api_base: &str) -> ProcessSystemOperations {
        ProcessSystemOperations::new(CancellationToken::new(), self.config(api_base))
    }

    async fn mount_release(
        &self,
        server: &MockServer,
        version: &str,
        archive_kind: ArchiveKind,
        checksum_kind: ChecksumKind,
    ) {
        let archive = release_archive(archive_kind);
        let name = archive_name(version);
        let checksum = match checksum_kind {
            ChecksumKind::Valid => format!("{}  {name}\n", hex::encode(Sha256::digest(&archive))),
            ChecksumKind::Mismatch => format!("{}  {name}\n", "0".repeat(64)),
            ChecksumKind::Missing => String::new(),
        };
        let checksum_asset = (!matches!(checksum_kind, ChecksumKind::Missing)).then(|| {
            serde_json::json!({
                "name": "checksums.txt",
                "browser_download_url": format!("{}/checksums", server.uri()),
                "size": checksum.len(),
            })
        });
        let mut assets = vec![serde_json::json!({
            "name": name,
            "browser_download_url": format!("{}/archive", server.uri()),
            "size": archive.len(),
        })];
        assets.extend(checksum_asset);
        mount_release_json(server, version, assets, None).await;
        Mock::given(method("GET"))
            .and(path("/archive"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(archive))
            .mount(server)
            .await;
        if !checksum.is_empty() {
            Mock::given(method("GET"))
                .and(path("/checksums"))
                .respond_with(ResponseTemplate::new(200).set_body_string(checksum))
                .mount(server)
                .await;
        }
    }

    async fn mount_release_once(&self, server: &MockServer, version: &str) {
        mount_release_json(server, version, available_assets(version), Some(1)).await;
    }

    async fn mount_custom_release(
        &self,
        server: &MockServer,
        archive_url: &str,
        checksum_url: Option<&str>,
    ) {
        let archive = release_archive(ArchiveKind::Safe);
        let name = archive_name(TARGET_VERSION);
        let mut assets = vec![serde_json::json!({
            "name": name,
            "browser_download_url": archive_url,
            "size": archive.len(),
        })];
        if let Some(checksum_url) = checksum_url {
            assets.push(serde_json::json!({
                "name": "checksums.txt",
                "browser_download_url": checksum_url,
                "size": 64 + 2 + name.len() + 1,
            }));
        } else {
            assets.push(serde_json::json!({
                "name": "checksums.txt",
                "browser_download_url": format!("{}/checksums", server.uri()),
                "size": 64 + 2 + name.len() + 1,
            }));
        }
        mount_release_json(server, TARGET_VERSION, assets, None).await;
        if checksum_url.is_none() {
            Mock::given(path("/checksums"))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                    "{}  {}\n",
                    hex::encode(Sha256::digest(&archive)),
                    name
                )))
                .mount(server)
                .await;
        }
    }
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    Safe,
    UnsafePath,
    MissingManifest,
    DuplicateManifest,
    OversizedManifest,
}

#[derive(Clone, Copy)]
enum ChecksumKind {
    Valid,
    Mismatch,
    Missing,
}

fn release_archive(kind: ArchiveKind) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut tar = Builder::new(encoder);
    append_file(&mut tar, "codex-proxy-rs", b"new-binary", false);
    let manifest = "migration-manifest.json";
    match kind {
        ArchiveKind::MissingManifest => {}
        ArchiveKind::OversizedManifest => {
            append_file(&mut tar, manifest, &vec![0; 1024 * 1024 + 1], false)
        }
        ArchiveKind::DuplicateManifest => {
            append_file(&mut tar, manifest, b"fixture-manifest", false);
            append_file(
                &mut tar,
                "codex-proxy-rs/migration-manifest.json",
                b"fixture-manifest",
                false,
            );
        }
        ArchiveKind::Safe | ArchiveKind::UnsafePath => {
            append_file(&mut tar, manifest, b"fixture-manifest", false)
        }
    }
    append_file(&mut tar, "web/dist/index.html", b"new-web", false);
    if matches!(kind, ArchiveKind::UnsafePath) {
        append_file(&mut tar, "safe", b"escape", true);
    }
    let encoder = tar.into_inner().expect("tar");
    encoder.finish().expect("gzip")
}

fn append_file(tar: &mut Builder<GzEncoder<Vec<u8>>>, name: &str, data: &[u8], unsafe_path: bool) {
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o755);
    header.set_size(u64::try_from(data.len()).expect("size"));
    header.set_path(name).expect("path");
    if unsafe_path {
        let bytes = header.as_mut_bytes();
        bytes[..100].fill(0);
        bytes[..9].copy_from_slice(b"../escape");
    }
    header.set_cksum();
    tar.append(&header, data).expect("append");
}

fn archive_name(version: &str) -> String {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    format!("codex-proxy-rs_{version}_{os}_{arch}.tar.gz")
}

async fn mount_release_json(
    server: &MockServer,
    version: &str,
    assets: Vec<serde_json::Value>,
    times: Option<u64>,
) {
    mount_index(server, fixture_index(version)).await;
    let mock = Mock::given(method("GET"))
        .and(path(format!(
            "/repos/owner/repository/releases/tags/v{version}"
        )))
        .respond_with(release_response(version, assets));
    match times {
        Some(n) => mock.up_to_n_times(n).mount(server).await,
        None => mock.mount(server).await,
    }
}

const BUILD_VERSION: &str = "4.0.0-beta.1";
const INDEX_PATH: &str = "/owner/repository/refs/heads/main/release/version.yaml";

fn available_assets(version: &str) -> Vec<serde_json::Value> {
    [archive_name(version), "checksums.txt".to_owned()].into_iter()
        .map(|name| serde_json::json!({"name":name,"size":128,"browser_download_url":"https://github.com/owner/repository/releases/download/test/file"})).collect()
}

fn fixture_index(version: &str) -> serde_json::Value {
    let major = version.split('.').next().unwrap();
    let base = version.split('-').next().unwrap();
    serde_json::json!({"version":BUILD_VERSION, "published": {major: {"stable": version,"beta":version,"rc":version,"alpha":version,"exp":{base: version}}}})
}

async fn mount_index(server: &MockServer, index: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(INDEX_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_json(index))
        .mount(server)
        .await;
}

fn release_response(version: &str, assets: Vec<serde_json::Value>) -> ResponseTemplate {
    let prerelease = !semver::Version::parse(version)
        .expect("version")
        .pre
        .is_empty();
    let release = serde_json::json!({
        "draft": false, "tag_name": format!("v{version}"),
        "name": format!("Release {version}"),
        "body": "notes",
        "html_url": "https://github.com/owner/repository/releases/latest",
        "prerelease": prerelease,
        "published_at": "2026-07-19T00:00:00Z",
        "assets": assets,
    });
    ResponseTemplate::new(200).set_body_json(release)
}

#[tokio::test]
async fn archive_is_the_last_remote_request_before_activation() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_release(
            &server,
            TARGET_VERSION,
            ArchiveKind::Safe,
            ChecksumKind::Valid,
        )
        .await;
    let service = fixture.service(&server);
    let installed = complete_update(&service, TARGET_VERSION).await;
    assert_eq!(installed.operation.status, SystemOperationStatus::Succeeded);
    assert!(installed.need_restart);
    // 从磁盘恢复和探测新版本同样不能在下载之后依赖 GitHub
    let mut config = fixture.config(&format!("{}/repos", server.uri()));
    config.version = TARGET_VERSION.to_owned();
    let activated = ProcessSystemOperations::new(CancellationToken::new(), config);
    assert_eq!(activated.version().await.unwrap().version, TARGET_VERSION);
    assert!(!activated.update_status().await.unwrap().need_restart);
    let requests = server.received_requests().await.unwrap();
    let paths: Vec<_> = requests.iter().map(|req| req.url.path()).collect();
    assert_eq!(
        paths,
        [
            INDEX_PATH,
            &format!("/repos/owner/repository/releases/tags/v{TARGET_VERSION}"),
            "/checksums",
            "/archive"
        ]
    );
}

#[tokio::test]
async fn rate_limited_checksums_leave_the_package_undownloaded_and_installation_untouched() {
    let server = MockServer::start().await;
    let fixture = Fixture::new();
    fixture
        .mount_custom_release(
            &server,
            &format!("{}/archive", server.uri()),
            Some(&format!("{}/limited-checksums", server.uri())),
        )
        .await;
    Mock::given(path("/limited-checksums"))
        .respond_with(ResponseTemplate::new(429))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/archive"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let status = complete_update(&fixture.service(&server), TARGET_VERSION).await;
    assert_eq!(status.operation.status, SystemOperationStatus::Failed);
    assert!(status.operation.error.unwrap().contains("HTTP 429"));
    assert_eq!(fs::read(fixture.executable()).unwrap(), b"old-binary");
    assert!(!status.need_restart);
}

#[tokio::test]
async fn version_should_distinguish_same_version_service_instances() {
    let fixture = Fixture::new();
    let config = fixture.config("http://127.0.0.1:1/repos");
    let service = ProcessSystemOperations::new(CancellationToken::new(), config.clone());
    let version = service.version().await.expect("version");
    assert!(!version.instance_id.is_empty());
    assert_eq!(
        service
            .clone()
            .version()
            .await
            .expect("same instance")
            .instance_id,
        version.instance_id
    );

    let replacement = ProcessSystemOperations::new(CancellationToken::new(), config);
    let restarted = replacement.version().await.expect("new instance");
    assert_eq!(restarted.version, version.version);
    assert_ne!(restarted.instance_id, version.instance_id);
}

#[tokio::test]
async fn version_should_report_restart_disabled_when_host_rejects_it() {
    let fixture = Fixture::new();
    let mut config = fixture.config("http://127.0.0.1:1/repos");
    config.self_restart_enabled = false;
    let shutdown = CancellationToken::new();
    let service = ProcessSystemOperations::new(shutdown.clone(), config);
    assert!(!service.version().await.expect("version").restart_supported);
    assert_eq!(
        service
            .restart()
            .await
            .expect_err("restart disabled")
            .kind(),
        SystemOperationErrorKind::Conflict
    );
    assert!(!shutdown.is_cancelled());
}
