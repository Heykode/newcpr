//! 原生账号管理资源的中立 ProviderAdmin 委托。

use std::sync::Arc;

use async_trait::async_trait;
use gateway_core::runtime::SnapshotControl;

use crate::{
    model::{
        AdminError,
        provider_credentials::{
            AuthorizationStarted, CompleteAuthorization, CredentialDeletion,
            CredentialDeletionResult, CredentialImportCommit, CredentialImportResult,
            CredentialListQuery, CredentialMutationResult, CredentialPage, ImportCredentials,
            PrepareCredentialImport, StartAuthorization,
        },
    },
    ports::{provider::ProviderAdmin, store::AccountStore},
};

use super::{
    commit_authorization, delete_credentials, map_provider_error, map_store_error,
    pending_authorization, publish_committed, validate_authorization_commit,
    validate_prepared_import,
};

/// 原生账号管理路由消费的服务。
#[async_trait]
pub trait NativeCredentialService: Send + Sync {
    async fn list(&self, query: CredentialListQuery) -> Result<CredentialPage, AdminError>;
    async fn import_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError>;
    async fn start_authorization(
        &self,
        command: StartAuthorization,
    ) -> Result<AuthorizationStarted, AdminError>;
    async fn complete_authorization(
        &self,
        command: CompleteAuthorization,
    ) -> Result<CredentialMutationResult, AdminError>;
    async fn delete(
        &self,
        command: CredentialDeletion,
    ) -> Result<CredentialDeletionResult, AdminError>;
}

pub(crate) struct DefaultNativeCredentialService {
    provider: Arc<dyn ProviderAdmin>,
    accounts: Arc<dyn AccountStore>,
    proxies: Arc<dyn crate::ports::proxy::ProxyStore>,
    snapshot: Arc<dyn SnapshotControl>,
}

impl DefaultNativeCredentialService {
    #[must_use]
    pub(crate) fn new(
        provider: Arc<dyn ProviderAdmin>,
        accounts: Arc<dyn AccountStore>,
        proxies: Arc<dyn crate::ports::proxy::ProxyStore>,
        snapshot: Arc<dyn SnapshotControl>,
    ) -> Self {
        Self {
            provider,
            accounts,
            proxies,
            snapshot,
        }
    }
}

#[async_trait]
impl NativeCredentialService for DefaultNativeCredentialService {
    async fn list(&self, query: CredentialListQuery) -> Result<CredentialPage, AdminError> {
        self.accounts
            .list_credentials(self.provider.provider_kind(), query)
            .await
            .map_err(|error| map_store_error(error, "native credential"))
    }

    async fn import_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError> {
        let context = command.context;
        let proxy_reservation = super::import_proxy_binding(
            self.proxies.as_ref(),
            command.outbound_proxy_id.as_deref(),
        )
        .await?;
        let outbound_proxy = proxy_reservation
            .as_ref()
            .map(|reservation| reservation.binding.clone());
        let prepared = self
            .provider
            .prepare_import(PrepareCredentialImport {
                credential_outbound_proxy: None,
                default_outbound_proxy: outbound_proxy
                    .as_ref()
                    .map(|binding| binding.proxy.clone()),
                document: command.document,
            })
            .await
            .map_err(|error| map_provider_error(error, "native credential import"))?;
        validate_prepared_import(
            self.provider.provider_kind(),
            &prepared,
            "native credential import",
        )?;
        let result = self
            .accounts
            .commit_credential_import(
                CredentialImportCommit {
                    outbound_proxy,
                    prepared,
                    settings: command.settings,
                },
                &context,
            )
            .await
            .map_err(|error| map_store_error(error, "native credential import"))?;
        drop(proxy_reservation);
        self.provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange {
                ids: &result.credential_ids,
                created_ids: &result.created_ids,
            })
            .await;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        super::openai::observe_changed_account_quotas(
            &self.provider,
            &self.accounts,
            crate::ports::provider::AccountFactsChange {
                ids: &result.credential_ids,
                created_ids: &result.created_ids,
            },
            &context.request_id,
        );
        Ok(result)
    }

    async fn start_authorization(
        &self,
        command: StartAuthorization,
    ) -> Result<AuthorizationStarted, AdminError> {
        let pending = pending_authorization(
            self.accounts.as_ref(),
            self.proxies.as_ref(),
            self.provider.provider_kind(),
            &command,
            "native credential",
        )
        .await?;
        self.provider
            .start_authorization(pending)
            .await
            .map_err(|error| map_provider_error(error, "native authorization"))
    }

    async fn complete_authorization(
        &self,
        mut command: CompleteAuthorization,
    ) -> Result<CredentialMutationResult, AdminError> {
        let context = command.context.clone();
        let key = crate::model::provider_credentials::AuthorizationReceiptKey::new(
            self.provider.provider_kind().clone(),
            &command.flow_id,
            &context,
        )?;
        if let Some(result) = self
            .accounts
            .authorization_receipt(&key)
            .await
            .map_err(|error| map_store_error(error, "authorization receipt"))?
        {
            publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
            return Ok(result);
        }
        let settings = command.settings.take();
        let prepared = self
            .provider
            .complete_authorization(command)
            .await
            .map_err(|error| map_provider_error(error, "native authorization"))?;
        let prepared = validate_authorization_commit(
            self.provider.provider_kind(),
            &context,
            prepared,
            "native authorization",
        )
        .await?;
        let outcome = commit_authorization(
            self.accounts.as_ref(),
            prepared,
            key,
            settings,
            &context,
            "native authorization",
        )
        .await?;
        let result = outcome.result;
        let ids = std::slice::from_ref(&result.account_id);
        let created_ids = if outcome.change
            == Some(crate::model::provider_credentials::CredentialChange::Created)
        {
            ids.iter().cloned().collect()
        } else {
            Default::default()
        };
        let change = crate::ports::provider::AccountFactsChange {
            ids,
            created_ids: &created_ids,
        };
        if outcome.change.is_some() {
            self.provider.account_facts_changed(change).await;
        }
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        if outcome.change.is_some() {
            super::openai::observe_changed_account_quotas(
                &self.provider,
                &self.accounts,
                change,
                &context.request_id,
            );
        }
        Ok(result)
    }

    async fn delete(
        &self,
        command: CredentialDeletion,
    ) -> Result<CredentialDeletionResult, AdminError> {
        let result = delete_credentials(
            self.accounts.as_ref(),
            self.provider.as_ref(),
            command,
            "native credential",
        )
        .await?;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        Ok(result)
    }
}
