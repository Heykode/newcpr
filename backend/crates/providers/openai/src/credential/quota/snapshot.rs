//! 快照/窗口解析、聚合、O(1) 滚动与调度信号。
//!
//! Provider raw quota JSON 的唯一解析者：产出 [`CodexAccountQuotaSnapshot`]
//! 供服务编排层消费；`limit_reached` 是快照级事实，不能只从子窗口反推。

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use gateway_core::account::duty::{ShiftUsage, WeeklyQuotaProgress};
use gateway_core::account::{
    AccountQuotaResetWindow, AccountQuotaSignals, CredentialRevision, ProviderAccountId,
    QuotaEvidence, QuotaObservation, QuotaResetPeriod, QuotaState,
};
use gateway_protocol::openai::events::{
    CreditsSnapshot, RateLimitDetails, parse_credits_from_object,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::document::{
    DEFAULT_CODEX_LIMIT_ID, RATE_LIMITS_BY_LIMIT_ID, canonicalize_rate_limit_document,
};
use super::recovery::{QuotaRecovery, RECOVERY_FIELD};
use super::{CodexCredentialQuotaError, QUOTA_SCHEDULING_TTL};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexQuotaFact {
    remaining_percent: Option<u8>,
    resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexQuotaWindowKind {
    ShortTerm,
    Weekly,
    Monthly,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexQuotaWindowRole {
    Primary,
    Secondary,
    Monthly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodexQuotaWindow {
    key: String,
    source: String,
    account_wide: bool,
    /// 上游提供的限流桶名称（`metered_feature`/`limit_name`/`limitId`）；用于非核心桶的展示前缀。
    limit_name: Option<String>,
    kind: CodexQuotaWindowKind,
    role: CodexQuotaWindowRole,
    window_seconds: Option<u64>,
    used_percent: Option<f64>,
    reset_at: Option<DateTime<Utc>>,
    limit_reached: bool,
}

impl CodexQuotaWindow {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// 该窗口是否覆盖账号全部 Codex 请求，可使用账号级本地用量聚合。
    #[must_use]
    pub const fn is_account_wide(&self) -> bool {
        self.account_wide
    }

    #[must_use]
    pub fn limit_name(&self) -> Option<&str> {
        self.limit_name.as_deref()
    }

    #[must_use]
    pub const fn kind(&self) -> CodexQuotaWindowKind {
        self.kind
    }

    #[must_use]
    pub const fn role(&self) -> CodexQuotaWindowRole {
        self.role
    }

    #[must_use]
    pub const fn window_seconds(&self) -> Option<u64> {
        self.window_seconds
    }

    #[must_use]
    pub const fn used_percent(&self) -> Option<f64> {
        self.used_percent
    }

    #[must_use]
    pub const fn reset_at(&self) -> Option<DateTime<Utc>> {
        self.reset_at
    }

    /// 该窗口是否已触顶（`limit_reached` 或 `used_percent >= 100`）。
    #[must_use]
    pub fn limit_reached(&self) -> bool {
        self.limit_reached || self.used_percent.is_some_and(|used| used >= 100.0)
    }
}

/// 额度桶边界与使用时间保留亚秒精度，读取时兼容已有整秒记录
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct BucketTimestamp(pub(super) DateTime<Utc>);

impl<'de> Deserialize<'de> for BucketTimestamp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Precise(DateTime<Utc>),
            Seconds(i64),
        }
        match Stored::deserialize(deserializer)? {
            Stored::Precise(at) => Ok(Self(at)),
            Stored::Seconds(at) => DateTime::from_timestamp(at, 0)
                .map(Self)
                .ok_or_else(|| serde::de::Error::custom("invalid bucket use timestamp")),
        }
    }
}

const WEEKLY_READINGS_FIELD: &str = "_cpr_weekly_readings";
const WEEKLY_RESETS_FIELD: &str = "_cpr_weekly_resets";
pub(super) const WINDOW_CLOCK_FIELD: &str = "_cpr_window_clock";
const WEEKLY_RESET_TOLERANCE: chrono::Duration = chrono::Duration::minutes(1);

pub(super) fn clear_weekly_fields(document: &mut Map<String, Value>) {
    document.remove(WEEKLY_READINGS_FIELD);
    document.remove(WEEKLY_RESETS_FIELD);
    document.remove(super::WEEKLY_PROGRESS_FIELD);
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct WeeklyProgress {
    #[serde(flatten)]
    progress: WeeklyQuotaProgress,
    // 上游未提供边界时写 null。旧版缺字段的累计不能继续参与排班。
    #[serde(deserialize_with = "Option::deserialize")]
    reset_at: Option<DateTime<Utc>>,
}

// 仅元数据更新时，文档版本前进，额度窗口仍沿用上次读数的时间。
#[derive(Serialize, Deserialize)]
struct WindowClock {
    document_micros: i64,
    window_at: DateTime<Utc>,
}

/// 排班只记最后一次有效的通用周读数，不把旧窗口拼回访问、排序或展示快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct WeeklyReading {
    percent: f64,
    #[serde(default)]
    window_key: Option<String>,
    #[serde(default)]
    start: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
}

impl WeeklyReading {
    fn new(
        used: f64,
        reset: Option<DateTime<Utc>>,
        at: SystemTime,
        seconds: u64,
        role: CodexQuotaWindowRole,
    ) -> Option<Self> {
        if !used.is_finite() || used < 0.0 {
            return None;
        }
        let expires_at = match reset {
            Some(reset) if SystemTime::from(reset) <= at => return None,
            Some(_) => None,
            None => Some(at.checked_add(QUOTA_SCHEDULING_TTL)?.into()),
        };
        Some(Self {
            percent: used.min(100.0),
            window_key: Some(weekly_key(seconds, role)?),
            start: reset
                .and_then(|end| end.checked_sub_signed(chrono::Duration::seconds(seconds as i64))),
            expires_at,
        })
    }

    fn key(&self) -> &str {
        self.window_key.as_deref().unwrap_or("codex:604800s")
    }

    fn reset_at(&self) -> Option<DateTime<Utc>> {
        let period = self
            .identity()
            .0
            .strip_prefix("codex:")?
            .strip_suffix('s')?;
        self.start?
            .checked_add_signed(chrono::Duration::try_seconds(period.parse().ok()?)?)
    }

    fn known_reset(&self, progress: &BTreeMap<String, WeeklyProgress>) -> Option<DateTime<Utc>> {
        self.reset_at()
            .or_else(|| progress.get(self.key())?.reset_at)
    }

    fn identity(&self) -> (&str, Option<&str>) {
        weekly_identity(self.key())
    }
}

// 私有键始终携带槽位，单窗展示键则只有时长，不能用它识别交替缺报的双窗。
fn weekly_key(seconds: u64, role: CodexQuotaWindowRole) -> Option<String> {
    let slot = match role {
        CodexQuotaWindowRole::Primary => "primary_window",
        CodexQuotaWindowRole::Secondary => "secondary_window",
        CodexQuotaWindowRole::Monthly => return None,
    };
    Some(format!("codex:{seconds}s:{slot}"))
}

fn weekly_identity(key: &str) -> (&str, Option<&str>) {
    match key.rsplit_once(':') {
        Some((period, slot @ ("primary_window" | "secondary_window"))) => (period, Some(slot)),
        _ => (key, None),
    }
}

type WeeklyResets = BTreeMap<String, Option<DateTime<Utc>>>;

fn unique_weekly_slot<'a>(period: &str, resets: &'a WeeklyResets) -> Option<&'a str> {
    let mut slots = resets.keys().filter(|k| weekly_identity(k).0 == period);
    let first = slots.next()?;
    slots.next().is_none().then_some(first.as_str())
}

fn matching_weekly_key<'a>(
    key: &str,
    last: &'a WeeklyResets,
    current: &WeeklyResets,
) -> Option<&'a str> {
    if let Some((exact, _)) = last.get_key_value(key) {
        return Some(exact);
    }
    // 前后都只有一个该时长的窗口时，才允许跨槽承接。
    let period = weekly_identity(key).0;
    unique_weekly_slot(period, current)?;
    unique_weekly_slot(period, last)
}

// 没有百分比的主动观测也能确认周期，但不能替代上一次排班读数。
fn weekly_resets(windows: &[CodexQuotaWindow], previous: &WeeklyResets) -> WeeklyResets {
    let observed: WeeklyResets = windows
        .iter()
        .filter(|w| w.is_account_wide() && w.kind() == CodexQuotaWindowKind::Weekly)
        .filter_map(|w| Some((weekly_key(w.window_seconds()?, w.role())?, w.reset_at())))
        .collect();
    if observed.is_empty() {
        return previous.clone();
    }
    let mut current = WeeklyResets::new();
    for (key, reset) in &observed {
        let old = matching_weekly_key(key, previous, &observed);
        current.insert(key.clone(), reset.or_else(|| old.and_then(|k| previous[k])));
        // 只收到一个窗口时，保留未被替代的另一个窗口。
        if observed.len() == 1
            && let Some((other, end)) = previous.iter().find(|(other, _)| {
                let Some(slot) = weekly_identity(other).1 else {
                    return false;
                };
                match old {
                    Some(matched) => matched != other.as_str(),
                    None => Some(slot) != weekly_identity(key).1,
                }
            })
        {
            current.insert(other.clone(), *end);
        }
    }
    current
}

fn stored_readings(
    object: &Map<String, Value>,
) -> Result<Option<Vec<WeeklyReading>>, CodexCredentialQuotaError> {
    object
        .get(WEEKLY_READINGS_FIELD)
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|_| CodexCredentialQuotaError::InvalidCredentialData)
}

fn read_progress(object: &Map<String, Value>) -> BTreeMap<String, WeeklyProgress> {
    object
        .get(super::WEEKLY_PROGRESS_FIELD)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

fn update_progress(
    readings: &mut Vec<WeeklyReading>,
    previous: Option<&CodexAccountQuotaSnapshot>,
    current_resets: &WeeklyResets,
    observed_at: SystemTime,
    timezone: gateway_core::time::DeploymentTimeZone,
) -> BTreeMap<String, WeeklyProgress> {
    let at = DateTime::<Utc>::from(observed_at);
    let mut progress = BTreeMap::new();
    let last = previous.map_or(&[][..], |s| s.weekly_readings.as_slice());
    let mut unmatched = last.iter().collect::<Vec<_>>();
    for reading in readings.iter() {
        let baseline = previous.and_then(|s| {
            let key = matching_weekly_key(reading.key(), &s.weekly_resets, current_resets)?;
            let index = unmatched
                .iter()
                .position(|old| old.key() == key)
                .or_else(|| {
                    // 仅边界换槽时，上一次有效比例还在原槽位。
                    let period = reading.identity().0;
                    unique_weekly_slot(period, &s.weekly_resets)?;
                    unique_weekly_slot(period, current_resets)?;
                    let mut slots = unmatched
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.identity().0 == period);
                    let (index, _) = slots.next()?;
                    slots.next().is_none().then_some(index)
                })?;
            s.weekly_progress
                .get(unmatched.remove(index).key())
                .copied()
        });
        let previous_reset = baseline.and_then(|prior| prior.reset_at);
        let reset_at = reading.reset_at();
        let start = reading.start.filter(|_| {
            reset_at
                .zip(previous_reset)
                .is_none_or(|(end, prior)| end - prior > WEEKLY_RESET_TOLERANCE)
        });
        progress.insert(
            reading.key().to_owned(),
            WeeklyProgress {
                progress: WeeklyQuotaProgress::observe(
                    baseline.map(|p| p.progress),
                    at,
                    reading.percent,
                    start,
                    timezone,
                ),
                reset_at: reset_at.or(previous_reset),
            },
        );
    }
    if let [current] = readings.as_slice() {
        let (_, slot) = current.identity();
        // 当前窗可能刚换到缺报窗原来的槽位，不能据此删掉另一时长的基线。
        let matched = unmatched.len() < last.len();
        if let Some(old) = unmatched.into_iter().find(|r| {
            let (_, prior_slot) = r.identity();
            prior_slot.is_some() && (matched || prior_slot != slot)
        }) && let Some(mut prior) = previous
            .and_then(|s| s.weekly_progress.get(old.key()))
            .copied()
        {
            // 缺报不是一次新观测。保留原有效期和跨日基线，但昨天的高值不能盖过今天。
            let captured = prior.progress.usage().observed_at;
            if timezone.local(captured).date_naive() != timezone.local(at).date_naive() {
                prior.progress = WeeklyQuotaProgress::baseline(captured, old.percent);
            }
            progress.insert(old.key().to_owned(), prior);
            readings.push(old.clone());
        }
    }
    progress
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodexAccountQuotaSnapshot {
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    pub(super) document_observed_at: SystemTime,
    observed_at: SystemTime,
    plan_type: Option<String>,
    credits: Option<CreditsSnapshot>,
    credit_restricted: bool,
    fact: CodexQuotaFact,
    quota: QuotaState,
    windows: Vec<CodexQuotaWindow>,
    weekly_resets: WeeklyResets,
    weekly_readings: Vec<WeeklyReading>,
    unconfirmed_limits: BTreeMap<String, f64>,
    weekly_progress: BTreeMap<String, WeeklyProgress>,
    pub(super) last_used_at: BTreeMap<String, BucketTimestamp>,
    pub(super) cleared_at: BTreeMap<String, BucketTimestamp>,
    pub(super) recovery: Option<QuotaRecovery>,
}

impl CodexAccountQuotaSnapshot {
    pub(super) fn regresses_weekly_window(&self, details: &RateLimitDetails) -> bool {
        // 过期窗口不作排班读数，但仍要用它的重置时间识别迟到的回执。
        let incoming: WeeklyResets = [
            (CodexQuotaWindowRole::Primary, details.primary),
            (CodexQuotaWindowRole::Secondary, details.secondary),
        ]
        .into_iter()
        .filter_map(|(slot, window)| {
            let window = window?;
            let seconds = window.window_minutes?.checked_mul(60)?;
            if quota_window_kind(Some(seconds)) != CodexQuotaWindowKind::Weekly {
                return None;
            }
            let reset = window.reset_at.and_then(|t| DateTime::from_timestamp(t, 0));
            Some((weekly_key(seconds, slot)?, reset))
        })
        .collect();
        incoming.iter().any(|(key, end)| {
            matching_weekly_key(key, &self.weekly_resets, &incoming)
                .and_then(|k| self.weekly_resets[k])
                .zip(*end)
                .is_some_and(|(last, end)| last - end > WEEKLY_RESET_TOLERANCE)
        })
    }

    pub(crate) fn shift_usage(&self) -> Option<ShiftUsage> {
        let now = SystemTime::now();
        self.weekly_readings
            .iter()
            .filter(|r| r.expires_at.is_none_or(|end| SystemTime::from(end) > now))
            .filter_map(|r| self.weekly_progress.get(r.key()).copied())
            .map(|r| r.progress.usage())
            .max_by_key(|usage| (usage.used_percent, usage.observed_at))
    }

    pub(super) fn write_weekly_readings(&self, document: &mut Map<String, Value>) {
        self.write_weekly_resets(document);
        if !self.weekly_readings.is_empty() {
            document.insert(
                WEEKLY_READINGS_FIELD.into(),
                serde_json::json!(self.weekly_readings),
            );
            document.insert(
                super::WEEKLY_PROGRESS_FIELD.into(),
                serde_json::json!(self.weekly_progress),
            );
        }
    }

    fn write_weekly_resets(&self, document: &mut Map<String, Value>) {
        // 常规读数已携带重置时间，只有排班数据无法还原边界时才另存。
        if self.weekly_resets.len() == self.weekly_readings.len()
            && self.weekly_readings.iter().all(|r| {
                self.weekly_resets.get(r.key()) == Some(&r.known_reset(&self.weekly_progress))
            })
        {
            document.remove(WEEKLY_RESETS_FIELD);
        } else {
            document.insert(
                WEEKLY_RESETS_FIELD.into(),
                serde_json::json!(self.weekly_resets),
            );
        }
    }

    pub(super) fn record_weekly_usage(
        &mut self,
        previous: Option<&Self>,
        timezone: gateway_core::time::DeploymentTimeZone,
        document: &mut Map<String, Value>,
    ) {
        if let Some(last) = previous {
            self.weekly_resets = weekly_resets(&self.windows, &last.weekly_resets);
        }
        // 局部刷新没有新周读数，既不丢失进度，也不延长旧读数的有效期。
        if self.weekly_readings.is_empty() {
            if let Some(last) = previous {
                self.weekly_readings.clone_from(&last.weekly_readings);
                self.weekly_progress.clone_from(&last.weekly_progress);
            }
        } else {
            self.weekly_progress = update_progress(
                &mut self.weekly_readings,
                previous,
                &self.weekly_resets,
                self.observed_at,
                timezone,
            );
        }
        self.write_weekly_readings(document);
    }

    pub(super) fn pause_decision(
        &self,
        limits: &gateway_core::account::AccountQuotaSettings,
        prior: QuotaState,
    ) -> gateway_core::account::QuotaPauseDecision {
        gateway_core::account::QuotaPauseDecision {
            limits: limits.clone(),
            expected_access_observed_at: prior.observed_at(),
            paused: self
                .limit_usage()
                .any(|(key, used)| limits.reached(key, Some(used))),
        }
    }

    pub(crate) fn limit_usage(&self) -> impl Iterator<Item = (&str, f64)> {
        self.windows
            .iter()
            .filter(|w| w.is_account_wide())
            .filter_map(|w| Some((w.key(), w.used_percent()?)))
            .chain(
                self.unconfirmed_limits
                    .iter()
                    .map(|(key, &used)| (key.as_str(), used)),
            )
    }

    /// 迟到的在途响应或不完整的刷新不能清除已确认的上限，只有对应窗口的新比例才能覆盖它
    pub(super) fn retain_limit_evidence(
        &mut self,
        limits: &gateway_core::account::AccountQuotaSettings,
        previous: Option<&Self>,
        document: &mut Map<String, Value>,
    ) {
        self.unconfirmed_limits = previous
            .into_iter()
            .flat_map(Self::limit_usage)
            .filter(|(key, used)| {
                limits.reached(key, Some(*used))
                    && !self.windows.iter().any(|w| {
                        w.is_account_wide() && w.key() == *key && w.used_percent().is_some()
                    })
            })
            .map(|(key, used)| (key.to_owned(), used))
            .collect();
        if self.unconfirmed_limits.is_empty() {
            document.remove(super::LIMIT_EVIDENCE_FIELD);
        } else {
            document.insert(
                super::LIMIT_EVIDENCE_FIELD.into(),
                serde_json::json!(self.unconfirmed_limits),
            );
        }
    }

    pub(super) fn denied_window(&self, state: QuotaState) -> Option<&CodexQuotaWindow> {
        let seconds = u64::from(state.limit_window_minutes()?) * 60;
        let mut matches = self
            .windows
            .iter()
            .filter(|window| window.is_account_wide() && window.window_seconds() == Some(seconds));
        let window = matches.next()?;
        matches.next().is_none().then_some(window)
    }

    #[must_use]
    pub const fn account_id(&self) -> &ProviderAccountId {
        &self.account_id
    }

    #[must_use]
    pub const fn credential_revision(&self) -> CredentialRevision {
        self.credential_revision
    }

    #[must_use]
    pub const fn observed_at(&self) -> SystemTime {
        self.observed_at
    }

    /// 上游额度响应明确返回的套餐；缺失时不推断账号级别。
    #[must_use]
    pub fn plan_type(&self) -> Option<&str> {
        self.plan_type.as_deref()
    }

    #[must_use]
    pub fn credits(&self) -> Option<&CreditsSnapshot> {
        self.credits.as_ref()
    }

    pub(super) fn access_with_credits(
        &self,
        subscription: QuotaState,
        enabled: bool,
    ) -> QuotaState {
        if enabled && subscription.is_exhausted() && self.credits_usable() {
            QuotaState::credits_only(self.observed_at, subscription.reset_at())
        } else {
            subscription
        }
    }

    pub(super) fn credits_usable(&self) -> bool {
        !self.credit_restricted && self.credits.as_ref().is_some_and(credits_available)
    }

    // 仅通用套餐窗口触顶可领取一次探测；不把独立支出/工作区拒绝当作机会。
    pub(super) fn can_probe_credits(&self) -> bool {
        (self.quota.evidence() == Some(QuotaEvidence::AccountLimitReached)
            || self.legacy_subscription_limit())
            && !self.credit_restricted
            && !self.credits.as_ref().is_some_and(|credits| {
                credits.has_credits == Some(false) && credits.unlimited != Some(true)
            })
            && self.windows.iter().any(|window| {
                window.is_account_wide()
                    && window.limit_reached()
                    && quota_window_ttl(window, self.observed_at, SystemTime::now()).is_some()
            })
    }

    #[must_use]
    pub const fn fact(&self) -> CodexQuotaFact {
        self.fact
    }

    #[must_use]
    pub fn windows(&self) -> &[CodexQuotaWindow] {
        &self.windows
    }

    pub(super) fn earliest_used_window_reset(&self) -> Option<DateTime<Utc>> {
        self.windows()
            .iter()
            .filter(|window| {
                window.used_percent().is_some_and(|used| used > 0.0) || window.limit_reached()
            })
            .filter_map(CodexQuotaWindow::reset_at)
            .min()
    }

    #[must_use]
    pub const fn quota(&self) -> QuotaState {
        self.quota
    }

    /// 将已持久化的规范化事实覆盖到 raw JSON 展示快照上。
    #[must_use]
    pub(crate) const fn with_quota_state(mut self, quota: QuotaState) -> Self {
        self.quota = quota;
        self
    }

    /// 只更新展示与调度使用的最后成功查询时间，保留既有额度事实。
    #[must_use]
    pub(crate) const fn with_observed_at(mut self, observed_at: SystemTime) -> Self {
        self.document_observed_at = observed_at;
        self.observed_at = observed_at;
        self
    }

    // 迟到的通用读数不能借用较新的元数据时间，也不能回退已经更新的具名窗口时间。
    pub(super) fn with_merged_clock(
        mut self,
        document: &mut Map<String, Value>,
        document_at: SystemTime,
        previous: Option<&Self>,
        incoming_window_at: Option<SystemTime>,
    ) -> Self {
        self.document_observed_at = document_at;
        self.observed_at = incoming_window_at
            .max(previous.map(Self::observed_at))
            .unwrap_or(document_at);
        if self.observed_at == document_at {
            document.remove(WINDOW_CLOCK_FIELD);
        } else {
            let clock = WindowClock {
                document_micros: DateTime::<Utc>::from(document_at).timestamp_micros(),
                window_at: self.observed_at.into(),
            };
            document.insert(WINDOW_CLOCK_FIELD.into(), serde_json::json!(clock));
        }
        self
    }
}

impl CodexQuotaFact {
    #[must_use]
    pub const fn remaining_percent(&self) -> Option<u8> {
        self.remaining_percent
    }

    #[must_use]
    pub const fn resets_at(&self) -> Option<DateTime<Utc>> {
        self.resets_at
    }
}

pub fn parse_codex_quota_usage(usage: &Value) -> Result<CodexQuotaFact, CodexCredentialQuotaError> {
    let object = canonicalize_rate_limit_document(
        usage
            .as_object()
            .cloned()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?,
    );
    parse_codex_quota_object(&object)
}

fn parse_codex_quota_object(
    object: &Map<String, Value>,
) -> Result<CodexQuotaFact, CodexCredentialQuotaError> {
    let mut aggregate = QuotaAggregate::default();
    for limit in canonical_rate_limits(object)? {
        aggregate.observe_rate_limit(limit.rate_limit)?;
    }
    // credits / spend_control 只证明文档结构已识别，不参与账号级访问结论。
    if let Some(spend_control) = object.get("spend_control") {
        aggregate.observe_metadata_object(spend_control, "reached")?;
    }
    if let Some(credits) = object.get("credits") {
        aggregate.observe_metadata_object(credits, "overage_limit_reached")?;
    }
    if !aggregate.recognized {
        return Err(CodexCredentialQuotaError::InvalidCredentialData);
    }
    Ok(CodexQuotaFact {
        remaining_percent: aggregate.remaining_percent,
        resets_at: aggregate.resets_at,
    })
}

fn canonical_quota_object(usage: &Value) -> Result<Map<String, Value>, CodexCredentialQuotaError> {
    Ok(canonicalize_rate_limit_document(
        usage
            .as_object()
            .cloned()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?,
    ))
}

pub(crate) fn quota_snapshot_from_observation(
    observation: &QuotaObservation,
) -> Option<CodexAccountQuotaSnapshot> {
    let document_at = observation.observed_at;
    let quota = &observation.quota;
    // touch_quota_observation 只推进数据库时间，不能沿用上个文档版本的覆盖值。
    let observed_at = quota
        .expose_to_provider()
        .get(WINDOW_CLOCK_FIELD)
        .and_then(|value| WindowClock::deserialize(value).ok())
        .filter(|clock| {
            clock.document_micros == DateTime::<Utc>::from(document_at).timestamp_micros()
                && SystemTime::from(clock.window_at) <= document_at
        })
        .map_or(document_at, |clock| clock.window_at.into());
    let mut snapshot = parse_account_quota_snapshot(
        observation.account_id.clone(),
        observation.expected_revision,
        observed_at,
        &Value::Object(quota.expose_to_provider().clone()),
    )
    .ok()?;
    snapshot.document_observed_at = document_at;
    // 存量观测没有每日进度，仅用作下一次增量的起点
    if !quota
        .expose_to_provider()
        .contains_key(super::WEEKLY_PROGRESS_FIELD)
    {
        snapshot.weekly_progress = snapshot
            .weekly_readings
            .iter()
            .map(|r| {
                (
                    r.key().to_owned(),
                    WeeklyProgress {
                        progress: WeeklyQuotaProgress::baseline(observed_at.into(), r.percent),
                        reset_at: r.reset_at(),
                    },
                )
            })
            .collect();
    }
    // 归一化列是持久化权威事实；raw JSON 只负责 Provider 展示结构。
    snapshot.quota = observation.state;
    Some(snapshot)
}

/// 缓存定期重读持久化事实，额度窗口独立按 reset 到期。
/// 正常账号依赖被动同步，空闲超过缓存 TTL 不能把尚未重置的额度抹成未知。
pub(crate) fn quota_projection_ttl(snapshot: &CodexAccountQuotaSnapshot) -> Option<Duration> {
    let now = SystemTime::now();
    snapshot
        .windows()
        .iter()
        .filter_map(|window| quota_window_ttl(window, snapshot.observed_at(), now))
        .chain(snapshot.weekly_readings.iter().filter_map(|r| {
            SystemTime::from(r.expires_at?)
                .duration_since(now)
                .ok()
                .filter(|ttl| !ttl.is_zero())
        }))
        .min()
        // 新观测即使没有有效窗口，也要用“未知”替换此前缓存的排序信号
        .or_else(|| {
            QUOTA_SCHEDULING_TTL.checked_sub(
                now.duration_since(snapshot.observed_at())
                    .unwrap_or(Duration::ZERO),
            )
        })
        .filter(|ttl| !ttl.is_zero())
        .map(|ttl| ttl.min(QUOTA_SCHEDULING_TTL))
        .or_else(|| snapshot.shift_usage().map(|_| QUOTA_SCHEDULING_TTL))
}

fn quota_window_ttl(
    window: &CodexQuotaWindow,
    observed_at: SystemTime,
    now: SystemTime,
) -> Option<Duration> {
    let ttl = match window.reset_at() {
        Some(reset_at) => SystemTime::from(reset_at).duration_since(now).ok()?,
        // 没有明确窗口边界时，不能无限延长旧观测的有效期
        None => QUOTA_SCHEDULING_TTL
            .checked_sub(now.duration_since(observed_at).unwrap_or(Duration::ZERO))?,
    };
    (!ttl.is_zero()).then_some(ttl)
}

/// 从快照窗口派生容量排序事实；额度访问资格由 `QuotaState` 统一判断
pub(crate) fn scheduling_signals_from_snapshot(
    snapshot: &CodexAccountQuotaSnapshot,
) -> Option<AccountQuotaSignals> {
    let now = SystemTime::now();
    let shift_usage = snapshot.shift_usage();
    let mut remaining_rank: Option<u64> = None;
    let mut reset_at: Option<SystemTime> = None;
    let mut reset_windows = Vec::new();
    for window in &snapshot.windows {
        if quota_window_ttl(window, snapshot.observed_at(), now).is_none() {
            continue;
        }
        let window_reset_at = window.reset_at().map(SystemTime::from);
        let used_percent = window
            .used_percent()
            .filter(|used| used.is_finite() && (0.0..=100.0).contains(used));
        let window_rank = used_percent.map(|used| ((100.0 - used) * 100.0).round() as u64);
        if let Some(rank) = window_rank {
            remaining_rank = Some(remaining_rank.map_or(rank, |current| current.min(rank)));
        }
        if let Some(reset) = window_reset_at.filter(|reset| *reset > now) {
            reset_at = Some(reset_at.map_or(reset, |current| current.min(reset)));
            if window.is_account_wide() {
                let period = match window.kind() {
                    CodexQuotaWindowKind::ShortTerm => QuotaResetPeriod::FiveHour,
                    CodexQuotaWindowKind::Weekly => QuotaResetPeriod::Weekly,
                    CodexQuotaWindowKind::Monthly => QuotaResetPeriod::Monthly,
                    CodexQuotaWindowKind::Other => continue,
                };
                reset_windows.push(AccountQuotaResetWindow {
                    period,
                    reset_at: reset,
                    remaining_rank: window_rank,
                });
            }
        }
    }
    if remaining_rank.is_some() || reset_at.is_some() || shift_usage.is_some() {
        Some(
            AccountQuotaSignals::new(reset_at, remaining_rank)
                .with_shift_usage(shift_usage)
                .with_reset_windows(reset_windows),
        )
    } else {
        None
    }
}

fn weekly_readings(
    object: &Map<String, Value>,
    windows: &[CodexQuotaWindow],
    observed_at: SystemTime,
    progress: &mut BTreeMap<String, WeeklyProgress>,
) -> Result<Vec<WeeklyReading>, CodexCredentialQuotaError> {
    let raw = || {
        windows
            .iter()
            .filter(|w| w.is_account_wide() && w.kind() == CodexQuotaWindowKind::Weekly)
            .filter_map(|w| {
                WeeklyReading::new(
                    w.used_percent()?,
                    w.reset_at(),
                    observed_at,
                    w.window_seconds()?,
                    w.role(),
                )
            })
    };
    let Some(mut stored) = stored_readings(object)? else {
        return Ok(raw().collect());
    };
    if stored.iter().all(|r| r.identity().1.is_some()) {
        return Ok(stored);
    }

    // 旧读数只保存整数，用同一快照中能核实的窗口恢复实际周期和小数。
    // 局部刷新可能已经替换原窗口，不可借用别的读数或给无边界窗口续期。
    let mut candidates = raw().collect::<Vec<_>>();
    let dual = stored.len() == 2;
    for (index, reading) in stored.iter_mut().enumerate() {
        if reading.identity().1.is_some() {
            continue;
        }
        let old_key = reading.key().to_owned();
        // 旧版被动双窗按主、副次序写入。同一整数可能对应两个不同的小数。
        let legacy_slot = (dual && reading.window_key.is_none()).then_some(if index == 0 {
            "primary_window"
        } else {
            "secondary_window"
        });
        if let Some(i) = candidates.iter().position(|r| {
            r.expires_at.is_some() == reading.expires_at.is_some()
                && legacy_slot.is_none_or(|slot| r.identity().1 == Some(slot))
                && if reading.window_key.is_none() {
                    r.percent.floor() == reading.percent
                } else {
                    r.identity().0 == old_key && r.percent == reading.percent
                }
        }) {
            let mut matched = candidates.remove(i);
            matched.expires_at = reading.expires_at;
            *reading = matched;
        } else if let Some(slot) = legacy_slot {
            reading.window_key = Some(format!("{old_key}:{slot}"));
        }
        if reading.key() != old_key
            && let Some(prior) = progress.remove(&old_key)
        {
            progress.insert(reading.key().to_owned(), prior);
        }
    }
    Ok(stored)
}

pub(crate) fn parse_account_quota_snapshot(
    account_id: ProviderAccountId,
    credential_revision: CredentialRevision,
    observed_at: SystemTime,
    usage: &Value,
) -> Result<CodexAccountQuotaSnapshot, CodexCredentialQuotaError> {
    let object = canonical_quota_object(usage)?;
    let fact = parse_codex_quota_object(&object)?;
    let mut windows = quota_windows(&object)?;
    windows.sort_by(|left, right| {
        quota_source_order(left.source())
            .cmp(&quota_source_order(right.source()))
            .then_with(|| left.key.cmp(&right.key))
    });
    let credit_restricted = has_restricted_credit_limit(&object);
    let quota = authoritative_quota_state(&object, &windows, observed_at)?;
    // 旧文档尚无独立读数，首次合并前以原观测时间解释，不能借用后续具名桶的时钟。
    let mut weekly_progress = read_progress(&object);
    let weekly_readings = weekly_readings(&object, &windows, observed_at, &mut weekly_progress)?;
    let resets = object
        .get(WEEKLY_RESETS_FIELD)
        .and_then(|v| WeeklyResets::deserialize(v).ok())
        .unwrap_or_else(|| {
            weekly_readings
                .iter()
                .map(|r| (r.key().to_owned(), r.known_reset(&weekly_progress)))
                .collect()
        });
    let weekly_resets = weekly_resets(&windows, &resets);
    let recovery = object
        .get(RECOVERY_FIELD)
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|_| CodexCredentialQuotaError::InvalidCredentialData)?;
    Ok(CodexAccountQuotaSnapshot {
        account_id,
        credential_revision,
        document_observed_at: observed_at,
        observed_at,
        cleared_at: object
            .get(super::bucket_warmup::EARLY_CLEAR_FIELD)
            .and_then(|value| BTreeMap::deserialize(value).ok())
            .unwrap_or_default(),
        last_used_at: object
            .get(super::BUCKET_USAGE_FIELD)
            .and_then(Value::as_object)
            .map(|usage| {
                usage
                    .iter()
                    .filter_map(|(source, at)| {
                        Some((source.clone(), BucketTimestamp::deserialize(at).ok()?))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        plan_type: object
            .get("plan_type")
            .and_then(Value::as_str)
            .map(str::to_owned),
        credits: object.get("credits").and_then(parse_credits_from_object),
        credit_restricted,
        fact,
        quota,
        windows,
        weekly_resets,
        weekly_readings,
        weekly_progress,
        unconfirmed_limits: object
            .get(super::LIMIT_EVIDENCE_FIELD)
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|_| CodexCredentialQuotaError::InvalidCredentialData)?
            .unwrap_or_default(),
        recovery,
    })
}

pub(super) fn credits_available(credits: &CreditsSnapshot) -> bool {
    credits.has_credits == Some(true) || credits.unlimited == Some(true)
}

fn has_restricted_credit_limit(usage: &Map<String, Value>) -> bool {
    let credits = usage.get("credits");
    // 套餐耗尽不阻止点数支出，但不能绕过显式支出上限或工作区限制
    let spend_reached = usage
        .get("spend_control")
        .and_then(|spend| spend.get("reached"))
        .and_then(Value::as_bool)
        == Some(true);
    let other_limit_reached = usage
        .get("rate_limit_reached_type")
        .and_then(|reason| reason.as_str().or_else(|| reason.get("type")?.as_str()))
        .is_some_and(|reason| reason != "rate_limit_reached");
    let overage_reached = credits
        .and_then(|credits| credits.get("overage_limit_reached"))
        .and_then(Value::as_bool)
        == Some(true);
    spend_reached || other_limit_reached || overage_reached
}

fn quota_source_order(source: &str) -> u8 {
    match source {
        "codex" => 0,
        "code_review" => 1,
        _ => 2,
    }
}

/// 默认 `codex` 桶是唯一可改变账号额度访问结论的 quota 响应字段。
fn authoritative_quota_state(
    usage: &Map<String, Value>,
    windows: &[CodexQuotaWindow],
    observed_at: SystemTime,
) -> Result<QuotaState, CodexCredentialQuotaError> {
    let Some(rate_limit) = usage
        .get(RATE_LIMITS_BY_LIMIT_ID)
        .and_then(Value::as_object)
        .and_then(|limits| limits.get(DEFAULT_CODEX_LIMIT_ID))
    else {
        return Ok(QuotaState::observed_unknown(observed_at));
    };
    if rate_limit.is_null() {
        return Ok(QuotaState::observed_unknown(observed_at));
    }
    let rate_limit = rate_limit
        .as_object()
        .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
    let allowed = optional_bool(rate_limit, "allowed")?;
    let top_level_reached = optional_bool(rate_limit, "limit_reached")?.unwrap_or(false);
    let window_reached = windows.iter().any(|window| {
        window.is_account_wide()
            && (window.limit_reached
                || (window.limit_reached()
                    && window
                        .reset_at()
                        .is_none_or(|reset| SystemTime::from(reset) > observed_at)))
    });
    let reset_at = windows
        .iter()
        .filter(|w| w.is_account_wide() && w.limit_reached())
        .filter_map(CodexQuotaWindow::reset_at)
        .min()
        .or_else(|| {
            windows
                .iter()
                .filter(|w| w.is_account_wide())
                .filter_map(CodexQuotaWindow::reset_at)
                .min()
        })
        .map(SystemTime::from);

    if allowed == Some(false) && !window_reached {
        return Ok(QuotaState::exhausted(
            QuotaEvidence::ProviderDenied,
            observed_at,
            reset_at,
        ));
    }
    if top_level_reached || window_reached {
        return Ok(QuotaState::exhausted(
            QuotaEvidence::AccountLimitReached,
            observed_at,
            reset_at,
        ));
    }
    if allowed == Some(true) {
        return Ok(QuotaState::allowed(observed_at));
    }
    Ok(QuotaState::observed_unknown(observed_at))
}

/// 一个规范化后的限流桶，source 是上游的稳定 limit_id。
struct CanonicalRateLimit<'a> {
    source: String,
    account_wide: bool,
    limit_name: Option<String>,
    rate_limit: &'a Value,
}

fn canonical_rate_limits(
    object: &Map<String, Value>,
) -> Result<Vec<CanonicalRateLimit<'_>>, CodexCredentialQuotaError> {
    let mut limits = Vec::new();
    let Some(by_limit_id) = object.get(RATE_LIMITS_BY_LIMIT_ID) else {
        return Ok(limits);
    };
    for (limit_id, rate_limit) in by_limit_id
        .as_object()
        .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?
    {
        let item = rate_limit
            .as_object()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        let source = item
            .get("limit_id")
            .and_then(Value::as_str)
            .unwrap_or(limit_id)
            .to_owned();
        let limit_name = item
            .get("limit_name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        limits.push(CanonicalRateLimit {
            account_wide: is_codex_limit_id(&source),
            source,
            limit_name,
            rate_limit,
        });
    }
    Ok(limits)
}

fn is_codex_limit_id(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("codex")
}

pub(super) fn quota_windows(
    object: &Map<String, Value>,
) -> Result<Vec<CodexQuotaWindow>, CodexCredentialQuotaError> {
    let mut windows = Vec::new();
    for limit in canonical_rate_limits(object)? {
        parse_rate_limit_windows(
            &limit.source,
            limit.account_wide,
            limit.limit_name.as_deref(),
            limit.rate_limit,
            &mut windows,
        )?;
    }
    Ok(windows)
}

fn parse_rate_limit_windows(
    source: &str,
    account_wide: bool,
    limit_name: Option<&str>,
    value: &Value,
    output: &mut Vec<CodexQuotaWindow>,
) -> Result<(), CodexCredentialQuotaError> {
    let object = value
        .as_object()
        .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
    let start = output.len();
    for (name, role) in [
        ("primary_window", CodexQuotaWindowRole::Primary),
        ("secondary_window", CodexQuotaWindowRole::Secondary),
    ] {
        let Some(window) = object.get(name) else {
            continue;
        };
        if window.is_null() {
            continue;
        }
        let window = window
            .as_object()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        let window_seconds = optional_positive_u64(window, "limit_window_seconds")?
            .or(optional_positive_u64(window, "window_seconds")?)
            .or(optional_positive_u64(window, "window_minutes")?
                .and_then(|minutes| minutes.checked_mul(60)));
        let used_percent = window
            .get("used_percent")
            .map(|value| {
                value
                    .as_f64()
                    .filter(|value| value.is_finite() && *value >= 0.0)
                    .map(|value| value.clamp(0.0, 100.0))
                    .ok_or(CodexCredentialQuotaError::InvalidCredentialData)
            })
            .transpose()?;
        let reset_at = window
            .get("reset_at")
            .map(|value| {
                value
                    .as_i64()
                    .filter(|value| *value > 0)
                    .and_then(|value| DateTime::<Utc>::from_timestamp(value, 0))
                    .ok_or(CodexCredentialQuotaError::InvalidCredentialData)
            })
            .transpose()?;
        let limit_reached = optional_bool(window, "limit_reached")?.unwrap_or(false);
        let kind = quota_window_kind(window_seconds);
        // primary/secondary 是协议槽位，不代表固定周期。窗口身份使用上游
        // limit_id 和实际时长，5h/周/月分类用于展示及智能调度。
        let key = match window_seconds {
            Some(seconds) => format!("{source}:{seconds}s"),
            None => format!("{source}:{name}"),
        };
        output.push(CodexQuotaWindow {
            key,
            source: source.to_owned(),
            account_wide,
            limit_name: limit_name.map(str::to_owned),
            kind,
            role,
            window_seconds,
            used_percent,
            reset_at,
            limit_reached,
        });
    }
    // 同桶同周期无法仅凭时长区分，保留官方槽位，避免合并两个独立限制。
    if let [primary, secondary] = &mut output[start..]
        && primary.key == secondary.key
    {
        primary.key.push_str(":primary_window");
        secondary.key.push_str(":secondary_window");
    }
    Ok(())
}

fn optional_positive_u64(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, CodexCredentialQuotaError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or(CodexCredentialQuotaError::InvalidCredentialData)
        })
        .transpose()
}

const fn quota_window_kind(seconds: Option<u64>) -> CodexQuotaWindowKind {
    match seconds {
        Some(value) if value >= 17_100 && value <= 18_900 => CodexQuotaWindowKind::ShortTerm,
        Some(value) if value >= 574_560 && value <= 635_040 => CodexQuotaWindowKind::Weekly,
        Some(value) if value >= 2_462_400 && value <= 2_721_600 => CodexQuotaWindowKind::Monthly,
        _ => CodexQuotaWindowKind::Other,
    }
}

#[derive(Default)]
struct QuotaAggregate {
    recognized: bool,
    remaining_percent: Option<u8>,
    resets_at: Option<DateTime<Utc>>,
}

impl QuotaAggregate {
    fn observe_rate_limit(&mut self, value: &Value) -> Result<(), CodexCredentialQuotaError> {
        let object = value
            .as_object()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        self.recognized = true;
        let _ = optional_bool(object, "limit_reached")?;
        let _ = optional_bool(object, "allowed")?;
        for key in ["primary_window", "secondary_window"] {
            if let Some(window) = object.get(key) {
                self.observe_window(window)?;
            }
        }
        Ok(())
    }

    fn observe_window(&mut self, value: &Value) -> Result<(), CodexCredentialQuotaError> {
        if value.is_null() {
            return Ok(());
        }
        let object = value
            .as_object()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        if let Some(used) = object.get("used_percent") {
            let used = used
                .as_f64()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
            let remaining = (100.0 - used).clamp(0.0, 100.0).round() as u8;
            self.remaining_percent = Some(
                self.remaining_percent
                    .map_or(remaining, |current| current.min(remaining)),
            );
        }
        if let Some(reset) = object.get("reset_at") {
            let seconds = reset
                .as_i64()
                .filter(|seconds| *seconds > 0)
                .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
            let reset = DateTime::<Utc>::from_timestamp(seconds, 0)
                .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
            self.resets_at = Some(self.resets_at.map_or(reset, |current| current.min(reset)));
        }
        Ok(())
    }

    fn observe_metadata_object(
        &mut self,
        value: &Value,
        key: &str,
    ) -> Result<(), CodexCredentialQuotaError> {
        if value.is_null() {
            return Ok(());
        }
        let object = value
            .as_object()
            .ok_or(CodexCredentialQuotaError::InvalidCredentialData)?;
        self.recognized = true;
        let _ = optional_bool(object, key)?;
        Ok(())
    }
}

fn optional_bool(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, CodexCredentialQuotaError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_bool()
                .ok_or(CodexCredentialQuotaError::InvalidCredentialData)
        })
        .transpose()
}
