//! Provider 运行时所需的中立存储能力。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures::future::BoxFuture;

use crate::account::{
    AccountFeedbackStats, AccountRuntimeSignals, CredentialRevision, CredentialState,
    OpaqueProviderData, ProviderAccountId, ProviderAccountStore,
};
use crate::identity::ProviderKind;
use crate::policy::ClientApiKeyId;
use crate::routing::UpstreamModelId;
use crate::validation::{IdentifierError, validate_text};

mod user_agent;
pub use user_agent::ProviderUserAgentOverride;

mod capacity_wait;
pub use capacity_wait::{
    ProviderWaitLease, ProviderWaitLeaseAcquisition, ProviderWaitLeaseRequest,
    ProviderWaitPromotion,
};

pub mod egress;
pub mod session_proxy;
mod turn_state;
pub use turn_state::{
    NoopProviderTurnStatePort, OpaqueTurnState, ProviderTurnStateAnomaly,
    ProviderTurnStateCandidate, ProviderTurnStatePort, ProviderTurnStateProbeCooldown,
    ProviderTurnStateProbeProgress, ProviderTurnStatePromotion, ProviderTurnStateRecord,
    ProviderTurnStateRefreshStatus, ProviderTurnStateSlot, ProviderTurnStateValue,
};

const MAX_PENDING_FLOW_TTL: Duration = Duration::from_secs(30 * 60);

/// Provider 可据此决定是否重试，但看不到 SQL、Redis 或秘密原文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStoreErrorKind {
    Unavailable,
    InvalidData,
    Conflict,
}

/// Provider 存储端口的脱敏错误。
#[derive(Debug, Clone, thiserror::Error)]
#[error("provider store {operation} failed: {kind:?}")]
pub struct ProviderStoreError {
    source: Option<crate::error::ErrorSource>,
    kind: ProviderStoreErrorKind,
    operation: &'static str,
}

impl ProviderStoreError {
    #[must_use]
    pub const fn new(kind: ProviderStoreErrorKind, operation: &'static str) -> Self {
        Self {
            kind,
            operation,
            source: None,
        }
    }

    #[must_use]
    pub fn caused_by(
        kind: ProviderStoreErrorKind,
        operation: &'static str,
        source: impl Into<crate::error::ErrorSource>,
    ) -> Self {
        Self {
            kind,
            operation,
            source: Some(source.into()),
        }
    }

    #[must_use]
    pub fn with_source(mut self, source: impl Into<crate::error::ErrorSource>) -> Self {
        self.source = Some(source.into());
        self
    }

    #[must_use]
    pub const fn kind(&self) -> ProviderStoreErrorKind {
        self.kind
    }
}

/// 一个 Provider 的完整可重建调度状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSchedulingState {
    signals: BTreeMap<ProviderAccountId, AccountRuntimeSignals>,
    round_robin_cursor: u64,
}

impl ProviderSchedulingState {
    #[must_use]
    pub const fn new(
        signals: BTreeMap<ProviderAccountId, AccountRuntimeSignals>,
        round_robin_cursor: u64,
    ) -> Self {
        Self {
            signals,
            round_robin_cursor,
        }
    }

    #[must_use]
    pub const fn signals(&self) -> &BTreeMap<ProviderAccountId, AccountRuntimeSignals> {
        &self.signals
    }

    #[must_use]
    pub const fn round_robin_cursor(&self) -> u64 {
        self.round_robin_cursor
    }
}

/// Independent execution and waiting ownership; account spacing remains shared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProviderConcurrencyPool {
    #[default]
    Shared,
    Reserved,
}

/// 请求级账号 lease 的全部中立事实。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderLeaseDetail {
    pub request_id: String,
    pub client_key_id: String,
    pub model: Option<String>,
    pub client_ip: Option<std::net::IpAddr>,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ProviderSchedulingLeaseRequest {
    rpm_limit: u32,
    detail: Option<ProviderLeaseDetail>,
    provider_kind: ProviderKind,
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    max_concurrent: NonZeroU32,
    request_interval: Duration,
    deadline: crate::lifecycle::Deadline,
    cancellation: crate::lifecycle::CancellationToken,
    quality_check: bool,
    concurrency_pool: ProviderConcurrencyPool,
}

impl ProviderSchedulingLeaseRequest {
    #[must_use]
    pub const fn with_rpm_limit(mut self, limit: u32) -> Self {
        self.rpm_limit = limit;
        self
    }

    #[must_use]
    pub const fn rpm_limit(&self) -> u32 {
        self.rpm_limit
    }

    #[must_use]
    pub fn with_detail(mut self, detail: ProviderLeaseDetail) -> Self {
        self.detail = Some(detail);
        self
    }
    pub fn detail(&self) -> Option<&ProviderLeaseDetail> {
        self.detail.as_ref()
    }
    #[must_use]
    pub fn new(
        provider_kind: ProviderKind,
        account_id: ProviderAccountId,
        credential_revision: CredentialRevision,
        max_concurrent: NonZeroU32,
        request_interval: Duration,
        deadline: impl Into<crate::lifecycle::Deadline>,
    ) -> Self {
        Self {
            provider_kind,
            detail: None,
            rpm_limit: 0,
            account_id,
            credential_revision,
            max_concurrent,
            request_interval,
            deadline: deadline.into(),
            cancellation: crate::lifecycle::CancellationToken::new(),
            quality_check: false,
            concurrency_pool: ProviderConcurrencyPool::Shared,
        }
    }

    #[must_use]
    pub const fn provider_kind(&self) -> &ProviderKind {
        &self.provider_kind
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }

    #[must_use]
    pub const fn max_concurrent(&self) -> NonZeroU32 {
        self.max_concurrent
    }

    #[must_use]
    pub const fn request_interval(&self) -> Duration {
        self.request_interval
    }

    #[must_use]
    pub const fn deadline(&self) -> crate::lifecycle::Deadline {
        self.deadline
    }

    #[must_use]
    pub fn with_cancellation(mut self, cancellation: crate::lifecycle::CancellationToken) -> Self {
        self.cancellation = cancellation;
        self
    }

    #[must_use]
    pub fn cancellation(&self) -> crate::lifecycle::CancellationToken {
        self.cancellation.clone()
    }

    /// Administrative quality work shares account spacing, but not business capacity.
    #[must_use]
    pub const fn with_quality_check(mut self, quality: bool) -> Self {
        self.quality_check = quality;
        self
    }

    #[must_use]
    pub const fn is_quality_check(&self) -> bool {
        self.quality_check
    }

    #[must_use]
    pub const fn with_concurrency_pool(mut self, pool: ProviderConcurrencyPool) -> Self {
        self.concurrency_pool = pool;
        self
    }

    #[must_use]
    pub const fn concurrency_pool(&self) -> ProviderConcurrencyPool {
        self.concurrency_pool
    }
}

/// Lease 生命周期由具体 Store guard 管理，Provider 只能持有。
pub trait ProviderLeaseGuard: Send + Sync + 'static {
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>>;
}

impl ProviderLeaseGuard for () {
    fn release(self: Box<Self>) -> BoxFuture<'static, Result<(), ProviderStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

pub enum ProviderLeaseAcquisition {
    Acquired(Box<dyn ProviderLeaseGuard>),
    Busy { retry_after: Option<Duration> },
}

impl fmt::Debug for ProviderLeaseAcquisition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Acquired(_) => formatter.write_str("Acquired([LEASE])"),
            Self::Busy { retry_after } => formatter
                .debug_struct("Busy")
                .field("retry_after", retry_after)
                .finish(),
        }
    }
}

/// Provider 运行时会持有的三类 lease；刷新必须同时持有全局容量与账号互斥 lease。
#[derive(Debug, Clone)]
pub enum ProviderLeaseRequest {
    Scheduling(ProviderSchedulingLeaseRequest),
    RefreshCapacity(ProviderRefreshCapacityRequest),
    Refresh(ProviderRefreshLeaseRequest),
}

pub trait ProviderLeasePort: Send + Sync {
    /// 使用进程内排队的 Provider 各自登记普通池队列，不共享等待上限。
    fn local_wait_queue(&self) -> crate::concurrency::ConcurrencyWaitQueue<ProviderAccountId> {
        Default::default()
    }

    /// Pool-aware reads must never silently return another pool's capacity.
    fn load_waiting_counts_for_pool<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, u32>, ProviderStoreError>> {
        if pool == ProviderConcurrencyPool::Shared {
            self.load_waiting_counts(provider_kind, accounts)
        } else {
            Box::pin(async {
                Err(ProviderStoreError::new(
                    ProviderStoreErrorKind::Unavailable,
                    "load reserved queue pressure",
                ))
            })
        }
    }

    fn load_signals_for_pool<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, AccountRuntimeSignals>, ProviderStoreError>>
    {
        if pool == ProviderConcurrencyPool::Shared {
            self.load_signals(provider_kind, accounts)
        } else {
            Box::pin(async {
                Err(ProviderStoreError::new(
                    ProviderStoreErrorKind::Unavailable,
                    "load reserved scheduling signals",
                ))
            })
        }
    }

    fn load_state_for_pool<'a>(
        &'a self,
        client_api_key_id: &'a ClientApiKeyId,
        provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
        pool: ProviderConcurrencyPool,
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>> {
        if pool == ProviderConcurrencyPool::Shared {
            self.load_state(client_api_key_id, provider_kind, accounts)
        } else {
            Box::pin(async {
                Err(ProviderStoreError::new(
                    ProviderStoreErrorKind::Unavailable,
                    "load reserved scheduling state",
                ))
            })
        }
    }

    /// Active waiting ownership only; expired entries must not inflate pressure.
    fn load_waiting_counts<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
        _accounts: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, u32>, ProviderStoreError>> {
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "load account queue pressure",
            ))
        })
    }
    /// Acquire execution capacity directly for opt-in scheduling, without joining
    /// the ordinary waiting queue. Shared and Reserved admission respect each pool's FIFO.
    /// Unsupported stores must fail closed.
    ///
    /// Before any remote write, the store must own a known token and arm cleanup.
    /// Dropping this future, losing a reply, or a late write must not orphan an
    /// execution slot: ownership must survive until cleanup or transfer to the
    /// returned guard, with the original request deadline as the TTL bound.
    /// Implementations must not delegate to a cancellation-unsafe legacy acquire.
    fn try_acquire_scheduling(
        &self,
        _request: ProviderSchedulingLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "acquire cancel-safe scheduling lease",
            ))
        })
    }

    /// Read current signals without advancing the account rotation cursor.
    fn load_signals<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
        _accounts: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<BTreeMap<ProviderAccountId, AccountRuntimeSignals>, ProviderStoreError>>
    {
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "load account wait signals",
            ))
        })
    }

    /// Admit a bounded wait; unsupported implementations must fail closed.
    fn try_acquire_wait(
        &self,
        _request: ProviderWaitLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderWaitLeaseAcquisition, ProviderStoreError>> {
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "acquire account wait lease",
            ))
        })
    }

    fn load_state<'a>(
        &'a self,
        client_api_key_id: &'a ClientApiKeyId,
        provider_kind: &'a ProviderKind,
        accounts: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Result<ProviderSchedulingState, ProviderStoreError>>;

    fn try_acquire(
        &self,
        request: ProviderLeaseRequest,
    ) -> BoxFuture<'_, Result<ProviderLeaseAcquisition, ProviderStoreError>>;
}

/// Provider 从原始会话锚点派生的不可逆亲和键。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderSessionAffinityKey(String);

impl ProviderSessionAffinityKey {
    pub fn try_new(value: impl Into<String>) -> Result<Self, ProviderStoreError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            })
        {
            return Err(ProviderStoreError::new(
                ProviderStoreErrorKind::InvalidData,
                "validate provider session affinity key",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn expose_to_store(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ProviderSessionAffinityKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProviderSessionAffinityKey([OPAQUE])")
    }
}

/// A fencing token for one generation of a provider session binding.
///
/// The token changes when a session moves to a different account. A request
/// that started under an older generation must not be able to overwrite the
/// newer binding when it completes late.
#[derive(Clone, PartialEq, Eq)]
pub struct BindingToken(String);

impl BindingToken {
    pub fn new(value: impl Into<String>) -> Result<Self, ProviderStoreError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 64
            || !value.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            })
        {
            return Err(ProviderStoreError::new(
                ProviderStoreErrorKind::InvalidData,
                "validate provider session affinity binding token",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn generate() -> Self {
        Self(uuid::Uuid::now_v7().simple().to_string())
    }

    #[must_use]
    pub fn legacy() -> Self {
        Self("legacy".to_owned())
    }

    #[must_use]
    pub fn expose_to_store(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BindingToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("BindingToken([OPAQUE])")
    }
}

/// The account and fencing token observed atomically for one affinity key.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderSessionAffinityBinding {
    account_id: ProviderAccountId,
    token: BindingToken,
}

/// A client-scoped turn reference that points at a session binding.
///
/// The alias deliberately stores only the target session key and whether the
/// request is allowed to follow that session, with an optional root for policy
/// changes. It never stores an account ID,
/// so an account migration remains visible to later requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSessionAlias {
    session_key: ProviderSessionAffinityKey,
    follow_only: bool,
    root_session_key: Option<ProviderSessionAffinityKey>,
}

impl ProviderSessionAlias {
    #[must_use]
    pub const fn new(session_key: ProviderSessionAffinityKey, follow_only: bool) -> Self {
        Self {
            session_key,
            follow_only,
            root_session_key: None,
        }
    }

    #[must_use]
    pub const fn session_key(&self) -> &ProviderSessionAffinityKey {
        &self.session_key
    }

    #[must_use]
    pub const fn follow_only(&self) -> bool {
        self.follow_only
    }

    #[must_use]
    pub fn with_root_session_key(mut self, root: Option<ProviderSessionAffinityKey>) -> Self {
        self.root_session_key = root;
        self
    }

    #[must_use]
    pub const fn root_session_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.root_session_key.as_ref()
    }
}

impl ProviderSessionAffinityBinding {
    #[must_use]
    pub fn new(account_id: ProviderAccountId, token: BindingToken) -> Self {
        Self { account_id, token }
    }

    #[must_use]
    pub fn legacy(account_id: ProviderAccountId) -> Self {
        Self::new(account_id, BindingToken::legacy())
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn token(&self) -> &BindingToken {
        &self.token
    }
}

impl fmt::Debug for ProviderSessionAffinityBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderSessionAffinityBinding")
            .field("account_id", &self.account_id)
            .field("token", &self.token)
            .finish()
    }
}

/// 发送前核对的会话版本。绑定由调用方构造，以保留本地租约的 generation 合同。
#[derive(Clone, Copy)]
pub struct ProviderSessionClaim<'a> {
    pub key: &'a ProviderSessionAffinityKey,
    pub expected: Option<&'a ProviderSessionAffinityBinding>,
    pub binding: &'a ProviderSessionAffinityBinding,
    pub ttl: Duration,
}

/// 会话绑定与轮询位置在成功取得账号租约后一起提交。
#[derive(Clone, Copy)]
pub enum ProviderAccountAdmission<'a> {
    Session(ProviderSessionClaim<'a>),
    RoundRobin {
        client_key: &'a ClientApiKeyId,
        cursor: u64,
        session: Option<ProviderSessionClaim<'a>>,
    },
}

impl<'a> ProviderAccountAdmission<'a> {
    #[must_use]
    pub const fn session(self) -> Option<ProviderSessionClaim<'a>> {
        match self {
            Self::Session(session) => Some(session),
            Self::RoundRobin { session, .. } => session,
        }
    }
}

/// 固定归属与普通会话分开保存，Provider 解释不透明的带版本记录
pub trait ProviderResourceStore: Send + Sync {
    fn load_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, ProviderStoreError>>;

    /// 仅在原记录和占用令牌匹配时修改，已失效的记录不能被迟到的请求复活
    fn update_resource<'a>(
        &'a self,
        provider: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        update: ResourceUpdate<'a>,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;
}

pub enum ResourceUpdate<'a> {
    Create {
        value: &'a [u8],
        ttl: Duration,
    },
    Touch {
        expected: &'a [u8],
        ttl: Duration,
    },
    /// 回写响应派生的事实，保留准入时设置的过期时间
    Replace {
        expected: &'a [u8],
        value: &'a [u8],
    },
    /// 比较快照后一起替换内容与剩余寿命
    ReplaceWithTtl {
        expected: &'a [u8],
        value: &'a [u8],
        ttl: Duration,
    },
    Remove {
        expected: &'a [u8],
    },
    Claim {
        expected: &'a [u8],
        token: &'a str,
        lease: Duration,
        ttl: Duration,
    },
    Renew {
        expected: &'a [u8],
        token: &'a str,
        lease: Duration,
        ttl: Duration,
    },
    Release {
        expected: &'a [u8],
        token: &'a str,
        ttl: Duration,
    },
}

/// 可丢失的会话到账号偏好；Provider 负责先把原始会话标识哈希为不透明键。
pub trait ProviderSessionAffinityPort: Send + Sync {
    fn resources(&self) -> &dyn ProviderResourceStore;

    fn round_robin_cursor<'a>(
        &'a self,
        provider: &'a ProviderKind,
        client_key: &'a ClientApiKeyId,
    ) -> BoxFuture<'a, Result<u64, ProviderStoreError>>;

    /// 冲突时不续期、不推进；调用方必须等待租约释放后重选。
    fn admit_account<'a>(
        &'a self,
        provider: &'a ProviderKind,
        admission: ProviderAccountAdmission<'a>,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;

    /// Atomically admit against the exact observed generation (including absence).
    /// A conflict neither changes the owner nor renews its TTL.
    fn admit_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: Option<&'a ProviderSessionAffinityBinding>,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>>;

    fn load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderAccountId>, ProviderStoreError>>;

    fn bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>>;

    /// 仅在亲和键尚未绑定时写入候选账号，并返回原子操作后的实际绑定。
    ///
    /// 已存在的绑定绝不会被候选账号覆盖；同一根会话的并发首次请求据此收敛到
    /// 单一账号。TTL 只在首次写入时设置，已有绑定由成功反馈负责刷新。
    fn claim_or_load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate_account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>>;

    /// 仅当当前绑定等于 `expected_account_id`（或键已过期）时写入新账号，
    /// 并返回原子操作后的实际绑定。
    ///
    /// Provider 用它迁移不可用账号，以及在成功后以 `expected == replacement`
    /// 刷新 TTL；迟到的旧账号成功不能覆盖较新的会话 winner。
    fn compare_and_bind<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected_account_id: &'a ProviderAccountId,
        replacement_account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderAccountId, ProviderStoreError>>;

    /// Loads the account and its binding generation atomically.
    ///
    /// The default keeps older provider test doubles and stores compatible by
    /// treating an account-only value as a legacy generation. Redis overrides
    /// this to retain the persisted token.
    fn load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAffinityBinding>, ProviderStoreError>> {
        Box::pin(async move {
            self.load(provider_kind, key)
                .await
                .map(|binding| binding.map(ProviderSessionAffinityBinding::legacy))
        })
    }

    /// Binds a complete account generation.
    fn bind_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        binding: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async move {
            self.bind(provider_kind, key, binding.account_id(), ttl)
                .await
        })
    }

    /// Claims an unbound key or returns the complete existing generation.
    fn claim_or_load_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        candidate: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>> {
        Box::pin(async move {
            self.claim_or_load(provider_kind, key, candidate.account_id(), ttl)
                .await
                .map(ProviderSessionAffinityBinding::legacy)
        })
    }

    /// Renews only an existing matching generation, never recreating an expired binding.
    /// Older adapters conservatively skip renewal until they implement an atomic check.
    fn renew_binding<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
        _key: &'a ProviderSessionAffinityKey,
        _expected: &'a ProviderSessionAffinityBinding,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    /// Replaces a binding only when both account and generation still match.
    fn compare_and_bind_binding<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected: &'a ProviderSessionAffinityBinding,
        replacement: &'a ProviderSessionAffinityBinding,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionAffinityBinding, ProviderStoreError>> {
        Box::pin(async move {
            self.compare_and_bind(
                provider_kind,
                key,
                expected.account_id(),
                replacement.account_id(),
                ttl,
            )
            .await
            .map(ProviderSessionAffinityBinding::legacy)
        })
    }

    /// Loads a turn alias. The default keeps older stores and test doubles
    /// compatible until they opt into alias persistence.
    fn load_alias<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
        _alias: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionAlias>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Stores an alias only when it is new or points at the same session.
    /// Conflicting aliases must not overwrite an existing target.
    fn bind_alias<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
        _alias: &'a ProviderSessionAffinityKey,
        _session: &'a ProviderSessionAlias,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn clear<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;
}

/// Provider 会话内已失败账号的可丢失排除集。
///
/// Provider 自行派生会话键并决定何时写入或清理；Core 只承载调度所需的账号 ID
/// 与 compare-and-swap revision，不解释任一 Provider 协议字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSessionExclusions {
    excluded_accounts: BTreeSet<ProviderAccountId>,
    revision: String,
}

impl ProviderSessionExclusions {
    #[must_use]
    pub const fn new(excluded_accounts: BTreeSet<ProviderAccountId>, revision: String) -> Self {
        Self {
            excluded_accounts,
            revision,
        }
    }

    #[must_use]
    pub const fn excluded_accounts(&self) -> &BTreeSet<ProviderAccountId> {
        &self.excluded_accounts
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }
}

/// 可丢失的 Provider 会话级账号排除状态。
///
/// 该端口不接收协议正文；Provider 只能以不可逆会话键、账号 ID 和固定 TTL 操作。
pub trait ProviderSessionExclusionPort: Send + Sync {
    fn load<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
    ) -> BoxFuture<'a, Result<Option<ProviderSessionExclusions>, ProviderStoreError>>;

    fn record_failure<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        account_id: &'a ProviderAccountId,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<ProviderSessionExclusions, ProviderStoreError>>;

    fn clear<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        key: &'a ProviderSessionAffinityKey,
        expected_revision: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;
}

/// 所有 Provider 共享的 OAuth refresh 并发容量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRefreshCapacityRequest {
    max_concurrent: NonZeroU32,
}

impl ProviderRefreshCapacityRequest {
    #[must_use]
    pub const fn new(max_concurrent: NonZeroU32) -> Self {
        Self { max_concurrent }
    }

    #[must_use]
    pub const fn max_concurrent(self) -> NonZeroU32 {
        self.max_concurrent
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRefreshLeaseRequest {
    quota: bool,
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
}

impl ProviderRefreshLeaseRequest {
    #[must_use]
    pub const fn new(
        account_id: ProviderAccountId,
        credential_revision: CredentialRevision,
    ) -> Self {
        Self {
            account_id,
            credential_revision,
            quota: false,
        }
    }

    #[must_use]
    pub fn quota(account: &crate::account::ProviderAccount) -> Self {
        Self {
            account_id: account.id().clone(),
            credential_revision: account.revision(),
            quota: true,
        }
    }

    #[must_use]
    pub const fn is_quota(&self) -> bool {
        self.quota
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }
}

/// Provider 定义的 catalog cache 作用域。
///
/// Core 不解释其值；例如 Provider 可以使用套餐、区域或产品线作为共享目录边界。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderCatalogScope(String);

impl ProviderCatalogScope {
    /// 创建一个稳定且可用于 Redis 隔离键的 Provider-owned 作用域。
    ///
    /// # Errors
    ///
    /// 空值、过长文本或控制字符会被拒绝。
    pub fn new(value: impl Into<String>) -> Result<Self, IdentifierError> {
        let value = value.into();
        validate_text(&value, 128, false, None)?;
        Ok(Self(value))
    }

    /// 返回 Provider-owned 作用域文本。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Opaque catalog cache 的 Provider 与 Provider-owned 作用域。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCatalogCacheKey {
    provider_kind: ProviderKind,
    scope: ProviderCatalogScope,
}

impl ProviderCatalogCacheKey {
    #[must_use]
    pub const fn new(provider_kind: ProviderKind, scope: ProviderCatalogScope) -> Self {
        Self {
            provider_kind,
            scope,
        }
    }

    #[must_use]
    pub const fn provider_kind(&self) -> &ProviderKind {
        &self.provider_kind
    }

    #[must_use]
    pub const fn scope(&self) -> &ProviderCatalogScope {
        &self.scope
    }
}

pub trait ProviderCatalogCachePort: Send + Sync {
    fn replace<'a>(
        &'a self,
        key: &'a ProviderCatalogCacheKey,
        catalog: &'a OpaqueProviderData,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>>;

    fn read<'a>(
        &'a self,
        key: &'a ProviderCatalogCacheKey,
    ) -> BoxFuture<'a, Result<Option<OpaqueProviderData>, ProviderStoreError>>;
}

/// Provider 从官方制品核验出的可重建请求画像。
///
/// Core 只用单调制品序号约束覆盖顺序；具体版本字段由对应 Provider 放在
/// `profile` 中解释。每个 Provider 在 Store 中只保留一份最新画像。
#[derive(Clone, PartialEq)]
pub struct ProviderArtifactProfile {
    artifact_key: String,
    provider_kind: ProviderKind,
    artifact_sequence: u64,
    verified_at: SystemTime,
    profile: OpaqueProviderData,
}

impl ProviderArtifactProfile {
    #[must_use]
    pub fn with_artifact_key(mut self, artifact_key: String) -> Self {
        self.artifact_key = artifact_key;
        self
    }
    #[must_use]
    pub fn artifact_key(&self) -> &str {
        &self.artifact_key
    }

    #[must_use]
    pub fn new(
        provider_kind: ProviderKind,
        artifact_sequence: u64,
        verified_at: SystemTime,
        profile: OpaqueProviderData,
    ) -> Self {
        Self {
            artifact_key: String::new(),
            provider_kind,
            artifact_sequence,
            verified_at,
            profile,
        }
    }

    #[must_use]
    pub const fn provider_kind(&self) -> &ProviderKind {
        &self.provider_kind
    }

    #[must_use]
    pub const fn artifact_sequence(&self) -> u64 {
        self.artifact_sequence
    }

    #[must_use]
    pub const fn verified_at(&self) -> SystemTime {
        self.verified_at
    }

    #[must_use]
    pub const fn profile(&self) -> &OpaqueProviderData {
        &self.profile
    }
}

impl fmt::Debug for ProviderArtifactProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderArtifactProfile")
            .field("provider_kind", &self.provider_kind)
            .field("artifact_sequence", &self.artifact_sequence)
            .field("verified_at", &self.verified_at)
            .field("profile", &"[PROVIDER-OWNED]")
            .finish()
    }
}

pub trait ProviderArtifactProfileCachePort: Send + Sync {
    /// 空 key 保留原来的 Provider 默认制品；多平台缓存必须显式实现隔离。
    fn read_artifact<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        artifact_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProviderArtifactProfile>, ProviderStoreError>> {
        if artifact_key.is_empty() {
            return self.read(provider_kind);
        }
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "named artifact cache",
            ))
        })
    }

    /// 覆盖同一 Provider 的固定 cache key。
    ///
    /// 返回 `false` 表示 Store 已持有更高的制品序号；相同序号但内容不同必须返回
    /// [`ProviderStoreErrorKind::Conflict`]，不能静默改写已核验画像。
    fn replace_if_newer(
        &self,
        profile: ProviderArtifactProfile,
        ttl: Duration,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>>;

    fn read<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<Option<ProviderArtifactProfile>, ProviderStoreError>>;
}

/// Redis 中可重建的账号状态投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCredentialState {
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    enabled: bool,
    credential_state: CredentialState,
    observed_at: SystemTime,
}

impl ProviderCredentialState {
    #[must_use]
    pub const fn new(
        account_id: ProviderAccountId,
        credential_revision: CredentialRevision,
        enabled: bool,
        credential_state: CredentialState,
        observed_at: SystemTime,
    ) -> Self {
        Self {
            account_id,
            credential_revision,
            enabled,
            credential_state,
            observed_at,
        }
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub const fn credential_state(&self) -> CredentialState {
        self.credential_state
    }

    #[must_use]
    pub const fn observed_at(&self) -> SystemTime {
        self.observed_at
    }
}

pub trait ProviderCredentialStatePort: Send + Sync {
    fn replace(
        &self,
        state: ProviderCredentialState,
    ) -> BoxFuture<'_, Result<(), ProviderStoreError>>;

    fn read<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCredentialState>, ProviderStoreError>>;

    fn clear<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;

    /// 记录一次瞬态刷新失败并返回窗口内累计失败次数；每次失败刷新 TTL。
    fn record_refresh_backoff<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        window: Duration,
    ) -> BoxFuture<'a, Result<u32, ProviderStoreError>>;

    /// 凭据完整成功轮换后清零失败计数，退避窗口重新从 base 起步。
    fn clear_refresh_backoff<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<(), ProviderStoreError>>;
}

/// 临时 cooldown 只保存可丢失的调度截止时间，不进入账号持久状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCooldown {
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    until: SystemTime,
    observation_token: Option<String>,
}

impl ProviderCooldown {
    #[must_use]
    pub const fn new(
        account_id: ProviderAccountId,
        credential_revision: CredentialRevision,
        until: SystemTime,
    ) -> Self {
        Self {
            account_id,
            credential_revision,
            until,
            observation_token: None,
        }
    }

    /// Store-owned generation; not part of scheduling or account identity.
    #[must_use]
    pub fn with_observation_token(mut self, token: Option<String>) -> Self {
        self.observation_token = token;
        self
    }

    #[must_use]
    pub fn observation_token(&self) -> Option<&str> {
        self.observation_token.as_deref()
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }

    #[must_use]
    pub const fn until(&self) -> SystemTime {
        self.until
    }
}

/// 可丢失 cooldown 的细粒度作用域。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderCooldownScope {
    /// 只阻止同一账号调用指定上游模型。
    UpstreamModel(UpstreamModelId),
}

impl ProviderCooldownScope {
    #[must_use]
    pub const fn upstream_model(model: UpstreamModelId) -> Self {
        Self::UpstreamModel(model)
    }

    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::UpstreamModel(_) => "model",
        }
    }

    #[must_use]
    pub fn value(&self) -> &str {
        match self {
            Self::UpstreamModel(model) => model.as_str(),
        }
    }
}

/// 不进入账号持久状态的账号+作用域 cooldown。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderScopedCooldown {
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    scope: ProviderCooldownScope,
    until: SystemTime,
    rate_limited_until: Option<SystemTime>,
}

impl ProviderScopedCooldown {
    #[must_use]
    pub const fn new(
        account_id: ProviderAccountId,
        credential_revision: CredentialRevision,
        scope: ProviderCooldownScope,
        until: SystemTime,
    ) -> Self {
        Self {
            account_id,
            credential_revision,
            scope,
            until,
            rate_limited_until: None,
        }
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }

    /// 模型拒绝也参与选号，目录只展示实际限流期限。
    #[must_use]
    pub fn with_rate_limited_until(mut self, until: Option<SystemTime>) -> Self {
        self.rate_limited_until = until.map(|until| until.min(self.until));
        self
    }
    #[must_use]
    pub const fn rate_limited_until(&self) -> Option<SystemTime> {
        self.rate_limited_until
    }

    #[must_use]
    pub const fn scope(&self) -> &ProviderCooldownScope {
        &self.scope
    }

    #[must_use]
    pub const fn until(&self) -> SystemTime {
        self.until
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountProtectionGuard {
    pub account_id: ProviderAccountId,
    pub credential_revision: CredentialRevision,
    pub policy_generation: String,
    pub reset_generation: String,
    pub evidence_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountProtectionState {
    pub account_id: ProviderAccountId,
    pub credential_revision: CredentialRevision,
    pub until: SystemTime,
    pub generation: String,
    pub requires_probe: bool,
    pub duration_seconds: u64,
    pub probe_model: Option<String>,
    pub rules: Vec<crate::account::AccountProtectionMatch>,
}

impl AccountProtectionState {
    /// A due probe remains unavailable until successful recovery is committed.
    #[must_use]
    pub fn scheduling_until(&self, now: SystemTime) -> SystemTime {
        if self.requires_probe {
            self.until.max(now + std::time::Duration::from_secs(30))
        } else {
            self.until
        }
    }
}

pub trait ProviderCooldownPort: Send + Sync {
    /// Ordered, bounded batches; per-item errors do not discard neighboring facts.
    fn read_many<'a>(
        &'a self,
        ids: &'a [ProviderAccountId],
    ) -> BoxFuture<'a, Vec<Result<Option<ProviderCooldown>, ProviderStoreError>>> {
        Box::pin(async move {
            let mut results = Vec::with_capacity(ids.len());
            for batch in ids.chunks(128) {
                results
                    .extend(futures::future::join_all(batch.iter().map(|id| self.read(id))).await);
            }
            results
        })
    }
    fn read_scoped_many<'a>(
        &'a self,
        ids: &'a [ProviderAccountId],
        scope: &'a ProviderCooldownScope,
    ) -> BoxFuture<'a, Vec<Result<Option<ProviderScopedCooldown>, ProviderStoreError>>> {
        Box::pin(async move {
            let mut results = Vec::with_capacity(ids.len());
            for batch in ids.chunks(128) {
                results.extend(
                    futures::future::join_all(batch.iter().map(|id| self.read_scoped(id, scope)))
                        .await,
                );
            }
            results
        })
    }
    fn read_protection_many<'a>(
        &'a self,
        accounts: &'a [(ProviderAccountId, CredentialRevision)],
    ) -> BoxFuture<'a, Vec<Result<Option<AccountProtectionState>, ProviderStoreError>>> {
        Box::pin(async move {
            let mut results = Vec::with_capacity(accounts.len());
            for batch in accounts.chunks(128) {
                results.extend(
                    futures::future::join_all(
                        batch
                            .iter()
                            .map(|(id, revision)| self.read_protection(id, *revision)),
                    )
                    .await,
                );
            }
            results
        })
    }

    fn read_protection<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<Option<AccountProtectionState>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// 由配置发布边界调用，只有保护配置变化才推进策略代次
    fn publish_protection_policy<'a>(
        &'a self,
        _policy: &'a crate::account::AccountErrorProtection,
        _revision: crate::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<'a, Result<(), ProviderStoreError>> {
        Box::pin(async { Ok(()) })
    }

    fn begin_protection<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _revision: CredentialRevision,
        _fingerprint: &'a str,
        _snapshot_revision: crate::routing::ConfigRevision,
    ) -> futures::future::BoxFuture<'a, Result<Option<AccountProtectionGuard>, ProviderStoreError>>
    {
        Box::pin(async { Ok(None) })
    }

    /// 凭据提交后只使旧凭据保护反馈失效，保留账号与模型限流
    fn advance_protection_revision<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
        _revision: CredentialRevision,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    /// 同一原子操作内递增窗口计数并冻结，活动冻结不被迟到反馈顺延
    fn record_protection_failure<'a>(
        &'a self,
        _guard: &'a AccountProtectionGuard,
        _policy: &'a crate::account::AccountErrorProtection,
        _matched: &'a [crate::account::AccountProtectionMatch],
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    /// 只清除开始时所见的未冻结证据，不解除冻结或清除较新的失败
    fn record_protection_success<'a>(
        &'a self,
        _guard: &'a AccountProtectionGuard,
    ) -> futures::future::BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    /// Clear only the exact cooldown observed before a recovery request.
    fn clear_if_observed<'a>(
        &'a self,
        _observed: &'a ProviderCooldown,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async { Ok(false) })
    }

    fn put_if_later(
        &self,
        cooldown: ProviderCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>>;

    fn read<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Option<ProviderCooldown>, ProviderStoreError>>;

    fn clear<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;

    fn put_scoped_if_later(
        &self,
        cooldown: ProviderScopedCooldown,
    ) -> BoxFuture<'_, Result<bool, ProviderStoreError>>;

    /// 仅用于状态展示；模型冷却不能作为整号阻断信号。
    fn list_model_cooldowns<'a>(
        &'a self,
        _account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<Vec<ProviderScopedCooldown>, ProviderStoreError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn read_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
    ) -> BoxFuture<'a, Result<Option<ProviderScopedCooldown>, ProviderStoreError>>;

    fn clear_scoped<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
        scope: &'a ProviderCooldownScope,
        through_revision: CredentialRevision,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;

    /// 删除账号时清除该账号全部 account/model scope cooldown key。
    /// 生命周期与 credential revision 无关；不要求调用方持有 revision。
    fn clear_all<'a>(
        &'a self,
        account_id: &'a ProviderAccountId,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRefreshPolicy {
    margin: Duration,
    concurrency: NonZeroU32,
}

impl ProviderRefreshPolicy {
    pub fn try_new(margin: Duration, concurrency: NonZeroU32) -> Result<Self, ProviderStoreError> {
        if margin.is_zero() {
            return Err(ProviderStoreError::new(
                ProviderStoreErrorKind::InvalidData,
                "validate refresh policy",
            ));
        }
        Ok(Self {
            margin,
            concurrency,
        })
    }

    #[must_use]
    pub const fn margin(self) -> Duration {
        self.margin
    }

    #[must_use]
    pub const fn concurrency(self) -> NonZeroU32 {
        self.concurrency
    }

    /// 判断 AT 是否已经进入当前配置的提前刷新窗口。
    ///
    /// `margin` 是运行时策略，不投影为账号的持久化时间字段；已过期 AT 也需要
    /// 尝试用 RT 恢复，因此视为到期。
    #[must_use]
    pub fn is_refresh_due(
        self,
        access_token_expires_at: SystemTime,
        observed_at: SystemTime,
    ) -> bool {
        match access_token_expires_at.duration_since(observed_at) {
            Ok(remaining) => remaining <= self.margin,
            Err(_) => true,
        }
    }

    /// 后台扫描在配置窗口上增加稳定的 `[0, margin]` 账号偏移，不修改账号事实。
    #[must_use]
    pub fn account_refresh_window(self, account_id: &ProviderAccountId) -> Duration {
        let offset_seconds = stable_factor(
            account_id.as_str(),
            "refresh-stagger",
            0,
            u32::try_from(self.margin.as_secs()).unwrap_or(u32::MAX),
        );
        self.margin
            .saturating_add(Duration::from_secs(u64::from(offset_seconds)))
    }

    /// 按账号稳定错峰后的提前刷新判断；请求链路仍使用未扩展的配置窗口。
    #[must_use]
    pub fn is_refresh_due_for_account(
        self,
        account_id: &ProviderAccountId,
        access_token_expires_at: SystemTime,
        observed_at: SystemTime,
    ) -> bool {
        match access_token_expires_at.duration_since(observed_at) {
            Ok(remaining) => remaining <= self.account_refresh_window(account_id),
            Err(_) => true,
        }
    }
}

/// 指数退避基准延迟；attempt=1 即为该值。
const REFRESH_BACKOFF_BASE_DELAY: Duration = Duration::from_secs(5);
/// 每多一次连续失败，基准延迟乘以该因子。
const REFRESH_BACKOFF_FACTOR: u32 = 3;
/// 退避延迟上限，避免连续失败时无限增长。
const REFRESH_BACKOFF_CAP: Duration = Duration::from_secs(300);

/// 基于连续失败计数的指数退避重试时刻；复用 `provider_refresh_retry_at` 的稳定扰动。
///
/// `attempt` 为窗口内累计失败次数（0 与 1 等价，均取基准延迟）。延迟按
/// `base * factor^(attempt-1)` 增长并封顶到 `REFRESH_BACKOFF_CAP`。
pub fn provider_refresh_backoff_at(
    account_id: &ProviderAccountId,
    observed_at: SystemTime,
    attempt: u32,
    reason: &'static str,
) -> Result<SystemTime, ProviderStoreError> {
    let exponent = attempt.saturating_sub(1);
    let multiplier = REFRESH_BACKOFF_FACTOR.saturating_pow(exponent);
    let scaled_seconds = REFRESH_BACKOFF_BASE_DELAY
        .as_secs()
        .saturating_mul(u64::from(multiplier))
        .min(REFRESH_BACKOFF_CAP.as_secs());
    let base_delay = Duration::from_secs(scaled_seconds);
    provider_refresh_retry_at(account_id, observed_at, base_delay, reason)
}

/// 临时失败后的持久重试时刻；稳定扰动避免多实例同频重试。
pub fn provider_refresh_retry_at(
    account_id: &ProviderAccountId,
    observed_at: SystemTime,
    base_delay: Duration,
    reason: &'static str,
) -> Result<SystemTime, ProviderStoreError> {
    if base_delay.is_zero() {
        return Err(invalid_refresh_policy("schedule refresh retry"));
    }
    let factor = stable_factor(account_id.as_str(), reason, 800, 1_200);
    let millis = u64::try_from(base_delay.as_millis())
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::from(factor))
        .saturating_add(500)
        / 1_000;
    observed_at
        .checked_add(Duration::from_millis(millis.max(1)))
        .ok_or_else(|| invalid_refresh_policy("schedule refresh retry"))
}

fn stable_factor(value: &str, salt: &str, minimum: u32, maximum: u32) -> u32 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.bytes().chain([0]).chain(salt.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let width = u64::from(maximum - minimum) + 1;
    minimum + u32::try_from(hash % width).unwrap_or_default()
}

fn invalid_refresh_policy(operation: &'static str) -> ProviderStoreError {
    ProviderStoreError::new(ProviderStoreErrorKind::InvalidData, operation)
}

pub trait ProviderRuntimePolicyPort: Send + Sync {
    /// Provider-owned global settings; omitted values retain provider defaults.
    fn load_provider_settings<'a>(
        &'a self,
        _provider: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<Option<OpaqueProviderData>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn load_openai_request_settings(
        &self,
    ) -> BoxFuture<'_, Result<crate::settings::OpenAiRequestSettings, ProviderStoreError>> {
        Box::pin(async { Ok(Default::default()) })
    }

    fn load_request_profile<'a>(
        &'a self,
        _provider: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<Option<OpaqueProviderData>, ProviderStoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn load_refresh_policy(
        &self,
    ) -> BoxFuture<'_, Result<ProviderRefreshPolicy, ProviderStoreError>>;

    /// Durable outbound override; missing settings retain the configured default.
    fn load_user_agent_override<'a>(
        &'a self,
        _provider_kind: &'a ProviderKind,
    ) -> BoxFuture<'a, Result<ProviderUserAgentOverride, ProviderStoreError>> {
        Box::pin(async { Ok(ProviderUserAgentOverride::Default) })
    }

    fn load_warmup_policy(
        &self,
    ) -> BoxFuture<'_, Result<ProviderWarmupPolicy, ProviderStoreError>> {
        Box::pin(async { Ok(ProviderWarmupPolicy::disabled()) })
    }

    fn claim_warmup_slot<'a>(
        &'a self,
        _timezone: crate::time::DeploymentTimeZone,
        _slot: chrono::NaiveDateTime,
    ) -> BoxFuture<'a, Result<bool, ProviderStoreError>> {
        Box::pin(async {
            Err(ProviderStoreError::new(
                ProviderStoreErrorKind::Unavailable,
                "claim warmup slot",
            ))
        })
    }
}

/// 校验单条五段 Cron 表达式
#[must_use]
pub fn valid_warmup_cron(value: &str) -> bool {
    parse_warmup_cron(value).is_some()
}

fn parse_warmup_cron(value: &str) -> Option<cron::Schedule> {
    if value.len() > 255
        || value != value.trim()
        || value.chars().any(char::is_control)
        || value.split_whitespace().count() != 5
    {
        return None;
    }
    format!("0 {value}").parse().ok()
}

/// 账号模型预激活（预热）策略；来源于 `runtime_settings`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderWarmupPolicy {
    enabled: bool,
    schedules: Vec<cron::Schedule>,
    model: Option<String>,
}

impl ProviderWarmupPolicy {
    /// 保存设置与创建预热策略使用相同的时间表和模型约束
    pub fn validate_values(
        enabled: bool,
        cron: &str,
        model: Option<&str>,
    ) -> Result<(), &'static str> {
        Self::validate_and_parse(enabled, cron, model).map(|_| ())
    }

    fn validate_and_parse(
        enabled: bool,
        cron: &str,
        model: Option<&str>,
    ) -> Result<Vec<cron::Schedule>, &'static str> {
        if cron.len() > 255 || (enabled && cron.is_empty()) {
            return Err("account_warmup_cron");
        }
        // 分号分隔独立表达式，逗号保留给 Cron 字段内的列表
        let schedules = if cron.is_empty() {
            Vec::new()
        } else {
            cron.split(';')
                .map(parse_warmup_cron)
                .collect::<Option<Vec<_>>>()
                .ok_or("account_warmup_cron")?
        };
        if (enabled && model.is_none()) || !valid_optional_probe_model(model) {
            return Err("account_warmup_model");
        }
        Ok(schedules)
    }

    pub fn try_new(
        enabled: bool,
        cron: &str,
        model: Option<String>,
    ) -> Result<Self, ProviderStoreError> {
        let schedules =
            Self::validate_and_parse(enabled, cron, model.as_deref()).map_err(|_| {
                ProviderStoreError::new(
                    ProviderStoreErrorKind::InvalidData,
                    "validate warmup policy",
                )
            })?;
        Ok(Self {
            enabled,
            schedules,
            model,
        })
    }

    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            schedules: Vec::new(),
            model: None,
        }
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// 匹配部署时区中的整分钟时刻，时区重叠及执行去重由 Worker 与存储端口负责
    #[must_use]
    pub fn matches_slot(&self, slot: chrono::NaiveDateTime) -> bool {
        let instant = slot.and_utc();
        self.schedules
            .iter()
            .any(|schedule| schedule.includes(instant))
    }
}

fn valid_optional_probe_model(model: Option<&str>) -> bool {
    model.is_none_or(|model| {
        !model.is_empty()
            && model.len() <= 128
            && model == model.trim()
            && !model.bytes().any(|byte| byte.is_ascii_control())
    })
}

/// OAuth pending flow 的原始绑定只在 Provider 与 Store 边界内短暂存在。
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthPendingBinding(String);

impl OAuthPendingBinding {
    pub fn try_new(value: impl Into<String>) -> Result<Self, ProviderStoreError> {
        let value = value.into();
        if value.is_empty() || value.len() > 512 {
            return Err(ProviderStoreError::new(
                ProviderStoreErrorKind::InvalidData,
                "validate OAuth pending binding",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn expose_to_store(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for OAuthPendingBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OAuthPendingBinding([REDACTED])")
    }
}

#[derive(Clone, PartialEq)]
pub struct NewOAuthPendingFlow {
    provider_kind: ProviderKind,
    flow: OAuthPendingBinding,
    owner: OAuthPendingBinding,
    ttl: Duration,
    payload: OpaqueProviderData,
}

impl NewOAuthPendingFlow {
    pub fn try_new(
        provider_kind: ProviderKind,
        flow: OAuthPendingBinding,
        owner: OAuthPendingBinding,
        ttl: Duration,
        payload: OpaqueProviderData,
    ) -> Result<Self, ProviderStoreError> {
        if ttl.is_zero() || ttl > MAX_PENDING_FLOW_TTL {
            return Err(ProviderStoreError::new(
                ProviderStoreErrorKind::InvalidData,
                "validate OAuth pending TTL",
            ));
        }
        Ok(Self {
            provider_kind,
            flow,
            owner,
            ttl,
            payload,
        })
    }

    #[must_use]
    pub const fn provider_kind(&self) -> &ProviderKind {
        &self.provider_kind
    }

    #[must_use]
    pub const fn flow(&self) -> &OAuthPendingBinding {
        &self.flow
    }

    #[must_use]
    pub const fn owner(&self) -> &OAuthPendingBinding {
        &self.owner
    }

    #[must_use]
    pub const fn ttl(&self) -> Duration {
        self.ttl
    }

    #[must_use]
    pub const fn payload(&self) -> &OpaqueProviderData {
        &self.payload
    }
}

impl fmt::Debug for NewOAuthPendingFlow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NewOAuthPendingFlow")
            .field("provider_kind", &self.provider_kind)
            .field("flow", &self.flow)
            .field("owner", &self.owner)
            .field("ttl", &self.ttl)
            .field("payload", &"[PROVIDER-OWNED]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthPendingPutOutcome {
    Stored,
    AlreadyExists,
}

/// OAuth 回调处理取得临时 flow 的独占权结果。
///
/// 与一次性消费不同，Provider 在上游换取令牌失败时可以释放 claim，让同一 flow
/// 使用新的回调地址重试；只有完整校验成功后才会消费 flow。
#[derive(Clone, PartialEq)]
pub enum OAuthPendingClaimOutcome {
    Claimed(OpaqueProviderData),
    NotFound,
    OwnerMismatch,
    InProgress,
}

impl fmt::Debug for OAuthPendingClaimOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Claimed(_) => formatter.write_str("Claimed([PROVIDER-OWNED])"),
            Self::NotFound => formatter.write_str("NotFound"),
            Self::OwnerMismatch => formatter.write_str("OwnerMismatch"),
            Self::InProgress => formatter.write_str("InProgress"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthPendingReleaseOutcome {
    Released,
    NotFound,
    OwnerMismatch,
    ClaimMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthPendingConsumeOutcome {
    Consumed,
    NotFound,
    OwnerMismatch,
    ClaimMismatch,
}

pub trait OAuthPendingFlowPort: Send + Sync {
    fn put_if_absent(
        &self,
        flow: NewOAuthPendingFlow,
    ) -> BoxFuture<'_, Result<OAuthPendingPutOutcome, ProviderStoreError>>;

    fn claim_if_owner<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        flow: &'a OAuthPendingBinding,
        owner: &'a OAuthPendingBinding,
        claim: &'a OAuthPendingBinding,
        claim_ttl: Duration,
    ) -> BoxFuture<'a, Result<OAuthPendingClaimOutcome, ProviderStoreError>>;

    fn release_claim<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        flow: &'a OAuthPendingBinding,
        owner: &'a OAuthPendingBinding,
        claim: &'a OAuthPendingBinding,
    ) -> BoxFuture<'a, Result<OAuthPendingReleaseOutcome, ProviderStoreError>>;

    fn consume_claim<'a>(
        &'a self,
        provider_kind: &'a ProviderKind,
        flow: &'a OAuthPendingBinding,
        owner: &'a OAuthPendingBinding,
        claim: &'a OAuthPendingBinding,
    ) -> BoxFuture<'a, Result<OAuthPendingConsumeOutcome, ProviderStoreError>>;
}

/// Provider 只能按能力取用端口，无法取得 Redis client 或 repository 集合。
#[derive(Clone)]
pub struct ProviderStorePorts {
    accounts: Arc<dyn ProviderAccountStore>,
    leases: Arc<dyn ProviderLeasePort>,
    session_affinity: Arc<dyn ProviderSessionAffinityPort>,
    session_exclusions: Arc<dyn ProviderSessionExclusionPort>,
    account_feedback: Arc<AccountFeedbackStats>,
    catalog_cache: Arc<dyn ProviderCatalogCachePort>,
    artifact_profiles: Arc<dyn ProviderArtifactProfileCachePort>,
    credential_state: Arc<dyn ProviderCredentialStatePort>,
    cooldowns: Arc<dyn ProviderCooldownPort>,
    runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
    oauth_pending: Arc<dyn OAuthPendingFlowPort>,
    turn_states: Arc<dyn ProviderTurnStatePort>,
    egress: Option<Arc<dyn egress::ProviderEgressStorePort>>,
    session_proxy_pool: Option<Arc<dyn session_proxy::SessionProxyPool>>,
}

impl ProviderStorePorts {
    #[must_use]
    // 每个参数代表独立能力端口；合并为单一配置对象会隐藏 Provider 能力边界。
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        accounts: Arc<dyn ProviderAccountStore>,
        leases: Arc<dyn ProviderLeasePort>,
        session_affinity: Arc<dyn ProviderSessionAffinityPort>,
        session_exclusions: Arc<dyn ProviderSessionExclusionPort>,
        catalog_cache: Arc<dyn ProviderCatalogCachePort>,
        artifact_profiles: Arc<dyn ProviderArtifactProfileCachePort>,
        credential_state: Arc<dyn ProviderCredentialStatePort>,
        cooldowns: Arc<dyn ProviderCooldownPort>,
        runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
        oauth_pending: Arc<dyn OAuthPendingFlowPort>,
    ) -> Self {
        Self {
            accounts,
            leases,
            session_affinity,
            session_exclusions,
            account_feedback: Arc::new(AccountFeedbackStats::default()),
            catalog_cache,
            artifact_profiles,
            credential_state,
            cooldowns,
            runtime_policy,
            oauth_pending,
            turn_states: Arc::new(NoopProviderTurnStatePort),
            egress: None,
            session_proxy_pool: None,
        }
    }

    #[must_use]
    pub fn accounts(&self) -> Arc<dyn ProviderAccountStore> {
        Arc::clone(&self.accounts)
    }

    #[must_use]
    pub fn with_session_proxy_pool(
        mut self,
        pool: Arc<dyn session_proxy::SessionProxyPool>,
    ) -> Self {
        self.session_proxy_pool = Some(pool);
        self
    }

    #[must_use]
    pub fn session_proxy_pool(&self) -> Option<Arc<dyn session_proxy::SessionProxyPool>> {
        self.session_proxy_pool.clone()
    }

    #[must_use]
    pub fn leases(&self) -> Arc<dyn ProviderLeasePort> {
        Arc::clone(&self.leases)
    }

    #[must_use]
    pub fn session_affinity(&self) -> Arc<dyn ProviderSessionAffinityPort> {
        Arc::clone(&self.session_affinity)
    }

    #[must_use]
    pub fn session_exclusions(&self) -> Arc<dyn ProviderSessionExclusionPort> {
        Arc::clone(&self.session_exclusions)
    }

    #[must_use]
    pub fn account_feedback(&self) -> Arc<AccountFeedbackStats> {
        Arc::clone(&self.account_feedback)
    }

    #[must_use]
    pub fn catalog_cache(&self) -> Arc<dyn ProviderCatalogCachePort> {
        Arc::clone(&self.catalog_cache)
    }

    #[must_use]
    pub fn artifact_profiles(&self) -> Arc<dyn ProviderArtifactProfileCachePort> {
        Arc::clone(&self.artifact_profiles)
    }

    #[must_use]
    pub fn credential_state(&self) -> Arc<dyn ProviderCredentialStatePort> {
        Arc::clone(&self.credential_state)
    }

    #[must_use]
    pub fn cooldowns(&self) -> Arc<dyn ProviderCooldownPort> {
        Arc::clone(&self.cooldowns)
    }

    #[must_use]
    pub fn runtime_policy(&self) -> Arc<dyn ProviderRuntimePolicyPort> {
        Arc::clone(&self.runtime_policy)
    }

    #[must_use]
    pub fn oauth_pending(&self) -> Arc<dyn OAuthPendingFlowPort> {
        Arc::clone(&self.oauth_pending)
    }

    #[must_use]
    pub fn with_turn_states(mut self, turn_states: Arc<dyn ProviderTurnStatePort>) -> Self {
        self.turn_states = turn_states;
        self
    }

    #[must_use]
    pub fn turn_states(&self) -> Arc<dyn ProviderTurnStatePort> {
        Arc::clone(&self.turn_states)
    }

    #[must_use]
    pub fn with_egress(mut self, egress: Arc<dyn egress::ProviderEgressStorePort>) -> Self {
        self.egress = Some(egress);
        self
    }

    #[must_use]
    pub fn egress(&self) -> Option<Arc<dyn egress::ProviderEgressStorePort>> {
        self.egress.clone()
    }
}

impl fmt::Debug for ProviderStorePorts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProviderStorePorts([CAPABILITIES])")
    }
}

mod session_affinity;
pub use session_affinity::{ProviderSessionAffinityState, session_migration_blocked};
