//! Single-instance, administrator-controlled error body storage.

mod capacity;
mod control;
mod evidence;
mod filter;
mod maintenance;
mod session;

use chrono::Utc;
use futures::future::BoxFuture;
use gateway_admin::{
    model::request_capture::*,
    ports::store::{AdminStoreError, AdminStoreErrorKind, AdminStoreResult},
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::task::{DaemonTask, WorkerTaskError};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Mutex, Semaphore, mpsc},
};
use uuid::Uuid;

use session::{ActiveTask, Budget, CaptureBundle};

pub struct CaptureManager {
    shared: Arc<Shared>,
    pool: PgPool,
    directory: PathBuf,
    instance_id: String,
    io: Mutex<()>,
    owner: Option<CancellationToken>,
    exports: Arc<Semaphore>,
    _directory_lock: Option<std::fs::File>,
}

struct Control {
    config: RequestCaptureConfig,
    tasks: Vec<Arc<ActiveTask>>,
}

struct Shared {
    control: RwLock<Control>,
    budget: Arc<Budget>,
    sessions: AtomicUsize,
    skipped: AtomicU64,
    fault: AtomicBool,
    sender: mpsc::Sender<CaptureBundle>,
}

pub struct CaptureWriter {
    manager: Arc<CaptureManager>,
    receiver: Mutex<mpsc::Receiver<CaptureBundle>>,
}

fn unavailable(_: impl std::fmt::Display) -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Unavailable,
        "request capture",
        "capture storage unavailable",
    )
}
fn conflict() -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::Conflict,
        "request capture",
        "capture is unavailable",
    )
}
fn missing() -> AdminStoreError {
    AdminStoreError::new(
        AdminStoreErrorKind::NotFound,
        "request capture",
        "capture not found",
    )
}
fn uuid(value: &str) -> AdminStoreResult<String> {
    Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| missing())
}

impl CaptureManager {
    pub async fn open(
        pool: PgPool,
        directory: PathBuf,
    ) -> AdminStoreResult<(Arc<Self>, CaptureWriter)> {
        Self::open_for_deployment(pool, directory, None).await
    }

    pub async fn open_for_deployment(
        pool: PgPool,
        directory: PathBuf,
        owner: Option<CancellationToken>,
    ) -> AdminStoreResult<(Arc<Self>, CaptureWriter)> {
        let handoff = owner.is_some();
        let standby = owner.as_ref().is_some_and(|gate| !gate.is_cancelled());
        let path = directory.clone();
        let storage = tokio::task::spawn_blocking(move || {
            use fs2::FileExt;
            std::fs::create_dir_all(&path)?;
            if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
                return Err(std::io::Error::other("capture directory is a symlink"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
                let lock = std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .mode(0o600)
                    .open(path.join(".lock"))?;
                if handoff {
                    std::fs::File::try_lock_shared(&lock).map_err(std::io::Error::other)?;
                } else {
                    lock.try_lock_exclusive()?;
                }
                let identity = path.join(".instance");
                let id = match std::fs::read_to_string(&identity) {
                    Ok(id) => Uuid::parse_str(id.trim())
                        .map_err(std::io::Error::other)?
                        .to_string(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        let id = Uuid::new_v4().to_string();
                        let mut file = std::fs::OpenOptions::new()
                            .create_new(true)
                            .write(true)
                            .mode(0o600)
                            .open(identity)?;
                        std::io::Write::write_all(&mut file, id.as_bytes())?;
                        file.sync_all()?;
                        id
                    }
                    Err(error) => return Err(error),
                };
                Ok::<_, std::io::Error>((lock, id))
            }
            #[cfg(not(unix))]
            {
                Err::<(std::fs::File, String), _>(std::io::Error::other(
                    "private capture storage requires Unix permissions",
                ))
            }
        })
        .await
        .map_err(unavailable)?;
        // Diagnostics are optional: an inaccessible or already-owned directory
        // disables capture, never the gateway or the ordinary request path.
        let (lock, instance_id, storage_fault) = match storage {
            Ok((lock, id)) => (Some(lock), id, false),
            Err(_) => {
                tracing::warn!("request capture storage unavailable; capture disabled");
                (None, Uuid::new_v4().to_string(), true)
            }
        };
        let value: Value =
            sqlx::query_scalar("select config from request_capture_config where singleton")
                .fetch_one(&pool)
                .await
                .map_err(unavailable)?;
        let config: RequestCaptureConfig = serde_json::from_value(value).map_err(unavailable)?;
        config.validate().map_err(unavailable)?;
        if handoff && storage_fault {
            return Err(unavailable("handoff storage lock"));
        }
        if !storage_fault && !handoff {
            sqlx::query("update request_capture_tasks set task=jsonb_set(jsonb_set(task,'{status}','\"interrupted\"'),'{expiresAt}',to_jsonb(least(expires_at,now()))), expires_at=least(expires_at,now()) where instance_id::text=$1 and task->>'status'='running'")
                .bind(&instance_id).execute(&pool).await.map_err(unavailable)?;
        }
        let (sender, receiver) = mpsc::channel(32);
        let manager = Arc::new(Self {
            shared: Arc::new(Shared {
                control: RwLock::new(Control {
                    config,
                    tasks: Vec::new(),
                }),
                budget: Arc::new(Budget(AtomicUsize::new(0))),
                sessions: AtomicUsize::new(0),
                skipped: AtomicU64::new(0),
                fault: AtomicBool::new(storage_fault),
                sender,
            }),
            pool,
            directory,
            instance_id,
            io: Mutex::new(()),
            owner,
            exports: Arc::new(Semaphore::new(2)),
            _directory_lock: lock,
        });
        if handoff {
            let _io = manager.io_guard().await?;
            manager.refresh_tasks().await?;
        }
        if !storage_fault && !standby && manager.cleanup().await.is_err() {
            manager.fault();
        }
        // On handoff the persisted task list is authoritative, including quota stops.
        if !handoff
            && !manager.shared.fault.load(Ordering::Acquire)
            && manager.restore_global_capture().await.is_err()
        {
            manager.fault();
        }
        Ok((
            manager.clone(),
            CaptureWriter {
                manager,
                receiver: Mutex::new(receiver),
            },
        ))
    }

    async fn io_guard(
        &self,
    ) -> AdminStoreResult<(tokio::sync::MutexGuard<'_, ()>, Option<std::fs::File>)> {
        let guard = self.io.lock().await;
        if self.owner.is_none() {
            return Ok((guard, None));
        }
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.directory.join(".io"))
            .map_err(unavailable)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok((guard, Some(file))),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(unavailable(error)),
            }
        }
    }

    async fn refresh_tasks(&self) -> AdminStoreResult<()> {
        let config: Value =
            sqlx::query_scalar("select config from request_capture_config where singleton")
                .fetch_one(&self.pool)
                .await
                .map_err(unavailable)?;
        let config: RequestCaptureConfig = serde_json::from_value(config).map_err(unavailable)?;
        config.validate().map_err(unavailable)?;
        let tasks: Vec<Value> = sqlx::query_scalar(
            "select task from request_capture_tasks where instance_id::text=$1 and expires_at>now() and task->>'status'='running' order by expires_at desc"
        ).bind(&self.instance_id).fetch_all(&self.pool).await.map_err(unavailable)?;
        let tasks = tasks
            .into_iter()
            .map(serde_json::from_value::<CaptureTask>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(unavailable)?;
        let mut control = self.shared.control.write().map_err(unavailable)?;
        control.config = config;
        control.tasks.retain(|entry| {
            let keep = tasks.iter().any(|task| task.id == entry.task.id);
            if !keep {
                entry.stopped.store(true, Ordering::Release);
            }
            keep
        });
        for task in tasks {
            if !control.tasks.iter().any(|entry| entry.task.id == task.id) {
                control.tasks.push(Arc::new(ActiveTask {
                    task,
                    stopped: AtomicBool::new(false),
                }));
            }
        }
        Ok(())
    }

    fn fault(&self) {
        self.shared.fault.store(true, Ordering::Release);
        if let Ok(control) = self.shared.control.read() {
            for task in &control.tasks {
                task.stopped.store(true, Ordering::Release);
            }
        }
    }

    fn file(&self, id: &str) -> AdminStoreResult<PathBuf> {
        Ok(self.directory.join(format!("{}.jsonl", uuid(id)?)))
    }

    fn global_task(config: &RequestCaptureConfig) -> CaptureTask {
        CaptureTask {
            id: Uuid::new_v4().to_string(),
            scope: CaptureScope::Global,
            target_id: String::new(),
            include_media: config.include_media,
            started_at: Utc::now(),
            // Global collection ends on an explicit stop, not a per-account timer.
            // Record retention below is independent of this task's lifetime.
            expires_at: chrono::DateTime::from_timestamp(253_402_300_799, 0).unwrap(),
            status: CaptureTaskStatus::Running,
        }
    }

    async fn restore_global_capture(&self) -> AdminStoreResult<()> {
        let config = self
            .shared
            .control
            .read()
            .map_err(unavailable)?
            .config
            .clone();
        if !config.enabled || !config.global_errors {
            return Ok(());
        }
        let task = Self::global_task(&config);
        sqlx::query("insert into request_capture_tasks(id,instance_id,task,expires_at) values($1::text::uuid,$2::text::uuid,$3,$4)")
            .bind(&task.id).bind(&self.instance_id).bind(serde_json::to_value(&task).map_err(unavailable)?)
            .bind(task.expires_at).execute(&self.pool).await.map_err(unavailable)?;
        self.shared
            .control
            .write()
            .map_err(unavailable)?
            .tasks
            .push(Arc::new(ActiveTask {
                task,
                stopped: AtomicBool::new(false),
            }));
        Ok(())
    }

    async fn tasks(&self) -> AdminStoreResult<Vec<CaptureTask>> {
        let rows: Vec<Value> = sqlx::query_scalar("select task from request_capture_tasks where instance_id::text=$1 order by expires_at desc limit 100")
            .bind(&self.instance_id).fetch_all(&self.pool).await.map_err(unavailable)?;
        rows.into_iter()
            .map(|row| serde_json::from_value(row).map_err(unavailable))
            .collect()
    }

    async fn cleanup(&self) -> AdminStoreResult<()> {
        if self.shared.fault.load(Ordering::Acquire) {
            return Ok(());
        }
        let _io = self.io_guard().await?;
        if let Some(owner) = &self.owner {
            self.refresh_tasks().await?;
            if !owner.is_cancelled() {
                return Ok(());
            }
        }
        // Retention is owned by log cleanup. Expiry still stops capture sessions.
        sqlx::query("update request_capture_tasks set task=jsonb_set(task,'{status}','\"expired\"') where instance_id::text=$1 and expires_at<=now() and task->>'status'='running'")
            .bind(&self.instance_id).execute(&self.pool).await.map_err(unavailable)?;
        let keep: Vec<String> = sqlx::query_scalar(
            "select r.id::text from request_capture_records r join request_capture_tasks t on t.id=r.task_id where t.instance_id::text=$1"
        ).bind(&self.instance_id).fetch_all(&self.pool).await.map_err(unavailable)?;
        let keep: BTreeSet<_> = keep.into_iter().map(|id| format!("{id}.jsonl")).collect();
        let mut entries = tokio::fs::read_dir(&self.directory)
            .await
            .map_err(unavailable)?;
        while let Some(entry) = entries.next_entry().await.map_err(unavailable)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name
                .strip_suffix(".jsonl")
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
                && entry.file_type().await.map_err(unavailable)?.is_file()
                && !keep.contains(&name)
            {
                tokio::fs::remove_file(entry.path())
                    .await
                    .map_err(unavailable)?;
            }
        }
        self.shared
            .control
            .write()
            .map_err(unavailable)?
            .tasks
            .retain(|task| {
                if task.task.expires_at <= Utc::now() {
                    task.stopped.store(true, Ordering::Release);
                }
                !task.stopped.load(Ordering::Acquire)
            });
        Ok(())
    }

    async fn persist(&self, bundle: CaptureBundle) -> AdminStoreResult<()> {
        let _io = self.io_guard().await?;
        if self.shared.fault.load(Ordering::Acquire) {
            return Ok(());
        }
        for (task_index, task) in &bundle.tasks {
            // Another slot may have stopped this task since the last local refresh.
            let exists: bool = sqlx::query_scalar("select exists(select 1 from request_capture_tasks where id::text=$1 and instance_id::text=$2 and (not $3 or (task->>'status'='running' and expires_at>now())))")
                .bind(&task.task.id).bind(&self.instance_id).bind(self.owner.is_some()).fetch_one(&self.pool).await.map_err(unavailable)?;
            if !exists {
                continue;
            }
            let mut bodies = BTreeMap::new();
            for (index, fragment) in bundle.fragments.iter().enumerate() {
                if fragment.task_mask & (1 << task_index) == 0 {
                    continue;
                }
                if task.task.scope == CaptureScope::Account
                    && fragment.stage.starts_with("upstream.")
                    && fragment.account.as_deref() != Some(task.task.target_id.as_str())
                {
                    continue;
                }
                let separate = matches!(fragment.stage, "upstream.event" | "downstream.event");
                let key = (
                    fragment.stage,
                    fragment.attempt,
                    fragment.exchange,
                    separate.then_some(index),
                );
                bodies.entry(key).or_insert_with(Vec::new).push(fragment);
            }
            let mut incomplete =
                bundle.incomplete || bundle.incomplete_tasks & (1 << task_index) != 0;
            let mut omission_reasons = bundle.omission_reasons.clone();
            if bundle.incomplete_tasks & (1 << task_index) != 0 {
                omission_reasons.push("task_stopped_or_expired");
            }
            let id = Uuid::new_v4().to_string();
            let file = self.file(&id)?;
            let config = self
                .shared
                .control
                .read()
                .map_err(unavailable)?
                .config
                .clone();
            let quota = u64::from(config.quota_mib) * 1024 * 1024;
            let overwrite = config.quota_policy == CaptureQuotaPolicy::Overwrite;
            // Complete a bounded new record before evicting usable history.
            let used = if overwrite {
                0
            } else {
                self.stored_totals().await?.0
            };
            let mut output = tokio::fs::OpenOptions::new();
            output.create_new(true).write(true);
            #[cfg(unix)]
            output.mode(0o600);
            let mut output = output.open(&file).await.map_err(unavailable)?;
            let mut bytes = 0u64;
            let result = async {
                write_line(&mut output, &json!({"schemaVersion":1,"requestId":bundle.request_id,
                    "accounts":bundle.accounts,"failedAccounts":bundle.failed_accounts,
                    "instanceId":self.instance_id,"error":true}), &mut bytes, used, quota).await?;
                for evidence in &bundle.evidence {
                    if evidence.task_mask & (1 << task_index) == 0 {
                        continue;
                    }
                    if task.task.scope == CaptureScope::Account && evidence.attempt != 0
                        && evidence.account.as_deref() != Some(task.task.target_id.as_str()) {
                        continue;
                    }
                    write_line(&mut output, &json!({"stage":"diagnostic.evidence",
                        "attempt":evidence.attempt,"body":evidence.body}), &mut bytes, used, quota).await?;
                }
                // Materialize one bounded stage at a time, not the entire record.
                for ((stage, attempt, exchange, _), fragments) in bodies {
                    let mut body = filter::BodyFilter::new();
                    for fragment in fragments {
                        body.push(&fragment.bytes);
                    }
                    let media = task.task.include_media;
                    let (events, partial) = tokio::task::spawn_blocking(move || body.finish(media))
                        .await.map_err(unavailable)?;
                    incomplete |= partial;
                    if partial && !omission_reasons.contains(&"body_filter_partial") {
                        omission_reasons.push("body_filter_partial");
                    }
                    for event in events {
                        write_line(&mut output,
                            &json!({"stage":stage,"attempt":attempt,"exchange":exchange,"body":event}),
                            &mut bytes, used, quota).await?;
                    }
                }
                write_line(&mut output, &json!({"captureEnd":{"incomplete":incomplete,"omissionReasons":omission_reasons}}),
                    &mut bytes, used, quota).await?;
                output.flush().await.map_err(unavailable)?;
                output.sync_all().await.map_err(unavailable)?;
                if overwrite {
                    self.make_room(bytes, quota).await?;
                }
                let record = CaptureRecord { id: id.clone(), task_id:task.task.id.clone(),
                    request_id:bundle.request_id.clone(), bytes, incomplete, created_at:Utc::now() };
                sqlx::query("insert into request_capture_records(id,task_id,record) values($1::text::uuid,$2::text::uuid,$3)")
                    .bind(&id).bind(&task.task.id).bind(serde_json::to_value(record).map_err(unavailable)?)
                    .execute(&self.pool).await.map_err(unavailable)?;
                Ok::<_, AdminStoreError>(())
            }.await;
            drop(output);
            if let Err(error) = result {
                tokio::fs::remove_file(&file).await.map_err(unavailable)?;
                self.shared.skipped.fetch_add(1, Ordering::Relaxed);
                if error.kind() == AdminStoreErrorKind::Conflict {
                    if overwrite {
                        // A record larger than the whole quota cannot fit. Skip
                        // that record without deleting history or stopping capture.
                        continue;
                    }
                    sqlx::query("update request_capture_tasks set task=jsonb_set(jsonb_set(task,'{status}','\"stopped\"'),'{expiresAt}',to_jsonb(least(expires_at,now()))), expires_at=least(expires_at,now()) where instance_id::text=$1 and task->>'status'='running'")
                        .bind(&self.instance_id).execute(&self.pool).await.map_err(unavailable)?;
                    let control = self.shared.control.read().map_err(unavailable)?;
                    for task in &control.tasks {
                        task.stopped.store(true, Ordering::Release);
                    }
                    return Ok(());
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

async fn write_line(
    output: &mut tokio::fs::File,
    line: &Value,
    bytes: &mut u64,
    used: u64,
    quota: u64,
) -> AdminStoreResult<()> {
    let mut encoded = serde_json::to_vec(line).map_err(unavailable)?;
    encoded.push(b'\n');
    let next = bytes.saturating_add(encoded.len() as u64);
    if used.saturating_add(next) > quota || next > 128 * 1024 * 1024 {
        return Err(conflict());
    }
    output.write_all(&encoded).await.map_err(unavailable)?;
    *bytes = next;
    Ok(())
}

impl DaemonTask for CaptureWriter {
    fn run(
        &self,
        context: gateway_core::task::WorkerDaemonContext,
    ) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            let cancellation = context.cancellation().clone();
            let mut receiver = self.receiver.lock().await;
            let mut cleanup = tokio::time::interval(Duration::from_secs(30));
            cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => {
                        if self.manager.owner.is_some() {
                            receiver.close();
                            while let Some(bundle) = receiver.recv().await {
                                self.manager.persist(bundle).await.map_err(|_| WorkerTaskError::safe("capture drain failed"))?;
                            }
                        }
                        return Ok(());
                    }
                    _ = cleanup.tick() => {
                        if self.manager.cleanup().await.is_err() { self.manager.fault(); } else { context.succeeded(); }
                    }
                    bundle = receiver.recv() => {
                        let Some(bundle) = bundle else { return Ok(()) };
                        let result = self.manager.persist(bundle).await;
                        if result.is_ok() { context.succeeded(); }
                        if result.is_err() {
                            self.manager.fault();
                            tracing::warn!("request capture storage disabled after write failure");
                        }
                    }
                }
            }
        })
    }
}
