use std::sync::Mutex;

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use chrono::Utc;
use gateway_admin::{
    model::{MutationContext, Revision, proxies::*},
    ports::{
        proxy::{ProbeRoute, ProxyProbe, ProxyStore},
        store::{AdminStoreError, AdminStoreErrorKind, AdminStoreResult},
    },
};
use gateway_core::account::ProviderAccountId;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{AdminTestFixture, AdminTestState};

#[derive(Default)]
pub(super) struct MemoryProxies(Mutex<Option<ProxyRecord>>, Mutex<Option<ProxyTestTargets>>);

fn missing() -> AdminStoreError {
    AdminStoreError::new(AdminStoreErrorKind::NotFound, "proxy", "missing proxy")
}

#[tokio::test]
async fn proxy_batches_keep_partial_results_and_never_echo_credentials() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let payload = json!([
        {"name":"bad","proxyUrl":"ftp://private:credential-marker@proxy.example:80"},
        {"name":"valid","proxyUrl":"http://private:credential-marker@proxy.example:80","maxWebsocketConnections":7}
    ]);
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/create-batch",
            Some(payload.clone()),
            false
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, response) = request(
        &fixture,
        "/api/admin/proxies/create-batch",
        Some(payload),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["data"][0]["status"], "failed");
    assert_eq!(response["data"][0]["httpStatus"], 400);
    assert!(response["data"][0]["code"].is_number());
    assert_eq!(response["data"][1]["status"], "succeeded");
    assert_eq!(
        response["data"][1]["data"]["record"]["maxWebsocketConnections"],
        7
    );
    assert!(!response.to_string().contains("credential-marker"));
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/test-batch",
            Some(json!([
                {"id":"proxy_test","revision":1},{"id":"proxy_test","revision":1}
            ])),
            true
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/create-batch",
            Some(json!([])),
            true
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[async_trait]
impl ProxyStore for MemoryProxies {
    async fn test_targets(&self) -> AdminStoreResult<ProxyTestTargets> {
        Ok(self
            .1
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| ProxyTestTargets {
                revision: Revision::new(1).unwrap(),
                targets: vec![],
            }))
    }
    async fn replace_test_targets(
        &self,
        settings: &ProxyTestTargets,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        let mut saved = self.1.lock().unwrap();
        let current = saved.as_ref().map_or(1, |value| value.revision.get());
        if current != settings.revision.get() {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::StaleRevision,
                "proxy test targets",
                "stale revision",
            ));
        }
        let revision = Revision::new(current + 1).unwrap();
        *saved = Some(ProxyTestTargets {
            revision,
            targets: settings.targets.clone(),
        });
        Ok(revision)
    }

    async fn remove_account(
        &self,
        proxy_id: &str,
        account_id: &ProviderAccountId,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        if proxy_id != "proxy_test" || account_id.as_str() != "acct_linked" {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "proxy account",
                "changed binding",
            ));
        }
        Ok(Revision::new(4).unwrap())
    }

    async fn reserve_import_pair(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> AdminStoreResult<gateway_admin::ports::proxy::ProxyImportReservation> {
        Err(missing())
    }
    async fn list(&self, query: ProxyListQuery) -> AdminStoreResult<ProxyPage> {
        let items: Vec<_> = self.0.lock().unwrap().iter().cloned().collect();
        Ok(ProxyPage {
            total: u64::try_from(items.len()).unwrap(),
            items,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }
    async fn get(&self, _: &str) -> AdminStoreResult<ProxyRecord> {
        self.0.lock().unwrap().clone().ok_or_else(missing)
    }
    async fn list_accounts(
        &self,
        query: ProxyAccountListQuery,
    ) -> AdminStoreResult<ProxyAccountPage> {
        if !self
            .0
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|record| record.id == query.proxy_id)
        {
            return Err(missing());
        }
        Ok(ProxyAccountPage {
            items: vec![ProxyAccountRef {
                business_bound: true,
                maintenance_bound: false,
                platform_icon: None,
                id: "acct_linked".to_owned(),
                name: "工作账号".to_owned(),
                email: Some("work@example.invalid".to_owned()),
                provider_kind: "openai".to_owned(),
                authentication_kind: "oauth".to_owned(),
                plan_type: Some("plus".to_owned()),
                plan_type_display: None,
                groups: vec![],
                enabled: true,
            }],
            total: 21,
            page: query.page,
            page_size: query.page_size.get(),
        })
    }
    async fn create(
        &self,
        command: NewProxy,
        _: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        let mut record = ProxyRecord {
            enabled: true,
            auto_location: command.auto_location,
            detected_location: None,
            request_location: command.request_location,
            id: "proxy_test".to_owned(),
            name: command.name,
            proxy: command.proxy,
            revision: Revision::new(1).unwrap(),
            account_count: 0,
            business_account_count: 0,
            maintenance_account_count: 0,
            pending_profile_count: Some(0),
            last_test: None,
            last_test_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        if let Some(test) = command.test {
            record.detected_location = record.detected_location_after_test(&test);
            record.last_test = Some(test);
            record.last_test_at = Some(Utc::now());
        }
        *self.0.lock().unwrap() = Some(record.clone());
        Ok(ProxyMutation {
            config_revision: record.revision,
            record,
        })
    }
    async fn update(
        &self,
        command: UpdateProxy,
        _: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        let mut stored = self.0.lock().unwrap();
        let record = stored.as_mut().ok_or_else(missing)?;
        if record.revision != command.revision {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "proxy",
                "stale proxy",
            ));
        }
        record.name = command.name;
        if let Some(enabled) = command.enabled {
            record.enabled = enabled;
        }
        if let Some(location) = command.request_location {
            record.request_location = location;
        }
        let connection_changed = command
            .proxy
            .as_ref()
            .is_some_and(|proxy| proxy != &record.proxy);
        if connection_changed
            || command
                .auto_location
                .is_some_and(|enabled| enabled != record.auto_location)
        {
            record.detected_location = None;
        }
        if connection_changed {
            record.last_test = None;
            record.last_test_at = None;
        }
        if let Some(enabled) = command.auto_location {
            record.auto_location = enabled;
        }
        if let Some(proxy) = command.proxy {
            record.proxy =
                proxy.with_max_websocket_connections(record.proxy.max_websocket_connections());
        }
        if let Some(limit) = command.max_websocket_connections {
            record.proxy = record.proxy.clone().with_max_websocket_connections(limit);
        }
        if let Some(test) = command.test {
            record.detected_location = record.detected_location_after_test(&test);
            record.last_test = Some(test);
            record.last_test_at = Some(Utc::now());
        }
        record.revision = Revision::new(record.revision.get() + 1).unwrap();
        Ok(ProxyMutation {
            config_revision: record.revision,
            record: record.clone(),
        })
    }
    async fn preview_delete(&self, ids: &[String]) -> AdminStoreResult<ProxyDeletePreview> {
        Ok(ProxyDeletePreview {
            business: 1,
            maintenance: 2,
            pending: 3,
            snapshots: ids.iter().map(|id| (id.clone(), "a".repeat(64))).collect(),
        })
    }
    async fn delete_checked(
        &self,
        command: &DeleteProxy,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        if let Some(snapshot) = &command.binding_snapshot
            && snapshot != &"a".repeat(64)
        {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "proxy bindings",
                "changed",
            ));
        }
        let mut stored = self.0.lock().unwrap();
        if !stored
            .as_ref()
            .is_some_and(|record| record.id == command.id && record.revision == command.revision)
        {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "proxy",
                "stale proxy",
            ));
        }
        stored.take();
        Ok(Revision::new(3).unwrap())
    }
    async fn record_test(
        &self,
        _: &str,
        revision: Revision,
        result: ProxyTestResult,
        _: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation> {
        let mut stored = self.0.lock().unwrap();
        let record = stored.as_mut().ok_or_else(missing)?;
        if record.revision != revision {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::Conflict,
                "proxy",
                "stale proxy",
            ));
        }
        record.detected_location = record.detected_location_after_test(&result);
        record.last_test = Some(result);
        record.last_test_at = Some(Utc::now());
        if record.auto_location {
            record.revision = Revision::new(record.revision.get() + 1).unwrap();
        }
        Ok(ProxyMutation {
            config_revision: record.revision,
            record: record.clone(),
        })
    }
}

pub(super) struct SuccessfulProbe;

#[tokio::test]
async fn proxy_enablement_roundtrips_and_omitted_updates_preserve_it() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, created) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({
            "name":"Office", "proxyUrl":"http://proxy.example:8080"
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["data"]["record"]["enabled"], true);
    for (revision, enabled, expected) in [
        (1, Some(false), false),
        (2, None, false),
        (3, Some(true), true),
    ] {
        let mut body = json!({"id":"proxy_test", "revision":revision, "name":"Office"});
        if let Some(enabled) = enabled {
            body["enabled"] = json!(enabled);
        }
        let (status, changed) =
            request(&fixture, "/api/admin/proxies/update", Some(body), true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(changed["data"]["record"]["enabled"], expected);
        assert_eq!(
            changed["data"]["record"]["endpoint"],
            created["data"]["record"]["endpoint"]
        );
        let (_, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
        assert_eq!(listed["data"]["items"][0]["enabled"], expected);
    }
}

#[tokio::test]
async fn proxy_location_api_preserves_omitted_and_clears_explicit_null() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let location = json!({"country":"JP","region":"Tokyo","city":"Tokyo","timezone":"Asia/Tokyo"});
    let (status, created) = request(&fixture, "/api/admin/proxies/create",
        Some(json!({"name":"location","proxyUrl":"http://127.0.0.1:8080","requestLocation":location})), true).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["data"]["record"]["requestLocation"], location);
    let (status, renamed) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({"id":"proxy_test","revision":1,"name":"renamed"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["data"]["record"]["requestLocation"], location);
    let (status, cleared) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({"id":"proxy_test","revision":2,"name":"renamed","requestLocation":null})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared["data"]["record"]["requestLocation"].is_null());
    for (invalid, expected_status) in [
        (
            json!({"country":"us","region":"Tokyo","city":"Tokyo","timezone":"Asia/Tokyo"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"country":"JP","region":"Tokyo","city":"","timezone":"Asia/Tokyo"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"country":"JP","region":"Tokyo","city":"Tokyo","timezone":"Invalid/Zone"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, _) = request(
            &fixture,
            "/api/admin/proxies/update",
            Some(
                json!({"id":"proxy_test","revision":3,"name":"renamed","requestLocation":invalid}),
            ),
            true,
        )
        .await;
        assert_eq!(status, expected_status);
    }
}

#[async_trait]
impl ProxyProbe for SuccessfulProbe {
    async fn test_target(
        &self,
        proxy: &gateway_core::account::OutboundProxy,
        endpoint: &str,
    ) -> gateway_admin::model::proxies::TargetProbeResult {
        assert_eq!(proxy.expose_url(), "http://proxy.example:8080/");
        assert_eq!(endpoint, "https://chatgpt.com/cdn-cgi/trace");
        TargetProbeResult {
            latency_ms: 18,
            outcome: TargetProbeOutcome::Http {
                status: 403,
                exit_ip: None,
            },
        }
    }

    async fn test(&self, proxy: ProbeRoute<'_>, detect_location: bool) -> ProxyTestResult {
        if let ProbeRoute::Proxy(proxy) = proxy {
            assert_eq!(
                proxy.expose_url(),
                "http://test-user:private-password@proxy.example:8080/"
            );
        }
        let exit_ip = match proxy {
            ProbeRoute::Deployment => "203.0.113.4",
            ProbeRoute::Direct => "203.0.113.3",
            ProbeRoute::Proxy(_) => "203.0.113.2",
        };
        ProxyTestResult {
            location: if detect_location {
                ProxyLocationDetection::Detected {
                    location: gateway_core::account::RequestLocation::default(),
                }
            } else {
                ProxyLocationDetection::NotRequested
            },
            success: true,
            latency_ms: 15,
            exit_ip: Some(exit_ip.parse().unwrap()),
            exit_ipv4: Some(exit_ip.parse().unwrap()),
            exit_ipv6: None,
            message: "Connected".to_owned(),
        }
    }
}

async fn request(
    fixture: &AdminTestFixture,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .header("x-request-id", "req_proxy_tests")
        .uri(path)
        .method(if body.is_some() { "POST" } else { "GET" });
    if authenticated {
        builder = builder.header(header::COOKIE, "cpr_admin_session=valid-session");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = gateway_api::admin::proxies::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    assert!(!text.contains("private-password"));
    assert!(!text.contains("test-user"));
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn proxy_routes_save_reload_test_rename_and_delete_without_exposing_credentials() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, created) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({
            "name": "  Office  ", "proxyUrl": "http://test-user:private-password@proxy.example:8080"
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["data"]["record"]["name"], "Office");
    assert_eq!(created["data"]["record"]["hasAuthentication"], true);
    assert_eq!(
        created["data"]["record"]["endpoint"],
        "http://proxy.example:8080/"
    );
    assert!(created["data"]["record"].get("proxyUrl").is_none());
    assert_eq!(created["data"]["record"]["accountCount"], 0);
    assert_eq!(created["data"]["record"]["businessAccountCount"], 0);
    assert_eq!(created["data"]["record"]["maintenanceAccountCount"], 0);
    assert!(created["data"]["record"].get("accounts").is_none());

    let (status, linked) = request(
        &fixture,
        "/api/admin/proxies/accounts?proxyId=proxy_test&page=2&pageSize=20&search=work",
        None,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        linked["data"]["page"],
        json!({"page":2,"pageSize":20,"total":21,"totalPages":2})
    );
    assert_eq!(
        linked["data"]["items"],
        json!([{
            "id":"acct_linked", "name":"工作账号", "email":"work@example.invalid",
            "businessBound":true, "maintenanceBound":false,
            "provider":"openai", "platformIcon":null, "enabled":true, "authenticationKind":"oauth",
            "planType":"plus", "planTypeDisplay":"Plus", "groups":[]
        }])
    );

    let (status, tested) = request(
        &fixture,
        "/api/admin/proxies/test",
        Some(json!({"id": "proxy_test", "revision": 1})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tested["data"]["lastTest"]["exitIp"], "203.0.113.2");
    let (_, listed) = request(
        &fixture,
        "/api/admin/proxies?page=1&pageSize=20",
        None,
        true,
    )
    .await;
    assert_eq!(listed["data"]["items"][0], tested["data"]);

    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({"id": "proxy_test", "revision": 1, "name": "Renamed"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/test",
        Some(json!({"id": "proxy_test", "revision": 1})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/test",
        Some(json!({"id": "proxy_test", "revision": 2})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, deleted) = request(
        &fixture,
        "/api/admin/proxies/delete",
        Some(json!([{"id": "proxy_test", "revision": 2}])),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        deleted["data"],
        json!([{"status":"succeeded","data":{"configRevision":3}}])
    );
    let (_, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert_eq!(listed["data"]["page"]["total"], 0);
}

#[tokio::test]
async fn proxy_delete_rejects_duplicate_targets_and_preserves_partial_results() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({"name":"Keep", "proxyUrl":"http://keep.example:8080"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let delete = "/api/admin/proxies/delete";
    let target = json!({"id":"proxy_test","revision":1});
    assert_eq!(
        request(&fixture, delete, Some(json!([target.clone()])), false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for path in [delete, "/api/admin/proxies/test-batch"] {
        assert_eq!(
            request(&fixture, path, Some(target.clone()), true).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        for invalid in [
            json!([]),
            json!(vec![Value::Null; 101]),
            json!([target.clone(), target.clone()]),
            json!([target.clone(), {"id":"proxy_test"}]),
            json!([target.clone(), {"id":"proxy_test","revision":1,"extra":true}]),
        ] {
            assert_eq!(
                request(&fixture, path, Some(invalid), true).await.0,
                StatusCode::BAD_REQUEST
            );
        }
    }
    let (status, response) = request(
        &fixture,
        delete,
        Some(json!([
            {"id":"proxy_test","revision":2}, {"id":"invalid","revision":0},
            {"id":"","revision":1}, ["proxy_test", 1], {"id":"missing","revision":1}
        ])),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = response["data"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    for (item, expected) in items.iter().zip([409, 400, 400, 400, 409]) {
        assert_eq!(item["status"], "failed");
        assert_eq!(item["httpStatus"], expected);
    }
    let (_, response) = request(&fixture, delete, Some(json!([null, target])), true).await;
    assert_eq!(response["data"][0]["httpStatus"], 400);
    assert_eq!(response["data"][1]["status"], "succeeded");
}

#[tokio::test]
async fn proxy_delete_preview_checks_auth_and_preserves_binding_conflicts() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let preview = "/api/admin/proxies/delete-preview";
    let ids = json!(["proxy_test"]);
    assert_eq!(
        request(&fixture, preview, Some(ids.clone()), false).await.0,
        StatusCode::UNAUTHORIZED
    );
    for invalid in [json!([]), json!([""]), json!(["same", "same"])] {
        assert_eq!(
            request(&fixture, preview, Some(invalid), true).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({"name":"Preview", "proxyUrl":"http://preview.example:8080"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, response) = request(&fixture, preview, Some(ids), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        response["data"],
        json!({"business":1,"maintenance":2,"pending":3,"snapshots":{"proxy_test":"a".repeat(64)}})
    );
    let delete = "/api/admin/proxies/delete";
    for (snapshot, expected) in [
        (Value::Null, 400),
        (json!(""), 400),
        (json!("b".repeat(64)), 409),
    ] {
        let target = json!({"id":"proxy_test","revision":1,"bindingSnapshot":snapshot});
        let (_, response) = request(&fixture, delete, Some(json!([target])), true).await;
        assert_eq!(response["data"][0]["httpStatus"], expected);
    }
    let snapshot = &response["data"]["snapshots"]["proxy_test"];
    let target = json!({"id":"proxy_test","revision":1,"bindingSnapshot":snapshot});
    let (_, deleted) = request(&fixture, delete, Some(json!([target])), true).await;
    assert_eq!(deleted["data"][0]["status"], "succeeded");
}

#[tokio::test]
async fn proxy_routes_require_auth_and_reject_invalid_input() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    assert_eq!(
        request(&fixture, "/api/admin/proxies", None, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/accounts?proxyId=proxy_test",
            None,
            false
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    for query in [
        "",
        "proxyId=",
        "proxyId=proxy_test&page=0",
        "proxyId=proxy_test&pageSize=0",
        "proxyId=proxy_test&pageSize=201",
        "proxyId=proxy_test&search=%00",
        "proxyId=proxy_test&unknown=1",
    ] {
        assert_eq!(
            request(
                &fixture,
                &format!("/api/admin/proxies/accounts?{query}"),
                None,
                true
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/accounts?proxyId=missing",
            None,
            true
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    for action in [
        "create",
        "update",
        "delete",
        "test",
        "probe",
        "accounts/remove",
    ] {
        assert_eq!(
            request(
                &fixture,
                &format!("/api/admin/proxies/{action}"),
                Some(json!({})),
                false
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
    for query in ["page=0", "pageSize=0", "pageSize=201", "unknown=1"] {
        assert_eq!(
            request(&fixture, &format!("/api/admin/proxies?{query}"), None, true)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    for body in [
        json!({"name":" ","proxyUrl":"http://proxy.example:8080"}),
        json!({"name":"Invalid","proxyUrl":""}),
    ] {
        assert_eq!(
            request(&fixture, "/api/admin/proxies/create", Some(body), true)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({"name":"Invalid","proxyUrl":"ftp://test-user:private-password@proxy.example"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn proxy_probe_returns_result_without_creating_a_saved_proxy() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, tested) = request(
        &fixture,
        "/api/admin/proxies/probe",
        Some(json!({
            "proxyUrl": "http://test-user:private-password@proxy.example:8080"
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tested["data"],
        json!({
            "location": {"status":"notRequested"},
            "success": true,
            "latencyMs": 15,
            "exitIp": "203.0.113.2",
            "exitIpv4": "203.0.113.2",
            "exitIpv6": null,
            "message": "Connected"
        })
    );
    let (status, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["data"]["items"], json!([]));
}

#[tokio::test]
async fn proxy_probe_does_not_modify_existing_connection_or_test_results() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let (status, created) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({
            "name": "Existing proxy", "proxyUrl": "http://saved.example:8080"
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/probe",
        Some(json!({
            "proxyUrl": "http://test-user:private-password@proxy.example:8080"
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert_eq!(listed["data"]["items"], json!([created["data"]["record"]]));
}

#[tokio::test]
async fn proxy_probe_accepts_direct_and_rejects_invalid_or_ambiguous_input() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (body, expected) in [
        (
            json!({"proxyUrl":"http://proxy.example:8080", "useDeploymentProxy":true}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"proxyUrl":""}), StatusCode::OK),
        (json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({"proxyUrl":null}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({"proxyUrl":"ftp://test-user:private-password@proxy.example"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"proxyUrl":"http://proxy.example", "id":"proxy_test"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"proxyUrl":"http://proxy.example", "targetUrl":"https://other.example"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, result) =
            request(&fixture, "/api/admin/proxies/probe", Some(body), true).await;
        assert_eq!(status, expected);
        if status == StatusCode::OK {
            assert_eq!(result["data"]["exitIpv4"], "203.0.113.3");
        }
    }
    let (status, deployed) = request(
        &fixture,
        "/api/admin/proxies/probe",
        Some(json!({"proxyUrl": "", "useDeploymentProxy": true})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deployed["data"]["exitIpv4"], "203.0.113.4");
    let (_, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert_eq!(listed["data"]["items"], json!([]));
}

#[tokio::test]
async fn proxy_account_removal_validates_binding_and_input() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for (body, expected) in [
        (
            json!({"proxyId":"", "accountId":"acct_linked"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"proxyId":"proxy_test", "accountId":""}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"proxyId":"proxy_test", "accountId":"invalid"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"proxyId":"proxy_test", "accountId":"acct_linked", "enabled":false}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            request(
                &fixture,
                "/api/admin/proxies/accounts/remove",
                Some(body),
                true
            )
            .await
            .0,
            expected
        );
    }
    let (status, result) = request(
        &fixture,
        "/api/admin/proxies/accounts/remove",
        Some(json!({"proxyId":"proxy_test", "accountId":"acct_linked"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["data"], json!({"configRevision":4}));
    let (status, result) = request(
        &fixture,
        "/api/admin/proxies/accounts/remove",
        Some(json!({"proxyId":"proxy_previous", "accountId":"acct_linked"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(result["message"], "账号的代理绑定已变化，请刷新后重试");
}

#[tokio::test]
async fn automatic_proxy_location_preserves_manual_values_and_fences_saved_tests() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let manual = json!({"country":"JP","region":"Tokyo","city":"Tokyo","timezone":"Asia/Tokyo"});
    let (status, created) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({
            "name":"Location test",
            "proxyUrl":"http://test-user:private-password@proxy.example:8080",
            "requestLocation":{"country":"JP","region":" Tokyo ","city":" Tokyo ","timezone":"Asia/Tokyo"}
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let record = &created["data"]["record"];
    assert_eq!(record["autoLocation"], false);
    assert_eq!(record["effectiveLocation"], manual);
    assert!(
        record["lastTest"].is_null(),
        "default-off creation must not probe"
    );

    let (status, manual_detection) = request(
        &fixture,
        "/api/admin/proxies/test",
        Some(json!({"id":"proxy_test","revision":1,"detectLocation":true})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manual_detection["data"]["autoLocation"], false);
    assert_eq!(manual_detection["data"]["effectiveLocation"], manual);
    assert_eq!(
        manual_detection["data"]["lastTest"]["location"]["status"],
        "detected"
    );

    let (status, enabled) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({
            "id":"proxy_test","revision":1,"name":"Location test","autoLocation":true
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let record = &enabled["data"]["record"];
    let detected = serde_json::to_value(gateway_core::account::RequestLocation::default()).unwrap();
    assert_eq!(record["autoLocation"], true);
    assert_eq!(record["requestLocation"], manual);
    assert_eq!(record["effectiveLocation"], detected);
    assert_eq!(record["lastTest"]["location"]["status"], "detected");

    let (_, renamed) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({
            "id":"proxy_test","revision":2,"name":"Renamed"
        })),
        true,
    )
    .await;
    assert_eq!(renamed["data"]["record"]["autoLocation"], true);
    assert_eq!(
        renamed["data"]["record"]["detectedLocation"], record["detectedLocation"],
        "rename must preserve detection timestamp, not perform a new lookup"
    );
    let (status, tested) = request(
        &fixture,
        "/api/admin/proxies/test",
        Some(json!({
            "id":"proxy_test","revision":3
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tested["data"]["revision"], 4);
    assert_eq!(
        request(
            &fixture,
            "/api/admin/proxies/update",
            Some(json!({
                "id":"proxy_test","revision":3,"name":"Stale"
            })),
            true
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    let (status, disabled) = request(
        &fixture,
        "/api/admin/proxies/update",
        Some(json!({
            "id":"proxy_test","revision":4,"name":"Renamed","autoLocation":false
        })),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disabled["data"]["record"]["effectiveLocation"], manual);
    assert!(disabled["data"]["record"]["detectedLocation"].is_null());
}

#[tokio::test]
async fn automatic_location_rejects_client_forged_results() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    for field in ["test", "detectedLocation", "effectiveLocation"] {
        let mut body = json!({"name":"Forged","proxyUrl":"http://proxy.example:8080"});
        body[field] = json!({"status":"detected"});
        assert_eq!(
            request(&fixture, "/api/admin/proxies/create", Some(body), true)
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let (_, tested) = request(
        &fixture,
        "/api/admin/proxies/probe",
        Some(json!({
            "proxyUrl":"http://test-user:private-password@proxy.example:8080", "detectLocation":true
        })),
        true,
    )
    .await;
    assert_eq!(tested["data"]["location"]["status"], "detected");
    let (_, listed) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert_eq!(listed["data"]["items"], json!([]));
}

#[tokio::test]
async fn site_tests_use_saved_targets_and_preserve_the_exit_test() {
    let fixture = AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let path = "/api/admin/proxies/targets";
    assert_eq!(
        request(&fixture, path, None, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (_, initial) = request(&fixture, path, None, true).await;
    let revision = &initial["data"]["revision"];
    let target = json!({"name":"ChatGPT","url":"https://chatgpt.com/cdn-cgi/trace"});
    for targets in [
        json!([{"name":"A","url":"http://example.org"}]),
        json!([{"name":"A","url":"https://user:pass@example.org"}]),
        json!([target, target]),
    ] {
        let (status, _) = request(
            &fixture,
            path,
            Some(json!({"revision":revision,"targets":targets})),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let settings = json!({"revision":revision,"targets":[target]});
    let (status, saved) = request(&fixture, path, Some(settings.clone()), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        request(&fixture, path, Some(settings), true).await.0,
        StatusCode::CONFLICT
    );
    let (status, _) = request(
        &fixture,
        "/api/admin/proxies/create",
        Some(json!({"name":"Office","proxyUrl":"http://proxy.example:8080"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let run_path = "/api/admin/proxies/targets/test";
    let mut run = json!({"proxyId":"proxy_test","targetName":"ChatGPT","revision":revision});
    assert_eq!(
        request(&fixture, run_path, Some(run.clone()), true).await.0,
        StatusCode::CONFLICT
    );
    run["revision"] = saved["data"]["revision"].clone();
    let (status, response) = request(&fixture, run_path, Some(run.clone()), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        response["data"],
        json!({"proxyName":"Office","result":{"kind":"http","status":403,"exitIp":null,"latencyMs":18}})
    );
    let (_, page) = request(&fixture, "/api/admin/proxies", None, true).await;
    assert!(page["data"]["items"][0]["lastTest"].is_null());
    run["targetName"] = json!("https://another.example");
    assert_eq!(
        request(&fixture, run_path, Some(run), true).await.0,
        StatusCode::NOT_FOUND
    );
}
