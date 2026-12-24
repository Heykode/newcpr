//! 已启动 Responses execution 到客户端 WebSocket wire event 的串行转发。

use std::sync::Arc;

use axum::http::StatusCode;
use gateway_core::engine::execution::StartedExecution;
use gateway_core::engine::response_control::ResponseControl;
use gateway_core::engine::{CommitRequirement, CoordinatedEvent, EngineError};
use gateway_core::error::{GatewayError, GatewayErrorKind};
use gateway_core::operation::ProviderSessionState;
use tokio::time::Instant;

use crate::openai::error::{gateway_error_contract, gateway_error_from_engine};

use super::{
    super::{DecodedResponsesRequest, OpenAiResponsesEncoder, PendingExecution, ProtocolErrorBody},
    connection::{ConnectionEvent, FramePhase, ResponsesWebSocketConnection, WriteContext},
    interrupt::ResponseInterrupt,
    protocol::{
        error_event, initial_engine_error_event, is_response_create, response_metadata_event,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ForwardOutcome {
    Continue,
    ReconnectIfIdle,
    Disconnect,
}

#[derive(Default)]
pub(super) struct ConnectionReplaySnapshot {
    last_response_id: Option<String>,
    provider_state: Option<ProviderSessionState>,
    last_window_id: Option<String>,
    pending_window_id: Option<String>,
    seen_request: bool,
}

impl ConnectionReplaySnapshot {
    pub(super) fn decode(
        &mut self,
        body: serde_json::Map<String, serde_json::Value>,
        headers: &super::super::request::OpenAiRequestHeaders,
    ) -> Result<DecodedResponsesRequest, super::protocol::ResponseCreateFrameError> {
        let (request, window_id, rollover) = super::protocol::decode_response_create_for_window(
            body,
            headers,
            self.last_window_id.as_deref(),
            !self.seen_request,
        )?;
        self.seen_request = true;
        self.pending_window_id = window_id;
        if rollover {
            self.last_response_id = None;
            self.provider_state = None;
        }
        Ok(self.prepare(request))
    }

    pub(super) fn prepare(&self, request: DecodedResponsesRequest) -> DecodedResponsesRequest {
        match (
            request.metadata().continuation().previous_response_id(),
            self.last_response_id.as_deref(),
            self.provider_state.as_ref(),
        ) {
            (Some(previous), Some(last), Some(state)) if previous == last => {
                request.with_provider_session_state(state.clone())
            }
            _ => request,
        }
    }

    fn commit(&mut self, response_id: String, provider_state: Option<ProviderSessionState>) {
        self.last_response_id = Some(response_id);
        self.provider_state = provider_state;
        if let Some(window_id) = self.pending_window_id.take() {
            self.last_window_id = Some(window_id);
        }
    }
}

pub(super) async fn forward_execution(
    connection: &mut ResponsesWebSocketConnection,
    started: StartedExecution,
    replay: &mut ConnectionReplaySnapshot,
) -> ForwardOutcome {
    connection.set_request_trace(started.session.trace());
    let result = forward_execution_inner(connection, started, replay).await;
    connection.set_request_trace(Default::default());
    result
}

async fn forward_execution_inner(
    connection: &mut ResponsesWebSocketConnection,
    started: StartedExecution,
    replay: &mut ConnectionReplaySnapshot,
) -> ForwardOutcome {
    let request_id = Arc::<str>::from(started.request_id.to_string());
    let streaming = started.stream;
    let control = started.session.response_control().unwrap_or_default();
    let mut interrupt = ResponseInterrupt::default();
    let mut reconnect_after_terminal = false;
    let mut execution = PendingExecution::new(started.session);
    if !streaming {
        let error = GatewayError::new(
            GatewayErrorKind::Internal,
            "WebSocket execution was not initialized as a stream",
        );
        return send_gateway_error(connection, &error, &request_id).await;
    }
    let first = match next_active_input(
        connection,
        &mut execution,
        &mut interrupt,
        &request_id,
        false,
        &mut reconnect_after_terminal,
    )
    .await
    {
        ActiveInput::Event(Ok(Some(event))) => event,
        ActiveInput::Event(Ok(None)) => {
            let error = GatewayError::new(
                GatewayErrorKind::Internal,
                "gateway response ended before its first event",
            );
            return send_gateway_error(connection, &error, &request_id).await;
        }
        ActiveInput::Event(Err(error)) => {
            return send_initial_engine_error(connection, &mut execution, &error, &request_id)
                .await;
        }
        ActiveInput::Disconnect => return ForwardOutcome::Disconnect,
    };
    let requirement = first.commit_requirement();
    let mut first = first.into_provider_events();
    if requirement != CommitRequirement::CommitBeforeDelivery {
        let error = GatewayError::new(
            GatewayErrorKind::Internal,
            "gateway first event did not require commit",
        );
        return send_gateway_error(connection, &error, &request_id).await;
    }
    let mut encoder = OpenAiResponsesEncoder::new();
    let mut provider_state = None;
    let mut first_messages = Vec::new();
    for event in &mut first {
        if let Some(update) = event.take_session_update() {
            provider_state = Some(update);
        }
        first_messages.extend(encoder.push_websocket(event));
    }
    if first_messages.is_empty() {
        let error = GatewayError::new(
            GatewayErrorKind::Internal,
            "gateway commit batch encoded no output",
        );
        return send_gateway_error(connection, &error, &request_id).await;
    }
    let Some(response_session) = execution.session_mut() else {
        return ForwardOutcome::Disconnect;
    };
    let response_headers = response_session.response_headers().to_vec();
    if let Err(error) = response_session.commit_downstream(None).await {
        return send_engine_error(connection, &error, &request_id).await;
    }
    let mut first_frame_written = false;
    if encoder.is_completed() {
        if let Err(outcome) = confirm_completed_execution(
            connection,
            &mut execution,
            &mut interrupt,
            &request_id,
            &mut reconnect_after_terminal,
        )
        .await
        {
            return outcome;
        }
        let provider_terminal_at = Instant::now();
        let writes_succeeded = send_metadata(
            connection,
            &request_id,
            response_metadata_event(&request_id, &response_headers),
        )
        .await
            && send_messages(
                connection,
                &control,
                &mut interrupt,
                first_messages,
                &request_id,
                &mut first_frame_written,
                true,
            )
            .await;
        if !writes_succeeded {
            log_terminal_write_failure(connection, &request_id, provider_terminal_at.elapsed());
            return ForwardOutcome::Disconnect;
        }
        log_terminal_write_success(connection, &request_id, provider_terminal_at.elapsed());
        execution.disarm();
        let outcome = commit_connection_replay(replay, &encoder, provider_state.take());
        return if reconnect_after_terminal {
            ForwardOutcome::ReconnectIfIdle
        } else {
            outcome
        };
    }
    if !send_metadata(
        connection,
        &request_id,
        response_metadata_event(&request_id, &response_headers),
    )
    .await
        || !send_messages(
            connection,
            &control,
            &mut interrupt,
            first_messages,
            &request_id,
            &mut first_frame_written,
            encoder.has_wire_failure(),
        )
        .await
    {
        return ForwardOutcome::Disconnect;
    }

    loop {
        match next_active_input(
            connection,
            &mut execution,
            &mut interrupt,
            &request_id,
            false,
            &mut reconnect_after_terminal,
        )
        .await
        {
            ActiveInput::Event(Ok(Some(delivery))) => {
                let requirement = delivery.commit_requirement();
                let mut events = delivery.into_provider_events();
                if requirement != CommitRequirement::AlreadyCommitted {
                    let error = GatewayError::new(
                        GatewayErrorKind::Internal,
                        "gateway requested another downstream commit",
                    );
                    return send_gateway_error(connection, &error, &request_id).await;
                }
                let mut messages = Vec::new();
                for event in &mut events {
                    if let Some(update) = event.take_session_update() {
                        provider_state = Some(update);
                    }
                    messages.extend(encoder.push_websocket(event));
                }
                if encoder.is_completed() {
                    if let Err(outcome) = confirm_completed_execution(
                        connection,
                        &mut execution,
                        &mut interrupt,
                        &request_id,
                        &mut reconnect_after_terminal,
                    )
                    .await
                    {
                        return outcome;
                    }
                    let provider_terminal_at = Instant::now();
                    if !send_messages(
                        connection,
                        &control,
                        &mut interrupt,
                        messages,
                        &request_id,
                        &mut first_frame_written,
                        true,
                    )
                    .await
                    {
                        log_terminal_write_failure(
                            connection,
                            &request_id,
                            provider_terminal_at.elapsed(),
                        );
                        return ForwardOutcome::Disconnect;
                    }
                    log_terminal_write_success(
                        connection,
                        &request_id,
                        provider_terminal_at.elapsed(),
                    );
                    execution.disarm();
                    let outcome = commit_connection_replay(replay, &encoder, provider_state.take());
                    return if reconnect_after_terminal {
                        ForwardOutcome::ReconnectIfIdle
                    } else {
                        outcome
                    };
                }
                let terminal_batch = encoder.has_wire_failure();
                if !send_messages(
                    connection,
                    &control,
                    &mut interrupt,
                    messages,
                    &request_id,
                    &mut first_frame_written,
                    terminal_batch,
                )
                .await
                {
                    return ForwardOutcome::Disconnect;
                }
            }
            ActiveInput::Event(Ok(None)) => {
                if execution
                    .session_mut()
                    .is_some_and(|session| session.is_finalized())
                {
                    commit_connection_replay(replay, &encoder, provider_state.take());
                    execution.disarm();
                    return ForwardOutcome::Continue;
                }
                let error = GatewayError::new(
                    GatewayErrorKind::Internal,
                    "gateway response ended without finalizing the execution",
                );
                return send_gateway_error(connection, &error, &request_id).await;
            }
            ActiveInput::Event(Err(error)) => {
                if encoder.has_wire_failure() {
                    execution.disarm();
                    return ForwardOutcome::Continue;
                }
                return send_engine_error(connection, &error, &request_id).await;
            }
            ActiveInput::Disconnect => return ForwardOutcome::Disconnect,
        }
    }
}

async fn send_initial_engine_error(
    connection: &mut ResponsesWebSocketConnection,
    execution: &mut PendingExecution,
    error: &EngineError,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    let response_headers = execution
        .session_mut()
        .map(|session| session.response_headers().to_vec())
        .unwrap_or_default();
    if !response_headers.is_empty()
        && !send_metadata(
            connection,
            request_id,
            response_metadata_event(request_id, &response_headers),
        )
        .await
    {
        return ForwardOutcome::Disconnect;
    }
    send_error_message(
        connection,
        initial_engine_error_event(error, request_id, &response_headers),
        request_id,
    )
    .await
}

fn commit_connection_replay(
    replay: &mut ConnectionReplaySnapshot,
    encoder: &OpenAiResponsesEncoder,
    provider_state: Option<ProviderSessionState>,
) -> ForwardOutcome {
    let reconnect = encoder.completed_response_id().is_some()
        && encoder.completed_response_id() == encoder.response_id()
        && provider_state
            .as_ref()
            .is_some_and(ProviderSessionState::prefers_websocket_reconnect);
    if let Some(response_id) = encoder.response_id() {
        replay.commit(response_id.to_owned(), provider_state);
    }
    if reconnect {
        ForwardOutcome::ReconnectIfIdle
    } else {
        ForwardOutcome::Continue
    }
}

async fn confirm_completed_execution(
    connection: &mut ResponsesWebSocketConnection,
    execution: &mut PendingExecution,
    interrupt: &mut ResponseInterrupt,
    request_id: &Arc<str>,
    reconnect_after_terminal: &mut bool,
) -> Result<(), ForwardOutcome> {
    match next_active_input(
        connection,
        execution,
        interrupt,
        request_id,
        true,
        reconnect_after_terminal,
    )
    .await
    {
        ActiveInput::Event(Ok(None))
            if execution
                .session_mut()
                .is_some_and(|session| session.is_finalized()) =>
        {
            Ok(())
        }
        ActiveInput::Event(Ok(None)) => {
            let error = GatewayError::new(
                GatewayErrorKind::Internal,
                "gateway response was not finalized after its terminal event",
            );
            Err(send_gateway_error(connection, &error, request_id).await)
        }
        ActiveInput::Event(Ok(Some(_))) => {
            let error = GatewayError::new(
                GatewayErrorKind::Internal,
                "gateway response continued after its terminal event",
            );
            Err(send_gateway_error(connection, &error, request_id).await)
        }
        ActiveInput::Event(Err(error)) => {
            Err(send_engine_error(connection, &error, request_id).await)
        }
        ActiveInput::Disconnect => Err(ForwardOutcome::Disconnect),
    }
}

enum ActiveInput {
    Event(Result<Option<CoordinatedEvent>, EngineError>),
    Disconnect,
}

async fn next_active_input(
    connection: &mut ResponsesWebSocketConnection,
    execution: &mut PendingExecution,
    interrupt: &mut ResponseInterrupt,
    request_id: &Arc<str>,
    terminal_seen: bool,
    reconnect_after_terminal: &mut bool,
) -> ActiveInput {
    let Some(session) = execution.session_mut() else {
        return ActiveInput::Disconnect;
    };
    let control = session.response_control();
    // Keep this future alive while handling control frames: settlement is not cancel-safe.
    let event = session.next_event();
    tokio::pin!(event);
    loop {
        tokio::select! {
            incoming = connection.next_active_event() => {
                let Some(incoming) = incoming else { return ActiveInput::Disconnect; };
                match &incoming.event {
                    ConnectionEvent::Text(payload) => {
                        if is_response_create(payload) {
                            connection.defer(incoming);
                            continue;
                        }
                        let Some(control) = control.as_ref() else {
                            if send_gateway_error(connection, &GatewayError::new(
                                GatewayErrorKind::InvalidRequest,
                                "No upstream WebSocket connection is available for control messages.",
                            ), request_id).await == ForwardOutcome::Disconnect {
                                return ActiveInput::Disconnect;
                            }
                            continue;
                        };
                        if !terminal_seen && interrupt.retain(payload) {
                            if forward_interrupt(connection, interrupt, control, request_id).await == ForwardOutcome::Disconnect {
                                return ActiveInput::Disconnect;
                            }
                        } else if send_control(connection, control, payload, request_id).await == ForwardOutcome::Disconnect {
                            return ActiveInput::Disconnect;
                        }
                    }
                    ConnectionEvent::Binary => connection.defer(incoming),
                    ConnectionEvent::Expired => {}
                    ConnectionEvent::Exited(_) => return ActiveInput::Disconnect,
                }
            }
            reply = async { control.as_ref().expect("guarded control").receive().await }, if terminal_seen && control.is_some() => {
                match forward_control_event(connection, control.as_ref().expect("guarded control"), reply).await {
                    ForwardOutcome::Disconnect => return ActiveInput::Disconnect,
                    ForwardOutcome::ReconnectIfIdle => *reconnect_after_terminal = true,
                    ForwardOutcome::Continue => {}
                }
            }
            event = &mut event => return ActiveInput::Event(event),
        }
    }
}

async fn send_engine_error(
    connection: &mut ResponsesWebSocketConnection,
    error: &EngineError,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    let gateway = gateway_error_from_engine(error);
    let (status, default_type, default_code) = gateway_error_contract(gateway.kind());
    send_error_message(
        connection,
        error_event(
            status,
            gateway.client_error_type().unwrap_or(default_type),
            gateway.client_error_code().unwrap_or(default_code),
            gateway.client_message(),
            gateway.client_error_param(),
            Some(request_id),
            crate::openai::error::upstream_retry_headers(error),
        ),
        request_id,
    )
    .await
}

pub(super) async fn send_gateway_error(
    connection: &mut ResponsesWebSocketConnection,
    error: &GatewayError,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    let (status, default_type, default_code) = gateway_error_contract(error.kind());
    let mut headers = serde_json::Map::new();
    if let Some(seconds) = crate::openai::error::retry_after_seconds(error) {
        headers.insert("retry-after".to_owned(), seconds.to_string().into());
    }
    send_error_message(
        connection,
        error_event(
            status,
            error.client_error_type().unwrap_or(default_type),
            error.client_error_code().unwrap_or(default_code),
            error.client_message(),
            error.client_error_param(),
            Some(request_id),
            headers,
        ),
        request_id,
    )
    .await
}

pub(super) async fn send_protocol_error(
    connection: &mut ResponsesWebSocketConnection,
    status: StatusCode,
    body: ProtocolErrorBody,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    let error = body.error;
    send_error(
        connection,
        status,
        error.kind,
        error.code,
        &error.message,
        error.param.as_deref(),
        request_id,
    )
    .await
}

async fn send_error(
    connection: &mut ResponsesWebSocketConnection,
    status: StatusCode,
    error_type: &str,
    code: &str,
    message: &str,
    param: Option<&str>,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    send_error_message(
        connection,
        error_event(
            status,
            error_type,
            code,
            message,
            param,
            Some(request_id),
            serde_json::Map::new(),
        ),
        request_id,
    )
    .await
}

async fn send_error_message(
    connection: &mut ResponsesWebSocketConnection,
    message: String,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    if connection
        .send_text(
            message,
            WriteContext::request(request_id, FramePhase::Error),
        )
        .await
        .is_ok()
    {
        ForwardOutcome::Continue
    } else {
        ForwardOutcome::Disconnect
    }
}

async fn send_metadata(
    connection: &mut ResponsesWebSocketConnection,
    request_id: &Arc<str>,
    message: String,
) -> bool {
    connection
        .send_text(
            message,
            WriteContext::request(request_id, FramePhase::Metadata),
        )
        .await
        .is_ok()
}

async fn forward_interrupt(
    connection: &mut ResponsesWebSocketConnection,
    interrupt: &mut super::interrupt::ResponseInterrupt,
    control: &ResponseControl,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    let reply = tokio::select! {
        _ = connection.wait_for_exit() => return ForwardOutcome::Disconnect,
        reply = interrupt.forward_pending(control) => reply,
    };
    match reply {
        Some(message) => send_interrupt_failure(connection, message, request_id).await,
        None => ForwardOutcome::Continue,
    }
}

async fn send_interrupt_failure(
    connection: &mut ResponsesWebSocketConnection,
    message: String,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    if connection
        .send_text(message, WriteContext::request(request_id, FramePhase::Data))
        .await
        .is_ok()
    {
        ForwardOutcome::Continue
    } else {
        ForwardOutcome::Disconnect
    }
}

async fn send_messages(
    connection: &mut ResponsesWebSocketConnection,
    control: &ResponseControl,
    interrupt: &mut ResponseInterrupt,
    messages: Vec<String>,
    request_id: &Arc<str>,
    first_frame_written: &mut bool,
    terminal_batch: bool,
) -> bool {
    let message_count = messages.len();
    for (index, message) in messages.into_iter().enumerate() {
        let is_terminal = terminal_batch && index + 1 == message_count;
        let phase = match (*first_frame_written, is_terminal) {
            (false, true) => FramePhase::FirstAndTerminal,
            (false, false) => FramePhase::First,
            (true, true) => FramePhase::Terminal,
            (true, false) => FramePhase::Data,
        };
        let created_id = ResponseInterrupt::created_id(&message);
        if connection
            .send_text(message, WriteContext::request(request_id, phase))
            .await
            .is_err()
        {
            return false;
        }
        *first_frame_written = true;
        if let Some(id) = created_id {
            interrupt.observe_created(id, control);
            if forward_interrupt(connection, interrupt, control, request_id).await
                == ForwardOutcome::Disconnect
            {
                return false;
            }
        }
    }
    true
}

fn log_terminal_write_success(
    connection: &ResponsesWebSocketConnection,
    request_id: &Arc<str>,
    provider_terminal_to_write: std::time::Duration,
) {
    tracing::info!(
        target: "request_trace", stage = "downstream.terminal.written",
        websocket_connection_id = connection.id(),
        request_id = %request_id,
        provider_terminal_to_terminal_write_ms = provider_terminal_to_write.as_millis(),
        terminal_frame_written = true,
        "Provider execution terminal was written to the WebSocket transport"
    );
}

fn log_terminal_write_failure(
    connection: &ResponsesWebSocketConnection,
    request_id: &Arc<str>,
    provider_terminal_to_write: std::time::Duration,
) {
    tracing::info!(
        target: "request_trace", stage = "downstream.terminal.write_failed",
        websocket_connection_id = connection.id(),
        request_id = %request_id,
        provider_terminal_to_terminal_write_ms = provider_terminal_to_write.as_millis(),
        provider_succeeded_but_terminal_write_failed = true,
        "Provider execution succeeded before the terminal WebSocket frame write failed"
    );
}

pub(super) async fn send_control(
    connection: &mut ResponsesWebSocketConnection,
    control: &ResponseControl,
    payload: &str,
    request_id: &Arc<str>,
) -> ForwardOutcome {
    // HTTP 桥接没有原连接可中断；普通 error 会使 Codex 丢弃仍可正常完成的响应流
    // 仅在发送前确认无绑定时拒绝中断，不把发送结果不明的失败伪装成明确拒绝
    if control.binding().is_none()
        && let Some(message) = super::interrupt::ResponseInterrupt::unavailable_event(payload)
    {
        return send_interrupt_failure(connection, message, request_id).await;
    }
    let result = tokio::select! {
        _ = connection.wait_for_exit() => return ForwardOutcome::Disconnect,
        result = control.send(payload) => result,
    };
    if result.is_err() {
        if serde_json::from_str::<serde_json::Value>(payload).is_err() {
            let error = super::protocol::ResponseCreateFrameError::InvalidJson.protocol_body();
            return send_protocol_error(connection, StatusCode::BAD_REQUEST, error, request_id)
                .await;
        }
        return send_gateway_error(
            connection,
            &GatewayError::new(
                GatewayErrorKind::InvalidRequest,
                "No upstream WebSocket connection is available for control messages.",
            ),
            request_id,
        )
        .await;
    }
    ForwardOutcome::Continue
}

pub(super) async fn forward_control_event(
    connection: &mut ResponsesWebSocketConnection,
    control: &ResponseControl,
    event: Result<String, gateway_core::engine::response_control::ResponseControlUnavailable>,
) -> ForwardOutcome {
    let Ok(payload) = event else {
        control.clear();
        return ForwardOutcome::ReconnectIfIdle;
    };
    let Some(payload) = super::super::response::control_payload_for_client(payload) else {
        return ForwardOutcome::Continue;
    };
    if connection
        .send_text(payload, WriteContext::connection(FramePhase::Data))
        .await
        .is_err()
    {
        return ForwardOutcome::Disconnect;
    }
    ForwardOutcome::Continue
}
