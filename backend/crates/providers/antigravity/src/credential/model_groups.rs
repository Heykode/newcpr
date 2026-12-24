//! 从上游分组声明提取展示名、档位顺序及实际存在的成员

use crate::transport::Catalog;
use gateway_core::{
    account::AccountCatalogObservation,
    routing::{
        ModelCapabilities, ModelPresentation, ProviderModelCapabilities, ReasoningModelVariant,
        UpstreamModelId,
    },
};
use serde_json::Value;
use std::collections::{BTreeMap, btree_map::Entry};

#[derive(Default)]
pub(super) struct ModelGroup {
    display_name: Option<String>,
    efforts: Vec<String>,
    pub(super) variants: BTreeMap<String, ReasoningModelVariant>,
}

impl ModelGroup {
    pub(super) fn into_model(
        self,
        model: UpstreamModelId,
        capabilities: ModelCapabilities,
    ) -> ProviderModelCapabilities {
        let default = self
            .efforts
            .iter()
            .find(|level| *level == "medium")
            .or_else(|| self.efforts.first())
            .cloned();
        let presentation =
            ModelPresentation::new(self.display_name, None).with_reasoning(default, self.efforts);
        ProviderModelCapabilities::new(model, capabilities.with_reasoning_variants(self.variants))
            .with_presentation(presentation)
    }
}

pub(super) fn collect(
    groups: &mut BTreeMap<UpstreamModelId, ModelGroup>,
    catalog: &Catalog,
    accounts: &[AccountCatalogObservation],
) {
    if let Some(declarations) = catalog
        .metadata
        .get("groupedModels")
        .and_then(Value::as_object)
    {
        for (group, description) in declarations {
            let Some(levels) = description["supportedThinkingLevels"].as_array() else {
                continue;
            };
            for level in levels {
                let Some(suffix) = level["thinkingSuffix"].as_str() else {
                    continue;
                };
                if !suffix
                    .split('-')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
                {
                    continue;
                }
                // Cloud Code 的档位声明只在同一份目录包含对应型号时生效
                let level = suffix.to_ascii_lowercase();
                let target = format!("{group}-{level}");
                if catalog.models.contains_key(&target) {
                    record(groups, accounts, group, level, target);
                    if let Ok(id) = UpstreamModelId::new(group)
                        && let Some(entry) = groups.get_mut(&id)
                        && entry.display_name.is_none()
                    {
                        entry.display_name = description["displayName"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                    }
                }
            }
        }
    } else if catalog.metadata.contains_key("agySurfaceConfig") {
        // AICode 直接指定体验 ID，不能用模型支持的档位推测体验名称
        let order = catalog.discovery_order().unwrap_or_default();
        let mut experiences: Vec<_> = catalog.models.iter().collect();
        experiences.sort_by_key(|(id, _)| order.get(*id).copied().unwrap_or(usize::MAX));
        for (experience, model) in experiences {
            if let Some(group) = model.0.get("modelId").and_then(Value::as_str)
                && group != experience
                && let Some(level) = model.thinking_level()
            {
                record(
                    groups,
                    accounts,
                    group,
                    level.to_ascii_lowercase(),
                    experience.clone(),
                );
                // 组名只读同一目录声明的基础模型，不用某一档的体验名替代。
                if let Ok(id) = UpstreamModelId::new(group)
                    && let Some(entry) = groups.get_mut(&id)
                    && entry.display_name.is_none()
                {
                    entry.display_name = catalog
                        .metadata
                        .get("availableModels")
                        .and_then(Value::as_array)
                        .and_then(|models| models.iter().find(|base| base["modelId"] == group))
                        .and_then(|base| base["displayName"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
            }
        }
    }
}

fn record(
    groups: &mut BTreeMap<UpstreamModelId, ModelGroup>,
    accounts: &[AccountCatalogObservation],
    group: &str,
    level: String,
    target: String,
) {
    let (Ok(group), Ok(model)) = (UpstreamModelId::new(group), UpstreamModelId::new(target)) else {
        return;
    };
    // 同组同档位可能对应不同型号，只合并确认了当前目标的来源账号
    let group = groups.entry(group).or_default();
    if !group.variants.contains_key(&level) {
        group.efforts.push(level.clone());
    }
    let variant = match group.variants.entry(level) {
        Entry::Vacant(entry) => entry.insert(ReasoningModelVariant {
            model,
            accounts: Default::default(),
        }),
        Entry::Occupied(entry) if entry.get().model == model => entry.into_mut(),
        Entry::Occupied(mut entry) => {
            // 每档只有一个目标，按最小来源账号 ID 稳定选择，不依赖 Store 返回顺序
            let first = accounts.iter().map(|account| &account.account_id).min();
            if first >= entry.get().accounts.first() {
                return;
            }
            entry.insert(ReasoningModelVariant {
                model,
                accounts: Default::default(),
            });
            entry.into_mut()
        }
    };
    variant
        .accounts
        .extend(accounts.iter().map(|account| account.account_id.clone()));
}
