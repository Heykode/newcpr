//! Native Responses catalog qualification and credential-scoped model refusal.

use super::*;
use gateway_core::account::ResponsesUpstream;
use gateway_core::provider_ports::{ProviderCooldownScope, ProviderScopedCooldown};
use gateway_core::routing::UpstreamModelId;

const TRANSPORT_CHECK_BATCH: usize = 128;

#[derive(Default)]
pub(super) struct SchedulingCooldowns {
    pub(super) limits: HashMap<ProviderAccountId, SystemTime>,
    pub(super) rate_limited: BTreeSet<ProviderAccountId>,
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
                candidate
                    .account
                    .status_projection(now, candidate.signals.rate_limited_until)
                    .status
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
        if request.eligibility != ResponsesEligibility::WebSocket {
            return Ok(false);
        }
        accounts.retain(|account| pinned.is_none_or(|id| id == account.id()));
        loop {
            match self
                .check_transports(accounts, request, pinned.is_some())
                .await
            {
                Ok(rejected) => return Ok(rejected),
                Err((CredentialRepositoryError::RevisionConflict(_), index)) => {
                    // 直接选号由外层重扫。等待者保留原队位、截止和租后复核共用的预算。
                    let Some(retries) = wait_retries.as_deref_mut() else {
                        return Err(CredentialSelectionError::AccountSnapshotChanged);
                    };
                    super::capacity_wait::retry_account_snapshot(
                        attempt,
                        index.map(|i| &accounts[i]),
                        retries,
                    )?;
                }
                Err((error, _)) => return Err(error.into()),
            }
            // 前项已变化，后项的快照和首错都不能继续使用。只重查原候选，不扩大准入范围。
            *accounts = if let [account] = accounts.as_slice() {
                self.repository
                    .store()
                    .get_account(account.id())
                    .await
                    .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
                    .into_iter()
                    .collect()
            } else {
                let ids = accounts.iter().map(|a| a.id().clone()).collect::<Vec<_>>();
                self.repository.list_for_accounts(&ids).await?
            };
            accounts.retain(|account| self.account_in_scope(account, request));
            self.retain_model_eligible(accounts, request).await;
        }
    }

    async fn check_transports(
        &self,
        accounts: &mut Vec<ProviderAccount>,
        request: &CredentialSelectionInput<'_>,
        pinned: bool,
    ) -> Result<bool, (CredentialRepositoryError, Option<usize>)> {
        use super::super::ResponsesTransport;
        let attempt = request.attempt;
        let mut rejected = false;
        let mut compatible = Vec::with_capacity(accounts.len());
        for batch in accounts.chunks_mut(TRANSPORT_CHECK_BATCH) {
            let cached = {
                let cache = request
                    .transport_by_revision
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                batch
                    .iter()
                    .map(|account| {
                        cache
                            .get(account.id())
                            .copied()
                            .filter(|(revision, _)| *revision == account.revision())
                            .map(|(_, transport)| transport)
                    })
                    .collect::<Vec<_>>()
            };
            let expected = batch
                .iter()
                .zip(&cached)
                .filter(|(_, transport)| transport.is_none())
                .map(|(account, _)| (account.id(), account.revision()))
                .collect::<Vec<_>>();
            let mut rows = Vec::new().into_iter();
            let mut failure = None;
            if expected.len() > 1 {
                let result = self
                    .repository
                    .store()
                    .load_credentials(&self.provider_kind, &expected)
                    .await
                    .map_err(|error| (CredentialRepositoryError::from(error), None))?;
                let length = result.loaded.len();
                if (result.first_error.is_some() && length >= expected.len())
                    || (result.first_error.is_none() && length != expected.len())
                {
                    return Err((CredentialRepositoryError::InvalidCredentialData(None), None));
                }
                rows = result.loaded.into_iter();
                failure = result.first_error;
            }
            let mut prefetched = rows.map(Ok).chain(failure.map(Err));
            for (account, cached) in batch.iter_mut().zip(cached) {
                // 先验证首错前的每个快照；缓存仅复用传输类型，不占用预读行。
                let transport = if let Some(transport) = cached {
                    transport
                } else {
                    let result = match prefetched.next() {
                        Some(Ok(row)) => self.repository.decode_selected_credential(account, row),
                        Some(Err(error)) => Err(error.into()),
                        None => self.repository.reload_selected_credential(account).await,
                    };
                    let runtime = match result {
                        Ok((current, runtime)) => {
                            *account = current;
                            runtime
                        }
                        Err(CredentialRepositoryError::InvalidCredentialData(_)) if !pinned => {
                            compatible.push(false);
                            continue;
                        }
                        Err(error) => return Err((error, Some(compatible.len()))),
                    };
                    request
                        .transport_by_revision
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(
                            account.id().clone(),
                            (account.revision(), runtime.transport),
                        );
                    runtime.transport
                };
                if transport == ResponsesTransport::Http {
                    rejected |= (attempt.is_diagnostic_required_account()
                        || account.status_projection(SystemTime::now(), None).status
                            == AccountStatus::Normal)
                        && !attempt.excluded_accounts().contains(account.id())
                        && !attempt.excludes_proxy(account.outbound_proxy());
                }
                compatible.push(transport != ResponsesTransport::Http);
            }
        }
        // 全部检查成功后再过滤，否则重试会丢失先前检查过的账号。
        let mut compatible = compatible.into_iter();
        accounts.retain(|_| compatible.next() == Some(true));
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
                value.credential_revision() == account.revision() && value.until() > now
            }) {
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
