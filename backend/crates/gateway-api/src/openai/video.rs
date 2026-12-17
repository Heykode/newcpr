//! 第三方客户端的视频直传控制请求与受限 MCP 调用入口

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
use gateway_protocol::openai::{
    OPENAI_PROTOCOL, VIDEO_MCP_VERSION, VIDEO_METADATA_TOOL, VIDEO_VIEW_TOOL,
};
use serde_json::{Value, json};

use super::{
    auth::{authenticate_client, client_access_error_response},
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
    let client = match authenticate_client(service, &headers) {
        Ok(client) => client,
        Err(error) => return client_access_error_response(error),
    };
    if path.as_str() == MCP
        && let Some(response) = control_response(&body)
    {
        return response;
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
            "Invalid video request.",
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

// 下游无状态，握手与工具发现不占用上游账号，也不公开该账号的其他连接器
fn control_response(body: &[u8]) -> Option<Response> {
    #[derive(serde::Deserialize)]
    struct Message<'a> {
        jsonrpc: &'a str,
        method: &'a str,
        id: Option<Value>,
    }
    let message: Message<'_> = serde_json::from_slice(body).ok()?;
    if message.jsonrpc != "2.0" {
        return None;
    }
    if message.method == "notifications/initialized" && message.id.is_none() {
        return Some(StatusCode::ACCEPTED.into_response());
    }
    let id = message
        .id
        .filter(|id| id.is_string() || id.is_i64() || id.is_u64())?;
    let result = match message.method {
        "initialize" => json!({
            "protocolVersion":VIDEO_MCP_VERSION,
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"codex-proxy-rs","version":env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => video_tools(),
        _ => return None,
    };
    Some(Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}

fn video_tools() -> Value {
    json!({"tools":[
        {
            "name": VIDEO_METADATA_TOOL,
            "description": "Read metadata for a confirmed CPR video upload.",
            "inputSchema": {
                "type":"object","required":["path"],
                "properties":{"path":{
                    "type":"object","required":["file_id","download_url"],
                    "properties":{
                        "file_id":{"type":"string"},"download_url":{"type":"string"},
                        "file_name":{"type":"string"},"mime_type":{"type":"string"},"sha256":{"type":"string"}
                    }
                }}
            }
        },
        {
            "name": VIDEO_VIEW_TOOL,
            "description": "Read frames or audio from a confirmed sediment:// file reference.",
            "inputSchema": {
                "type":"object","required":["source_ref"],
                "properties":{
                    "source_ref":{"type":"string"},"start":{"type":"number"},"end":{"type":"number"},
                    "fps":{"type":"number"},"cursor":{"type":"string"},
                    "resolution":{"oneOf":[{"type":"integer"},{"type":"object","required":["width","height"],
                        "properties":{"width":{"type":"integer"},"height":{"type":"integer"}}}]},
                    "modalities":{"type":"array","items":{"enum":["frames","audio"]}}
                }
            }
        }
    ]})
}
