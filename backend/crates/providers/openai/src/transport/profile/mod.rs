//! Codex Desktop 上游请求画像。

use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::{StreamExt as _, future::BoxFuture};
use gateway_core::account::OpaqueProviderData;
use gateway_core::provider_ports::{
    ProviderArtifactProfile, ProviderArtifactProfileCachePort, ProviderStoreError,
    ProviderUserAgentOverride,
};
use gateway_core::routing::ProviderKind;
use reqwest::Client;
use reqwest::redirect::Policy;
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use self::desktop_artifact::{BundledVersions, CodexDesktopArtifactError, fetch_bundled_versions};
use self::selection::{ClientKind, ClientPlatform};

pub(crate) mod baseline;
pub mod cli_release;
pub mod desktop_artifact;
pub mod identity;
pub mod platform_release;
mod releases;
pub mod selection;
use releases::{ReleaseObservation, release_cache_kind};
pub mod qx;

/// Codex Desktop 官方 appcast 地址。
pub const CODEX_DESKTOP_APPCAST_URL: &str =
    "https://persistent.oaistatic.com/codex-app-prod/appcast.xml";
/// 官方发布元数据检查周期
pub const APPCAST_POLL_INTERVAL: Duration = Duration::from_secs(60 * 60);

const APPCAST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_APPCAST_BYTES: usize = 1024 * 1024;
const ARTIFACT_PROFILE_CACHE_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const ARTIFACT_PROFILE_CACHE_RENEW_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const ARTIFACT_PROFILE_SCHEMA_VERSION: u64 = 1;

pub use gateway_core::account::RequestLocation as CodexRequestLocation;

/// Codex 上游请求身份。
///
/// 启动配置提供经源码审计的 Core、运行环境和 Desktop 启动版本。运行时只会使用
/// 同一个官方 Desktop ZIP 中核验出的 Core、Desktop 版本及构建号原子替换版本字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexWireProfile {
    /// 区分预设与自定义账号请求，不从可自定义的 UA 字符串反推预设类型。
    #[serde(default)]
    pub client_kind: selection::ClientKind,
    /// 仅模型请求可沿用入站客户端标识，后台操作仍使用平台默认画像
    #[serde(default)]
    pub passthrough: bool,
    /// QX CLI 保留原始安全语法；CPR 由配套字段生成。
    pub raw_user_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_seed: Option<String>,
    /// `originator` 请求头及 User-Agent 产品名。
    pub originator: String,
    /// Desktop ZIP 内嵌 Core 版本；用于模型请求的 version、client_version 与 UA。
    pub codex_version: String,
    /// Desktop 应用版本，用于 app-server `clientInfo.version` 对应的 UA 后缀。
    pub desktop_version: String,
    /// Desktop 制品构建号，仅用于发布对齐诊断。
    pub desktop_build: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chromium_major: Option<u16>,
    /// Codex Core UA 中的目标操作系统类型。
    pub os_type: String,
    /// Codex Core UA 中的目标操作系统版本。
    pub os_version: String,
    /// Codex Core UA 中的目标架构。
    pub arch: String,
    /// Codex Core UA 中的终端标记。
    pub terminal: String,
    /// 未配置时不发送 residency 头；不随制品版本更新而改变。
    pub residency: Option<String>,
    /// 部署指定的账号路由头；未配置时不发送，不随客户端身份选择改变
    pub account_routing_override: Option<String>,
    /// 部署配置的固定地区，不随制品版本更新而改变。
    pub location: CodexRequestLocation,
    /// 版本元组最后一次经制品核验的时间；不表示 TLS 传输已重新核验。
    pub verified_at: DateTime<Utc>,
}

fn stable_cli_version(value: &str) -> Option<semver::Version> {
    let version = semver::Version::parse(value).ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then_some(version)
}

pub(crate) struct DesktopBrowserIdentity {
    pub user_agent: String,
    pub chromium_major: u16,
    pub platform: &'static str,
}

impl CodexWireProfile {
    /// 浏览器 UA 和 Client Hints 使用同一份已冻结的 Desktop 运行时
    pub(crate) fn desktop_browser_identity(&self) -> Option<DesktopBrowserIdentity> {
        let major = self.chromium_major?;
        if major == 0
            || self.client_kind != ClientKind::Desktop
            || self.passthrough
            || self.raw_user_agent.is_some()
        {
            return None;
        }
        // Chromium 的精简 UA 使用固定平台字符串，arm64 也不暴露真实架构
        let (platform, system) = match self.arch.as_str() {
            "arm64" if self.os_type == ClientPlatform::Macos.os_type() => {
                ("macOS", "Macintosh; Intel Mac OS X 10_15_7")
            }
            "arm64" | "x86_64" if self.os_type == ClientPlatform::Windows.os_type() => {
                ("Windows", "Windows NT 10.0; Win64; x64")
            }
            "arm64" | "x86_64" if self.os_type == ClientPlatform::Linux.os_type() => {
                ("Linux", "X11; Linux x86_64")
            }
            _ => return None,
        };
        Some(DesktopBrowserIdentity {
            user_agent: format!(
                "Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
            ),
            chromium_major: major,
            platform,
        })
    }

    pub(crate) fn apply_git_versions(&self, git: &mut Value) -> usize {
        // CLI 原始 UA 可携带继承的 Desktop 发布资料，不能把它当作实际应用版本。
        let desktop = !self.desktop_version.is_empty()
            && (self.raw_user_agent.is_none() || self.originator == baseline::DESKTOP_ORIGINATOR);

        let mut changed = 0;
        for (name, version) in [
            ("appServerVersion", Some(&self.codex_version)),
            ("appVersion", desktop.then_some(&self.desktop_version)),
        ] {
            let Some(current) = git.get_mut(name) else {
                continue;
            };
            if current.is_string() || current.is_null() {
                let next = version.cloned().map_or(Value::Null, Value::String);
                if *current != next {
                    *current = next;
                    changed += 1;
                }
            }
        }
        changed
    }

    fn set_cli_version(&mut self, version: &str) {
        let Some(raw) = &self.raw_user_agent else {
            return;
        };
        let Some((_, tail)) = raw.split_once(" (") else {
            return;
        };
        let old_suffix = format!(" ({}; {})", self.originator, self.codex_version);
        let suffix = format!(" ({}; {version})", self.originator);
        let tail = tail
            .strip_suffix(&old_suffix)
            .map_or_else(|| tail.to_owned(), |target| format!("{target}{suffix}"));
        self.raw_user_agent = Some(format!("{}/{version} ({tail}", self.originator));
        self.codex_version = version.to_owned();
    }

    /// 自动识别受支持的完整 UA；识别本身不选择 TLS 或应用层策略。
    pub fn parse_custom_user_agent(
        value: &str,
        desktop: &Self,
    ) -> Result<Self, CodexWireProfileError> {
        let mut profile = if value.starts_with("Codex Desktop/") {
            Self::parse_user_agent(value)?
        } else {
            qx::parse(value, desktop)?
        };
        profile.residency = desktop.residency.clone();
        profile.account_routing_override = desktop.account_routing_override.clone();
        profile.location = desktop.location.clone();
        Ok(profile)
    }

    /// 解析 CLI UA；Desktop 元数据继承独立的默认 surface。
    pub fn parse_qx_user_agent(value: &str, desktop: &Self) -> Result<Self, CodexWireProfileError> {
        qx::parse(value, desktop)
    }

    /// 将 Core 请求使用的复合 UA 解析为一个完整、配套的 Desktop 画像。
    ///
    /// 这里故意只接受 CPR 自己支持的 Codex Desktop 语法；任意浏览器 UA
    /// 不能被当作 Codex 画像使用，也不会因此改变 TLS 或设备身份。
    /// 系统/架构检查仅限定受支持的文本组合，不证明 TLS 与该平台实测一致。
    pub fn parse_user_agent(value: &str) -> Result<Self, CodexWireProfileError> {
        if value.len() > 512
            || !value.is_ascii()
            || value.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(CodexWireProfileError::Unsafe);
        }
        let (product, tail) = value
            .split_once(" (")
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let (originator, codex_version) = product
            .rsplit_once('/')
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let (target, tail) = tail
            .split_once(") ")
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let (terminal, client) = tail
            .split_once(" (")
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let client = client
            .strip_suffix(')')
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let (client_originator, desktop_version) = client
            .split_once("; ")
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        if originator != client_originator || originator != "Codex Desktop" || !safe_token(terminal)
        {
            return Err(CodexWireProfileError::Incoherent);
        }
        let (os_type, target) = ["Mac OS", "Windows", "Linux"]
            .iter()
            .find_map(|os| {
                target
                    .strip_prefix(&format!("{os} "))
                    .map(|rest| (*os, rest))
            })
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        let (os_version, arch) = target
            .split_once("; ")
            .ok_or(CodexWireProfileError::InvalidSyntax)?;
        if !matches!(os_type, "Mac OS" | "Windows" | "Linux")
            || !safe_token(os_version)
            || !os_version
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
            || !safe_token(arch)
            || !valid_architecture(os_type, arch)
            || semver::Version::parse(codex_version).is_err()
            || !numeric_dotted_version(desktop_version)
        {
            return Err(CodexWireProfileError::Incoherent);
        }
        Ok(Self {
            passthrough: false,
            client_kind: Default::default(),
            raw_user_agent: None,
            installation_seed: None,
            originator: originator.to_owned(),
            codex_version: codex_version.to_owned(),
            desktop_version: desktop_version.to_owned(),
            desktop_build: "custom".to_owned(),
            chromium_major: None,
            os_type: os_type.to_owned(),
            os_version: os_version.to_owned(),
            arch: arch.to_owned(),
            terminal: terminal.to_owned(),
            residency: None,
            account_routing_override: None,
            location: CodexRequestLocation::default(),
            verified_at: DateTime::<Utc>::UNIX_EPOCH,
        })
    }

    /// 按 bundled Core app-server 的官方格式生成最终 User-Agent。
    pub fn user_agent(&self) -> String {
        if let Some(raw) = &self.raw_user_agent {
            return raw.clone();
        }
        format!(
            "{}/{} ({} {}; {}) {} ({}; {})",
            self.originator,
            self.codex_version,
            self.os_type,
            self.os_version,
            self.arch,
            self.terminal,
            self.originator,
            self.desktop_version,
        )
    }

    /// 按 Codex Desktop 暴露的稳定桌面 surface 格式构造 User-Agent。
    ///
    /// Electron 网络栈会为 renderer 请求附加运行时 User-Agent；非 Electron transport
    /// 使用同一官方包中 `getDesktopUserAgent` 的稳定格式。它与 bundled Core 请求使用的
    /// 复合 User-Agent 是两个独立 surface。
    #[must_use]
    pub fn desktop_user_agent(&self) -> String {
        // CLI 和完整自定义 UA 没有独立桌面格式，沿用本轮选定的身份。
        if self.client_kind != selection::ClientKind::Desktop || self.raw_user_agent.is_some() {
            return self.user_agent();
        }
        format!(
            "{}/{} ({}; {})",
            self.originator, self.desktop_version, self.os_type, self.arch,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CodexWireProfileError {
    #[error("UA syntax is invalid")]
    InvalidSyntax,
    #[error("UA contains unsafe characters")]
    Unsafe,
    #[error("UA fields are incoherent")]
    Incoherent,
}

fn safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'/'))
}

fn valid_architecture(os_type: &str, arch: &str) -> bool {
    match os_type {
        "Mac OS" => matches!(arch, "arm64" | "x86_64"),
        "Windows" => matches!(arch, "x86_64" | "arm64"),
        "Linux" => matches!(arch, "x86_64" | "aarch64" | "arm64"),
        _ => false,
    }
}

/// Explicitly selected outbound UA behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CodexWireProfileOverride {
    Default,
    Custom(Box<CodexWireProfile>),
    CustomAutoVersion(Box<CodexWireProfile>),
    Configuration {
        #[serde(with = "configuration_document")]
        document: OpaqueProviderData,
        fallback: Box<CodexWireProfile>,
    },
}

mod configuration_document;

/// Settings and previews needed by the admin UI.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexWireProfileSettings {
    pub mode: CodexWireProfileOverride,
    pub default_user_agent: String,
    pub effective_user_agent: String,
    pub effective_desktop_user_agent: String,
    pub effective_desktop_version: String,
    pub default_verified_at: DateTime<Utc>,
    pub effective_profile: CodexWireProfile,
}

/// 跨 Codex 上游请求共享的运行时请求画像。
#[derive(Debug, Clone)]
pub struct CodexWireProfileState {
    selection: Arc<RwLock<CodexWireProfileSelection>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CodexWireProfileSelection {
    default_profile: CodexWireProfile,
    mode: CodexWireProfileOverride,
    #[serde(default)]
    cli_version: Option<String>,
    #[serde(default)]
    releases: std::collections::BTreeMap<String, ReleaseObservation>,
}

impl CodexWireProfileSelection {
    fn effective(&self) -> CodexWireProfile {
        match &self.mode {
            CodexWireProfileOverride::Configuration { document, fallback } => {
                let mut frozen = self.clone();
                frozen.mode = CodexWireProfileOverride::Default;
                let state = CodexWireProfileState {
                    selection: Arc::new(RwLock::new(frozen)),
                };
                identity::RequestProfileSelection::parse_global(document)
                    .and_then(|selection| selection.resolve(&state))
                    .unwrap_or_else(|_| *fallback.clone())
            }
            CodexWireProfileOverride::Default => self.default_profile.clone(),
            CodexWireProfileOverride::Custom(profile) => *profile.clone(),
            CodexWireProfileOverride::CustomAutoVersion(profile) => {
                let mut effective = *profile.clone();
                if effective.originator == "Codex Desktop" {
                    effective
                        .codex_version
                        .clone_from(&self.default_profile.codex_version);
                    effective
                        .desktop_version
                        .clone_from(&self.default_profile.desktop_version);
                    effective
                        .desktop_build
                        .clone_from(&self.default_profile.desktop_build);
                } else if let Some(version) = &self.cli_version
                    && semver::Version::parse(&effective.codex_version)
                        .ok()
                        .zip(stable_cli_version(version))
                        .is_none_or(|(current, candidate)| candidate >= current)
                {
                    effective.set_cli_version(version);
                }
                effective
            }
        }
    }

    fn desktop(&self) -> CodexWireProfile {
        match &self.mode {
            CodexWireProfileOverride::Configuration { document, .. } => {
                let effective = self.effective();
                let is_desktop = identity::RequestProfileSelection::parse_global(document)
                    .ok()
                    .and_then(|selection| {
                        selection
                            .preset()
                            .map(|preset| preset.client == selection::ClientKind::Desktop)
                    })
                    .unwrap_or(
                        effective.originator == "Codex Desktop"
                            && !effective.desktop_version.is_empty()
                            && !effective.os_type.is_empty(),
                    );
                if is_desktop {
                    effective
                } else {
                    self.default_profile.clone()
                }
            }
            CodexWireProfileOverride::Custom(profile)
            | CodexWireProfileOverride::CustomAutoVersion(profile)
                if profile.originator == "Codex Desktop" =>
            {
                self.effective()
            }
            _ => self.default_profile.clone(),
        }
    }
}

impl CodexWireProfileState {
    pub(crate) fn effective_installation_id(
        &self,
        client_key_id: &gateway_core::policy::ClientApiKeyId,
        account_id: &gateway_core::account::ProviderAccountId,
        account_installation_id: &str,
    ) -> String {
        self.snapshot().effective_installation_id(
            client_key_id,
            account_id,
            account_installation_id,
        )
    }

    pub(crate) fn key_request_snapshot(
        &self,
        document: &OpaqueProviderData,
    ) -> Result<OpaqueProviderData, selection::ClientProfileError> {
        let frozen = self.frozen();
        let profile =
            identity::RequestProfileSelection::parse(document)?.resolve_key(&frozen, document)?;
        frozen
            .selection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mode = CodexWireProfileOverride::Custom(Box::new(profile));
        frozen
            .request_snapshot()
            .map_err(|_| selection::ClientProfileError::Invalid)
    }

    /// 只保存客户端配置；CLI 自定义与独立 Desktop 辅助画像必须原子冻结。
    pub fn request_snapshot(&self) -> Result<OpaqueProviderData, serde_json::Error> {
        let selection = self
            .selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Ok(OpaqueProviderData::new(Map::from_iter([(
            "selection".to_owned(),
            serde_json::to_value(selection)?,
        )])))
    }

    pub fn from_request_snapshot(snapshot: &OpaqueProviderData) -> Result<Self, serde_json::Error> {
        let selection = serde_json::from_value(
            snapshot
                .expose_to_provider()
                .get("selection")
                .cloned()
                .unwrap_or(Value::Null),
        )?;
        Ok(Self {
            selection: Arc::new(RwLock::new(selection)),
        })
    }

    /// 从启动画像创建运行时状态。
    pub fn new(profile: CodexWireProfile) -> Self {
        let state = Self {
            selection: Arc::new(RwLock::new(CodexWireProfileSelection {
                default_profile: profile,
                mode: CodexWireProfileOverride::Default,
                cli_version: None,
                releases: Default::default(),
            })),
        };
        state.seed_default_release();
        cli_release::seed_releases(&state);
        platform_release::seed_releases(&state);
        state
    }

    /// 返回当前画像的独立快照，避免持锁执行网络请求。
    pub fn snapshot(&self) -> CodexWireProfile {
        let selection = self
            .selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        selection.effective()
    }

    /// 一次读锁冻结有效选择和独立 Desktop 默认，后续发布不会改变这份状态。
    pub fn frozen(&self) -> Self {
        let selection = self
            .selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Self {
            selection: Arc::new(RwLock::new(selection)),
        }
    }

    /// Desktop 辅助 surface 不消费 CLI 画像，自定义 CLI 使用当前 CPR 默认。
    pub fn desktop_snapshot(&self) -> CodexWireProfile {
        self.selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .desktop()
    }

    /// 返回当前已核验的默认画像，不受自定义覆盖影响。
    pub fn default_snapshot(&self) -> CodexWireProfile {
        self.selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .default_profile
            .clone()
    }

    /// 返回管理页面所需的默认、模式与实际生效 UA 预览。
    pub fn settings_snapshot(&self) -> CodexWireProfileSettings {
        let selection = self
            .selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let default_profile = &selection.default_profile;
        let effective = selection.effective();
        CodexWireProfileSettings {
            mode: selection.mode.clone(),
            default_user_agent: default_profile.user_agent(),
            effective_user_agent: effective.user_agent(),
            effective_desktop_user_agent: selection.desktop().desktop_user_agent(),
            effective_desktop_version: selection.desktop().desktop_version,
            default_verified_at: default_profile.verified_at,
            effective_profile: effective,
        }
    }

    /// The stored command is parsed by the same owner on save and on startup.
    pub fn apply_user_agent_override(
        &self,
        selection: &ProviderUserAgentOverride,
    ) -> Result<(), CodexWireProfileError> {
        if let ProviderUserAgentOverride::Configuration { document } = selection {
            let frozen = self.frozen();
            let profile = identity::RequestProfileSelection::parse_global(document)
                .and_then(|selection| selection.resolve(&frozen))
                .map_err(|_| CodexWireProfileError::Incoherent)?;
            self.selection
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .mode = CodexWireProfileOverride::Configuration {
                document: document.clone(),
                fallback: Box::new(profile),
            };
            return Ok(());
        }
        let mut current = self
            .selection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mode = match selection {
            ProviderUserAgentOverride::Configuration { .. } => {
                unreachable!("configuration handled above")
            }
            ProviderUserAgentOverride::Default => CodexWireProfileOverride::Default,
            ProviderUserAgentOverride::Custom { user_agent }
            | ProviderUserAgentOverride::CustomAutoVersion { user_agent } => {
                let profile = CodexWireProfile::parse_custom_user_agent(
                    user_agent,
                    &current.default_profile,
                )?;
                if matches!(
                    selection,
                    ProviderUserAgentOverride::CustomAutoVersion { .. }
                ) {
                    CodexWireProfileOverride::CustomAutoVersion(Box::new(profile))
                } else {
                    CodexWireProfileOverride::Custom(Box::new(profile))
                }
            }
        };
        current.mode = mode;
        Ok(())
    }

    /// 应用显式的默认/自定义模式；自定义模式不会被自动发布覆盖。
    pub fn apply_override(
        &self,
        mode: CodexWireProfileOverride,
    ) -> Result<(), CodexWireProfileError> {
        let selection = match mode {
            CodexWireProfileOverride::Configuration { document, .. } => {
                ProviderUserAgentOverride::Configuration { document }
            }
            CodexWireProfileOverride::Default => ProviderUserAgentOverride::Default,
            CodexWireProfileOverride::Custom(profile) => ProviderUserAgentOverride::Custom {
                user_agent: profile.user_agent(),
            },
            CodexWireProfileOverride::CustomAutoVersion(profile) => {
                ProviderUserAgentOverride::CustomAutoVersion {
                    user_agent: profile.user_agent(),
                }
            }
        };
        self.apply_user_agent_override(&selection)
    }

    pub fn update_cli_version(&self, version: &str) {
        let Some(candidate) = stable_cli_version(version) else {
            return;
        };
        let mut selection = self
            .selection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if selection
            .cli_version
            .as_deref()
            .and_then(stable_cli_version)
            .is_none_or(|current| candidate > current)
        {
            selection.cli_version = Some(candidate.to_string());
        }
    }

    /// 原子发布同一 Desktop ZIP 中核验出的完整版本元组。
    pub fn update_bundled_release(&self, release: &CodexBundledReleaseProfile) {
        let mut selection = self
            .selection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let profile = &mut selection.default_profile;
        profile.codex_version.clone_from(&release.codex_version);
        profile.desktop_version.clone_from(&release.desktop_version);
        profile.desktop_build.clone_from(&release.desktop_build);
        profile.chromium_major = release.chromium_major;
        profile.verified_at = release.verified_at;
        let observation = selection
            .releases
            .entry("Desktop-Macos-arm64".to_owned())
            .or_default();
        let release = selection::ClientRelease {
            codex_version: release.codex_version.clone(),
            desktop_version: Some(release.desktop_version.clone()),
            desktop_build: Some(release.desktop_build.clone()),
            chromium_major: release.chromium_major,
            verified_at: Some(release.verified_at),
        };
        observation.observe(release);
    }
}

/// 同一个官方 Desktop ZIP 中核验出的原子版本元组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexBundledReleaseProfile {
    pub codex_version: String,
    pub desktop_version: String,
    pub desktop_build: String,
    pub chromium_major: Option<u16>,
    pub verified_at: DateTime<Utc>,
}

impl CodexBundledReleaseProfile {
    fn artifact_sequence(&self) -> Result<u64, CodexDesktopReleaseError> {
        parse_build_sequence(&self.desktop_build)
    }

    fn validate(&self) -> Result<(), CodexDesktopReleaseError> {
        semver::Version::parse(&self.codex_version)
            .map_err(|_| CodexDesktopReleaseError::InvalidCoreVersion)?;
        if !numeric_dotted_version(&self.desktop_version) {
            return Err(CodexDesktopReleaseError::InvalidVersion);
        }
        self.artifact_sequence()?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct CodexArtifactProfileCache {
    provider_kind: ProviderKind,
    store: Arc<dyn ProviderArtifactProfileCachePort>,
}

// 同一构建的缓存内容不可改写，含 Chromium 的版本元组使用独立的缓存键
pub(super) fn desktop_artifact_key(platform: ClientPlatform, arch: &str) -> String {
    let platform = match platform {
        ClientPlatform::Macos => "macos",
        ClientPlatform::Windows => "windows",
        ClientPlatform::Linux => "linux",
    };
    format!("desktop-{platform}-{arch}-v2")
}

impl CodexArtifactProfileCache {
    #[must_use]
    pub fn new(
        provider_kind: ProviderKind,
        store: Arc<dyn ProviderArtifactProfileCachePort>,
    ) -> Self {
        Self {
            provider_kind: release_cache_kind(
                &provider_kind,
                &desktop_artifact_key(ClientPlatform::Macos, "arm64"),
            ),
            store,
        }
    }

    pub async fn load(
        &self,
    ) -> Result<Option<CodexBundledReleaseProfile>, CodexDesktopReleaseError> {
        self.store
            .read(&self.provider_kind)
            .await
            .map_err(CodexDesktopReleaseError::ArtifactCache)?
            .map(decode_artifact_profile)
            .transpose()
    }

    async fn replace_if_newer(
        &self,
        profile: &CodexBundledReleaseProfile,
    ) -> Result<bool, CodexDesktopReleaseError> {
        profile.validate()?;
        self.store
            .replace_if_newer(
                encode_artifact_profile(self.provider_kind.clone(), profile)?,
                ARTIFACT_PROFILE_CACHE_TTL,
            )
            .await
            .map_err(CodexDesktopReleaseError::ArtifactCache)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedArtifactProfile {
    schema_version: u64,
    codex_version: String,
    desktop_version: String,
    desktop_build: String,
    chromium_major: Option<u16>,
}

fn encode_artifact_profile(
    provider_kind: ProviderKind,
    profile: &CodexBundledReleaseProfile,
) -> Result<ProviderArtifactProfile, CodexDesktopReleaseError> {
    let artifact_sequence = profile.artifact_sequence()?;
    let mut fields = Map::new();
    fields.insert(
        "schema_version".to_owned(),
        Value::from(ARTIFACT_PROFILE_SCHEMA_VERSION),
    );
    fields.insert(
        "codex_version".to_owned(),
        Value::String(profile.codex_version.clone()),
    );
    fields.insert(
        "desktop_version".to_owned(),
        Value::String(profile.desktop_version.clone()),
    );
    fields.insert(
        "desktop_build".to_owned(),
        Value::String(profile.desktop_build.clone()),
    );
    if let Some(major) = profile.chromium_major {
        fields.insert("chromium_major".to_owned(), Value::from(major));
    }
    Ok(ProviderArtifactProfile::new(
        provider_kind,
        artifact_sequence,
        profile.verified_at.into(),
        OpaqueProviderData::new(fields),
    ))
}

fn decode_artifact_profile(
    profile: ProviderArtifactProfile,
) -> Result<CodexBundledReleaseProfile, CodexDesktopReleaseError> {
    let wire: CachedArtifactProfile = serde_json::from_value(Value::Object(
        profile.profile().expose_to_provider().clone(),
    ))
    .map_err(|_| CodexDesktopReleaseError::InvalidArtifactCache)?;
    if wire.schema_version != ARTIFACT_PROFILE_SCHEMA_VERSION {
        return Err(CodexDesktopReleaseError::InvalidArtifactCache);
    }
    let decoded = CodexBundledReleaseProfile {
        codex_version: wire.codex_version,
        desktop_version: wire.desktop_version,
        desktop_build: wire.desktop_build,
        chromium_major: wire.chromium_major,
        verified_at: DateTime::<Utc>::from(profile.verified_at()),
    };
    decoded.validate()?;
    if decoded.artifact_sequence()? != profile.artifact_sequence() {
        return Err(CodexDesktopReleaseError::InvalidArtifactCache);
    }
    Ok(decoded)
}

/// 官方 appcast 中按顺序出现的首个完整 Desktop 制品。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexDesktopRelease {
    pub version: String,
    pub build: String,
    pub published_at: Option<DateTime<Utc>>,
    pub minimum_system_version: Option<String>,
    pub hardware_requirements: Option<String>,
    pub download_url: Option<String>,
    pub download_size: Option<u64>,
    pub signature_present: bool,
}

/// 最近一次官方 Desktop 制品检查结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexDesktopReleaseSnapshot {
    pub checked_at: Option<DateTime<Utc>>,
    pub latest: Option<CodexDesktopRelease>,
    pub last_error: Option<String>,
}

/// Provider 内共享的 appcast 观察状态。
#[derive(Debug, Clone, Default)]
pub struct CodexDesktopReleaseStatus {
    snapshot: Arc<RwLock<CodexDesktopReleaseSnapshot>>,
}

impl CodexDesktopReleaseStatus {
    #[must_use]
    pub fn snapshot(&self) -> CodexDesktopReleaseSnapshot {
        self.snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record_success(&self, checked_at: DateTime<Utc>, latest: CodexDesktopRelease) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = CodexDesktopReleaseSnapshot {
            checked_at: Some(checked_at),
            latest: Some(latest),
            last_error: None,
        };
    }

    fn record_failure(&self, checked_at: DateTime<Utc>, error: &CodexDesktopReleaseError) {
        let mut snapshot = self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snapshot.checked_at = Some(checked_at);
        snapshot.last_error = Some(error.to_string());
    }
}

/// Desktop appcast 获取边界。生产实现固定访问官方 HTTPS，测试实现只替换此边界。
pub trait CodexDesktopReleaseTransport: Send + Sync {
    fn fetch(&self) -> BoxFuture<'_, Result<CodexDesktopRelease, CodexDesktopReleaseError>>;

    fn fetch_bundled_versions<'a>(
        &'a self,
        release: &'a CodexDesktopRelease,
    ) -> BoxFuture<'a, Result<BundledVersions, CodexDesktopReleaseError>>;
}

/// 固定访问官方 Desktop appcast 的生产 transport。
#[derive(Clone)]
pub struct OfficialCodexDesktopReleaseTransport {
    client: Client,
    endpoint: Url,
}

impl OfficialCodexDesktopReleaseTransport {
    /// 构造使用部署默认出口且禁用 redirect 的官方 HTTPS transport。
    pub fn new() -> Result<Self, CodexDesktopReleaseError> {
        let endpoint = Url::parse(CODEX_DESKTOP_APPCAST_URL)
            .map_err(|_| CodexDesktopReleaseError::InvalidEndpoint)?;
        let client = gateway_egress::http_client(None)
            .map_err(|_| CodexDesktopReleaseError::ClientInitialization)?
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(APPCAST_TIMEOUT)
            .build()
            .map_err(|_| CodexDesktopReleaseError::ClientInitialization)?;
        Ok(Self { client, endpoint })
    }
}

impl CodexDesktopReleaseTransport for OfficialCodexDesktopReleaseTransport {
    fn fetch(&self) -> BoxFuture<'_, Result<CodexDesktopRelease, CodexDesktopReleaseError>> {
        Box::pin(async move {
            let response = self.client.get(self.endpoint.clone()).send().await?;
            if !response.status().is_success() {
                return Err(CodexDesktopReleaseError::HttpStatus(
                    response.status().as_u16(),
                ));
            }
            if response
                .content_length()
                .is_some_and(|length| length > MAX_APPCAST_BYTES as u64)
            {
                return Err(CodexDesktopReleaseError::ResponseTooLarge);
            }
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                if bytes
                    .len()
                    .checked_add(chunk.len())
                    .is_none_or(|length| length > MAX_APPCAST_BYTES)
                {
                    return Err(CodexDesktopReleaseError::ResponseTooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            let xml = std::str::from_utf8(&bytes)
                .map_err(|_| CodexDesktopReleaseError::InvalidDocument)?;
            parse_desktop_release(xml)
        })
    }

    fn fetch_bundled_versions<'a>(
        &'a self,
        release: &'a CodexDesktopRelease,
    ) -> BoxFuture<'a, Result<BundledVersions, CodexDesktopReleaseError>> {
        Box::pin(async move {
            let artifact_url = release
                .download_url
                .as_deref()
                .ok_or(CodexDesktopReleaseError::MissingArtifactIdentity)?;
            let artifact_size = release
                .download_size
                .ok_or(CodexDesktopReleaseError::MissingArtifactIdentity)?;
            fetch_bundled_versions(&self.client, artifact_url, artifact_size)
                .await
                .map_err(Into::into)
        })
    }
}

/// 拉取 appcast 并原子发布请求画像的 Provider 服务。
#[derive(Clone)]
pub struct CodexDesktopReleaseService {
    transport: Arc<dyn CodexDesktopReleaseTransport>,
    status: CodexDesktopReleaseStatus,
    profile: CodexWireProfileState,
    cache: CodexArtifactProfileCache,
    verified: Arc<RwLock<Option<CodexBundledReleaseProfile>>>,
    cache_written_at: Arc<RwLock<Option<tokio::time::Instant>>>,
}

impl CodexDesktopReleaseService {
    /// 从正式 transport seam 构造服务；生产组装只注入官方 transport。
    #[must_use]
    pub fn new(
        profile: CodexWireProfileState,
        transport: Arc<dyn CodexDesktopReleaseTransport>,
        cache: CodexArtifactProfileCache,
        verified: Option<CodexBundledReleaseProfile>,
    ) -> Self {
        if let Some(verified) = verified.as_ref() {
            profile.update_bundled_release(verified);
        }
        Self {
            transport,
            status: CodexDesktopReleaseStatus::default(),
            profile,
            cache,
            verified: Arc::new(RwLock::new(verified)),
            cache_written_at: Arc::default(),
        }
    }

    #[must_use]
    pub fn status(&self) -> CodexDesktopReleaseStatus {
        self.status.clone()
    }

    /// 执行一次有界检查；失败只更新观察状态，不修改上一份成功画像。
    pub async fn refresh(&self) -> Result<CodexDesktopRelease, CodexDesktopReleaseError> {
        let checked_at = Utc::now();
        let result = self.refresh_inner(checked_at).await;
        match result {
            Ok(release) => {
                self.status.record_success(checked_at, release.clone());
                Ok(release)
            }
            Err(error) => {
                self.status.record_failure(checked_at, &error);
                Err(error)
            }
        }
    }

    async fn refresh_inner(
        &self,
        checked_at: DateTime<Utc>,
    ) -> Result<CodexDesktopRelease, CodexDesktopReleaseError> {
        let release = self.transport.fetch().await?;
        validate_release_artifact(&release)?;
        let release_sequence = parse_build_sequence(&release.build)?;
        let verified = self
            .verified
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(verified) = verified {
            let verified_sequence = verified.artifact_sequence()?;
            if release_sequence < verified_sequence {
                return Err(CodexDesktopReleaseError::ReleaseRollback);
            }
            if release_sequence == verified_sequence {
                if release.version != verified.desktop_version
                    || release.build != verified.desktop_build
                {
                    return Err(CodexDesktopReleaseError::InconsistentRelease);
                }
                // 轻量检查只推进观察时间，缓存单独按天续期
                let renewal_due = self
                    .cache_written_at
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_none_or(|written| {
                        written.elapsed() >= ARTIFACT_PROFILE_CACHE_RENEW_INTERVAL
                    });
                if renewal_due {
                    if !self.cache.replace_if_newer(&verified).await? {
                        return Err(CodexDesktopReleaseError::ReleaseRollback);
                    }
                    *self
                        .cache_written_at
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(tokio::time::Instant::now());
                }
                return Ok(release);
            }
        }

        let versions = self.transport.fetch_bundled_versions(&release).await?;
        let bundled = CodexBundledReleaseProfile {
            codex_version: versions.codex_version,
            chromium_major: versions.chromium_major,
            desktop_version: release.version.clone(),
            desktop_build: release.build.clone(),
            verified_at: checked_at,
        };
        bundled.validate()?;
        let published = if self.cache.replace_if_newer(&bundled).await? {
            bundled
        } else {
            self.cache
                .load()
                .await?
                .filter(|cached| {
                    cached
                        .artifact_sequence()
                        .is_ok_and(|sequence| sequence >= release_sequence)
                })
                .ok_or(CodexDesktopReleaseError::ReleaseRollback)?
        };
        self.profile.update_bundled_release(&published);
        *self
            .verified
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(published);
        *self
            .cache_written_at
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tokio::time::Instant::now());
        Ok(release)
    }
}

fn validate_release_artifact(
    release: &CodexDesktopRelease,
) -> Result<(), CodexDesktopReleaseError> {
    if !release.signature_present {
        return Err(CodexDesktopReleaseError::MissingArtifactSignature);
    }
    let artifact_url = release
        .download_url
        .as_deref()
        .ok_or(CodexDesktopReleaseError::MissingArtifactIdentity)?;
    let artifact_size = release
        .download_size
        .ok_or(CodexDesktopReleaseError::MissingArtifactIdentity)?;
    desktop_artifact::validate_codex_artifact(artifact_url, artifact_size)?;
    Ok(())
}

fn parse_build_sequence(value: &str) -> Result<u64, CodexDesktopReleaseError> {
    value
        .parse::<u64>()
        .ok()
        .filter(|sequence| *sequence > 0)
        .ok_or(CodexDesktopReleaseError::InvalidBuild)
}

/// 解析 appcast 中按顺序出现的首个完整发布项。
pub fn parse_desktop_release(xml: &str) -> Result<CodexDesktopRelease, CodexDesktopReleaseError> {
    let document = Document::parse(xml).map_err(|_| CodexDesktopReleaseError::InvalidDocument)?;
    for item in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
    {
        if let Some(release) = parse_release_item(item) {
            return release;
        }
    }
    Err(CodexDesktopReleaseError::MissingItem)
}

fn parse_release_item(
    item: Node<'_, '_>,
) -> Option<Result<CodexDesktopRelease, CodexDesktopReleaseError>> {
    let enclosure = item
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "enclosure");
    let version = child_text(item, "shortVersionString")
        .or_else(|| local_attribute(enclosure, "shortVersionString"))?;
    if !numeric_dotted_version(&version) {
        return Some(Err(CodexDesktopReleaseError::InvalidVersion));
    }
    let build = child_text(item, "version").or_else(|| local_attribute(enclosure, "version"))?;
    if build.is_empty() || !build.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(Err(CodexDesktopReleaseError::InvalidBuild));
    }
    let published_at = child_text(item, "pubDate")
        .map(|value| {
            DateTime::parse_from_rfc2822(&value)
                .map(|value| value.to_utc())
                .map_err(|_| CodexDesktopReleaseError::InvalidPublishedAt)
        })
        .transpose();
    let published_at = match published_at {
        Ok(value) => value,
        Err(error) => return Some(Err(error)),
    };
    let download_size = local_attribute(enclosure, "length")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| CodexDesktopReleaseError::InvalidDownloadSize)
        })
        .transpose();
    let download_size = match download_size {
        Ok(value) => value,
        Err(error) => return Some(Err(error)),
    };
    Some(Ok(CodexDesktopRelease {
        version,
        build,
        published_at,
        minimum_system_version: child_text(item, "minimumSystemVersion"),
        hardware_requirements: child_text(item, "hardwareRequirements"),
        download_url: local_attribute(enclosure, "url"),
        download_size,
        signature_present: local_attribute(enclosure, "edSignature").is_some(),
    }))
}

fn child_text(parent: Node<'_, '_>, local_name: &str) -> Option<String> {
    parent
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == local_name)
        .and_then(|node| node.text())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn local_attribute(node: Option<Node<'_, '_>>, local_name: &str) -> Option<String> {
    node?
        .attributes()
        .find(|attribute| attribute.name() == local_name)
        .map(|attribute| attribute.value().trim())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn numeric_dotted_version(value: &str) -> bool {
    let mut parts = value.split('.');
    let valid = parts
        .by_ref()
        .filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        .count();
    valid >= 2 && valid == value.split('.').count()
}

/// Desktop appcast 的稳定、无响应正文错误分类。
#[derive(Debug, thiserror::Error)]
pub enum CodexDesktopReleaseError {
    #[error("Codex Desktop appcast client initialization failed")]
    ClientInitialization,
    #[error("Codex Desktop appcast endpoint is invalid")]
    InvalidEndpoint,
    #[error("Codex Desktop appcast request failed")]
    Http(#[from] reqwest::Error),
    #[error("Codex Desktop appcast returned HTTP {0}")]
    HttpStatus(u16),
    #[error("Codex Desktop appcast response exceeded the size limit")]
    ResponseTooLarge,
    #[error("Codex Desktop appcast document is invalid")]
    InvalidDocument,
    #[error("Codex Desktop appcast contains no complete release item")]
    MissingItem,
    #[error("Codex Desktop appcast version is invalid")]
    InvalidVersion,
    #[error("Codex Desktop appcast build is invalid")]
    InvalidBuild,
    #[error("Codex Desktop appcast publish time is invalid")]
    InvalidPublishedAt,
    #[error("Codex Desktop appcast download size is invalid")]
    InvalidDownloadSize,
    #[error("Codex Desktop appcast artifact identity is incomplete")]
    MissingArtifactIdentity,
    #[error("Codex Desktop appcast artifact signature is missing")]
    MissingArtifactSignature,
    #[error("Codex Desktop bundled Core version is invalid")]
    InvalidCoreVersion,
    #[error(transparent)]
    Artifact(#[from] CodexDesktopArtifactError),
    #[error("Codex Desktop artifact profile cache operation failed")]
    ArtifactCache(#[source] ProviderStoreError),
    #[error("Codex Desktop artifact profile cache is invalid")]
    InvalidArtifactCache,
    #[error("Codex Desktop appcast attempted to roll back the verified artifact")]
    ReleaseRollback,
    #[error("Codex Desktop appcast release identity conflicts with the verified artifact")]
    InconsistentRelease,
}
