//! Account waiting ownership, atomic promotion and bounded cancellation cleanup.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::future::BoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use gateway_core::account::ProviderAccountId;
use gateway_core::lifecycle::Deadline;
use gateway_core::provider_ports::{
    ProviderConcurrencyPool, ProviderLeaseAcquisition, ProviderSchedulingLeaseRequest,
    ProviderStoreError, ProviderStoreErrorKind, ProviderWaitLease, ProviderWaitLeaseAcquisition,
    ProviderWaitLeaseRequest, ProviderWaitPromotion,
};
use gateway_core::task::{DaemonTask, WorkerTaskError};
use redis::{Script, aio::ConnectionManager};
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::Instant;
use uuid::Uuid;

use super::{MAX_REDIS_EXACT_INTEGER, RedisCredentialLeaseRepository, resource_fingerprint};

const QUEUE_CAPACITY: usize = 4_096;
// Match the upstream selector queue bound per provider, pool and process.
const MAX_TOTAL_WAITING: usize = 1_024;
const CLEANUP_CONCURRENCY: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_millis(250);
const RETRY_DELAY: Duration = Duration::from_millis(100);
const SIGNAL_TTL_MILLIS: u64 = 86_400_000;

const RENEW_EXECUTION_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local expires = tonumber(redis.call('ZSCORE', KEYS[1], ARGV[1]) or '0')
if expires <= now or redis.call('EXISTS', KEYS[2]) == 1 then return 0 end
local ttl = tonumber(ARGV[2])
redis.call('ZADD', KEYS[1], 'XX', now + ttl, ARGV[1])
redis.call('PEXPIRE', KEYS[1] .. ':detail:' .. ARGV[1], ttl)
if redis.call('PTTL', KEYS[1]) < ttl then redis.call('PEXPIRE', KEYS[1], ttl) end
return 1
"#;

// All keys have the existing execution account hash tag. Both modes use KEYS[1].
const ENQUEUE_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local deadline = tonumber(ARGV[2])
local expired = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', now)
for _, token in ipairs(expired) do redis.call('ZREM', KEYS[3], token) end
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
if deadline <= now or redis.call('EXISTS', KEYS[2]) == 1 then
  return -1
end
local existing = redis.call('ZSCORE', KEYS[1], ARGV[1])
if existing then
  return 1
end
if ARGV[5] ~= '1' and redis.call('ZCARD', KEYS[1]) >= tonumber(ARGV[3]) then
  return 0
end
if ARGV[4] == '1' then
  local sequence = redis.call('INCR', KEYS[4])
  if sequence > 9007199254740991 then
    return redis.error_reply('capacity wait sequence exceeds exact Lua integer range')
  end
  redis.call('ZADD', KEYS[3], sequence, ARGV[1])
  if redis.call('PTTL', KEYS[4]) < deadline - now then
    redis.call('PEXPIREAT', KEYS[4], deadline)
  end
  if redis.call('PTTL', KEYS[3]) < deadline - now then
    redis.call('PEXPIREAT', KEYS[3], deadline)
  end
end
redis.call('ZADD', KEYS[1], deadline, ARGV[1])
if redis.call('PTTL', KEYS[1]) < deadline - now then
  redis.call('PEXPIREAT', KEYS[1], deadline)
end
return 1
"#;

const EXECUTION_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local expired = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', now)
for _, token in ipairs(expired) do redis.call('ZREM', KEYS[6], token) end
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', now)
local wait_deadline = tonumber(ARGV[2])
local execution_deadline = tonumber(ARGV[3])
if wait_deadline <= now or execution_deadline <= now
    or redis.call('EXISTS', KEYS[5]) == 1 then
  return {-1, '0', false}
end
if ARGV[7] == '1' and not redis.call('ZSCORE', KEYS[1], ARGV[1]) then
  return {-1, '0', false}
end
if redis.call('ZSCORE', KEYS[2], ARGV[1]) then
  return {1, '0', false}
end
-- Both business pools preserve account-local FIFO, including cross-account admission.
if ARGV[8] == '1' then
  local head = redis.call('ZRANGE', KEYS[6], 0, 0)
  if #head > 0 and head[1] ~= ARGV[1] then return {0, '100', false} end
end
local retry = 0
if redis.call('ZCARD', KEYS[2]) >= tonumber(ARGV[4]) then
  local earliest = redis.call('ZRANGE', KEYS[2], 0, 0, 'WITHSCORES')
  retry = math.max(1, math.ceil(tonumber(earliest[2]) - now))
end
local interval = tonumber(ARGV[5])
local last_started = tonumber(redis.call('GET', KEYS[4]) or '0')
if last_started > 0 and now - last_started < interval then
  retry = math.max(retry, interval - (now - last_started))
end
-- 按账号共享窗口。降低上限后，要等到足够多的旧请求离开窗口。
local rpm = tonumber(ARGV[10])
if rpm > 0 then
  redis.call('ZREMRANGEBYSCORE', KEYS[7], '-inf', now - 60000)
  local excess = redis.call('ZCARD', KEYS[7]) - rpm
  if excess >= 0 then
    local next_slot = redis.call('ZRANGE', KEYS[7], excess, excess, 'WITHSCORES')
    retry = math.max(retry, tonumber(next_slot[2]) + 60000 - now)
  end
end
if retry > 0 then
  return {0, tostring(retry), false}
end
local fence = redis.call('INCR', KEYS[3])
if fence > 9007199254740991 then
  return redis.error_reply('capacity wait fencing token exceeds exact Lua integer range')
end
redis.call('ZADD', KEYS[2], execution_deadline, ARGV[1])
if rpm > 0 then
  redis.call('ZADD', KEYS[7], now, ARGV[1])
  redis.call('PEXPIRE', KEYS[7], 60000)
end
if ARGV[9] ~= '' then
  local detail = cjson.decode(ARGV[9])
  detail.startedAtMs = now
  redis.call('SET', KEYS[2] .. ':detail:' .. ARGV[1], cjson.encode(detail), 'PX', execution_deadline - now)
end
if redis.call('PTTL', KEYS[2]) < execution_deadline - now then
  redis.call('PEXPIREAT', KEYS[2], execution_deadline)
end
redis.call('SET', KEYS[4], tostring(now), 'PX', ARGV[6])
if redis.call('PTTL', KEYS[3]) < tonumber(ARGV[6]) then
  redis.call('PEXPIRE', KEYS[3], ARGV[6])
end
redis.call('ZREM', KEYS[1], ARGV[1])
redis.call('ZREM', KEYS[6], ARGV[1])
if redis.call('ZCARD', KEYS[1]) == 0 then
  redis.call('DEL', KEYS[1])
end
local next_head = false
if ARGV[7] == '1' and redis.call('ZCARD', KEYS[2]) < tonumber(ARGV[4]) then
  next_head = redis.call('ZRANGE', KEYS[6], 0, 0)[1] or false
end
return {1, tostring(fence), next_head}
"#;

const CANCEL_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local deadline = tonumber(ARGV[2])
if deadline > now then
  redis.call('SET', KEYS[3], '1', 'PXAT', deadline)
end
local waiting = redis.call('ZREM', KEYS[1], ARGV[1])
local released = redis.call('ZREM', KEYS[2], ARGV[1])
redis.call('DEL', KEYS[2] .. ':detail:' .. ARGV[1])
local left_head = waiting == 1 and redis.call('ZRANGE', KEYS[4], 0, 0)[1] == ARGV[1]
redis.call('ZREM', KEYS[4], ARGV[1])
if redis.call('ZCARD', KEYS[1]) == 0 then
  redis.call('DEL', KEYS[1])
end
if redis.call('ZCARD', KEYS[2]) == 0 then
  redis.call('DEL', KEYS[2])
end
local head = false
if released == 1 or left_head then
  head = redis.call('ZRANGE', KEYS[4], 0, 0)[1] or false
end
return {released, head}
"#;

/// Redis 返回真实队首的唯一令牌；本机不维护第二套排序或容量。
#[derive(Default)]
pub(super) struct CapacityNotifications {
    pub(super) local: gateway_core::concurrency::LocalCapacityNotifications<ProviderAccountId>,
    tickets: StdMutex<HashMap<String, Arc<Notify>>>,
}

impl CapacityNotifications {
    pub(super) fn wake(&self, head: Option<String>) {
        let Some(token) = head else { return };
        let signal = self
            .tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&token)
            .cloned();
        if let Some(signal) = signal {
            signal.notify_one();
        }
    }

    fn register(self: &Arc<Self>, token: &str) -> WaitSignal {
        let signal = Arc::new(Notify::new());
        self.tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.to_owned(), signal.clone());
        WaitSignal {
            registry: self.clone(),
            token: token.to_owned(),
            signal,
        }
    }
}

struct WaitSignal {
    registry: Arc<CapacityNotifications>,
    token: String,
    signal: Arc<Notify>,
}

impl Drop for WaitSignal {
    fn drop(&mut self) {
        self.registry
            .tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.token);
    }
}

pub(super) struct RedisCapacityWait {
    connection: ConnectionManager,
    repository: RedisCredentialLeaseRepository,
    sender: mpsc::Sender<Cleanup>,
    process_id: Uuid,
    waiting: StdMutex<HashMap<(gateway_core::routing::ProviderKind, bool), Arc<Semaphore>>>,
    lifecycle: Arc<CleanupLifecycle>,
}

#[derive(Default)]
struct CleanupLifecycle {
    stopping: AtomicBool,
    owners: AtomicUsize,
    changed: Notify,
    scheduling: super::scheduling_cleanup::SchedulingLeaseCleanup,
}

impl RedisCapacityWait {
    pub(super) async fn waiting_counts(
        &self,
        accounts: &[ProviderAccountId],
        pool: ProviderConcurrencyPool,
    ) -> Result<std::collections::BTreeMap<ProviderAccountId, u32>, ProviderStoreError> {
        let mut counts = std::collections::BTreeMap::new();
        let mut connection = self.connection.clone();
        let script = Script::new(
            "local t = redis.call('TIME'); local now = tonumber(t[1])*1000 + math.floor(tonumber(t[2])/1000); return redis.call('ZCOUNT', KEYS[1], '('..now, '+inf')",
        );
        for account in accounts {
            let keys = self
                .repository
                .scheduling_keys(account.as_str(), pool)
                .map_err(|_| invalid("queue pressure keys"))?;
            let count: u32 = script
                .key(format!("{}:waiting", keys[0]))
                .invoke_async(&mut connection)
                .await
                .map_err(|_| unavailable("read account queue pressure"))?;
            counts.insert(account.clone(), count);
        }
        Ok(counts)
    }

    pub(super) fn new(
        connection: ConnectionManager,
        repository: RedisCredentialLeaseRepository,
    ) -> (Self, CapacityWaitCleanupWriter) {
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let lifecycle = Arc::new(CleanupLifecycle::default());
        (
            Self {
                connection: connection.clone(),
                repository,
                sender,
                process_id: Uuid::new_v4(),
                waiting: StdMutex::default(),
                lifecycle: Arc::clone(&lifecycle),
            },
            CapacityWaitCleanupWriter {
                connection,
                receiver: Mutex::new(receiver),
                lifecycle,
            },
        )
    }

    fn ownership(
        &self,
        account: &ProviderAccountId,
        identity: &str,
        deadline: SystemTime,
        quality: bool,
        pool: ProviderConcurrencyPool,
    ) -> Result<(Ownership, [String; 3]), ProviderStoreError> {
        if self.sender.is_closed() || self.lifecycle.stopping.load(Ordering::SeqCst) {
            return Err(unavailable("capacity wait cleanup worker unavailable"));
        }
        let mut keys = self
            .repository
            .scheduling_keys(account.as_str(), pool)
            .map_err(|_| invalid("capacity wait account keys"))?;
        // Keep the account hash tag, interval and fence; isolate active/cleanup keys.
        if quality {
            keys[0].push_str(":quality");
        }
        let fingerprint = resource_fingerprint("capacity wait request", identity)
            .map_err(|_| invalid("capacity wait request identity"))?;
        let token = format!(
            "wait|{}|{fingerprint}|{}",
            self.process_id.simple(),
            Uuid::new_v4().simple()
        );
        let cleanup = Cleanup {
            notifications: self.repository.notifications.clone(),
            ordinary: (!quality && pool == ProviderConcurrencyPool::Shared)
                .then(|| account.clone()),
            waiting_key: format!("{}:waiting", keys[0]),
            order_key: format!("{}:waiting:order", keys[0]),
            active_key: keys[0].clone(),
            cancelled_key: format!("{}:cancelled:{token}", keys[0]),
            token,
            wait_deadline: timestamp(deadline)?,
            cleanup_deadline: deadline,
        };
        self.lifecycle.owners.fetch_add(1, Ordering::SeqCst);
        let owner = Ownership {
            connection: self.connection.clone(),
            sender: self.sender.clone(),
            cleanup: Some(cleanup),
            lifecycle: Arc::clone(&self.lifecycle),
            renewal: None,
            execution_deadline: None,
            wait_slot: None,
        };
        // Pair with shutdown's stop-then-count sequence; never submit a write
        // after a zero-owner shutdown has closed the cleanup receiver.
        if self.lifecycle.stopping.load(Ordering::SeqCst) {
            return Err(unavailable("capacity wait cleanup worker stopping"));
        }
        Ok((owner, keys))
    }

    pub(super) fn acquire_scheduling(
        &self,
        request: ProviderSchedulingLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            if request.is_quality_check()
                && request.concurrency_pool() != ProviderConcurrencyPool::Shared
            {
                return Err(invalid("quality scheduling pool mismatch"));
            }
            let _acquisition = self
                .lifecycle
                .scheduling
                .acquire()
                .await
                .ok_or_else(|| unavailable("account lease cleanup is stopping"))?;
            let deadline = request.deadline().lease_deadline();
            let (mut owner, keys) = self.ownership(
                request.account_id(),
                "scheduling",
                deadline,
                request.is_quality_check(),
                request.concurrency_pool(),
            )?;
            let (outcome, value, expires) = owner.acquire_execution(&keys, &request, false).await?;
            match outcome {
                1 => {
                    owner.maintain(&request, expires);
                    Ok(ProviderLeaseAcquisition::Acquired(Box::new(
                        owner.supervise(&request),
                    )))
                }
                0 => {
                    let retry_after = retry_interval(&value)?;
                    owner.cleanup = None;
                    Ok(ProviderLeaseAcquisition::Busy {
                        retry_after: Some(retry_after),
                    })
                }
                -1 => {
                    owner.release().await?;
                    Err(unavailable("acquire expired scheduling lease"))
                }
                _ => Err(invalid("invalid scheduling acquisition result")),
            }
        })
    }

    pub(super) fn acquire(
        &self,
        request: ProviderWaitLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderWaitLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async move {
            let deadline = timestamp(request.deadline())?;
            let reserved = request.concurrency_pool() == ProviderConcurrencyPool::Reserved;
            let slots = Arc::clone(
                self.waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry((request.provider_kind().clone(), reserved))
                    .or_insert_with(|| Arc::new(Semaphore::new(MAX_TOTAL_WAITING))),
            );
            let Ok(slot) = slots.try_acquire_owned() else {
                return Ok(ProviderWaitLeaseAcquisition::Full);
            };
            // Ownership exists before the first write, including a lost Redis reply.
            let (mut owner, keys) = self.ownership(
                request.account_id(),
                request.request_id().as_str(),
                request.deadline(),
                false,
                request.concurrency_pool(),
            )?;
            owner.wait_slot = Some(slot);
            let cleanup = owner.cleanup.as_ref().expect("pending ownership");
            // 在 Redis 入队前登记。入队前释放由首次立即复核覆盖，回包前释放由 Notify 保留。
            let signal = cleanup.notifications.register(&cleanup.token);
            let mut connection = self.connection.clone();
            let outcome = Script::new(ENQUEUE_SCRIPT)
                .key(&cleanup.waiting_key)
                .key(&cleanup.cancelled_key)
                .key(&cleanup.order_key)
                .key(&keys[1])
                .arg(&cleanup.token)
                .arg(deadline)
                .arg(request.max_waiting().get())
                // Wait leases are business requests; both pools maintain FIFO order.
                .arg(1_u8)
                // Reserved waiters are High priority upstream: no per-account normal cap.
                .arg(u8::from(reserved))
                .invoke_async::<i64>(&mut connection)
                .await
                .map_err(|_| unavailable("enqueue account capacity wait"))?;
            match outcome {
                1 => Ok(ProviderWaitLeaseAcquisition::Acquired(Box::new(
                    RedisWaitLease {
                        signal,
                        request,
                        keys,
                        owner: Some(owner),
                    },
                ))),
                0 => {
                    owner.cleanup = None;
                    Ok(ProviderWaitLeaseAcquisition::Full)
                }
                -1 => {
                    owner.release().await?;
                    Err(unavailable("enqueue expired account capacity wait"))
                }
                _ => Err(invalid("invalid capacity wait admission result")),
            }
        })
    }
}

struct RedisWaitLease {
    signal: WaitSignal,
    request: ProviderWaitLeaseRequest,
    keys: [String; 3],
    owner: Option<Ownership>,
}

impl ProviderWaitLease for RedisWaitLease {
    fn capacity_changed(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.signal.signal.notified())
    }

    fn try_promote(
        &mut self,
        request: ProviderSchedulingLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderWaitPromotion, ProviderStoreError>> {
        // Moving ownership into the future fences a cancelled promotion even if
        // its caller keeps the waiting guard alive and tries again.
        let owner = self.owner.take();
        Box::pin(async move {
            let Some(mut owner) = owner else {
                return Ok(ProviderWaitPromotion::Expired);
            };
            if request.provider_kind() != self.request.provider_kind()
                || request.account_id() != self.request.account_id()
                || request.is_quality_check()
                || request.concurrency_pool() != self.request.concurrency_pool()
            {
                return Err(invalid("capacity promotion owner mismatch"));
            }
            let lifecycle = Arc::clone(&owner.lifecycle);
            let _acquisition = lifecycle
                .scheduling
                .acquire()
                .await
                .ok_or_else(|| unavailable("account lease cleanup is stopping"))?;
            let (outcome, value, expires) =
                owner.acquire_execution(&self.keys, &request, true).await?;
            match outcome {
                1 => {
                    // No await between delivery and disarming the waiting guard.
                    owner.maintain(&request, expires);
                    Ok(ProviderWaitPromotion::Acquired(Box::new(
                        owner.supervise(&request),
                    )))
                }
                0 => {
                    let retry_after = retry_interval(&value)?;
                    self.owner = Some(owner);
                    Ok(ProviderWaitPromotion::Busy {
                        retry_after: Some(retry_after),
                    })
                }
                -1 => {
                    owner.release().await?;
                    Ok(ProviderWaitPromotion::Expired)
                }
                _ => Err(invalid("invalid capacity promotion result")),
            }
        })
    }

    fn release(mut self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            if let Some(owner) = self.owner.take() {
                owner.release().await?;
            }
            Ok(())
        })
    }
}

struct Cleanup {
    notifications: Arc<CapacityNotifications>,
    ordinary: Option<ProviderAccountId>,
    waiting_key: String,
    order_key: String,
    active_key: String,
    cancelled_key: String,
    token: String,
    wait_deadline: u64,
    cleanup_deadline: SystemTime,
}

struct Ownership {
    connection: ConnectionManager,
    sender: mpsc::Sender<Cleanup>,
    cleanup: Option<Cleanup>,
    lifecycle: Arc<CleanupLifecycle>,
    renewal: Option<crate::lease_renewal::LeaseRenewal>,
    execution_deadline: Option<Deadline>,
    wait_slot: Option<OwnedSemaphorePermit>,
}

impl Ownership {
    fn supervise(
        self,
        request: &ProviderSchedulingLeaseRequest,
    ) -> super::scheduling_cleanup::SchedulingLeaseGuard {
        let cleanup = self.lifecycle.scheduling.clone();
        cleanup.track(request.cancellation(), async move {
            self.release().await.map(|()| true).map_err(|error| {
                crate::redis_unavailable("release account execution lease").with_source(error)
            })
        })
    }

    fn maintain(&mut self, request: &ProviderSchedulingLeaseRequest, expires: SystemTime) {
        // An admitted execution no longer occupies a waiting position.
        self.wait_slot.take();
        let cleanup = self.cleanup.as_ref().expect("execution ownership");
        let active_key = cleanup.active_key.clone();
        let cancelled_key = cleanup.cancelled_key.clone();
        let token = cleanup.token.clone();
        let connection = self.connection.clone();
        self.execution_deadline = Some(request.deadline());
        self.renewal = crate::lease_renewal::LeaseRenewal::spawn(
            request.deadline(),
            Some(
                expires
                    .duration_since(SystemTime::now())
                    .unwrap_or_default(),
            ),
            Some((
                request.cancellation(),
                gateway_core::lifecycle::RequestLeaseKind::Credential,
            )),
            move |ttl| {
                let mut connection = connection.clone();
                let active_key = active_key.clone();
                let cancelled_key = cancelled_key.clone();
                let token = token.clone();
                Box::pin(async move {
                    let renewed = Script::new(RENEW_EXECUTION_SCRIPT)
                        .key(active_key)
                        .key(cancelled_key)
                        .arg(token)
                        .arg(u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX))
                        .invoke_async::<i64>(&mut connection)
                        .await
                        .map_err(|error| {
                            crate::redis_unavailable("renew account execution").with_source(error)
                        })?;
                    Ok(renewed == 1)
                })
            },
        );
    }

    fn stop_renewal(&mut self) {
        self.renewal.take();
        // Cleanup retries must cover the latest possible renewed member, not
        // the initial acquisition horizon. Lua still removes only this owner.
        if let (Some(deadline), Some(cleanup)) = (self.execution_deadline, &mut self.cleanup) {
            cleanup.cleanup_deadline = cleanup.cleanup_deadline.max(deadline.lease_deadline());
        }
    }

    async fn acquire_execution(
        &mut self,
        keys: &[String; 3],
        request: &ProviderSchedulingLeaseRequest,
        require_wait: bool,
    ) -> Result<(i64, String, SystemTime), ProviderStoreError> {
        if self.lifecycle.stopping.load(Ordering::SeqCst) {
            return Err(unavailable("capacity wait cleanup worker stopping"));
        }
        let execution_deadline = request.deadline().lease_deadline();
        let execution_millis = timestamp(execution_deadline)?;
        let interval_millis = u64::try_from(request.request_interval().as_millis())
            .ok()
            .filter(|value| *value <= MAX_REDIS_EXACT_INTEGER)
            .ok_or_else(|| invalid("capacity promotion interval out of range"))?;
        let cleanup = self.cleanup.as_mut().expect("pending ownership");
        cleanup.cleanup_deadline = cleanup.cleanup_deadline.max(execution_deadline);
        let mut connection = self.connection.clone();
        let (outcome, value, head) = Script::new(EXECUTION_SCRIPT)
            .key(&cleanup.waiting_key)
            .key(&cleanup.active_key)
            .key(&keys[1])
            .key(&keys[2])
            .key(&cleanup.cancelled_key)
            .key(&cleanup.order_key)
            .key(format!("{}:rpm", keys[1]))
            .arg(&cleanup.token)
            .arg(cleanup.wait_deadline)
            .arg(execution_millis)
            .arg(if request.is_quality_check() {
                u32::MAX
            } else {
                request.max_concurrent().get()
            })
            .arg(interval_millis)
            .arg(SIGNAL_TTL_MILLIS.max(interval_millis))
            .arg(u8::from(require_wait))
            .arg(u8::from(!request.is_quality_check()))
            .arg(
                request
                    .detail()
                    .and_then(|detail| serde_json::to_string(detail).ok())
                    .unwrap_or_default(),
            )
            .arg(request.rpm_limit())
            .invoke_async(&mut connection)
            .await
            .map_err(|_| unavailable("acquire account execution capacity"))?;
        cleanup.notifications.wake(head);
        Ok((outcome, value, execution_deadline))
    }

    async fn release(mut self) -> Result<(), ProviderStoreError> {
        self.stop_renewal();
        if let Some(cleanup) = self.cleanup.as_ref() {
            cleanup_once(self.connection.clone(), cleanup).await?;
        }
        self.cleanup = None;
        Ok(())
    }
}

impl Drop for Ownership {
    fn drop(&mut self) {
        self.stop_renewal();
        if let Some(cleanup) = self.cleanup.take()
            && let Err(error) = self.sender.try_send(cleanup)
        {
            let reason = match error {
                mpsc::error::TrySendError::Full(_) => "full",
                mpsc::error::TrySendError::Closed(_) => "closed",
            };
            tracing::warn!(
                operation = "cancel_capacity_wait",
                reason,
                dropped = 1,
                "Capacity cleanup queue unavailable; original lease deadline bounds retention"
            );
        }
        self.lifecycle.owners.fetch_sub(1, Ordering::SeqCst);
        self.lifecycle.changed.notify_one();
    }
}

/// Store owns cleanup; Host bounds shutdown after its configured HTTP drain.
pub struct CapacityWaitCleanupWriter {
    connection: ConnectionManager,
    receiver: Mutex<mpsc::Receiver<Cleanup>>,
    lifecycle: Arc<CleanupLifecycle>,
}

impl DaemonTask for CapacityWaitCleanupWriter {
    fn run(
        &self,
        context: gateway_core::task::WorkerDaemonContext,
    ) -> BoxFuture<'_, Result<(), WorkerTaskError>> {
        Box::pin(async move {
            let cancellation = context.cancellation().clone();
            let mut receiver = self.receiver.lock().await;
            let mut pending = FuturesUnordered::new();
            let mut input_closed = false;
            let mut stopping = false;
            let shutdown = self.lifecycle.scheduling.shutdown();
            tokio::pin!(shutdown);
            let mut supervised_drained = false;
            let mut shutdown_deadline = None;
            let cancelled = cancellation.cancelled();
            tokio::pin!(cancelled);
            loop {
                if stopping && self.lifecycle.owners.load(Ordering::SeqCst) == 0 {
                    receiver.close();
                }
                if input_closed && pending.is_empty() && (!stopping || supervised_drained) {
                    return Ok(());
                }
                tokio::select! {
                    biased;
                    () = &mut cancelled, if !stopping => {
                        self.lifecycle.stopping.store(true, Ordering::SeqCst);
                        stopping = true;
                        shutdown_deadline = Some(Instant::now() + super::scheduling_cleanup::SHUTDOWN_TIMEOUT);
                    }
                    () = &mut shutdown, if stopping && !supervised_drained => {
                        supervised_drained = true;
                    }
                    () = async {
                        match shutdown_deadline {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    }, if stopping => {
                        tracing::warn!("Account lease shutdown cleanup timed out; remaining leases rely on TTL");
                        return Ok(());
                    }
                    () = self.lifecycle.changed.notified(), if stopping => {}
                    Some(succeeded) = pending.next(), if !pending.is_empty() => {
                        if succeeded { context.succeeded(); }
                    }
                    cleanup = receiver.recv(), if !input_closed && pending.len() < CLEANUP_CONCURRENCY => {
                        match cleanup {
                            Some(cleanup) => pending.push(cleanup_until_expired(
                                self.connection.clone(), cleanup,
                            )),
                            None => input_closed = true,
                        }
                    }
                }
            }
        })
    }
}

async fn cleanup_until_expired(connection: ConnectionManager, cleanup: Cleanup) -> bool {
    let remaining = cleanup
        .cleanup_deadline
        .duration_since(SystemTime::now())
        .unwrap_or_default();
    let deadline = Instant::now() + remaining;
    let mut failures = 0_u64;
    loop {
        let result =
            tokio::time::timeout_at(deadline, cleanup_once(connection.clone(), &cleanup)).await;
        if matches!(result, Ok(Ok(()))) {
            return true;
        }
        failures = failures.saturating_add(1);
        if failures == 1 || Instant::now() >= deadline {
            tracing::warn!(
                operation = "cancel_capacity_wait",
                failures,
                "Capacity cleanup failed; retry is bounded by the original lease deadline"
            );
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + RETRY_DELAY)).await;
    }
}

async fn cleanup_once(
    mut connection: ConnectionManager,
    cleanup: &Cleanup,
) -> Result<(), ProviderStoreError> {
    let (released, head) = tokio::time::timeout(IO_TIMEOUT, async {
        Script::new(CANCEL_SCRIPT)
            .key(&cleanup.waiting_key)
            .key(&cleanup.active_key)
            .key(&cleanup.cancelled_key)
            .key(&cleanup.order_key)
            .arg(&cleanup.token)
            .arg(cleanup.wait_deadline)
            .invoke_async::<(i64, Option<String>)>(&mut connection)
            .await
    })
    .await
    .map_err(|_| unavailable("capacity wait cleanup timed out"))?
    .map_err(|_| unavailable("cancel account capacity wait"))?;
    cleanup.notifications.wake(head);
    if released == 1
        && let Some(account) = &cleanup.ordinary
    {
        cleanup
            .notifications
            .local
            .notify_capacity_available(account);
    }
    Ok(())
}

fn timestamp(value: SystemTime) -> Result<u64, ProviderStoreError> {
    value
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_millis()).ok())
        .filter(|value| *value <= MAX_REDIS_EXACT_INTEGER)
        .ok_or_else(|| invalid("capacity wait deadline out of range"))
}

fn retry_interval(value: &str) -> Result<Duration, ProviderStoreError> {
    value
        .parse::<u64>()
        .map(Duration::from_millis)
        .map_err(|_| invalid("invalid capacity retry interval"))
}

fn unavailable(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::Unavailable, operation)
}

fn invalid(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::InvalidData, operation)
}
