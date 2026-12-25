//! 首部与最近事件同时保留，流式 delta 合并，所有淘汰均有计数。

use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};

use super::capture::{bounded, diagnostic_event_json, diagnostic_event_type, known_event_type};
use super::{body_fingerprint, diagnostic_headers};

/// Shared encoded snapshot limit for trace producers and persistent storage.
pub const MAX_TRACE_SNAPSHOT_BYTES: usize = 128 * 1024;

const MAX_EVENTS: usize = 128;
const MAX_JSON_INSPECTION_BYTES: usize = 128 * 1024;
const HEAD_EVENTS: usize = 8;
const MAX_DATA_BYTES: usize = 4096;
const MAX_BUFFER_BYTES: usize = 64 * 1024;
const MAX_EVIDENCE_BYTES: usize = 48 * 1024;
const MAX_EVIDENCE_EVENTS: usize = 32;

/// 显式传给异步任务的关联上下文；默认值禁用捕获，避免全局请求映射。
#[derive(Clone, Default)]
pub struct TraceContext {
    state: Option<Arc<Mutex<TraceState>>>,
    capture: Option<Arc<dyn super::request_capture::RequestCaptureObserver>>,
    attempt_index: u32,
    exchange_id: Option<u64>,
}

impl std::fmt::Debug for TraceContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceContext")
            .field("attempt_index", &self.attempt_index)
            .field("exchange_id", &self.exchange_id)
            .finish_non_exhaustive()
    }
}

struct TraceState {
    request_id: String,
    turn_hash: Option<String>,
    runtime_logging: bool,
    started_at_ms: u128,
    started: Instant,
    sequence: u64,
    exchanges: u64,
    wire_frames: u64,
    wire_bytes: u64,
    dropped_events: u64,
    bytes: usize,
    events: VecDeque<TraceEvent>,
    evidence: VecDeque<TraceEvent>,
    evidence_bytes: usize,
    dropped_evidence_events: u64,
    stage_counts: BTreeMap<&'static str, u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceEvent {
    sequence: u64,
    last_sequence: u64,
    elapsed_ms: u64,
    last_elapsed_ms: u64,
    attempt_index: u32,
    exchange_id: Option<u64>,
    stage: &'static str,
    count: u64,
    data: Value,
    #[serde(skip)]
    bytes: usize,
}

impl TraceContext {
    #[must_use]
    pub fn with_capture(
        mut self,
        capture: Option<Arc<dyn super::request_capture::RequestCaptureObserver>>,
    ) -> Self {
        self.capture = capture;
        self
    }

    #[must_use]
    pub fn captures_bodies(&self) -> bool {
        self.capture.is_some()
    }

    /// 是否已启用请求诊断，供调用方避免构造不会保存的事实。
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.state.is_some()
    }

    /// 一个模型请求只创建一次，所有 attempt 共享同一有界时间线。
    #[must_use]
    pub fn new(request_id: &str) -> Self {
        Self::for_turn(request_id, None)
    }

    pub(crate) fn for_turn(request_id: &str, turn_hash: Option<String>) -> Self {
        Self::with_runtime_logging(request_id, true, turn_hash)
    }

    /// Internal probes retain their audit timeline without exporting runtime logs or wire dumps.
    pub fn audit_only(request_id: &str) -> Self {
        Self::with_runtime_logging(request_id, false, None)
    }

    fn with_runtime_logging(
        request_id: &str,
        runtime_logging: bool,
        turn_hash: Option<String>,
    ) -> Self {
        Self {
            state: Some(Arc::new(Mutex::new(TraceState {
                request_id: bounded(request_id, 128),
                turn_hash,
                runtime_logging,
                started_at_ms: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
                started: Instant::now(),
                sequence: 0,
                exchanges: 0,
                wire_frames: 0,
                wire_bytes: 0,
                dropped_events: 0,
                bytes: 0,
                events: VecDeque::new(),
                evidence: VecDeque::new(),
                evidence_bytes: 0,
                dropped_evidence_events: 0,
                stage_counts: BTreeMap::new(),
            }))),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn attempt(&self, attempt_index: u32) -> Self {
        Self {
            state: self.state.clone(),
            capture: self.capture.clone(),
            attempt_index,
            exchange_id: None,
        }
    }

    /// 一个 attempt 中的每次实际 transport exchange 也有独立编号。
    #[must_use]
    pub fn exchange(&self, transport: &'static str) -> Self {
        let mut context = self.clone();
        if let Some(state) = &self.state {
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.exchanges += 1;
            context.exchange_id = Some(state.exchanges);
        }
        context.record("upstream.exchange.started", json!({"transport": transport}));
        context
    }

    /// details 只允许调用方构造的诊断事实；不接收原始请求/响应正文。
    pub fn record(&self, stage: &'static str, data: Value) {
        if let Some(capture) = &self.capture {
            capture.fact(stage, self.attempt_index, &data);
        }
        self.push(stage, data, false);
    }

    /// Safe structured evidence has a separate bounded budget from stream events.
    pub fn record_evidence(&self, stage: &'static str, data: Value) {
        self.record(stage, data);
    }

    /// 这里只投影稳定诊断；来源链和上游正文保留给受控详情通道。
    pub fn record_provider_failure(&self, error: &crate::error::ProviderError) {
        use crate::error::ProviderErrorKind;

        if matches!(
            error.kind(),
            ProviderErrorKind::ProviderInfrastructureUnavailable
                | ProviderErrorKind::Transport
                | ProviderErrorKind::Protocol
                | ProviderErrorKind::Unavailable
                | ProviderErrorKind::Timeout
        ) && let Some(state) = &self.state
        {
            let state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.runtime_logging {
                tracing::warn!(target: "quality_probe", request_id = %state.request_id,
                    attempt_index = self.attempt_index, kind = error.kind().as_str(),
                    upstream_status = error.upstream_status(),
                    "Quality check dependency or transport failure");
            }
        }
        self.record("attempt.failed", json!({
            "kind": error.kind().as_str(), "sendState": format!("{:?}", error.send_state()),
            "recovery": {
                "replaySafe": error.replay_is_safe(),
                "retryProhibited": error.retry_is_prohibited(),
                "sameAccountRetryBlocked": error.same_account_retry_blocked(),
                "sameAccountCredentialRetry": error.retries_same_account(),
                "intent": error.pre_delivery_retry().map(|intent| format!("{intent:?}")),
                "continuationFailure": error.continuation_failure().map(|failure| format!("{failure:?}")),
                "continuationDisposition": error.continuation_recovery_disposition().map(|disposition| format!("{disposition:?}")),
                "retryAfterMs": error.retry_after().map(|delay| delay.as_millis()),
            },
            "diagnostic": error.diagnostic().map(|diagnostic| json!({
                "stage": diagnostic.stage(), "code": diagnostic.code(), "message": diagnostic.as_str(),
            })),
            "upstreamStatus": error.upstream_status(),
            "upstreamRequestId": error.upstream_request_id().map(|id| id.as_str()),
        }));
    }

    /// 同一个头部边界只采集一次：默认脱敏，显式开启 dump 时另存完整字节。
    /// facts 必须为调用方构造的安全对象；仅受控诊断头可明文保留，完整头部另存 dump。
    pub fn headers<'a>(
        &self,
        stage: &'static str,
        mut facts: Value,
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) {
        if self.state.is_none() {
            return;
        }
        let Some(facts_object) = facts.as_object_mut() else {
            return;
        };
        let headers: Vec<_> = headers.into_iter().collect();
        let summary = diagnostic_headers(
            headers
                .iter()
                .map(|(name, value)| (*name, std::str::from_utf8(value).unwrap_or("<binary>"))),
        );
        facts_object.insert("headers".to_owned(), summary);
        self.record(stage, facts);
        if tracing::enabled!(target: "request_dump", tracing::Level::INFO) {
            let values: Vec<_> = headers
                .iter()
                .map(|(name, value)| json!({"name": name, "valueBase64": STANDARD.encode(value)}))
                .collect();
            if let Ok(bytes) = serde_json::to_vec(&json!({"headers": values})) {
                self.dump(stage, &bytes);
            }
        }
    }

    /// 响应和传输事件保留有界摘要，包括未知事件和 metadata。
    /// 原文仅在现有 request_dump 开关打开时写入其独立文件。
    pub fn capture(&self, stage: &'static str, bytes: &[u8]) {
        self.dump(stage, bytes);
        self.capture_event(stage, bytes);
    }

    /// 独立报文捕获不依赖诊断时间线；请求事件只记录当前阶段字节数。
    pub fn capture_request(&self, stage: &'static str, bytes: &[u8]) {
        self.dump(stage, bytes);
        if self.is_enabled() {
            self.record(stage, json!({"body": {"bytes": bytes.len()}}));
        }
    }

    /// StreamCapture 已转储原始 chunk 时，只提取完整事件的安全摘要。
    pub fn capture_event(&self, stage: &'static str, bytes: &[u8]) {
        self.capture_named_event(stage, bytes, None);
    }

    pub fn capture_named_event(&self, stage: &'static str, bytes: &[u8], name: Option<&str>) {
        if !self.inspect_body(stage, bytes) {
            return;
        }
        if may_contain_delta_event(bytes, name) {
            match probe_json_event_type(bytes) {
                Ok(probed) => {
                    let event_type = probed.as_deref().or(name);
                    if let Some(event_type) = event_type.filter(|kind| kind.ends_with(".delta")) {
                        let (merged, kind) = self.merge_delta_by_name(stage, event_type);
                        if !merged {
                            let kind = kind.unwrap_or_else(|| diagnostic_event_type(event_type));
                            self.push(
                                stage,
                                json!({
                                    "body": body_fingerprint(bytes),
                                    "eventType": kind,
                                    "jsonValid": true,
                                    "metadata": null,
                                    "cacheUsage": null,
                                }),
                                true,
                            );
                        }
                        return;
                    }
                }
                Err(_) => {
                    self.record_event(stage, bytes, None, name);
                    return;
                }
            }
        }
        let parsed = serde_json::from_slice::<Value>(bytes).ok();
        self.record_event(stage, bytes, parsed.as_ref(), name);
    }

    /// 复用传输层对同一帧的解析结果，解析失败时仍按原始字节记录
    pub fn capture_parsed(&self, stage: &'static str, bytes: &[u8], parsed: Option<&Value>) {
        self.dump(stage, bytes);
        if self.inspect_body(stage, bytes) {
            self.record_event(stage, bytes, parsed, None);
        }
    }

    fn inspect_body(&self, stage: &'static str, bytes: &[u8]) -> bool {
        if !self.is_enabled() {
            return false;
        }
        if bytes.len() > MAX_JSON_INSPECTION_BYTES {
            self.record("capture.gap", json!({
                "reason": "json_inspection_size_limit", "stage": stage, "body": body_fingerprint(bytes)
            }));
            return false;
        }
        true
    }

    fn record_event(
        &self,
        stage: &'static str,
        bytes: &[u8],
        parsed: Option<&Value>,
        name: Option<&str>,
    ) {
        let event_type = parsed
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            .or(name);
        if stage == "upstream.event" {
            let terminal = match event_type {
                Some("response.failed" | "error") => Some("failed"),
                Some("response.incomplete") => Some("incomplete"),
                Some("response.completed") => Some(
                    match parsed
                        .as_ref()
                        .and_then(|value| value.pointer("/response/status"))
                        .and_then(Value::as_str)
                    {
                        Some("completed") => "completed",
                        Some("failed") => "failed",
                        Some("incomplete") => "incomplete",
                        _ => "unverified",
                    },
                ),
                _ => None,
            };
            if let Some(outcome) = terminal {
                self.record("upstream.business_result", json!({"outcome":outcome}));
            }
        }
        // 后缀只用于观测合并，不授予明文权限，未知事件用摘要区分
        let delta = event_type.is_some_and(|kind| kind.ends_with(".delta"));
        let mut precomputed_kind = None;
        if let Some(event_type) = event_type.filter(|_| delta) {
            let (merged, kind) = self.merge_delta_by_name(stage, event_type);
            if merged {
                return;
            }
            precomputed_kind = kind;
        }
        let kind = precomputed_kind.or_else(|| event_type.map(diagnostic_event_type));
        let data = json!({
            "body": body_fingerprint(bytes),
            "eventType": kind,
            "jsonValid": parsed.is_some(),
            "metadata": parsed.filter(|_| !delta)
                .map(|value| diagnostic_event_json(value, stage)),
            "cacheUsage": parsed.as_ref().and_then(|value| value.pointer("/response/usage")).map(|usage| json!({
                "cachedTokens": usage.pointer("/input_tokens_details/cached_tokens")
                    .and_then(Value::as_u64),
                "cacheWriteTokens": usage.pointer("/input_tokens_details/cache_write_tokens")
                    .and_then(Value::as_u64),
            })),
        });
        self.push(stage, data, delta);
    }

    /// 只记录业务解析边界，metadata 已由 transport 在解析前捕获
    pub fn wire_event(&self, protocol: &str, event_type: Option<&str>) {
        if !self.is_enabled() {
            return;
        }
        let delta = event_type.is_some_and(|kind| kind.ends_with(".delta"));
        let mut precomputed_kind = None;
        if let Some(event_type) = event_type.filter(|_| delta) {
            let (merged, kind) = self.merge_delta_by_name("provider.event", event_type);
            if merged {
                return;
            }
            precomputed_kind = kind;
        }
        let kind = precomputed_kind.or_else(|| event_type.map(diagnostic_event_type));
        self.push(
            "provider.event",
            json!({"protocol": protocol, "eventType": kind}),
            delta,
        );
    }

    // 合并只保留首帧证据，已知事件类型直接按字符串比较，避免每次合并都分配 Value
    fn merge_delta_by_name(&self, stage: &'static str, event_type: &str) -> (bool, Option<Value>) {
        let Some(state) = self.state.as_ref() else {
            return (false, None);
        };
        let kind = (!known_event_type(event_type)).then(|| body_fingerprint(event_type.as_bytes()));
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let merged = match &kind {
            None => state.merge_delta_str(self, stage, event_type),
            Some(summary) => state.merge_delta(self, stage, Some(summary)),
        };
        (merged, kind)
    }

    /// 完整报文捕获与摘要使用相同 request / attempt / exchange ID
    pub fn dump(&self, stage: &'static str, bytes: &[u8]) {
        if let Some(capture) = &self.capture {
            capture.body(stage, self.attempt_index, self.exchange_id, bytes);
        }
        if !tracing::enabled!(target: "request_dump", tracing::Level::INFO) {
            return;
        }
        if let Some(state) = &self.state {
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.runtime_logging {
                return;
            }
            state.wire_frames += 1;
            state.wire_bytes = state.wire_bytes.saturating_add(bytes.len() as u64);
            let wire_sequence = state.wire_frames;
            let chunk_count = bytes.len().div_ceil(32 * 1024).max(1);
            // Each log entry stays bounded even for images or very large WebSocket frames.
            for chunk_index in 0..chunk_count {
                let start = chunk_index * 32 * 1024;
                let chunk = &bytes[start..bytes.len().min(start + 32 * 1024)];
                tracing::info!(target: "request_dump", request_id = %state.request_id,
                    attempt_index = self.attempt_index, exchange_id = self.exchange_id,
                    stage, wire_sequence, chunk_index, chunk_count,
                    body_bytes = bytes.len(), body_base64 = %STANDARD.encode(chunk),
                    contains_sensitive_data = true, "diagnostic wire capture");
            }
        }
    }

    /// 与请求终态原子持久化；旧记录没有此字段，不伪造历史时间线。
    #[must_use]
    pub fn snapshot(&self) -> Option<Value> {
        let mut state = self
            .state
            .as_ref()?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            let snapshot = state.snapshot();
            if snapshot.to_string().len() <= MAX_TRACE_SNAPSHOT_BYTES {
                return Some(snapshot);
            }
            // Preserve evidence until ordinary events are exhausted, including metadata overhead.
            if !state.events.is_empty() {
                let index = if state.events.len() > HEAD_EVENTS {
                    HEAD_EVENTS
                } else {
                    0
                };
                let event = state.events.remove(index)?;
                state.bytes = state.bytes.saturating_sub(event.bytes);
                state.dropped_events += event.count;
            } else {
                let event = state.evidence.pop_front()?;
                state.evidence_bytes = state.evidence_bytes.saturating_sub(event.bytes);
                state.dropped_evidence_events += event.count;
                state.dropped_events += event.count;
            }
        }
    }

    fn push(&self, stage: &'static str, mut data: Value, coalesce: bool) {
        let Some(state) = &self.state else { return };
        let evidence = matches!(
            stage,
            "provider.request.input"
                | "provider.request.outbound"
                | "provider.request.account_scope"
                | "provider.response.usage"
                | "provider.response.parse_gap"
                | "request.usage"
                | "request.finished"
                | "attempt.failed"
                | "retry.decided"
                | "capture.gap"
        );
        let mut encoded = serde_json::to_vec(&data).unwrap_or_default();
        if encoded.len() > if evidence { 16 * 1024 } else { MAX_DATA_BYTES } {
            let original = data;
            data = json!({"truncated": true, "summary": body_fingerprint(&encoded),
                "eventType": original.get("eventType"), "body": original.get("body"),
                "jsonValid": original.get("jsonValid"),
                "cacheUsage": original.get("cacheUsage"),
            });
            if stage == "attempt.failed" {
                data = json!({"truncated": true, "summary": body_fingerprint(&encoded)});
                for key in ["kind", "sendState"] {
                    if let Some(value) = original.get(key).and_then(Value::as_str) {
                        data[key] = json!(super::capture::bounded(value, 64));
                    }
                }
                data["upstreamStatus"] =
                    json!(original.get("upstreamStatus").and_then(Value::as_u64));
                if let Some(recovery) = original.get("recovery").and_then(Value::as_object) {
                    let mut kept = json!({});
                    for key in [
                        "replaySafe",
                        "retryProhibited",
                        "sameAccountRetryBlocked",
                        "sameAccountCredentialRetry",
                    ] {
                        kept[key] = json!(recovery.get(key).and_then(Value::as_bool));
                    }
                    data["recovery"] = kept;
                }
                if let Some(diagnostic) = original.get("diagnostic").and_then(Value::as_object) {
                    let mut kept = json!({});
                    for (key, limit) in [("stage", 96), ("code", 96), ("message", 256)] {
                        if let Some(value) = diagnostic.get(key).and_then(Value::as_str) {
                            kept[key] = json!(super::capture::bounded(value, limit));
                        }
                    }
                    data["diagnostic"] = kept;
                }
            }
            encoded = serde_json::to_vec(&data).unwrap_or_default();
        }
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if coalesce && state.merge_delta(self, stage, data.get("eventType")) {
            return;
        }
        let (sequence, elapsed_ms) = state.advance(stage);
        // 普通日志只输出有界安全事实；进程意外退出时仍可按 ID 检索已发生阶段。
        if state.runtime_logging {
            tracing::info!(target: "request_trace", request_id = %state.request_id,
                attempt_index = self.attempt_index, exchange_id = self.exchange_id,
                sequence, elapsed_ms, stage, data = %data, "request trace");
        }
        let bytes = encoded.len() + 256;
        let event = TraceEvent {
            sequence,
            last_sequence: sequence,
            elapsed_ms,
            last_elapsed_ms: elapsed_ms,
            attempt_index: self.attempt_index,
            exchange_id: self.exchange_id,
            stage,
            count: 1,
            data,
            bytes,
        };
        if evidence {
            state.evidence_bytes += bytes;
            state.evidence.push_back(event);
            while state.evidence.len() > MAX_EVIDENCE_EVENTS
                || state.evidence_bytes > MAX_EVIDENCE_BYTES
            {
                if let Some(event) = state.evidence.pop_front() {
                    state.evidence_bytes = state.evidence_bytes.saturating_sub(event.bytes);
                    state.dropped_evidence_events += event.count;
                    state.dropped_events += event.count;
                }
            }
            return;
        }
        state.bytes += bytes;
        state.events.push_back(event);
        while state.events.len() > MAX_EVENTS || state.bytes > MAX_BUFFER_BYTES {
            // Preserve failures and retry decisions ahead of routine middle-of-stream events.
            // Head/tail and important stages compete under the same hard memory limit.
            let index = (HEAD_EVENTS..state.events.len().saturating_sub(8))
                .find(|index| {
                    !matches!(
                        state.events[*index].stage,
                        "attempt.started"
                            | "account.selection"
                            | "account.selected"
                            | "attempt.failed"
                            | "retry.decided"
                            | "upstream.close"
                            | "upstream.read.failed"
                            | "capture.gap"
                            | "request.finished"
                    )
                })
                .unwrap_or(if state.events.len() > HEAD_EVENTS {
                    HEAD_EVENTS
                } else {
                    0
                });
            if let Some(event) = state.events.remove(index) {
                state.bytes = state.bytes.saturating_sub(event.bytes);
                state.dropped_events += event.count;
            }
        }
    }
}

impl TraceState {
    fn advance(&mut self, stage: &'static str) -> (u64, u64) {
        self.sequence += 1;
        *self.stage_counts.entry(stage).or_default() += 1;
        let elapsed_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        (self.sequence, elapsed_ms)
    }

    fn merge_delta(
        &mut self,
        context: &TraceContext,
        stage: &'static str,
        kind: Option<&Value>,
    ) -> bool {
        self.merge_delta_where(context, stage, |current| current == kind)
    }

    fn merge_delta_str(
        &mut self,
        context: &TraceContext,
        stage: &'static str,
        event_type: &str,
    ) -> bool {
        self.merge_delta_where(context, stage, |current| {
            current.and_then(Value::as_str) == Some(event_type)
        })
    }

    fn merge_delta_where(
        &mut self,
        context: &TraceContext,
        stage: &'static str,
        matches_kind: impl FnOnce(Option<&Value>) -> bool,
    ) -> bool {
        let Some(index) = self.events.iter().rposition(|event| {
            event.stage == stage
                && event.attempt_index == context.attempt_index
                && event.exchange_id == context.exchange_id
        }) else {
            return false;
        };
        if !matches_kind(self.events[index].data.get("eventType")) {
            return false;
        }
        let (sequence, elapsed_ms) = self.advance(stage);
        let last = &mut self.events[index];
        last.count += 1;
        last.last_sequence = sequence;
        last.last_elapsed_ms = elapsed_ms;
        true
    }

    fn snapshot(&self) -> Value {
        let mut events = self
            .events
            .iter()
            .chain(self.evidence.iter())
            .collect::<Vec<_>>();
        events.sort_unstable_by_key(|event| event.sequence);
        json!({
            "schemaVersion": 1, "requestId": self.request_id, "turnHash": self.turn_hash,
            "startedAtUnixMs": self.started_at_ms, "totalEvents": self.sequence,
            "droppedEvents": self.dropped_events, "maxEvents": MAX_EVENTS + MAX_EVIDENCE_EVENTS,
            "maxRoutineEvents": MAX_EVENTS, "maxEvidenceEvents": MAX_EVIDENCE_EVENTS,
            "captureMode": "sanitized", "events": events,
            "droppedEvidenceEvents": self.dropped_evidence_events,
            "stageCounts": self.stage_counts,
            "maxEvidenceBytes": MAX_EVIDENCE_BYTES,
            "maxSnapshotBytes": MAX_TRACE_SNAPSHOT_BYTES,
            "wireDumpEnabled": self.runtime_logging && tracing::enabled!(target: "request_dump", tracing::Level::INFO),
            "wireFrames": self.wire_frames, "wireBytes": self.wire_bytes,
            "maxBufferBytes": MAX_BUFFER_BYTES + MAX_EVIDENCE_BYTES,
            "maxRoutineBufferBytes": MAX_BUFFER_BYTES, "headEvents": HEAD_EVENTS,
            "snapshotBoundary": "execution_finalization",
        })
    }
}

impl Drop for TraceState {
    fn drop(&mut self) {
        if !self.runtime_logging {
            return;
        }
        tracing::info!(target: "request_trace", request_id = %self.request_id,
            stage = "request.trace.closed", total_events = self.sequence,
            dropped_events = self.dropped_events, wire_frames = self.wire_frames,
            wire_bytes = self.wire_bytes, "request diagnostic capture closed");
    }
}

fn may_contain_delta_event(bytes: &[u8], name: Option<&str>) -> bool {
    // IgnoredAny 不提供完整 Value 的深度与字符串校验
    // 快路径只处理普通 ASCII 扁平对象，其他形状由原解析器决定诊断事实
    let object = bytes.trim_ascii_start();
    if object.first() != Some(&b'{')
        || object[1..]
            .iter()
            .any(|b| !b.is_ascii() || matches!(b, b'{' | b'[' | b'\\' | b'$'))
    {
        return false;
    }
    if name.is_some_and(|kind| kind.ends_with(".delta")) {
        return true;
    }
    let mut rest = bytes;
    while let Some(dot) = rest.iter().position(|byte| *byte == b'.') {
        rest = &rest[dot + 1..];
        if rest.starts_with(b"delta") {
            return true;
        }
    }
    false
}

// 校验完整 JSON 语法并仅提取顶层字符串 type，避免为可合并的 delta 帧构造整棵 Value 树
fn probe_json_event_type(bytes: &[u8]) -> Result<Option<Cow<'_, str>>, serde_json::Error> {
    use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

    macro_rules! accept_non_string_primitives {
        ($wrap:ident) => {
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_i128<E>(self, _: i128) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_u128<E>(self, _: u128) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok($wrap(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok($wrap(None))
            }
        };
    }

    struct MapKeyIsType(bool);

    impl<'de> Deserialize<'de> for MapKeyIsType {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct KeyVisitor;

            impl<'de> Visitor<'de> for KeyVisitor {
                type Value = MapKeyIsType;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a JSON object key")
                }

                fn visit_borrowed_str<E>(self, value: &'de str) -> Result<Self::Value, E> {
                    Ok(MapKeyIsType(value == "type"))
                }

                fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                    Ok(MapKeyIsType(value == "type"))
                }
            }

            deserializer.deserialize_str(KeyVisitor)
        }
    }

    struct OptionalString<'a>(Option<Cow<'a, str>>);

    impl<'de> Deserialize<'de> for OptionalString<'de> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct StringOrIgnored;

            impl<'de> Visitor<'de> for StringOrIgnored {
                type Value = OptionalString<'de>;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("any valid JSON value")
                }

                accept_non_string_primitives!(OptionalString);

                fn visit_borrowed_str<E>(self, value: &'de str) -> Result<Self::Value, E> {
                    Ok(OptionalString(Some(Cow::Borrowed(value))))
                }

                fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                    Ok(OptionalString(Some(Cow::Owned(value.to_owned()))))
                }

                fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                    Ok(OptionalString(Some(Cow::Owned(value))))
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                    Ok(OptionalString(None))
                }
            }

            deserializer.deserialize_any(StringOrIgnored)
        }
    }

    struct EventProbe<'a>(Option<Cow<'a, str>>);

    impl<'de> Deserialize<'de> for EventProbe<'de> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct ProbeVisitor;

            impl<'de> Visitor<'de> for ProbeVisitor {
                type Value = EventProbe<'de>;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("any valid JSON value")
                }

                accept_non_string_primitives!(EventProbe);

                fn visit_borrowed_str<E>(self, _: &'de str) -> Result<Self::Value, E> {
                    Ok(EventProbe(None))
                }

                fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                    Ok(EventProbe(None))
                }

                fn visit_string<E>(self, _: String) -> Result<Self::Value, E> {
                    Ok(EventProbe(None))
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut event_type = None;
                    while let Some(MapKeyIsType(is_type)) = map.next_key::<MapKeyIsType>()? {
                        if is_type {
                            // 重复键与 serde_json::Value 一致，以后出现的值为准
                            event_type = map.next_value::<OptionalString<'de>>()?.0;
                        } else {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                    Ok(EventProbe(event_type))
                }
            }

            deserializer.deserialize_any(ProbeVisitor)
        }
    }

    serde_json::from_slice::<EventProbe<'_>>(bytes).map(|probe| probe.0)
}
