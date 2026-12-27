//! OpenAI 听写入口，解析单文件表单并按客户端格式交付转写文本

use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{ConnectInfo, Extension, Request, State},
    http::{
        HeaderMap,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    },
    response::Response,
};
use futures::{FutureExt, StreamExt, channel::mpsc};
use gateway_core::{
    account::GroupFeature,
    error::{DeniedGroupFeature, GatewayError, GatewayErrorKind},
    operation::{
        HttpUploadError, HttpUploadFrame, Operation, ProviderHttpMethod, ProviderHttpRequest,
        RawHttpPayload,
    },
};
use gateway_protocol::openai::OPENAI_PROTOCOL;
use multer::{Field, Multipart};
use serde_json::{Map, Value};

use super::{
    auth::{authenticate_openai_client, client_access_error_response},
    endpoint::{EndpointBody, collect_rendered_response},
    error::gateway_error_response,
    responses::{OpenAiRequestHeaders, request_client_context},
};
use crate::ApiState;

pub(super) const TRANSCRIPTIONS_PATH: &str = "/v1/audio/transcriptions";
const CHUNK: usize = 32 * 1024;
const FORM_OVERHEAD: usize = 64 * 1024;

struct DecodedEndpoint {
    operation: Operation,
    render: Box<dyn FnOnce(Bytes) -> Option<EndpointBody> + Send>,
}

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
            decoded.operation,
            None,
            client_ip,
            user_agent,
            TRANSCRIPTIONS_PATH,
        )
        .await
    {
        Ok(started) => collect_rendered_response(started, decoded.render).await,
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

const MALFORMED: HttpUploadError =
    HttpUploadError::Invalid("Invalid transcription multipart body.");

/// multer 会一次性拉取所有就绪数据，只在解析器确实需要输入时送入一块
struct Input {
    body: axum::body::BodyDataStream,
    frame: Bytes,
    sender: mpsc::Sender<Result<Bytes, std::convert::Infallible>>,
    remaining: usize,
    non_audio: usize,
}

impl Input {
    async fn read(&mut self) -> Result<Option<Bytes>, HttpUploadError> {
        while self.frame.is_empty() {
            let Some(frame) = self.body.next().await else {
                return Ok(None);
            };
            self.frame = frame.map_err(|_| MALFORMED)?;
            self.remaining = self
                .remaining
                .checked_sub(self.frame.len())
                .ok_or(HttpUploadError::TooLarge)?;
        }
        let chunk = self.frame.split_to(self.frame.len().min(CHUNK));
        self.non_audio += chunk.len();
        // 文件内容由解析器返回后扣除，允许一块预读和跨块边界
        if self.non_audio > FORM_OVERHEAD + 2 * CHUNK {
            return Err(HttpUploadError::TooLarge);
        }
        Ok(Some(chunk))
    }

    async fn parse<T>(
        &mut self,
        parser: impl Future<Output = multer::Result<T>>,
    ) -> Result<T, HttpUploadError> {
        let mut parser = std::pin::pin!(parser);
        loop {
            if let Some(result) = parser.as_mut().now_or_never() {
                return result.map_err(|_| MALFORMED);
            }
            let Some(chunk) = self.read().await? else {
                self.sender.close_channel();
                return parser.await.map_err(|_| MALFORMED);
            };
            self.sender.try_send(Ok(chunk)).map_err(|_| MALFORMED)?;
        }
    }

    async fn audio(&mut self, file: &mut Field<'static>) -> Result<Option<Bytes>, HttpUploadError> {
        while let Some(chunk) = self.parse(file.chunk()).await? {
            if !chunk.is_empty() {
                self.non_audio -= chunk.len();
                if self.non_audio > FORM_OVERHEAD {
                    return Err(HttpUploadError::TooLarge);
                }
                return Ok(Some(chunk));
            }
        }
        Ok(None)
    }
}

struct Form {
    multipart: Multipart<'static>,
    input: Input,
    seen: HashSet<String>,
    text: Arc<AtomicBool>,
}

impl Form {
    fn new(body: Body, boundary: String, limit: usize) -> Self {
        let (sender, receiver) = mpsc::channel(0);
        Self {
            multipart: Multipart::new(receiver, boundary),
            input: Input {
                body: body.into_data_stream(),
                frame: Bytes::new(),
                sender,
                remaining: limit,
                non_audio: 0,
            },
            seen: HashSet::new(),
            text: Arc::default(),
        }
    }

    async fn next_file(
        &mut self,
        context: &mut Map<String, Value>,
    ) -> Result<Option<Field<'static>>, HttpUploadError> {
        use HttpUploadError::Invalid;
        while let Some(field) = self.input.parse(self.multipart.next_field()).await? {
            let name = field
                .name()
                .ok_or(Invalid("Transcription fields must have names."))?
                .to_owned();
            if !self.seen.insert(name.clone()) {
                return Err(Invalid("Duplicate transcription field."));
            }
            if name == "file" {
                // 文件名可能包含本地路径，仅保留扩展名及 MIME 主类型
                if let Some((_, extension)) =
                    field.file_name().and_then(|name| name.rsplit_once('.'))
                    && !extension.is_empty()
                    && extension.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    context.insert("file_extension".into(), extension.into());
                }
                if let Some(mime) = field.content_type() {
                    context.insert("file_type".into(), mime.essence_str().into());
                }
                return Ok(Some(field));
            }
            if field.file_name().is_some() {
                return Err(Invalid("Only the file field may contain an audio upload."));
            }
            let bytes = self.input.parse(field.bytes()).await?;
            let value = std::str::from_utf8(&bytes)
                .map_err(|_| Invalid("Transcription fields must be UTF-8."))?
                .trim();
            match name.as_str() {
                "model" | "prompt" => {}
                "language" if value.is_empty() => {}
                "language" => {
                    context.insert("language".into(), value.into());
                }
                "response_format" => match value {
                    "json" => {}
                    "text" => self.text.store(true, Ordering::Release),
                    _ => {
                        return Err(Invalid(
                            "Transcription response_format must be json or text.",
                        ));
                    }
                },
                "stream" if value == "false" => {}
                "stream" => return Err(Invalid("Streaming transcription is not supported.")),
                _ => return Err(Invalid("Unsupported transcription field.")),
            }
        }
        // 最后一个边界之后仍可能有未声明长度的尾部数据
        while self.input.read().await?.is_some() {}
        if self.input.non_audio > FORM_OVERHEAD {
            return Err(HttpUploadError::TooLarge);
        }
        Ok(None)
    }
}

async fn decode(
    body: Body,
    headers: HeaderMap,
    limit: usize,
) -> Result<DecodedEndpoint, GatewayError> {
    if headers.get_all(CONTENT_TYPE).iter().count() != 1 {
        return Err(invalid(
            "Transcription requires a single multipart/form-data Content-Type.",
        ));
    }
    let boundary = headers[CONTENT_TYPE]
        .to_str()
        .ok()
        .and_then(|v| multer::parse_boundary(v).ok())
        .ok_or_else(|| invalid("Transcription requires multipart/form-data with a boundary."))?;
    let mut context = OpenAiRequestHeaders::from_headers(&headers).session_context();
    let mut form = Form::new(body, boundary, limit);
    let text = form.text.clone();
    let mut file = form
        .next_file(&mut context)
        .await
        .map_err(upload_error)?
        .ok_or_else(|| invalid("Transcription requires a file field."))?;
    let first = form
        .input
        .audio(&mut file)
        .await
        .map_err(upload_error)?
        .ok_or_else(|| invalid("Transcription requires a non-empty audio file."))?;
    // 已完整收到且送入解析器的小表单可立即校验尾部，无需等待客户端再发数据
    let complete = form.input.frame.is_empty() && form.input.body.is_end_stream();
    let mut rest = async_stream::try_stream! {
        while let Some(chunk) = form.input.audio(&mut file).await? {
            yield HttpUploadFrame::Data(chunk);
        }
        drop(file);
        let mut fields = Map::new();
        form.next_file(&mut fields).await?;
        yield HttpUploadFrame::Fields(fields);
    }
    .boxed();
    let payload = |audio| {
        RawHttpPayload::new(OPENAI_PROTOCOL, audio)
            .map_err(|_| invalid("Invalid transcription body."))
    };
    let payload = if !complete {
        payload(first)?.with_upload(rest)
    } else {
        let mut audio = bytes::BytesMut::from(first);
        while let Some(frame) = rest.next().await {
            match frame.map_err(upload_error)? {
                HttpUploadFrame::Data(bytes) => audio.extend_from_slice(&bytes),
                HttpUploadFrame::Fields(fields) => context.extend(fields),
            }
        }
        payload(audio.freeze())?
    };
    let request = ProviderHttpRequest::new(
        "transcribe",
        ProviderHttpMethod::Post,
        None,
        Vec::new(),
        payload.with_context(context),
    )
    .map_err(|_| invalid("Invalid transcription request."))?;
    Ok(DecodedEndpoint {
        operation: Operation::ProviderHttp(request),
        render: Box::new(move |body| {
            let transcript = serde_json::from_slice::<Transcript>(&body).ok()?;
            if text.load(Ordering::Acquire) {
                Some(EndpointBody::Text(transcript.text))
            } else {
                Some(EndpointBody::Json(
                    serde_json::to_vec(&transcript).ok()?.into(),
                ))
            }
        }),
    })
}

// 只交付转写文字，不能下发上游账号的资源指针和会话元数据
#[derive(serde::Deserialize, serde::Serialize)]
struct Transcript {
    text: String,
}
