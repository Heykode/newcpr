//! OpenAI 客户端协议的稳定错误响应。

use axum::{
    Json,
    body::Body,
    http::{HeaderName, HeaderValue, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use gateway_core::{
    engine::EngineError,
    error::{GatewayError, GatewayErrorKind, ProviderErrorKind},
    policy::{ClientVersionRejection, CodexClientKind},
};
use gateway_protocol::http::preferred_response_request_id;
use serde_json::{Value, json};

use super::responses::ProtocolErrorBody;

/// OpenAI 风格错误响应。
pub fn openai_error_response(
    status: StatusCode,
    message: &str,
    error_type: &str,
    code: &str,
) -> (StatusCode, Json<Value>) {
    let body = json!({
        "error": {"message": message, "type": error_type, "code": code}
    });
    match capacity_error_for_client(&body) {
        Some(body) => (StatusCode::SERVICE_UNAVAILABLE, Json(body)),
        None => (status, Json(body)),
    }
}

/// 仅转换最终交付的容量码；内部观测与重试策略保留上游原始事实。
pub(super) fn client_error_code(code: &str) -> &str {
    match code {
        "server_is_overloaded" | "slow_down" => "server_error",
        _ => code,
    }
}

pub(super) fn capacity_error_for_client(data: &Value) -> Option<Value> {
    const CODE_PATHS: [&str; 2] = ["/error/code", "/response/error/code"];
    let capacity_code = |value: &Value| {
        value
            .as_str()
            .is_some_and(|code| client_error_code(code) != code)
    };
    if !CODE_PATHS
        .iter()
        .any(|path| data.pointer(path).is_some_and(capacity_code))
    {
        return None;
    }
    let mut projected = data.clone();
    for path in CODE_PATHS {
        if let Some(code) = projected.pointer_mut(path)
            && capacity_code(code)
        {
            *code = Value::String("server_error".to_owned());
        }
    }
    for field in ["status", "status_code"] {
        if let Some(status) = projected.get_mut(field)
            && status.is_number()
        {
            *status = json!(503);
        }
    }
    Some(projected)
}

/// 严格协议 decoder/encoder 返回的安全错误 body。
pub fn protocol_error_response(status: StatusCode, body: ProtocolErrorBody) -> Response {
    let mut response = (status, Json(body.clone().into_value())).into_response();
    response.extensions_mut().insert(body);
    response
}

/// 下游 Client API Key 无效。
pub fn missing_client_api_key_response() -> (StatusCode, Json<Value>) {
    openai_error_response(
        StatusCode::UNAUTHORIZED,
        "Missing or invalid API key.",
        "invalid_request_error",
        "invalid_api_key",
    )
}

/// RuntimeSnapshot 当前不允许接收新的配置依赖请求。
pub fn runtime_unavailable_response() -> (StatusCode, Json<Value>) {
    openai_error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "Gateway configuration is temporarily unavailable.",
        "server_error",
        "runtime_configuration_unavailable",
    )
}

/// 已识别 Codex 客户端不满足最低版本要求。
pub(super) fn client_version_rejection_error(rejection: ClientVersionRejection) -> GatewayError {
    let client_label = match rejection.kind() {
        CodexClientKind::Desktop => "Codex Desktop",
        CodexClientKind::Cli => "Codex CLI",
        CodexClientKind::ChatGptRemote => "ChatGPT remote",
    };
    let (message, code) = match rejection.current() {
        Some(current) => (
            format!(
                "{client_label} {current} is outdated. Upgrade to {} or later.",
                rejection.min()
            ),
            "client_version_too_old",
        ),
        None => (
            format!(
                "Cannot read the {client_label} version. Check the User-Agent and version headers."
            ),
            "client_version_unavailable",
        ),
    };
    // Codex 将 400 视为不可重试的请求错误，426 则会触发 WS 回退和 HTTP 重试
    GatewayError::new(
        GatewayErrorKind::InvalidRequest,
        "Codex client version check failed.",
    )
    .with_client_access_error("invalid_request_error", code)
    .with_client_version_rejection(
        gateway_core::error::ClientVersionDetails {
            client: rejection.kind().as_str(),
            current: rejection.current().map(ToString::to_string),
            minimum: rejection.min().to_string(),
        },
        message,
    )
}

/// 将上游实际给出的等待头交给客户端错误事件
pub(crate) fn upstream_retry_headers(error: &EngineError) -> serde_json::Map<String, Value> {
    let mut headers = Vec::new();
    if let EngineError::Provider(provider) = error {
        provider.extend_client_retry_headers(&mut headers, &[]);
    }
    headers
        .into_iter()
        .filter_map(|header| {
            let value = HeaderValue::from_bytes(header.value()).ok()?;
            Some((
                header.name().to_ascii_lowercase(),
                Value::String(value.to_str().ok()?.to_owned()),
            ))
        })
        .collect()
}

/// 对外模型不存在。
pub fn model_not_found_response() -> (StatusCode, Json<Value>) {
    openai_error_response(
        StatusCode::NOT_FOUND,
        "The requested model does not exist or is not available.",
        "invalid_request_error",
        "model_not_found",
    )
}

/// 将 core Engine 错误收敛为稳定 Gateway 分类。
#[must_use]
pub fn gateway_error_from_engine(error: &EngineError) -> GatewayError {
    match error {
        EngineError::ClientAccess(error) => error.clone(),
        EngineError::Provider(error) => GatewayError::from_provider(error),
        EngineError::Cancelled => {
            GatewayError::new(GatewayErrorKind::Cancelled, "Request was cancelled.")
        }
        EngineError::Deadline => {
            GatewayError::new(GatewayErrorKind::Timeout, "gateway request timed out")
        }
        EngineError::ProviderNotRegistered { .. } | EngineError::EmptyRoutingPlan => {
            GatewayError::new(
                GatewayErrorKind::NoAvailableProvider,
                "No upstream provider is currently available for this request.",
            )
        }
        EngineError::Store(_)
        | EngineError::ProviderMetadataMismatch
        | EngineError::ContinuationPinMismatch
        | EngineError::RequiredAccountMismatch
        | EngineError::AccountOutsideClientScope
        | EngineError::DownstreamCommitRequired
        | EngineError::NoActiveAttempt
        | EngineError::InvalidDeliveryState => {
            GatewayError::new(GatewayErrorKind::Internal, "gateway execution failed")
        }
    }
}

/// Gateway 错误的 OpenAI HTTP 表达。
pub fn gateway_error_response(error: &GatewayError) -> Response {
    let (status, default_type, default_code) = gateway_error_contract(error.kind());
    let status = if error.kind() == GatewayErrorKind::InvalidRequest
        && error.client_error_code() == Some("request_too_large")
    {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        status
    };
    let (status, Json(mut body)) = openai_error_response(
        status,
        error.client_message(),
        error.client_error_type().unwrap_or(default_type),
        error.client_error_code().unwrap_or(default_code),
    );
    if let Some(param) = error.client_error_param() {
        body["error"]["param"] = param.into();
    }
    if let Some(rejection) = error.client_version_rejection() {
        body["error"]["client"] = rejection.client.into();
        body["error"]["current_version"] = json!(rejection.current);
        body["error"]["min_version"] = json!(rejection.minimum);
    }
    let retry_after = apply_retry_advice(error, &mut body["error"]);
    let mut response = (status, Json(body)).into_response();
    response.extensions_mut().insert(error.clone());
    if let Some(code) = error.client_access_code() {
        response
            .extensions_mut()
            .insert(crate::diagnostics::AccessRejection(code));
    }
    if let Some(request_id) = error.observed_request_id() {
        response = super::with_model_request_id(response, request_id);
    }
    if let Some(seconds) = retry_after
        && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
        response
            .headers_mut()
            .insert(axum::http::header::RETRY_AFTER, value);
    }
    response
}

/// 下游提交前仅转换容量失败信号，其余上游响应保持原样。
pub fn engine_error_response(error: &EngineError) -> Response {
    let capacity_unavailable = matches!(error, EngineError::Provider(error)
        if error.kind() == ProviderErrorKind::UpstreamCapacityUnavailable
            && error.client_visible_upstream_error().and_then(|detail| detail.code())
                != Some("previous_response_not_found"));
    if let EngineError::Provider(error) = error
        && let Some(upstream) = error.client_visible_upstream_response()
        && let Ok(status) = StatusCode::from_u16(upstream.status())
    {
        let projected = serde_json::from_slice::<Value>(upstream.body())
            .ok()
            .and_then(|body| capacity_error_for_client(&body));
        let mut response = match projected {
            Some(body) => {
                let mut response = Response::new(Body::from(body.to_string()));
                *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                response
            }
            None => {
                let mut response = Response::new(Body::from(upstream.body().clone()));
                *response.status_mut() = if capacity_unavailable {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    status
                };
                response
            }
        };
        if let Some(content_type) = upstream.content_type()
            && let Ok(content_type) = HeaderValue::from_bytes(content_type)
        {
            response.headers_mut().insert(CONTENT_TYPE, content_type);
        }
        for header in upstream.headers() {
            let Ok(name) = HeaderName::from_bytes(header.name().as_bytes()) else {
                continue;
            };
            let Ok(value) = HeaderValue::from_bytes(header.value()) else {
                continue;
            };
            response.headers_mut().append(name, value);
        }
        if preferred_response_request_id(|name| response.headers().get(name)?.to_str().ok())
            .is_none()
            && let Some(request_id) = error.upstream_request_id()
            && let Ok(value) = HeaderValue::from_str(request_id.as_str())
        {
            response.headers_mut().insert("x-request-id", value);
        }
        return response;
    }
    let mut response = gateway_error_response(&gateway_error_from_engine(error));
    if capacity_unavailable {
        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    }
    // 正文未完整取得时不能透传残缺响应，但已确认的上游关联 ID 仍应交付。
    if let EngineError::Provider(error) = error
        && let Some(request_id) = error.upstream_request_id()
        && let Ok(value) = HeaderValue::from_str(request_id.as_str())
    {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

/// Gateway 错误稳定映射，供 HTTP、SSE 和 WebSocket 共用。
#[must_use]
pub const fn gateway_error_contract(
    kind: GatewayErrorKind,
) -> (StatusCode, &'static str, &'static str) {
    match kind {
        GatewayErrorKind::ConcurrencyQueueFull => (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "concurrency_queue_full",
        ),
        GatewayErrorKind::ConcurrencyQueueTimeout => (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "concurrency_queue_timeout",
        ),
        GatewayErrorKind::InvalidRequest => (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_request",
        ),
        GatewayErrorKind::MessageTooBig => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            "message_too_big",
        ),
        GatewayErrorKind::Unsupported => (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "unsupported_capability",
        ),
        GatewayErrorKind::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            "invalid_request_error",
            "invalid_api_key",
        ),
        GatewayErrorKind::PolicyDenied => (
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            "policy_denied",
        ),
        GatewayErrorKind::ModelNotFound => (
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
        ),
        GatewayErrorKind::NoAvailableProvider => (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "no_available_provider",
        ),
        GatewayErrorKind::AccountCapacityUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "account_capacity_unavailable",
        ),
        GatewayErrorKind::RuntimeConfigurationUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "runtime_configuration_unavailable",
        ),
        GatewayErrorKind::ProviderInfrastructureUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "provider_infrastructure_unavailable",
        ),
        GatewayErrorKind::AccountPoolQuotaExhausted | GatewayErrorKind::BudgetExhausted => (
            StatusCode::TOO_MANY_REQUESTS,
            "usage_limit_reached",
            "usage_limit_reached",
        ),
        GatewayErrorKind::RateLimited
        | GatewayErrorKind::QuotaExhausted
        | GatewayErrorKind::KeyRateLimited
        | GatewayErrorKind::KeyConcurrencyLimited => (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "rate_limit_exceeded",
        ),
        GatewayErrorKind::UpstreamUnavailable => (
            StatusCode::BAD_GATEWAY,
            "server_error",
            "upstream_unavailable",
        ),
        GatewayErrorKind::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            "server_error",
            "request_timeout",
        ),
        GatewayErrorKind::Cancelled => (
            StatusCode::REQUEST_TIMEOUT,
            "server_error",
            "request_cancelled",
        ),
        GatewayErrorKind::Internal => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "internal_error",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "internal_error",
        ),
    }
}

pub(crate) fn apply_retry_advice(
    error: &GatewayError,
    detail: &mut serde_json::Value,
) -> Option<u64> {
    let delay = error.retry_after()?;
    let seconds = delay
        .as_secs()
        .saturating_add(u64::from(delay.subsec_nanos() > 0))
        .max(1);
    if let Some(at) = error.quota_reset_at() {
        detail["resets_at"] = at
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs()
            .into();
        detail["resets_in_seconds"] = seconds.into();
    }
    Some(seconds)
}
