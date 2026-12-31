//! 在同一组准入与账号租约仓库上读取实时运行计数

use super::{RedisClientAdmissionRepository, RedisCredentialLeaseRepository};
use async_trait::async_trait;
use gateway_admin::model::observability::QueueCounts;

/// 复用实际准入仓库，克隆句柄共享等待队列和 Redis 连接。
pub struct RedisQueueStore {
    leases: RedisCredentialLeaseRepository,
    admissions: RedisClientAdmissionRepository,
}

impl RedisQueueStore {
    #[must_use]
    pub const fn new(
        leases: RedisCredentialLeaseRepository,
        admissions: RedisClientAdmissionRepository,
    ) -> Self {
        Self { leases, admissions }
    }
}

fn queue_counts(
    len: usize,
    waiting: Option<Vec<usize>>,
    active: Option<Vec<usize>>,
) -> Vec<QueueCounts> {
    (0..len)
        .map(|index| QueueCounts {
            waiting: waiting.as_ref().and_then(|v| v.get(index)).copied(),
            in_flight: active.as_ref().and_then(|v| v.get(index)).copied(),
        })
        .collect()
}

#[async_trait]
impl gateway_admin::ports::store::QueueStore for RedisQueueStore {
    async fn accounts(
        &self,
        ids: &[gateway_core::account::ProviderAccountId],
        pool: gateway_core::provider_ports::ProviderConcurrencyPool,
    ) -> Vec<QueueCounts> {
        if ids.is_empty() {
            return Vec::new();
        }
        let (mut waiting, active) = tokio::join!(
            self.leases.live_counts(ids, pool, true),
            self.leases.live_counts(ids, pool, false)
        );
        // xAI 和 Antigravity 使用独立的本地普通池。Redis 等待票的唤醒登记不计第二次。
        if pool == gateway_core::provider_ports::ProviderConcurrencyPool::Shared
            && let Some(counts) = &mut waiting
        {
            for (count, local) in counts
                .iter_mut()
                .zip(self.leases.notifications.local.depths(ids))
            {
                *count += local;
            }
        }
        queue_counts(ids.len(), waiting, active)
    }

    async fn keys(&self, ids: &[gateway_core::policy::ClientApiKeyId]) -> Vec<QueueCounts> {
        use gateway_core::engine::admission::ClientAdmissionPort;
        if ids.is_empty() {
            return Vec::new();
        }
        let queue = self.admissions.admission_wait_queue();
        let keys = ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect::<Vec<_>>();
        let active = self.admissions.active_counts(&keys).await.ok();
        keys.iter()
            .zip(queue.depths(ids))
            .map(|(key, waiting)| QueueCounts {
                waiting: Some(waiting),
                in_flight: active
                    .as_ref()
                    .and_then(|map| usize::try_from(*map.get(key)?).ok()),
            })
            .collect()
    }
}
