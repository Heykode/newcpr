//! HTTP 完整历史的并发分支选路

use super::super::continuation::Prefix;
use super::state::WebSocketPoolSlot;
use super::{
    ADMISSION_RECHECK, CodexWebSocketPool, CodexWebSocketPoolKey, WebSocketPoolAcquire,
    WebSocketPoolBypassReason,
};
use crate::transport::protocol::responses::CodexResponsesRequest;
use tokio::{sync::watch, time::Instant};

// 一条主连接与两个并发分支，共享账号建连和代理物理连接限额。
const HTTP_LANES: u8 = 3;

impl CodexWebSocketPool {
    pub(super) fn select_vacant_lane(&self, key: &mut CodexWebSocketPoolKey) -> bool {
        let state = self.lock_state();
        (0..HTTP_LANES).any(|lane| {
            key.http_lane = lane;
            !state.slots.contains_key(key)
        })
    }

    // 无槽可租时同样复核账号与出口。配置快照没有通知，定期复查时保留在途代理申请。
    pub(super) async fn wait_for_http_change(
        &self,
        key: &CodexWebSocketPoolKey,
        deadline: Instant,
        changed: &mut watch::Receiver<()>,
    ) -> Option<WebSocketPoolAcquire> {
        loop {
            if let Err(error) = self.check_route(key) {
                return Some(WebSocketPoolAcquire::LocalEgress(error));
            }
            if self.shutdown.is_cancelled() || !self.effective_config().enabled {
                return Some(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::Disabled,
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                return Some(WebSocketPoolAcquire::Bypass(
                    WebSocketPoolBypassReason::Busy,
                ));
            }
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => {}
                _ = tokio::time::sleep_until(deadline.min(now + ADMISSION_RECHECK)) => {}
                _ = changed.changed() => return None,
            }
        }
    }

    pub(super) fn select_http_lane(
        &self,
        key: &mut CodexWebSocketPoolKey,
        history: &CodexResponsesRequest,
        parallel: &mut bool,
    ) -> bool {
        let mut idle = None;
        let mut vacant = None;
        let mut candidates = [None; HTTP_LANES as usize];
        {
            let state = self.lock_state();
            for lane in 0..HTTP_LANES {
                key.http_lane = lane;
                match state.slots.get(key) {
                    Some(WebSocketPoolSlot::Idle { connection, .. }) => {
                        idle.get_or_insert(lane);
                        candidates[usize::from(lane)] = connection.continuation.http_prefixes();
                    }
                    None => {
                        vacant.get_or_insert(lane);
                    }
                    _ => *parallel = true,
                }
            }
        }
        let Some(lane) = idle.or(vacant) else {
            return false;
        };
        // 锁外比较摘要，取得独占租约后由 prepare_continuation 复核真实历史。
        let histories = (0..HTTP_LANES)
            .zip(candidates)
            .filter_map(|(lane, prefixes)| Some((lane, prefixes?)));
        key.http_lane = Prefix::preferred_lane(history, histories).unwrap_or(lane);
        true
    }
}
