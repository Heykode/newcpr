//! SIWC 的 Responses HTTP 与 WebSocket 共用无持久化的请求格式

use gateway_core::error::ProviderError;
use serde_json::{Map, Value, json};

/// 账号隔离会清除无归属的 conversation，须在此之前拒绝无法解析的引用
pub(crate) fn validate(body: &Map<String, Value>) -> Result<(), ProviderError> {
    if ["conversation", "prompt"]
        .iter()
        .any(|key| body.get(*key).is_some_and(|v| !v.is_null()))
    {
        return Err(ProviderError::invalid_request(
            "Sign in with ChatGPT does not support conversation or prompt references.",
        ));
    }
    if body.get("background") == Some(&Value::Bool(true)) {
        return Err(ProviderError::invalid_request(
            "Sign in with ChatGPT does not support background responses.",
        ));
    }
    Ok(())
}

pub(crate) fn prepare(body: &mut Map<String, Value>, previous: Option<&Value>) -> Option<Value> {
    let effort =
        gateway_protocol::openai::codex::reasoning_effort_override(body, previous).cloned();
    if let Some(value) = &effort {
        let reasoning = body.entry("reasoning").or_insert(Value::Null);
        if reasoning.is_null() || reasoning.is_object() {
            reasoning["effort"] = value.clone();
        }
    }
    crate::transport::request::strip_siwc_identity(body);
    if let Some(input) = body.get_mut("input") {
        if input.is_string() {
            *input = json!([{"role":"user","content":input.take()}]);
        }
        if let Some(items) = input.as_array_mut() {
            items.retain(|item| {
                item.get("type").and_then(Value::as_str) != Some("configuration_update")
            });
            for item in items {
                if let Some(message) = item.as_object_mut()
                    && message.get("type").and_then(Value::as_str) == Some("message")
                    && message.get("role").and_then(Value::as_str) == Some("system")
                {
                    message.insert("role".to_owned(), Value::String("developer".to_owned()));
                    message.shift_remove("type");
                }
            }
        }
    }
    crate::compat::normalize_responses_options(body, true);
    // 只收敛已知不支持的生成参数，工具等语义由上游明确接受或拒绝
    for key in [
        "background",
        "conversation",
        "prompt",
        "client_metadata",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "safety_identifier",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
    ] {
        body.shift_remove(key);
    }
    if body.get("previous_response_id").is_some_and(Value::is_null) {
        body.shift_remove("previous_response_id");
    }
    body.insert("store".to_owned(), Value::Bool(false));
    effort
}

/// SIWC 达到输出上限后可以在原连接显式续接，其他不完整终态不能据此恢复
pub(super) fn output_limit_id(value: &Value) -> Option<&str> {
    if value.get("type")?.as_str()? != "response.incomplete"
        || value
            .pointer("/response/incomplete_details/reason")?
            .as_str()?
            != "max_output_tokens"
    {
        return None;
    }
    value
        .pointer("/response/id")?
        .as_str()
        .filter(|id| !id.is_empty())
}
