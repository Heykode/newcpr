//! Codex quota 服务编排：权威额度事实、展示投影、主动/被动同步与 429 冷却。
//!
//! - [`document`]：上游 `/usage` 输入到多桶 map 的单向规范化。
//! - [`snapshot`]：快照/窗口解析、聚合、O(1) 滚动与调度信号。
//! - [`evidence`]：额度接口错误到凭据/额度事实的分类。
//! - [`recovery`]：各额度窗口独立的恢复基准与访问结论。

mod bucket_warmup;
mod document;
pub(crate) mod evidence;
mod recovery;
use recovery::QuotaResetHint;
mod reset_locks;
pub(crate) mod snapshot;

pub use snapshot::{
    CodexAccountQuotaSnapshot, CodexQuotaFact, CodexQuotaWindow, CodexQuotaWindowKind,
    CodexQuotaWindowRole, parse_codex_quota_usage,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt as _;
use gateway_core::account::{
    AccountErrorReason, AccountQuotaSignals, CredentialRevision, CredentialState,
    OpaqueProviderData, ProviderAccount, ProviderAccountId, ProviderAccountStore,
    QuotaAccessChange, QuotaAccessState, QuotaEvidence, QuotaMergeBase, QuotaObservation,
    QuotaObservationTouch, QuotaState, QuotaWriteOutcome,
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::provider_ports::session_proxy::{RequestProxySource, SessionProxyPool};
use gateway_core::provider_ports::{
    ProviderCooldown, ProviderCooldownPort, ProviderLeaseAcquisition, ProviderLeaseGuard,
    ProviderLeasePort, ProviderLeaseRequest, ProviderRefreshLeaseRequest,
    ProviderRuntimePolicyPort,
};
use gateway_core::runtime::RequestTuningHandle;
use gateway_protocol::openai::events::{ParsedRateLimits, RateLimitDetails, RateLimitWindow};
use gateway_protocol::openai::sse::{SseEvent, SseEventDecoder};
use reqwest::Client;
use secrecy::ExposeSecret;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::transport::egress::CodexEgressRuntime;
use crate::transport::profile::CodexWireProfileState;
use crate::transport::protocol::responses::CodexResponsesRequest;
use crate::transport::{
    CodexBackendClient, CodexBackendStreamingResponse, CodexClientError, CodexRateLimitObservation,
    CodexRateLimitResetCredits, CodexRateLimitResetCreditsConsumeResult,
};

use super::account_request::AccountRequestIdentity;
use super::repository::{CodexCredentialRepository, CredentialRepositoryError};
use document::{
    DEFAULT_CODEX_LIMIT_ID, RATE_LIMITS_BY_LIMIT_ID, RateLimitSnapshotsByLimitId,
    canonicalize_rate_limit_document,
};
use evidence::{QuotaEndpointFailure, classify_quota_endpoint_failure, upstream_error_code};
use recovery::{RECOVERY_FIELD, reconcile_refresh};
use snapshot::{
    parse_account_quota_snapshot, quota_projection_ttl, quota_snapshot_from_observation,
    scheduling_signals_from_snapshot,
};

const QUOTA_MERGE_ATTEMPTS: usize = 3;
const WEEKLY_PROGRESS_FIELD: &str = "_cpr_weekly_progress";
const BUCKET_USAGE_FIELD: &str = "_cpr_bucket_last_used_at";
const LIMIT_EVIDENCE_FIELD: &str = "_cpr_quota_limit_evidence";
pub(crate) const QUOTA_SCHEDULING_TTL: Duration = Duration::from_secs(10 * 60);
const QUOTA_HYDRATION_FAILURE_TTL: Duration = Duration::from_secs(5);
const PERIODIC_QUOTA_REFRESH_RETRY_INTERVAL: Duration = Duration::from_secs(30 * 60);
const QUOTA_RESET_FAST_REFRESH_WINDOW: Duration = Duration::from_secs(5 * 60);
const QUOTA_RESET_FAST_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const QUOTA_RESET_REFRESH_RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
const EXHAUSTED_QUOTA_RESET_GRACE: Duration = Duration::from_secs(10);
const QUOTA_RESET_GRACE: Duration = Duration::from_secs(2 * 60);
/// 首次 OAuth 异步观察失败时，由既有 quota worker 兜底重试的单轮上限。
const INITIAL_QUOTA_SYNC_BATCH: usize = 100;
const INITIAL_QUOTA_SYNC_MAX_START_DELAY: Duration = Duration::from_secs(10 * 60);
// 5xx 上游拒绝的短退避重试预算；每次在 1s 到 3s 内随机退避。
const QUOTA_FETCH_5XX_MAX_RETRIES: u32 = 2;
const QUOTA_FETCH_5XX_BASE_DELAY: Duration = Duration::from_secs(1);
const QUOTA_FETCH_5XX_MAX_DELAY: Duration = Duration::from_secs(3);
const WARMUP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const WARMUP_STREAM_MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexWarmupSummary {
    pub warmed_up: u64,
    pub skipped_active: u64,
    pub skipped_exhausted: u64,
    pub failed: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WarmupTerminal {
    Missing,
    Completed,
    Failed,
}

fn observe_warmup_events(events: Vec<SseEvent>, terminal: &mut WarmupTerminal) {
    for event in events {
        let parsed = serde_json::from_str::<Value>(&event.data).ok();
        let kind = parsed
            .as_ref()
            .and_then(|data| data.get("type"))
            .and_then(Value::as_str)
            .or(event.event.as_deref());
        match kind {
            Some("response.completed") => {
                if *terminal != WarmupTerminal::Failed {
                    *terminal = if parsed
                        .as_ref()
                        .and_then(|data| data.pointer("/response/status"))
                        .and_then(Value::as_str)
                        .is_none_or(|status| status == "completed")
                    {
                        WarmupTerminal::Completed
                    } else {
                        WarmupTerminal::Failed
                    };
                }
            }
            Some("response.failed" | "response.incomplete" | "error") => {
                *terminal = WarmupTerminal::Failed;
            }
            _ => {}
        }
    }
}

async fn consume_warmup_sse(
    response: &mut CodexBackendStreamingResponse,
    client: &CodexBackendClient,
) -> Result<(), &'static str> {
    let mut decoder = SseEventDecoder::default();
    let mut terminal = WarmupTerminal::Missing;
    let mut received_bytes = 0_usize;
    while let Some(chunk) = response.body.next().await {
        let chunk = chunk.map_err(|error| {
            client.report_session_proxy_stream_error(&error);
            "stream_read_failed"
        })?;
        received_bytes = received_bytes.saturating_add(chunk.len());
        if received_bytes > WARMUP_STREAM_MAX_BYTES {
            return Err("stream_size_limit_exceeded");
        }
        let events = decoder.push(&chunk).map_err(|_| "invalid_sse")?;
        observe_warmup_events(events, &mut terminal);
        if terminal == WarmupTerminal::Completed
            && let Some(final_chunk) = &response.final_chunk
        {
            final_chunk.finish(&mut response.body);
        }
        if terminal != WarmupTerminal::Missing {
            break;
        }
    }
    if terminal == WarmupTerminal::Missing {
        let events = decoder.finish().map_err(|_| "invalid_sse")?;
        observe_warmup_events(events, &mut terminal);
    }
    match terminal {
        WarmupTerminal::Completed => {
            client.report_session_proxy_completed();
            Ok(())
        }
        WarmupTerminal::Missing => Err("completion_event_missing"),
        WarmupTerminal::Failed => Err("response_failed"),
    }
}

/// OpenAI Provider 主动额度刷新的调度策略。
///
/// 正常账号主要依赖被动同步，窗口到期与已开启的长周期桶预热会触发主动复核。
/// 该策略保留模型目录的周期刷新频率；额度到期检查使用独立的短周期，
/// 避免到达 reset 后还要等待完整的目录刷新周期。
#[derive(Debug, Clone, Copy)]
pub struct CodexQuotaRefreshPolicy {
    interval: Duration,
}

impl CodexQuotaRefreshPolicy {
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self { interval }
    }

    #[must_use]
    pub const fn interval(self) -> Duration {
        self.interval
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodexQuotaSyncSummary {
    pub revoked: usize,
    pub updated: u64,
    pub exhausted: u64,
    pub banned: u64,
    pub transient: u64,
    pub stale: u64,
}

impl CodexQuotaSyncSummary {
    #[must_use]
    pub const fn has_operational_failures(self) -> bool {
        self.transient > 0
    }
}

#[derive(Debug, Error)]
pub enum CodexCredentialQuotaError {
    #[error("Codex warmup client profile is unavailable")]
    Profile(#[source] gateway_core::error::ErrorSource),
    #[error("Codex quota response is invalid")]
    InvalidCredentialData,
    #[error("Codex OAuth access token must be refreshed before querying quota")]
    CredentialRefreshRequired,
    #[error(transparent)]
    Repository(#[from] CredentialRepositoryError),
    #[error("provider account store is unavailable: {detail}")]
    Store { detail: String },
    #[error("Codex quota account was not found")]
    NotFound,
    #[error("Codex quota credential revision is stale")]
    RevisionConflict,
    #[error("Codex quota upstream query failed: {detail}")]
    Upstream {
        detail: String,
        /// 上游 HTTP 状态码；传输失败等无响应场景为 `None`。
        status: Option<u16>,
        /// 有界错误码，不直接拼入公开提示。
        code: Option<String>,
    },
}

/// 主动额度重置卡查询/消费失败。
#[derive(Error)]
pub enum CodexResetCreditsError {
    #[error("Codex reset-credit credential data is invalid")]
    InvalidCredentialData,
    #[error("Codex OAuth access token must be refreshed before using reset credits")]
    CredentialRefreshRequired { upstream_body: Option<String> },
    #[error("Codex reset-credit account was not found")]
    NotFound,
    #[error("provider account store is unavailable: {detail}")]
    Store { detail: String },
    #[error("Codex reset-credit upstream returned HTTP {status}")]
    Upstream {
        status: u16,
        body: String,
        retry_after_seconds: Option<u64>,
    },
    #[error("Codex reset-credit query transport is unavailable")]
    TransportUnavailable,
    #[error("Codex reset-credit consume result is unknown")]
    ConsumeResultUnknown,
}

impl std::fmt::Debug for CodexResetCreditsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCredentialData => formatter.write_str("InvalidCredentialData"),
            Self::CredentialRefreshRequired { .. } => {
                formatter.write_str("CredentialRefreshRequired { upstream_body: <redacted> }")
            }
            Self::NotFound => formatter.write_str("NotFound"),
            Self::Store { .. } => formatter.write_str("Store { detail: <redacted> }"),
            Self::Upstream {
                status,
                retry_after_seconds,
                ..
            } => formatter
                .debug_struct("Upstream")
                .field("status", status)
                .field("body", &"<redacted>")
                .field("retry_after_seconds", retry_after_seconds)
                .finish(),
            Self::TransportUnavailable => formatter.write_str("TransportUnavailable"),
            Self::ConsumeResultUnknown => formatter.write_str("ConsumeResultUnknown"),
        }
    }
}

impl From<gateway_core::error::StoreError> for CodexCredentialQuotaError {
    fn from(error: gateway_core::error::StoreError) -> Self {
        Self::Store {
            detail: error.to_string(),
        }
    }
}

fn upstream_error_status(error: &CodexClientError) -> Option<u16> {
    match error {
        CodexClientError::Upstream { status, .. } => Some(status.as_u16()),
        _ => None,
    }
}

pub struct CodexCredentialQuotaService {
    leases: Option<Arc<dyn ProviderLeasePort>>,
    egress_runtime: Option<Arc<CodexEgressRuntime>>,
    session_proxy_pool: Option<Arc<dyn SessionProxyPool>>,
    repository: CodexCredentialRepository,
    store: Arc<dyn ProviderAccountStore>,
    profile: CodexWireProfileState,
    http: Client,
    base_url: String,
    cooldowns: Arc<dyn ProviderCooldownPort>,
    runtime_policy: Option<Arc<dyn ProviderRuntimePolicyPort>>,
    timezone: gateway_core::time::DeploymentTimeZone,
    request_tuning: Option<RequestTuningHandle>,
    scheduling: CodexQuotaSchedulingProjection,
    reset_consume_locks: reset_locks::ResetCreditLocks,
    initial_sync_delays: Arc<dyn Fn() -> Duration + Send + Sync>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaRefreshAuthority {
    /// Active refresh, or a passive snapshot backed by successful inference.
    ObserveAccess,
    /// Snapshot-only access; passive failure observations also preserve the plan.
    PreserveAccess,
}

#[derive(Clone, Default)]
struct CodexQuotaSchedulingProjection {
    state: Arc<RwLock<CodexQuotaProjectionState>>,
    hydration: Arc<Mutex<()>>,
}

#[derive(Default)]
struct CodexQuotaProjectionState {
    next_version: u64,
    entries: BTreeMap<ProviderAccountId, CodexQuotaSchedulingEntry>,
    last_periodic_refresh_at: BTreeMap<ProviderAccountId, CodexQuotaRefreshAttempt>,
    initial_refresh_not_before: BTreeMap<ProviderAccountId, tokio::time::Instant>,
}

struct CodexQuotaRefreshAttempt {
    monotonic_at: Instant,
    wall_at: SystemTime,
}

#[derive(Debug, Clone)]
struct CodexQuotaSchedulingEntry {
    version: u64,
    revision: CredentialRevision,
    expires_at: Instant,
    signals: Option<AccountQuotaSignals>,
    reset_hint: Option<QuotaResetHint>,
}

#[derive(Clone)]
struct CodexQuotaHydrationTarget {
    account: ProviderAccount,
    expected_version: Option<u64>,
}

struct FetchedCodexQuota {
    account: ProviderAccount,
    value: Value,
}

enum CodexQuotaFetchError {
    InvalidCredential,
    Upstream {
        account: Box<ProviderAccount>,
        error: Box<CodexClientError>,
    },
}

impl CodexQuotaSchedulingProjection {
    fn invalidate(&self, account_ids: &[ProviderAccountId]) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for account_id in account_ids {
            state.entries.remove(account_id);
            state.last_periodic_refresh_at.remove(account_id);
            state.initial_refresh_not_before.remove(account_id);
        }
    }

    fn hydration_targets(&self, accounts: &[ProviderAccount]) -> Vec<CodexQuotaHydrationTarget> {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        accounts
            .iter()
            .filter_map(|account| {
                let current = state.entries.get(account.id());
                current
                    .is_none_or(|entry| {
                        entry.revision != account.revision() || now >= entry.expires_at
                    })
                    .then(|| CodexQuotaHydrationTarget {
                        account: account.clone(),
                        expected_version: current.map(|entry| entry.version),
                    })
            })
            .collect()
    }

    fn observe(&self, snapshot: &CodexAccountQuotaSnapshot) -> bool {
        self.observe_snapshot(snapshot, None)
    }

    fn mark_unknown_if_unchanged(&self, target: &CodexQuotaHydrationTarget, ttl: Duration) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .entries
            .get(target.account.id())
            .map(|entry| entry.version)
            != target.expected_version
        {
            return;
        }
        insert_projection_entry(
            &mut state,
            target.account.id().clone(),
            target.account.revision(),
            ttl,
            None,
            None,
        );
    }

    fn observe_snapshot(
        &self,
        snapshot: &CodexAccountQuotaSnapshot,
        target: Option<&CodexQuotaHydrationTarget>,
    ) -> bool {
        let Some(remaining_ttl) = quota_projection_ttl(snapshot) else {
            return false;
        };
        let signals = scheduling_signals_from_snapshot(snapshot);
        let reset_hint = QuotaResetHint::from_snapshot(snapshot);
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(target) = target
            && state
                .entries
                .get(target.account.id())
                .map(|entry| entry.version)
                != target.expected_version
        {
            return true;
        }
        insert_projection_entry(
            &mut state,
            snapshot.account_id().clone(),
            snapshot.credential_revision(),
            remaining_ttl,
            signals,
            reset_hint,
        );
        true
    }

    fn read_entry<T>(
        &self,
        account: &ProviderAccount,
        read: impl FnOnce(&CodexQuotaSchedulingEntry) -> Option<T>,
    ) -> Option<T> {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .entries
            .get(account.id())
            .filter(|entry| {
                entry.revision == account.revision() && Instant::now() < entry.expires_at
            })
            .and_then(read)
    }

    fn reserve_periodic_refreshes(
        &self,
        accounts: Vec<ProviderAccount>,
        observed_snapshots: &BTreeMap<ProviderAccountId, CodexAccountQuotaSnapshot>,
        now: SystemTime,
    ) -> Vec<ProviderAccount> {
        let candidates = accounts
            .into_iter()
            .filter_map(|account| {
                let snapshot = observed_snapshots.get(account.id());
                quota_refresh_candidate(account, snapshot, now)
            })
            .collect::<Vec<_>>();
        let candidate_ids = candidates
            .iter()
            .map(|(account, _)| account.id().clone())
            .collect::<BTreeSet<_>>();
        let refreshed_at = Instant::now();
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .last_periodic_refresh_at
            .retain(|account_id, _| candidate_ids.contains(account_id));

        // Nonzero expired windows share the exhausted-account retry budget.
        // A reset deadline requests new evidence; it does not restore quota.
        let mut reserved = Vec::new();
        for (account, reset_at) in candidates {
            if !periodic_quota_refresh_due(&state, &account, reset_at, now, refreshed_at) {
                continue;
            }
            state.last_periodic_refresh_at.insert(
                account.id().clone(),
                CodexQuotaRefreshAttempt {
                    monotonic_at: refreshed_at,
                    wall_at: now,
                },
            );
            reserved.push(account);
        }
        reserved
    }
}

enum WarmupDecision<'a> {
    Ready,
    Active(&'a CodexQuotaWindow),
    Exhausted(Option<&'a CodexQuotaWindow>),
}

pub(super) fn warmup_account_is_available(account: &ProviderAccount) -> bool {
    account.authentication_kind() == crate::credential::CODEX_AUTHENTICATION_KIND_OAUTH
        && account.enabled()
        && matches!(
            account.credential_state(),
            CredentialState::Unknown | CredentialState::Ready
        )
}

fn warmup_decision(
    snapshot: &CodexAccountQuotaSnapshot,
    now: chrono::DateTime<chrono::Utc>,
) -> WarmupDecision<'_> {
    if snapshot.quota().is_exhausted() {
        return WarmupDecision::Exhausted(None);
    }
    if let Some(window) = snapshot.windows().iter().find(|window| {
        window.is_account_wide()
            && window.kind() == CodexQuotaWindowKind::Weekly
            && window.limit_reached()
    }) {
        return WarmupDecision::Exhausted(Some(window));
    }

    // 0% 可能取整，也可能属于空闲窗口；倒计时差值不能证明活跃
    // 对缺少明确活跃证据的账号允许一次轻量预热
    if let Some(window) = snapshot.windows().iter().find(|window| {
        window.is_account_wide()
            && window.kind() == CodexQuotaWindowKind::ShortTerm
            && window.used_percent().is_some_and(|used| used > 0.0)
            && window
                .reset_at()
                .is_some_and(|reset| reset > now + chrono::Duration::minutes(30))
    }) {
        return WarmupDecision::Active(window);
    }
    WarmupDecision::Ready
}

fn quota_refresh_candidate(
    account: ProviderAccount,
    snapshot: Option<&CodexAccountQuotaSnapshot>,
    now: SystemTime,
) -> Option<(ProviderAccount, Option<SystemTime>)> {
    if !eligible_periodic_quota_refresh(&account, now) {
        return None;
    }
    if account.quota().is_exhausted() {
        let state = account.quota();
        let reset_at = state.reset_at().or_else(|| {
            let at = SystemTime::from(snapshot?.denied_window(state)?.reset_at()?);
            (at > state.observed_at()?).then_some(at)
        });
        return Some((account, reset_at));
    }
    let snapshot = snapshot?;
    if account.quota_paused() {
        let reset_at = snapshot
            .windows()
            .iter()
            .filter(|window| {
                window.is_account_wide()
                    && account
                        .quota_settings()
                        .reached(window.key(), window.used_percent())
            })
            .filter_map(CodexQuotaWindow::reset_at)
            .map(SystemTime::from)
            .min();
        return Some((account, reset_at));
    }
    snapshot
        .earliest_used_window_reset()
        .map(SystemTime::from)
        .filter(|reset| {
            reset
                .checked_add(QUOTA_RESET_GRACE)
                .is_some_and(|due_at| due_at <= now)
        })
        .map(|reset_at| (account, Some(reset_at)))
}

fn periodic_quota_refresh_due(
    state: &CodexQuotaProjectionState,
    account: &ProviderAccount,
    reset_at: Option<SystemTime>,
    now: SystemTime,
    monotonic_now: Instant,
) -> bool {
    let mut interval = PERIODIC_QUOTA_REFRESH_RETRY_INTERVAL;
    let grace = if account.quota().is_exhausted() {
        if let Some(since_reset) = reset_at.and_then(|reset| now.duration_since(reset).ok()) {
            if since_reset < EXHAUSTED_QUOTA_RESET_GRACE {
                return false;
            }
            interval = if since_reset < QUOTA_RESET_FAST_REFRESH_WINDOW {
                QUOTA_RESET_FAST_REFRESH_INTERVAL
            } else {
                QUOTA_RESET_REFRESH_RETRY_INTERVAL
            };
        }
        EXHAUSTED_QUOTA_RESET_GRACE
    } else {
        QUOTA_RESET_GRACE
    };
    let Some(last) = state.last_periodic_refresh_at.get(account.id()) else {
        return true;
    };
    monotonic_now.saturating_duration_since(last.monotonic_at) >= interval
        || reset_at
            .and_then(|reset| reset.checked_add(grace))
            .is_some_and(|due_at| last.wall_at < due_at && due_at <= now)
}

fn insert_projection_entry(
    state: &mut CodexQuotaProjectionState,
    account_id: ProviderAccountId,
    revision: CredentialRevision,
    ttl: Duration,
    signals: Option<AccountQuotaSignals>,
    reset_hint: Option<QuotaResetHint>,
) {
    state.next_version = state.next_version.saturating_add(1);
    state.entries.insert(
        account_id,
        CodexQuotaSchedulingEntry {
            version: state.next_version,
            revision,
            expires_at: Instant::now() + ttl,
            signals,
            reset_hint,
        },
    );
}

impl CodexCredentialQuotaService {
    pub fn new(
        repository: CodexCredentialRepository,
        profile: CodexWireProfileState,
        http: Client,
        base_url: String,
        cooldowns: Arc<dyn ProviderCooldownPort>,
    ) -> Self {
        Self {
            leases: None,
            egress_runtime: None,
            session_proxy_pool: None,
            store: Arc::clone(repository.store()),
            repository,
            profile,
            http,
            base_url,
            cooldowns,
            runtime_policy: None,
            timezone: Default::default(),
            request_tuning: None,
            scheduling: CodexQuotaSchedulingProjection::default(),
            reset_consume_locks: reset_locks::ResetCreditLocks::default(),
            initial_sync_delays: Arc::new(|| {
                crate::jitter::uniform_delay(
                    crate::jitter::random_u64(),
                    INITIAL_QUOTA_SYNC_MAX_START_DELAY,
                )
            }),
        }
    }

    #[must_use]
    pub fn with_leases(mut self, leases: Arc<dyn ProviderLeasePort>) -> Self {
        self.leases = Some(leases);
        self
    }

    async fn quota_guard(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<Box<dyn ProviderLeaseGuard>>, CodexCredentialQuotaError> {
        let Some(leases) = &self.leases else {
            return Ok(None);
        };
        let request = ProviderLeaseRequest::Refresh(ProviderRefreshLeaseRequest::quota(account));
        match leases.try_acquire(request).await.map_err(|error| {
            CodexCredentialQuotaError::Store {
                detail: error.to_string(),
            }
        })? {
            ProviderLeaseAcquisition::Acquired(guard) => Ok(Some(guard)),
            ProviderLeaseAcquisition::Busy { .. } => Err(CodexCredentialQuotaError::Store {
                detail: "quota refresh is already running".into(),
            }),
        }
    }

    #[must_use]
    pub fn with_egress_runtime(mut self, runtime: Arc<CodexEgressRuntime>) -> Self {
        self.egress_runtime = Some(runtime);
        self
    }

    #[must_use]
    pub fn with_session_proxy_pool(mut self, pool: Option<Arc<dyn SessionProxyPool>>) -> Self {
        self.session_proxy_pool = pool;
        self
    }

    #[must_use]
    pub fn with_timezone(mut self, timezone: gateway_core::time::DeploymentTimeZone) -> Self {
        self.timezone = timezone;
        self
    }

    #[must_use]
    pub fn with_request_tuning(mut self, request_tuning: RequestTuningHandle) -> Self {
        self.request_tuning = Some(request_tuning);
        self
    }

    #[must_use]
    pub fn with_runtime_policy(
        mut self,
        runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
    ) -> Self {
        self.runtime_policy = Some(runtime_policy);
        self
    }

    #[must_use]
    pub fn runtime_policy(&self) -> Option<Arc<dyn ProviderRuntimePolicyPort>> {
        self.runtime_policy.clone()
    }

    fn request_tuning(&self) -> gateway_core::routing::RequestTuning {
        self.request_tuning.as_ref().map_or_else(
            gateway_core::routing::RequestTuning::default,
            RequestTuningHandle::load,
        )
    }

    async fn global_profile_client(&self) -> Result<CodexBackendClient, CodexCredentialQuotaError> {
        let profile = match &self.runtime_policy {
            Some(policy) => self
                .profile
                .resolve_global_request_profile(policy.as_ref())
                .await
                .map_err(CodexCredentialQuotaError::Profile)?,
            None => self.profile.snapshot(),
        };
        let client = CodexBackendClient::new(
            self.http.clone(),
            self.base_url.clone(),
            CodexWireProfileState::new(profile),
        );
        let client = match &self.request_tuning {
            Some(request_tuning) => client.with_request_tuning(request_tuning.clone()),
            None => client,
        };
        Ok(match &self.egress_runtime {
            Some(runtime) => client.with_egress_runtime(Arc::clone(runtime)),
            None => client,
        })
    }

    fn warmup_client(
        &self,
        client: &CodexBackendClient,
        account: &ProviderAccount,
        request_id: &str,
    ) -> Result<CodexBackendClient, CodexCredentialQuotaError> {
        let unavailable = |reason: &str| CodexCredentialQuotaError::Upstream {
            detail: format!("warmup account exit is unavailable: account_proxy_{reason}"),
            status: Some(503),
            code: Some(format!("account_proxy_{reason}")),
        };
        let source = account.request_proxy_source();
        if source == RequestProxySource::Account {
            return client
                .for_account(account)
                .map_err(|_| unavailable("client_unavailable"));
        }
        let pool = self
            .session_proxy_pool
            .as_ref()
            .ok_or_else(|| unavailable("manager_unavailable"))?;
        // A background warmup has no downstream session. Its transient lease must
        // not replace or retain a user's existing session-to-exit binding.
        let scope =
            serde_json::json!(["account-warmup-v1", account.id().as_str(), request_id]).to_string();
        let lease = pool
            .acquire(
                source,
                gateway_core::account::ResponsesUpstream::Codex,
                &scope,
                true,
            )
            .map_err(|error| unavailable(&error.to_string()))?;
        client
            .for_session_proxy(account, lease)
            .map_err(|_| unavailable("client_unavailable"))
    }

    /// Execute the official account warmup request using the account's existing
    /// wire profile, egress route, and installation identity.
    pub async fn execute_warmup(
        &self,
        model: &str,
    ) -> Result<CodexWarmupSummary, CodexCredentialQuotaError> {
        let mut accounts = self.repository.list_for_provider(false).await?;
        accounts.retain(|account| warmup_account_is_available(account) && !account.quota_paused());
        let mut summary = CodexWarmupSummary::default();
        if accounts.is_empty() {
            return Ok(summary);
        }
        let account_ids = accounts
            .iter()
            .map(|account| account.id().clone())
            .collect::<Vec<_>>();
        let observed = self.store.get_quotas(&account_ids).await?;
        let observed_snapshots = observed
            .iter()
            .filter_map(|obs| {
                quota_snapshot_from_observation(obs)
                    .map(|snapshot| (obs.account_id.clone(), snapshot))
            })
            .collect::<BTreeMap<_, _>>();

        let client = self.global_profile_client().await?;

        for account in accounts {
            if account.quota().is_exhausted() {
                summary.skipped_exhausted += 1;
                tracing::info!(
                    account_id = %account.id(),
                    observed_at = ?account.quota().observed_at(),
                    reset_at = ?account.quota().reset_at(),
                    reason = "quota_exhausted",
                    "OpenAI account warmup skipped"
                );
                continue;
            }
            if let Some(snapshot) = observed_snapshots
                .get(account.id())
                .filter(|snapshot| snapshot.credential_revision() == account.revision())
            {
                let skipped = match warmup_decision(snapshot, chrono::Utc::now()) {
                    WarmupDecision::Ready => None,
                    WarmupDecision::Active(window) => {
                        summary.skipped_active += 1;
                        Some((Some(window), "active_short_window"))
                    }
                    WarmupDecision::Exhausted(window) => {
                        summary.skipped_exhausted += 1;
                        Some((window, "quota_exhausted"))
                    }
                };
                if let Some((window, reason)) = skipped {
                    tracing::info!(
                        account_id = %account.id(),
                        observed_at = ?chrono::DateTime::<chrono::Utc>::from(snapshot.observed_at()),
                        window = window.map(CodexQuotaWindow::key),
                        window_seconds = window.and_then(CodexQuotaWindow::window_seconds),
                        used_percent = window.and_then(CodexQuotaWindow::used_percent),
                        reset_at = ?window.and_then(CodexQuotaWindow::reset_at),
                        reason,
                        "OpenAI account warmup skipped"
                    );
                    continue;
                }
            }

            if self.warmup_one(&account, model, &client).await {
                summary.warmed_up += 1;
                self.record_scheduled_warmup_use(&account, chrono::Utc::now())
                    .await?;
            } else {
                summary.failed += 1;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }

        Ok(summary)
    }

    pub(super) async fn warmup_one(
        &self,
        account: &ProviderAccount,
        model: &str,
        client: &CodexBackendClient,
    ) -> bool {
        let mut summary = CodexWarmupSummary::default();
        let credential = match self.repository.load_runtime_credential(account).await {
            Ok(cred) => cred,
            Err(_) => {
                return false;
            }
        };
        let authorization = match credential.authentication.authorization_header() {
            Ok(auth) => auth,
            Err(_) => {
                return false;
            }
        };

        let mut body = Map::new();
        body.insert("model".to_owned(), Value::String(model.to_owned()));
        body.insert(
            "input".to_owned(),
            serde_json::json!([{
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "hello"}]
            }]),
        );
        body.insert("stream".to_owned(), Value::Bool(true));
        body.insert("store".to_owned(), Value::Bool(false));
        body.insert(
            "service_tier".to_owned(),
            Value::String("default".to_owned()),
        );
        // 目录里各模型的最低档都是 low，none 会收到上游 error 终态并让整次预热记为失败
        body.insert("reasoning".to_owned(), serde_json::json!({"effort": "low"}));
        body.insert("text".to_owned(), serde_json::json!({"verbosity": "low"}));
        body.insert(
            "client_metadata".to_owned(),
            serde_json::json!({"x-codex-installation-id": credential.installation_id}),
        );

        let mut upstream_request = CodexResponsesRequest::from_body(body);
        upstream_request.apply_response_exclusion_defaults();
        let request_id = format!("warmup_{}", Uuid::now_v7().simple());
        let client_for_account = match self.warmup_client(client, account, &request_id) {
            Ok(c) => c,
            Err(error) => {
                tracing::warn!(account_id = %account.id(), error = %error, "warmup client for account failed");
                return false;
            }
        };
        let client_for_account = client_for_account.with_fedramp_routing(
            credential
                .authentication
                .oauth()
                .is_some_and(super::CodexOAuthSecret::has_fedramp_routing_claim),
        );
        let context = crate::transport::CodexRequestContext::auxiliary(
            authorization.expose_secret(),
            account.upstream_account_id(),
            &request_id,
            Some(&credential.installation_id),
        );

        // HTTP 200 只确认响应头；必须消费 SSE 直到终态才能确认预热结果和额度事件
        let attempt = tokio::time::timeout(WARMUP_REQUEST_TIMEOUT, async {
            let mut response = client_for_account
                .create_response_stream_http_sse(&mut upstream_request, context)
                .await
                .map_err(|_| "request_rejected")?;
            let observed_at = response.rate_limit_observed_at;
            let terminal = consume_warmup_sse(&mut response, &client_for_account).await;
            let rate_limit_updates = match response.rate_limit_updates.as_ref() {
                Some(updates) => std::mem::take(&mut *updates.lock().await),
                None => Vec::new(),
            };
            Ok::<_, &'static str>((
                terminal,
                response.rate_limit_headers,
                rate_limit_updates,
                observed_at,
            ))
        })
        .await;
        match attempt {
            Ok(Ok((terminal, headers, rate_limit_updates, observed_at))) => {
                match terminal {
                    Ok(()) => {
                        // 被动额度同步会把成功请求的窗口事实标为可用，失败流不能复用该结论
                        if !headers.is_empty()
                            && let Err(error) = self
                                .synchronize_passive_headers(
                                    account,
                                    &headers,
                                    observed_at,
                                    QuotaRefreshAuthority::ObserveAccess,
                                )
                                .await
                        {
                            tracing::warn!(account_id = %account.id(), error = %error, "OpenAI warmup rate-limit header sync failed");
                        }
                        if !rate_limit_updates.is_empty()
                            && let Err(error) = self
                                .synchronize_passive_rate_limits(
                                    account,
                                    &rate_limit_updates,
                                    QuotaRefreshAuthority::ObserveAccess,
                                )
                                .await
                        {
                            tracing::warn!(account_id = %account.id(), error = %error, "OpenAI warmup rate-limit event sync failed");
                        }
                        summary.warmed_up += 1;
                        tracing::info!(
                            account_id = %account.id(),
                            model,
                            "OpenAI account warmed up successfully"
                        );
                    }
                    Err(reason) => {
                        summary.failed += 1;
                        tracing::warn!(
                            account_id = %account.id(),
                            reason,
                            "OpenAI account warmup stream failed"
                        );
                    }
                }
            }
            Ok(Err(reason)) => {
                summary.failed += 1;
                tracing::warn!(
                    account_id = %account.id(),
                    reason,
                    "OpenAI account warmup request rejected by upstream"
                );
            }
            Err(_) => {
                summary.failed += 1;
                tracing::warn!(
                    account_id = %account.id(),
                    "OpenAI account warmup request timed out"
                );
            }
        }
        summary.warmed_up == 1
    }

    /// 查询当前账号由 Codex Desktop 暴露的主动额度重置卡。
    pub async fn list_reset_credits(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<CodexRateLimitResetCredits, CodexResetCreditsError> {
        let account = self.reset_credit_account(account_id).await?;
        let client = self
            .global_profile_client()
            .await
            .map_err(|_| CodexResetCreditsError::TransportUnavailable)?;
        let prepared = self
            .repository
            .load_account_request_identity(account)
            .await
            .map_err(|_| CodexResetCreditsError::InvalidCredentialData)?;
        let request_id = format!("reset_credits_{}", Uuid::now_v7().simple());
        list_reset_credits_once(&client, &prepared, &request_id)
            .await
            .map_err(|error| map_reset_credit_client_error(error, false))
    }

    /// 消费一张主动额度重置卡。相同账号在本进程内串行，且不做传输重试。
    pub async fn consume_reset_credit(
        &self,
        account_id: &ProviderAccountId,
        credit_id: Option<&str>,
        redeem_request_id: Uuid,
    ) -> Result<CodexRateLimitResetCreditsConsumeResult, CodexResetCreditsError> {
        let entry = self.reset_consume_locks.entry(account_id);
        let _guard = entry.lock().await;
        let account = self.reset_credit_account(account_id).await?;
        let client = self
            .global_profile_client()
            .await
            .map_err(|_| CodexResetCreditsError::TransportUnavailable)?;
        let prepared = self
            .repository
            .load_account_request_identity(account)
            .await
            .map_err(|_| CodexResetCreditsError::InvalidCredentialData)?;
        let request_id = format!("reset_credit_consume_{}", Uuid::now_v7().simple());
        let started_at = chrono::Utc::now();
        let result = consume_reset_credit_once(
            &client,
            &prepared,
            &request_id,
            credit_id,
            redeem_request_id,
        )
        .await
        .map_err(|error| map_reset_credit_client_error(error, true))?;
        if matches!(result.code.as_str(), "reset" | "already_redeemed")
            && let Err(error) = self
                .register_weekly_reset(
                    &prepared.account,
                    started_at,
                    redeem_request_id,
                    result
                        .credit
                        .as_ref()
                        .map(|card| card.id.as_str())
                        .or(credit_id),
                )
                .await
        {
            tracing::warn!(
                account_id = %account_id,
                error = %error,
                "OpenAI quota bucket warmup after reset-credit consume failed"
            );
        }
        Ok(result)
    }

    async fn reset_credit_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<ProviderAccount, CodexResetCreditsError> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .map_err(|error| CodexResetCreditsError::Store {
                detail: error.to_string(),
            })?
            .filter(|account| account.provider().as_str() == "openai")
            .ok_or(CodexResetCreditsError::NotFound)?;
        if !access_token_is_current(&account, SystemTime::now()) {
            return Err(CodexResetCreditsError::CredentialRefreshRequired {
                upstream_body: None,
            });
        }
        Ok(account)
    }

    /// 真实推理错误只更新额度访问事实，不伪造 Provider JSON 或展示百分比。
    pub(crate) async fn record_confirmed_exhaustion(
        &self,
        account: &ProviderAccount,
        state: QuotaState,
    ) -> Result<(), CodexCredentialQuotaError> {
        let outcome = self
            .store
            .apply_quota_access(QuotaAccessChange {
                account_id: account.id().clone(),
                expected_revision: account.revision(),
                state,
            })
            .await?;
        if outcome == QuotaWriteOutcome::Conflict {
            return Err(CodexCredentialQuotaError::RevisionConflict);
        }
        Ok(())
    }

    /// 成功推理解除账号级 429 冷却；OAuth 额度由额度观测维护。
    pub(crate) async fn record_successful_inference(
        &self,
        account: &ProviderAccount,
        observed_at: SystemTime,
    ) -> Result<(), CodexCredentialQuotaError> {
        if account.authentication_kind() != crate::credential::CODEX_AUTHENTICATION_KIND_OAUTH
            && account.quota().is_exhausted()
        {
            let outcome = self
                .store
                .apply_quota_access(QuotaAccessChange {
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    state: QuotaState::allowed(observed_at),
                })
                .await?;
            if outcome == QuotaWriteOutcome::Conflict {
                return Err(CodexCredentialQuotaError::RevisionConflict);
            }
        }
        self.cooldowns
            .clear(account.id(), account.revision())
            .await
            .map_err(|error| CodexCredentialQuotaError::Store {
                detail: error.to_string(),
            })?;
        Ok(())
    }

    /// 批量预热请求级额度投影；持久层或 Provider JSON 异常只退化为未知额度。
    pub async fn prepare_scheduling(&self, accounts: &[ProviderAccount]) {
        if self.scheduling.hydration_targets(accounts).is_empty() {
            return;
        }
        let _hydration = self.scheduling.hydration.lock().await;
        let pending = self.scheduling.hydration_targets(accounts);
        if pending.is_empty() {
            return;
        }
        let account_ids = pending
            .iter()
            .map(|target| target.account.id().clone())
            .collect::<Vec<_>>();
        let Ok(observations) = self.store.get_quotas(&account_ids).await else {
            for target in &pending {
                self.scheduling
                    .mark_unknown_if_unchanged(target, QUOTA_HYDRATION_FAILURE_TTL);
            }
            return;
        };
        let observations = observations
            .into_iter()
            .map(|observation| (observation.account_id.clone(), observation))
            .collect::<BTreeMap<_, _>>();
        for target in pending {
            let snapshot = observations
                .get(target.account.id())
                .filter(|observation| observation.expected_revision == target.account.revision())
                .and_then(quota_snapshot_from_observation);
            if !snapshot
                .is_some_and(|snapshot| self.scheduling.observe_snapshot(&snapshot, Some(&target)))
            {
                self.scheduling
                    .mark_unknown_if_unchanged(&target, QUOTA_SCHEDULING_TTL);
            }
        }
    }

    #[must_use]
    pub fn scheduling_signals(&self, account: &ProviderAccount) -> Option<AccountQuotaSignals> {
        self.scheduling
            .read_entry(account, |entry| entry.signals.clone())
    }

    pub(crate) fn exhausted_reset_at(&self, account: &ProviderAccount) -> Option<SystemTime> {
        let state = account.quota();
        self.scheduling
            .read_entry(account, |entry| entry.reset_hint)
            .map_or_else(|| state.reset_at(), |hint| hint.for_state(state))
    }

    pub(crate) fn credit_probe_snapshot(&self, account: &ProviderAccount) -> Option<SystemTime> {
        if !account.auto_use_quota_credits()
            || account.quota_paused()
            || !account.quota().is_exhausted()
            || account.authentication_kind() != crate::credential::CODEX_AUTHENTICATION_KIND_OAUTH
        {
            return None;
        }
        self.scheduling.read_entry(account, |entry| {
            entry.reset_hint?.probe_snapshot(account.quota())
        })
    }

    pub(in crate::credential) fn retire_credit_probe(
        &self,
        account: &ProviderAccount,
        snapshot_at: SystemTime,
    ) {
        let mut state = self
            .scheduling
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = state.entries.get_mut(account.id())
            && entry.revision == account.revision()
            && Instant::now() < entry.expires_at
            && let Some(hint) = &mut entry.reset_hint
            && hint.probe_snapshot(account.quota()) == Some(snapshot_at)
        {
            hint.credit_probe_snapshot = None;
        }
    }

    pub(crate) fn invalidate_scheduling(&self, account_ids: &[ProviderAccountId]) {
        self.scheduling.invalidate(account_ids);
    }

    #[doc(hidden)]
    pub fn with_initial_sync_delays(
        mut self,
        delays: Arc<dyn Fn() -> Duration + Send + Sync>,
    ) -> Self {
        self.initial_sync_delays = delays;
        self
    }

    pub async fn synchronize(&self) -> Result<CodexQuotaSyncSummary, CodexCredentialQuotaError> {
        self.synchronize_until(SystemTime::now(), &CancellationToken::new())
            .await
    }

    pub async fn synchronize_until(
        &self,
        now: SystemTime,
        cancellation: &CancellationToken,
    ) -> Result<CodexQuotaSyncSummary, CodexCredentialQuotaError> {
        let mut summary = CodexQuotaSyncSummary::default();
        let Some(accounts) = cancellation
            .run_until_cancelled(self.repository.list_for_provider(true))
            .await
        else {
            return Ok(summary);
        };
        let accounts = accounts?;
        let account_ids = accounts
            .iter()
            .map(|account| account.id().clone())
            .collect::<Vec<_>>();
        let Some(observed) = cancellation
            .run_until_cancelled(self.store.get_quotas(&account_ids))
            .await
        else {
            return Ok(summary);
        };
        let observed = observed?;
        let snapshots = observed
            .iter()
            .filter_map(|observation| {
                quota_snapshot_from_observation(observation)
                    .map(|snapshot| (observation.account_id.clone(), snapshot))
            })
            .collect::<BTreeMap<_, _>>();
        let observed_ids = observed
            .into_iter()
            .map(|observation| observation.account_id)
            .collect::<BTreeSet<_>>();
        let initial = self.initial_quota_sync_accounts(&accounts, &observed_ids, now);
        let mut pending_initial = initial
            .iter()
            .map(|account| account.id().clone())
            .collect::<BTreeSet<_>>();
        let periodic = self
            .scheduling
            .reserve_periodic_refreshes(accounts, &snapshots, now);
        let accounts = initial
            .into_iter()
            .chain(periodic)
            .fold(BTreeMap::new(), |mut unique, account| {
                unique.insert(account.id().clone(), account);
                unique
            })
            .into_values()
            .collect::<Vec<_>>();
        if accounts.is_empty() {
            return Ok(summary);
        }
        let client = match cancellation
            .run_until_cancelled(self.global_profile_client())
            .await
        {
            Some(Ok(client)) => client,
            other => {
                self.defer_failed_initial_refreshes(pending_initial);
                return other.transpose().map(|_| summary);
            }
        };
        for account in accounts {
            let Some(result) = cancellation
                .run_until_cancelled(self.quota_guard(&account))
                .await
            else {
                break;
            };
            let Ok(_lease) = result else {
                summary.transient += 1;
                continue;
            };
            let observed_at = SystemTime::now();
            // 只取消查询及重试；已经取得的事实完成本账号写回。
            let Some(usage) = cancellation
                .run_until_cancelled(self.fetch_usage(&client, &account))
                .await
            else {
                break;
            };
            match usage {
                Ok(FetchedCodexQuota { account, value }) => {
                    // 单账号解析或落库失败只影响该账号；其余账号继续同步。
                    match self
                        .apply_fetched_quota(&account, &value, observed_at, &mut summary)
                        .await
                    {
                        Ok(()) => {
                            pending_initial.remove(account.id());
                        }
                        Err(error) => {
                            summary.transient += 1;
                            tracing::warn!(
                                account_id = %account.id(),
                                error = %error,
                                "OpenAI quota synchronization skipped one account"
                            );
                        }
                    }
                }
                Err(CodexQuotaFetchError::InvalidCredential) => {
                    summary.stale += 1;
                }
                Err(CodexQuotaFetchError::Upstream { account, error }) => {
                    match classify_quota_endpoint_failure(&error) {
                        Some(QuotaEndpointFailure::Exhausted(evidence)) => {
                            summary.exhausted += 1;
                            if let Err(write_error) = self
                                .record_confirmed_exhaustion(
                                    &account,
                                    QuotaState::exhausted(evidence, observed_at, None),
                                )
                                .await
                            {
                                summary.transient += 1;
                                tracing::warn!(
                                    account_id = %account.id(),
                                    error = %write_error,
                                    "OpenAI quota exhaustion fact write failed"
                                );
                            }
                        }
                        Some(QuotaEndpointFailure::AccessTokenRevoked) => {
                            match self.store.expire_access_token(&account, observed_at).await {
                                Ok(true) => summary.revoked += 1,
                                Ok(false) => summary.stale += 1,
                                Err(error) => {
                                    summary.transient += 1;
                                    tracing::warn!(account_id = %account.id(), %error, "OpenAI access token expiry write failed");
                                }
                            }
                        }
                        Some(QuotaEndpointFailure::Credential { state, reason }) => {
                            summary.banned += 1;
                            self.persist_credential_failure(&account, state, reason, observed_at)
                                .await;
                        }
                        None => {
                            summary.transient += 1;
                            tracing::warn!(
                                account_id = %account.id(),
                                error = %error,
                                upstream_status = upstream_error_status(&error),
                                upstream_code = ?upstream_error_code(&error),
                                "OpenAI quota upstream rejection; refresh cycle will retry later"
                            );
                        }
                    }
                }
            }
        }
        self.defer_failed_initial_refreshes(pending_initial);
        Ok(summary)
    }

    fn defer_failed_initial_refreshes(&self, pending_initial: BTreeSet<ProviderAccountId>) {
        let mut state = self
            .scheduling
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = tokio::time::Instant::now();
        for id in pending_initial {
            state
                .initial_refresh_not_before
                .insert(id, now + (self.initial_sync_delays)());
        }
    }

    /// `quota_observed_at` 为空代表首次异步观察尚未成功；不另建同步状态表。
    fn initial_quota_sync_accounts(
        &self,
        accounts: &[ProviderAccount],
        observed_ids: &BTreeSet<ProviderAccountId>,
        now: SystemTime,
    ) -> Vec<ProviderAccount> {
        let candidates = accounts
            .iter()
            .filter(|account| {
                !observed_ids.contains(account.id()) && eligible_initial_quota_sync(account, now)
            })
            .cloned()
            .collect::<Vec<_>>();
        let candidate_ids = candidates
            .iter()
            .map(|account| account.id().clone())
            .collect::<BTreeSet<_>>();
        let mut state = self
            .scheduling
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .initial_refresh_not_before
            .retain(|id, _| candidate_ids.contains(id));
        let now = tokio::time::Instant::now();
        // Draw once per account, including candidates beyond this cycle's batch limit.
        for account in &candidates {
            state
                .initial_refresh_not_before
                .entry(account.id().clone())
                .or_insert_with(|| now + (self.initial_sync_delays)());
        }
        candidates
            .into_iter()
            .filter(|account| {
                state
                    .initial_refresh_not_before
                    .get(account.id())
                    .is_some_and(|due| *due <= now)
            })
            .take(INITIAL_QUOTA_SYNC_BATCH)
            .collect()
    }

    /// 解析并 revision-fenced 落库单账号的 Provider quota JSON。
    async fn apply_fetched_quota(
        &self,
        account: &ProviderAccount,
        value: &Value,
        observed_at: SystemTime,
        summary: &mut CodexQuotaSyncSummary,
    ) -> Result<(), CodexCredentialQuotaError> {
        match self
            .persist_fetched_quota(
                account,
                value,
                observed_at,
                QuotaRefreshAuthority::ObserveAccess,
            )
            .await
        {
            Ok(snapshot) => {
                if snapshot.quota().is_exhausted() {
                    summary.exhausted += 1;
                } else {
                    summary.updated += 1;
                }
                Ok(())
            }
            Err(CodexCredentialQuotaError::RevisionConflict) => {
                summary.stale += 1;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// 把正常推理响应携带的限流事实合并进 Provider 原始 quota JSON。
    pub async fn synchronize_passive_headers(
        &self,
        account: &ProviderAccount,
        headers: &[(String, String)],
        observed_at: SystemTime,
        authority: QuotaRefreshAuthority,
    ) -> Result<bool, CodexCredentialQuotaError> {
        let Some(observation) = CodexRateLimitObservation::from_headers(headers, observed_at)
        else {
            return Ok(false);
        };
        self.synchronize_passive_rate_limits(account, std::slice::from_ref(&observation), authority)
            .await
    }

    /// 把一次推理响应中采集的结构化限流观察合并后单次落库。
    pub async fn synchronize_passive_rate_limits(
        &self,
        account: &ProviderAccount,
        observations: &[CodexRateLimitObservation],
        authority: QuotaRefreshAuthority,
    ) -> Result<bool, CodexCredentialQuotaError> {
        self.synchronize_passive_rate_limits_with_usage(
            account,
            observations,
            authority,
            authority == QuotaRefreshAuthority::ObserveAccess,
            None,
        )
        .await
    }

    pub(crate) async fn synchronize_passive_rate_limits_with_usage(
        &self,
        account: &ProviderAccount,
        observations: &[CodexRateLimitObservation],
        authority: QuotaRefreshAuthority,
        request_used_quota: bool,
        credit_probe: Option<QuotaState>,
    ) -> Result<bool, CodexCredentialQuotaError> {
        if account.authentication_kind() != crate::credential::CODEX_AUTHENTICATION_KIND_OAUTH
            || observations.is_empty()
        {
            return Ok(false);
        }
        for attempt in 0..QUOTA_MERGE_ATTEMPTS {
            let account = match self.quota_merge_account(account, attempt).await {
                Err(CodexCredentialQuotaError::RevisionConflict) => return Ok(false),
                result => result?,
            };
            let existing = self
                .store
                .get_quotas(std::slice::from_ref(account.id()))
                .await?
                .into_iter()
                .find(|observation| {
                    observation.account_id == *account.id()
                        && observation.expected_revision == account.revision()
                });
            let merge_base = QuotaMergeBase {
                observed_at: existing.as_ref().map(|obs| obs.observed_at),
            };
            let mut general_at = existing.as_ref().and_then(document::general_observed_at);
            let pending = pending_observations(observations, existing.as_ref(), authority);
            if pending.is_empty() {
                return Ok(false);
            }
            let mut incoming_window_at = None;
            let mut fresh_credits = false;
            let mut fresh_reason = false;
            let mut observed_plan = None;
            let previous = existing.as_ref().and_then(quota_snapshot_from_observation);
            let existing_state = existing.as_ref().map(|observation| observation.state);
            let current_plan = existing
                .as_ref()
                .and_then(|observation| observation.plan_type.clone());
            let mut quota = existing
                .map(|observation| observation.quota.into_inner())
                .unwrap_or_default();
            let prior = existing_state.unwrap_or_else(|| account.quota());
            if let Some(previous) = &previous {
                previous.write_weekly_readings(&mut quota);
            }
            // 同一条流可能分次返回不同窗口；每条都保留限额证据，最终只写一次。
            let mut snapshot = None;
            let mut general_state = None;
            let mut invalid_pending = false;
            for observation in pending {
                let at = observation.observed_at;
                let delayed = Some(at) < merge_base.observed_at;
                let last = snapshot.as_ref().or(previous.as_ref());
                let update = merge_passive_quota(
                    &mut quota,
                    &observation.rate_limits,
                    Some(PassiveMerge {
                        at,
                        previous: last,
                        request_used_quota,
                        general_only: delayed,
                        authority,
                    }),
                );
                if update.stale_general && !update.named {
                    continue;
                }
                if update.general || update.named {
                    incoming_window_at = Some(at);
                }
                if !delayed && !update.stale_general {
                    fresh_credits |= observation.rate_limits.credits.is_some();
                    fresh_reason |= observation.rate_limits.rate_limit_reached_type.is_some()
                        || observation.rate_limits.spend_control_reached.is_some()
                        || observation.rate_limits.overage_limit_reached.is_some();
                    if authority == QuotaRefreshAuthority::ObserveAccess
                        && let Some(plan) = observation.rate_limits.plan_type.as_deref()
                    {
                        if !plan.trim().is_empty() && !plan.trim().eq_ignore_ascii_case("unknown") {
                            observed_plan = Some(plan);
                        }
                        if !update.general
                            && let Some(last) = last
                        {
                            last.preserve_exhausted_plan(account.plan_type(), plan, &mut quota)?;
                        }
                    }
                }
                // 首次只有套餐等元数据时还没有可解析的额度，留给同批后续窗口。
                if incoming_window_at.is_none() && existing_state.is_none() {
                    continue;
                }
                if update.general && last.is_some() {
                    // 从这次通用窗口重算排班。旧数据已由 last 校验并保留，不能盖住新读数。
                    snapshot::clear_weekly_fields(&mut quota);
                }
                let mut current = match parse_account_quota_snapshot(
                    account.id().clone(),
                    account.revision(),
                    at,
                    &Value::Object(quota.clone()),
                ) {
                    // 中间窗口可能含无效占位，后续同桶观测会替换它。最终文档仍须完整通过校验。
                    Err(CodexCredentialQuotaError::InvalidCredentialData) => {
                        invalid_pending = true;
                        continue;
                    }
                    result => result?,
                };
                invalid_pending = false;
                if update.general {
                    general_at = Some(at);
                    general_state = Some(current.quota());
                    current.record_weekly_usage(last, self.timezone, &mut quota);
                    current.record_early_clears(&account, last, at, &mut quota);
                }
                current.retain_limit_evidence(account.quota_settings(), last, &mut quota);
                snapshot = Some(current);
            }
            if invalid_pending {
                return Err(CodexCredentialQuotaError::InvalidCredentialData);
            }
            let has_quota_facts = incoming_window_at.is_some();
            let Some(snapshot) = snapshot else {
                return Ok(false);
            };
            let latest = snapshot.observed_at();
            let observed_at = merge_base
                .observed_at
                .map_or(latest, |base| base.max(latest));
            let plan_type = observed_account_plan(
                current_plan.as_deref().or_else(|| account.plan_type()),
                observed_plan,
            );
            document::record_general_time(&mut quota, observed_at, general_at);
            let credit_access = prior.evidence() == Some(QuotaEvidence::CreditsAvailable);
            // 具名桶和元数据不改变套餐结论；点数不能再用时，仍须撤销原先仅凭点数的放行
            let subscription = match general_state {
                Some(state)
                    if state.is_exhausted()
                        && prior.is_exhausted()
                        && account.auto_use_quota_credits() =>
                {
                    // 探测响应和并发的普通响应都不能把同一耗尽窗口重新计为新批次。
                    prior
                }
                Some(state) if state.is_exhausted() => state,
                Some(state)
                    if state.access() != QuotaAccessState::Unknown
                        || !(credit_access || prior.is_exhausted()) =>
                {
                    QuotaState::allowed(state.observed_at().unwrap_or(snapshot.observed_at()))
                }
                _ if credit_access => QuotaState::exhausted(
                    QuotaEvidence::AccountLimitReached,
                    snapshot.observed_at(),
                    prior.reset_at(),
                ),
                _ => prior,
            };
            // 套餐刚耗尽时不能拿合并快照里的旧余额作为首次放行依据
            let state = if credit_probe.is_some_and(|claimed| claimed != prior) {
                // A newer denial or quota observation wins over an in-flight probe response.
                prior
            } else {
                snapshot.access_with_credits(
                    subscription,
                    account.auto_use_quota_credits()
                        && (credit_access
                            || (fresh_credits
                                && (general_state.is_some()
                                    || (credit_probe.is_some() && request_used_quota)))),
                )
            };
            // 单独的支出限制也能撤销点数放行，纯套餐更新不能推进访问时钟。
            let credit_restricted = credit_access && state.is_exhausted() && fresh_reason;
            let state = if authority == QuotaRefreshAuthority::PreserveAccess
                || (!has_quota_facts && !fresh_credits && !credit_restricted)
            {
                prior
            } else {
                state
            };
            if latest < observed_at && state.observed_at() <= prior.observed_at() {
                return Ok(false);
            }
            let snapshot = snapshot.with_merged_clock(
                &mut quota,
                observed_at,
                previous.as_ref(),
                incoming_window_at,
            );
            let outcome = self
                .store
                .compare_and_swap_quota(QuotaObservation {
                    merge_base: Some(merge_base),
                    quota_pause: Some(snapshot.pause_decision(account.quota_settings(), prior)),
                    plan_type,
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    quota: OpaqueProviderData::new(quota),
                    observed_at,
                    state,
                })
                .await?;
            if outcome == QuotaWriteOutcome::Conflict {
                continue;
            }
            if has_quota_facts || state != prior {
                self.scheduling.observe(&snapshot.with_quota_state(state));
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// 真实 429 的单一事实入口：写入 Redis 临时限流冷却（`until = now + retry_after`）。
    /// 凭据与额度主窗口（额度重置时间）都不改变——临时限流是独立维度，
    /// 到期由 Redis key 过期自动解除，不污染配额耗尽状态。
    /// 已有更晚的冷却不会被缩短（put_if_later）。
    pub async fn apply_rate_limit_429(
        &self,
        account: &ProviderAccount,
        retry_after: Option<Duration>,
        observed_at: SystemTime,
    ) -> Result<(), CodexCredentialQuotaError> {
        let configured_cooldown =
            Duration::from_secs(self.request_tuning().rate_limit_cooldown_seconds);
        let until = observed_at
            .checked_add(retry_after.unwrap_or(configured_cooldown))
            .unwrap_or(observed_at);
        self.cooldowns
            .put_if_later(ProviderCooldown::new(
                account.id().clone(),
                account.revision(),
                until,
            ))
            .await
            .map_err(|error| CodexCredentialQuotaError::Store {
                detail: error.to_string(),
            })?;
        Ok(())
    }

    /// 读取账号当前的限流冷却和错误冻结中较晚的调度恢复时间。
    pub async fn scheduling_cooldown(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<SystemTime>, CodexCredentialQuotaError> {
        self.scheduling_cooldown_at(account, SystemTime::now())
            .await
    }

    async fn scheduling_cooldown_at(
        &self,
        account: &ProviderAccount,
        now: SystemTime,
    ) -> Result<Option<SystemTime>, CodexCredentialQuotaError> {
        let cooldown = self.rate_limited_until_at(account.id(), now).await?;
        let protection = self
            .cooldowns
            .read_protection(account.id(), account.revision())
            .await
            .map_err(|error| CodexCredentialQuotaError::Store {
                detail: error.to_string(),
            })?;
        Ok(cooldown.max(protection.map(|state| state.scheduling_until(now))))
    }

    pub async fn rate_limited_until(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<Option<SystemTime>, CodexCredentialQuotaError> {
        self.rate_limited_until_at(account_id, SystemTime::now())
            .await
    }

    async fn rate_limited_until_at(
        &self,
        account_id: &ProviderAccountId,
        now: SystemTime,
    ) -> Result<Option<SystemTime>, CodexCredentialQuotaError> {
        let Some(cooldown) = self.cooldowns.read(account_id).await.map_err(|error| {
            CodexCredentialQuotaError::Store {
                detail: error.to_string(),
            }
        })?
        else {
            return Ok(None);
        };
        let until = cooldown.until();
        if until <= now {
            return Ok(None);
        }
        Ok(Some(until))
    }

    /// 读取单账号最后一次落库的 Provider quota，并由 Codex 域解析展示窗口。
    pub async fn read_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<Option<CodexAccountQuotaSnapshot>, CodexCredentialQuotaError> {
        let account = self
            .store
            .get_account(account_id)
            .await?
            .filter(|account| account.provider().as_str() == "openai")
            .ok_or(CodexCredentialQuotaError::NotFound)?;
        self.read_snapshot_for(&account).await
    }

    pub(crate) async fn read_snapshot_for(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<CodexAccountQuotaSnapshot>, CodexCredentialQuotaError> {
        Ok(self.read_snapshot_with_base(account).await?.1)
    }

    async fn read_snapshot_with_base(
        &self,
        account: &ProviderAccount,
    ) -> Result<
        (Option<QuotaObservation>, Option<CodexAccountQuotaSnapshot>),
        CodexCredentialQuotaError,
    > {
        if account.provider().as_str() != "openai" {
            return Err(CodexCredentialQuotaError::NotFound);
        }
        let account_id = account.id();
        let observation = self
            .store
            .get_quotas(std::slice::from_ref(account_id))
            .await?
            .into_iter()
            .next();
        let snapshot = match &observation {
            Some(obs) => self.project_observation(account_id, account.revision(), obs)?,
            None => None,
        };
        Ok((observation, snapshot))
    }

    pub(crate) fn project_observation(
        &self,
        account_id: &ProviderAccountId,
        revision: CredentialRevision,
        observation: &QuotaObservation,
    ) -> Result<Option<CodexAccountQuotaSnapshot>, CodexCredentialQuotaError> {
        if observation.account_id != *account_id || observation.expected_revision != revision {
            return Err(CodexCredentialQuotaError::RevisionConflict);
        }
        if observation.quota.expose_to_provider().is_empty() {
            return Ok(None);
        }
        let snapshot = quota_snapshot_from_observation(observation)
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        self.scheduling.observe(&snapshot);
        Ok(Some(snapshot))
    }

    /// 只刷新指定账号，revision-fenced 写入动态 Provider JSON 后返回解析快照。
    pub async fn refresh_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<CodexAccountQuotaSnapshot, CodexCredentialQuotaError> {
        self.refresh_account_snapshot(account_id, QuotaRefreshAuthority::ObserveAccess)
            .await
    }

    /// 真实限额失败后的异步刷新只补齐展示快照，不允许 usage 快照撤销已确认的失败状态。
    pub(crate) async fn refresh_account_after_failure(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<CodexAccountQuotaSnapshot, CodexCredentialQuotaError> {
        self.refresh_account_snapshot(account_id, QuotaRefreshAuthority::PreserveAccess)
            .await
    }

    async fn refresh_account_snapshot(
        &self,
        account_id: &ProviderAccountId,
        authority: QuotaRefreshAuthority,
    ) -> Result<CodexAccountQuotaSnapshot, CodexCredentialQuotaError> {
        let account = self
            .store
            .get_account(account_id)
            .await?
            .filter(|account| account.provider().as_str() == "openai")
            .ok_or(CodexCredentialQuotaError::NotFound)?;
        let _lease = self.quota_guard(&account).await?;
        let observed_at = SystemTime::now();
        if !access_token_is_current(&account, observed_at) {
            return Err(CodexCredentialQuotaError::CredentialRefreshRequired);
        }
        let client = self.global_profile_client().await?;
        let FetchedCodexQuota { account, value } = match self.fetch_usage(&client, &account).await {
            Ok(fetched) => fetched,
            Err(CodexQuotaFetchError::InvalidCredential) => {
                return Err(CodexCredentialQuotaError::InvalidCredentialData);
            }
            Err(CodexQuotaFetchError::Upstream { account, error }) => {
                match classify_quota_endpoint_failure(&error) {
                    Some(QuotaEndpointFailure::Exhausted(evidence)) => {
                        self.record_confirmed_exhaustion(
                            &account,
                            QuotaState::exhausted(evidence, observed_at, None),
                        )
                        .await?;
                    }
                    Some(QuotaEndpointFailure::AccessTokenRevoked) => {
                        self.store
                            .expire_access_token(&account, observed_at)
                            .await?;
                    }
                    Some(QuotaEndpointFailure::Credential { state, reason }) => {
                        self.persist_credential_failure(&account, state, reason, observed_at)
                            .await;
                    }
                    None => {}
                }
                return Err(CodexCredentialQuotaError::Upstream {
                    detail: error.to_string(),
                    status: upstream_error_status(&error),
                    code: upstream_error_code(&error),
                });
            }
        };
        let snapshot = self
            .persist_fetched_quota(&account, &value, observed_at, authority)
            .await?;
        Ok(snapshot)
    }

    // 策略可能在请求期间更改；冲突只重读本地账号，不把旧响应套到新凭据上。
    async fn quota_merge_account<'a>(
        &self,
        original: &'a ProviderAccount,
        attempt: usize,
    ) -> Result<std::borrow::Cow<'a, ProviderAccount>, CodexCredentialQuotaError> {
        if attempt == 0 {
            return Ok(std::borrow::Cow::Borrowed(original));
        }
        self.store
            .get_account(original.id())
            .await?
            .filter(|current| {
                current.provider() == original.provider()
                    && current.revision() == original.revision()
            })
            .map(std::borrow::Cow::Owned)
            .ok_or(CodexCredentialQuotaError::RevisionConflict)
    }

    async fn persist_fetched_quota(
        &self,
        account: &ProviderAccount,
        value: &Value,
        observed_at: SystemTime,
        authority: QuotaRefreshAuthority,
    ) -> Result<CodexAccountQuotaSnapshot, CodexCredentialQuotaError> {
        for attempt in 0..QUOTA_MERGE_ATTEMPTS {
            let account = self.quota_merge_account(account, attempt).await?;
            let mut object = normalize_quota_window_placeholders(
                value
                    .as_object()
                    .cloned()
                    .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?,
            );
            let (existing, previous) = self.read_snapshot_with_base(&account).await?;
            let base = QuotaMergeBase {
                observed_at: existing.as_ref().map(|obs| obs.observed_at),
            };
            let previous_general_at = existing.as_ref().and_then(document::general_observed_at);
            let mut snapshot_at = observed_at;
            if let Some(current) = existing.filter(|obs| obs.observed_at >= observed_at) {
                if authority != QuotaRefreshAuthority::ObserveAccess
                    || !document::can_merge_delayed_general(&current, observed_at)
                {
                    return Err(CodexCredentialQuotaError::RevisionConflict);
                }
                snapshot_at = current.observed_at;
                object = document::merge_delayed_usage(current, object, observed_at)
                    .ok_or(CodexCredentialQuotaError::RevisionConflict)?;
            } else {
                object.remove(document::PASSIVE_CREDITS_AT);
                object.remove(document::PASSIVE_REASON_AT);
                object.remove(document::PASSIVE_SPEND_AT);
                object.remove(document::PASSIVE_OVERAGE_AT);
            }
            // 迟到的 /usage 也从本次通用窗口重算周读数，不能把旧读数再次记账。
            document::record_general_time(&mut object, snapshot_at, Some(observed_at));
            object.remove(RECOVERY_FIELD);
            object.remove(snapshot::WINDOW_CLOCK_FIELD);
            object.remove(bucket_warmup::EARLY_CLEAR_FIELD);
            object.remove(BUCKET_USAGE_FIELD);
            object.remove(LIMIT_EVIDENCE_FIELD);
            snapshot::clear_weekly_fields(&mut object);
            let mut snapshot = parse_account_quota_snapshot(
                account.id().clone(),
                account.revision(),
                observed_at,
                &Value::Object(object.clone()),
            )?;
            // 请求使用证据与上游比例分开保留，0% 取整不能让主动刷新抹掉已发生的请求
            if let Some(previous) = &previous {
                snapshot.last_used_at.clone_from(&previous.last_used_at);
                if !snapshot.last_used_at.is_empty() {
                    object.insert(
                        BUCKET_USAGE_FIELD.into(),
                        serde_json::json!(snapshot.last_used_at),
                    );
                }
            }
            // 失败后回读只允许明确可用的点数恢复访问，套餐 allowed 仍可能滞后
            let observe_access = matches!(authority, QuotaRefreshAuthority::ObserveAccess)
                || (account.auto_use_quota_credits() && snapshot.credits_usable());
            if account.quota().is_exhausted() && !observe_access {
                if self
                    .store
                    .touch_quota_observation(QuotaObservationTouch {
                        account_id: account.id().clone(),
                        expected_revision: account.revision(),
                        observed_at,
                    })
                    .await?
                    == QuotaWriteOutcome::Conflict
                {
                    return Err(CodexCredentialQuotaError::RevisionConflict);
                }
                return Ok(match previous {
                    Some(previous) => {
                        let previous = previous.with_observed_at(observed_at);
                        self.scheduling.observe(&previous);
                        previous
                    }
                    None => snapshot
                        .with_quota_state(account.quota())
                        .with_observed_at(observed_at),
                });
            }
            snapshot.record_early_clears(&account, previous.as_ref(), observed_at, &mut object);
            snapshot.record_weekly_usage(previous.as_ref(), self.timezone, &mut object);
            snapshot.retain_limit_evidence(
                account.quota_settings(),
                previous.as_ref(),
                &mut object,
            );
            let state = if matches!(authority, QuotaRefreshAuthority::PreserveAccess) {
                snapshot.access_with_credits(account.quota(), account.auto_use_quota_credits())
            } else {
                reconcile_refresh(
                    &account,
                    &mut snapshot,
                    previous.as_ref(),
                    previous_general_at,
                    value.get("plan_type").and_then(Value::as_str),
                    &mut object,
                )?
            };
            let snapshot = snapshot.with_quota_state(state).with_merged_clock(
                &mut object,
                snapshot_at,
                previous.as_ref(),
                Some(observed_at),
            );
            let plan_type = if snapshot_at == observed_at {
                observed_account_plan(account.plan_type(), snapshot.plan_type())
            } else {
                None
            };
            if self
                .store
                .compare_and_swap_quota(QuotaObservation {
                    merge_base: Some(base),
                    quota_pause: Some(
                        snapshot.pause_decision(account.quota_settings(), account.quota()),
                    ),
                    plan_type,
                    account_id: account.id().clone(),
                    expected_revision: account.revision(),
                    quota: OpaqueProviderData::new(object),
                    observed_at: snapshot_at,
                    state,
                })
                .await?
                == QuotaWriteOutcome::Conflict
            {
                continue;
            }
            self.scheduling.observe(&snapshot);
            return Ok(snapshot);
        }
        Err(CodexCredentialQuotaError::RevisionConflict)
    }

    async fn persist_credential_failure(
        &self,
        account: &ProviderAccount,
        credential_state: CredentialState,
        reason: AccountErrorReason,
        observed_at: SystemTime,
    ) {
        if let Err(error) = self
            .repository
            .apply_state_with_reason(account, credential_state, observed_at, Some(reason), None)
            .await
        {
            tracing::warn!(
                account_id = %account.id(),
                ?credential_state,
                reason = reason.as_str(),
                error = %error,
                "OpenAI quota credential fact write failed"
            );
        }
    }

    async fn fetch_usage(
        &self,
        client: &CodexBackendClient,
        account: &ProviderAccount,
    ) -> Result<FetchedCodexQuota, CodexQuotaFetchError> {
        let prepared = self
            .repository
            .load_account_request_identity(account.clone())
            .await
            .map_err(|_| CodexQuotaFetchError::InvalidCredential)?;
        let result = fetch_usage_with_5xx_retry(client, &prepared).await;
        match result {
            Ok(value) => Ok(FetchedCodexQuota {
                account: prepared.account,
                value,
            }),
            Err(error) => Err(CodexQuotaFetchError::Upstream {
                account: Box::new(prepared.account),
                error: Box::new(error),
            }),
        }
    }
}

async fn list_reset_credits_once(
    client: &CodexBackendClient,
    prepared: &AccountRequestIdentity,
    request_id: &str,
) -> Result<CodexRateLimitResetCredits, CodexClientError> {
    prepared
        .client(client)?
        .list_rate_limit_reset_credits(prepared.context(request_id))
        .await
}

async fn consume_reset_credit_once(
    client: &CodexBackendClient,
    prepared: &AccountRequestIdentity,
    request_id: &str,
    credit_id: Option<&str>,
    redeem_request_id: Uuid,
) -> Result<CodexRateLimitResetCreditsConsumeResult, CodexClientError> {
    prepared
        .client(client)?
        .consume_rate_limit_reset_credit(prepared.context(request_id), credit_id, redeem_request_id)
        .await
}

fn map_reset_credit_client_error(error: CodexClientError, consume: bool) -> CodexResetCreditsError {
    match error {
        CodexClientError::Upstream {
            status,
            body,
            diagnostics,
            ..
        } if status == reqwest::StatusCode::UNAUTHORIZED
            && reset_credit_response_was_explicit_rejection(status, &diagnostics) =>
        {
            CodexResetCreditsError::CredentialRefreshRequired {
                upstream_body: Some(body),
            }
        }
        CodexClientError::Upstream {
            status,
            body,
            retry_after_seconds,
            diagnostics,
            ..
        } => {
            // 2xx 后发生的解码/响应体上限错误使用 synthetic 502 表示，但额度卡
            // 可能已经消费。只有 transport 记录的真实非成功状态与错误状态一致时，
            // 才能把它当作确定的上游拒绝并允许前端清除 pending 幂等键。
            if consume && !reset_credit_response_was_explicit_rejection(status, &diagnostics) {
                CodexResetCreditsError::ConsumeResultUnknown
            } else {
                CodexResetCreditsError::Upstream {
                    status: status.as_u16(),
                    body,
                    retry_after_seconds,
                }
            }
        }
        _ if consume => CodexResetCreditsError::ConsumeResultUnknown,
        _ => CodexResetCreditsError::TransportUnavailable,
    }
}

fn reset_credit_response_was_explicit_rejection(
    status: reqwest::StatusCode,
    diagnostics: &crate::transport::CodexUpstreamDiagnostics,
) -> bool {
    !status.is_success() && diagnostics.status_code == Some(status.as_u16())
}

async fn fetch_usage_once(
    client: &CodexBackendClient,
    prepared: &AccountRequestIdentity,
) -> Result<Value, CodexClientError> {
    let request_id = format!("quota_{}", Uuid::now_v7().simple());
    prepared
        .client(client)?
        .fetch_usage(prepared.context(&request_id))
        .await
}

/// 对 5xx 上游拒绝做有限次指数退避重试（1s/2s），吞掉瞬时抖动。
///
/// 4xx（含 402/429）不重试：它们已经走额度状态转换，重试只会放大上游负载。
async fn fetch_usage_with_5xx_retry(
    client: &CodexBackendClient,
    prepared: &AccountRequestIdentity,
) -> Result<Value, CodexClientError> {
    let mut attempt = 0_u32;
    loop {
        let result = fetch_usage_once(client, prepared).await;
        let retryable = match &result {
            Ok(_) => false,
            Err(CodexClientError::Upstream { status, .. }) => status.is_server_error(),
            Err(_) => false,
        };
        if !retryable || attempt >= QUOTA_FETCH_5XX_MAX_RETRIES {
            return result;
        }
        attempt += 1;
        let delay = random_duration_between(QUOTA_FETCH_5XX_BASE_DELAY, QUOTA_FETCH_5XX_MAX_DELAY);
        tracing::warn!(
            account_id = %prepared.account.id(),
            retry_attempt = attempt,
            retry_delay_ms = delay.as_millis(),
            "OpenAI quota usage 5xx upstream rejection; retrying with backoff"
        );
        tokio::time::sleep(delay).await;
    }
}

fn observed_account_plan(current: Option<&str>, observed: Option<&str>) -> Option<String> {
    let plan = observed?.trim().to_ascii_lowercase();
    if plan.is_empty() || plan == "unknown" {
        return None;
    }
    let current = current.unwrap_or_default().trim().to_ascii_lowercase();
    (!generalizes_plan(&plan, &current)).then_some(plan)
}

fn plan_changed(previous: &str, observed: &str) -> bool {
    previous != observed
        && !generalizes_plan(previous, observed)
        && !generalizes_plan(observed, previous)
}

fn generalizes_plan(plan: &str, current: &str) -> bool {
    matches!(
        (plan, current),
        (
            "team",
            "self_serve_business_prolite" | "self_serve_business_usage_based"
        ) | (
            "business",
            "ent26" | "enterprise_cbp_automation" | "enterprise_cbp_usage_based"
        ) | ("edu" | "education", "edu_plus" | "edu_pro")
    )
}

fn random_duration_between(minimum: Duration, maximum_exclusive: Duration) -> Duration {
    if maximum_exclusive <= minimum {
        return minimum;
    }
    let span = maximum_exclusive.saturating_sub(minimum);
    let span_millis = u64::try_from(span.as_millis()).unwrap_or(u64::MAX);
    if span_millis == 0 {
        return minimum;
    }
    let mut random = [0_u8; 8];
    let offset = if getrandom::fill(&mut random).is_ok() {
        u64::from_le_bytes(random) % span_millis
    } else {
        0
    };
    minimum.saturating_add(Duration::from_millis(offset))
}
fn eligible_periodic_quota_refresh(account: &ProviderAccount, now: SystemTime) -> bool {
    access_token_is_current(account, now)
}

fn eligible_initial_quota_sync(account: &ProviderAccount, now: SystemTime) -> bool {
    // 首次观察只兜底刚入库、尚无 quota 快照的账号。已耗尽等运行时状态必须由
    // periodic 路径处理，才能保留同一账号的最小复核间隔。
    account.credential_state() == CredentialState::Ready
        && eligible_periodic_quota_refresh(account, now)
}

fn access_token_is_current(account: &ProviderAccount, now: SystemTime) -> bool {
    account
        .access_token_expires_at()
        .is_none_or(|expires_at| expires_at > now)
}

fn pending_observations<'a>(
    observations: &'a [CodexRateLimitObservation],
    current: Option<&QuotaObservation>,
    authority: QuotaRefreshAuthority,
) -> Vec<&'a CodexRateLimitObservation> {
    let mut pending: Vec<_> = observations
        .iter()
        .filter(|observation| {
            let at = observation.observed_at;
            current.is_none_or(|current| {
                at > current.observed_at
                    || (authority == QuotaRefreshAuthority::ObserveAccess
                        && observation
                            .rate_limits
                            .limits
                            .contains_key(DEFAULT_CODEX_LIMIT_ID)
                        && !default_limit_is_named_alias(&observation.rate_limits)
                        && document::can_merge_delayed_general(current, at))
            })
        })
        .collect();
    pending.sort_by_key(|observation| observation.observed_at);
    pending
}

pub(crate) fn observed_quota_window(
    parsed: &ParsedRateLimits,
    key: &str,
) -> Option<CodexQuotaWindow> {
    // 只解释本次响应，不借用当前快照补全旧观测或把具名桶镜像当作账号额度
    let mut quota = Map::new();
    merge_passive_quota(&mut quota, parsed, None);
    snapshot::quota_windows(&quota)
        .ok()?
        .into_iter()
        .find(|window| window.key() == key)
}

#[derive(Default)]
struct PassiveUpdate {
    general: bool,
    named: bool,
    stale_general: bool,
}

struct PassiveMerge<'a> {
    at: SystemTime,
    previous: Option<&'a CodexAccountQuotaSnapshot>,
    request_used_quota: bool,
    general_only: bool,
    authority: QuotaRefreshAuthority,
}

fn merge_passive_quota(
    quota: &mut Map<String, Value>,
    rate_limits: &ParsedRateLimits,
    capture: Option<PassiveMerge<'_>>,
) -> PassiveUpdate {
    let general_only = capture.as_ref().is_some_and(|c| c.general_only);
    let mut update = PassiveUpdate::default();
    let mut snapshots = RateLimitSnapshotsByLimitId::take_from_document(quota);
    let default_is_named_alias = default_limit_is_named_alias(rate_limits);
    let mut resolved_limit_ids = BTreeMap::new();
    for (wire_limit_id, details) in &rate_limits.limits {
        // HTTP 与 WebSocket 都可能把活动具名桶镜像为默认 `codex` 窗口。
        // 同一 wire 观察里存在相同具名事实时丢弃镜像，不触碰 core 桶。
        if wire_limit_id == DEFAULT_CODEX_LIMIT_ID && default_is_named_alias {
            continue;
        }
        let Some(limit_id) = snapshots.resolve_limit_id(details) else {
            continue;
        };
        if general_only && limit_id != DEFAULT_CODEX_LIMIT_ID {
            continue;
        }
        let Some(rate_limit) = passive_rate_limit_snapshot(details) else {
            continue;
        };
        if limit_id == DEFAULT_CODEX_LIMIT_ID {
            if let Some(last) = capture.as_ref().and_then(|c| c.previous)
                && last.regresses_weekly_window(details)
            {
                update.stale_general = true;
                continue;
            }
            update.general = true;
        } else {
            update.named = true;
        }
        snapshots.upsert(&limit_id, details, rate_limit);
        resolved_limit_ids.insert(wire_limit_id.as_str(), limit_id);
    }

    if update.stale_general && !update.named {
        snapshots.write_to_document(quota);
        return update;
    }
    let active_limit = rate_limits
        .active_limit
        .as_deref()
        .and_then(|wire_limit_id| {
            resolved_limit_ids.get(wire_limit_id).cloned().or_else(|| {
                (!rate_limits.limits.contains_key(wire_limit_id)).then(|| wire_limit_id.to_owned())
            })
        })
        .or_else(|| resolved_limit_ids.get(DEFAULT_CODEX_LIMIT_ID).cloned());
    if let Some(active_limit) = active_limit.filter(|_| {
        !general_only
            || rate_limits.active_limit.as_deref().is_none_or(|active| {
                bucket_usage_source(rate_limits, active) == DEFAULT_CODEX_LIMIT_ID
            })
    }) {
        if let Some(c) = capture.as_ref().filter(|c| c.request_used_quota) {
            let usage = quota
                .entry(BUCKET_USAGE_FIELD)
                .or_insert_with(|| serde_json::json!({}));
            if let Some(usage) = usage.as_object_mut() {
                usage.insert(
                    bucket_usage_source(rate_limits, &active_limit).to_owned(),
                    serde_json::json!(chrono::DateTime::<chrono::Utc>::from(c.at)),
                );
            }
        }
        if !general_only {
            quota.insert("active_limit".to_owned(), Value::String(active_limit));
        }
    }
    if !general_only
        && !update.stale_general
        && let Some(c) = capture
    {
        merge_passive_metadata(quota, rate_limits, c.authority, c.at);
    }
    snapshots.write_to_document(quota);
    update
}

fn merge_passive_metadata(
    quota: &mut Map<String, Value>,
    rate_limits: &ParsedRateLimits,
    authority: QuotaRefreshAuthority,
    observed_at: SystemTime,
) {
    if let Some(plan_type) = rate_limits
        .plan_type
        .as_ref()
        .filter(|_| authority == QuotaRefreshAuthority::ObserveAccess)
    {
        quota.insert("plan_type".to_owned(), Value::String(plan_type.clone()));
    }
    if let Some(promo_message) = rate_limits.promo_message.as_ref() {
        quota.insert(
            "promo_message".to_owned(),
            Value::String(promo_message.clone()),
        );
    }
    if let Some(reached_type) = rate_limits.rate_limit_reached_type.as_ref() {
        quota.insert(
            document::PASSIVE_REASON_AT.into(),
            serde_json::json!(chrono::DateTime::<chrono::Utc>::from(observed_at)),
        );
        quota.insert(
            "rate_limit_reached_type".to_owned(),
            Value::String(reached_type.clone()),
        );
    }
    if rate_limits.credits.is_some() || rate_limits.overage_limit_reached.is_some() {
        let mut value = quota
            .remove("credits")
            .and_then(|value| match value {
                Value::Object(credits) => Some(credits),
                _ => None,
            })
            .unwrap_or_default();
        if let Some(reached) = rate_limits.overage_limit_reached {
            quota.insert(
                document::PASSIVE_OVERAGE_AT.into(),
                serde_json::json!(chrono::DateTime::<chrono::Utc>::from(observed_at)),
            );
            value.insert("overage_limit_reached".to_owned(), Value::Bool(reached));
        }
        if let Some(credits) = rate_limits.credits.as_ref() {
            quota.insert(
                document::PASSIVE_CREDITS_AT.into(),
                serde_json::json!(chrono::DateTime::<chrono::Utc>::from(observed_at)),
            );
            for (key, flag) in [
                ("has_credits", credits.has_credits),
                ("unlimited", credits.unlimited),
            ] {
                if let Some(flag) = flag {
                    value.insert(key.to_owned(), Value::Bool(flag));
                } else {
                    value.remove(key);
                }
            }
            if let Some(balance) = credits.balance.as_ref() {
                value.insert("balance".to_owned(), Value::String(balance.clone()));
            } else {
                value.remove("balance");
            }
        }
        quota.insert("credits".to_owned(), Value::Object(value));
    }
    if let Some(reached) = rate_limits.spend_control_reached {
        quota.insert(
            document::PASSIVE_SPEND_AT.into(),
            serde_json::json!(chrono::DateTime::<chrono::Utc>::from(observed_at)),
        );
        quota.insert(
            "spend_control".to_owned(),
            serde_json::json!({"reached": reached}),
        );
    }
}

fn observed_secondary(details: &RateLimitDetails) -> Option<RateLimitWindow> {
    // 旧头可能额外附带无周期、无重置的 0% 占位，它不是独立的使用证据。
    details.secondary.filter(|window| {
        window.used_percent != 0.0 || window.window_minutes.is_some() || window.reset_at.is_some()
    })
}

fn bucket_usage_source<'a>(limits: &ParsedRateLimits, active: &'a str) -> &'a str {
    // premium 可能仅标记通用窗口。只调整预热证据，不改活动标识或点数判定。
    if active == "premium"
        && limits.limits.len() == 1
        && let Some(core) = limits.limits.get(DEFAULT_CODEX_LIMIT_ID)
        && (core.primary.is_some() || observed_secondary(core).is_some())
    {
        return DEFAULT_CODEX_LIMIT_ID;
    }
    active
}

fn default_limit_is_named_alias(rate_limits: &ParsedRateLimits) -> bool {
    let Some(default) = rate_limits.limits.get(DEFAULT_CODEX_LIMIT_ID) else {
        return false;
    };
    let Some(primary) = default.primary else {
        return false;
    };
    // 主窗口镜像不代表通用桶独有的周窗口也是镜像。
    let secondary = observed_secondary(default);
    rate_limits.limits.iter().any(|(limit_id, details)| {
        limit_id != DEFAULT_CODEX_LIMIT_ID
            && details.primary == Some(primary)
            && secondary.is_none_or(|window| details.secondary == Some(window))
    })
}

/// 丢弃 core 限额中上游给出的无事实 `secondary_window` 占位。
///
/// 生产响应头可能携带 `used_percent=0`、零时长和空 reset 的占位，`/usage` 也会
/// 返回 `secondary_window: null`。正常被动同步保留该响应事实，Admin 展示会将其
/// 隐藏；但主动 `/usage` 刷新或 402 确认投影会把一个存在但无事实的字段写成
/// 100%，从而显示并不存在的“次级额度”。因此这些非被动写入口在落库前移除
/// 无事实值。带 reset、时长、正用量、触顶、未知或非法字段的次级窗口均完全按
/// 原有额度逻辑保留。
fn normalize_quota_window_placeholders(mut quota: Map<String, Value>) -> Map<String, Value> {
    quota = canonicalize_rate_limit_document(quota);
    if let Some(rate_limit) = quota
        .get_mut(RATE_LIMITS_BY_LIMIT_ID)
        .and_then(Value::as_object_mut)
        .and_then(|limits| limits.get_mut(DEFAULT_CODEX_LIMIT_ID))
        .and_then(Value::as_object_mut)
    {
        drop_secondary_window_placeholder(rate_limit);
    }
    quota
}

fn drop_secondary_window_placeholder(rate_limit: &mut Map<String, Value>) {
    let placeholder = rate_limit.get("secondary_window").is_some_and(|window| {
        window.is_null()
            || window
                .as_object()
                .is_some_and(secondary_window_is_placeholder)
    });
    if placeholder {
        rate_limit.remove("secondary_window");
    }
}

fn secondary_window_is_placeholder(window: &Map<String, Value>) -> bool {
    window.iter().all(|(field, value)| match field.as_str() {
        "used_percent" => value
            .as_f64()
            .is_some_and(|used_percent| used_percent.is_finite() && used_percent == 0.0),
        "limit_reached" => value.as_bool() == Some(false),
        _ => false,
    })
}

fn passive_rate_limit_snapshot(details: &RateLimitDetails) -> Option<Map<String, Value>> {
    // 响应头的窗口属于同一次上游观测；跨响应合并会制造不存在的额度窗口。
    let mut snapshot = Map::new();
    if let Some(allowed) = details.allowed {
        snapshot.insert("allowed".to_owned(), Value::Bool(allowed));
    }
    if let Some(limit_reached) = details.limit_reached {
        snapshot.insert("limit_reached".to_owned(), Value::Bool(limit_reached));
    }
    for (field, window) in [
        ("primary_window", details.primary),
        ("secondary_window", details.secondary),
    ] {
        let Some(window) = window else {
            continue;
        };
        snapshot.insert(
            field.to_owned(),
            Value::Object(passive_rate_limit_window(window)),
        );
    }
    (!snapshot.is_empty()).then_some(snapshot)
}

fn passive_rate_limit_window(window: RateLimitWindow) -> Map<String, Value> {
    let mut snapshot = Map::new();
    if let Some(number) = serde_json::Number::from_f64(window.used_percent) {
        snapshot.insert("used_percent".to_owned(), Value::Number(number));
    }
    if let Some(seconds) = window
        .window_minutes
        .and_then(|minutes| minutes.checked_mul(60))
    {
        snapshot.insert("limit_window_seconds".to_owned(), Value::from(seconds));
    }
    if let Some(reset_at) = window.reset_at {
        snapshot.insert("reset_at".to_owned(), Value::from(reset_at));
    }
    snapshot
}

pub(crate) fn response_used_quota_credits(parsed: &ParsedRateLimits) -> bool {
    // 只认本次响应的活动额度桶；其他桶触顶或仅有点数余额都不足以标记
    let active = parsed
        .active_limit
        .as_ref()
        .and_then(|key| parsed.limits.get(key));
    active.is_some_and(|limit| limit.limit_reached == Some(true) && limit.allowed == Some(false))
        && parsed
            .credits
            .as_ref()
            .is_some_and(snapshot::credits_available)
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;

    #[test]
    fn reset_polling_grace_fast_retry_and_backoff_preserve_normal_accounts() {
        let reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_900_000_000);
        let mono = Instant::now();
        for (exhausted, elapsed, last_elapsed, expected) in [
            (true, 9, None, false),
            (true, 10, None, true),
            (true, 39, Some(10), false),
            (true, 40, Some(10), true),
            (true, 300, Some(299), false),
            (true, 599, Some(299), true),
            (true, 10, Some(0), true),
            (false, 119, Some(0), false),
            (false, 120, Some(0), true),
            (false, 180, Some(120), false),
            (false, 1920, Some(120), true),
        ] {
            let quota = if exhausted {
                QuotaState::exhausted(
                    QuotaEvidence::UsageLimitReached,
                    reset - Duration::from_secs(60),
                    Some(reset),
                )
            } else {
                QuotaState::allowed(reset)
            };
            let account = ProviderAccount::new(
                ProviderAccountId::new("acct_polling").unwrap(),
                gateway_core::routing::ProviderKind::new("openai").unwrap(),
                "polling".to_owned(),
                Some("synthetic".to_owned()),
                "oauth".to_owned(),
                CredentialRevision::new(1).unwrap(),
                None,
            )
            .with_account_facts(true, CredentialState::Ready, quota, None, None);
            let mut state = CodexQuotaProjectionState::default();
            if let Some(last) = last_elapsed {
                state.last_periodic_refresh_at.insert(
                    account.id().clone(),
                    CodexQuotaRefreshAttempt {
                        monotonic_at: mono + Duration::from_secs(last),
                        wall_at: reset + Duration::from_secs(last),
                    },
                );
            }
            assert_eq!(
                periodic_quota_refresh_due(
                    &state,
                    &account,
                    Some(reset),
                    reset + Duration::from_secs(elapsed),
                    mono + Duration::from_secs(elapsed)
                ),
                expected,
                "exhausted={exhausted}, elapsed={elapsed}, last={last_elapsed:?}"
            );
        }
    }
}
