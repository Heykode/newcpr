//! OpenAI quota 文档的规范化 map 与上游 `/usage` 输入适配。

use std::collections::BTreeMap;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use gateway_core::account::QuotaObservation;
use gateway_protocol::openai::events::{RateLimitDetails, RateLimitKeySource};
use serde_json::{Map, Value};

pub(super) const DEFAULT_CODEX_LIMIT_ID: &str = "codex";
pub(super) const RATE_LIMITS_BY_LIMIT_ID: &str = "rate_limits_by_limit_id";
const GENERAL_OBSERVED_AT_FIELD: &str = "_cpr_general_observed_at";
pub(super) const PASSIVE_CREDITS_AT: &str = "_cpr_passive_credits_at";
pub(super) const PASSIVE_REASON_AT: &str = "_cpr_passive_limit_reason_at";
pub(super) const PASSIVE_SPEND_AT: &str = "_cpr_passive_spend_at";
pub(super) const PASSIVE_OVERAGE_AT: &str = "_cpr_passive_overage_at";

// 仅当通用桶落后于整份快照时单独记时，旧快照沿用原观测时间，null 表示尚未收到通用桶
pub(super) fn general_observed_at(observation: &QuotaObservation) -> Option<SystemTime> {
    match observation
        .quota
        .expose_to_provider()
        .get(GENERAL_OBSERVED_AT_FIELD)
    {
        Some(Value::Null) => None,
        Some(Value::String(at)) => Some(
            at.parse::<DateTime<Utc>>()
                .map(SystemTime::from)
                .unwrap_or(observation.observed_at),
        ),
        _ => Some(observation.observed_at),
    }
}

pub(super) fn record_general_time(
    document: &mut Map<String, Value>,
    observed_at: SystemTime,
    general_at: Option<SystemTime>,
) {
    if general_at == Some(observed_at) {
        document.remove(GENERAL_OBSERVED_AT_FIELD);
    } else {
        document.insert(
            GENERAL_OBSERVED_AT_FIELD.into(),
            serde_json::json!(general_at.map(DateTime::<Utc>::from)),
        );
    }
}

pub(super) fn can_merge_delayed_general(current: &QuotaObservation, at: SystemTime) -> bool {
    at < current.observed_at
        && general_observed_at(current).is_none_or(|previous| at > previous)
        && current
            .state
            .observed_at()
            .is_none_or(|previous| at > previous)
}

/// 迟到的刷新只补通用窗口及未被更新的点数事实，不覆盖套餐和具名桶。
pub(super) fn merge_delayed_usage(
    current: QuotaObservation,
    mut usage: Map<String, Value>,
    observed_at: SystemTime,
) -> Option<Map<String, Value>> {
    let mut buckets = RateLimitSnapshotsByLimitId::take_from_document(&mut usage);
    let general = buckets.snapshots.remove(DEFAULT_CODEX_LIMIT_ID)?;
    let mut document = current.quota.into_inner();
    let mut previous = RateLimitSnapshotsByLimitId::take_from_document(&mut document);
    previous
        .snapshots
        .insert(DEFAULT_CODEX_LIMIT_ID.into(), general);
    previous.write_to_document(&mut document);
    merge_credit_facts(&mut document, usage, observed_at);
    Some(document)
}

fn merge_credit_facts(
    document: &mut Map<String, Value>,
    mut usage: Map<String, Value>,
    observed_at: SystemTime,
) {
    // 点数、限制原因和两种支出限制可以分别上报，不能用整份文档的时间判断新旧。
    let newer = |key: &str| {
        document
            .get(key)
            .and_then(Value::as_str)
            .and_then(|time| time.parse::<DateTime<Utc>>().ok())
            .is_some_and(|time| SystemTime::from(time) >= observed_at)
    };
    let keep_credits = newer(PASSIVE_CREDITS_AT);
    let keep_reason = newer(PASSIVE_REASON_AT);
    let keep_spend = newer(PASSIVE_SPEND_AT);
    let keep_overage = newer(PASSIVE_OVERAGE_AT);
    let overage = if keep_overage { &*document } else { &usage }
        .get("credits")
        .and_then(|credits| credits.get("overage_limit_reached"))
        .cloned();
    if !keep_overage {
        document.remove(PASSIVE_OVERAGE_AT);
    }
    for (field, clock, keep) in [
        ("credits", PASSIVE_CREDITS_AT, keep_credits),
        ("rate_limit_reached_type", PASSIVE_REASON_AT, keep_reason),
        ("spend_control", PASSIVE_SPEND_AT, keep_spend),
    ] {
        if keep {
            continue;
        }
        document.remove(clock);
        if let Some(value) = usage.remove(field) {
            document.insert(field.into(), value);
        } else {
            document.remove(field);
        }
    }
    // 仅当余额和超额限制来自不同观测时，修正嵌套字段。
    if keep_credits != keep_overage {
        if let Some(limit) = overage {
            let credits = document.entry("credits").or_insert(Value::Null);
            if !credits.is_object() {
                *credits = Value::Object(Map::new());
            }
            credits["overage_limit_reached"] = limit;
        } else if let Some(credits) = document.get_mut("credits").and_then(Value::as_object_mut) {
            credits.remove("overage_limit_reached");
        }
    }
}

/// 官方新协议的多桶视图：每个 `limit_id` 对应一个独立快照。
#[derive(Debug, Default)]
pub(super) struct RateLimitSnapshotsByLimitId {
    snapshots: BTreeMap<String, Map<String, Value>>,
}

impl RateLimitSnapshotsByLimitId {
    /// 接收上游 `/usage` 形状或已经规范化的 map；输出始终只保留 map。
    pub(super) fn take_from_document(quota: &mut Map<String, Value>) -> Self {
        let mut result = Self::default();

        if let Some(by_limit_id) = quota
            .remove(RATE_LIMITS_BY_LIMIT_ID)
            .and_then(|value| value.as_object().cloned())
        {
            for (raw_limit_id, value) in by_limit_id {
                let Some(limit_id) = normalize_limit_id(&raw_limit_id) else {
                    continue;
                };
                let mut snapshot = snapshot_object(value);
                snapshot.insert("limit_id".to_owned(), Value::String(limit_id.clone()));
                result.snapshots.insert(limit_id, snapshot);
            }
        }

        if let Some(rate_limit) = quota.remove("rate_limit") {
            result.insert_usage_snapshot(DEFAULT_CODEX_LIMIT_ID, None, rate_limit);
        }
        if let Some(rate_limit) = quota.remove("code_review_rate_limit") {
            result.insert_usage_snapshot("code_review", Some("code_review"), rate_limit);
        }

        let additional = quota
            .remove("additional_rate_limits")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        for (index, value) in additional.into_iter().enumerate() {
            let Value::Object(mut item) = value else {
                result.insert_usage_snapshot(&format!("additional_{index}"), None, value);
                continue;
            };
            let limit_id = item_limit_id(&item).unwrap_or_else(|| format!("additional_{index}"));
            let limit_name = item
                .get("limit_name")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let rate_limit = item.remove("rate_limit").unwrap_or(Value::Null);
            result.insert_usage_snapshot(&limit_id, limit_name.as_deref(), rate_limit);
        }
        result
    }

    fn insert_usage_snapshot(
        &mut self,
        limit_id: &str,
        limit_name: Option<&str>,
        rate_limit: Value,
    ) {
        let Some(limit_id) = normalize_limit_id(limit_id) else {
            return;
        };
        let mut snapshot = snapshot_object(rate_limit);
        snapshot.insert("limit_id".to_owned(), Value::String(limit_id.clone()));
        if let Some(limit_name) = limit_name {
            snapshot.insert(
                "limit_name".to_owned(),
                Value::String(limit_name.to_owned()),
            );
        }
        // map 协议中一个 ID 只能有一个快照；规范化 map 与顶层账号桶优先。
        self.snapshots.entry(limit_id).or_insert(snapshot);
    }

    pub(super) fn upsert(
        &mut self,
        limit_id: &str,
        details: &RateLimitDetails,
        rate_limit: Map<String, Value>,
    ) {
        let mut snapshot = self.snapshots.remove(limit_id).unwrap_or_default();
        for field in [
            "allowed",
            "limit_reached",
            "primary_window",
            "secondary_window",
        ] {
            snapshot.remove(field);
        }
        snapshot.extend(rate_limit);
        snapshot.insert("limit_id".to_owned(), Value::String(limit_id.to_owned()));
        if let Some(name) = details.limit_name.as_ref() {
            snapshot.insert("limit_name".to_owned(), Value::String(name.clone()));
        }
        self.snapshots.insert(limit_id.to_owned(), snapshot);
    }

    /// 把 wire 观察解析到稳定 `limit_id`。
    ///
    /// WebSocket 的 `additional_rate_limits` 可能只返回可读名称；这时只接受
    /// `/usage` 或 HTTP headers 已建立的唯一名称映射。无法唯一解析就不落库，
    /// 避免凭名称猜 ID 或污染默认 `codex` 桶。
    pub(super) fn resolve_limit_id(&self, details: &RateLimitDetails) -> Option<String> {
        if details.key_source == RateLimitKeySource::LimitId {
            return normalize_limit_id(&details.limit_id);
        }

        let limit_name = details.limit_name.as_deref()?.trim();
        let mut matches = self
            .snapshots
            .iter()
            .filter(|(_, snapshot)| {
                snapshot
                    .get("limit_name")
                    .and_then(Value::as_str)
                    .is_some_and(|stored| stored.trim().eq_ignore_ascii_case(limit_name))
            })
            .map(|(limit_id, _)| limit_id.clone());
        let resolved = matches.next()?;
        matches.next().is_none().then_some(resolved)
    }

    pub(super) fn write_to_document(self, quota: &mut Map<String, Value>) {
        let by_limit_id = self
            .snapshots
            .into_iter()
            .map(|(limit_id, snapshot)| (limit_id, Value::Object(snapshot)))
            .collect::<Map<_, _>>();
        quota.insert(
            RATE_LIMITS_BY_LIMIT_ID.to_owned(),
            Value::Object(by_limit_id),
        );
    }
}

pub(super) fn canonicalize_rate_limit_document(
    mut quota: Map<String, Value>,
) -> Map<String, Value> {
    let snapshots = RateLimitSnapshotsByLimitId::take_from_document(&mut quota);
    snapshots.write_to_document(&mut quota);
    quota
}

fn snapshot_object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_else(|| {
        let mut snapshot = Map::new();
        snapshot.insert("rate_limit".to_owned(), value);
        snapshot
    })
}

fn item_limit_id(item: &Map<String, Value>) -> Option<String> {
    item.get("limit_id")
        .or_else(|| item.get("metered_feature"))
        .or_else(|| item.get("limit_name"))
        .and_then(Value::as_str)
        .and_then(normalize_limit_id)
}

fn normalize_limit_id(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control))
        .then(|| value.to_ascii_lowercase().replace('-', "_"))
}
