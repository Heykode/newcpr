use std::{fs, path::Path};

#[test]
fn manifest_should_depend_only_on_core_protocol_and_http_adapter_layers() {
    let manifest = include_str!("../Cargo.toml");
    let forbidden = [
        "codex-proxy-rs",
        "gateway-store",
        "provider-",
        "redis",
        "reqwest",
        "sqlx",
    ];

    assert!(
        forbidden
            .iter()
            .all(|dependency| !manifest.contains(dependency)),
        "gateway-api manifest contains an infrastructure/provider dependency"
    );
}

#[test]
fn workspace_should_include_gateway_api() {
    let workspace = include_str!("../../../Cargo.toml");

    assert!(workspace.contains("\"crates/gateway-api\""));
}

#[test]
fn source_tree_should_match_frozen_machine_manifest() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut actual = rust_files(&root.join("src"));
    actual.sort();
    let mut expected = vec![
        "src/admin/account_groups.rs",
        "src/admin/accounts/credentials.rs",
        "src/admin/accounts/devices.rs",
        "src/admin/accounts/handlers.rs",
        "src/admin/accounts/import_tasks.rs",
        "src/admin/accounts/mod.rs",
        "src/admin/accounts/presenter.rs",
        "src/admin/accounts/schedules.rs",
        "src/admin/accounts/wire.rs",
        "src/admin/auth.rs",
        "src/admin/backups.rs",
        "src/admin/client_keys.rs",
        "src/admin/client_key_usage.rs",
        "src/admin/compression.rs",
        "src/admin/egress.rs",
        "src/admin/extract.rs",
        "src/admin/google_profiles.rs",
        "src/admin/group_monitor.rs",
        "src/admin/log_cleanup.rs",
        "src/admin/reset_credits.rs",
        "src/admin/mihomo.rs",
        "src/admin/mod.rs",
        "src/admin/notifications.rs",
        "src/admin/observability/mod.rs",
        "src/admin/observability/export/mod.rs",
        "src/admin/observability/export/archive.rs",
        "src/admin/observability/export/privacy.rs",
        "src/admin/observability/presenter.rs",
        "src/admin/observability/query.rs",
        "src/admin/observability/queues.rs",
        "src/admin/observability/routes.rs",
        "src/admin/observability/search.rs",
        "src/admin/observability/wire.rs",
        "src/admin/outbound_user_agent.rs",
        "src/admin/presenter.rs",
        "src/admin/proxies.rs",
        "src/admin/quality_ops.rs",
        "src/admin/relogin.rs",
        "src/admin/request_capture.rs",
        "src/admin/settings.rs",
        "src/admin/system.rs",
        "src/admin/wire.rs",
        "src/diagnostics.rs",
        "src/health.rs",
        "src/lib.rs",
        "src/time.rs",
        "src/openai/auth.rs",
        "src/openai/chat/http.rs",
        "src/openai/chat/mod.rs",
        "src/openai/chat/delivery.rs",
        "src/openai/compact/mod.rs",
        "src/openai/encoding.rs",
        "src/openai/genai/mod.rs",
        "src/openai/genai/agent_menu.rs",
        "src/openai/genai/error.rs",
        "src/openai/genai/models.rs",
        "src/openai/genai_response.rs",
        "src/openai/error.rs",
        "src/openai/images/http.rs",
        "src/openai/images/mod.rs",
        "src/openai/images/multipart.rs",
        "src/openai/images/stream.rs",
        "src/openai/live/http.rs",
        "src/openai/live/mod.rs",
        "src/openai/live/websocket.rs",
        "src/openai/mod.rs",
        "src/openai/models.rs",
        "src/openai/peer_link/mod.rs",
        "src/openai/peer_link/wire.rs",
        "src/openai/messages.rs",
        "src/openai/messages_response.rs",
        "src/openai/endpoint.rs",
        "src/openai/responses/error.rs",
        "src/openai/responses/http.rs",
        "src/openai/responses/ingress.rs",
        "src/openai/responses/keepalive.rs",
        "src/openai/responses/mod.rs",
        "src/openai/responses/request.rs",
        "src/openai/responses/response.rs",
        "src/openai/responses/websocket/connection/mod.rs",
        "src/openai/responses/websocket/connection/transport.rs",
        "src/openai/responses/websocket/forward.rs",
        "src/openai/responses/websocket/interrupt.rs",
        "src/openai/responses/websocket/mod.rs",
        "src/openai/responses/websocket/protocol.rs",
        "src/openai/router.rs",
        "src/openai/search/http.rs",
        "src/openai/search/mod.rs",
        "src/openai/transcription.rs",
        "src/openai/video.rs",
        "src/openai/service.rs",
    ];
    expected.sort_unstable();

    assert_eq!(actual, expected);
}

#[test]
fn test_tree_should_match_frozen_rust_mirror() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut actual = rust_files(&root.join("tests"));
    actual.sort();
    let mut expected = vec![
        "tests/admin/account_groups.rs",
        "tests/admin/accounts/devices.rs",
        "tests/admin/accounts/handlers.rs",
        "tests/admin/accounts/import_tasks.rs",
        "tests/admin/accounts/mod.rs",
        "tests/admin/accounts/presenter.rs",
        "tests/admin/accounts/schedules.rs",
        "tests/admin/auth.rs",
        "tests/admin/client_keys.rs",
        "tests/admin/compression.rs",
        "tests/admin/egress.rs",
        "tests/admin/errors.rs",
        "tests/admin/mod.rs",
        "tests/admin/notifications.rs",
        "tests/admin/observability/mod.rs",
        "tests/admin/observability/export/mod.rs",
        "tests/admin/observability/query.rs",
        "tests/admin/observability/response.rs",
        "tests/admin/outbound_user_agent.rs",
        "tests/admin/proxies.rs",
        "tests/admin/proxy_capacity.rs",
        "tests/admin/quality_ops.rs",
        "tests/admin/relogin.rs",
        "tests/admin/google_profiles.rs",
        "tests/admin/request_capture.rs",
        "tests/admin/log_cleanup.rs",
        "tests/admin/reset_credits.rs",
        "tests/admin/settings.rs",
        "tests/admin/system.rs",
        "tests/admin/wire.rs",
        "tests/architecture.rs",
        "tests/health.rs",
        "tests/main.rs",
        "tests/openai/auth.rs",
        "tests/openai/compact/mod.rs",
        "tests/openai/diagnostics.rs",
        "tests/openai/genai/mod.rs",
        "tests/openai/genai/contract.rs",
        "tests/openai/genai/models.rs",
        "tests/openai/session.rs",
        "tests/openai/error.rs",
        "tests/openai/images/mod.rs",
        "tests/openai/images/multipart.rs",
        "tests/openai/images/stream.rs",
        "tests/openai/live/mod.rs",
        "tests/openai/live/websocket.rs",
        "tests/openai/mod.rs",
        "tests/openai/models.rs",
        "tests/openai/peer_link/mod.rs",
        "tests/openai/messages.rs",
        "tests/openai/endpoint.rs",
        "tests/openai/responses/http.rs",
        "tests/openai/responses/capacity.rs",
        "tests/openai/responses/chat_official/delivery_parity.rs",
        "tests/openai/responses/chat_official/http.rs",
        "tests/openai/responses/chat_official/lifecycle.rs",
        "tests/openai/responses/chat_official/mod.rs",
        "tests/openai/responses/chat_official/request.rs",
        "tests/openai/responses/chat_official/delivery.rs",
        "tests/openai/responses/chat_official/native_regression.rs",
        "tests/openai/responses/mod.rs",
        "tests/openai/responses/request.rs",
        "tests/openai/responses/scheduling.rs",
        "tests/openai/responses/websocket/connection/mod.rs",
        "tests/openai/responses/websocket/connection/transport.rs",
        "tests/openai/responses/websocket/capture.rs",
        "tests/openai/responses/websocket/client_access.rs",
        "tests/openai/responses/websocket/forward.rs",
        "tests/openai/responses/websocket/interrupt.rs",
        "tests/openai/responses/websocket/mod.rs",
        "tests/openai/responses/websocket/protocol.rs",
        "tests/openai/responses/websocket/retry_budget.rs",
        "tests/openai/responses/websocket/session_protection.rs",
        "tests/openai/router.rs",
        "tests/openai/search/mod.rs",
        "tests/openai/transcription.rs",
        "tests/openai/video.rs",
    ];
    expected.sort_unstable();

    assert_eq!(actual, expected);
}

#[test]
fn admin_routes_should_use_only_get_post_and_static_paths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/admin");
    let mut combined = String::new();
    for path in all_files(&root) {
        if path.extension().and_then(|value| value.to_str()) == Some("rs") {
            combined.push_str(&fs::read_to_string(path).expect("read admin source"));
        }
    }

    assert!(
        !combined.contains("routing::put")
            && !combined.contains("routing::patch")
            && !combined.contains("routing::delete")
            && !combined.contains("/:id")
            && !combined.contains("/{id}")
    );
}

fn rust_files(root: &Path) -> Vec<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    all_files(root)
        .into_iter()
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("rs"))
        .map(|path| {
            path.strip_prefix(manifest)
                .expect("path below manifest")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

fn all_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        for entry in fs::read_dir(path).expect("read architecture directory") {
            let path = entry.expect("read architecture entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}
