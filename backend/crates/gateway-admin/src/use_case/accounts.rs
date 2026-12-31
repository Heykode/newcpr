//! 统一账号目录与跨 Provider 动态分派。

use crate::model::account_groups::AccountGroupRef;
use crate::model::client_keys::ClientKeyBudgetReference;
use crate::model::provider_credentials::ProviderQuotaReadRequest;

use std::{collections::BTreeMap, num::NonZeroU32, sync::Arc};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::StreamExt as _;
use gateway_core::{
    account::{AccountConcurrencyLimit, ProviderAccountId},
    engine::probe::{AccountProbe, AccountProbeRequest},
    routing::{ProviderKind, UpstreamModelId},
    runtime::SnapshotControl,
};

use crate::{
    model::{
        AdminError, MutationContext,
        accounts::{
            AccountConnectionTest, AccountConnectionTestEvent, AccountConnectionTestEventStream,
            AccountListQuery, AccountPageItem, AccountUpdateResult, AccountUsage,
            AccountUsageWindowQuery, AccountsUpdateResult, BatchUpdateAccounts,
            TurnStateProbeOutcome, UpdateAccount,
        },
        group_monitor_quota::{monitor_learned_windows, monitor_learning_observations},
        observability::TimeRange,
        provider_credentials::{
            AccountDirectoryItem, AccountDirectoryPage, AccountExportBundle, AccountPersonalInfo,
            AccountRefreshResult, AccountUsageLookback, AccountUsagePeriod,
            ConsumeProviderResetCredit, PrepareCredentialRefresh, ProviderModels,
            ProviderProfileAvatar, ProviderQuota, ProviderQuotaRequest, ProviderQuotaWindow,
            ProviderResetCreditResult, ProviderResetCredits, ProviderSubscription,
            QuotaLocalUsageAttribution,
        },
        quota_forecast::{
            AccountQuotaForecastReport, account_quota_forecasts, current_window_estimate,
            forecast_window,
        },
        quota_forecast_sampling::{
            QuotaForecastPoint, QuotaForecastSample, select_forecast_sample,
        },
        quota_learning::{
            LearnedQuotaWindow, QuotaLearningEstimate, QuotaLearningObservation,
            QuotaLearningSource,
        },
    },
    ports::{
        provider::ProviderAdminRegistry,
        store::{AccountListContext, AccountRuntimeStore, AccountStore, SettingsStore},
    },
};

use super::{
    commit_credential_refresh, map_provider_error, map_store_error, publish_committed,
    validate_prepared_rotation,
};

fn account_health_range(now: chrono::DateTime<Utc>) -> TimeRange {
    // Align the short window to epoch five-minute boundaries so the store's
    // relative bucket indices map directly to the six UI cells.
    let current_bucket_start =
        chrono::DateTime::<Utc>::from_timestamp(now.timestamp().div_euclid(300) * 300, 0)
            .unwrap_or(now);
    TimeRange {
        start: current_bucket_start - Duration::minutes(25),
        end: current_bucket_start + Duration::minutes(5),
    }
}

fn apply_current_quota_estimates(
    quota: &ProviderQuota,
    samples: &[QuotaForecastSample],
    report: &mut AccountQuotaForecastReport,
) {
    for (forecast, period) in report
        .forecasts
        .iter_mut()
        .zip([AccountUsagePeriod::Weekly, AccountUsagePeriod::Monthly])
    {
        forecast.estimated_usd = None;
        forecast.remaining_usd = None;
        let selected = forecast_window(quota, period);
        let Some((window, _)) = selected else {
            continue;
        };
        // Preserve the paired report's usage and pause reason until independent
        // requests confirm the cycle. Other sampling limits do not block dynamic USD.
        if samples
            .iter()
            .any(|sample| sample.key == window.key && sample.awaiting_cycle_confirmation)
        {
            continue;
        }
        let Some(estimate) = current_window_estimate(window, report.generated_at) else {
            if forecast.estimated_tokens.is_none() {
                forecast
                    .unavailable_reason
                    .get_or_insert("本轮消费或已用比例不足，暂无额度估值。");
            }
            continue;
        };
        let Some(seconds) = window.window_seconds.filter(|seconds| *seconds > 0) else {
            continue;
        };
        forecast.estimated_usd =
            Some(estimate.total_usd * forecast.target_seconds as f64 / seconds as f64)
                .filter(|value| value.is_finite());
        forecast.remaining_usd = Some(estimate.remaining_usd);
        forecast.incomplete_cost = estimate.incomplete_cost;
        if let Some(source) = &mut forecast.source {
            source.usd = window.local_usage.as_ref().and_then(|usage| {
                usage
                    .costs
                    .iter()
                    .find(|cost| cost.currency.eq_ignore_ascii_case("USD"))
                    .and_then(|cost| cost.amount.to_string().parse().ok())
            });
        }
        forecast.unavailable_reason = None;
    }
}

/// 统一账号页消费的服务。
#[async_trait]
pub trait AccountsService: Send + Sync {
    async fn key_budget_references(
        &self,
        account_id: &ProviderAccountId,
        key_groups: &[AccountGroupRef],
    ) -> Result<Vec<ClientKeyBudgetReference>, AdminError>;

    async fn concurrency(
        &self,
        _account_id: &ProviderAccountId,
        _pool: crate::model::accounts::AccountConcurrencyPool,
        _page: u32,
        _page_size: u32,
    ) -> Result<Option<crate::model::accounts::AccountConcurrencyPage>, AdminError> {
        Ok(None)
    }

    async fn request_turn_state_probe(
        &self,
        _account_id: &ProviderAccountId,
        _model: &UpstreamModelId,
    ) -> Result<TurnStateProbeOutcome, AdminError> {
        Err(AdminError::invalid("当前 Provider 不支持 State 探测"))
    }

    async fn list(&self, query: AccountListQuery) -> Result<AccountDirectoryPage, AdminError>;

    async fn export(
        &self,
        context: &MutationContext,
        account_ids: Vec<ProviderAccountId>,
    ) -> Result<AccountExportBundle, AdminError>;

    async fn refresh(
        &self,
        context: &MutationContext,
        account_id: ProviderAccountId,
    ) -> Result<AccountRefreshResult, AdminError>;

    async fn recover(
        &self,
        context: &MutationContext,
        account_id: ProviderAccountId,
    ) -> Result<AccountRefreshResult, AdminError>;

    async fn update(
        &self,
        context: &MutationContext,
        command: UpdateAccount,
    ) -> Result<AccountUpdateResult, AdminError>;

    async fn batch_update(
        &self,
        context: &MutationContext,
        command: BatchUpdateAccounts,
    ) -> Result<AccountsUpdateResult, AdminError>;

    async fn quota(
        &self,
        account_id: &ProviderAccountId,
        refresh: bool,
    ) -> Result<AccountDirectoryItem, AdminError>;

    async fn quota_forecast(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<AccountQuotaForecastReport, AdminError>;

    /// Cached provider windows plus the same local window usage used by the account list.
    async fn current_quota(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<ProviderQuota, AdminError>;

    /// Learn monitor capacity from cached quota; account-list estimates stay independent.
    async fn monitor_quota(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<Vec<LearnedQuotaWindow>, AdminError>;

    /// Complete this sample's learning before resolving shared Plan references.
    async fn monitor_quotas(
        &self,
        account_ids: Vec<ProviderAccountId>,
    ) -> Vec<(String, Result<Vec<LearnedQuotaWindow>, AdminError>)>;

    async fn devices(
        &self,
        _account_id: &ProviderAccountId,
    ) -> Result<crate::model::account_devices::AccountDevices, AdminError> {
        Err(AdminError::invalid("该服务商不支持登录设备管理"))
    }

    async fn sign_out_devices(
        &self,
        _context: &MutationContext,
        _account_id: &ProviderAccountId,
        _version: &str,
        _operation: crate::model::account_devices::DeviceSignOut,
    ) -> Result<crate::model::account_devices::DeviceSignOutResult, AdminError> {
        Err(AdminError::invalid("该服务商不支持登录设备管理"))
    }

    async fn subscription(
        &self,
        _account_id: &ProviderAccountId,
        _expected_proxy_id: Option<&str>,
    ) -> Result<Option<ProviderSubscription>, AdminError> {
        Err(AdminError::invalid("该服务商不支持订阅查询"))
    }

    async fn personal_info(
        &self,
        _account_id: &ProviderAccountId,
    ) -> Result<AccountPersonalInfo, AdminError> {
        Err(AdminError::invalid("该服务商不支持个人信息查询"))
    }

    async fn profile_avatar(
        &self,
        _account_id: &ProviderAccountId,
    ) -> Result<ProviderProfileAvatar, AdminError> {
        Err(AdminError::invalid("该服务商不支持账号头像"))
    }

    async fn reset_credits(
        &self,
        _context: &MutationContext,
        _account_id: ProviderAccountId,
    ) -> Result<ProviderResetCredits, AdminError> {
        Err(AdminError::invalid("该服务商不支持额度重置"))
    }

    async fn consume_reset_credit(
        &self,
        _context: &MutationContext,
        _command: ConsumeProviderResetCredit,
    ) -> Result<ProviderResetCreditResult, AdminError> {
        Err(AdminError::invalid("该服务商不支持额度重置"))
    }

    async fn models(
        &self,
        account_id: &ProviderAccountId,
        refresh: bool,
    ) -> Result<ProviderModels, AdminError>;

    async fn model_catalog_document(
        &self,
        _account_id: &ProviderAccountId,
    ) -> Result<crate::model::provider_credentials::ProviderModelCatalogDocument, AdminError> {
        Err(AdminError::invalid("当前 Provider 不支持原生模型目录导出"))
    }

    async fn test_connection(
        &self,
        command: AccountConnectionTest,
    ) -> Result<AccountConnectionTestEventStream, AdminError>;
}

pub(crate) struct DefaultAccountsService {
    published: Option<gateway_core::runtime::RuntimeSnapshotHandle>,
    timezone: gateway_core::time::DeploymentTimeZone,
    accounts: Arc<dyn AccountStore>,
    account_runtime: Arc<dyn AccountRuntimeStore>,
    settings: Arc<dyn SettingsStore>,
    providers: ProviderAdminRegistry,
    snapshot: Arc<dyn SnapshotControl>,
    probe: Arc<dyn AccountProbe>,
    reset_store: Option<Arc<dyn crate::ports::reset_credits::ResetCreditsStore>>,
    relogin_store: Option<Arc<dyn crate::ports::relogin::ReloginStore>>,
    reset_credit_locks:
        Arc<futures::lock::Mutex<BTreeMap<ProviderAccountId, Arc<futures::lock::Mutex<()>>>>>,
}

struct MonitorQuotaSample {
    quota: ProviderQuota,
    observations: Vec<QuotaLearningObservation>,
    estimates: Vec<QuotaLearningEstimate>,
}

impl DefaultAccountsService {
    pub fn with_published(
        mut self,
        published: gateway_core::runtime::RuntimeSnapshotHandle,
    ) -> Self {
        self.published = Some(published);
        self
    }

    #[must_use]
    pub(crate) fn new(
        accounts: Arc<dyn AccountStore>,
        account_runtime: Arc<dyn AccountRuntimeStore>,
        settings: Arc<dyn SettingsStore>,
        providers: ProviderAdminRegistry,
        snapshot: Arc<dyn SnapshotControl>,
        probe: Arc<dyn AccountProbe>,
    ) -> Self {
        Self {
            published: None,
            timezone: Default::default(),
            accounts,
            account_runtime,
            settings,
            providers,
            snapshot,
            probe,
            reset_store: None,
            relogin_store: None,
            reset_credit_locks: Arc::new(futures::lock::Mutex::new(BTreeMap::new())),
        }
    }

    pub(crate) fn with_timezone(
        mut self,
        timezone: gateway_core::time::DeploymentTimeZone,
    ) -> Self {
        self.timezone = timezone;
        self
    }

    async fn load_rolling_usage(
        &self,
        items: &[AccountPageItem],
        now: DateTime<Utc>,
        quotas: Option<&[ProviderQuota]>,
    ) -> Result<BTreeMap<String, AccountUsage>, crate::ports::store::AdminStoreError> {
        let mut groups = BTreeMap::<AccountUsageLookback, Vec<String>>::new();
        for (index, item) in items.iter().enumerate() {
            let provider = self.providers.require(&item.account.provider_kind).ok();
            let needed_for_quota = provider.as_ref().is_some_and(|provider| {
                provider.needs_rolling_usage_for_quota(&item.account.authentication_kind)
            });
            if let Some(quotas) = quotas {
                if needed_for_quota || quotas[index].usage_window().is_some() {
                    continue;
                }
            } else if !needed_for_quota {
                continue;
            }
            let lookback = provider
                .as_deref()
                .map(|provider| provider.account_usage_lookback())
                .unwrap_or_default();
            groups
                .entry(lookback)
                .or_default()
                .push(item.account.id.clone());
        }
        let mut usage = BTreeMap::new();
        for (lookback, ids) in groups {
            let range = lookback.range(now, self.timezone).map_err(|_| {
                crate::ports::store::AdminStoreError::new(
                    crate::ports::store::AdminStoreErrorKind::Invalid,
                    "account usage",
                    "time range is unsupported",
                )
            })?;
            let rows = if quotas.is_some() {
                self.accounts
                    .load_account_usage_summary(range, &ids)
                    .await?
            } else {
                self.accounts.load_account_usage(range, &ids).await?
            };
            usage.extend(rows.into_iter().map(|row| (row.account_id.clone(), row)));
        }
        Ok(usage)
    }

    pub(crate) fn with_reset_store(
        mut self,
        store: Option<Arc<dyn crate::ports::reset_credits::ResetCreditsStore>>,
    ) -> Self {
        self.reset_store = store;
        self
    }

    pub(crate) fn with_relogin_store(
        mut self,
        store: Option<Arc<dyn crate::ports::relogin::ReloginStore>>,
    ) -> Self {
        self.relogin_store = store;
        self
    }

    async fn default_concurrency_limit(&self) -> Result<NonZeroU32, AdminError> {
        let settings = self
            .settings
            .load_runtime_settings()
            .await
            .map_err(|error| map_store_error(error, "runtime settings"))?;
        NonZeroU32::new(settings.max_concurrent_per_account)
            .ok_or_else(|| AdminError::internal("运行时账号并发上限不合法"))
    }

    async fn reset_credit_lock(
        &self,
        account_id: &ProviderAccountId,
    ) -> Arc<futures::lock::Mutex<()>> {
        let mut locks = self.reset_credit_locks.lock().await;
        Arc::clone(
            locks
                .entry(account_id.clone())
                .or_insert_with(|| Arc::new(futures::lock::Mutex::new(()))),
        )
    }

    async fn read_quotas(
        providers: &ProviderAdminRegistry,
        items: &[AccountPageItem],
        rolling_usage: &BTreeMap<String, AccountUsage>,
    ) -> Vec<ProviderQuota> {
        let mut groups = BTreeMap::<_, Vec<usize>>::new();
        for (index, item) in items.iter().enumerate() {
            groups
                .entry(&item.account.provider_kind)
                .or_default()
                .push(index);
        }
        let batches = groups.into_iter().map(|(kind, indices)| async move {
            let provider = match providers.require(kind) {
                Ok(provider) => provider,
                Err(error) => {
                    tracing::warn!(
                        provider = %kind,
                        error = %error,
                        "account directory provider is not registered; showing empty quota"
                    );
                    return Vec::new();
                }
            };
            let requests = indices
                .iter()
                .map(|&index| {
                    let account = &items[index].account;
                    crate::model::provider_credentials::ProviderQuotaReadRequest {
                        account,
                        rolling_usage: rolling_usage.get(&account.id),
                        for_settings: false,
                    }
                })
                .collect::<Vec<_>>();
            let results = provider.read_quotas(&requests).await;
            if results.len() != indices.len() {
                tracing::warn!(
                    provider = %kind,
                    expected = indices.len(),
                    actual = results.len(),
                    "account directory quota batch has invalid length; showing empty quota"
                );
                return Vec::new();
            }
            indices
                .into_iter()
                .zip(results)
                .map(|(index, result)| {
                    let quota = result.unwrap_or_else(|error| {
                        tracing::warn!(
                            account_id = %items[index].account.id,
                            error = %error,
                            "account directory quota projection failed; showing empty quota"
                        );
                        empty_quota()
                    });
                    (index, quota)
                })
                .collect::<Vec<_>>()
        });
        // Provider 可独立完成，回填原页顺序并保留未注册或失败账号的位置
        let mut quotas = vec![empty_quota(); items.len()];
        for (index, quota) in futures::future::join_all(batches)
            .await
            .into_iter()
            .flatten()
        {
            quotas[index] = quota;
        }
        quotas
    }

    async fn load_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<AccountPageItem, AdminError> {
        let runtime = self
            .account_runtime
            .account_runtime(&[account_id.as_str().to_owned()])
            .await
            .map_err(|error| map_store_error(error, "account runtime"))?;
        self.accounts
            .load_account(account_id.as_str(), runtime)
            .await
            .map_err(|error| map_store_error(error, "provider account"))?
            .ok_or_else(|| AdminError::not_found("服务商账号不存在"))
    }

    async fn provider_for_account(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<
        (
            AccountPageItem,
            Arc<dyn crate::ports::provider::ProviderAdmin>,
        ),
        AdminError,
    > {
        let item = self.load_account(account_id).await?;
        let provider = self
            .providers
            .require(&item.account.provider_kind)
            .map_err(|error| map_provider_error(error, "provider account"))?;
        Ok((item, provider))
    }

    async fn learn_monitor_quota(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<MonitorQuotaSample, AdminError> {
        let (stored, provider) = self.provider_for_account(account_id).await?;
        let quota = provider
            .quota(ProviderQuotaRequest {
                account_id: account_id.clone(),
                refresh: false,
                rolling_usage: None,
            })
            .await
            .map_err(|error| map_provider_error(error, "monitor quota snapshot"))?;
        let mut observations = monitor_learning_observations(
            account_id.as_str(),
            stored.account.provider_kind.as_str(),
            stored.account.plan_type.as_deref(),
            &quota,
            Utc::now(),
        );
        for observation in &mut observations {
            let start = (observation.reset_at
                - Duration::minutes(i64::from(observation.window_minutes)))
            .max(stored.account.created_at);
            if start >= observation.observed_at {
                continue;
            }
            let usage = self
                .accounts
                .load_quota_learning_usage(&AccountUsageWindowQuery {
                    models: None,
                    account_id: account_id.to_string(),
                    key: observation.window_key.clone(),
                    range: TimeRange {
                        start,
                        end: observation.observed_at,
                    },
                })
                .await
                .map_err(|error| map_store_error(error, "monitor aligned usage"))?;
            // Unknown fees do not erase a positive known subtotal or inherited capacity.
            observation.observed_cost_usd = (usage.usd.is_finite()
                && usage.usd >= 0.0
                && (usage.usd > 0.0 || usage.unavailable_cost_count == 0))
                .then_some(usage.usd);
        }
        let estimates = self
            .accounts
            .record_quota_learning(&observations)
            .await
            .map_err(|error| map_store_error(error, "monitor quota learning"))?;
        Ok(MonitorQuotaSample {
            quota,
            observations,
            estimates,
        })
    }

    async fn attach_quota_local_usage(
        &self,
        accounts: &[AccountPageItem],
        quotas: &mut [ProviderQuota],
    ) -> Result<(), AdminError> {
        let windows = accounts
            .iter()
            .zip(quotas.iter())
            .flat_map(|(item, quota)| {
                quota
                    .windows
                    .iter()
                    .filter(|window| window.local_usage.is_none())
                    .filter_map(|window| quota_usage_window(&item.account.id, window))
            })
            .collect::<Vec<_>>();
        if windows.is_empty() {
            return Ok(());
        }
        let usage_by_window = self
            .accounts
            .load_account_usage_by_windows(&windows)
            .await
            .map_err(|error| map_store_error(error, "quota window usage"))?
            .into_iter()
            .map(|result| ((result.account_id, result.key), result.usage))
            .collect::<BTreeMap<_, _>>();
        for (item, quota) in accounts.iter().zip(quotas) {
            for window in &mut quota.windows {
                if window.local_usage.is_none()
                    && window.local_usage_attribution != QuotaLocalUsageAttribution::Unavailable
                {
                    window.local_usage = usage_by_window
                        .get(&(item.account.id.clone(), window.key.clone()))
                        .cloned();
                }
            }
        }
        Ok(())
    }

    async fn load_directory_item(
        &self,
        account_id: &ProviderAccountId,
        refresh_quota: bool,
    ) -> Result<AccountDirectoryItem, AdminError> {
        let (stored, provider) = self.provider_for_account(account_id).await?;
        let account = &stored.account;
        if refresh_quota
            && !provider
                .account_capabilities(account_id, &account.authentication_kind)
                .quota_refresh
        {
            return Err(AdminError::invalid("该账号不支持刷新额度"));
        }
        let mut protections = self
            .account_runtime
            .account_protections(&[(account.id.clone(), account.credential_revision)])
            .await
            .map_err(|e| map_store_error(e, "account protection"))?;
        let now = Utc::now();
        let ids = vec![account.id.clone()];
        let (
            mut rolling_usage,
            health_usage,
            mut cumulative_costs,
            mut purchase_costs,
            mut codex_quota_overdraft,
        ) = futures::try_join!(
            self.load_rolling_usage(std::slice::from_ref(&stored), now, None),
            self.accounts
                .load_account_health_timeline(account_health_range(now), &ids),
            self.accounts.load_account_cumulative_costs(&ids),
            self.accounts.load_account_purchase_costs(&ids),
            self.accounts.load_codex_quota_overdraft(&ids),
        )
        .map_err(|error| map_store_error(error, "account usage"))?;
        let overdraft_windows = codex_quota_overdraft
            .values()
            .flat_map(|state| {
                state.windows.iter().filter_map(|window| {
                    let start = window.started_at?;
                    window.active.then(|| AccountUsageWindowQuery {
                        models: None,
                        account_id: state.account_id.clone(),
                        key: format!("{}:{}", state.account_id, window.window_key),
                        range: TimeRange { start, end: now },
                    })
                })
            })
            .collect::<Vec<_>>();
        let overdraft_usage = self
            .accounts
            .load_account_usage_by_windows(&overdraft_windows)
            .await
            .map_err(|error| map_store_error(error, "Codex quota overdraft usage"))?
            .into_iter()
            .map(|value| (value.key, value.usage))
            .collect::<BTreeMap<_, _>>();
        for state in codex_quota_overdraft.values_mut() {
            for window in &mut state.windows {
                window.stats = overdraft_usage
                    .get(&format!("{}:{}", state.account_id, window.window_key))
                    .cloned();
            }
        }
        let health_timeline = health_usage
            .into_iter()
            .next()
            .as_ref()
            .map(|usage| usage.request_buckets.clone())
            .unwrap_or_default();
        let mut quota = provider
            .quota(ProviderQuotaRequest {
                account_id: account_id.clone(),
                refresh: refresh_quota,
                rolling_usage: rolling_usage.get(&account.id).cloned(),
            })
            .await
            .map_err(|error| map_provider_error(error, "provider quota"))?;
        let mut stored = if refresh_quota {
            self.load_account(account_id).await?
        } else {
            stored
        };
        self.attach_quota_local_usage(
            std::slice::from_ref(&stored),
            std::slice::from_mut(&mut quota),
        )
        .await?;
        let quota_slice = std::slice::from_ref(&quota);
        rolling_usage.extend(
            self.load_rolling_usage(std::slice::from_ref(&stored), now, Some(quota_slice))
                .await
                .map_err(|error| map_store_error(error, "account usage"))?,
        );
        let lookback = provider.account_usage_lookback();
        let (usage, usage_period) =
            resolve_account_usage(&quota, rolling_usage.remove(&stored.account.id), lookback);
        let mut overdraft = codex_quota_overdraft.remove(account_id.as_str());
        project_overdraft(overdraft.as_mut(), &quota);
        let default_concurrency = self.default_concurrency_limit().await?;
        Ok(AccountDirectoryItem {
            connection: stored.connection,
            daybreak: provider.cached_daybreak_tiers(&stored.account),
            schedule_duty: self
                .published
                .as_ref()
                .and_then(|p| p.acquire().ok())
                .and_then(|snapshot| {
                    snapshot.account_schedule_duty(account_id, now.into(), quota.shift_usage)
                }),
            model_cooldowns: stored.model_cooldowns,
            platform_icon: stored.platform_icon,
            outbound_proxy_summary: stored.outbound_proxy_summary,
            effective_egress_mode: stored.effective_egress_mode,
            capabilities: provider
                .account_capabilities(account_id, &stored.account.authentication_kind),
            error_protection: protections.remove(account_id.as_str()).map(Into::into),
            codex_quota_overdraft: overdraft,
            purchase_cost: purchase_costs.remove(account_id.as_str()),
            turn_state: None,
            effective_concurrency_limit: stored
                .account
                .concurrency_limit
                .map_or(default_concurrency, AccountConcurrencyLimit::into_non_zero),
            in_flight: stored.in_flight,
            health_timeline,
            cumulative_costs: cumulative_costs
                .remove(account_id.as_str())
                .unwrap_or_default(),
            plan_type_display: self.providers.resolve_account_plan(
                stored.account.provider_kind.as_str(),
                &mut stored.account.plan_type,
                Some(&quota),
            ),
            projection: stored.projection,
            usage,
            usage_period,
            account: stored.account,
            quota,
        })
    }
}

#[async_trait]
impl AccountsService for DefaultAccountsService {
    async fn concurrency(
        &self,
        account_id: &ProviderAccountId,
        pool: crate::model::accounts::AccountConcurrencyPool,
        page: u32,
        page_size: u32,
    ) -> Result<Option<crate::model::accounts::AccountConcurrencyPage>, AdminError> {
        if page == 0 || !(1..=100).contains(&page_size) {
            return Err(AdminError::invalid("并发详情分页参数不合法"));
        }
        self.load_account(account_id).await?;
        self.account_runtime
            .concurrency(account_id.as_str(), pool, page, page_size)
            .await
            .map_err(|error| map_store_error(error, "account concurrency"))
    }

    async fn list(&self, mut query: AccountListQuery) -> Result<AccountDirectoryPage, AdminError> {
        query.plan_type = query
            .plan_type
            .map(|filter| self.providers.resolve_account_plan_filter(filter))
            .transpose()
            .map_err(|error| map_provider_error(error, "account plan filter"))?;
        let runtime = self
            .account_runtime
            .active_rate_limits()
            .await
            .map_err(|error| map_store_error(error, "account runtime"))?;
        let mut page = self
            .accounts
            .list_accounts(
                query,
                AccountListContext {
                    runtime,
                    plan_sort: Some(&self.providers),
                },
            )
            .await
            .map_err(|error| map_store_error(error, "account directory"))?;
        let mut protections = self
            .account_runtime
            .account_protections(
                &page
                    .items
                    .iter()
                    .map(|item| (item.account.id.clone(), item.account.credential_revision))
                    .collect::<Vec<_>>(),
            )
            .await
            .map_err(|e| map_store_error(e, "account protection"))?;
        let page_ids = page
            .items
            .iter()
            .map(|item| item.account.id.clone())
            .collect::<Vec<_>>();
        if !page_ids.is_empty()
            && let Ok(in_flight) = self.account_runtime.account_in_flight(&page_ids).await
        {
            for item in &mut page.items {
                item.in_flight = in_flight
                    .as_ref()
                    .map(|values| values.get(&item.account.id).copied().unwrap_or(0));
            }
        }
        let now = Utc::now();
        let ids = page
            .items
            .iter()
            .map(|item| item.account.id.clone())
            .collect::<Vec<_>>();
        let (
            mut rolling_usage,
            health_usage,
            mut cumulative_costs,
            mut purchase_costs,
            mut codex_quota_overdraft,
        ) = futures::try_join!(
            self.load_rolling_usage(&page.items, now, None),
            self.accounts
                .load_account_health_timeline(account_health_range(now), &ids),
            self.accounts.load_account_cumulative_costs(&ids),
            self.accounts.load_account_purchase_costs(&ids),
            self.accounts.load_codex_quota_overdraft(&ids),
        )
        .map_err(|error| map_store_error(error, "account usage"))?;
        let overdraft_windows = codex_quota_overdraft
            .values()
            .flat_map(|state| {
                state.windows.iter().filter_map(|window| {
                    let start = window.started_at?;
                    window.active.then(|| AccountUsageWindowQuery {
                        models: None,
                        account_id: state.account_id.clone(),
                        key: format!("{}:{}", state.account_id, window.window_key),
                        range: TimeRange { start, end: now },
                    })
                })
            })
            .collect::<Vec<_>>();
        let overdraft_usage = self
            .accounts
            .load_account_usage_by_windows(&overdraft_windows)
            .await
            .map_err(|error| map_store_error(error, "Codex quota overdraft usage"))?
            .into_iter()
            .map(|value| (value.key, value.usage))
            .collect::<BTreeMap<_, _>>();
        for state in codex_quota_overdraft.values_mut() {
            for window in &mut state.windows {
                window.stats = overdraft_usage
                    .get(&format!("{}:{}", state.account_id, window.window_key))
                    .cloned();
            }
        }
        let health_usage = health_usage
            .into_iter()
            .map(|usage| (usage.account_id.clone(), usage))
            .collect::<BTreeMap<_, _>>();
        let mut quotas = Self::read_quotas(&self.providers, &page.items, &rolling_usage).await;
        self.attach_quota_local_usage(&page.items, &mut quotas)
            .await?;
        rolling_usage.extend(
            self.load_rolling_usage(&page.items, now, Some(&quotas))
                .await
                .map_err(|error| map_store_error(error, "account usage"))?,
        );
        let default_concurrency = self.default_concurrency_limit().await?;
        let published = self.published.as_ref().and_then(|p| p.acquire().ok());
        let items = page
            .items
            .into_iter()
            .zip(quotas)
            .map(|(mut item, quota)| {
                let mut overdraft = codex_quota_overdraft.remove(&item.account.id);
                project_overdraft(overdraft.as_mut(), &quota);
                let health_timeline = health_usage
                    .get(&item.account.id)
                    .map(|usage| usage.request_buckets.clone())
                    .unwrap_or_default();
                let lookback = self
                    .providers
                    .require(&item.account.provider_kind)
                    .map(|provider| provider.account_usage_lookback())
                    .unwrap_or_default();
                let (usage, usage_period) =
                    resolve_account_usage(&quota, rolling_usage.remove(&item.account.id), lookback);
                let capabilities = self
                    .providers
                    .require(&item.account.provider_kind)
                    .ok()
                    .and_then(|provider| {
                        ProviderAccountId::new(item.account.id.clone())
                            .ok()
                            .map(|id| {
                                provider
                                    .account_capabilities(&id, &item.account.authentication_kind)
                            })
                    })
                    .unwrap_or_default();
                AccountDirectoryItem {
                    connection: item.connection,
                    daybreak: self
                        .providers
                        .require(&item.account.provider_kind)
                        .map(|p| p.cached_daybreak_tiers(&item.account))
                        .unwrap_or_default(),
                    schedule_duty: published.as_ref().and_then(|snapshot| {
                        ProviderAccountId::new(item.account.id.clone())
                            .ok()
                            .and_then(|id| {
                                snapshot.account_schedule_duty(&id, now.into(), quota.shift_usage)
                            })
                    }),
                    model_cooldowns: item.model_cooldowns,
                    platform_icon: item.platform_icon,
                    outbound_proxy_summary: item.outbound_proxy_summary,
                    effective_egress_mode: item.effective_egress_mode,
                    capabilities,
                    error_protection: protections.remove(&item.account.id).map(Into::into),
                    codex_quota_overdraft: overdraft,
                    purchase_cost: purchase_costs.remove(&item.account.id),
                    turn_state: None,
                    effective_concurrency_limit: item
                        .account
                        .concurrency_limit
                        .map_or(default_concurrency, AccountConcurrencyLimit::into_non_zero),
                    in_flight: item.in_flight,
                    health_timeline,
                    cumulative_costs: cumulative_costs
                        .remove(&item.account.id)
                        .unwrap_or_default(),
                    plan_type_display: self.providers.resolve_account_plan(
                        item.account.provider_kind.as_str(),
                        &mut item.account.plan_type,
                        Some(&quota),
                    ),
                    usage,
                    usage_period,
                    account: item.account,
                    projection: item.projection,
                    quota,
                }
            })
            .collect();
        Ok(AccountDirectoryPage {
            config_revision: page.config_revision,
            items,
            total: page.total,
            summary: page.summary,
        })
    }

    async fn export(
        &self,
        context: &MutationContext,
        account_ids: Vec<ProviderAccountId>,
    ) -> Result<AccountExportBundle, AdminError> {
        if account_ids.is_empty() || account_ids.len() > 200 {
            return Err(AdminError::invalid("账号导出数量必须在 1 到 200 之间"));
        }
        let exported_ids = account_ids.clone();
        let scopes = self
            .accounts
            .credential_export_scopes(&account_ids)
            .await
            .map_err(|error| map_store_error(error, "credential export scope"))?;
        let mut grouped = BTreeMap::<ProviderKind, Vec<(ProviderAccountId, String)>>::new();
        let mut relogin_candidates = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for account_id in account_ids {
            if !seen.insert(account_id.clone()) {
                return Err(AdminError::invalid("账号导出列表包含重复 ID"));
            }
            let scope = scopes
                .get(account_id.as_str())
                .ok_or_else(|| AdminError::not_found("部分账号不存在"))?;
            let provider = self
                .providers
                .require(&scope.provider_kind)
                .map_err(|error| map_provider_error(error, "provider account export"))?;
            if !provider
                .account_capabilities(&account_id, &scope.authentication_kind)
                .credential_export
            {
                return Err(AdminError::invalid("所选账号不支持导出"));
            }
            grouped
                .entry(scope.provider_kind.clone())
                .or_default()
                .push((account_id, scope.authentication_kind.clone()));
        }
        let mut documents = Vec::with_capacity(grouped.len());
        let mut local_accounts = Vec::with_capacity(exported_ids.len());
        for (provider_kind, ids) in grouped {
            let provider = self
                .providers
                .require(&provider_kind)
                .map_err(|error| map_provider_error(error, "provider account export"))?;
            let credentials = self
                .accounts
                .load_credentials_for_export(&provider_kind, &ids)
                .await
                .map_err(|error| map_store_error(error, "provider account export"))?;
            for (index, input) in credentials.iter().enumerate() {
                use gateway_core::account::CredentialState;
                let account = &input.account;
                let status = if !account.enabled {
                    "disabled"
                } else if account.quota.is_exhausted() {
                    "quota_exhausted"
                } else {
                    match account.credential_state {
                        CredentialState::Expired | CredentialState::Invalid => "expired",
                        CredentialState::Banned => "banned",
                        CredentialState::Unknown | CredentialState::Ready => "active",
                    }
                };
                local_accounts.push(crate::model::provider_credentials::AccountExportMetadata {
                    id: account.id.clone(),
                    provider: provider_kind.clone(),
                    index,
                    status,
                    created_at: account.created_at,
                    updated_at: account.updated_at,
                });
                if input.account.provider_kind.as_str() == "openai"
                    && input.account.authentication_kind == "oauth"
                    && let Some(email) = &input.account.email
                {
                    let id = ProviderAccountId::new(input.account.id.clone())
                        .map_err(|_| AdminError::internal("账号 ID 无效"))?;
                    relogin_candidates.push((id, email.clone()));
                }
            }
            documents.push(
                provider
                    .export_credentials(credentials)
                    .await
                    .map_err(|error| map_provider_error(error, "provider account export"))?,
            );
        }
        let mut relogin = Vec::new();
        if let Some(store) = self.relogin_store.as_deref() {
            let entries = store
                .entries()
                .await
                .map_err(|error| map_store_error(error, "account relogin export"))?;
            let mut audited = Vec::new();
            for (account_id, email) in relogin_candidates {
                let Some(entry) = entries
                    .iter()
                    .find(|entry| entry.email.eq_ignore_ascii_case(&email))
                else {
                    continue;
                };
                if entry.validate_totp().is_err() {
                    continue;
                }
                audited.push(entry.id.clone());
                relogin.push(crate::model::provider_credentials::AccountExportRelogin {
                    account_id,
                    email: entry.email.clone(),
                    password: entry.password.clone(),
                    mfa_secret: entry.mfa_secret.clone(),
                });
            }
            audited.sort();
            audited.dedup();
            if !audited.is_empty() {
                store
                    .record_export(
                        &audited,
                        crate::model::relogin::ReloginExportFormat::Json,
                        context,
                    )
                    .await
                    .map_err(|error| map_store_error(error, "account relogin export audit"))?;
            }
        }
        self.accounts
            .record_credential_export(&exported_ids, context)
            .await
            .map_err(|error| map_store_error(error, "provider account export audit"))?;
        Ok(AccountExportBundle {
            exported_at: Utc::now(),
            documents,
            local_accounts,
            relogin,
        })
    }

    async fn refresh(
        &self,
        context: &MutationContext,
        account_id: ProviderAccountId,
    ) -> Result<AccountRefreshResult, AdminError> {
        let (stored, provider) = self.provider_for_account(&account_id).await?;
        let account = stored.account;
        let prepared = provider
            .prepare_refresh(PrepareCredentialRefresh {
                account: account.clone(),
            })
            .await
            .map_err(|error| map_provider_error(error, "provider credential refresh"))?;
        validate_prepared_rotation(&account, &prepared, "provider credential refresh")?;
        let result = commit_credential_refresh(
            self.accounts.as_ref(),
            prepared,
            context,
            "provider credential refresh",
        )
        .await?;
        provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                std::slice::from_ref(&result.account_id),
            ))
            .await;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        let account = self.load_directory_item(&result.account_id, false).await?;
        Ok(AccountRefreshResult {
            config_revision: result.config_revision,
            account,
        })
    }

    async fn recover(
        &self,
        context: &MutationContext,
        account_id: ProviderAccountId,
    ) -> Result<AccountRefreshResult, AdminError> {
        let (stored, provider) = self.provider_for_account(&account_id).await?;
        let config_revision = if stored.account.enabled {
            self.account_runtime
                .clear_protection(account_id.as_str(), stored.account.credential_revision)
                .await
                .map_err(|e| map_store_error(e, "clear account protection"))?;
            self.accounts
                .recover_account(&account_id, context)
                .await
                .map_err(|error| map_store_error(error, "provider account recovery"))?
                .config_revision
        } else {
            // 停用只表示不参与调度，重新启用不能抹除已观测的额度、凭据或冷却事实。
            self.accounts
                .batch_update_accounts(
                    BatchUpdateAccounts {
                        platform_icon: None,
                        credential_proxy_id: None,
                        quota_settings: None,
                        auto_use_quota_credits: None,
                        purchase_cost: None,
                        egress_mode: None,
                        model_access: None,
                        custom_name: None,
                        account_ids: vec![account_id.to_string()],
                        enabled: Some(true),
                        turn_state_injection_enabled: None,
                        request_proxy_source: Default::default(),
                        concurrency_limit: None,
                        rpm_limit: None,
                        weight: None,
                        group_ids: None,
                        outbound_proxy: None,
                    },
                    Default::default(),
                    context,
                )
                .await
                .map_err(|error| map_store_error(error, "enable provider account"))?
                .config_revision
        };
        provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                std::slice::from_ref(&account_id),
            ))
            .await;
        publish_committed(self.snapshot.as_ref(), config_revision).await?;
        let account = self.load_directory_item(&account_id, false).await?;
        Ok(AccountRefreshResult {
            config_revision,
            account,
        })
    }

    async fn update(
        &self,
        context: &MutationContext,
        mut command: UpdateAccount,
    ) -> Result<AccountUpdateResult, AdminError> {
        command.custom_name = command
            .custom_name
            .map(|value| crate::model::accounts::normalize_custom_name(value.as_deref()))
            .transpose()?;
        let account_id = ProviderAccountId::new(command.account_id.clone())
            .map_err(|_| AdminError::invalid("服务商账号 ID 不合法"))?;
        let (item, provider) = self.provider_for_account(&account_id).await?;
        if command
            .request_proxy_source
            .is_some_and(|source| !source.supports_provider(item.account.provider_kind.as_str()))
        {
            return Err(AdminError::invalid("账号请求代理池仅支持 OpenAI 账号"));
        }
        if command.egress_mode.is_some() && item.account.provider_kind.as_str() != "openai" {
            return Err(AdminError::invalid("IPv6 出口策略仅支持 OpenAI 账号"));
        }
        if command.connection.is_some() && item.connection.is_none() {
            return Err(AdminError::invalid("该账号不支持编辑传输方式"));
        }
        let enabled = command.enabled;
        let result = self
            .accounts
            .update_account(command, context)
            .await
            .map_err(|error| map_store_error(error, "provider account"))?;
        if !enabled {
            provider.account_unavailable(&account_id).await;
        }
        provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                std::slice::from_ref(&account_id),
            ))
            .await;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        Ok(result)
    }

    async fn batch_update(
        &self,
        context: &MutationContext,
        mut command: BatchUpdateAccounts,
    ) -> Result<AccountsUpdateResult, AdminError> {
        command.custom_name = command
            .custom_name
            .map(|value| crate::model::accounts::normalize_custom_name(value.as_deref()))
            .transpose()?;
        let account_ids = command
            .account_ids
            .iter()
            .map(|id| {
                ProviderAccountId::new(id.clone())
                    .map_err(|_| AdminError::invalid("服务商账号 ID 不合法"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut providers = BTreeMap::<
            ProviderKind,
            (
                Arc<dyn crate::ports::provider::ProviderAdmin>,
                Vec<ProviderAccountId>,
                Vec<ProviderAccountId>,
            ),
        >::new();
        let mut pauses = BTreeMap::new();
        // 未修改额度时只需按平台分派提交后的通知，批量读取归属即可
        let scopes = if command.quota_settings.is_none()
            && command.auto_use_quota_credits.is_none()
            && command.request_proxy_source.is_none()
            && command.turn_state_injection_enabled != Some(true)
        {
            Some(
                self.accounts
                    .credential_export_scopes(&account_ids)
                    .await
                    .map_err(|error| map_store_error(error, "provider accounts"))?,
            )
        } else {
            None
        };
        for account_id in &account_ids {
            if let Some(scopes) = &scopes {
                let scope = scopes
                    .get(account_id.as_str())
                    .ok_or_else(|| AdminError::not_found("服务商账号不存在"))?;
                let provider = self
                    .providers
                    .require(&scope.provider_kind)
                    .map_err(|error| map_provider_error(error, "provider account"))?;
                let (_, selected, _) = providers
                    .entry(scope.provider_kind.clone())
                    .or_insert_with(|| (provider, Vec::new(), Vec::new()));
                selected.push(account_id.clone());
                continue;
            }
            let (mut item, provider) = self.provider_for_account(account_id).await?;
            if let Some(settings) = &command.quota_settings {
                if !provider
                    .account_capabilities(account_id, &item.account.authentication_kind)
                    .quota_settings_supported
                {
                    return Err(AdminError::invalid("该账号不支持额度桶设置"));
                }
                let previous_settings = item.account.quota_settings.clone();
                let settings = settings.clone();
                let mut observed_at = None;
                let mut paused = false;
                if !settings.is_empty() {
                    item.account.quota_settings = settings.clone();
                    let quota = provider
                        .read_quotas(&[ProviderQuotaReadRequest {
                            account: &item.account,
                            rolling_usage: None,
                            for_settings: true,
                        }])
                        .await
                        .into_iter()
                        .next()
                        .ok_or_else(|| AdminError::invalid("缺少账号额度观测结果"))?
                        .map_err(|error| map_provider_error(error, "provider quota"))?;
                    for key in settings.keys() {
                        let window = quota.windows.iter().find(|window| window.key == key);
                        if window.is_none() && !previous_settings.contains(key) {
                            return Err(AdminError::invalid("只能设置已观测的额度桶"));
                        }
                        if window.is_some_and(|window| {
                            window.local_usage_attribution
                                != QuotaLocalUsageAttribution::AccountWide
                        }) {
                            return Err(AdminError::invalid("只能设置通用额度桶"));
                        }
                    }
                    observed_at = quota.observed_at;
                    paused = !quota.paused_windows.is_empty();
                }
                pauses.insert(
                    item.account.id.clone(),
                    crate::model::accounts::PreparedQuotaPause {
                        settings,
                        previous_settings,
                        revision: item.account.credential_revision,
                        observed_at,
                        access_observed_at: item.account.quota.observed_at().map(Into::into),
                        paused,
                    },
                );
            }
            if command.request_proxy_source.is_some_and(|source| {
                !source.supports_provider(item.account.provider_kind.as_str())
            }) {
                return Err(AdminError::invalid("账号请求代理池仅支持 OpenAI 账号"));
            }
            if command.turn_state_injection_enabled == Some(true)
                && item.account.provider_kind.as_str() != "openai"
            {
                return Err(AdminError::invalid(
                    "State 开关仅支持 OpenAI 账号，请调整选择",
                ));
            }
            if command.auto_use_quota_credits.is_some()
                && (!matches!(
                    item.account.provider_kind.as_str(),
                    "openai" | "antigravity"
                ) || item.account.authentication_kind != "oauth")
            {
                return Err(AdminError::invalid("该账号不支持使用额度点数"));
            }
            let (_, selected, exhausted) = providers
                .entry(item.account.provider_kind)
                .or_insert_with(|| (provider, Vec::new(), Vec::new()));
            selected.push(account_id.clone());
            if command.auto_use_quota_credits == Some(true)
                && !item.account.auto_use_quota_credits
                && item.account.quota.is_exhausted()
            {
                exhausted.push(account_id.clone());
            }
        }
        let enabled = command.enabled;
        let result = self
            .accounts
            .batch_update_accounts(command, pauses, context)
            .await
            .map_err(|error| map_store_error(error, "provider accounts"))?;
        for (provider, provider_ids, _) in providers.values() {
            if enabled == Some(false) {
                for account_id in provider_ids {
                    provider.account_unavailable(account_id).await;
                }
            }
            provider
                .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                    provider_ids,
                ))
                .await;
        }
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        for (provider, _, exhausted) in providers.into_values() {
            if !exhausted.is_empty() {
                super::openai::observe_account_quotas(
                    &provider,
                    &self.accounts,
                    &exhausted,
                    context.request_id.as_str(),
                );
            }
        }
        Ok(result)
    }

    async fn quota(
        &self,
        account_id: &ProviderAccountId,
        refresh: bool,
    ) -> Result<AccountDirectoryItem, AdminError> {
        self.load_directory_item(account_id, refresh).await
    }

    async fn current_quota(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<ProviderQuota, AdminError> {
        let (stored, provider) = self.provider_for_account(account_id).await?;
        let mut quota = provider
            .quota(ProviderQuotaRequest {
                account_id: account_id.clone(),
                refresh: false,
                rolling_usage: None,
            })
            .await
            .map_err(|error| map_provider_error(error, "current quota snapshot"))?;
        self.attach_quota_local_usage(
            std::slice::from_ref(&stored),
            std::slice::from_mut(&mut quota),
        )
        .await?;
        Ok(quota)
    }

    async fn key_budget_references(
        &self,
        account_id: &ProviderAccountId,
        key_groups: &[AccountGroupRef],
    ) -> Result<Vec<ClientKeyBudgetReference>, AdminError> {
        let (stored, provider) = self.provider_for_account(account_id).await?;
        if !key_groups.is_empty()
            && !stored.account.groups.iter().any(|account_group| {
                account_group.enabled && key_groups.iter().any(|group| group.id == account_group.id)
            })
        {
            return Err(AdminError::invalid("参考账号不在此密钥的账号范围内"));
        }
        // 只取已观测的额度边界，预览与确认都不触发上游刷新或账号用量聚合
        let quota = match provider
            .quota(ProviderQuotaRequest {
                account_id: account_id.clone(),
                refresh: false,
                rolling_usage: None,
            })
            .await
        {
            Ok(quota) => quota,
            Err(error)
                if error.kind() == crate::ports::provider::ProviderAdminErrorKind::Unsupported =>
            {
                return Ok(Vec::new());
            }
            Err(error) => return Err(map_provider_error(error, "provider quota")),
        };
        let now = Utc::now();
        Ok(quota
            .windows
            .into_iter()
            .filter_map(|window| ClientKeyBudgetReference::from_current_window(window, now))
            .collect())
    }

    async fn quota_forecast(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<AccountQuotaForecastReport, AdminError> {
        let (stored, provider) = self.provider_for_account(account_id).await?;
        if !provider
            .account_capabilities(account_id, &stored.account.authentication_kind)
            .quota_forecast
        {
            return Err(AdminError::invalid("该账号不支持额度预测"));
        }
        let mut quota = provider
            .quota(ProviderQuotaRequest {
                account_id: account_id.clone(),
                refresh: false,
                rolling_usage: None,
            })
            .await
            .map_err(|error| map_provider_error(error, "forecast quota snapshot"))?;
        let now = Utc::now();
        let mut samples = Vec::new();
        for window in quota.windows.iter().filter(|window| {
            window.local_usage_attribution == QuotaLocalUsageAttribution::AccountWide
                && window
                    .window_seconds
                    .is_some_and(|seconds| seconds <= 32 * 86_400)
        }) {
            let (Some(mut query), Some(observed), Some(percent)) = (
                quota_usage_window(account_id.as_str(), window),
                quota.observed_at,
                window.used_percent,
            ) else {
                continue;
            };
            if observed < query.range.start
                || observed > now
                || now >= query.range.end
                || !percent.is_finite()
                || !(0.0..=100.0).contains(&percent)
            {
                continue;
            }
            let reset_at = query.range.end;
            let window_duration = reset_at - query.range.start;
            query.range.start = query.range.start.max(stored.account.created_at);
            if query.range.start >= observed {
                continue;
            }
            query.range.end = observed;
            let history = self
                .accounts
                .load_quota_forecast_history(&query)
                .await
                .map_err(|error| map_store_error(error, "forecast paired usage"))?;
            let mut points = Vec::new();
            let mut plan_changed = false;
            for point in history.points {
                let Some(fact) =
                    provider.quota_forecast_observation(&point.provider_observation, window)
                else {
                    continue;
                };
                let (Some(current_plan), Some(previous_plan)) =
                    (quota.plan_type.as_deref(), fact.plan_type.as_deref())
                else {
                    continue;
                };
                let Some(start) = fact.reset_at.checked_sub_signed(window_duration) else {
                    continue;
                };
                if point.completed_at >= observed
                    || point.started_at < query.range.start
                    || point.completed_at < start
                    || point.completed_at >= fact.reset_at
                {
                    continue;
                }
                if !current_plan.eq_ignore_ascii_case(previous_plan) {
                    points.clear();
                    plan_changed = true;
                    continue;
                }
                points.push(QuotaForecastPoint {
                    started_at: point.started_at,
                    observed_at: point.completed_at,
                    reset_at: fact.reset_at,
                    used_percent: fact.used_percent,
                    usage: point.usage,
                });
            }
            let sample = select_forecast_sample(
                window.key.clone(),
                query.range.start,
                QuotaForecastPoint {
                    started_at: observed,
                    observed_at: observed,
                    reset_at,
                    used_percent: percent,
                    usage: history.usage,
                },
                points,
                history.pending_request_count,
                plan_changed,
            );
            samples.push(sample);
        }
        self.attach_quota_local_usage(
            std::slice::from_ref(&stored),
            std::slice::from_mut(&mut quota),
        )
        .await?;
        let mut report = AccountQuotaForecastReport {
            account_id: account_id.to_string(),
            generated_at: now,
            forecasts: account_quota_forecasts(&quota, stored.account.created_at, now, &samples),
            learned_windows: Vec::new(),
        };
        apply_current_quota_estimates(&quota, &samples, &mut report);
        Ok(report)
    }

    async fn monitor_quota(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<Vec<LearnedQuotaWindow>, AdminError> {
        let sample = self.learn_monitor_quota(account_id).await?;
        Ok(monitor_learned_windows(
            &sample.quota,
            &sample.observations,
            &sample.estimates,
        ))
    }

    async fn monitor_quotas(
        &self,
        account_ids: Vec<ProviderAccountId>,
    ) -> Vec<(String, Result<Vec<LearnedQuotaWindow>, AdminError>)> {
        let samples = futures::stream::iter(account_ids)
            .map(|id| async move {
                let result = self.learn_monitor_quota(&id).await;
                (id.to_string(), result)
            })
            .buffer_unordered(2)
            .collect::<Vec<_>>()
            .await;
        // All learning writes have finished. Reuse the sampled windows and costs;
        // only Plan references need rereading to include donors from this round.
        futures::stream::iter(samples)
            .map(|(id, sample)| async move {
                let result = async {
                    let mut sample = sample?;
                    let references = self
                        .accounts
                        .load_quota_learning_plan_estimates(&sample.observations)
                        .await
                        .map_err(|error| map_store_error(error, "monitor quota references"))?;
                    for estimate in &mut sample.estimates {
                        if let Some(reference) = references.iter().find(|reference| {
                            reference.account_id == estimate.account_id
                                && reference.window_key == estimate.window_key
                                && reference.window_minutes == estimate.window_minutes
                        }) {
                            estimate.sample_count = reference.sample_count;
                            if estimate.source != QuotaLearningSource::Personal {
                                estimate.effective_limit_usd = reference.effective_limit_usd;
                                estimate.source = reference.source;
                            }
                        }
                    }
                    Ok(monitor_learned_windows(
                        &sample.quota,
                        &sample.observations,
                        &sample.estimates,
                    ))
                }
                .await;
                (id, result)
            })
            .buffer_unordered(2)
            .collect()
            .await
    }

    async fn devices(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<crate::model::account_devices::AccountDevices, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .devices(account_id)
            .await
            .map_err(|error| map_provider_error(error, "provider devices"))
    }

    async fn sign_out_devices(
        &self,
        _context: &MutationContext,
        account_id: &ProviderAccountId,
        version: &str,
        operation: crate::model::account_devices::DeviceSignOut,
    ) -> Result<crate::model::account_devices::DeviceSignOutResult, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .sign_out_devices(account_id, version, operation)
            .await
            .map_err(|error| map_provider_error(error, "provider device sign out"))
    }

    async fn subscription(
        &self,
        account_id: &ProviderAccountId,
        expected_proxy_id: Option<&str>,
    ) -> Result<Option<ProviderSubscription>, AdminError> {
        let (item, provider) = self.provider_for_account(account_id).await?;
        let account = &item.account;
        // 预期代理只约束当前绑定，不能用于指定新出口。
        let expected_proxy = match (expected_proxy_id, account.effective_outbound_proxy()) {
            (None, _) => None,
            (Some(id), Some(proxy)) if account.outbound_proxy_id.as_deref() == Some(id) => {
                Some(proxy)
            }
            _ => return Err(AdminError::conflict("账号代理绑定已变化或不可用")),
        };
        provider
            .subscription(account, expected_proxy)
            .await
            .map_err(|error| map_provider_error(error, "provider subscription"))
    }

    async fn personal_info(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<AccountPersonalInfo, AdminError> {
        let (initial, provider) = self.provider_for_account(account_id).await?;
        // 两项读取相互独立；不因其中一项失败而取消另一项，也不触发凭据或额度刷新。
        let (profile, subscription) = futures::join!(
            provider.profile_statistics(account_id),
            provider.subscription(&initial.account, None),
        );
        let profile =
            profile.map_err(|error| map_provider_error(error, "provider profile statistics"));
        let subscription = subscription
            .map_err(|error| map_provider_error(error, "provider subscription"))
            .ok()
            .flatten()
            .filter(|value| value.expires_at.is_some());

        // 汇聚等待期间发生重新授权、换绑或删除时，不返回混合身份的数据。
        let current = self.load_account(account_id).await?;
        if current.account.provider_kind != initial.account.provider_kind
            || current.account.credential_revision != initial.account.credential_revision
            || current.account.upstream_user_id != initial.account.upstream_user_id
            || current.account.upstream_account_id != initial.account.upstream_account_id
        {
            return Err(AdminError::conflict("账号身份已变化，请刷新信息后重试"));
        }
        Ok(AccountPersonalInfo {
            profile,
            subscription,
        })
    }

    async fn profile_avatar(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<ProviderProfileAvatar, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .profile_avatar(account_id)
            .await
            .map_err(|error| map_provider_error(error, "provider profile avatar"))
    }

    async fn reset_credits(
        &self,
        context: &MutationContext,
        account_id: ProviderAccountId,
    ) -> Result<ProviderResetCredits, AdminError> {
        let (_, provider) = self.provider_for_account(&account_id).await?;
        let checked_at = Utc::now();
        let result = async {
            match provider.reset_credits(&account_id).await {
            Ok(credits) => Ok(credits),
            Err(error)
                if error.kind()
                    == crate::ports::provider::ProviderAdminErrorKind::CredentialRefreshRequired =>
            {
                self.refresh(context, account_id.clone()).await?;
                let (_, provider) = self.provider_for_account(&account_id).await?;
                provider
                    .reset_credits(&account_id)
                    .await
                    .map_err(map_reset_credits_error_after_refresh)
            }
            Err(error) => Err(map_provider_error(error, "provider reset credits")),
        }
        }
        .await;
        if let Some(store) = &self.reset_store {
            store
                .save_inventory(crate::model::reset_credits::ResetInventory {
                    account_id: account_id.as_str().to_owned(),
                    checked_at,
                    credits: result.as_ref().ok().cloned(),
                    error: result.as_ref().err().map(|e| e.message().to_owned()),
                    pending: None,
                })
                .await
                .map_err(|e| map_store_error(e, "reset credits"))?;
        }
        result
    }

    async fn consume_reset_credit(
        &self,
        context: &MutationContext,
        command: ConsumeProviderResetCredit,
    ) -> Result<ProviderResetCreditResult, AdminError> {
        let account_id = command.account_id.clone();
        // 覆盖 credential refresh + 同键重试的完整账号级临界区，避免 401 两次调用
        // 之间插入另一笔不可逆消费。
        let lock = self.reset_credit_lock(&account_id).await;
        let _guard = lock.lock().await;
        let (_, provider) = self.provider_for_account(&account_id).await?;
        let permit = if let Some(store) = &self.reset_store {
            match store
                .begin_consume(&command, context)
                .await
                .map_err(|e| map_store_error(e, "reset credits"))?
            {
                crate::model::reset_credits::ResetConsumePermit::Completed(result) => {
                    return Ok(result);
                }
                crate::model::reset_credits::ResetConsumePermit::Execute(claim) => Some(claim),
            }
        } else {
            None
        };
        // Once persisted, all failures conservatively retain the original operation.
        let outcome = async {
            match provider.consume_reset_credit(command.clone()).await {
            Ok(result) => Ok(result),
            Err(error)
                if error.kind()
                    == crate::ports::provider::ProviderAdminErrorKind::CredentialRefreshRequired =>
            {
                self.refresh(context, account_id.clone()).await?;
                let (_, provider) = self.provider_for_account(&account_id).await?;
                provider
                    .consume_reset_credit(command.clone())
                    .await
                    .map_err(map_reset_credits_error_after_refresh)
            }
            Err(error) => Err(map_provider_error(error, "provider reset-credit consume")),
        }
        }
        .await;
        let outcome = outcome.and_then(|result| {
            if matches!(
                result.code.as_str(),
                "reset" | "already_redeemed" | "no_credit" | "nothing_to_reset"
            ) {
                Ok(result)
            } else {
                Err(AdminError::upstream_result_unknown(
                    "上游返回未识别的重置结果，请继续确认原操作",
                ))
            }
        });
        if let (Some(store), Some(claim)) = (&self.reset_store, permit) {
            store
                .finish_consume(&command, claim, outcome.as_ref().ok())
                .await
                .map_err(|_| {
                    AdminError::upstream_result_unknown(
                        "上游可能已完成重置，记录未确认；请仅继续确认原操作",
                    )
                })?;
        }
        outcome.map_err(|error| {
            if permit.is_some() {
                AdminError::upstream_result_unknown(format!("重置结果待确认：{}", error.message()))
            } else {
                error
            }
        })
    }

    async fn models(
        &self,
        account_id: &ProviderAccountId,
        refresh: bool,
    ) -> Result<ProviderModels, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .models(account_id, refresh)
            .await
            .map_err(|error| map_provider_error(error, "provider model catalog"))
    }

    async fn request_turn_state_probe(
        &self,
        account_id: &ProviderAccountId,
        model: &UpstreamModelId,
    ) -> Result<TurnStateProbeOutcome, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .request_turn_state_probe(account_id, model)
            .await
            .map_err(|error| map_provider_error(error, "provider turn state probe"))
    }

    async fn model_catalog_document(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<crate::model::provider_credentials::ProviderModelCatalogDocument, AdminError> {
        let (_, provider) = self.provider_for_account(account_id).await?;
        provider
            .model_catalog_document(account_id)
            .await
            .map_err(|error| map_provider_error(error, "provider native model catalog"))
    }

    async fn test_connection(
        &self,
        command: AccountConnectionTest,
    ) -> Result<AccountConnectionTestEventStream, AdminError> {
        let AccountConnectionTest {
            account_id,
            upstream_model,
            endpoint,
            input_text,
            stream,
        } = command;
        let (stored, provider) = self.provider_for_account(&account_id).await?;
        let account = stored.account;
        let model = upstream_model.as_str().to_owned();
        let operation = provider
            .connection_test_operation_with_options(&upstream_model, &input_text, endpoint, stream)
            .map_err(|error| map_provider_error(error, "provider connection test"))?;
        let initial = vec![
            AccountConnectionTestEvent::Started {
                model: model.clone(),
                endpoint,
            },
            AccountConnectionTestEvent::Request {
                model,
                input_text,
                endpoint,
                stream,
                store: false,
            },
        ];
        let probe = Arc::clone(&self.probe);
        let terminal = futures::stream::once(async move {
            let result = probe
                .probe(AccountProbeRequest {
                    target: account_id.into(),
                    provider_kind: account.provider_kind,
                    upstream_model,
                    operation,
                })
                .await;
            match result {
                Ok(result) => {
                    let text = if stream || result.text.is_empty() {
                        result.text
                    } else {
                        vec![result.text.concat()]
                    };
                    text.into_iter()
                        .map(|text| AccountConnectionTestEvent::Content { text })
                        .chain(std::iter::once(AccountConnectionTestEvent::Completed {}))
                        .collect()
                }
                Err(error) => {
                    let upstream_status = error
                        .upstream_response()
                        .map(gateway_core::engine::probe::AccountProbeUpstreamResponse::status);
                    let upstream_content_type = error
                        .upstream_response()
                        .and_then(|response| response.content_type())
                        .and_then(|value| std::str::from_utf8(value).ok())
                        .map(ToOwned::to_owned);
                    let upstream_body = error
                        .upstream_response()
                        .and_then(gateway_core::engine::probe::AccountProbeUpstreamResponse::body)
                        .map(|body| String::from_utf8_lossy(body).into_owned());
                    let message = error.client_message().to_owned();
                    vec![AccountConnectionTestEvent::Failed {
                        source: error.source(),
                        gateway_error_code: error.kind(),
                        proxy_hint: error.proxy_hint(),
                        send_state: error.send_state(),
                        message,
                        provider_error_code: error.client_error_code().map(ToOwned::to_owned),
                        provider_error_type: error.client_error_type().map(ToOwned::to_owned),
                        upstream_status,
                        upstream_content_type,
                        upstream_body,
                    }]
                }
            }
        })
        .flat_map(futures::stream::iter);
        Ok(Box::pin(futures::stream::iter(initial).chain(terminal)))
    }
}

fn map_reset_credits_error_after_refresh(
    error: crate::ports::provider::ProviderAdminError,
) -> AdminError {
    if error.kind() == crate::ports::provider::ProviderAdminErrorKind::CredentialRefreshRequired {
        return AdminError::bad_gateway("上游服务拒绝了刷新后的凭据");
    }
    map_provider_error(error, "provider reset credits")
}

/// 账号目录中单个账号 quota 读取失败时使用的空额度投影。
fn project_overdraft(
    state: Option<&mut crate::model::codex_quota_overdraft::CodexQuotaOverdraftState>,
    quota: &ProviderQuota,
) {
    if let Some(state) = state {
        let mut active_windows = Vec::new();
        for window in &mut state.windows {
            let label = window.window_key.clone();
            let seconds = match window.window_key.as_str() {
                "5h" => 18_000,
                "7d" => 604_800,
                _ => continue,
            };
            if let Some(projected) = quota
                .windows
                .iter()
                .find(|projected| projected.window_seconds == Some(seconds))
            {
                window.active &= projected.limit_reached;
                window.window_key = projected.key.clone();
                if window.active {
                    active_windows.push(label);
                }
            }
        }
        state.quota_window = match active_windows.as_slice() {
            [window] => window.clone(),
            [_, _, ..] => "multiple".to_owned(),
            [] => state.quota_window.clone(),
        };
    }
}

fn empty_quota() -> ProviderQuota {
    ProviderQuota {
        weekly_recovery_pending: false,
        shift_usage: None,
        paused_windows: Vec::new(),
        credits: None,
        plan_type_display: None,
        plan_type: None,
        observed_at: None,
        refresh_token_expires_at: None,
        windows: Vec::new(),
        limit_reached: false,
        provider_data: None,
    }
}

fn quota_usage_window(
    account_id: &str,
    window: &ProviderQuotaWindow,
) -> Option<AccountUsageWindowQuery> {
    let reset_at = window.reset_at?;
    let seconds = i64::try_from(window.window_seconds?).ok()?;
    let mut start = reset_at.checked_sub_signed(Duration::try_seconds(seconds)?)?;
    let models = match &window.local_usage_attribution {
        QuotaLocalUsageAttribution::AccountWide => None,
        QuotaLocalUsageAttribution::Models(group) => {
            if reset_at <= Utc::now() {
                return None;
            }
            if let Some(since) = group.usage_since {
                start = start.max(since);
            }
            Some(group.ids.clone())
        }
        QuotaLocalUsageAttribution::Unavailable => return None,
    };
    let range = TimeRange::new(start, reset_at).ok()?;
    // 上游百分比以该 reset 边界定义；以当前时间回推会让本地 Token 属于另一窗口。
    Some(AccountUsageWindowQuery {
        models,
        account_id: account_id.to_owned(),
        key: window.key.clone(),
        range,
    })
}

fn resolve_account_usage(
    quota: &ProviderQuota,
    rolling_usage: Option<AccountUsage>,
    lookback: AccountUsageLookback,
) -> (Option<AccountUsage>, Option<AccountUsagePeriod>) {
    if let Some((window, period)) = quota.usage_window() {
        return (window.local_usage.clone(), Some(period));
    }
    (rolling_usage, Some(lookback.period()))
}
