//! Request-local control of the response owned by the current upstream exchange.

use std::fmt;
use std::sync::{Arc, Mutex, Weak};

use crate::lifecycle::CancellationToken;
use async_trait::async_trait;

#[async_trait]
pub trait ResponseControlTransport: Send + Sync {
    async fn send(&self, payload: &str) -> Result<(), ResponseControlUnavailable>;
    async fn receive(&self) -> Result<String, ResponseControlUnavailable>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseControlUnavailable;

/// 当前响应生成期间的中断策略，其他控制消息仍可使用原连接
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InFlightInterruptPolicy {
    Forward,
    Reject,
}

/// 某次已交付响应所属的弱连接快照，重绑后不能把旧消息发送到新连接
#[derive(Clone)]
pub struct ResponseControlBinding {
    transport: Weak<dyn ResponseControlTransport>,
    pub interrupt_policy: InFlightInterruptPolicy,
}

impl ResponseControlBinding {
    #[must_use]
    pub fn same_binding(&self, other: &Self) -> bool {
        self.transport.ptr_eq(&other.transport) && self.interrupt_policy == other.interrupt_policy
    }

    pub async fn send(&self, payload: &str) -> Result<(), ResponseControlUnavailable> {
        self.transport
            .upgrade()
            .ok_or(ResponseControlUnavailable)?
            .send(payload)
            .await
    }
}

#[derive(Clone, Default)]
pub struct ResponseControl {
    connection_cancellation: Arc<Mutex<Option<CancellationToken>>>,
    active: Arc<Mutex<Weak<InterruptTarget>>>,
    target: Arc<Mutex<Option<ResponseControlBinding>>>,
}

impl fmt::Debug for ResponseControl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ResponseControl([REDACTED])")
    }
}

struct InterruptTarget {
    response_id: String,
    requested: CancellationToken,
}

pub struct ActiveResponseInterrupt(Arc<InterruptTarget>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseInterruptError {
    Unavailable,
    ResponseMismatch,
}

impl ResponseControl {
    /// Set before the cold execution starts; shared by this response's attempts.
    pub fn set_connection_cancellation(&self, cancellation: CancellationToken) {
        *self
            .connection_cancellation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancellation);
    }

    pub fn connection_cancellation(&self) -> Option<CancellationToken> {
        self.connection_cancellation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn binding(&self) -> Option<ResponseControlBinding> {
        self.target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Provider 在请求成功写入上游后绑定；连接 owner 持有强引用并负责撤销
    pub fn bind(&self, transport: &Arc<dyn ResponseControlTransport>) {
        self.bind_with_policy(transport, InFlightInterruptPolicy::Forward);
    }

    pub fn bind_with_policy(
        &self,
        transport: &Arc<dyn ResponseControlTransport>,
        interrupt_policy: InFlightInterruptPolicy,
    ) {
        let binding = ResponseControlBinding {
            transport: Arc::downgrade(transport),
            interrupt_policy,
        };
        *self
            .target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(binding);
    }

    pub fn clear(&self) {
        *self
            .target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub async fn send(&self, payload: &str) -> Result<(), ResponseControlUnavailable> {
        self.binding()
            .ok_or(ResponseControlUnavailable)?
            .send(payload)
            .await
    }

    /// 未绑定时保持等待，供连接空闲循环与客户端输入共同 select
    /// 已绑定的 owner 销毁时必须报告失效，不能漏掉终态交付前的连接回收
    pub async fn receive(&self) -> Result<String, ResponseControlUnavailable> {
        let Some(binding) = self.binding() else {
            return std::future::pending().await;
        };
        binding
            .transport
            .upgrade()
            .ok_or(ResponseControlUnavailable)?
            .receive()
            .await
    }

    pub fn activate(&self, response_id: String) -> Option<ActiveResponseInterrupt> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.upgrade().is_some() || response_id.is_empty() {
            return None;
        }
        let target = Arc::new(InterruptTarget {
            response_id,
            requested: CancellationToken::new(),
        });
        *active = Arc::downgrade(&target);
        Some(ActiveResponseInterrupt(target))
    }

    pub fn interrupt(&self, response_id: &str) -> Result<(), ResponseInterruptError> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let target = active
            .upgrade()
            .ok_or(ResponseInterruptError::Unavailable)?;
        if target.response_id != response_id {
            return Err(ResponseInterruptError::ResponseMismatch);
        }
        target.requested.cancel();
        Ok(())
    }
}

impl ActiveResponseInterrupt {
    #[must_use]
    pub fn response_id(&self) -> &str {
        &self.0.response_id
    }

    pub fn requested(&self) -> impl Future<Output = ()> + Send + 'static {
        // A waiter must not extend the active response owner's lifetime.
        let requested = self.0.requested.clone();
        async move { requested.cancelled().await }
    }
}
