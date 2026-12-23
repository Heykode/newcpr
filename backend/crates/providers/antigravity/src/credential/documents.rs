//! CPR 原生账号文件包含可续期凭据与已存观测，导入重新验证身份与权限

use super::{
    CredentialService, Material,
    oauth::{error, valid_token},
};
use chrono::{DateTime, Utc};
use gateway_admin::model::credential_file::{CREDENTIAL_SCHEMA_VERSION, FileAccount};
use gateway_admin::{
    model::provider_credentials::{
        PrepareCredentialImport, PrepareCredentialRotation, PreparedCredentialImport,
        PreparedCredentialRotation, ProviderDocument, ProviderExport,
        ProviderExportCredentialInput,
    },
    ports::provider::{ProviderAdminError, ProviderAdminErrorKind as Kind},
};
use gateway_core::account::{OpaqueProviderData, ProviderAccountId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::json;
use std::collections::HashSet;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AccountFile {
    provider: String,
    version: u32,
    accounts: Vec<AccountEntry>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountEntry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    label: String,
    refresh_token: String,
    // 以下为导出时的已有观测，导入仍以 Google 刷新及身份查询的结果为准
    #[serde(skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    access_token_expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CurrentFile {
    accounts: Vec<FileAccount<OAuthCredentials>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OAuthCredentials {
    schema_version: u32,
    refresh_token: String,
    // 历史观测只校验形态，刷新后重新取得身份、权限和有效期
    #[serde(rename = "registration")]
    _registration: Option<String>,
    #[serde(rename = "subject")]
    _subject: Option<String>,
    #[serde(rename = "accessToken")]
    _access_token: Option<String>,
    #[serde(rename = "accessTokenExpiresAt")]
    _expires: Option<DateTime<Utc>>,
    #[serde(rename = "nextRefreshAt")]
    _next: Option<DateTime<Utc>>,
    #[serde(rename = "scopes")]
    _scopes: Option<Vec<String>>,
}

impl CredentialService {
    pub(crate) async fn prepare_import(
        &self,
        input: PrepareCredentialImport,
    ) -> Result<PreparedCredentialImport, ProviderAdminError> {
        let oauth = self.oauth()?;
        let doc = Value::Object(input.document.into_provider_data().into_inner());
        let mut entries = Vec::new();
        if doc.get("provider").is_some() || doc.get("version").is_some() {
            let file: AccountFile =
                serde_json::from_value(doc).map_err(|_| error(Kind::Invalid))?;
            if file.provider != self.kind.as_str() || file.version != 1 {
                return Err(error(Kind::Invalid));
            }
            for entry in file.accounts {
                entries.push((
                    entry.label,
                    entry.refresh_token,
                    input.default_outbound_proxy.clone(),
                    None,
                ));
            }
        } else {
            let file: CurrentFile =
                serde_json::from_value(doc).map_err(|_| error(Kind::Invalid))?;
            for item in file.accounts {
                if item.authentication_kind != "oauth"
                    || item.credentials.schema_version != CREDENTIAL_SCHEMA_VERSION
                    || item.connection.is_some()
                {
                    return Err(error(Kind::Invalid));
                }
                let proxy = item
                    .outbound_proxy_url
                    .as_deref()
                    .map(gateway_core::account::OutboundProxy::parse)
                    .transpose()
                    .map_err(|_| error(Kind::Invalid))?
                    .or_else(|| input.default_outbound_proxy.clone());
                entries.push((
                    item.label,
                    item.credentials.refresh_token,
                    proxy,
                    item.model_access,
                ));
            }
        }
        let mut tokens = HashSet::new();
        if entries.is_empty()
            || entries.len() > 200
            || entries.iter().any(|(name, token, _, _)| {
                name.len() > 512
                    || name.chars().any(char::is_control)
                    || !valid_token(token)
                    || !tokens.insert(token.as_str())
            })
        {
            return Err(error(Kind::Invalid));
        }
        let mut credentials = Vec::with_capacity(entries.len());
        let mut subjects = HashSet::new();
        let profile = self.request_profile().await?;
        for (name, token, proxy, policy) in entries {
            let grant = oauth
                .verify_import(&token, proxy.as_ref(), &profile)
                .await?;
            if !subjects.insert(grant.material.subject.clone()) {
                return Err(
                    error(Kind::Conflict).with_public_message("导入文件包含重复的 Google 账号")
                );
            }
            let mut prepared = self.prepare_create(name, grant, proxy)?;
            prepared.model_access = policy;
            credentials.push(prepared);
        }
        Ok(PreparedCredentialImport {
            provider_kind: self.kind.clone(),
            credentials,
        })
    }

    pub(crate) async fn prepare_rotation(
        &self,
        input: PrepareCredentialRotation,
    ) -> Result<PreparedCredentialRotation, ProviderAdminError> {
        if input.account.provider_kind != self.kind || input.account.authentication_kind != "oauth"
        {
            return Err(error(Kind::Invalid));
        }
        let oauth = self.oauth()?;
        let account_id =
            ProviderAccountId::new(input.account.id).map_err(|_| error(Kind::Invalid))?;
        let current = self.current(&account_id).await?;
        if current.account.revision().get() != input.account.credential_revision.get() {
            return Err(error(Kind::Conflict));
        }
        let entry: AccountEntry = serde_json::from_value(Value::Object(
            input.provider_material.into_provider_data().into_inner(),
        ))
        .map_err(|_| error(Kind::Invalid))?;
        let guards = self.lock_rotation(&current.account).await?;
        let profile = self.request_profile().await?;
        let grant = oauth
            .verify_import(
                &entry.refresh_token,
                current.account.outbound_proxy(),
                &profile,
            )
            .await?;
        // 同一 subject 的更新保持本地名称；另一账号只能作为新账号导入
        self.rotation(&current.account, grant, guards)
    }

    pub(crate) fn export_credentials(
        &self,
        credentials: Vec<ProviderExportCredentialInput>,
    ) -> Result<ProviderExport, ProviderAdminError> {
        let oauth = self.oauth()?;
        let mut account_ids = Vec::with_capacity(credentials.len());
        let mut accounts = Vec::with_capacity(credentials.len());
        for input in credentials {
            if input.account.provider_kind != self.kind
                || input.account.authentication_kind != "oauth"
            {
                return Err(error(Kind::Invalid));
            }
            let material: Material = serde_json::from_value(Value::Object(
                input.provider_material.into_provider_data().into_inner(),
            ))
            .map_err(|_| error(Kind::Invalid))?;
            if material.registration != oauth.registration()
                || input.account.upstream_user_id.as_deref() != Some(material.subject.as_str())
                || !valid_token(&material.refresh_token)
            {
                return Err(error(Kind::Invalid));
            }
            let account = input.account;
            let credentials = json!({
                "schemaVersion": material.schema_version,
                "registration": material.registration,
                "subject": material.subject,
                "scopes": material.scopes,
                "accessToken": material.access_token,
                "refreshToken": material.refresh_token,
                "accessTokenExpiresAt": account.access_token_expires_at,
                "nextRefreshAt": account.next_refresh_at,
            });
            let connection: Option<Value> = None;
            account_ids.push(ProviderAccountId::new(account.id).map_err(|_| error(Kind::Invalid))?);
            accounts.push(FileAccount {
                authentication_kind: account.authentication_kind,
                label: account.name,
                email: account.email,
                user_id: account.upstream_user_id,
                account_id: account.upstream_account_id,
                plan_type: account.plan_type,
                credentials,
                connection,
                model_access: Some(account.model_access),
                outbound_proxy_url: account
                    .outbound_proxy
                    .map(|proxy| proxy.expose_url().to_owned()),
            });
        }
        let document = serde_json::Map::from_iter([("accounts".into(), json!(accounts))]);
        Ok(ProviderExport {
            provider_kind: self.kind.clone(),
            account_ids,
            document: ProviderDocument::new(OpaqueProviderData::new(document)),
        })
    }
}
