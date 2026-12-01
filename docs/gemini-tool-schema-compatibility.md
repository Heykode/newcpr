# Gemini 工具参数缺失类型兼容

## 问题与固定来源

原生 Gemini `parameters` 的 Schema 节点可能同时携带联合分支和 `properties`，
但没有 `type`。Google 会拒绝该节点并返回 `properties: only allowed for OBJECT type`。
既有混合工具处理只协调函数与搜索，未处理此类 Schema。

| 来源 | 固定提交与落点 | 本次采用的行为 |
| --- | --- | --- |
| 官方 CPR | `zyycn/codex-proxy-rs`，`1b92c552b97efe7b061c540cb2d0a3f993aed668`；Antigravity 原生生成准备和 transport request | 此基线未补齐原生工具 Schema 的缺失类型。本修复是本地兼容增强，不标为官方已有能力 |
| CPA | `router-for-me/CLIProxyAPI`，`dbe641f286a489ecb39e3c041c554371e6add864`；`internal/util/gemini_schema.go` 的 `sanitizeObjectProperties`、`sanitizeArrayItems` | 参考对象与数组的结构识别；不照搬覆盖已有类型、删除字段、填充占位参数等策略 |
| CPA | 同一提交；`internal/runtime/executor/antigravity_executor_request.go` 的 `sanitizeAntigravityRequestSchemas`、`sanitizeAntigravityToolSchemaDocumentForModel` | 只处理承载 Schema 的位置；在工具子树内局部编辑，保护历史 `functionCall.args`，避免按工具数反复复制整条请求 |
| Codex Plus Plus | `BigPizzaV3/CodexPlusPlus`，`cb742a6b8b4ff6cb13545fa8f07948ce73ebbd20`；`crates/codex-plus-core/src/gateway/subscriptions/code_assist.rs` | 参考仅在缺少 `type` 时按 `properties` / `items` 推导；不照搬联合类型展平及其他清理 |

## 实际接入与保留边界

`GenAI generateContent / streamGenerateContent → Antigravity execution →
CloudCodeClient::generate → request_body(BodyMode::NativeGemini)`。
New API 转换后的原生 Gemini 请求经过同一入口。已选型号必须为 `gemini-*`。
现有混合工具处理先生成最终工具副本，再对该副本执行缺失类型补齐。

- 只处理 `tools[].functionDeclarations[].parameters`，兼容 `function_declarations`。
- 没有任何 `type` 字段，且同层只有对象形式的 `properties` 时，补 `"type":"OBJECT"`；
  同层只有对象形式的 `items` 时，补 `"type":"ARRAY"`。
- 只遍历属性 Schema、对象形式的 `items` 和 `anyOf` / `oneOf` / `allOf` 分支。
  联合分支、`nullable`、`required`、已有类型（含非法值）均保留；不展平、不补默认参数。
- 同层同时出现 `properties` 与 `items`，或结构关键字重复时，不猜测该节点类型。
  重复 `tools`、声明数组别名冲突、重复 `parameters` 不选择其中一份改写；
  非法容器保持原样交给上游。其他独立、无歧义的 Schema 节点仍按上述规则处理。
- `parametersJsonSchema`、`parameters_json_schema`、返回值 Schema、结构化输出 Schema、
  默认值、示例、描述、系统提示词、历史工具实参和结果不属于此修复范围。
- 插入位置来自 `RawValue` 解析结果，所有工具共用一次字节拼接。未改的数字格式、
  大整数、重复业务字段和空白保留；无补齐项时复用原值。使用显式待处理列表，
  不为 Schema 深度增加递归调用栈。
- 直接 Chat、独立搜索、计数、其他型号与 OpenAI Codex Provider 不进入补齐流程。
  既有平台提示词合成、混合工具处理、错误分类、排队重试和账号选择保持各自合同。
- 解析错误继续走既有 `unsent(InvalidRequest)` 边界；不增加重试、设置开关或错误掩盖。

## 回归与验证边界

镜像测试位于 `providers/antigravity/tests/transport/request/schema.rs`，通过
`CloudCodeClient` 的实际 HTTP 出站封套检查，而非只调用孤立 Schema helper：

| 测试 | 验证内容 |
| --- | --- |
| `native_gemini_schema_infers_nested_types_and_preserves_nullable_unions` | 流式/非流式、两种声明拼写、多函数、嵌套对象/数组、联合分支以及与混合搜索修复串联 |
| `native_gemini_schema_edits_only_missing_types_without_reserializing_other_values` | 原始工具字节、大整数、重复业务字段、默认值/示例、历史、JSON Schema 载体和幂等 |
| `native_gemini_schema_keeps_explicit_types_and_ambiguous_or_invalid_shapes` | 已有类型、冲突/重复/非法结构原样保留 |
| `native_gemini_schema_does_not_change_chat_search_count_or_other_models` | 直接 Chat、独立搜索、计数与其他型号隔离 |

真实上游验证与自动化回归分别记录；模拟出站通过不代表 Google 的所有 Schema 组合均受支持。
本修复仅覆盖缺失类型引起的 400，不承诺消除额度、身份或服务容量引起的其他错误。

### 2026-12-01 验证记录

全部编译、格式检查和请求测试在用户指定的验证服务器执行。

- 修改前基线 `f1a71c207735b7d2454ba1a3ea6b80913bf8d696`：新增的两个补类型回归失败，
  保留边界与入口隔离两个回归通过；修复后 Antigravity 128 项通过。
- 14 项架构回归、`cargo fmt --all -- --check`、Antigravity 全目标 Clippy
  `-D warnings` 及七个改动文件的隐私检查通过。
- 真实上游共六次请求：未补齐的对照返回 400；修复后的非流式、嵌套、可空、
  混合工具、完整长请求五项均返回 200、正常完成并产生工具调用。可空用例实际返回 null。
- 完整长请求约 61 万输入 Token；与原有混合工具处理的结果相比，仅多补一个类型，
  系统指令和历史保持原内容。本次回放先经正式 Rust `CloudCodeClient` 出站处理，
  抽取工具副本后经既有服务请求 Google；平台提示词继续由既有服务按配置合成。
  这是正式转换代码和真实上游的组合验证，不是新版本整站部署验收。
- 首轮 OpenAI 回归曾报告 IPv6 解析与 Live residency 断言失败。修正测试容器的
  localhost IPv6 解析并重新编译当前源码后，OpenAI 1373 项全部通过，
  Antigravity 128 项复测也全部通过；未修改 OpenAI 生产代码或测试。
- Live 失败的旧测试产物所链接的 `gateway-core` 默认 residency 实测为 `None`，
  合入 v3.60.3 前的修复分支源码重新编译的依赖为 `Some("us")`。同一测试容器中，旧产物失败、新产物通过；
  验证副本的全部 Rust 文件与已提交源码哈希一致。先前的基线测试复用了不一致的
  依赖产物，因此不能将其失败归因于当前业务实现或本次 Gemini 修复。
  现存证据未确定旧依赖何时进入共享构建目录。
- 官方提交 `83bf9fafb30ef16228d84263f6a63e49f571b0cd` 已在 Live 测试上下文中
  显式设置 residency 为 `us`；本次已补齐该夹具，并显式将账号路由覆盖设为 `None`，
  不再依赖这两个字段的默认值。保留原有通话建立、sideband 重连、挂断的请求头断言，
  不修改 OpenAI 生产代码、系统默认设置或 Gemini 链路。
- 夹具同步后，在指定验证服务器的新源码副本中核对文件哈希，强制当前工作区源码
  重新参与编译；`cargo fmt --all -- --check` 和全部 7 项 `provider::live::`
  回归通过，包括此前失败的冻结画像与动态凭据/代理测试。此结果是模拟传输回归，
  不等于真实语音服务验收。

### 与 v3.60.3 的合并边界

发布前同步 main `26d9c7eef02d35ddc2777c25b202e0ca845c3b27`。该版本已将
OpenAI 默认 residency 改为 `None`，并在 Live 夹具中显式设置 `us`；保留新版默认值，
本分支另将夹具的账号路由覆盖显式固定为 `None`，不修改生产设置。

Antigravity 请求编辑复用 main 提取的 `transport/json.rs`，保留其 `contents` 签名处理、
Claude 工具 ID 补齐及本次工具类型补齐。新增
`native_signature_cleanup_and_gemini_tool_schema_repairs_coexist`，通过实际 HTTP 出站
验证流式和非流式请求中跨家族思考清理、首个工具调用占位签名、混合搜索移除、
缺失类型补齐和历史工具实参保留能够共存。

临时真实请求探针不属于交付源码；生产部署验收须单独执行。
