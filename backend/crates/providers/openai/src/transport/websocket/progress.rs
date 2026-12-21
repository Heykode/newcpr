//! 共享 WS 建连的网络进展与前台等待期限

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::Instant,
};
use tokio_util::io::InspectReader;

#[derive(Clone)]
pub(super) struct OpeningProgress {
    pub(super) started_at: Instant,
    activity: Arc<Mutex<Activity>>,
}

struct Activity {
    latest: Instant,
    connected: Option<Instant>,
    longest_gap: Duration,
}

impl Activity {
    fn advance(&mut self) {
        let now = Instant::now();
        self.longest_gap = self.longest_gap.max(now.duration_since(self.latest));
        self.latest = now;
    }
}

impl OpeningProgress {
    pub(super) fn new() -> Self {
        let started_at = Instant::now();
        Self {
            started_at,
            activity: Arc::new(Mutex::new(Activity {
                latest: started_at,
                connected: None,
                longest_gap: Duration::ZERO,
            })),
        }
    }

    // TCP 连通后只计对端实际发来的数据，涵盖代理协商、TLS 和 HTTP Upgrade
    // 握手结束后流不持有计时状态，也不读取或保存握手内容
    pub(super) fn connected(&self, tcp: TcpStream) -> impl AsyncRead + AsyncWrite + Unpin + use<> {
        {
            let mut activity = self
                .activity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.advance();
            activity.connected = Some(activity.latest);
        }
        let activity = Arc::downgrade(&self.activity);
        InspectReader::new(tcp, move |bytes| {
            if !bytes.is_empty()
                && let Some(activity) = activity.upgrade()
            {
                activity
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .advance();
            }
        })
    }

    pub(super) fn deadline(&self, initial: Duration, idle: Duration) -> Option<Instant> {
        let activity = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 已经停滞的后台建连即使再次收到数据，也不能让后来的等待者重新计时
        // 排队只扣减首次进展前的等待；后续每次有效读取享有完整的空闲预算。
        let first = self.started_at + initial;
        let Some(connected) = activity.connected else {
            return Some(first);
        };
        if connected >= first || activity.longest_gap >= idle {
            return None;
        }
        Some(activity.latest + idle)
    }
}
