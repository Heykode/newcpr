//! 合成系统提示并改写 Cloud Code 身份字段，其他字段保留原始 JSON 字节

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{
    GenerateMode,
    json::{Edit, Fields, edit_fields, edit_object},
    unsent,
};
use gateway_core::error::{ProviderError, ProviderErrorKind};

mod mixed_tools;
mod schema;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyMode {
    Generate,
    NativeGemini,
    Count,
}

// AGY 使用 FNV-1a 64 位有符号十进制串，Chat 从隔离后的会话键派生
pub(crate) fn upstream_session_id(session: &str) -> String {
    let hash = session.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    (hash as i64).to_string()
}

pub(super) struct PreparedRequest {
    pub(super) request_id: Option<String>,
    pub(super) body: Box<RawValue>,
}

// 桌面端和 CLI 的 Gateway 请求保留轨迹标签，个人 OAuth 还用它们派生请求和会话标识
fn agent_ids_from_labels(fields: &Fields<'_>) -> Option<(String, String)> {
    #[derive(Deserialize)]
    struct Labels<'a> {
        trajectory_source: &'a str,
        cascade_id: &'a str,
        trajectory_id: &'a str,
        last_step_index: &'a str,
    }
    let mut labels = fields.0.iter().filter(|(name, _)| name == "labels");
    let (_, raw) = labels.next()?;
    if labels.next().is_some() {
        return None;
    }
    let labels: Labels<'_> = serde_json::from_str(raw.get()).ok()?;
    let cascade = labels.cascade_id;
    let trajectory = labels.trajectory_id;
    if !matches!(
        labels.trajectory_source,
        "CORTEX_TRAJECTORY_SOURCE_CLI" | "CORTEX_TRAJECTORY_SOURCE_CASCADE_CLIENT"
    ) || [cascade, trajectory]
        .iter()
        .any(|id| id.len() != 36 || uuid::Uuid::try_parse(id).is_err())
    {
        return None;
    }
    // 客户端重试时可以复用 labels.request_id，Cloud Code 封套仍按最新轨迹步骤编号
    let step = labels.last_step_index.parse::<u32>().ok()?.checked_add(1)?;
    let timestamp = chrono::Utc::now().timestamp_millis();
    Some((
        format!("agent/{cascade}/{timestamp}/{trajectory}/{step}"),
        upstream_session_id(cascade),
    ))
}

pub(super) fn request_body(
    body: &[u8],
    instruction: Option<&RawValue>,
    generation: Option<(GenerateMode, &str)>,
) -> Result<PreparedRequest, ProviderError> {
    let rewrite = || -> Result<_, serde_json::Error> {
        let raw: &RawValue = serde_json::from_slice(body)?;
        let fields: Fields = serde_json::from_str(raw.get())?;
        let native = matches!(
            generation,
            Some((GenerateMode::Json | GenerateMode::Stream, _))
        );
        let (request_id, session) = if native {
            agent_ids_from_labels(&fields).unzip()
        } else {
            (None, None)
        };
        let model = generation.map(|(_, model)| model);
        let mode = match model {
            Some(name) if native && name.starts_with("gemini-") => BodyMode::NativeGemini,
            Some(_) => BodyMode::Generate,
            None => BodyMode::Count,
        };
        let session = session
            .filter(|_| {
                !fields
                    .0
                    .iter()
                    .any(|(name, _)| matches!(name.as_str(), "sessionId" | "session_id"))
            })
            .map(|id| serde_json::value::to_raw_value(&id))
            .transpose()?;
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
        let body = edit_fields(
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
                    // Gateway 添加的产品归属标识不属于个人 OAuth 身份，会话和业务标签保留
                    return edit_object(
                        value,
                        |label, _| {
                            Ok(
                                if matches!(
                                    label,
                                    "client"
                                        | "goog-originating-logical-product-id"
                                        | "goog-originating-service-id"
                                        | "inbound_edges"
                                        | "fork_source_cascade_id"
                                        | "fork_boundary_step_index"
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
                .map(|value| ("systemInstruction", value))
                .into_iter()
                .chain(session.as_deref().map(|value| ("sessionId", value))),
        )?;
        Ok(PreparedRequest { request_id, body })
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

/// AICode 将业务请求直接作为正文，体验与额度开关由当前选型和账号设置决定
pub(super) fn aicode_body(
    body: &RawValue,
    experience: &str,
    user_tier: &str,
    credits: bool,
) -> Result<Box<RawValue>, ProviderError> {
    let rewrite = || -> Result<_, serde_json::Error> {
        let fields: Fields<'_> = serde_json::from_str(body.get())?;
        let empty: &RawValue = serde_json::from_str("{}")?;
        let existing = fields
            .0
            .iter()
            .rev()
            .find(|(name, _)| name == "aicode")
            .map(|(_, value)| *value)
            .filter(|value| value.get() != "null")
            .unwrap_or(empty);
        let experience = serde_json::value::to_raw_value(experience)?;
        let credits = credits
            .then(|| serde_json::value::to_raw_value(&[super::account::GOOGLE_ONE_AI]))
            .transpose()?;
        let aicode = edit_fields(
            existing,
            serde_json::from_str(existing.get())?,
            |name, _| {
                Ok(if matches!(name, "experience" | "enabledCredits") {
                    Edit::Remove
                } else {
                    Edit::Keep
                })
            },
            std::iter::once(("experience", experience.as_ref()))
                .chain(credits.as_deref().map(|value| ("enabledCredits", value))),
        )?;
        let entitlement =
            serde_json::value::to_raw_value(&serde_json::json!({"userTier": user_tier}))?;
        edit_fields(
            body,
            fields,
            |name, _| {
                Ok(if matches!(name, "model" | "aicode" | "entitlement") {
                    Edit::Remove
                } else {
                    Edit::Keep
                })
            },
            [
                ("aicode", aicode.as_ref()),
                ("entitlement", entitlement.as_ref()),
            ],
        )
    };
    rewrite().map_err(|error| unsent(ProviderErrorKind::InvalidRequest).with_source(error))
}
