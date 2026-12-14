//! Recovery uses the existing fixed-account diagnostic path and never clears quota state.
use super::{map_provider_error, map_store_error};
use crate::{
    model::{
        AdminError,
        accounts::{AccountRuntimeSnapshot, ConnectionTestEndpoint},
    },
    ports::{
        provider::ProviderAdminRegistry,
        store::{AccountRuntimeStore, AccountStore, SettingsStore},
    },
};
use chrono::{TimeDelta, Utc};
use gateway_core::{
    engine::probe::AccountProbeTarget,
    error::GatewayErrorKind,
    provider_ports::{ModelQuotaProbe, ProviderCooldownScope, ProviderScopedCooldown},
};
use gateway_core::{
    engine::probe::{AccountProbe, AccountProbeRequest},
    lifecycle::CancellationToken,
    provider_ports::AccountProtectionState,
    routing::UpstreamModelId,
};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

pub(crate) struct ErrorProtectionRecoveryService {
    pub accounts: Arc<dyn AccountStore>,
    pub runtime: Arc<dyn AccountRuntimeStore>,
    pub settings: Arc<dyn SettingsStore>,
    pub providers: ProviderAdminRegistry,
    pub probe: Arc<dyn AccountProbe>,
}

impl ErrorProtectionRecoveryService {
    async fn policy(&self) -> Result<gateway_core::account::AccountErrorProtection, AdminError> {
        let settings = self
            .settings
            .load_runtime_settings()
            .await
            .map_err(|e| map_store_error(e, "protection settings"))?;
        Ok(settings
            .request_tuning
            .account_error_protection
            .unwrap_or_default())
    }

    async fn execute(&self, state: &AccountProtectionState) -> Result<Option<bool>, AdminError> {
        let item = self
            .accounts
            .load_account(state.account_id.as_str(), AccountRuntimeSnapshot::default())
            .await
            .map_err(|e| map_store_error(e, "protection account"))?;
        let Some(item) = item else {
            return Ok(Some(true));
        };
        if item.account.credential_revision.get() != state.credential_revision.get() {
            return Ok(Some(true));
        }
        if !item.account.enabled {
            return Ok(None);
        }
        let provider = self
            .providers
            .require(&item.account.provider_kind)
            .map_err(|e| map_provider_error(e, "protection provider"))?;
        let model = if let Some(model) = &state.probe_model {
            UpstreamModelId::new(model.clone())
                .map_err(|_| AdminError::invalid("invalid protection model"))?
        } else {
            let models = provider
                .models(&state.account_id, false)
                .await
                .map_err(|e| map_provider_error(e, "protection models"))?;
            let Some(model) = models.models.into_iter().next() else {
                return Ok(Some(false));
            };
            model.id
        };
        let operation = provider
            .connection_test_operation_with_options(
                &model,
                "Reply with OK only.",
                ConnectionTestEndpoint::Responses,
                true,
            )
            .map_err(|e| map_provider_error(e, "protection request"))?;
        let result = self
            .probe
            .probe(AccountProbeRequest {
                target: gateway_core::engine::probe::AccountProbeTarget::FreezeRecovery(
                    state.account_id.clone(),
                ),
                provider_kind: item.account.provider_kind,
                upstream_model: model,
                operation,
            })
            .await;
        Ok(Some(result.is_ok()))
    }

    async fn probe_model_quota(
        &self,
        expected: &ProviderScopedCooldown,
    ) -> Result<Option<ModelQuotaProbe>, AdminError> {
        let probe = expected
            .quota_probe()
            .ok_or_else(|| AdminError::invalid("缺少模型额度探测计划"))?;
        let id = expected.account_id();
        let runtime = self
            .runtime
            .account_runtime(&[id.as_str().to_owned()])
            .await
            .map_err(|e| map_store_error(e, "model probe runtime"))?;
        let Some(stored) = self
            .accounts
            .load_account(id.as_str(), runtime)
            .await
            .map_err(|e| map_store_error(e, "model probe account"))?
        else {
            return Ok(None);
        };
        let provider = self
            .providers
            .require(&stored.account.provider_kind)
            .map_err(|e| map_provider_error(e, "model probe provider"))?;
        let account = stored.account;
        let ProviderCooldownScope::UpstreamModel(model) = expected.scope();
        if account.credential_revision.get() != expected.credential_revision().get()
            || !stored.model_cooldowns.iter().any(|item| {
                // Redis 以毫秒保存时刻，只有代次而非时间精度标识本次领取。
                item.scope() == expected.scope()
                    && item.credential_revision() == expected.credential_revision()
                    && item
                        .quota_probe()
                        .is_some_and(|p| p.generation == probe.generation)
            })
        {
            return Ok(None);
        }
        // 恢复诊断绕过本地冷却，不可用它绕开停用、账号保护或模型权限
        if !account.enabled
            || account.authentication_kind != "siwc"
            || stored.projection.status != gateway_core::account::AccountStatus::RateLimited
            || account.quota_paused
            || stored.projection.rate_limited_until.is_some()
            || !account.model_access.allows(model.as_str())
        {
            return Ok(Some(probe.postponed(SystemTime::now())));
        }
        let catalog = provider
            .models(id, false)
            .await
            .map_err(|error| map_provider_error(error, "model quota catalog"))?;
        if !catalog.models.iter().any(|entry| entry.id == *model) {
            return Ok(Some(probe.postponed(SystemTime::now())));
        }
        let operation = provider
            .connection_test_operation_with_options(
                model,
                "Reply with OK only.",
                ConnectionTestEndpoint::Responses,
                true,
            )
            .map_err(|error| map_provider_error(error, "model quota probe"))?;
        let result = self
            .probe
            .probe(AccountProbeRequest {
                target: AccountProbeTarget::FreezeRecovery(id.clone()),
                provider_kind: account.provider_kind,
                upstream_model: model.clone(),
                operation,
            })
            .await;
        let now = SystemTime::now();
        Ok(match result {
            Ok(_) => None,
            Err(error) if error.kind() == GatewayErrorKind::QuotaExhausted => Some(
                ModelQuotaProbe::schedule(now, probe.step.saturating_add(1), error.retry_after()),
            ),
            Err(_) => Some(probe.postponed(now)),
        })
    }

    pub(crate) async fn recover_model_quotas(&self) -> Result<(), AdminError> {
        // 模型探测与整号保护分开排队，不受错误保护开关影响。
        for expected in self
            .runtime
            .pending_model_probes()
            .await
            .map_err(|e| map_store_error(e, "model probe list"))?
        {
            let Some(probe) = expected
                .quota_probe()
                .filter(|probe| probe.at <= SystemTime::now())
            else {
                continue;
            };
            // 每次临近发送才按代次领取一条。60 秒后可重领，取消或崩溃不丢计划。
            let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
            let claim = probe.postponed(SystemTime::now());
            match tokio::time::timeout_at(
                deadline,
                self.runtime.finish_model_probe(&expected, Some(claim)),
            )
            .await
            {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => continue,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "领取模型额度探测失败");
                    continue;
                }
                Err(_) => {
                    tracing::warn!("领取模型额度探测超时");
                    continue;
                }
            }
            let claimed = expected.with_quota_probe(Some(claim));
            let next =
                match tokio::time::timeout_at(deadline, self.probe_model_quota(&claimed)).await {
                    Ok(Ok(next)) => next,
                    _ => Some(claim.postponed(SystemTime::now())),
                };
            if let Err(error) = self.runtime.finish_model_probe(&claimed, next).await {
                tracing::warn!(%error,"更新模型额度探测结果失败");
            }
        }
        Ok(())
    }

    pub(crate) async fn run_one(
        &self,
        cancellation: CancellationToken,
    ) -> Result<bool, AdminError> {
        let Some(state) = self
            .runtime
            .due_protections()
            .await
            .map_err(|e| map_store_error(e, "protection claim"))?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        let policy = self.policy().await?;
        let outcome = if !policy.enabled || !policy.probe_enabled {
            Some(true)
        } else {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Ok(false),
                result = tokio::time::timeout(Duration::from_secs(45), self.execute(&state)) =>
                    match result { Ok(Ok(value)) => value, _ => Some(false) },
            }
        };
        let Some(succeeded) = outcome else {
            return Ok(true);
        };
        if cancellation.is_cancelled() {
            return Ok(false);
        }
        let current = self.policy().await?;
        let postpone = (!succeeded && current.enabled && current.probe_enabled)
            .then(|| Utc::now() + TimeDelta::seconds(state.duration_seconds as i64));
        self.runtime
            .finish_protection(&state, postpone)
            .await
            .map_err(|e| map_store_error(e, "protection recovery"))?;
        Ok(true)
    }
}
