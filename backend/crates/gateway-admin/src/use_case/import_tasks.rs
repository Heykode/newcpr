//! Host-owned import queue; HTTP only submits work and reads snapshots.

use std::{
    collections::VecDeque,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use chrono::Utc;
use futures::{FutureExt as _, StreamExt as _, future::BoxFuture, stream::FuturesUnordered};
use gateway_core::{
    lifecycle::CancellationToken,
    task::{DaemonTask, WorkerTaskError},
};
use tokio::{sync::Notify, time::Instant};
use uuid::Uuid;

use super::{openai::OpenAiService, quality_ops::QualityOpsService, xai::XaiService};
use crate::model::{
    AdminError, AdminErrorKind, MutationActor, MutationContext,
    import_tasks::{
        ImportItemStatus, ImportTaskCounts, ImportTaskDetail, ImportTaskInput, ImportTaskItem,
        ImportTaskSummary, MAX_IMPORT_TASK_ITEMS, SubmitImportTask,
    },
};

const CONCURRENCY: usize = 3;
const MAX_ACTIVE_TASKS: usize = 8;
const MAX_RETAINED_TASKS: usize = 100;
const RETENTION: Duration = Duration::from_secs(3600);

pub trait ImportTasksService: Send + Sync {
    fn prepare_handoff(&self, _sharing: bool) -> bool {
        true
    }
    fn submit(&self, command: SubmitImportTask) -> Result<ImportTaskSummary, AdminError>;
    fn list(&self, context: &MutationContext) -> Vec<ImportTaskSummary>;
    fn detail(
        &self,
        context: &MutationContext,
        task_id: Uuid,
    ) -> Result<ImportTaskDetail, AdminError>;
    fn stop(
        &self,
        context: &MutationContext,
        task_id: Uuid,
    ) -> Result<ImportTaskDetail, AdminError>;
}

struct Entry {
    task_id: Uuid,
    submission_id: Uuid,
    fingerprint: [u8; 32],
    owner: MutationActor,
    created_at: chrono::DateTime<Utc>,
    finished_at: Option<chrono::DateTime<Utc>>,
    finished_instant: Option<Instant>,
    stop_requested: bool,
    items: Vec<ImportTaskItem>,
    inputs: Vec<Option<ImportTaskInput>>,
}

impl Entry {
    fn summary(&self) -> ImportTaskSummary {
        let mut counts = ImportTaskCounts::default();
        for item in &self.items {
            match item.status {
                ImportItemStatus::Pending => counts.pending += 1,
                ImportItemStatus::Running => counts.running += 1,
                ImportItemStatus::Succeeded => counts.succeeded += 1,
                ImportItemStatus::Failed => counts.failed += 1,
                ImportItemStatus::Unknown => counts.unknown += 1,
                ImportItemStatus::Skipped => counts.skipped += 1,
            }
            counts.imported_accounts += item.account_ids.len();
        }
        ImportTaskSummary {
            task_id: self.task_id,
            created_at: self.created_at,
            finished_at: self.finished_at,
            stop_requested: self.stop_requested,
            total: self.items.len(),
            counts,
        }
    }

    fn detail(&self) -> ImportTaskDetail {
        ImportTaskDetail {
            summary: self.summary(),
            items: self.items.clone(),
        }
    }

    fn finish_if_done(&mut self) {
        if self.finished_at.is_none()
            && self.items.iter().all(|item| {
                !matches!(
                    item.status,
                    ImportItemStatus::Pending | ImportItemStatus::Running
                )
            })
        {
            self.finished_at = Some(Utc::now());
            self.finished_instant = Some(Instant::now());
            self.inputs = Vec::new();
        }
    }

    fn stop(&mut self) {
        if self.finished_at.is_some() {
            return;
        }
        self.stop_requested = true;
        for (item, input) in self.items.iter_mut().zip(&mut self.inputs) {
            if item.status == ImportItemStatus::Pending {
                item.status = ImportItemStatus::Skipped;
                *input = None;
            }
        }
        self.finish_if_done();
    }
}

#[derive(Default)]
struct Registry {
    tasks: VecDeque<Entry>,
    shutting_down: bool,
    handoff: bool,
}

pub(crate) struct DefaultImportTasksService {
    registry: Mutex<Registry>,
    notify: Notify,
    openai: Arc<dyn OpenAiService>,
    xai: Arc<dyn XaiService>,
    antigravity: Option<Arc<dyn super::native_credentials::NativeCredentialService>>,
    quality_ops: Option<Arc<QualityOpsService>>,
}

impl DefaultImportTasksService {
    pub(crate) fn new_with_quality_ops(
        openai: Arc<dyn OpenAiService>,
        xai: Arc<dyn XaiService>,
        antigravity: Option<Arc<dyn super::native_credentials::NativeCredentialService>>,
        quality_ops: Option<Arc<QualityOpsService>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry: Mutex::default(),
            notify: Notify::new(),
            openai,
            xai,
            antigravity,
            quality_ops,
        })
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.tasks.retain(|entry| {
            entry
                .finished_instant
                .is_none_or(|at| at.elapsed() < RETENTION)
        });
        registry
    }

    fn take_next(&self) -> Option<(Uuid, usize, ImportTaskInput)> {
        let mut registry = self.registry();
        if registry.shutting_down {
            return None;
        }
        let task_index = registry
            .tasks
            .iter()
            .position(|entry| entry.inputs.iter().any(Option::is_some))?;
        // Rotate batches so one large submission cannot monopolize the queue.
        let mut entry = registry.tasks.remove(task_index)?;
        let index = entry.inputs.iter().position(Option::is_some)?;
        let input = entry.inputs[index].take()?;
        entry.items[index].status = ImportItemStatus::Running;
        let id = entry.task_id;
        registry.tasks.push_back(entry);
        Some((id, index, input))
    }

    async fn execute(&self, id: Uuid, index: usize, input: ImportTaskInput) {
        let ImportTaskInput {
            provider,
            command,
            quality_template,
        } = input;
        let context = command.context.clone();
        let operation = async {
            match provider.as_str() {
                "openai" => self.openai.import_document(command).await,
                "xai" => self.xai.import_document(command).await,
                "antigravity" => match &self.antigravity {
                    Some(service) => service.import_document(command).await,
                    None => Err(AdminError::invalid("Antigravity provider is unavailable")),
                },
                _ => Err(AdminError::invalid("Unsupported import provider")),
            }
        };
        let result = AssertUnwindSafe(operation).catch_unwind().await;
        let result = match result {
            Ok(Ok(result)) => {
                let warning = if let Some(selection) = quality_template {
                    if let Some(quality_ops) = self.quality_ops.as_ref() {
                        match quality_ops
                            .apply_template_to_accounts(
                                &selection,
                                &result.credential_ids,
                                &context,
                            )
                            .await
                        {
                            Ok(applied) => {
                                let failed = applied.iter().filter(|item| !item.success).count();
                                (failed > 0).then(|| {
                                    format!("账号已导入；监测模板有 {failed} 个账号未应用")
                                })
                            }
                            Err(error) => {
                                Some(format!("账号已导入；监测模板未应用：{}", error.message()))
                            }
                        }
                    } else {
                        Some("账号已导入；监测模板服务未配置".to_owned())
                    }
                } else {
                    None
                };
                Ok(Ok((result, warning)))
            }
            Ok(Err(error)) => Ok(Err(error)),
            Err(error) => Err(error),
        };
        let mut registry = self.registry();
        let Some(entry) = registry.tasks.iter_mut().find(|entry| entry.task_id == id) else {
            return;
        };
        let item = &mut entry.items[index];
        match result {
            Ok(Ok((result, warning))) => {
                item.status = ImportItemStatus::Succeeded;
                item.account_ids = result.credential_ids;
                item.account_emails = result.credential_emails;
                item.message = warning;
            }
            Ok(Err(error)) => {
                // Storage/publication can fail after commit. Never replay a possible RT exchange.
                item.status = if matches!(
                    error.kind(),
                    AdminErrorKind::UpstreamResultUnknown
                        | AdminErrorKind::Internal
                        | AdminErrorKind::Unavailable
                ) {
                    ImportItemStatus::Unknown
                } else {
                    ImportItemStatus::Failed
                };
                // Both concrete import services map raw provider/store errors to safe Admin errors.
                item.message = Some(error.message().to_owned());
            }
            Err(_) => {
                item.status = ImportItemStatus::Unknown;
                item.message = Some(
                    "Import interrupted; check the account list before importing again".to_owned(),
                );
            }
        }
        entry.finish_if_done();
    }
}

impl ImportTasksService for DefaultImportTasksService {
    fn prepare_handoff(&self, sharing: bool) -> bool {
        let mut registry = self.registry();
        if sharing
            && registry
                .tasks
                .iter()
                .any(|entry| entry.finished_at.is_none())
        {
            return false;
        }
        registry.handoff = sharing;
        true
    }

    fn submit(&self, command: SubmitImportTask) -> Result<ImportTaskSummary, AdminError> {
        if command.submission_id.is_nil()
            || command.items.is_empty()
            || command.items.len() > MAX_IMPORT_TASK_ITEMS
            || command.items.iter().any(|item| {
                !matches!(item.provider.as_str(), "openai" | "xai" | "antigravity")
                    || item.command.context.actor != command.context.actor
            })
        {
            return Err(AdminError::invalid(
                "Import task requires 1-200 valid inputs",
            ));
        }
        let mut registry = self.registry();
        if let Some(existing) = registry.tasks.iter().find(|entry| {
            entry.owner == command.context.actor && entry.submission_id == command.submission_id
        }) {
            return if existing.fingerprint == command.fingerprint {
                Ok(existing.summary())
            } else {
                Err(AdminError::conflict(
                    "Submission ID already used for different input",
                ))
            };
        }
        if registry.handoff {
            return Err(AdminError::unavailable(
                "Import paused during application handoff",
            ));
        }
        if registry.shutting_down {
            return Err(AdminError::unavailable("Import worker is shutting down"));
        }
        if registry
            .tasks
            .iter()
            .filter(|entry| entry.finished_at.is_none())
            .count()
            >= MAX_ACTIVE_TASKS
            || registry.tasks.len() >= MAX_RETAINED_TASKS
        {
            return Err(AdminError::new(
                AdminErrorKind::RateLimited,
                "Import queue is full; try again later",
            ));
        }
        let items = command
            .items
            .iter()
            .enumerate()
            .map(|(index, input)| ImportTaskItem {
                index: index + 1,
                provider: input.provider.clone(),
                status: ImportItemStatus::Pending,
                account_ids: Vec::new(),
                account_emails: Default::default(),
                message: None,
            })
            .collect();
        let entry = Entry {
            task_id: Uuid::now_v7(),
            submission_id: command.submission_id,
            fingerprint: command.fingerprint,
            owner: command.context.actor,
            created_at: Utc::now(),
            finished_at: None,
            finished_instant: None,
            stop_requested: false,
            items,
            inputs: command.items.into_iter().map(Some).collect(),
        };
        let summary = entry.summary();
        registry.tasks.push_back(entry);
        drop(registry);
        self.notify.notify_one();
        Ok(summary)
    }

    fn list(&self, context: &MutationContext) -> Vec<ImportTaskSummary> {
        let mut tasks: Vec<_> = self
            .registry()
            .tasks
            .iter()
            .filter(|entry| entry.owner == context.actor)
            .map(Entry::summary)
            .collect();
        tasks.sort_by_key(|entry| std::cmp::Reverse(entry.task_id));
        tasks
    }

    fn detail(
        &self,
        context: &MutationContext,
        task_id: Uuid,
    ) -> Result<ImportTaskDetail, AdminError> {
        self.registry()
            .tasks
            .iter()
            .find(|entry| entry.task_id == task_id && entry.owner == context.actor)
            .map(Entry::detail)
            .ok_or_else(|| AdminError::not_found("Import task not found or expired"))
    }

    fn stop(
        &self,
        context: &MutationContext,
        task_id: Uuid,
    ) -> Result<ImportTaskDetail, AdminError> {
        let mut registry = self.registry();
        let entry = registry
            .tasks
            .iter_mut()
            .find(|entry| entry.task_id == task_id && entry.owner == context.actor)
            .ok_or_else(|| AdminError::not_found("Import task not found or expired"))?;
        entry.stop();
        Ok(entry.detail())
    }
}

pub(crate) struct ImportTaskWorker(pub Arc<DefaultImportTasksService>);

struct WorkerRunGuard<'a> {
    service: &'a DefaultImportTasksService,
    cancellation: &'a CancellationToken,
}

impl Drop for WorkerRunGuard<'_> {
    fn drop(&mut self) {
        let mut registry = self.service.registry();
        if self.cancellation.is_cancelled() {
            registry.shutting_down = true;
        }
        let shutting_down = registry.shutting_down;
        for entry in &mut registry.tasks {
            if shutting_down {
                entry.stop();
            }
            // Host may exhaust its drain budget. Dropped exchanges must never stay running
            // forever or be replayed after a daemon restart.
            for item in &mut entry.items {
                if item.status == ImportItemStatus::Running {
                    item.status = ImportItemStatus::Unknown;
                    item.message = Some(
                        "Import interrupted; check the account list before importing again"
                            .to_owned(),
                    );
                }
            }
            entry.finish_if_done();
        }
    }
}

impl DaemonTask for ImportTaskWorker {
    fn run(
        &self,
        context: gateway_core::task::WorkerDaemonContext,
    ) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            let cancellation = context.cancellation().clone();
            let _guard = WorkerRunGuard {
                service: &self.0,
                cancellation: &cancellation,
            };
            let mut active = FuturesUnordered::new();
            // Keep one cancellation future; the neutral token registers a waiter per future.
            let cancelled = cancellation.cancelled();
            tokio::pin!(cancelled);
            let mut cleanup = tokio::time::interval(Duration::from_secs(60));
            loop {
                if cancellation.is_cancelled() {
                    let mut registry = self.0.registry();
                    registry.shutting_down = true;
                    for entry in &mut registry.tasks {
                        entry.stop();
                    }
                    break;
                }
                while active.len() < CONCURRENCY {
                    let Some((id, index, input)) = self.0.take_next() else {
                        break;
                    };
                    active.push(self.0.execute(id, index, input));
                }
                context.succeeded();
                tokio::select! {
                    () = &mut cancelled => {},
                    _ = active.next(), if !active.is_empty() => {},
                    () = self.0.notify.notified() => {},
                    _ = cleanup.tick() => { drop(self.0.registry()); },
                }
            }
            // Host owns the total shutdown budget; already-started imports may still commit.
            while active.next().await.is_some() {}
            Ok(())
        })
    }
}
