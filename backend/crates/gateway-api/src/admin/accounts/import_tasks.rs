//! Bounded background import requests and credential-free result projections.

use axum::extract::DefaultBodyLimit;
use gateway_admin::model::import_tasks::{
    ImportTaskDetail, ImportTaskInput, ImportTaskSummary, MAX_IMPORT_TASK_ITEMS, SubmitImportTask,
};
use sha2::{Digest as _, Sha256};

use super::*;

pub(super) fn router<S>() -> Router<S>
where
    S: AdminSessionState + Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/api/admin/accounts/import-tasks",
            get(list::<S>).post(submit::<S>),
        )
        .route("/api/admin/accounts/import-tasks/detail", get(detail::<S>))
        .route("/api/admin/accounts/import-tasks/stop", post(stop::<S>))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubmitRequest {
    submission_id: String,
    items: Vec<AccountImportRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TaskId {
    task_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SummaryView {
    task_id: String,
    created_at: String,
    finished_at: Option<String>,
    stop_requested: bool,
    total: usize,
    counts: CountsView,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountsView {
    pending: usize,
    running: usize,
    succeeded: usize,
    failed: usize,
    unknown: usize,
    skipped: usize,
    imported_accounts: usize,
}

impl From<ImportTaskSummary> for SummaryView {
    fn from(task: ImportTaskSummary) -> Self {
        let counts = task.counts;
        Self {
            task_id: task.task_id.to_string(),
            created_at: task.created_at.to_rfc3339(),
            finished_at: task.finished_at.map(|at| at.to_rfc3339()),
            stop_requested: task.stop_requested,
            total: task.total,
            counts: CountsView {
                pending: counts.pending,
                running: counts.running,
                succeeded: counts.succeeded,
                failed: counts.failed,
                unknown: counts.unknown,
                skipped: counts.skipped,
                imported_accounts: counts.imported_accounts,
            },
        }
    }
}

#[derive(Serialize)]
struct DetailView {
    #[serde(flatten)]
    summary: SummaryView,
    items: Vec<ItemView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemView {
    index: usize,
    provider: String,
    status: &'static str,
    account_ids: Vec<String>,
    account_emails: std::collections::BTreeMap<String, Option<String>>,
    message: Option<String>,
}

impl From<ImportTaskDetail> for DetailView {
    fn from(task: ImportTaskDetail) -> Self {
        Self {
            summary: task.summary.into(),
            items: task
                .items
                .into_iter()
                .map(|item| ItemView {
                    index: item.index,
                    provider: item.provider.to_string(),
                    status: item.status.as_str(),
                    account_ids: item
                        .account_ids
                        .into_iter()
                        .map(|id| id.to_string())
                        .collect(),
                    account_emails: item
                        .account_emails
                        .into_iter()
                        .map(|(id, email)| (id.to_string(), email))
                        .collect(),
                    message: item.message,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct ListView {
    items: Vec<SummaryView>,
}

async fn submit<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<SubmitRequest>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let submission_id = Uuid::parse_str(&request.submission_id)
        .map_err(|_| map_wire_error(WireValidationError::new("submissionId")))?;
    if submission_id.is_nil() {
        return Err(map_wire_error(WireValidationError::new("submissionId")));
    }
    if request.items.is_empty() || request.items.len() > MAX_IMPORT_TASK_ITEMS {
        return Err(map_wire_error(WireValidationError::new("items")));
    }
    // This serialization is solely for idempotency; never log or retain the bytes.
    let encoded = serde_json::to_vec(&request.items)
        .map_err(|_| map_wire_error(WireValidationError::new("items")))?;
    let fingerprint = Sha256::digest(&encoded).into();
    drop(encoded);
    let context = auth.context().mutation_context();
    let mut items = Vec::with_capacity(request.items.len());
    for item in request.items {
        let (provider, command, quality_template) = item
            .into_command(context.clone(), state.admin_services().account_templates())
            .await?;
        let provider = ProviderKind::new(match provider {
            AccountProvider::OpenAi => "openai",
            AccountProvider::Xai => "xai",
            AccountProvider::Antigravity => "antigravity",
        })
        .map_err(|_| map_wire_error(WireValidationError::new("provider")))?;
        items.push(ImportTaskInput {
            provider,
            command,
            quality_template,
        });
    }
    let icons = items
        .iter()
        .filter_map(|item| item.command.settings.as_ref()?.platform_icon.as_deref())
        .collect::<Vec<_>>();
    validate_platform_icons(&state, &icons).await?;
    let task = state
        .admin_services()
        .import_tasks()
        .submit(SubmitImportTask {
            submission_id,
            fingerprint,
            context,
            items,
        })
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::ACCEPTED,
        AdminEnvelope::ok(SummaryView::from(task)),
    ))
}

async fn list<S>(auth: AdminAuth, State(state): State<S>) -> impl IntoResponse
where
    S: AdminSessionState + Send + Sync,
{
    let items = state
        .admin_services()
        .import_tasks()
        .list(&auth.context().mutation_context())
        .into_iter()
        .map(SummaryView::from)
        .collect();
    AdminResponse::new(StatusCode::OK, AdminEnvelope::ok(ListView { items }))
}

async fn detail<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminQuery(query): AdminQuery<TaskId>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let task = state
        .admin_services()
        .import_tasks()
        .detail(
            &auth.context().mutation_context(),
            parse_task_id(&query.task_id)?,
        )
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(DetailView::from(task)),
    ))
}

async fn stop<S>(
    auth: AdminAuth,
    State(state): State<S>,
    AdminJson(request): AdminJson<TaskId>,
) -> Result<impl IntoResponse, AdminError>
where
    S: AdminSessionState + Send + Sync,
{
    let task = state
        .admin_services()
        .import_tasks()
        .stop(
            &auth.context().mutation_context(),
            parse_task_id(&request.task_id)?,
        )
        .map_err(map_service_error)?;
    Ok(AdminResponse::new(
        StatusCode::OK,
        AdminEnvelope::ok(DetailView::from(task)),
    ))
}

fn parse_task_id(value: &str) -> Result<Uuid, AdminError> {
    Uuid::parse_str(value).map_err(|_| map_wire_error(WireValidationError::new("taskId")))
}
