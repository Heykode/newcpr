//! 管理鉴权、排班路由注册、校验和错误出口；事务行为由真实 PG 测试覆盖。
use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use gateway_admin::{
    model::{
        MutationContext, Revision,
        account_schedules::{ScheduleChange, ScheduleList, ScheduleQuery},
    },
    ports::{
        account_schedules::AccountScheduleStore,
        store::{AdminStoreError, AdminStoreErrorKind, AdminStoreResult},
    },
};
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

#[derive(Default)]
pub(crate) struct MemorySchedules {
    pub calls: AtomicUsize,
    pub saved: Mutex<Option<ScheduleChange>>,
}
#[async_trait]
impl AccountScheduleStore for MemorySchedules {
    async fn query(&self, _: &ScheduleQuery) -> AdminStoreResult<ScheduleList> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ScheduleList {
            revision: 7,
            policy: Default::default(),
            items: vec![],
            total: 0,
            groups: Some(vec![]),
            summary: None,
        })
    }
    async fn save(
        &self,
        change: ScheduleChange,
        _: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if change.revision != 7 {
            return Err(AdminStoreError::new(
                AdminStoreErrorKind::StaleRevision,
                "account schedule",
                "stale schedule",
            ));
        }
        *self.saved.lock().unwrap() = Some(change);
        Ok(Revision::new(8).unwrap())
    }
}
fn request(path: &str, body: Value, authenticated: bool) -> Request<Body> {
    let mut request = Request::post(path)
        .header("content-type", "application/json")
        .header("x-request-id", "schedule-test");
    if authenticated {
        request = request.header("cookie", "cpr_admin_session=valid-session");
    }
    request.body(Body::from(body.to_string())).unwrap()
}
#[tokio::test]
async fn schedule_routes_enforce_auth_validation_and_revision_without_losing_payload() {
    let fixture = super::super::AdminTestFixture::new().await;
    fixture.auth.insert_session("valid-session");
    let app = gateway_api::admin::accounts::router::<super::super::AdminTestState>()
        .with_state(fixture.state());
    let query = json!({"scope":"roster","page":1,"pageSize":20,"includeSummary":true});
    let response = app
        .clone()
        .oneshot(request(
            "/api/admin/accounts/schedules/query",
            query.clone(),
            false,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(fixture.schedules.calls.load(Ordering::SeqCst), 0);
    let response = app
        .clone()
        .oneshot(request("/api/admin/accounts/schedules/query", query, true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["data"]["revision"], 7);
    assert!(body["data"]["clock"]["minute"].as_u64().unwrap() < 1440);
    let calls = fixture.schedules.calls.load(Ordering::SeqCst);
    for body in [
        json!({"scope":"roster","page":0,"pageSize":20}),
        json!({"scope":"roster","page":1,"pageSize":101}),
    ] {
        let response = app
            .clone()
            .oneshot(request("/api/admin/accounts/schedules/query", body, true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(fixture.schedules.calls.load(Ordering::SeqCst), calls);
    let mut change = json!({"revision":7,"targets":[{"kind":"account","id":"acct_shift","action":{"set":[{"id":"11111111-1111-4111-8111-111111111111","start":1200,"end":480}]}}]});
    let response = app
        .clone()
        .oneshot(request(
            "/api/admin/accounts/schedules/update",
            change.clone(),
            true,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .schedules
            .saved
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .targets[0]
            .id,
        "acct_shift"
    );
    change["revision"] = json!(6);
    let response = app
        .oneshot(request(
            "/api/admin/accounts/schedules/update",
            change,
            true,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        fixture
            .schedules
            .saved
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .revision,
        7
    );
}
