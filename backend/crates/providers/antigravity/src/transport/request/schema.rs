//! 只为原生 Gemini 函数 parameters 的明确对象/数组结构补缺失 type。
//! 参考来源及有意保留的差异见 docs/gemini-tool-schema-compatibility.md。

use super::Fields;
use serde_json::{Error, value::RawValue};

pub(super) fn repair(tools: &RawValue) -> Result<Option<Box<RawValue>>, Error> {
    if !tools.get().starts_with('[') {
        return Ok(None);
    }
    let mut pending = Vec::new();
    for tool in serde_json::from_str::<Vec<&RawValue>>(tools.get())? {
        if !tool.get().starts_with('{') {
            continue;
        }
        let fields: Fields = serde_json::from_str(tool.get())?;
        let Some(declarations) =
            unique(&fields, &["functionDeclarations", "function_declarations"])
                .filter(|value| value.get().starts_with('['))
        else {
            continue;
        };
        for declaration in serde_json::from_str::<Vec<&RawValue>>(declarations.get())? {
            if declaration.get().starts_with('{') {
                let fields: Fields = serde_json::from_str(declaration.get())?;
                if let Some(parameters) = unique(&fields, &["parameters"]) {
                    pending.push(parameters);
                }
            }
        }
    }

    let mut insertions = Vec::new();
    while let Some(node) = pending.pop() {
        if !node.get().starts_with('{') {
            continue;
        }
        let fields: Fields = serde_json::from_str(node.get())?;
        let properties = unique(&fields, &["properties"]);
        let items = unique(&fields, &["items"]);
        let has = |name| fields.0.iter().any(|(key, _)| key == name);
        if !has("type") {
            // 同层冲突或重复关键字不猜测；已有 type（包括 null/非法值）保持上游校验。
            let kind = if !has("items")
                && properties.is_some_and(|value| value.get().starts_with('{'))
            {
                Some(",\"type\":\"OBJECT\"")
            } else if !has("properties") && items.is_some_and(|value| value.get().starts_with('{'))
            {
                Some(",\"type\":\"ARRAY\"")
            } else {
                None
            };
            if let Some(kind) = kind {
                // node 借自 tools；只在解析器确定的对象末尾插入字段，不重编码其他值。
                let offset = node.get().as_ptr() as usize - tools.get().as_ptr() as usize
                    + node.get().len()
                    - 1;
                insertions.push((offset, kind));
            }
        }
        if let Some(properties) = properties.filter(|value| value.get().starts_with('{')) {
            let fields: Fields = serde_json::from_str(properties.get())?;
            pending.extend(fields.0.into_iter().map(|(_, value)| value));
        }
        if let Some(items) = items.filter(|value| value.get().starts_with('{')) {
            pending.push(items);
        }
        for keyword in ["anyOf", "oneOf", "allOf"] {
            if let Some(branches) =
                unique(&fields, &[keyword]).filter(|value| value.get().starts_with('['))
            {
                pending.extend(serde_json::from_str::<Vec<&RawValue>>(branches.get())?);
            }
        }
    }
    if insertions.is_empty() {
        return Ok(None);
    }
    // 所有声明共用一次局部拼接；不会按工具数重复复制完整请求或解析历史参数。
    insertions.sort_unstable_by_key(|(offset, _)| *offset);
    let mut output = String::with_capacity(tools.get().len() + insertions.len() * 16);
    let mut cursor = 0;
    for (offset, value) in insertions {
        output.push_str(&tools.get()[cursor..offset]);
        output.push_str(value);
        cursor = offset;
    }
    output.push_str(&tools.get()[cursor..]);
    RawValue::from_string(output).map(Some)
}

fn unique<'a>(Fields(fields): &Fields<'a>, names: &[&str]) -> Option<&'a RawValue> {
    let mut matches = fields
        .iter()
        .filter(|(name, _)| names.contains(&name.as_str()));
    let (_, value) = matches.next()?;
    matches.next().is_none().then_some(*value)
}
