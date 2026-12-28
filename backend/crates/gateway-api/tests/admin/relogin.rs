use super::{AdminTestFixture, AdminTestState};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

async fn request(
    fixture: &AdminTestFixture,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .uri(path)
        .method(if body.is_some() { "POST" } else { "GET" })
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-request-id", "relogin-api-test");
    if authenticated {
        builder = builder.header(header::COOKIE, "cpr_admin_session=valid-session");
    }
    let response = gateway_api::admin::relogin::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            builder
                .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn relogin_every_endpoint_requires_admin_auth_before_reading_material() {
    let fixture = AdminTestFixture::new().await;
    for (path, body) in [
        ("/api/admin/relogin", None),
        (
            "/api/admin/relogin/input",
            Some(json!({"id":"a","challengeId":"fixture","action":"email_otp","code":"123456"})),
        ),
        (
            "/api/admin/team-maintenance/desk",
            Some(json!({"action":"groups"})),
        ),
        (
            "/api/admin/team-maintenance/detail",
            Some(json!({"id":"a"})),
        ),
        (
            "/api/admin/team-maintenance/register",
            Some(json!({"id":"a","revision":1,"mother":true})),
        ),
        (
            "/api/admin/team-maintenance/start",
            Some(
                json!({"id":"a","revision":1,"action":"invite","workspaceId":"team","seatType":"default","targets":[]}),
            ),
        ),
        (
            "/api/admin/team-maintenance/control",
            Some(json!({"id":"a","revision":1,"resume":true})),
        ),
        ("/api/admin/relogin/history", Some(json!({"id":"a"}))),
        ("/api/admin/relogin/totp", Some(json!({"id":"a"}))),
        (
            "/api/admin/relogin/maintain",
            Some(json!({"id":"a","revision":1,"action":"devices"})),
        ),
        (
            "/api/admin/relogin/cancel",
            Some(json!({"id":"a","revision":1})),
        ),
        (
            "/api/admin/relogin/maintain/batch",
            Some(json!({"revisions":{"a":1},"action":"rotate_totp","confirm":"maintain_account"})),
        ),
        ("/api/admin/relogin/material", Some(json!({"id":"a"}))),
        (
            "/api/admin/relogin/material/update",
            Some(
                json!({"id":"a","revision":1,"password":"test-only-private-material","mfaSecret":"fixture"}),
            ),
        ),
        ("/api/admin/relogin/templates", None),
        (
            "/api/admin/relogin/enroll",
            Some(json!({"text":"test-only-private-material"})),
        ),
        ("/api/admin/relogin/enrollment-plan", Some(json!({}))),
        ("/api/admin/relogin/enrollment-plan/batch", Some(json!({}))),
        ("/api/admin/relogin/import/plans", Some(json!({}))),
        ("/api/admin/relogin/export", Some(json!({}))),
        ("/api/admin/relogin/templates/save", Some(json!({}))),
        ("/api/admin/relogin/templates/delete", Some(json!({}))),
        (
            "/api/admin/relogin/import",
            Some(json!({"text":"test-only-private-material"})),
        ),
        ("/api/admin/relogin/queue", Some(json!({"ids":["a"]}))),
        (
            "/api/admin/relogin/accounts/query",
            Some(json!({"ids":["a"]})),
        ),
        ("/api/admin/relogin/accounts/queue", Some(json!({}))),
        (
            "/api/admin/relogin/push",
            Some(json!({"ids":["a"],"revisions":{"a":1}})),
        ),
        ("/api/admin/relogin/delete", Some(json!({"ids":["a"]}))),
        (
            "/api/admin/relogin/automatic",
            Some(json!({"ids":["a"],"enabled":false})),
        ),
        (
            "/api/admin/relogin/workspace",
            Some(json!({"id":"a","workspaceId":null})),
        ),
        (
            "/api/admin/relogin/workspace/resume",
            Some(json!({"id":"a","revision":1,"workspaceId":"workspace-a"})),
        ),
        (
            "/api/admin/relogin/settings",
            Some(json!({"concurrency":1,"paused":false})),
        ),
    ] {
        let (status, body) = request(&fixture, path, body, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(!body.contains("test-only-private-material"));
    }
}

#[tokio::test]
async fn relogin_email_input_rejects_invalid_or_stale_commands_without_echoing_codes() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (command, expected) in [
        (
            json!({"id":"fixture","challengeId":"old","action":"email_otp","code":"12345"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"id":"fixture","challengeId":"old","action":"resend_email","code":"123456"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"id":"fixture","challengeId":"old","action":"email_otp","code":"123456","extra":true}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"id":"fixture","challengeId":"old","action":"email_otp","code":"123456"}),
            StatusCode::CONFLICT,
        ),
        (
            json!({"id":"fixture","challengeId":"old","action":"resend_email"}),
            StatusCode::CONFLICT,
        ),
    ] {
        let (status, body) =
            request(&fixture, "/api/admin/relogin/input", Some(command), true).await;
        assert_eq!(status, expected);
        assert!(!body.contains("12345"));
    }
}

#[tokio::test]
async fn relogin_sensitive_export_requires_explicit_confirmation() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, body) = request(
        &fixture,
        "/api/admin/relogin/export",
        Some(json!({"ids":["relogin_fixture"],"format":"two_fa","confirm":"wrong"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.contains("mfa_secret"));
}

#[tokio::test]
async fn relogin_rejects_missing_confirmation_versions_and_unknown_fields() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (path, body) in [
        ("/api/admin/relogin/history", json!({"before": "abc"})),
        (
            "/api/admin/team-maintenance/desk",
            json!({"action":"start_recovery","id":"a","workspaceId":"team",
                "memberIds":["member"],"settings":{},"confirm":"recover_seats"}),
        ),
        (
            "/api/admin/team-maintenance/desk",
            json!({"action":"control_recoveries","id":"a","revision":1,
                "taskIds":["task"],"operation":"unknown"}),
        ),
        (
            "/api/admin/team-maintenance/desk",
            json!({"action":"control_recoveries","id":"a","revision":1,
                "taskIds":["task"],"operation":"resume","skipVerification":true}),
        ),
        (
            "/api/admin/team-maintenance/start",
            json!({"id":"a","action":"invite","workspaceId":"team","seatType":"default","targets":[]}),
        ),
        (
            "/api/admin/team-maintenance/start",
            json!({"id":"a","revision":1,"action":"transfer_owner","workspaceId":"team","seatType":"default","targets":[]}),
        ),
        (
            "/api/admin/team-maintenance/control",
            json!({"id":"a","revision":1,"resume":true,"skipVerification":true}),
        ),
        (
            "/api/admin/relogin/maintain",
            json!({"id":"a","action":"devices"}),
        ),
        (
            "/api/admin/relogin/maintain",
            json!({"id":"a","revision":1,"action":"unknown"}),
        ),
        (
            "/api/admin/relogin/material",
            json!({"id":"a","includeSession":true}),
        ),
        (
            "/api/admin/relogin/material/update",
            json!({"id":"a","revision":1,"password":"test-only-private-material","mfaSecret":"fixture","session":{}}),
        ),
        (
            "/api/admin/relogin/totp",
            json!({"id": "a", "password": "untrusted"}),
        ),
        ("/api/admin/relogin/push", json!({"ids":["a"]})),
        (
            "/api/admin/relogin/workspace/resume",
            json!({"id":"a","workspaceId":"workspace-a"}),
        ),
        (
            "/api/admin/relogin/workspace/resume",
            json!({"id":"a","revision":1,"workspaceId":null}),
        ),
        (
            "/api/admin/relogin/workspace/resume",
            json!({"id":"a","revision":1,"workspaceId":"workspace-a","automaticPush":true}),
        ),
        (
            "/api/admin/relogin/push",
            json!({"ids":["a"],"revisions":{"a":1},"template":{"id":"t"}}),
        ),
        ("/api/admin/relogin/templates/delete", json!({"id":"t"})),
        (
            "/api/admin/relogin/templates/save",
            json!({"config":{
                "name":"example","enabled":true,"weight":1,"concurrencyLimit":0.5,
                "groupIds":[],"outboundProxyId":null
            }}),
        ),
        (
            "/api/admin/relogin/templates/save",
            json!({"config":{
                "name":"example","enabled":true,"weight":1,"concurrencyLimit":null,
                "groupIds":[],"outboundProxyId":null,"password":"test-only-private-material"
            }}),
        ),
        (
            "/api/admin/relogin/templates/save",
            json!({"config":{
                "name":"example","enabled":true,"weight":1,"concurrencyLimit":null,
                "groupIds":[],"outboundProxyId":null,"customName":"Never apply"
            }}),
        ),
        (
            "/api/admin/relogin/push",
            json!({"ids":["a"],"revisions":{"a":1},"customName":42}),
        ),
        (
            "/api/admin/relogin/accounts/query",
            json!({"ids":["a"],"surprise":true}),
        ),
        (
            "/api/admin/relogin/accounts/queue",
            json!({"entryId":"a","revision":1}),
        ),
        (
            "/api/admin/relogin/accounts/queue",
            json!({
                "entryId":"a","revision":1,
                "target":{"account_id":"a","credential_revision":1,"user_id":"u","workspace_id":"w","surprise":true}
            }),
        ),
        (
            "/api/admin/relogin/settings",
            json!({"concurrency":1,"paused":false,"surprise":true}),
        ),
        (
            "/api/admin/relogin/import",
            json!({"text":"test-only-private-material","surprise":true}),
        ),
    ] {
        let (status, body) = request(&fixture, path, Some(body), true).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!body.contains("test-only-private-material"));
    }
}

#[tokio::test]
async fn relogin_workspace_wire_is_opt_in_and_requires_typed_confirmation() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for body in [
        json!({"ids":["a"]}),
        json!({"ids":["a"],"workspaceMode":"original"}),
        json!({"ids":["a"],"workspaceMode":"highest"}),
    ] {
        assert_eq!(
            request(&fixture, "/api/admin/relogin/queue", Some(body), true)
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    for (path, body) in [
        (
            "/api/admin/relogin/queue",
            json!({"ids":["a"],"workspaceMode":"anything"}),
        ),
        (
            "/api/admin/relogin/push",
            json!({"ids":["a"],"revisions":{"a":1},"selections":{"a":{"accountId":"pool"}}}),
        ),
        (
            "/api/admin/relogin/push",
            json!({"ids":["a"],"revisions":{"a":1},"selections":{"a":{"accountId":"pool","switchWorkspace":"yes"}}}),
        ),
        (
            "/api/admin/relogin/accounts/queue",
            json!({"entryId":"a","revision":1,"target":{"account_id":"a","credential_revision":1,"user_id":"u","workspace_id":"w"},"workspaceMode":"highest"}),
        ),
    ] {
        let (status, response) = request(&fixture, path, Some(body.clone()), true).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} {body}: {response}"
        );
    }
    assert_eq!(
        request(
            &fixture,
            "/api/admin/relogin/queue",
            Some(json!({"ids":["a"],"workspaceMode":null})),
            true
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(request(&fixture, "/api/admin/relogin/push", Some(json!({
        "ids":["a"],"revisions":{"a":1},"selections":{"a":{"accountId":"pool","switchWorkspace":true}}
    })), true).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn relogin_retry_settings_reject_wrong_types_before_accessing_storage() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for extra in [
        json!({"maxRetries": -1}),
        json!({"maxRetries": 1.5}),
        json!({"maxRetries": "2"}),
        json!({"retryIntervalSeconds": -1}),
        json!({"retryIntervalSeconds": 0.5}),
        json!({"retryIntervalSeconds": true}),
    ] {
        let mut body = json!({"concurrency": 1, "paused": false});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(
            request(&fixture, "/api/admin/relogin/settings", Some(body), true)
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
}

#[tokio::test]
async fn relogin_push_accepts_optional_camel_case_name_and_validates_before_store_access() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for name in [json!(null), json!("Batch A"), json!("")] {
        let (status, _) = request(
            &fixture,
            "/api/admin/relogin/push",
            Some(json!({"ids":["a"],"revisions":{"a":1},"customName":name})),
            true,
        )
        .await;
        // This fixture has no relogin store; a parsed, valid request reaches it.
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    for name in ["x".repeat(513), "bad\nname".to_owned()] {
        let (status, _) = request(
            &fixture,
            "/api/admin/relogin/push",
            Some(json!({"ids":["a"],"revisions":{"a":1},"customName":name})),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn imported_plan_modes_and_time_are_explicit_and_typed() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let path = "/api/admin/relogin/import/plans";
    let base = json!({
        "revisions": {"entry-a": 1, "entry-b": 3},
        "newAccount": {"settings": {"enabled":true,"concurrencyLimit":null,"weight":1,"groupIds":[]}},
    });
    for mode in ["draft", "now", "scheduled"] {
        let mut body = base.clone();
        body["mode"] = json!(mode);
        if mode == "scheduled" {
            body["when"] = json!("2099-01-01T00:00:00Z");
        }
        // This fixture deliberately has no login store: accepted DTOs reach the service.
        assert_eq!(
            request(&fixture, path, Some(body), true).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    for patch in [
        json!({}),
        json!({"mode":"unknown"}),
        json!({"mode":"scheduled", "when":"not-a-date"}),
        json!({"mode":"now", "surprise":true}),
    ] {
        let mut body = base.clone();
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(
            request(&fixture, path, Some(body), true).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
}

#[tokio::test]
async fn batch_plan_modes_require_frozen_revisions_and_explicit_settings_policy() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let path = "/api/admin/relogin/enrollment-plan/batch";
    let base = json!({"revisions":{"entry-a":1,"entry-b":2},"keepExistingSettings":true});
    for mode in ["draft", "now", "scheduled", "quota", "cancel"] {
        let mut body = base.clone();
        body["mode"] = json!(mode);
        if mode == "scheduled" {
            body["when"] = json!("2099-01-01T00:00:00Z");
        }
        if mode == "quota" {
            body["quotaRule"] = json!({"accountId":"account-fixture","usedPercent":80});
        }
        assert_eq!(
            request(&fixture, path, Some(body), true).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    for body in [
        json!({"revisions":{"a":1},"mode":"draft"}),
        json!({"revisions":{"a":-1},"mode":"draft","keepExistingSettings":true}),
        json!({"revisions":{"a":1},"mode":"draft","keepExistingSettings":true,"unexpected":true}),
        json!({"mode":"draft","keepExistingSettings":true}),
    ] {
        assert_eq!(
            request(&fixture, path, Some(body), true).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let body = json!({"revisions":{},"mode":"draft","keepExistingSettings":true});
    assert_eq!(
        request(&fixture, path, Some(body), true).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn relogin_icon_validation_covers_templates_enrollment_plans_and_push() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let settings = json!({"enabled":true,"weight":1,"concurrencyLimit":null,"groupIds":[],"platformIcon":"NotInCatalog"});
    let form = json!({"settings":settings});
    for (path, body) in [
        ("enroll", json!({"text":"fixture","settings":settings})),
        (
            "enrollment-plan",
            json!({"id":"entry","revision":1,"mode":"draft","newAccount":form}),
        ),
        (
            "import/plans",
            json!({"revisions":{"entry":1},"mode":"draft","newAccount":form}),
        ),
        (
            "push",
            json!({"ids":["entry"],"revisions":{"entry":1},"newAccount":form}),
        ),
        (
            "templates/save",
            json!({"config":{"name":"Fixture","enabled":true,"weight":1,"groupIds":[],"platformIcon":"NotInCatalog"}}),
        ),
    ] {
        let (status, body) = request(
            &fixture,
            &format!("/api/admin/relogin/{path}"),
            Some(body),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["message"], "platformIcon 字段不合法");
    }
}

#[tokio::test]
async fn relogin_flows_reject_account_creation_only_exit_intent() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let settings = json!({
        "enabled": true,
        "weight": 1,
        "concurrencyLimit": null,
        "groupIds": [],
        "defaultExitForNewOnly": true
    });
    let form = json!({"settings":settings});
    for (path, body) in [
        ("enroll", json!({"text":"fixture","settings":settings})),
        (
            "enrollment-plan",
            json!({"id":"entry","revision":1,"mode":"draft","newAccount":form}),
        ),
        (
            "import/plans",
            json!({"revisions":{"entry":1},"mode":"draft","newAccount":form}),
        ),
        (
            "push",
            json!({"ids":["entry"],"revisions":{"entry":1},"newAccount":form}),
        ),
    ] {
        assert_eq!(
            request(
                &fixture,
                &format!("/api/admin/relogin/{path}"),
                Some(body),
                true,
            )
            .await
            .0,
            StatusCode::BAD_REQUEST,
            "{path} must not accept ordinary account-import exit intent"
        );
    }
}

#[tokio::test]
async fn quota_enrollment_rules_reach_the_service_and_reject_internal_trigger_fields() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for path in [
        "/api/admin/relogin/enrollment-plan",
        "/api/admin/relogin/import/plans",
        "/api/admin/relogin/enrollment-plan/batch",
    ] {
        let mut body = json!({
            "mode": "quota", "quotaRule": {"accountId":"monitor-fixture", "usedPercent":80},
            "newAccount": {"settings":{"enabled":true,"concurrencyLimit":null,"weight":1,"groupIds":[]}}
        });
        if path.ends_with("batch") {
            body["revisions"] = json!({"entry-fixture":1});
            body["keepExistingSettings"] = json!(true);
        } else if path.ends_with("import/plans") {
            body["revisions"] = json!({"entry-fixture":1});
        } else {
            body["id"] = json!("entry-fixture");
            body["revision"] = json!(1);
        }
        assert_eq!(
            request(&fixture, path, Some(body.clone()), false).await.0,
            StatusCode::UNAUTHORIZED
        );
        // No configured store: a correctly decoded DTO reaches the service boundary.
        assert_eq!(
            request(&fixture, path, Some(body.clone()), true).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        for rule in [
            json!({"accountId":"monitor-fixture","monitorBinding":"a".repeat(64),"usedPercent":95}),
            json!({"accountId":"monitor-fixture","conditions":["quality_abnormal","recovery_failed","account_banned","workspace_unavailable"]}),
            json!({"accountId":"monitor-fixture","usedPercent":95,"conditions":["quality_abnormal"]}),
        ] {
            body["quotaRule"] = rule;
            assert_eq!(
                request(&fixture, path, Some(body.clone()), true).await.0,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        for rule in [
            json!({"accountId":"monitor-fixture","monitorBinding":"invalid","usedPercent":95}),
            json!({"accountId":"monitor-fixture","conditions":["quality_abnormal","quality_abnormal"]}),
            json!({"accountId":"monitor-fixture","conditions":["weekly_quota"]}),
            json!({"accountId":"monitor-fixture","conditions":["unknown"]}),
            json!({"accountId":"monitor-fixture","conditions":[]}),
            json!({"accountId":"monitor-fixture","conditions":["quality_abnormal"],"reason":"account_banned"}),
            json!({"accountId":"monitor-fixture","conditions":["quality_abnormal"],"armedAt":"2000-01-01T00:00:00Z"}),
            json!({"accountId":"monitor-fixture","usedPercent":80,"triggeredAt":"2099-01-01T00:00:00Z"}),
            json!({"accountId":"monitor-fixture","usedPercent":80,"userId":"invented"}),
            json!({"accountId":"monitor-fixture","usedPercent":80.5}),
            json!({"accountId":"monitor-fixture","usedPercent":-1}),
            json!({"accountId":"monitor-fixture"}),
        ] {
            body["quotaRule"] = rule;
            assert_eq!(
                request(&fixture, path, Some(body.clone()), true).await.0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
}

#[tokio::test]
async fn batch_maintenance_rejects_unconfirmed_or_account_specific_commands() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for action in [
        "rotate_totp",
        "logout_all",
        "logout_and_relogin",
        "switch_workspace",
        "revoke_device",
        "prepare_totp",
    ] {
        let (status, _) = request(
            &fixture,
            "/api/admin/relogin/maintain/batch",
            Some(json!({"revisions":{"a":1},"action":action})),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{action}");
    }
    let (status, _) = request(
        &fixture,
        "/api/admin/relogin/maintain/batch",
        Some(json!({"revisions":{},"action":"devices"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = request(
        &fixture,
        "/api/admin/relogin/maintain/batch",
        Some(json!({"revisions":{"a":1},"action":"devices","target":"foreign-device"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
