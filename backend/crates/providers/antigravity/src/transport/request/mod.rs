//! 合成系统提示并改写 Cloud Code 身份字段，其他字段保留原始 JSON 字节

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{
    json::{Edit, Fields, edit_fields, edit_object},
    unsent,
};
use gateway_core::error::{ProviderError, ProviderErrorKind};

mod mixed_tools;
mod schema;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyMode {
    Generate,
    NativeGemini,
    Count,
}

pub(super) fn request_body(
    body: &[u8],
    instruction: Option<&RawValue>,
    mode: BodyMode,
    model: Option<&str>,
) -> Result<Box<RawValue>, ProviderError> {
    let rewrite = || {
        let raw: &RawValue = serde_json::from_slice(body)?;
        let fields: Fields = serde_json::from_str(raw.get())?;
        let mut mixed = match mode {
            BodyMode::NativeGemini => mixed_tools::reconcile(&fields)?,
            _ => None,
        };
        let mut tools = mixed.as_mut().and_then(mixed_tools::MixedTools::take_tools);
        if mode == BodyMode::NativeGemini {
            let mut lists = fields.0.iter().filter(|(name, _)| name == "tools");
            if let Some((_, original)) = lists.next()
                && lists.next().is_none()
                && let Some(repaired) = schema::repair(tools.as_deref().unwrap_or(original))?
            {
                tools = Some(repaired);
            }
        }
        let instruction = instruction
            .map(|prompt| prepend_system_prompt(&fields, prompt))
            .transpose()?;
        edit_fields(
            raw,
            fields,
            |name, value| {
                if name == "contents" {
                    return super::signatures::prepare_contents(value, model);
                }
                if name == "tools"
                    && let Some(tools) = tools.take()
                {
                    return Ok(Edit::Replace(tools));
                }
                if let Some(mixed) = &mixed
                    && mixed.only_functions
                    && matches!(name, "toolConfig" | "tool_config")
                {
                    return mixed_tools::edit_config(value);
                }
                if matches!(name, "hasFingerprintSet" | "has_fingerprint_set")
                    || (instruction.is_some()
                        && matches!(name, "systemInstruction" | "system_instruction"))
                    || (mode == BodyMode::Count
                        && matches!(
                            name,
                            "model"
                                | "safetySettings"
                                | "safety_settings"
                                | "toolConfig"
                                | "tool_config"
                                | "labels"
                                | "sessionId"
                                | "session_id"
                        ))
                {
                    return Ok(Edit::Remove);
                }
                if name == "labels" && value.get().starts_with('{') {
                    // CLI Gateway 添加的产品归属标识不属于个人 OAuth 身份；会话和业务标签保留
                    return edit_object(
                        value,
                        |label, _| {
                            Ok(
                                if matches!(
                                    label,
                                    "client"
                                        | "goog-originating-logical-product-id"
                                        | "goog-originating-service-id"
                                ) {
                                    Edit::Remove
                                } else {
                                    Edit::Keep
                                },
                            )
                        },
                        None,
                    )
                    .map(Edit::Replace);
                }
                Ok(Edit::Keep)
            },
            instruction
                .as_deref()
                .map(|value| ("systemInstruction", value)),
        )
    };
    rewrite().map_err(|error| unsent(ProviderErrorKind::InvalidRequest).with_source(error))
}

fn prepend_system_prompt(
    Fields(fields): &Fields<'_>,
    prompt: &RawValue,
) -> Result<Box<RawValue>, serde_json::Error> {
    let client = ["systemInstruction", "system_instruction"]
        .into_iter()
        .find_map(|key| {
            fields
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| *value)
        });
    let Some(client) = client.filter(|value| value.get() != "null") else {
        return Ok(prompt.to_owned());
    };
    #[derive(Deserialize)]
    struct Content<'a> {
        #[serde(default, borrow)]
        parts: Vec<&'a RawValue>,
    }
    let mut parts = serde_json::from_str::<Content<'_>>(prompt.get())?.parts;
    // 客户端系统指令还包含规则、工具说明和工作区上下文，不能按身份提示整体替换
    parts.extend(serde_json::from_str::<Content<'_>>(client.get())?.parts);
    let parts = serde_json::value::to_raw_value(&parts)?;
    edit_object(
        client,
        |name, _| {
            Ok(if name == "parts" {
                Edit::Remove
            } else {
                Edit::Keep
            })
        },
        Some(("parts", &parts)),
    )
}
