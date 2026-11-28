use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use gateway_admin::{
    model::proxies::{ProxyTestResult, TargetProbeResult},
    ports::proxy::{ProbeRoute, ProxyProbe},
};
use gateway_core::account::OutboundProxy;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{AdminTestFixture, AdminTestState, UnusedSystem};

struct PendingTargetProbe;
#[async_trait]
impl ProxyProbe for PendingTargetProbe {
    async fn test_target(&self, _: &OutboundProxy, _: &str) -> TargetProbeResult {
        std::future::pending().await
    }

    async fn test(&self, _: ProbeRoute<'_>, _: bool) -> ProxyTestResult {
        panic!("unexpected exit test");
    }
}

async fn post(fixture: &AdminTestFixture, path: &str, payload: Value) -> (StatusCode, Value) {
    let response = gateway_api::admin::proxies::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            Request::post(path)
                .header("x-request-id", "req_proxy_capacity")
                .header(header::COOKIE, "cpr_admin_session=valid-session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    (
        status,
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn full_target_probe_slots_report_proxy_capacity_instead_of_login_attempts() {
    let fixture =
        AdminTestFixture::with_ports(Arc::new(UnusedSystem), None, Arc::new(PendingTargetProbe))
            .await;
    fixture.auth.insert_session("valid-session");
    let targets = "/api/admin/proxies/targets";
    let initial = fixture.services.proxies().test_targets().await.unwrap();
    let (status, settings) = post(
        &fixture,
        targets,
        json!({"revision":initial.revision.get(),"targets":[{"name":"Hold","url":"https://example.com/hold"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(
        &fixture,
        "/api/admin/proxies/create",
        json!({"name":"Office","proxyUrl":"http://proxy.example:8080"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let probe = || {
        Box::pin(post(
            &fixture,
            "/api/admin/proxies/targets/test",
            json!({"proxyId":"proxy_test","targetName":"Hold","revision":settings["data"]["revision"]}),
        ))
    };
    let mut occupied = [probe(), probe(), probe(), probe()];
    for call in &mut occupied {
        assert!(futures::poll!(call).is_pending());
    }
    let mut fifth = probe();
    let std::task::Poll::Ready((status, body)) = futures::poll!(&mut fifth) else {
        panic!("a fifth probe should return immediately");
    };
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body,
        json!({"code":42902,"message":"代理测试已达并发上限","data":null})
    );
}
