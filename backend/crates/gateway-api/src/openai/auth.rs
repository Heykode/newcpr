//! OpenAI 客户端协议的 Bearer API key 认证。

use axum::{
    http::{HeaderMap, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use gateway_core::engine::execution::AuthenticatedClient;
use gateway_core::error::{GatewayError, GatewayErrorKind};
use gateway_core::policy::{CodexClientKind, CodexClientVersion};
use gateway_core::routing::{ProviderKind, RuntimeSnapshot};

use super::{
    error::{
        client_version_rejection_error, gateway_error_response, missing_client_api_key_response,
        runtime_unavailable_response,
    },
    service::OpenAiService,
};

/// Client API key 鉴权失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientApiKeyAuthError {
    /// 缺失 Authorization 头。
    MissingAuthorization,
    /// Authorization 头不是合法的 Bearer token。
    MalformedAuthorization,
    /// Bearer token 不是 client API key 格式。
    InvalidKeyFormat,
    /// Key 不存在、已禁用或 wire 格式无效。
    InvalidKey,
    /// RuntimeSnapshot 一致性保护暂停接收新请求。
    RuntimeUnavailable,
}

/// Client API Key 或最低版本准入失败。
#[derive(Debug, Clone)]
pub enum ClientAccessError {
    Authentication(ClientApiKeyAuthError),
    Rejected(GatewayError),
}

impl From<ClientApiKeyAuthError> for ClientAccessError {
    fn from(error: ClientApiKeyAuthError) -> Self {
        Self::Authentication(error)
    }
}

/// 从有界请求头中识别出的客户端及其可选合法版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifiedCodexClient {
    kind: CodexClientKind,
    version: Option<CodexClientVersion>,
}

impl IdentifiedCodexClient {
    #[must_use]
    pub const fn kind(&self) -> CodexClientKind {
        self.kind
    }

    #[must_use]
    pub const fn version(&self) -> Option<&CodexClientVersion> {
        self.version.as_ref()
    }
}

impl ClientApiKeyAuthError {
    /// 返回可用于日志和指标的稳定失败原因。
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::MissingAuthorization => "missing_authorization",
            Self::MalformedAuthorization => "malformed_authorization",
            Self::InvalidKeyFormat => "invalid_key_format",
            Self::InvalidKey => "invalid_key",
            Self::RuntimeUnavailable => "runtime_unavailable",
        }
    }
}

/// 从请求头提取 Bearer Client API key。
///
/// # Errors
///
/// Header 缺失、Bearer 语法错误或不是网关 Client Key 前缀时返回稳定错误。
pub fn bearer_client_api_key(headers: &HeaderMap) -> Result<&str, ClientApiKeyAuthError> {
    let raw = headers
        .get(AUTHORIZATION)
        .ok_or(ClientApiKeyAuthError::MissingAuthorization)?
        .to_str()
        .map_err(|_| ClientApiKeyAuthError::MalformedAuthorization)?;
    let token = raw
        .strip_prefix("Bearer ")
        .ok_or(ClientApiKeyAuthError::MalformedAuthorization)?
        .trim();
    if token.is_empty() {
        return Err(ClientApiKeyAuthError::MalformedAuthorization);
    }
    if !token.starts_with("sk_") {
        return Err(ClientApiKeyAuthError::InvalidKeyFormat);
    }
    Ok(token)
}

pub(crate) fn authenticate_client(
    service: &OpenAiService,
    headers: &HeaderMap,
) -> Result<AuthenticatedClient, ClientAccessError> {
    authenticate_model_client(service, headers, false)
}

fn authenticate_model_client(
    service: &OpenAiService,
    headers: &HeaderMap,
    genai: bool,
) -> Result<AuthenticatedClient, ClientAccessError> {
    let client = service.authenticate(bearer_client_api_key(headers)?)?;
    let provider = provider_kind().map_err(ClientAccessError::Rejected)?;
    let identified = identify_codex_client(headers);
    let client = client.with_provider_access(move |snapshot| {
        openai_client_rejection(snapshot, identified.as_ref())
            .map(|error| (provider.clone(), error))
    });
    // GenAI 只按原生协议能力选路，不能仅因 Key 绑定了 OpenAI 就在入口拦截
    if !genai && let Some(error) = client.sole_provider_rejection() {
        return Err(ClientAccessError::Rejected(error.clone()));
    }
    Ok(client)
}

pub(super) fn provider_kind() -> Result<ProviderKind, GatewayError> {
    ProviderKind::new("openai").map_err(|_| {
        GatewayError::new(
            GatewayErrorKind::Internal,
            "OpenAI provider identifier is invalid.",
        )
    })
}

pub(crate) fn authenticate_openai_client(
    service: &OpenAiService,
    headers: &HeaderMap,
) -> Result<AuthenticatedClient, ClientAccessError> {
    let client = service.authenticate(bearer_client_api_key(headers)?)?;
    if let Some(error) =
        openai_client_rejection(client.snapshot(), identify_codex_client(headers).as_ref())
    {
        return Err(ClientAccessError::Rejected(error));
    }
    Ok(client)
}

fn openai_client_rejection(
    snapshot: &RuntimeSnapshot,
    identified: Option<&IdentifiedCodexClient>,
) -> Option<GatewayError> {
    let versions = snapshot.min_codex_client_versions();
    let required = snapshot.require_codex_client();
    if !required && versions.desktop().is_none() && versions.cli().is_none() {
        return None;
    }
    match identified {
        Some(identified) => versions
            .enforce(identified.kind(), identified.version())
            .err()
            .map(client_version_rejection_error),
        None if required => Some(
            GatewayError::new(
                GatewayErrorKind::PolicyDenied,
                "OpenAI requests require a recognized Codex client.",
            )
            .with_client_access_error("permission_error", "codex_client_required"),
        ),
        None => None,
    }
}

/// Messages accepts x-api-key only when Authorization is absent, as upstream does.
pub(crate) fn authenticate_messages_client(
    service: &OpenAiService,
    headers: &HeaderMap,
) -> Result<AuthenticatedClient, ClientAccessError> {
    authenticate_with_key_header(
        service,
        headers,
        gateway_protocol::anthropic::API_KEY_HEADER,
    )
}

pub(crate) fn authenticate_genai_client(
    service: &OpenAiService,
    headers: &HeaderMap,
) -> Result<AuthenticatedClient, ClientAccessError> {
    authenticate_with_key_header(service, headers, gateway_protocol::genai::API_KEY_HEADER)
}

fn authenticate_with_key_header(
    service: &OpenAiService,
    headers: &HeaderMap,
    header_name: &'static str,
) -> Result<AuthenticatedClient, ClientAccessError> {
    let genai = header_name == gateway_protocol::genai::API_KEY_HEADER;
    if headers.contains_key(AUTHORIZATION) {
        return authenticate_model_client(service, headers, genai);
    }
    let key = headers
        .get(header_name)
        .ok_or(ClientApiKeyAuthError::MissingAuthorization)?
        .to_str()
        .map_err(|_| ClientApiKeyAuthError::MalformedAuthorization)?;
    let mut headers = headers.clone();
    headers.insert(
        AUTHORIZATION,
        format!("Bearer {key}")
            .parse()
            .map_err(|_| ClientApiKeyAuthError::MalformedAuthorization)?,
    );
    authenticate_model_client(service, &headers, genai)
}

pub(crate) fn client_access_error_response(error: ClientAccessError) -> Response {
    match error {
        ClientAccessError::Authentication(error) => {
            log_client_api_key_auth_failure(error);
            let mut response = if error == ClientApiKeyAuthError::RuntimeUnavailable {
                runtime_unavailable_response().into_response()
            } else {
                missing_client_api_key_response().into_response()
            };
            response
                .extensions_mut()
                .insert(crate::diagnostics::AccessRejection(error.reason()));
            response
        }
        ClientAccessError::Rejected(error) => gateway_error_response(&error),
    }
}

/// 识别 Desktop、CLI/Core 和手机远控，仅未知客户端返回 `None`
#[must_use]
pub fn identify_codex_client(headers: &HeaderMap) -> Option<IdentifiedCodexClient> {
    const MAXIMUM_HEADER_LENGTH: usize = 4096;
    // 官方 CLI、IDE、SDK 与 App Server 的 UA 产品版本均来自所运行的 Codex Core
    const CORE_CLIENT_PRODUCTS: &[&str] = &[
        "codex_cli_rs",
        "codex-cli",
        "codex-tui",
        "codex_exec",
        "codex_vscode",
        "codex_sdk_ts",
        "codex_python_sdk",
        "codex-app-server",
        "codex-app-server-sdk",
        "codex_mcp_server",
    ];

    let ascii_header = |name: &'static str| headers.get(name).and_then(|value| value.to_str().ok());
    let raw_user_agent = ascii_header("user-agent");
    // 截断时舍弃不完整的产品名或版本，避免把前缀当成完整标识
    let user_agent = raw_user_agent.map(|ua| {
        let Some((prefix, tail)) = ua.split_at_checked(MAXIMUM_HEADER_LENGTH) else {
            return ua;
        };
        if tail.is_empty() || tail.starts_with(product_separator) || tail.starts_with('/') {
            prefix
        } else {
            prefix.trim_end_matches(|ch| ch != '/' && !product_separator(ch))
        }
    });
    let mut desktop_products = user_agent
        .into_iter()
        .flat_map(desktop_product_suffixes)
        .peekable();
    if ascii_header("originator").is_some_and(|value| value.eq_ignore_ascii_case("Codex Desktop"))
        || desktop_products.peek().is_some()
    {
        let version_header = headers.get("version");
        // 空候选也代表已提供应用版本，不能被手机远控的缺失版本规则放行
        let user_agent_version = desktop_products
            .find_map(|suffix| suffix.strip_prefix(';'))
            .and_then(|value| value.trim_start().split([')', ' ', ';', ',']).next());
        if user_agent_version.is_none()
            && let Some(ua) = raw_user_agent.filter(|ua| ua.len() <= MAXIMUM_HEADER_LENGTH)
            && let Some(client) = user_agent_client_name(ua)
        {
            // 共享 App Server 可保留 Desktop 进程名，TUI 请求的 version 头也可能重复 Core 版本
            if client.eq_ignore_ascii_case("codex-tui")
                && let Some(core) = desktop_core_version(ua)
                && version_header.is_none_or(|value| value.as_bytes() == core.as_bytes())
            {
                return Some(IdentifiedCodexClient {
                    kind: CodexClientKind::Cli,
                    version: CodexClientVersion::parse(core).ok(),
                });
            }
            if version_header.is_none() && is_chatgpt_remote_client(client) {
                return Some(IdentifiedCodexClient {
                    kind: CodexClientKind::ChatGptRemote,
                    version: None,
                });
            }
        }
        // 内置 Provider 的 version 可能重复 UA 前缀中的 Core 版本
        let header_version = version_header.and_then(|value| value.to_str().ok());
        let version = if let (Some(value), Some(app)) = (header_version, user_agent_version)
            && user_agent.and_then(desktop_core_version) == Some(value)
            && CodexClientVersion::parse(value).is_ok()
        {
            Some(app)
        } else {
            header_version.or(user_agent_version)
        };
        return Some(IdentifiedCodexClient {
            kind: CodexClientKind::Desktop,
            version: version.and_then(|value| CodexClientVersion::parse(value).ok()),
        });
    }

    let user_agent = user_agent?;
    for product in user_agent.split(product_separator) {
        let (name, version) = product
            .split_once('/')
            .map_or((product, None), |(name, version)| (name, Some(version)));
        if CORE_CLIENT_PRODUCTS
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
        {
            return Some(IdentifiedCodexClient {
                kind: CodexClientKind::Cli,
                version: version.and_then(|value| CodexClientVersion::parse(value).ok()),
            });
        }
    }
    None
}

fn product_separator(character: char) -> bool {
    character.is_ascii_whitespace() || matches!(character, '(' | ')' | ';' | ',' | '[' | ']')
}

// Desktop 产品名本身含空格，先匹配完整名称再区分 Core 前缀和应用版本后缀
fn desktop_product_suffixes(user_agent: &str) -> impl Iterator<Item = &str> {
    const NAME: &str = "Codex Desktop";
    user_agent
        .as_bytes()
        .windows(NAME.len())
        .enumerate()
        .filter_map(|(start, name)| {
            if !name.eq_ignore_ascii_case(NAME.as_bytes())
                || (start != 0 && !user_agent[..start].ends_with(product_separator))
            {
                return None;
            }
            let suffix = &user_agent[start + NAME.len()..];
            (suffix.is_empty() || suffix.starts_with('/') || suffix.starts_with(product_separator))
                .then_some(suffix)
        })
}

fn desktop_core_version(user_agent: &str) -> Option<&str> {
    let (product, rest) = user_agent.split_once('/')?;
    let (version, _) = rest.split_once(' ')?;
    product
        .eq_ignore_ascii_case("Codex Desktop")
        .then_some(version)
}

fn user_agent_client_name(user_agent: &str) -> Option<&str> {
    let (_, suffix) = user_agent.strip_suffix(')')?.rsplit_once(" (")?;
    let (name, version) = suffix.split_once("; ")?;
    let valid_token = |value: &str| {
        !value.is_empty()
            && !value.contains(['(', ')', ';'])
            && !value.bytes().any(|byte| byte.is_ascii_whitespace())
    };
    (valid_token(name) && valid_token(version)).then_some(name)
}

fn is_chatgpt_remote_client(name: &str) -> bool {
    name.strip_prefix("codex_chatgpt_")
        .and_then(|value| value.strip_suffix("_remote"))
        .is_some_and(|platform| !platform.is_empty())
}

fn log_client_api_key_auth_failure(error: ClientApiKeyAuthError) {
    match error {
        ClientApiKeyAuthError::RuntimeUnavailable => {
            tracing::warn!(
                auth_failure = error.reason(),
                "Client API key authorization failed"
            );
        }
        _ => {
            tracing::info!(
                auth_failure = error.reason(),
                "Client API key authorization failed"
            );
        }
    }
}
