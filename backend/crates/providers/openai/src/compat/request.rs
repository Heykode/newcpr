//! Pure request compatibility after selecting the native Codex account.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

/// Apply catalog-dependent effort compatibility only after selecting the OAuth account.
pub(crate) fn normalize_none_effort(
    body: &mut Map<String, Value>,
    should_replace_none_with_low: impl FnOnce() -> bool,
) {
    // One cached decision per request, read only when an explicit none is encountered.
    let replace_none = std::cell::LazyCell::new(should_replace_none_with_low);
    let normalize_effort = |fields: &mut Map<String, Value>| {
        if let Some(effort) = fields
            .get_mut("reasoning")
            .and_then(|reasoning| reasoning.get_mut("effort"))
            && effort.as_str() == Some("none")
            && *replace_none
        {
            *effort = Value::from("low");
        }
    };
    normalize_effort(body);
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            if let Some(item) = item.as_object_mut()
                && item.get("type").and_then(Value::as_str) == Some("configuration_update")
            {
                normalize_effort(item);
            }
        }
    }
}

/// Normalize only rejected reasoning replay fields on the selected OAuth copy.
pub(crate) fn normalize_reasoning_replay(body: &mut Map<String, Value>) {
    let stateless = body.get("store") != Some(&Value::Bool(true));
    super::search_tools::normalize_search_tool_aliases(body);
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    normalize_replayed_text_ids(input);
    let mut id_counts = std::collections::BTreeMap::<String, usize>::new();
    for item in input.iter() {
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            *id_counts.entry(id.to_owned()).or_default() += 1;
        }
    }
    input.retain_mut(|item| {
        let Some(item) = item.as_object_mut() else {
            return true;
        };
        if item.get("type").and_then(Value::as_str) != Some("reasoning") {
            return true;
        }
        // A stateless rs_ reference without replayable content cannot be resolved upstream.
        if stateless
            && item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("rs_"))
            && item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .is_none_or(|content| content.trim().is_empty())
            && item.get("content").is_none_or(|content| {
                content.is_null() || content.as_array().is_some_and(Vec::is_empty)
            })
        {
            return false;
        }
        item.shift_remove("status");
        // Referenced IDs must remain resolvable; opaque and nonempty summaries stay untouched.
        if item
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| id_counts.get(id) == Some(&1))
        {
            super::compatibility::normalize_plaintext_reasoning(item, stateless);
        }
        // Only encrypted replay makes any remaining plaintext redundant.
        if item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_some_and(|content| !content.trim().is_empty())
            && item
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| !content.is_empty())
        {
            item.shift_remove("content");
        }
        true
    });
}

pub(crate) fn normalize_codex_oauth_options(body: &mut Map<String, Value>) {
    // Codex OAuth 拒绝这些客户端选项，即使采样参数取默认值
    for field in [
        "top_p",
        "frequency_penalty",
        "presence_penalty",
        "chat_template_kwargs",
        "user",
        "metadata",
        "safety_identifier",
    ] {
        body.shift_remove(field);
    }
    // Responses 自带用量；保留官方流式推理摘要等其他选项
    if let Some(options) = body
        .get_mut("stream_options")
        .and_then(Value::as_object_mut)
    {
        options.shift_remove("include_usage");
    }
    // 只省略没有实际效果的配置，不静默取消客户端要求的截断、停止条件或缓存策略
    if body.get("truncation").and_then(Value::as_str) == Some("disabled") {
        body.shift_remove("truncation");
    }
    if body
        .get("stop_sequences")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        body.shift_remove("stop_sequences");
    }
    if body
        .get("prompt_cache_options")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
    {
        body.shift_remove("prompt_cache_options");
    }
}

/// 补齐 Codex 请求缺省字段并适配已确认不兼容的请求形状，不递归清洗业务正文
///
/// 兼容基准是 Codex Core/Desktop 的模型请求，不是公开 OpenAI Responses API
/// 未知字段继续透传，不能因官方请求结构中没有某个字段就将其列入过滤规则
pub(crate) fn normalize_codex_request_body(body: &mut Map<String, Value>) {
    // 官方 Core/Desktop 显式发送 store=false；仅为缺字段的下游请求补齐，保留显式值
    body.entry("store").or_insert(Value::Bool(false));

    // 公开 Responses API 允许 `input` 为字符串（等价于一条 user 文本消息），
    // 而 Codex 后端只接受条目数组，否则返回 400 "Input must be a list"
    // 这里按官方 ResponseItem::Message 的形状展开；其他非数组类型不猜测语义，交给上游判定
    if let Some(input @ Value::String(_)) = body.get_mut("input") {
        // json! 会重新序列化插值，直接把原字符串移入新消息
        let mut message = json!({
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text"}],
        });
        message["content"][0]["text"] = input.take();
        *input = Value::Array(vec![message]);
    }

    // Codex 上游拒绝显式 message 的 system role；沿用官方客户端的 developer
    // role 承载指令，只转换已确认的消息形状，保留内容与其他字段
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            let Some(item) = item.as_object_mut() else {
                continue;
            };
            if item.get("type").and_then(Value::as_str) == Some("message")
                && item.get("role").and_then(Value::as_str) == Some("system")
            {
                item.insert("role".to_owned(), Value::String("developer".to_owned()));
            }
        }
    }
}

pub(crate) fn normalize_responses_options(body: &mut Map<String, Value>) {
    for field in [
        "max_output_tokens",
        "max_completion_tokens",
        "max_tokens",
        "temperature",
        "prompt_cache_retention",
    ] {
        body.shift_remove(field);
    }
}

fn normalize_replayed_text_ids(input: &mut [Value]) {
    let mut messages = Vec::new();
    let mut referenced_ids = HashSet::new();
    for item in input {
        let Some(item) = item.as_object_mut() else {
            continue;
        };
        let kind = item.get("type").and_then(Value::as_str);
        match kind {
            Some("reasoning") => {}
            Some("message") => {
                if generic_item_id(item).is_some() && has_inline_text_content(item) {
                    messages.push(item);
                }
            }
            _ => {
                if is_item_reference(item)
                    && let Some(id) = generic_item_id(item)
                {
                    referenced_ids.insert(id);
                }
            }
        }
    }
    // Codex 要求消息 ID 以 msg 开头；引用可以出现在消息前后，收齐后才能省略可选 ID
    for message in messages {
        if generic_item_id(message).is_some_and(|id| !referenced_ids.contains(id)) {
            message.shift_remove("id");
        }
    }
}

fn is_item_reference(item: &Map<String, Value>) -> bool {
    item.get("type")
        .is_some_and(|kind| kind == "item_reference")
        || (item.get("type").is_none_or(Value::is_null)
            && !item.contains_key("role")
            && !item.contains_key("content"))
}

/// 只为借用的输入保存出站改动，回退时按原顺序恢复，避免复制整段历史
#[derive(Default)]
pub(crate) struct OutboundInputEdits {
    removed: Vec<(usize, Value)>,
    rewritten: Vec<(usize, Value)>,
}

impl OutboundInputEdits {
    pub(crate) fn restore(self, input: &mut Vec<Value>) {
        for (index, item) in self.rewritten {
            input[index] = item;
        }
        if !self.removed.is_empty() {
            let mut kept = std::mem::take(input).into_iter();
            input.reserve(kept.len() + self.removed.len());
            for (index, item) in self.removed {
                input.extend(kept.by_ref().take(index - input.len()));
                input.push(item);
            }
            input.extend(kept);
        }
    }
}

fn has_encrypted_content(item: &Map<String, Value>) -> bool {
    item.get("encrypted_content")
        .and_then(Value::as_str)
        .is_some_and(|content| !content.trim().is_empty())
}

// 只在明确换号的出站请求中过滤旧推理，保留被引用项和其他类型的密文
fn remove_switched_reasoning(input: &mut Vec<Value>, mut edits: Option<&mut OutboundInputEdits>) {
    let references: HashSet<_> = input
        .iter()
        .filter_map(Value::as_object)
        .filter(|item| is_item_reference(item))
        .filter_map(|item| item.get("id")?.as_str().map(str::to_owned))
        .collect();
    let mut index = 0;
    input.retain_mut(|item| {
        let remove = item.as_object().is_some_and(|fields| {
            fields.get("type").is_some_and(|kind| kind == "reasoning")
                && has_encrypted_content(fields)
                && !fields
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| references.contains(id))
        });
        if remove && let Some(edits) = &mut edits {
            edits.removed.push((index, item.take()));
        }
        index += 1;
        !remove
    });
}

/// WS 在历史匹配之后调用，HTTP 回退从完整输入重新投影
pub(crate) fn normalize_codex_outbound_input(
    body: &mut Map<String, Value>,
    account_switched: bool,
    mut edits: Option<&mut OutboundInputEdits>,
) {
    const FIELD: &str = "prompt_cache_breakpoint";
    const PARTS: [&str; 2] = ["content", "output"];
    let Some(Value::Array(input)) = body.get_mut("input") else {
        return;
    };
    if account_switched {
        remove_switched_reasoning(input, edits.as_deref_mut());
    }
    // Copilot 等客户端的缓存断点会触发 Codex invalid_parameter
    // 只清理输入项和内容块的直属字段，待上游支持断点后移除此兼容
    for (index, item) in input.iter_mut().enumerate() {
        let Some(item) = item.as_object_mut() else {
            continue;
        };
        // 借用输入时仅为发生改写的项保留原值，独立副本可以直接修改
        if let Some(edits) = &mut edits {
            let mut parts = PARTS
                .into_iter()
                .filter_map(|key| item.get(key)?.as_array())
                .flatten();
            if !item.contains_key(FIELD) && !parts.any(|part| part.get(FIELD).is_some()) {
                continue;
            }
            edits.rewritten.push((index, Value::Object(item.clone())));
        }
        item.shift_remove(FIELD);
        for key in PARTS {
            if let Some(Value::Array(parts)) = item.get_mut(key) {
                for part in parts.iter_mut().filter_map(Value::as_object_mut) {
                    part.shift_remove(FIELD);
                }
            }
        }
    }
}

fn generic_item_id(item: &Map<String, Value>) -> Option<&str> {
    item.get("id")
        .and_then(Value::as_str)
        .filter(|id| id.starts_with("item_"))
}

fn has_inline_text_content(item: &Map<String, Value>) -> bool {
    matches!(
        item.get("role").and_then(Value::as_str),
        Some("user" | "assistant" | "developer" | "system")
    ) && !item.contains_key("encrypted_content")
        && match item.get("content") {
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(parts)) => {
                !parts.is_empty()
                    && parts.iter().all(|part| {
                        matches!(
                            part.get("type").and_then(Value::as_str),
                            Some("input_text" | "output_text")
                        ) && part.get("text").is_some_and(Value::is_string)
                    })
            }
            _ => false,
        }
}
