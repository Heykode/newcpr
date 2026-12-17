//! 以第一批原生帧选择交付格式。成功提交后只交付同一种格式，不合成结束帧。

use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use gateway_core::engine::{CommitRequirement, execution::StartedExecution};
use gateway_core::event::ProviderEvent;
use gateway_protocol::openai::OPENAI_PROTOCOL;
use std::collections::VecDeque;

use super::super::{
    endpoint::{invalid_upstream_error, invalid_upstream_response},
    error::{engine_error_response, gateway_error_from_engine},
    responses::{PendingExecution, forwardable_response_headers},
    with_model_request_id,
};

pub(super) async fn image_stream_response(started: StartedExecution) -> Response {
    let response = deliver(PendingExecution::new(started.session)).await;
    with_model_request_id(response, &started.request_id)
}

#[derive(Default)]
struct Frames {
    json: Option<Bytes>,
    sse: VecDeque<Bytes>,
}

impl Frames {
    fn append(&mut self, events: Vec<ProviderEvent>, committed: bool) -> Result<(), ()> {
        for event in events {
            let Some(wire) = event.wire_event() else {
                continue;
            };
            if wire.protocol() != OPENAI_PROTOCOL || self.json.is_some() {
                return Err(());
            }
            if let Some(raw) = wire.raw_sse_frame() {
                self.sse.push_back(raw.clone());
            } else if !committed
                && self.sse.is_empty()
                && let Some(raw) = wire.raw_json_body()
            {
                self.json = Some(raw.clone());
            } else {
                return Err(());
            }
        }
        Ok(())
    }
}

async fn invalid(mut execution: PendingExecution) -> Response {
    let response = execution
        .record_response_status(invalid_upstream_response())
        .await;
    execution.fail_delivery(invalid_upstream_error()).await;
    response
}

async fn deliver(mut execution: PendingExecution) -> Response {
    let mut frames = Frames::default();
    let Some(session) = execution.session_mut() else {
        return invalid_upstream_response();
    };
    loop {
        let batch = match session.next_event().await {
            Ok(Some(batch)) => batch,
            Ok(None) => return invalid(execution).await,
            Err(error) => {
                return execution
                    .record_response_status(engine_error_response(&error))
                    .await;
            }
        };
        if batch.commit_requirement() != CommitRequirement::CommitBeforeDelivery
            || frames.append(batch.into_provider_events(), false).is_err()
        {
            return invalid(execution).await;
        }
        if frames.json.is_some() || !frames.sse.is_empty() {
            break;
        }
        if session.defer_downstream_commit().is_err() {
            return invalid(execution).await;
        }
    }
    let status = session
        .response_status_code()
        .and_then(|s| StatusCode::from_u16(s).ok())
        .filter(StatusCode::is_success)
        .unwrap_or(StatusCode::OK);
    let headers = session.response_headers().to_vec();
    if let Err(error) = session.commit_downstream(Some(status.as_u16())).await {
        let response = execution
            .record_response_status(engine_error_response(&error))
            .await;
        execution
            .fail_delivery(gateway_error_from_engine(&error))
            .await;
        return response;
    }
    let (body, mime) = if let Some(json) = frames.json.take() {
        // 上游忽略 stream 时，单文档要在返回前确认结算结束。
        loop {
            match session.next_event().await {
                Ok(Some(batch)) => {
                    if batch
                        .into_provider_events()
                        .iter()
                        .any(|e| e.wire_event().is_some())
                    {
                        return invalid(execution).await;
                    }
                }
                Ok(None) if session.is_finalized() => break,
                _ => return invalid(execution).await,
            }
        }
        execution.disarm();
        (Body::from(json), "application/json")
    } else {
        let stream = futures::stream::try_unfold(
            (execution, frames),
            |(mut execution, mut frames)| async move {
                let error = || std::io::Error::other("incomplete upstream image stream");
                loop {
                    if let Some(frame) = frames.sse.pop_front() {
                        return Ok::<_, std::io::Error>(Some((frame, (execution, frames))));
                    }
                    let session = execution.session_mut().ok_or_else(error)?;
                    match session.next_event().await {
                        Ok(Some(batch))
                            if batch.commit_requirement()
                                == CommitRequirement::AlreadyCommitted =>
                        {
                            if frames.append(batch.into_provider_events(), true).is_ok() {
                                continue;
                            }
                        }
                        Ok(None) if session.is_finalized() => {
                            execution.disarm();
                            return Ok(None);
                        }
                        Err(_) => return Err(error()),
                        _ => {}
                    }
                    execution.fail_delivery(invalid_upstream_error()).await;
                    return Err(error());
                }
            },
        );
        (Body::from_stream(stream), "text/event-stream")
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(mime));
    for (name, value) in forwardable_response_headers(&headers) {
        response.headers_mut().append(name, value);
    }
    if mime == "text/event-stream" {
        response.headers_mut().insert(
            "cache-control",
            HeaderValue::from_static("no-cache, no-transform"),
        );
        response
            .headers_mut()
            .insert("x-accel-buffering", HeaderValue::from_static("no"));
    }
    response
}
