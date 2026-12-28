//! OpenAI 会话及子线程到 Store 不透明账号亲和键及诊断上下文的单向派生。

use std::time::Duration;

use gateway_core::account::AccountAffinity;
use gateway_core::operation::RawJsonPayload;
use gateway_core::policy::ClientApiKeyId;
use gateway_core::provider_ports::{ProviderSessionAffinityKey, ProviderSessionAlias};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::transport::protocol::responses::CodexResponsesRequest;
use crate::transport::request::{derive_conversation_anchor, message_text_parts};

// 绑定失败会阻止发送，预算容纳短暂调度抖动；可丢失的策略排除记录保持独立预算
pub(crate) const SESSION_AFFINITY_TIMEOUT: Duration = Duration::from_millis(500);

const CLIENT_CACHE_PREFERENCE: &str = "client-cache-preference";
const CONTENT_PREFERENCE: &str = "content-preference";

const AFFINITY_KEY_HASH_LENGTH: usize = 12;
pub(crate) const CODEX_ROOT_SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// 一次请求派生出的账号亲和键及其结构化日志上下文。
#[derive(Clone)]
pub(crate) struct CodexSessionAffinity {
    mode: AccountAffinity,
    resolved_alias: Option<ProviderSessionAlias>,
    key: Option<ProviderSessionAffinityKey>,
    root_key: Option<ProviderSessionAffinityKey>,
    migration_key: Option<ProviderSessionAffinityKey>,
    guardian_parent_preference_key: Option<ProviderSessionAffinityKey>,
    guardian_parent_record_key: Option<ProviderSessionAffinityKey>,
    turn_alias_key: Option<ProviderSessionAffinityKey>,
    turn_alias_required: bool,
    response_turn_contract: bool,
    follow_only: bool,
    key_hash: String,
    anchor_source: &'static str,
    anchor: String,
    session_id: Option<String>,
}

impl CodexSessionAffinity {
    fn turn_alias_only(turn_alias_key: ProviderSessionAffinityKey) -> Self {
        Self {
            mode: AccountAffinity::Strict,
            resolved_alias: None,
            key: None,
            root_key: None,
            migration_key: None,
            guardian_parent_preference_key: None,
            guardian_parent_record_key: None,
            key_hash: short_key_hash(&turn_alias_key),
            turn_alias_key: Some(turn_alias_key),
            turn_alias_required: true,
            response_turn_contract: false,
            follow_only: false,
            anchor_source: "turn-session",
            anchor: String::new(),
            session_id: None,
        }
    }

    pub(crate) fn with_resolved_turn_alias(mut self, alias: &ProviderSessionAlias) -> Self {
        if self.binding_key().is_none() {
            self.key = Some(alias.session_key().clone());
            self.key_hash = short_key_hash(alias.session_key());
        }
        self.resolved_alias = Some(alias.clone());
        self
    }

    pub(crate) fn with_policy(mut self, mode: AccountAffinity) -> Self {
        self.mode = mode;
        self
    }

    fn alias_binding_key<'a>(
        &self,
        alias: &'a ProviderSessionAlias,
    ) -> &'a ProviderSessionAffinityKey {
        alias.root_session_key().unwrap_or(alias.session_key())
    }

    pub(crate) fn accepts_turn_alias(&self, alias: &ProviderSessionAlias) -> bool {
        // Upstream turn aliases identify the root session. A sibling's separate
        // transport key does not make its shared-root alias incompatible.
        self.binding_key()
            .is_none_or(|key| key == self.alias_binding_key(alias))
            && (!self.response_turn_contract
                || self.follow_only == (alias.follow_only() || alias.root_session_key().is_some()))
    }

    pub(crate) fn alias_record(&self) -> Option<ProviderSessionAlias> {
        self.resolved_alias.clone().or_else(|| {
            Some(
                // Preserve legacy records on renewal; new records use the root
                // directly, with the child follow-only fact independent of mode.
                ProviderSessionAlias::new(self.binding_key()?.clone(), self.follow_only),
            )
        })
    }

    #[must_use]
    pub(crate) fn key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.binding_key()
    }

    pub(crate) fn root_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.resolved_alias
            .as_ref()
            .and_then(ProviderSessionAlias::root_session_key)
            .or(self.root_key.as_ref())
    }

    pub(crate) fn turn_alias_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.turn_alias_key.as_ref()
    }

    pub(crate) fn with_advisory_turn_alias(mut self) -> Self {
        self.turn_alias_required = false;
        self
    }

    pub(crate) const fn turn_alias_required(&self) -> bool {
        self.turn_alias_required
    }

    pub(crate) fn follow_only(&self) -> bool {
        self.mode == AccountAffinity::Strict
            && (self.follow_only
                || self
                    .resolved_alias
                    .as_ref()
                    .is_some_and(|alias| alias.follow_only() || alias.root_session_key().is_some()))
    }

    pub(crate) fn binding_key(&self) -> Option<&ProviderSessionAffinityKey> {
        if let Some(alias) = self.resolved_alias.as_ref() {
            Some(self.alias_binding_key(alias))
        } else {
            self.root_key.as_ref().or(self.key.as_ref())
        }
    }

    pub(crate) fn migration_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.migration_key.as_ref()
    }

    pub(crate) fn guardian_parent_preference_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.guardian_parent_preference_key.as_ref()
    }

    pub(crate) fn with_guardian_record_from(mut self, source: Option<&Self>) -> Self {
        self.guardian_parent_record_key =
            source.and_then(Self::guardian_parent_record_key).cloned();
        self
    }

    pub(crate) fn guardian_parent_record_key(&self) -> Option<&ProviderSessionAffinityKey> {
        self.guardian_parent_record_key.as_ref()
    }

    /// Keep both identities; the frozen policy selects the account-binding key.
    fn with_thread(mut self, thread_id: Option<&str>) -> Option<Self> {
        if let Some(thread_id) = non_empty(thread_id)
            && self
                .session_id
                .as_deref()
                .is_some_and(|root| root != thread_id)
        {
            let parent_key = self.key.as_ref()?;
            let child_key = opaque_affinity_key(
                "child-thread",
                &format!("{}\0{thread_id}", parent_key.expose_to_store()),
            )?;
            self.root_key = Some(self.key.replace(child_key)?);
            self.key_hash = short_key_hash(self.key.as_ref()?);
            self.follow_only = true;
            self.anchor_source = "child-thread";
            self.anchor = thread_id.to_owned();
        }
        Some(self)
    }

    pub(crate) fn with_turn_alias(
        mut self,
        turn_alias_key: Option<ProviderSessionAffinityKey>,
    ) -> Self {
        self.turn_alias_key = turn_alias_key;
        self
    }

    #[must_use]
    pub(crate) fn key_hash(&self) -> &str {
        &self.key_hash
    }

    /// 返回可持久化的客户端作用域不透明会话关联值。
    #[must_use]
    pub(crate) fn persistence_hash(&self) -> Option<&str> {
        self.key().map(ProviderSessionAffinityKey::expose_to_store)
    }

    #[must_use]
    pub(crate) const fn anchor_source(&self) -> &'static str {
        self.anchor_source
    }

    #[must_use]
    pub(crate) fn is_cache_preference(&self) -> bool {
        matches!(
            self.anchor_source,
            CLIENT_CACHE_PREFERENCE | CONTENT_PREFERENCE
        )
    }

    pub(crate) fn anchor(&self) -> &str {
        if self.is_cache_preference() {
            self.key_hash()
        } else {
            &self.anchor
        }
    }

    #[must_use]
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    #[must_use]
    pub(crate) const fn session_id_present(&self) -> bool {
        self.session_id.is_some()
    }

    #[must_use]
    pub(crate) fn into_key(self) -> Option<ProviderSessionAffinityKey> {
        self.binding_key().cloned()
    }
}

/// Messages identities participate only in account affinity, never OpenAI turn ownership.
pub(crate) fn derive_messages_session_affinity(
    payload: &gateway_core::operation::ProtocolPayload,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    if payload.protocol() != gateway_protocol::anthropic::ANTHROPIC_PROTOCOL {
        return None;
    }
    let passthrough = crate::transport::request::decode_passthrough_headers(payload.context());
    let header = passthrough
        .get("x-claude-code-session-id")
        .and_then(|value| value.to_str().ok());
    let session = gateway_protocol::anthropic::claude_session_id(payload.body(), header)?;
    session_affinity(
        "claude-session",
        session.clone(),
        Some(session),
        client_api_key_id,
    )
}

/// Chat keeps explicit account routing while conversion and native turn ownership stay separate.
pub(crate) fn derive_chat_session_affinity(
    payload: &gateway_core::operation::ProtocolPayload,
    client_api_key_id: &ClientApiKeyId,
    allow_preference: bool,
) -> Option<CodexSessionAffinity> {
    if payload.protocol() != gateway_protocol::chat_completions::CHAT_PROTOCOL {
        return None;
    }
    let body = payload.body();
    let context = payload.context();
    let session = gateway_protocol::openai::codex_account_session_id(body, context);
    let mut affinity = if let Some(session) = session.as_ref() {
        session_affinity(
            "root-session",
            session.clone(),
            Some(session.clone()),
            client_api_key_id,
        )?
    } else {
        let hint = gateway_protocol::openai::OpenAiSchedulingSessionHint::from_context(context)?;
        if !allow_preference && hint.is_generation_preference() {
            return None;
        }
        scheduling_hint_affinity(&hint, client_api_key_id)?
    };
    let thread = gateway_protocol::openai::codex_account_thread_id(body, context);
    affinity.follow_only = match session.as_ref().zip(thread.as_ref()) {
        Some((session, thread)) => session != thread,
        None => gateway_protocol::openai::codex::turn_subagent_kind(
            body,
            gateway_protocol::openai::codex::context_turn_metadata(body, context),
        )
        .is_some(),
    };
    Some(affinity)
}

/// Observation records only the binding key, never the migration or Guardian preference.
pub(crate) fn observed_codex_affinity(
    body: &Map<String, Value>,
    context: &Map<String, Value>,
    client: &ClientApiKeyId,
) -> Option<String> {
    let session = gateway_protocol::openai::codex_account_session_id(body, context);
    let affinity = if non_empty(session.as_deref()).is_some() {
        root_session_affinity(session.as_deref(), client)?
    } else if body
        .get("previous_response_id")
        .and_then(Value::as_str)
        .is_none()
    {
        let hint = gateway_protocol::openai::OpenAiSchedulingSessionHint::from_context(context)?;
        scheduling_hint_affinity(&hint, client)?
    } else {
        return None;
    };
    affinity.persistence_hash().map(ToOwned::to_owned)
}

pub(crate) fn derive_codex_session_affinity(
    request: &CodexResponsesRequest,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let session_id = non_empty(request.client_account_session_id.as_deref());
    let guardian_parent = request.guardian_parent_thread_id();
    let preference = guardian_parent
        .as_deref()
        .and_then(|parent| guardian_parent_affinity_key(parent, client_api_key_id));
    let record = guardian_parent
        .is_none()
        .then(|| non_empty(request.client_thread_id.as_deref()))
        .flatten()
        .and_then(|thread| guardian_parent_affinity_key(thread, client_api_key_id));
    let mut affinity = if let Some(session) = session_id {
        session_affinity(
            "root-session",
            session.to_owned(),
            Some(session.to_owned()),
            client_api_key_id,
        )?
    } else if request.previous_response_id().is_none()
        && let Some(hint) = request.scheduling_session_hint.as_ref()
    {
        let mut affinity = scheduling_hint_affinity(hint, client_api_key_id)?;
        // Existing local hints may inherit an eligible legacy binding once. The
        // legacy content identity itself is never exposed as a real session.
        affinity.migration_key =
            derive_account_affinity_anchor(request).and_then(|(source, anchor)| {
                session_affinity(source, anchor, None, client_api_key_id)?.into_key()
            });
        affinity
    } else {
        return preference
            .zip(guardian_parent)
            .map(|(key, parent)| guardian_only_affinity(key, parent))
            .or_else(|| {
                record.map(|key| {
                    let mut affinity = guardian_only_affinity(key.clone(), String::new());
                    affinity.guardian_parent_preference_key = None;
                    affinity.guardian_parent_record_key = Some(key);
                    affinity
                })
            });
    };
    affinity.follow_only = request.client_account_follow_only;
    affinity.response_turn_contract = true;
    affinity = affinity.with_guardian(preference, record);
    Some(affinity)
}

/// 原始 JSON 端点只读取会话身份，发送时仍保留原始字节。Search 的 `id` 是官方
/// 根 session_id，必须与 Responses 共用命名空间，不能另建一份账号亲和。
pub(crate) fn derive_codex_endpoint_session_affinity(
    payload: &RawJsonPayload,
    client_api_key_id: &ClientApiKeyId,
    body_session_field: &str,
) -> Option<CodexSessionAffinity> {
    let body = serde_json::from_slice::<Map<String, Value>>(payload.body()).unwrap_or_default();
    let turn_alias_key = endpoint_turn_id(&body, payload.context())
        .and_then(|turn_id| derive_turn_alias(&turn_id, client_api_key_id));
    endpoint_explicit_session_affinity(
        &body,
        payload.context(),
        client_api_key_id,
        body_session_field,
    )
    .map(|affinity| affinity.with_turn_alias(turn_alias_key.clone()))
    .or_else(|| {
        endpoint_scheduling_hint_affinity(&body, payload.context(), client_api_key_id)
            .map(|affinity| affinity.with_turn_alias(turn_alias_key.clone()))
    })
    .or_else(|| turn_alias_key.map(CodexSessionAffinity::turn_alias_only))
}

pub(crate) fn derive_codex_compact_session_affinity(
    payload: &RawJsonPayload,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let body = serde_json::from_slice::<Map<String, Value>>(payload.body()).unwrap_or_default();
    endpoint_explicit_session_affinity(&body, payload.context(), client_api_key_id, "session_id")
        .or_else(|| {
            let cache_key = non_empty(gateway_protocol::request::prompt_cache_key(&body))?;
            session_affinity(
                "root-prompt-cache",
                cache_key.to_owned(),
                None,
                client_api_key_id,
            )
        })
        .or_else(|| endpoint_scheduling_hint_affinity(&body, payload.context(), client_api_key_id))
}

pub(crate) fn derive_video_session_affinity(
    context: &Map<String, Value>,
    thread: Option<&str>,
    key: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let mut body = Map::new();
    if let Some(id) = thread {
        body.insert("thread_id".into(), Value::String(id.to_owned()));
    }
    endpoint_explicit_session_affinity(&body, context, key, "session_id")
        .or_else(|| root_session_affinity(thread, key))
}

pub(crate) fn derive_live_session_affinity(
    request: &gateway_core::operation::ProviderHttpRequest,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let mut context = Map::new();
    for (header, field) in [
        ("session-id", "session_id"),
        ("thread-id", "thread_id"),
        ("x-codex-turn-metadata", "turn_metadata"),
        ("x-client-turn-id", "turn_id"),
    ] {
        if let Some(value) = request
            .headers()
            .iter()
            .find(|item| item.name().eq_ignore_ascii_case(header))
            .and_then(|item| std::str::from_utf8(item.value()).ok())
        {
            context.insert(field.to_owned(), Value::String(value.to_owned()));
        }
    }
    // x-session-id identifies the realtime call, not the root conversation.
    let body = Map::new();
    let turn_alias_key = endpoint_turn_id(&body, &context)
        .and_then(|turn| derive_turn_alias(&turn, client_api_key_id));
    endpoint_explicit_session_affinity(&body, &context, client_api_key_id, "session_id")
        .map(|affinity| affinity.with_turn_alias(turn_alias_key.clone()))
        .or_else(|| turn_alias_key.map(CodexSessionAffinity::turn_alias_only))
}

fn endpoint_explicit_session_affinity(
    body: &Map<String, Value>,
    context: &Map<String, Value>,
    client_api_key_id: &ClientApiKeyId,
    body_session_field: &str,
) -> Option<CodexSessionAffinity> {
    let session_id =
        gateway_protocol::openai::codex_account_session_id(body, context).or_else(|| {
            non_empty(body.get(body_session_field).and_then(Value::as_str)).map(str::to_owned)
        })?;
    session_affinity(
        "root-session",
        session_id.clone(),
        Some(session_id),
        client_api_key_id,
    )?
    .with_thread(gateway_protocol::openai::codex_account_thread_id(body, context).as_deref())
}

fn endpoint_scheduling_hint_affinity(
    body: &Map<String, Value>,
    context: &Map<String, Value>,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    // A standalone thread did not establish endpoint affinity before this feature.
    if gateway_protocol::openai::codex_thread_id(body, context).is_some() {
        return None;
    }
    let hint = gateway_protocol::openai::OpenAiSchedulingSessionHint::from_context(context)?;
    scheduling_hint_affinity(&hint, client_api_key_id)
}

fn endpoint_turn_id(body: &Map<String, Value>, context: &Map<String, Value>) -> Option<String> {
    [
        body.get("image_turn_id"),
        body.get("turn_id"),
        context.get("image_turn_id"),
        context.get("turn_id"),
    ]
    .into_iter()
    .flatten()
    .find_map(|value| non_empty(value.as_str()).map(str::to_owned))
    .or_else(|| {
        [
            body.get("turn_metadata"),
            body.get("turnMetadata"),
            context.get("turn_metadata"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|raw| {
            serde_json::from_str::<Map<String, Value>>(raw)
                .ok()
                .and_then(|metadata| {
                    metadata
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .and_then(|value| non_empty(Some(value)).map(str::to_owned))
                })
        })
    })
}

fn scheduling_hint_affinity(
    hint: &gateway_protocol::openai::OpenAiSchedulingSessionHint,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let mut affinity = session_affinity(
        "supplementary-session",
        format!("{}\0{}", hint.source(), hint.id()),
        None,
        client_api_key_id,
    )?;
    // Local hints are not upstream identities and must not expose new raw IDs in logs.
    affinity.anchor = affinity.key_hash.clone();
    Some(affinity)
}

fn session_affinity(
    anchor_source: &'static str,
    anchor: String,
    session_id: Option<String>,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let session_key = opaque_affinity_key(anchor_source, &anchor)?;
    let key = opaque_affinity_key(
        "client-session",
        &format!(
            "{}\0{}",
            client_api_key_id.as_str(),
            session_key.expose_to_store()
        ),
    )?;
    let key_hash = short_key_hash(&key);
    Some(CodexSessionAffinity {
        mode: AccountAffinity::Strict,
        resolved_alias: None,
        key: Some(key),
        root_key: None,
        migration_key: None,
        guardian_parent_preference_key: None,
        guardian_parent_record_key: None,
        turn_alias_key: None,
        turn_alias_required: true,
        response_turn_contract: false,
        follow_only: false,
        key_hash,
        anchor_source,
        anchor,
        session_id,
    })
}

impl CodexSessionAffinity {
    fn with_guardian(
        mut self,
        guardian_parent_preference_key: Option<ProviderSessionAffinityKey>,
        guardian_parent_record_key: Option<ProviderSessionAffinityKey>,
    ) -> Self {
        self.guardian_parent_preference_key = guardian_parent_preference_key;
        self.guardian_parent_record_key = guardian_parent_record_key;
        self
    }
}

fn guardian_only_affinity(
    preference_key: ProviderSessionAffinityKey,
    parent_thread_id: String,
) -> CodexSessionAffinity {
    CodexSessionAffinity {
        mode: AccountAffinity::Strict,
        resolved_alias: None,
        key: None,
        root_key: None,
        migration_key: None,
        guardian_parent_preference_key: Some(preference_key.clone()),
        guardian_parent_record_key: None,
        turn_alias_key: None,
        turn_alias_required: true,
        response_turn_contract: false,
        follow_only: false,
        key_hash: short_key_hash(&preference_key),
        anchor_source: "guardian-parent-thread",
        anchor: parent_thread_id,
        session_id: None,
    }
}

fn guardian_parent_affinity_key(
    parent_thread_id: &str,
    client_api_key_id: &ClientApiKeyId,
) -> Option<ProviderSessionAffinityKey> {
    opaque_affinity_key(
        "guardian-parent-thread",
        &format!("{}\0{parent_thread_id}", client_api_key_id.as_str()),
    )
}

pub(crate) fn derive_turn_alias(
    turn_id: &str,
    client_api_key_id: &ClientApiKeyId,
) -> Option<ProviderSessionAffinityKey> {
    let turn_id = non_empty(Some(turn_id))?;
    opaque_affinity_key(
        "client-turn",
        &format!("{}\0{turn_id}", client_api_key_id.as_str()),
    )
}

fn short_key_hash(key: &ProviderSessionAffinityKey) -> String {
    // 亲和键本身已经是 SHA-256；日志沿用 WebSocket 诊断的 12 位短哈希长度。
    key.expose_to_store()
        .chars()
        .take(AFFINITY_KEY_HASH_LENGTH)
        .collect()
}

/// 先确定根会话锚点；子线程仅派生独立的传输恢复键，账号绑定仍共用根键。
fn derive_account_affinity_anchor(
    request: &CodexResponsesRequest,
) -> Option<(&'static str, String)> {
    non_empty(request.client_session_id.as_deref())
        .map(|value| ("root-session", value.to_owned()))
        .or_else(|| {
            non_empty(request.client_conversation_id.as_deref())
                .map(|value| ("root-conversation", value.to_owned()))
        })
        .or_else(|| {
            request
                .explicit_prompt_cache_key
                .then(|| request.prompt_cache_key())
                .flatten()
                .and_then(|value| non_empty(Some(value)))
                .map(|value| ("root-prompt-cache", value.to_owned()))
        })
        .or_else(|| {
            non_empty(request.local_conversation_id.as_deref())
                .map(|value| ("local-conversation", value.to_owned()))
        })
        .or_else(|| derive_conversation_anchor(request))
}

pub(crate) fn opaque_affinity_key(domain: &str, value: &str) -> Option<ProviderSessionAffinityKey> {
    let mut hasher = Sha256::new();
    hasher.update(b"codex-session-affinity-v1\0");
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(value.as_bytes());
    ProviderSessionAffinityKey::try_new(hex::encode(hasher.finalize())).ok()
}

/// 恢复旧版 `cyber_policy` 的会话隔离键。
///
/// 它只接受显式 session/conversation 或客户端明确给出的 prompt cache key，避免将
/// 请求内容哈希误当成长会话；`previous_response_id` 续写不参与该策略。
pub(crate) fn derive_codex_cyber_policy_session_key(
    request: &CodexResponsesRequest,
    client_api_key_id: &ClientApiKeyId,
) -> Option<ProviderSessionAffinityKey> {
    if request.previous_response_id().is_some() {
        return None;
    }
    let session_id = non_empty(request.client_session_id.as_deref())
        .or_else(|| non_empty(request.client_conversation_id.as_deref()))
        .or_else(|| {
            request
                .explicit_prompt_cache_key
                .then(|| request.prompt_cache_key())
                .flatten()
                .and_then(|value| non_empty(Some(value)))
        })?;
    let mut hasher = Sha256::new();
    hasher.update(b"cyber-policy-session\0");
    hasher.update(client_api_key_id.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(session_id.as_bytes());
    ProviderSessionAffinityKey::try_new(hex::encode(hasher.finalize())).ok()
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// 仅供选号使用。缓存键与输入正文均不作为会话、轮次或传输身份。
pub(crate) fn derive_cache_preference(
    request: &CodexResponsesRequest,
    client_key: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    if request.client_account_follow_only || request.previous_response_id().is_some() {
        return None;
    }
    if request.explicit_prompt_cache_key
        && let Some(key) = non_empty(request.prompt_cache_key())
    {
        return session_affinity(CLIENT_CACHE_PREFERENCE, key.to_owned(), None, client_key);
    }
    let mut hash = Sha256::new();
    hash_text_field(&mut hash, std::iter::once(request.model()));
    hash_text_field(&mut hash, std::iter::once(request.instructions()));
    let mut items = request.input().iter().peekable();
    while let Some(item) =
        items.next_if(|item| matches!(item["role"].as_str(), Some("system" | "developer")))
    {
        hash_text_field(&mut hash, message_text_parts(item));
    }
    let first_user = items.next().filter(|item| item["role"] == "user")?;
    if !hash_text_field(&mut hash, message_text_parts(first_user)) {
        return None;
    }
    session_affinity(
        CONTENT_PREFERENCE,
        hex::encode(hash.finalize()),
        None,
        client_key,
    )
}

/// 长度前缀区分消息边界；同一消息的文本块按顺序流式计算，避免复制长提示词。
fn hash_text_field<'a>(hash: &mut Sha256, parts: impl Iterator<Item = &'a str> + Clone) -> bool {
    if !parts.clone().any(|part| !part.trim().is_empty()) {
        return false;
    }
    let length: usize = parts.clone().map(str::len).sum();
    hash.update((length as u64).to_be_bytes());
    for part in parts {
        hash.update(part.as_bytes());
    }
    true
}

/// Transport recovery remains independent of account affinity and cache preferences.
pub(crate) fn derive_codex_transport_key(
    thread: Option<&str>,
    conversation: Option<(&'static str, String)>,
    client: &ClientApiKeyId,
) -> Option<ProviderSessionAffinityKey> {
    let (source, anchor) = non_empty(thread)
        .map(|thread| ("thread-transport", thread.to_owned()))
        .or(conversation)?;
    session_affinity(source, anchor, None, client)?.into_key()
}

pub(crate) fn root_session_affinity(
    session_id: Option<&str>,
    client_api_key_id: &ClientApiKeyId,
) -> Option<CodexSessionAffinity> {
    let session_id = non_empty(session_id)?;
    session_affinity(
        "root-session",
        session_id.to_owned(),
        Some(session_id.to_owned()),
        client_api_key_id,
    )
}
