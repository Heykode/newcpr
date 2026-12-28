//! Codex HTTP/SSE/WebSocket 上游 transport。

pub mod canonical;
pub mod catalog;
pub mod client;
mod client_encoding;
mod client_json;
mod client_transcription;
pub(crate) use client_transcription::Transcription;
mod client_video;
pub(crate) use client_json::{AppsMcp, JsonEndpoint, McpPreflight};
mod client_live;
mod client_projection;
mod client_sse;
mod correlation;
mod edits;
pub(crate) use correlation::{replace_body_fragment, scope_file_thread, scope_mcp_metadata};
pub(crate) mod devices;
pub mod diagnostics;
pub mod egress;
pub mod endpoints;
pub(crate) mod evidence;
pub mod headers;
pub mod privacy;
pub mod profile;
pub mod profile_avatar;
pub mod profile_statistics;
pub mod protocol;
pub mod qx_application;
mod rate_limits;
pub mod request;
pub mod reset_credits;
mod response_meta;
mod response_stream;
pub(crate) use response_meta::ModelRefreshHint;
pub(crate) use response_stream::ResponseChunk;
pub(crate) mod routing_affinity;
pub(crate) mod session;
mod session_proxy;
pub mod subscription;
pub mod tls;
pub mod usage;
pub mod websocket;

pub use self::{
    canonical::{CodexCanonicalDecoder, CodexCanonicalError},
    catalog::{
        CodexCatalogCapabilities, CodexCatalogCapabilityEvidence, CodexCatalogLimits,
        CodexCatalogMetadata, CodexCatalogModel, CodexCatalogVisibility, CodexModelCatalogError,
        CodexModelCatalogSnapshot, parse_codex_model_catalog,
    },
    client::{
        CodexAccountSelectionTelemetry, CodexBackendClient, CodexBackendSseStream,
        CodexBackendStreamingResponse, CodexBackendTransport, CodexClientError, CodexClientResult,
        CodexRateLimitUpdates, CodexRequestContext, CodexResponseMetadataUpdates,
        CodexTransportDecision, CodexTransportMetrics, build_reqwest_client,
    },
    client_live::CodexLiveCallResponse,
    diagnostics::{CodexUpstreamDiagnostics, CodexUpstreamSendPhase},
    endpoints::{
        CODEX_ALPHA_SEARCH_PATH, CODEX_IMAGE_EDITS_PATH, CODEX_IMAGE_GENERATIONS_PATH,
        CODEX_REALTIME_CALLS_PATH, CODEX_RESPONSES_PATH, CODEX_USAGE_API_PATH,
        WHAM_PROFILE_STATISTICS_PATH, WHAM_RATE_LIMIT_RESET_CREDITS_CONSUME_PATH,
        WHAM_RATE_LIMIT_RESET_CREDITS_PATH, WHAM_USAGE_PATH, endpoint_url, usage_endpoint_url,
    },
    headers::build_codex_model_headers,
    profile_avatar::{
        CodexProfileAvatar, CodexProfileAvatarFetchError, CodexProfileAvatarStreamError,
    },
    profile_statistics::{
        CodexProfileActivityInsights, CodexProfileDailyUsage, CodexProfileInvocation,
        CodexProfileStatistics, CodexProfileStatisticsSummary,
        MAX_CODEX_PROFILE_STATISTICS_BODY_BYTES,
    },
    rate_limits::CodexRateLimitObservation,
    request::{CodexRequestEncodeError, encode_generate_request},
    reset_credits::{
        CodexRateLimitResetCredit, CodexRateLimitResetCredits,
        CodexRateLimitResetCreditsConsumeResult, MAX_CODEX_RESET_CREDITS_BODY_BYTES,
    },
    response_meta::CodexResponseMetadata,
    usage::{MAX_CODEX_USAGE_BODY_BYTES, OpenAiBillingUsage, openai_billing_breakdown},
    websocket::{
        CodexWebSocketPool, CodexWebSocketPoolConfig, CodexWebSocketPoolKey, WebSocketPoolDecision,
    },
};
