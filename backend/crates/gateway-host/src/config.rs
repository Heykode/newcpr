//! 配置文件发现、反序列化与 Host-owned 配置校验。

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracing_subscriber::EnvFilter;

use crate::system_update::SystemUpdateConfig;

const CONFIG_RELATIVE_PATH: &str = "deploy/config.yaml";
const SERVER_HOST_ENV: &str = "CPR_SERVER_HOST";
const SERVER_PORT_ENV: &str = "CPR_SERVER_PORT";

/// 由组装根实现的顶层配置契约。
///
/// Host 只负责找到和解析文件；每个包的字段解释与相对路径解析
/// 由顶层配置委托给对应的包完成。
pub trait LoadableConfig: DeserializeOwned {
    /// Explicitly retired fields; unknown fields outside this list remain errors.
    const RETIRED_FIELDS: &'static [&'static [&'static str]] = &[];

    fn resolve_and_validate(&mut self, source_dir: &Path) -> Result<(), ConfigError>;
}

/// 从当前目录或父目录中的 `deploy/config.yaml` 加载顶层配置。
pub fn load_config<T: LoadableConfig>() -> Result<T, ConfigError> {
    let current = env::current_dir().map_err(|_| ConfigError::CurrentDirectory)?;
    let path = discover_config_path(&current)?;
    let source_dir = path.parent().ok_or(ConfigError::InvalidConfigPath)?;
    let mut document = config::Config::builder()
        .add_source(config::File::from(path.as_path()).required(true))
        .build()
        .map_err(|_| ConfigError::InvalidDocument { path: path.clone() })?;
    for field in T::RETIRED_FIELDS {
        if remove_retired_field(&mut document.cache, field) {
            // Startup precedes logging initialization. Never echo a configuration value.
            eprintln!(
                "[warning] retired configuration field {:?} ignored",
                field.join(".")
            );
        }
    }
    let mut value: T =
        document
            .try_deserialize()
            .map_err(|error| match missing_config_field(&error) {
                Some(field) => ConfigError::MissingField {
                    path: path.clone(),
                    field,
                },
                None => ConfigError::InvalidDocument { path: path.clone() },
            })?;
    value.resolve_and_validate(source_dir)?;
    Ok(value)
}

fn remove_retired_field(value: &mut config::Value, path: &[&str]) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    let config::ValueKind::Table(table) = &mut value.kind else {
        return false;
    };
    if rest.is_empty() {
        return table.remove(*first).is_some();
    }
    table
        .get_mut(*first)
        .is_some_and(|nested| remove_retired_field(nested, rest))
}

fn missing_config_field(error: &config::ConfigError) -> Option<String> {
    match error {
        config::ConfigError::NotFound(field) => Some(field.clone()),
        config::ConfigError::At { error, key, .. } => missing_config_field(error).map(|field| {
            key.as_ref()
                .map_or_else(|| field.clone(), |key| format!("{key}.{field}"))
        }),
        _ => None,
    }
}

/// Host 唯一拥有的进程配置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    #[serde(default)]
    pub timezone: gateway_core::time::DeploymentTimeZone,
    pub listen: ListenConfig,
    pub runtime_data_dir: PathBuf,
    pub logging: LoggingConfig,
    #[serde(default)]
    pub system_update: SystemUpdateConfig,
    #[serde(default = "default_drain_timeout_seconds")]
    pub drain_timeout_seconds: u64,
    #[serde(default = "default_worker_shutdown_timeout_seconds")]
    pub worker_shutdown_timeout_seconds: u64,
}

impl HostConfig {
    pub fn resolve_and_validate(
        &mut self,
        source_dir: &Path,
        asset_directory: &Path,
    ) -> Result<(), ConfigError> {
        if let Some(host) = optional_environment_value(SERVER_HOST_ENV)? {
            self.listen.host = host;
        }
        if let Some(port) = optional_environment_value(SERVER_PORT_ENV)? {
            self.listen.port = port
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or(ConfigError::InvalidEnvironment(SERVER_PORT_ENV))?;
        }
        if self.listen.host.trim().is_empty() {
            return Err(ConfigError::InvalidField("host.listen.host"));
        }
        if self.listen.port == 0 {
            return Err(ConfigError::InvalidField("host.listen.port"));
        }
        if self.drain_timeout_seconds == 0 {
            return Err(ConfigError::InvalidField("host.drain_timeout_seconds"));
        }
        if self.worker_shutdown_timeout_seconds == 0 {
            return Err(ConfigError::InvalidField(
                "host.worker_shutdown_timeout_seconds",
            ));
        }
        if self.runtime_data_dir.as_os_str().is_empty() {
            return Err(ConfigError::InvalidField("host.runtime_data_dir"));
        }
        resolve_relative_path(source_dir, &mut self.runtime_data_dir);
        self.logging.resolve_and_validate(source_dir)?;
        self.system_update.resolve_and_validate(
            source_dir,
            &self.runtime_data_dir,
            asset_directory,
        )?;
        Ok(())
    }

    #[must_use]
    pub fn runtime_data_dir(&self) -> &Path {
        &self.runtime_data_dir
    }

    #[must_use]
    pub const fn drain_timeout(&self) -> Duration {
        Duration::from_secs(self.drain_timeout_seconds)
    }

    #[must_use]
    pub const fn worker_shutdown_timeout(&self) -> Duration {
        Duration::from_secs(self.worker_shutdown_timeout_seconds)
    }
}

/// HTTP 监听地址。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ListenConfig {
    pub host: String,
    pub port: u16,
}

/// Host 结构化日志配置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LoggingConfig {
    pub level: String,
    pub stdout: bool,
    pub file: FileLoggingConfig,
    /// 将 OAuth 原始 AT/RT 写入独立恢复日志；默认关闭，沿用 file 的目录。
    #[serde(default)]
    pub oauth_recovery: bool,
    /// 将完整请求原文写入独立诊断日志；默认关闭，因为内容包含凭据。
    #[serde(default)]
    pub request_dump: bool,
    /// 入口转储从属于 request_dump；独立采集任务不受影响。
    #[serde(default = "default_request_dump_ingress")]
    pub request_dump_ingress: bool,
    /// 保留旧配置的正数校验，默认 1 天；实际清理由管理端运行日志策略控制。
    #[serde(default = "default_request_dump_retention_days")]
    pub request_dump_retention_days: usize,
}

fn default_request_dump_ingress() -> bool {
    true
}

fn default_file_retention_days() -> usize {
    7
}

fn default_log_queue_capacity() -> usize {
    4096
}

fn default_log_queue_size_mb() -> usize {
    64
}

fn default_request_dump_retention_days() -> usize {
    1
}

impl LoggingConfig {
    pub(crate) fn has_file_output(&self) -> bool {
        self.file.enabled || self.oauth_recovery || self.request_dump
    }

    fn resolve_and_validate(&mut self, source_dir: &Path) -> Result<(), ConfigError> {
        EnvFilter::try_new(&self.level)
            .map_err(|_| ConfigError::InvalidField("host.logging.level"))?;
        if !self.stdout && !self.has_file_output() {
            return Err(ConfigError::InvalidField("host.logging"));
        }
        if self.file.directory.as_os_str().is_empty() {
            return Err(ConfigError::InvalidField("host.logging.file.directory"));
        }
        if self.file.retention_days == 0 {
            return Err(ConfigError::InvalidField(
                "host.logging.file.retention_days",
            ));
        }
        if self.file.max_file_size_mb == 0 {
            return Err(ConfigError::InvalidField(
                "host.logging.file.max_file_size_mb",
            ));
        }
        if self.file.async_rotation && !self.file.async_compression {
            return Err(ConfigError::InvalidField(
                "host.logging.file.async_rotation",
            ));
        }
        self.file.queue_limits()?;
        if self.request_dump_retention_days == 0 {
            return Err(ConfigError::InvalidField(
                "host.logging.request_dump_retention_days",
            ));
        }
        resolve_relative_path(source_dir, &mut self.file.directory);
        Ok(())
    }
}

/// Host 文件日志配置。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileLoggingConfig {
    pub enabled: bool,
    pub directory: PathBuf,
    /// 保留旧配置的正数校验，默认 7 天；写入器不自行删除过期归档。
    #[serde(default = "default_file_retention_days")]
    pub retention_days: usize,
    pub max_file_size_mb: u64,
    /// 每个文件通道独立计算普通额度，正在写入的记录也占用额度
    #[serde(default = "default_log_queue_capacity")]
    pub queue_capacity: usize,
    #[serde(default = "default_log_queue_size_mb")]
    pub queue_size_mb: usize,
    /// 由独立线程压缩已关闭的分片
    #[serde(default)]
    pub async_compression: bool,
    /// 在归档前由独立线程按顺序同步已关闭的原始分片
    #[serde(default)]
    pub async_rotation: bool,
}

impl FileLoggingConfig {
    pub(crate) fn queue_limits(&self) -> Result<(usize, usize), ConfigError> {
        if self.queue_capacity == 0 {
            return Err(ConfigError::InvalidField(
                "host.logging.file.queue_capacity",
            ));
        }
        let bytes = self
            .queue_size_mb
            .checked_mul(1024 * 1024)
            .filter(|bytes| *bytes > 0)
            .ok_or(ConfigError::InvalidField("host.logging.file.queue_size_mb"))?;
        Ok((self.queue_capacity, bytes))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("current directory is unavailable")]
    CurrentDirectory,
    #[error("deploy/config.yaml was not found")]
    ConfigFileNotFound,
    #[error("configuration path is invalid")]
    InvalidConfigPath,
    #[error("configuration document is invalid: {path}")]
    InvalidDocument { path: PathBuf },
    #[error("configuration document {path} is missing required field {field:?}")]
    MissingField { path: PathBuf, field: String },
    #[error("configuration field is invalid: {0}")]
    InvalidField(&'static str),
    #[error("environment variable is invalid: {0}")]
    InvalidEnvironment(&'static str),
}

fn optional_environment_value(name: &'static str) -> Result<Option<String>, ConfigError> {
    match env::var(name) {
        Ok(value) if value.trim().is_empty() => Err(ConfigError::InvalidEnvironment(name)),
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(ConfigError::InvalidEnvironment(name)),
    }
}

fn discover_config_path(start: &Path) -> Result<PathBuf, ConfigError> {
    start
        .ancestors()
        .map(|directory| directory.join(CONFIG_RELATIVE_PATH))
        .find(|candidate| candidate.is_file())
        .ok_or(ConfigError::ConfigFileNotFound)
}

fn resolve_relative_path(base: &Path, path: &mut PathBuf) {
    if path.is_relative() {
        *path = base.join(&*path);
    }
}

const fn default_drain_timeout_seconds() -> u64 {
    30
}

const fn default_worker_shutdown_timeout_seconds() -> u64 {
    30
}
