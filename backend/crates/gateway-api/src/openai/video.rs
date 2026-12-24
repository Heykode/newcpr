//! 第三方客户端的媒体直传控制请求与受限 MCP 调用入口

use std::{collections::HashMap, net::SocketAddr};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Extension, MatchedPath, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use gateway_core::{
    error::{GatewayError, GatewayErrorKind},
    operation::{Operation, ProviderHttpMethod, ProviderHttpRequest, RawHttpPayload},
};
use gateway_protocol::openai::{OPENAI_PROTOCOL, mcp};

use super::{
    auth::{authenticate_openai_client, client_access_error_response},
    endpoint::collect_raw_json_response,
    error::gateway_error_response,
    responses::{OpenAiRequestHeaders, request_client_context},
};
use crate::ApiState;

const FILES: &str = "/v1/openai/backend-api/files";
const UPLOADED: &str = "/v1/openai/backend-api/files/{file_id}/uploaded";
const MCP: &str = "/v1/openai/backend-api/ps/mcp";

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route(FILES, post(video))
        .route(UPLOADED, post(video))
        .route(MCP, post(video))
}

async fn video(
    State(state): State<ApiState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    path: MatchedPath,
    Path(mut params): Path<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let service = state.openai();
    let client = match authenticate_openai_client(service, &headers) {
        Ok(client) => client,
        Err(error) => return client_access_error_response(error),
    };
    if path.as_str() == MCP
        && let Some(response) = mcp::control_response(&body)
    {
        return match response {
            mcp::ControlResponse::Accepted => StatusCode::ACCEPTED.into_response(),
            mcp::ControlResponse::Reply(body) => Json(body).into_response(),
        };
    }
    let (client_ip, user_agent) = request_client_context(
        &headers,
        connect_info.map(|Extension(ConnectInfo(address))| address),
    );
    let (route, endpoint) = match path.as_str() {
        FILES => (FILES, "video-files"),
        UPLOADED => (UPLOADED, "video-uploaded"),
        _ => (MCP, "video-mcp"),
    };
    let mut context = OpenAiRequestHeaders::from_headers(&headers).session_context();
    if let Some(id) = params.remove("file_id") {
        context.insert("file_id".into(), id.into());
    }
    let operation = RawHttpPayload::new(OPENAI_PROTOCOL, body).and_then(|payload| {
        ProviderHttpRequest::new(
            endpoint,
            ProviderHttpMethod::Post,
            None,
            Vec::new(),
            payload.with_context(context),
        )
    });
    let Ok(operation) = operation else {
        return gateway_error_response(&GatewayError::new(
            GatewayErrorKind::InvalidRequest,
            "Invalid media request.",
        ));
    };
    match service
        .start_provider_endpoint(
            client,
            Operation::ProviderHttp(operation),
            None,
            client_ip,
            user_agent,
            route,
        )
        .await
    {
        Ok(started) => collect_raw_json_response(started).await,
        Err(error) => gateway_error_response(&error),
    }
}
