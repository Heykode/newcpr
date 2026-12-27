//! OpenAI Provider 原生非流式 JSON 端点的公共交付边界。

use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use gateway_core::engine::execution::{ExecutionSession, StartedExecution};
use gateway_core::error::{GatewayError, GatewayErrorKind};
use gateway_core::event::{ProviderEvent, ProviderResponseHeader};
use gateway_protocol::openai::OPENAI_PROTOCOL;

use super::{
    error::{engine_error_response, gateway_error_from_engine, protocol_error_response},
    responses::{PendingExecution, ProtocolError, ProtocolErrorBody},
};

/// 收集一个 Provider 原生 JSON 响应，并在 Core commit 后按原始 bytes 交付。
pub(super) async fn collect_raw_json_response(started: StartedExecution) -> Response {
    collect_rendered_response(started, |body| Some(EndpointBody::Json(body))).await
}

pub(super) enum EndpointBody {
    Json(Bytes),
    Text(String),
}

pub(super) async fn collect_rendered_response(
    started: StartedExecution,
    render: impl FnOnce(Bytes) -> Option<EndpointBody> + Send,
) -> Response {
    let response = collect_raw_json_session(started.session, render).await;
    super::with_model_request_id(response, &started.request_id)
}

async fn collect_raw_json_session(
    session: Box<dyn ExecutionSession>,
    render: impl FnOnce(Bytes) -> Option<EndpointBody> + Send,
) -> Response {
    let mut execution = PendingExecution::new(session);
    let Some(session) = execution.session_mut() else {
        return invalid_upstream_response();
    };
    let events = match session.collect_uncommitted().await {
        Ok(events) => events,
        Err(error) => {
            let response = engine_error_response(&error);
            return execution.record_response_status(response).await;
        }
    };
    let body = match raw_json_body(events).and_then(render) {
        Some(body) => body,
        None => {
            let response = invalid_upstream_response();
            let response = execution.record_response_status(response).await;
            execution.fail_delivery(invalid_upstream_error()).await;
            return response;
        }
    };
    let status = session
        .response_status_code()
        .and_then(|status| StatusCode::from_u16(status).ok())
        .filter(StatusCode::is_success)
        .unwrap_or(StatusCode::OK);
    let response_headers = session.response_headers().to_vec();
    let response = endpoint_body_response(body, status, &response_headers);
    let Some(session) = execution.session_mut() else {
        return invalid_upstream_response();
    };
    if let Err(error) = session.commit_downstream(Some(status.as_u16())).await {
        let response = engine_error_response(&error);
        let response = execution.record_response_status(response).await;
        execution
            .fail_delivery(gateway_error_from_engine(&error))
            .await;
        return response;
    }
    if !session.is_finalized() {
        let response = execution
            .record_response_status(invalid_upstream_response())
            .await;
        execution.fail_delivery(invalid_upstream_error()).await;
        return response;
    }
    execution.disarm();
    response
}

fn raw_json_body(events: Vec<ProviderEvent>) -> Option<Bytes> {
    let mut body = None;
    for event in events {
        let (_, wire) = event.into_parts();
        let Some(wire) = wire.filter(|wire| wire.protocol() == OPENAI_PROTOCOL) else {
            continue;
        };
        let Some(raw) = wire.into_raw_json_body() else {
            continue;
        };
        if body.replace(raw).is_some() {
            return None;
        }
    }
    body
}

fn endpoint_body_response(
    body: EndpointBody,
    status: StatusCode,
    response_headers: &[ProviderResponseHeader],
) -> Response {
    let (body, mime) = match body {
        EndpointBody::Json(bytes) => (Body::from(bytes), "application/json"),
        EndpointBody::Text(text) => (Body::from(text), "text/plain; charset=utf-8"),
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(mime));
    for (name, value) in super::responses::forwardable_response_headers(response_headers) {
        response.headers_mut().append(name, value);
    }
    response
}

pub(super) fn invalid_upstream_response() -> Response {
    protocol_error_response(
        StatusCode::BAD_GATEWAY,
        ProtocolErrorBody {
            error: ProtocolError {
                kind: "server_error",
                code: "invalid_upstream_response",
                message: "The gateway could not forward the upstream response.".to_owned(),
                param: None,
            },
        },
    )
    .into_response()
}

pub(super) fn invalid_upstream_error() -> GatewayError {
    GatewayError::new(
        GatewayErrorKind::UpstreamUnavailable,
        "The gateway could not forward the upstream response.",
    )
    .with_client_code("invalid_upstream_response")
}
