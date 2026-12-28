//! 独立端点请求和原生 JSON 或 SSE 响应。

use std::time::Instant;

use bytes::Bytes;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};

use super::{
    client::{
        CodexBackendClient, CodexBackendTransport, CodexClientError, CodexClientResult,
        CodexClientVisibleUpstreamResponse, CodexRequestContext, CodexTransportMetrics,
        EndpointBody, EndpointResponse, elapsed_duration_millis, http_version_name,
        read_error_response_body, retry_after_seconds,
    },
    diagnostics::CodexUpstreamSendPhase,
    endpoints::endpoint_url,
    headers::{append_passthrough_headers, insert_optional_protocol_header},
    response_meta,
};

/// 需要上游信息的准入检查在当前 MCP 会话内完成，策略由 Provider 持有
pub(crate) trait McpPreflight: Sync {
    fn request(&self, id: i64) -> serde_json::Value;
    fn validate(&self, body: &[u8]) -> Result<(), gateway_core::error::ProviderError>;
}

pub(crate) enum AppsMcp<'a> {
    Discover(
        &'a gateway_protocol::openai::mcp::Discovery,
        Box<gateway_protocol::openai::mcp::ToolFilter>,
    ),
    Call {
        id: &'a serde_json::Value,
        preflight: Option<&'a dyn McpPreflight>,
    },
}

pub(crate) enum JsonEndpoint<'a> {
    Native(&'a str),
    MediaFile(&'a str),
    AppsMcp(&'a str, AppsMcp<'a>),
}

pub(super) enum EndpointResponseMode {
    Native { stream: bool },
    MediaFile,
    Transcription,
}

impl CodexBackendClient {
    /// 向固定 Provider 端点发送一次原始 JSON；请求与成功响应正文均不经过 serde。
    pub(crate) async fn post_raw_json(
        &self,
        endpoint: JsonEndpoint<'_>,
        body: Bytes,
        image_turn_id: Option<&str>,
        passthrough_headers: &HeaderMap,
        stream: bool,
        context: CodexRequestContext<'_>,
    ) -> CodexClientResult<EndpointResponse> {
        let profile = self.profile.snapshot();
        let mut headers = self.model_request_headers(&profile, context)?;
        let endpoint_path = match endpoint {
            JsonEndpoint::Native(path) => path,
            JsonEndpoint::MediaFile(path) => {
                for name in ["version", "user-agent", "originator"] {
                    headers.remove(name);
                }
                path
            }
            JsonEndpoint::AppsMcp(path, _) => {
                headers.remove("version");
                if !profile.passthrough {
                    headers.insert(USER_AGENT, super::client_video::mcp_user_agent(&profile)?);
                }
                path
            }
        };
        append_passthrough_headers(&mut headers, passthrough_headers, &profile);
        self.finish_endpoint_headers(
            &mut headers,
            HeaderValue::from_static("application/json"),
            image_turn_id,
            context,
        );

        let body = if self.privacy.is_some() {
            let mut value: serde_json::Value =
                serde_json::from_slice(&body).map_err(CodexClientError::RequestBodyEncode)?;
            let identity = super::client_video::media_identity(&endpoint, &value);
            let mut projection = gateway_core::settings::privacy::PrivacyProjection::default();
            self.apply_privacy(&mut value, &mut headers, Some(&mut projection))?;
            if let Some(restore) = projection.restore {
                if identity != super::client_video::media_identity(&endpoint, &value) {
                    return Err(CodexClientError::Privacy(
                        gateway_core::settings::privacy::PrivacyError {
                            rule_index: 0,
                            reason: "隐私规则不能改写媒体调用身份或资源引用",
                        },
                    ));
                }
                let edited =
                    serde_json::to_vec(&value).map_err(CodexClientError::RequestBodyEncode)?;
                restore(&mut value);
                // 多步改写可能互相抵消，保留未变化的原始空白及重复字段
                if matches_encoded_json(&value, &edited) {
                    body
                } else {
                    Bytes::from(edited)
                }
            } else {
                body
            }
        } else {
            body
        };
        if !matches!(endpoint, JsonEndpoint::Native(_)) {
            super::client_video::clear_media_transport_headers(&mut headers);
            if let JsonEndpoint::AppsMcp(_, request) = endpoint {
                let url = endpoint_url(&self.base_url, endpoint_path);
                return self.apps_mcp(&url, request, body, headers, &profile).await;
            }
        }

        self.send_json_endpoint(
            endpoint_path,
            &profile,
            headers,
            body.into(),
            if matches!(endpoint, JsonEndpoint::Native(_)) {
                EndpointResponseMode::Native { stream }
            } else {
                EndpointResponseMode::MediaFile
            },
            context,
        )
        .await
    }

    pub(super) fn finish_endpoint_headers(
        &self,
        headers: &mut HeaderMap,
        content_type: HeaderValue,
        image_turn_id: Option<&str>,
        context: CodexRequestContext<'_>,
    ) {
        // Standalone endpoints have no proven owner for client continuation identity.
        headers.remove("x-codex-turn-state");
        headers.remove("x-codex-turn-metadata");
        headers.insert(CONTENT_TYPE, content_type);
        insert_optional_protocol_header(headers, "x-codex-image-turn-id", image_turn_id);
        insert_optional_protocol_header(headers, "x-codex-turn-metadata", context.turn_metadata);
    }

    pub(super) async fn send_json_endpoint(
        &self,
        endpoint_path: &str,
        profile: &super::profile::CodexWireProfile,
        headers: HeaderMap,
        body: reqwest::Body,
        mode: EndpointResponseMode,
        context: CodexRequestContext<'_>,
    ) -> CodexClientResult<EndpointResponse> {
        let stream = matches!(mode, EndpointResponseMode::Native { stream: true });
        let decode = !matches!(mode, EndpointResponseMode::MediaFile);
        let passthrough = matches!(mode, EndpointResponseMode::Transcription);
        let url = endpoint_url(&self.base_url, endpoint_path);
        let trace = context
            .trace
            .cloned()
            .unwrap_or_default()
            .exchange(if stream { "http_sse" } else { "http_json" });
        trace.headers(
            "upstream.request.headers",
            serde_json::json!({
                "method": "POST", "endpoint": endpoint_path,
            }),
            headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
        );
        if endpoint_path != super::endpoints::TRANSCRIBE_PATH
            && let Some(bytes) = body.as_bytes()
        {
            trace.capture_request("upstream.request.body", bytes);
        }
        let headers_started_at = Instant::now();
        let response = self
            .send_profiled_http(profile, true, decode, |client| {
                client.post(url).headers(headers).body(body)
            })
            .await?;
        let upstream_headers_ms = elapsed_duration_millis(headers_started_at.elapsed());
        let http_version = http_version_name(response.version()).to_owned();
        let status = response.status();
        trace.headers(
            "upstream.response.headers",
            serde_json::json!({
                "status": status.as_u16(), "httpVersion": http_version,
                "headersMs": upstream_headers_ms,
            }),
            response
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
        );
        let diagnostics = response_meta::diagnostics(Some(status.as_u16()), response.headers());
        let set_cookie_headers = response_meta::set_cookie_headers(response.headers());
        let rate_limit_headers = response_meta::rate_limit_headers(response.headers());
        let rate_limit_observed_at = std::time::SystemTime::now();
        let response_metadata = if passthrough {
            response_meta::raw_response_metadata(response.headers())
        } else {
            response_meta::response_metadata(response.headers())
        };
        let transport_metrics = CodexTransportMetrics {
            upstream_headers_ms: Some(upstream_headers_ms),
            http_version: Some(http_version),
            ..CodexTransportMetrics::default()
        };

        if !status.is_success() {
            return Err(http_json_upstream_error(response, transport_metrics, Some(&trace)).await);
        }

        let media = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        let raw = passthrough
            && media.is_some_and(|value| {
                !value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            });
        let body = if stream && media.is_some_and(gateway_protocol::http::is_event_stream) {
            EndpointBody::Sse(super::client_sse::http_sse_stream(response, trace, None))
        } else {
            let bytes = response.bytes().await.map_err(CodexClientError::HttpJson)?;
            trace.capture("upstream.response.body", &bytes);
            if raw {
                EndpointBody::Raw(bytes)
            } else {
                EndpointBody::Json(bytes)
            }
        };
        Ok(EndpointResponse {
            body,
            set_cookie_headers,
            rate_limit_headers,
            rate_limit_observed_at,
            diagnostics,
            response_metadata,
            transport_metrics,
        })
    }
}

/// 对照已编码的结果，不为原始图片或媒体请求再分配一份完整正文
fn matches_encoded_json(original: &serde_json::Value, encoded: &[u8]) -> bool {
    struct Compare<'a>(&'a [u8]);
    impl std::io::Write for Compare<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .strip_prefix(bytes)
                .ok_or_else(|| std::io::Error::other("JSON differs"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = Compare(encoded);
    serde_json::to_writer(&mut writer, original).is_ok() && writer.0.is_empty()
}

pub(super) async fn http_json_upstream_error(
    response: reqwest::Response,
    transport_metrics: CodexTransportMetrics,
    trace: Option<&gateway_core::diagnostics::TraceContext>,
) -> CodexClientError {
    let status = response.status();
    let diagnostics = response_meta::diagnostics(Some(status.as_u16()), response.headers());
    let set_cookie_headers = response_meta::set_cookie_headers(response.headers());
    let rate_limit_headers = response_meta::rate_limit_headers(response.headers());
    let retry_after_seconds = retry_after_seconds(response.headers(), None);
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .map(|value| value.as_bytes().to_vec());
    let client_headers = response_meta::client_headers(response.headers());
    let raw_body = match read_error_response_body(response).await {
        Ok(body) => body,
        Err(source) => {
            return CodexClientError::ErrorBodyRead {
                source,
                status,
                diagnostics: Box::new(diagnostics.clone()),
                transport: CodexBackendTransport::HttpJson,
                transport_metrics: Box::new(transport_metrics.clone()),
            };
        }
    };
    if let Some(trace) = trace {
        trace.capture("upstream.error.body", &raw_body);
    }
    let error_body = String::from_utf8_lossy(&raw_body).into_owned();
    CodexClientError::Upstream {
        status,
        body: error_body,
        client_response: Some(Box::new(CodexClientVisibleUpstreamResponse::new(
            status,
            content_type,
            client_headers,
            raw_body,
        ))),
        retry_after_seconds,
        diagnostics: Box::new(diagnostics),
        set_cookie_headers,
        rate_limit_headers,
        transport: CodexBackendTransport::HttpJson,
        transport_metrics: Box::new(transport_metrics),
        send_phase: CodexUpstreamSendPhase::AfterPayload,
    }
}
