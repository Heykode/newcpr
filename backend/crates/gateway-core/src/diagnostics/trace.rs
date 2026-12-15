//! 首部与最近事件同时保留，流式 delta 合并，所有淘汰均有计数。

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};

use super::capture::{bounded, diagnostic_event_json, diagnostic_event_type};
use super::{body_fingerprint, diagnostic_headers};

/// Shared encoded snapshot limit for trace producers and persistent storage.
pub const MAX_TRACE_SNAPSHOT_BYTES: usize = 128 * 1024;

const MAX_EVENTS: usize = 128;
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
    pub(crate) fn audit_only(request_id: &str) -> Self {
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

    /// 入站 JSON 先记录再解析业务语义，包括未知事件和 metadata。
    /// 原文仅在现有 request_dump 开关打开时写入其独立文件。
    pub fn capture(&self, stage: &'static str, bytes: &[u8]) {
        self.dump(stage, bytes);
        self.capture_event(stage, bytes);
    }

    /// StreamCapture 已转储原始 chunk 时，只提取完整事件的安全摘要。
    pub fn capture_event(&self, stage: &'static str, bytes: &[u8]) {
        self.capture_named_event(stage, bytes, None);
    }

    pub fn capture_named_event(&self, stage: &'static str, bytes: &[u8], name: Option<&str>) {
        if self.state.is_none() {
            return;
        }
        let fingerprint = body_fingerprint(bytes);
        if bytes.len() > 128 * 1024 {
            self.record("capture.gap", json!({"reason": "json_inspection_size_limit", "stage": stage, "body": fingerprint}));
            return;
        }
        let parsed = serde_json::from_slice::<Value>(bytes).ok();
        let event_type = parsed
            .as_ref()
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
        // 后缀只用于观测合并，不授予明文权限；未知事件用摘要区分，避免合并成同一类。
        let delta = event_type.is_some_and(|kind| kind.ends_with(".delta"));
        let data = json!({
            "body": fingerprint,
            "eventType": event_type.map(diagnostic_event_type),
            "jsonValid": parsed.is_some(),
            "metadata": parsed.as_ref().filter(|_| !delta)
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

    /// 只记录业务解析边界；metadata 已由 transport 在解析前捕获。
    pub fn wire_event(&self, protocol: &str, event_type: Option<&str>) {
        let delta = event_type.is_some_and(|kind| kind.ends_with(".delta"));
        self.push(
            "provider.event",
            json!({
                "protocol": protocol,
                "eventType": event_type.map(diagnostic_event_type),
            }),
            delta,
        );
    }

    /// 完整报文捕获与摘要使用相同 request / attempt / exchange ID。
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
        state.sequence += 1;
        *state.stage_counts.entry(stage).or_default() += 1;
        let sequence = state.sequence;
        let elapsed_ms = u64::try_from(state.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if coalesce
            && let Some(last) = state.events.iter_mut().rev().find(|event| {
                event.stage == stage
                    && event.attempt_index == self.attempt_index
                    && event.exchange_id == self.exchange_id
            })
            && last.stage == stage
            && last.attempt_index == self.attempt_index
            && last.exchange_id == self.exchange_id
            && last.data.get("eventType") == data.get("eventType")
        {
            last.count += 1;
            last.last_sequence = sequence;
            last.last_elapsed_ms = elapsed_ms;
            return;
        }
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
