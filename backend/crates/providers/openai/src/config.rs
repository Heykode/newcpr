//! OpenAI Provider 启动配置与 Codex Desktop 请求画像校验。

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use url::{Host, Url};

use crate::credential::CodexQuotaRefreshPolicy;
use crate::transport::profile::{CodexRequestLocation, CodexWireProfile, CodexWireProfileState};
use crate::transport::session::{CodexSessionIdentity, CodexSessionIdentityError};
use crate::transport::websocket::{
    CodexWebSocketPoolConfig, DEFAULT_FAST_PATH_BUDGET_MS, WEBSOCKET_CONNECT_TIMEOUT,
};
use crate::{
    OFFICIAL_CODEX_BASE_URL,
    credential::token_client::{
        OFFICIAL_CODEX_OAUTH_CLIENT_ID, OFFICIAL_CODEX_TOKEN_ENDPOINT, TokenClientConfig,
    },
};

/// 本服务的流式请求默认重试次数。
pub const DEFAULT_STREAM_MAX_RETRIES: u64 = 5;
/// 防止错误配置产生无界隐藏重放；与官方 Codex 的硬上限一致。
pub const MAX_STREAM_MAX_RETRIES: u64 = 100;

const fn default_stream_max_retries() -> u64 {
    DEFAULT_STREAM_MAX_RETRIES
}

/// OpenAI Provider 唯一启动配置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenAiConfig {
    // Accept only this known retired key while keeping all other settings strict.
    #[serde(
        default,
        rename = "excel_image_relay_public_url",
        deserialize_with = "discard_retired_setting"
    )]
    legacy_image_relay: (),
    #[serde(default)]
    pub api: CodexApiConfig,
    #[serde(default)]
    pub ws_pool: CodexWebSocketPoolSettings,
    #[serde(default)]
    pub quota: CodexQuotaSettings,
    #[serde(default)]
    pub auth: CodexAuthSettings,
    #[serde(default = "default_stream_max_retries")]
    pub stream_max_retries: u64,
    pub wire_profile: CodexWireProfileConfig,
    #[serde(skip)]
    identity_secret_path: PathBuf,
    #[serde(skip)]
    pub(crate) timezone: gateway_core::time::DeploymentTimeZone,
}

impl OpenAiConfig {
    /// 校验 Provider-owned 字段，并从统一运行数据目录定位会话身份密钥。
    pub fn resolve_and_validate(
        &mut self,
        runtime_data_dir: &Path,
    ) -> Result<(), OpenAiConfigError> {
        self.api.validate()?;
        self.ws_pool.validate()?;
        self.quota.validate()?;
        self.auth.validate()?;
        self.wire_profile.validate()?;
        self.identity_secret_path = runtime_data_dir.join("identity_hmac_secret");
        Ok(())
    }

    #[must_use]
    pub fn wire_profile_state(&self) -> CodexWireProfileState {
        CodexWireProfileState::new(self.wire_profile.clone().into())
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.api.base_url
    }

    #[must_use]
    pub fn websocket_pool_config(&self) -> CodexWebSocketPoolConfig {
        self.ws_pool.pool_config()
    }

    #[must_use]
    pub fn quota_refresh_policy(&self) -> CodexQuotaRefreshPolicy {
        self.quota.refresh_policy()
    }

    #[must_use]
    pub fn token_client_config(&self) -> TokenClientConfig {
        TokenClientConfig {
            client_id: self.auth.oauth_client_id.clone(),
            token_endpoint: self.auth.oauth_token_endpoint.clone(),
        }
    }

    #[must_use]
    pub fn oauth_client_id(&self) -> &str {
        &self.auth.oauth_client_id
    }

    #[must_use]
    pub const fn oauth_refresh_enabled(&self) -> bool {
        self.auth.refresh_enabled
    }

    /// 返回经官方同款硬上限约束后的上游流重试预算。
    #[must_use]
    pub fn stream_max_retries(&self) -> u32 {
        u32::try_from(self.stream_max_retries.min(MAX_STREAM_MAX_RETRIES))
            .unwrap_or(MAX_STREAM_MAX_RETRIES as u32)
    }

    #[must_use]
    pub fn with_timezone(mut self, timezone: gateway_core::time::DeploymentTimeZone) -> Self {
        self.timezone = timezone;
        self
    }

    pub(crate) fn session_identity(
        &self,
    ) -> Result<CodexSessionIdentity, CodexSessionIdentityError> {
        CodexSessionIdentity::load_or_create(&self.identity_secret_path)
    }
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            legacy_image_relay: (),
            api: CodexApiConfig::default(),
            ws_pool: CodexWebSocketPoolSettings::default(),
            quota: CodexQuotaSettings::default(),
            auth: CodexAuthSettings::default(),
            stream_max_retries: DEFAULT_STREAM_MAX_RETRIES,
            wire_profile: CodexWireProfileConfig::default(),
            identity_secret_path: PathBuf::new(),
            timezone: gateway_core::time::DeploymentTimeZone::default(),
        }
    }
}

/// Codex 上游 API 的 Provider-owned 地址配置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CodexApiConfig {
    pub base_url: String,
}

impl Default for CodexApiConfig {
    fn default() -> Self {
        Self {
            base_url: OFFICIAL_CODEX_BASE_URL.to_owned(),
        }
    }
}

impl CodexApiConfig {
    fn validate(&self) -> Result<(), OpenAiConfigError> {
        let url = Url::parse(&self.base_url)
            .map_err(|_| OpenAiConfigError::InvalidField("openai.api.base_url"))?;
        // 上游地址只接受 https；明文 http 仅放行本机回环（本地联调），
        // 避免把上游指向内网明文服务。凭据/查询串会污染端点拼接，一并拒绝。
        let is_loopback_host = match url.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(address)) => address.is_loopback(),
            Some(Host::Ipv6(address)) => address.is_loopback(),
            Some(Host::Domain(_)) | None => false,
        };
        let is_loopback_http = url.scheme() == "http" && is_loopback_host;
        let is_secure_public = url.scheme() == "https" && url.host_str().is_some();
        if !(is_loopback_http || is_secure_public)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(OpenAiConfigError::InvalidField("openai.api.base_url"));
        }
        Ok(())
    }
}

/// Codex Responses WebSocket pool 的 Provider-owned 启动设置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(from = "CodexWebSocketPoolSettingsInput")]
pub struct CodexWebSocketPoolSettings {
    pub enabled: bool,
    pub max_age_ms: u64,
    pub fast_path_budget_ms: u64,
    pub idle_timeout_ms: u64,
    pub stream_idle_timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CodexWebSocketPoolSettingsInput {
    idle_timeout_ms: u64,
    enabled: bool,
    max_age_ms: u64,
    fast_path_budget_ms: u64,
    stream_idle_timeout_ms: u64,
    #[serde(default, rename = "max_connecting")]
    _legacy_max_connecting: serde::de::IgnoredAny,
}

impl Default for CodexWebSocketPoolSettingsInput {
    fn default() -> Self {
        let defaults = CodexWebSocketPoolSettings::default();
        Self {
            enabled: defaults.enabled,
            max_age_ms: defaults.max_age_ms,
            fast_path_budget_ms: defaults.fast_path_budget_ms,
            idle_timeout_ms: defaults.idle_timeout_ms,
            stream_idle_timeout_ms: defaults.stream_idle_timeout_ms,
            _legacy_max_connecting: serde::de::IgnoredAny,
        }
    }
}

impl From<CodexWebSocketPoolSettingsInput> for CodexWebSocketPoolSettings {
    fn from(value: CodexWebSocketPoolSettingsInput) -> Self {
        Self {
            enabled: value.enabled,
            max_age_ms: value.max_age_ms,
            fast_path_budget_ms: value.fast_path_budget_ms,
            idle_timeout_ms: value.idle_timeout_ms,
            stream_idle_timeout_ms: value.stream_idle_timeout_ms,
        }
    }
}

impl Default for CodexWebSocketPoolSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_age_ms: 55 * 60 * 1000,
            fast_path_budget_ms: DEFAULT_FAST_PATH_BUDGET_MS,
            idle_timeout_ms: 300_000,
            stream_idle_timeout_ms: 300_000,
        }
    }
}

impl CodexWebSocketPoolSettings {
    /// Used once to import the old YAML into persisted platform settings.
    pub fn runtime_settings(&self) -> gateway_core::settings::OpenAiWebSocketPoolSettings {
        gateway_core::settings::OpenAiWebSocketPoolSettings {
            enabled: self.enabled,
            max_age_ms: self.max_age_ms,
            fast_path_budget_ms: self.fast_path_budget_ms,
            idle_timeout_ms: self.idle_timeout_ms,
            stream_idle_timeout_ms: self.stream_idle_timeout_ms,
        }
    }

    fn validate(&self) -> Result<(), OpenAiConfigError> {
        if self.fast_path_budget_ms == 0
            || Duration::from_millis(self.fast_path_budget_ms) > WEBSOCKET_CONNECT_TIMEOUT
        {
            return Err(OpenAiConfigError::InvalidField(
                "openai.ws_pool.fast_path_budget_ms",
            ));
        }
        if self.max_age_ms == 0 || self.idle_timeout_ms == 0 {
            return Err(OpenAiConfigError::InvalidField("openai.ws_pool"));
        }
        Ok(())
    }

    fn pool_config(&self) -> CodexWebSocketPoolConfig {
        CodexWebSocketPoolConfig {
            enabled: self.enabled,
            max_age: Duration::from_millis(self.max_age_ms),
            fast_path_budget: Duration::from_millis(self.fast_path_budget_ms),
            idle_timeout: Duration::from_millis(self.idle_timeout_ms),
            stream_idle_timeout: (self.stream_idle_timeout_ms != 0)
                .then(|| Duration::from_millis(self.stream_idle_timeout_ms)),
            ..CodexWebSocketPoolConfig::default()
        }
    }
}

/// OpenAI Provider 的额度刷新策略。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CodexQuotaSettings {
    /// 保留模型目录的刷新周期；额度独立每 30 秒检查周期复核和 reset 到期条件。
    pub refresh_interval_minutes: u64,
}

impl Default for CodexQuotaSettings {
    fn default() -> Self {
        Self {
            refresh_interval_minutes: 15,
        }
    }
}

impl CodexQuotaSettings {
    fn validate(&self) -> Result<(), OpenAiConfigError> {
        if self.refresh_interval_minutes == 0 {
            return Err(OpenAiConfigError::InvalidField(
                "openai.quota.refresh_interval_minutes",
            ));
        }
        Ok(())
    }

    fn refresh_policy(&self) -> CodexQuotaRefreshPolicy {
        CodexQuotaRefreshPolicy::new(Duration::from_secs(
            self.refresh_interval_minutes.saturating_mul(60),
        ))
    }
}

/// OpenAI OAuth 的 Provider-owned 运行开关和端点。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CodexAuthSettings {
    pub refresh_enabled: bool,
    pub oauth_client_id: String,
    pub oauth_token_endpoint: String,
}

impl Default for CodexAuthSettings {
    fn default() -> Self {
        Self {
            refresh_enabled: true,
            oauth_client_id: OFFICIAL_CODEX_OAUTH_CLIENT_ID.to_owned(),
            oauth_token_endpoint: OFFICIAL_CODEX_TOKEN_ENDPOINT.to_owned(),
        }
    }
}

impl CodexAuthSettings {
    fn validate(&self) -> Result<(), OpenAiConfigError> {
        if self.oauth_client_id.trim().is_empty()
            || Url::parse(&self.oauth_token_endpoint)
                .ok()
                .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
                .is_none()
        {
            return Err(OpenAiConfigError::InvalidField("openai.auth"));
        }
        Ok(())
    }
}

/// 经审计固定的 Codex Desktop 上游请求画像。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CodexWireProfileConfig {
    pub originator: String,
    /// 官方 Desktop ZIP 内嵌 Core 的启动基线；运行时按完整制品元组更新。
    pub codex_version: String,
    pub desktop_version: String,
    pub desktop_build: String,
    pub os_type: String,
    pub os_version: String,
    pub arch: String,
    pub terminal: String,
    #[serde(default = "default_residency")]
    pub residency: Option<String>,
    #[serde(default)]
    pub account_routing_override: Option<String>,
    #[serde(default)]
    pub location: CodexRequestLocation,
    pub verified_at: DateTime<Utc>,
}

fn default_residency() -> Option<String> {
    Some("us".to_owned())
}

impl Default for CodexWireProfileConfig {
    fn default() -> Self {
        use crate::transport::profile::baseline;
        let release = baseline::MACOS_RELEASE;
        let environment = baseline::MACOS_ENVIRONMENT;
        Self {
            originator: baseline::DESKTOP_ORIGINATOR.to_owned(),
            codex_version: release.core.version.to_owned(),
            desktop_version: release.version.to_owned(),
            desktop_build: release.build.to_owned(),
            os_type: environment.os_type.to_owned(),
            os_version: environment.os_version.to_owned(),
            arch: environment.arch.to_owned(),
            terminal: baseline::TERMINAL.to_owned(),
            residency: default_residency(),
            account_routing_override: None,
            location: CodexRequestLocation::default(),
            verified_at: release.core.verified_at(),
        }
    }
}

impl CodexWireProfileConfig {
    fn validate(&self) -> Result<(), OpenAiConfigError> {
        for (field, value) in [
            ("openai.wire_profile.originator", self.originator.as_str()),
            (
                "openai.wire_profile.codex_version",
                self.codex_version.as_str(),
            ),
            (
                "openai.wire_profile.desktop_version",
                self.desktop_version.as_str(),
            ),
            (
                "openai.wire_profile.desktop_build",
                self.desktop_build.as_str(),
            ),
            ("openai.wire_profile.os_type", self.os_type.as_str()),
            ("openai.wire_profile.os_version", self.os_version.as_str()),
            ("openai.wire_profile.arch", self.arch.as_str()),
            ("openai.wire_profile.terminal", self.terminal.as_str()),
            (
                "openai.wire_profile.location.region",
                self.location.region.as_str(),
            ),
            (
                "openai.wire_profile.location.city",
                self.location.city.as_str(),
            ),
        ] {
            if value.trim().is_empty() {
                return Err(OpenAiConfigError::InvalidField(field));
            }
        }
        if self.location.country.len() != 2
            || !self
                .location
                .country
                .bytes()
                .all(|byte| byte.is_ascii_uppercase())
        {
            return Err(OpenAiConfigError::InvalidField(
                "openai.wire_profile.location.country",
            ));
        }
        if semver::Version::parse(&self.codex_version).is_err() {
            return Err(OpenAiConfigError::InvalidField(
                "openai.wire_profile.codex_version",
            ));
        }
        if !numeric_dotted_version(&self.desktop_version) {
            return Err(OpenAiConfigError::InvalidField(
                "openai.wire_profile.desktop_version",
            ));
        }
        if !self.desktop_build.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(OpenAiConfigError::InvalidField(
                "openai.wire_profile.desktop_build",
            ));
        }
        Ok(())
    }
}

impl From<CodexWireProfileConfig> for CodexWireProfile {
    fn from(value: CodexWireProfileConfig) -> Self {
        use crate::transport::profile::baseline;
        let baseline = baseline::MACOS_RELEASE;
        let chromium_major = (value.desktop_version == baseline.version
            && value.desktop_build == baseline.build
            && value.codex_version == baseline.core.version
            && value.os_type == baseline::MACOS_ENVIRONMENT.os_type
            && value.arch == baseline::MACOS_ENVIRONMENT.arch)
            .then_some(baseline.chromium_major);
        Self {
            chromium_major,
            passthrough: false,
            client_kind: Default::default(),
            raw_user_agent: None,
            installation_seed: None,
            originator: value.originator,
            codex_version: value.codex_version,
            desktop_version: value.desktop_version,
            desktop_build: value.desktop_build,
            os_type: value.os_type,
            os_version: value.os_version,
            arch: value.arch,
            terminal: value.terminal,
            residency: value.residency,
            account_routing_override: value.account_routing_override,
            location: value.location,
            verified_at: value.verified_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenAiConfigError {
    #[error("OpenAI configuration field is invalid: {0}")]
    InvalidField(&'static str),
}

fn numeric_dotted_version(value: &str) -> bool {
    let mut parts = value.split('.');
    let valid_parts = parts
        .by_ref()
        .filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        .count();
    valid_parts >= 2 && valid_parts == value.split('.').count()
}

fn discard_retired_setting<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<(), D::Error> {
    let _ = serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(())
}
