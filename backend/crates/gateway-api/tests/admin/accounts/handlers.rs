use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use gateway_api::admin;
use tower::ServiceExt as _;

use super::super::{AdminTestFixture, AdminTestState};

#[tokio::test]
async fn manual_state_probe_requires_auth_and_a_strict_target_body() {
    use serde_json::json;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (body, authenticated, expected) in [
        (json!({}), false, StatusCode::UNAUTHORIZED),
        (
            json!({"accountId":"acct_test"}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"accountId":"acct_test","modelId":"model-a","force":true}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"accountId":"bad","modelId":"model-a"}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountId":"acct_test","modelId":" "}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountId":"acct_test","modelId":"model\n"}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountId":"acct_test","modelId":"x".repeat(257)}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountId":"acct_test","modelId":"model-a"}),
            true,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/admin/accounts/turn-state/probe")
            .header("x-request-id", "manual-state-probe")
            .header(header::CONTENT_TYPE, "application/json");
        if authenticated {
            request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
        }
        let response = admin::router::<AdminTestState>()
            .with_state(fixture.state())
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn account_template_apply_requires_admin_version_and_only_selection_fields() {
    use serde_json::json;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (body, authenticated, expected) in [
        (json!({}), false, StatusCode::UNAUTHORIZED),
        (
            json!({"accountIds":["acct_test"]}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"accountIds":["acct_test"],"template":{"id":"t"}}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"accountIds":["acct_test"],"template":{"id":"t","revision":1},"turnStateParameters":{}}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"accountIds":[],"template":{"id":"t","revision":1}}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountIds":["acct_test"],"template":{"id":"t","revision":0}}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountIds":["acct_test"],"template":{"id":"t","revision":1}}),
            true,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/admin/accounts/apply-template")
            .header("x-request-id", "template-api-test")
            .header(header::CONTENT_TYPE, "application/json");
        if authenticated {
            request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
        }
        let response = admin::router::<AdminTestState>()
            .with_state(fixture.state())
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn native_catalog_requires_admin_and_only_a_selected_account_query() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (query, authenticated, expected) in [
        ("?accountId=acct_test", false, StatusCode::UNAUTHORIZED),
        ("", true, StatusCode::BAD_REQUEST),
        ("?accountId=bad", true, StatusCode::BAD_REQUEST),
        (
            "?accountId=acct_test&refresh=true",
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            "?accountId=acct_test&modelId=probe",
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            "?accountId=acct_test",
            true,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let mut request = Request::builder()
            .uri(format!("/api/admin/accounts/models/catalog{query}"))
            .header("x-request-id", "req_native_catalog");
        if authenticated {
            request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
        }
        let response = admin::router::<AdminTestState>()
            .with_state(fixture.state())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{query}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
}

#[tokio::test]
async fn account_icon_requires_a_known_preset_before_mutation() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (name, expected) in [
        ("DeepSeek", StatusCode::SERVICE_UNAVAILABLE),
        ("", StatusCode::SERVICE_UNAVAILABLE),
        ("Unlisted", StatusCode::BAD_REQUEST),
        ("https://example.invalid/logo.svg", StatusCode::BAD_REQUEST),
    ] {
        let settings = serde_json::json!({
            "platformIcon": name, "enabled": true,
            "concurrencyLimit": null, "weight": 1, "groupIds": []
        });
        for (route, payload) in [
            (
                "update",
                serde_json::json!({
                    "accountId": "acct_api", "platformIcon": name, "enabled": true,
                    "concurrencyLimit": null, "weight": 1, "groupIds": []
                }),
            ),
            (
                "import",
                serde_json::json!({"provider": "openai", "data": {}, "settings": settings}),
            ),
            (
                "oauth/complete",
                serde_json::json!({
                    "provider": "xai", "flowId": "flow-test", "callbackUrl": "code", "settings": settings
                }),
            ),
        ] {
            let request = Request::post(format!("/api/admin/accounts/{route}"))
                .header("x-request-id", "req_account_icon")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap();
            let response = admin::router::<AdminTestState>()
                .with_state(fixture.state())
                .oneshot(request)
                .await
                .unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if expected == StatusCode::BAD_REQUEST {
                assert_eq!(status, expected, "{route}: {name}");
                assert_eq!(body["message"], "platformIcon 字段不合法");
            } else if route == "update" {
                assert_eq!(status, expected, "{route}: {name}");
            } else {
                // 夹具 Provider 未实现导入和授权，合法图标应通过校验并到达 Provider
                assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {name}: {body}");
                assert_eq!(body["message"], "该服务商不支持此操作");
            }
        }
    }
}

#[tokio::test]
async fn personal_info_and_subscription_require_admin_and_a_valid_account_query() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (query, authenticated, expected) in [
        ("?accountId=acct_test", false, StatusCode::UNAUTHORIZED),
        ("", true, StatusCode::BAD_REQUEST),
        ("?accountId=bad", true, StatusCode::BAD_REQUEST),
        (
            "?accountId=acct_test&refresh=true",
            true,
            StatusCode::BAD_REQUEST,
        ),
        // 此夹具未提供账号 Store，合法查询应透传服务不可用，而非绕过查询。
        (
            "?accountId=acct_test",
            true,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        for resource in ["personal-info", "subscription"] {
            let mut request = Request::builder()
                .uri(format!("/api/admin/accounts/{resource}{query}"))
                .header("x-request-id", "req_personal_info");
            if authenticated {
                request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
            }
            let response = admin::router::<AdminTestState>()
                .with_state(fixture.state())
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{resource}{query}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
}

#[tokio::test]
async fn quota_forecast_requires_admin_and_valid_account_query() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (uri, authenticated, expected) in [
        (
            "/api/admin/accounts/quota-forecast?accountId=acct_test",
            false,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/admin/accounts/quota-forecast",
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/admin/accounts/quota-forecast?accountId=bad",
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/admin/accounts/quota-forecast?accountId=acct_test&refresh=true",
            true,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut request = Request::builder()
            .uri(uri)
            .header("x-request-id", "req_forecast");
        if authenticated {
            request = request.header(header::COOKIE, "cpr_admin_session=valid-session");
        }
        let response = admin::router::<AdminTestState>()
            .with_state(fixture.state())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{uri}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value["data"].is_null());
        assert!(value["message"].is_string());
    }
}

#[derive(Clone)]
struct MissingIconCatalogState(gateway_admin::AdminServices);

impl super::super::AdminSessionState for MissingIconCatalogState {
    fn admin_services(&self) -> &gateway_admin::AdminServices {
        &self.0
    }
}

#[tokio::test]
async fn unavailable_icon_catalog_rejects_overrides_but_allows_default_imports() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for icon in [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!("")),
        Some(serde_json::json!("DeepSeek")),
    ] {
        let mut settings =
            serde_json::json!({"enabled":true,"concurrencyLimit":null,"weight":1,"groupIds":[]});
        if let Some(icon) = &icon {
            settings["platformIcon"] = icon.clone();
        }
        let request = Request::post("/api/admin/accounts/import")
            .header("x-request-id", "icon-catalog-unavailable")
            .header(header::COOKIE, "cpr_admin_session=valid-session")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({"provider":"openai","data":{},"settings":settings}).to_string(),
            ))
            .unwrap();
        let response = admin::router::<MissingIconCatalogState>()
            .with_state(MissingIconCatalogState(fixture.services.clone()))
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        if icon
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                body["message"], "该服务商不支持此操作",
                "default imports still reach the provider"
            );
        }
    }
}
