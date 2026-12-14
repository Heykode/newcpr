//! Chat 工具使用 Grok 的函数格式；原生 Responses 只做协议观测。
use super::*;
use gateway_protocol::chat_completions::{CHAT_PROTOCOL, ChatIdentity};
mod response;
mod tools;
pub(super) fn translator(
    generate: &GenerateRequest,
    model: &UpstreamModelId,
    context: &AttemptContext,
) -> impl gateway_core::engine::provider::NativeResponseTranslator {
    let original = generate.protocol_payload().body();
    let identity = ChatIdentity::from_request(
        context.request_id().as_str(),
        context.request_started_at(),
        original
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(model.as_str()),
    );
    response::Translator::new(identity, original)
}
