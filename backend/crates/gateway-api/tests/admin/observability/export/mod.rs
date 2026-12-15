//! 诊断下载的权限、证据完整性、脱敏与部分失败合同

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use chrono::Utc;
use gateway_admin::model::observability::UsageDetail;
use gateway_api::admin::observability;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::response::usage_record_with_account;
use crate::admin::{AdminTestFixture, AdminTestState};

pub(super) async fn export(
    fixture: &AdminTestFixture,
    query: &str,
    authenticated: bool,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut request = Request::builder()
        .uri(format!("/api/admin/usage/diagnostics/export{query}"))
        .header("x-request-id", "diagnostics-export-test");
    if authenticated {
        request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
    }
    let response = observability::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), 20 * 1024 * 1024)
        .await
        .unwrap();
    let document = if status.is_success() {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&body)).unwrap();
        assert_eq!(archive.len(), 3);
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name("diagnostics.json").unwrap(), &mut data)
            .unwrap();
        serde_json::from_slice(&data).unwrap()
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (status, headers, document)
}

#[tokio::test]
async fn diagnostic_export_requires_admin_and_exactly_one_target() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    assert_eq!(
        export(&fixture, "?errorId=missing", false).await.0,
        StatusCode::UNAUTHORIZED
    );
    for query in [
        "",
        "?requestId=a&errorId=b",
        "?requestId=",
        "?errorId=a&payload=untrusted",
    ] {
        assert_eq!(
            export(&fixture, query, true).await.0,
            StatusCode::BAD_REQUEST,
            "{query}"
        );
    }
    assert_eq!(
        export(&fixture, "?errorId=missing", true).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn diagnostic_export_keeps_retry_evidence_and_original_errors_but_not_credentials() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.raw_upstream_error = Some(json!({
        "causes": ["TLS certificate verification failed", "pool timeout after 5 seconds"],
        "upstream": json!({"error": {"code": "unknown_vendor_failure", "message": "quota exhausted"},
            "headers": {"Authorization": "fixture-authorization", "set-cookie": "fixture-cookie"},
            "access_token": "fixture-access", "refreshToken": "fixture-refresh",
        }).to_string(),
        "endpoint": "postgres://fixture-user:<fixture-password>@database.invalid:5432/main",
        "message": "connect failed: Bearer fixture-bearer, retry after 30 seconds",
    }).to_string());
    let mut unrelated = error.clone();
    unrelated.request_id = Some("another-request".into());
    unrelated.message = "unrelated evidence must not leak".into();
    fixture
        .ops_errors
        .lock()
        .unwrap()
        .extend([error, unrelated]);
    let trace = json!({"droppedEvents": 0, "events": [
        {"stage": "request.routed", "data": {"accountPolicy": {"maxAccountRotations": 3}}},
        {"stage": "account.selection", "data": {"candidates": [{"id": "acct_high", "weight": 2}, {"id": "acct_low", "weight": 1}]}},
        {"stage": "attempt.failed", "data": {"kind": "unavailable", "recovery": {"replaySafe": true}}},
        {"stage": "retry.decided", "data": {"phase": "execute", "retryable": false, "clientRetrySuppressed": true, "replayBarrierReached": false}},
    ]});
    fixture.usage_detail.lock().unwrap().replace(UsageDetail {
        replay: None,
        request: usage_record_with_account(
            "req_err",
            "acct_err",
            "private name",
            "fixture@example.invalid",
            "api_key",
            Utc::now(),
        ),
        attempts: Vec::new(),
        trace: Some(trace.clone()),
        related_requests: Vec::new(),
    });
    let (status, headers, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=diagnostics.zip"
    );
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(file["schemaVersion"], 5);
    assert_eq!(file["requests"][0]["evidence"]["trace"], trace);
    assert_eq!(
        file["requests"][0]["evidence"]["incidentConfiguration"]["revision"],
        1
    );
    let details = &file["requests"][0]["errors"][0]["rawUpstreamError"];
    assert_eq!(
        details["upstream"]["error"]["code"],
        "unknown_vendor_failure"
    );
    assert_eq!(details["causes"][0], "TLS certificate verification failed");
    assert_eq!(file["requests"][0]["errors"][0]["accountId"], "acct_err");
    assert!(
        file["availability"]["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gap| gap["section"] == "environment")
    );
    let text = file.to_string();
    for marker in [
        "fixture-authorization",
        "fixture-cookie",
        "fixture-access",
        "fixture-refresh",
        "fixture-password",
        "fixture-user",
        "fixture-bearer",
        "fixture@example.invalid",
        "private name",
        "unrelated evidence must not leak",
        "203.0.113.8",
    ] {
        assert!(!text.contains(marker), "leaked {marker}");
    }
    assert!(text.contains("retry after 30 seconds"));
}

#[tokio::test]
async fn background_error_exports_without_fabricating_a_model_request() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.source = "ops_event".into();
    error.request_id = None;
    error.component = "worker".into();
    error.raw_upstream_error =
        Some(json!({"causes": ["database connection refused"], "upstream": null}).to_string());
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?errorId=err_snapshot", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["requests"], json!([]));
    assert_eq!(file["error"]["requestId"], Value::Null);
    assert_eq!(
        file["error"]["rawUpstreamError"]["causes"][0],
        "database connection refused"
    );
}

#[tokio::test]
async fn error_survives_missing_request_and_nested_credentials_are_redacted() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.raw_upstream_error = Some(json!({
        "cookies": "Cookie: a=fixture-cookie-a; b=fixture-cookie-b\nupstream timeout",
        "uri": "https://provider.invalid/path?api_key=fixture-query&model=gpt-test",
        "headers": [["Authorization", "fixture-tuple"], {"name": "Cookie", "value": "fixture-header"}],
    }).to_string());
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(file["requests"][0]["evidence"].is_null());
    assert!(
        file["availability"]["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gap| gap["reason"] == "request_detail_unavailable")
    );
    let text = file.to_string();
    for marker in [
        "fixture-cookie-a",
        "fixture-cookie-b",
        "fixture-query",
        "fixture-tuple",
        "fixture-header",
    ] {
        assert!(!text.contains(marker), "leaked {marker}");
    }
    assert!(text.contains("upstream timeout"));
    assert!(text.contains("model=gpt-test"));
}

#[tokio::test]
async fn oversized_error_export_reports_truncation_instead_of_silent_loss() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.source = "ops_event".into();
    error.request_id = None;
    error.message = "诊断文本".repeat(100_000);
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?errorId=err_snapshot", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["exportTruncated"], true);
    assert!(file["redaction"]["truncatedValues"].as_u64().unwrap() > 0);
    assert!(file["error"]["message"]["omittedBytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn related_read_failures_and_limits_keep_primary_evidence() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut related = vec![json!({"requestId": "req_err", "relation": "recovers"})];
    related.extend(
        (0..10).map(
            |index| json!({"requestId": format!("missing_{index}"), "relation": "recovered_by"}),
        ),
    );
    fixture.usage_detail.lock().unwrap().replace(UsageDetail {
        replay: None,
        request: usage_record_with_account(
            "req_err",
            "acct_err",
            "fixture",
            "fixture@example.invalid",
            "api_key",
            Utc::now(),
        ),
        attempts: Vec::new(),
        trace: None,
        related_requests: related,
    });
    fixture
        .ops_errors
        .lock()
        .unwrap()
        .extend((0..130).map(|index| {
            let mut error = ops_error_record();
            error.event_id = format!("error_{index}");
            error
        }));
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["requests"].as_array().unwrap().len(), 8);
    assert_eq!(file["requests"][0]["errors"].as_array().unwrap().len(), 128);
    assert_eq!(
        file["requests"][0]["evidence"]["detail"]["requestId"],
        "req_err"
    );
    assert!(file["requests"][1]["evidence"].is_null());
    let gaps = file["availability"]["gaps"].as_array().unwrap();
    for reason in [
        "related_request_limit",
        "error_record_limit",
        "request_detail_unavailable",
        "not_recorded_or_retained",
    ] {
        assert!(
            gaps.iter().any(|gap| gap["reason"] == reason),
            "missing {reason}"
        );
    }
}

#[tokio::test]
async fn credential_schemas_are_redacted_without_guessing_business_field_names() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    let business = json!({
        "token": {"input": 128, "output": 64},
        "credentials": {"status": "expired", "provider": "openai"},
        "secret": "tool argument name", "clientSecret": "business field description",
        "accountId": "account-correlation", "userId": "user-correlation",
        "planType": "plus", "status": "active", "accessTokenExpiresAt": "2026-10-16T00:00:00Z",
        "error": {"code": "unknown_code", "message": "upstream capacity exceeded"},
    });
    error.raw_upstream_error = Some(json!({
        "business": business,
        "account": {"accessToken": "fixture-access", "refreshToken": "fixture-refresh", "idToken": "fixture-id"},
        "accounts": [{"credentials": {
            "accessToken": "fixture-nested-access", "refreshToken": "fixture-nested-refresh",
            "idToken": "fixture-nested-id", "cookies": [{"name":"oai-did","value":"fixture-cookie-value"}],
        }}],
        "auth": {"OPENAI_API_KEY": "fixture-key", "personal_access_token": "fixture-pat", "tokens": {
            "access_token": "fixture-official-access", "refresh_token": "fixture-official-refresh",
            "id_token": "fixture-official-id", "account_id": "account-correlation",
        }},
    }).to_string());
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    let details = &file["requests"][0]["errors"][0]["rawUpstreamError"];
    assert_eq!(details["business"], business);
    assert_eq!(
        details["accounts"][0]["credentials"]["cookies"],
        "<redacted>"
    );
    assert_eq!(
        details["auth"]["tokens"]["account_id"],
        "account-correlation"
    );
    assert!(!file.to_string().contains("fixture-"));
}

#[tokio::test]
async fn export_budget_keeps_format_target_and_existing_gap_records() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    fixture.usage_detail.lock().unwrap().replace(UsageDetail {
        replay: None,
        request: usage_record_with_account(
            "req_err",
            "acct_err",
            "QA",
            "qa@example.invalid",
            "oauth",
            Utc::now(),
        ),
        attempts: Vec::new(),
        trace: Some(json!({"events": vec![vec![true; 32]; 3500]})),
        related_requests: Vec::new(),
    });
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["schemaVersion"], 5);
    assert_eq!(file["source"], "gateway.diagnostics");
    assert_eq!(file["target"]["requestId"], "req_err");
    assert_eq!(file["exportTruncated"], true);
    let gaps = file["availability"]["gaps"].as_array().unwrap();
    assert!(gaps.iter().any(|gap| gap["reason"] == "export_size_limit"));
    assert!(
        gaps.iter()
            .any(|gap| gap["reason"] == "incident_policy_not_recorded")
    );
    assert!(serde_json::to_vec_pretty(&file).unwrap().len() < 16 * 1024 * 1024);
}

#[tokio::test]
async fn selected_event_is_exported_once_and_shares_the_total_error_budget() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut selected = ops_error_record();
    selected.source = "ops_event".into();
    let mut errors = vec![selected];
    errors.extend((0..129).map(|index| {
        let mut error = ops_error_record();
        error.source = "ops_event".into();
        error.event_id = format!("related_{index}");
        error
    }));
    fixture.ops_errors.lock().unwrap().extend(errors);
    let (status, _, file) = export(&fixture, "?errorId=err_snapshot", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["error"]["id"], "err_snapshot");
    let errors = file["requests"][0]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 127);
    assert!(errors.iter().all(|error| error["id"] != "err_snapshot"));
    assert!(
        file["availability"]["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gap| gap["reason"] == "error_record_limit")
    );
}

#[tokio::test]
async fn inline_authentication_headers_are_redacted_without_losing_error_context() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.raw_upstream_error = Some(json!({
        "headers": "x-api-key: fixture-api-key\nx-oai-is: fixture-session\nx-oai-is-update: fixture-update\nx-oai-attestation: fixture-attestation fixture-attestation-tail\nauthorization: Custom fixture-auth\nproxy-authorization: Custom fixture-proxy\nupstream timeout",
        "message": "access-token=fixture-access; refresh-token=fixture-refresh; model=gpt-test",
    }).to_string());
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    let text = file.to_string();
    for marker in [
        "fixture-api-key",
        "fixture-session",
        "fixture-update",
        "fixture-attestation",
        "fixture-attestation-tail",
        "fixture-auth",
        "fixture-proxy",
        "fixture-access",
        "fixture-refresh",
    ] {
        assert!(!text.contains(marker), "leaked {marker}");
    }
    assert!(text.contains("upstream timeout"));
    assert!(text.contains("model=gpt-test"));
}

#[tokio::test]
async fn google_key_headers_are_redacted_in_structured_export_records() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut error = ops_error_record();
    error.raw_upstream_error = Some(
        json!({
            "objectHeaders": {"X-Goog-Api-Key":"$TEST_GOOGLE_OBJECT"},
            "tupleHeaders": [["x-goog-api-key", "$TEST_GOOGLE_TUPLE"]],
            "namedHeaders": [{"name":"x-goog-api-key", "value":"$TEST_GOOGLE_NAMED"}],
            "inlineHeaders": "x-goog-api-key: $TEST_GOOGLE_INLINE\nupstream timeout",
            "message":"quota unavailable"
        })
        .to_string(),
    );
    fixture.ops_errors.lock().unwrap().push(error);
    let (status, _, file) = export(&fixture, "?requestId=req_err", true).await;
    assert_eq!(status, StatusCode::OK);
    let text = file.to_string();
    assert!(
        !text.contains("$TEST_GOOGLE_"),
        "Google key header values must be redacted"
    );
    assert!(text.contains("quota unavailable"));
    assert!(text.contains("upstream timeout"));
}

fn ops_error_record() -> gateway_admin::model::observability::OpsError {
    use gateway_admin::model::observability::OpsError;
    OpsError {
        provider_account_plan_type: Some("pro".to_owned()),
        provider_account_plan_type_display: Some("Pro".to_owned()),
        client_api_key_name: Some("test-client".to_owned()),
        source: "model_request".to_owned(),
        event_id: "err_snapshot".to_owned(),
        request_id: Some("req_err".to_owned()),
        attempt_index: Some(1),
        client_api_key_ref: Some("key_err".to_owned()),
        component: "model_request".to_owned(),
        operation: "responses".to_owned(),
        protocol: Some("openai".to_owned()),
        client_transport: Some("http_sse".to_owned()),
        requested_model_id: Some("gpt-5.4".to_owned()),
        service_tier: Some("priority".to_owned()),
        endpoint: Some("/v1/responses".to_owned()),
        provider_kind: Some("openai".to_owned()),
        provider_account_ref: Some("acct_err".to_owned()),
        provider_account_name: None,
        provider_account_email: Some("err@example.invalid".to_owned()),
        provider_account_authentication_kind: Some("api_key".to_owned()),
        upstream_model_id: Some("upstream-err".to_owned()),
        upstream_transport: Some("http_sse".to_owned()),
        failure_kind: "upstream_error".to_owned(),
        upstream_send_state: Some("sent".to_owned()),
        client_status_code: Some(502),
        upstream_status_code: Some(502),
        provider_error_code: Some("upstream".to_owned()),
        client_response_id: None,
        upstream_request_id: None,
        latency_ms: Some(90),
        message: "snapshot error".to_owned(),
        raw_upstream_error: Some(
            r#"{"error":{"code":"upstream","message":"raw upstream marker"}}"#.to_owned(),
        ),
        client_ip: Some("203.0.113.8".to_owned()),
        user_agent: Some("codex-cli/0.144.0".to_owned()),
        reasoning_effort: Some("medium".to_owned()),
        effective_reasoning_effort: None,
        reasoning_preset: None,
        request_kind: Some("root".to_owned()),
        subagent_kind: None,
        compact: Some(false),
        continuation_affinity_hash: Some("affinity-hash".to_owned()),
        continuation_previous_response_id_hash: Some("response-hash".to_owned()),
        continuation_unavailable_reason: Some("reused_connection_lost".to_owned()),
        upstream_connection_id: Some("connection-id".to_owned()),
        upstream_connection_exit_reason: Some("tcp_reset".to_owned()),
        upstream_connection_age_ms: Some(12_000),
        upstream_connection_idle_ms: Some(4_000),
        recovery_request_id: None,
        recovered_at: None,
        recovery_attempt_count: 0,
        recovery_retry_delay_ms: None,
        recovery_total_latency_ms: None,
        occurred_at: Utc::now(),
        stable_sort_id: "model_request:req_err".to_owned(),
    }
}
