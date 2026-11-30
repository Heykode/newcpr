//! Control messages share the original socket and its compression policy.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use gateway_core::engine::response_control::{
    ResponseControlTransport, ResponseControlUnavailable,
};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::{
    self, Message,
    protocol::frame::{
        Frame,
        coding::{Data, OpCode},
    },
};

use super::CodexWebSocketExchangeError;

pub(super) const WEBSOCKET_SEND_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5 * 60);

pub(super) enum PumpCommand {
    Upload {
        compression_threshold: Option<usize>,
        text: tungstenite::Utf8Bytes,
        admission_deadline: tokio::time::Instant,
        accepted:
            oneshot::Sender<oneshot::Receiver<Result<UploadOutcome, CodexWebSocketExchangeError>>>,
    },
    Send {
        message: Message,
        ack: oneshot::Sender<Result<(), CodexWebSocketExchangeError>>,
    },
}

pub(super) enum UploadOutcome {
    Flushed,
    InterruptedWithReply,
}

pub(super) type SharedMessages =
    Arc<Mutex<mpsc::Receiver<Result<Message, CodexWebSocketExchangeError>>>>;

pub(super) struct PumpControl {
    pub(super) tx_command: mpsc::Sender<PumpCommand>,
    pub(super) rx_message: SharedMessages,
    pub(super) cancellation: tokio_util::sync::CancellationToken,
    pub(super) closed: Arc<AtomicBool>,
    pub(super) compression_threshold: Option<usize>,
}

pub(super) async fn send_message(
    commands: &mpsc::Sender<PumpCommand>,
    closed: &AtomicBool,
    compression_threshold: Option<usize>,
    message: Message,
) -> Result<(), CodexWebSocketExchangeError> {
    if closed.load(Ordering::Acquire) || commands.is_closed() {
        return Err(CodexWebSocketExchangeError::SendNotStarted);
    }
    let message = match message {
        Message::Text(text)
            if compression_threshold.is_some_and(|threshold| text.len() < threshold) =>
        {
            Message::Frame(Frame::message(text, OpCode::Data(Data::Text), true))
        }
        Message::Binary(bytes)
            if compression_threshold.is_some_and(|threshold| bytes.len() < threshold) =>
        {
            Message::Frame(Frame::message(bytes, OpCode::Data(Data::Binary), true))
        }
        other => other,
    };
    let (ack, rx_ack) = oneshot::channel();
    commands
        .send(PumpCommand::Send { message, ack })
        .await
        .map_err(|_| CodexWebSocketExchangeError::SendNotStarted)?;
    // A missing acknowledgement cannot prove that the socket write never started.
    rx_ack
        .await
        .unwrap_or_else(|_| Err(tungstenite::Error::ConnectionClosed.into()))
}

#[async_trait]
impl ResponseControlTransport for PumpControl {
    async fn send(&self, payload: &str) -> Result<(), ResponseControlUnavailable> {
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(ResponseControlUnavailable),
            result = tokio::time::timeout(
            WEBSOCKET_SEND_TIMEOUT,
            send_message(
                &self.tx_command,
                &self.closed,
                self.compression_threshold,
                Message::Text(payload.to_owned().into()),
            ),
        ) => result.map_err(|_| ResponseControlUnavailable)?.map_err(|_| ResponseControlUnavailable),
        }
    }

    async fn receive(&self) -> Result<String, ResponseControlUnavailable> {
        loop {
            let message = tokio::select! {
                biased;
                () = self.cancellation.cancelled() => return Err(ResponseControlUnavailable),
                message = async { self.rx_message.lock().await.recv().await } => message,
            };
            match message {
                Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    return Err(ResponseControlUnavailable);
                }
                // 空闲控制通道只交付文本，其他数据帧不能代替连接终止信号
                Some(Ok(_)) => {}
            }
        }
    }
}
