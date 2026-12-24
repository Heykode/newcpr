//! OpenAI Responses JSON 到 Core 路由事实与不透明 wire payload 的单一解码边界。

use gateway_protocol::openai::OPENAI_PROTOCOL;
use std::{borrow::Cow, fmt, net::IpAddr};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gateway_core::operation::{GenerateRequest, Operation, ProtocolPayload, ProviderSessionState};
use gateway_protocol::openai::{
    OPENAI_SCHEDULING_SESSION_HINT_CONTEXT_KEY, OPENAI_SCHEDULING_SESSION_HINT_HEADERS,
    OpenAiSchedulingSessionHint, X_OPENAI_INTERNAL_CODEX_RESPONSES_LITE_HEADER,
    X_OPENAI_MEMGEN_REQUEST_HEADER, is_transport_managed_request_header,
};
use gateway_protocol::request::is_client_credential_header;
use serde_json::{Map, Value};

use super::error::RequestDecodeError;

const OPENAI_SUBAGENT_KEY: &str = "x-openai-subagent";
const PASSTHROUGH_HEADERS_CONTEXT_KEY: &str = "opaque_request_headers";
const DOWNSTREAM_WEBSOCKET_CONNECTION_ID_CONTEXT_KEY: &str = "downstream_websocket_connection_id";

/// Responses 请求进入共享解码内核时的下游传输来源。
#[derive(Clone, Copy)]
pub(super) enum RequestDecodeSource {
    /// 单次 HTTP 请求，请求头与正文属于同一请求。
    Http,
    /// 复用连接上的 WebSocket `response.create` 帧。
    WebSocketFrame,
}

#[derive(Clone, Default)]
pub struct OpenAiRequestHeaders {
    guardian: Option<String>,
    ambiguous_guardian_headers: bool,
    turn_state: Option<String>,
    turn_metadata: Option<String>,
    version: Option<String>,
    codex_window_id: Option<String>,
    parent_thread_id: Option<String>,
    downstream_websocket_connection_id: Option<String>,

    conversation_id: Option<String>,
    session_id: Option<String>,
    thread_id: Option<String>,
    scheduling_session_hint: Option<OpenAiSchedulingSessionHint>,
    client_request_id: Option<String>,

    responses_lite: Option<String>,
    memgen_request: Option<String>,
    subagent: Option<String>,
    passthrough_headers: Vec<Value>,
}

impl OpenAiRequestHeaders {
    pub(super) fn opening_turn_metadata(&self) -> Option<&str> {
        self.turn_metadata.as_deref()
    }

    /// 提取 OpenAI/Codex 连接级请求头上下文。
    #[must_use]
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let identity =
            |name: &str| header_string(headers, name).filter(|value| !value.trim().is_empty());
        Self {
            guardian: header_string(headers, "x-codex-guardian"),
            ambiguous_guardian_headers: [
                "x-codex-guardian",
                OPENAI_SUBAGENT_KEY,
                "x-codex-turn-metadata",
            ]
            .into_iter()
            .any(|name| {
                let mut values = headers.get_all(name).iter();
                values.next().is_some_and(|v| v.to_str().is_err()) || values.next().is_some()
            }),
            turn_state: header_string(headers, "x-codex-turn-state"),
            turn_metadata: header_string(headers, "x-codex-turn-metadata"),
            version: header_string(headers, "version"),
            codex_window_id: header_string(headers, "x-codex-window-id"),
            parent_thread_id: header_string(headers, "x-codex-parent-thread-id"),
            downstream_websocket_connection_id: None,
            conversation_id: identity("conversation-id").or_else(|| identity("conversation_id")),
            session_id: identity("session-id").or_else(|| identity("session_id")),
            thread_id: identity("thread-id"),
            scheduling_session_hint: scheduling_session_hint(headers),
            client_request_id: header_string(headers, "x-client-request-id"),
            responses_lite: header_string(headers, X_OPENAI_INTERNAL_CODEX_RESPONSES_LITE_HEADER),
            memgen_request: header_string(headers, X_OPENAI_MEMGEN_REQUEST_HEADER),
            subagent: header_string(headers, OPENAI_SUBAGENT_KEY),
            passthrough_headers: passthrough_headers(headers),
        }
    }

    /// 绑定代理为当前下游 WebSocket 分配的连接身份。
    #[must_use]
    pub(super) fn with_downstream_websocket_connection_id(
        mut self,
        connection_id: impl Into<String>,
    ) -> Self {
        self.downstream_websocket_connection_id = Some(connection_id.into());
        self
    }

    fn apply_subagent(
        &self,
        body: &mut Map<String, Value>,
        context: &mut Map<String, Value>,
        source: RequestDecodeSource,
    ) {
        if matches!(source, RequestDecodeSource::WebSocketFrame)
            && let Some(frame_agent) = body
                .get("client_metadata")
                .and_then(|m| m.get(OPENAI_SUBAGENT_KEY))
                .and_then(Value::as_str)
            && (frame_agent == "guardian"
                || self.subagent.as_deref() == Some("guardian")
                || self.guardian.is_some())
        {
            // 帧内声明优先；旧 opening 的不透明副本也不能在 Provider 再度覆盖
            let stale_subagent = self
                .subagent
                .as_deref()
                .is_some_and(|opening| opening != frame_agent);
            let stale_guardian = self.guardian.as_deref().is_some_and(|opening| {
                frame_agent != "guardian"
                    || gateway_protocol::openai::codex_guardian_role(body, context)
                        .is_some_and(|role| role.header() != Some(opening))
            });
            if stale_subagent {
                context.insert("subagent".into(), Value::from(frame_agent));
            }
            if (stale_subagent || stale_guardian)
                && let Some(Value::Array(headers)) =
                    context.get_mut(PASSTHROUGH_HEADERS_CONTEXT_KEY)
            {
                headers.retain(|pair| match pair.get(0).and_then(Value::as_str) {
                    Some(OPENAI_SUBAGENT_KEY) => !stale_subagent,
                    Some("x-codex-guardian") => !stale_guardian,
                    _ => true,
                });
            }
            return;
        }
        if let Some(subagent) = self.subagent.as_deref() {
            inject_subagent_metadata(body, subagent);
        }
    }

    /// 独立端点只消费会话身份与 turn metadata，不携带 Responses 的连接状态。
    pub(crate) fn session_context(&self) -> Map<String, Value> {
        let mut context = Map::new();
        insert_protocol_context(&mut context, "session_id", self.session_id.as_ref());
        insert_protocol_context(&mut context, "thread_id", self.thread_id.as_ref());
        insert_protocol_context(&mut context, "turn_metadata", self.turn_metadata.as_ref());
        self.insert_scheduling_session_hint(&mut context);
        if !self.passthrough_headers.is_empty() {
            context.insert(
                PASSTHROUGH_HEADERS_CONTEXT_KEY.to_owned(),
                Value::Array(self.passthrough_headers.clone()),
            );
        }
        context
    }

    fn insert_scheduling_session_hint(&self, context: &mut Map<String, Value>) {
        if let Some(hint) = &self.scheduling_session_hint {
            context.insert(
                OPENAI_SCHEDULING_SESSION_HINT_CONTEXT_KEY.to_owned(),
                hint.to_context_value(),
            );
        }
    }

    fn protocol_context(
        &self,
        use_websocket: Option<bool>,
        source: RequestDecodeSource,
    ) -> Map<String, Value> {
        let mut context = Map::new();
        insert_protocol_context(&mut context, "turn_state", self.turn_state.as_ref());
        insert_protocol_context(&mut context, "turn_metadata", self.turn_metadata.as_ref());
        insert_protocol_context(&mut context, "subagent", self.subagent.as_ref());
        if matches!(source, RequestDecodeSource::WebSocketFrame) {
            context.insert(
                gateway_protocol::openai::WEBSOCKET_FRAME_CONTEXT_KEY.to_owned(),
                Value::Bool(true),
            );
        }
        insert_protocol_context(&mut context, "version", self.version.as_ref());
        insert_protocol_context(
            &mut context,
            "codex_window_id",
            self.codex_window_id.as_ref(),
        );
        insert_protocol_context(
            &mut context,
            "parent_thread_id",
            self.parent_thread_id.as_ref(),
        );
        insert_protocol_context(
            &mut context,
            DOWNSTREAM_WEBSOCKET_CONNECTION_ID_CONTEXT_KEY,
            self.downstream_websocket_connection_id.as_ref(),
        );
        insert_protocol_context(
            &mut context,
            "conversation_id",
            self.conversation_id.as_ref(),
        );
        insert_protocol_context(&mut context, "session_id", self.session_id.as_ref());
        insert_protocol_context(&mut context, "thread_id", self.thread_id.as_ref());
        self.insert_scheduling_session_hint(&mut context);
        insert_protocol_context(
            &mut context,
            "client_request_id",
            self.client_request_id.as_ref(),
        );
        insert_protocol_context(&mut context, "responses_lite", self.responses_lite.as_ref());
        insert_protocol_context(&mut context, "memgen_request", self.memgen_request.as_ref());
        if !self.passthrough_headers.is_empty() {
            context.insert(
                PASSTHROUGH_HEADERS_CONTEXT_KEY.to_owned(),
                Value::Array(self.passthrough_headers.clone()),
            );
        }
        if let Some(use_websocket) = use_websocket {
            context.insert("use_websocket".to_owned(), Value::Bool(use_websocket));
        }
        context
    }
}

fn insert_protocol_context(context: &mut Map<String, Value>, field: &str, value: Option<&String>) {
    if let Some(value) = value {
        context.insert(field.to_owned(), Value::String(value.clone()));
    }
}

/// 客户端声明的 continuation 意图。
#[derive(Clone, PartialEq, Eq)]
pub enum ContinuationIntent {
    /// 不使用先前响应。
    None,
    /// 使用当前调用方可见的 OpenAI response ID。
    PreviousResponseId(String),
}

impl ContinuationIntent {
    /// 返回待 history owner 解析的 response ID。
    #[must_use]
    pub fn previous_response_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::PreviousResponseId(value) => Some(value),
        }
    }
}

impl fmt::Debug for ContinuationIntent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => formatter.write_str("None"),
            Self::PreviousResponseId(_) => formatter.write_str("PreviousResponseId(<redacted>)"),
        }
    }
}

/// Handler、Router 和 history owner 使用的请求元数据。
#[derive(Clone, PartialEq, Eq)]
pub struct ResponsesRequestMetadata {
    requested_model: String,
    stream: bool,
    store: bool,
    continuation: ContinuationIntent,
    client_ip: Option<IpAddr>,
    user_agent: Option<String>,
}

impl ResponsesRequestMetadata {
    /// 返回客户端原始模型名。
    #[must_use]
    pub fn requested_model(&self) -> &str {
        &self.requested_model
    }

    /// 返回客户端是否请求 SSE。
    #[must_use]
    pub const fn stream(&self) -> bool {
        self.stream
    }

    /// 返回客户端 storage intent。
    #[must_use]
    pub const fn store(&self) -> bool {
        self.store
    }

    /// 返回 continuation intent。
    #[must_use]
    pub const fn continuation(&self) -> &ContinuationIntent {
        &self.continuation
    }

    /// 返回从 HTTP 连接边界解析出的客户端地址。
    #[must_use]
    pub const fn client_ip(&self) -> Option<IpAddr> {
        self.client_ip
    }

    /// 返回经过 UTF-8 校验和空白归一化的 User-Agent。
    #[must_use]
    pub fn user_agent(&self) -> Option<&str> {
        self.user_agent.as_deref()
    }
}

impl fmt::Debug for ResponsesRequestMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResponsesRequestMetadata")
            .field("requested_model", &self.requested_model)
            .field("stream", &self.stream)
            .field("store", &self.store)
            .field("continuation", &self.continuation)
            .field("client_ip", &self.client_ip)
            .field("has_user_agent", &self.user_agent.is_some())
            .finish()
    }
}

/// 一次成功解码的 Responses 请求。
#[derive(Clone, PartialEq)]
pub struct DecodedResponsesRequest {
    pub(super) operation: Operation,
    metadata: ResponsesRequestMetadata,
}

impl DecodedResponsesRequest {
    pub(in crate::openai) fn from_protocol_operation(
        operation: Operation,
        requested_model: String,
        stream: bool,
    ) -> Self {
        Self {
            operation,
            metadata: ResponsesRequestMetadata {
                requested_model,
                stream,
                store: false,
                continuation: ContinuationIntent::None,
                client_ip: None,
                user_agent: None,
            },
        }
    }

    /// 附着当前 WebSocket 连接保存的 Provider 私有上一轮状态。
    #[must_use]
    pub fn with_provider_session_state(mut self, state: ProviderSessionState) -> Self {
        self.operation = self.operation.with_provider_session_state(state);
        self
    }

    /// 返回协议无关 operation。
    #[must_use]
    pub const fn operation(&self) -> &Operation {
        &self.operation
    }

    /// 返回 handler 元数据。
    #[must_use]
    pub const fn metadata(&self) -> &ResponsesRequestMetadata {
        &self.metadata
    }

    /// 拆分为 operation 与元数据。
    #[must_use]
    pub fn into_parts(self) -> (Operation, ResponsesRequestMetadata) {
        (self.operation, self.metadata)
    }

    /// 附着只由 HTTP/WebSocket 连接边界提供的诊断事实。
    #[must_use]
    pub fn with_client_context(
        mut self,
        client_ip: Option<IpAddr>,
        user_agent: Option<String>,
    ) -> Self {
        self.metadata.client_ip = client_ip;
        self.metadata.user_agent = user_agent;
        self
    }
}

impl fmt::Debug for DecodedResponsesRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DecodedResponsesRequest")
            .field("operation", &self.operation)
            .field("metadata", &self.metadata)
            .finish()
    }
}

/// 使用下游 OpenAI/Codex 请求头解码 `POST /v1/responses`。
///
/// # Errors
///
/// 编码不支持、压缩正文损坏或超限、JSON 非法，或路由字段无效时返回安全错误。
pub fn decode_request_with_headers(
    body: &[u8],
    headers: &HeaderMap,
) -> Result<DecodedResponsesRequest, RequestDecodeError> {
    decode_request_with_headers_limit(
        body,
        headers,
        gateway_core::routing::DEFAULT_RESPONSES_MAX_DECOMPRESSED_BODY_BYTES as usize,
    )
}

pub(in crate::openai) fn decode_request_with_headers_limit(
    body: &[u8],
    headers: &HeaderMap,
    max_decompressed_bytes: usize,
) -> Result<DecodedResponsesRequest, RequestDecodeError> {
    let started = std::time::Instant::now();
    let decompressed = decompress_request_body_limit(body, headers, max_decompressed_bytes);
    tracing::info!(target: "request_trace", stage = "http.body.decompressed",
        decompress_ms = started.elapsed().as_millis(),
        decoded_bytes = decompressed.as_ref().ok().map(|body| body.len()),
        accepted = decompressed.is_ok(), "HTTP request body decompressed");
    decode_decompressed(&decompressed?, headers)
}

pub(super) fn decode_decompressed(
    body: &[u8],
    headers: &HeaderMap,
) -> Result<DecodedResponsesRequest, RequestDecodeError> {
    let started = std::time::Instant::now();
    let decoded = decode_request_inner(body, &OpenAiRequestHeaders::from_headers(headers));
    tracing::info!(target: "request_trace", stage = "http.body.decoded",
        decode_ms = started.elapsed().as_millis(), accepted = decoded.is_ok(),
        "HTTP request body decoded");
    decoded
}

/// zstd 回溯窗口独立于输出上限，调大管理设置不能放大解码器内部分配。
pub(super) const MAX_ZSTD_WINDOW_LOG: u32 = 26;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestEncoding {
    Identity,
    Gzip,
    Deflate,
    Zstd,
}

impl RequestEncoding {
    /// 只接受单一编码，重复头和叠加编码不能只解释第一项
    pub(super) fn from_headers(headers: &HeaderMap) -> Result<Self, RequestDecodeError> {
        let mut values = headers
            .get_all(axum::http::header::CONTENT_ENCODING)
            .iter()
            .map(|value| {
                value
                    .to_str()
                    .map_err(|_| RequestDecodeError::MalformedJson)
            });
        let mut encoding = Cow::Borrowed(values.next().transpose()?.unwrap_or_default());
        for value in values {
            encoding.to_mut().push(',');
            encoding.to_mut().push_str(value?);
        }
        let encoding = encoding.trim();
        if encoding.is_empty() {
            return Ok(Self::Identity);
        }
        [Self::Identity, Self::Gzip, Self::Deflate, Self::Zstd]
            .into_iter()
            .find(|known| known.as_str().eq_ignore_ascii_case(encoding))
            .ok_or_else(|| RequestDecodeError::UnsupportedContentEncoding {
                encoding: encoding.to_ascii_lowercase(),
            })
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::Deflate => "deflate",
            Self::Zstd => "zstd",
        }
    }

    /// 未压缩时借用原始正文，压缩正文在读取过程中限制展开大小
    pub(super) fn decompress(
        self,
        body: &[u8],
        max_decompressed_bytes: usize,
    ) -> Result<Cow<'_, [u8]>, RequestDecodeError> {
        match self {
            Self::Identity => Ok(Cow::Borrowed(body)),
            Self::Gzip => {
                let decoder = flate2::read::MultiGzDecoder::new(body);
                read_bounded(decoder, max_decompressed_bytes).map(Cow::Owned)
            }
            Self::Deflate => {
                let decoder = flate2::read::ZlibDecoder::new(body);
                read_bounded(decoder, max_decompressed_bytes).map(Cow::Owned)
            }
            Self::Zstd => {
                let mut decoder = zstd::stream::read::Decoder::with_buffer(body)
                    .map_err(|_| RequestDecodeError::MalformedJson)?;
                decoder
                    .window_log_max(MAX_ZSTD_WINDOW_LOG)
                    .map_err(|_| RequestDecodeError::MalformedJson)?;
                read_bounded(decoder, max_decompressed_bytes).map(Cow::Owned)
            }
        }
    }
}

/// 按 `Content-Encoding` 解压下游请求体
pub(in crate::openai) fn decompress_request_body_limit<'a>(
    body: &'a [u8],
    headers: &HeaderMap,
    max_decompressed_bytes: usize,
) -> Result<Cow<'a, [u8]>, RequestDecodeError> {
    RequestEncoding::from_headers(headers)?.decompress(body, max_decompressed_bytes)
}

fn read_bounded<R: std::io::Read>(
    mut reader: R,
    max_decompressed_bytes: usize,
) -> Result<Vec<u8>, RequestDecodeError> {
    let mut decoded = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let remaining = max_decompressed_bytes.saturating_sub(decoded.len());
        let read_limit = chunk.len().min(remaining.saturating_add(1));
        let read = reader
            .read(&mut chunk[..read_limit])
            .map_err(|_| RequestDecodeError::MalformedJson)?;
        if read == 0 {
            return Ok(decoded);
        }
        if read > remaining {
            return Err(RequestDecodeError::DecompressedBodyTooLarge);
        }
        // 默认 Vec 扩容和 read_to_end 的 EOF 探测可能突破输出上限；
        // 容量增长也受相同边界约束，越界探测只使用栈上分块缓冲区。
        let required = decoded.len() + read;
        if required > decoded.capacity() {
            let capacity = decoded
                .capacity()
                .saturating_mul(2)
                .max(required)
                .min(max_decompressed_bytes);
            decoded.reserve_exact(capacity - decoded.len());
        }
        decoded.extend_from_slice(&chunk[..read]);
    }
}

pub(super) fn decode_request_inner(
    body: &[u8],
    request_headers: &OpenAiRequestHeaders,
) -> Result<DecodedResponsesRequest, RequestDecodeError> {
    let value =
        serde_json::from_slice::<Value>(body).map_err(|_| RequestDecodeError::MalformedJson)?;
    let Value::Object(object) = value else {
        return Err(RequestDecodeError::ExpectedObject);
    };
    decode_request_object(object, request_headers, RequestDecodeSource::Http)
}

/// 解码已解析的顶层 object；按下游传输来源恢复连接级协议上下文。
pub(super) fn decode_request_object(
    mut object: Map<String, Value>,
    request_headers: &OpenAiRequestHeaders,
    source: RequestDecodeSource,
) -> Result<DecodedResponsesRequest, RequestDecodeError> {
    // 仅消费已识别的本地 transport 开关；未知同名值保留给未来上游协议。
    let use_websocket = object.get("use_websocket").and_then(Value::as_bool);
    if use_websocket.is_some() {
        object.shift_remove("use_websocket");
    }

    let model = required_non_empty_string(&object, "model", "model")?;
    if model.trim().is_empty() {
        return Err(RequestDecodeError::EmptyField {
            field: "model".to_owned(),
        });
    }
    let model = model.to_owned();
    let stream = object
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(matches!(source, RequestDecodeSource::WebSocketFrame));
    let store = object
        .get("store")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let continuation = object
        .get("previous_response_id")
        .and_then(Value::as_str)
        .map(|response_id| ContinuationIntent::PreviousResponseId(response_id.to_owned()))
        .unwrap_or(ContinuationIntent::None);

    let mut protocol_context = request_headers.protocol_context(use_websocket, source);
    gateway_protocol::openai::capture_codex_guardian_identity(
        &object,
        &mut protocol_context,
        request_headers.guardian.as_deref(),
        request_headers.ambiguous_guardian_headers,
    );
    request_headers.apply_subagent(&mut object, &mut protocol_context, source);

    let semantics =
        gateway_protocol::openai::codex_responses_request_semantics(&object, &protocol_context);
    let client_session_id = if semantics.request_kind.as_deref() == Some("prewarm") {
        None
    } else {
        gateway_protocol::openai::codex::codex_account_session_id(&object, &protocol_context)
    };
    let client_turn = if semantics.request_kind.as_deref() == Some("turn") && !semantics.compact {
        gateway_protocol::openai::codex::codex_client_turn_ids(&object, &protocol_context)
            .and_then(|(thread, turn)| gateway_core::operation::ClientTurn::new(thread, turn))
    } else {
        None
    };

    let payload = ProtocolPayload::json_object(OPENAI_PROTOCOL, object)
        .map_err(|_| RequestDecodeError::CanonicalContract {
            field: "request".to_owned(),
        })?
        .with_context(protocol_context);
    let operation = Operation::Generate(
        GenerateRequest::from_protocol_payload(payload)
            .with_client_session_id(client_session_id)
            .with_client_turn(client_turn),
    );
    Ok(DecodedResponsesRequest {
        operation,
        metadata: ResponsesRequestMetadata {
            requested_model: model,
            stream,
            store,
            continuation,
            client_ip: None,
            user_agent: None,
        },
    })
}

fn inject_subagent_metadata(body: &mut Map<String, Value>, subagent: &str) {
    let metadata = body
        .entry("client_metadata".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(metadata) = metadata.as_object_mut() else {
        return;
    };
    metadata.insert(
        OPENAI_SUBAGENT_KEY.to_owned(),
        Value::String(subagent.to_owned()),
    );
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

fn scheduling_session_hint(headers: &HeaderMap) -> Option<OpenAiSchedulingSessionHint> {
    OPENAI_SCHEDULING_SESSION_HINT_HEADERS
        .iter()
        .find_map(|source| {
            let mut values = headers.get_all(*source).iter();
            let value = values.next()?;
            if values.next().is_some() {
                return None;
            }
            OpenAiSchedulingSessionHint::new(source, value.to_str().ok()?)
        })
}

fn passthrough_headers(headers: &HeaderMap) -> Vec<Value> {
    passthrough_request_headers(headers, false)
        .map(|(name, value)| {
            Value::Array(vec![
                Value::String(name.as_str().to_owned()),
                Value::String(STANDARD.encode(value.as_bytes())),
            ])
        })
        .collect()
}

pub(crate) fn passthrough_request_headers(
    headers: &HeaderMap,
    live: bool,
) -> impl Iterator<Item = (&HeaderName, &HeaderValue)> {
    let connection_headers = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();

    headers
        .iter()
        .filter(move |(name, _)| passthrough_header_name(name.as_str(), &connection_headers, live))
}

fn passthrough_header_name(name: &str, connection_headers: &[String], live: bool) -> bool {
    if connection_headers
        .iter()
        .any(|connection_header| connection_header.eq_ignore_ascii_case(name))
        // Live uses this as a business reference, not a Responses scheduling hint.
        || (is_transport_managed_request_header(name) && !(live && name == "x-session-id"))
        || name.starts_with("x-stainless-")
        || name.starts_with("sec-ch-ua")
        || name.starts_with("sec-fetch-")
    {
        return false;
    }

    !is_client_credential_header(name)
        && !matches!(
            name,
            "x-openai-account-routing-override"
                | "x-codex-installation-id"
                | "origin"
                | "referer"
                | "session_id"
        )
}

fn required_non_empty_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<&'a str, RequestDecodeError> {
    let value = object
        .get(key)
        .ok_or_else(|| RequestDecodeError::MissingField {
            field: field.to_owned(),
        })?
        .as_str()
        .ok_or_else(|| RequestDecodeError::InvalidType {
            field: field.to_owned(),
            expected: "a string",
        })?;
    if value.is_empty() {
        return Err(RequestDecodeError::EmptyField {
            field: field.to_owned(),
        });
    }
    Ok(value)
}
