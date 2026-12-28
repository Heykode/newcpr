//! Responses WebSocket 请求与续接模型。

use std::fmt;
use std::net::Ipv6Addr;

use tungstenite::Utf8Bytes;

use crate::transport::protocol::responses::{
    CodexResponsesRequest, TransportRequirement, transport_requirement,
};

/// WebSocket opening 描述。
#[derive(Debug, Clone)]
pub struct CodexWebSocketConnection {
    pub(crate) session_proxy: Option<crate::transport::session_proxy::SessionProxyHold>,
    pub(crate) outbound_proxy: Option<gateway_core::account::OutboundProxy>,
    pub(crate) egress_source: Option<Ipv6Addr>,
    pub(super) endpoint: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) live_headers: Option<reqwest::header::HeaderMap>,
}

impl PartialEq for CodexWebSocketConnection {
    fn eq(&self, other: &Self) -> bool {
        self.session_proxy == other.session_proxy
            && self.egress_source == other.egress_source
            && self.endpoint == other.endpoint
            && self.headers == other.headers
            && self.live_headers == other.live_headers
            && self.outbound_proxy.as_ref().map(|p| p.expose_url())
                == other.outbound_proxy.as_ref().map(|p| p.expose_url())
    }
}
impl Eq for CodexWebSocketConnection {}

/// 已构造完成的 Responses WebSocket 请求描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexWebSocketRequest {
    pub(crate) opening: ResponseCreateOpening,
    pub(super) payload_text: Utf8Bytes,
}

/// 建连只读取路由和续接要求，推理帧在连接就绪后编码
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResponseCreateOpening {
    pub(crate) connection: CodexWebSocketConnection,
    pub(super) continuation: WebSocketContinuationRequirement,
    pub(super) codex_search_declared: bool,
    pub(super) generate: bool,
}

/// 当前 WebSocket 请求对 previous response 状态的要求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketContinuationRequirement {
    /// 不依赖任何已有响应状态。
    NewChain,
    /// 上游已持久化 response，可在新连接 hydration。
    Persisted { response_id: String },
    /// Provider 没有跨目标路由所有权，只允许 Engine 选定的单个凭据原样尝试。
    ExternalUnknown { response_id: String },
    /// `store=false` response，只能在拥有该 ID 的原连接续接。
    ConnectionLocal { response_id: String },
}

impl WebSocketContinuationRequirement {
    pub(super) fn from_request(request: &CodexResponsesRequest) -> Self {
        let response_id = request.previous_response_id().map(ToString::to_string);
        match (transport_requirement(request), response_id) {
            (TransportRequirement::ExactWebSocketContinuation, Some(response_id)) => {
                Self::ConnectionLocal { response_id }
            }
            (TransportRequirement::PersistedContinuation, Some(response_id)) => {
                Self::Persisted { response_id }
            }
            (TransportRequirement::ExternalUnknown, Some(response_id)) => {
                Self::ExternalUnknown { response_id }
            }
            _ => Self::NewChain,
        }
    }

    pub(super) fn permits_fresh_connection(&self) -> bool {
        matches!(
            self,
            Self::NewChain | Self::Persisted { .. } | Self::ExternalUnknown { .. }
        )
    }
}

/// 连接本地 previous response 无法满足的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousResponseUnavailableReason {
    PoolUnavailable,
    FreshConnectionRequired,
    ConnectionBusy,
    LatestResponseMismatch,
    ReusedConnectionLost,
    UpstreamRejected,
    PayloadTooLarge,
}

impl PreviousResponseUnavailableReason {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PoolUnavailable => "pool_unavailable",
            Self::FreshConnectionRequired => "fresh_connection_required",
            Self::ConnectionBusy => "connection_busy",
            Self::LatestResponseMismatch => "latest_response_mismatch",
            Self::ReusedConnectionLost => "reused_connection_lost",
            Self::PayloadTooLarge => "transport_payload_too_large",
            Self::UpstreamRejected => "upstream_rejected",
        }
    }
}

impl fmt::Display for PreviousResponseUnavailableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl CodexWebSocketRequest {
    /// 返回连接描述。
    pub fn connection(&self) -> &CodexWebSocketConnection {
        &self.opening.connection
    }

    /// 返回将要发送的完整 `response.create` 文本
    pub fn payload_text(&self) -> &str {
        &self.payload_text
    }

    /// 返回连接续接要求。
    pub fn continuation(&self) -> &WebSocketContinuationRequirement {
        &self.opening.continuation
    }
}

impl ResponseCreateOpening {
    pub(crate) fn with_payload(self, payload_text: Utf8Bytes) -> CodexWebSocketRequest {
        CodexWebSocketRequest {
            opening: self,
            payload_text,
        }
    }
    pub(crate) fn connection(&self) -> &CodexWebSocketConnection {
        &self.connection
    }
    pub(crate) fn continuation(&self) -> &WebSocketContinuationRequirement {
        &self.continuation
    }
}

impl CodexWebSocketConnection {
    pub(crate) fn live(
        endpoint: impl Into<String>,
        headers: reqwest::header::HeaderMap,
        outbound_proxy: Option<gateway_core::account::OutboundProxy>,
        egress_source: Option<Ipv6Addr>,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            headers: crate::transport::headers::websocket_header_pairs(&headers, false),
            live_headers: Some(headers),
            outbound_proxy,
            egress_source,
            session_proxy: None,
        }
    }

    /// 构造待打开的 WebSocket 连接描述。
    pub fn new(endpoint: impl Into<String>, headers: Vec<(String, String)>) -> Self {
        Self {
            endpoint: endpoint.into(),
            headers,
            live_headers: None,
            outbound_proxy: None,
            egress_source: None,
            session_proxy: None,
        }
    }

    /// 返回 WebSocket endpoint。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 返回按发送顺序保存的请求头。
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }
}
