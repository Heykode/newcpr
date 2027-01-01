use async_trait::async_trait;
use gateway_core::account::{OutboundProxy, ProviderAccountId};

use super::store::AdminStoreResult;
use crate::model::{
    MutationContext, Revision,
    proxies::{
        DeleteProxy, ImportProxyBinding, NewProxy, ProxyAccountListQuery, ProxyAccountPage,
        ProxyDeletePreview, ProxyListQuery, ProxyMutation, ProxyPage, ProxyRecord, ProxyTestResult,
        ProxyTestTargets, TargetProbeResult, UpdateProxy,
    },
};

pub const PROXY_BUSY: &str = "proxy operation";
pub const PROXY_BINDINGS: &str = "proxy bindings";
pub const PROXY_REFERENCE: &str = "proxy reference";
pub const PROXY_STALE: &str = "proxy revision";

#[async_trait]
pub trait ProxyStore: Send + Sync {
    async fn test_targets(&self) -> AdminStoreResult<ProxyTestTargets>;
    async fn replace_test_targets(
        &self,
        settings: &ProxyTestTargets,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;

    /// 在凭据交换到提交期间保护选定代理的连接配置和测试结果。
    async fn reserve_import(&self, id: &str) -> AdminStoreResult<ProxyImportReservation> {
        self.reserve_import_pair(id, None).await
    }
    async fn reserve_import_pair(
        &self,
        id: &str,
        additional: Option<&str>,
    ) -> AdminStoreResult<ProxyImportReservation>;
    async fn list(&self, query: ProxyListQuery) -> AdminStoreResult<ProxyPage>;
    async fn list_accounts(
        &self,
        query: ProxyAccountListQuery,
    ) -> AdminStoreResult<ProxyAccountPage>;
    async fn get(&self, id: &str) -> AdminStoreResult<ProxyRecord>;
    /// 仅在账号仍绑定指定代理时解除关联，并清除账号保存的连接地址。
    async fn remove_account(
        &self,
        proxy_id: &str,
        account_id: &ProviderAccountId,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;
    async fn create(
        &self,
        command: NewProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation>;
    async fn update(
        &self,
        command: UpdateProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation>;
    async fn preview_delete(&self, ids: &[String]) -> AdminStoreResult<ProxyDeletePreview>;
    async fn delete_checked(
        &self,
        command: &DeleteProxy,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision>;
    async fn delete(
        &self,
        id: &str,
        revision: Revision,
        context: &MutationContext,
    ) -> AdminStoreResult<Revision> {
        self.delete_checked(
            &DeleteProxy {
                id: id.to_owned(),
                revision,
                binding_snapshot: None,
            },
            context,
        )
        .await
    }
    async fn record_test(
        &self,
        id: &str,
        revision: Revision,
        result: ProxyTestResult,
        context: &MutationContext,
    ) -> AdminStoreResult<ProxyMutation>;
}

/// 离开作用域时释放保护，错误返回和请求取消也遵循相同规则。
pub trait ProxyImportGuard: Send + Sync {}

pub struct ProxyImportReservation {
    pub binding: ImportProxyBinding,
    pub additional: Option<ImportProxyBinding>,
    pub guard: Box<dyn ProxyImportGuard>,
}

#[derive(Clone, Copy)]
pub enum ProbeRoute<'a> {
    Direct,
    Deployment,
    Proxy(&'a OutboundProxy),
}

#[async_trait]
pub trait ProxyProbe: Send + Sync {
    async fn test_target(&self, proxy: &OutboundProxy, endpoint: &str) -> TargetProbeResult;
    async fn test(&self, proxy: ProbeRoute<'_>, detect_location: bool) -> ProxyTestResult;

    async fn test_direct(&self) -> Option<ProxyTestResult> {
        None
    }
}
