//! 管理控制面的用例实现。

pub mod account_groups;
pub mod account_schedules;
pub mod account_templates;
pub mod accounts;
pub mod auth;
pub mod backup;
pub mod client_distribution;
pub mod client_keys;
pub mod codex_quota_overdraft;
pub mod egress;
pub mod google_profiles;
pub mod group_monitor;
pub mod import_tasks;
pub mod log_cleanup;
pub mod native_credentials;
pub mod notifications;
pub mod observability;
pub mod openai;
pub mod peer_link;
pub mod proxies;
pub mod relogin;
pub mod request_capture;
pub mod reset_credits;
pub mod settings;
pub mod system;
pub mod user_agent;
pub mod xai;

use crate::{
    model::{
        AdminError, AdminErrorKind, MutationContext,
        accounts::DeleteAccounts,
        provider_credentials::{
            AuthorizationMutationTarget, CredentialDeletion, CredentialDeletionResult,
            CredentialDetails, CredentialMutationResult, CredentialRotationCommit,
            PendingAuthorizationMutation, PreparedAuthorizationCommit,
            PreparedAuthorizationCredential, PreparedCredentialImport, PreparedCredentialRotation,
            StartAuthorization,
        },
    },
    ports::{
        provider::ProviderAdmin,
        store::{AccountStore, AdminStoreError, AdminStoreErrorKind},
    },
};
use gateway_core::{
    account::ProviderAccountId,
    routing::{ConfigRevision, ProviderKind},
    runtime::SnapshotControl,
};

fn map_store_error(error: AdminStoreError, resource: &'static str) -> AdminError {
    if error.resource() == "principal egress" {
        return AdminError::conflict(
            "同一账号的工作区出口不一致，请在账号管理中选中该账号全部工作区，批量确认出口后重试",
        );
    }
    if error.kind() == AdminStoreErrorKind::Conflict
        && error.resource() == "provider device identity"
    {
        return AdminError::new(
            AdminErrorKind::Conflict,
            "账号身份与已保存的设备档案冲突，本次操作未保存。请先核对账号身份和历史设备档案。",
        );
    }
    let (kind, message) = match error.kind() {
        AdminStoreErrorKind::Invalid => (AdminErrorKind::Invalid, "请求参数不合法"),
        AdminStoreErrorKind::NotFound => (AdminErrorKind::NotFound, "请求的资源不存在"),
        AdminStoreErrorKind::StaleRevision => {
            (AdminErrorKind::Conflict, "数据已更新，请刷新后再操作")
        }
        AdminStoreErrorKind::DuplicateName => (AdminErrorKind::Conflict, "名称已存在"),
        AdminStoreErrorKind::Conflict => (AdminErrorKind::Conflict, "当前资源状态不允许此操作"),
        AdminStoreErrorKind::Unavailable => (AdminErrorKind::Unavailable, "存储服务暂不可用"),
    };
    tracing::warn!(resource, error_kind = ?error.kind(), "admin store operation failed");
    AdminError::new(kind, message).with_source(error)
}

fn map_provider_error(
    error: crate::ports::provider::ProviderAdminError,
    resource: &'static str,
) -> AdminError {
    use crate::ports::provider::ProviderAdminErrorKind;

    let kind = match error.kind() {
        ProviderAdminErrorKind::Invalid => AdminErrorKind::Invalid,
        ProviderAdminErrorKind::Unsupported => AdminErrorKind::Invalid,
        ProviderAdminErrorKind::NotFound => AdminErrorKind::NotFound,
        ProviderAdminErrorKind::Conflict => AdminErrorKind::Conflict,
        ProviderAdminErrorKind::Ambiguous => AdminErrorKind::UpstreamResultUnknown,
        ProviderAdminErrorKind::Unavailable => AdminErrorKind::Unavailable,
        ProviderAdminErrorKind::CredentialRefreshRequired => AdminErrorKind::Unavailable,
        ProviderAdminErrorKind::BadGateway => AdminErrorKind::BadGateway,
        ProviderAdminErrorKind::Internal => AdminErrorKind::Internal,
    };
    tracing::warn!(resource, error_kind = ?error.kind(), "admin provider operation failed");
    let message = match error.kind() {
        ProviderAdminErrorKind::Invalid => "服务商请求参数不合法",
        ProviderAdminErrorKind::Unsupported => "该服务商不支持此操作",
        ProviderAdminErrorKind::NotFound => "服务商资源不存在",
        ProviderAdminErrorKind::Conflict => "服务商资源状态冲突，请刷新后重试",
        ProviderAdminErrorKind::BadGateway => "上游服务请求失败",
        ProviderAdminErrorKind::Ambiguous => "上游执行结果未知，请刷新状态后再决定是否重试",
        ProviderAdminErrorKind::Unavailable => "服务商暂不可用",
        ProviderAdminErrorKind::CredentialRefreshRequired => "账号凭据需要刷新",
        ProviderAdminErrorKind::Internal => "服务内部错误",
    };
    AdminError::new(kind, error.public_message().unwrap_or(message)).with_source(error)
}

async fn publish_committed(
    snapshot: &dyn SnapshotControl,
    revision: crate::model::Revision,
) -> Result<(), AdminError> {
    let revision = ConfigRevision::new(revision.get())
        .map_err(|_| AdminError::internal("已提交的配置版本不合法"))?;
    snapshot.publish_committed(revision).await;
    Ok(())
}

async fn required_credential(
    accounts: &dyn AccountStore,
    provider_kind: &ProviderKind,
    account_id: &ProviderAccountId,
    resource: &'static str,
) -> Result<CredentialDetails, AdminError> {
    accounts
        .credential_details(provider_kind, account_id)
        .await
        .map_err(|error| map_store_error(error, resource))?
        .ok_or_else(|| AdminError::not_found("服务商凭据不存在"))
}

async fn import_proxy_binding(
    proxies: &dyn crate::ports::proxy::ProxyStore,
    id: Option<&str>,
) -> Result<Option<crate::ports::proxy::ProxyImportReservation>, AdminError> {
    let Some(id) = id else { return Ok(None) };
    let reservation = proxies
        .reserve_import(id)
        .await
        .map_err(|error| map_store_error(error, "proxy"))?;
    Ok(Some(reservation))
}

async fn pending_authorization(
    accounts: &dyn AccountStore,
    proxies: &dyn crate::ports::proxy::ProxyStore,
    provider_kind: &ProviderKind,
    command: &StartAuthorization,
    resource: &'static str,
) -> Result<PendingAuthorizationMutation, AdminError> {
    let proxy;
    let mut proxy_id = None;
    let siwc = provider_kind.as_str() == "openai"
        && command.authentication_kind.as_deref() == Some("siwc");
    if command
        .authentication_kind
        .as_deref()
        .is_some_and(|kind| provider_kind.as_str() != "openai" || !matches!(kind, "oauth" | "siwc"))
        || (siwc && command.reauthorization.is_none()) != command.agent_name.is_some()
        || command.agent_name.as_ref().is_some_and(|name| {
            name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control)
        })
    {
        return Err(AdminError::invalid("授权方式或智能体名称无效"));
    }
    let mut credential_proxy_id = command.credential_proxy_id.clone();
    let target = match &command.reauthorization {
        Some(account_id) => {
            let account = required_credential(accounts, provider_kind, account_id, resource)
                .await?
                .credential;
            credential_proxy_id = account.credential_proxy_id.clone();
            proxy = account.effective_outbound_proxy().cloned();
            AuthorizationMutationTarget::Reauthorize {
                account_id: account_id.clone(),
            }
        }
        None => {
            use crate::model::proxies::AccountProxySelection;
            proxy = match &command.outbound_proxy {
                Some(AccountProxySelection::Url(value)) => Some(value.clone()),
                Some(AccountProxySelection::Saved(id)) => {
                    let record = proxies
                        .get(id)
                        .await
                        .map_err(|error| map_store_error(error, "proxy"))?;
                    if !record.enabled {
                        return Err(AdminError::invalid("代理已禁用，请启用后再选择"));
                    }
                    if !record.last_test.is_some_and(|test| test.success) {
                        return Err(AdminError::conflict("请先测试代理连接"));
                    }
                    proxy_id = Some(record.id);
                    Some(record.proxy)
                }
                Some(AccountProxySelection::Direct) | None => None,
            };
            AuthorizationMutationTarget::Create {
                name: command.name.clone(),
            }
        }
    };
    let credential_proxy = import_proxy_binding(proxies, credential_proxy_id.as_deref()).await?;
    Ok(PendingAuthorizationMutation::new(
        provider_kind.clone(),
        target,
        crate::model::provider_credentials::AuthorizationOwnerBinding::from_context(
            &command.context,
        ),
    )
    .with_outbound_proxy(proxy)
    .with_agent_name(command.agent_name.clone())
    .with_authentication_kind(command.authentication_kind.clone())
    .with_credential_proxy(credential_proxy.map(|reservation| reservation.binding.proxy))
    .with_credential_proxy_id(credential_proxy_id)
    .with_outbound_proxy_id(proxy_id))
}

fn validate_prepared_import(
    provider_kind: &ProviderKind,
    prepared: &PreparedCredentialImport,
    _resource: &'static str,
) -> Result<(), AdminError> {
    if prepared.provider_kind != *provider_kind
        || prepared
            .credentials
            .iter()
            .any(|credential| credential.provider_kind != *provider_kind)
    {
        return Err(AdminError::conflict("服务商返回的凭据与请求范围不符"));
    }
    Ok(())
}

fn validate_prepared_rotation(
    account: &crate::model::accounts::AccountRecord,
    prepared: &PreparedCredentialRotation,
    _resource: &'static str,
) -> Result<(), AdminError> {
    let facts = prepared.facts();
    if facts.account_id.as_str() != account.id.as_str()
        || facts.provider_kind != account.provider_kind
    {
        return Err(AdminError::conflict("凭据处理结果与当前凭据不符"));
    }
    Ok(())
}

async fn validate_authorization_commit(
    provider_kind: &ProviderKind,
    context: &MutationContext,
    prepared: PreparedAuthorizationCommit,
    resource: &'static str,
) -> Result<PreparedAuthorizationCommit, AdminError> {
    if prepared.pending.provider_kind() != provider_kind
        || !prepared.pending.owner_binding().matches_context(context)
    {
        let validation_error = AdminError::conflict("OAuth 授权绑定已失效，请重新发起授权");
        if let Err(error) = prepared.abort().await {
            tracing::warn!(
                resource,
                settlement_error = %error,
                "OAuth authorization claim release failed after preparation validation"
            );
            return Err(error);
        }
        return Err(validation_error);
    }
    let matches_target = match (prepared.pending.target(), &prepared.credential) {
        (
            AuthorizationMutationTarget::Create { .. },
            PreparedAuthorizationCredential::Create(credential),
        ) => credential.provider_kind == *provider_kind,
        (
            AuthorizationMutationTarget::Reauthorize { account_id },
            PreparedAuthorizationCredential::Reauthorize(credential),
        ) => {
            let facts = credential.facts();
            facts.provider_kind == *provider_kind && facts.account_id == *account_id
        }
        _ => false,
    };
    if !matches_target {
        let validation_error = AdminError::conflict("OAuth 凭据与待提交目标不一致");
        if let Err(error) = prepared.abort().await {
            tracing::warn!(
                resource,
                settlement_error = %error,
                "OAuth authorization claim release failed after preparation validation"
            );
            return Err(error);
        }
        return Err(validation_error);
    }
    Ok(prepared)
}

async fn commit_authorization(
    accounts: &dyn AccountStore,
    prepared: PreparedAuthorizationCommit,
    key: crate::model::provider_credentials::AuthorizationReceiptKey,
    settings: Option<crate::model::accounts::AccountImportSettings>,
    context: &MutationContext,
    resource: &'static str,
) -> Result<crate::model::provider_credentials::AuthorizationCommitResult, AdminError> {
    if settings.is_some()
        && matches!(
            &prepared.credential,
            PreparedAuthorizationCredential::Reauthorize(_)
        )
    {
        prepared.abort().await?;
        return Err(AdminError::invalid("重新授权不能修改账号设置"));
    }
    let crate::model::provider_credentials::AuthorizationCommitSettlement {
        command,
        credential_guard,
        authorization_guard,
    } = prepared.into_commit(settings, key);
    match accounts.commit_authorization(command, context).await {
        Ok(result) => {
            if let Some(guard) = credential_guard
                && result.change.is_some()
            {
                guard.finish();
            }
            if let Some(guard) = authorization_guard
                && let Err(error) = guard.commit().await
            {
                // 账号与回执已经原子提交，Redis 清理失败不能把确定的成功改写为失败
                tracing::warn!(resource, settlement_error = %error, "authorization committed but pending cleanup failed");
            }
            Ok(result)
        }
        Err(error) => {
            drop(credential_guard);
            if let Some(guard) = authorization_guard
                && let Err(settlement_error) = guard.abort().await
            {
                tracing::warn!(
                    resource,
                    store_error = %error,
                    settlement_error = %settlement_error,
                    "OAuth authorization claim release failed after Store commit failure"
                );
                return Err(settlement_error);
            }
            Err(map_store_error(error, resource))
        }
    }
}

async fn commit_credential_rotation(
    accounts: &dyn AccountStore,
    prepared: PreparedCredentialRotation,
    context: &MutationContext,
    resource: &'static str,
    relogin_operation_id: Option<String>,
) -> Result<CredentialMutationResult, AdminError> {
    let (facts, guard) = prepared.into_parts();
    match accounts
        .commit_credential_rotation(
            CredentialRotationCommit {
                prepared: facts,
                relogin_operation_id,
            },
            context,
        )
        .await
    {
        Ok(result) => {
            guard.finish();
            Ok(result)
        }
        Err(error) => {
            drop(guard);
            Err(map_store_error(error, resource))
        }
    }
}

async fn commit_credential_refresh(
    accounts: &dyn AccountStore,
    prepared: PreparedCredentialRotation,
    context: &MutationContext,
    resource: &'static str,
) -> Result<CredentialMutationResult, AdminError> {
    let (facts, guard) = prepared.into_parts();
    match accounts
        .commit_credential_refresh(
            CredentialRotationCommit {
                prepared: facts,
                relogin_operation_id: None,
            },
            context,
        )
        .await
    {
        Ok(result) => {
            guard.finish();
            Ok(result)
        }
        Err(error) => {
            drop(guard);
            Err(map_store_error(error, resource))
        }
    }
}

async fn delete_credentials(
    accounts: &dyn AccountStore,
    provider: &dyn ProviderAdmin,
    command: CredentialDeletion,
    resource: &'static str,
) -> Result<CredentialDeletionResult, AdminError> {
    for account_id in &command.account_ids {
        required_credential(accounts, provider.provider_kind(), account_id, resource).await?;
    }
    let account_ids = command.account_ids;
    let revision = accounts
        .delete_accounts(
            DeleteAccounts {
                delete_relogin: command.delete_relogin,
                account_ids: account_ids
                    .iter()
                    .map(|account_id| account_id.as_str().to_owned())
                    .collect(),
            },
            &command.context,
        )
        .await
        .map_err(|error| map_store_error(error, resource))?;
    for account_id in &account_ids {
        provider.account_unavailable(account_id).await;
    }
    provider
        .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
            &account_ids,
        ))
        .await;
    Ok(CredentialDeletionResult {
        config_revision: revision,
        account_ids,
    })
}
pub mod quality_ops;

pub(crate) mod error_protection;
