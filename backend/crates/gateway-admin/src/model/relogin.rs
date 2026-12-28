//! Durable relogin facts. Secret-bearing storage records never implement Debug.

use super::{AdminError, accounts::AccountRecord};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_BATCH: usize = 500;
pub const MAX_IMPORT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReloginExportFormat {
    Json,
    TwoFa,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginExport {
    pub files: Vec<ReloginExportFile>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginExportFile {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReloginWorkspaceMode {
    #[default]
    Original,
    Highest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReloginPushSelection {
    pub account_id: String,
    pub switch_workspace: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReloginStatus {
    Pending,
    Queued,
    Running,
    AwaitingWorkspace,
    Ready,
    Pushing,
    Uncertain,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReloginWorkspaceChoice {
    pub id: String,
    pub name: String,
    pub plan_type: String,
}

pub fn validate_workspace_choices(choices: &[ReloginWorkspaceChoice]) -> Result<(), AdminError> {
    let mut ids = std::collections::BTreeSet::new();
    if !(2..=64).contains(&choices.len())
        || choices.iter().any(|choice| {
            choice.id.is_empty()
                || choice.id.len() > 128
                || choice
                    .id
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control())
                || !ids.insert(&choice.id)
                || choice.name.chars().count() > 128
                || choice.name.chars().any(char::is_control)
                || !matches!(
                    choice.plan_type.as_str(),
                    "enterprise" | "edu" | "business" | "pro" | "plus" | "go" | "free"
                )
                || choice.plan_type != choices[0].plan_type
        })
    {
        return Err(AdminError::invalid("工作区候选列表不合法，请重新获取"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReloginStopReason {
    AccountBanned,
    WorkspaceUnavailable,
}

impl ReloginStopReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AccountBanned => "账号已封禁",
            Self::WorkspaceUnavailable => "原工作区不可访问",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::AccountBanned => "账号已封禁，自动重登已停止，请人工处理",
            Self::WorkspaceUnavailable => "原工作区不可访问，自动重登已停止，请人工处理",
        }
    }
}

impl ReloginStatus {
    pub const fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Pushing)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReloginCredential {
    #[serde(default)]
    pub web_session: Option<super::relogin_maintenance::WebSession>,
    pub document: Map<String, Value>,
    pub email: String,
    pub user_id: String,
    pub workspace_id: String,
    pub plan_type: String,
    pub expires_at: DateTime<Utc>,
    pub verified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReloginTarget {
    pub account_id: String,
    pub credential_revision: u64,
    pub user_id: String,
    pub workspace_id: String,
}

impl ReloginTarget {
    pub fn matches_account(&self, account: &AccountRecord) -> bool {
        // Binding changes are stamped with their resulting credential revision.
        // This also fences legacy targets without storing another generation.
        self.account_id == account.id
            && !self.user_id.is_empty()
            && !self.workspace_id.is_empty()
            && account.provider_kind.as_str() == "openai"
            && account.authentication_kind == "oauth"
            && account.upstream_user_id.as_ref() == Some(&self.user_id)
            && account.upstream_account_id.as_ref() == Some(&self.workspace_id)
            && account.turn_state_binding_revision.get() <= self.credential_revision
            && self.credential_revision <= account.credential_revision.get()
    }

    pub fn from_account(account: &AccountRecord) -> Result<Self, AdminError> {
        Ok(Self {
            account_id: account.id.clone(),
            credential_revision: account.credential_revision.get(),
            user_id: account
                .upstream_user_id
                .clone()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| AdminError::conflict("原账号缺少上游身份，不能自动替换"))?,
            workspace_id: account
                .upstream_account_id
                .clone()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| AdminError::conflict("原账号缺少工作区，不能自动替换"))?,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReloginEnrollment {
    pub config: super::relogin_templates::ReloginTemplateConfig,
    pub custom_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_cost: Option<super::account_purchase::AccountPurchaseUpdate>,
    pub model_access: Option<gateway_core::account::AccountModelAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_template: Option<super::quality_ops::QualityTemplateSelection>,
    pub context: super::MutationContext,
}

impl ReloginEnrollment {
    pub fn new(
        settings: super::accounts::AccountImportSettings,
        outbound_proxy_id: Option<String>,
        context: super::MutationContext,
    ) -> Result<Self, AdminError> {
        if settings.clear_outbound_proxy && outbound_proxy_id.is_some() {
            return Err(AdminError::invalid("不能同时清除和指定账号代理"));
        }
        let result = Self {
            config: super::relogin_templates::ReloginTemplateConfig {
                platform_icon: settings.platform_icon,
                credential_proxy_id: settings.credential_proxy_id,
                excel_recovery: None,
                model_access: None,
                egress_mode: settings.egress_mode,
                name: "2FA account import".to_owned(),
                enabled: settings.enabled,
                turn_state_injection_enabled: settings.turn_state_injection_enabled,
                responses_upstream: None,
                excel_models: None,
                excel_models_follow_global: None,
                excel_cache_creation_as_input: None,
                excel_ignore_encrypted_content: None,
                request_proxy_source: settings.request_proxy_source,
                excel_auto_disable_on_403: None,
                excel_403_action: None,
                rpm_limit: settings.rpm_limit.flatten(),
                concurrency_limit: settings
                    .concurrency_limit
                    .flatten()
                    .map(|limit| limit.get()),
                weight: settings.weight.map(|weight| weight.get()),
                group_ids: settings
                    .group_ids
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                preserve_outbound_proxy: !settings.clear_outbound_proxy
                    && outbound_proxy_id.is_none(),
                outbound_proxy_id,
            },
            custom_name: super::accounts::normalize_custom_name(settings.custom_name.as_deref())?,
            purchase_cost: settings.purchase_cost,
            model_access: settings.model_access,
            quality_template: None,
            context,
        };
        result.settings()?;
        Ok(result)
    }

    #[must_use]
    pub fn with_quality_template(
        mut self,
        quality_template: Option<super::quality_ops::QualityTemplateSelection>,
    ) -> Self {
        self.quality_template = quality_template;
        self
    }

    pub fn settings(&self) -> Result<super::accounts::AccountImportSettings, AdminError> {
        if let Some(cost) = &self.purchase_cost {
            cost.validate()?;
        }
        let mut settings = self.config.settings()?;
        settings.custom_name = self.custom_name.clone();
        settings.purchase_cost = self.purchase_cost.clone();
        settings.model_access = self.model_access.clone();
        Ok(settings)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReloginEntry {
    #[serde(default)]
    pub enrollment_plan: Option<ReloginEnrollmentPlan>,
    #[serde(default)]
    pub maintenance: super::relogin_maintenance::MaintenanceState,
    pub id: String,
    pub revision: u64,
    pub email: String,
    pub password: String,
    pub mfa_secret: String,
    pub automatic: bool,
    pub preferred_workspace_id: Option<String>,
    pub status: ReloginStatus,
    pub message: String,
    pub credential: Option<ReloginCredential>,
    pub target: Option<ReloginTarget>,
    pub automatic_job: bool,
    #[serde(default)]
    pub workspace_mode: ReloginWorkspaceMode,
    /// Frozen before manual acquisition, never adopted from a later pool snapshot.
    #[serde(default)]
    pub workspace_targets: Vec<ReloginTarget>,
    #[serde(default)]
    pub workspace_choices: Vec<ReloginWorkspaceChoice>,
    /// An explicit choice for this acquisition; does not change frozen push targets.
    #[serde(default)]
    pub selected_workspace_id: Option<String>,
    /// Explicit account-menu confirmation; absent on legacy and library-only jobs.
    #[serde(default)]
    pub manual_push_context: Option<super::MutationContext>,
    /// Account import explicitly requested acquisition followed by a fenced pool write.
    #[serde(default)]
    pub enrollment: Option<ReloginEnrollment>,
    pub automatic_attempts: u32,
    #[serde(default)]
    pub stop_reason: Option<ReloginStopReason>,
    /// Rolling start budget survives successful pushes and Cookie-only revisions.
    #[serde(default)]
    pub automatic_started_at: Vec<DateTime<Utc>>,
    pub attempted_target: Option<ReloginTarget>,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub synced_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub imported_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub last_attempt: Option<ReloginAttempt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloginAttemptSource {
    Library,
    AccountMenu,
    Automatic,
    Enrollment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloginAttemptResult {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    AwaitingWorkspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloginPushResult {
    NotRequested,
    Pending,
    Running,
    Succeeded,
    Failed,
    Uncertain,
}

/// Safe history projection. Never include credentials or provider documents here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginAttempt {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effect_unconfirmed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub authentication_rejected: bool,
    /// None on older records; an explicit false must never fall back to message text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_missing: Option<bool>,
    #[serde(default)]
    pub operation: Option<super::relogin_maintenance::MaintenanceAction>,
    pub id: String,
    pub source: ReloginAttemptSource,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub result: ReloginAttemptResult,
    pub message: String,
    pub account_id: Option<String>,
    pub workspace_id: Option<String>,
    pub push_result: ReloginPushResult,
    pub push_message: String,
    pub pushed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginHistory {
    pub items: Vec<ReloginAttempt>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginTotp {
    pub secret: String,
}

impl ReloginEntry {
    pub fn begin_attempt(&mut self) {
        let source = if self.automatic_job {
            ReloginAttemptSource::Automatic
        } else if self.manual_push_context.is_some() {
            ReloginAttemptSource::AccountMenu
        } else if self.enrollment.is_some() {
            ReloginAttemptSource::Enrollment
        } else {
            ReloginAttemptSource::Library
        };
        self.last_attempt = Some(ReloginAttempt {
            effect_unconfirmed: false,
            authentication_rejected: false,
            workspace_missing: None,
            operation: self
                .maintenance
                .queued_login
                .as_ref()
                .map(|queued| queued.action.action()),
            id: uuid::Uuid::now_v7().simple().to_string(),
            source,
            started_at: Utc::now(),
            finished_at: None,
            result: ReloginAttemptResult::Running,
            message: String::new(),
            account_id: self.target.as_ref().map(|target| target.account_id.clone()),
            workspace_id: self
                .target
                .as_ref()
                .map(|target| target.workspace_id.clone())
                .or_else(|| self.selected_workspace_id.clone())
                .or_else(|| self.preferred_workspace_id.clone()),
            push_result: if source == ReloginAttemptSource::Library {
                ReloginPushResult::NotRequested
            } else {
                ReloginPushResult::Pending
            },
            push_message: String::new(),
            pushed_at: None,
        });
    }

    pub fn clear_enrollment(&mut self) {
        if let Some(plan) = self.enrollment_plan.as_mut()
            && plan.state == EnrollmentPlanState::Running
        {
            plan.state = if self.synced_at.is_some() {
                EnrollmentPlanState::Done
            } else {
                EnrollmentPlanState::Draft
            };
            plan.when = None;
        }
        if let Some(enrollment) = self.enrollment.take() {
            self.maintenance.import_egress = Some((&enrollment.config).into());
        }
    }

    pub fn update_attempt(&mut self) {
        let queued_login = self.maintenance.queued_login.is_some();
        if queued_login && self.status == ReloginStatus::Failed {
            self.maintenance.view.state = "failed".to_owned();
            self.maintenance.view.message = self.message.clone();
            self.maintenance.view.checked_at = Some(Utc::now());
            self.maintenance.queued_login = None;
        }
        let Some(attempt) = self.last_attempt.as_mut() else {
            return;
        };
        if attempt.operation.is_some_and(|action| !action.authorizes()) {
            return;
        }
        if attempt.result == ReloginAttemptResult::Running
            && (attempt.operation.is_none() || queued_login)
        {
            let result = match self.status {
                ReloginStatus::Ready => ReloginAttemptResult::Succeeded,
                ReloginStatus::Failed => ReloginAttemptResult::Failed,
                ReloginStatus::AwaitingWorkspace => ReloginAttemptResult::AwaitingWorkspace,
                ReloginStatus::Pending => ReloginAttemptResult::Cancelled,
                _ => return,
            };
            attempt.result = result;
            attempt.finished_at = Some(Utc::now());
            attempt.message = self.message.clone();
            if result != ReloginAttemptResult::Succeeded {
                attempt.push_result = ReloginPushResult::NotRequested;
            }
            if let Some(credential) = &self.credential {
                attempt.workspace_id = Some(credential.workspace_id.clone());
            }
        }
        if attempt.result == ReloginAttemptResult::Succeeded {
            let push = match self.status {
                ReloginStatus::Pushing => Some(ReloginPushResult::Running),
                ReloginStatus::Uncertain => Some(ReloginPushResult::Uncertain),
                ReloginStatus::Ready if self.synced_at.is_some() => {
                    Some(ReloginPushResult::Succeeded)
                }
                // Failed can describe a later cancelled login with cached credentials.
                // Only the push operation itself records a failed push outcome.
                _ => None,
            };
            if let Some(push) = push {
                attempt.push_result = push;
                attempt.push_message = self.message.clone();
                attempt.pushed_at = self.synced_at;
                if let Some(target) = &self.target {
                    attempt.account_id = Some(target.account_id.clone());
                }
            }
        }
    }

    pub fn automatic_stop_reason(&self) -> Option<ReloginStopReason> {
        if self.status != ReloginStatus::Failed {
            return None;
        }
        self.stop_reason.or_else(|| {
            // Only this exact historic worker message proves a missing workspace.
            (self.message == "指定工作区不可访问，未回退到个人空间")
                .then_some(ReloginStopReason::WorkspaceUnavailable)
        })
    }

    pub fn import_time(&self) -> Option<DateTime<Utc>> {
        self.imported_at.or_else(|| {
            // Legacy rows have immutable UUIDv7 creation times, not an import timestamp.
            let id = uuid::Uuid::parse_str(self.id.strip_prefix("relogin_")?).ok()?;
            if id.get_version_num() != 7 {
                return None;
            }
            let (seconds, nanos) = id.get_timestamp()?.to_unix();
            DateTime::from_timestamp(i64::try_from(seconds).ok()?, nanos)
        })
    }

    pub fn validate_totp(&self) -> Result<(), AdminError> {
        if self.password.is_empty() || totp_secret(&self.mfa_secret).is_none() {
            return Err(AdminError::invalid("请重新导入邮箱、密码和有效的 2FA 密钥"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentPlanState {
    Draft,
    Scheduled,
    WaitingQuota,
    QuotaTriggered,
    Running,
    Failed,
    Done,
    CompletedEarly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentPlanMode {
    Draft,
    Now,
    Scheduled,
    Quota,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentCondition {
    WeeklyQuota,
    QualityAbnormal,
    RecoveryFailed,
    AccountBanned,
    WorkspaceUnavailable,
}

/// The legacy percentage is itself an opt-in condition, never a default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollmentQuotaRule {
    pub account_id: String,
    /// Request-only optimistic check; never use it as the stored identity.
    #[serde(skip_serializing)]
    pub monitor_binding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<u8>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<EnrollmentCondition>,
}

impl EnrollmentQuotaRule {
    pub fn validate(&mut self) -> Result<(), &'static str> {
        if self.monitor_binding.as_ref().is_some_and(|binding| {
            binding.len() != 64 || !binding.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err("监控账号身份校验无效，请重新选择");
        }
        if self.used_percent.is_none() && self.conditions.is_empty() {
            return Err("请至少选择一个触发条件");
        }
        if self
            .used_percent
            .is_some_and(|value| !(1..=100).contains(&value))
        {
            return Err("周额度已使用比例必须为 1 至 100%");
        }
        self.conditions.sort_unstable();
        if self.conditions.contains(&EnrollmentCondition::WeeklyQuota)
            || self.conditions.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err("触发条件重复或缺少周额度阈值");
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for EnrollmentQuotaRule {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Input {
            account_id: String,
            monitor_binding: Option<String>,
            used_percent: Option<u8>,
            #[serde(default)]
            conditions: Vec<EnrollmentCondition>,
        }
        let input = Input::deserialize(deserializer)?;
        let mut rule = Self {
            account_id: input.account_id,
            monitor_binding: input.monitor_binding,
            used_percent: input.used_percent,
            conditions: input.conditions,
        };
        rule.validate().map_err(serde::de::Error::custom)?;
        Ok(rule)
    }
}

/// Stable identity binding; credential rotation alone does not invalidate a rule.
#[derive(Clone, Serialize, Deserialize)]
pub struct EnrollmentQuotaTrigger {
    pub rule: EnrollmentQuotaRule,
    pub user_id: Option<String>,
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub armed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub reason: Option<EnrollmentCondition>,
    pub triggered_at: Option<DateTime<Utc>>,
}

impl EnrollmentQuotaTrigger {
    pub fn matches_monitor(&self, account: &AccountRecord) -> bool {
        account.id == self.rule.account_id
            && account.provider_kind.as_str() == "openai"
            && account.authentication_kind == "oauth"
            && account.upstream_user_id == self.user_id
            && account.upstream_account_id == self.workspace_id
    }
}

#[derive(Clone, Copy)]
pub struct EnrollmentProbe {
    pub enabled: bool,
    pub last_abnormal_start: Option<DateTime<Utc>>,
}

impl EnrollmentPlanState {
    pub fn waiting(self) -> bool {
        matches!(
            self,
            Self::Scheduled | Self::WaitingQuota | Self::QuotaTriggered
        )
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReloginEnrollmentPlan {
    pub template: Option<super::relogin_templates::ReloginTemplateSelection>,
    pub state: EnrollmentPlanState,
    pub when: Option<DateTime<Utc>>,
    pub enrollment: ReloginEnrollment,
    #[serde(default)]
    pub quota_trigger: Option<EnrollmentQuotaTrigger>,
}

/// Safe plan projection; never expose the stored administrator context or login material.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloginEnrollmentPlanView {
    pub template: Option<super::relogin_templates::ReloginTemplateSelection>,
    pub state: &'static str,
    pub when: Option<DateTime<Utc>>,
    pub quota_rule: Option<EnrollmentQuotaRule>,
    pub quota_account_label: Option<String>,
    pub quota_monitor_binding: Option<String>,
    pub quota_triggered_at: Option<DateTime<Utc>>,
    pub quota_trigger_reason: Option<EnrollmentCondition>,
    pub config: super::relogin_templates::ReloginTemplateConfig,
    pub custom_name: Option<String>,
    pub purchase_cost: Option<super::account_purchase::AccountPurchaseUpdate>,
    pub quality_template: Option<super::quality_ops::QualityTemplateSelection>,
    pub exit_label: String,
    pub credential_exit_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReloginSettings {
    pub concurrency: usize,
    pub paused: bool,
    pub max_retries: u32,
    pub retry_interval_seconds: u32,
}

impl Default for ReloginSettings {
    fn default() -> Self {
        Self {
            concurrency: 1,
            paused: false,
            max_retries: 2,
            retry_interval_seconds: 30,
        }
    }
}

impl ReloginSettings {
    pub fn validate(&self) -> Result<(), AdminError> {
        if !(1..=8).contains(&self.concurrency) {
            return Err(AdminError::invalid("重登并发必须为 1 至 8"));
        }
        if self.max_retries > 10 {
            return Err(AdminError::invalid("失败重试次数必须为 0 至 10"));
        }
        if !(1..=86400).contains(&self.retry_interval_seconds) {
            return Err(AdminError::invalid("重试间隔必须为 1 至 86400 秒"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReloginSettingsUpdate {
    pub concurrency: usize,
    pub paused: bool,
    pub max_retries: Option<u32>,
    pub retry_interval_seconds: Option<u32>,
}

impl From<ReloginSettings> for ReloginSettingsUpdate {
    fn from(settings: ReloginSettings) -> Self {
        Self {
            concurrency: settings.concurrency,
            paused: settings.paused,
            max_retries: Some(settings.max_retries),
            retry_interval_seconds: Some(settings.retry_interval_seconds),
        }
    }
}

pub struct ReloginInput {
    pub email: String,
    pub password: String,
    pub mfa_secret: String,
}

pub(crate) fn totp_secret(raw: &str) -> Option<String> {
    let secret: String = raw
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '\u{feff}' && *ch != '-')
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    let secret = secret.trim_end_matches('=').to_owned();
    ((16..=128).contains(&secret.len())
        && matches!(secret.len() % 8, 0 | 2 | 4 | 5 | 7)
        && secret
            .bytes()
            .all(|ch| ch.is_ascii_uppercase() || (b'2'..=b'7').contains(&ch)))
    .then_some(secret)
}

/// Preserve password punctuation and interior separators.
pub fn parse_relogin_import(text: &str) -> Result<Vec<ReloginInput>, AdminError> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(AdminError::invalid("导入内容超过 512 KiB"));
    }
    let mut seen = BTreeSet::new();
    let mut inputs = Vec::new();
    // Count CRLF as one boundary and never join credentials across pasted lines.
    let text = text.replace("\r\n", "\n");
    for (index, line) in text
        .split(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'])
        .enumerate()
    {
        if line
            .chars()
            .all(|ch| ch.is_whitespace() || ch == '\u{feff}')
        {
            continue;
        }
        let invalid = || {
            AdminError::invalid(format!(
                "第 {} 行格式不完整、资料有歧义或验证资料不合法",
                index + 1
            ))
        };
        let (email, tail) = line.split_once("----").ok_or_else(invalid)?;
        let (password, last) = tail.rsplit_once("----").ok_or_else(invalid)?;
        // Reject legacy mailbox material even if its token resembles a TOTP secret.
        if password
            .rsplit_once("----")
            .is_some_and(|(_, client)| client.len() == 36 && uuid::Uuid::parse_str(client).is_ok())
        {
            return Err(invalid());
        }
        let mfa_secret = totp_secret(last).ok_or_else(invalid)?;
        let email = email
            .trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
            .to_ascii_lowercase();
        if email.len() > 254
            || email.matches('@').count() != 1
            || email.starts_with('@')
            || email.ends_with('@')
            || email.chars().any(char::is_whitespace)
            || email.chars().any(char::is_control)
            || password.is_empty()
            || password.len() > 1024
            || password.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        if !seen.insert(email.clone()) {
            return Err(AdminError::invalid(format!(
                "第 {} 行邮箱重复，请先合并资料",
                index + 1
            )));
        }
        inputs.push(ReloginInput {
            email,
            password: password.to_owned(),
            mfa_secret,
        });
    }
    if inputs.is_empty() || inputs.len() > MAX_BATCH {
        return Err(AdminError::invalid("每次导入必须为 1 至 500 个账号"));
    }
    Ok(inputs)
}

pub fn validate_ids(ids: &[String]) -> Result<(), AdminError> {
    if ids.is_empty()
        || ids.len() > MAX_BATCH
        || ids.iter().any(|id| id.is_empty() || id.len() > 80)
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(AdminError::invalid("请选择 1 至 500 个不同的账号"));
    }
    Ok(())
}

#[derive(Clone)]
pub struct ReloginRequest {
    pub email_input: Option<super::relogin_input::EmailInputContext>,
    pub mailbox: Option<super::team_mail::Mailbox>,
    pub mailbox_managed: bool,
    pub mailbox_unavailable: bool,
    pub source_ip: Option<std::net::Ipv6Addr>,
    pub egress_mode: Option<gateway_core::provider_ports::egress::EgressMode>,
    pub web_session: Option<super::relogin_maintenance::WebSession>,
    pub email: String,
    pub password: String,
    pub mfa_secret: String,
    pub workspace_id: Option<String>,
    pub outbound_proxy: Option<gateway_core::account::OutboundProxy>,
}

pub struct EnrollmentPlanCommand {
    pub id: String,
    pub revision: u64,
    pub mode: EnrollmentPlanMode,
    pub when: Option<DateTime<Utc>>,
    pub enrollment: Option<ReloginEnrollment>,
    pub template: Option<super::relogin_templates::ReloginTemplateSelection>,
    pub quota_rule: Option<EnrollmentQuotaRule>,
}

pub struct ImportedEnrollmentPlanCommand {
    pub revisions: std::collections::BTreeMap<String, u64>,
    pub mode: EnrollmentPlanMode,
    pub when: Option<DateTime<Utc>>,
    pub enrollment: ReloginEnrollment,
    pub template: Option<super::relogin_templates::ReloginTemplateSelection>,
    pub quota_rule: Option<EnrollmentQuotaRule>,
}

pub struct BatchEnrollmentPlanCommand {
    pub revisions: std::collections::BTreeMap<String, u64>,
    pub mode: EnrollmentPlanMode,
    pub when: Option<DateTime<Utc>>,
    pub enrollment: Option<ReloginEnrollment>,
    pub template: Option<super::relogin_templates::ReloginTemplateSelection>,
    pub quota_rule: Option<EnrollmentQuotaRule>,
    pub keep_existing_settings: bool,
}
