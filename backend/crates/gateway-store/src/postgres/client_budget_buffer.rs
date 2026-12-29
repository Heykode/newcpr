//! 费用登记与后台落库分离，准入同时检查尚未落库的精确费用

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use gateway_core::{
    diagnostics::{OperationalDiagnostics, OperationalFailure},
    engine::budget::{ClientBudgetCharge, ClientBudgetError, ClientBudgetPort},
    error::{ErrorDetails, GatewayError},
    policy::ClientApiKeyId,
    task::{DaemonTask, WorkerDaemonContext, WorkerTaskError},
};
use tokio::sync::Notify;

use super::{
    PgClientBudgetStore,
    client_budgets::{SettlementLock, unavailable},
};

const DEFAULT_PENDING_CAPACITY: NonZeroUsize =
    NonZeroUsize::new(4_096).expect("non-zero queue capacity");
const ADMISSION_TIMEOUT: Duration = Duration::from_secs(1);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_BATCH_SIZE: usize = 32;

#[derive(Default)]
struct PendingCharges {
    by_key: BTreeMap<String, BTreeMap<String, ClientBudgetCharge>>,
    ready: VecDeque<(String, String)>,
    count: usize,
    closing: bool,
    sharing: bool,
    published: BTreeSet<(String, String)>,
}

#[derive(Default)]
struct BudgetQueue {
    journal: Option<super::handoff_charges::Journal>,
    pending: Mutex<PendingCharges>,
    changed: Notify,
}

/// 单副本运行时先接管费用，再由受监督的 writer 落库和重试
pub struct BufferedClientBudgetStore {
    inner: Arc<PgClientBudgetStore>,
    queue: Arc<BudgetQueue>,
    capacity: NonZeroUsize,
}

impl BufferedClientBudgetStore {
    pub fn for_handoff(
        inner: PgClientBudgetStore,
        diagnostics: Arc<dyn OperationalDiagnostics>,
        state: &std::path::Path,
        standby: bool,
    ) -> std::io::Result<(Self, ClientBudgetWriter)> {
        let journal = super::handoff_charges::Journal::open(state)?;
        let queue = BudgetQueue {
            journal: Some(journal),
            pending: Mutex::new(PendingCharges {
                sharing: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let pair = Self::build(inner, DEFAULT_PENDING_CAPACITY, diagnostics, queue);
        if !standby {
            pair.0.share_pending(false)?;
        }
        Ok(pair)
    }

    // Mirror the backlog and change settlement mode under the same queue lock.
    // The active slot does no filesystem I/O per request outside a rotation.
    pub fn share_pending(&self, sharing: bool) -> std::io::Result<()> {
        let Some(journal) = &self.queue.journal else {
            return Ok(());
        };
        let mut pending = self
            .queue
            .pending
            .lock()
            .map_err(|_| std::io::Error::other("budget queue"))?;
        if pending.sharing == sharing {
            return Ok(());
        }
        if sharing {
            let PendingCharges {
                by_key, published, ..
            } = &mut *pending;
            for charge in by_key.values().flat_map(|items| items.values()) {
                journal.publish(charge)?;
                published.insert((
                    charge.key_id.as_str().to_owned(),
                    charge.request_id.as_str().to_owned(),
                ));
            }
            journal.ready()?;
        } else {
            // After acquiring ownership, retry receipts whose old writer exited early.
            for charge in journal.pending(None)? {
                let key = charge.key_id.as_str().to_owned();
                let request = charge.request_id.as_str().to_owned();
                pending.published.insert((key.clone(), request.clone()));
                if let std::collections::btree_map::Entry::Vacant(item) = pending
                    .by_key
                    .entry(key.clone())
                    .or_default()
                    .entry(request.clone())
                {
                    item.insert(charge);
                    pending.ready.push_back((key, request));
                    pending.count += 1;
                }
            }
            self.queue.changed.notify_one();
        }
        pending.sharing = sharing;
        Ok(())
    }

    #[must_use]
    pub fn new(
        inner: PgClientBudgetStore,
        diagnostics: Arc<dyn OperationalDiagnostics>,
    ) -> (Self, ClientBudgetWriter) {
        Self::with_capacity(inner, DEFAULT_PENDING_CAPACITY, diagnostics)
    }

    #[must_use]
    pub fn with_capacity(
        inner: PgClientBudgetStore,
        capacity: NonZeroUsize,
        diagnostics: Arc<dyn OperationalDiagnostics>,
    ) -> (Self, ClientBudgetWriter) {
        Self::build(inner, capacity, diagnostics, BudgetQueue::default())
    }

    fn build(
        inner: PgClientBudgetStore,
        capacity: NonZeroUsize,
        diagnostics: Arc<dyn OperationalDiagnostics>,
        queue: BudgetQueue,
    ) -> (Self, ClientBudgetWriter) {
        let inner = Arc::new(inner);
        let queue = Arc::new(queue);
        (
            Self {
                inner: inner.clone(),
                queue: queue.clone(),
                capacity,
            },
            ClientBudgetWriter {
                inner,
                queue,
                diagnostics,
                batch_limits: tokio::sync::Mutex::new(BTreeMap::new()),
            },
        )
    }
}

impl ClientBudgetPort for BufferedClientBudgetStore {
    fn admit(&self, key_id: ClientApiKeyId) -> BoxFuture<'_, Result<(), GatewayError>> {
        Box::pin(async move {
            let (mut pending, sharing) = {
                let state = self.queue.pending.lock().map_err(|_| unavailable())?;
                if state.closing || state.count >= self.capacity.get() {
                    return Err(unavailable());
                }
                (
                    state
                        .by_key
                        .get(key_id.as_str())
                        .map(|charges| charges.values().cloned().collect::<Vec<_>>())
                        .unwrap_or_default(),
                    state.sharing,
                )
            };
            if sharing && let Some(journal) = &self.queue.journal {
                let mut seen = pending
                    .iter()
                    .map(|charge| charge.request_id.as_str().to_owned())
                    .collect::<BTreeSet<_>>();
                for charge in journal
                    .pending(Some(key_id.as_str()))
                    .map_err(|_| unavailable())?
                {
                    if seen.insert(charge.request_id.as_str().to_owned()) {
                        pending.push(charge);
                    }
                }
            }
            crate::timing::observe(
                "pg_budget",
                self.inner
                    .admit_with_pending(key_id, &pending, Some(ADMISSION_TIMEOUT)),
            )
            .await
        })
    }

    fn settle(&self, charge: ClientBudgetCharge) -> BoxFuture<'_, Result<(), ClientBudgetError>> {
        Box::pin(async move {
            let mut state = self
                .queue
                .pending
                .lock()
                .map_err(|_| ClientBudgetError(None))?;
            let key = charge.key_id.as_str().to_owned();
            let request = charge.request_id.as_str().to_owned();
            let sharing = state.sharing;
            let charges = state.by_key.entry(key.clone()).or_default();
            if charges.contains_key(&request) {
                return Ok(());
            }
            let shared = self
                .queue
                .journal
                .as_ref()
                .filter(|_| sharing)
                .map(|journal| {
                    journal
                        .publish(&charge)
                        .inspect_err(|_| journal.invalidate())
                })
                .transpose();
            charges.insert(request.clone(), charge);
            if sharing && shared.is_ok() {
                state.published.insert((key.clone(), request.clone()));
            }
            state.ready.push_back((key, request));
            state.count += 1;
            // 达到容量后拒绝新准入，但已准入请求的费用必须接收，不能丢弃或反向等待写入
            self.queue.changed.notify_one();
            if state.closing || shared.is_err() {
                return Err(ClientBudgetError(None));
            }
            Ok(())
        })
    }
}

/// 每次仅占一个写入任务；任务重启、取消和超时后仍保留同一笔费用
pub struct ClientBudgetWriter {
    inner: Arc<PgClientBudgetStore>,
    queue: Arc<BudgetQueue>,
    diagnostics: Arc<dyn OperationalDiagnostics>,
    // 独占 writer，同时保留各 Key 跨任务重启的缩批进度
    batch_limits: tokio::sync::Mutex<BTreeMap<String, usize>>,
}

struct PendingWrite {
    queue: Arc<BudgetQueue>,
    key: String,
    charges: Vec<ClientBudgetCharge>,
}

enum WriteOutcome {
    Committed,
    Deferred,
}

impl PendingWrite {
    fn complete(&mut self) -> Result<bool, WorkerTaskError> {
        let mut state = self.queue.pending.lock().map_err(|_| queue_error())?;
        if !state.published.is_empty()
            && let Some(journal) = &self.queue.journal
        {
            for charge in &self.charges {
                let id = (self.key.clone(), charge.request_id.as_str().to_owned());
                if state.published.contains(&id) {
                    journal.committed(charge).map_err(|_| queue_error())?;
                    state.published.remove(&id);
                }
            }
        }
        let charges = state.by_key.get_mut(&self.key).ok_or_else(queue_error)?;
        let before = charges.len();
        // 在同一临界区解除重排队责任，避免 Drop 再次加锁并碰到同 ID 的新登记
        for charge in self.charges.drain(..) {
            charges.remove(charge.request_id.as_str());
        }
        let removed = before - charges.len();
        let empty = charges.is_empty();
        state.count -= removed;
        if empty {
            state.by_key.remove(&self.key);
        }
        Ok(empty)
    }
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        if self.charges.is_empty() {
            return;
        }
        let Ok(mut state) = self.queue.pending.lock() else {
            return;
        };
        // 只有提交确认后才移除；future 被取消时重排队，由请求 ID 处理提交结果未知
        for charge in &self.charges {
            let request = charge.request_id.as_str();
            if state
                .by_key
                .get(&self.key)
                .is_some_and(|charges| charges.contains_key(request))
            {
                state
                    .ready
                    .push_back((self.key.clone(), request.to_owned()));
                self.queue.changed.notify_one();
            }
        }
    }
}

impl ClientBudgetWriter {
    fn next(
        &self,
        batch_limits: &BTreeMap<String, usize>,
        eligible: impl Fn(&str) -> bool,
    ) -> Result<Option<PendingWrite>, WorkerTaskError> {
        let mut state = self.queue.pending.lock().map_err(|_| queue_error())?;
        let Some(index) = state.ready.iter().position(|(key, _)| eligible(key)) else {
            return Ok(None);
        };
        let (key, first) = state.ready.remove(index).ok_or_else(queue_error)?;
        let PendingCharges { by_key, ready, .. } = &mut *state;
        let pending = by_key.get(&key).ok_or_else(queue_error)?;
        let limit = batch_limits
            .get(&key)
            .copied()
            .unwrap_or(WRITE_BATCH_SIZE)
            .min(pending.len());
        let mut charges = Vec::with_capacity(limit);
        charges.push(pending.get(&first).ok_or_else(queue_error)?.clone());
        // 单笔费用直接出队，多笔才查找同 Key 的其余请求，保持其他 Key 的相对顺序
        if limit > 1 {
            ready.retain(|(candidate, request)| {
                if candidate == &key
                    && charges.len() < limit
                    && let Some(charge) = pending.get(request)
                {
                    charges.push(charge.clone());
                    return false;
                }
                true
            });
        }
        Ok(Some(PendingWrite {
            queue: self.queue.clone(),
            key,
            charges,
        }))
    }

    async fn write(
        &self,
        batch_limits: &mut BTreeMap<String, usize>,
        pending: &mut PendingWrite,
        lock: SettlementLock,
    ) -> Result<WriteOutcome, WorkerTaskError> {
        let started = Instant::now();
        let write = self.inner.settle_charges(&pending.charges, lock);
        let result = match tokio::time::timeout(WRITE_TIMEOUT, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(sqlx::Error::Database(error)))
                if lock == SettlementLock::DeferIfBusy
                    && error.code().as_deref() == Some("55P03") =>
            {
                return Ok(WriteOutcome::Deferred);
            }
            Ok(Err(source)) => Err(ClientBudgetError(Some(source.into()))),
            Err(source) => Err(ClientBudgetError(Some(source.into()))),
        };
        if let Err(source) = result {
            // 失败后只缩小当前 Key，避免固定大批次持续超过写入时限
            batch_limits.insert(pending.key.clone(), (pending.charges.len() / 2).max(1));
            let mut failure = OperationalFailure::new(
                "store",
                "settle_client_budget",
                "budget_unavailable",
                "Client budget settlement failed; background writer will retry",
            );
            failure.correlation_id = pending
                .charges
                .first()
                .map(|charge| charge.request_id.as_str().to_owned());
            failure.details = ErrorDetails::capture(Some(&source.clone().into()), None, false);
            let _ = self.diagnostics.record_failure(failure).await;
            return Err(
                WorkerTaskError::safe("client budget settlement failed").with_source(source)
            );
        }
        let written = pending.charges.len();
        if pending.complete()? {
            batch_limits.remove(&pending.key);
        } else if let Some(limit) = batch_limits.get_mut(&pending.key)
            && written == *limit
            && started.elapsed() < WRITE_TIMEOUT / 4
        {
            // 满批写入足够快才恢复吞吐，保留余量避免慢库反复放大到超时
            *limit = (*limit * 2).min(WRITE_BATCH_SIZE);
            if *limit == WRITE_BATCH_SIZE {
                batch_limits.remove(&pending.key);
            }
        }
        Ok(WriteOutcome::Committed)
    }

    async fn drain(
        &self,
        batch_limits: &mut BTreeMap<String, usize>,
    ) -> Result<(), WorkerTaskError> {
        let first_pass = {
            let mut state = self.queue.pending.lock().map_err(|_| queue_error())?;
            state.closing = true;
            if state.by_key.len() > 1 {
                SettlementLock::DeferIfBusy
            } else {
                SettlementLock::Wait
            }
        };
        let mut first_error = None;
        let result = tokio::time::timeout(DRAIN_TIMEOUT, async {
            let mut failed_keys = BTreeSet::new();
            let mut deferred = BTreeMap::new();
            loop {
                // 保留被锁的整个批次，不让同 Key 后续费用越过它。其他 Key 写完再等锁。
                let (mut pending, lock) = if let Some(batch) = self.next(batch_limits, |key| {
                    !failed_keys.contains(key) && !deferred.contains_key(key)
                })? {
                    (batch, first_pass)
                } else if let Some((_, batch)) = deferred.pop_first() {
                    (batch, SettlementLock::Wait)
                } else {
                    break;
                };
                match self.write(batch_limits, &mut pending, lock).await {
                    Ok(WriteOutcome::Committed) => {}
                    Ok(WriteOutcome::Deferred) => {
                        deferred.insert(pending.key.clone(), pending);
                    }
                    Err(error) => {
                        failed_keys.insert(pending.key.clone());
                        first_error.get_or_insert(error);
                    }
                }
            }
            Ok(())
        })
        .await;
        let result = result
            .map_err(|source| {
                WorkerTaskError::safe("client budget shutdown drain timed out").with_source(source)
            })
            .and_then(std::convert::identity);
        let result = first_error.map_or(result, Err);
        if let Err(error) = &result {
            tracing::warn!(operation = "settle_client_budget", %error, "费用队列关闭排空未完成");
        }
        result
    }
}

impl DaemonTask for ClientBudgetWriter {
    fn run(&self, context: WorkerDaemonContext) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            let mut batch_limits = self.batch_limits.lock().await;
            loop {
                let write = async {
                    match self.next(&batch_limits, |_| true)? {
                        Some(mut pending) => {
                            self.write(&mut batch_limits, &mut pending, SettlementLock::Wait)
                                .await?;
                            context.succeeded();
                        }
                        None => self.queue.changed.notified().await,
                    }
                    Ok::<(), WorkerTaskError>(())
                };
                tokio::select! {
                    biased;
                    () = context.cancellation().cancelled() => return self.drain(&mut batch_limits).await,
                    result = write => result?,
                }
            }
        })
    }
}

impl Drop for ClientBudgetWriter {
    fn drop(&mut self) {
        if let Ok(mut state) = self.queue.pending.lock() {
            state.closing = true;
            if state.count > 0 {
                tracing::warn!(
                    operation = "settle_client_budget",
                    pending_charges = state.count,
                    "费用写入任务已销毁，仍有未落库费用"
                );
            }
        }
    }
}

fn queue_error() -> WorkerTaskError {
    WorkerTaskError::safe("client budget settlement queue is unavailable")
}
