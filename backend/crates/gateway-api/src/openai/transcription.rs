//! 听写表单按原始字节转发，使用鉴权时冻结的请求预算。

use axum::{
    body::{Body, BodyDataStream, Bytes, HttpBody},
    extract::{ConnectInfo, Extension, Request, State},
    http::{
        HeaderMap,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    },
    response::Response,
};
use futures::StreamExt;
use gateway_core::{
    account::GroupFeature,
    error::{DeniedGroupFeature, GatewayError, GatewayErrorKind},
    operation::{
        HttpUploadError, Operation, ProviderHttpHeader, ProviderHttpMethod, ProviderHttpRequest,
        RawHttpPayload,
    },
};
use gateway_protocol::openai::OPENAI_PROTOCOL;
use std::net::SocketAddr;

use super::{
    auth::{authenticate_openai_client, client_access_error_response},
    endpoint::collect_endpoint_response,
    error::gateway_error_response,
    responses::{OpenAiRequestHeaders, request_client_context},
};
use crate::ApiState;

pub(super) const TRANSCRIPTIONS_PATH: &str = "/v1/audio/transcriptions";
pub(super) async fn transcribe(
    State(state): State<ApiState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let service = state.openai();
    let headers = request.headers();
    let client = match authenticate_openai_client(service, headers) {
        Ok(client) => client,
        Err(error) => return client_access_error_response(error),
    };
    // 所有分组均禁用时不读取正文；混合分组仍由 Provider 在选号时收窄。
    let feature = GroupFeature::Transcription;
    if !client
        .policy()
        .account_scope()
        .permissions()
        .allows(feature)
    {
        return gateway_error_response(&GatewayError::from(DeniedGroupFeature::from(feature)));
    }
    let limit = client.snapshot().responses_max_decompressed_body_bytes();
    if headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|len| len > limit as u64)
    {
        return gateway_error_response(&upload_error(HttpUploadError::TooLarge));
    }
    let (client_ip, user_agent) = request_client_context(
        headers,
        connect_info.map(|Extension(ConnectInfo(address))| address),
    );
    let (parts, body) = request.into_parts();
    let decoded = match decode(body, parts.headers, limit).await {
        Ok(decoded) => decoded,
        Err(error) => return gateway_error_response(&error),
    };
    match service
        .start_provider_endpoint(
            client,
            decoded,
            None,
            client_ip,
            user_agent,
            TRANSCRIPTIONS_PATH,
        )
        .await
    {
        Ok(started) => collect_endpoint_response(started, true).await,
        Err(error) => gateway_error_response(&error),
    }
}

fn invalid(message: &'static str) -> GatewayError {
    GatewayError::new(GatewayErrorKind::InvalidRequest, message)
}

fn upload_error(error: HttpUploadError) -> GatewayError {
    match error {
        HttpUploadError::Invalid(message) => invalid(message),
        HttpUploadError::TooLarge => {
            invalid("Transcription request is too large.").with_client_code("request_too_large")
        }
    }
}

async fn next_chunk(
    body: &mut BodyDataStream,
    remaining: &mut usize,
) -> Result<Option<Bytes>, HttpUploadError> {
    while let Some(frame) = body.next().await {
        let chunk =
            frame.map_err(|_| HttpUploadError::Invalid("Failed to read transcription upload."))?;
        if !chunk.is_empty() {
            *remaining = remaining
                .checked_sub(chunk.len())
                .ok_or(HttpUploadError::TooLarge)?;
            return Ok(Some(chunk));
        }
    }
    Ok(None)
}

async fn decode(
    body: Body,
    headers: HeaderMap,
    mut limit: usize,
) -> Result<Operation, GatewayError> {
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    let content_type = types
        .next()
        .filter(|_| types.next().is_none())
        .and_then(|value| value.to_str().ok())
        .filter(|value| multer::parse_boundary(value).is_ok_and(|b| !b.is_empty()))
        .ok_or_else(|| invalid("Transcription requires multipart/form-data with a boundary."))?;

    // 只校验传输边界，不读取或重写表单字段
    // 分块请求按实际读取量扣减预算
    let mut body = body.into_data_stream();
    let first = next_chunk(&mut body, &mut limit)
        .await
        .map_err(upload_error)?
        .ok_or_else(|| invalid("Transcription requires a request body."))?;
    let mut payload = RawHttpPayload::new(OPENAI_PROTOCOL, first)
        .map_err(|_| invalid("Invalid transcription body."))?
        .with_context(OpenAiRequestHeaders::from_headers(&headers).session_context());
    if !body.is_end_stream() {
        payload = payload.with_upload(Box::pin(async_stream::try_stream! {
            while let Some(chunk) = next_chunk(&mut body, &mut limit).await? {
                yield chunk;
            }
        }));
    }
    let request = ProviderHttpRequest::new(
        "transcribe",
        ProviderHttpMethod::Post,
        None,
        vec![ProviderHttpHeader::new(
            CONTENT_TYPE.as_str(),
            Bytes::copy_from_slice(content_type.as_bytes()),
        )],
        payload,
    )
    .map_err(|_| invalid("Invalid transcription request."))?;
    Ok(Operation::ProviderHttp(request))
}
