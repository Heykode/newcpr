use axum::http::{HeaderMap, HeaderValue, StatusCode, header, header::AUTHORIZATION};
use tower::ServiceExt;

use gateway_api::openai::auth::{
    ClientApiKeyAuthError, bearer_client_api_key, identify_codex_client,
};
use gateway_core::policy::CodexClientKind;

#[test]
fn bearer_client_api_key_should_reject_missing_authorization() {
    assert_eq!(
        bearer_client_api_key(&HeaderMap::new()),
        Err(ClientApiKeyAuthError::MissingAuthorization)
    );
}

#[test]
fn actor_authorization_marker_should_not_replace_client_api_key() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("proxy-managed"),
    );

    assert_eq!(
        bearer_client_api_key(&headers),
        Err(ClientApiKeyAuthError::MissingAuthorization)
    );
}

#[test]
fn actor_authorization_marker_should_preserve_existing_bearer_authentication() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("proxy-managed"),
    );
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer sk_client"));

    assert_eq!(bearer_client_api_key(&headers), Ok("sk_client"));
}

#[test]
fn bearer_client_api_key_should_reject_non_utf8_authorization() {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_bytes(&[0xff]).expect("opaque header value"),
    );

    assert_eq!(
        bearer_client_api_key(&headers),
        Err(ClientApiKeyAuthError::MalformedAuthorization)
    );
}

#[test]
fn bearer_client_api_key_should_require_exact_bearer_scheme() {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("bearer sk_client"));

    assert_eq!(
        bearer_client_api_key(&headers),
        Err(ClientApiKeyAuthError::MalformedAuthorization)
    );
}

#[test]
fn bearer_client_api_key_should_reject_empty_bearer_token() {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer    "));

    assert_eq!(
        bearer_client_api_key(&headers),
        Err(ClientApiKeyAuthError::MalformedAuthorization)
    );
}

#[test]
fn bearer_client_api_key_should_reject_non_gateway_key_prefix() {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer xai-secret"));

    assert_eq!(
        bearer_client_api_key(&headers),
        Err(ClientApiKeyAuthError::InvalidKeyFormat)
    );
}

#[test]
fn bearer_client_api_key_should_return_trimmed_gateway_key() {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer   sk_client_secret   "),
    );

    assert_eq!(bearer_client_api_key(&headers), Ok("sk_client_secret"));
}

#[test]
fn client_auth_failure_reasons_should_be_stable_and_secret_free() {
    assert_eq!(
        [
            ClientApiKeyAuthError::MissingAuthorization,
            ClientApiKeyAuthError::MalformedAuthorization,
            ClientApiKeyAuthError::InvalidKeyFormat,
            ClientApiKeyAuthError::InvalidKey,
            ClientApiKeyAuthError::RuntimeUnavailable,
        ]
        .map(ClientApiKeyAuthError::reason),
        [
            "missing_authorization",
            "malformed_authorization",
            "invalid_key_format",
            "invalid_key",
            "runtime_unavailable",
        ]
    );
}

#[tokio::test]
async fn codex_only_requires_a_recognized_client_even_without_minimum_versions() {
    let router = super::api_router(super::models::ModelsExecution::with_codex_policy(
        true, None, None,
    ))
    .await;
    for (agent, expected) in [
        (None, StatusCode::FORBIDDEN),
        (Some("curl/8.14.1"), StatusCode::FORBIDDEN),
        (Some("custom-codex-tui/0.179.0"), StatusCode::FORBIDDEN),
        (Some("NotCodex Desktop/0.179.0"), StatusCode::FORBIDDEN),
        (Some("Codex DesktopFake/0.179.0"), StatusCode::FORBIDDEN),
        (Some("codex_exec/0.179.0"), StatusCode::OK),
        (Some("Codex Desktop/0.179.0"), StatusCode::OK),
    ] {
        let mut request = axum::http::Request::get("/v1/models")
            .header(AUTHORIZATION, "Bearer sk_models_test")
            .header("version", "26.825.51511");
        if let Some(agent) = agent {
            request = request.header(header::USER_AGENT, agent);
        }
        let response = router
            .clone()
            .oneshot(request.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{agent:?}");
        if expected == StatusCode::FORBIDDEN {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"], "codex_client_required");
        }
    }
    let response = router
        .oneshot(
            axum::http::Request::get("/v1/models")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn desktop_headers_should_take_precedence_over_embedded_cli_marker() {
    let mut headers = HeaderMap::new();
    headers.insert("originator", HeaderValue::from_static("Codex Desktop"));
    headers.insert("version", HeaderValue::from_static("26.825.6671"));
    headers.insert(
        "user-agent",
        HeaderValue::from_static("codex_cli_rs/0.39.0 terminal (Codex Desktop; 26.1.0)"),
    );

    let identified = identify_codex_client(&headers).expect("recognized desktop");

    assert_eq!(identified.kind(), CodexClientKind::Desktop);
    assert_eq!(
        identified.version().map(ToString::to_string).as_deref(),
        Some("26.825.6671")
    );
}

#[test]
fn desktop_should_use_app_suffix_when_version_repeats_core() {
    const CORE: &str = "0.179.0-alpha.5.1";
    const APP: &str = "26.1215.41732";
    for (core, header, suffix, expected) in [
        (CORE, CORE, APP, Some(APP)),
        (CORE, CORE, "dev", None),
        (CORE, "0.180.0", APP, Some("0.180.0")),
        (CORE, "26.1.0", APP, Some("26.1.0")),
        (CORE, "dev", APP, None),
        ("dev", "dev", APP, None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("version", HeaderValue::from_static(header));
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&format!(
                "Codex Desktop/{core} (Mac OS 27.3.0; arm64) unknown (Codex Desktop; {suffix})"
            ))
            .unwrap(),
        );
        let client = identify_codex_client(&headers).expect("recognized desktop");
        assert_eq!(client.kind(), CodexClientKind::Desktop);
        assert_eq!(
            client.version().map(ToString::to_string).as_deref(),
            expected
        );
    }
}

#[test]
fn desktop_hosted_tui_should_use_core_unless_a_desktop_version_is_supplied() {
    for (core, version_header, kind, version) in [
        ("0.170.0", None, CodexClientKind::Cli, Some("0.170.0")),
        (
            "0.170.0",
            Some("0.170.0"),
            CodexClientKind::Cli,
            Some("0.170.0"),
        ),
        ("invalid", None, CodexClientKind::Cli, None),
        (
            "0.170.0",
            Some("26.1023.51421"),
            CodexClientKind::Desktop,
            Some("26.1023.51421"),
        ),
        ("0.170.0", Some("invalid"), CodexClientKind::Desktop, None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("originator", HeaderValue::from_static("Codex Desktop"));
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&format!(
                "Codex Desktop/{core} (Ubuntu 26.4.0; aarch64) xterm-256color (codex-tui; 0.169.0)"
            ))
            .unwrap(),
        );
        if let Some(value) = version_header {
            headers.insert("version", HeaderValue::from_static(value));
        }
        let client = identify_codex_client(&headers).unwrap();
        assert_eq!(client.kind(), kind);
        assert_eq!(
            client.version().map(ToString::to_string).as_deref(),
            version
        );
    }
}

#[test]
fn official_core_clients_should_use_the_core_version_instead_of_the_app_suffix() {
    for product in [
        "codex_cli_rs",
        "codex-cli",
        "codex-tui",
        "codex_exec",
        "codex_vscode",
        "codex_sdk_ts",
        "codex_python_sdk",
        "codex-app-server",
        "codex-app-server-sdk",
        "codex_mcp_server",
        "CoDeX-TuI",
    ] {
        for (version, expected) in [
            (Some("0.158.0"), Some("0.158.0")),
            (
                Some("0.165.0-alpha.1+build.2"),
                Some("0.165.0-alpha.1+build.2"),
            ),
            (Some("not-a-version"), None),
            (Some(""), None),
            (None, None),
        ] {
            let prefix = version.map_or_else(|| product.to_owned(), |v| format!("{product}/{v}"));
            let mut headers = HeaderMap::new();
            headers.insert(
                "user-agent",
                HeaderValue::from_str(&format!(
                    "{prefix} (Mac OS 26.6.2; arm64) Apple_Terminal ({product}; 0.165.0)"
                ))
                .unwrap(),
            );
            let identified = identify_codex_client(&headers).expect("recognized official client");
            assert_eq!(identified.kind(), CodexClientKind::Cli, "{prefix}");
            assert_eq!(
                identified.version().map(ToString::to_string).as_deref(),
                expected,
                "{prefix}"
            );
        }
    }
}

#[test]
fn unknown_codex_like_products_should_not_be_recognized() {
    for product in [
        "custom-codex-tui",
        "codex-tui-custom",
        "codex_cli_rs_custom",
        "codex_python_sdk_custom",
        "my_app",
        "deepseek-harness",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&format!("{product}/0.158.0 (Linux; x86_64)")).unwrap(),
        );
        assert_eq!(identify_codex_client(&headers), None, "{product}");
    }
}

#[test]
fn chatgpt_remote_desktop_without_app_version_should_not_use_a_version_gate() {
    for name in [
        "codex_chatgpt_android_remote",
        "codex_chatgpt_ios_remote",
        "codex_chatgpt_future_os_remote",
    ] {
        for remote_version in ["dev", "1.2.3"] {
            for (product, originator) in [
                ("Codex Desktop", None),
                ("codex_cli_rs", Some("Codex Desktop")),
            ] {
                let mut headers = HeaderMap::new();
                headers.insert(
                    "user-agent",
                    HeaderValue::from_str(&format!(
                        "{product}/0.154.0-alpha.6.2 (Windows 10.0.26200; x86_64) unknown ({name}; {remote_version})"
                    ))
                    .unwrap(),
                );
                if let Some(originator) = originator {
                    headers.insert("originator", HeaderValue::from_static(originator));
                }
                let client = identify_codex_client(&headers).expect("recognized remote client");
                assert_eq!(client.kind(), CodexClientKind::ChatGptRemote);
                assert!(client.version().is_none());
            }
        }
    }
}

#[test]
fn desktop_should_require_a_complete_exact_client_suffix() {
    for suffix in [
        "(codex_chatgpt_android_remote_extra; dev)",
        "(unofficial_codex_chatgpt_ios_remote; dev)",
        "(codex_chatgpt__remote; dev)",
        "(codex_chatgpt_remote; dev)",
        "(codex_chatgpt_future os_remote; dev)",
        "(codex_chatgpt_future;os_remote; dev)",
        "codex_chatgpt_android_remote; dev",
        "(codex_chatgpt_android_remote; dev",
        "(codex_chatgpt_android_remote; dev) trailing",
        "(codex_chatgpt_android_remote; dev) (another_client; dev)",
        "(codex_chatgpt_android_remote; )",
        "(another_client; codex_chatgpt_android_remote)",
        "(Codex Desktop; dev)",
        "(Codex Desktop; ) (codex_chatgpt_android_remote; dev)",
        "(Codex Desktop; invalid) (codex_chatgpt_ios_remote; dev)",
        "(Codex Desktop)",
        "(codex-tui-custom; 0.169.0)",
        "(codex-tui; 0.169.0) trailing",
        "(codex-tui; )",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&format!("Codex Desktop/0.154.0-alpha.6.2 {suffix}")).unwrap(),
        );
        let client = identify_codex_client(&headers).expect("Desktop still requires a version");
        assert_eq!(client.kind(), CodexClientKind::Desktop, "{suffix}");
        assert!(client.version().is_none(), "{suffix}");
    }
}

#[test]
fn chatgpt_remote_desktop_should_preserve_explicit_version_validation() {
    for (value, expected) in [
        (
            HeaderValue::from_static("26.908.70816"),
            Some("26.908.70816"),
        ),
        (HeaderValue::from_static("26.1.0"), Some("26.1.0")),
        (HeaderValue::from_static("dev"), None),
        (HeaderValue::from_static(""), None),
        (HeaderValue::from_bytes(&[0xff]).unwrap(), None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("version", value);
        headers.insert(
            "user-agent",
            HeaderValue::from_static(
                "Codex Desktop/0.154.0-alpha.6.2 (codex_chatgpt_android_remote; dev)",
            ),
        );
        let client = identify_codex_client(&headers).expect("explicit Desktop version");
        assert_eq!(client.kind(), CodexClientKind::Desktop);
        assert_eq!(
            client.version().map(ToString::to_string).as_deref(),
            expected
        );
    }
}

#[test]
fn chatgpt_remote_marker_should_not_override_an_existing_desktop_version_suffix() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_static(
            "Codex Desktop/0.154.0-alpha.6.2 (Codex Desktop; 26.1.0) (codex_chatgpt_ios_remote; dev)",
        ),
    );
    let client = identify_codex_client(&headers).expect("Desktop version remains available");
    assert_eq!(client.version().unwrap().to_string(), "26.1.0");
}

#[test]
fn truncated_product_names_should_not_match_known_clients() {
    for name in ["codex_cli_rs", "Codex Desktop"] {
        let padding = "x".repeat(4096 - name.len() - 1);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_str(&format!("{padding} {name}Extra/0.179.0")).unwrap(),
        );
        assert_eq!(identify_codex_client(&headers), None, "{name}");
    }
}

#[test]
fn truncated_client_suffix_should_not_change_the_desktop_gate() {
    for suffix in [
        " (codex_chatgpt_android_remote; dev)",
        " (codex-tui; 0.169.0)",
    ] {
        let mut user_agent = "Codex Desktop/0.154.0-alpha.6.2 ".to_owned();
        user_agent.push_str(&"x".repeat(4096 - user_agent.len() - suffix.len()));
        user_agent.push_str(suffix);
        user_agent.push_str(" (another_client; dev)");
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_str(&user_agent).unwrap());

        let client =
            identify_codex_client(&headers).expect("incomplete headers still require a version");
        assert_eq!(client.kind(), CodexClientKind::Desktop);
        assert!(client.version().is_none());
    }
}
