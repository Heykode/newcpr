//! xAI OAuth account 选择、Redis lease 与失败反馈。

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use gateway_core::account::{
    AccountCandidate, AccountCapacitySnapshot, AccountEligibilityPolicy, AccountFeedbackStats,
    AccountSelectionContext, AccountSelector, CredentialState, PreferredAccountSelection,
    ProviderAccount, ProviderAccountId, QuotaAccessState, QuotaEvidence, QuotaState,
    RotationStrategy,
};
use gateway_core::concurrency::{CapacityWait, ConcurrencyQueuePolicy, ConcurrencyWaitQueue};
use gateway_core::provider_ports::{
    ProviderAccountAdmission, ProviderCooldown, ProviderCooldownPort, ProviderCooldownScope,
    ProviderLeaseAcquisition, ProviderLeasePort, ProviderLeaseRequest,
    ProviderSchedulingLeaseRequest, ProviderScopedCooldown, ProviderSessionAffinityPort,
    ProviderSessionAffinityState, session_migration_blocked,
};
use gateway_core::routing::{ProviderKind, UpstreamModelId};

use super::catalog::{GrokCatalogScope, GrokCredentialCatalogCache, GrokCredentialQuotaService};
use super::repository::{GrokCredentialRepository, GrokCredentialRepositoryError};
use super::types::UpdateGrokCredentialState;
use crate::{
    GrokCredentialFailure, GrokCredentialFeedbackFuture, GrokSessionBinding, GrokSessionSelection,
    GrokSessionSelector, GrokSessionSelectorError, GrokSessionSelectorFuture, SecretValue,
    SelectedGrokSession,
};

const DEFAULT_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(2 * 60);
const MAX_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);
const STREAM_INTERRUPTION_COOLDOWN: Duration = Duration::from_secs(30);
const UNAUTHORIZED_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const ACCESS_DENIED_COOLDOWN: Duration = Duration::from_secs(30 * 60);
const PAYMENT_REQUIRED_COOLDOWN: Duration = Duration::from_secs(30 * 60);
const MODEL_CAPACITY_COOLDOWN: Duration = Duration::from_secs(3 * 60);
const EMPTY_UPSTREAM_COOLDOWN: Duration = Duration::from_secs(4 * 60);
const UPSTREAM_UNAVAILABLE_COOLDOWN: Duration = Duration::from_secs(2 * 60);
const MODEL_ACCESS_DENIED_COOLDOWN: Duration = Duration::from_secs(5 * 60);
const MODEL_QUOTA_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const MAX_MODEL_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeCooldownScope {
    Account,
    Model,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RuntimeCooldown {
    until: SystemTime,
    scope: RuntimeCooldownScope,
}

/// 仅经 Core account port、TTL catalog cache 和 Redis lease 选择一个 OAuth session。
pub struct GrokAccountSessionSelector {
    waiting: ConcurrencyWaitQueue<ProviderAccountId>,
    provider_kind: ProviderKind,
    repository: GrokCredentialRepository,
    catalog_cache: Arc<dyn GrokCredentialCatalogCache>,
    quota: Arc<GrokCredentialQuotaService>,
    scheduling: Arc<dyn ProviderLeasePort>,
    cooldowns: Arc<dyn ProviderCooldownPort>,
    account_feedback: Arc<AccountFeedbackStats>,
    session_affinity: Arc<dyn ProviderSessionAffinityPort>,
}

impl GrokAccountSessionSelector {
    #[must_use]
    // 各端口对应独立运行能力，避免为构造器另设一套端口集合
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        provider_kind: ProviderKind,
        repository: GrokCredentialRepository,
        catalog_cache: Arc<dyn GrokCredentialCatalogCache>,
        quota: Arc<GrokCredentialQuotaService>,
        scheduling: Arc<dyn ProviderLeasePort>,
        cooldowns: Arc<dyn ProviderCooldownPort>,
        account_feedback: Arc<AccountFeedbackStats>,
        session_affinity: Arc<dyn ProviderSessionAffinityPort>,
    ) -> Self {
        Self {
            waiting: scheduling.local_wait_queue(),
            provider_kind,
            repository,
            catalog_cache,
            quota,
            scheduling,
            cooldowns,
            account_feedback,
            session_affinity,
        }
    }

    async fn select_one(
        &self,
        request: GrokSessionSelection,
    ) -> Result<SelectedGrokSession, GrokSessionSelectorError> {
        let policy = request.account_selection_policy();
        let select = |queue| self.select_with_queue(&request, queue);
        match select(policy.queue_policy()).await {
            Err(GrokSessionSelectorError::QueueRejected(reason))
                if request.required_account().is_none() =>
            {
                policy
                    .reselect_after_queue_rejection(
                        reason,
                        request.deadline().remaining(),
                        select,
                        |err| {
                            matches!(
                                err,
                                GrokSessionSelectorError::CapacityUnavailable { .. }
                                    | GrokSessionSelectorError::NoEligibleSession
                                    | GrokSessionSelectorError::AccountCoolingDown { .. }
                                    | GrokSessionSelectorError::ModelCoolingDown { .. }
                            )
                        },
                    )
                    .await
            }
            result => result,
        }
    }

    async fn select_with_queue(
        &self,
        request: &GrokSessionSelection,
        queue_policy: ConcurrencyQueuePolicy,
    ) -> Result<SelectedGrokSession, GrokSessionSelectorError> {
        let mut waiting = CapacityWait::new(
            &self.waiting,
            queue_policy,
            request.deadline().at(),
            request.concurrency_wait_budget(),
        )
        .with_periodic_recheck(request.required_account().is_none());
        let diagnostic = request.eligibility().bypasses_local_eligibility();
        let scoped_ids = (!diagnostic).then(|| {
            request
                .account_scope()
                .allowed_account_ids()
                .filter(|id| {
                    request
                        .account_scope()
                        .directory()
                        .account(id)
                        .is_some_and(|entry| entry.provider_kind() == &self.provider_kind)
                })
                .filter(|id| {
                    request
                        .required_account()
                        .is_none_or(|required| required == *id)
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        'refresh: loop {
            if request.cancellation().is_cancelled() {
                return Err(GrokSessionSelectorError::Cancelled);
            }
            if request.deadline().is_elapsed() {
                return Err(GrokSessionSelectorError::DeadlineElapsed);
            }
            let quality_recovery = if request.eligibility()
                == AccountEligibilityPolicy::IgnoreQualityPause
                && let Some(required) = request.required_account()
            {
                self.repository
                    .quality_pause_is_owned(required)
                    .await
                    .map_err(|_| GrokSessionSelectorError::Unavailable)?
            } else {
                false
            };
            let accounts = if (diagnostic || quality_recovery)
                && let Some(required) = request.required_account()
            {
                self.repository
                    .account_by_id(required)
                    .await
                    .map_err(|_| GrokSessionSelectorError::Unavailable)?
                    .filter(|account| account.provider() == &self.provider_kind)
                    .into_iter()
                    .collect()
            } else {
                self.repository
                    .list_accounts_for_provider(scoped_ids.as_deref())
                    .await
                    .map_err(|_| GrokSessionSelectorError::Unavailable)?
            };
            let identity = request.affinity().filter(|_| !diagnostic);
            let affinity_key = identity
                .map(crate::GrokSessionAffinityKey::store_key)
                .transpose()
                .map_err(|_| GrokSessionSelectorError::Unavailable)?;
            let affinity = match affinity_key.as_ref() {
                Some(key) => Some(ProviderSessionAffinityState::new(
                    key,
                    self.session_affinity
                        .load_binding(&self.provider_kind, key)
                        .await
                        .map_err(|_| GrokSessionSelectorError::Unavailable)?,
                    request.account_selection_policy(),
                )),
                None => None,
            };
            // 相同开场内容可以复用缓存，原账号失效时仍可重新选号
            let session_account = affinity
                .as_ref()
                .and_then(ProviderSessionAffinityState::bound_account)
                .filter(|_| identity.is_some_and(crate::GrokSessionAffinityKey::is_explicit));
            if session_migration_blocked(
                request.account_selection_policy(),
                &self.provider_kind,
                session_account,
                &accounts,
                self.repository.store.as_ref(),
            )
            .await
            .map_err(|_| GrokSessionSelectorError::Unavailable)?
            {
                return Err(GrokSessionSelectorError::SessionMigrationBlocked);
            }
            let catalog_eligible = self.eligible_upstreams(request, accounts).await;
            if catalog_eligible.is_empty() {
                return Err(GrokSessionSelectorError::NoEligibleSession);
            }
            if !diagnostic {
                self.quota.prepare_scheduling(&catalog_eligible).await;
            }

            let account_ids = catalog_eligible
                .iter()
                .map(|account| account.id().clone())
                .collect::<Vec<_>>();
            let (scheduling, assignment_cursor) = tokio::try_join!(
                self.scheduling.load_state(
                    request.client_api_key_id(),
                    &self.provider_kind,
                    &account_ids,
                ),
                async {
                    if request.account_selection_policy().strategy() == RotationStrategy::RoundRobin
                        && request.required_account().is_none()
                    {
                        self.session_affinity
                            .round_robin_cursor(&self.provider_kind, request.client_api_key_id())
                            .await
                            .map(Some)
                    } else {
                        Ok(None)
                    }
                }
            )
            .map_err(|_| GrokSessionSelectorError::Unavailable)?;
            let runtime_cooldowns = if diagnostic {
                std::collections::BTreeMap::new()
            } else {
                self.runtime_cooldowns(&catalog_eligible, &account_ids, request.upstream_model())
                    .await
            };
            let mut candidates = catalog_eligible
                .into_iter()
                .filter(|account| !runtime_cooldowns.contains_key(account.id()))
                .map(|account| {
                    let health = self
                        .account_feedback
                        .scheduling_signals(&self.provider_kind, account.id());
                    let mut signals = scheduling
                        .signals()
                        .get(account.id())
                        .cloned()
                        .ok_or(GrokSessionSelectorError::Unavailable)?
                        .with_provider_quota(self.quota.scheduling_signals(&account))
                        .with_runtime_health(health.0, health.1);
                    signals.recent_requests = self.account_feedback.recent_requests(
                        &self.provider_kind,
                        account.id(),
                        Some(request.upstream_model().as_str()),
                    );
                    Ok(AccountCandidate {
                        account,
                        signals,
                        planned_weekly_reset: None,
                    })
                })
                .collect::<Result<Vec<_>, GrokSessionSelectorError>>()?;
            if let Some(required) = request.required_account() {
                candidates.retain(|candidate| candidate.account.id() == required);
            }

            let mut context = AccountSelectionContext {
                waiting_counts: Default::default(),
                policy: request.account_selection_policy(),
                now: SystemTime::now(),
                excluded_accounts: request.excluded_accounts().clone(),
                preferred_account: request.required_account().cloned(),
                bound_session_account: request
                    .continuation_owner
                    .as_ref()
                    .or(session_account)
                    .cloned(),
                preferred_account_overrides_weight: false,
                round_robin_cursor: assignment_cursor
                    .unwrap_or_else(|| scheduling.round_robin_cursor()),
                eligibility: if diagnostic {
                    request.eligibility()
                } else if quality_recovery {
                    AccountEligibilityPolicy::IgnoreQualityPause
                } else {
                    AccountEligibilityPolicy::Enforce
                },
                allow_codex_quota_overdraft: false,
                account_scope: (!diagnostic).then(|| Arc::clone(request.account_scope())),
                reserved_concurrency: 0,
            };
            if let Some(affinity) = &affinity {
                affinity.apply_preference(&mut context);
            }
            context.prefer_retained_shift_owner(&candidates);
            if !diagnostic
                && request.continuation_owner.as_ref().is_some_and(|owner| {
                    candidates
                        .iter()
                        .any(|c| c.account.id() == owner && !context.allows_shift(c))
                })
            {
                return Err(GrokSessionSelectorError::OffDutyContinuation);
            }
            let binding_eligible = affinity
                .as_ref()
                .is_some_and(|affinity| affinity.binding_eligible(&candidates, &context));
            let queue_candidates = candidates.clone();
            if candidates.len() == 1 || waiting.may_block() {
                candidates.retain(|candidate| waiting.can_try(candidate.account.id()));
            }
            let mut capacity_denied = false;
            let mut retry_after = None;
            let mut lease_rechecks = std::collections::BTreeMap::new();
            while let Some(selection) = AccountSelector.select(&candidates, &context) {
                if request.required_account().is_none()
                    && affinity
                        .as_ref()
                        .and_then(|affinity| {
                            affinity.wait_account(
                                &queue_candidates,
                                &context,
                                queue_policy.max_waiting > 0,
                            )
                        })
                        .is_some_and(|bound| bound != selection.candidate().account.id())
                {
                    capacity_denied = true;
                    break;
                }
                let selected = selection.candidate();
                let selected_id = selected.account.id().clone();
                if !waiting.can_try(&selected_id) {
                    candidates.retain(|candidate| waiting.can_try(candidate.account.id()));
                    continue;
                }
                let capacity = AccountSelector.capacity_snapshot(&candidates, &context);
                let selected_revision = selected.account.revision();
                let allows_account_state_mutation = context
                    .eligibility
                    .allows_account_state_mutation(selected.account.enabled());
                let lease = self
                    .scheduling
                    .try_acquire(ProviderLeaseRequest::Scheduling(
                        ProviderSchedulingLeaseRequest::new(
                            self.provider_kind.clone(),
                            selected_id.clone(),
                            selected_revision,
                            selected.account.effective_concurrency(
                                request
                                    .account_selection_policy()
                                    .max_concurrent_per_account(),
                            ),
                            request.account_selection_policy().request_interval(),
                            request.deadline(),
                        )
                        .with_rpm_limit(
                            request
                                .account_selection_policy()
                                .rpm_limit(&selected.account),
                        )
                        .with_cancellation(request.cancellation().clone()),
                    ))
                    .await
                    .map_err(|_| GrokSessionSelectorError::Unavailable)?;
                let guard = match lease {
                    ProviderLeaseAcquisition::Acquired(guard) => guard,
                    ProviderLeaseAcquisition::Busy {
                        retry_after: candidate_retry,
                    } => {
                        capacity_denied = true;
                        retry_after = minimum_retry_after(retry_after, candidate_retry);
                        if queue_policy.max_waiting > 0
                            && let Some(at) =
                                candidate_retry.and_then(|delay| Instant::now().checked_add(delay))
                        {
                            lease_rechecks.insert(selected_id.clone(), at);
                        }
                        candidates.retain(|candidate| candidate.account.id() != &selected_id);
                        continue;
                    }
                };

                let loaded = self
                    .repository
                    .load(&selected_id, selected_revision)
                    .await
                    .map_err(|_| GrokSessionSelectorError::InvalidSession)?;
                if quality_recovery
                    && !self
                        .repository
                        .quality_pause_is_owned(&selected_id)
                        .await
                        .map_err(|_| GrokSessionSelectorError::Unavailable)?
                {
                    return Err(GrokSessionSelectorError::NoEligibleSession);
                }
                if !diagnostic
                    && loaded
                        .refresh_token_expires_at
                        .is_some_and(|expires_at| expires_at <= Utc::now())
                {
                    return Err(GrokSessionSelectorError::InvalidSession);
                }
                let binding = GrokSessionBinding::new(selected_id.as_str())
                    .map_err(|_| GrokSessionSelectorError::InvalidSession)?
                    .with_outbound_proxy(loaded.account.outbound_proxy().cloned());
                let upstream_user_id = loaded
                    .account
                    .upstream_user_id()
                    .ok_or(GrokSessionSelectorError::InvalidSession)?;
                let binding_claim = affinity.as_ref().map(|affinity| {
                    affinity.claim_binding(
                        &selected_id,
                        binding_eligible,
                        request.required_account().is_some(),
                    )
                });
                let claim = affinity
                    .as_ref()
                    .zip(binding_claim.as_ref())
                    .map(|(affinity, binding)| affinity.claim(binding));
                let admission = match assignment_cursor {
                    Some(cursor)
                        if selection.preferred() != PreferredAccountSelection::Hit
                            && claim
                                .as_ref()
                                .is_none_or(|claim| claim.binding.account_id() == &selected_id) =>
                    {
                        Some(ProviderAccountAdmission::RoundRobin {
                            client_key: request.client_api_key_id(),
                            cursor,
                            session: claim,
                        })
                    }
                    _ => claim.map(ProviderAccountAdmission::Session),
                };
                let mut session = SelectedGrokSession::new(
                    selected_id,
                    selected_revision,
                    loaded.access_token,
                    SecretValue::new(upstream_user_id),
                    loaded
                        .account
                        .email()
                        .map(|value| SecretValue::new(value.to_owned())),
                    binding,
                    (),
                )
                .map_err(|_| GrokSessionSelectorError::InvalidSession)?
                .with_capacity_snapshot(
                    capacity.map(AccountCapacitySnapshot::with_acquired_request),
                );
                if let Some(admission) = admission
                    && !self
                        .session_affinity
                        .admit_account(&self.provider_kind, admission)
                        .await
                        .map_err(|_| GrokSessionSelectorError::Unavailable)?
                {
                    guard
                        .release()
                        .await
                        .map_err(|_| GrokSessionSelectorError::Unavailable)?;
                    tokio::task::yield_now().await;
                    continue 'refresh;
                }
                session.affinity_account_switched = affinity
                    .as_ref()
                    .and_then(|a| a.bound_account())
                    .is_some_and(|bound| bound != session.account_id());
                let session = session.with_lease_guard(guard);
                return Ok(if allows_account_state_mutation {
                    session
                } else {
                    session.without_account_state_mutation()
                });
            }

            let required = request.required_account().or_else(|| {
                affinity.as_ref().and_then(|affinity| {
                    affinity.wait_account(&queue_candidates, &context, queue_policy.max_waiting > 0)
                })
            });
            let wait_candidates =
                AccountSelector.wait_targets(&queue_candidates, &context, &waiting, required);
            if !diagnostic && queue_policy.max_waiting > 0 && !wait_candidates.is_empty() {
                let wait = AccountSelector.wait_for_capacity(
                    &mut waiting,
                    &wait_candidates,
                    &queue_candidates,
                    &context,
                    &lease_rechecks,
                );
                let result = tokio::select! {
                    biased;
                    () = request.cancellation().cancelled() => return Err(GrokSessionSelectorError::Cancelled),
                    result = wait => result,
                };
                result.map_err(|error| {
                    tracing::info!(
                        queue_layer = "account",
                        queue_wait_ms = waiting.elapsed().as_millis() as u64,
                        reason = %error,
                        "xAI 账号排队请求被拒绝"
                    );
                    GrokSessionSelectorError::QueueRejected(error)
                })?;
                continue 'refresh;
            }
            if capacity_denied || !wait_candidates.is_empty() {
                return Err(GrokSessionSelectorError::CapacityUnavailable { retry_after });
            }
            // 钉死账号时只看该账号，否则取最早退出 cooldown 的候选。
            let cooled = match request.required_account() {
                Some(required) => runtime_cooldowns.get(required).copied(),
                None => runtime_cooldowns
                    .values()
                    .copied()
                    .min_by_key(|item| item.until),
            };
            if let Some(cooled) = cooled {
                let retry_after = cooled
                    .until
                    .duration_since(SystemTime::now())
                    .ok()
                    .filter(|remaining| !remaining.is_zero());
                return Err(match cooled.scope {
                    RuntimeCooldownScope::Account => {
                        GrokSessionSelectorError::AccountCoolingDown { retry_after }
                    }
                    RuntimeCooldownScope::Model => {
                        GrokSessionSelectorError::ModelCoolingDown { retry_after }
                    }
                });
            }
            return Err(GrokSessionSelectorError::NoEligibleSession);
        }
    }

    async fn eligible_upstreams(
        &self,
        request: &GrokSessionSelection,
        accounts: Vec<ProviderAccount>,
    ) -> Vec<ProviderAccount> {
        let diagnostic = request.eligibility().bypasses_local_eligibility();
        let model = request.upstream_model();
        let mut candidates = Vec::with_capacity(accounts.len());
        let mut scopes = std::collections::BTreeSet::new();
        for account in accounts {
            if !diagnostic
                && !request
                    .account_scope()
                    .allows_model(account.id(), model.as_str())
            {
                continue;
            }
            if request.excludes_proxy(account.outbound_proxy()) {
                continue;
            }
            let scope = if diagnostic {
                None
            } else {
                GrokCatalogScope::for_account(&account)
                    .ok()
                    .filter(|scope| scope.as_str() != "plan:unknown")
            };
            if let Some(scope) = &scope {
                scopes.insert(scope.clone());
            }
            candidates.push((account, scope));
        }
        // 目录支持度按套餐 scope 去重后并发读取，避免逐账号串行往返
        let support = futures::future::join_all(scopes.iter().map(|scope| {
            self.catalog_cache
                .observed_model_support(scope, model.as_str())
        }))
        .await;
        let unsupported = scopes
            .into_iter()
            .zip(support)
            .filter_map(|(scope, result)| matches!(result, Ok(Some(false))).then_some(scope))
            .collect::<std::collections::BTreeSet<_>>();
        candidates
            .into_iter()
            .filter_map(|(account, scope)| {
                scope
                    .is_none_or(|scope| !unsupported.contains(&scope))
                    .then_some(account)
            })
            .collect()
    }

    async fn runtime_cooldowns(
        &self,
        accounts: &[ProviderAccount],
        account_ids: &[ProviderAccountId],
        upstream_model: &UpstreamModelId,
    ) -> std::collections::BTreeMap<ProviderAccountId, RuntimeCooldown> {
        let now = SystemTime::now();
        let model_scope = ProviderCooldownScope::upstream_model(upstream_model.clone());
        let revisions = accounts
            .iter()
            .map(|account| (account.id().clone(), account.revision()))
            .collect::<Vec<_>>();
        let (account_reads, model_reads, protection_reads) = futures::join!(
            self.cooldowns.read_many(account_ids),
            self.cooldowns.read_scoped_many(account_ids, &model_scope),
            self.cooldowns.read_protection_many(&revisions),
        );
        let mut cooled = std::collections::BTreeMap::new();
        for (((account, account_read), model_read), protection) in accounts
            .iter()
            .zip(account_reads)
            .zip(model_reads)
            .zip(protection_reads)
        {
            if let Ok(Some(protection)) = protection {
                insert_runtime_cooldown(
                    &mut cooled,
                    account.id(),
                    protection.scheduling_until(now),
                    RuntimeCooldownScope::Account,
                );
            }
            if let Ok(Some(cooldown)) = account_read
                && cooldown.until() > now
            {
                // 账号级限流冷却跨凭据轮换保留：上游限流不因本地凭据更换解除。
                insert_runtime_cooldown(
                    &mut cooled,
                    account.id(),
                    cooldown.until(),
                    RuntimeCooldownScope::Account,
                );
            }
            if let Ok(Some(cooldown)) = model_read
                && cooldown.until() > now
            {
                insert_runtime_cooldown(
                    &mut cooled,
                    account.id(),
                    cooldown.until(),
                    RuntimeCooldownScope::Model,
                );
            }
        }
        cooled
    }

    async fn record_runtime_cooldown(&self, session: &SelectedGrokSession, duration: Duration) {
        let cooldown_until = SystemTime::now()
            .checked_add(duration)
            .unwrap_or_else(SystemTime::now);
        let _ = self
            .cooldowns
            .put_if_later(ProviderCooldown::new(
                session.account_id().clone(),
                session.credential_revision(),
                cooldown_until,
            ))
            .await;
    }

    async fn record_model_runtime_cooldown(
        &self,
        session: &SelectedGrokSession,
        upstream_model: UpstreamModelId,
        duration: Duration,
    ) {
        let cooldown_until = SystemTime::now()
            .checked_add(duration)
            .unwrap_or_else(SystemTime::now);
        let _ = self
            .cooldowns
            .put_scoped_if_later(ProviderScopedCooldown::new(
                session.account_id().clone(),
                session.credential_revision(),
                ProviderCooldownScope::upstream_model(upstream_model),
                cooldown_until,
            ))
            .await;
    }

    async fn persist_quota_failure(
        &self,
        session: &SelectedGrokSession,
        observed_at: chrono::DateTime<Utc>,
    ) {
        match self
            .repository
            .update_quota_access(
                session.account_id().clone(),
                session.credential_revision(),
                QuotaState::exhausted(QuotaEvidence::UsageLimitReached, observed_at.into(), None),
            )
            .await
        {
            Ok(()) => return,
            Err(
                GrokCredentialRepositoryError::Conflict
                | GrokCredentialRepositoryError::StaleCredentialRevision,
            ) => {}
            Err(error) => {
                tracing::warn!(
                    account_id = %session.account_id(),
                    error = %error,
                    "xAI account failure state write failed"
                );
                return;
            }
        }
        let current = match self.repository.load_current(session.account_id()).await {
            Ok(current) if current.account.enabled() => current,
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(
                    account_id = %session.account_id(),
                    error = %error,
                    "xAI account failure state reload failed"
                );
                return;
            }
        };
        if let Err(error) = self
            .repository
            .update_quota_access(
                session.account_id().clone(),
                current.account.revision(),
                QuotaState::exhausted(QuotaEvidence::UsageLimitReached, observed_at.into(), None),
            )
            .await
        {
            tracing::warn!(
                account_id = %session.account_id(),
                error = %error,
                "xAI account failure state retry failed"
            );
        }
    }
}

impl fmt::Debug for GrokAccountSessionSelector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GrokAccountSessionSelector")
            .field("repository", &self.repository)
            .field("catalog_cache", &"[TTL_CACHE]")
            .field("quota", &self.quota)
            .field("scheduling", &"[SCHEDULING_PORT]")
            .field("cooldowns", &"[COOLDOWN_PORT]")
            .finish()
    }
}

impl GrokSessionSelector for GrokAccountSessionSelector {
    fn select(&self, request: GrokSessionSelection) -> GrokSessionSelectorFuture<'_> {
        Box::pin(self.select_one(request))
    }

    fn record_failure<'a>(
        &'a self,
        session: &'a SelectedGrokSession,
        failure: GrokCredentialFailure,
    ) -> GrokCredentialFeedbackFuture<'a> {
        Box::pin(async move {
            if !session.allows_account_state_mutation() {
                return;
            }
            let observed_at = Utc::now();
            match failure {
                GrokCredentialFailure::Unauthorized => {
                    self.record_runtime_cooldown(session, UNAUTHORIZED_COOLDOWN)
                        .await;
                }
                GrokCredentialFailure::QuotaExhausted
                | GrokCredentialFailure::FreeQuotaExhausted => {
                    self.persist_quota_failure(session, observed_at).await;
                }
                // bare 402 没有结构化 quota code，不能证明账号额度耗尽：
                // 只写短期账号级 runtime cooldown（TransientBackoff），
                // 不持久化 QuotaExhausted（结构化 QuotaExhausted/FreeQuotaExhausted 走上面）。
                GrokCredentialFailure::PaymentRequired { retry_after } => {
                    let retry_after = retry_after
                        .unwrap_or(PAYMENT_REQUIRED_COOLDOWN)
                        .min(MAX_RATE_LIMIT_COOLDOWN);
                    self.record_runtime_cooldown(session, retry_after).await;
                }
                // xAI 免费模型额度按该模型滚动窗口恢复：限流写 model-scoped
                // runtime cooldown（Redis 跨重启保留），不进入持久化账号状态，
                // 不阻止该账号服务其他模型。
                GrokCredentialFailure::ModelQuotaExhausted {
                    upstream_model,
                    retry_after,
                } => {
                    let retry_after =
                        bounded_cooldown(retry_after, MODEL_QUOTA_COOLDOWN, MAX_MODEL_COOLDOWN);
                    self.record_model_runtime_cooldown(session, upstream_model, retry_after)
                        .await;
                }
                GrokCredentialFailure::ModelAccessDenied {
                    upstream_model,
                    retry_after,
                } => {
                    let retry_after = bounded_cooldown(
                        retry_after,
                        MODEL_ACCESS_DENIED_COOLDOWN,
                        MAX_MODEL_COOLDOWN,
                    );
                    self.record_model_runtime_cooldown(session, upstream_model, retry_after)
                        .await;
                }
                GrokCredentialFailure::AccessDenied => {
                    self.record_runtime_cooldown(session, ACCESS_DENIED_COOLDOWN)
                        .await;
                }
                GrokCredentialFailure::ModelCapacity { upstream_model } => {
                    if upstream_model.as_str().contains("multi-agent") {
                        self.record_model_runtime_cooldown(
                            session,
                            upstream_model,
                            MODEL_CAPACITY_COOLDOWN,
                        )
                        .await;
                    } else {
                        self.record_runtime_cooldown(session, MODEL_CAPACITY_COOLDOWN)
                            .await;
                    }
                }
                GrokCredentialFailure::EmptyUpstream => {
                    self.record_runtime_cooldown(session, EMPTY_UPSTREAM_COOLDOWN)
                        .await;
                }
                GrokCredentialFailure::UpstreamUnavailable => {
                    self.record_runtime_cooldown(session, UPSTREAM_UNAVAILABLE_COOLDOWN)
                        .await;
                }
                GrokCredentialFailure::RateLimited { retry_after } => {
                    let retry_after = retry_after
                        .unwrap_or(DEFAULT_RATE_LIMIT_COOLDOWN)
                        .min(MAX_RATE_LIMIT_COOLDOWN);
                    self.record_runtime_cooldown(session, retry_after).await;
                }
                GrokCredentialFailure::StreamInterrupted => {
                    self.record_runtime_cooldown(session, STREAM_INTERRUPTION_COOLDOWN)
                        .await;
                }
            }
        })
    }

    fn record_success<'a>(
        &'a self,
        session: &'a SelectedGrokSession,
    ) -> GrokCredentialFeedbackFuture<'a> {
        Box::pin(async move {
            if !session.allows_account_state_mutation() {
                return;
            }
            let Ok(Some(account)) = self.repository.account_by_id(session.account_id()).await
            else {
                return;
            };
            if account.revision() != session.credential_revision() || !account.enabled() {
                return;
            }
            let observed_at = Utc::now();
            if account.credential_state() != CredentialState::Ready
                && let Err(error) = self
                    .repository
                    .update_state(&UpdateGrokCredentialState {
                        account_id: account.id().clone(),
                        expected_revision: account.revision(),
                        credential_state: CredentialState::Ready,
                        error_reason: None,
                        error_message: None,
                        observed_at,
                    })
                    .await
            {
                tracing::warn!(
                    account_id = %account.id(),
                    error = %error,
                    "xAI account state recovery after successful upstream response failed"
                );
            }
            // 已经发出的并发请求可能晚于耗尽事实成功返回；真实成功可以收敛
            // 该事实，但 selector 不会为恢复探测而放行耗尽账号。
            if account.quota().access() == QuotaAccessState::Exhausted
                && let Err(error) = self
                    .repository
                    .update_quota_access(
                        account.id().clone(),
                        account.revision(),
                        QuotaState::allowed(observed_at.into()),
                    )
                    .await
            {
                tracing::warn!(
                    account_id = %account.id(),
                    error = %error,
                    "xAI quota recovery after successful upstream response failed"
                );
            }
        })
    }
}

fn minimum_retry_after(left: Option<Duration>, right: Option<Duration>) -> Option<Duration> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn bounded_cooldown(
    retry_after: Option<Duration>,
    default: Duration,
    maximum: Duration,
) -> Duration {
    retry_after
        .filter(|duration| !duration.is_zero())
        .unwrap_or(default)
        .min(maximum)
}

fn insert_runtime_cooldown(
    cooldowns: &mut std::collections::BTreeMap<ProviderAccountId, RuntimeCooldown>,
    account_id: &ProviderAccountId,
    until: SystemTime,
    scope: RuntimeCooldownScope,
) {
    let replacement = RuntimeCooldown { until, scope };
    if cooldowns
        .get(account_id)
        .is_none_or(|current| current.until < until)
    {
        cooldowns.insert(account_id.clone(), replacement);
    }
}
