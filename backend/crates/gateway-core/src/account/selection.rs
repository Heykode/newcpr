//! 请求级账号资格投影、反馈统计与选择算法。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use crate::concurrency::{CapacityWait, ConcurrencyQueuePolicy, QueueRejection};
use crate::identity::ProviderKind;
use futures::FutureExt;
use std::borrow::Cow;
use std::cmp::Reverse;

use super::duty::ShiftUsage;
use super::{AccountStatus, ProviderAccount, ProviderAccountId};

/// `runtime_settings.rotation_strategy` 的稳定值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RotationStrategy {
    Smart,
    QuotaResetPriority,
    RoundRobin,
    Sticky,
}

impl RotationStrategy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::QuotaResetPriority => "quota_reset_priority",
            Self::RoundRobin => "round_robin",
            Self::Sticky => "sticky",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "smart" => Some(Self::Smart),
            "quota_reset_priority" => Some(Self::QuotaResetPriority),
            "round_robin" => Some(Self::RoundRobin),
            "sticky" => Some(Self::Sticky),
            _ => None,
        }
    }
}

/// 根会话与子线程共享账号绑定的冻结策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountAffinity {
    Preferred,
    #[default]
    Strict,
}

impl AccountAffinity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preferred => "preferred",
            Self::Strict => "strict",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "preferred" => Some(Self::Preferred),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

pub const DEFAULT_SESSION_AFFINITY_TTL_HOURS: u32 = 24;
pub const MAX_SESSION_AFFINITY_TTL_HOURS: u32 = 720;

#[must_use]
pub fn parse_session_affinity_ttl_hours(hours: u32) -> Option<Duration> {
    (1..=MAX_SESSION_AFFINITY_TTL_HOURS)
        .contains(&hours)
        .then(|| Duration::from_secs(u64::from(hours) * 3_600))
}

/// 从 `runtime_settings` 冻结到一次请求计划的账号调度策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountSelectionPolicy {
    queue_policy: ConcurrencyQueuePolicy,
    switch_account_on_queue_failure: bool,
    smart_scheduling: super::scheduling::SmartSchedulingConfig,
    quota_reset_window_weights: super::QuotaResetConfig,
    strategy: RotationStrategy,
    max_concurrent_per_account: NonZeroU32,
    max_rpm_per_account: u32,
    request_interval: Duration,
    openai_guardian_reserved_concurrency: u32,
    session_affinity_ttl: Duration,
    account_affinity: AccountAffinity,
    migrate_session_on_account_loss: bool,
}

impl AccountSelectionPolicy {
    #[must_use]
    pub const fn with_quota_reset_window_weights(
        mut self,
        weights: super::QuotaResetConfig,
    ) -> Self {
        self.quota_reset_window_weights = weights;
        self
    }

    #[must_use]
    pub const fn quota_reset_window_weights(self) -> super::QuotaResetConfig {
        self.quota_reset_window_weights
    }

    #[must_use]
    pub const fn new(
        strategy: RotationStrategy,
        max_concurrent_per_account: NonZeroU32,
        request_interval: Duration,
    ) -> Self {
        Self {
            queue_policy: ConcurrencyQueuePolicy {
                max_waiting: 0,
                timeout: Duration::from_secs(30),
            },
            migrate_session_on_account_loss: true,
            switch_account_on_queue_failure: false,
            smart_scheduling: super::scheduling::SmartSchedulingConfig::defaults(),
            quota_reset_window_weights: super::QuotaResetConfig::defaults(),
            strategy,
            max_concurrent_per_account,
            max_rpm_per_account: 0,
            request_interval,
            openai_guardian_reserved_concurrency: 0,
            session_affinity_ttl: Duration::from_secs(
                DEFAULT_SESSION_AFFINITY_TTL_HOURS as u64 * 3_600,
            ),
            account_affinity: AccountAffinity::Strict,
        }
    }

    #[must_use]
    pub const fn with_openai_guardian_reserved_concurrency(mut self, reserved: u32) -> Self {
        self.openai_guardian_reserved_concurrency = reserved;
        self
    }

    #[must_use]
    pub const fn openai_guardian_reserved_concurrency(self) -> u32 {
        self.openai_guardian_reserved_concurrency
    }

    #[must_use]
    pub const fn with_session_affinity_ttl(mut self, ttl: Duration) -> Self {
        self.session_affinity_ttl = ttl;
        self
    }

    #[must_use]
    pub const fn session_affinity_ttl(self) -> Duration {
        self.session_affinity_ttl
    }

    #[must_use]
    pub const fn with_account_affinity(mut self, mode: AccountAffinity) -> Self {
        self.account_affinity = mode;
        self
    }

    #[must_use]
    pub const fn with_migrate_session_on_account_loss(mut self, enabled: bool) -> Self {
        self.migrate_session_on_account_loss = enabled;
        self
    }

    #[must_use]
    pub const fn migrate_session_on_account_loss(self) -> bool {
        self.migrate_session_on_account_loss
    }

    #[must_use]
    pub const fn account_affinity(self) -> AccountAffinity {
        self.account_affinity
    }

    #[must_use]
    pub const fn with_switch_account_on_queue_failure(mut self, enabled: bool) -> Self {
        self.switch_account_on_queue_failure = enabled;
        self
    }

    /// 原队位由首次选号释放。仅对允许换号的请求调用，重选不排队，也不延长请求总期限
    pub async fn reselect_after_queue_rejection<
        T,
        E: From<QueueRejection>,
        F: Future<Output = Result<T, E>>,
    >(
        self,
        rejection: QueueRejection,
        remaining: Option<Duration>,
        select: impl FnOnce(ConcurrencyQueuePolicy) -> F,
        no_account_available: impl FnOnce(&E) -> bool,
    ) -> Result<T, E> {
        if !self.switch_account_on_queue_failure || remaining.is_some_and(|time| time.is_zero()) {
            return Err(rejection.into());
        }
        let queue = ConcurrencyQueuePolicy {
            max_waiting: 0,
            ..self.queue_policy
        };
        let selection = select(queue);
        let result = match remaining {
            Some(limit) => futures::select_biased! {
                () = futures_timer::Delay::new(limit).fuse() => return Err(rejection.into()),
                result = selection.fuse() => result,
            },
            None => selection.await,
        };
        match result {
            Err(error) if no_account_available(&error) => Err(rejection.into()),
            result => result,
        }
    }

    #[must_use]
    pub const fn with_queue(mut self, queue: ConcurrencyQueuePolicy) -> Self {
        self.queue_policy = queue;
        self
    }

    #[must_use]
    pub const fn queue_policy(self) -> ConcurrencyQueuePolicy {
        self.queue_policy
    }

    #[must_use]
    pub const fn strategy(self) -> RotationStrategy {
        self.strategy
    }

    pub const fn with_smart_scheduling(
        mut self,
        config: super::scheduling::SmartSchedulingConfig,
    ) -> Self {
        self.smart_scheduling = config;
        self
    }

    pub const fn smart_scheduling(self) -> super::scheduling::SmartSchedulingConfig {
        self.smart_scheduling
    }

    pub const fn preferred_account_overrides_weight(self) -> bool {
        !matches!(
            self.strategy,
            RotationStrategy::Smart | RotationStrategy::Sticky
        ) || !self.smart_scheduling.prefer_higher_weight()
    }

    #[must_use]
    pub const fn max_concurrent_per_account(self) -> NonZeroU32 {
        self.max_concurrent_per_account
    }

    #[must_use]
    pub const fn with_max_rpm_per_account(mut self, limit: u32) -> Self {
        self.max_rpm_per_account = limit;
        self
    }

    #[must_use]
    pub fn rpm_limit(&self, account: &ProviderAccount) -> u32 {
        account.rpm_limit().unwrap_or(self.max_rpm_per_account)
    }

    #[must_use]
    pub const fn request_interval(self) -> Duration {
        self.request_interval
    }

    #[must_use]
    pub const fn after_interval_admission(mut self) -> Self {
        self.request_interval = Duration::ZERO;
        self
    }
}

/// Store 提供并发事实，Provider 叠加自己解释的额度事实；全部信号均可重建。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRuntimeSignals {
    pub in_flight: u32,
    /// 同模型最近一分钟已确认发送的请求数，按秒滚动
    pub recent_requests: u64,
    pub last_started_at: Option<SystemTime>,
    pub quota_reset_at: Option<SystemTime>,
    pub shift_usage: Option<ShiftUsage>,
    pub quota_reset_windows: Option<Arc<[AccountQuotaResetWindow]>>,
    /// Provider 归一化的剩余额度基点：0 耗尽，10_000 全部可用。
    pub quota_remaining_rank: Option<u64>,
    pub rate_limited_until: Option<SystemTime>,
    pub failure_rate_basis_points: Option<u16>,
    pub first_output_latency_ms: Option<u64>,
}

const ACCOUNT_FEEDBACK_EWMA_ALPHA: f64 = 0.2;
const ACCOUNT_CAPACITY_FAILURE_EWMA_ALPHA: f64 = 0.4;
const ACCOUNT_FAILURE_RATE_HALF_LIFE: Duration = Duration::from_secs(15 * 60);
const EMPTY_FEEDBACK_SAMPLE: u64 = f64::NAN.to_bits();

/// 一次真实上游 attempt 对账号级 Smart 调度产生的中立反馈。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountAttemptFeedback {
    Succeeded { first_output_ms: Option<u64> },
    Failed { first_output_ms: Option<u64> },
    CapacityRejected { first_output_ms: Option<u64> },
}

#[derive(Debug)]
struct AccountFeedback {
    failure_rate: Mutex<DecayingAccountFailureRate>,
    first_output_ms: AtomicU64,
}

#[derive(Debug, Default)]
struct DecayingAccountFailureRate {
    value: f64,
    updated_at: Option<Instant>,
}

impl DecayingAccountFailureRate {
    fn value_at(&self, now: Instant) -> f64 {
        let Some(updated_at) = self.updated_at else {
            return self.value;
        };
        let elapsed = now.checked_duration_since(updated_at).unwrap_or_default();
        self.value
            * 0.5_f64.powf(elapsed.as_secs_f64() / ACCOUNT_FAILURE_RATE_HALF_LIFE.as_secs_f64())
    }

    fn report_at(&mut self, sample: f64, alpha: f64, now: Instant) {
        let now = self
            .updated_at
            .map_or(now, |updated_at| updated_at.max(now));
        let decayed = self.value_at(now);
        self.value = alpha * sample + (1.0 - alpha) * decayed;
        self.updated_at = Some(now);
    }
}

impl Default for AccountFeedback {
    fn default() -> Self {
        Self {
            // 新账号从健康基线开始，首个失败样本按 EWMA 平滑，而不是直接判死。
            failure_rate: Mutex::new(DecayingAccountFailureRate::default()),
            first_output_ms: AtomicU64::new(EMPTY_FEEDBACK_SAMPLE),
        }
    }
}

impl AccountFeedback {
    fn report_at(&self, feedback: AccountAttemptFeedback, now: Instant) {
        let (failure, alpha, first_output_ms) = match feedback {
            AccountAttemptFeedback::Succeeded { first_output_ms } => {
                (0.0, ACCOUNT_FEEDBACK_EWMA_ALPHA, first_output_ms)
            }
            AccountAttemptFeedback::Failed { first_output_ms } => {
                (1.0, ACCOUNT_FEEDBACK_EWMA_ALPHA, first_output_ms)
            }
            AccountAttemptFeedback::CapacityRejected { first_output_ms } => {
                (1.0, ACCOUNT_CAPACITY_FAILURE_EWMA_ALPHA, first_output_ms)
            }
        };
        self.failure_rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .report_at(failure, alpha, now);
        if let Some(first_output_ms) = first_output_ms.filter(|value| *value > 0) {
            update_feedback_ewma(&self.first_output_ms, first_output_ms as f64);
        }
    }

    fn scheduling_signals_at(&self, now: Instant) -> (Option<u16>, Option<u64>) {
        let failure_rate = self
            .failure_rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .value_at(now);
        let failure_rate = Some((failure_rate.clamp(0.0, 1.0) * 10_000.0).round() as u16);
        let first_output_ms = load_feedback_ewma(&self.first_output_ms)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value.round() as u64);
        (failure_rate, first_output_ms)
    }
}

/// 所有 Provider 共享、按 Provider 和账号隔离的进程内 Smart 健康反馈。
#[derive(Debug, Default)]
pub struct AccountFeedbackStats {
    accounts: RwLock<HashMap<ProviderKind, HashMap<ProviderAccountId, AccountFeedback>>>,
    requests: Mutex<super::recent_requests::RecentRequests>,
}

impl AccountFeedbackStats {
    /// 后台导出当前窗口，序列化与存储在释放锁后执行
    #[must_use]
    pub fn snapshot_recent_requests_at(
        &self,
        now: Instant,
        wall_now: SystemTime,
    ) -> super::RecentRequestSnapshot {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot(now, wall_now)
    }

    /// 仅在数据面启动前恢复窗口，按实际停机时长淘汰过期请求
    pub fn restore_recent_requests_at(
        &self,
        snapshot: super::RecentRequestSnapshot,
        now: Instant,
        wall_now: SystemTime,
    ) -> Result<(), super::InvalidRecentRequestSnapshot> {
        let restored = super::recent_requests::RecentRequests::restore(snapshot, now, wall_now)?;
        *self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = restored;
        Ok(())
    }

    /// 记录已确认发送的请求；同一 attempt 由 stream 边界保证只记录一次
    pub fn record_request_at(
        &self,
        provider: &ProviderKind,
        account: &ProviderAccountId,
        model: &str,
        started_at: Instant,
        now: Instant,
    ) {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(provider, account, model, started_at, now);
    }

    /// 读取指定模型的近期负载，未知模型不参与比较
    #[must_use]
    pub fn recent_requests(
        &self,
        provider: &ProviderKind,
        account: &ProviderAccountId,
        model: Option<&str>,
    ) -> u64 {
        self.recent_requests_at(provider, account, model, Instant::now())
    }

    /// 在指定单调时刻读取秒级滚动窗口
    #[doc(hidden)]
    #[must_use]
    pub fn recent_requests_at(
        &self,
        provider: &ProviderKind,
        account: &ProviderAccountId,
        model: Option<&str>,
        now: Instant,
    ) -> u64 {
        model.map_or(0, |model| {
            self.requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .count(provider, account, model, now)
        })
    }

    /// 读取账号当前的错误率与首个有效输出延迟 EWMA。
    #[must_use]
    pub fn scheduling_signals(
        &self,
        provider_kind: &ProviderKind,
        account_id: &ProviderAccountId,
    ) -> (Option<u16>, Option<u64>) {
        self.scheduling_signals_at(provider_kind, account_id, Instant::now())
    }

    /// 读取账号在指定单调时刻的错误率与首个有效输出延迟 EWMA。
    #[doc(hidden)]
    #[must_use]
    pub fn scheduling_signals_at(
        &self,
        provider_kind: &ProviderKind,
        account_id: &ProviderAccountId,
        now: Instant,
    ) -> (Option<u16>, Option<u64>) {
        self.accounts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider_kind)
            .and_then(|accounts| accounts.get(account_id))
            .map(|account| account.scheduling_signals_at(now))
            .unwrap_or_default()
    }

    /// 回灌一次已经真实发送的上游 attempt。
    pub fn report(
        &self,
        provider_kind: &ProviderKind,
        account_id: &ProviderAccountId,
        feedback: AccountAttemptFeedback,
    ) {
        self.report_at(provider_kind, account_id, feedback, Instant::now());
    }

    /// 回灌一次在指定单调时刻真实发送的上游 attempt。
    #[doc(hidden)]
    pub fn report_at(
        &self,
        provider_kind: &ProviderKind,
        account_id: &ProviderAccountId,
        feedback: AccountAttemptFeedback,
        observed_at: Instant,
    ) {
        if let Some(account) = self
            .accounts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider_kind)
            .and_then(|accounts| accounts.get(account_id))
        {
            account.report_at(feedback, observed_at);
            return;
        }
        self.accounts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(provider_kind.clone())
            .or_default()
            .entry(account_id.clone())
            .or_default()
            .report_at(feedback, observed_at);
    }
}

fn load_feedback_ewma(value: &AtomicU64) -> Option<f64> {
    let value = f64::from_bits(value.load(Ordering::Relaxed));
    (!value.is_nan()).then_some(value)
}

fn update_feedback_ewma(target: &AtomicU64, sample: f64) {
    let mut current = target.load(Ordering::Relaxed);
    loop {
        let previous = f64::from_bits(current);
        let next = if previous.is_nan() {
            sample
        } else {
            ACCOUNT_FEEDBACK_EWMA_ALPHA * sample + (1.0 - ACCOUNT_FEEDBACK_EWMA_ALPHA) * previous
        };
        match target.compare_exchange_weak(
            current,
            next.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

impl AccountRuntimeSignals {
    #[must_use]
    pub fn with_provider_quota(mut self, quota: Option<AccountQuotaSignals>) -> Self {
        if let Some(quota) = quota {
            self.quota_reset_at = quota.reset_at;
            self.shift_usage = quota.shift_usage();
            self.quota_reset_windows = quota.reset_windows;
            self.quota_remaining_rank = quota.remaining_rank;
        }
        self
    }

    #[must_use]
    pub const fn with_rate_limit(mut self, rate_limited_until: Option<SystemTime>) -> Self {
        self.rate_limited_until = rate_limited_until;
        self
    }

    #[must_use]
    pub const fn with_runtime_health(
        mut self,
        failure_rate_basis_points: Option<u16>,
        first_output_latency_ms: Option<u64>,
    ) -> Self {
        self.failure_rate_basis_points = failure_rate_basis_points;
        self.first_output_latency_ms = first_output_latency_ms;
        self
    }
}

/// Provider 确认为账号通用且属于受支持周期的重置观测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuotaResetWindow {
    pub remaining_rank: Option<u64>,
    pub period: super::QuotaResetPeriod,
    pub reset_at: SystemTime,
}

/// Provider 从私有 quota JSON 投影出的中立调度事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuotaSignals {
    shift_usage: Option<ShiftUsage>,
    reset_windows: Option<Arc<[AccountQuotaResetWindow]>>,
    reset_at: Option<SystemTime>,
    remaining_rank: Option<u64>,
}

impl AccountQuotaSignals {
    /// `remaining_rank` 使用剩余额度基点，范围为 0..=10_000。
    #[must_use]
    pub const fn new(reset_at: Option<SystemTime>, remaining_rank: Option<u64>) -> Self {
        Self {
            reset_at,
            remaining_rank,
            shift_usage: None,
            reset_windows: None,
        }
    }

    #[must_use]
    pub const fn shift_usage(&self) -> Option<ShiftUsage> {
        self.shift_usage
    }

    #[must_use]
    pub const fn with_shift_usage(mut self, usage: Option<ShiftUsage>) -> Self {
        self.shift_usage = usage;
        self
    }

    #[must_use]
    pub fn with_reset_windows(mut self, windows: Vec<AccountQuotaResetWindow>) -> Self {
        self.reset_windows = (!windows.is_empty()).then(|| windows.into());
        self
    }

    #[must_use]
    pub const fn reset_at(&self) -> Option<SystemTime> {
        self.reset_at
    }

    #[must_use]
    pub const fn remaining_rank(&self) -> Option<u64> {
        self.remaining_rank
    }
}

/// 账号持久事实与可重建运行信号的请求级组合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCandidate {
    /// 计划用卡时间只用于额度排序，不改变上游额度事实。
    pub planned_weekly_reset: Option<SystemTime>,
    pub account: ProviderAccount,
    pub signals: AccountRuntimeSignals,
}

impl AccountCandidate {
    fn planned_weekly_window(&self, now: SystemTime) -> Option<AccountQuotaResetWindow> {
        let planned = self.planned_weekly_reset.filter(|at| *at > now)?;
        let period = super::QuotaResetPeriod::Weekly;
        let weekly = self
            .signals
            .quota_reset_windows
            .as_deref()?
            .iter()
            .filter(|window| window.period == period && window.reset_at > planned)
            .min_by_key(|window| window.reset_at)?;
        Some(AccountQuotaResetWindow {
            period,
            reset_at: planned,
            remaining_rank: weekly.remaining_rank,
        })
    }

    fn next_reset(
        &self,
        config: super::QuotaResetConfig,
        now: SystemTime,
    ) -> Option<(SystemTime, Option<u64>)> {
        let all = !config.windows.enabled();
        let planned = self.planned_weekly_window(now);
        let window = self
            .signals
            .quota_reset_windows
            .as_deref()
            .unwrap_or_default()
            .iter()
            .chain(planned.as_ref())
            .filter(|window| window.reset_at > now && (all || config.includes(window.period)))
            .min_by_key(|window| window.reset_at);
        // 全零模式还包括未划分为 5 小时、周、月的额度窗口
        if all
            && let Some(at) = self.signals.quota_reset_at.filter(|at| *at > now)
            && window.is_none_or(|w| at < w.reset_at)
        {
            return Some((at, self.signals.quota_remaining_rank));
        }
        window.map(|w| (w.reset_at, w.remaining_rank))
    }
}

/// 一次账号选择看到的可调度并发槽快照
///
/// `used_slots` 包含刚刚获取成功的当前请求；快照只覆盖本次请求范围内、
/// 模型可用且未被显式排除的账号池。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountCapacitySnapshot {
    used_slots: u64,
    total_slots: u64,
}

impl AccountCapacitySnapshot {
    #[must_use]
    pub const fn used_slots(self) -> u64 {
        self.used_slots
    }

    #[must_use]
    pub const fn total_slots(self) -> u64 {
        self.total_slots
    }

    #[must_use]
    pub fn with_acquired_request(self) -> Self {
        Self {
            used_slots: self.used_slots.saturating_add(1).min(self.total_slots),
            total_slots: self.total_slots,
        }
    }
}

/// 一次账号选择使用的全局策略快照。
#[derive(Debug, Clone)]
pub struct AccountSelectionContext {
    /// Only populated for fallback queue admission, never immediate selection.
    pub waiting_counts: BTreeMap<ProviderAccountId, u32>,
    pub policy: AccountSelectionPolicy,
    pub now: SystemTime,
    pub excluded_accounts: BTreeSet<ProviderAccountId>,
    pub preferred_account: Option<ProviderAccountId>,
    /// 经会话绑定或原生续接验证的账号，缓存偏好不能作为旧会话凭据
    pub bound_session_account: Option<ProviderAccountId>,
    /// 优先账号可调度时，是否优先于其它账号的持久权重
    pub preferred_account_overrides_weight: bool,
    pub round_robin_cursor: u64,
    pub eligibility: AccountEligibilityPolicy,
    pub allow_codex_quota_overdraft: bool,
    pub account_scope: Option<std::sync::Arc<crate::account::scope::FrozenAccountScope>>,
    /// 本请求独立审批池的上限；0 使用普通账号池，不扣减普通名额。
    pub reserved_concurrency: u32,
}

impl AccountSelectionContext {
    fn off_shift_policy(
        &self,
        candidate: &AccountCandidate,
    ) -> Option<super::duty::OffShiftSession> {
        let directory = self.account_scope.as_ref()?.directory();
        let id = candidate.account.id();
        let schedules = &directory.schedules;
        if !schedules.is_active() {
            return None;
        }
        schedules
            .duty(
                id,
                directory.account(id)?,
                self.now,
                candidate.signals.shift_usage,
            )
            .filter(|duty| *duty != super::duty::ScheduleDuty::OnDuty)
            .map(|_| schedules.policy.off_shift_session)
    }

    pub fn allows_shift(&self, candidate: &AccountCandidate) -> bool {
        match self.off_shift_policy(candidate) {
            None => true,
            Some(super::duty::OffShiftSession::Keep) => {
                self.bound_session_account.as_ref() == Some(candidate.account.id())
            }
            Some(super::duty::OffShiftSession::Rebind) => false,
        }
    }

    /// 下班后选择沿用原账号时，已有绑定优先于一般亲和与权重，健康和并发仍由共用资格判断约束
    pub fn prefer_retained_shift_owner(&mut self, candidates: &[AccountCandidate]) {
        if self.eligibility.bypasses_local_eligibility() {
            return;
        }
        let Some(id) = &self.bound_session_account else {
            return;
        };
        if self
            .account_scope
            .as_ref()
            .is_none_or(|scope| !scope.directory().schedules.is_active())
        {
            return;
        }
        if let Some(candidate) = candidates.iter().find(|c| c.account.id() == id)
            && self.off_shift_policy(candidate) == Some(super::duty::OffShiftSession::Keep)
        {
            self.preferred_account = Some(id.clone());
            self.preferred_account_overrides_weight = true;
        }
    }

    /// 本请求在该账号上可使用的并发上限；资格判断、租约与策略投影必须共用这一口径
    #[must_use]
    pub fn concurrency_limit(&self, account: &ProviderAccount) -> NonZeroU32 {
        self.limit_for_pool(account.effective_concurrency(self.policy.max_concurrent_per_account()))
    }

    #[must_use]
    pub fn limit_for_pool(&self, ordinary_limit: NonZeroU32) -> NonZeroU32 {
        NonZeroU32::new(self.reserved_concurrency).unwrap_or(ordinary_limit)
    }
}

/// 选择账号时是否执行本地调度资格投影。
///
/// 管理端对指定账号执行诊断时，会直接向上游确认实际状态；该模式跳过
/// `enabled`、可用性、冷却和 token 到期等本地投影，仍保留租约、并发和
/// 请求间隔约束，且只能与固定账号约束组合使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountEligibilityPolicy {
    #[default]
    Enforce,
    BypassForDiagnostic,
    FreezeRecovery,
    /// Trusted fixed-account quality retests, never ordinary traffic or judges.
    BypassForQualityRetest,
    /// Provider must verify persistent quality ownership for the pinned account first.
    IgnoreQualityPause,
}

impl AccountEligibilityPolicy {
    #[must_use]
    pub const fn allows_account_state_mutation(self, enabled: bool) -> bool {
        match self {
            Self::FreezeRecovery => false,
            Self::BypassForDiagnostic => enabled,
            Self::Enforce | Self::BypassForQualityRetest | Self::IgnoreQualityPause => true,
        }
    }

    #[must_use]
    pub const fn bypasses_local_eligibility(self) -> bool {
        matches!(
            self,
            Self::BypassForDiagnostic | Self::BypassForQualityRetest | Self::FreezeRecovery
        )
    }
}

/// 候选账号未进入调度池的约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSchedulingBlocker {
    OutsideClientScope,
    LocalAvailability,
    Excluded,
    ConcurrencyLimit,
    RequestInterval,
    LowerWeight,
}

/// Live admission separates temporary saturation from non-capacity rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSchedulingAvailability {
    Ready,
    Busy,
    Blocked(AccountSchedulingBlocker),
}

/// 优先账号在本次选择中的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferredAccountSelection {
    NotRequested,
    Hit,
    Missing,
    Blocked(AccountSchedulingBlocker),
}

/// 一次完整账号选择；同时保留优先账号决策，供 Provider 记录调度遥测。
#[derive(Debug, Clone, Copy)]
pub struct AccountSelection<'a> {
    candidate: &'a AccountCandidate,
    preferred: PreferredAccountSelection,
}

impl<'a> AccountSelection<'a> {
    #[must_use]
    pub const fn candidate(self) -> &'a AccountCandidate {
        self.candidate
    }

    #[must_use]
    pub const fn preferred(self) -> PreferredAccountSelection {
        self.preferred
    }
}

/// 同一 target 内唯一的账号排序器。
#[derive(Debug, Default, Clone, Copy)]
pub struct AccountSelector;

/// Read-only limits from one consistent live publication; missing accounts fail closed.
pub trait AccountConcurrencyLimits {
    fn limit_for(&self, account_id: &str) -> Option<NonZeroU32>;
}

impl<T: AccountConcurrencyLimits + ?Sized> AccountConcurrencyLimits for Arc<T> {
    fn limit_for(&self, account_id: &str) -> Option<NonZeroU32> {
        self.as_ref().limit_for(account_id)
    }
}

impl AccountSelector {
    #[must_use]
    pub fn has_busy_candidate(
        &self,
        candidates: &[AccountCandidate],
        context: &AccountSelectionContext,
    ) -> bool {
        candidates.iter().any(|candidate| {
            self.non_capacity_blocker(candidate, context).is_none()
                && !request_interval_blocked(candidate, context)
                && candidate.signals.in_flight
                    >= context.concurrency_limit(&candidate.account).get()
        })
    }

    #[must_use]
    pub fn availability(
        &self,
        candidate: &AccountCandidate,
        context: &AccountSelectionContext,
        limits: &dyn AccountConcurrencyLimits,
    ) -> AccountSchedulingAvailability {
        if let Some(blocker) = self.non_capacity_blocker(candidate, context) {
            return AccountSchedulingAvailability::Blocked(blocker);
        }
        let Some(limit) = limits.limit_for(candidate.account.id().as_str()) else {
            return AccountSchedulingAvailability::Blocked(
                AccountSchedulingBlocker::LocalAvailability,
            );
        };
        if request_interval_blocked(candidate, context) {
            return AccountSchedulingAvailability::Blocked(
                AccountSchedulingBlocker::RequestInterval,
            );
        }
        if candidate.signals.in_flight >= context.limit_for_pool(limit).get() {
            AccountSchedulingAvailability::Busy
        } else {
            AccountSchedulingAvailability::Ready
        }
    }

    #[must_use]
    pub fn select_with_live_capacity<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
        limits: &dyn AccountConcurrencyLimits,
    ) -> Option<AccountSelection<'a>> {
        self.select_live(
            candidates,
            context,
            limits,
            AccountSchedulingAvailability::Ready,
        )
    }

    /// Wait for capacity or request spacing; Ready candidates must be tried first.
    #[must_use]
    pub fn select_for_capacity_wait<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
        limits: &dyn AccountConcurrencyLimits,
    ) -> Option<AccountSelection<'a>> {
        self.select_live(
            candidates,
            context,
            limits,
            AccountSchedulingAvailability::Busy,
        )
    }

    fn select_live<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
        limits: &dyn AccountConcurrencyLimits,
        expected: AccountSchedulingAvailability,
    ) -> Option<AccountSelection<'a>> {
        self.select_ranked(
            candidates,
            context,
            |candidate| match self.availability(candidate, context, limits) {
                available if available == expected => None,
                AccountSchedulingAvailability::Blocked(
                    AccountSchedulingBlocker::RequestInterval,
                ) if expected == AccountSchedulingAvailability::Busy => None,
                AccountSchedulingAvailability::Blocked(blocker) => Some(blocker),
                _ => Some(AccountSchedulingBlocker::ConcurrencyLimit),
            },
            |candidate| {
                // Missing limits are rejected by the admission classifier above.
                limits
                    .limit_for(candidate.account.id().as_str())
                    .map(|limit| context.limit_for_pool(limit))
                    .unwrap_or(NonZeroU32::MIN)
            },
        )
    }

    #[must_use]
    pub fn capacity_snapshot_with_live_limits(
        &self,
        candidates: &[AccountCandidate],
        context: &AccountSelectionContext,
        limits: &dyn AccountConcurrencyLimits,
    ) -> Option<AccountCapacitySnapshot> {
        let (used_slots, total_slots) = candidates
            .iter()
            .filter(|candidate| self.non_capacity_blocker(candidate, context).is_none())
            .filter_map(|candidate| {
                limits
                    .limit_for(candidate.account.id().as_str())
                    .map(|limit| {
                        (
                            u64::from(candidate.signals.in_flight),
                            u64::from(context.limit_for_pool(limit).get()),
                        )
                    })
            })
            .fold((0_u64, 0_u64), |(used, total), (in_flight, limit)| {
                (used.saturating_add(in_flight), total.saturating_add(limit))
            });
        (total_slots > 0).then_some(AccountCapacitySnapshot {
            used_slots: used_slots.min(total_slots),
            total_slots,
        })
    }

    /// 汇总与本次调度约束一致的并发容量，供请求级观测使用。
    #[must_use]
    pub fn capacity_snapshot(
        &self,
        candidates: &[AccountCandidate],
        context: &AccountSelectionContext,
    ) -> Option<AccountCapacitySnapshot> {
        let (used_slots, total_slots) = candidates
            .iter()
            .filter(|candidate| {
                !matches!(
                    self.scheduling_blocker(candidate, context),
                    Some(
                        AccountSchedulingBlocker::OutsideClientScope
                            | AccountSchedulingBlocker::LocalAvailability
                            | AccountSchedulingBlocker::Excluded
                    )
                )
            })
            .fold((0_u64, 0_u64), |(used, total), candidate| {
                let capacity = u64::from(context.concurrency_limit(&candidate.account).get());
                (
                    used.saturating_add(u64::from(candidate.signals.in_flight)),
                    total.saturating_add(capacity),
                )
            });
        (total_slots > 0).then_some(AccountCapacitySnapshot {
            used_slots: used_slots.min(total_slots),
            total_slots,
        })
    }

    /// 从可调度账号中确定一个候选；这里只消费 Provider 已解析的额度投影。
    #[must_use]
    pub fn select<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
    ) -> Option<AccountSelection<'a>> {
        self.select_ranked(
            candidates,
            context,
            |candidate| self.scheduling_blocker(candidate, context),
            |candidate| context.concurrency_limit(&candidate.account),
        )
    }

    fn select_ranked<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
        blocker: impl Fn(&AccountCandidate) -> Option<AccountSchedulingBlocker>,
        limit: impl Fn(&AccountCandidate) -> NonZeroU32 + Copy,
    ) -> Option<AccountSelection<'a>> {
        let preferred = if let Some(preferred) = context.preferred_account.as_ref() {
            match candidates
                .iter()
                .find(|candidate| candidate.account.id() == preferred)
            {
                Some(candidate) => match blocker(candidate) {
                    Some(blocker) => PreferredAccountSelection::Blocked(blocker),
                    None if !context.preferred_account_overrides_weight
                        && candidates.iter().any(|other| {
                            other.account.weight() > candidate.account.weight()
                                && blocker(other).is_none()
                        }) =>
                    {
                        PreferredAccountSelection::Blocked(AccountSchedulingBlocker::LowerWeight)
                    }
                    None => {
                        return Some(AccountSelection {
                            candidate,
                            preferred: PreferredAccountSelection::Hit,
                        });
                    }
                },
                None => PreferredAccountSelection::Missing,
            }
        } else {
            PreferredAccountSelection::NotRequested
        };
        let mut eligible = candidates
            .iter()
            .filter(|candidate| blocker(candidate).is_none())
            .collect::<Vec<_>>();
        let highest_weight = eligible
            .iter()
            .map(|candidate| candidate.account.weight())
            .max()?;
        eligible.retain(|candidate| candidate.account.weight() == highest_weight);

        let candidate = match context.policy.strategy() {
            RotationStrategy::QuotaResetPriority => {
                select_quota_candidate(&eligible, context, limit)?
            }
            RotationStrategy::RoundRobin => {
                eligible.sort_by_key(|candidate| candidate.account.id());
                let index = context.round_robin_cursor as usize % eligible.len();
                eligible.get(index).copied()?
            }
            RotationStrategy::Smart => select_smart_candidate(&eligible, limit, context)?,
            RotationStrategy::Sticky => {
                // 粘性账号已在 preferred 分支优先处理；新会话或粘性失效后，
                // 复用 Smart 评分，避免所有新会话都命中最近使用的同一个账号。
                select_smart_candidate(&eligible, limit, context)?
            }
        };
        Some(AccountSelection {
            candidate,
            preferred,
        })
    }

    #[must_use]
    pub fn can_wait_for(
        &self,
        candidate: &AccountCandidate,
        context: &AccountSelectionContext,
    ) -> bool {
        matches!(
            self.scheduling_blocker(candidate, context),
            None | Some(
                AccountSchedulingBlocker::ConcurrencyLimit
                    | AccountSchedulingBlocker::RequestInterval
            )
        )
    }

    /// 本地并发和请求间隔可等待；账号权限、失效、额度与上游冷却仍立即排除
    #[must_use]
    pub fn wait_candidates(
        &self,
        candidates: &[AccountCandidate],
        context: &AccountSelectionContext,
    ) -> Vec<ProviderAccountId> {
        let mut candidates = candidates
            .iter()
            .filter(|candidate| self.can_wait_for(candidate, context))
            .collect::<Vec<_>>();
        candidates.sort_by_key(|candidate| {
            (
                context.preferred_account.as_ref() != Some(candidate.account.id()),
                Reverse(candidate.account.weight()),
                candidate.account.id(),
            )
        });
        candidates
            .into_iter()
            .map(|candidate| candidate.account.id().clone())
            .collect()
    }

    /// 已有队位仍然合格时只复用该账号，不为一次重查重新排序整个候选池
    #[must_use]
    pub fn wait_targets<'a>(
        &self,
        candidates: &'a [AccountCandidate],
        context: &AccountSelectionContext,
        waiting: &CapacityWait<'_, ProviderAccountId>,
        required: Option<&ProviderAccountId>,
    ) -> Cow<'a, [ProviderAccountId]> {
        if let Some(target) = required.or_else(|| waiting.queued_key()) {
            if let Some(candidate) = candidates.iter().find(|c| c.account.id() == target)
                && self.can_wait_for(candidate, context)
            {
                return Cow::Borrowed(std::slice::from_ref(candidate.account.id()));
            }
            // 固定归属失效时不能将等待范围放宽到其他账号
            if required.is_some() {
                return Cow::Borrowed(&[]);
            }
        }
        Cow::Owned(self.wait_candidates(candidates, context))
    }

    /// Provider 先投影续写范围与资格，再将等待候选交给共用评分规则选择队列
    pub async fn wait_for_capacity(
        &self,
        waiting: &mut CapacityWait<'_, ProviderAccountId>,
        keys: &[ProviderAccountId],
        candidates: &[AccountCandidate],
        context: &AccountSelectionContext,
        lease_rechecks: &BTreeMap<ProviderAccountId, Instant>,
    ) -> Result<(), QueueRejection> {
        let config = context.policy.smart_scheduling();
        let queue_weight = config.weights()[5];
        let retry_after = |key: &ProviderAccountId| {
            // 原子准入比选号快照更新，只使用本轮排队账号自己的重试时间。
            if let Some(at) = lease_rechecks.get(key) {
                return Some(at.saturating_duration_since(Instant::now()));
            }
            candidates
                .iter()
                .find(|candidate| candidate.account.id() == key)
                .filter(|candidate| {
                    self.scheduling_blocker(candidate, context)
                        == Some(AccountSchedulingBlocker::RequestInterval)
                })
                .and_then(|candidate| candidate.signals.last_started_at)
                .and_then(|last| last.checked_add(context.policy.request_interval()))
                .map(|at| at.duration_since(SystemTime::now()).unwrap_or_default())
        };
        if keys.len() <= 1
            || context.policy.strategy() != RotationStrategy::Smart
            || queue_weight == 0.0
        {
            return waiting
                .wait_with_priority_and_retry_after(keys, |_, count| -(count as f64), retry_after)
                .await;
        }
        // 账号信号在队列锁外评分，锁内只读取实时队长并查表，避免扫描候选阻塞其他等待者
        let scores = candidates
            .iter()
            .map(|candidate| (candidate.account.id(), smart_score(candidate, context)))
            .collect::<HashMap<_, _>>();
        waiting
            .wait_with_priority_and_retry_after(
                keys,
                |key, count| scores[key] + queue_weight / (1.0 + count as f64),
                retry_after,
            )
            .await
    }

    pub(crate) fn scheduling_blocker(
        &self,
        candidate: &AccountCandidate,
        context: &AccountSelectionContext,
    ) -> Option<AccountSchedulingBlocker> {
        if let Some(blocker) = self.non_capacity_blocker(candidate, context) {
            return Some(blocker);
        }
        if candidate.signals.in_flight >= context.concurrency_limit(&candidate.account).get() {
            return Some(AccountSchedulingBlocker::ConcurrencyLimit);
        }
        if request_interval_blocked(candidate, context) {
            return Some(AccountSchedulingBlocker::RequestInterval);
        }
        None
    }

    fn non_capacity_blocker(
        &self,
        candidate: &AccountCandidate,
        context: &AccountSelectionContext,
    ) -> Option<AccountSchedulingBlocker> {
        if context
            .account_scope
            .as_ref()
            .is_some_and(|scope| !scope.allows(candidate.account.id()))
        {
            return Some(AccountSchedulingBlocker::OutsideClientScope);
        }
        if !context.eligibility.bypasses_local_eligibility() {
            let status = candidate
                .account
                .status_with_scheduling(
                    context.now,
                    candidate.signals.rate_limited_until,
                    candidate.account.enabled()
                        || context.eligibility == AccountEligibilityPolicy::IgnoreQualityPause,
                )
                .status;
            let overdraft_allowed = status == AccountStatus::QuotaExhausted
                && !candidate.account.quota_paused()
                && context.allow_codex_quota_overdraft
                && candidate.account.codex_quota_overdraft_passed()
                && candidate
                    .signals
                    .rate_limited_until
                    .is_none_or(|until| until <= context.now);
            if (status != AccountStatus::Normal && !overdraft_allowed)
                || !context.allows_shift(candidate)
            {
                return Some(AccountSchedulingBlocker::LocalAvailability);
            }
        }
        if context.excluded_accounts.contains(candidate.account.id()) {
            return Some(AccountSchedulingBlocker::Excluded);
        }
        None
    }
}

fn request_interval_blocked(
    candidate: &AccountCandidate,
    context: &AccountSelectionContext,
) -> bool {
    candidate
        .signals
        .last_started_at
        .is_some_and(|last_started| {
            !context
                .now
                .duration_since(last_started)
                .is_ok_and(|elapsed| elapsed >= context.policy.request_interval())
        })
}

// 首输出 10 秒时延迟得分减半；固定尺度不随其他候选账号变化。
const SMART_LATENCY_HALF_SCORE_MS: f64 = 10_000.0;
// 最近一分钟 10 次请求对应 0.5 的近期负载压力，固定尺度不代表上游 RPM 限额
const RECENT_REQUEST_HALF_LOAD: f64 = 10.0;

fn utilization_at_limit(candidate: &AccountCandidate, limit: NonZeroU32) -> f64 {
    f64::from(candidate.signals.in_flight) / f64::from(limit.get())
}

// 组内负载和剩余额度沿用 1:0.8 的默认比例，不受智能调度自定义系数影响
const GROUP_QUOTA_WEIGHT: f64 = 0.8;
// 组内得分在 -1 到 1.8 之间，容纳并发、近期负载和额度计算累积的浮点舍入误差
const GROUP_SCORE_EPSILON: f64 = 4.0 * f64::EPSILON;

fn select_quota_candidate<'a>(
    candidates: &[&'a AccountCandidate],
    context: &AccountSelectionContext,
    limit: impl Fn(&AccountCandidate) -> NonZeroU32,
) -> Option<&'a AccountCandidate> {
    let config = context.policy.quota_reset_window_weights();
    let now = context.now;
    let tie = |left: &AccountCandidate, right: &AccountCandidate| {
        utilization_at_limit(left, limit(left))
            .total_cmp(&utilization_at_limit(right, limit(right)))
            .then_with(|| {
                left.signals
                    .last_started_at
                    .cmp(&right.signals.last_started_at)
            })
            .then_with(|| left.account.id().cmp(right.account.id()))
    };
    if let Some(tolerance) = config.tolerance() {
        // 固定最早时刻，避免相邻账号逐个扩大分流范围
        let timed = candidates.iter().copied().filter_map(|candidate| {
            let (at, remaining) = candidate.next_reset(config, now)?;
            Some((candidate, at, remaining))
        });
        if let Some(first) = timed.clone().map(|(_, at, _)| at).min() {
            let scored = timed
                .filter(|(_, at, _)| at.duration_since(first).is_ok_and(|gap| gap <= tolerance))
                .map(|(candidate, at, remaining)| {
                    let score = load_score(candidate, limit(candidate))
                        + GROUP_QUOTA_WEIGHT * quota_score(remaining);
                    (candidate, at, score)
                });
            // 统一与最高分比较，避免两两近似相等导致结果依赖候选顺序
            let best = scored
                .clone()
                .map(|(_, _, score)| score)
                .max_by(f64::total_cmp)?;
            return scored
                .filter(|(_, _, score)| best - score <= GROUP_SCORE_EPSILON)
                .min_by(|(left, a, _), (right, b, _)| a.cmp(b).then_with(|| tie(left, right)))
                .map(|(candidate, _, _)| candidate);
        }
        return candidates
            .iter()
            .copied()
            .min_by(|left, right| tie(left, right));
    }

    let windows = config.windows;
    candidates.iter().copied().min_by(|left, right| {
        if windows.enabled() {
            let score = |candidate: &AccountCandidate| {
                windows.score(
                    &candidate.signals,
                    now,
                    candidate.planned_weekly_window(now),
                )
            };
            score(right).total_cmp(&score(left))
        } else {
            let earliest = |candidate: &AccountCandidate| {
                let reset_at = candidate.next_reset(config, now).map(|(at, _)| at);
                (reset_at.is_none(), reset_at)
            };
            earliest(left).cmp(&earliest(right))
        }
        .then_with(|| tie(left, right))
    })
}

fn select_smart_candidate<'a>(
    candidates: &[&'a AccountCandidate],
    limit: impl Fn(&AccountCandidate) -> NonZeroU32,
    context: &AccountSelectionContext,
) -> Option<&'a AccountCandidate> {
    let mut ranked = candidates
        .iter()
        .map(|candidate| {
            (
                *candidate,
                configured_smart_score(
                    candidate,
                    limit(candidate),
                    context.now,
                    context.policy.smart_scheduling(),
                    context
                        .waiting_counts
                        .get(candidate.account.id())
                        .copied()
                        .unwrap_or_default(),
                ),
            )
        })
        .collect::<Vec<_>>();
    let best_score = ranked
        .iter()
        .map(|(_, score)| *score)
        .max_by(f64::total_cmp)?;
    ranked.retain(|(_, score)| {
        best_score - score <= context.policy.smart_scheduling().score_tolerance()
    });
    // 轮换顺序保持稳定，避免分数轻微交错与 cursor 同步后仍反复命中同一账号。
    ranked.sort_unstable_by(|(left, _), (right, _)| left.account.id().cmp(right.account.id()));
    let index = (context.round_robin_cursor % ranked.len() as u64) as usize;
    Some(ranked[index].0)
}

pub(crate) fn smart_score(candidate: &AccountCandidate, context: &AccountSelectionContext) -> f64 {
    configured_smart_score(
        candidate,
        context.concurrency_limit(&candidate.account),
        context.now,
        context.policy.smart_scheduling(),
        context
            .waiting_counts
            .get(candidate.account.id())
            .copied()
            .unwrap_or_default(),
    )
}

fn load_score(candidate: &AccountCandidate, limit: NonZeroU32) -> f64 {
    // 两类压力独立扣分，近期热度不能稀释当前并发占用的代价
    let recent_requests = candidate.signals.recent_requests as f64;
    let recent_load = recent_requests / (RECENT_REQUEST_HALF_LOAD + recent_requests);
    1.0 - utilization_at_limit(candidate, limit).clamp(0.0, 1.0) - recent_load
}

fn quota_score(remaining: Option<u64>) -> f64 {
    remaining.map_or(0.5, |quota| quota.min(10_000) as f64 / 10_000.0)
}

fn configured_smart_score(
    candidate: &AccountCandidate,
    limit: NonZeroU32,
    now: SystemTime,
    config: super::scheduling::SmartSchedulingConfig,
    waiting_count: u32,
) -> f64 {
    let load = load_score(candidate, limit);
    let quota = quota_score(candidate.signals.quota_remaining_rank);
    let failure = 1.0
        - f64::from(
            candidate
                .signals
                .failure_rate_basis_points
                .unwrap_or_default()
                .min(10_000),
        ) / 10_000.0;
    let latency = candidate
        .signals
        .first_output_latency_ms
        .filter(|latency| *latency > 0)
        .map_or(1.0, |latency| {
            SMART_LATENCY_HALF_SCORE_MS / (SMART_LATENCY_HALF_SCORE_MS + latency as f64)
        });

    let [
        load_weight,
        quota_weight,
        health_weight,
        latency_weight,
        reset_weight,
        queue_weight,
    ] = config.weights();
    load_weight * load
        + quota_weight * quota
        + health_weight * failure
        + latency_weight * latency
        + reset_weight * config.reset_score(&candidate.signals, now)
        + queue_weight / (1.0 + f64::from(waiting_count))
}
