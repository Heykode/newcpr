//! 原生 Gemini 混用函数和搜索时优先客户端函数；保留未知工具、函数 schema 与调用设置。

use super::{Edit, Fields, edit_fields};
use serde_json::{Error, value::RawValue};
use std::borrow::Cow;

pub(super) struct MixedTools {
    tools: Option<Box<RawValue>>,
    pub(super) only_functions: bool,
}

impl MixedTools {
    pub(super) fn take_tools(&mut self) -> Edit {
        self.tools.take().map_or(Edit::Keep, Edit::Replace)
    }
}

fn functions(key: &str) -> bool {
    matches!(key, "functionDeclarations" | "function_declarations")
}

fn search(key: &str) -> bool {
    matches!(key, "googleSearch" | "google_search")
}

pub(super) fn reconcile(Fields(fields): &Fields<'_>) -> Result<Option<MixedTools>, Error> {
    let mut lists = fields.iter().filter(|(key, _)| key == "tools");
    let Some((_, tools)) = lists.next() else {
        return Ok(None);
    };
    // 重复 tools 的归属不明确，不跨数组拼接函数和搜索。
    if lists.next().is_some() || !tools.get().starts_with('[') {
        return Ok(None);
    }
    let items: Vec<&RawValue> = serde_json::from_str(tools.get())?;
    let mut has_functions = false;
    let mut has_search = false;
    let mut only_functions = true;
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        if !item.get().starts_with('{') {
            // 畸形输入交给上游，不能把用户的参数错误改成有效请求。
            return Ok(None);
        }
        let fields: Fields = serde_json::from_str(item.get())?;
        let mut searches = 0;
        for (key, value) in &fields.0 {
            if functions(key) {
                if let Some(array) = value.get().strip_prefix('[') {
                    has_functions |= !array.trim_start().starts_with(']');
                }
            } else if search(key) {
                if !value.get().starts_with('{') {
                    return Ok(None);
                }
                has_search = true;
                searches += 1;
            } else {
                only_functions = false;
            }
        }
        parsed.push((item, fields, searches));
    }
    if !has_functions || !has_search {
        return Ok(None);
    }
    let mut kept = Vec::with_capacity(parsed.len());
    for (item, fields, searches) in parsed {
        if searches == 0 {
            kept.push(Cow::Borrowed(item));
        } else if searches < fields.0.len() {
            let tool = edit_fields(
                item,
                fields,
                |key, _| {
                    Ok(if search(key) {
                        Edit::Remove
                    } else {
                        Edit::Keep
                    })
                },
                None,
            )?;
            kept.push(Cow::Owned(tool));
        }
    }
    Ok(Some(MixedTools {
        tools: Some(serde_json::value::to_raw_value(&kept)?),
        only_functions,
    }))
}

pub(super) fn edit_config(value: &RawValue) -> Result<Edit, Error> {
    if !value.get().starts_with('{') {
        return Ok(Edit::Keep);
    }
    let flag = |key: &str| {
        matches!(
            key,
            "includeServerSideToolInvocations" | "include_server_side_tool_invocations"
        )
    };
    let fields: Fields = serde_json::from_str(value.get())?;
    let flags = fields.0.iter().filter(|(key, _)| flag(key)).count();
    if flags == 0 {
        return Ok(Edit::Keep);
    }
    if flags == fields.0.len() {
        return Ok(Edit::Remove);
    }
    edit_fields(
        value,
        fields,
        |key, _| Ok(if flag(key) { Edit::Remove } else { Edit::Keep }),
        None,
    )
    .map(Edit::Replace)
}
