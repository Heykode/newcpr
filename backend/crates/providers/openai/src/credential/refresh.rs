//! Codex AT/RT 刷新状态机；Redis lease + ProviderAccountStore CAS，无 SQL。

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use futures::{StreamExt as _, stream};
use gateway_core::account::{
    AccountErrorReason, CredentialState, ProviderAccount, ProviderAccountId, ProviderRefreshQuery,
};
use gateway_core::lifecycle::CancellationToken;
use gateway_core::provider_ports::{
    ProviderCredentialStatePort, ProviderLeaseAcquisition, ProviderLeasePort, ProviderLeaseRequest,
    ProviderRefreshCapacityRequest, ProviderRefreshLeaseRequest, ProviderRefreshPolicy,
    ProviderRuntimePolicyPort, ProviderStoreError, provider_refresh_backoff_at,
    provider_refresh_retry_at,
};
use gateway_core::routing::ProviderKind;
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;

use super::recovery_log::{CodexOAuthRecoveryOperation, record_oauth_recovery};
use super::repository::{CodexCredentialRepository, CredentialRepositoryError};
use super::token_client::{RefreshFailure, RefreshUpstreamFailure, TokenPair, TokenRefresher};
use super::types::{CodexOAuthSecret, parse_access_token_expiration};
use crate::transport::egress::CodexEgressRuntime;

const PROVIDER_NAME: &str = "openai";
const MAX_REFRESH_BATCH: u32 = 1_000;
/// 连续失败计数窗口；每次瞬态失败刷新该 TTL，静默满窗后计数过期归零。
const REFRESH_BACKOFF_WINDOW: Duration = Duration::from_secs(30 * 60);
/// 窗口内先执行五次指数退避，再进入固定恢复周期。
const REFRESH_BACKOFF_MAX_ATTEMPTS: u32 = 5;
/// 耗尽指数退避后的 OAuth 恢复周期。
const REFRESH_RECOVERY_DELAY: Duration = Duration::from_secs(10 * 60);
const ROUTE_RECHECK_DELAY: Duration = Duration::from_secs(60);
/// 过期 AT 仍允许 RT 恢复的最长窗口。
const REFRESH_RECOVERY_WINDOW: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) fn refresh_recovery_deadline(
    access_token_expires_at: Option<SystemTime>,
) -> Option<SystemTime> {
    access_token_expires_at.and_then(|expires_at| expires_at.checked_add(REFRESH_RECOVERY_WINDOW))
}

fn refresh_recovery_window_exhausted(
    access_token_expires_at: Option<SystemTime>,
    now: SystemTime,
) -> bool {
    refresh_recovery_deadline(access_token_expires_at).is_some_and(|deadline| deadline <= now)
}

fn bounded_refresh_retry_at(
    retry_at: SystemTime,
    access_token_expires_at: Option<SystemTime>,
    observed_at: SystemTime,
) -> SystemTime {
    let mut bounded = retry_at;
    if let Some(expires_at) = access_token_expires_at
        && expires_at > observed_at
        && bounded > expires_at
    {
        bounded = expires_at;
    }
    if let Some(deadline) = refresh_recovery_deadline(access_token_expires_at)
        && bounded > deadline
    {
        bounded = deadline;
    }
    bounded
}

fn oauth_refresh_retry_at(
    account_id: &ProviderAccountId,
    access_token_expires_at: Option<SystemTime>,
    observed_at: SystemTime,
    attempt: u32,
    reason: &'static str,
) -> Result<SystemTime, ProviderStoreError> {
    let retry_at = if attempt <= REFRESH_BACKOFF_MAX_ATTEMPTS {
        provider_refresh_backoff_at(account_id, observed_at, attempt, reason)?
    } else {
        provider_refresh_retry_at(account_id, observed_at, REFRESH_RECOVERY_DELAY, reason)?
    };
    Ok(bounded_refresh_retry_at(
        retry_at,
        access_token_expires_at,
        observed_at,
    ))
}

fn log_refresh_deferred(
    account_id: &ProviderAccountId,
    access_token_expires_at: Option<SystemTime>,
    attempt: u32,
    reason: &'static str,
    upstream_message: Option<&str>,
    upstream: Option<&RefreshUpstreamFailure>,
    retry_at: SystemTime,
) {
    tracing::warn!(
        account_id = %account_id,
        attempt,
        reason,
        upstream_message = ?upstream_message,
        upstream_status = ?upstream.map(RefreshUpstreamFailure::status),
        upstream_code = ?upstream.and_then(RefreshUpstreamFailure::code),
        upstream_type = ?upstream.and_then(RefreshUpstreamFailure::error_type),
        upstream_body = ?upstream.map(RefreshUpstreamFailure::body),
        retry_at = %DateTime::<Utc>::from(retry_at),
        access_token_expires_at = ?access_token_expires_at.map(DateTime::<Utc>::from),
        recovery_deadline = ?refresh_recovery_deadline(access_token_expires_at)
            .map(DateTime::<Utc>::from),
        "OpenAI OAuth refresh deferred"
    );
}

struct RefreshFailureContext<'a> {
    reason: &'static str,
    message: Option<String>,
    upstream: Option<&'a RefreshUpstreamFailure>,
}

impl<'a> RefreshFailureContext<'a> {
    const fn new(
        reason: &'static str,
        message: Option<String>,
        upstream: Option<&'a RefreshUpstreamFailure>,
    ) -> Self {
        Self {
            reason,
            message,
            upstream,
        }
    }
}

pub struct DueCodexCredential {
    pub account: ProviderAccount,
}

impl std::fmt::Debug for DueCodexCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DueCodexCredential")
            .field("account", &self.account)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexCredentialRefreshOutcome {
    Refreshed {
        account_id: String,
        credential_revision: u64,
    },
    Invalidated {
        account_id: String,
    },
    Banned {
        account_id: String,
    },
    Transient {
        account_id: String,
    },
    LeaseUnavailable {
        account_id: String,
    },
    Stale {
        account_id: String,
    },
    Failed {
        account_id: String,
    },
}

#[derive(Debug, Error)]
pub enum CodexCredentialRefreshError {
    #[error(transparent)]
    Repository(#[from] CredentialRepositoryError),
    #[error(transparent)]
    Lease(#[from] ProviderStoreError),
    #[error("Codex refresh response is invalid")]
    InvalidRefreshResponse,
}

pub struct CodexCredentialRefreshService {
    route_rechecks: Mutex<BTreeMap<ProviderAccountId, Instant>>,
    egress_runtime: Option<Arc<CodexEgressRuntime>>,
    repository: CodexCredentialRepository,
    refresher: Arc<dyn TokenRefresher>,
    leases: Arc<dyn ProviderLeasePort>,
    credential_state: Arc<dyn ProviderCredentialStatePort>,
    runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
}

impl CodexCredentialRefreshService {
    pub fn new(
        repository: CodexCredentialRepository,
        refresher: Arc<dyn TokenRefresher>,
        leases: Arc<dyn ProviderLeasePort>,
        credential_state: Arc<dyn ProviderCredentialStatePort>,
        runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
    ) -> Self {
        Self {
            route_rechecks: Mutex::default(),
            egress_runtime: None,
            repository,
            refresher,
            leases,
            credential_state,
            runtime_policy,
        }
    }

    #[must_use]
    pub fn with_egress_runtime(mut self, runtime: Arc<CodexEgressRuntime>) -> Self {
        self.egress_runtime = Some(runtime);
        self
    }

    pub async fn refresh_due(
        &self,
    ) -> Result<Vec<CodexCredentialRefreshOutcome>, CodexCredentialRefreshError> {
        self.refresh_due_until(&CancellationToken::new()).await
    }

    pub async fn refresh_due_until(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Vec<CodexCredentialRefreshOutcome>, CodexCredentialRefreshError> {
        self.refresh_batch(&BTreeSet::new(), cancellation).await
    }

    pub async fn refresh_due_excluding(
        &self,
        excluded: &BTreeSet<ProviderAccountId>,
    ) -> Result<Vec<CodexCredentialRefreshOutcome>, CodexCredentialRefreshError> {
        self.refresh_batch(excluded, &CancellationToken::new())
            .await
    }

    async fn refresh_batch(
        &self,
        excluded: &BTreeSet<ProviderAccountId>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<CodexCredentialRefreshOutcome>, CodexCredentialRefreshError> {
        let load_candidates = async {
            let policy = self.runtime_policy.load_refresh_policy().await?;
            let (due, outcomes) = self.list_due_refresh(excluded, policy).await?;
            Ok::<_, CodexCredentialRefreshError>((policy, due, outcomes))
        };
        let Some(batch) = cancellation.run_until_cancelled(load_candidates).await else {
            return Ok(Vec::new());
        };
        let (policy, due, mut outcomes) = batch?;
        outcomes.reserve(due.len());
        // 停止领取新账号，已发出的令牌交换继续写回
        let candidates = due.into_iter().take_while(|_| !cancellation.is_cancelled());
        let refreshed = stream::iter(candidates.map(|credential| async move {
            let account_id = credential.account.id().to_string();
            (
                account_id,
                self.refresh_one_with_policy(credential, policy).await,
            )
        }))
        .buffer_unordered(policy.concurrency().get() as usize)
        .collect::<Vec<_>>()
        .await;
        for (account_id, result) in refreshed {
            match result {
                Ok(outcome) => outcomes.push(outcome),
                Err(error) => {
                    tracing::warn!(
                        account_id = %account_id,
                        error = %error,
                        "OpenAI OAuth refresh attempt failed"
                    );
                    outcomes.push(CodexCredentialRefreshOutcome::Failed { account_id });
                }
            }
        }
        Ok(outcomes)
    }

    async fn refresh_one_with_policy(
        &self,
        due: DueCodexCredential,
        policy: ProviderRefreshPolicy,
    ) -> Result<CodexCredentialRefreshOutcome, CodexCredentialRefreshError> {
        let account_id = due.account.id().to_string();
        let recovery_window_exhausted = refresh_recovery_window_exhausted(
            due.account.access_token_expires_at(),
            SystemTime::now(),
        );
        let capacity = self
            .leases
            .try_acquire(ProviderLeaseRequest::RefreshCapacity(
                ProviderRefreshCapacityRequest::new(policy.concurrency()),
            ))
            .await?;
        let _capacity_guard = match capacity {
            ProviderLeaseAcquisition::Acquired(guard) => guard,
            ProviderLeaseAcquisition::Busy { .. } => {
                return Ok(CodexCredentialRefreshOutcome::LeaseUnavailable { account_id });
            }
        };
        let acquisition = self
            .leases
            .try_acquire(ProviderLeaseRequest::Refresh(
                ProviderRefreshLeaseRequest::new(due.account.id().clone(), due.account.revision()),
            ))
            .await?;
        let _guard = match acquisition {
            ProviderLeaseAcquisition::Acquired(guard) => guard,
            ProviderLeaseAcquisition::Busy { .. } => {
                return Ok(CodexCredentialRefreshOutcome::LeaseUnavailable { account_id });
            }
        };
        // The candidate predates the lease; never exchange a superseded refresh token.
        let data = match self.repository.load_complete_data(&due.account).await {
            Ok(data) if data.authentication_kind() == due.account.authentication_kind() => data,
            Ok(_) => return Err(CodexCredentialRefreshError::InvalidRefreshResponse),
            Err(CredentialRepositoryError::RevisionConflict(_)) => {
                return Ok(CodexCredentialRefreshOutcome::Stale { account_id });
            }
            Err(error) => return Err(error.into()),
        };
        let account = &due.account;
        let proxy = match self
            .repository
            .store()
            .credential_refresh_proxy(account)
            .await
        {
            Ok(proxy) => proxy,
            Err(error) if error.kind() == gateway_core::error::StoreErrorKind::Conflict => {
                return Ok(CodexCredentialRefreshOutcome::Stale { account_id });
            }
            Err(_) => {
                // Forced recovery ignores next_refresh_at. Exclude the row before the next
                // query so a route outage cannot rewrite credentials or starve later rows.
                self.route_rechecks
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .insert(account.id().clone(), Instant::now() + ROUTE_RECHECK_DELAY);
                tracing::warn!(%account_id, "credential maintenance route unavailable");
                return Ok(CodexCredentialRefreshOutcome::Transient { account_id });
            }
        };
        let failure = match data {
            super::CodexCredentialData::Siwc(data) => {
                match super::siwc::refresh(data, proxy.as_ref()).await {
                    Ok(grant) => {
                        let expires_at = grant.expires_at;
                        let next_refresh_at = grant.next_refresh_at;
                        let update = grant
                            .rotation(account)
                            .map_err(|_| CodexCredentialRefreshError::InvalidRefreshResponse)?
                            .credential
                            .with_account_state(
                                CredentialState::Ready,
                                SystemTime::now(),
                                None,
                                None,
                            );
                        let result = super::repository::cas_revision(
                            self.repository
                                .store()
                                .compare_and_swap_credential(update)
                                .await
                                .map_err(CredentialRepositoryError::from)?,
                        );
                        return self
                            .rotation_outcome(account, result, Some(expires_at), next_refresh_at)
                            .await;
                    }
                    Err(failure) => failure,
                }
            }

            super::CodexCredentialData::OAuth(data) => {
                let secret = CodexOAuthSecret {
                    access_token: SecretString::from(data.access_token),
                    refresh_token: data.refresh_token.map(SecretString::from),
                    id_token: data.id_token.map(SecretString::from),
                };
                let refresh_token = secret
                    .refresh_token
                    .as_ref()
                    .ok_or(CodexCredentialRefreshError::InvalidRefreshResponse)?;
                match self
                    .refresher
                    .refresh_for_account(
                        account.id(),
                        refresh_token.expose_secret(),
                        proxy.as_ref(),
                    )
                    .await
                {
                    Ok(tokens) => return self.persist_success(due, secret, tokens).await,
                    Err(failure) => failure,
                }
            }
        };
        if recovery_window_exhausted {
            let message = failure.message().map(str::to_owned);
            let upstream = failure.upstream();
            return match failure {
                RefreshFailure::Banned { .. } => {
                    self.persist_terminal(
                        &due.account,
                        CredentialState::Banned,
                        AccountErrorReason::AccountBanned,
                        RefreshFailureContext::new(
                            "refresh_recovery_window_exhausted",
                            message,
                            upstream,
                        ),
                        CodexCredentialRefreshOutcome::Banned { account_id },
                    )
                    .await
                }
                RefreshFailure::InvalidGrant { .. }
                | RefreshFailure::RetryableTransport { .. }
                | RefreshFailure::Transport { .. } => {
                    self.persist_terminal(
                        &due.account,
                        CredentialState::Expired,
                        AccountErrorReason::CredentialExpired,
                        RefreshFailureContext::new(
                            "refresh_recovery_window_exhausted",
                            message,
                            upstream,
                        ),
                        CodexCredentialRefreshOutcome::Invalidated { account_id },
                    )
                    .await
                }
            };
        }
        match failure {
            RefreshFailure::InvalidGrant { message, upstream } => {
                self.persist_terminal(
                    &due.account,
                    CredentialState::Expired,
                    AccountErrorReason::CredentialExpired,
                    RefreshFailureContext::new(
                        "refresh_invalid_grant",
                        message,
                        upstream.as_deref(),
                    ),
                    CodexCredentialRefreshOutcome::Invalidated { account_id },
                )
                .await
            }
            RefreshFailure::Banned { message, upstream } => {
                self.persist_terminal(
                    &due.account,
                    CredentialState::Banned,
                    AccountErrorReason::AccountBanned,
                    RefreshFailureContext::new("account_banned", message, upstream.as_deref()),
                    CodexCredentialRefreshOutcome::Banned { account_id },
                )
                .await
            }
            RefreshFailure::RetryableTransport { message } => {
                self.defer_refresh(&due.account, "transport-not-sent", Some(&message), None)
                    .await
            }
            RefreshFailure::Transport { message, upstream } => {
                // 上游瞬态（429/5xx/超时/畸形响应等）保留现有凭据、
                // 记录最近一次失败并推进有界退避。
                self.defer_refresh(
                    &due.account,
                    "transport-ambiguous",
                    message.as_deref(),
                    upstream.as_deref(),
                )
                .await
            }
        }
    }

    async fn list_due_refresh(
        &self,
        excluded: &BTreeSet<ProviderAccountId>,
        policy: ProviderRefreshPolicy,
    ) -> Result<
        (Vec<DueCodexCredential>, Vec<CodexCredentialRefreshOutcome>),
        CodexCredentialRefreshError,
    > {
        let now = SystemTime::now();
        let provider = ProviderKind::new(PROVIDER_NAME).map_err(|source| {
            CredentialRepositoryError::InvalidCredentialData(Some(source.into()))
        })?;
        let limit = NonZeroU32::new(MAX_REFRESH_BATCH)
            .ok_or(CredentialRepositoryError::InvalidCredentialData(None))?;
        let excluded = {
            let mut rechecks = self
                .route_rechecks
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let observed = Instant::now();
            rechecks.retain(|_, until| *until > observed);
            excluded.iter().chain(rechecks.keys()).cloned().collect()
        };
        let query = ProviderRefreshQuery::new(
            provider,
            now.checked_add(policy.margin().saturating_mul(2))
                .unwrap_or(now),
            now.checked_sub(REFRESH_RECOVERY_WINDOW)
                .unwrap_or(SystemTime::UNIX_EPOCH),
            now,
            excluded,
            limit,
        );
        let candidates = self.repository.list_refresh_candidates(query).await?;
        let mut due = Vec::with_capacity(candidates.len());
        let mut failures = Vec::new();
        for loaded in candidates {
            if !loaded.account.needs_authentication_refresh()
                && loaded
                    .account
                    .access_token_expires_at()
                    .is_some_and(|expires_at| {
                        expires_at > now
                            && !policy.is_refresh_due_for_account(
                                loaded.account.id(),
                                expires_at,
                                now,
                            )
                    })
            {
                continue;
            }
            let account_id = loaded.account.id().to_string();
            if loaded.account.authentication_kind() == super::SIWC
                && !loaded.account.needs_authentication_refresh()
                && loaded
                    .account
                    .access_token_expires_at()
                    .is_some_and(|expiry| !super::siwc::refresh_due(expiry, now))
            {
                continue;
            }
            match self.repository.decode_runtime_credential(&loaded) {
                Ok(runtime)
                    if runtime
                        .authentication
                        .oauth()
                        .is_none_or(|secret| secret.refresh_token.is_some()) =>
                {
                    due.push(DueCodexCredential {
                        account: loaded.account,
                    });
                }
                _ => failures.push(CodexCredentialRefreshOutcome::Failed { account_id }),
            }
        }
        Ok((due, failures))
    }

    async fn persist_success(
        &self,
        due: DueCodexCredential,
        secret: CodexOAuthSecret,
        tokens: TokenPair,
    ) -> Result<CodexCredentialRefreshOutcome, CodexCredentialRefreshError> {
        let TokenPair {
            access_token,
            refresh_token: rotated_refresh_token,
            id_token: rotated_id_token,
        } = tokens;
        let access_token_expires_at = match access_token.as_deref() {
            Some(access_token) => parse_access_token_expiration(access_token).map(SystemTime::from),
            None => due.account.access_token_expires_at(),
        };
        let CodexOAuthSecret {
            access_token: current_access_token,
            refresh_token: current_refresh_token,
            id_token: current_id_token,
        } = secret;
        let refresh_token = rotated_refresh_token
            .map(SecretString::from)
            .or(current_refresh_token);
        let secret = CodexOAuthSecret {
            access_token: access_token
                .map(SecretString::from)
                .unwrap_or(current_access_token),
            refresh_token,
            id_token: rotated_id_token
                .map(SecretString::from)
                .or(current_id_token),
        };
        record_oauth_recovery(
            CodexOAuthRecoveryOperation::ScheduledRefresh,
            Some(due.account.id().as_str()),
            secret.access_token.expose_secret(),
            secret
                .refresh_token
                .as_ref()
                .map(ExposeSecret::expose_secret),
        );
        // 成功轮换清掉仅用于失败退避的 retry-not-before；正常预刷新窗口由
        // worker 结合当前 runtime policy 动态判断，不写入账号时间字段。
        let next_refresh_at = None;
        let result = self
            .repository
            .rotate_refreshed_oauth_secret(
                &due.account,
                secret,
                access_token_expires_at,
                next_refresh_at,
            )
            .await;
        self.rotation_outcome(
            &due.account,
            result,
            access_token_expires_at,
            next_refresh_at,
        )
        .await
    }

    async fn rotation_outcome(
        &self,
        account: &ProviderAccount,
        result: Result<gateway_core::account::CredentialRevision, CredentialRepositoryError>,
        access_token_expires_at: Option<SystemTime>,
        next_refresh_at: Option<SystemTime>,
    ) -> Result<CodexCredentialRefreshOutcome, CodexCredentialRefreshError> {
        match result {
            Ok(revision) => {
                if let Some(runtime) = &self.egress_runtime
                    && runtime.reload().await.is_err()
                {
                    // The credential CAS already committed; fencing stale egress must not
                    // turn a successful rotation into another token-refresh attempt.
                    tracing::warn!(
                        "OpenAI egress state could not reload after successful credential refresh"
                    );
                }
                // 凭据完整成功轮换后清零连续失败计数，退避窗口重新从 base 起步。
                let _ = self
                    .credential_state
                    .clear_refresh_backoff(account.id())
                    .await;
                tracing::info!(
                    account_id = %account.id(),
                    credential_revision = revision.get(),
                    access_token_expires_at = ?access_token_expires_at.map(DateTime::<Utc>::from),
                    refresh_retry_not_before = ?next_refresh_at.map(DateTime::<Utc>::from),
                    "OpenAI OAuth refresh succeeded"
                );
                Ok(CodexCredentialRefreshOutcome::Refreshed {
                    account_id: account.id().to_string(),
                    credential_revision: revision.get(),
                })
            }
            Err(CredentialRepositoryError::RevisionConflict(_)) => {
                Ok(CodexCredentialRefreshOutcome::Stale {
                    account_id: account.id().to_string(),
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn persist_terminal(
        &self,
        account: &ProviderAccount,
        credential_state: CredentialState,
        error_reason: AccountErrorReason,
        failure: RefreshFailureContext<'_>,
        outcome: CodexCredentialRefreshOutcome,
    ) -> Result<CodexCredentialRefreshOutcome, CodexCredentialRefreshError> {
        let RefreshFailureContext {
            reason,
            message,
            upstream,
        } = failure;
        // A concurrent quota revocation changes expiry without changing credential identity.
        // The revision-fenced load keeps terminal RT failures authoritative.
        match self.repository.load_complete_data(account).await {
            Ok(_) => {}
            Err(CredentialRepositoryError::RevisionConflict(_)) => {
                return Ok(CodexCredentialRefreshOutcome::Stale {
                    account_id: account.id().to_string(),
                });
            }
            Err(error) => return Err(error.into()),
        }
        let persisted_message = message
            .as_ref()
            .filter(|message| !message.trim().is_empty())
            .map(String::as_str)
            .or_else(|| account.last_error_message())
            .map(str::to_owned);
        match self
            .repository
            .apply_state_with_reason(
                account,
                credential_state,
                SystemTime::now(),
                Some(error_reason),
                persisted_message,
            )
            .await
        {
            Ok(()) => {
                tracing::warn!(
                    account_id = %account.id(),
                    ?credential_state,
                    reason,
                    upstream_message = ?message.as_deref(),
                    upstream_status = ?upstream.map(RefreshUpstreamFailure::status),
                    upstream_code = ?upstream.and_then(RefreshUpstreamFailure::code),
                    upstream_type = ?upstream.and_then(RefreshUpstreamFailure::error_type),
                    upstream_body = ?upstream.map(RefreshUpstreamFailure::body),
                    access_token_expires_at = ?account.access_token_expires_at()
                        .map(DateTime::<Utc>::from),
                    recovery_deadline = ?refresh_recovery_deadline(account.access_token_expires_at())
                        .map(DateTime::<Utc>::from),
                    "OpenAI OAuth refresh marked account terminal"
                );
                Ok(outcome)
            }
            Err(CredentialRepositoryError::RevisionConflict(_)) => {
                Ok(CodexCredentialRefreshOutcome::Stale {
                    account_id: account.id().to_string(),
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn defer_refresh(
        &self,
        account: &ProviderAccount,
        reason: &'static str,
        upstream_message: Option<&str>,
        upstream: Option<&RefreshUpstreamFailure>,
    ) -> Result<CodexCredentialRefreshOutcome, CodexCredentialRefreshError> {
        let attempt = self
            .credential_state
            .record_refresh_backoff(account.id(), REFRESH_BACKOFF_WINDOW)
            .await
            .unwrap_or(1);
        if account.needs_authentication_refresh() && attempt > REFRESH_BACKOFF_MAX_ATTEMPTS {
            return self
                .persist_terminal(
                    account,
                    CredentialState::Expired,
                    AccountErrorReason::CredentialExpired,
                    RefreshFailureContext::new(
                        "authentication_refresh_retry_exhausted",
                        upstream_message.map(str::to_owned),
                        upstream,
                    ),
                    CodexCredentialRefreshOutcome::Invalidated {
                        account_id: account.id().to_string(),
                    },
                )
                .await;
        }
        let retry_at = oauth_refresh_retry_at(
            account.id(),
            account.access_token_expires_at(),
            SystemTime::now(),
            attempt,
            reason,
        )?;
        let message = upstream_message
            .filter(|message| !message.trim().is_empty())
            .map(str::to_owned);
        let error_reason = upstream.map(|_| {
            account.last_error_reason().unwrap_or_else(|| {
                account
                    .credential_state()
                    .error_reason()
                    .unwrap_or(AccountErrorReason::AccessTokenExpired)
            })
        });
        match self
            .repository
            .defer_refresh(account, retry_at, error_reason, message)
            .await
        {
            Ok(_) => {
                log_refresh_deferred(
                    account.id(),
                    account.access_token_expires_at(),
                    attempt,
                    reason,
                    upstream_message,
                    upstream,
                    retry_at,
                );
                Ok(CodexCredentialRefreshOutcome::Transient {
                    account_id: account.id().to_string(),
                })
            }
            Err(CredentialRepositoryError::RevisionConflict(_)) => {
                Ok(CodexCredentialRefreshOutcome::Stale {
                    account_id: account.id().to_string(),
                })
            }
            Err(error) => Err(error.into()),
        }
    }
}
