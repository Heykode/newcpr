//! 网关协议编解码器。
//!
//! 本 crate 只处理 wire contract，不包含 Provider 认证、路由、重试或传输策略。

/// OpenAI wire contract。
pub mod openai;

/// Anthropic Messages wire contract.
pub mod anthropic;
/// Direct Chat conversion for each supported upstream protocol.
pub mod chat_completions;

/// 原生协议与 Chat 的系统指令定位及局部替换
pub mod prompt_rewrite;

/// Protocol-specific request facts.
pub mod request;

mod capabilities;
pub mod genai;
pub mod peer;
mod string_digests;

/// Shared HTTP transport boundaries.
pub mod http;
