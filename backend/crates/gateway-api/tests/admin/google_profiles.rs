use super::{AdminTestFixture, AdminTestState, UnusedSystem};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use gateway_admin::{
    model::{MutationContext, google_profiles::*},
    ports::{google_profiles::GoogleProfilesStore, store::AdminStoreResult},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt as _;

#[derive(Default)]
struct MemoryProfiles {
    reads: AtomicUsize,
}
#[async_trait::async_trait]
impl GoogleProfilesStore for MemoryProfiles {
    async fn list(&self) -> AdminStoreResult<Vec<GoogleProfileSummary>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(vec![GoogleProfileSummary {
            id: "12345678-1234-4234-8234-123456789abc".into(),
            email: "test@example.invalid".into(),
            revision: 1,
            notes: String::new(),
            in_pool: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }])
    }
    async fn import(
        &self,
        inputs: Vec<GoogleProfileInput>,
        _: bool,
        _: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileImportResult> {
        Ok(GoogleProfileImportResult {
            imported: inputs.len(),
            replaced: 0,
            skipped: 0,
        })
    }
    async fn material(
        &self,
        id: &str,
        _: bool,
        _: &MutationContext,
    ) -> AdminStoreResult<GoogleProfileMaterial> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(GoogleProfileMaterial {
            id: id.into(),
            email: "test@example.invalid".into(),
            revision: 1,
            password: "synthetic-password".into(),
            mfa_secret: "JBSWY3DPEHPK3PXP".into(),
            notes: String::new(),
        })
    }
    async fn update(&self, _: GoogleProfileUpdate, _: &MutationContext) -> AdminStoreResult<()> {
        Ok(())
    }
    async fn delete(&self, _: &str, _: i64, _: &MutationContext) -> AdminStoreResult<()> {
        Ok(())
    }
}

async fn request(
    fixture: &AdminTestFixture,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .uri(path)
        .method(if body.is_some() { "POST" } else { "GET" })
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-request-id", "google-profile-api-test");
    if authenticated {
        builder = builder.header(header::COOKIE, "cpr_admin_session=valid-session");
    }
    let response = gateway_api::admin::router::<AdminTestState>()
        .with_state(fixture.state())
        .oneshot(
            builder
                .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn google_profiles_require_auth_and_explicit_no_store_secret_reads() {
    let store = Arc::new(MemoryProfiles::default());
    let fixture = AdminTestFixture::with_profile_store(
        Arc::new(UnusedSystem),
        None,
        Arc::new(super::proxies::SuccessfulProbe),
        Some(store.clone()),
    )
    .await;
    fixture.auth.insert_session("valid-session");
    let id = "12345678-1234-4234-8234-123456789abc";
    for suffix in ["", "/material", "/totp", "/import", "/update", "/delete"] {
        let body = if suffix.is_empty() {
            None
        } else {
            Some(json!({"id":id}))
        };
        let (status, _) = request(
            &fixture,
            &format!("/api/admin/google-profiles{suffix}"),
            body,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    let (status, body) = request(&fixture, "/api/admin/google-profiles", None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["data"][0].get("password").is_none());
    assert!(body["data"][0].get("mfaSecret").is_none());
    let (status, body) = request(
        &fixture,
        "/api/admin/google-profiles/material",
        Some(json!({"id":id})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["password"], "synthetic-password");
    let (status, body) = request(
        &fixture,
        "/api/admin/google-profiles/totp",
        Some(json!({"id":id})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["code"].as_str().unwrap().len(), 6);
    assert!(body["data"].get("password").is_none());
    assert!(body["data"].get("mfaSecret").is_none());
    let reads = store.reads.load(Ordering::SeqCst);
    let (status, _) = request(
        &fixture,
        "/api/admin/google-profiles/material",
        Some(json!({"id":"bad"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(store.reads.load(Ordering::SeqCst), reads);
    let (status, _) = request(
        &fixture,
        "/api/admin/google-profiles/import",
        Some(json!({"text":"test@example.invalid----synthetic-password----JBSWY3DPEHPK3PXP"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = request(
        &fixture,
        "/api/admin/google-profiles/import",
        Some(json!({"text":"private-invalid-material"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.to_string().contains("private-invalid-material"));
}
