//! Antigravity Provider 的装配与宿主注册门面

mod admin;
mod billing;
mod credential;
mod profile;
mod provider;
mod transport;

pub use credential::oauth::AntigravityConfig;
use gateway_admin::ports::provider::ProviderBundle;
use gateway_core::{provider_ports::ProviderStorePorts, routing::ProviderKind};
use std::{path::PathBuf, sync::Arc};

#[derive(Debug, thiserror::Error)]
#[error("Antigravity Provider 初始化失败")]
pub struct ConfigError;

pub async fn initialize(
    ports: ProviderStorePorts,
    artifact_dir: PathBuf,
    config: Option<AntigravityConfig>,
) -> Result<ProviderBundle, ConfigError> {
    let kind = ProviderKind::new("antigravity").map_err(|_| ConfigError)?;
    let oauth = match config
        .map(credential::GoogleOAuth::for_provider)
        .transpose()
    {
        Ok(oauth) => oauth,
        Err(_) => {
            tracing::warn!("Antigravity OAuth 客户端注册配置无效，已暂停该平台的账号请求");
            None
        }
    };
    let origin = match &oauth {
        Some(client) => client.resource_origin().clone(),
        None => credential::GoogleOAuth::provider_origin()?,
    };
    let release = Arc::new(profile::ReleaseService::new(
        ports.artifact_profiles(),
        artifact_dir,
    )?);
    release.restore().await;
    let credentials = Arc::new(credential::CredentialService::new(
        kind.clone(),
        &ports,
        oauth,
        release.clone(),
    ));
    let catalog = Arc::new(credential::catalog::CatalogService::new(
        kind.clone(),
        ports.accounts(),
        credentials.clone(),
        origin.clone(),
    ));
    let quota = Arc::new(credential::quota::QuotaService::new(
        kind.clone(),
        ports.accounts(),
        credentials.clone(),
        catalog.clone(),
        origin.clone(),
    ));
    let core = Arc::new(provider::AntigravityProvider::new(
        kind.clone(),
        &ports,
        credentials.clone(),
        catalog.clone(),
        quota.clone(),
        release.clone(),
        origin,
    ));
    let admin = Arc::new(admin::AntigravityAdmin {
        kind: kind.clone(),
        credentials: credentials.clone(),
        authorization: credential::AuthorizationService {
            kind,
            credentials: credentials.clone(),
            store: ports.oauth_pending(),
        },
        catalog: catalog.clone(),
        release: release.clone(),
        quota: quota.clone(),
    });
    let workers = provider::workers::contributions(credentials, catalog, release, quota)
        .map_err(|_| ConfigError)?;
    Ok(ProviderBundle {
        core,
        admin,
        workers,
    })
}
