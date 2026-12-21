//! Client Key scoped outbound correlations; background and Live retain installation scope.
//! Local scheduling and opaque response/call IDs stay original.

use bytes::Bytes;
use gateway_core::policy::ClientApiKeyId;
use gateway_protocol::openai::CodexGuardianRole;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Clone, Copy)]
enum CorrelationScope<'a> {
    ClientKey(&'a str),
    AccountInstallation(&'a str),
}

#[derive(Clone, Copy)]
pub(crate) struct AccountCorrelation<'a> {
    scope: CorrelationScope<'a>,
    originals: Option<&'a BTreeMap<String, String>>,
    mapped: Option<&'a RefCell<BTreeMap<String, String>>>,
}

impl<'a> AccountCorrelation<'a> {
    pub(crate) fn for_request(key: Option<&'a str>, installation: Option<&'a str>) -> Option<Self> {
        let scope = key
            .filter(|value| !value.trim().is_empty())
            .map(CorrelationScope::ClientKey)
            .or_else(|| installation.map(CorrelationScope::AccountInstallation))?;
        Some(Self {
            scope,
            originals: None,
            mapped: None,
        })
    }

    pub(super) fn with_originals(mut self, originals: &'a BTreeMap<String, String>) -> Self {
        self.originals = Some(originals);
        self
    }

    pub(super) fn recording(mut self, mapped: &'a RefCell<BTreeMap<String, String>>) -> Self {
        self.mapped = Some(mapped);
        self
    }

    fn original<'b>(&'b self, value: &'b str) -> &'b str {
        self.originals
            .and_then(|originals| originals.get(value))
            .map_or(value, String::as_str)
    }

    fn record(self, original: &str, mapped: String) -> String {
        if let Some(originals) = self.mapped {
            originals
                .borrow_mut()
                .insert(mapped.clone(), original.to_owned());
        }
        mapped
    }

    // One mapping domain preserves equal references across session/thread/cache fields.
    pub(super) fn derive(self, anchor: &str) -> String {
        let anchor = self.original(anchor);
        let mut hash = Sha256::new();
        match self.scope {
            CorrelationScope::ClientKey(key) => {
                hash.update(b"codex-client-key-correlation-v1\0");
                hash.update(key.as_bytes());
            }
            CorrelationScope::AccountInstallation(installation) => {
                hash.update(b"codex-account-correlation-v1\0");
                hash.update(installation.as_bytes());
            }
        }
        hash.update(b"\0");
        hash.update(anchor.as_bytes());
        let mut bytes: [u8; 16] = hash.finalize()[..16].try_into().expect("SHA-256 prefix");
        if let Some(id) = uuid::Uuid::parse_str(anchor).ok().filter(|id| {
            id.get_version() == Some(uuid::Version::SortRand)
                && id.get_variant() == uuid::Variant::RFC4122
        }) {
            // Official UUIDv7: keep creation time and scope only its random component.
            bytes[..6].copy_from_slice(&id.as_bytes()[..6]);
            bytes[6] = (bytes[6] & 0x0f) | 0x70;
        } else {
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
        }
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        self.record(anchor, uuid::Uuid::from_bytes(bytes).to_string())
    }

    pub(crate) fn field(self, name: &str, value: &str) -> Option<String> {
        if value.is_empty() {
            return None;
        }
        if !matches!(
            name,
            "session_id"
                | "session-id"
                | "sessionId"
                | "thread_id"
                | "thread-id"
                | "threadId"
                | "conversation_id"
                | "conversationId"
                | "parent_thread_id"
                | "guardian_classifier_source_thread_id"
                | "prediction_source_thread_id"
                | "parentThreadId"
                | "x-codex-parent-thread-id"
                | "forked_from_thread_id"
                | "forkedFromThreadId"
                | "root_thread_id"
                | "rootThreadId"
                | "x-client-request-id"
                | "client_request_id"
                | "prompt_cache_key"
                | "window_id"
                | "context_window_id"
                | "contextWindowId"
                | "codexWindowId"
                | "x-codex-window-id"
        ) {
            return None;
        }
        let original = self.original(value);
        // Only official composite windows carry a thread UUID and a canonical u64.
        if matches!(name, "window_id" | "x-codex-window-id" | "codexWindowId")
            && let Some((thread_id, number)) = original.split_once(':')
            && uuid::Uuid::parse_str(thread_id).is_ok()
            && number
                .parse::<u64>()
                .is_ok_and(|value| value.to_string() == number)
        {
            return Some(self.record(original, format!("{}:{number}", self.derive(thread_id))));
        }
        Some(self.derive(value))
    }

    fn guardian_cache_key(
        self,
        body: &Map<String, Value>,
        role: CodexGuardianRole,
    ) -> Option<String> {
        let cache = self.original(gateway_protocol::request::prompt_cache_key(body)?);
        let (prefix, thread) = cache.split_once(':')?;
        uuid::Uuid::parse_str(thread).ok()?;
        let metadata = body.get("client_metadata")?;
        let matches = match (role, prefix) {
            (CodexGuardianRole::Reviewer, "guardian") => {
                self.original(metadata.get("x-codex-parent-thread-id")?.as_str()?) == thread
            }
            (CodexGuardianRole::Classifier, "guardian-v2") => {
                let turn: Value =
                    serde_json::from_str(metadata.get("x-codex-turn-metadata")?.as_str()?).ok()?;
                self.original(turn.get("guardian_classifier_source_thread_id")?.as_str()?) == thread
            }
            _ => return None,
        };
        matches.then(|| self.record(cache, format!("{prefix}:{}", self.derive(thread))))
    }

    pub(super) fn scope_fields(
        self,
        object: &mut Map<String, Value>,
        guardian: Option<CodexGuardianRole>,
    ) {
        // Resolve the composite key against unmodified metadata, never against a projected ID.
        let mut cache = guardian.and_then(|role| self.guardian_cache_key(object, role));
        for (key, value) in object {
            let Value::String(raw) = value else { continue };
            if key == "prompt_cache_key"
                && let Some(scoped) = cache.take()
            {
                *raw = scoped;
            } else if let Some(scoped) = self.field(key, raw) {
                *raw = scoped;
            }
        }
    }

    pub(crate) fn scope_metadata(self, raw: &str) -> Option<String> {
        super::request::scope_raw_turn_correlations(raw, self)
    }

    fn scope_header(self, headers: &mut HeaderMap, name: &'static str) {
        let values: Vec<_> = headers
            .get_all(name)
            .iter()
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|raw| self.field(name, raw))
                    .and_then(|raw| HeaderValue::from_str(&raw).ok())
                    .unwrap_or_else(|| value.clone())
            })
            .collect();
        headers.remove(name);
        for value in values {
            headers.append(name, value);
        }
    }

    pub(crate) fn scope_endpoint_headers(self, headers: &mut HeaderMap) {
        for name in [
            "session-id",
            "session_id",
            "conversation_id",
            "thread-id",
            "x-client-request-id",
            "x-codex-window-id",
            "x-codex-parent-thread-id",
        ] {
            self.scope_header(headers, name);
        }
        if let Some(raw) = headers
            .get("x-codex-turn-metadata")
            .and_then(|v| v.to_str().ok())
            && let Some(scoped) = self.scope_metadata(raw)
            && let Ok(value) = HeaderValue::from_str(&scoped)
        {
            headers.insert("x-codex-turn-metadata", value);
        }
    }
}

pub(super) fn switched_turn_metadata_profile(
    value: &HeaderValue,
    switch: &super::protocol::responses::AccountSwitch,
    scope: AccountCorrelation<'_>,
) -> Option<String> {
    if switch.turn_ids.is_empty() {
        return None;
    }
    let mut metadata = serde_json::from_slice::<Map<String, Value>>(value.as_bytes()).ok()?;
    for (index, name, id) in &switch.turn_ids {
        if !metadata.contains_key(name) {
            let id = if id.is_empty() {
                String::new()
            } else {
                scope.field(name, id)?
            };
            metadata.shift_insert(
                (*index).min(metadata.len()),
                name.clone(),
                Value::String(id),
            );
        }
    }
    super::request::encode_turn_metadata(&metadata)
}

pub(super) fn omit_git_session_ids(fields: &mut Map<String, Value>) {
    let mut body = Value::Object(std::mem::take(fields));
    scope_git_context(&mut body, None);
    if let Value::Object(restored) = body {
        *fields = restored;
    }
}

pub(super) fn scope_git_context(body: &mut Value, scope: Option<AccountCorrelation<'_>>) {
    crate::automatic_context::map_git_contexts(body, |git| {
        let Some(scope) = scope else {
            return git.as_object_mut().map_or(0, |object| {
                let before = object.len();
                object.remove("sessionId");
                object.remove("threadId");
                before - object.len()
            });
        };
        let mut changed = 0;
        for name in ["sessionId", "threadId"] {
            if let Some(Value::String(raw)) = git.get_mut(name)
                && let Some(mapped) = scope.field(name, raw)
            {
                *raw = mapped;
                changed += 1;
            }
        }
        changed
    });
}

pub(crate) fn scope_file_thread(
    body: &Bytes,
    raw: &serde_json::value::RawValue,
    original: &str,
    key: &ClientApiKeyId,
) -> Bytes {
    let identity = AccountCorrelation::for_request(Some(key.as_str()), None).expect("client key");
    replace_body_fragment(
        body,
        raw.get(),
        &format!("\"{}\"", identity.derive(original)),
    )
}

// raw 必须借用自 body，按位置替换，避免误改内容相同的其他字段
pub(crate) fn replace_body_fragment(body: &[u8], raw: &str, replacement: &str) -> Bytes {
    let offset = raw.as_ptr() as usize - body.as_ptr() as usize;
    let mut scoped = Vec::with_capacity(body.len() - raw.len() + replacement.len());
    scoped.extend_from_slice(&body[..offset]);
    scoped.extend_from_slice(replacement.as_bytes());
    scoped.extend_from_slice(&body[offset + raw.len()..]);
    scoped.into()
}

pub(crate) fn scope_mcp_metadata(meta: &mut Map<String, Value>, key: &ClientApiKeyId) {
    let identity = AccountCorrelation::for_request(Some(key.as_str()), None).expect("client key");
    for (name, field) in [
        ("threadId", "threadId"),
        ("sessionId", "sessionId"),
        ("windowId", "window_id"),
    ] {
        if let Some(Value::String(value)) = meta.get_mut(name)
            && let Some(scoped) = identity.field(field, value)
        {
            *value = scoped;
        }
    }
    match meta.get_mut("x-codex-turn-metadata") {
        Some(Value::Object(turn)) => identity.scope_fields(turn, None),
        Some(Value::String(turn)) => {
            if let Some(scoped) = identity.scope_metadata(turn) {
                *turn = scoped;
            }
        }
        _ => {}
    }
}
