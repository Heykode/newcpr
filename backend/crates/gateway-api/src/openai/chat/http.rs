use std::net::SocketAddr;

use axum::{
    body::Bytes,
    extract::{Extension, State, connect_info::ConnectInfo},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use gateway_core::engine::execution::ClientTransport;
use gateway_core::lifecycle::HttpAdmitted;
use gateway_core::operation::{GenerateRequest, Operation, ProtocolPayload};
use gateway_protocol::chat_completions::{CHAT_PROTOCOL, parse_request, validate_request};
use serde_json::Value;

use crate::ApiState;
use crate::openai::{
    auth::{authenticate_client, client_access_error_response},
    encoding::HttpResponseFormat,
    error::{gateway_error_response, protocol_error_response, runtime_unavailable_response},
    responses::{
        DecodedResponsesRequest, OpenAiRequestHeaders, ProtocolError, ProtocolErrorBody,
        collect_execution_response_as, decompress_request_bytes, request_client_context,
        stream_execution_response_as,
    },
};

pub(crate) async fn chat_completions(
    State(state): State<ApiState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    ingress_id: Option<Extension<tower_http::request_id::RequestId>>,
    admitted: Option<Extension<HttpAdmitted>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let service = state.openai();
    let client = match authenticate_client(service, &headers) {
        Ok(client) => client,
        Err(error) => return client_access_error_response(error),
    };
    let body = match decompress_request_bytes(
        body,
        &headers,
        client.snapshot().responses_max_decompressed_body_bytes(),
    ) {
        Ok(body) => body,
        Err(error) => {
            return protocol_error_response(StatusCode::BAD_REQUEST, error.protocol_body());
        }
    };
    let context = OpenAiRequestHeaders::from_headers(&headers).session_context();
    let payload = match ProtocolPayload::from_json_bytes(CHAT_PROTOCOL, body.clone()) {
        Ok(payload) => payload.with_context(context),
        Err(_) => match parse_request(&body) {
            Err(error) => {
                return protocol_error_response(
                    StatusCode::BAD_REQUEST,
                    ProtocolErrorBody {
                        error: ProtocolError {
                            kind: "invalid_request_error",
                            code: error.code(),
                            message: error.to_string(),
                            param: error.parameter().map(str::to_owned),
                        },
                    },
                );
            }
            Ok(_) => {
                return protocol_error_response(
                    StatusCode::BAD_REQUEST,
                    crate::openai::responses::RequestDecodeError::ExpectedObject.protocol_body(),
                );
            }
        },
    };
    if let Err(error) = validate_request(payload.body()) {
        return protocol_error_response(
            StatusCode::BAD_REQUEST,
            ProtocolErrorBody {
                error: ProtocolError {
                    kind: "invalid_request_error",
                    code: error.code(),
                    message: error.to_string(),
                    param: error.parameter().map(str::to_owned),
                },
            },
        );
    }
    let chat = payload.body();
    let requested_model = chat["model"].as_str().unwrap_or_default().to_owned();
    let streaming = chat.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let decoded = DecodedResponsesRequest::from_protocol_operation(
        Operation::Generate(GenerateRequest::from_protocol_payload(payload)),
        requested_model,
        streaming,
    );
    let (client_ip, user_agent) = request_client_context(
        &headers,
        connect_info.map(|Extension(ConnectInfo(address))| address),
    );
    let guard = if streaming && admitted.is_none() {
        match service.try_register_connection() {
            Ok(guard) => Some(guard),
            Err(_) => return runtime_unavailable_response().into_response(),
        }
    } else {
        None
    };
    let started = match service
        .start_response(
            client,
            decoded.with_client_context(client_ip, user_agent),
            if streaming {
                ClientTransport::HttpSse
            } else {
                ClientTransport::HttpJson
            },
            "/v1/chat/completions",
        )
        .await
    {
        Ok(started) => started,
        Err(error) => return gateway_error_response(&error),
    };
    let trace = started.session.trace();
    trace.headers("client.request", serde_json::json!({
        "ingressRequestId": ingress_id.as_ref().and_then(|Extension(id)| id.header_value().to_str().ok()),
    }), headers.iter().map(|(name, value)| (name.as_str(), value.as_bytes())));
    trace.capture_request("client.request.body", &body);
    let request_id = started.request_id;
    let format = HttpResponseFormat::Chat;
    let response = if streaming {
        stream_execution_response_as(started.session, guard, format).await
    } else {
        collect_execution_response_as(started.session, format).await
    };
    crate::openai::with_model_request_id(response, &request_id)
}
