//! 请求认证时冻结的账号范围与目录，不依赖路由选择器。

use super::{AccountModelAccess, FastMode, GroupFeature, GroupPermissions, ProviderAccountId};
use crate::identity::ProviderKind;
use crate::validation::{IdentifierError, RoutingError};
use indexmap::IndexMap;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

/// `account_groups.id` 的核心值对象。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountGroupId(String);

impl AccountGroupId {
    /// 校验并创建账号分组 ID。
    pub fn new(value: impl Into<String>) -> Result<Self, IdentifierError> {
        let value = value.into();
        let Some(suffix) = value.strip_prefix("grp_") else {
            return Err(IdentifierError::MissingPrefix { expected: "grp_" });
        };
        if suffix.len() != 32
            || !suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(IdentifierError::InvalidFormat);
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountGroupId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// 快照中一个账号的 Provider 与分组归属。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeAccount {
    provider_kind: ProviderKind,
    authentication_kind: String,
    group_ids: Arc<BTreeSet<AccountGroupId>>,
    model_access: super::AccountModelAccess,
    excel_models: BTreeSet<String>,
}

impl RuntimeAccount {
    #[must_use]
    pub fn new(provider_kind: ProviderKind, group_ids: BTreeSet<AccountGroupId>) -> Self {
        Self {
            provider_kind,
            authentication_kind: String::new(),
            group_ids: Arc::new(group_ids),
            model_access: super::AccountModelAccess::all(),
            excel_models: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn with_authentication_kind(mut self, kind: impl Into<String>) -> Self {
        self.authentication_kind = kind.into();
        self
    }

    pub fn authentication_kind(&self) -> &str {
        &self.authentication_kind
    }

    #[must_use]
    pub fn with_excel_models(mut self, models: BTreeSet<String>) -> Self {
        self.excel_models = models;
        self
    }

    pub const fn excel_models(&self) -> &BTreeSet<String> {
        &self.excel_models
    }

    pub fn uses_native_upstream(&self, model: &str) -> bool {
        !self.excel_models.contains(model)
    }

    #[must_use]
    pub fn with_model_access(mut self, model_access: super::AccountModelAccess) -> Self {
        self.model_access = model_access;
        self
    }

    #[must_use]
    pub const fn model_access(&self) -> &super::AccountModelAccess {
        &self.model_access
    }

    #[must_use]
    pub const fn provider_kind(&self) -> &ProviderKind {
        &self.provider_kind
    }

    #[must_use]
    pub fn group_ids(&self) -> &BTreeSet<AccountGroupId> {
        &self.group_ids
    }
}

/// 全快照共享的账号、Provider 与分组反向索引。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeAccountDirectory {
    pub schedules: super::duty::AccountSchedules,
    // 从有序输入一次性构造，冻结后保留原遍历顺序并支持按 ID 常数期望时间查找
    accounts: IndexMap<ProviderAccountId, RuntimeAccount>,
    providers_with_accounts: BTreeSet<ProviderKind>,
    providers_by_group: BTreeMap<AccountGroupId, BTreeSet<ProviderKind>>,
    group_model_access: BTreeMap<AccountGroupId, AccountModelAccess>,
    group_fast_modes: BTreeMap<AccountGroupId, FastMode>,
    group_permissions: BTreeMap<AccountGroupId, GroupPermissions>,
}

impl RuntimeAccountDirectory {
    #[must_use]
    pub fn new(accounts: BTreeMap<ProviderAccountId, RuntimeAccount>) -> Self {
        let mut providers_with_accounts = BTreeSet::new();
        let mut providers_by_group = BTreeMap::<AccountGroupId, BTreeSet<ProviderKind>>::new();
        for account in accounts.values() {
            providers_with_accounts.insert(account.provider_kind.clone());
            for group_id in account.group_ids.iter() {
                providers_by_group
                    .entry(group_id.clone())
                    .or_default()
                    .insert(account.provider_kind.clone());
            }
        }
        Self {
            schedules: Default::default(),
            accounts: accounts.into_iter().collect(),
            providers_with_accounts,
            providers_by_group,
            group_model_access: BTreeMap::new(),
            group_fast_modes: BTreeMap::new(),
            group_permissions: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_group_model_access(
        mut self,
        policies: BTreeMap<AccountGroupId, AccountModelAccess>,
    ) -> Self {
        self.group_model_access = policies;
        self
    }

    #[must_use]
    pub fn with_schedules(mut self, schedules: super::duty::AccountSchedules) -> Self {
        self.schedules = schedules;
        self
    }

    #[must_use]
    pub fn with_group_fast_modes(mut self, policies: BTreeMap<AccountGroupId, FastMode>) -> Self {
        self.group_fast_modes = policies;
        self
    }

    #[must_use]
    pub fn with_group_permissions(
        mut self,
        policies: BTreeMap<AccountGroupId, GroupPermissions>,
    ) -> Self {
        self.group_permissions = policies;
        self
    }

    fn permissions_for(&self, group: &AccountGroupId) -> GroupPermissions {
        self.group_permissions
            .get(group)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn accounts_in_group(
        &self,
        group: &AccountGroupId,
    ) -> impl Iterator<Item = (&ProviderAccountId, &RuntimeAccount)> {
        self.accounts
            .iter()
            .filter(move |(_, account)| account.group_ids.contains(group))
    }

    #[must_use]
    pub fn account(&self, account_id: &ProviderAccountId) -> Option<&RuntimeAccount> {
        self.accounts.get(account_id)
    }

    #[must_use]
    pub fn providers_with_accounts(&self) -> &BTreeSet<ProviderKind> {
        &self.providers_with_accounts
    }

    #[must_use]
    pub fn providers_for_groups<'a>(
        &self,
        group_ids: impl IntoIterator<Item = &'a AccountGroupId>,
    ) -> BTreeSet<ProviderKind> {
        group_ids
            .into_iter()
            .filter_map(|group_id| self.providers_by_group.get(group_id))
            .flatten()
            .cloned()
            .collect()
    }
}

/// 历史请求保存的账号范围种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRoutingScopeKind {
    All,
    Groups,
}

impl AccountRoutingScopeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Groups => "groups",
        }
    }
}

/// 请求开始时冻结的分组 ID 与名称。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingGroupSnapshot {
    id: AccountGroupId,
    name: String,
}

impl RoutingGroupSnapshot {
    #[must_use]
    pub fn new(id: AccountGroupId, name: String) -> Self {
        Self { id, name }
    }

    #[must_use]
    pub const fn id(&self) -> &AccountGroupId {
        &self.id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// 请求历史所需的完整、稳定账号范围快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRoutingSnapshot {
    kind: AccountRoutingScopeKind,
    groups: Arc<[RoutingGroupSnapshot]>,
}

impl AccountRoutingSnapshot {
    #[must_use]
    pub fn all() -> Self {
        Self {
            kind: AccountRoutingScopeKind::All,
            groups: Arc::from([]),
        }
    }

    #[must_use]
    pub fn groups(groups: Vec<RoutingGroupSnapshot>) -> Self {
        Self {
            kind: AccountRoutingScopeKind::Groups,
            groups: Arc::from(groups),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> AccountRoutingScopeKind {
        self.kind
    }

    #[must_use]
    pub fn groups_snapshot(&self) -> &[RoutingGroupSnapshot] {
        &self.groups
    }
}

/// Key 持久 binding 编译出的账号权限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientRoutingScope {
    AllAccounts,
    Restricted {
        bound_groups: Arc<[RoutingGroupSnapshot]>,
        enabled_group_ids: Arc<BTreeSet<AccountGroupId>>,
        provider_kinds: Arc<BTreeSet<ProviderKind>>,
    },
}

impl ClientRoutingScope {
    #[must_use]
    pub fn all_accounts() -> Self {
        Self::AllAccounts
    }

    pub fn restricted(
        bound_groups: Vec<RoutingGroupSnapshot>,
        enabled_group_ids: BTreeSet<AccountGroupId>,
        provider_kinds: BTreeSet<ProviderKind>,
    ) -> Result<Self, RoutingError> {
        if bound_groups.is_empty() {
            return Err(RoutingError::InvalidAccountScope);
        }
        Ok(Self::Restricted {
            bound_groups: Arc::from(bound_groups),
            enabled_group_ids: Arc::new(enabled_group_ids),
            provider_kinds: Arc::new(provider_kinds),
        })
    }
}

/// 一次认证随 RuntimeSnapshot 冻结的账号目录与 Key 权限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenAccountScope {
    request_profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    permissions: GroupPermissions,
    common_permissions: GroupPermissions,
    directory: Arc<RuntimeAccountDirectory>,
    client_scope: ClientRoutingScope,
    // 功能只收窄当次请求，不能改变用于判断会话失权的 Key 启用组。
    request_group_ids: Option<Arc<BTreeSet<AccountGroupId>>>,
    fast_mode_override: Option<FastMode>,
    quality_model_account: Option<ProviderAccountId>,
    restricted_accounts: Option<Arc<BTreeSet<ProviderAccountId>>>,
    catalog_providers: Option<Arc<BTreeSet<ProviderKind>>>,
}

impl FrozenAccountScope {
    /// 快照目录由全部 Key 共享。只比较当前授权范围，但不能只看分组权限的并集。
    pub(crate) fn matches_admission(&self, other: &Self) -> bool {
        if self.client_scope != other.client_scope
            || self.request_profiles != other.request_profiles
            || self.permissions != other.permissions
            || self.common_permissions != other.common_permissions
            || self.request_group_ids != other.request_group_ids
            || self.fast_mode_override != other.fast_mode_override
            || self.quality_model_account != other.quality_model_account
            || self.restricted_accounts != other.restricted_accounts
            || self.catalog_providers != other.catalog_providers
        {
            return false;
        }
        let (current, prior) = (&self.directory, &other.directory);
        if Arc::ptr_eq(current, prior) {
            return true;
        }
        if let ClientRoutingScope::Restricted {
            enabled_group_ids, ..
        } = &self.client_scope
            && enabled_group_ids.iter().any(|id| {
                current.permissions_for(id) != prior.permissions_for(id)
                    || current.group_model_access.get(id) != prior.group_model_access.get(id)
                    || current.group_fast_modes.get(id) != prior.group_fast_modes.get(id)
            })
        {
            return false;
        }
        let (now, old) = (&current.schedules, &prior.schedules);
        if !self.admission_accounts().eq(other.admission_accounts()) {
            return false;
        }
        now == old
            || (now.policy == old.policy
                && now.timezone == old.timezone
                && self.admission_accounts().all(|(id, account)| {
                    // 账号在未绑定组的排班也可能影响其接单资格。
                    now.accounts.get(id.as_str()) == old.accounts.get(id.as_str())
                        && account.group_ids().iter().all(|group| {
                            now.groups.get(group.as_str()) == old.groups.get(group.as_str())
                        })
                }))
    }

    fn admission_accounts(&self) -> impl Iterator<Item = (&ProviderAccountId, &RuntimeAccount)> {
        self.directory.accounts.iter().filter(|(_, account)| {
            self.request_group_ids
                .as_ref()
                .is_none_or(|groups| !account.group_ids().is_disjoint(groups))
        })
    }

    pub(crate) fn excluding_provider(&self, provider: &ProviderKind) -> Self {
        let mut scope = self.clone();
        // 目录过滤只复制平台集合；请求选路仍持有原始权限与同一份账号目录。
        let mut kinds = self.provider_kinds().clone();
        kinds.remove(provider);
        scope.catalog_providers = Some(Arc::new(kinds));
        scope
    }

    #[must_use]
    pub fn restricted_to_accounts(&self, accounts: &BTreeSet<ProviderAccountId>) -> Self {
        let mut scope = self.clone();
        scope.restricted_accounts = Some(Arc::new(
            accounts
                .iter()
                .filter(|id| self.allows(id))
                .cloned()
                .collect(),
        ));
        scope
    }

    pub(crate) fn exclude_accounts(
        &mut self,
        accounts: impl IntoIterator<Item = ProviderAccountId>,
    ) {
        let excluded: BTreeSet<_> = accounts.into_iter().collect();
        self.restricted_accounts = Some(Arc::new(
            self.allowed_account_ids()
                .filter(|id| !excluded.contains(*id))
                .cloned()
                .collect(),
        ));
    }

    #[must_use]
    pub fn account_count_upper_bound(&self) -> usize {
        self.restricted_accounts
            .as_ref()
            .map_or_else(|| self.directory.accounts.len(), |accounts| accounts.len())
    }

    /// Enumerate the accounts actually authorized by the frozen scope.
    pub fn allowed_account_ids(&self) -> impl Iterator<Item = &ProviderAccountId> {
        let restricted = self.restricted_accounts.as_deref();
        let all = restricted.is_none().then(|| self.directory.accounts.keys());
        restricted
            .into_iter()
            .flatten()
            .chain(all.into_iter().flatten())
            .filter(|id| self.allows(id))
    }

    #[must_use]
    pub fn with_request_profiles(
        mut self,
        profiles: BTreeMap<ProviderKind, crate::account::OpaqueProviderData>,
    ) -> Self {
        self.request_profiles = profiles;
        self
    }

    pub fn request_profiles(&self) -> &BTreeMap<ProviderKind, crate::account::OpaqueProviderData> {
        &self.request_profiles
    }

    #[must_use]
    pub const fn with_permissions(mut self, permissions: crate::account::GroupPermissions) -> Self {
        self.permissions.restrict(permissions);
        self.common_permissions.restrict(permissions);
        self
    }
    #[must_use]
    pub const fn with_image_generation(mut self, allowed: bool) -> Self {
        self.permissions.image_generation &= allowed;
        self.common_permissions.image_generation &= allowed;
        self
    }
    pub const fn permissions(&self) -> crate::account::GroupPermissions {
        self.permissions
    }
    #[must_use]
    pub const fn common_permissions(&self) -> GroupPermissions {
        self.common_permissions
    }

    /// 同一次请求逐项收窄启用分组，保留原始绑定用于历史记录。
    pub fn for_feature(&self, feature: GroupFeature) -> Result<Self, GroupFeature> {
        if !self.permissions.allows(feature) {
            return Err(feature);
        }
        let mut scope = self.clone();
        if !self.common_permissions.allows(feature)
            && let Some(groups) = &mut scope.request_group_ids
        {
            let ids = Arc::make_mut(groups);
            ids.retain(|id| self.directory.permissions_for(id).allows(feature));
            let providers = self.directory.providers_for_groups(ids.iter());
            scope.catalog_providers = Some(Arc::new(
                self.provider_kinds()
                    .intersection(&providers)
                    .cloned()
                    .collect(),
            ));
            let (mut any, mut all) = GroupPermissions::aggregate(
                ids.iter().map(|id| self.directory.permissions_for(id)),
            );
            any.restrict(self.permissions);
            all.restrict(self.permissions);
            scope.permissions = any;
            scope.common_permissions = all;
        }
        Ok(scope)
    }

    pub(crate) fn needs_generation_filter(&self) -> bool {
        !self.common_permissions.image_generation || !self.common_permissions.subagents
    }

    pub const fn allows_image_generation(&self) -> bool {
        self.permissions.image_generation
    }

    #[must_use]
    pub const fn allows_subagents(&self) -> bool {
        self.permissions.subagents
    }

    /// 与 Key 授权范围一同冻结；具体字段只由对应 Provider 解释
    #[must_use]
    pub fn new(directory: Arc<RuntimeAccountDirectory>, client_scope: ClientRoutingScope) -> Self {
        let request_group_ids = match &client_scope {
            ClientRoutingScope::AllAccounts => None,
            ClientRoutingScope::Restricted {
                enabled_group_ids, ..
            } => Some(Arc::clone(enabled_group_ids)),
        };
        let (permissions, common_permissions) = match &client_scope {
            ClientRoutingScope::AllAccounts => {
                (GroupPermissions::default(), GroupPermissions::default())
            }
            ClientRoutingScope::Restricted {
                enabled_group_ids, ..
            } => GroupPermissions::aggregate(
                enabled_group_ids
                    .iter()
                    .map(|id| directory.permissions_for(id)),
            ),
        };
        Self {
            directory,
            request_profiles: BTreeMap::new(),
            permissions,
            common_permissions,
            client_scope,
            request_group_ids,
            fast_mode_override: None,
            quality_model_account: None,
            restricted_accounts: None,
            catalog_providers: None,
        }
    }

    #[must_use]
    pub const fn with_subagents(mut self, allowed: bool) -> Self {
        self.permissions.subagents &= allowed;
        self.common_permissions.subagents &= allowed;
        self
    }

    /// 显式请求覆盖独立于分组策略；None 表示按选中账号的有效分组计算
    #[must_use]
    pub const fn with_fast_mode_override(mut self, fast_mode: Option<FastMode>) -> Self {
        self.fast_mode_override = fast_mode;
        self
    }

    #[must_use]
    pub const fn fast_mode_override(&self) -> Option<FastMode> {
        self.fast_mode_override
    }

    /// 只合并当前 Key 授权该账号与模型的启用分组，换号仍使用同一冻结目录
    #[must_use]
    pub fn fast_mode_for_account(
        &self,
        account_id: &ProviderAccountId,
        upstream_model: &str,
    ) -> FastMode {
        if let Some(mode) = self.fast_mode_override {
            return mode;
        }
        let Some(account) = self.directory.account(account_id) else {
            return FastMode::Default;
        };
        self.matching_groups(account, |access| access.allows(upstream_model))
            .filter_map(|id| self.directory.group_fast_modes.get(id))
            .fold(FastMode::Default, |mode, other| mode.merge(*other))
    }

    /// Only the trusted fixed-account quality entry may ignore local model policy.
    /// The account must still exist in the original scope; directory policy is unchanged.
    pub(crate) fn for_quality_check(&self, account_id: ProviderAccountId) -> Self {
        let mut scope = self.clone();
        scope.quality_model_account = Some(account_id);
        scope
    }

    /// 只判断目录中账号是否已离开所有授权组；不能用于请求准入。
    #[must_use]
    pub fn excluded_by_client_groups(&self, account_id: &ProviderAccountId) -> bool {
        let ClientRoutingScope::Restricted {
            enabled_group_ids, ..
        } = &self.client_scope
        else {
            return false;
        };
        self.directory
            .account(account_id)
            .is_some_and(|account| account.group_ids().is_disjoint(enabled_group_ids))
    }

    #[must_use]
    pub fn allows(&self, account_id: &ProviderAccountId) -> bool {
        self.allows_with_policy(account_id, |_| true)
    }

    fn allows_with_policy(
        &self,
        account_id: &ProviderAccountId,
        accepts: impl Fn(&AccountModelAccess) -> bool,
    ) -> bool {
        if self
            .restricted_accounts
            .as_ref()
            .is_some_and(|accounts| !accounts.contains(account_id))
        {
            return false;
        }
        let Some(account) = self.directory.account(account_id) else {
            return false;
        };
        if self
            .catalog_providers
            .as_ref()
            .is_some_and(|providers| !providers.contains(account.provider_kind()))
        {
            return false;
        }
        if self.quality_model_account.as_ref() != Some(account_id)
            && !accepts(account.model_access())
        {
            return false;
        }
        match &self.client_scope {
            ClientRoutingScope::AllAccounts => true,
            ClientRoutingScope::Restricted { .. } => {
                self.matching_groups(account, accepts).next().is_some()
            }
        }
    }

    fn matching_groups<'a>(
        &'a self,
        account: &'a RuntimeAccount,
        accepts: impl Fn(&AccountModelAccess) -> bool + 'a,
    ) -> impl Iterator<Item = &'a AccountGroupId> {
        let enabled = self.request_group_ids.as_deref();
        account.group_ids().iter().filter(move |id| {
            enabled.is_some_and(|groups| groups.contains(*id))
                && self
                    .directory
                    .group_model_access
                    .get(*id)
                    .is_none_or(&accepts)
        })
    }

    #[must_use]
    pub fn allows_model(&self, account_id: &ProviderAccountId, upstream_model: &str) -> bool {
        self.allows_with_policy(account_id, |access| access.allows(upstream_model))
    }

    /// 不猜测原生端点的默认模型，账号与授权它的分组均须允许任意模型
    #[must_use]
    pub fn allows_unidentified_model(&self, account_id: &ProviderAccountId) -> bool {
        self.allows_with_policy(account_id, |access| access.allows_optional_model(None))
    }

    /// 同一个账号和授权该账号的同一个分组须同时允许请求型号和实际执行型号
    pub(crate) fn allows_model_pair(
        &self,
        account: &ProviderAccountId,
        requested: &str,
        actual: &str,
    ) -> bool {
        self.allows_with_policy(account, |access| {
            access.allows(requested) && access.allows(actual)
        })
    }

    /// 只报告所有已启用绑定分组均明确拒绝模型的情况，空池沿用原路由错误
    #[must_use]
    pub fn groups_deny_model(&self, upstream_model: Option<&str>) -> bool {
        let Some(enabled_group_ids) = &self.request_group_ids else {
            return false;
        };
        !enabled_group_ids.is_empty()
            && enabled_group_ids.iter().all(|id| {
                self.directory
                    .group_model_access
                    .get(id)
                    .is_some_and(|access| !access.allows_optional_model(upstream_model))
            })
    }

    /// 目录按整个授权账号池过滤，不能只看用于获取元数据的账号政策。
    #[must_use]
    pub fn allows_provider_model(&self, provider: &ProviderKind, upstream_model: &str) -> bool {
        self.directory.accounts.iter().any(|(id, account)| {
            account.provider_kind() == provider && self.allows_model(id, upstream_model)
        })
    }

    #[must_use]
    pub fn provider_kinds(&self) -> &BTreeSet<ProviderKind> {
        if let Some(providers) = &self.catalog_providers {
            return providers;
        }
        match &self.client_scope {
            ClientRoutingScope::AllAccounts => self.directory.providers_with_accounts(),
            ClientRoutingScope::Restricted { provider_kinds, .. } => provider_kinds,
        }
    }

    #[must_use]
    pub fn routing_snapshot(&self) -> AccountRoutingSnapshot {
        match &self.client_scope {
            ClientRoutingScope::AllAccounts => AccountRoutingSnapshot::all(),
            ClientRoutingScope::Restricted { bound_groups, .. } => {
                AccountRoutingSnapshot::groups(bound_groups.to_vec())
            }
        }
    }

    #[must_use]
    pub const fn directory(&self) -> &Arc<RuntimeAccountDirectory> {
        &self.directory
    }
}
