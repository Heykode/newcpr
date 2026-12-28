//! ChatGPT 听写表单的原样发送与单次上传约束

use bytes::Bytes;
use futures::StreamExt;
use gateway_core::{
    error::{ProviderError, ProviderErrorKind},
    operation::{HttpUpload, HttpUploadError, ProviderHttpRequest},
    upstream::UpstreamSendState,
};
use reqwest::header::{HeaderMap, HeaderValue};

use super::client::{
    CodexBackendClient, CodexClientError, CodexClientResult, CodexRequestContext, EndpointResponse,
};
use super::client_json::EndpointResponseMode;
use crate::transport::endpoints::TRANSCRIBE_PATH;

pub(crate) struct Transcription {
    content_type: HeaderValue,
    upload: Option<HttpUpload>,
}

impl Transcription {
    pub(crate) fn is_streaming(&self) -> bool {
        self.upload.is_some()
    }

    pub(crate) fn from_request(request: &ProviderHttpRequest) -> Option<Self> {
        let [header] = request.headers() else {
            return None;
        };
        if !header.name().eq_ignore_ascii_case("content-type") {
            return None;
        }
        Some(Self {
            content_type: HeaderValue::from_maybe_shared(header.value().clone()).ok()?,
            upload: request.payload().upload().cloned(),
        })
    }
}

fn upload_failure(error: HttpUploadError) -> CodexClientError {
    let invalid = |message| {
        ProviderError::invalid_request_with_send_state(message, UpstreamSendState::Ambiguous)
    };
    let error = match error {
        HttpUploadError::Invalid(message) => invalid(message),
        HttpUploadError::TooLarge => invalid("Transcription request is too large.")
            .with_request_details("request_too_large", None),
    };
    CodexClientError::Upload(Box::new(error.with_retry_prohibited()))
}

impl CodexBackendClient {
    pub(crate) async fn post_transcription(
        &self,
        upload: &Transcription,
        audio: &Bytes,
        passthrough: &HeaderMap,
        context: CodexRequestContext<'_>,
    ) -> CodexClientResult<EndpointResponse> {
        let profile = self.profile.snapshot();
        let mut headers = self.transcription_request_headers(&profile, context, passthrough)?;
        self.finish_endpoint_headers(&mut headers, upload.content_type.clone(), None, context);
        self.apply_header_privacy(&mut headers)?;
        let Some(tail) = &upload.upload else {
            return self
                .send_json_endpoint(
                    TRANSCRIBE_PATH,
                    &profile,
                    headers,
                    audio.clone().into(),
                    EndpointResponseMode::Transcription,
                    context,
                )
                .await;
        };
        let mut tail = tail.take().ok_or_else(|| {
            CodexClientError::Upload(Box::new(
                ProviderError::new(ProviderErrorKind::Protocol, UpstreamSendState::NotSent)
                    .with_retry_prohibited(),
            ))
        })?;
        let body = audio.clone();
        let (done, mut completion) = tokio::sync::oneshot::channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        let stream = async_stream::stream! {
            yield Ok(body);
            while let Some(frame) = tail.next().await {
                match frame {
                    Ok(chunk) => yield Ok(chunk),
                    Err(error) => {
                        let _ = done.send(Err(error));
                        yield Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
                        return;
                    }
                }
            }
            let _ = done.send(Ok(()));
        };
        let response = self
            .send_json_endpoint(
                TRANSCRIBE_PATH,
                &profile,
                headers,
                reqwest::Body::wrap_stream(stream.take_until(cancel.cancelled_owned())),
                EndpointResponseMode::Transcription,
                context,
            )
            .await;
        // 提前返回的成功响应不能掩盖尾部读取错误或不完整上传。
        match completion.try_recv() {
            Ok(Err(error)) => Err(upload_failure(error)),
            Err(_) if response.is_ok() => Err(CodexClientError::Upload(Box::new(
                ProviderError::new(ProviderErrorKind::Protocol, UpstreamSendState::Ambiguous)
                    .with_retry_prohibited(),
            ))),
            _ => response,
        }
    }
}
