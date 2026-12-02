use super::{
    AdminAuth, AdminEnvelope, AdminError, AdminJson, AdminResponse, AdminSessionState,
    wire::map_admin_service_error,
};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use gateway_admin::model::google_profiles::GoogleProfileUpdate;
use serde::Deserialize;

pub fn router<S>() -> Router<S>
where
    S: AdminSessionState + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/admin/google-profiles", get(list::<S>))
        .route("/api/admin/google-profiles/import", post(import::<S>))
        .route("/api/admin/google-profiles/material", post(material::<S>))
        .route("/api/admin/google-profiles/totp", post(totp::<S>))
        .route("/api/admin/google-profiles/update", post(update::<S>))
        .route("/api/admin/google-profiles/delete", post(delete::<S>))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Import {
    text: String,
    #[serde(default)]
    replace_existing: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delete {
    id: String,
    revision: i64,
}

async fn list<S>(_: AdminAuth, State(state): State<S>) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let data = state
        .admin_services()
        .google_profiles()
        .list()
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(data)))
}
async fn import<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(input): AdminJson<Import>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let data = state
        .admin_services()
        .google_profiles()
        .import(
            &input.text,
            input.replace_existing,
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(data)))
}
async fn material<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(input): AdminJson<Target>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let data = state
        .admin_services()
        .google_profiles()
        .material(&input.id, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(data)))
}
async fn totp<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(input): AdminJson<Target>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let data = state
        .admin_services()
        .google_profiles()
        .totp(&input.id, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(data)))
}
async fn update<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(input): AdminJson<GoogleProfileUpdate>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .google_profiles()
        .update(input, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}
async fn delete<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(input): AdminJson<Delete>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .google_profiles()
        .delete(
            &input.id,
            input.revision,
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}
