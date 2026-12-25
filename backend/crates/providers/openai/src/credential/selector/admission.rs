//! Official admission CAS and persistent-primary migration, using NewCPR binding generations.
use super::*;
use gateway_core::account::{AccountAffinity, RotationStrategy};
use gateway_core::provider_ports::{BindingToken, ProviderAccountAdmission, ProviderSessionClaim};

impl CodexCredentialSelector {
    pub(super) async fn scoped_accounts(
        &self,
        request: &CredentialSelectionInput<'_>,
    ) -> Result<Vec<ProviderAccount>, CredentialSelectionError> {
        if let Some(scope) = request.attempt.account_scope() {
            let ids = scope.allowed_account_ids().cloned().collect::<Vec<_>>();
            let omissions = request
                .upstream_model
                .filter(|_| {
                    request.responses_model && !request.attempt.is_diagnostic_required_account()
                })
                .and_then(|model| {
                    self.catalog.omissions(model, &ids, |id| {
                        scope.directory().account(id).is_some_and(|a| {
                            a.model_access().mode() == AccountModelAccessMode::Allowlist
                        })
                    })
                });
            if let Some(omissions) = omissions {
                let provider = gateway_core::routing::ProviderKind::new("openai")
                    .map_err(|_| CredentialSelectionError::InvalidCredential(None))?;
                self.repository
                    .store()
                    .list_catalog_candidates(&provider, &ids, &omissions)
                    .await
                    .map_err(|error| CredentialSelectionError::Store(Some(error.into())))
            } else {
                Ok(self.repository.list_for_accounts(&ids).await?)
            }
        } else {
            Ok(self.repository.list_for_provider(false).await?)
        }
    }

    // Images may borrow only when the authorized primary fails request eligibility.
    // Capacity, quota and cooldown are deliberately not part of this predicate.
    pub(super) async fn image_primary_to_keep(
        &self,
        request: &CredentialSelectionInput<'_>,
        primary: Option<&ProviderAccountId>,
        pinned: bool,
    ) -> Result<Option<ProviderAccountId>, CredentialSelectionError> {
        request
            .image_borrowing
            .store(false, std::sync::atomic::Ordering::Relaxed);
        if !request.image_request
            || pinned
            || request.attempt.is_diagnostic_required_account()
            || request
                .attempt
                .account_selection_policy()
                .account_affinity()
                != AccountAffinity::Strict
        {
            return Ok(None);
        }
        let Some(primary) = primary else {
            return Ok(None);
        };
        let Some(account) = self
            .repository
            .store()
            .get_account(primary)
            .await
            .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
        else {
            return Ok(None);
        };
        if !account.enabled()
            || account.provider() != &self.provider_kind
            || !request
                .attempt
                .account_scope()
                .is_some_and(|scope| scope.allows(account.id()))
        {
            return Ok(None);
        }
        // Only request eligibility can authorize borrowing. Live credential/auth
        // protection, route recovery, quota and capacity must keep their own gates.
        let scope = request.attempt.account_scope().expect("authorized scope");
        let model_allowed = request.upstream_model.map_or_else(
            || scope.allows_unidentified_model(account.id()),
            |model| scope.allows_model(account.id(), model),
        );
        let free = account
            .plan_type()
            .is_some_and(|plan| plan.trim().eq_ignore_ascii_case("free"));
        let oauth = account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH;
        let native_free = Self::request_upstream(&account, request)
            == gateway_core::account::ResponsesUpstream::Codex
            && oauth
            && free;
        let image_primary =
            (!model_allowed || native_free || (request.requires_oauth && (!oauth || free)))
                .then(|| account.id().clone());
        request.image_borrowing.store(
            image_primary.is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );
        Ok(image_primary)
    }

    pub(super) fn session_round_robin_cursor(
        request: &CredentialSelectionInput<'_>,
        binding: Option<&ProviderSessionAffinityBinding>,
        cursor: u64,
    ) -> u64 {
        if request
            .attempt
            .account_selection_policy()
            .account_affinity()
            == AccountAffinity::Preferred
            && binding.is_some()
        {
            use sha2::{Digest, Sha256};
            request.affinity_key().map_or(cursor, |key| {
                let digest = Sha256::digest(key.expose_to_store().as_bytes());
                let mut bytes = [0; 8];
                bytes.copy_from_slice(&digest[..8]);
                u64::from_be_bytes(bytes)
            })
        } else {
            cursor
        }
    }

    pub(super) async fn assignment_cursor(
        &self,
        request: &CredentialSelectionInput<'_>,
        binding: Option<&ProviderSessionAffinityBinding>,
        pinned: bool,
        image_borrow: bool,
    ) -> Result<Option<u64>, CredentialSelectionError> {
        let policy = request.attempt.account_selection_policy();
        if request.attempt.is_diagnostic_required_account()
            || pinned
            || policy.strategy() != RotationStrategy::RoundRobin
            || (binding.is_some()
                && ((request.follows_root() && !image_borrow)
                    || policy.account_affinity() == AccountAffinity::Preferred))
        {
            return Ok(None);
        }
        self.session_affinity
            .round_robin_cursor(&self.provider_kind, request.attempt.client_api_key_ref())
            .await
            .map(Some)
            .map_err(Into::into)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Admission keeps the observed primary and cursor in one CAS"
    )]
    pub(super) async fn admit_selected_session(
        &self,
        request: &CredentialSelectionInput<'_>,
        expected: Option<&ProviderSessionAffinityBinding>,
        account: &ProviderAccountId,
        pinned: bool,
        image_primary: Option<&ProviderAccountId>,
        binding_off_shift: bool,
        queue_rejection: Option<gateway_core::concurrency::QueueRejection>,
        assignment_cursor: Option<u64>,
    ) -> Result<Option<ProviderSessionAffinityBinding>, CredentialSelectionError> {
        if request.image_request
            && self
                .image_primary_to_keep(
                    request,
                    expected
                        .map(ProviderSessionAffinityBinding::account_id)
                        .or(image_primary),
                    pinned,
                )
                .await?
                .as_ref()
                != image_primary
        {
            return Ok(None);
        }
        let key = request
            .affinity_key()
            .filter(|_| !request.attempt.is_diagnostic_required_account());
        let policy = request.attempt.account_selection_policy();
        let mut binding_account = image_primary.unwrap_or(account);
        if let Some(primary) = expected.filter(|primary| {
            policy.account_affinity() == AccountAffinity::Preferred
                && !binding_off_shift
                && !pinned
                && primary.account_id() != account
        }) {
            if !self
                .preferred_primary_needs_migration(
                    primary,
                    request.attempt.account_scope().map(Arc::as_ref),
                    if request.is_cache_preference() {
                        policy.with_migrate_session_on_account_loss(true)
                    } else {
                        policy
                    },
                    Duration::from_secs(
                        request
                            .attempt
                            .request_tuning()
                            .account_concurrency_wait_timeout_seconds,
                    ),
                )
                .await?
            {
                binding_account = primary.account_id();
            }
        } else {
            // 优先模式的分流判断已读取真实主账号，其余路径在提交绑定前做同样的终检。
            self.check_session_owner(request, expected, &[]).await?;
        }
        // Exact continuation is authorized independently and must not restore an old owner.
        if pinned && expected.is_some_and(|binding| binding.account_id() != account) {
            binding_account = expected.expect("observed binding").account_id();
        }
        let binding = expected
            .filter(|binding| {
                binding.account_id() == binding_account
                    && binding.token().expose_to_store() != "legacy"
            })
            .cloned()
            .unwrap_or_else(|| {
                ProviderSessionAffinityBinding::new(
                    binding_account.clone(),
                    BindingToken::generate(),
                )
            });
        let claim = key.map(|key| ProviderSessionClaim {
            key,
            expected,
            binding: &binding,
            ttl: policy.session_affinity_ttl(),
        });
        let admission = match assignment_cursor {
            Some(cursor) => Some(ProviderAccountAdmission::RoundRobin {
                client_key: request.attempt.client_api_key_ref(),
                cursor,
                session: claim,
            }),
            None => claim.map(ProviderAccountAdmission::Session),
        };
        let Some(admission) = admission else {
            return Ok(Some(binding));
        };
        let result = self.admit_account(admission).await;
        let result = match result {
            Err(_) if request.discard_optional_cache_preference() && claim.is_some() => {
                if let Some(cursor) = assignment_cursor {
                    self.admit_account(ProviderAccountAdmission::RoundRobin {
                        client_key: request.attempt.client_api_key_ref(),
                        cursor,
                        session: None,
                    })
                    .await
                } else {
                    Ok(true)
                }
            }
            result => result,
        }
        .map(|admitted| admitted.then_some(binding));
        if let Ok(Some(binding)) = &result
            && let Some(reason) = queue_rejection
            && let Some(previous) =
                expected.filter(|previous| previous.account_id() != binding.account_id())
        {
            tracing::info!(
                request_id = %request.attempt.request_id(),
                attempt_index = request.attempt.attempt_index().get(),
                reason = %reason,
                from_account_id = %previous.account_id(),
                to_account_id = %binding.account_id(),
                "OpenAI 账号排队失败后已迁移绑定"
            );
            request.attempt.trace().record_evidence(
                "account.binding.migrated",
                serde_json::json!({
                    "reason": reason.to_string(),
                    "fromAccountId": previous.account_id().as_str(),
                    "toAccountId": binding.account_id().as_str(),
                }),
            );
        }
        result
    }

    async fn admit_account(
        &self,
        admission: ProviderAccountAdmission<'_>,
    ) -> Result<bool, CredentialSelectionError> {
        let result = tokio::time::timeout(
            SESSION_AFFINITY_TIMEOUT,
            self.session_affinity
                .admit_account(&self.provider_kind, admission),
        )
        .await
        .unwrap_or_else(|source| {
            Err(ProviderStoreError::caused_by(
                gateway_core::provider_ports::ProviderStoreErrorKind::Unavailable,
                "admit provider account",
                source,
            ))
        });
        if admission.session().is_some() {
            result.map_err(binding_store_error)
        } else {
            result.map_err(Into::into)
        }
    }

    /// 只按 Key 分组授权和整号状态迁移，临时容量和单模型限制仍允许恢复热缓存
    async fn preferred_primary_needs_migration(
        &self,
        binding: &ProviderSessionAffinityBinding,
        scope: Option<&gateway_core::routing::FrozenAccountScope>,
        policy: gateway_core::account::AccountSelectionPolicy,
        recovery_window: Duration,
    ) -> Result<bool, CredentialSelectionError> {
        if policy.migrate_session_on_account_loss()
            && scope.is_some_and(|scope| scope.excluded_by_client_groups(binding.account_id()))
        {
            return Ok(true);
        }
        let Some(account) = self
            .repository
            .store()
            .get_account(binding.account_id())
            .await
            .map_err(|source| CredentialSelectionError::Store(Some(source.into())))?
            .filter(|account| account.can_retain_session(&self.provider_kind))
        else {
            return if policy.migrate_session_on_account_loss() {
                Ok(true)
            } else {
                Err(CredentialSelectionError::SessionMigrationBlocked)
            };
        };
        let now = SystemTime::now();
        // 接近 reset 时保留主账号，并给已到 reset 的额度复核同长度的恢复宽限
        Ok(account.quota().is_exhausted()
            && account.quota().reset_at().is_none_or(|reset| {
                reset
                    .duration_since(now)
                    .unwrap_or_else(|error| error.duration())
                    > recovery_window
            }))
    }
}
