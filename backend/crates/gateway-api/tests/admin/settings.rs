use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use gateway_api::admin::settings::{self, UpdateRuntimeSettingsRequest};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AdminTestFixture, AdminTestState};

fn app(state: AdminTestState) -> Router {
    settings::router::<AdminTestState>().with_state(state)
}

fn request(method: Method, path: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, "cpr_admin_session=valid-session")
        .header("x-request-id", "req_admin_settings");
    let body = if let Some(value) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(value.to_string())
    } else {
        Body::empty()
    };
    builder.body(body).expect("build settings request")
}

async fn response_json(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read response body");
    serde_json::from_slice(&bytes).expect("parse response JSON")
}

fn update_body() -> Value {
    let mut body = json!({
        "configRevision": 7,
        "turnStateInjectionEnabled": false,
        "turnStateModels": ["gpt-6-astra", "gpt-5.6-sol", "gpt-5.6-terra"],
        "turnStateProbeProxyId": null,
        "turnStateProbeConcurrency": 3,
        "responsesMaxDecompressedBodyBytes": 67108864,
        "modelMappings": {
            "gpt-5.4": "gpt-5.5",
            "grok-latest": "grok-4.5"
        },
        "providerSettings": {},
        "refreshMarginSeconds": 1800,
        "refreshConcurrency": 4,
        "maxConcurrentPerAccount": 5,
        "maxRpmPerAccount": 0,
        "requestIntervalMs": 25,
        "rotationStrategy": "round_robin",
        "quotaResetWindowWeights": {"fiveHour": 0.0, "weekly": 0.0, "monthly": 0.0, "toleranceMinutes": 0},
        "minCodexDesktopVersion": "26.825.6671",
        "minCodexCliVersion": "0.40.0",
        "usageRetentionDays": 32,
        "opsEventRetentionDays": 31,
        "auditRetentionDays": 91,
        "requestTuning": {
            "maxAccountSwitches": 7,
            "maxSameAccountRetries": 3,
            "maxRequestAttempts": 8,
            "websocketMaxRetries": 9,
            "streamPrefetchBytes": 262144,
            "websocketMaxAgeMs": 60000,
            "websocketStreamIdleTimeoutMs": 120000,
            "websocketFailureThreshold": 3,
            "websocketFailureWindowMs": 30000,
            "websocketFailureOpenDurationMs": 45000,
            "rateLimitCooldownSeconds": 60,
            "maxRetryAfterSeconds": 400,
            "openaiLocationOverrideEnabled": false,
            "openaiRequestLocation": null,
            "maxWaitingPerKey": 0,
            "keyQueueTimeoutSeconds": 30,
            "accountBusyWaitEnabled": true,
            "switchAccountOnQueueFailure": null,
            "maxWaitingPerAccount": 4,
            "accountQueueTimeoutSeconds": 120,
        }
    });
    body["openaiRequestSettings"] = json!(gateway_core::settings::OpenAiRequestSettings::default());
    body["openaiWebsocketPool"] =
        json!(gateway_core::settings::OpenAiWebSocketPoolSettings::default());
    body["promptRewriteRules"] = json!([]);
    body["providerRequestProfiles"] = json!({});
    body["codexPrivacyPolicy"] = json!({"enabled": false, "onError": "skip_rule", "rules": []});
    body["accountAffinity"] = json!("strict");
    body["requireCodexClient"] = json!(false);
    body["migrateSessionOnAccountLoss"] = json!(true);
    body["sessionErrorProtection"] =
        json!(gateway_core::account::SessionErrorProtection::default());
    body["sessionAffinityTtlHours"] = json!(24);
    body["overloadWaitAction"] = json!("switch_account");
    body["overloadRetryDelaysSeconds"] = json!([30, 60, 120]);
    body["openaiGuardianReservedConcurrency"] = json!(0);
    body["accountWarmupEnabled"] = json!(false);
    body["accountWarmupCron"] = json!("0 8 * * *");
    body["accountWarmupModel"] = Value::Null;
    body["codexQuotaOverdraftEnabled"] = json!(false);
    body["codexQuotaOverdraftProbeModel"] = json!("gpt-6-astra");
    body["requestTuning"]["smartScheduling"] = Value::Null;
    body
}

async fn with_current_revision(fixture: &AdminTestFixture, mut body: Value) -> Value {
    body["configRevision"] = json!(
        fixture
            .services
            .settings()
            .load()
            .await
            .unwrap()
            .config_revision
            .get()
    );
    body
}

#[test]
fn account_affinity_rejects_invalid_values_and_preserves_omission() {
    use gateway_core::account::AccountAffinity;
    let mut old_body = update_body();
    old_body.as_object_mut().unwrap().remove("accountAffinity");
    let omitted: UpdateRuntimeSettingsRequest = serde_json::from_value(old_body).unwrap();
    assert_eq!(omitted.account_affinity, None);
    for (value, mode) in [
        ("strict", AccountAffinity::Strict),
        ("preferred", AccountAffinity::Preferred),
    ] {
        let mut body = update_body();
        body["accountAffinity"] = json!(value);
        let parsed: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.account_affinity, Some(mode));
    }
    for invalid in [
        json!(null),
        json!("unknown"),
        json!("Strict"),
        json!("relaxed"),
        json!(" preferred "),
        json!(1),
        json!(true),
    ] {
        let mut body = update_body();
        body["accountAffinity"] = invalid;
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
    }
}

#[tokio::test]
async fn account_affinity_saves_and_old_api_clients_keep_the_saved_mode() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let router = app(fixture.state());
    let loaded = router
        .clone()
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    assert_eq!(
        response_json(loaded).await["data"]["accountAffinity"],
        "strict"
    );
    let mut body = update_body();
    body["accountAffinity"] = json!("preferred");
    body["requireCodexClient"] = json!(true);
    body["migrateSessionOnAccountLoss"] = json!(false);
    body["sessionErrorProtection"]["threshold"] = json!(7);
    let mut old_body = update_body();
    for name in [
        "requireCodexClient",
        "migrateSessionOnAccountLoss",
        "sessionErrorProtection",
    ] {
        old_body.as_object_mut().unwrap().remove(name);
        let mut invalid = update_body();
        invalid[name] = Value::Null;
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(invalid).is_err());
    }
    old_body.as_object_mut().unwrap().remove("accountAffinity");
    for body in [body, old_body] {
        let body = with_current_revision(&fixture, body).await;
        let saved = router
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let data = response_json(saved).await;
        assert_eq!(data["data"]["accountAffinity"], "preferred");
        assert_eq!(data["data"]["requireCodexClient"], true);
        assert_eq!(data["data"]["migrateSessionOnAccountLoss"], false);
        assert_eq!(data["data"]["sessionErrorProtection"]["threshold"], 7);
    }
}

#[test]
fn session_binding_ttl_rejects_null_and_out_of_range_values_but_preserves_omission() {
    let mut old_body = update_body();
    old_body
        .as_object_mut()
        .unwrap()
        .remove("sessionAffinityTtlHours");
    let omitted: UpdateRuntimeSettingsRequest = serde_json::from_value(old_body).unwrap();
    assert_eq!(omitted.session_affinity_ttl_hours, None);
    for invalid in [
        json!(null),
        json!(0),
        json!(721),
        json!(-1),
        json!(1.5),
        json!("24"),
    ] {
        let mut body = update_body();
        body["sessionAffinityTtlHours"] = invalid;
        let parsed = serde_json::from_value::<UpdateRuntimeSettingsRequest>(body);
        assert!(parsed.is_err() || parsed.unwrap().validate().is_err());
    }
    for hours in [1, 24, 720] {
        let mut body = update_body();
        body["sessionAffinityTtlHours"] = json!(hours);
        let parsed: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.session_affinity_ttl_hours, Some(hours));
    }
}

#[test]
fn settings_request_should_reject_unknown_rotation_strategy() {
    let mut body = update_body();
    body["rotationStrategy"] = json!("random");
    let request: UpdateRuntimeSettingsRequest =
        serde_json::from_value(body).expect("decode settings");

    assert_eq!(request.validate().unwrap_err().field(), "rotationStrategy");
}

#[tokio::test]
async fn probe_proxy_selection_preserves_omitted_and_clears_explicit_null() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let app = app(fixture.state());
    for (value, expected) in [
        (Some(json!("proxy-test")), json!("proxy-test")),
        (None, json!("proxy-test")),
        (Some(Value::Null), Value::Null),
    ] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        if let Some(value) = value {
            body["turnStateProbeProxyId"] = value;
        } else {
            body.as_object_mut()
                .unwrap()
                .remove("turnStateProbeProxyId");
        }
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .unwrap();
        assert_eq!(
            response_json(response).await["data"]["turnStateProbeProxyId"],
            expected
        );
    }
}

#[test]
fn probe_concurrency_rejects_out_of_range_and_non_integer_values() {
    for value in [0, 11, u32::MAX] {
        let mut body = update_body();
        body["turnStateProbeConcurrency"] = json!(value);
        let request: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        assert_eq!(
            request.validate().unwrap_err().field(),
            "turnStateProbeConcurrency"
        );
    }
    for value in [json!(-1), json!(1.5), json!("3"), json!(true)] {
        let mut body = update_body();
        body["turnStateProbeConcurrency"] = value;
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
    }
}

#[tokio::test]
async fn probe_concurrency_round_trips_and_omission_preserves_the_saved_value() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let app = app(fixture.state());
    for (value, expected) in [
        (None, 3),
        (Some(1), 1),
        (Some(10), 10),
        (None, 10),
        (Some(3), 3),
    ] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        if let Some(value) = value {
            body["turnStateProbeConcurrency"] = json!(value);
        } else {
            body.as_object_mut()
                .unwrap()
                .remove("turnStateProbeConcurrency");
        }
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response_json(response).await["data"]["turnStateProbeConcurrency"],
            expected
        );
        let response = app
            .clone()
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .unwrap();
        assert_eq!(
            response_json(response).await["data"]["turnStateProbeConcurrency"],
            expected
        );
    }
}

#[test]
fn probe_proxy_selection_rejects_invalid_ids() {
    for id in ["", " ", "proxy\nid", "proxy id", &"a".repeat(257)] {
        let mut body = update_body();
        body["turnStateProbeProxyId"] = json!(id);
        let request: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        assert_eq!(
            request.validate().unwrap_err().field(),
            "turnStateProbeProxyId"
        );
    }
}

#[test]
fn settings_request_should_reject_non_semver_client_min() {
    let mut body = update_body();
    body["minCodexCliVersion"] = json!("v0.40.0");
    let request: UpdateRuntimeSettingsRequest =
        serde_json::from_value(body).expect("decode settings");

    assert_eq!(
        request.validate().unwrap_err().field(),
        "minCodexCliVersion"
    );
}

#[test]
fn overload_settings_require_a_known_action_and_ordered_unsigned_seconds() {
    for key in ["overloadWaitAction", "overloadRetryDelaysSeconds"] {
        let mut body = update_body();
        body.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
    }
    for (key, value) in [
        ("overloadWaitAction", json!("unknown")),
        ("overloadRetryDelaysSeconds", json!([-1])),
        ("overloadRetryDelaysSeconds", json!([1.2])),
        ("overloadRetryDelaysSeconds", json!([4294967296_u64])),
        ("overloadRetryDelaysSeconds", Value::Null),
    ] {
        let mut body = update_body();
        body[key] = value;
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
    }
    for delays in [vec![], vec![5, 0, 5, u32::MAX]] {
        let mut body = update_body();
        body["overloadWaitAction"] = json!("retry_same_account");
        body["overloadRetryDelaysSeconds"] = json!(delays);
        let parsed: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        parsed.validate().unwrap();
        assert_eq!(
            parsed.overload_wait_action,
            gateway_core::settings::OverloadWaitAction::RetrySameAccount
        );
        assert_eq!(parsed.overload_retry_delays_seconds, delays);
    }
}

#[test]
fn settings_request_should_reject_unbounded_request_tuning() {
    let mut body = update_body();
    body["requestTuning"]["maxRequestAttempts"] = json!(33);
    let request: UpdateRuntimeSettingsRequest =
        serde_json::from_value(body).expect("decode settings");

    assert_eq!(request.validate().unwrap_err().field(), "requestTuning");
}

#[test]
fn decompression_setting_should_reject_zero_and_values_above_the_safety_limit() {
    for invalid in [json!(0), json!(268435457_u64)] {
        let mut body = update_body();
        body["responsesMaxDecompressedBodyBytes"] = invalid;
        let request: UpdateRuntimeSettingsRequest =
            serde_json::from_value(body).expect("decode settings");
        assert_eq!(
            request.validate().unwrap_err().field(),
            "responsesMaxDecompressedBodyBytes"
        );
    }
}

#[test]
fn settings_request_should_reject_unknown_request_tuning_field() {
    for field in [
        "unknown",
        "websocketMaxConnectng",
        "websocket_max_connecting",
    ] {
        let mut body = update_body();
        body["requestTuning"]["websocketMaxConnecting"] = json!(4);
        body["requestTuning"][field] = json!(1);

        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
    }
}

#[test]
fn global_fast_is_no_longer_a_runtime_setting() {
    let mut body = update_body();
    body["disableFast"] = json!(true);
    assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
}

#[test]
fn settings_request_should_accept_and_discard_legacy_global_opening_limit() {
    let expected: UpdateRuntimeSettingsRequest =
        serde_json::from_value(update_body()).expect("decode current settings");
    for legacy in [json!(4), json!(null), json!(0), json!(257)] {
        let mut body = update_body();
        body["requestTuning"]["websocketMaxConnecting"] = legacy;
        let request: UpdateRuntimeSettingsRequest =
            serde_json::from_value(body).expect("decode legacy settings");
        request.validate().expect("legacy field has no effect");
        assert_eq!(request, expected);
    }
}

#[test]
fn settings_request_should_not_accept_legacy_global_opening_limit_at_top_level() {
    let mut body = update_body();
    body["websocketMaxConnecting"] = json!(4);

    assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
}

#[test]
fn settings_response_should_cover_the_full_runtime_settings_contract() {
    use std::collections::BTreeMap;

    use chrono::{TimeZone, Utc};
    use gateway_admin::model::Revision;
    use gateway_admin::model::settings::{RequestTuningOverrides, RuntimeSettings};
    use gateway_api::admin::settings::RuntimeSettingsView;
    use gateway_core::account::RotationStrategy;
    use gateway_core::routing::{PublicModelId, UpstreamModelId};

    let settings = RuntimeSettings {
        provider_settings: Default::default(),
        prompt_rewrite_rules: Vec::new(),
        request_profiles: Default::default(),

        codex_privacy_policy: Default::default(),
        openai_request_settings: Default::default(),
        openai_websocket_pool: Default::default(),

        turn_state_probe_proxy_id: None,
        turn_state_probe_concurrency: 3,
        account_affinity: Default::default(),
        session_affinity_ttl_hours: 24,
        migrate_session_on_account_loss: true,
        require_codex_client: false,
        session_error_protection: Default::default(),
        config_revision: Revision::new(7).expect("revision"),
        turn_state_injection_enabled: false,
        excel_default_models: Default::default(),
        turn_state_models: vec![
            UpstreamModelId::new("gpt-6-astra").expect("turn state model"),
            UpstreamModelId::new("gpt-5.6-sol").expect("turn state model"),
            UpstreamModelId::new("gpt-5.6-terra").expect("turn state model"),
        ],
        responses_max_decompressed_body_bytes: 64 * 1024 * 1024,
        model_mappings: BTreeMap::from_iter([
            (
                PublicModelId::new("gpt-5.4").expect("public model"),
                UpstreamModelId::new("gpt-5.5").expect("upstream model"),
            ),
            (
                PublicModelId::new("grok-latest").expect("public model"),
                UpstreamModelId::new("grok-4.5").expect("upstream model"),
            ),
        ]),
        refresh_margin_seconds: 1800,
        refresh_concurrency: 4,
        max_concurrent_per_account: 5,
        max_rpm_per_account: 0,
        overload_wait_action: gateway_core::settings::OverloadWaitAction::SwitchAccount,
        overload_retry_delays_seconds: vec![30, 60, 120],
        openai_guardian_reserved_concurrency: 0,
        account_warmup_enabled: false,
        account_warmup_cron: "0 8 * * *".to_owned(),
        account_warmup_model: None,
        codex_quota_overdraft_enabled: false,
        codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
        request_interval_ms: 25,
        quota_reset_window_weights: Default::default(),
        rotation_strategy: RotationStrategy::RoundRobin,
        min_codex_desktop_version: Some("26.825.6671".to_owned()),
        min_codex_cli_version: Some("0.40.0".to_owned()),
        usage_retention_days: 32,
        ops_event_retention_days: 31,
        audit_retention_days: 91,
        request_tuning: RequestTuningOverrides {
            account_error_protection: None,
            smart_scheduling: None,
            openai_request_location: None,
            max_account_switches: Some(7),
            max_same_account_retries: Some(3),
            max_request_attempts: Some(8),
            websocket_max_retries: Some(9),
            stream_prefetch_bytes: Some(256 * 1024),
            websocket_max_age_ms: Some(60_000),
            websocket_stream_idle_timeout_ms: Some(120_000),
            websocket_failure_threshold: Some(3),
            websocket_failure_window_ms: Some(30_000),
            websocket_failure_open_duration_ms: Some(45_000),
            rate_limit_cooldown_seconds: Some(60),
            max_retry_after_seconds: Some(400),
            openai_location_override_enabled: Some(true),
            max_waiting_per_key: Some(8),
            key_concurrency_wait_timeout_seconds: Some(30),
            account_busy_wait_enabled: Some(true),
            switch_account_on_queue_failure: None,
            max_waiting_per_account: Some(4),
            account_concurrency_wait_timeout_seconds: Some(120),
        },
        updated_at: Utc
            .with_ymd_and_hms(2026, 8, 2, 10, 30, 0)
            .single()
            .expect("timestamp"),
    };

    let value = serde_json::to_value(RuntimeSettingsView::from(settings)).expect("serialize view");
    let mut expected = json!({
        "turnStateInjectionEnabled": false,
        "turnStateModels": ["gpt-6-astra", "gpt-5.6-sol", "gpt-5.6-terra"],
        "turnStateProbeProxyId": null,
        "turnStateProbeConcurrency": 3,
        "responsesMaxDecompressedBodyBytes": 67108864,
        "modelMappings": {
            "gpt-5.4": "gpt-5.5",
            "grok-latest": "grok-4.5"
        },
        "refreshMarginSeconds": 1800,
        "refreshConcurrency": 4,
        "maxConcurrentPerAccount": 5,
        "maxRpmPerAccount": 0,
        "requestIntervalMs": 25,
        "rotationStrategy": "round_robin",
        "quotaResetWindowWeights": {"fiveHour": 0.0, "weekly": 0.0, "monthly": 0.0, "toleranceMinutes": 0},
        "minCodexDesktopVersion": "26.825.6671",
        "minCodexCliVersion": "0.40.0",
        "usageRetentionDays": 32,
        "opsEventRetentionDays": 31,
        "auditRetentionDays": 91,
        "requestTuning": {
            "maxAccountSwitches": 7,
            "maxSameAccountRetries": 3,
            "maxRequestAttempts": 8,
            "websocketMaxRetries": 9,
            "streamPrefetchBytes": 262144,
            "websocketMaxAgeMs": 60000,
            "websocketStreamIdleTimeoutMs": 120000,
            "websocketFailureThreshold": 3,
            "websocketFailureWindowMs": 30000,
            "websocketFailureOpenDurationMs": 45000,
            "rateLimitCooldownSeconds": 60,
            "maxRetryAfterSeconds": 400,
            "openaiLocationOverrideEnabled": true,
            "openaiRequestLocation": null,
            "maxWaitingPerKey": 8,
            "keyQueueTimeoutSeconds": 30,
            "accountBusyWaitEnabled": true,
            "switchAccountOnQueueFailure": null,
            "maxWaitingPerAccount": 4,
            "accountQueueTimeoutSeconds": 120,
        },
        "updatedAt": "2026-08-02T10:30:00Z"
    });
    expected["openaiRequestSettings"] =
        json!(gateway_core::settings::OpenAiRequestSettings::default());
    expected["openaiWebsocketPool"] =
        json!(gateway_core::settings::OpenAiWebSocketPoolSettings::default());
    expected["configRevision"] = json!(7);
    expected["promptRewriteRules"] = json!([]);
    expected["providerRequestProfiles"] = json!({});
    expected["providerSettings"] = json!({});
    expected["codexPrivacyPolicy"] = json!({"enabled": false, "onError": "skip_rule", "rules": []});
    expected["accountAffinity"] = json!("strict");
    expected["sessionAffinityTtlHours"] = json!(24);
    expected["overloadWaitAction"] = json!("switch_account");
    expected["overloadRetryDelaysSeconds"] = json!([30, 60, 120]);
    expected["openaiGuardianReservedConcurrency"] = json!(0);
    expected["accountWarmupEnabled"] = json!(false);
    expected["accountWarmupCron"] = json!("0 8 * * *");
    expected["accountWarmupModel"] = Value::Null;
    expected["codexQuotaOverdraftEnabled"] = json!(false);
    expected["codexQuotaOverdraftProbeModel"] = json!("gpt-6-astra");
    expected["requireCodexClient"] = json!(false);
    expected["migrateSessionOnAccountLoss"] = json!(true);
    expected["sessionErrorProtection"] =
        json!(gateway_core::account::SessionErrorProtection::default());
    expected["quotaResetWindowWeightsDefaults"] =
        json!({"fiveHour": 0.0, "weekly": 0.0, "monthly": 0.0, "toleranceMinutes": 0});
    expected["requestTuning"]["smartScheduling"] = Value::Null;
    assert_eq!(value, expected);
}

#[test]
fn settings_request_and_response_fields_should_stay_in_lockstep() {
    use std::collections::{BTreeMap, BTreeSet};

    use gateway_admin::model::Revision;
    use gateway_admin::model::settings::RuntimeSettings;
    use gateway_api::admin::settings::RuntimeSettingsView;
    use gateway_core::account::RotationStrategy;
    use gateway_core::routing::{PublicModelId, UpstreamModelId};

    let request: UpdateRuntimeSettingsRequest =
        serde_json::from_value(update_body()).expect("decode settings");
    request.validate().expect("fixture settings must validate");

    let request_fields: BTreeSet<String> = update_body()
        .as_object()
        .expect("request body object")
        .keys()
        .cloned()
        .collect();
    let settings = RuntimeSettings {
        provider_settings: Default::default(),
        prompt_rewrite_rules: Vec::new(),
        request_profiles: Default::default(),
        codex_privacy_policy: Default::default(),
        openai_request_settings: Default::default(),
        openai_websocket_pool: Default::default(),

        account_affinity: Default::default(),
        session_affinity_ttl_hours: 24,
        migrate_session_on_account_loss: true,
        require_codex_client: false,
        session_error_protection: Default::default(),
        config_revision: Revision::new(7).expect("revision"),
        turn_state_probe_proxy_id: request.turn_state_probe_proxy_id.clone().flatten(),
        turn_state_probe_concurrency: request.turn_state_probe_concurrency.unwrap_or(3),
        turn_state_injection_enabled: request.turn_state_injection_enabled.unwrap_or(false),
        excel_default_models: Default::default(),
        turn_state_models: request
            .turn_state_models
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|model| UpstreamModelId::new(model.clone()).expect("turn state model"))
            .collect(),
        responses_max_decompressed_body_bytes: request
            .responses_max_decompressed_body_bytes
            .unwrap_or(64 * 1024 * 1024),
        model_mappings: request
            .model_mappings
            .iter()
            .map(|(public, upstream)| {
                Ok((
                    PublicModelId::new(public.clone())?,
                    UpstreamModelId::new(upstream.clone())?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, gateway_core::error::IdentifierError>>()
            .expect("valid model mappings"),
        refresh_margin_seconds: request.refresh_margin_seconds,
        refresh_concurrency: u32::try_from(request.refresh_concurrency).expect("u32"),
        max_concurrent_per_account: u32::try_from(request.max_concurrent_per_account).expect("u32"),
        max_rpm_per_account: u32::try_from(request.max_rpm_per_account).expect("u32"),
        overload_wait_action: gateway_core::settings::OverloadWaitAction::SwitchAccount,
        overload_retry_delays_seconds: vec![30, 60, 120],
        openai_guardian_reserved_concurrency: 0,
        account_warmup_enabled: false,
        account_warmup_cron: "0 8 * * *".to_owned(),
        account_warmup_model: None,
        codex_quota_overdraft_enabled: false,
        codex_quota_overdraft_probe_model: "gpt-6-astra".to_owned(),
        request_interval_ms: request.request_interval_ms,
        quota_reset_window_weights: Default::default(),
        rotation_strategy: RotationStrategy::parse(&request.rotation_strategy)
            .expect("fixture rotation strategy"),
        min_codex_desktop_version: request.min_codex_desktop_version,
        min_codex_cli_version: request.min_codex_cli_version,
        usage_retention_days: u32::try_from(request.usage_retention_days).expect("u32"),
        ops_event_retention_days: u32::try_from(request.ops_event_retention_days).expect("u32"),
        audit_retention_days: u32::try_from(request.audit_retention_days).expect("u32"),
        request_tuning: request.request_tuning,
        updated_at: chrono::Utc::now(),
    };

    let response_fields: BTreeSet<String> =
        serde_json::to_value(RuntimeSettingsView::from(settings))
            .expect("serialize view")
            .as_object()
            .expect("view object")
            .keys()
            .cloned()
            .collect();
    let mut expected_fields = request_fields;
    expected_fields.insert("updatedAt".to_owned());
    expected_fields.insert("quotaResetWindowWeightsDefaults".to_owned());

    assert_eq!(response_fields, expected_fields);
}

#[test]
fn settings_request_should_reject_unknown_revision_field() {
    let mut body = update_body();
    body["expectedConfigRevision"] = json!(7);

    assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
}

#[test]
fn settings_request_requires_a_positive_config_revision() {
    let mut missing = update_body();
    missing.as_object_mut().unwrap().remove("configRevision");
    assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(missing).is_err());
    for invalid in [json!(null), json!(0), json!(-1), json!(1.5), json!("7")] {
        let mut body = update_body();
        body["configRevision"] = invalid;
        if let Ok(request) = serde_json::from_value::<UpdateRuntimeSettingsRequest>(body) {
            assert_eq!(request.validate().unwrap_err().field(), "configRevision");
        }
    }
}

#[tokio::test]
async fn settings_stale_revision_returns_conflict_without_overwriting_saved_values() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let router = app(fixture.state());
    let mut body = update_body();
    body["requestIntervalMs"] = json!(111);
    let response = router
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let saved = response_json(response).await["data"].clone();
    assert_eq!(saved["configRevision"], 8);

    body["requestIntervalMs"] = json!(222);
    let response = router
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = router
        .clone()
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(response_json(response).await["data"], saved);

    body["configRevision"] = saved["configRevision"].clone();
    let response = router
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let updated = response_json(response).await;
    assert_eq!(updated["data"]["configRevision"], 9);
    assert_eq!(updated["data"]["requestIntervalMs"], 222);
}

#[test]
fn settings_request_should_reject_removed_bucket_retention() {
    let mut body = update_body();
    body["bucketRetentionDays"] = json!(365);

    assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body).is_err());
}

#[tokio::test]
async fn settings_get_should_preserve_global_model_mappings() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .expect("settings response");
    let data = response_json(response).await["data"].clone();

    assert_eq!(
        (
            data["modelMappings"]["coding-default"].as_str(),
            data["modelMappings"]["grok-latest"].as_str(),
            data["rotationStrategy"].as_str()
        ),
        (Some("gpt-5.4"), Some("grok-4.5"), Some("smart"))
    );
}

#[tokio::test]
async fn settings_post_should_replace_global_model_mappings() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(update_body()),
        ))
        .await
        .expect("settings update response");
    let data = response_json(response).await["data"].clone();

    assert_eq!(data["configRevision"], 8);
    assert_eq!(data["modelMappings"]["gpt-5.4"], "gpt-5.5");
    assert_eq!(data["modelMappings"]["grok-latest"], "grok-4.5");
}

#[tokio::test]
async fn settings_post_and_reload_should_omit_legacy_global_opening_limit() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let expected_tuning = update_body()["requestTuning"].clone();
    let mut legacy_body = update_body();
    legacy_body["requestTuning"]["websocketMaxConnecting"] = json!(4);

    for body in [legacy_body, update_body()] {
        let body = with_current_revision(&fixture, body).await;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .expect("settings update response");
        assert_eq!(response.status(), StatusCode::OK);
        let data = response_json(response).await["data"].clone();
        assert_eq!(data["requestTuning"], expected_tuning);

        let response = app(fixture.state())
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .expect("settings reload response");
        assert_eq!(response.status(), StatusCode::OK);
        let data = response_json(response).await["data"].clone();
        assert_eq!(data["requestTuning"], expected_tuning);
    }
}

#[tokio::test]
async fn retired_default_models_do_not_block_a_native_settings_update() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut body = with_current_revision(&fixture, update_body()).await;
    body["excelDefaultModels"] = json!(["retired-model"]);
    body["requestTuning"]["websocketMaxRetries"] = json!(2);
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    let data = &response_json(response).await["data"];
    assert!(data.get("excelDefaultModels").is_none());
    assert_eq!(data["requestTuning"]["websocketMaxRetries"], 2);
}

#[tokio::test]
async fn retired_large_request_threshold_does_not_reappear_in_runtime_settings() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for value in [json!(null), json!(0), json!(4096), json!(64 * 1024 * 1024)] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        body["requestTuning"]["websocketLargeRequestThresholdBytes"] = value;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app(fixture.state())
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .unwrap();
        let data = response_json(response).await["data"].clone();
        assert!(
            data["requestTuning"]
                .get("websocketLargeRequestThresholdBytes")
                .is_none()
        );
        body["requestTuning"]
            .as_object_mut()
            .unwrap()
            .remove("websocketLargeRequestThresholdBytes");
        assert_eq!(data["requestTuning"], body["requestTuning"]);
        assert_eq!(data["rotationStrategy"], body["rotationStrategy"]);
    }
}

#[tokio::test]
async fn same_account_retries_round_trip_and_reject_invalid_updates_atomically() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let router = app(fixture.state());
    let read = || async {
        let response = router
            .clone()
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response_json(response).await["data"].clone()
    };
    assert_eq!(read().await["requestTuning"]["maxSameAccountRetries"], 3);
    for value in [0, 2, 31] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        body["requestTuning"]["maxSameAccountRetries"] = json!(value);
        let response = router
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response_json(response).await["data"]["requestTuning"]["maxSameAccountRetries"],
            value
        );
        let saved = read().await;
        assert_eq!(saved["requestTuning"]["maxSameAccountRetries"], value);
        assert_eq!(saved["requestTuning"]["maxAccountSwitches"], 7);
        assert_eq!(saved["requestTuning"]["websocketMaxRetries"], 9);
    }
    let before = read().await;
    for (invalid, expected) in [
        (json!(32), StatusCode::BAD_REQUEST),
        (json!(-1), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(1.5), StatusCode::UNPROCESSABLE_ENTITY),
        (json!("3"), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(false), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        body["requestTuning"]["maxSameAccountRetries"] = invalid;
        let response = router
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let after = read().await;
        assert_eq!(after["configRevision"], before["configRevision"]);
        assert_eq!(after["requestTuning"], before["requestTuning"]);
    }
}

#[tokio::test]
async fn smart_reset_windows_round_trip_and_reject_invalid_weights() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut body = with_current_revision(&fixture, update_body()).await;
    let smart = json!({
        "loadWeight": 1.0, "quotaWeight": 0.8, "healthWeight": 1.0,
        "latencyWeight": 0.5, "resetWeight": 2.0, "queueWeight": 0.0,
        "preferHigherWeight": true,
        "resetWindowWeights": {"fiveHour": 1.5, "weekly": 2.0, "monthly": 3.0}
    });
    body["requestTuning"]["smartScheduling"] = smart.clone();
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for (field, value) in [
        ("fiveHour", json!(0.01)),
        ("weekly", json!(0.01)),
        ("monthly", json!(0.01)),
        ("toleranceMinutes", json!(30)),
    ] {
        let mut invalid = with_current_revision(&fixture, body.clone()).await;
        invalid["requestTuning"]["smartScheduling"]["resetWindowWeights"][field] = value;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(invalid),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(
        response_json(response).await["data"]["requestTuning"]["smartScheduling"],
        smart
    );
}

#[tokio::test]
async fn location_and_key_wait_settings_round_trip_without_changing_account_waiting() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (enabled, waiting, timeout) in [(true, 8, 45), (false, 0, 45)] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        body["requestTuning"]["openaiLocationOverrideEnabled"] = json!(enabled);
        body["requestTuning"]["openaiRequestLocation"] =
            json!({"country":"JP","region":" Tokyo ","city":" Tokyo ","timezone":"Asia/Tokyo"});
        body["requestTuning"]["maxWaitingPerKey"] = json!(waiting);
        body["requestTuning"]["keyQueueTimeoutSeconds"] = json!(timeout);
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app(fixture.state())
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .unwrap();
        let data = response_json(response).await["data"].clone();
        body["requestTuning"]["openaiRequestLocation"]["region"] = json!("Tokyo");
        body["requestTuning"]["openaiRequestLocation"]["city"] = json!("Tokyo");
        assert_eq!(data["requestTuning"], body["requestTuning"]);
        assert_eq!(data["rotationStrategy"], body["rotationStrategy"]);
    }
}

#[tokio::test]
async fn custom_location_settings_reject_invalid_values_without_mutation() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    let original = response_json(response).await["data"].clone();
    for (field, invalid, expected) in [
        ("country", json!("us"), StatusCode::BAD_REQUEST),
        ("city", json!(""), StatusCode::BAD_REQUEST),
        ("region", json!("bad\nvalue"), StatusCode::BAD_REQUEST),
        (
            "timezone",
            json!("Invalid/Zone"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let mut body = update_body();
        let mut location =
            json!({"country":"JP","region":"Tokyo","city":"Tokyo","timezone":"Asia/Tokyo"});
        location[field] = invalid;
        body["requestTuning"]["openaiRequestLocation"] = location;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{field}");
    }
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(response_json(response).await["data"], original);
}

#[tokio::test]
async fn account_busy_wait_settings_should_round_trip_enabled_disabled_and_inherited() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut disabled = update_body();
    disabled["requestTuning"]["accountBusyWaitEnabled"] = json!(false);
    let mut inherited = update_body();
    inherited["requestTuning"] = json!({
        "accountBusyWaitEnabled": null,
        "maxWaitingPerAccount": null,
        "accountQueueTimeoutSeconds": null,
    });
    let mut legacy = update_body();
    legacy
        .as_object_mut()
        .expect("settings object")
        .remove("requestTuning");
    for body in [update_body(), disabled, inherited, legacy] {
        let body = with_current_revision(&fixture, body).await;
        let decoded: UpdateRuntimeSettingsRequest =
            serde_json::from_value(body.clone()).expect("decode settings");
        let mut expected =
            serde_json::to_value(decoded.request_tuning).expect("serialize overrides");
        expected["maxSameAccountRetries"] = json!(3);
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .expect("save wait settings");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response_json(response).await["data"]["requestTuning"],
            expected
        );
        let response = app(fixture.state())
            .oneshot(request(Method::GET, "/api/admin/settings", None))
            .await
            .expect("reload wait settings");
        assert_eq!(response.status(), StatusCode::OK);
        let data = response_json(response).await["data"].clone();
        assert_eq!(data["requestTuning"], expected);
        assert_eq!(data["modelMappings"], update_body()["modelMappings"]);
        assert_eq!(data["maxConcurrentPerAccount"], 5);
    }
}

#[tokio::test]
async fn account_busy_wait_settings_should_reject_invalid_values_without_mutation() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .expect("read original settings");
    let original = response_json(response).await["data"].clone();
    for (field, maximum) in [
        ("maxWaitingPerAccount", 1000),
        ("accountQueueTimeoutSeconds", 120),
    ] {
        for (invalid, expected_status) in [
            (json!(0), StatusCode::BAD_REQUEST),
            (json!(maximum + 1), StatusCode::BAD_REQUEST),
            (json!(-1), StatusCode::UNPROCESSABLE_ENTITY),
            (json!(1.5), StatusCode::UNPROCESSABLE_ENTITY),
            (json!("3"), StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let mut body = update_body();
            body["requestTuning"]["accountBusyWaitEnabled"] = json!(false);
            body["requestTuning"][field] = invalid;
            let response = app(fixture.state())
                .oneshot(request(
                    Method::POST,
                    "/api/admin/settings/update",
                    Some(body),
                ))
                .await
                .expect("reject invalid wait setting");
            assert_eq!(response.status(), expected_status, "{field}");
        }
    }
    for invalid in [json!(0), json!(1), json!("false")] {
        let mut body = update_body();
        body["requestTuning"]["accountBusyWaitEnabled"] = invalid;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .expect("reject non-boolean switch");
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .expect("reload unchanged settings");
    assert_eq!(response_json(response).await["data"], original);
}

#[tokio::test]
async fn client_downloads_should_return_validated_direct_links() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(
            Method::GET,
            "/api/admin/settings/client-downloads/codex-desktop/windows?refresh=true",
            None,
        ))
        .await
        .expect("client downloads response");

    assert_eq!(response.status(), StatusCode::OK);
    let data = response_json(response).await["data"].clone();
    assert_eq!(data["packages"][0]["architecture"], "x64");
    assert_eq!(data["packages"][0]["source"], "microsoft_store");
    assert_eq!(data["packages"][0]["version"], "26.825.6671.0");
    assert!(
        data["packages"][0]["downloadUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with("https://dl.delivery.mp.microsoft.com/"))
    );
}

#[test]
fn settings_request_should_reject_invalid_model_mapping_name() {
    let mut body = update_body();
    body["modelMappings"] = json!({ "\0": "gpt-5.5" });
    let request: UpdateRuntimeSettingsRequest =
        serde_json::from_value(body).expect("decode settings");

    assert_eq!(request.validate().unwrap_err().field(), "modelMappings");
}

#[tokio::test]
async fn settings_should_require_admin_auth() {
    let fixture = AdminTestFixture::new().await;
    let response = app(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/settings")
                .header("x-request-id", "req_unauthorized")
                .body(Body::empty())
                .expect("unauthorized request"),
        )
        .await
        .expect("unauthorized response");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_key_should_return_secret_only_on_regenerate() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/admin-api-key/regenerate",
            None,
        ))
        .await
        .expect("regenerate response");
    let data = response_json(response).await["data"].clone();

    assert!(
        data["key"]
            .as_str()
            .is_some_and(|key| key.starts_with("admin-") && key.len() == 70)
    );
}

#[tokio::test]
async fn admin_key_delete_should_use_fixed_post_path() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    fixture.settings.set_api_key("admin-valid-test-key");
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/admin-api-key/delete",
            None,
        ))
        .await
        .expect("delete response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn settings_should_accept_admin_api_key_header() {
    let fixture = AdminTestFixture::new().await;
    let key = format!("admin-{}", "a".repeat(64));
    fixture.auth.set_api_key(&key);
    let response = app(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/settings")
                .header("x-api-key", key)
                .header("x-request-id", "req_api_key")
                .body(Body::empty())
                .expect("api key request"),
        )
        .await
        .expect("api key response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_auth_should_accept_a_configured_request_id_header_name() {
    use axum::http::HeaderName;
    use tower_http::request_id::{MakeRequestUuid, SetRequestIdLayer};

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let custom = HeaderName::from_static("x-trace-id");
    let app = app(fixture.state()).layer(SetRequestIdLayer::new(custom, MakeRequestUuid));
    let unlabelled = Request::builder()
        .method(Method::GET)
        .uri("/api/admin/settings")
        .header(header::COOKIE, "cpr_admin_session=valid-session")
        .body(Body::empty())
        .expect("build settings request");

    let response = app.oneshot(unlabelled).await.expect("settings response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[test]
fn settings_request_validates_multiple_warmup_rules_in_partial_updates() {
    for (cron, valid) in [
        ("", true),
        ("0 8 * * MON-FRI", true),
        ("0 8 * * *;30 13 * * *", true),
        ("60 8 * * *", false),
        ("0 8 * * *;60 13 * * *", false),
        ("0 8 * * *;", false),
        ("0 8 * * *;;30 13 * * *", false),
        ("0 8 * * *\n30 13 * * *", false),
        ("0 8 * * *\r\n30 13 * * *", false),
    ] {
        let mut body = update_body();
        body["accountWarmupCron"] = json!(cron);
        let request: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
        assert_eq!(request.validate().is_ok(), valid, "{cron:?}");
    }
    let mut body = update_body();
    body["accountWarmupCron"] = json!(["* * * * *"; 26].join(";"));
    let request: UpdateRuntimeSettingsRequest = serde_json::from_value(body).unwrap();
    assert!(request.validate().is_err());
}

#[tokio::test]
async fn request_retention_round_trips_and_invalid_days_do_not_replace_it() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut body = with_current_revision(&fixture, update_body()).await;
    for days in [1, 30, 31, 32, 365, 3650, 3651, u32::MAX] {
        body["usageRetentionDays"] = json!(days);
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let saved = response_json(response).await;
        assert_eq!(saved["data"]["usageRetentionDays"], days);
        body["configRevision"] = saved["data"]["configRevision"].clone();
    }
    for (days, expected_status) in [
        (json!(0), StatusCode::BAD_REQUEST),
        (json!(u64::from(u32::MAX) + 1), StatusCode::BAD_REQUEST),
        (json!(-1), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(1.5), StatusCode::UNPROCESSABLE_ENTITY),
        (json!(null), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        body["usageRetentionDays"] = days;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), expected_status);
    }
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["data"]["usageRetentionDays"],
        u32::MAX
    );
}

#[tokio::test]
async fn quota_reset_weights_are_independent_complete_and_round_trip() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let weights = json!({"fiveHour": 0.1, "weekly": 10.0, "monthly": 2.5, "toleranceMinutes": 30});
    let mut valid = with_current_revision(&fixture, update_body()).await;
    valid["quotaResetWindowWeights"] = weights.clone();
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(valid.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    let data = response_json(response).await;
    assert_eq!(data["data"]["quotaResetWindowWeights"], weights);
    assert_eq!(
        data["data"]["quotaResetWindowWeightsDefaults"],
        json!({"fiveHour":0.0,"weekly":0.0,"monthly":0.0,"toleranceMinutes":0})
    );
    assert_eq!(data["data"]["requestTuning"], valid["requestTuning"]);
    let invalid_minutes = [json!(-1), json!(1.5), json!(1441), Value::Null].map(|minutes| {
        let mut invalid = weights.clone();
        invalid["toleranceMinutes"] = minutes;
        invalid
    });
    for invalid in [
        Value::Null,
        json!([0, 1, 0, 30]),
        json!({}),
        json!({"fiveHour":0,"weekly":1,"monthly":0}),
        json!({"fiveHour":1,"weekly":2,"toleranceMinutes":0}),
        json!({"fiveHour":0,"weekly":0,"monthly":0,"extra":1,"toleranceMinutes":0}),
        json!({"fiveHour":-0.1,"weekly":0,"monthly":0,"toleranceMinutes":0}),
        json!({"fiveHour":10.1,"weekly":0,"monthly":0,"toleranceMinutes":0}),
        json!({"fiveHour":0.01,"weekly":0,"monthly":0,"toleranceMinutes":0}),
    ]
    .into_iter()
    .chain(invalid_minutes)
    {
        let mut body = with_current_revision(&fixture, valid.clone()).await;
        body["quotaResetWindowWeights"] = invalid;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for readonly in [false, true] {
        let mut body = with_current_revision(&fixture, valid.clone()).await;
        if readonly {
            body["quotaResetWindowWeightsDefaults"] = weights.clone();
        } else {
            body.as_object_mut()
                .unwrap()
                .remove("quotaResetWindowWeights");
        }
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = app(fixture.state())
        .oneshot(request(Method::GET, "/api/admin/settings", None))
        .await
        .unwrap();
    assert_eq!(response_json(response).await["data"], data["data"]);
}

#[test]
fn backup_settings_report_secret_presence_without_serializing_the_secret() {
    use gateway_admin::model::backup::BackupSettings;
    use gateway_api::admin::backups::BackupSettingsView;

    for configured in [false, true] {
        let settings = BackupSettings {
            storage_revision: 1,
            endpoint: None,
            region: None,
            bucket: None,
            access_key_id: None,
            secret_access_key: configured.then(|| secrecy::SecretString::from("fixture-secret")),
            prefix: None,
            force_path_style: false,
            schedule_enabled: false,
            cron_expression: None,
            schedule_timezone: None,
            retention_days: 0,
            retention_count: 0,
            next_run_at: None,
            last_verified_at: None,
            updated_at: chrono::Utc::now(),
        };
        let response = serde_json::to_value(BackupSettingsView::from(settings)).unwrap();
        assert_eq!(response["secretConfigured"], configured);
        assert!(response.get("secretAccessKey").is_none());
        assert!(!response.to_string().contains("fixture-secret"));
    }
}

#[test]
fn prompt_rewrite_requires_names_and_prefixes_and_rejects_unknown_fields() {
    let mut body = update_body();
    for rule in [
        json!({"name":"规则", "matchMode":"prefix", "pattern":"prefix", "replacement":"", "unknownField":["xai"]}),
        json!({"name":"规则", "matchMode":"prefix", "pattern":"", "replacement":""}),
        json!({"matchMode":"prefix", "pattern":"prefix", "replacement":""}),
        json!({"name":"规则", "pattern":"prefix", "replacement":""}),
        json!({"name":"规则", "matchMode":"unknown", "pattern":"prefix", "replacement":""}),
        json!({"name":"", "matchMode":"prefix", "pattern":"prefix", "replacement":""}),
        json!({"name":"  ", "matchMode":"prefix", "pattern":"prefix", "replacement":""}),
    ] {
        body["promptRewriteRules"] = json!([rule]);
        assert!(serde_json::from_value::<UpdateRuntimeSettingsRequest>(body.clone()).is_err());
    }
}

#[tokio::test]
async fn prompt_rewrite_preview_uses_runtime_matching_and_rejects_invalid_rules() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut body = json!({
        "rule": {"name":"DSH", "matchMode":"regex", "pattern":"(?i)you are (DSH)", "replacement":"Agent $1"},
        "text":"You are DSH\nKeep this"
    });
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/prompt-rewrite/preview",
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["data"],
        json!({"matched":true,"output":"Agent DSH\nKeep this"})
    );
    body["rule"]["pattern"] = json!("[");
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/prompt-rewrite/preview",
            Some(body.clone()),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let mut update = update_body();
    update["promptRewriteRules"] = json!([body["rule"].clone()]);
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(update),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn prompt_rewrite_preview_is_authenticated_and_settings_preserve_omitted_rules() {
    let fixture = AdminTestFixture::new().await;
    let preview = json!({"rule":{"name":"Fixture","matchMode":"prefix","pattern":"Old","replacement":"New"},"text":"Old"});
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/prompt-rewrite/preview",
            Some(preview),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    fixture.auth.insert_session("valid-session");
    let rules = json!([{"name":"Fixture","providers":["openai"],"matchMode":"prefix","pattern":"Old","replacement":"New"}]);
    let mut body = with_current_revision(&fixture, update_body()).await;
    body["promptRewriteRules"] = rules.clone();
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["data"]["promptRewriteRules"],
        rules
    );
    for omitted in [true, false] {
        let mut body = with_current_revision(&fixture, update_body()).await;
        if omitted {
            body.as_object_mut().unwrap().remove("promptRewriteRules");
        } else {
            body["promptRewriteRules"] = Value::Null;
        }
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response_json(response).await["data"]["promptRewriteRules"],
            rules
        );
    }
}

#[tokio::test]
async fn saving_shared_settings_preserves_unchanged_platform_settings() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let saved = json!({"retired.fixture":{"enabled":false}});
    fixture.settings.settings.lock().unwrap().provider_settings = [(
        gateway_core::routing::ProviderKind::new("retired.fixture").unwrap(),
        gateway_core::account::OpaqueProviderData::new(
            json!({"enabled":false}).as_object().unwrap().clone(),
        ),
    )]
    .into();
    let mut update = update_body();
    update["providerSettings"] = saved.clone();
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(update),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await["data"]["providerSettings"],
        saved
    );
}

#[tokio::test]
async fn settings_update_rejects_unregistered_providers_and_unsupported_settings() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let mut body = update_body();
    body["providerRequestProfiles"] = json!({
        "unregistered":{"preset":"new"}
    });

    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body.clone()),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    for settings in [
        json!({"unregistered":{}}),
        json!({"openai":{"unexpected":true}}),
    ] {
        let mut update = update_body();
        update["providerSettings"] = settings;
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(update),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    body["providerRequestProfiles"] = json!({"unregistered":null});
    let response = app(fixture.state())
        .oneshot(request(
            Method::POST,
            "/api/admin/settings/update",
            Some(body),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn settings_update_rejects_incomplete_and_unknown_fields_without_writing() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let initial = fixture.settings.settings.lock().unwrap().clone();
    let mut unknown = update_body();
    unknown["unknownSetting"] = json!(true);
    let mut incomplete = update_body();
    incomplete
        .as_object_mut()
        .unwrap()
        .remove("refreshMarginSeconds");
    for body in [unknown, incomplete] {
        let response = app(fixture.state())
            .oneshot(request(
                Method::POST,
                "/api/admin/settings/update",
                Some(body),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(*fixture.settings.settings.lock().unwrap(), initial);
}
