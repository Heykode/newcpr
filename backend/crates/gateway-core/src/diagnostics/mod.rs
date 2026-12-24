//! 有界、请求局部的诊断证据；不参与路由、重试或客户端协议决策。

mod capture;
mod failure;
pub use failure::{ExecutionDiagnostics, OperationalDiagnostics, OperationalFailure};
pub mod request_capture;
mod selection;
mod stream;
mod trace;

pub use capture::{
    JsonFingerprint, body_fingerprint, diagnostic_headers, diagnostic_json, json_fingerprint,
    response_id_hash,
};
pub use stream::StreamCapture;
pub use trace::{MAX_TRACE_SNAPSHOT_BYTES, TraceContext};
