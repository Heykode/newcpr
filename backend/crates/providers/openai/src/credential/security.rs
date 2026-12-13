//! Codex 明文 credential JSON 的 schema 校验与日志脱敏边界。

use gateway_core::account::{PlaintextCredential, ProviderDeviceCodec, ProviderDeviceCodecError};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use thiserror::Error;

use super::types::{
    CodexAccountProfile, CodexCookie, CodexCredentialData, CodexCredentialPrincipal,
    CodexOAuthCredentialData, CodexOAuthSecret, RuntimeCodexCookie,
};

use gateway_admin::model::credential_file::CREDENTIAL_SCHEMA_VERSION;
const MAX_CREDENTIAL_BYTES: usize = 256 * 1024;
const MAX_COOKIES: usize = 128;

pub(super) struct OAuthRegistration {
    pub installation_id: String,
    pub client_id: Option<String>,
    pub scopes: Option<Vec<String>>,
    pub transport: super::ResponsesTransport,
}

impl OAuthRegistration {
    pub(super) fn new(installation_id: String) -> Self {
        Self {
            installation_id,
            client_id: None,
            scopes: None,
            transport: super::ResponsesTransport::oauth_default(),
        }
    }
}

/// 已解析且只在 Provider 内可见的认证材料。
pub struct CodexRuntimeCredential {
    pub transport: super::ResponsesTransport,
    pub authentication: CodexRuntimeAuthentication,
    pub principal: Option<CodexCredentialPrincipal>,
    pub installation_id: String,
    pub cookies: Vec<RuntimeCodexCookie>,
    pub client_id: Option<String>,
    pub scopes: Option<Vec<String>>,
}

impl std::fmt::Debug for CodexRuntimeCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CodexRuntimeCredential")
            .field("authentication", &self.authentication)
            .field("principal", &self.principal)
            .field("installation_id", &"<pseudonymous>")
            .field("cookies", &self.cookies)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish()
    }
}

pub enum CodexRuntimeAuthentication {
    OAuth(CodexOAuthSecret),
    Siwc(SecretString),
}

impl CodexRuntimeAuthentication {
    pub(super) fn access_token(&self) -> &SecretString {
        match self {
            Self::Siwc(token) => token,
            Self::OAuth(secret) => &secret.access_token,
        }
    }
    pub(crate) fn model_client_for_account(
        &self,
        client: &crate::transport::CodexBackendClient,
        account: &gateway_core::account::ProviderAccount,
    ) -> crate::transport::CodexClientResult<crate::transport::CodexBackendClient> {
        let client = client.for_account(account)?;
        Ok(match self {
            Self::Siwc(_) => client.with_siwc(),
            Self::OAuth(secret) => client.with_fedramp_routing(secret.has_fedramp_routing_claim()),
        })
    }

    pub fn authorization_header(&self) -> Result<SecretString, CodexCredentialDataError> {
        match self {
            Self::Siwc(token) => Ok(SecretString::from(format!(
                "Bearer {}",
                token.expose_secret()
            ))),
            Self::OAuth(secret) => Ok(SecretString::from(format!(
                "Bearer {}",
                secret.access_token.expose_secret()
            ))),
        }
    }

    #[must_use]
    pub const fn oauth(&self) -> Option<&CodexOAuthSecret> {
        match self {
            Self::OAuth(secret) => Some(secret),
            Self::Siwc(_) => None,
        }
    }
}

impl std::fmt::Debug for CodexRuntimeAuthentication {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OAuth(secret) => secret.fmt(formatter),
            Self::Siwc(_) => formatter.write_str("Siwc([REDACTED])"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CodexCredentialDataError {
    #[error("Codex credential JSON is invalid")]
    Invalid,
    #[error("Codex credential JSON exceeds its size limit")]
    TooLarge,
}

/// 不加密、不解密；只验证 Codex-owned JSON 并做运行时 secret 包装。
#[derive(Debug, Default, Clone, Copy)]
pub struct CodexCredentialCodec;

/// Adapter exposed to the generic Store without leaking the Codex credential
/// schema. Stable device and State-owner decisions cross this boundary.
#[derive(Debug, Default)]
pub struct CodexDeviceCodec;

impl ProviderDeviceCodec for CodexDeviceCodec {
    fn provider_kind(&self) -> &str {
        "openai"
    }

    fn installation_id(
        &self,
        credential: &PlaintextCredential,
    ) -> Result<String, ProviderDeviceCodecError> {
        CodexCredentialCodec::decode_complete(credential)
            .map(|data| data.installation_id().to_owned())
            .map_err(|_| ProviderDeviceCodecError::Invalid)
    }

    fn with_installation_id(
        &self,
        credential: &PlaintextCredential,
        installation_id: &str,
    ) -> Result<PlaintextCredential, ProviderDeviceCodecError> {
        let mut data = CodexCredentialCodec::decode_complete(credential)
            .map_err(|_| ProviderDeviceCodecError::Invalid)?;
        match &mut data {
            CodexCredentialData::Siwc(data) => data.installation_id = installation_id.to_owned(),
            CodexCredentialData::OAuth(data) => data.installation_id = installation_id.to_owned(),
        }
        CodexCredentialCodec::encode_complete(data).map_err(|_| ProviderDeviceCodecError::Invalid)
    }

    fn can_retain_turn_state(
        &self,
        existing: &PlaintextCredential,
        incoming: &PlaintextCredential,
    ) -> bool {
        let (
            Ok(CodexCredentialData::OAuth(mut existing)),
            Ok(CodexCredentialData::OAuth(mut incoming)),
        ) = (
            CodexCredentialCodec::decode_complete(existing),
            CodexCredentialCodec::decode_complete(incoming),
        )
        else {
            return false;
        };
        if existing.principal.as_ref().is_none_or(|principal| {
            principal.oauth_subject.trim().is_empty()
                || principal
                    .poid
                    .as_ref()
                    .is_some_and(|id| id.trim().is_empty())
        }) {
            return false;
        }
        // Only authentication and response Cookies may change. Keep principal,
        // installation, OAuth client and scope comparisons provider-owned.
        incoming.access_token.clone_from(&existing.access_token);
        incoming.refresh_token.clone_from(&existing.refresh_token);
        incoming.id_token.clone_from(&existing.id_token);
        existing.cookies.clear();
        incoming.cookies.clear();
        matches!(
            (
                CodexCredentialCodec::encode_complete(CodexCredentialData::OAuth(existing)),
                CodexCredentialCodec::encode_complete(CodexCredentialData::OAuth(incoming)),
            ),
            (Ok(existing), Ok(incoming)) if existing == incoming
        )
    }
}

impl CodexCredentialCodec {
    /// Response Cookie material is independent of State ownership. Auth, device,
    /// workspace and other non-cookie credential fields must match.
    pub(crate) fn same_turn_state_binding(
        existing: &PlaintextCredential,
        incoming: &PlaintextCredential,
    ) -> Result<bool, CodexCredentialDataError> {
        let mut existing = Self::decode_complete(existing)?;
        let mut incoming = Self::decode_complete(incoming)?;
        let (Some(previous), Some(next)) = (existing.cookies_mut(), incoming.cookies_mut()) else {
            return Ok(false);
        };
        previous.clear();
        next.clear();
        Ok(Self::encode_complete(existing)? == Self::encode_complete(incoming)?)
    }

    pub fn encode_new(
        secret: &CodexOAuthSecret,
        account: &CodexAccountProfile,
        cookies: Vec<CodexCookie>,
    ) -> Result<PlaintextCredential, CodexCredentialDataError> {
        Self::encode_oauth(
            secret,
            Some(CodexCredentialPrincipal {
                oauth_subject: account.oauth_subject.clone(),
                poid: account.poid.clone(),
            }),
            OAuthRegistration::new(uuid::Uuid::new_v4().to_string()),
            cookies,
        )
    }

    /// 为尚未解析资料的 OAuth 账号编码凭据。
    pub(super) fn encode_unresolved(
        secret: &CodexOAuthSecret,
        registration: OAuthRegistration,
        cookies: Vec<CodexCookie>,
    ) -> Result<PlaintextCredential, CodexCredentialDataError> {
        Self::encode_oauth(secret, None, registration, cookies)
    }

    fn encode_oauth(
        secret: &CodexOAuthSecret,
        principal: Option<CodexCredentialPrincipal>,
        registration: OAuthRegistration,
        cookies: Vec<CodexCookie>,
    ) -> Result<PlaintextCredential, CodexCredentialDataError> {
        Self::encode_complete(CodexCredentialData::OAuth(CodexOAuthCredentialData {
            transport: registration.transport,
            schema_version: CREDENTIAL_SCHEMA_VERSION,
            principal,
            installation_id: registration.installation_id,
            access_token: secret.access_token.expose_secret().to_owned(),
            refresh_token: secret
                .refresh_token
                .as_ref()
                .map(|value| value.expose_secret().to_owned()),
            id_token: secret
                .id_token
                .as_ref()
                .map(|value| value.expose_secret().to_owned()),
            client_id: registration.client_id,
            scopes: registration.scopes,
            cookies,
        }))
    }

    pub fn encode_complete(
        data: CodexCredentialData,
    ) -> Result<PlaintextCredential, CodexCredentialDataError> {
        validate(&data)?;
        let Value::Object(object) =
            serde_json::to_value(&data).map_err(|_| CodexCredentialDataError::Invalid)?
        else {
            return Err(CodexCredentialDataError::Invalid);
        };
        validate_size(&data, &object)?;
        Ok(PlaintextCredential::new(object))
    }

    pub fn decode(
        credential: &PlaintextCredential,
    ) -> Result<CodexRuntimeCredential, CodexCredentialDataError> {
        let data = Self::decode_complete(credential)?;
        let transport = match &data {
            CodexCredentialData::Siwc(data) => data.transport,
            CodexCredentialData::OAuth(data) => data.transport,
        };
        let (authentication, principal, installation_id, cookies, client_id, scopes) = match data {
            CodexCredentialData::Siwc(data) => (
                CodexRuntimeAuthentication::Siwc(SecretString::from(data.access_token)),
                None,
                data.installation_id,
                Vec::new(),
                Some(data.client_id),
                Some(data.scopes),
            ),
            CodexCredentialData::OAuth(data) => (
                CodexRuntimeAuthentication::OAuth(CodexOAuthSecret {
                    access_token: SecretString::from(data.access_token),
                    refresh_token: data.refresh_token.map(SecretString::from),
                    id_token: data.id_token.map(SecretString::from),
                }),
                data.principal,
                data.installation_id,
                data.cookies,
                data.client_id,
                data.scopes,
            ),
        };
        Ok(CodexRuntimeCredential {
            transport,
            authentication,
            principal,
            installation_id,
            cookies: cookies
                .into_iter()
                .map(|cookie| RuntimeCodexCookie {
                    name: cookie.name,
                    value: SecretString::from(cookie.value),
                    domain: cookie.domain,
                    path: cookie.path,
                    host_only: cookie.host_only,
                    secure: cookie.secure,
                    expires_at: cookie.expires_at,
                })
                .collect(),
            client_id,
            scopes,
        })
    }

    pub fn decode_complete(
        credential: &PlaintextCredential,
    ) -> Result<CodexCredentialData, CodexCredentialDataError> {
        let value = Value::Object(credential.expose_to_provider().clone());
        let data = serde_json::from_value::<CodexCredentialData>(value)
            .map_err(|_| CodexCredentialDataError::Invalid)?;
        validate_size(&data, credential.expose_to_provider())?;
        validate(&data)?;
        Ok(data)
    }

    pub fn preserve_installation_id(
        incoming: &PlaintextCredential,
        existing: &PlaintextCredential,
    ) -> Result<PlaintextCredential, CodexCredentialDataError> {
        let mut incoming = Self::decode_complete(incoming)?;
        let existing = Self::decode_complete(existing)?;
        match (&mut incoming, existing) {
            (CodexCredentialData::Siwc(incoming), CodexCredentialData::Siwc(existing))
                if incoming.client_id == existing.client_id
                    && incoming.subject == existing.subject =>
            {
                incoming.installation_id = existing.installation_id;
                incoming.transport = existing.transport;
            }
            (CodexCredentialData::Siwc(_), _) | (_, CodexCredentialData::Siwc(_)) => {
                return Err(CodexCredentialDataError::Invalid);
            }
            (CodexCredentialData::OAuth(incoming), CodexCredentialData::OAuth(existing)) => {
                incoming.installation_id = existing.installation_id;
                incoming.transport = existing.transport;
            }
        }
        Self::encode_complete(incoming)
    }
}

fn validate_size(
    data: &CodexCredentialData,
    object: &serde_json::Map<String, Value>,
) -> Result<(), CodexCredentialDataError> {
    // 紧凑 JSON 中每项权限多一对引号，SIWC 还需容纳新增的版本字段
    let overhead = match data {
        CodexCredentialData::OAuth(oauth) => 2 * oauth.scopes.as_ref().map_or(0, Vec::len),
        CodexCredentialData::Siwc(siwc) => 2 * siwc.scopes.len() + r#""schema_version":2,"#.len(),
    };
    let size = serde_json::to_vec(object)
        .map_err(|_| CodexCredentialDataError::Invalid)?
        .len();
    if size > MAX_CREDENTIAL_BYTES + overhead {
        return Err(CodexCredentialDataError::TooLarge);
    }
    Ok(())
}

fn validate(data: &CodexCredentialData) -> Result<(), CodexCredentialDataError> {
    let (installation_id, cookies) = match data {
        CodexCredentialData::Siwc(data) => {
            return (data.valid() && valid_installation_id(&data.installation_id))
                .then_some(())
                .ok_or(CodexCredentialDataError::Invalid);
        }
        CodexCredentialData::OAuth(data) => {
            if data.schema_version != CREDENTIAL_SCHEMA_VERSION
                || data.scopes.as_ref().is_some_and(|s| {
                    s.iter()
                        .any(|item| item.is_empty() || item.contains(char::is_whitespace))
                })
            {
                return Err(CodexCredentialDataError::Invalid);
            }
            (&data.installation_id, &data.cookies)
        }
    };
    if !valid_installation_id(installation_id)
        || cookies.len() > MAX_COOKIES
        || cookies.iter().any(|cookie| {
            cookie.name.is_empty()
                || cookie.name.len() > 256
                || cookie.value.is_empty()
                || cookie.value.len() > 16 * 1024
                || cookie.name.chars().any(char::is_control)
                || cookie.value.chars().any(char::is_control)
                || cookie.domain.chars().any(char::is_control)
                || cookie.path.chars().any(char::is_control)
        })
    {
        return Err(CodexCredentialDataError::Invalid);
    }
    Ok(())
}

pub(super) fn valid_installation_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value)
        .ok()
        .is_some_and(|uuid| uuid.get_version_num() == 4)
}
