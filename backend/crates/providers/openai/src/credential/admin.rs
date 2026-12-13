//! Codex Admin 输入的 Provider-owned 验证与明文 command preparation。
//!
//! 本模块不读写 Store；应用层负责把已验证的 Core command 映射到
//! 持久层的原子配置 revision + audit 事务。

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use super::ResponsesTransport;
use chrono::{DateTime, Utc};
use gateway_admin::model::credential_file::{CREDENTIAL_SCHEMA_VERSION, FileAccount};
use gateway_core::account::{
    AccountErrorReason, CredentialCasUpdate, CredentialRevision, CredentialState, LoadedCredential,
    NewProviderAccount, ProviderAccount, ProviderAccountId, ProviderAccountIdentity,
    ProviderAccountUpdate, QuotaState,
};
use gateway_core::provider_ports::{
    ProviderLeaseAcquisition, ProviderLeaseGuard, ProviderLeasePort, ProviderLeaseRequest,
    ProviderRefreshCapacityRequest, ProviderRefreshLeaseRequest, ProviderRuntimePolicyPort,
};
use gateway_core::routing::ProviderKind;
use gateway_core::time::DeploymentTimeZone;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::json;
use thiserror::Error;

use super::recovery_log::{CodexOAuthRecoveryOperation, record_oauth_recovery};
use super::security::CodexCredentialCodec;
use super::token_client::{
    OpenAiTokenClient, PersonalAccessTokenError, RefreshFailure, TokenRefresher,
};
use super::types::{
    CODEX_AUTHENTICATION_KIND_OAUTH, CodexAccountProfile, CodexCredentialData, CodexOAuthMetadata,
    CodexOAuthSecret, candidate_oauth_metadata, conflicting_claims, parse_access_token_expiration,
};

const PROVIDER_NAME: &str = "openai";
const MAX_BATCH: usize = 200;
const MAX_IMPORT_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

pub struct ImportCodexOAuthCredential {
    pub account_id: String,
    pub name: String,
    pub secret: CodexOAuthSecret,
    pub verified_account: CodexAccountProfile,
    pub next_refresh_at: Option<DateTime<Utc>>,
    pub enabled: bool,
}

/// OAuth credential 的最小创建输入。
///
/// OAuth metadata 来自 ID token/access token 的本地 payload 解析；PAT metadata
/// 来自 auth whoami 验证。两者均不从导入文档信任身份字段。
pub(crate) struct UnresolvedCodexOAuthCredential {
    pub(crate) account_id: String,
    pub(crate) name: String,
    pub(super) registration: super::security::OAuthRegistration,
    pub(crate) secret: CodexOAuthSecret,
    pub(crate) metadata: CodexOAuthMetadata,
    pub(crate) access_token_expires_at: Option<DateTime<Utc>>,
    pub(crate) next_refresh_at: Option<DateTime<Utc>>,
    pub(crate) enabled: bool,
}

impl fmt::Debug for UnresolvedCodexOAuthCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UnresolvedCodexOAuthCredential")
            .field("account_id", &self.account_id)
            .field("name", &self.name)
            .field("installation_id", &"<pseudonymous>")
            .field("secret", &"<redacted>")
            .field("metadata", &self.metadata)
            .field("access_token_expires_at", &self.access_token_expires_at)
            .field("next_refresh_at", &self.next_refresh_at)
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl std::fmt::Debug for ImportCodexOAuthCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImportCodexOAuthCredential")
            .field("account_id", &self.account_id)
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .field("verified_account", &self.verified_account)
            .field("next_refresh_at", &self.next_refresh_at)
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Provider-owned 文档归一后的唯一 Core 写入批次。
pub struct PreparedCodexAccountImport {
    accounts: Vec<NewProviderAccount>,
}

impl PreparedCodexAccountImport {
    #[must_use]
    pub fn accounts(&self) -> &[NewProviderAccount] {
        &self.accounts
    }

    #[must_use]
    pub fn into_accounts(self) -> Vec<NewProviderAccount> {
        self.accounts
    }
}

impl fmt::Debug for PreparedCodexAccountImport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedCodexAccountImport")
            .field("account_count", &self.accounts.len())
            .field("accounts", &"<redacted>")
            .finish()
    }
}

struct ParsedCodexImportAccount {
    model_access: Option<gateway_core::account::AccountModelAccess>,
    name: Option<String>,
    email: Option<String>,
    authentication: ParsedCodexAuthentication,
    outbound_proxy: Option<gateway_core::account::OutboundProxy>,
}

#[derive(Debug)]
enum ParsedCodexAuthentication {
    OAuth(ParsedOAuthAuthentication),
    Siwc(CodexCprSiwcAuthorization),
}

struct ParsedOAuthAuthentication {
    registration: Option<super::security::OAuthRegistration>,
    access_token_expires_at: Option<DateTime<Utc>>,
    next_refresh_at: Option<DateTime<Utc>>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

impl fmt::Debug for ParsedOAuthAuthentication {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuth")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("id_token", &self.id_token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl fmt::Debug for ParsedCodexImportAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ParsedCodexImportAccount")
            .field("name", &self.name)
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("authentication", &self.authentication)
            .finish()
    }
}

/// Store 公共行事实与 Core 明文 credential 的导出输入。
///
/// 时间必须由 App 从 `provider_accounts` 原行机械传入；Provider 不伪造时间。
pub struct ExportManagedCodexCredential {
    pub current: LoadedCredential,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for ExportManagedCodexCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExportManagedCodexCredential")
            .field("account_id", &self.current.account.id())
            .field("credential", &"<redacted>")
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// CPR canonical 账号导出文档；只允许显式序列化，Debug 永不输出 credential secret。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexCprExportDocument {
    accounts: Vec<FileAccount>,
}

impl CodexCprExportDocument {
    #[must_use]
    pub fn len(&self) -> usize {
        self.accounts.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn into_json(self) -> Result<Value, CodexCredentialAdminError> {
        serde_json::to_value(self).map_err(|_| CodexCredentialAdminError::InvalidCredential)
    }
}

impl fmt::Debug for CodexCprExportDocument {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexCprExportDocument")
            .field("account_count", &self.accounts.len())
            .field("accounts", &"<redacted>")
            .finish()
    }
}

// SIWC 的令牌与签发它的动态注册必须一同迁移，不能按普通 OAuth 令牌重新交换
struct CodexCprSiwcAuthorization {
    credentials: super::SiwcCredential,
    access_token_expires_at: DateTime<Utc>,
    next_refresh_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for CodexCprSiwcAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Siwc([REDACTED])")
    }
}

/// Provider 验证后的 rotation；App 只做 Core -> Store command 的机械映射。
pub struct PreparedCodexCredentialRotation {
    pub profile: ProviderAccountUpdate,
    pub credential: CredentialCasUpdate,
    pub replacement_identity: Option<ProviderAccountIdentity>,
    refresh_guards: Option<ProviderRefreshGuards>,
}

pub(crate) struct ProviderRefreshGuards {
    _capacity: Box<dyn ProviderLeaseGuard>,
    _account: Box<dyn ProviderLeaseGuard>,
}

impl std::fmt::Debug for PreparedCodexCredentialRotation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedCodexCredentialRotation")
            .field("profile", &self.profile)
            .field("credential", &self.credential)
            .field("replacement_identity", &self.replacement_identity)
            .field(
                "refresh_guards",
                &self.refresh_guards.as_ref().map(|_| "<held>"),
            )
            .finish()
    }
}

impl PreparedCodexCredentialRotation {
    /// 将 command 与 lease 一起交给 App；App 必须让返回的 guard 活到 CAS 提交结束。
    #[must_use]
    pub fn into_parts(
        self,
    ) -> (
        ProviderAccountUpdate,
        CredentialCasUpdate,
        Option<ProviderAccountIdentity>,
        PreparedCodexCredentialRotationGuard,
    ) {
        (
            self.profile,
            self.credential,
            self.replacement_identity,
            PreparedCodexCredentialRotationGuard(self.refresh_guards),
        )
    }
}

/// 手工刷新从 token exchange 到数据库 CAS 完成期间持有的 Redis lease。
pub struct PreparedCodexCredentialRotationGuard(Option<ProviderRefreshGuards>);

impl fmt::Debug for PreparedCodexCredentialRotationGuard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("PreparedCodexCredentialRotationGuard")
            .field(&self.0.as_ref().map(|_| "<held>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CodexCredentialAdminError {
    #[error(transparent)]
    PersonalAccessToken(#[from] PersonalAccessTokenError),
    #[error("Codex account input is invalid")]
    InvalidInput,
    #[error("Codex credential JSON is invalid")]
    InvalidCredential,
    #[error("Codex credential principal conflicts with the supplied or current identity")]
    PrincipalConflict,
    #[error("Codex credential principal continuity could not be confirmed")]
    PrincipalUnconfirmed,
    #[error("Codex account was not found")]
    NotFound,
    #[error("Codex account has no refresh token")]
    MissingRefreshToken,
    #[error("Codex refresh lease is unavailable")]
    RefreshLeaseUnavailable,
    #[error("Codex refresh token was rejected")]
    RefreshRejected {
        code: Option<String>,
        message: Option<String>,
    },
    #[error("Codex account is banned")]
    AccountBanned { message: Option<String> },
    #[error("Codex refresh service is unavailable")]
    RefreshUnavailable,
    #[error("Codex refresh upstream returned HTTP {status}")]
    RefreshUpstream {
        status: u16,
        code: Option<String>,
        message: Option<String>,
    },
    #[error("Codex refresh send state is ambiguous")]
    RefreshAmbiguous { message: Option<String> },
}

impl CodexCredentialAdminError {
    #[must_use]
    pub fn upstream_message(&self) -> Option<&str> {
        match self {
            Self::RefreshRejected { message, .. }
            | Self::AccountBanned { message }
            | Self::RefreshUpstream { message, .. }
            | Self::RefreshAmbiguous { message } => message.as_deref(),
            Self::PersonalAccessToken(_)
            | Self::InvalidInput
            | Self::InvalidCredential
            | Self::PrincipalConflict
            | Self::PrincipalUnconfirmed
            | Self::NotFound
            | Self::MissingRefreshToken
            | Self::RefreshLeaseUnavailable
            | Self::RefreshUnavailable => None,
        }
    }
}

impl super::siwc::Grant {
    pub(super) fn create(
        self,
        name: String,
    ) -> Result<NewProviderAccount, CodexCredentialAdminError> {
        let account = ProviderAccount::new(
            ProviderAccountId::new(format!("acct_{}", uuid::Uuid::now_v7().simple()))
                .map_err(|_| CodexCredentialAdminError::InvalidInput)?,
            ProviderKind::new(PROVIDER_NAME)
                .map_err(|_| CodexCredentialAdminError::InvalidInput)?,
            name,
            Some(self.data.subject.clone()),
            super::SIWC.to_owned(),
            CredentialRevision::new(1).map_err(|_| CodexCredentialAdminError::InvalidCredential)?,
            Some(self.expires_at),
        )
        .with_profile(self.email, None, None)
        .with_account_facts(
            true,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        )
        .with_refresh_schedule(true, self.next_refresh_at);
        let credential =
            CodexCredentialCodec::encode_complete(CodexCredentialData::Siwc(self.data))
                .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        Ok(NewProviderAccount {
            account,
            credential,
            model_access: None,
        })
    }

    pub(super) fn rotation(
        self,
        account: &ProviderAccount,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        if account.authentication_kind() != super::SIWC
            || account.upstream_user_id() != Some(self.data.subject.as_str())
        {
            return Err(CodexCredentialAdminError::InvalidCredential);
        }
        let profile = super::repository::unchanged_profile(account);
        let credential =
            CodexCredentialCodec::encode_complete(CodexCredentialData::Siwc(self.data))
                .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let credential = CredentialCasUpdate::new(
            account.id().clone(),
            account.revision(),
            profile.clone(),
            credential,
            true,
            Some(self.expires_at),
            self.next_refresh_at,
        )
        .map_err(|_| CodexCredentialAdminError::InvalidCredential)?
        .preserving_profile();
        Ok(PreparedCodexCredentialRotation {
            profile,
            credential,
            replacement_identity: None,
            refresh_guards: None,
        })
    }
}

/// 无状态的 Codex Admin command preparer。
#[derive(Debug, Default, Clone, Copy)]
pub struct CodexCredentialAdmin;

impl CodexCredentialAdmin {
    pub fn prepare_import(
        &self,
        input: ImportCodexOAuthCredential,
    ) -> Result<NewProviderAccount, CodexCredentialAdminError> {
        let account_id = ProviderAccountId::new(input.account_id)
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?;
        let provider = ProviderKind::new(PROVIDER_NAME)
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?;
        if input.name.trim().is_empty() {
            return Err(CodexCredentialAdminError::InvalidInput);
        }
        let access_token_expires_at = optional_time(input.verified_account.access_token_expires_at);
        let revision =
            CredentialRevision::new(1).map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let upstream_user_id = input.verified_account.chatgpt_user_id.clone();
        let credential =
            CodexCredentialCodec::encode_new(&input.secret, &input.verified_account, Vec::new())
                .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let account = ProviderAccount::new(
            account_id,
            provider,
            input.name,
            Some(upstream_user_id),
            CODEX_AUTHENTICATION_KIND_OAUTH.to_owned(),
            revision,
            access_token_expires_at,
        )
        .with_profile(
            input.verified_account.email,
            Some(input.verified_account.chatgpt_account_id),
            input.verified_account.plan_type,
        )
        .with_account_facts(
            input.enabled,
            CredentialState::Ready,
            QuotaState::unknown(),
            None,
            None,
        )
        .with_refresh_schedule(
            input.secret.refresh_token.is_some(),
            optional_time(input.next_refresh_at),
        );
        Ok(NewProviderAccount {
            model_access: Default::default(),
            account,
            credential,
        })
    }

    /// 为已取得 OAuth access token、但资料尚未补全的账号创建最小记录。
    ///
    /// 接受调用方已取得的身份投影；本方法不发起 usage/profile 请求。
    pub(crate) fn prepare_unresolved_oauth(
        &self,
        input: UnresolvedCodexOAuthCredential,
    ) -> Result<NewProviderAccount, CodexCredentialAdminError> {
        let account_id = ProviderAccountId::new(input.account_id)
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?;
        let provider = ProviderKind::new(PROVIDER_NAME)
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?;
        let revision =
            CredentialRevision::new(1).map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let CodexOAuthMetadata {
            email,
            chatgpt_plan_type: plan_type,
            chatgpt_user_id: upstream_user_id,
            chatgpt_account_id: upstream_account_id,
        } = input.metadata;
        let has_upstream_user_id = upstream_user_id.is_some();
        let credential =
            CodexCredentialCodec::encode_unresolved(&input.secret, input.registration, Vec::new())
                .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let account = ProviderAccount::new(
            account_id,
            provider,
            input.name,
            upstream_user_id,
            CODEX_AUTHENTICATION_KIND_OAUTH.to_owned(),
            revision,
            optional_time(input.access_token_expires_at),
        )
        .with_profile(email, upstream_account_id, plan_type)
        .with_account_facts(
            input.enabled,
            if has_upstream_user_id {
                CredentialState::Ready
            } else {
                CredentialState::Unknown
            },
            QuotaState::unknown(),
            (!has_upstream_user_id).then_some(AccountErrorReason::AccountUnverified),
            None,
        )
        .with_refresh_schedule(
            input.secret.refresh_token.is_some(),
            optional_time(input.next_refresh_at),
        );
        Ok(NewProviderAccount {
            model_access: Default::default(),
            account,
            credential,
        })
    }

    /// 严格输出可被 CPR 导入逻辑直接读取的 canonical 文档。
    pub fn format_cpr_export(
        &self,
        items: Vec<ExportManagedCodexCredential>,
    ) -> Result<CodexCprExportDocument, CodexCredentialAdminError> {
        self.format_cpr_export_with_timezone(items, DeploymentTimeZone::default())
    }

    pub fn format_cpr_export_with_timezone(
        &self,
        items: Vec<ExportManagedCodexCredential>,
        _timezone: DeploymentTimeZone,
    ) -> Result<CodexCprExportDocument, CodexCredentialAdminError> {
        if items.is_empty() || items.len() > MAX_BATCH {
            return Err(CodexCredentialAdminError::InvalidInput);
        }
        let mut ids = BTreeSet::new();
        let mut accounts = Vec::with_capacity(items.len());
        for item in items {
            let account = item.current.account;
            if account.provider().as_str() != PROVIDER_NAME
                || item.created_at > item.updated_at
                || !ids.insert(account.id().clone())
            {
                return Err(CodexCredentialAdminError::InvalidInput);
            }
            let data = CodexCredentialCodec::decode_complete(&item.current.credential)
                .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
            let expires = account.access_token_expires_at().map(DateTime::<Utc>::from);
            let next = account.next_refresh_at().map(DateTime::<Utc>::from);
            let (credentials, connection) = match data {
                CodexCredentialData::Siwc(data)
                    if account.authentication_kind() == super::SIWC
                        && account.has_refresh_token()
                        && account.upstream_user_id() == Some(data.subject.as_str()) =>
                {
                    (
                        json!({
                            "schemaVersion": data.schema_version,
                            "installationId": data.installation_id,
                            "clientId": data.client_id,
                            "subject": data.subject,
                            "accessToken": data.access_token,
                            "refreshToken": data.refresh_token,
                            "idToken": data.id_token,
                            "accessTokenExpiresAt": expires.ok_or(CodexCredentialAdminError::InvalidCredential)?,
                            "earliestRefreshAt": data.earliest_refresh_at,
                            "nextRefreshAt": next,
                            "scopes": data.scopes,
                        }),
                        Some(json!({"transport": data.transport})),
                    )
                }
                CodexCredentialData::OAuth(data)
                    if account.authentication_kind() == CODEX_AUTHENTICATION_KIND_OAUTH
                        && account.has_refresh_token() == data.refresh_token.is_some() =>
                {
                    let cookies: Vec<_> = data
                        .cookies
                        .iter()
                        .map(|cookie| {
                            json!({
                                "name": cookie.name,
                                "value": cookie.value,
                                "domain": cookie.domain,
                                "path": cookie.path,
                                "hostOnly": cookie.host_only,
                                "secure": cookie.secure,
                                "expiresAt": cookie.expires_at,
                            })
                        })
                        .collect();
                    let principal = data.principal.map(|p| {
                        json!({
                            "oauthSubject": p.oauth_subject,
                            "poid": p.poid,
                        })
                    });
                    let credentials = json!({
                        "schemaVersion": data.schema_version,
                        "installationId": data.installation_id,
                        "clientId": data.client_id,
                        "accessToken": data.access_token,
                        "refreshToken": data.refresh_token,
                        "idToken": data.id_token,
                        "accessTokenExpiresAt": expires,
                        "nextRefreshAt": next,
                        "scopes": data.scopes,
                        "principal": principal,
                        "cookies": cookies,
                    });
                    (credentials, Some(json!({"transport": data.transport})))
                }
                _ => return Err(CodexCredentialAdminError::InvalidCredential),
            };
            accounts.push(FileAccount::new(&account, credentials, connection));
        }
        Ok(CodexCprExportDocument { accounts })
    }

    /// 受信管理员的原地替换/重授权；先检查新材料，再保留允许缺失的旧 token。
    pub(crate) fn prepare_candidate_oauth_rotation(
        &self,
        current: LoadedCredential,
        secret: CodexOAuthSecret,
        access_token_expires_at: Option<DateTime<Utc>>,
        fallback_refresh_token: Option<SecretString>,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        self.prepare_candidate_oauth_replacement(
            current,
            secret,
            access_token_expires_at,
            fallback_refresh_token,
            false,
        )
    }

    pub(crate) fn prepare_workspace_switch(
        &self,
        current: LoadedCredential,
        secret: CodexOAuthSecret,
        access_token_expires_at: Option<DateTime<Utc>>,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        self.prepare_candidate_oauth_replacement(
            current,
            secret,
            access_token_expires_at,
            None,
            true,
        )
    }

    fn prepare_candidate_oauth_replacement(
        &self,
        current: LoadedCredential,
        mut secret: CodexOAuthSecret,
        access_token_expires_at: Option<DateTime<Utc>>,
        fallback_refresh_token: Option<SecretString>,
        switch_workspace: bool,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        if current.account.provider().as_str() != PROVIDER_NAME
            || current.account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH
        {
            return Err(CodexCredentialAdminError::InvalidCredential);
        }
        let metadata = candidate_oauth_metadata(&secret)
            .map_err(|()| CodexCredentialAdminError::PrincipalConflict)?;
        let old_email = normalized_email(current.account.email());
        let new_email = normalized_email(metadata.email.as_deref());
        let old_account = normalized_identity(current.account.upstream_account_id());
        let new_account = normalized_identity(metadata.chatgpt_account_id.as_deref());
        if matches!((&old_email, &new_email), (Some(old), Some(new)) if old != new)
            || (!switch_workspace && conflicting_claims(old_account, new_account))
        {
            return Err(CodexCredentialAdminError::PrincipalConflict);
        }
        let (Some(_old_email), Some(_new_email), Some(_old_account), Some(account), Some(user)) = (
            old_email,
            new_email,
            old_account,
            new_account,
            metadata.chatgpt_user_id.as_deref(),
        ) else {
            return Err(CodexCredentialAdminError::PrincipalUnconfirmed);
        };
        if switch_workspace
            && (normalized_identity(current.account.upstream_user_id()) != Some(user)
                || user.trim().is_empty()
                || secret.id_token.is_none()
                || secret.refresh_token.is_none())
        {
            return Err(CodexCredentialAdminError::PrincipalConflict);
        }
        let identity = (current.account.upstream_user_id() != Some(user)
            || current.account.upstream_account_id() != Some(account))
        .then(|| ProviderAccountIdentity::new(user.to_owned(), Some(account.to_owned())));
        let mut data = CodexCredentialCodec::decode_complete(&current.credential)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let oauth = data
            .oauth_mut()
            .ok_or(CodexCredentialAdminError::InvalidCredential)?;
        if secret.id_token.is_none() {
            secret.id_token = oauth.id_token.clone().map(SecretString::from);
        }
        secret.refresh_token = secret.refresh_token.or(fallback_refresh_token);
        oauth.access_token = secret.access_token.expose_secret().to_owned();
        oauth.refresh_token = secret
            .refresh_token
            .as_ref()
            .map(|value| value.expose_secret().to_owned());
        oauth.id_token = secret
            .id_token
            .as_ref()
            .map(|value| value.expose_secret().to_owned());
        let credential = CodexCredentialCodec::encode_complete(data)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let profile = ProviderAccountUpdate {
            account_id: current.account.id().clone(),
            name: current.account.name().to_owned(),
            email: metadata
                .email
                .or_else(|| current.account.email().map(str::to_owned)),
            plan_type: metadata
                .chatgpt_plan_type
                .or_else(|| current.account.plan_type().map(str::to_owned)),
        };
        let credential = CredentialCasUpdate::new(
            current.account.id().clone(),
            current.account.revision(),
            profile.clone(),
            credential,
            secret.refresh_token.is_some(),
            optional_time(access_token_expires_at),
            None,
        )
        .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        Ok(PreparedCodexCredentialRotation {
            profile,
            credential,
            replacement_identity: identity,
            refresh_guards: None,
        })
    }

    /// 重新授权提供本次登录的身份；普通令牌续期只轮换凭据
    pub(crate) fn prepare_oauth_rotation(
        &self,
        current: LoadedCredential,
        secret: CodexOAuthSecret,
        metadata: Option<(CodexOAuthMetadata, String, Option<Vec<String>>)>,
        access_token_expires_at: Option<DateTime<Utc>>,
        next_refresh_at: Option<DateTime<Utc>>,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        if current.account.provider().as_str() != PROVIDER_NAME
            || current.account.authentication_kind() != CODEX_AUTHENTICATION_KIND_OAUTH
        {
            return Err(CodexCredentialAdminError::InvalidCredential);
        }
        let mut data = CodexCredentialCodec::decode_complete(&current.credential)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let oauth = data
            .oauth_mut()
            .ok_or(CodexCredentialAdminError::InvalidCredential)?;
        let mut profile = ProviderAccountUpdate {
            account_id: current.account.id().clone(),
            name: current.account.name().to_owned(),
            email: current.account.email().map(str::to_owned),
            plan_type: current.account.plan_type().map(str::to_owned),
        };
        let reauthorization = metadata.is_some();
        let mut replacement_identity = None;
        if let Some((metadata, client_id, scopes)) = metadata {
            oauth.client_id = Some(client_id);
            oauth.scopes = scopes;
            let user_id = metadata
                .chatgpt_user_id
                .filter(|id| !id.trim().is_empty())
                .ok_or(CodexCredentialAdminError::InvalidCredential)?;
            if current.account.upstream_user_id() != Some(user_id.as_str())
                || current.account.upstream_account_id() != metadata.chatgpt_account_id.as_deref()
            {
                replacement_identity = Some(ProviderAccountIdentity::new(
                    user_id,
                    metadata.chatgpt_account_id,
                ));
                oauth.cookies.clear();
                oauth.principal = None;
            }
            profile.email = metadata.email;
            profile.plan_type = metadata.chatgpt_plan_type;
        }
        oauth.access_token = secret.access_token.expose_secret().to_owned();
        oauth.refresh_token = secret
            .refresh_token
            .as_ref()
            .map(|value| value.expose_secret().to_owned());
        oauth.id_token = secret
            .id_token
            .as_ref()
            .map(|value| value.expose_secret().to_owned());
        let credential = CodexCredentialCodec::encode_complete(data)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let credential = CredentialCasUpdate::new(
            current.account.id().clone(),
            current.account.revision(),
            profile.clone(),
            credential,
            secret.refresh_token.is_some(),
            optional_time(access_token_expires_at),
            optional_time(next_refresh_at),
        )
        .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        Ok(PreparedCodexCredentialRotation {
            profile,
            credential: if reauthorization {
                credential
            } else {
                credential.preserving_profile()
            },
            replacement_identity,
            refresh_guards: None,
        })
    }
}

fn normalized_email(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

fn normalized_identity(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// 有状态的 Codex 手工刷新边界；消费调用方刚读取的当前 credential 并准备 CAS。
pub struct CodexCredentialAdminService {
    refresher: Arc<dyn TokenRefresher>,
    personal_access_token_client: Option<Arc<OpenAiTokenClient>>,
    leases: Arc<dyn ProviderLeasePort>,
    runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
}

impl fmt::Debug for CodexCredentialAdminService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CodexCredentialAdminService")
            .field("refresher", &"TokenRefresher")
            .field(
                "personal_access_token_client",
                &self.personal_access_token_client.is_some(),
            )
            .field("leases", &"ProviderLeasePort")
            .field("runtime_policy", &"ProviderRuntimePolicyPort")
            .finish()
    }
}

impl CodexCredentialAdminService {
    pub fn new(
        refresher: Arc<dyn TokenRefresher>,
        leases: Arc<dyn ProviderLeasePort>,
        runtime_policy: Arc<dyn ProviderRuntimePolicyPort>,
    ) -> Self {
        Self {
            refresher,
            personal_access_token_client: None,
            leases,
            runtime_policy,
        }
    }

    /// 在生产组装时复用 OAuth auth client，为 at- 导入启用上游身份验证。
    #[must_use]
    pub fn with_personal_access_token_client(mut self, client: Arc<OpenAiTokenClient>) -> Self {
        self.personal_access_token_client = Some(client);
        self
    }

    /// 调用方在取得租约后重读凭据，租约覆盖交换及事务提交。
    pub(crate) async fn acquire_refresh_guards(
        &self,
        account: &ProviderAccount,
    ) -> Result<ProviderRefreshGuards, CodexCredentialAdminError> {
        let account_id = account.id();
        let expected_revision = account.revision();
        let policy = self
            .runtime_policy
            .load_refresh_policy()
            .await
            .map_err(|_| CodexCredentialAdminError::RefreshUnavailable)?;
        let capacity_guard = match self
            .leases
            .try_acquire(ProviderLeaseRequest::RefreshCapacity(
                ProviderRefreshCapacityRequest::new(policy.concurrency()),
            ))
            .await
            .map_err(|_| CodexCredentialAdminError::RefreshUnavailable)?
        {
            ProviderLeaseAcquisition::Acquired(guard) => guard,
            ProviderLeaseAcquisition::Busy { .. } => {
                return Err(CodexCredentialAdminError::RefreshLeaseUnavailable);
            }
        };
        let account_guard = match self
            .leases
            .try_acquire(ProviderLeaseRequest::Refresh(
                ProviderRefreshLeaseRequest::new(account_id.clone(), expected_revision),
            ))
            .await
            .map_err(|_| CodexCredentialAdminError::RefreshUnavailable)?
        {
            ProviderLeaseAcquisition::Acquired(guard) => guard,
            ProviderLeaseAcquisition::Busy { .. } => {
                return Err(CodexCredentialAdminError::RefreshLeaseUnavailable);
            }
        };
        Ok(ProviderRefreshGuards {
            _capacity: capacity_guard,
            _account: account_guard,
        })
    }

    /// 官方 RT exchange；结果由 App 在同一 revision/audit 事务中提交。
    pub(crate) async fn manual_refresh(
        &self,
        current: LoadedCredential,
        guards: ProviderRefreshGuards,
    ) -> Result<PreparedCodexCredentialRotation, CodexCredentialAdminError> {
        let account_id = current.account.id().clone();
        if current.account.provider().as_str() != PROVIDER_NAME {
            return Err(CodexCredentialAdminError::NotFound);
        }
        let data = CodexCredentialCodec::decode_complete(&current.credential)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        if data.authentication_kind() != current.account.authentication_kind() {
            return Err(CodexCredentialAdminError::InvalidCredential);
        }
        if let CodexCredentialData::Siwc(data) = data {
            let grant = super::siwc::refresh(data, current.account.outbound_proxy())
                .await
                .map_err(map_refresh_failure)?;
            let mut prepared = grant.rotation(&current.account)?;
            prepared.refresh_guards = Some(guards);
            return Ok(prepared);
        }
        let runtime = CodexCredentialCodec::decode(&current.credential)
            .map_err(|_| CodexCredentialAdminError::InvalidCredential)?;
        let oauth = runtime
            .authentication
            .oauth()
            .ok_or(CodexCredentialAdminError::MissingRefreshToken)?;
        let refresh_token = oauth
            .refresh_token
            .as_ref()
            .ok_or(CodexCredentialAdminError::MissingRefreshToken)?;
        let tokens = self
            .refresher
            .refresh_for_account(
                &account_id,
                refresh_token.expose_secret(),
                current.account.outbound_proxy(),
            )
            .await
            .inspect_err(|error| log_manual_refresh_failure(&account_id, error))
            .map_err(map_refresh_failure)?;
        let access_token_expires_at = match tokens.access_token.as_deref() {
            Some(access_token) => parse_access_token_expiration(access_token),
            None => current
                .account
                .access_token_expires_at()
                .map(DateTime::<Utc>::from),
        };
        let secret = CodexOAuthSecret {
            access_token: tokens
                .access_token
                .map(SecretString::from)
                .unwrap_or_else(|| oauth.access_token.clone()),
            refresh_token: tokens
                .refresh_token
                .map(SecretString::from)
                .or_else(|| oauth.refresh_token.clone()),
            id_token: tokens
                .id_token
                .map(SecretString::from)
                .or_else(|| oauth.id_token.clone()),
        };
        Self::record_recovery_log(
            CodexOAuthRecoveryOperation::ManualRefresh,
            Some(account_id.as_str()),
            &secret,
        );
        // 正常预刷新由 worker 读取当时的 runtime policy 动态判断；这里仅清除
        // 之前瞬态失败留下的 retry-not-before。
        let next_refresh_at = None;
        let mut prepared = CodexCredentialAdmin.prepare_oauth_rotation(
            current,
            secret,
            None,
            access_token_expires_at,
            next_refresh_at,
        )?;
        prepared.refresh_guards = Some(guards);
        Ok(prepared)
    }

    /// 归一导入 OAuth 凭据到唯一 `NewProviderAccount` 写入路径。
    ///
    /// OAuth 导入先取得 access token（直接提供或 RT exchange），再按官方
    /// `parse_chatgpt_jwt_claims` 从 ID token/access token 本地投影账号资料。
    /// at- PAT 使用 whoami 取得身份，并丢弃不适用的 RT、ID token 和刷新计划。
    pub async fn prepare_import_document(
        &self,
        payload: Value,
    ) -> Result<PreparedCodexAccountImport, CodexCredentialAdminError> {
        self.prepare_import_document_with_proxy(payload, None).await
    }

    pub async fn prepare_import_document_with_proxy(
        &self,
        payload: Value,
        default_proxy: Option<&gateway_core::account::OutboundProxy>,
    ) -> Result<PreparedCodexAccountImport, CodexCredentialAdminError> {
        self.prepare_import_document_with_routes(payload, default_proxy, None)
            .await
    }

    pub async fn prepare_import_document_with_routes(
        &self,
        payload: Value,
        default_proxy: Option<&gateway_core::account::OutboundProxy>,
        credential_proxy: Option<&gateway_core::account::OutboundProxy>,
    ) -> Result<PreparedCodexAccountImport, CodexCredentialAdminError> {
        if serde_json::to_vec(&payload)
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?
            .len()
            > MAX_IMPORT_DOCUMENT_BYTES
        {
            return Err(CodexCredentialAdminError::InvalidInput);
        }
        let candidates = parse_import_document(&payload, default_proxy)?;
        if candidates.is_empty() || candidates.len() > MAX_BATCH {
            return Err(CodexCredentialAdminError::InvalidInput);
        }
        let mut accounts = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let authentication = match candidate.authentication {
                ParsedCodexAuthentication::Siwc(auth) => {
                    let grant = super::siwc::Grant {
                        expires_at: auth.access_token_expires_at.into(),
                        next_refresh_at: auth
                            .next_refresh_at
                            .max(auth.credentials.earliest_refresh_at)
                            .map(SystemTime::from),
                        data: auth.credentials,
                        email: candidate.email,
                    };
                    let mut prepared = grant.create(candidate.name.unwrap_or_default())?;
                    prepared.account = prepared
                        .account
                        .with_outbound_proxy(candidate.outbound_proxy);
                    prepared.model_access = candidate.model_access;
                    accounts.push(prepared);
                    continue;
                }
                ParsedCodexAuthentication::OAuth(auth) => auth,
            };
            let account_id = format!("acct_{}", uuid::Uuid::now_v7().simple());
            let typed_account_id = ProviderAccountId::new(account_id.clone())
                .map_err(|_| CodexCredentialAdminError::InvalidInput)?;
            let (mut secret, mut access_token_expires_at) = self
                .resolve_import_tokens(
                    &typed_account_id,
                    authentication.access_token.clone(),
                    authentication.refresh_token.clone(),
                    authentication.id_token.clone(),
                    credential_proxy.or(candidate.outbound_proxy.as_ref()),
                )
                .await?;
            let metadata = if secret
                .access_token
                .expose_secret()
                .trim()
                .starts_with("at-")
            {
                let token = secret.access_token.expose_secret().trim();
                let metadata = self
                    .personal_access_token_client
                    .as_ref()
                    .ok_or(PersonalAccessTokenError::Unavailable)?
                    .personal_access_token_metadata(
                        token,
                        credential_proxy.or(candidate.outbound_proxy.as_ref()),
                    )
                    .await?;
                secret = CodexOAuthSecret {
                    access_token: SecretString::from(token),
                    refresh_token: None,
                    id_token: None,
                };
                access_token_expires_at = None;
                metadata
            } else {
                candidate_oauth_metadata(&secret)
                    .map_err(|()| CodexCredentialAdminError::PrincipalConflict)?
            };
            let can_refresh = secret.refresh_token.is_some();
            if !secret.access_token.expose_secret().starts_with("at-") {
                access_token_expires_at =
                    access_token_expires_at.or(authentication.access_token_expires_at);
                if !can_refresh && access_token_expires_at.is_some_and(|at| at <= Utc::now()) {
                    return Err(CodexCredentialAdminError::InvalidCredential);
                }
            }
            let registration = authentication.registration.unwrap_or_else(|| {
                super::security::OAuthRegistration::new(uuid::Uuid::new_v4().to_string())
            });
            let prepared =
                CodexCredentialAdmin.prepare_unresolved_oauth(UnresolvedCodexOAuthCredential {
                    account_id,
                    name: candidate
                        .name
                        .clone()
                        .or_else(|| candidate.email.clone())
                        .or_else(|| metadata.email.clone())
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| "Codex OAuth".to_owned()),
                    registration,
                    secret,
                    metadata,
                    access_token_expires_at,
                    next_refresh_at: authentication.next_refresh_at.filter(|_| can_refresh),
                    enabled: true,
                })?;
            accounts.push(NewProviderAccount {
                model_access: candidate.model_access,
                account: prepared
                    .account
                    .with_outbound_proxy(candidate.outbound_proxy),
                credential: prepared.credential,
            });
        }
        Ok(PreparedCodexAccountImport { accounts })
    }

    async fn resolve_import_tokens(
        &self,
        account_id: &ProviderAccountId,
        access_token: Option<String>,
        refresh_token: Option<String>,
        id_token: Option<String>,
        proxy: Option<&gateway_core::account::OutboundProxy>,
    ) -> Result<(CodexOAuthSecret, Option<DateTime<Utc>>), CodexCredentialAdminError> {
        let id_token = id_token.map(SecretString::from);
        if let Some(access_token) = access_token {
            let access_token_expires_at = parse_access_token_expiration(&access_token);
            if refresh_token.is_none()
                && access_token_expires_at
                    .as_ref()
                    .is_some_and(|expires_at| expires_at <= &Utc::now())
            {
                return Err(CodexCredentialAdminError::InvalidCredential);
            }
            let secret = CodexOAuthSecret {
                access_token: SecretString::from(access_token),
                refresh_token: refresh_token.map(SecretString::from),
                id_token,
            };
            Self::record_recovery_log(
                CodexOAuthRecoveryOperation::ImportDirect,
                Some(account_id.as_str()),
                &secret,
            );
            return Ok((secret, access_token_expires_at));
        }
        let refresh_token = refresh_token.ok_or(CodexCredentialAdminError::InvalidCredential)?;
        let tokens = self
            .refresher
            .refresh_with_proxy(&refresh_token, proxy)
            .await
            .map_err(map_refresh_failure)?;
        let access_token = tokens
            .access_token
            .ok_or(CodexCredentialAdminError::InvalidCredential)?;
        let access_token_expires_at = parse_access_token_expiration(&access_token);
        let secret = CodexOAuthSecret {
            access_token: SecretString::from(access_token),
            // RT 未轮换时仍保留导入提供的 RT，保证本次补全不会丢失后续刷新能力。
            refresh_token: tokens
                .refresh_token
                .map(SecretString::from)
                .or_else(|| Some(SecretString::from(refresh_token))),
            id_token: tokens.id_token.map(SecretString::from).or(id_token),
        };
        Self::record_recovery_log(
            CodexOAuthRecoveryOperation::ImportRefreshToken,
            Some(account_id.as_str()),
            &secret,
        );
        Ok((secret, access_token_expires_at))
    }

    fn record_recovery_log(
        operation: CodexOAuthRecoveryOperation,
        account_id: Option<&str>,
        secret: &CodexOAuthSecret,
    ) {
        record_oauth_recovery(
            operation,
            account_id,
            secret.access_token.expose_secret(),
            secret
                .refresh_token
                .as_ref()
                .map(ExposeSecret::expose_secret),
        );
    }
}

fn optional_time(value: Option<chrono::DateTime<chrono::Utc>>) -> Option<SystemTime> {
    value.map(SystemTime::from)
}

fn map_refresh_failure(error: RefreshFailure) -> CodexCredentialAdminError {
    match error {
        RefreshFailure::InvalidGrant { message, upstream } => {
            CodexCredentialAdminError::RefreshRejected {
                code: upstream
                    .as_ref()
                    .and_then(|failure| failure.code())
                    .map(str::to_owned),
                message,
            }
        }
        RefreshFailure::Banned { message, .. } => {
            CodexCredentialAdminError::AccountBanned { message }
        }
        RefreshFailure::RetryableTransport { .. } => CodexCredentialAdminError::RefreshUnavailable,
        // Worker 的 Transport 分类还承担 401 退避；管理提示只按已收到的响应事实细分，
        // 不改变后台刷新策略，也不把明确失败响应误报为租约冲突或执行结果未知。
        RefreshFailure::Transport { message, upstream } => match upstream {
            Some(upstream) => CodexCredentialAdminError::RefreshUpstream {
                status: upstream.status(),
                code: upstream.code().map(str::to_owned),
                message,
            },
            None => CodexCredentialAdminError::RefreshAmbiguous { message },
        },
    }
}

fn log_manual_refresh_failure(account_id: &ProviderAccountId, error: &RefreshFailure) {
    let upstream = error.upstream();
    tracing::warn!(
        account_id = %account_id,
        failure_class = error.classification(),
        upstream_message = ?error.message(),
        upstream_status = ?upstream.map(super::token_client::RefreshUpstreamFailure::status),
        upstream_code = ?upstream.and_then(super::token_client::RefreshUpstreamFailure::code),
        upstream_type = ?upstream.and_then(super::token_client::RefreshUpstreamFailure::error_type),
        upstream_body = ?upstream.map(super::token_client::RefreshUpstreamFailure::body),
        "OpenAI OAuth manual refresh failed"
    );
}

fn parse_import_document(
    payload: &Value,
    default_proxy: Option<&gateway_core::account::OutboundProxy>,
) -> Result<Vec<ParsedCodexImportAccount>, CodexCredentialAdminError> {
    let payload = payload
        .get("data")
        .filter(|data| data.get("accounts").is_some())
        .unwrap_or(payload);
    let mut accounts = Vec::new();
    for value in import_account_values(payload)? {
        if !is_openai_oauth_candidate(value) {
            continue;
        }
        let mut account = parse_oauth_import_account(value)?;
        account.outbound_proxy = if ["outboundProxyUrl", "outbound_proxy_url", "proxy_key"]
            .iter()
            .any(|field| value.get(field).is_some())
        {
            import_proxy(payload, value)?
        } else {
            default_proxy.cloned()
        };
        accounts.push(account);
    }
    Ok(accounts)
}

fn parse_oauth_import_account(
    value: &Value,
) -> Result<ParsedCodexImportAccount, CodexCredentialAdminError> {
    let credentials = value.get("credentials").unwrap_or(value);
    Ok(ParsedCodexImportAccount {
        model_access: value
            .get("modelAccess")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| CodexCredentialAdminError::InvalidInput)?,
        name: first_string(value, &["name", "label"]),
        email: first_string(value, &["email"]).or_else(|| first_string(credentials, &["email"])),
        authentication: if value.get("authenticationKind").is_some()
            || credentials.get("schemaVersion").is_some()
        {
            parse_file_authentication(value)?
        } else if value.get("authentication_kind").and_then(Value::as_str) == Some(super::SIWC) {
            return Err(CodexCredentialAdminError::InvalidCredential);
        } else {
            ParsedCodexAuthentication::OAuth(parse_oauth_import_tokens(value)?)
        },
        outbound_proxy: None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OAuthFileCredentials {
    schema_version: u32,
    installation_id: String,
    client_id: Option<String>,
    scopes: Option<Vec<String>>,
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    access_token_expires_at: Option<DateTime<Utc>>,
    next_refresh_at: Option<DateTime<Utc>>,
    // 身份与会话快照只供管理员查阅，不能由文件注入到上游请求
    #[serde(rename = "principal")]
    _principal: Option<serde::de::IgnoredAny>,
    #[serde(rename = "cookies")]
    _cookies: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SiwcFileCredentials {
    schema_version: u32,
    installation_id: String,
    client_id: String,
    subject: String,
    access_token: String,
    refresh_token: String,
    id_token: Option<String>,
    scopes: Vec<String>,
    access_token_expires_at: DateTime<Utc>,
    earliest_refresh_at: Option<DateTime<Utc>>,
    next_refresh_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OAuthConnection {
    transport: ResponsesTransport,
}

fn parse_file_authentication(
    value: &Value,
) -> Result<ParsedCodexAuthentication, CodexCredentialAdminError> {
    const INVALID: CodexCredentialAdminError = CodexCredentialAdminError::InvalidCredential;
    match value.get("authenticationKind").and_then(Value::as_str) {
        Some(super::SIWC) => {
            let entry = FileAccount::<SiwcFileCredentials, OAuthConnection>::deserialize(value)
                .map_err(|_| INVALID)?;
            let data = entry.credentials;
            if entry.user_id.as_deref() != Some(data.subject.as_str()) {
                return Err(INVALID);
            }
            let credentials = super::SiwcCredential {
                transport: entry
                    .connection
                    .map_or_else(ResponsesTransport::oauth_default, |c| c.transport),
                schema_version: data.schema_version,
                installation_id: data.installation_id,
                client_id: data.client_id,
                subject: data.subject,
                access_token: data.access_token,
                refresh_token: data.refresh_token,
                id_token: data.id_token,
                scopes: data.scopes,
                earliest_refresh_at: data.earliest_refresh_at,
            };
            // 完整文件先验证所有注册，再开始任何可能轮换令牌的上游请求。
            CodexCredentialCodec::encode_complete(CodexCredentialData::Siwc(credentials.clone()))
                .map_err(|_| INVALID)?;
            Ok(ParsedCodexAuthentication::Siwc(CodexCprSiwcAuthorization {
                credentials,
                access_token_expires_at: data.access_token_expires_at,
                next_refresh_at: data.next_refresh_at,
            }))
        }
        Some(CODEX_AUTHENTICATION_KIND_OAUTH) => {
            let entry = FileAccount::<OAuthFileCredentials, OAuthConnection>::deserialize(value)
                .map_err(|_| INVALID)?;
            let Some(connection) = entry.connection else {
                return Err(INVALID);
            };
            let data = entry.credentials;
            if data.schema_version != CREDENTIAL_SCHEMA_VERSION
                || data.access_token.trim().is_empty()
                || !super::security::valid_installation_id(&data.installation_id)
                || data.scopes.as_ref().is_some_and(|scopes| {
                    scopes
                        .iter()
                        .any(|scope| scope.is_empty() || scope.contains(char::is_whitespace))
                })
            {
                return Err(INVALID);
            }
            Ok(ParsedCodexAuthentication::OAuth(
                ParsedOAuthAuthentication {
                    registration: Some(super::security::OAuthRegistration {
                        installation_id: data.installation_id,
                        client_id: data.client_id,
                        scopes: data.scopes,
                        transport: connection.transport,
                    }),
                    access_token: Some(data.access_token),
                    refresh_token: data.refresh_token,
                    id_token: data.id_token,
                    access_token_expires_at: data.access_token_expires_at,
                    next_refresh_at: data.next_refresh_at,
                },
            ))
        }
        _ => Err(INVALID),
    }
}

fn import_proxy(
    payload: &Value,
    account: &Value,
) -> Result<Option<gateway_core::account::OutboundProxy>, CodexCredentialAdminError> {
    let invalid = || CodexCredentialAdminError::InvalidInput;
    if let Some(value) = account
        .get("outbound_proxy_url")
        .or_else(|| account.get("outboundProxyUrl"))
        .filter(|value| !value.is_null())
    {
        let text = value.as_str().ok_or_else(invalid)?;
        if text.is_empty() {
            return Ok(None);
        }
        return gateway_core::account::OutboundProxy::parse(text)
            .map(Some)
            .map_err(|_| invalid());
    }
    let Some(key) = account.get("proxy_key").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let key = key
        .as_str()
        .filter(|key| !key.is_empty())
        .ok_or_else(invalid)?;
    let proxies = payload
        .get("proxies")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let mut matches = proxies
        .iter()
        .filter(|proxy| proxy.get("proxy_key").and_then(Value::as_str) == Some(key));
    let proxy = matches.next().ok_or_else(invalid)?;
    if matches.next().is_some()
        || proxy
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|value| value != "active")
        || proxy
            .get("expires_at")
            .is_some_and(|value| !value.is_null())
        || proxy
            .get("fallback_mode")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty() && value != "none")
    {
        return Err(invalid());
    }
    let text = |field| proxy.get(field).and_then(Value::as_str).ok_or_else(invalid);
    let scheme = text("protocol")?;
    // sub2api resolves SOCKS targets at the proxy.
    let scheme = if scheme == "socks5" {
        "socks5h"
    } else {
        scheme
    };
    let mut url = url::Url::parse(&format!("{scheme}://localhost")).map_err(|_| invalid())?;
    let host = text("host")?;
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        url.set_ip_host(address).map_err(|_| invalid())?;
    } else {
        url.set_host(Some(host)).map_err(|_| invalid())?;
    }
    let port = proxy
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or_else(invalid)?;
    url.set_port(Some(port)).map_err(|_| invalid())?;
    url.set_username(proxy.get("username").and_then(Value::as_str).unwrap_or(""))
        .map_err(|_| invalid())?;
    url.set_password(proxy.get("password").and_then(Value::as_str))
        .map_err(|_| invalid())?;
    gateway_core::account::OutboundProxy::parse(url.as_str())
        .map(Some)
        .map_err(|_| invalid())
}

fn import_account_values(payload: &Value) -> Result<Vec<&Value>, CodexCredentialAdminError> {
    if let Some(accounts) = payload.get("accounts") {
        return accounts
            .as_array()
            .map(|accounts| accounts.iter().collect())
            .ok_or(CodexCredentialAdminError::InvalidInput);
    }
    if let Some(accounts) = payload.as_array() {
        return Ok(accounts.iter().collect());
    }
    Ok(vec![payload])
}

fn parse_oauth_import_tokens(
    value: &Value,
) -> Result<ParsedOAuthAuthentication, CodexCredentialAdminError> {
    let mut access_token = None;
    let mut refresh_token = None;
    let mut id_token = None;
    let mut pending = vec![value];
    while let Some(current) = pending.pop() {
        match current {
            Value::Object(object) => {
                for (key, value) in object {
                    let token = match key.as_str() {
                        "accessToken"
                        | "access_token"
                        | "personal_access_token"
                        | "personalAccessToken" => &mut access_token,
                        "refreshToken" | "refresh_token" => &mut refresh_token,
                        "idToken" | "id_token" => &mut id_token,
                        _ => {
                            pending.push(value);
                            continue;
                        }
                    };
                    if let Some(value) = value.as_str() {
                        *token = Some(value.to_owned());
                    }
                }
            }
            Value::Array(values) => pending.extend(values),
            _ => {}
        }
    }
    if access_token.is_none() && refresh_token.is_none() {
        return Err(CodexCredentialAdminError::InvalidCredential);
    }
    Ok(ParsedOAuthAuthentication {
        registration: None,
        access_token_expires_at: None,
        next_refresh_at: None,
        access_token,
        refresh_token,
        id_token,
    })
}

fn is_openai_oauth_candidate(value: &Value) -> bool {
    let Some(account) = value.as_object() else {
        return false;
    };
    if let Some(provider) = account
        .get("platform")
        .or_else(|| account.get("provider"))
        .and_then(Value::as_str)
    {
        return provider.eq_ignore_ascii_case("openai") || provider.eq_ignore_ascii_case("codex");
    }
    account
        .get("type")
        .and_then(Value::as_str)
        .is_none_or(|kind| {
            kind.eq_ignore_ascii_case("openai")
                || kind.eq_ignore_ascii_case("codex")
                || kind.eq_ignore_ascii_case("oauth")
        })
}

fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}
