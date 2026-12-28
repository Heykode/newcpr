//! Relogin orchestration; managed account mutations retain their existing owners.

use super::{commit_credential_rotation, map_provider_error, map_store_error, publish_committed};
use crate::{
    OpenAiService,
    model::{
        AdminError, AdminErrorKind, MutationContext,
        accounts::{AccountRecord, CredentialState},
        provider_credentials::{
            CredentialListQuery, CredentialListWindow, CredentialMutationResult, ImportCredentials,
            PrepareCredentialRotation, ProviderDocument,
        },
        relogin::*,
        relogin_templates::{ReloginTemplateConfig, ReloginTemplateSelection},
    },
    ports::{
        provider::ProviderAdmin,
        relogin::ReloginStore,
        store::{AccountRuntimeStore, AccountStore},
    },
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use gateway_core::{
    account::{
        AccountStatusFacts, OpaqueProviderData, ProviderAccountId,
        resolve_account_operational_status,
    },
    lifecycle::CancellationToken,
    runtime::SnapshotControl,
};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;

mod egress;
mod enrollment;
mod enrollment_plan;
mod enrollment_quota;
mod export;
mod history;
pub(crate) mod mail_worker;
mod maintenance;
mod maintenance_queue;
mod recovery;
mod seat_recovery;
mod team;
mod worker;
mod workspace;
pub(crate) use worker::contribution;

const MAX_ROTATION_ATTEMPTS: usize = 3;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginView {
    pub email_verification: Option<crate::model::relogin_input::EmailInputView>,
    pub team: crate::model::team_maintenance::TeamView,
    pub enrollment_plan: Option<ReloginEnrollmentPlanView>,
    pub credential_egress: crate::model::relogin_maintenance::ReloginEgressView,
    pub last_activity: Option<ReloginAttempt>,
    pub egress: crate::model::relogin_maintenance::ReloginEgressView,
    pub maintenance: crate::model::relogin_maintenance::MaintenanceView,
    pub id: String,
    pub revision: u64,
    pub email: String,
    pub display_name: Option<String>,
    pub has_totp: bool,
    pub enrollment_pending: bool,
    pub automatic: bool,
    pub status: ReloginStatus,
    pub message: String,
    pub recovery: recovery::RecoveryView,
    pub plan_type: Option<String>,
    pub plan_type_display: Option<String>,
    pub workspace_id: Option<String>,
    pub preferred_workspace_id: Option<String>,
    pub workspace_mode: ReloginWorkspaceMode,
    pub workspace_choices: Vec<ReloginWorkspaceChoice>,
    pub push_targets: Vec<workspace::PushTargetView>,
    pub credential_status: &'static str,
    pub pool_status: &'static str,
    pub pool_account_ids: Vec<String>,
    pub pool_accounts: Vec<ReloginPoolAccountView>,
    pub relogin_account_id: Option<String>,
    pub relogin_count: Option<u64>,
    pub last_relogin_at: Option<DateTime<Utc>>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub verified_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub imported_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginPoolAccountView {
    pub id: String,
    pub workspace_id: Option<String>,
    pub plan_type: Option<String>,
    pub plan_type_display: Option<String>,
    pub enabled: bool,
    pub status: &'static str,
    pub error_reason: Option<&'static str>,
    pub error_message: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginList {
    pub settings: ReloginSettings,
    pub items: Vec<ReloginView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginBatchResult {
    pub id: String,
    pub success: bool,
    pub message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountReloginAction {
    pub account_id: String,
    pub entry_id: String,
    pub revision: u64,
    pub target: Option<ReloginTarget>,
    pub status: ReloginStatus,
    pub message: String,
    pub busy: bool,
    pub blocked_reason: Option<String>,
    pub synced_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ReloginService: Send + Sync {
    async fn team_desk(
        &self,
        request: crate::model::team_desk::DeskRequest,
        context: &MutationContext,
    ) -> Result<serde_json::Value, AdminError>;
    async fn team_detail(
        &self,
        id: &str,
    ) -> Result<crate::model::team_maintenance::TeamView, AdminError>;
    async fn team_register(
        &self,
        id: &str,
        revision: u64,
        mother: bool,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.team_configure(id, revision, mother, None, context)
            .await
    }
    async fn team_configure(
        &self,
        id: &str,
        revision: u64,
        mother: bool,
        proxy_id: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn team_start(
        &self,
        command: crate::model::team_maintenance::TeamCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn team_resume_or_cancel(
        &self,
        id: &str,
        revision: u64,
        resume: bool,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.team_decide(id, revision, resume, None, context).await
    }
    async fn team_decide(
        &self,
        id: &str,
        revision: u64,
        resume: bool,
        remove_after_merge: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn arrange_batch(
        &self,
        command: BatchEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn arrange(
        &self,
        command: EnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn maintenance_material(
        &self,
        id: &str,
        context: &MutationContext,
    ) -> Result<crate::model::relogin_maintenance::MaintenanceMaterial, AdminError>;
    async fn update_material(
        &self,
        command: crate::model::relogin_maintenance::MaterialUpdate,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn maintain_batch(
        &self,
        command: crate::model::relogin_maintenance::BatchMaintenanceCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn maintain(
        &self,
        command: crate::model::relogin_maintenance::MaintenanceCommand,
        context: &MutationContext,
    ) -> Result<crate::model::relogin_maintenance::MaintenanceView, AdminError>;
    async fn cancel(&self, id: &str, revision: u64) -> Result<(), AdminError>;
    async fn submit_email_input(
        &self,
        id: &str,
        input: crate::model::relogin_input::EmailInput,
    ) -> Result<(), AdminError>;
    async fn history(&self, id: &str, before: Option<&str>) -> Result<ReloginHistory, AdminError>;
    async fn totp(&self, id: &str, context: &MutationContext) -> Result<ReloginTotp, AdminError>;
    async fn push_with_template(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        template: Option<ReloginTemplateSelection>,
        custom_name: Option<String>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn list(&self) -> Result<ReloginList, AdminError>;
    async fn account_actions(
        &self,
        ids: &[String],
    ) -> Result<Vec<AccountReloginAction>, AdminError>;
    async fn queue_account(
        &self,
        entry_id: &str,
        revision: u64,
        target: &ReloginTarget,
        context: &MutationContext,
    ) -> Result<(), AdminError>;
    async fn import(&self, text: &str, replace: bool) -> Result<BTreeMap<String, u64>, AdminError>;
    async fn arrange_imports(
        &self,
        command: ImportedEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn enroll(
        &self,
        text: &str,
        replace: bool,
        enrollment: ReloginEnrollment,
    ) -> Result<Vec<String>, AdminError>;
    async fn export(
        &self,
        ids: &[String],
        format: ReloginExportFormat,
        context: &MutationContext,
    ) -> Result<ReloginExport, AdminError>;
    async fn queue(&self, ids: &[String]) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.queue_with_workspace(ids, ReloginWorkspaceMode::Original)
            .await
    }
    async fn queue_with_workspace(
        &self,
        ids: &[String],
        mode: ReloginWorkspaceMode,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn push_with_selection(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        new_account: crate::model::relogin_templates::ReloginNewAccountOptions,
        selections: &BTreeMap<String, ReloginPushSelection>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    async fn push(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError>;
    /// Serializes account/library deletion with login settlement and manual pushes.
    async fn delete_accounts(
        &self,
        command: crate::model::provider_credentials::CredentialDeletion,
    ) -> Result<crate::model::provider_credentials::CredentialDeletionResult, AdminError>;
    async fn delete(&self, ids: &[String]) -> Result<(), AdminError>;
    async fn automatic(&self, ids: &[String], enabled: bool) -> Result<(), AdminError>;
    async fn workspace(&self, id: &str, workspace: Option<String>) -> Result<(), AdminError>;
    async fn resume_workspace(
        &self,
        id: &str,
        revision: u64,
        workspace_id: &str,
    ) -> Result<(), AdminError>;
    async fn configure(&self, settings: ReloginSettings) -> Result<(), AdminError> {
        self.configure_update(settings.into()).await
    }
    async fn configure_update(&self, settings: ReloginSettingsUpdate) -> Result<(), AdminError>;
}

#[derive(Default)]
struct Gate {
    team_ready: BTreeMap<String, tokio::time::Instant>,
    active: BTreeMap<String, ActiveLogin>,
}

struct ActiveLogin {
    counts_slot: bool,
    recovery_preparation: bool,
    preparation_mother: Option<String>,
    cancellation: CancellationToken,
    owner: std::sync::Weak<()>,
}

impl Gate {
    fn load(&self) -> usize {
        self.active.values().filter(|job| job.counts_slot).count()
    }
}

pub(crate) struct DefaultReloginService {
    email_inputs: Arc<crate::model::relogin_input::EmailInputRegistry>,
    store: Option<Arc<dyn ReloginStore>>,
    accounts: Arc<dyn AccountStore>,
    runtime: Arc<dyn AccountRuntimeStore>,
    provider: Arc<dyn ProviderAdmin>,
    openai: Arc<dyn OpenAiService>,
    snapshot: Arc<dyn SnapshotControl>,
    templates: Arc<dyn super::account_templates::AccountTemplatesService>,
    quality_ops: Option<Arc<super::quality_ops::QualityOpsService>>,
    proxies: Arc<dyn crate::ports::proxy::ProxyStore>,
    gate: Mutex<Gate>,
}

impl DefaultReloginService {
    pub(crate) fn new(
        stores: &crate::ports::store::AdminStorePorts,
        provider: Arc<dyn ProviderAdmin>,
        openai: Arc<dyn OpenAiService>,
        snapshot: Arc<dyn SnapshotControl>,
        templates: Arc<dyn super::account_templates::AccountTemplatesService>,
    ) -> Self {
        Self {
            email_inputs: Arc::default(),
            store: stores.relogin(),
            accounts: stores.accounts(),
            runtime: stores.account_runtime(),
            provider,
            openai,
            snapshot,
            templates,
            quality_ops: None,
            proxies: stores.proxies(),
            gate: Mutex::new(Gate::default()),
        }
    }

    #[must_use]
    pub(crate) fn with_quality_ops(
        mut self,
        quality_ops: Arc<super::quality_ops::QualityOpsService>,
    ) -> Self {
        self.quality_ops = Some(quality_ops);
        self
    }

    fn store(&self) -> Result<&dyn ReloginStore, AdminError> {
        self.store
            .as_deref()
            .ok_or_else(|| AdminError::unavailable("重登资料库未配置"))
    }

    async fn entries(&self) -> Result<Vec<ReloginEntry>, AdminError> {
        self.store()?.entries().await.map_err(store_error)
    }

    async fn pool(&self) -> Result<Vec<AccountRecord>, AdminError> {
        Ok(self
            .accounts
            .list_credentials(
                self.provider.provider_kind(),
                CredentialListQuery {
                    credential_state: None,
                    enabled: None,
                    window: CredentialListWindow::All,
                },
            )
            .await
            .map_err(store_error)?
            .items)
    }

    fn advance_entry(entry: &mut ReloginEntry) -> Result<u64, AdminError> {
        let expected = entry.revision;
        entry.revision = expected
            .checked_add(1)
            .filter(|revision| *revision <= i64::MAX as u64)
            .ok_or_else(|| AdminError::internal("重登资料版本超出范围"))?;
        entry.updated_at = Utc::now();
        entry.update_attempt();
        Ok(expected)
    }

    async fn save(&self, entry: &mut ReloginEntry) -> Result<(), AdminError> {
        let expected = Self::advance_entry(entry)?;
        self.store()?
            .save(entry, Some(expected))
            .await
            .map_err(store_error)
    }

    fn stop(gate: &Gate, entry: &mut ReloginEntry) {
        for task in &mut entry.maintenance.team.recovery.tasks {
            if task.unfinished() {
                task.status = crate::model::seat_recovery::RecoveryStatus::Paused;
                task.record("任务已暂停，继续时先核实结果");
                if let Some(active) = gate.active.get(&task.email) {
                    active.cancellation.cancel();
                }
            }
        }
        if entry.maintenance.team.recovery.pending()
            && let Some(active) = gate.active.get(&entry.email)
        {
            active.cancellation.cancel();
        }
        if entry.maintenance.team.busy() {
            team::interrupt(entry, "团队任务已取消，请核对执行结果");
            if let Some(active) = gate.active.get(&entry.email) {
                active.cancellation.cancel();
            }
        }
        if entry.maintenance.job.is_some() {
            maintenance_queue::interrupt(entry, "任务已取消，请核对执行结果");
            if let Some(active) = gate.active.get(&entry.email) {
                active.cancellation.cancel();
            }
            return;
        }
        if entry.status == ReloginStatus::Queued {
            entry.maintenance.view.action = entry
                .maintenance
                .queued_login
                .as_ref()
                .map(|queued| queued.action.action());
            entry.maintenance.view.state = "cancelled".to_owned();
            entry.maintenance.view.message = "已取消排队".to_owned();
            entry.maintenance.view.checked_at = Some(Utc::now());
        }
        entry.maintenance.queued_login = None;
        if entry.maintenance.view.state == "running" {
            entry.maintenance.uncertain |= entry
                .maintenance
                .view
                .action
                .is_some_and(crate::model::relogin_maintenance::MaintenanceAction::destructive);
            entry.maintenance.view.state = if entry
                .maintenance
                .view
                .action
                .is_some_and(crate::model::relogin_maintenance::MaintenanceAction::destructive)
            {
                "uncertain"
            } else {
                "cancelled"
            }
            .to_owned();
            entry.maintenance.view.message = "任务已取消，远端结果需核对".to_owned();
            if let Some(action) = entry.maintenance.view.action {
                entry.maintenance.view.record_totp_result(action);
            }
            let attempt = if entry
                .maintenance
                .view
                .action
                .is_some_and(|action| action.authorizes())
            {
                &mut entry.last_attempt
            } else {
                &mut entry.maintenance.last_activity
            };
            if let Some(attempt) = attempt {
                attempt.result = ReloginAttemptResult::Cancelled;
                attempt.effect_unconfirmed = entry.maintenance.view.state == "uncertain";
                attempt.message = entry.maintenance.view.message.clone();
                attempt.finished_at = Some(Utc::now());
            }
        }
        entry.manual_push_context = None;
        entry.clear_enrollment();
        if let Some(active) = gate.active.get(&entry.email) {
            active.cancellation.cancel();
        }
        if entry.status.active() {
            entry.status = ReloginStatus::Failed;
            entry.message = "任务已取消，未推送凭据".to_owned();
            if let Some(attempt) = entry.last_attempt.as_mut()
                && attempt.result == ReloginAttemptResult::Running
            {
                attempt.result = ReloginAttemptResult::Cancelled;
                attempt.message = entry.message.clone();
                attempt.finished_at = Some(Utc::now());
                attempt.push_result = ReloginPushResult::NotRequested;
            }
        }
    }

    async fn push_entry(
        &self,
        entry: &mut ReloginEntry,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.push_entry_with_options(entry, None, &Default::default(), context)
            .await
    }

    async fn push_entry_with_options(
        &self,
        entry: &mut ReloginEntry,
        template: Option<&ReloginTemplateConfig>,
        options: &crate::model::relogin_templates::ReloginNewAccountOptions,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let outcome = self.push_checked(entry, template, options, context).await;
        if outcome.is_err() && entry.status == ReloginStatus::Pushing {
            entry.status = ReloginStatus::Uncertain;
            entry.message = "推送结果未确认，请检查号池并重新获取凭证后再推送".to_owned();
            self.save(entry).await?;
        }
        if let Err(error) = &outcome
            && entry.status != ReloginStatus::Uncertain
            && let Some(attempt) = entry.last_attempt.as_mut()
            && attempt.result == ReloginAttemptResult::Succeeded
        {
            attempt.push_result = ReloginPushResult::Failed;
            attempt.push_message = error.message().to_owned();
            self.store()?
                .save_attempt(&entry.id, entry.revision, attempt)
                .await
                .map_err(store_error)?;
        }
        outcome
    }

    async fn current_rotation_target(
        &self,
        entry: &ReloginEntry,
    ) -> Result<AccountRecord, AdminError> {
        let target = entry
            .target
            .as_ref()
            .ok_or_else(|| AdminError::conflict("指定账号任务缺少目标，不能新建账号"))?;
        let id = ProviderAccountId::new(target.account_id.clone())
            .map_err(|_| AdminError::invalid("目标账号 ID 无效"))?;
        let current = self
            .accounts
            .credential_details(self.provider.provider_kind(), &id)
            .await
            .map_err(|error| map_store_error(error, "relogin target"))?
            .ok_or_else(|| AdminError::conflict("原账号已删除，不能自动重新入池"))?
            .credential;
        if !target.matches_account(&current)
            || current
                .email
                .as_ref()
                .is_none_or(|email| !email.eq_ignore_ascii_case(&entry.email))
        {
            return Err(AdminError::conflict(
                "原凭据或账号身份已变化，本次结果未覆盖，请重新获取凭证",
            ));
        }
        if entry.automatic_job && !worker::needs_relogin(&current) {
            return Err(AdminError::conflict(
                "原账号已恢复或已禁用，不再自动替换凭据",
            ));
        }
        Ok(current)
    }

    async fn rotate_existing(
        &self,
        entry: &mut ReloginEntry,
        mut current: AccountRecord,
        document: ProviderDocument,
        context: &MutationContext,
        switch_workspace: bool,
    ) -> Result<CredentialMutationResult, AdminError> {
        let target = entry
            .target
            .as_ref()
            .ok_or_else(|| AdminError::conflict("指定账号任务缺少目标，不能新建账号"))?;
        let operation_id = format!(
            "relogin:{}:{}",
            target.account_id, target.credential_revision
        );
        for _ in 0..MAX_ROTATION_ATTEMPTS {
            let command = PrepareCredentialRotation {
                account: current,
                provider_material: document.clone(),
            };
            let prepared = if switch_workspace {
                self.provider
                    .prepare_relogin_workspace_switch(command)
                    .await
            } else {
                self.provider.prepare_rotation(command).await
            }
            .map_err(|error| map_provider_error(error, "relogin rotation"))?;
            current = self.current_rotation_target(entry).await?;
            let expected = prepared.facts().expected_credential_revision;
            if prepared.facts().account_id.as_str() != current.id
                || prepared.facts().provider_kind != current.provider_kind
            {
                return Err(AdminError::conflict("凭据准备结果与目标账号不一致"));
            }
            if switch_workspace {
                let credential = entry
                    .credential
                    .as_ref()
                    .ok_or_else(|| AdminError::conflict("缺少已验证凭据"))?;
                if prepared
                    .facts()
                    .replacement_identity
                    .as_ref()
                    .is_none_or(|identity| {
                        identity.upstream_user_id() != credential.user_id
                            || identity.upstream_account_id()
                                != Some(credential.workspace_id.as_str())
                    })
                {
                    return Err(AdminError::conflict("准备的工作区与已确认凭据不一致"));
                }
            }
            if expected != current.credential_revision {
                continue;
            }
            // Exact CAS still owns the commit; only a definitive conflict may retry.
            entry.status = ReloginStatus::Pushing;
            self.save(entry).await?;
            let outcome = if switch_workspace {
                self.commit_workspace_switch(prepared, context, operation_id.clone())
                    .await
            } else {
                commit_credential_rotation(
                    self.accounts.as_ref(),
                    prepared,
                    context,
                    "relogin rotation",
                    Some(operation_id.clone()),
                )
                .await
            };
            match outcome {
                Ok(result) => return Ok(result),
                Err(error) if error.kind() == AdminErrorKind::Conflict => {
                    entry.status = ReloginStatus::Ready;
                    self.save(entry).await?;
                    current = self.current_rotation_target(entry).await?;
                    if current.credential_revision == expected {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(AdminError::conflict(
            "账号 Cookie 更新频繁，本次未写入，请重试推送",
        ))
    }

    async fn push_checked(
        &self,
        entry: &mut ReloginEntry,
        template: Option<&ReloginTemplateConfig>,
        options: &crate::model::relogin_templates::ReloginNewAccountOptions,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        let custom_name = options.custom_name.as_deref();
        entry.validate_totp()?;
        if entry.manual_push_context.is_some() && entry.target.is_none() {
            return Err(AdminError::conflict("指定账号任务缺少目标，不能新建账号"));
        }
        if entry.status != ReloginStatus::Ready {
            return Err(AdminError::conflict("请先成功获取新凭据"));
        }
        let credential = entry
            .credential
            .as_ref()
            .cloned()
            .ok_or_else(|| AdminError::invalid("尚未获取凭证"))?;
        if credential.expires_at <= Utc::now() {
            return Err(AdminError::invalid("缓存凭证已过期，请重新登录"));
        }
        if !credential.email.eq_ignore_ascii_case(&entry.email) {
            return Err(AdminError::conflict("凭据邮箱与资料不一致"));
        }
        let pool = self.pool().await?;
        let matches = matching_accounts(entry, &pool);
        let switch_workspace = entry.workspace_mode == ReloginWorkspaceMode::Highest
            && !entry.automatic_job
            && entry.manual_push_context.is_none()
            && entry
                .target
                .as_ref()
                .is_some_and(|target| target.workspace_id != credential.workspace_id);
        let current = if let Some(target) = &entry.target {
            let current = pool
                .iter()
                .find(|account| account.id == target.account_id)
                .ok_or_else(|| AdminError::conflict("原账号已删除，不能自动重新入池"))?;
            if current.upstream_user_id.as_deref() != Some(credential.user_id.as_str())
                || (!switch_workspace
                    && current.upstream_account_id.as_deref()
                        != Some(credential.workspace_id.as_str()))
                || current
                    .email
                    .as_ref()
                    .is_none_or(|email| !email.eq_ignore_ascii_case(&entry.email))
            {
                return Err(AdminError::conflict("原账号身份或工作区与新凭据不一致"));
            }
            if entry.synced_at.is_some() {
                return Ok(());
            }
            if entry.automatic_job && !worker::needs_relogin(current) {
                return Err(AdminError::conflict(
                    "原账号已恢复或已禁用，不再自动替换凭据",
                ));
            }
            if !target.matches_account(current) {
                return Err(AdminError::conflict(
                    "原凭据已变化，本次结果未覆盖，请重新获取凭证",
                ));
            }
            if switch_workspace
                && pool.iter().any(|other| {
                    other.id != current.id
                        && other.upstream_user_id.as_deref() == Some(credential.user_id.as_str())
                        && other.upstream_account_id.as_deref()
                            == Some(credential.workspace_id.as_str())
                })
            {
                return Err(AdminError::conflict(
                    "该工作区已在号池中，请选择已有账号并重新确认",
                ));
            }
            Some(current)
        } else {
            if !matches.is_empty() {
                return Err(AdminError::conflict(
                    "获取凭证后号池出现同邮箱账号，请重新获取凭证以锁定目标",
                ));
            }
            None
        };
        let document = ProviderDocument::new(OpaqueProviderData::new(credential.document.clone()));
        let creating = current.is_none();
        let synced_account_id = if let Some(current) = current {
            if entry.synced_at.is_some() {
                return Ok(());
            }
            let result = self
                .rotate_existing(entry, current.clone(), document, context, switch_workspace)
                .await?;
            self.provider
                .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                    std::slice::from_ref(&result.account_id),
                ))
                .await;
            publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
            let updated = self
                .accounts
                .credential_details(self.provider.provider_kind(), &result.account_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| AdminError::conflict("推送后账号已变化"))?;
            entry.target = Some(ReloginTarget::from_account(&updated.credential)?);
            if entry.workspace_mode == ReloginWorkspaceMode::Highest {
                entry.preferred_workspace_id = Some(credential.workspace_id.clone());
            }
            result.account_id
        } else {
            let legacy_template = if options.form.is_some() {
                None
            } else {
                template
            };
            let mut settings = if let Some(legacy_template) = legacy_template {
                Some(legacy_template.settings()?)
            } else if let Some(enrollment) = &entry.enrollment {
                self.store()?
                    .validate_template_references(&enrollment.config)
                    .await
                    .map_err(super::account_templates::template_error)?;
                Some(enrollment.settings()?)
            } else {
                None
            };
            let inherited_proxy = egress::import_proxy_id(entry).map(str::to_owned);
            let outbound_proxy_id = match legacy_template {
                Some(config)
                    if !config.preserve_outbound_proxy
                        || config
                            .egress_mode
                            .flatten()
                            .is_some_and(|mode| mode.is_active()) =>
                {
                    config.outbound_proxy_id.clone()
                }
                _ => inherited_proxy,
            };
            if custom_name.is_some()
                || egress::import_request_source(entry).is_some()
                || egress::import_egress_mode(entry).is_some()
                || egress::maintenance_proxy_id(entry, None).is_some()
            {
                let settings =
                    settings.get_or_insert_with(|| crate::model::accounts::AccountImportSettings {
                        platform_icon: None,
                        credential_proxy_id: None,
                        template_proxy_mode: None,
                        purchase_cost: None,
                        clear_outbound_proxy: false,
                        egress_mode: None,
                        model_access: None,
                        custom_name: None,
                        enabled: true,
                        turn_state_injection_enabled: None,
                        request_proxy_source: Default::default(),
                        concurrency_limit: Some(None),
                        rpm_limit: None,
                        weight: Some(crate::model::accounts::AccountWeight::DEFAULT),
                        group_ids: Vec::new(),
                    });
                // Egress overrides must not clear the enrollment name.
                if let Some(name) = custom_name {
                    settings.custom_name = Some(name.to_owned());
                }
            }
            if legacy_template
                .is_none_or(|config| config.preserve_outbound_proxy && config.egress_mode.is_none())
                && let Some(settings) = settings.as_mut()
            {
                settings.egress_mode = egress::import_egress_mode(entry);
            }
            if let Some(settings) = settings.as_mut()
                && legacy_template.is_none_or(|config| config.preserve_outbound_proxy)
            {
                settings.request_proxy_source = settings
                    .request_proxy_source
                    .or(egress::import_request_source(entry));
            }
            if let Some(settings) = settings.as_mut()
                && settings.credential_proxy_id.is_none()
            {
                settings.credential_proxy_id =
                    egress::maintenance_proxy_id(entry, None).map(|id| Some(id.to_owned()));
            }
            if let Some(config) = legacy_template {
                self.store()?
                    .validate_template_references(config)
                    .await
                    .map_err(super::account_templates::template_error)?;
            }
            let mut command = ImportCredentials {
                outbound_proxy_id,
                settings,
                context: context.clone(),
                document,
            };
            if let Some(form) = &options.form {
                let mut settings = form.settings.clone();
                let preserves_proxy = form.outbound_proxy_id.is_none()
                    && !settings.clear_outbound_proxy
                    && !settings
                        .egress_mode
                        .flatten()
                        .is_some_and(|mode| mode.is_active());
                command.outbound_proxy_id = if preserves_proxy {
                    egress::import_proxy_id(entry).map(str::to_owned)
                } else {
                    form.outbound_proxy_id.clone()
                };
                if preserves_proxy && settings.egress_mode.is_none() {
                    settings.egress_mode = egress::import_egress_mode(entry);
                }
                if preserves_proxy && settings.request_proxy_source.is_none() {
                    settings.request_proxy_source = egress::import_request_source(entry);
                }
                if settings.credential_proxy_id.is_none() {
                    settings.credential_proxy_id =
                        egress::maintenance_proxy_id(entry, None).map(|id| Some(id.to_owned()));
                }
                command.settings = Some(settings);
                if let Some(template) = template {
                    command = super::account_templates::apply_prefilled_import(command, template)?;
                }
                // Validate the same settings contract as account-management 2FA import,
                // without persisting enrollment or granting automatic-push intent.
                let checked = ReloginEnrollment::new(
                    command
                        .settings
                        .as_ref()
                        .ok_or_else(|| AdminError::invalid("缺少新账号设置"))?
                        .clone(),
                    command.outbound_proxy_id.clone(),
                    context.clone(),
                )?;
                self.store()?
                    .validate_template_references(&checked.config)
                    .await
                    .map_err(super::account_templates::template_error)?;
            }
            // Validate the final route before the import commit fence too.
            super::import_proxy_binding(
                self.proxies.as_ref(),
                command.outbound_proxy_id.as_deref(),
            )
            .await?;
            entry.status = ReloginStatus::Pushing;
            self.save(entry).await?;
            let result = self.openai.import_new_document(command).await?;
            let id = result
                .credential_ids
                .first()
                .ok_or_else(|| AdminError::internal("导入未返回账号"))?;
            let current = self
                .accounts
                .credential_details(self.provider.provider_kind(), id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| AdminError::conflict("入池后账号已变化"))?;
            entry.target = Some(ReloginTarget::from_account(&current.credential)?);
            id.clone()
        };
        let quality_selection = if creating && options.form.is_some() {
            options
                .form
                .as_ref()
                .and_then(|form| form.quality_template.clone())
        } else {
            entry
                .enrollment
                .as_ref()
                .and_then(|enrollment| enrollment.quality_template.clone())
        };
        let quality_warning = if let Some(selection) = quality_selection {
            match self.quality_ops.as_ref() {
                Some(quality_ops) => match quality_ops
                    .apply_template_to_accounts(
                        &selection,
                        std::slice::from_ref(&synced_account_id),
                        context,
                    )
                    .await
                {
                    Ok(result) if result.iter().all(|item| item.success) => None,
                    Ok(_) => Some("凭据已同步到号池；监测模板未应用".to_owned()),
                    Err(error) => Some(format!(
                        "凭据已同步到号池；监测模板未应用：{}",
                        error.message()
                    )),
                },
                None => Some("凭据已同步到号池；监测模板服务未配置".to_owned()),
            }
        } else {
            None
        };
        entry.synced_at = Some(Utc::now());
        if let Some(plan) = entry.enrollment_plan.as_mut()
            && plan.state.waiting()
        {
            plan.state = EnrollmentPlanState::CompletedEarly;
            plan.when = None;
        }
        entry.clear_enrollment();
        entry.next_attempt_at = None;
        entry.automatic_attempts = 0;
        entry.stop_reason = None;
        entry.attempted_target = None;
        entry.status = ReloginStatus::Ready;
        entry.workspace_mode = ReloginWorkspaceMode::Original;
        entry.workspace_targets.clear();
        entry.message = quality_warning.unwrap_or_else(|| "凭据已同步到号池".to_owned());
        self.save(entry).await
    }
}

fn store_error(error: crate::ports::store::AdminStoreError) -> AdminError {
    if error.resource() == "team seat review" {
        return AdminError::conflict("该母号仍有席位核实任务，请先在席位恢复中完成或取消");
    }
    map_store_error(error, "relogin")
}

pub fn matching_accounts<'a>(
    entry: &ReloginEntry,
    pool: &'a [AccountRecord],
) -> Vec<&'a AccountRecord> {
    pool.iter()
        .filter(|account| {
            account.authentication_kind == "oauth"
                && account
                    .email
                    .as_ref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(&entry.email))
        })
        .collect()
}

pub fn select_target(
    entry: &ReloginEntry,
    pool: &[AccountRecord],
) -> Result<Option<ReloginTarget>, AdminError> {
    let matches: Vec<_> = matching_accounts(entry, pool)
        .into_iter()
        .filter(|account| {
            entry
                .preferred_workspace_id
                .as_ref()
                .is_none_or(|workspace| account.upstream_account_id.as_ref() == Some(workspace))
        })
        .collect();
    if matches.len() > 1 {
        return Err(AdminError::conflict(
            "同邮箱有多个工作区，请先指定工作区 ID",
        ));
    }
    matches
        .first()
        .map(|account| ReloginTarget::from_account(account))
        .transpose()
}

fn statistics_account<'a>(
    entry: &ReloginEntry,
    matches: &[&'a AccountRecord],
) -> Option<&'a AccountRecord> {
    if let Some(target) = &entry.target {
        return matches.iter().copied().find(|account| {
            account.id == target.account_id
                && account.upstream_user_id.as_deref() == Some(target.user_id.as_str())
                && account.upstream_account_id.as_deref() == Some(target.workspace_id.as_str())
        });
    }
    let mut candidates = matches.iter().copied().filter(|account| {
        entry
            .preferred_workspace_id
            .as_ref()
            .is_none_or(|workspace| account.upstream_account_id.as_ref() == Some(workspace))
    });
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn result(id: String, outcome: Result<(), AdminError>) -> ReloginBatchResult {
    match outcome {
        Ok(()) => ReloginBatchResult {
            id,
            success: true,
            message: "完成".to_owned(),
        },
        Err(error) => ReloginBatchResult {
            id,
            success: false,
            message: error.message().to_owned(),
        },
    }
}

#[async_trait]
impl ReloginService for DefaultReloginService {
    async fn submit_email_input(
        &self,
        id: &str,
        input: crate::model::relogin_input::EmailInput,
    ) -> Result<(), AdminError> {
        if matches!(
            input.action,
            crate::model::relogin_input::EmailInputAction::Cancel
        ) {
            let gate = self.gate.lock().await;
            let mut entry = self
                .entries()
                .await?
                .into_iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| AdminError::not_found("账号不存在"))?;
            self.email_inputs.submit(id, input)?;
            // Use the existing cancellation fence so manual cancellation cannot retry or push.
            Self::stop(&gate, &mut entry);
            return self.save(&mut entry).await;
        }
        self.email_inputs.submit(id, input)
    }

    async fn team_desk(
        &self,
        request: crate::model::team_desk::DeskRequest,
        context: &MutationContext,
    ) -> Result<serde_json::Value, AdminError> {
        request.validate()?;
        if let crate::model::team_desk::DeskRequest::SaveMailbox { mailbox, .. } = &request {
            let gate = self.gate.lock().await;
            if gate
                .active
                .contains_key(&mailbox.trim().to_ascii_lowercase())
            {
                return Err(AdminError::conflict("账号正在执行，请结束后修改收件配置"));
            }
            return self
                .store()?
                .team_desk(request, context)
                .await
                .map_err(store_error);
        }
        if matches!(
            request,
            crate::model::team_desk::DeskRequest::StartRecovery { .. }
                | crate::model::team_desk::DeskRequest::ControlRecovery { .. }
                | crate::model::team_desk::DeskRequest::ControlRecoveries { .. }
                | crate::model::team_desk::DeskRequest::RecoveryTasks { .. }
                | crate::model::team_desk::DeskRequest::RecoverySettings { .. }
                | crate::model::team_desk::DeskRequest::SaveRecoverySettings { .. }
        ) {
            return self.recovery_command(request, context).await;
        }
        let _gate = if matches!(
            request,
            crate::model::team_desk::DeskRequest::ReviewSeat { .. }
        ) {
            Some(self.gate.lock().await)
        } else {
            None
        };
        if let crate::model::team_desk::DeskRequest::ReviewSeat { id, member_id, .. } = &request {
            let entries = self.entries().await?;
            if entries.iter().any(|e| {
                e.maintenance.team.recovery.tasks.iter().any(|t| {
                    t.unfinished()
                        && (t.member_id == *member_id
                            || entries
                                .iter()
                                .find(|e| e.id == *id)
                                .and_then(|e| e.maintenance.team.snapshot.as_ref())
                                .and_then(|s| s.held_members.as_ref())
                                .and_then(|rows| rows.iter().find(|m| m.id == *member_id))
                                .is_some_and(|m| m.email.eq_ignore_ascii_case(&t.email)))
                })
            }) {
                return Err(AdminError::conflict("此成员已有自动恢复任务"));
            }
        }
        self.store()?
            .team_desk(request, context)
            .await
            .map_err(store_error)
    }
    async fn team_detail(
        &self,
        id: &str,
    ) -> Result<crate::model::team_maintenance::TeamView, AdminError> {
        self.team_view(id).await
    }
    async fn team_configure(
        &self,
        id: &str,
        revision: u64,
        mother: bool,
        proxy_id: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.team_profile(id, revision, mother, proxy_id, context)
            .await
    }
    async fn team_start(
        &self,
        command: crate::model::team_maintenance::TeamCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.team_queue(command, context).await
    }
    async fn team_decide(
        &self,
        id: &str,
        revision: u64,
        resume: bool,
        remove_after_merge: Option<&str>,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.team_control(id, revision, resume, remove_after_merge, context)
            .await
    }
    async fn arrange_batch(
        &self,
        command: BatchEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.arrange_enrollment_batch(command, context).await
    }
    async fn arrange(
        &self,
        command: EnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.arrange_enrollment(command, context).await
    }
    async fn maintenance_material(
        &self,
        id: &str,
        context: &MutationContext,
    ) -> Result<crate::model::relogin_maintenance::MaintenanceMaterial, AdminError> {
        self.read_maintenance_material(id, context).await
    }
    async fn update_material(
        &self,
        command: crate::model::relogin_maintenance::MaterialUpdate,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        self.edit_maintenance_material(command, context).await
    }
    async fn maintain_batch(
        &self,
        command: crate::model::relogin_maintenance::BatchMaintenanceCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.queue_maintenance_batch(command, context).await
    }
    async fn maintain(
        &self,
        command: crate::model::relogin_maintenance::MaintenanceCommand,
        context: &MutationContext,
    ) -> Result<crate::model::relogin_maintenance::MaintenanceView, AdminError> {
        if command.action == crate::model::relogin_maintenance::MaintenanceAction::RotateTotp {
            let results = self
                .queue_maintenance_batch(
                    crate::model::relogin_maintenance::BatchMaintenanceCommand {
                        revisions: BTreeMap::from([(command.id.clone(), command.revision)]),
                        action: command.action,
                        confirm: command.confirm,
                    },
                    context,
                )
                .await?;
            if let Some(result) = results.into_iter().find(|result| !result.success) {
                return Err(AdminError::conflict(result.message));
            }
            return self
                .entries()
                .await?
                .into_iter()
                .find(|entry| entry.id == command.id)
                .map(|entry| entry.maintenance.view)
                .ok_or_else(|| AdminError::not_found("账号资料不存在"));
        }
        self.maintain_entry(command, context).await
    }
    async fn cancel(&self, id: &str, revision: u64) -> Result<(), AdminError> {
        self.cancel_maintenance(id, revision).await
    }
    async fn history(&self, id: &str, before: Option<&str>) -> Result<ReloginHistory, AdminError> {
        self.read_history(id, before).await
    }
    async fn totp(&self, id: &str, context: &MutationContext) -> Result<ReloginTotp, AdminError> {
        self.read_totp(id, context).await
    }

    async fn account_actions(
        &self,
        ids: &[String],
    ) -> Result<Vec<AccountReloginAction>, AdminError> {
        validate_ids(ids)?;
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        let pool = self.pool().await?;
        let settings = self.store()?.settings().await.map_err(store_error)?;
        let by_email: BTreeMap<_, _> = entries
            .iter()
            .filter(|entry| entry.validate_totp().is_ok())
            .map(|entry| (entry.email.to_ascii_lowercase(), entry))
            .collect();
        Ok(pool
            .iter()
            .filter(|account| ids.contains(&account.id) && account.authentication_kind == "oauth")
            .filter_map(|account| {
                let entry = by_email.get(&account.email.as_ref()?.to_ascii_lowercase())?;
                let target = ReloginTarget::from_account(account);
                let busy = entry.maintenance.busy()
                    || entry.status.active()
                    || gate.active.contains_key(&entry.email);
                let blocked_reason = if settings.paused {
                    Some("重登队列已暂停".to_owned())
                } else if busy {
                    Some("该邮箱已有重登任务".to_owned())
                } else {
                    target
                        .as_ref()
                        .err()
                        .map(|error| error.message().to_owned())
                };
                let owns_result = entry.target.as_ref().is_some_and(|target| {
                    target.account_id == account.id
                        && account.upstream_user_id.as_ref() == Some(&target.user_id)
                        && account.upstream_account_id.as_ref() == Some(&target.workspace_id)
                });
                Some(AccountReloginAction {
                    account_id: account.id.clone(),
                    entry_id: entry.id.clone(),
                    revision: entry.revision,
                    target: target.ok(),
                    status: if owns_result || busy {
                        entry.status
                    } else {
                        ReloginStatus::Pending
                    },
                    message: if owns_result || busy {
                        entry.message.clone()
                    } else {
                        String::new()
                    },
                    busy,
                    blocked_reason,
                    synced_at: owns_result.then_some(entry.synced_at).flatten(),
                })
            })
            .collect())
    }

    async fn queue_account(
        &self,
        entry_id: &str,
        revision: u64,
        target: &ReloginTarget,
        context: &MutationContext,
    ) -> Result<(), AdminError> {
        validate_ids(&[entry_id.to_owned()])?;
        validate_ids(std::slice::from_ref(&target.account_id))?;
        let gate = self.gate.lock().await;
        if self.store()?.settings().await.map_err(store_error)?.paused {
            return Err(AdminError::conflict("重登队列已暂停"));
        }
        let mut entry = self
            .entries()
            .await?
            .into_iter()
            .find(|entry| entry.id == entry_id)
            .ok_or_else(|| AdminError::not_found("重登资料不存在"))?;
        entry.validate_totp()?;
        if entry.maintenance.blocks_login() {
            return Err(AdminError::conflict("请先完成账号安全维护"));
        }
        if entry.revision != revision {
            return Err(AdminError::conflict("重登资料已变化，请重新确认"));
        }
        if entry.status.active() || gate.active.contains_key(&entry.email) {
            return Err(AdminError::conflict("该邮箱已有重登任务"));
        }
        let pool = self.pool().await?;
        let account = matching_accounts(&entry, &pool)
            .into_iter()
            .find(|account| account.id == target.account_id)
            .ok_or_else(|| AdminError::conflict("目标账号已删除或不再匹配该邮箱"))?;
        if !target.matches_account(account) {
            return Err(AdminError::conflict(
                "目标账号身份、工作区或凭据已变化，请重新确认",
            ));
        }
        entry.maintenance.login_paused = false;
        entry.maintenance.queued_login = None;
        entry.maintenance.recovery_preparation = None;
        entry.target = Some(target.clone());
        entry.workspace_mode = ReloginWorkspaceMode::Original;
        entry.workspace_targets.clear();
        entry.workspace_choices.clear();
        entry.selected_workspace_id = None;
        entry.automatic_job = false;
        entry.manual_push_context = Some(context.clone());
        entry.clear_enrollment();
        entry.credential = None;
        entry.synced_at = None;
        entry.status = ReloginStatus::Queued;
        entry.message = "等待重登，验证后同步到指定账号".to_owned();
        self.save(&mut entry).await
    }

    async fn list(&self) -> Result<ReloginList, AdminError> {
        let mut entries = self.entries().await?;
        entries.sort_by(|left, right| {
            right
                .import_time()
                .cmp(&left.import_time())
                .then_with(|| right.id.cmp(&left.id))
        });
        let pool = self.pool().await?;
        let runtime = self
            .runtime
            .active_rate_limits()
            .await
            .map_err(store_error)?;
        let settings = self.store()?.settings().await.map_err(store_error)?;
        let now = Utc::now();
        let mut items = Vec::with_capacity(entries.len());
        let recovery_active: std::collections::BTreeSet<_> = {
            let gate = self.gate.lock().await;
            let mut active = std::collections::BTreeSet::new();
            for entry in &entries {
                if gate.active.contains_key(&entry.email)
                    && entry.maintenance.team.recovery.running()
                {
                    active.extend(seat_recovery::lock_keys(entry));
                }
            }
            for (email, job) in &gate.active {
                if job.recovery_preparation {
                    active.insert(email.clone());
                    active.extend(job.preparation_mother.iter().cloned());
                }
            }
            active
        };
        let mut proxies = BTreeMap::new();
        let mut email_inputs = self.email_inputs.views();
        for entry in entries {
            let recovery = recovery::view(&entry, &pool, &settings, now);
            let imported_at = entry.import_time();
            let matches = matching_accounts(&entry, &pool);
            let statistics = statistics_account(&entry, &matches);
            let display_name = statistics.map(|account| {
                account
                    .custom_name
                    .clone()
                    .unwrap_or_else(|| account.name.clone())
            });
            let material_error = entry.validate_totp().err();
            let has_totp = material_error.is_none();
            let credential = entry.credential.as_ref().filter(|_| has_totp);
            let uncertain = matches!(
                entry.status,
                ReloginStatus::Pushing | ReloginStatus::Uncertain
            );
            let pool_status = if matches.is_empty() {
                "absent"
            } else if entry.synced_at.is_some()
                && entry.target.as_ref().is_some_and(|target| {
                    matches.iter().any(|account| {
                        account.id == target.account_id
                            && account.upstream_user_id.as_ref() == Some(&target.user_id)
                            && account.upstream_account_id.as_ref() == Some(&target.workspace_id)
                    })
                })
            {
                "synced"
            } else if credential.is_some() {
                "pending_push"
            } else {
                "present"
            };
            let push_targets = workspace::push_targets(&entry, &pool, self.provider.as_ref());
            let plan_type = credential.map(|value| value.plan_type.clone()).or_else(|| {
                matches
                    .first()
                    .and_then(|account| account.plan_type.clone())
            });
            let route = egress::route_account(&entry, &matches);
            let shared = route.as_ref().ok().copied().flatten();
            let business = statistics.or_else(|| {
                shared.filter(|first| {
                    matches.iter().all(|row| {
                        first.outbound_proxy_id == row.outbound_proxy_id
                            && first.outbound_proxy == row.outbound_proxy
                            && first.request_proxy_source == row.request_proxy_source
                    })
                })
            });
            let egress = if business.is_none() && !matches.is_empty() {
                crate::model::relogin_maintenance::ReloginEgressView {
                    kind: "multiple".into(),
                    label: "多个工作区，请核对账号出口".into(),
                    source: "account".into(),
                    ..Default::default()
                }
            } else {
                self.business_egress_view(&entry, business, &mut proxies)
                    .await
                    .unwrap_or_else(
                        |error| crate::model::relogin_maintenance::ReloginEgressView {
                            kind: "unavailable".into(),
                            label: error.message().to_owned(),
                            ..Default::default()
                        },
                    )
            };
            let credential_egress = match route {
                Ok(account) => {
                    self.maintenance_egress_view(&entry, account, &mut proxies)
                        .await
                }
                Err(error) => Err(error),
            }
            .unwrap_or_else(|error| {
                let proxy_id =
                    egress::maintenance_proxy_id(&entry, statistics.or(shared)).map(str::to_owned);
                crate::model::relogin_maintenance::ReloginEgressView {
                    kind: "unavailable".into(),
                    label: error.message().to_owned(),
                    source: if proxy_id.is_some() {
                        "credential"
                    } else {
                        "account"
                    }
                    .into(),
                    proxy_id,
                    ..Default::default()
                }
            });
            let enrollment_plan =
                enrollment_plan::view(&entry, &egress.label, &credential_egress.label, &pool);
            items.push(ReloginView {
                email_verification: email_inputs.remove(&entry.id),
                team: entry.maintenance.team.view(false),
                enrollment_plan,
                credential_egress,
                last_activity: entry.maintenance.last_activity.clone(),
                egress,
                maintenance: crate::model::relogin_maintenance::MaintenanceView {
                    recovery_running: recovery_active.contains(&entry.email),
                    uncertain: entry.maintenance.uncertain,
                    login_paused: entry.maintenance.login_paused,
                    ..entry.maintenance.view.clone()
                },
                workspace_mode: entry.workspace_mode,
                push_targets,
                recovery,
                id: entry.id,
                revision: entry.revision,
                email: entry.email,
                display_name,
                has_totp,
                enrollment_pending: entry.enrollment.is_some(),
                automatic: entry.automatic && has_totp,
                status: if material_error.is_some() && !uncertain {
                    ReloginStatus::Failed
                } else {
                    entry.status
                },
                message: if uncertain {
                    entry.message
                } else {
                    material_error.map_or(entry.message, |error| error.message().to_owned())
                },
                preferred_workspace_id: entry.preferred_workspace_id,
                workspace_choices: if !has_totp {
                    Vec::new()
                } else {
                    entry.workspace_choices
                },
                plan_type_display: plan_type
                    .as_deref()
                    .and_then(|plan| self.provider.plan_type_display(plan)),
                plan_type,
                workspace_id: credential.map(|value| value.workspace_id.clone()),
                credential_status: match credential {
                    None => "none",
                    Some(value) if value.expires_at <= now => "expired",
                    Some(_) => "verified",
                },
                pool_status,
                pool_account_ids: matches.iter().map(|account| account.id.clone()).collect(),
                pool_accounts: matches
                    .iter()
                    .map(|account| {
                        let projection = resolve_account_operational_status(
                            &AccountStatusFacts {
                                quota_paused: account.quota_paused,
                                enabled: account.enabled,
                                credential_state: account.credential_state,
                                access_token_expires_at: account
                                    .access_token_expires_at
                                    .map(Into::into),
                                quota: account.quota,
                                rate_limited_until: runtime
                                    .rate_limited_until
                                    .get(&account.id)
                                    .copied()
                                    .map(Into::into),
                                last_error_reason: account.last_error_reason,
                                last_error_message: account.last_error_message.clone(),
                            },
                            now.into(),
                        );
                        ReloginPoolAccountView {
                            id: account.id.clone(),
                            workspace_id: account.upstream_account_id.clone(),
                            plan_type: account.plan_type.clone(),
                            plan_type_display: account
                                .plan_type
                                .as_deref()
                                .and_then(|plan| self.provider.plan_type_display(plan)),
                            enabled: account.enabled,
                            status: projection.status.as_str(),
                            error_reason: projection.error_reason.map(|reason| reason.as_str()),
                            error_message: projection.error_message,
                        }
                    })
                    .collect(),
                relogin_account_id: statistics.map(|account| account.id.clone()),
                relogin_count: statistics
                    .map(|account| account.relogin_count)
                    .or_else(|| matches.is_empty().then_some(0)),
                last_relogin_at: statistics.and_then(|account| account.last_relogin_at),
                last_attempt_at: entry
                    .last_attempt
                    .as_ref()
                    .map(|attempt| attempt.started_at),
                verified_at: credential.map(|value| value.verified_at),
                expires_at: credential.map(|value| value.expires_at),
                imported_at,
                updated_at: entry.updated_at,
            });
        }
        Ok(ReloginList { settings, items })
    }

    async fn import(&self, text: &str, replace: bool) -> Result<BTreeMap<String, u64>, AdminError> {
        Ok(self
            .import_entries(text, replace, None)
            .await?
            .into_iter()
            .collect())
    }

    async fn arrange_imports(
        &self,
        command: ImportedEnrollmentPlanCommand,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.arrange_imported_enrollments(command, context).await
    }
    async fn enroll(
        &self,
        text: &str,
        replace: bool,
        enrollment: ReloginEnrollment,
    ) -> Result<Vec<String>, AdminError> {
        enrollment.settings()?;
        self.store()?
            .validate_template_references(&enrollment.config)
            .await
            .map_err(super::account_templates::template_error)?;
        let _proxy = super::import_proxy_binding(
            self.proxies.as_ref(),
            enrollment.config.outbound_proxy_id.as_deref(),
        )
        .await?;
        Ok(self
            .import_entries(text, replace, Some(enrollment))
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    async fn export(
        &self,
        ids: &[String],
        format: ReloginExportFormat,
        context: &MutationContext,
    ) -> Result<ReloginExport, AdminError> {
        self.export_selected(ids, format, context).await
    }

    async fn queue_with_workspace(
        &self,
        ids: &[String],
        mode: ReloginWorkspaceMode,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        validate_ids(ids)?;
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        let pool = self.pool().await?;
        let mut results = Vec::new();
        for id in ids {
            let outcome = async {
                let mut entry = entries
                    .iter()
                    .find(|entry| &entry.id == id)
                    .cloned()
                    .ok_or_else(|| AdminError::not_found("资料不存在"))?;
                entry.validate_totp()?;
                if entry.maintenance.blocks_login() {
                    return Err(AdminError::conflict("请先完成账号安全维护"));
                }
                if entry.status.active() || gate.active.contains_key(&entry.email) {
                    return Err(AdminError::conflict("账号已有活动任务"));
                }
                entry.maintenance.login_paused = false;
                entry.maintenance.recovery_preparation = None;
                workspace::prepare_queue(&mut entry, &pool, mode)?;
                entry.automatic_job = false;
                entry.manual_push_context = None;
                entry.clear_enrollment();
                entry.status = ReloginStatus::Queued;
                entry.message = "等待重登".to_owned();
                self.save(&mut entry).await
            }
            .await;
            results.push(result(id.clone(), outcome));
        }
        Ok(results)
    }

    async fn push(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.push_with_template(ids, revisions, None, None, context)
            .await
    }

    async fn push_with_template(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        template: Option<ReloginTemplateSelection>,
        custom_name: Option<String>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        self.push_with_selection(
            ids,
            revisions,
            crate::model::relogin_templates::ReloginNewAccountOptions {
                template,
                custom_name,
                form: None,
            },
            &BTreeMap::new(),
            context,
        )
        .await
    }

    async fn push_with_selection(
        &self,
        ids: &[String],
        revisions: &BTreeMap<String, u64>,
        new_account: crate::model::relogin_templates::ReloginNewAccountOptions,
        selections: &BTreeMap<String, ReloginPushSelection>,
        context: &MutationContext,
    ) -> Result<Vec<ReloginBatchResult>, AdminError> {
        let mut new_account = new_account;
        validate_ids(ids)?;
        new_account.custom_name =
            crate::model::accounts::normalize_custom_name(new_account.custom_name.as_deref())?;
        let _gate = self.gate.lock().await;
        let template = match new_account.template.clone() {
            Some(selection) => Some(self.templates.resolve(selection).await?),
            None => None,
        };
        let entries = self.entries().await?;
        let mut results = Vec::new();
        for id in ids {
            let outcome = match entries.iter().find(|entry| &entry.id == id) {
                Some(entry) if entry.maintenance.busy() || entry.maintenance.uncertain => {
                    Err(AdminError::conflict("请先完成账号维护，再推送凭据"))
                }
                Some(entry) if revisions.get(id) == Some(&entry.revision) => {
                    let mut entry = entry.clone();
                    match workspace::confirm_target(&mut entry, selections.get(id)) {
                        Ok(()) => {
                            // A new explicit push supersedes the original import settings.
                            if entry.enrollment.is_some() {
                                entry.clear_enrollment();
                                self.save(&mut entry).await?;
                            }
                            self.push_entry_with_options(
                                &mut entry,
                                template.as_ref().map(|template| &template.config),
                                &new_account,
                                context,
                            )
                            .await
                        }
                        Err(error) => Err(error),
                    }
                }
                Some(_) => Err(AdminError::conflict("资料已变化，请刷新列表后重新确认推送")),
                None => Err(AdminError::not_found("资料不存在")),
            };
            results.push(result(id.clone(), outcome));
        }
        Ok(results)
    }

    async fn delete_accounts(
        &self,
        command: crate::model::provider_credentials::CredentialDeletion,
    ) -> Result<crate::model::provider_credentials::CredentialDeletionResult, AdminError> {
        let gate = self.gate.lock().await;
        let mut emails = Vec::new();
        for id in &command.account_ids {
            let details = super::required_credential(
                self.accounts.as_ref(),
                self.provider.provider_kind(),
                id,
                "OpenAI credential",
            )
            .await?;
            if details.credential.authentication_kind == "oauth"
                && let Some(email) = details.credential.email
            {
                emails.push(email);
            }
        }
        if command.delete_relogin {
            let entries = self.entries().await?;
            if entries.iter().any(|entry| {
                emails
                    .iter()
                    .any(|email| email.eq_ignore_ascii_case(&entry.email))
                    && (entry.maintenance.recovery_owner.is_some()
                        || entry.maintenance.team.recovery.pending())
            }) {
                return Err(AdminError::conflict(
                    "请先结束或删除席位恢复任务，再删除账号资料",
                ));
            }
        }
        let result = self.openai.delete(command).await;
        // A publication error can follow a committed delete. Cancel only jobs whose
        // library entry is now absent; failed transactions keep their existing work.
        if let Ok(entries) = self.entries().await {
            for (email, active) in &gate.active {
                if emails.iter().any(|value| value.eq_ignore_ascii_case(email))
                    && !entries
                        .iter()
                        .any(|entry| entry.email.eq_ignore_ascii_case(email))
                {
                    active.cancellation.cancel();
                }
            }
        }
        result
    }

    async fn delete(&self, ids: &[String]) -> Result<(), AdminError> {
        validate_ids(ids)?;
        let gate = self.gate.lock().await;
        let entries = self.entries().await?;
        if entries
            .iter()
            .filter(|entry| ids.contains(&entry.id))
            .any(|entry| {
                entry.maintenance.recovery_owner.is_some()
                    || entry.maintenance.team.recovery.pending()
            })
        {
            return Err(AdminError::conflict(
                "请先结束或删除席位恢复任务，再删除账号资料",
            ));
        }
        for mut entry in entries.into_iter().filter(|entry| ids.contains(&entry.id)) {
            Self::stop(&gate, &mut entry);
            self.store()?
                .delete(&entry.id, entry.revision)
                .await
                .map_err(store_error)?;
        }
        Ok(())
    }

    async fn automatic(&self, ids: &[String], enabled: bool) -> Result<(), AdminError> {
        validate_ids(ids)?;
        let gate = self.gate.lock().await;
        for mut entry in self
            .entries()
            .await?
            .into_iter()
            .filter(|entry| ids.contains(&entry.id))
        {
            if enabled {
                entry.validate_totp()?;
            }
            if entry.automatic == enabled {
                continue;
            }
            Self::stop(&gate, &mut entry);
            entry.manual_push_context = None;
            entry.clear_enrollment();
            entry.automatic = enabled;
            self.save(&mut entry).await?;
        }
        Ok(())
    }

    async fn workspace(&self, id: &str, workspace: Option<String>) -> Result<(), AdminError> {
        if workspace.as_ref().is_some_and(|id| {
            id.is_empty() || id.len() > 128 || id.chars().any(char::is_whitespace)
        }) {
            return Err(AdminError::invalid("工作区 ID 不合法"));
        }
        let gate = self.gate.lock().await;
        let mut entry = self
            .entries()
            .await?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| AdminError::not_found("资料不存在"))?;
        if let Some(workspace) = &workspace {
            let pool = self.pool().await?;
            let known = matching_accounts(&entry, &pool)
                .iter()
                .any(|account| account.upstream_account_id.as_ref() == Some(workspace))
                || entry
                    .credential
                    .as_ref()
                    .is_some_and(|credential| &credential.workspace_id == workspace);
            if !known {
                return Err(AdminError::invalid("请选择该邮箱已识别的工作区"));
            }
        }
        Self::stop(&gate, &mut entry);
        entry.manual_push_context = None;
        entry.clear_enrollment();
        entry.preferred_workspace_id = workspace;
        entry.credential = None;
        entry.target = None;
        entry.workspace_mode = ReloginWorkspaceMode::Original;
        entry.workspace_targets.clear();
        entry.workspace_choices.clear();
        entry.selected_workspace_id = None;
        entry.synced_at = None;
        entry.automatic_attempts = 0;
        entry.stop_reason = None;
        entry.status = ReloginStatus::Pending;
        entry.message = "工作区选择已更新，等待重新获取凭据".to_owned();
        self.save(&mut entry).await
    }

    async fn resume_workspace(
        &self,
        id: &str,
        revision: u64,
        workspace_id: &str,
    ) -> Result<(), AdminError> {
        self.resume_selected_workspace(id, revision, workspace_id)
            .await
    }

    async fn configure_update(&self, update: ReloginSettingsUpdate) -> Result<(), AdminError> {
        let gate = self.gate.lock().await;
        let mut settings = self.store()?.settings().await.map_err(store_error)?;
        settings.concurrency = update.concurrency;
        settings.paused = update.paused;
        if let Some(value) = update.max_retries {
            settings.max_retries = value;
        }
        if let Some(value) = update.retry_interval_seconds {
            settings.retry_interval_seconds = value;
        }
        settings.validate()?;
        self.store()?
            .save_settings(&settings)
            .await
            .map_err(store_error)?;
        if settings.paused {
            for mut entry in self.entries().await?.into_iter().filter(|entry| {
                entry.status == ReloginStatus::Running
                    || (entry.maintenance.job.is_some()
                        && entry.maintenance.view.state == "running")
            }) {
                Self::stop(&gate, &mut entry);
                self.save(&mut entry).await?;
            }
        }
        Ok(())
    }
}
