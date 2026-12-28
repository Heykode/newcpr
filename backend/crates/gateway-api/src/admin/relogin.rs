//! Admin-authenticated relogin library; sensitive reads are explicit and no-store.

use super::wire::map_admin_service_error;
use super::{AdminAuth, AdminEnvelope, AdminError, AdminJson, AdminResponse, AdminSessionState};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use gateway_admin::model::relogin::{
    ReloginPushSelection, ReloginSettingsUpdate, ReloginTarget, ReloginWorkspaceMode,
};
use gateway_admin::model::relogin_templates::{ReloginTemplateConfig, ReloginTemplateSelection};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryRequest {
    id: String,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TotpRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportRequest {
    text: String,
    #[serde(default)]
    replace_existing: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnrollRequest {
    text: String,
    #[serde(default)]
    replace_existing: bool,
    settings: super::accounts::AccountImportSettingsRequest,
    outbound_proxy_id: Option<String>,
    quality_template: Option<gateway_admin::model::quality_ops::QualityTemplateSelection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnrollmentPlanRequest {
    id: String,
    revision: u64,
    mode: gateway_admin::model::relogin::EnrollmentPlanMode,
    when: Option<chrono::DateTime<chrono::Utc>>,
    new_account: Option<NewAccountForm>,
    template: Option<ReloginTemplateSelection>,
    quota_rule: Option<gateway_admin::model::relogin::EnrollmentQuotaRule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportedPlansRequest {
    revisions: std::collections::BTreeMap<String, u64>,
    mode: gateway_admin::model::relogin::EnrollmentPlanMode,
    when: Option<chrono::DateTime<chrono::Utc>>,
    new_account: NewAccountForm,
    template: Option<ReloginTemplateSelection>,
    quota_rule: Option<gateway_admin::model::relogin::EnrollmentQuotaRule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchPlansRequest {
    revisions: std::collections::BTreeMap<String, u64>,
    mode: gateway_admin::model::relogin::EnrollmentPlanMode,
    when: Option<chrono::DateTime<chrono::Utc>>,
    new_account: Option<NewAccountForm>,
    template: Option<ReloginTemplateSelection>,
    quota_rule: Option<gateway_admin::model::relogin::EnrollmentQuotaRule>,
    keep_existing_settings: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExportRequest {
    ids: Vec<String>,
    format: gateway_admin::model::relogin::ReloginExportFormat,
    confirm: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchRequest {
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueueRequest {
    ids: Vec<String>,
    #[serde(default)]
    workspace_mode: ReloginWorkspaceMode,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountQueueRequest {
    entry_id: String,
    revision: u64,
    target: ReloginTarget,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NewAccountForm {
    settings: super::accounts::AccountImportSettingsRequest,
    outbound_proxy_id: Option<String>,
    quality_template: Option<gateway_admin::model::quality_ops::QualityTemplateSelection>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PushRequest {
    new_account: Option<NewAccountForm>,
    #[serde(default, rename = "newAccountExcel")]
    _retired_excel: Option<serde::de::IgnoredAny>,
    custom_name: Option<String>,
    ids: Vec<String>,
    revisions: std::collections::BTreeMap<String, u64>,
    template: Option<ReloginTemplateSelection>,
    #[serde(default)]
    selections: std::collections::BTreeMap<String, ReloginPushSelection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TemplateSaveRequest {
    selection: Option<ReloginTemplateSelection>,
    config: ReloginTemplateConfig,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutomaticRequest {
    ids: Vec<String>,
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceRequest {
    id: String,
    workspace_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceResumeRequest {
    id: String,
    revision: u64,
    workspace_id: String,
}

pub fn router<S>() -> Router<S>
where
    S: AdminSessionState + Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/admin/relogin", get(list::<S>))
        .route("/api/admin/team-maintenance/detail", post(team_detail::<S>))
        .route("/api/admin/team-maintenance/desk", post(team_desk::<S>))
        .route(
            "/api/admin/team-maintenance/register",
            post(team_register::<S>),
        )
        .route("/api/admin/team-maintenance/start", post(team_start::<S>))
        .route(
            "/api/admin/team-maintenance/control",
            post(team_control::<S>),
        )
        .route("/api/admin/relogin/material", post(material::<S>))
        .route(
            "/api/admin/relogin/material/update",
            post(update_material::<S>),
        )
        .route("/api/admin/relogin/maintain", post(maintain::<S>))
        .route(
            "/api/admin/relogin/maintain/batch",
            post(maintain_batch::<S>),
        )
        .route("/api/admin/relogin/cancel", post(cancel::<S>))
        .route("/api/admin/relogin/input", post(email_input::<S>))
        .route("/api/admin/relogin/history", post(history::<S>))
        .route("/api/admin/relogin/totp", post(totp::<S>))
        .route("/api/admin/relogin/import", post(import::<S>))
        .route("/api/admin/relogin/import/plans", post(import_plans::<S>))
        .route(
            "/api/admin/relogin/enrollment-plan/batch",
            post(batch_plans::<S>),
        )
        .route("/api/admin/relogin/enroll", post(enroll::<S>))
        .route(
            "/api/admin/relogin/enrollment-plan",
            post(enrollment_plan::<S>),
        )
        .route("/api/admin/relogin/export", post(export::<S>))
        .route("/api/admin/relogin/queue", post(queue::<S>))
        .route("/api/admin/relogin/push", post(push::<S>))
        .route("/api/admin/relogin/delete", post(delete::<S>))
        .route("/api/admin/relogin/automatic", post(automatic::<S>))
        .route("/api/admin/relogin/workspace", post(workspace::<S>))
        .route(
            "/api/admin/relogin/workspace/resume",
            post(resume_workspace::<S>),
        )
        .route("/api/admin/relogin/settings", post(settings::<S>))
        .route("/api/admin/relogin/templates", get(templates::<S>))
        .route(
            "/api/admin/relogin/templates/save",
            post(save_template::<S>),
        )
        .route(
            "/api/admin/relogin/templates/delete",
            post(delete_template::<S>),
        )
        .route(
            "/api/admin/relogin/accounts/query",
            post(account_actions::<S>),
        )
        .route(
            "/api/admin/relogin/accounts/queue",
            post(queue_account::<S>),
        )
}

async fn history<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<HistoryRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .history(&request.id, request.before.as_deref())
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn totp<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TotpRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .totp(&request.id, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    let mut response =
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn enrollment_plan<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<EnrollmentPlanRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request
            .new_account
            .as_ref()
            .and_then(|form| form.settings.platform_icon.as_deref())
            .as_slice(),
    )
    .await?;
    let context = auth.context().mutation_context();
    let enrollment = request
        .new_account
        .map(|form| form.enrollment(&context))
        .transpose()?;
    state
        .admin_services()
        .relogin()
        .arrange(
            gateway_admin::model::relogin::EnrollmentPlanCommand {
                id: request.id,
                revision: request.revision,
                mode: request.mode,
                when: request.when,
                quota_rule: request.quota_rule,
                enrollment,
                template: request.template,
            },
            &context,
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

impl NewAccountForm {
    fn enrollment(
        self,
        context: &gateway_admin::model::MutationContext,
    ) -> Result<gateway_admin::model::relogin::ReloginEnrollment, AdminError> {
        let settings = self.settings.into_settings().map_err(|_| {
            AdminError::invalid_request(StatusCode::BAD_REQUEST, "账号入池设置不合法")
        })?;
        gateway_admin::model::relogin::ReloginEnrollment::new(
            settings,
            self.outbound_proxy_id,
            context.clone(),
        )
        .map(|value| value.with_quality_template(self.quality_template))
        .map_err(map_admin_service_error)
    }
}

async fn batch_plans<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<BatchPlansRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request
            .new_account
            .as_ref()
            .and_then(|form| form.settings.platform_icon.as_deref())
            .as_slice(),
    )
    .await?;
    let context = auth.context().mutation_context();
    let results = state
        .admin_services()
        .relogin()
        .arrange_batch(
            gateway_admin::model::relogin::BatchEnrollmentPlanCommand {
                revisions: request.revisions,
                mode: request.mode,
                when: request.when,
                enrollment: request
                    .new_account
                    .map(|form| form.enrollment(&context))
                    .transpose()?,
                template: request.template,
                quota_rule: request.quota_rule,
                keep_existing_settings: request.keep_existing_settings,
            },
            &context,
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(results),
    ))
}

async fn import_plans<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ImportedPlansRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request
            .new_account
            .settings
            .platform_icon
            .as_deref()
            .as_slice(),
    )
    .await?;
    let context = auth.context().mutation_context();
    let result = state
        .admin_services()
        .relogin()
        .arrange_imports(
            gateway_admin::model::relogin::ImportedEnrollmentPlanCommand {
                revisions: request.revisions,
                mode: request.mode,
                when: request.when,
                quota_rule: request.quota_rule,
                enrollment: request.new_account.enrollment(&context)?,
                template: request.template,
            },
            &context,
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn enroll<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<EnrollRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request.settings.platform_icon.as_deref().as_slice(),
    )
    .await?;
    let settings = request
        .settings
        .into_settings()
        .map_err(|_| AdminError::invalid_request(StatusCode::BAD_REQUEST, "账号导入设置不合法"))?;
    let enrollment = gateway_admin::model::relogin::ReloginEnrollment::new(
        settings,
        request.outbound_proxy_id,
        auth.context().mutation_context(),
    )
    .map_err(map_admin_service_error)?
    .with_quality_template(request.quality_template);
    let ids = state
        .admin_services()
        .relogin()
        .enroll(&request.text, request.replace_existing, enrollment)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::ACCEPTED,
        AdminEnvelope::ok(serde_json::json!({"ids": ids})),
    ))
}

async fn export<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ExportRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    if request.confirm != "export_sensitive_relogin" {
        return Err(AdminError::invalid_request(
            StatusCode::BAD_REQUEST,
            "请先确认导出敏感资料",
        ));
    }
    let data = state
        .admin_services()
        .relogin()
        .export(
            &request.ids,
            request.format,
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    let mut response = AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(data)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn account_actions<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<BatchRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .account_actions(&request.ids)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn queue_account<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<AccountQueueRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .queue_account(
            &request.entry_id,
            request.revision,
            &request.target,
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn list<S>(_: AdminAuth, State(state): State<S>) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .list()
        .await
        .map_err(map_admin_service_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)),
    ))
}

async fn import<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ImportRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let revisions = state
        .admin_services()
        .relogin()
        .import(&request.text, request.replace_existing)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(serde_json::json!({"imported": revisions.len(), "revisions": revisions})),
    ))
}

async fn queue<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<QueueRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .queue_with_workspace(&request.ids, request.workspace_mode)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn push<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<PushRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request
            .new_account
            .as_ref()
            .and_then(|form| form.settings.platform_icon.as_deref())
            .as_slice(),
    )
    .await?;
    let result = state
        .admin_services()
        .relogin()
        .push_with_selection(
            &request.ids,
            &request.revisions,
            gateway_admin::model::relogin_templates::ReloginNewAccountOptions {
                template: request.template,
                custom_name: request.custom_name,
                form: request
                    .new_account
                    .map(|form| {
                        Ok::<_, AdminError>(
                            gateway_admin::model::relogin_templates::ReloginNewAccountForm {
                                settings: form.settings.into_settings().map_err(|_| {
                                    AdminError::invalid_request(
                                        StatusCode::BAD_REQUEST,
                                        "账号导入设置不合法",
                                    )
                                })?,
                                outbound_proxy_id: form.outbound_proxy_id,
                                quality_template: form.quality_template,
                            },
                        )
                    })
                    .transpose()?,
            },
            &request.selections,
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn templates<S>(_: AdminAuth, State(state): State<S>) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .account_templates()
        .templates()
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn save_template<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TemplateSaveRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request.config.platform_icon.as_deref().as_slice(),
    )
    .await?;
    let result = state
        .admin_services()
        .account_templates()
        .save_template(request.selection, request.config)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}

async fn delete_template<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ReloginTemplateSelection>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .account_templates()
        .delete_template(request)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn delete<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<BatchRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .delete(&request.ids)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn automatic<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<AutomaticRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .automatic(&request.ids, request.enabled)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn workspace<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<WorkspaceRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .workspace(&request.id, request.workspace_id)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn resume_workspace<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<WorkspaceResumeRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .resume_workspace(&request.id, request.revision, &request.workspace_id)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn settings<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<ReloginSettingsUpdate>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .configure_update(request)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn maintain_batch<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<
        gateway_admin::model::relogin_maintenance::BatchMaintenanceCommand,
    >,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .maintain_batch(command, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    let mut response =
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn maintain<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<gateway_admin::model::relogin_maintenance::MaintenanceCommand>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .maintain(command, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    let mut response =
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CancelRequest {
    id: String,
    revision: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EmailInputRequest {
    id: String,
    challenge_id: String,
    action: gateway_admin::model::relogin_input::EmailInputAction,
    code: Option<String>,
}

async fn email_input<S>(
    _auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<EmailInputRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .submit_email_input(
            &command.id,
            gateway_admin::model::relogin_input::EmailInput {
                challenge_id: command.challenge_id,
                action: command.action,
                code: command.code,
            },
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())),
    ))
}

async fn cancel<S>(
    _auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<CancelRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .cancel(&command.id, command.revision)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

async fn material<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<TotpRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .maintenance_material(&command.id, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    let mut response =
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
async fn update_material<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(command): AdminJson<gateway_admin::model::relogin_maintenance::MaterialUpdate>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .update_material(command, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamRegisterRequest {
    id: String,
    revision: u64,
    mother: bool,
    proxy_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamControlRequest {
    id: String,
    revision: u64,
    resume: bool,
    remove_after_merge: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamStartRequest {
    id: String,
    #[serde(default)]
    timing: gateway_admin::model::team_maintenance::TeamTiming,
    revision: u64,
    action: gateway_admin::model::team_maintenance::TeamAction,
    workspace_id: String,
    seat_type: String,
    targets: Vec<gateway_admin::model::team_maintenance::TeamTarget>,
    new_account: Option<NewAccountForm>,
    confirm: Option<String>,
}
async fn team_desk<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<gateway_admin::model::team_desk::DeskRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .team_desk(request, &auth.context().mutation_context())
        .await
        .map_err(map_admin_service_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(result)),
    ))
}
async fn team_detail<S>(
    _: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TotpRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let result = state
        .admin_services()
        .relogin()
        .team_detail(&request.id)
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(result),
    ))
}
async fn team_register<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TeamRegisterRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .team_configure(
            &request.id,
            request.revision,
            request.mother,
            request.proxy_id.as_deref(),
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}
async fn team_control<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TeamControlRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    state
        .admin_services()
        .relogin()
        .team_decide(
            &request.id,
            request.revision,
            request.resume,
            request.remove_after_merge.as_deref(),
            &auth.context().mutation_context(),
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}
async fn team_start<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TeamStartRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    super::accounts::validate_platform_icons(
        &state,
        request
            .new_account
            .as_ref()
            .and_then(|form| form.settings.platform_icon.as_deref())
            .as_slice(),
    )
    .await?;
    let context = auth.context().mutation_context();
    let enrollment = request
        .new_account
        .map(|form| form.enrollment(&context))
        .transpose()?;
    state
        .admin_services()
        .relogin()
        .team_start(
            gateway_admin::model::team_maintenance::TeamCommand {
                id: request.id,
                timing: request.timing,
                revision: request.revision,
                action: request.action,
                workspace_id: request.workspace_id,
                seat_type: request.seat_type,
                targets: request.targets,
                enrollment,
                confirm: request.confirm,
            },
            &context,
        )
        .await
        .map_err(map_admin_service_error)?;
    Ok(AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(())))
}
