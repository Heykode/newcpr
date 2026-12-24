//! AttemptContext 驱动的 Codex 账号选择与 Redis lease port。

use gateway_core::account::AccountModelAccessMode;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use gateway_core::account::{
    AccountCandidate, AccountCapacitySnapshot, AccountEligibilityPolicy, AccountErrorReason,
    AccountFeedbackStats, AccountRuntimeSignals, AccountSchedulingBlocker, AccountSelectionContext,
    AccountSelector, AccountStatus, CredentialRevision, CredentialState, PreferredAccountSelection,
    ProviderAccount, ProviderAccountId, QuotaEvidence,
};
use gateway_core::engine::{AttemptContext, ClientReplayTrigger, ContinuationAttempt};
use gateway_core::provider_ports::{
    ProviderConcurrencyPool, ProviderCooldownPort, ProviderLeaseAcquisition, ProviderLeaseGuard,
    ProviderLeasePort, ProviderLeaseRequest, ProviderRefreshLeaseRequest,
    ProviderSchedulingLeaseRequest, ProviderSessionAffinityBinding, ProviderSessionAffinityKey,
    ProviderSessionAffinityPort, ProviderSessionAlias, ProviderSessionExclusionPort,
    ProviderSessionExclusions, ProviderStoreError,
};
use gateway_core::routing::{ProviderKind, UpstreamModelId};
use gateway_core::runtime::AccountConcurrencyHandle;
use gateway_protocol::request::Daybreak;
use secrecy::ExposeSecret;
use thiserror::Error;
use url::Url;

use super::affinity::{CODEX_ROOT_SESSION_TTL, CodexSessionAffinity, SESSION_AFFINITY_TIMEOUT};
use super::catalog::{CatalogContent, CodexCredentialCatalogService};
use super::cookie::CodexCookiePolicy;
use super::quota::CodexCredentialQuotaService;
use super::recovery_feedback::RecoveryFeedback;
use super::refresh::refresh_recovery_deadline;
use super::repository::{
    CodexCredentialRepository, CookieDataUpdate, CredentialRepositoryError,
    only_quota_observation_advanced,
};
use super::security::CodexRuntimeAuthentication;
use super::types::{
    CODEX_AUTHENTICATION_KIND_OAUTH, CodexCookie, CodexCookieCaptureOutcome, RuntimeCodexCookie,
};

mod admission;
mod capacity_wait;
mod model_eligibility;
mod projection;

pub use capacity_wait::AccountWaitFailure;

const MAX_ACCOUNT_SNAPSHOT_RETRIES: usize = 3;
const CYBER_POLICY_TIMEOUT: Duration = Duration::from_millis(100);
const CYBER_POLICY_SESSION_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexAccountFailure {
    /// The upstream spend cap forbids retries and account switching.
    SpendLimitExceeded,
    /// Access token 已被上游明确判定为过期或失效。
    CredentialExpired,
    /// 账号需要完成身份验证后才能继续使用。
    IdentityVerificationRequired,
    /// 账号、workspace 或 organization 已被封禁或停用。
    Banned,
    /// 账号信用额度已耗尽。
    QuotaExhausted,
    /// 当前用量窗口已耗尽；到重置时间后可自动恢复。
    UsageLimitExhausted {
        /// 上游返回的窗口绝对重置时刻。
        reset_at: Option<SystemTime>,
        window_minutes: Option<u16>,
    },
    /// 账号触发临时用量限制。
    RateLimited {
        /// 上游明确返回的最短冷却时长。
        retry_after: Option<Duration>,
    },
    /// Cloudflare challenge 要求账号进入递增冷却。
    CloudflareChallenge {
        /// 上游明确返回的最短冷却时长。
        retry_after: Option<Duration>,
    },
    /// Cloudflare 对当前上游路径返回空 404。
    CloudflarePathBlocked,
}

#[derive(Debug, Clone, Copy)]
enum CookieRecovery {
    ExpireAt(SystemTime),
    Clear,
}

pub struct SelectCodexCredential<'a> {
    pub upstream_model: &'a str,
    pub request_url: &'a Url,
    pub attempt: &'a AttemptContext,
    pub session_affinity_key: Option<&'a ProviderSessionAffinityKey>,
    pub guardian: bool,
}

pub(crate) struct SelectCodexProviderEndpointCredential<'a> {
    pub request_url: &'a Url,
    pub attempt: &'a AttemptContext,
    pub session_affinity: Option<&'a CodexSessionAffinity>,
    /// 本端点的上游模型；提供后按账号模型权限过滤候选（如 live 语音）。
    pub upstream_model: Option<&'a str>,
    pub image_request: bool,
    pub search_request: bool,
    pub media_access: Option<super::MediaAccess>,
    pub file_account: Option<&'a ProviderAccountId>,
    /// 本端点只接受 OAuth 凭据时排除 API Key 账号，避免混合池选中后必然失败。
    pub requires_oauth: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResponsesEligibility {
    FullInput,
    WebSocket,
}

struct CredentialSelectionInput<'a> {
    daybreak: Option<Daybreak>,
    upstream_model: Option<&'a str>,
    responses_model: bool,
    eligibility: ResponsesEligibility,
    transport_by_revision:
        Mutex<HashMap<ProviderAccountId, (CredentialRevision, super::ResponsesTransport)>>,
    image_request: bool,
    search_request: bool,
    media_access: Option<super::MediaAccess>,
    file_account: Option<&'a ProviderAccountId>,
    requires_oauth: bool,
    request_url: &'a Url,
    attempt: &'a AttemptContext,
    session_affinity_key: Option<&'a ProviderSessionAffinityKey>,
    session_affinity_observation: Option<&'a CodexSessionAffinity>,
    cache_preference_disabled: std::sync::atomic::AtomicBool,
    image_borrowing: std::sync::atomic::AtomicBool,
    guardian: bool,
}

impl CredentialSelectionInput<'_> {
    fn prefer_paid_discovery(
        &self,
        candidates: &[AccountCandidate],
        context: &mut AccountSelectionContext,
    ) {
        if self.media_access != Some(super::MediaAccess::Discovery)
            || context.preferred_account.is_some()
        {
            return;
        }
        let mut paid = context.clone();
        paid.excluded_accounts.extend(
            candidates
                .iter()
                .filter(|c| !super::MediaAccess::PaidOAuth.allows(&c.account))
                .map(|c| c.account.id().clone()),
        );
        context.preferred_account = AccountSelector
            .select(candidates, &paid)
            .map(|choice| choice.candidate().account.id().clone());
    }

    // 普通选号和等待重扫必须遵守相同的固定账号约束。文件归属不代表续接会话。
    fn pinned_account(
        &self,
        continuation: Option<&ProviderAccountId>,
    ) -> Result<Option<ProviderAccountId>, CredentialSelectionError> {
        let mut owners = [
            self.attempt.required_account(),
            continuation,
            self.file_account,
        ]
        .into_iter()
        .flatten();
        let Some(first) = owners.next() else {
            return Ok(None);
        };
        if owners.any(|owner| owner != first) {
            return Err(CredentialSelectionError::NoEligibleCredential);
        }
        Ok(Some(first.clone()))
    }

    fn is_cache_preference(&self) -> bool {
        self.session_affinity_observation
            .is_some_and(CodexSessionAffinity::is_cache_preference)
    }

    fn discard_optional_cache_preference(&self) -> bool {
        let optional = self.is_cache_preference()
            && self.attempt.account_selection_policy().account_affinity()
                == gateway_core::account::AccountAffinity::Preferred;
        if optional {
            self.cache_preference_disabled
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        optional
    }

    fn affinity_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.session_affinity_key.filter(|_| {
            !self
                .cache_preference_disabled
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    }

    fn probes_after_queue_timeout(&self) -> bool {
        self.attempt.continuation_attempt()
            == ContinuationAttempt::RotateForClientReplay(ClientReplayTrigger::AccountQueueTimeout)
    }

    fn follows_root(&self) -> bool {
        !self
            .image_borrowing
            .load(std::sync::atomic::Ordering::Relaxed)
            && self.attempt.account_selection_policy().account_affinity()
                == gateway_core::account::AccountAffinity::Strict
            && !self.attempt.is_diagnostic_required_account()
            && self.attempt.required_account().is_none()
            && matches!(
                self.attempt.continuation_attempt(),
                ContinuationAttempt::None | ContinuationAttempt::ReplayAny
            )
            && self
                .session_affinity_observation
                .is_some_and(CodexSessionAffinity::follow_only)
    }

    fn reserved_concurrency(&self) -> u32 {
        if self.guardian
            && !self.attempt.is_quality_check()
            && !self.attempt.is_diagnostic_required_account()
        {
            self.attempt
                .account_selection_policy()
                .openai_guardian_reserved_concurrency()
        } else {
            0
        }
    }

    fn concurrency_pool(&self) -> ProviderConcurrencyPool {
        if self.reserved_concurrency() > 0 {
            ProviderConcurrencyPool::Reserved
        } else {
            ProviderConcurrencyPool::Shared
        }
    }
}

#[derive(Clone)]
pub(crate) struct CodexCyberPolicyScope {
    key: ProviderSessionAffinityKey,
    state: Option<ProviderSessionExclusions>,
}

fn session_policy_excludes_all(
    scope: Option<&CodexCyberPolicyScope>,
    candidates: &[AccountCandidate],
    pinned: Option<&ProviderAccountId>,
) -> bool {
    let Some(state) = scope.and_then(|scope| scope.state.as_ref()) else {
        return false;
    };
    let mut effective = candidates
        .iter()
        .filter(|candidate| pinned.is_none_or(|id| candidate.account.id() == id));
    effective.next().is_some_and(|first| {
        state.excluded_accounts().contains(first.account.id())
            && effective.all(|candidate| state.excluded_accounts().contains(candidate.account.id()))
    })
}

pub struct CodexCredentialSelector {
    provider_kind: ProviderKind,
    repository: CodexCredentialRepository,
    leases: Arc<dyn ProviderLeasePort>,
    session_affinity: Arc<dyn ProviderSessionAffinityPort>,
    session_exclusions: Arc<dyn ProviderSessionExclusionPort>,
    quota: Arc<CodexCredentialQuotaService>,
    catalog: Arc<CodexCredentialCatalogService>,
    cooldowns: Arc<dyn ProviderCooldownPort>,
    cookie_policy: CodexCookiePolicy,
    recovery_feedback: Mutex<RecoveryFeedback>,
    account_feedback: Arc<AccountFeedbackStats>,
    account_concurrency: AccountConcurrencyHandle,
    scheduling_projection: super::scheduling_projection::SchedulingProjectionCache,
}

enum ExpiryUpdate {
    Recorded,
    WakeRefresh,
    RetrySnapshot,
}

enum SessionAffinityLookup {
    Missing,
    Bound(ProviderSessionAffinityBinding),
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AffinityEscapeReason {
    HardUnavailable,
    QuotaExhausted,
    Cooldown,
    LeaseSaturated,
    HigherPriority,
    PinnedAccount,
    SelectionInvariant,
}

impl AffinityEscapeReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::HardUnavailable => "hard_unavailable",
            Self::QuotaExhausted => "quota_exhausted",
            Self::Cooldown => "cooldown",
            Self::LeaseSaturated => "lease_saturated",
            Self::HigherPriority => "higher_priority",
            Self::PinnedAccount => "pinned_account",
            Self::SelectionInvariant => "selection_invariant",
        }
    }
}

#[derive(Debug, Default)]
enum AffinitySelectionState {
    #[default]
    Unbound,
    Preferred(ProviderSessionAffinityBinding),
    Escaped(ProviderSessionAffinityBinding, AffinityEscapeReason),
}

#[derive(Debug, Default)]
struct AffinitySelection {
    state: AffinitySelectionState,
    inherited: bool,
}

impl AffinitySelection {
    fn preferred(binding: ProviderSessionAffinityBinding) -> Self {
        Self {
            state: AffinitySelectionState::Preferred(binding),
            inherited: false,
        }
    }

    fn escaped(binding: ProviderSessionAffinityBinding, reason: AffinityEscapeReason) -> Self {
        Self {
            state: AffinitySelectionState::Escaped(binding, reason),
            inherited: false,
        }
    }

    fn bound_account(&self) -> Option<&ProviderAccountId> {
        self.bound_binding()
            .map(ProviderSessionAffinityBinding::account_id)
    }

    fn bound_binding(&self) -> Option<&ProviderSessionAffinityBinding> {
        match &self.state {
            AffinitySelectionState::Preferred(binding)
            | AffinitySelectionState::Escaped(binding, _) => Some(binding),
            AffinitySelectionState::Unbound => None,
        }
    }

    fn preferred_account(&self) -> Option<&ProviderAccountId> {
        match &self.state {
            AffinitySelectionState::Preferred(binding) => Some(binding.account_id()),
            _ => None,
        }
    }

    fn escape_reason(&self) -> Option<AffinityEscapeReason> {
        match &self.state {
            AffinitySelectionState::Escaped(_, reason) => Some(*reason),
            _ => None,
        }
    }

    fn escape(&mut self, reason: AffinityEscapeReason) {
        if let AffinitySelectionState::Preferred(_) = &self.state
            && let AffinitySelectionState::Preferred(binding) = std::mem::take(&mut self.state)
        {
            self.state = AffinitySelectionState::Escaped(binding, reason);
        }
    }
    fn observe_preferred_selection(&mut self, selection: PreferredAccountSelection) {
        match selection {
            PreferredAccountSelection::Hit => {}
            PreferredAccountSelection::Blocked(AccountSchedulingBlocker::ConcurrencyLimit) => {
                self.escape(AffinityEscapeReason::LeaseSaturated);
            }
            PreferredAccountSelection::Blocked(AccountSchedulingBlocker::RequestInterval) => {
                self.escape(AffinityEscapeReason::Cooldown);
            }
            PreferredAccountSelection::Blocked(AccountSchedulingBlocker::LowerWeight) => {
                self.escape(AffinityEscapeReason::HigherPriority);
            }
            PreferredAccountSelection::Blocked(
                AccountSchedulingBlocker::LocalAvailability
                | AccountSchedulingBlocker::Excluded
                | AccountSchedulingBlocker::OutsideClientScope,
            )
            | PreferredAccountSelection::Missing => {
                self.escape(AffinityEscapeReason::HardUnavailable);
            }
            PreferredAccountSelection::NotRequested => {
                self.escape(AffinityEscapeReason::SelectionInvariant);
            }
        }
    }

    fn observe_lease_busy(&mut self, account_id: &ProviderAccountId) {
        if self.preferred_account() == Some(account_id) {
            self.escape(AffinityEscapeReason::LeaseSaturated);
        }
    }

    fn telemetry(
        &self,
        selected_account: &ProviderAccountId,
        cache_preference: bool,
    ) -> AffinityTelemetry {
        AffinityTelemetry {
            affinity_hit: !self.inherited && self.preferred_account() == Some(selected_account),
            escape_reason: self.escape_reason(),
            account_switch: !cache_preference
                && self
                    .bound_account()
                    .is_some_and(|bound| bound != selected_account),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AffinityTelemetry {
    affinity_hit: bool,
    escape_reason: Option<AffinityEscapeReason>,
    account_switch: bool,
}

impl CodexCredentialSelector {
    pub(crate) fn affinity_store(&self) -> (ProviderKind, Arc<dyn ProviderSessionAffinityPort>) {
        (self.provider_kind.clone(), self.session_affinity.clone())
    }

    #[must_use]
    // 选择器显式持有各能力边界，避免把 Provider 私有服务重新包装成通用容器。
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        provider_kind: ProviderKind,
        repository: CodexCredentialRepository,
        leases: Arc<dyn ProviderLeasePort>,
        session_affinity: Arc<dyn ProviderSessionAffinityPort>,
        session_exclusions: Arc<dyn ProviderSessionExclusionPort>,
        quota: Arc<CodexCredentialQuotaService>,
        catalog: Arc<CodexCredentialCatalogService>,
        cooldowns: Arc<dyn ProviderCooldownPort>,
        account_feedback: Arc<AccountFeedbackStats>,
        cookie_policy: CodexCookiePolicy,
    ) -> Self {
        Self {
            provider_kind,
            repository,
            leases,
            session_affinity,
            session_exclusions,
            quota,
            catalog,
            cooldowns,
            cookie_policy,
            recovery_feedback: Mutex::default(),
            account_feedback,
            account_concurrency: AccountConcurrencyHandle::default(),
            scheduling_projection: Default::default(),
        }
    }

    /// Attach the existing runtime publication; request snapshots never publish limits.
    #[must_use]
    pub fn with_account_concurrency(mut self, handle: AccountConcurrencyHandle) -> Self {
        self.account_concurrency = handle;
        self
    }

    fn quota_error(
        &self,
        candidates: &[AccountCandidate],
        excluded: &BTreeSet<ProviderAccountId>,
        context: &AccountSelectionContext,
    ) -> CredentialSelectionError {
        let reset_at = candidates
            .iter()
            .filter(|c| !excluded.contains(c.account.id()) && context.allows_shift(c))
            .filter(|c| {
                context
                    .account_scope
                    .as_ref()
                    .is_none_or(|scope| scope.allows(c.account.id()))
            })
            .filter_map(|c| self.quota.exhausted_reset_at(&c.account))
            .filter(|at| *at > context.now)
            .min();
        CredentialSelectionError::QuotaExhausted { reset_at }
    }

    fn account_in_scope(
        &self,
        account: &ProviderAccount,
        request: &CredentialSelectionInput<'_>,
    ) -> bool {
        let upstream = Self::request_upstream(account, request);
        account.provider() == &self.provider_kind
            && upstream == gateway_core::account::ResponsesUpstream::Codex
            && account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
            && !request.upstream_model.is_some_and(super::requires_api_key)
            && request
                .media_access
                .is_none_or(|access| access.allows(account))
            && (!(request.image_request || request.requires_oauth)
                || !account
                    .plan_type()
                    .is_some_and(|plan| plan.trim().eq_ignore_ascii_case("free")))
            && request
                .attempt
                .provider_route()
                .is_none_or(|route| route == upstream.as_str())
            && (request.attempt.is_diagnostic_required_account()
                || request.attempt.account_scope().is_some_and(|scope| {
                    match (
                        request.image_request
                            || request.search_request
                            || request.media_access.is_some(),
                        request.upstream_model,
                    ) {
                        (_, Some(model)) => scope.allows_model(account.id(), model),
                        (true, None) => scope.allows_unidentified_model(account.id()),
                        (false, None) => scope.allows(account.id()),
                    }
                }))
    }

    fn request_upstream(
        account: &ProviderAccount,
        request: &CredentialSelectionInput<'_>,
    ) -> gateway_core::account::ResponsesUpstream {
        if request.attempt.is_native_quality_probe() {
            gateway_core::account::ResponsesUpstream::Codex
        } else if request.image_request {
            account.responses_upstream()
        } else if let Some(model) = request.upstream_model {
            account.responses_upstream_for_model(model)
        } else {
            gateway_core::account::ResponsesUpstream::Codex
        }
    }

    pub async fn select(
        &self,
        request: &SelectCodexCredential<'_>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        self.select_with_cyber_policy(request, None, None, ResponsesEligibility::FullInput, None)
            .await
    }

    pub(crate) async fn select_with_cyber_policy(
        &self,
        request: &SelectCodexCredential<'_>,
        cyber_policy_session_key: Option<&ProviderSessionAffinityKey>,
        session_affinity_observation: Option<&CodexSessionAffinity>,
        eligibility: ResponsesEligibility,
        daybreak: Option<Daybreak>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        let input = CredentialSelectionInput {
            daybreak,
            cache_preference_disabled: std::sync::atomic::AtomicBool::new(false),
            image_borrowing: std::sync::atomic::AtomicBool::new(false),
            upstream_model: Some(request.upstream_model),
            responses_model: true,
            eligibility,
            transport_by_revision: Mutex::default(),
            image_request: false,
            search_request: false,
            media_access: None,
            file_account: None,
            requires_oauth: false,
            request_url: request.request_url,
            attempt: request.attempt,
            session_affinity_key: request.session_affinity_key,
            session_affinity_observation,
            guardian: request.guardian,
        };
        self.select_inner(&input, cyber_policy_session_key).await
    }

    /// 为不属于 Responses 文本模型目录的 Provider 原生端点选择账号。
    ///
    /// 账号范围、健康度、配额、并发租约、cookie 与认证准备仍走同一套选择链路；
    /// 独立 Images、Search 和 Live 端点不套用 Responses 的目录资格。
    pub(crate) async fn select_for_provider_endpoint(
        &self,
        request: &SelectCodexProviderEndpointCredential<'_>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        let input = CredentialSelectionInput {
            daybreak: None,
            cache_preference_disabled: std::sync::atomic::AtomicBool::new(false),
            image_borrowing: std::sync::atomic::AtomicBool::new(false),
            upstream_model: request.upstream_model,
            responses_model: false,
            eligibility: ResponsesEligibility::FullInput,
            transport_by_revision: Mutex::default(),
            image_request: request.image_request,
            search_request: request.search_request,
            media_access: request.media_access,
            file_account: request.file_account,
            requires_oauth: request.requires_oauth,
            request_url: request.request_url,
            attempt: request.attempt,
            session_affinity_key: request.session_affinity.and_then(CodexSessionAffinity::key),
            session_affinity_observation: request.session_affinity,
            guardian: false,
        };
        self.select_inner(&input, None).await
    }

    async fn select_inner(
        &self,
        request: &CredentialSelectionInput<'_>,
        cyber_policy_session_key: Option<&ProviderSessionAffinityKey>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        let selection = async {
            if request.probes_after_queue_timeout() {
                // Keep the live limit and post-acquisition checks used by the original wait.
                return self
                    .select_with_capacity_wait(request, cyber_policy_session_key, None)
                    .await;
            }
            let first = self
                .select_unfrozen(request, cyber_policy_session_key, true, None)
                .await;
            match first {
                Err(CredentialSelectionError::AccountWait(
                    reason @ (AccountWaitFailure::QueueFull | AccountWaitFailure::Timeout),
                )) if !request.follows_root()
                    && request.attempt.required_account().is_none()
                    && request.file_account.is_none()
                    && matches!(
                        request.attempt.continuation_attempt(),
                        ContinuationAttempt::None
                            | ContinuationAttempt::ReplayAny
                            | ContinuationAttempt::RotateForClientReplay(_)
                    ) =>
                {
                    let rejection = match reason {
                        AccountWaitFailure::QueueFull => {
                            gateway_core::concurrency::QueueRejection::Full
                        }
                        _ => gateway_core::concurrency::QueueRejection::Timeout,
                    };
                    request
                        .attempt
                        .account_selection_policy()
                        .reselect_after_queue_rejection(
                            rejection,
                            request.attempt.deadline().remaining(),
                            |_| {
                                request.attempt.trace().record(
                                    "account.queue.reselect",
                                    serde_json::json!({"reason": rejection.to_string()}),
                                );
                                self.select_unfrozen(
                                    request,
                                    cyber_policy_session_key,
                                    false,
                                    Some(rejection),
                                )
                            },
                            |error| {
                                matches!(
                                    error,
                                    CredentialSelectionError::CapacityUnavailable { .. }
                                        | CredentialSelectionError::NoEligibleCredential
                                        | CredentialSelectionError::WebSocketUnavailable { .. }
                                        | CredentialSelectionError::QuotaExhausted { .. }
                                )
                            },
                        )
                        .await
                }
                result => result,
            }
        };
        let result = tokio::select! {
            biased;
            () = request.attempt.cancellation().cancelled() => Err(CredentialSelectionError::Cancelled),
            result = selection => result,
        }.and_then(|lease| {
            if request
                .attempt
                .freeze_provider_route(Self::request_upstream(lease.account(), request).as_str())
            {
                Ok(lease)
            } else {
                Err(CredentialSelectionError::NoEligibleCredential)
            }
        });
        result.map_err(|error| {
            if request.follows_root()
                && !matches!(
                    error,
                    CredentialSelectionError::SessionBound(_)
                        | CredentialSelectionError::ContinuationOwnerChanged
                        | CredentialSelectionError::SessionMigrationBlocked
                        | CredentialSelectionError::QuotaPolicyFiltered
                        | CredentialSelectionError::SessionPolicyRestricted
                )
            {
                CredentialSelectionError::SessionBound(Box::new(error))
            } else {
                error
            }
        })
    }

    async fn select_unfrozen(
        &self,
        request: &CredentialSelectionInput<'_>,
        cyber_policy_session_key: Option<&ProviderSessionAffinityKey>,
        allow_queue: bool,
        queue_rejection: Option<gateway_core::concurrency::QueueRejection>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        let diagnostic = request.attempt.is_diagnostic_required_account();
        if allow_queue
            && (request.attempt.request_tuning().account_busy_wait_enabled
                || request.attempt.is_quality_check())
            && !diagnostic
        {
            return self
                .select_with_capacity_wait(request, cyber_policy_session_key, None)
                .await;
        }
        let mut universe = None;
        let mut retry = 0;
        loop {
            let result = self
                .select_snapshot(
                    request,
                    cyber_policy_session_key,
                    &mut universe,
                    queue_rejection,
                )
                .await;
            if allow_queue
                && request.follows_root()
                && matches!(
                    result,
                    Err(CredentialSelectionError::NoEligibleCredential
                        | CredentialSelectionError::WebSocketUnavailable { .. }
                        | CredentialSelectionError::QuotaExhausted { .. }
                        | CredentialSelectionError::SessionPolicyRestricted
                        | CredentialSelectionError::QuotaPolicyFiltered
                        | CredentialSelectionError::CapacityUnavailable { .. })
                )
            {
                return self
                    .select_with_capacity_wait(request, cyber_policy_session_key, universe.as_ref())
                    .await;
            }
            if matches!(
                result,
                Err(CredentialSelectionError::AccountAdmissionChanged)
            ) {
                if request.attempt.cancellation().is_cancelled() {
                    return Err(CredentialSelectionError::Cancelled);
                }
                if request.attempt.deadline().is_elapsed() {
                    break;
                }
                tokio::task::yield_now().await;
                continue;
            }
            if !matches!(
                result,
                Err(CredentialSelectionError::AccountSnapshotChanged)
            ) {
                return result;
            }
            if retry == 3 {
                break;
            }
            retry += 1;
            request.attempt.trace().record(
                "account.snapshot_conflict",
                serde_json::json!({
                    "retryCount": retry, "maxRetries": 3,
                }),
            );
            if request.attempt.cancellation().is_cancelled() {
                return Err(CredentialSelectionError::Cancelled);
            }
            if request.attempt.deadline().is_elapsed() {
                break;
            }
        }
        Err(CredentialSelectionError::AccountSnapshotChanged)
    }

    async fn select_snapshot(
        &self,
        request: &CredentialSelectionInput<'_>,
        cyber_policy_session_key: Option<&ProviderSessionAffinityKey>,
        universe: &mut Option<BTreeSet<ProviderAccountId>>,
        queue_rejection: Option<gateway_core::concurrency::QueueRejection>,
    ) -> Result<CodexCredentialLease, CredentialSelectionError> {
        let diagnostic = request.attempt.is_diagnostic_required_account();
        let quality = request.attempt.is_quality_check();
        let mut projection = self.read_projection(request).await?;
        let mut accounts = match projection.owner() {
            Some(owner) => self
                .repository
                .store()
                .get_account(owner)
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
                .into_iter()
                .collect(),
            None => self.scoped_accounts(request).await?,
        };
        let quality_recovery = if request.attempt.is_quality_check()
            && let Some(required) = request.attempt.required_account()
        {
            self.repository
                .store()
                .quality_pause_is_owned(required)
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
        } else {
            false
        };
        // Only pinned diagnostics or verified quality recovery can load disabled rows.
        if (diagnostic || quality_recovery)
            && let Some(required) = request.attempt.required_account()
            && !accounts.iter().any(|account| account.id() == required)
            && let Some(account) = self
                .repository
                .store()
                .get_account(required)
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
        {
            accounts.push(account);
        }
        let mut accounts = accounts
            .into_iter()
            .filter(|account| self.account_in_scope(account, request))
            .collect::<Vec<_>>();
        let catalog_snapshot = self.retain_model_eligible(&mut accounts, request).await;
        let websocket_rejected = self
            .retain_transport_eligible(&mut accounts, request, None)
            .await?;
        for account in &mut accounts {
            let eligible_route = request.attempt.codex_quota_overdraft_eligible()
                && Self::request_upstream(account, request)
                    == gateway_core::account::ResponsesUpstream::Codex;
            if !eligible_route {
                *account = account.clone().with_codex_quota_overdraft_passed(false);
            }
        }
        let universe = universe.get_or_insert_with(|| {
            request
                .attempt
                .account_scope()
                .map(|scope| scope.allowed_account_ids().cloned().collect())
                .or_else(|| {
                    projection.candidates.as_deref().map(|candidates| {
                        candidates
                            .iter()
                            .map(|candidate| candidate.account.id().clone())
                            .collect()
                    })
                })
                .unwrap_or_else(|| {
                    accounts
                        .iter()
                        .map(|account| account.id().clone())
                        .collect()
                })
        });
        accounts.retain(|account| universe.contains(account.id()));
        if !diagnostic {
            self.quota.prepare_scheduling(&accounts).await;
        }
        let cooldowns = if diagnostic {
            Default::default()
        } else {
            self.scheduling_cooldowns(&accounts, request).await
        };
        let account_ids = accounts
            .iter()
            .map(|account| account.id().clone())
            .collect::<Vec<_>>();
        let (scheduling, planned_resets) = tokio::join!(
            self.leases.load_state_for_pool(
                request.attempt.client_api_key_ref(),
                &self.provider_kind,
                &account_ids,
                request.concurrency_pool(),
            ),
            self.planned_resets(request, &accounts, projection.candidates.is_some()),
        );
        let scheduling = scheduling?;
        let round_robin_cursor = scheduling.round_robin_cursor();
        let mut candidates = accounts
            .into_iter()
            .map(|account| {
                let health = self
                    .account_feedback
                    .scheduling_signals(&self.provider_kind, account.id());
                let mut signals = scheduling
                    .signals()
                    .get(account.id())
                    .cloned()
                    .unwrap_or(AccountRuntimeSignals {
                        shift_usage: None,
                        in_flight: 0,
                        recent_requests: 0,
                        last_started_at: None,
                        quota_reset_at: None,
                        quota_reset_windows: None,
                        quota_remaining_rank: None,
                        rate_limited_until: None,
                        failure_rate_basis_points: None,
                        first_output_latency_ms: None,
                    })
                    .with_provider_quota(self.quota.scheduling_signals(&account))
                    .with_rate_limit(cooldowns.limits.get(account.id()).copied())
                    .with_runtime_health(health.0, health.1);
                signals.recent_requests = self.account_feedback.recent_requests(
                    &self.provider_kind,
                    account.id(),
                    request.upstream_model,
                );
                let signals = quality_selection_signals(signals, quality);
                AccountCandidate {
                    account,
                    signals,
                    planned_weekly_reset: None,
                }
            })
            .collect::<Vec<_>>();
        if let Some(cached) = projection.candidates.as_ref() {
            let Some(current) = candidates.pop() else {
                self.invalidate_projection(&projection);
                return Err(CredentialSelectionError::AccountSnapshotChanged);
            };
            if cached
                .iter()
                .find(|candidate| candidate.account.id() == current.account.id())
                .is_none_or(|previous| {
                    !only_quota_observation_advanced(&previous.account, &current.account)
                })
            {
                self.invalidate_projection(&projection);
                return Err(CredentialSelectionError::AccountSnapshotChanged);
            }
            candidates = cached
                .iter()
                .map(|candidate| {
                    if candidate.account.id() == current.account.id() {
                        current.clone()
                    } else {
                        candidate.clone()
                    }
                })
                .collect();
            candidates.retain(|candidate| universe.contains(candidate.account.id()));
        } else {
            self.publish_projection(&projection, &candidates);
        }
        drop(projection.fill.take());
        for candidate in &mut candidates {
            candidate.planned_weekly_reset = planned_resets.get(candidate.account.id()).copied();
        }
        let continuation_account = match request.attempt.continuation_attempt() {
            ContinuationAttempt::Native => request
                .attempt
                .continuation()
                .and_then(gateway_core::engine::continuation::ContinuationBinding::pinned)
                .map(|continuation| continuation.account().clone()),
            ContinuationAttempt::ReplayOwner => request
                .attempt
                .account_state_owner()
                .filter(|owner| owner.provider() == &self.provider_kind)
                .map(|owner| owner.account().clone()),
            ContinuationAttempt::None
            | ContinuationAttempt::ReplayAny
            | ContinuationAttempt::RotateForClientReplay(_) => None,
        };
        let mut pinned_account = request.pinned_account(continuation_account.as_ref())?;
        let mut affinity = if diagnostic {
            AffinitySelection::default()
        } else {
            self.resolve_session_affinity(
                request,
                request
                    .session_affinity_observation
                    .filter(|_| pinned_account.is_none())
                    .and_then(CodexSessionAffinity::guardian_parent_preference_key),
                &candidates,
                SystemTime::now(),
                request.attempt.codex_quota_overdraft_eligible(),
                projection.key.as_ref().map(|_| projection.binding.as_ref()),
            )
            .await?
        };
        if request
            .attempt
            .account_selection_policy()
            .account_affinity()
            == gateway_core::account::AccountAffinity::Strict
            && affinity
                .bound_account()
                .zip(continuation_account.as_ref())
                .is_some_and(|(binding, owner)| binding != owner)
        {
            return Err(CredentialSelectionError::ContinuationOwnerChanged);
        }
        let image_primary = self
            .image_primary_to_keep(request, affinity.bound_account(), pinned_account.is_some())
            .await?;
        if !diagnostic
            && pinned_account.is_none()
            && request.follows_root()
            && image_primary.is_none()
        {
            pinned_account = affinity.bound_account().cloned();
        }
        let cyber_policy_scope = self
            .prepare_cyber_policy_scope(cyber_policy_session_key)
            .await;
        let mut excluded = request.attempt.excluded_accounts().clone();
        if !diagnostic {
            for candidate in &candidates {
                if request
                    .attempt
                    .excludes_proxy(candidate.account.outbound_proxy())
                {
                    excluded.insert(candidate.account.id().clone());
                }
                if candidate.account.quota_paused() {
                    if request
                        .attempt
                        .account_selection_policy()
                        .account_affinity()
                        == gateway_core::account::AccountAffinity::Strict
                        && request
                            .session_affinity_observation
                            .is_some_and(CodexSessionAffinity::follow_only)
                        && affinity.bound_account() == Some(candidate.account.id())
                    {
                        return Err(CredentialSelectionError::QuotaPolicyFiltered);
                    }
                    excluded.insert(candidate.account.id().clone());
                }
            }
        }
        if let Some(state) = cyber_policy_scope
            .as_ref()
            .and_then(|scope| scope.state.as_ref())
        {
            excluded.extend(state.excluded_accounts().iter().cloned());
        }
        if let Some(required) = pinned_account.as_ref() {
            for candidate in &candidates {
                if candidate.account.id() != required {
                    excluded.insert(candidate.account.id().clone());
                }
            }
        }
        // Keep the original request scope for the terminal quota-pool check.
        // Accounts temporarily excluded after a busy lease must not disappear
        // from the diagnosis, otherwise a saturated pool could be mislabeled
        // as permanently exhausted.
        let base_excluded = excluded.clone();
        if pinned_account
            .as_ref()
            .zip(affinity.bound_account())
            .is_some_and(|(pinned, bound)| pinned != bound)
        {
            affinity.escape(AffinityEscapeReason::PinnedAccount);
        }
        // Legacy migration and Guardian preferences are not bindings for this key.
        let observed_affinity_binding = if affinity.inherited {
            None
        } else {
            affinity.bound_binding().cloned()
        };
        let assignment_cursor = self
            .assignment_cursor(
                request,
                observed_affinity_binding.as_ref(),
                pinned_account.is_some(),
                image_primary.is_some(),
            )
            .await?;
        let round_robin_cursor = assignment_cursor.unwrap_or(round_robin_cursor);
        let mut shortest_retry = None;
        let mut capacity_unavailable = false;
        let policy = request.attempt.account_selection_policy();

        loop {
            let preferred = pinned_account
                .clone()
                .or_else(|| affinity.preferred_account().cloned());
            let mut context = AccountSelectionContext {
                waiting_counts: Default::default(),
                policy,
                now: SystemTime::now(),
                excluded_accounts: excluded.clone(),
                preferred_account: preferred.clone(),
                bound_session_account: continuation_account.clone().or_else(|| {
                    (!request.is_cache_preference())
                        .then(|| {
                            observed_affinity_binding
                                .as_ref()
                                .map(|b| b.account_id().clone())
                        })
                        .flatten()
                }),
                preferred_account_overrides_weight: true,
                round_robin_cursor: Self::session_round_robin_cursor(
                    request,
                    observed_affinity_binding.as_ref(),
                    round_robin_cursor,
                ),
                eligibility: if diagnostic {
                    request.attempt.account_eligibility()
                } else if quality_recovery {
                    AccountEligibilityPolicy::IgnoreQualityPause
                } else {
                    AccountEligibilityPolicy::Enforce
                },
                allow_codex_quota_overdraft: request.attempt.codex_quota_overdraft_eligible(),
                account_scope: request.attempt.account_scope().cloned(),
                reserved_concurrency: request.reserved_concurrency(),
            };
            context.prefer_retained_shift_owner(&candidates);
            if !diagnostic
                && !quality
                && continuation_account.as_ref().is_some_and(|id| {
                    candidates
                        .iter()
                        .find(|c| c.account.id() == id)
                        .is_some_and(|c| !context.allows_shift(c))
                })
            {
                return Err(CredentialSelectionError::ContinuationOwnerChanged);
            }
            let capacity = AccountSelector.capacity_snapshot(&candidates, &context);
            capacity_unavailable |= AccountSelector.has_busy_candidate(&candidates, &context);
            request.prefer_paid_discovery(&candidates, &mut context);
            let selection = AccountSelector.select(&candidates, &context);
            request
                .attempt
                .trace()
                .account_selection(&candidates, &context, selection.as_ref());
            if projection.candidates.is_some()
                && selection.as_ref().is_none_or(|selected| {
                    Some(selected.candidate().account.id()) != projection.owner()
                })
            {
                self.invalidate_projection(&projection);
                return Err(CredentialSelectionError::AccountSnapshotChanged);
            }
            let Some(selection) = selection else {
                let cooldown_retry = candidates
                    .iter()
                    .filter(|candidate| cooldowns.rate_limited.contains(candidate.account.id()))
                    .filter(|candidate| !context.excluded_accounts.contains(candidate.account.id()))
                    .filter(|candidate| {
                        context
                            .account_scope
                            .as_ref()
                            .is_none_or(|scope| scope.allows(candidate.account.id()))
                    })
                    .filter(|candidate| {
                        candidate
                            .account
                            .status_projection(context.now, candidate.signals.rate_limited_until)
                            .status
                            == AccountStatus::RateLimited
                    })
                    .filter_map(|candidate| candidate.signals.rate_limited_until)
                    .filter_map(|until| until.duration_since(context.now).ok())
                    .min();
                shortest_retry = minimum_duration(shortest_retry, cooldown_retry);
                let quota_exhausted = !diagnostic
                    && !quality
                    && cooldowns.pool_exhausted(&candidates, &base_excluded, context.now);
                return if capacity_unavailable || shortest_retry.is_some() {
                    Err(CredentialSelectionError::CapacityUnavailable {
                        retry_after: shortest_retry,
                    })
                } else if quota_exhausted && !websocket_rejected {
                    Err(self.quota_error(&candidates, &base_excluded, &context))
                } else if session_policy_excludes_all(
                    cyber_policy_scope.as_ref(),
                    &candidates,
                    pinned_account.as_ref(),
                ) {
                    Err(CredentialSelectionError::SessionPolicyRestricted)
                } else if websocket_rejected {
                    Err(CredentialSelectionError::WebSocketUnavailable { quota_exhausted })
                } else {
                    Err(CredentialSelectionError::NoEligibleCredential)
                };
            };
            affinity.observe_preferred_selection(selection.preferred());
            let account = &selection.candidate().account;
            let allows_account_state_mutation = context
                .eligibility
                .allows_account_state_mutation(account.enabled());
            // Snapshot conflicts must not consume capacity or the request interval.
            let (account, runtime) = match self.repository.reload_selected_credential(account).await
            {
                Ok(reloaded) => reloaded,
                Err(CredentialRepositoryError::InvalidCredentialData(_))
                    if pinned_account.is_none() =>
                {
                    if affinity.bound_account() == Some(account.id()) {
                        affinity.escape(AffinityEscapeReason::HardUnavailable);
                    }
                    excluded.insert(account.id().clone());
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if !diagnostic && account.quota_paused() {
                self.invalidate_projection(&projection);
                return Err(CredentialSelectionError::AccountSnapshotChanged);
            }
            // 凭据 revision 不变也可能在异步读取期间跨过到期时间或班次边界。
            context.now = SystemTime::now();
            let mut current = selection.candidate().clone();
            current.account = account.clone();
            if AccountSelector
                .select(std::slice::from_ref(&current), &context)
                .is_none()
            {
                if projection.candidates.is_some() {
                    self.invalidate_projection(&projection);
                    return Err(CredentialSelectionError::AccountSnapshotChanged);
                }
                excluded.insert(account.id().clone());
                continue;
            }
            match self
                .leases
                .try_acquire(ProviderLeaseRequest::Scheduling(
                    ProviderSchedulingLeaseRequest::new(
                        self.provider_kind.clone(),
                        account.id().clone(),
                        account.revision(),
                        quality_concurrency_limit(context.concurrency_limit(&account), quality),
                        policy.request_interval(),
                        request.attempt.deadline(),
                    )
                    .with_cancellation(request.attempt.cancellation().clone())
                    .with_detail(request.attempt.lease_detail(request.upstream_model))
                    .with_quality_check(quality)
                    .with_concurrency_pool(request.concurrency_pool()),
                ))
                .await?
            {
                ProviderLeaseAcquisition::Busy { retry_after } => {
                    if projection.candidates.is_some() {
                        self.invalidate_projection(&projection);
                        return Err(CredentialSelectionError::AccountSnapshotChanged);
                    }
                    capacity_unavailable = true;
                    affinity.observe_lease_busy(account.id());
                    shortest_retry = minimum_duration(shortest_retry, retry_after);
                    excluded.insert(account.id().clone());
                }
                ProviderLeaseAcquisition::Acquired(guard) => {
                    let current = self
                        .repository
                        .store()
                        .get_account(account.id())
                        .await
                        .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?;
                    if current
                        .as_ref()
                        .is_none_or(|current| !only_quota_observation_advanced(&account, current))
                    {
                        guard.release().await?;
                        self.invalidate_projection(&projection);
                        return Err(CredentialSelectionError::AccountSnapshotChanged);
                    }
                    let admitted = self
                        .admit_selected_session(
                            request,
                            observed_affinity_binding.as_ref(),
                            account.id(),
                            pinned_account.is_some(),
                            image_primary.as_ref(),
                            !diagnostic
                                && !quality
                                && observed_affinity_binding.as_ref().is_some_and(|binding| {
                                    candidates.iter().any(|candidate| {
                                        candidate.account.id() == binding.account_id()
                                            && !context.allows_shift(candidate)
                                    })
                                }),
                            queue_rejection,
                            assignment_cursor.filter(|_| {
                                selection.preferred() != PreferredAccountSelection::Hit
                            }),
                        )
                        .await?;
                    let Some(affinity_expected_binding) = admitted else {
                        guard.release().await?;
                        self.invalidate_projection(&projection);
                        return Err(CredentialSelectionError::AccountAdmissionChanged);
                    };
                    let affinity_telemetry =
                        affinity.telemetry(account.id(), request.is_cache_preference());
                    let affinity_observation = request.session_affinity_observation;
                    tracing::info!(
                        request_id = %request.attempt.request_id(),
                        attempt_index = request.attempt.attempt_index().get(),
                        rotation_strategy = policy.strategy().as_str(),
                        account_id = %account.id(),
                        affinity_hit = affinity_telemetry.affinity_hit,
                        affinity_inherited = affinity.inherited,
                        escape_reason = affinity_telemetry
                            .escape_reason
                            .map_or("", AffinityEscapeReason::as_str),
                        account_switch = affinity_telemetry.account_switch,
                        affinity_key_hash = affinity_observation
                            .map_or("", CodexSessionAffinity::key_hash),
                        affinity_anchor_source = affinity_observation
                            .map_or("", CodexSessionAffinity::anchor_source),
                        affinity_anchor = affinity_observation
                            .map_or("", CodexSessionAffinity::anchor),
                        session_id = affinity_observation
                            .and_then(CodexSessionAffinity::session_id)
                            .unwrap_or(""),
                        session_id_present = affinity_observation
                            .is_some_and(CodexSessionAffinity::session_id_present),
                        "OpenAI account selected"
                    );
                    if !diagnostic
                        && request
                            .session_affinity_observation
                            .is_some_and(CodexSessionAffinity::follow_only)
                        && request.attempt.required_account().is_none()
                        && !matches!(
                            request.attempt.continuation_attempt(),
                            ContinuationAttempt::Native | ContinuationAttempt::ReplayOwner
                        )
                        && let Some(key) = request.affinity_key()
                    {
                        self.verify_followed_root(key, &affinity_expected_binding)
                            .await?;
                    }
                    let cookies = runtime
                        .cookies
                        .into_iter()
                        .filter(|cookie| {
                            cookie
                                .expires_at
                                .is_none_or(|expires| expires > chrono::Utc::now())
                                && self.cookie_policy.may_replay(
                                    request.request_url,
                                    &cookie.domain,
                                    &cookie.path,
                                    cookie.host_only,
                                    cookie.secure,
                                )
                        })
                        .collect();
                    if !diagnostic
                        && let Some(observation) = request.session_affinity_observation
                        && !self
                            .remember_turn_alias(observation, policy.session_affinity_ttl())
                            .await?
                    {
                        guard.release().await?;
                        return Err(binding_unavailable());
                    }
                    if quality_recovery
                        && !self
                            .repository
                            .store()
                            .quality_pause_is_owned(account.id())
                            .await
                            .map_err(|source| {
                                CredentialSelectionError::Store(Some(source.into()))
                            })?
                    {
                        guard.release().await?;
                        self.invalidate_projection(&projection);
                        return Err(CredentialSelectionError::AccountSnapshotChanged);
                    }
                    return Ok(CodexCredentialLease {
                        catalog: catalog_snapshot
                            .as_ref()
                            .and_then(|s| s.account_content(&account)),
                        session_binding_ttl: policy.session_affinity_ttl(),
                        installation_id: runtime.installation_id,
                        account,
                        transport: runtime.transport,
                        authentication: runtime.authentication,
                        cookies,
                        cyber_policy_scope,
                        diagnostic,
                        allows_account_state_mutation,
                        affinity_telemetry,
                        guardian_parent_record_key: request
                            .session_affinity_observation
                            .and_then(CodexSessionAffinity::guardian_parent_record_key)
                            .cloned(),
                        capacity: capacity.map(AccountCapacitySnapshot::with_acquired_request),
                        guard,
                    });
                }
            }
        }
    }

    async fn planned_resets(
        &self,
        request: &CredentialSelectionInput<'_>,
        accounts: &[ProviderAccount],
        cached_projection: bool,
    ) -> BTreeMap<ProviderAccountId, SystemTime> {
        let policy = request.attempt.account_selection_policy();
        if cached_projection
            || accounts.len() < 2
            || request.attempt.is_diagnostic_required_account()
            || policy.strategy() != gateway_core::account::RotationStrategy::QuotaResetPriority
            || !policy.quota_reset_window_weights().includes_weekly()
        {
            return BTreeMap::new();
        }
        let ids = accounts
            .iter()
            .filter(|a| a.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH)
            .map(|a| a.id().clone())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return BTreeMap::new();
        }
        tokio::time::timeout(
            Duration::from_millis(50),
            self.repository.store().planned_weekly_resets(&ids),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
    }

    // 旧键可以提供真实的原账号，但 Guardian 的父账号只是调度偏好。
    async fn inherited_session_binding(
        &self,
        request: &CredentialSelectionInput<'_>,
    ) -> Result<Option<ProviderSessionAffinityBinding>, CredentialSelectionError> {
        let Some(affinity) = request.session_affinity_observation else {
            return Ok(None);
        };
        for key in [affinity.root_key(), affinity.migration_key()]
            .into_iter()
            .flatten()
        {
            if Some(key) == request.affinity_key() {
                continue;
            }
            match self.lookup_request_affinity(request, key).await {
                SessionAffinityLookup::Bound(binding) => return Ok(Some(binding)),
                SessionAffinityLookup::Unavailable => return Err(binding_unavailable()),
                SessionAffinityLookup::Missing => {}
            }
        }
        Ok(None)
    }

    async fn check_session_owner(
        &self,
        request: &CredentialSelectionInput<'_>,
        expected: Option<&ProviderSessionAffinityBinding>,
        fresh_accounts: &[ProviderAccount],
    ) -> Result<(), CredentialSelectionError> {
        let policy = request.attempt.account_selection_policy();
        if policy.migrate_session_on_account_loss()
            || request.is_cache_preference()
            || request.attempt.is_diagnostic_required_account()
        {
            return Ok(());
        }
        let inherited = if expected.is_none() {
            self.inherited_session_binding(request).await?
        } else {
            None
        };
        if gateway_core::provider_ports::session_migration_blocked(
            policy,
            &self.provider_kind,
            expected
                .or(inherited.as_ref())
                .map(ProviderSessionAffinityBinding::account_id),
            fresh_accounts,
            self.repository.store().as_ref(),
        )
        .await
        .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
        {
            return Err(CredentialSelectionError::SessionMigrationBlocked);
        }
        Ok(())
    }

    async fn resolve_session_affinity(
        &self,
        request: &CredentialSelectionInput<'_>,
        guardian_parent_preference_key: Option<&ProviderSessionAffinityKey>,
        candidates: &[AccountCandidate],
        now: SystemTime,
        allow_codex_quota_overdraft: bool,
        observed: Option<Option<&ProviderSessionAffinityBinding>>,
    ) -> Result<AffinitySelection, CredentialSelectionError> {
        if let Some(key) = request.affinity_key() {
            let lookup = match observed {
                Some(Some(binding)) => SessionAffinityLookup::Bound(binding.clone()),
                Some(None) => SessionAffinityLookup::Missing,
                None => self.lookup_request_affinity(request, key).await,
            };
            match lookup {
                SessionAffinityLookup::Bound(binding) => {
                    self.check_session_owner(request, Some(&binding), &[])
                        .await?;
                    return Ok(affinity_selection_for_bound_account(
                        binding,
                        candidates,
                        now,
                        allow_codex_quota_overdraft,
                    ));
                }
                SessionAffinityLookup::Missing => {}
                SessionAffinityLookup::Unavailable => return Err(binding_unavailable()),
            }
        }

        if let Some(binding) = self.inherited_session_binding(request).await? {
            self.check_session_owner(request, Some(&binding), &[])
                .await?;
            let mut inherited = affinity_selection_for_bound_account(
                binding,
                candidates,
                now,
                allow_codex_quota_overdraft,
            );
            inherited.inherited = true;
            return Ok(inherited);
        }

        if let Some(parent_key) = guardian_parent_preference_key {
            match self.lookup_session_affinity(parent_key).await {
                SessionAffinityLookup::Bound(binding) => {
                    let mut inherited = affinity_selection_for_bound_account(
                        binding,
                        candidates,
                        now,
                        allow_codex_quota_overdraft,
                    );
                    inherited.inherited = true;
                    return Ok(inherited);
                }
                SessionAffinityLookup::Unavailable | SessionAffinityLookup::Missing => {}
            }
        }

        Ok(AffinitySelection::default())
    }

    async fn lookup_request_affinity(
        &self,
        request: &CredentialSelectionInput<'_>,
        key: &ProviderSessionAffinityKey,
    ) -> SessionAffinityLookup {
        if request.affinity_key().is_none() && request.is_cache_preference() {
            return SessionAffinityLookup::Missing;
        }
        let lookup = self.lookup_session_affinity(key).await;
        if matches!(lookup, SessionAffinityLookup::Unavailable)
            && request.discard_optional_cache_preference()
        {
            SessionAffinityLookup::Missing
        } else {
            lookup
        }
    }

    pub(crate) async fn lookup_session_alias(
        &self,
        key: &ProviderSessionAffinityKey,
    ) -> Result<Option<ProviderSessionAlias>, ()> {
        match tokio::time::timeout(
            SESSION_AFFINITY_TIMEOUT,
            self.session_affinity.load_alias(&self.provider_kind, key),
        )
        .await
        {
            Ok(Ok(alias)) => Ok(alias),
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OpenAI turn alias read failed");
                Err(())
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = SESSION_AFFINITY_TIMEOUT.as_millis(),
                    "OpenAI turn alias read timed out"
                );
                Err(())
            }
        }
    }

    pub(crate) async fn validate_followed_turn_alias(
        &self,
        affinity: &CodexSessionAffinity,
    ) -> Result<(), CredentialSelectionError> {
        if affinity.follow_only()
            && let Some(key) = affinity.binding_key()
        {
            match self.lookup_session_affinity(key).await {
                SessionAffinityLookup::Bound(_) => {}
                // A retained alias names the session, not an account. Selection will
                // atomically claim a missing binding while preserving any winning owner.
                SessionAffinityLookup::Missing => {}
                SessionAffinityLookup::Unavailable => {
                    return Err(binding_unavailable());
                }
            }
        }
        Ok(())
    }

    async fn remember_turn_alias(
        &self,
        affinity: &CodexSessionAffinity,
        session_binding_ttl: Duration,
    ) -> Result<bool, CredentialSelectionError> {
        let Some(alias_key) = affinity.turn_alias_key() else {
            return Ok(true);
        };
        let Some(alias) = affinity.alias_record() else {
            return Ok(true);
        };
        let recorded = match tokio::time::timeout(
            SESSION_AFFINITY_TIMEOUT,
            self.session_affinity.bind_alias(
                &self.provider_kind,
                alias_key,
                &alias,
                session_binding_ttl,
            ),
        )
        .await
        {
            Ok(Ok(bound)) => bound,
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OpenAI turn alias write failed");
                return Err(binding_store_error(error));
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = SESSION_AFFINITY_TIMEOUT.as_millis(),
                    "OpenAI turn alias write timed out"
                );
                return Err(binding_unavailable());
            }
        };
        // Exact continuation ownership outranks this routing hint. Keep a conflicting
        // alias unchanged, but do not reject its independently authorized owner.
        Ok(recorded || !affinity.turn_alias_required())
    }

    pub(crate) async fn allows_bound_account_scope(
        &self,
        key: &ProviderSessionAffinityKey,
        scope: &gateway_core::routing::FrozenAccountScope,
    ) -> Result<bool, CredentialSelectionError> {
        match self.lookup_session_affinity(key).await {
            SessionAffinityLookup::Bound(binding) => Ok(scope.allows(binding.account_id())
                && scope
                    .directory()
                    .account(binding.account_id())
                    .is_some_and(|account| {
                        account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
                    })),
            SessionAffinityLookup::Missing => Ok(true),
            SessionAffinityLookup::Unavailable => Err(binding_unavailable()),
        }
    }

    async fn lookup_session_affinity(
        &self,
        key: &ProviderSessionAffinityKey,
    ) -> SessionAffinityLookup {
        match tokio::time::timeout(
            SESSION_AFFINITY_TIMEOUT,
            self.session_affinity.load_binding(&self.provider_kind, key),
        )
        .await
        {
            Ok(Ok(Some(binding))) => SessionAffinityLookup::Bound(binding),
            Ok(Ok(None)) => SessionAffinityLookup::Missing,
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OpenAI session affinity read failed");
                SessionAffinityLookup::Unavailable
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = SESSION_AFFINITY_TIMEOUT.as_millis(),
                    "OpenAI session affinity read timed out"
                );
                SessionAffinityLookup::Unavailable
            }
        }
    }

    async fn verify_followed_root(
        &self,
        key: &ProviderSessionAffinityKey,
        expected: &ProviderSessionAffinityBinding,
    ) -> Result<(), CredentialSelectionError> {
        match self.lookup_session_affinity(key).await {
            SessionAffinityLookup::Bound(current) if &current == expected => Ok(()),
            SessionAffinityLookup::Unavailable => Err(binding_unavailable()),
            SessionAffinityLookup::Bound(_) | SessionAffinityLookup::Missing => {
                Err(CredentialSelectionError::CapacityUnavailable {
                    retry_after: Some(Duration::from_millis(100)),
                })
            }
        }
    }

    async fn prepare_cyber_policy_scope(
        &self,
        key: Option<&ProviderSessionAffinityKey>,
    ) -> Option<CodexCyberPolicyScope> {
        let key = key?.clone();
        let state = match tokio::time::timeout(
            CYBER_POLICY_TIMEOUT,
            self.session_exclusions.load(&self.provider_kind, &key),
        )
        .await
        {
            Ok(Ok(state)) => state,
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OpenAI cyber policy state read failed open");
                None
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = CYBER_POLICY_TIMEOUT.as_millis(),
                    "OpenAI cyber policy state read timed out"
                );
                None
            }
        };
        Some(CodexCyberPolicyScope { key, state })
    }

    pub(crate) async fn record_cyber_policy_failure(
        &self,
        scope: Option<&CodexCyberPolicyScope>,
        account: &ProviderAccount,
    ) {
        let Some(scope) = scope else {
            return;
        };
        match tokio::time::timeout(
            CYBER_POLICY_TIMEOUT,
            self.session_exclusions.record_failure(
                &self.provider_kind,
                &scope.key,
                account.id(),
                CYBER_POLICY_SESSION_TTL,
            ),
        )
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(
                    account_id = %account.id(),
                    error = %error,
                    "OpenAI cyber policy exclusion write failed open"
                );
            }
            Err(_) => {
                tracing::warn!(
                    account_id = %account.id(),
                    timeout_ms = CYBER_POLICY_TIMEOUT.as_millis(),
                    "OpenAI cyber policy exclusion write timed out"
                );
            }
        }
    }

    pub(crate) async fn observe_cyber_policy_success(&self, scope: Option<&CodexCyberPolicyScope>) {
        let Some(scope) = scope.filter(|scope| scope.state.is_some()) else {
            return;
        };
        let Some(state) = scope.state.as_ref() else {
            return;
        };
        match tokio::time::timeout(
            CYBER_POLICY_TIMEOUT,
            self.session_exclusions
                .clear(&self.provider_kind, &scope.key, state.revision()),
        )
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OpenAI cyber policy exclusion clear failed open");
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = CYBER_POLICY_TIMEOUT.as_millis(),
                    "OpenAI cyber policy exclusion clear timed out"
                );
            }
        }
    }

    pub async fn record_failure(
        &self,
        account: &ProviderAccount,
        authentication: &CodexRuntimeAuthentication,
        failure: CodexAccountFailure,
        message: Option<String>,
    ) -> Result<(), CredentialSelectionError> {
        self.record_failure_inner(account, authentication, failure, message, false)
            .await
    }

    pub async fn record_diagnostic_failure(
        &self,
        account: &ProviderAccount,
        authentication: &CodexRuntimeAuthentication,
        failure: CodexAccountFailure,
        message: Option<String>,
    ) -> Result<(), CredentialSelectionError> {
        self.record_failure_inner(account, authentication, failure, message, true)
            .await
    }

    async fn record_failure_inner(
        &self,
        account: &ProviderAccount,
        authentication: &CodexRuntimeAuthentication,
        failure: CodexAccountFailure,
        message: Option<String>,
        diagnostic: bool,
    ) -> Result<(), CredentialSelectionError> {
        let now = SystemTime::now();
        let message = message.filter(|value| !value.trim().is_empty());
        match failure {
            CodexAccountFailure::CredentialExpired => {
                self.record_credential_expiry(account, authentication, now, message, diagnostic)
                    .await
            }
            CodexAccountFailure::IdentityVerificationRequired => {
                self.apply_credential_state(
                    account,
                    CredentialState::Invalid,
                    AccountErrorReason::AccountUnverified,
                    now,
                    message,
                    diagnostic,
                )
                .await
            }
            CodexAccountFailure::Banned => {
                self.apply_credential_state(
                    account,
                    CredentialState::Banned,
                    AccountErrorReason::AccountBanned,
                    now,
                    message,
                    diagnostic,
                )
                .await
            }
            CodexAccountFailure::QuotaExhausted => self
                .quota
                .record_confirmed_exhaustion(
                    account,
                    gateway_core::account::QuotaState::exhausted(
                        QuotaEvidence::PaymentRequired,
                        now,
                        None,
                    ),
                )
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into()))),
            CodexAccountFailure::SpendLimitExceeded => self
                .quota
                .record_confirmed_exhaustion(
                    account,
                    gateway_core::account::QuotaState::exhausted(
                        QuotaEvidence::ProviderDenied,
                        now,
                        None,
                    ),
                )
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into()))),
            CodexAccountFailure::UsageLimitExhausted {
                reset_at,
                window_minutes,
            } => self
                .quota
                .record_confirmed_exhaustion(
                    account,
                    gateway_core::account::QuotaState::exhausted(
                        QuotaEvidence::UsageLimitReached,
                        now,
                        reset_at,
                    )
                    .with_limit_window_minutes(window_minutes),
                )
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into()))),
            // 429：临时限流只写运行时冷却，不改变凭据或额度事实。
            CodexAccountFailure::RateLimited { retry_after } => {
                self.quota
                    .apply_rate_limit_429(account, retry_after, now)
                    .await
                    .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?;
                Ok(())
            }
            // Cloudflare 挑战：内存退避表（记录风险计数），不写账号事实。
            CodexAccountFailure::CloudflareChallenge { retry_after } => {
                let delay = self
                    .feedback()
                    .challenge_delay(account.id(), now, retry_after);
                let recovery = now
                    .checked_add(delay)
                    .map_or(CookieRecovery::Clear, CookieRecovery::ExpireAt);
                self.apply_cookie_recovery(account, recovery).await?;
                Ok(())
            }
            // Cloudflare 路径被封：连续超阈值才置 Invalid；否则内存退避。
            CodexAccountFailure::CloudflarePathBlocked => {
                if self.feedback().path_block_reached_limit(account.id(), now) {
                    self.apply_credential_state(
                        account,
                        CredentialState::Invalid,
                        AccountErrorReason::CredentialInvalid,
                        now,
                        message,
                        diagnostic,
                    )
                    .await?;
                }
                self.apply_cookie_recovery(account, CookieRecovery::Clear)
                    .await?;
                Ok(())
            }
        }
    }

    async fn record_credential_expiry(
        &self,
        sent: &ProviderAccount,
        authentication: &CodexRuntimeAuthentication,
        now: SystemTime,
        message: Option<String>,
        diagnostic: bool,
    ) -> Result<(), CredentialSelectionError> {
        // 空闲时保持到期写入与恢复标记先于 RT exchange；租约忙也不能丢弃 401
        let guard = if sent.has_refresh_token() {
            self.credential_mutation_guard(sent).await?
        } else {
            None
        };
        let mut account = std::borrow::Cow::Borrowed(sent);
        for _ in 0..=MAX_ACCOUNT_SNAPSHOT_RETRIES {
            match self
                .apply_credential_expiry(&account, now, message.clone(), diagnostic)
                .await
            {
                Ok(ExpiryUpdate::Recorded) => return Ok(()),
                Ok(ExpiryUpdate::WakeRefresh) => {
                    // Refresh takes this same lease. Drop would release it asynchronously.
                    if let Some(guard) = guard
                        && guard.release().await.is_err()
                    {
                        tracing::warn!("Failed to release credential lease before OAuth refresh");
                    }
                    self.repository.request_refresh();
                    return Ok(());
                }
                Ok(ExpiryUpdate::RetrySnapshot)
                | Err(CredentialSelectionError::AccountSnapshotChanged) => (),
                Err(error) => return Err(error),
            }
            // Cookie CAS 保留到期时间；若它先推进版本，只对仍是出站 AT 的新快照重试
            let Some(latest) = self
                .current_account_for_token(sent.id(), authentication, diagnostic)
                .await?
            else {
                return Ok(());
            };
            if latest.revision() == account.revision() {
                return Ok(());
            }
            account = std::borrow::Cow::Owned(latest);
        }
        Err(CredentialRepositoryError::RevisionConflict(None).into())
    }

    async fn apply_credential_expiry(
        &self,
        account: &ProviderAccount,
        now: SystemTime,
        message: Option<String>,
        diagnostic: bool,
    ) -> Result<ExpiryUpdate, CredentialSelectionError> {
        // RT 已确认失效后，同一凭据的资源服务 401 不能重新打开续期窗口。
        if account.credential_state() == CredentialState::Expired
            && account.last_error_reason() == Some(AccountErrorReason::CredentialExpired)
        {
            return Ok(ExpiryUpdate::Recorded);
        }
        let expires_at = account.access_token_expires_at().filter(|_| {
            account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
                && account.has_refresh_token()
        });
        let pending_refresh =
            expires_at.and_then(|_| self.feedback().pending_refresh(account.id(), now));
        if expires_at.is_some_and(|expiry| expiry > now)
            && pending_refresh.is_none_or(|rejected| rejected >= account.revision())
        {
            // 资源服务拒绝未到期的访问令牌不能证明 refresh token 失效
            // 让访问令牌到期并交给 OAuth 续期，条件写入不影响已轮换的凭据
            let expired = self
                .repository
                .store()
                .expire_access_token(account, now)
                .await
                .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?;
            if !expired {
                return Ok(ExpiryUpdate::RetrySnapshot);
            }
            self.feedback()
                .record_rejection(account.id(), account.revision(), now);
            tracing::info!(
                account_id = %account.id(),
                "OpenAI access token rejected before expiry; deferring to OAuth refresh"
            );
            return Ok(if pending_refresh.is_none() {
                ExpiryUpdate::WakeRefresh
            } else {
                ExpiryUpdate::Recorded
            });
        }
        let state = if expires_at.is_some_and(|expiry| expiry <= now)
            && refresh_recovery_deadline(expires_at).is_some_and(|deadline| deadline > now)
        {
            tracing::info!(
                account_id = %account.id(),
                access_token_expires_at = ?expires_at
                    .map(chrono::DateTime::<chrono::Utc>::from),
                recovery_deadline = ?refresh_recovery_deadline(expires_at)
                    .map(chrono::DateTime::<chrono::Utc>::from),
                "OpenAI access token expired; retaining account for bounded OAuth refresh recovery"
            );
            CredentialState::Ready
        } else {
            CredentialState::Expired
        };
        let message = if state == CredentialState::Ready {
            Some(
                message
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| "OpenAI access token expired".to_owned()),
            )
        } else {
            message
        };
        self.apply_credential_state(
            account,
            state,
            // NewCPR also refreshes Expired + AccessTokenExpired candidates. A terminal
            // second rejection must use the non-refreshable reason to stop that worker.
            if state == CredentialState::Ready {
                AccountErrorReason::AccessTokenExpired
            } else {
                AccountErrorReason::CredentialExpired
            },
            now,
            message,
            diagnostic,
        )
        .await?;
        if let Some(rejected) = pending_refresh {
            self.feedback()
                .record_rejection(account.id(), rejected, now);
        } else if state == CredentialState::Ready
            && account.last_error_reason() != Some(AccountErrorReason::AccessTokenExpired)
        {
            return Ok(ExpiryUpdate::WakeRefresh);
        }
        Ok(ExpiryUpdate::Recorded)
    }

    async fn apply_credential_state(
        &self,
        account: &ProviderAccount,
        credential_state: CredentialState,
        error_reason: AccountErrorReason,
        observed_at: SystemTime,
        message: Option<String>,
        diagnostic: bool,
    ) -> Result<(), CredentialSelectionError> {
        if diagnostic {
            self.repository
                .apply_diagnostic_state_with_reason(
                    account,
                    credential_state,
                    observed_at,
                    Some(error_reason),
                    message,
                )
                .await?;
        } else {
            self.repository
                .apply_state_with_reason(
                    account,
                    credential_state,
                    observed_at,
                    Some(error_reason),
                    message,
                )
                .await?;
        }
        Ok(())
    }

    pub async fn record_success(
        &self,
        account: &ProviderAccount,
        sent_revision: CredentialRevision,
        authentication: &CodexRuntimeAuthentication,
        request_started_at: SystemTime,
    ) {
        self.record_success_with_parent_binding(
            account,
            sent_revision,
            authentication,
            request_started_at,
            None,
            CODEX_ROOT_SESSION_TTL,
        )
        .await;
    }

    pub(crate) async fn record_success_with_parent_binding(
        &self,
        account: &ProviderAccount,
        sent_revision: CredentialRevision,
        authentication: &CodexRuntimeAuthentication,
        request_started_at: SystemTime,
        guardian_parent_record_key: Option<&ProviderSessionAffinityKey>,
        session_binding_ttl: Duration,
    ) {
        self.record_success_feedback(
            account,
            sent_revision,
            authentication,
            request_started_at,
            false,
        )
        .await;
        if let Some(parent_key) = guardian_parent_record_key {
            match tokio::time::timeout(
                SESSION_AFFINITY_TIMEOUT,
                self.session_affinity.bind(
                    &self.provider_kind,
                    parent_key,
                    account.id(),
                    session_binding_ttl,
                ),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(error = %error, "OpenAI Guardian parent affinity write failed open")
                }
                Err(_) => tracing::warn!(
                    timeout_ms = SESSION_AFFINITY_TIMEOUT.as_millis(),
                    "OpenAI Guardian parent affinity write timed out"
                ),
            }
        }
    }

    pub async fn record_diagnostic_success(
        &self,
        account: &ProviderAccount,
        sent_revision: CredentialRevision,
        authentication: &CodexRuntimeAuthentication,
        request_started_at: SystemTime,
    ) {
        self.record_success_feedback(
            account,
            sent_revision,
            authentication,
            request_started_at,
            true,
        )
        .await;
    }

    async fn record_success_feedback(
        &self,
        account: &ProviderAccount,
        sent_revision: CredentialRevision,
        authentication: &CodexRuntimeAuthentication,
        request_started_at: SystemTime,
        allow_disabled: bool,
    ) {
        let boundary = self
            .feedback()
            .success_boundary(account.id(), SystemTime::now());
        let Ok(current) = self.current_account(account.id()).await else {
            return;
        };
        if current.provider() != &self.provider_kind || (!allow_disabled && !current.enabled()) {
            return;
        }
        let same_revision = current.revision() == account.revision();
        if same_revision {
            self.restore_recoverable_account_state(&current, request_started_at, allow_disabled)
                .await;
        }
        let Some(through) = boundary else {
            return;
        };
        if !same_revision
            && !matches!(
                self.current_account_for_token(account.id(), authentication, allow_disabled)
                    .await,
                Ok(Some(_))
            )
        {
            return;
        }
        self.feedback()
            .confirm_success(account.id(), through, sent_revision);
    }

    async fn current_account_for_token(
        &self,
        account_id: &ProviderAccountId,
        authentication: &CodexRuntimeAuthentication,
        allow_disabled: bool,
    ) -> Result<Option<ProviderAccount>, CredentialSelectionError> {
        let sent = authentication.access_token();
        let loaded = self
            .repository
            .store()
            .load_current_credential(account_id)
            .await
            .map_err(|error| CredentialSelectionError::Store(Some(error.into())))?;
        let runtime = self.repository.decode_runtime_credential(&loaded)?;
        Ok(((allow_disabled || loaded.account.enabled())
            && std::mem::discriminant(&runtime.authentication)
                == std::mem::discriminant(authentication)
            && runtime.authentication.access_token().expose_secret() == sent.expose_secret())
        .then_some(loaded.account))
    }

    async fn restore_recoverable_account_state(
        &self,
        account: &ProviderAccount,
        request_started_at: SystemTime,
        allow_disabled: bool,
    ) {
        let current = account;
        // A successful response only proves the credential worked when this attempt
        // started. The store atomically rejects recovery over a later auth failure,
        // even if that failure arrives after the account reload above.
        let observed_at = request_started_at;
        if (allow_disabled || current.credential_state() != CredentialState::Ready)
            && let Err(error) = if allow_disabled {
                self.repository
                    .apply_diagnostic_state_with_reason(
                        current,
                        CredentialState::Ready,
                        observed_at,
                        None,
                        None,
                    )
                    .await
            } else {
                self.repository
                    .apply_state(current, CredentialState::Ready, observed_at)
                    .await
            }
        {
            if matches!(error, CredentialRepositoryError::RevisionConflict(_)) {
                tracing::debug!(
                    account_id = %account.id(),
                    "Skipped OpenAI credential recovery after a newer account observation"
                );
            } else {
                tracing::warn!(
                    account_id = %account.id(),
                    error = %error,
                    "OpenAI credential recovery after successful upstream response failed"
                );
            }
        }
        if let Err(error) = self
            .quota
            .record_successful_inference(current, SystemTime::now())
            .await
        {
            tracing::warn!(
                account_id = %account.id(),
                error = %error,
                "OpenAI quota recovery after successful upstream response failed"
            );
        }
    }

    pub async fn current_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<ProviderAccount, CredentialSelectionError> {
        self.repository
            .store()
            .get_account(account_id)
            .await
            .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
            .ok_or(CredentialSelectionError::InvalidCredential(None))
    }

    pub async fn capture_response_cookies(
        &self,
        account: &ProviderAccount,
        response_origin: &Url,
        headers: &[String],
    ) -> Result<CodexCookieCaptureOutcome, CredentialSelectionError> {
        if account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH {
            return Ok(CodexCookieCaptureOutcome {
                credential_revision: None,
                rejected: headers.len(),
            });
        }
        let parsed = self.cookie_policy.parse_response_headers(
            account.id().as_str(),
            account.revision().get(),
            response_origin,
            headers,
            chrono::Utc::now(),
        );
        if parsed.inputs.is_empty() {
            return Ok(CodexCookieCaptureOutcome {
                credential_revision: None,
                rejected: parsed.rejected,
            });
        }
        let Some(_guard) = self.credential_mutation_guard(account).await? else {
            return Ok(CodexCookieCaptureOutcome {
                credential_revision: None,
                rejected: parsed.rejected,
            });
        };
        let mut data = self.repository.cookie_data(account).await?;
        let cookies = data.cookies_mut();
        let previous = cookies.clone();
        for input in parsed.inputs {
            let scope = self.cookie_policy.validate_capture(
                &input.response_origin,
                input.domain_attribute.as_deref(),
                &input.name,
                &input.path,
            )?;
            let position = cookies.iter().position(|cookie| {
                cookie.name == input.name
                    && cookie.domain == scope.domain
                    && cookie.path == input.path
            });
            cookies.retain(|cookie| {
                !(cookie.name == input.name
                    && cookie.domain == scope.domain
                    && cookie.path == input.path)
            });
            if !input.delete {
                let cookie = CodexCookie {
                    name: input.name,
                    value: input.value.expose_secret().to_owned(),
                    domain: scope.domain,
                    path: input.path,
                    host_only: scope.host_only,
                    secure: input.secure,
                    expires_at: input.expires_at,
                };
                cookies.insert(position.unwrap_or(cookies.len()), cookie);
            }
        }
        if *cookies == previous {
            return Ok(CodexCookieCaptureOutcome {
                credential_revision: None,
                rejected: parsed.rejected,
            });
        }
        let revision = self.persist_cookie_data(data).await?;
        Ok(CodexCookieCaptureOutcome {
            credential_revision: Some(revision.get()),
            rejected: parsed.rejected,
        })
    }

    async fn persist_cookie_data(
        &self,
        data: CookieDataUpdate<'_>,
    ) -> Result<CredentialRevision, CredentialSelectionError> {
        let publication = self
            .catalog
            .begin_cookie_update(data.account())
            .map_err(|error| CredentialSelectionError::Store(Some(error.into())))?;
        let outcome = self.repository.compare_and_swap_cookie_data(data).await?;
        publication.committed(outcome);
        Ok(outcome.revision)
    }

    fn feedback(&self) -> std::sync::MutexGuard<'_, RecoveryFeedback> {
        self.recovery_feedback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Cookie 写回不能推进正在交换 RT 的凭据版本
    async fn credential_mutation_guard(
        &self,
        account: &ProviderAccount,
    ) -> Result<Option<Box<dyn ProviderLeaseGuard>>, CredentialSelectionError> {
        match self
            .leases
            .try_acquire(ProviderLeaseRequest::Refresh(
                ProviderRefreshLeaseRequest::new(account.id().clone(), account.revision()),
            ))
            .await
            .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
        {
            ProviderLeaseAcquisition::Acquired(guard) => Ok(Some(guard)),
            ProviderLeaseAcquisition::Busy { .. } => Ok(None),
        }
    }

    async fn apply_cookie_recovery(
        &self,
        account: &ProviderAccount,
        recovery: CookieRecovery,
    ) -> Result<(), CredentialSelectionError> {
        if account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH {
            return Ok(());
        }
        let Some(_guard) = self.credential_mutation_guard(account).await? else {
            return Ok(());
        };
        let mut data = self.repository.cookie_data(account).await?;
        if data.cookies_mut().is_empty() {
            return Ok(());
        }
        match recovery {
            CookieRecovery::ExpireAt(expires_at) => {
                let expires_at = chrono::DateTime::<chrono::Utc>::from(expires_at);
                for cookie in data.cookies_mut() {
                    cookie.expires_at = Some(
                        cookie
                            .expires_at
                            .map_or(expires_at, |current| current.min(expires_at)),
                    );
                }
            }
            CookieRecovery::Clear => data.cookies_mut().clear(),
        }
        self.persist_cookie_data(data).await?;
        Ok(())
    }
}

fn affinity_selection_for_bound_account(
    binding: ProviderSessionAffinityBinding,
    candidates: &[AccountCandidate],
    now: SystemTime,
    allow_codex_quota_overdraft: bool,
) -> AffinitySelection {
    let account_id = binding.account_id().clone();
    let Some(candidate) = candidates
        .iter()
        .find(|candidate| candidate.account.id() == &account_id)
    else {
        return AffinitySelection::escaped(binding, AffinityEscapeReason::HardUnavailable);
    };
    let status = candidate
        .account
        .status_projection(now, candidate.signals.rate_limited_until)
        .status;
    let status = if status == AccountStatus::QuotaExhausted
        && allow_codex_quota_overdraft
        && candidate.account.codex_quota_overdraft_passed()
        && candidate
            .signals
            .rate_limited_until
            .is_none_or(|until| until <= now)
    {
        AccountStatus::Normal
    } else {
        status
    };
    match status {
        AccountStatus::Normal => AffinitySelection::preferred(binding),
        AccountStatus::QuotaPaused
        | AccountStatus::QuotaExhausted
        | AccountStatus::RateLimited
        | AccountStatus::Disabled
        | AccountStatus::Error => {
            AffinitySelection::escaped(binding, affinity_unavailable_reason(candidate, now))
        }
    }
}

fn affinity_unavailable_reason(
    candidate: &AccountCandidate,
    now: SystemTime,
) -> AffinityEscapeReason {
    match candidate
        .account
        .status_projection(now, candidate.signals.rate_limited_until)
        .status
    {
        AccountStatus::QuotaExhausted => AffinityEscapeReason::QuotaExhausted,
        AccountStatus::RateLimited | AccountStatus::QuotaPaused => AffinityEscapeReason::Cooldown,
        AccountStatus::Normal => AffinityEscapeReason::SelectionInvariant,
        AccountStatus::Disabled | AccountStatus::Error => AffinityEscapeReason::HardUnavailable,
    }
}

impl fmt::Debug for CodexCredentialSelector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexCredentialSelector")
            .field("repository", &"ProviderAccountStore")
            .field("leases", &"ProviderLeasePort")
            .field("quota", &"CodexCredentialQuotaService")
            .field("cookie_policy", &self.cookie_policy)
            .finish()
    }
}

pub struct CodexCredentialLease {
    pub(crate) transport: crate::credential::ResponsesTransport,
    catalog: Option<Arc<CatalogContent>>,
    session_binding_ttl: Duration,
    account: ProviderAccount,
    authentication: CodexRuntimeAuthentication,
    cookies: Vec<RuntimeCodexCookie>,
    installation_id: String,
    cyber_policy_scope: Option<CodexCyberPolicyScope>,
    diagnostic: bool,
    allows_account_state_mutation: bool,
    affinity_telemetry: AffinityTelemetry,
    guardian_parent_record_key: Option<ProviderSessionAffinityKey>,
    capacity: Option<AccountCapacitySnapshot>,
    guard: Box<dyn ProviderLeaseGuard>,
}

impl CodexCredentialLease {
    pub(crate) fn advertises_standard_cyber(&self, model: &UpstreamModelId) -> bool {
        self.catalog
            .as_ref()
            .and_then(|catalog| catalog.model(model))
            .is_some_and(crate::transport::CodexCatalogModel::supports_standard_cyber)
    }

    pub(crate) fn advertises_tier(&self, model: &UpstreamModelId, tier: &str) -> bool {
        self.catalog
            .as_ref()
            .and_then(|c| c.model(model))
            .is_some_and(|entry| {
                entry
                    .metadata()
                    .service_tiers()
                    .iter()
                    .any(|item| item.id() == tier)
            })
    }

    pub(crate) fn lowest_reasoning_effort(&self, model: &UpstreamModelId) -> Option<&'static str> {
        let entry = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.model(model));
        let Some(entry) = entry.filter(|entry| {
            entry.capabilities().reasoning()
                != crate::transport::CodexCatalogCapabilityEvidence::Unknown
        }) else {
            return Some("none");
        };
        // 目录顺序不代表推理成本，明确不支持推理的模型不发送该参数
        let levels = entry.capabilities().reasoning_efforts();
        [
            "none",
            "minimal",
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent",
        ]
        .into_iter()
        .find(|effort| levels.iter().any(|level| level == effort))
    }

    pub(crate) fn should_replace_none_with_low(&self, model: &UpstreamModelId) -> bool {
        self.catalog
            .as_ref()
            .and_then(|c| c.model(model))
            .is_some_and(|entry| {
                let levels = entry.capabilities().reasoning_efforts();
                levels.iter().any(|level| level == "low")
                    && !levels.iter().any(|level| level == "none")
            })
    }

    pub(crate) async fn release(self) -> Result<(), CredentialSelectionError> {
        Ok(self.guard.release().await?)
    }

    pub(crate) const fn session_binding_ttl(&self) -> Duration {
        self.session_binding_ttl
    }

    #[must_use]
    pub const fn account(&self) -> &ProviderAccount {
        &self.account
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        self.account.id()
    }

    #[must_use]
    pub const fn authentication(&self) -> &CodexRuntimeAuthentication {
        &self.authentication
    }

    #[must_use]
    pub fn cookies(&self) -> &[RuntimeCodexCookie] {
        &self.cookies
    }

    #[must_use]
    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    #[must_use]
    pub(crate) const fn cyber_policy_scope(&self) -> Option<&CodexCyberPolicyScope> {
        self.cyber_policy_scope.as_ref()
    }

    /// 管理端诊断会回写账号级健康事实，但不会修改 `enabled`。
    #[must_use]
    pub(crate) const fn allows_account_state_mutation(&self) -> bool {
        self.allows_account_state_mutation
    }

    #[must_use]
    pub(crate) const fn is_diagnostic(&self) -> bool {
        self.diagnostic
    }

    #[must_use]
    pub const fn affinity_hit(&self) -> bool {
        self.affinity_telemetry.affinity_hit
    }

    #[must_use]
    pub const fn escape_reason(&self) -> Option<&'static str> {
        match self.affinity_telemetry.escape_reason {
            Some(reason) => Some(reason.as_str()),
            None => None,
        }
    }

    #[must_use]
    pub const fn account_switch(&self) -> bool {
        self.affinity_telemetry.account_switch
    }

    #[must_use]
    pub const fn capacity_snapshot(&self) -> Option<AccountCapacitySnapshot> {
        self.capacity
    }

    #[must_use]
    pub(crate) const fn guardian_parent_record_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.guardian_parent_record_key.as_ref()
    }
}

impl fmt::Debug for CodexCredentialLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexCredentialLease")
            .field("account", &self.account)
            .field("authentication", &"<redacted>")
            .field("cookies", &self.cookies)
            .field("installation_id", &"<pseudonymous>")
            .finish()
    }
}

fn binding_store_error(
    source: impl std::error::Error + Send + Sync + 'static,
) -> CredentialSelectionError {
    CredentialSelectionError::SessionBound(Box::new(CredentialSelectionError::Store(Some(
        gateway_core::error::ErrorSource::new(source),
    ))))
}

fn binding_unavailable() -> CredentialSelectionError {
    CredentialSelectionError::SessionBound(Box::new(CredentialSelectionError::Coordinator(None)))
}

#[derive(Debug, Error)]
pub enum CredentialSelectionError {
    #[error("session account binding cannot be bypassed: {0}")]
    SessionBound(#[source] Box<CredentialSelectionError>),
    #[error("native continuation owner no longer matches the session binding")]
    ContinuationOwnerChanged,
    #[error("Codex account wait unavailable: {0}")]
    AccountWait(AccountWaitFailure),
    #[error("{0} Timed out waiting for the session to switch accounts.")]
    IneligibleSessionAccountTimeout(&'static str),
    #[error("Codex account selection cancelled")]
    Cancelled,
    #[error("Codex pinned account selection failed: {source}")]
    PinnedAccount {
        source: Box<CredentialSelectionError>,
        owner_lost: bool,
    },
    #[error("no eligible Codex account")]
    NoEligibleCredential,
    #[error(
        "no available WebSocket account; compatible account quota exhausted: {quota_exhausted}"
    )]
    WebSocketUnavailable { quota_exhausted: bool },
    #[error("upstream safety policy temporarily excludes accounts for this session")]
    SessionPolicyRestricted,
    #[error("the original session account is unavailable and migration is disabled")]
    SessionMigrationBlocked,
    #[error("account quota policy prevents scheduling for this session")]
    QuotaPolicyFiltered,
    #[error("all eligible Codex accounts have exhausted their quota")]
    QuotaExhausted { reset_at: Option<SystemTime> },
    #[error("Codex account capacity is unavailable")]
    CapacityUnavailable { retry_after: Option<Duration> },
    #[error("Codex account data is invalid")]
    InvalidCredential(#[source] Option<gateway_core::error::ErrorSource>),
    #[error("Codex account changed repeatedly during selection")]
    AccountSnapshotChanged,
    #[error("account admission changed")]
    AccountAdmissionChanged,
    #[error("Codex account store is unavailable")]
    Store(#[source] Option<gateway_core::error::ErrorSource>),
    #[error("Codex account lease runtime is unavailable")]
    Coordinator(#[source] Option<gateway_core::error::ErrorSource>),
    #[error("Codex Cookie policy rejected the value")]
    CookiePolicy(#[source] Option<gateway_core::error::ErrorSource>),
}

impl From<CredentialRepositoryError> for CredentialSelectionError {
    fn from(error: CredentialRepositoryError) -> Self {
        match &error {
            CredentialRepositoryError::InvalidCredentialData(_) => {
                Self::InvalidCredential(Some(error.into()))
            }
            CredentialRepositoryError::RevisionConflict(_) => Self::AccountSnapshotChanged,
            CredentialRepositoryError::Store(_) => Self::Store(Some(error.into())),
        }
    }
}

impl From<ProviderStoreError> for CredentialSelectionError {
    fn from(error: ProviderStoreError) -> Self {
        Self::Coordinator(Some(error.into()))
    }
}

impl From<super::cookie::CookiePolicyError> for CredentialSelectionError {
    fn from(error: super::cookie::CookiePolicyError) -> Self {
        Self::CookiePolicy(Some(error.into()))
    }
}

fn minimum_duration(current: Option<Duration>, candidate: Option<Duration>) -> Option<Duration> {
    match (current, candidate) {
        (Some(current), Some(candidate)) => Some(current.min(candidate)),
        (Some(current), None) => Some(current),
        (None, candidate) => candidate,
    }
}

fn quality_selection_signals(
    mut signals: AccountRuntimeSignals,
    quality: bool,
) -> AccountRuntimeSignals {
    if quality {
        // Admin quality work must not be rejected because ordinary traffic
        // already filled the account's business concurrency.
        signals.in_flight = 0;
    }
    signals
}

fn quality_concurrency_limit(ordinary: NonZeroU32, quality: bool) -> NonZeroU32 {
    if quality { NonZeroU32::MAX } else { ordinary }
}

fn quality_interval_delay(
    quality: bool,
    interval_deadline: Option<SystemTime>,
    now: SystemTime,
) -> Option<Duration> {
    if !quality {
        return None;
    }
    interval_deadline.map(|deadline| {
        deadline
            .duration_since(now)
            .unwrap_or_default()
            .max(Duration::from_millis(1))
    })
}

impl From<gateway_core::concurrency::QueueRejection> for CredentialSelectionError {
    fn from(reason: gateway_core::concurrency::QueueRejection) -> Self {
        Self::AccountWait(match reason {
            gateway_core::concurrency::QueueRejection::Full => AccountWaitFailure::QueueFull,
            gateway_core::concurrency::QueueRejection::Timeout => AccountWaitFailure::Timeout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_interval_wait_is_scoped_and_handles_clock_boundaries() {
        let now = SystemTime::now();
        let deadline = now + Duration::from_millis(250);
        assert_eq!(quality_interval_delay(false, Some(deadline), now), None);
        assert_eq!(quality_interval_delay(true, None, now), None);
        assert_eq!(
            quality_interval_delay(true, Some(deadline), now),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            quality_interval_delay(true, Some(now), now),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            quality_interval_delay(true, Some(now - Duration::from_millis(1)), now),
            Some(Duration::from_millis(1))
        );
    }

    #[test]
    fn quality_selection_bypasses_only_business_concurrency() {
        let last_started_at = SystemTime::now();
        let ordinary = AccountRuntimeSignals {
            shift_usage: None,
            in_flight: 7,
            recent_requests: 0,
            last_started_at: Some(last_started_at),
            quota_reset_at: None,
            quota_reset_windows: None,
            quota_remaining_rank: None,
            rate_limited_until: None,
            failure_rate_basis_points: None,
            first_output_latency_ms: None,
        };
        let quality = quality_selection_signals(ordinary.clone(), true);
        assert_eq!(quality.in_flight, 0);
        assert_eq!(quality.last_started_at, Some(last_started_at));
        assert_eq!(
            quality_concurrency_limit(NonZeroU32::new(2).unwrap(), true),
            NonZeroU32::MAX
        );
        assert_eq!(quality_selection_signals(ordinary.clone(), false), ordinary);
        assert_eq!(
            quality_concurrency_limit(NonZeroU32::new(2).unwrap(), false).get(),
            2
        );
    }
}
