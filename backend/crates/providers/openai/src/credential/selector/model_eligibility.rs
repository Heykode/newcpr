//! Native Responses catalog qualification and credential-scoped model refusal.

use super::*;
use gateway_core::account::ResponsesUpstream;
use gateway_core::provider_ports::{ProviderCooldownScope, ProviderScopedCooldown};
use gateway_core::routing::UpstreamModelId;

#[derive(Default)]
pub(super) struct SchedulingCooldowns {
    pub(super) limits: HashMap<ProviderAccountId, SystemTime>,
    pub(super) rate_limited: BTreeSet<ProviderAccountId>,
    pending: BTreeSet<ProviderAccountId>,
}

impl SchedulingCooldowns {
    pub(super) fn pool_exhausted(
        &self,
        candidates: &[AccountCandidate],
        excluded: &BTreeSet<ProviderAccountId>,
        now: SystemTime,
    ) -> bool {
        let mut statuses = candidates
            .iter()
            .filter(|c| !excluded.contains(c.account.id()))
            .map(|candidate| {
                let status = candidate
                    .account
                    .status_projection(now, candidate.signals.rate_limited_until)
                    .status;
                if status == AccountStatus::RateLimited
                    && self.pending.contains(candidate.account.id())
                {
                    AccountStatus::QuotaExhausted
                } else {
                    status
                }
            });
        statuses.next() == Some(AccountStatus::QuotaExhausted)
            && statuses.all(|status| status == AccountStatus::QuotaExhausted)
    }
}

impl CodexCredentialSelector {
    /// Only a healthy, in-scope HTTP account can explain a WebSocket rejection.
    pub(super) async fn retain_transport_eligible(
        &self,
        accounts: &mut Vec<ProviderAccount>,
        request: &CredentialSelectionInput<'_>,
        mut wait_retries: Option<&mut u32>,
    ) -> Result<bool, CredentialSelectionError> {
        use super::super::ResponsesTransport;
        let attempt = request.attempt;
        let pinned = attempt
            .required_account()
            .or_else(|| match attempt.continuation_attempt() {
                ContinuationAttempt::Native => attempt
                    .continuation()
                    .and_then(gateway_core::engine::continuation::ContinuationBinding::pinned)
                    .map(|pin| pin.account()),
                ContinuationAttempt::ReplayOwner => attempt
                    .account_state_owner()
                    .filter(|owner| owner.provider() == &self.provider_kind)
                    .map(|owner| owner.account()),
                _ => None,
            });
        if matches!(
            request.eligibility,
            ResponsesEligibility::Stateful | ResponsesEligibility::StatefulWebSocket
        ) {
            let mut rejected = false;
            accounts.retain(|account| {
                let siwc = account.authentication_kind() == super::super::SIWC;
                rejected |= siwc && pinned.is_none_or(|id| id == account.id());
                !siwc
            });
            if rejected && (accounts.is_empty() || pinned.is_some()) {
                return Err(CredentialSelectionError::FullInputRequired);
            }
        }
        if !matches!(
            request.eligibility,
            ResponsesEligibility::StatefulWebSocket
                | ResponsesEligibility::WebSocket
                | ResponsesEligibility::WithoutStorage
        ) {
            return Ok(false);
        }
        let mut rejected = false;
        let mut compatible = Vec::with_capacity(accounts.len());
        'candidate: for mut account in accounts.drain(..) {
            if pinned.is_some_and(|id| id != account.id()) {
                continue;
            }
            if request.eligibility == ResponsesEligibility::WithoutStorage
                && account.authentication_kind() != super::super::SIWC
            {
                compatible.push(account);
                continue;
            }
            let transport = loop {
                // Queue rescans can reuse the transport setting, never the credential itself.
                let cached = request
                    .transport_by_revision
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(account.id())
                    .copied()
                    .filter(|(revision, _)| *revision == account.revision());
                if let Some((_, transport)) = cached {
                    break transport;
                }
                let runtime = match self.repository.reload_selected_credential(&account).await {
                    Ok((current, runtime)) => {
                        account = current;
                        runtime
                    }
                    Err(CredentialRepositoryError::RevisionConflict(_)) => {
                        // Direct selection retries the entire snapshot. A waiter must keep
                        // its original deadline, queue position and post-lease retry budget.
                        let Some(retries) = wait_retries.as_deref_mut() else {
                            return Err(CredentialSelectionError::AccountSnapshotChanged);
                        };
                        super::capacity_wait::retry_account_snapshot(
                            request.attempt,
                            &account,
                            retries,
                        )?;
                        let Some(current) = self
                            .repository
                            .store()
                            .get_account(account.id())
                            .await
                            .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
                            .filter(|current| self.account_in_scope(current, request))
                        else {
                            continue 'candidate;
                        };
                        let mut qualified = vec![current];
                        self.retain_model_eligible(&mut qualified, request).await;
                        let Some(current) = qualified.pop() else {
                            continue 'candidate;
                        };
                        account = current;
                        continue;
                    }
                    Err(CredentialRepositoryError::InvalidCredentialData(_))
                        if pinned.is_none() =>
                    {
                        continue 'candidate;
                    }
                    Err(error) => return Err(error.into()),
                };
                request
                    .transport_by_revision
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        account.id().clone(),
                        (account.revision(), runtime.transport),
                    );
                break runtime.transport;
            };
            if transport == ResponsesTransport::Http {
                rejected |= (attempt.is_diagnostic_required_account()
                    || account.status_projection(SystemTime::now(), None).status
                        == AccountStatus::Normal)
                    && !attempt.excluded_accounts().contains(account.id())
                    && !attempt.excludes_proxy(account.outbound_proxy());
            } else {
                compatible.push(account);
            }
        }
        *accounts = compatible;
        Ok(rejected)
    }

    pub(super) async fn scheduling_cooldowns(
        &self,
        accounts: &[ProviderAccount],
        request: &CredentialSelectionInput<'_>,
    ) -> SchedulingCooldowns {
        let ids = accounts
            .iter()
            .map(|account| account.id().clone())
            .collect::<Vec<_>>();
        let revisions = accounts
            .iter()
            .map(|account| (account.id().clone(), account.revision()))
            .collect::<Vec<_>>();
        let native = accounts
            .iter()
            .filter(|account| Self::native_model(account, request).is_some())
            .collect::<Vec<_>>();
        let native_ids = native
            .iter()
            .map(|account| account.id().clone())
            .collect::<Vec<_>>();
        let scope = request
            .upstream_model
            .and_then(|model| UpstreamModelId::new(model).ok())
            .map(ProviderCooldownScope::upstream_model);
        let model_cooldowns = async {
            match scope.as_ref() {
                Some(scope) => self.cooldowns.read_scoped_many(&native_ids, scope).await,
                None => Vec::new(),
            }
        };
        let (cooldowns, protections, models) = futures::join!(
            self.cooldowns.read_many(&ids),
            self.cooldowns.read_protection_many(&revisions),
            model_cooldowns
        );
        let now = SystemTime::now();
        let mut limits = HashMap::with_capacity(accounts.len());
        let mut pending = BTreeSet::new();
        let mut protected_accounts = std::collections::BTreeSet::new();
        let mut model_rate_limited = std::collections::BTreeSet::new();
        for ((id, cooldown), protection) in ids.iter().zip(cooldowns).zip(protections) {
            let until = cooldown
                .ok()
                .flatten()
                .map(|value| value.until())
                .filter(|until| *until > now);
            let protected = protection
                .ok()
                .flatten()
                .map(|value| value.scheduling_until(now));
            if protected.is_some() {
                protected_accounts.insert(id.clone());
            }
            if let Some(until) = until.max(protected) {
                limits.insert(id.clone(), until);
            }
        }
        for (account, cooldown) in native.into_iter().zip(models) {
            if let Some(cooldown) = cooldown.ok().flatten().filter(|value| {
                value.credential_revision() == account.revision()
                    && (value.quota_probe().is_some() || value.until() > now)
            }) {
                if let Some(probe) = cooldown.quota_probe() {
                    // 到期只允许后台探测，不能作为普通请求的自动解禁时间。
                    if !limits.contains_key(account.id()) {
                        pending.insert(account.id().clone());
                    }
                    let until = probe
                        .at
                        .max(request.attempt.deadline().lease_deadline())
                        .max(cooldown.until());
                    limits
                        .entry(account.id().clone())
                        .and_modify(|v| *v = (*v).max(until))
                        .or_insert(until);
                    continue;
                }
                if cooldown.rate_limited_until() == Some(cooldown.until())
                    && !protected_accounts.contains(account.id())
                {
                    model_rate_limited.insert(account.id().clone());
                }
                limits
                    .entry(account.id().clone())
                    .and_modify(|until| *until = (*until).max(cooldown.until()))
                    .or_insert(cooldown.until());
            }
        }
        SchedulingCooldowns {
            limits,
            rate_limited: model_rate_limited,
            pending,
        }
    }

    fn native_model<'a>(
        account: &ProviderAccount,
        request: &CredentialSelectionInput<'a>,
    ) -> Option<&'a str> {
        (request.responses_model
            && !request.attempt.is_diagnostic_required_account()
            && Self::request_upstream(account, request) == ResponsesUpstream::Codex)
            .then_some(request.upstream_model)
            .flatten()
    }

    pub(super) async fn retain_model_eligible(
        &self,
        accounts: &mut Vec<ProviderAccount>,
        request: &CredentialSelectionInput<'_>,
    ) -> Option<Arc<super::super::catalog::CodexCredentialCatalogSnapshot>> {
        let snapshot = self
            .catalog
            .snapshot_after_cookies(accounts)
            .await
            .ok()
            .flatten();
        if let Some(tier) = request.daybreak {
            // 显式权限不能通过白名单、缺失缓存或其他账号继承。
            accounts.retain(|account| {
                request.upstream_model.is_some_and(|model| {
                    account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
                        && Self::request_upstream(account, request) == ResponsesUpstream::Codex
                        && snapshot
                            .as_ref()
                            .is_some_and(|s| s.supports_daybreak(account, model, tier))
                })
            });
            return snapshot;
        }
        let Some(model) = request.upstream_model.filter(|_| {
            request.responses_model && !request.attempt.is_diagnostic_required_account()
        }) else {
            return snapshot;
        };
        let mut excluded: BTreeSet<_> = accounts
            .iter()
            .filter(|account| {
                snapshot
                    .as_ref()
                    .is_some_and(|s| s.excludes(account, model, SystemTime::now()))
            })
            .map(|account| account.id().clone())
            .collect();
        if let Some(scope) = request.attempt.account_scope() {
            excluded.retain(|id| {
                scope.directory().account(id).is_none_or(|account| {
                    account.model_access().mode() != AccountModelAccessMode::Allowlist
                })
            });
        }
        let before = accounts.len();
        accounts.retain(|account| {
            Self::native_model(account, request).is_none() || !excluded.contains(account.id())
        });
        let rejected = before - accounts.len();
        if rejected > 0 && request.attempt.trace().is_enabled() {
            request.attempt.trace().record(
                "account.model_catalog",
                serde_json::json!({"rejectedCount": rejected}),
            );
        }
        snapshot
    }

    pub(crate) async fn record_model_cooldown(
        &self,
        cooldown: ProviderScopedCooldown,
    ) -> Result<(), ProviderStoreError> {
        self.cooldowns.put_scoped_if_later(cooldown).await?;
        Ok(())
    }
}
