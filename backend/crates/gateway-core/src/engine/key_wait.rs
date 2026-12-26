//! Process-local bounded FIFO positions; Redis remains the admission authority.

use std::time::{Duration, Instant};

use crate::concurrency::{ConcurrencyWaitQueue, QueueRejection, WaitTicket};
use crate::error::{GatewayError, GatewayErrorKind};
use crate::policy::ClientApiKeyId;

#[derive(Default)]
pub(super) struct KeyWaitQueue(pub(super) ConcurrencyWaitQueue<ClientApiKeyId>);

impl KeyWaitQueue {
    pub fn has_waiters(&self, key: &ClientApiKeyId) -> bool {
        self.0.has_waiters(key)
    }

    pub fn enqueue(
        &self,
        key: &ClientApiKeyId,
        limit: u32,
        deadline: Instant,
    ) -> Result<KeyWaitTicket, GatewayError> {
        self.0
            .enqueue(std::slice::from_ref(key), limit, deadline)
            .map(KeyWaitTicket)
            .map_err(key_error)
    }
}

pub(super) struct KeyWaitTicket(WaitTicket<ClientApiKeyId>);

impl KeyWaitTicket {
    pub fn remaining(&self) -> Duration {
        self.0.remaining()
    }

    pub async fn retry(&self) -> Result<(), GatewayError> {
        self.0.retry().await.map_err(key_error)
    }
}

fn key_error(error: QueueRejection) -> GatewayError {
    match error {
        QueueRejection::Timeout => timeout(),
        QueueRejection::Full => GatewayError::new(
            GatewayErrorKind::ConcurrencyQueueFull,
            "The gateway request queue is full.",
        ),
    }
}

pub(super) fn timeout() -> GatewayError {
    GatewayError::new(
        GatewayErrorKind::ConcurrencyQueueTimeout,
        "The request timed out in the gateway queue.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_timer::Delay;

    #[test]
    fn queue_capacity_and_cancelled_positions_are_reclaimed() {
        let queue = KeyWaitQueue::default();
        let key = ClientApiKeyId::new("synthetic-key").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let first = queue.enqueue(&key, 2, deadline).unwrap();
        let second = queue.enqueue(&key, 2, deadline).unwrap();
        assert!(
            matches!(queue.enqueue(&key, 2, deadline), Err(error) if error.kind() == GatewayErrorKind::ConcurrencyQueueFull)
        );
        drop(second);
        let third = queue.enqueue(&key, 2, deadline).unwrap();
        drop(first);
        futures::executor::block_on(third.retry()).unwrap();
        drop(third);
        assert!(!queue.has_waiters(&key));
        let all: Vec<_> = (0..1024)
            .map(|_| queue.enqueue(&key, 1024, deadline).unwrap())
            .collect();
        drop(all);
    }

    #[test]
    fn expired_positions_timeout_and_do_not_block_the_next_request() {
        let queue = KeyWaitQueue::default();
        let key = ClientApiKeyId::new("synthetic-key").unwrap();
        let ticket = queue
            .enqueue(&key, 1, Instant::now() + Duration::from_millis(5))
            .unwrap();
        assert_eq!(
            futures::executor::block_on(ticket.retry())
                .unwrap_err()
                .kind(),
            GatewayErrorKind::ConcurrencyQueueTimeout
        );
        drop(ticket);
        assert!(!queue.has_waiters(&key));
    }

    #[test]
    fn waiting_followers_are_woken_in_fifo_order_and_global_capacity_is_bounded() {
        let queue = KeyWaitQueue::default();
        let key = ClientApiKeyId::new("synthetic-key").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let first = queue.enqueue(&key, 1024, deadline).unwrap();
        let second = queue.enqueue(&key, 1024, deadline).unwrap();
        let third = queue.enqueue(&key, 1024, deadline).unwrap();
        futures::executor::block_on(async {
            let followers = async {
                second.retry().await.unwrap();
                drop(second);
                third.retry().await.unwrap();
            };
            let release_head = async {
                Delay::new(Duration::from_millis(150)).await;
                drop(first);
            };
            futures::join!(followers, release_head);
        });
        drop(third);
        let tickets: Vec<_> = (0..1024)
            .map(|_| queue.enqueue(&key, 1024, deadline).unwrap())
            .collect();
        let other = ClientApiKeyId::new("another-key").unwrap();
        assert!(
            matches!(queue.enqueue(&other, 1, deadline), Err(error) if error.kind() == GatewayErrorKind::ConcurrencyQueueFull)
        );
        drop(tickets);
        assert!(!queue.has_waiters(&key));
        assert!(queue.enqueue(&other, 1, deadline).is_ok());
    }
}
