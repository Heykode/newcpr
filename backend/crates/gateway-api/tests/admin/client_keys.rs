use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeZone as _, Utc};
use gateway_api::admin::client_keys::{
    self, ClientKeyCursorData, ClientKeyCursorValue, ClientKeyListData, ClientKeyMutationRequest,
    ClientKeySort, ClientKeySortDirection, ClientKeySortField, ClientKeyView,
    CreateClientKeyRequest, CreatedClientKeyData, ListClientKeysQuery, MutatedClientKeyData,
    RevealedClientKeyData, UpdateClientKeyRequest, decode_client_key_cursor,
    encode_client_key_cursor,
};
use serde_json::json;

use super::{AdminTestFixture, AdminTestState};

#[tokio::test]
async fn budget_reset_requires_auth_and_explicit_valid_period() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("budget-reset-session");
    let app = client_keys::router::<AdminTestState>().with_state(AdminTestState(fixture.services));
    for (authenticated, payload, status) in [
        (
            false,
            json!({"id":"key_test","period":"all"}),
            StatusCode::UNAUTHORIZED,
        ),
        (
            true,
            json!({"id":"key_test","period":"all"}),
            StatusCode::OK,
        ),
        (
            true,
            json!({"id":"key_test","period":"daily"}),
            StatusCode::OK,
        ),
        (
            true,
            json!({"id":"key_test","period":"weekly"}),
            StatusCode::OK,
        ),
        (
            true,
            json!({"id":"key_test"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            true,
            json!({"id":"key_test","period":"forever"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            true,
            json!({"id":"key_test","period":"all","amount":0}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/admin/client-keys/reset-budget")
            .header("content-type", "application/json")
            .header("x-request-id", "budget-reset-test");
        if authenticated {
            request = request.header("cookie", "cpr_admin_session=budget-reset-session");
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(payload.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status, "payload {payload}");
    }
}

#[test]
fn budget_inputs_preserve_decimal_precision_and_omitted_updates() {
    let payload = json!({"name": "budget", "groupIds": [], "maxConcurrency": 3,
        "requestsPerMinute": 0, "dailyLimitUsd": "0.1234567891", "weeklyLimitUsd": "15"});
    let command = serde_json::from_value::<CreateClientKeyRequest>(payload.clone())
        .unwrap()
        .into_command()
        .unwrap();
    assert_eq!(command.budget.daily_usd.canonical(), "0.1234567891");
    assert_eq!(command.budget.weekly_usd.canonical(), "15");
    assert_eq!(command.limits.max_concurrency, 3);
    for field in ["dailyLimitUsd", "weeklyLimitUsd"] {
        for invalid in ["-1", "NaN", "1e3", "10000000000", "0.00000000001", ""] {
            let mut payload = payload.clone();
            payload[field] = json!(invalid);
            assert_eq!(
                serde_json::from_value::<CreateClientKeyRequest>(payload)
                    .unwrap()
                    .into_command()
                    .unwrap_err()
                    .field(),
                field
            );
        }
    }
    let mut update = payload;
    update["id"] = json!("key_budget");
    update.as_object_mut().unwrap().remove("dailyLimitUsd");
    update["weeklyLimitUsd"] = json!("0");
    let command = serde_json::from_value::<UpdateClientKeyRequest>(update)
        .unwrap()
        .into_command()
        .unwrap();
    assert_eq!(command.daily_limit_usd, None);
    assert_eq!(
        command.weekly_limit_usd,
        Some(gateway_core::metering::Decimal::ZERO)
    );
}

#[test]
fn client_key_queries_should_reject_unknown_zero_and_oversized_fields() {
    let unknown = serde_json::from_value::<ListClientKeysQuery>(json!({ "other": true }));
    let zero = serde_json::from_value::<ListClientKeysQuery>(json!({ "limit": 0 }))
        .expect("deserialize zero limit");
    let oversized = serde_json::from_value::<ListClientKeysQuery>(json!({
        "cursor": "a".repeat(513)
    }))
    .expect("deserialize oversized cursor");
    let oversized_search = serde_json::from_value::<ListClientKeysQuery>(json!({
        "search": "a".repeat(257)
    }))
    .expect("deserialize oversized search");
    let secret_search = serde_json::from_value::<ListClientKeysQuery>(json!({
        "search": format!("sk_{}", "a".repeat(43))
    }))
    .expect("deserialize secret search");
    let invalid_sort = serde_json::from_value::<ListClientKeysQuery>(json!({
        "sortBy": "plaintextKey",
        "sortDirection": "asc"
    }))
    .expect("deserialize invalid sort");

    assert!(unknown.is_err());
    assert_eq!(
        zero.into_command().expect_err("reject zero limit").field(),
        "limit"
    );
    assert_eq!(
        oversized
            .into_command()
            .expect_err("reject oversized cursor")
            .field(),
        "cursor"
    );
    assert_eq!(
        oversized_search
            .into_command()
            .expect_err("reject oversized search")
            .field(),
        "search"
    );
    assert_eq!(
        secret_search
            .into_command()
            .expect_err("reject full key in search")
            .field(),
        "search"
    );
    assert_eq!(
        invalid_sort
            .into_command()
            .expect_err("reject invalid sort")
            .field(),
        "sortBy"
    );
    let sorted = serde_json::from_value::<ListClientKeysQuery>(json!({
        "sortBy": "lastUsedAt",
        "sortDirection": "asc"
    }))
    .expect("deserialize valid sort")
    .into_command()
    .expect("validate sort");
    assert_eq!(
        sorted.sort.field,
        gateway_admin::model::client_keys::ClientKeySortField::LastUsedAt,
    );
    assert_eq!(
        sorted.sort.direction,
        gateway_admin::model::client_keys::SortDirection::Asc,
    );
    assert_eq!(
        serde_json::from_value::<ListClientKeysQuery>(json!({ "search": "  " }))
            .expect("deserialize blank search")
            .into_command()
            .expect("normalize blank search")
            .search,
        None
    );
    assert_eq!(
        serde_json::from_value::<ListClientKeysQuery>(json!({ "limit": u16::MAX }))
            .expect("deserialize maximum u16 page size")
            .into_command()
            .expect("accept maximum u16 page size")
            .page_size
            .get(),
        u16::MAX
    );
}

#[test]
fn client_key_mutations_should_validate_text_limits_and_unknown_fields() {
    let valid = serde_json::from_value::<CreateClientKeyRequest>(json!({
        "name": "terminal key",
        "label": "production",
        "groupIds": [],
        "maxConcurrency": 2,
        "requestsPerMinute": 60
    }))
    .expect("deserialize create")
    .into_command()
    .expect("validate create");
    assert_eq!(valid.name, "terminal key");

    for (payload, field) in [
        (
            json!({
                "name": " ",
                "groupIds": [],
                "maxConcurrency": 0,
                "requestsPerMinute": 0
            }),
            "name",
        ),
        (
            json!({
                "name": "key",
                "groupIds": [],
                "maxConcurrency": u64::MAX,
                "requestsPerMinute": 0
            }),
            "maxConcurrency",
        ),
    ] {
        let request = serde_json::from_value::<CreateClientKeyRequest>(payload)
            .expect("deserialize invalid create shape");
        assert_eq!(
            request
                .into_command()
                .expect_err("reject invalid create")
                .field(),
            field
        );
    }

    assert!(
        serde_json::from_value::<UpdateClientKeyRequest>(json!({
            "id": "key_1",
            "expectedConfigRevision": 1,
            "name": "key",
            "groupIds": [],
            "maxConcurrency": 0,
            "requestsPerMinute": 0,
            "tokensPerMinute": 0
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<CreateClientKeyRequest>(json!({
            "expectedConfigRevision": 7,
            "name": "terminal key",
            "groupIds": [],
            "maxConcurrency": 2,
            "requestsPerMinute": 60
        }))
        .is_err()
    );
    let mutation_id = serde_json::from_value::<ClientKeyMutationRequest>(json!({
        "id": "key_1"
    }))
    .expect("deserialize mutation")
    .into_id()
    .expect("validate mutation");
    assert_eq!(mutation_id, "key_1");
}

#[test]
fn client_key_cursor_should_round_trip_and_reject_noncanonical_input() {
    let created_at = Utc
        .with_ymd_and_hms(2026, 7, 18, 8, 0, 0)
        .single()
        .expect("valid time");
    let cursor = ClientKeyCursorData {
        sort: ClientKeySort {
            field: ClientKeySortField::CreatedAt,
            direction: ClientKeySortDirection::Desc,
        },
        value: ClientKeyCursorValue::CreatedAt(created_at),
        id: "key_cursor".to_owned(),
    };
    let encoded = encode_client_key_cursor(&cursor).expect("encode cursor");
    let decoded = decode_client_key_cursor(&encoded).expect("decode cursor");
    let wire = json!({
        "sort": { "field": "createdAt", "direction": "desc" },
        "value": { "kind": "createdAt", "value": "2026-07-18T08:00:00Z" },
        "id": "key_cursor"
    });

    assert_eq!(decoded, cursor);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&URL_SAFE_NO_PAD.decode(&encoded).unwrap())
            .unwrap(),
        wire
    );
    assert!(!encoded.contains("key_cursor"));
    for invalid in ["", "not-base64!", "e30"] {
        assert!(decode_client_key_cursor(invalid).is_err());
    }
    for (field, value) in [
        ("unknownField", json!(true)),
        ("id", json!(" ")),
        ("value", json!({ "kind": "enabled", "value": true })),
        (
            "sort",
            json!({ "field": "createdAt", "direction": "desc", "unknownField": true }),
        ),
    ] {
        let mut invalid = wire.clone();
        invalid[field] = value;
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&invalid).unwrap());
        assert_eq!(
            decode_client_key_cursor(&encoded)
                .expect_err("reject invalid cursor fields")
                .field(),
            "cursor"
        );
    }
}

#[test]
fn client_key_responses_should_keep_shape_and_redact_creation_debug() {
    let created_at = Utc
        .with_ymd_and_hms(2026, 7, 18, 8, 0, 0)
        .single()
        .expect("valid time");
    let view = ClientKeyView::from(gateway_admin::model::client_keys::ClientKeyRecord {
        validity: Default::default(),
        peer_sharing: Default::default(),
        request_profile_overrides: Default::default(),
        budget: Default::default(),
        id: gateway_core::policy::ClientApiKeyId::new("key_visible").expect("Client Key ID"),
        name: "visible".to_owned(),
        label: None,
        groups: Vec::new(),
        provider_kinds: vec![
            gateway_core::routing::ProviderKind::new("openai").expect("Provider kind"),
        ],
        prefix: "sk_visible12".to_owned(),
        enabled: true,
        limits: gateway_core::policy::RateLimits {
            max_concurrency: 2,
            requests_per_minute: 60,
        },
        created_at,
        updated_at: created_at,
        last_used_at: Some(created_at),
    });
    let list =
        serde_json::to_value(ClientKeyListData::new(vec![view], None, 1)).expect("serialize list");
    assert!(list.get("configRevision").is_none());
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["id"], "key_visible");
    assert_eq!(
        list["items"][0]["providerKinds"],
        serde_json::json!(["openai"])
    );
    assert_eq!(list["items"][0]["routingScope"], "all");
    assert_eq!(list["items"][0]["maxConcurrency"], 2);
    assert_eq!(list["items"][0]["requestsPerMinute"], 60);
    assert!(list["items"][0].get("tokensPerMinute").is_none());
    assert!(list["items"][0].get("policyJson").is_none());
    assert_eq!(list["items"][0]["dailyLimitUsd"], "0");
    assert_eq!(list["items"][0]["weeklyLimitUsd"], "0");
    assert_eq!(list["items"][0]["dailyUsedUsd"], "0");
    assert!(list["items"][0].get("unresolvedRequests").is_none());
    assert_eq!(
        DateTime::parse_from_rfc3339(
            list["items"][0]["lastUsedAt"]
                .as_str()
                .expect("serialized last-used timestamp")
        )
        .expect("parse serialized last-used timestamp"),
        created_at.fixed_offset()
    );
    assert!(list["items"][0].get("plaintextKey").is_none());

    let plaintext = format!("sk_{}", "a".repeat(43));
    let created = CreatedClientKeyData::new(
        "key_created".to_owned(),
        "sk_aaaaaaaaa".to_owned(),
        plaintext.clone(),
    );
    assert!(!format!("{created:?}").contains(&plaintext));
    let value = serde_json::to_value(created).expect("serialize created key");
    assert_eq!(value["plaintextKey"], plaintext);
    let revealed = RevealedClientKeyData::new("key_created".to_owned(), plaintext.clone());
    assert!(!format!("{revealed:?}").contains(&plaintext));
    assert_eq!(
        serde_json::to_value(revealed).expect("serialize revealed key"),
        json!({ "id": "key_created", "plaintextKey": plaintext })
    );
    assert_eq!(
        serde_json::to_value(MutatedClientKeyData::new("key_created".to_owned()))
            .expect("serialize mutation"),
        json!({ "id": "key_created" })
    );
}

#[tokio::test]
async fn reveal_route_should_use_query_id_and_no_store_response() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = client_keys::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/client-keys/reveal?id=key_1")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_reveal")
                .body(Body::empty())
                .expect("reveal request"),
        )
        .await
        .expect("reveal response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let body = to_bytes(response.into_body(), 4096)
        .await
        .expect("reveal body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("reveal JSON");
    assert_eq!(value["data"]["id"], "key_1");
    assert_eq!(
        value["data"]["plaintextKey"],
        format!("sk_{}", "a".repeat(43))
    );
}

#[tokio::test]
async fn list_route_should_accept_the_full_nonzero_u16_page_size() {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let response = client_keys::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::builder()
                .uri("/api/admin/client-keys?limit=65535")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header("x-request-id", "req_client_keys_max_page")
                .body(Body::empty())
                .expect("client key list request"),
        )
        .await
        .expect("client key list response");

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn key_usage_routes_freeze_cutoff_and_validate_before_store_access() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("key-usage-session");
    let app = gateway_api::admin::router::<AdminTestState>().with_state(fixture.state());
    let cutoff = Utc
        .with_ymd_and_hms(2026, 10, 1, 12, 30, 0)
        .unwrap()
        .timestamp_millis();
    for route in ["statistics", "statistics/models"] {
        for auth in [false, true] {
            let mut request = Request::builder()
                .header("x-request-id", "key-usage-request")
                .uri(format!(
                    "/api/admin/client-keys/{route}?id=key_usage&period=7d&asOf={cutoff}"
                ));
            if auth {
                request = request.header("cookie", "cpr_admin_session=key-usage-session");
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if auth {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
            if auth && route == "statistics" {
                let body: serde_json::Value = serde_json::from_slice(
                    &to_bytes(response.into_body(), usize::MAX).await.unwrap(),
                )
                .unwrap();
                assert_eq!(body["data"]["asOf"], cutoff);
                assert_eq!(body["data"]["dates"].as_array().unwrap().len(), 7);
                assert_eq!(body["data"]["totals"]["costUsd"], serde_json::Value::Null);
            }
        }
    }
    let queries = fixture.key_usage_queries.lock().unwrap().clone();
    assert_eq!(queries.len(), 2);
    assert_eq!(queries[0], queries[1]);
    assert_eq!(queries[0].0.end.timestamp_millis(), cutoff);
    assert_eq!(queries[0].1, "key_usage");
    for (query, status) in [
        ("id=key_usage&period=5d", StatusCode::BAD_REQUEST),
        ("id=key_usage&asOf=9999999999999", StatusCode::BAD_REQUEST),
        ("id=key_usage&metric=unknown", StatusCode::BAD_REQUEST),
        ("id=key_usage&other=1", StatusCode::BAD_REQUEST),
        ("id=key_missing", StatusCode::NOT_FOUND),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("x-request-id", "key-usage-request")
                    .uri(format!("/api/admin/client-keys/statistics?{query}"))
                    .header("cookie", "cpr_admin_session=key-usage-session")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{query}");
    }
    assert_eq!(fixture.key_usage_queries.lock().unwrap().len(), 2);
    for (method, path) in [
        ("GET", "budget-reference-accounts"),
        ("GET", "budget-alignment"),
        ("POST", "budget-alignment"),
        ("POST", "batch-update"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("x-request-id", "key-usage-request")
                    .method(method)
                    .uri(format!("/api/admin/client-keys/{path}"))
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
    }
}

#[test]
fn batch_key_wire_preserves_zero_and_omission_and_rejects_removed_profile_fields() {
    use gateway_api::admin::client_keys::BatchUpdateClientKeysRequest;
    let patch = serde_json::from_value::<BatchUpdateClientKeysRequest>(
        json!({"ids":["key_patch"],"maxConcurrency":0}),
    )
    .unwrap()
    .into_command()
    .unwrap();
    assert_eq!(patch.max_concurrency, Some(0));
    assert_eq!(patch.requests_per_minute, None);
    assert_eq!(patch.group_ids, None);
    assert_eq!(patch.daily_limit_usd, None);
    assert!(patch.request_profile_override_updates.is_empty());
    for legacy in ["openaiClientProfileOverride", "xaiClientProfileOverride"] {
        let mut input = json!({"ids":["key_patch"],"maxConcurrency":1});
        input[legacy] = json!({});
        assert!(serde_json::from_value::<BatchUpdateClientKeysRequest>(input).is_err());
    }
}

#[test]
fn profile_override_commands_preserve_valid_provider_identifiers() {
    use gateway_core::routing::ProviderKind;
    let profile = json!({"preset":"desktop"});
    let xai = json!({"preset":"managed"});
    let request: CreateClientKeyRequest = serde_json::from_value(json!({
        "name":"profile",
        "groupIds":[],
        "maxConcurrency":0,
        "requestsPerMinute":0,
        "providerRequestProfileOverrides": {
            "openai": profile,
            "xai": xai,
            "antigravity": {"versionMode":"fixed","desktopVersion":"2.34.0"},
        },
    }))
    .unwrap();
    let command = request.into_command().unwrap();
    assert_eq!(command.request_profile_overrides.len(), 3);
    assert!(
        command
            .request_profile_overrides
            .contains_key(&gateway_core::routing::ProviderKind::new("xai").expect("Provider kind"))
    );

    let unknown: CreateClientKeyRequest = serde_json::from_value(json!({
        "name":"profile",
        "groupIds":[],
        "maxConcurrency":0,
        "requestsPerMinute":0,
        "providerRequestProfileOverrides": {"provider.example":{"preset":"managed"}},
    }))
    .unwrap();
    assert!(
        unknown
            .into_command()
            .unwrap()
            .request_profile_overrides
            .contains_key(&ProviderKind::new("provider.example").unwrap())
    );

    let unknown_clear: UpdateClientKeyRequest = serde_json::from_value(json!({
        "id":"key_profile",
        "name":"profile",
        "groupIds":[],
        "maxConcurrency":0,
        "requestsPerMinute":0,
        "providerRequestProfileOverrides": {"provider.example":null},
    }))
    .unwrap();
    assert!(
        unknown_clear
            .into_command()
            .unwrap()
            .request_profile_override_updates
            .contains_key(&ProviderKind::new("provider.example").unwrap())
    );
}

#[test]
fn validity_wire_distinguishes_preservation_clear_and_invalid_dates() {
    let create =
        json!({"name":"validity", "groupIds":[], "maxConcurrency":0, "requestsPerMinute":0});
    assert_eq!(
        serde_json::from_value::<CreateClientKeyRequest>(create.clone())
            .unwrap()
            .into_command()
            .unwrap()
            .validity,
        Default::default()
    );
    let mut update = create.clone();
    update["id"] = json!("key_validity");
    assert_eq!(
        serde_json::from_value::<UpdateClientKeyRequest>(update.clone())
            .unwrap()
            .into_command()
            .unwrap()
            .validity,
        None
    );
    update["validity"] = json!({"startsAt":null,"expiresAt":null});
    assert_eq!(
        serde_json::from_value::<UpdateClientKeyRequest>(update)
            .unwrap()
            .into_command()
            .unwrap()
            .validity,
        Some(Default::default())
    );
    for invalid in [
        json!("tomorrow"),
        json!({"startsAt":"invalid","expiresAt":null}),
        json!({"startsAt":null,"expiresAt":null,"other":true}),
    ] {
        let mut payload = create.clone();
        payload["validity"] = invalid;
        assert!(serde_json::from_value::<CreateClientKeyRequest>(payload).is_err());
    }
}

#[tokio::test]
async fn key_validity_invalid_pairs_are_rejected_by_the_admin_entrypoint() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("validity-session");
    let app = client_keys::router::<AdminTestState>().with_state(AdminTestState(fixture.services));
    for validity in [
        json!({"startsAt":"2026-01-01T00:00:00Z","expiresAt":null}),
        json!({"startsAt":null,"expiresAt":"2026-01-01T00:00:00Z"}),
        json!({"startsAt":"2026-01-01T00:00:00Z","expiresAt":"2026-01-01T00:00:00Z"}),
        json!({"startsAt":"2026-01-02T00:00:00Z","expiresAt":"2026-01-01T00:00:00Z"}),
    ] {
        let payload = json!({"name":"validity", "groupIds":[], "maxConcurrency":0, "requestsPerMinute":0, "validity":validity});
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/admin/client-keys/create")
                    .header("content-type", "application/json")
                    .header("x-request-id", "validity-test")
                    .header("cookie", "cpr_admin_session=validity-session")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn client_key_options_require_admin_and_only_return_selection_fields() {
    use axum::http::{Method, StatusCode};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use gateway_core::policy::ClientApiKeyId;
    use tower::ServiceExt as _;

    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("options-admin");
    let record = fixture
        .services
        .client_keys()
        .reveal(&ClientApiKeyId::new("key-42").unwrap())
        .await
        .unwrap()
        .record;
    let expected = json!({"id": record.id.as_str(), "name": record.name, "prefix": record.prefix, "enabled": record.enabled});
    *fixture.client_key.lock().unwrap() = Some(record);
    let app = client_keys::router::<AdminTestState>().with_state(fixture.state());
    let wrong_sort = encode_client_key_cursor(&ClientKeyCursorData {
        sort: ClientKeySort {
            field: ClientKeySortField::Name,
            direction: ClientKeySortDirection::Asc,
        },
        value: ClientKeyCursorValue::Name("example".to_owned()),
        id: "key-42".to_owned(),
    })
    .unwrap();
    let admin = "cpr_admin_session=options-admin";
    for (query, cookie, status) in [
        ("", "", StatusCode::UNAUTHORIZED),
        ("?groupId=bad", admin, StatusCode::BAD_REQUEST),
        ("?limit=0", admin, StatusCode::BAD_REQUEST),
        ("?unknown=1", admin, StatusCode::BAD_REQUEST),
        (
            &format!("?cursor={wrong_sort}"),
            admin,
            StatusCode::BAD_REQUEST,
        ),
        ("?limit=200", admin, StatusCode::OK),
        (
            "?groupId=grp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            admin,
            StatusCode::OK,
        ),
    ] {
        let request = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/admin/client-keys/options{query}"))
            .header("cookie", cookie)
            .header("x-request-id", "req_key_options")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status, "{query}");
        if status.is_success() {
            let items = if query.starts_with("?groupId=") {
                json!([])
            } else {
                json!([expected])
            };
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(
                    &to_bytes(response.into_body(), 10240).await.unwrap()
                )
                .unwrap()["data"],
                json!({"items":items,"nextCursor":null})
            );
        }
    }
}
