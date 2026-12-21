//! 业务头保留多值字节，账号身份与切号追踪边界只作用于本次出站副本

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gateway_core::operation::Operation;
use gateway_protocol::http::is_downstream_environment_request_header;
use gateway_protocol::openai::is_transport_managed_request_header;
use serde_json::Value;

/// 原生出站头保持重复字段和原始字节；身份头仍由传输层统一过滤。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RequestHeader {
    name: String,
    value: bytes::Bytes,
}

impl RequestHeader {
    pub(crate) fn new(name: impl Into<String>, value: bytes::Bytes) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn value(&self) -> &bytes::Bytes {
        &self.value
    }
}

pub(crate) fn request_headers(
    operation: &Operation,
    middleware: Vec<RequestHeader>,
    account_switch: bool,
    passthrough: bool,
) -> Vec<RequestHeader> {
    let context = match operation {
        Operation::Generate(request) => request.protocol_payload().context(),
        Operation::CountTokens(request) => request.payload().context(),
        _ => return Vec::new(),
    };
    let mut headers = Vec::new();
    if let Some(entries) = context
        .get("opaque_request_headers")
        .and_then(Value::as_array)
    {
        for entry in entries {
            let Some(pair) = entry.as_array().filter(|pair| pair.len() == 2) else {
                continue;
            };
            let Some(name) = pair[0].as_str() else {
                continue;
            };
            let Some(value) = pair[1]
                .as_str()
                .and_then(|value| STANDARD.decode(value).ok())
            else {
                continue;
            };
            // 与其他 Provider 一致，忽略损坏的不透明上下文，不改写合法头的原始值
            if http::HeaderName::from_bytes(name.as_bytes()).is_ok()
                && http::HeaderValue::from_bytes(&value).is_ok()
            {
                headers.push(RequestHeader::new(name, value.into()));
            }
        }
    }
    headers.extend(middleware);
    headers.retain(|header| !managed_header(header.name(), passthrough));
    if account_switch {
        headers.retain(|header| {
            !matches!(
                header.name().to_ascii_lowercase().as_str(),
                "traceparent" | "tracestate" | "sentry-trace" | "baggage"
            )
        });
    }
    headers
}

fn oauth_private_header(name: &str) -> bool {
    is_downstream_environment_request_header(name)
        || name.starts_with("x-goog-authenticated-")
        || matches!(
            name,
            "api-key"
                | "apikey"
                | "x-serverless-authorization"
                | "x-goog-iap-jwt-assertion"
                | "x-goog-authuser"
                | "x-goog-quota-user"
                | "x-http-session-id"
                | "x-session-id"
        )
}

pub(super) fn managed_header(name: &str, passthrough: bool) -> bool {
    let name = name.to_ascii_lowercase();
    if matches!(name.as_str(), "user-agent" | "x-goog-api-client") {
        return !passthrough;
    }
    is_transport_managed_request_header(&name)
        || oauth_private_header(&name)
        || gateway_protocol::request::is_client_identity_header(&name)
        || matches!(
            name.as_str(),
            "content-type"
                | "accept"
                | "x-goog-user-project"
                | "x-aicode-account-track"
                | "x-goog-ext-525006001-bin"
                | "originator"
                | "version"
        )
}
