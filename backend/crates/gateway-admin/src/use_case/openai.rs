//! OpenAI 管理资源的中立 ProviderAdmin 委托。

use std::sync::Arc;

use async_trait::async_trait;
use gateway_core::{account::ProviderAccountId, runtime::SnapshotControl};

use crate::{
    model::{
        AdminError,
        provider_credentials::{
            AuthorizationStarted, CompleteAuthorization, CredentialDeletion,
            CredentialDeletionResult, CredentialDetails, CredentialImportCommit,
            CredentialImportResult, CredentialListQuery, CredentialMutationResult, CredentialPage,
            ImportCredentials, PrepareCredentialImport, PrepareCredentialRotation,
            ProviderQuotaRequest, RotateCredential, StartAuthorization,
        },
    },
    ports::{provider::ProviderAdmin, store::AccountStore},
};

use super::{
    commit_authorization, commit_credential_rotation, delete_credentials, map_provider_error,
    map_store_error, pending_authorization, publish_committed, required_credential,
    validate_authorization_commit, validate_prepared_import, validate_prepared_rotation,
};

/// OpenAI 固定管理路由消费的服务。
#[async_trait]
pub trait OpenAiService: Send + Sync {
    async fn list(&self, query: CredentialListQuery) -> Result<CredentialPage, AdminError>;
    async fn details(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<CredentialDetails, AdminError>;
    async fn import_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError>;
    async fn import_new_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError>;
    async fn import_new_workspace_document(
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
    async fn rotate(
        &self,
        command: RotateCredential,
    ) -> Result<CredentialMutationResult, AdminError>;
    async fn delete(
        &self,
        command: CredentialDeletion,
    ) -> Result<CredentialDeletionResult, AdminError>;
}

pub(crate) struct DefaultOpenAiService {
    provider: Arc<dyn ProviderAdmin>,
    accounts: Arc<dyn AccountStore>,
    proxies: Arc<dyn crate::ports::proxy::ProxyStore>,
    snapshot: Arc<dyn SnapshotControl>,
}

impl DefaultOpenAiService {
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

    async fn import(
        &self,
        command: ImportCredentials,
        require_new: bool,
        allow_same_principal_workspace: bool,
    ) -> Result<CredentialImportResult, AdminError> {
        let context = command.context;
        let business_id = command.outbound_proxy_id.as_deref();
        let maintenance_id = command
            .settings
            .as_ref()
            .and_then(|settings| settings.credential_proxy_id.as_ref())
            .and_then(|id| id.as_deref());
        let proxy_reservation = match business_id.or(maintenance_id) {
            Some(first) => Some(
                self.proxies
                    .reserve_import_pair(first, business_id.and(maintenance_id))
                    .await
                    .map_err(|err| map_store_error(err, "proxy"))?,
            ),
            None => None,
        };
        let outbound_proxy = business_id
            .and(proxy_reservation.as_ref())
            .map(|r| r.binding.clone());
        let credential_proxy = maintenance_id
            .map(|id| {
                proxy_reservation
                    .as_ref()
                    .and_then(|r| {
                        [&r.binding]
                            .into_iter()
                            .chain(r.additional.as_ref())
                            .find(|binding| binding.id == id)
                    })
                    .map(|binding| binding.proxy.clone())
                    .ok_or_else(|| AdminError::conflict("凭据维护代理与导入预留不一致"))
            })
            .transpose()?;
        let prepared = self
            .provider
            .prepare_import(PrepareCredentialImport {
                credential_outbound_proxy: credential_proxy,
                default_outbound_proxy: outbound_proxy
                    .as_ref()
                    .map(|binding| binding.proxy.clone()),
                document: command.document,
            })
            .await
            .map_err(|error| map_provider_error(error, "OpenAI credential import"))?;
        validate_prepared_import(
            self.provider.provider_kind(),
            &prepared,
            "OpenAI credential import",
        )?;
        let command = CredentialImportCommit {
            outbound_proxy,
            prepared,
            settings: command.settings,
        };
        let result = if allow_same_principal_workspace {
            self.accounts
                .commit_new_workspace_credential_import(command, &context)
                .await
        } else if require_new {
            self.accounts
                .commit_new_credential_import(command, &context)
                .await
        } else {
            self.accounts
                .commit_credential_import(command, &context)
                .await
        }
        .map_err(|error| map_store_error(error, "OpenAI credential import"))?;
        drop(proxy_reservation);
        self.provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange {
                ids: &result.credential_ids,
                created_ids: &result.created_ids,
            })
            .await;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        // 导入完成后立即做一次观察；失败不回滚已经提交的 credential。
        observe_changed_account_quotas(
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
}

#[async_trait]
impl OpenAiService for DefaultOpenAiService {
    async fn list(&self, query: CredentialListQuery) -> Result<CredentialPage, AdminError> {
        self.accounts
            .list_credentials(self.provider.provider_kind(), query)
            .await
            .map_err(|error| map_store_error(error, "OpenAI credential"))
    }

    async fn details(
        &self,
        account_id: &ProviderAccountId,
    ) -> Result<CredentialDetails, AdminError> {
        required_credential(
            self.accounts.as_ref(),
            self.provider.provider_kind(),
            account_id,
            "OpenAI credential",
        )
        .await
    }

    async fn import_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError> {
        self.import(command, false, false).await
    }

    async fn import_new_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError> {
        self.import(command, true, false).await
    }

    async fn import_new_workspace_document(
        &self,
        command: ImportCredentials,
    ) -> Result<CredentialImportResult, AdminError> {
        self.import(command, true, true).await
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
            "OpenAI credential",
        )
        .await?;
        self.provider
            .start_authorization(pending)
            .await
            .map_err(|error| map_provider_error(error, "OpenAI authorization"))
    }

    async fn complete_authorization(
        &self,
        command: CompleteAuthorization,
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
        let settings = command.settings.clone();
        let prepared = self
            .provider
            .complete_authorization(command)
            .await
            .map_err(|error| map_provider_error(error, "OpenAI authorization"))?;
        let prepared = validate_authorization_commit(
            self.provider.provider_kind(),
            &context,
            prepared,
            "OpenAI authorization",
        )
        .await?;
        let outcome = commit_authorization(
            self.accounts.as_ref(),
            prepared,
            key,
            settings,
            &context,
            "OpenAI authorization",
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

    async fn rotate(
        &self,
        command: RotateCredential,
    ) -> Result<CredentialMutationResult, AdminError> {
        let context = command.mutation.context;
        let account_id = command.mutation.account_id;
        let details = required_credential(
            self.accounts.as_ref(),
            self.provider.provider_kind(),
            &account_id,
            "OpenAI credential rotation",
        )
        .await?;
        let account = details.credential;
        let prepared = self
            .provider
            .prepare_rotation(PrepareCredentialRotation {
                account: account.clone(),
                provider_material: command.provider_material,
            })
            .await
            .map_err(|error| map_provider_error(error, "OpenAI credential rotation"))?;
        validate_prepared_rotation(&account, &prepared, "OpenAI credential rotation")?;
        let result = commit_credential_rotation(
            self.accounts.as_ref(),
            prepared,
            &context,
            "OpenAI credential rotation",
            None,
        )
        .await?;
        self.provider
            .account_facts_changed(crate::ports::provider::AccountFactsChange::updated(
                std::slice::from_ref(&result.account_id),
            ))
            .await;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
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
            "OpenAI credential",
        )
        .await?;
        publish_committed(self.snapshot.as_ref(), result.config_revision).await?;
        Ok(result)
    }
}

pub(super) fn observe_account_quotas(
    provider: &Arc<dyn ProviderAdmin>,
    accounts: &Arc<dyn AccountStore>,
    account_ids: &[ProviderAccountId],
    request_id: &str,
) {
    observe_changed_account_quotas(
        provider,
        accounts,
        crate::ports::provider::AccountFactsChange::updated(account_ids),
        request_id,
    );
}

pub(super) fn observe_changed_account_quotas(
    provider: &Arc<dyn ProviderAdmin>,
    accounts: &Arc<dyn AccountStore>,
    change: crate::ports::provider::AccountFactsChange<'_>,
    request_id: &str,
) {
    let provider = Arc::clone(provider);
    let accounts = Arc::clone(accounts);
    let account_ids = change.ids.to_vec();
    let created_ids = change.created_ids.clone();
    let request_id = request_id.to_owned();
    tokio::spawn(async move {
        let targets = provider
            .quota_observation_targets(crate::ports::provider::AccountFactsChange {
                ids: &account_ids,
                created_ids: &created_ids,
            })
            .await;
        if targets.is_empty() {
            return;
        }
        // Native observation needs only Provider/authentication facts, not credential
        // plaintext or the expensive account-list projection. Reuse the batch scope read.
        let scopes = match accounts.credential_export_scopes(&targets).await {
            Ok(scopes) => scopes,
            Err(error) => {
                tracing::warn!(request_id, error = %error, "quota observation account lookup failed");
                return;
            }
        };
        let mut seen = std::collections::BTreeSet::new();
        for account_id in targets {
            if !seen.insert(account_id.clone()) {
                continue;
            }
            let Some(scope) = scopes.get(account_id.as_str()) else {
                continue;
            };
            if &scope.provider_kind != provider.provider_kind()
                || !provider
                    .account_capabilities(&account_id, &scope.authentication_kind)
                    .quota_refresh
            {
                continue;
            }
            if let Err(error) = provider
                .quota(ProviderQuotaRequest {
                    account_id: account_id.clone(),
                    refresh: true,
                    rolling_usage: None,
                })
                .await
            {
                tracing::warn!(
                    request_id,
                    account_id = %account_id.as_str(),
                    quota_error = ?error.kind(),
                    "account quota observation failed"
                );
            }
        }
    });
}
