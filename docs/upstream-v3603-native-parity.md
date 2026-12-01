# v3.60.3 原生与公共更新接入记录

## 固定范围

- 官方 `a126c194f5e7f0c9804c466196c24135e63f17b5` → `fa187c503144d9fa5fec4f69d3a43feaafd98a80`，12 个提交、72 个主仓库文件；UI `6ae11ac8b3509307a7efd54e6e4c2fc8fae98b89` → `5f38c8bacd53e4669c0cfa57b961c8d97085ff9f`，两个按钮组件。
- NewCPR 起点为 `f1a71c207735b7d2454ba1a3ea6b80913bf8d696`。本轮未读取或切换生产实例，此起点不代表线上部署版本。
- 范围包括 v3.60.3 及上述目标前的发布后三项修复，不随实施继续追新。

## 行为、调用链和保留差异

| 行为 | 来源 | 实际接入与边界 | 验证组 |
| --- | --- | --- | --- |
| Codex 国家与驻留默认 | `5f7e1723f3e1` | Core OpenAiRequestCountry/OpenAiRequestSettings → 快照 → AttemptContext → Provider 冻结画像/请求 → HTTP/WS。默认 default/null；新增 0112 迁移把旧 follow_location/us 改为空，其他值及 Guardian/路由保留，推进 settings/config revision | C、D |
| 环境头公共分类 | `4ffaeb3051f6` | gateway-protocol/http → OpenAI compat/headers 和 xAI transport/headers → 原生发送。API 保留不透明多值事实；Codex session_id 别名单独处理，Accept-Language 等业务头保留 | C、G |
| Grok 会话及业务头 | 同上 | Responses/Chat API context → xAI generate_stream → request_headers/identity → cold_http_sse_stream → Reqwest。session/group 按下游 Key 隔离；已知换号清追踪。未接插件执行/URL 改写 | G |
| Grok SSE、计费和首字 | 同上 | GrokResponseDecoder 保留原始帧，只提取生命周期/usage/cost；Chat 继续读原始 wire 转换。保留本地价格快照、账单 helper、选号后的计时起点；语义增量才计首字 | G |
| Grok 客户端持有历史 | 同上 | Provider 只存 account_id/session_id；原生续接固定原账号。失效 → ClientReplayRequired → Core 不再拼历史重试 → API previous_response_not_found。共享错误构造补接到本地 Core，既有 HTTP/WS 错误出口复用 | G、E |
| Grok TLS/HTTP2 | 同上 | CLI 默认 1.0.92；冻结 AWS-LC/签名算法与 ALPN，流窗口 2 MiB、连接窗口 5 MiB。默认客户端及本地账号认证代理都接入，保留出口/DNS和缓存隔离；显式保存画像不被改写 | G、C |
| Claude 缺失工具 ID | `8fb07f993c6a` | AGY CloudCodeClient::generate → request_body → tool_ids::repair，只限原生 Json/Stream 且 claude-*，唯一配对；Chat/Gemini/搜索/计数不进入 | A |
| 跨家族签名 | `7d34be5d02ab` | AGY request_body 在现有字段编辑中调用 prepare_contents；已知异家族处理，同家族/未知保留，响应不改签名。保留 main 中 request/mixed_tools，计数 model=None | A |
| 依赖与构建 | `ee691246c795`、`280ded570766`、`03f21c26eb66` | h2 固定 0.4.19；sha2 优化不绑补丁；Dependabot 排除 h2/Rust 镜像自动更新；图标下界 1.84.0。本地依赖图求解，native-certs 保留 0.8.4 | B、C、G、U |
| 帮助与按钮 | `fa187c503144`、UI `5f38c8bacd53` | HelpPopover 24px、触屏点击；Guardian 帮助落在现有 RuntimeSettingsCard；BaseButton/BaseIconButton link 禁用透明，包含 fieldset，保留本地插槽及主题 | U |
| 版本与升级说明 | `2bf0ca146d55`、`ebb3c4b1fa1f` | 3.60.3、差异账和 0112 升级计划；published 为空，不把官方发行状态导入本仓库 | B |

## 排除与归因

- `e406a6bcd8d9`、`5c1e27fc4705` 的改动仅落在插件 RPC runtime、worker/测试及 SDK 文档。逐文件检查没有原生 Codex/账号池调用，排除取消发送/确认期限与插件调用锁改动。
- Grok 混合提交未整块忽略：原生头、环境分类、Key 隔离、TLS、SSE 和续接行为单独接入；MiddlewareHeader 及插件 outbound 请求改写不引入。下游 Client Key 不属于上游 API Key 账号排除范围。
- 不恢复 Excel/BPS、托管 State；不改账号请求并发、WS opening 名额、连接回收和身份出口。保留头像图标、Gemini 紧凑用量、热力图缓存/键盘操作及已有 mixed_tools 修复。
- 工具 ID、跨家族签名和 Grok 变化属于本次官方后续修复，不计作上一轮漏合。Live 测试原先隐式依赖 us 默认，现显式设置 us，继续验证画像固定与凭据/代理实时更新；生产 Live 实现未为旧断言恢复默认驻留。旧提示词迁移的整行保留测试固定在 0107 终点，0112 的合法默认值调整由独立升级回归验证。
- 原生签名格式识别不证明真实上游接受任何跨账号历史；未识别格式保持原样。Grok 续接语义按批准的官方方式变化，客户端需要支持完整历史重发。
- 国家/驻留迁移按现有值判断：即使曾手工选过 follow_location 或 us，也会按官方规则调整；不只影响新安装。

## 验证

所有编译、测试、格式化和浏览器检查均在用户指定的隔离验证主机执行；本地仅编辑、静态对比、Git 与隐私扫描。原始日志和截图在仓库外。

| 组 | 实际执行 | 结果 |
| --- | --- | --- |
| A | Antigravity integration；原生 Claude Json/Stream 工具 ID、签名跨家族、Chat/Gemini/搜索/计数反例及既有 mixed_tools | 133 项通过。新回归在旧实现上 6 项预期失败；signatures/tool_ids 生产 helper 与固定官方逐字一致 |
| B | cargo fmt --all -- --check；全工作区、全 target/features Clippy -D warnings；网关架构/启动测试；cargo build -p codex-proxy-rs --locked | 格式、Clippy、61 项测试和最终构建通过；迁移冻结哈希及升级计划两端树匹配 |
| C | Core、Protocol、OpenAI lib/integration，包含实际回环 HTTP/WS 头部和请求画像 | Core lib 7 / integration 605、Protocol 196、OpenAI lib 118 项通过。OpenAI integration 首轮 1372 项通过、1 项旧 Live 默认夹具失败；显式设置驻留后 Live 全部 7 项复验通过，其他有效结果复用 |
| D | 真实隔离 PostgreSQL runtime_settings；API admin/settings | 34 + 45 项通过。覆盖旧默认迁移、自定义国家/透传/非 us 值、无关字段保留、修订递增、新装与重复执行 |
| E | API OpenAI 错误与 WebSocket forward | 37 + 21 项通过，包含共享重放错误构造到 HTTP 400 正文，以及 WS 错误状态、关联信息和单次交付 |
| G | xAI lib/integration；实际回环 HTTP 多值原始头、TLS ClientHello、原生/Chat 业务头、Key 隔离、换号、SSE/计费/续接 | 4 + 353 项通过。旧实现的三项 native_headers 回归均在成功编译后按预期失败，新实现通过；旧会话夹具保留 transcript 等额外字段，确认新实现只读取路由元数据 |
| U | vue-tsc、前端单测、变更文件 ESLint、Vite 构建；Chromium/WebKit 真实渲染 | 789 单测通过、无失败/跳过；类型、lint、构建通过。两浏览器 × 明暗 × 1280/390/320 共 12 场景通过；实际设置页 1440/390/320 的帮助交互、默认值和溢出检查通过 |

- UI 旧帮助按钮 16px 在 24px 新断言下预期失败。实际交互覆盖 hover/触屏点击/Escape、disabled/fieldset link 透明及其他按钮禁用背景；未出现页面异常。旧的大范围设置脚本受 Vite 依赖优化重载及过时 region 选择器影响，未称其完整通过；本次消费者用独立浏览器脚本验证。
- 验证副本曾残留已退役临时测试文件，清理后网关 61 项复验通过。旧版对照复用编译目录曾使单包编译读取旧依赖缓存；核实当前源码后强制相关依赖重新编译，xAI 全套及最终网关构建通过，未为缓存错误改动生产代码。
- 验证副本的 2190 个前后端文件与本地 SHA-256 一致；独立前端验证副本的 806 个文件也一致。旧迁移未改写。实施阶段完整候选快照隐私检查通过，不增加豁免；提交时另检查真实暂存内容及完整发布历史。

真实数据库、回环协议与浏览器分别验证；未启用需要真实账号的第三方网络测试，未进行生产流量或负载压测。上述为实施阶段验证结果，正式发布与部署不属于此次合并前验证。

### 合并前复查（2026-12-01）

- 待提交源码与已验证的 2190 项前后端文件清单一致；复查时主分支仍为上述本地起点。
- 复核 Grok 原生/Chat 业务头、换号追踪清理、续接失效到 Core/API 的错误边界及原始 SSE 交付；保留的字段和计费适配与本地合同一致。
- 复核 72 项官方文件及插件专属排除边界、Claude 工具 ID/签名实际入口、历史迁移冻结、设置默认值和按钮消费者；后续完整 CI 发现一处本地旧测试夹具遗漏，见下方记录。
- 本次授权包含提交、推送与合并；远端检查需对实际提交执行，不以本记录代替。标签、正式发行和部署分别处理。

### CI 补充发现与修复

完整 CI 在 2784 项已执行测试中发现一处失败（其余 2783 项通过，剩余用例因失败提前停止）：`runtime_snapshot_projects_live_account_concurrency_including_disabled_accounts` 在准备数据时把 `config_revision` 写死为 2，而新迁移已将 `settings_revision` 推进至 3，触发 `runtime_settings_edit_revision_ck`。这是本次合入漏同步的本地测试夹具，不能归为官方生产缺陷或偶发环境失败。

修复只让该夹具在实际迁移后的配置版本上递增，通过 SQL 返回的真实版本与下一次递增检查快照发布。保留继承并发、禁用账号覆盖、最大并发、删除账号和旧快照冻结断言；生产代码、迁移和数据库约束均不调整。指定隔离验证主机上已复现修复前的相同失败；修复后快照 4 项、设置迁移 34 项回归、格式检查及 Store 全目标/全特性 Clippy 均通过。其他已验证实现未改动，完整 CI 对补交后的提交重新执行。

## 官方文件逐项核销

| 官方文件 | 本地落点 | 分类与说明 |
| --- | --- | --- |
| `.github/dependabot.yml` | `.github/dependabot.yml` | 必要接入：h2 0.4.19 固定、sha2 优化不绑补丁号、Rust 镜像自动升级规则和图标依赖；最小兼容锁图。 |
| `backend/Cargo.lock` | `backend/Cargo.lock` | 必要接入：h2 0.4.19 固定、sha2 优化不绑补丁号、Rust 镜像自动升级规则和图标依赖；最小兼容锁图。 |
| `backend/Cargo.toml` | `backend/Cargo.toml` | 必要接入：h2 0.4.19 固定、sha2 优化不绑补丁号、Rust 镜像自动升级规则和图标依赖；最小兼容锁图。 |
| `backend/crates/gateway-api/tests/admin/settings.rs` | `backend/crates/gateway-api/tests/admin/settings.rs` | 必要接入：复用本地完整设置 GET/更新回归；默认值来自 Core 类型，数据库新装/升级另验 |
| `backend/crates/gateway-core/src/settings/openai.rs` | `backend/crates/gateway-core/src/settings/openai.rs` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `backend/crates/gateway-core/tests/routing/snapshot.rs` | `backend/crates/gateway-core/tests/routing/snapshot.rs` | 必要接入：本地冻结设置结构不同；保留快照回归，以实际 HTTP/WS Country::default() 出站断言覆盖新默认 |
| `backend/crates/gateway-plugin/runtime/src/rpc/calls.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/runtime/src/rpc/contract.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/runtime/src/rpc/dispatch.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/runtime/tests/generation/policy/http/capacity.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/runtime/tests/rpc/session.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/runtime/tests/support/worker/mod.rs` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/sdk/README.md` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-plugin/sdk/docs/capabilities.md` | — | 用户排除：仅插件调用，无本地原生调用方；不引入该 runtime/SDK 能力 |
| `backend/crates/gateway-protocol/src/http.rs` | `backend/crates/gateway-protocol/src/http.rs` | 公共优化：抽取下游环境头分类，在原生 OpenAI 与 xAI Provider 使用；不移到全局入口过滤，保留 Codex 会话别名规则。 |
| `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `backend/crates/providers/antigravity/src/transport/client.rs` | `backend/crates/providers/antigravity/src/transport/client.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/src/transport/json.rs` | `backend/crates/providers/antigravity/src/transport/json.rs` | 必要接入：抽出已有保序 RawValue 编辑器；增加仅模块可见的公共接口供签名/工具 helper 使用 |
| `backend/crates/providers/antigravity/src/transport/mod.rs` | `backend/crates/providers/antigravity/src/transport/mod.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/src/transport/request.rs` | `backend/crates/providers/antigravity/src/transport/request/mod.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/src/transport/signatures.rs` | `backend/crates/providers/antigravity/src/transport/signatures.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/src/transport/tool_ids.rs` | `backend/crates/providers/antigravity/src/transport/tool_ids.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/tests/transport/mod.rs` | `backend/crates/providers/antigravity/tests/transport/mod.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/tests/transport/signatures.rs` | `backend/crates/providers/antigravity/tests/transport/signatures.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/antigravity/tests/transport/tool_ids.rs` | `backend/crates/providers/antigravity/tests/transport/tool_ids.rs` | 必要接入：A：Claude 缺失工具 ID 与跨 Claude/Gemini 签名修复；request.rs 映射本地 request/mod.rs，保留 main 中 mixed_tools 修复和模式隔离。 |
| `backend/crates/providers/openai/Cargo.toml` | `backend/crates/providers/openai/Cargo.toml` | 必要接入：h2 0.4.19 固定、sha2 优化不绑补丁号、Rust 镜像自动升级规则和图标依赖；最小兼容锁图。 |
| `backend/crates/providers/openai/src/compat/headers.rs` | `backend/crates/providers/openai/src/compat/headers.rs` | 公共优化：抽取下游环境头分类，在原生 OpenAI 与 xAI Provider 使用；不移到全局入口过滤，保留 Codex 会话别名规则。 |
| `backend/crates/providers/openai/tests/compat/headers.rs` | `backend/crates/providers/openai/tests/transport/headers.rs` | 公共优化：抽取下游环境头分类，在原生 OpenAI 与 xAI Provider 使用；不移到全局入口过滤，保留 Codex 会话别名规则。 |
| `backend/crates/providers/openai/tests/provider/contract/mod.rs` | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 必要接入：本地测试拆分在 reasoning_replay/transport；明确 default/null，其他位置/时区规则不改 |
| `backend/crates/providers/openai/tests/provider/contract/passthrough.rs` | `backend/crates/providers/openai/tests/provider/contract/reasoning_replay.rs; transport.rs` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `backend/crates/providers/openai/tests/transport/profile_contract.rs` | `backend/crates/providers/openai/tests/transport/profile_contract.rs` | 必要接入：无需修改：本地旧 YAML 空配置已断言无驻留/路由；在线设置的新默认另由实际 Provider 和 Store 覆盖 |
| `backend/crates/providers/xai/Cargo.toml` | `backend/crates/providers/xai/Cargo.toml` | 必要接入：TLS 依赖按官方接入；rustls-native-certs 继续用本地 OpenAI 已固定的 0.8.4，避免冲突/降级 |
| `backend/crates/providers/xai/src/lib.rs` | `backend/crates/providers/xai/src/lib.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/profile/state.rs` | `backend/crates/providers/xai/src/config.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/provider/chat/mod.rs` | `backend/crates/providers/xai/src/provider/mod.rs` | 必要接入：本地 Chat 与原生共享 generate_stream → cold_http_sse_stream；同处接入字节头/换号事实，Chat 不保存会话正文 |
| `backend/crates/providers/xai/src/provider/continuation.rs` | `backend/crates/providers/xai/src/provider/continuation.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/provider/failure.rs` | `backend/crates/providers/xai/src/provider/failure.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/provider/mod.rs` | `backend/crates/providers/xai/src/provider/mod.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/provider/stream.rs` | `backend/crates/providers/xai/src/provider/stream.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/headers.rs` | `backend/crates/providers/xai/src/transport/headers.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/inference.rs` | `backend/crates/providers/xai/src/transport/inference.rs` | 必要接入：MiddlewareHeader 改为本地 GrokRequestHeader；仅原生字段合并，无插件请求方法/端点重写接口；私有 HTTP 字节测试替换已退役会话重放测试的精确 owner |
| `backend/crates/providers/xai/src/transport/mod.rs` | `backend/crates/providers/xai/src/transport/mod.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/network.rs` | `backend/crates/providers/xai/src/transport/network.rs` | 必要接入：官方 TLS/窗口用于默认与本地账号代理客户端；保留认证代理、DNS/出口、客户端缓存和 trace 脱敏 |
| `backend/crates/providers/xai/src/transport/request/chat.rs` | `backend/crates/providers/xai/src/transport/request/chat.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/request/identity.rs` | `backend/crates/providers/xai/src/transport/request/identity.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/request/mod.rs` | `backend/crates/providers/xai/src/transport/request/mod.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/src/transport/response.rs` | `backend/crates/providers/xai/src/transport/response.rs` | 必要接入：原生 decoder 替换 canonical 内容状态；映射本地 cached_tokens/cache_write_tokens/reasoning_tokens，保留本地账单 helper 和价格覆盖 |
| `backend/crates/providers/xai/tests/admin/provider.rs` | `backend/crates/providers/xai/tests/config.rs; tests/admin.rs` | 必要接入：本地 admin 测试使用显式合成画像，不把它误改成默认；新增 default_wire_profile_matches_grok_cli_1092 |
| `backend/crates/providers/xai/tests/profile/state.rs` | `backend/crates/providers/xai/tests/config.rs; tests/transport/profile/mod.rs` | 必要接入：保留显式画像和发布资料刷新测试，新增默认 1.0.92 断言 |
| `backend/crates/providers/xai/tests/provider/contract/mod.rs` | `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/tests/provider/contract/outbound.rs` | `backend/crates/providers/xai/tests/provider/contract/native_headers.rs; src/transport/inference.rs::tests` | 必要接入：只拆出原生/Chat 业务头、多值字节、Key 隔离和换号清追踪；插件改写、URL 重定向与中间件调用全部排除 |
| `backend/crates/providers/xai/tests/transport/headers.rs` | `backend/crates/providers/xai/tests/transport/headers.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/tests/transport/mod.rs` | `backend/crates/providers/xai/tests/transport/mod.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/tests/transport/network.rs` | `backend/crates/providers/xai/tests/transport/tls.rs; tests/transport/network.rs` | 必要接入：新增 TLS ClientHello 回环捕获测试独立成模块，保留原网络/代理夹具；不引入插件中间件。 |
| `backend/crates/providers/xai/tests/transport/request/model_identity.rs` | `backend/crates/providers/xai/tests/transport/request/model_identity.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/crates/providers/xai/tests/transport/response.rs` | `backend/crates/providers/xai/tests/transport/response.rs` | 必要接入：G：按本地 Provider 选号/计费/首字计时/原生响应交付适配；不引入插件中间件。原生续接只存路由元数据，失效交客户端重发完整历史。 |
| `backend/migrations/.frozen-sha256` | `backend/migrations/.frozen-sha256` | 必要接入：新增本地迁移编号，保持历史冻结；调整国家/驻留旧值与修订号，后续发布需新增迁移升级计划。 |
| `backend/migrations/0053_openai_request_defaults.sql` | `backend/migrations/0112_openai_request_defaults.sql` | 必要接入：新增本地迁移编号，保持历史冻结；调整国家/驻留旧值与修订号，后续发布需新增迁移升级计划。 |
| `deploy/README.md` | `deploy/README.md` | 必要接入：只同步已接入行为、兼容变化和版本；排除插件文档，不复制官方仓库 published 通道为本仓库发行状态。 |
| `docs/api.md` | `docs/api.md` | 必要接入：只同步已接入行为、兼容变化和版本；排除插件文档，不复制官方仓库 published 通道为本仓库发行状态。 |
| `docs/architecture.md` | `docs/architecture.md` | 必要接入：只同步已接入行为、兼容变化和版本；排除插件文档，不复制官方仓库 published 通道为本仓库发行状态。 |
| `frontend/package.json` | `frontend/package.json` | 必要接入：同步 @lucide/vue 1.84.0 与兼容锁图；官方 UI 子模块升级的两个按钮修复移植本地 Base 组件，本地无 @codex-proxy/ui 依赖。 |
| `frontend/pnpm-lock.yaml` | `frontend/pnpm-lock.yaml` | 必要接入：在验证主机按本地锁图更新，图标实际已锁 1.84.0，本次提高 manifest 下界；求解器合并已存在的 postcss 8.5.34 重复节点 |
| `frontend/src/components/HelpPopover.vue` | `frontend/src/components/HelpPopover.vue` | 必要接入：设置帮助控件 24px、统一说明入口；UI 子模块 link 禁用透明背景修复映射到本地 BaseButton/BaseIconButton，不引入整套官方 UI 包。 |
| `frontend/src/i18n/locales/en/settings.json` | `frontend/src/i18n/locales/en/settings.json` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `frontend/src/i18n/locales/zh-Hans/settings.json` | `frontend/src/i18n/locales/zh-Hans/settings.json` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `frontend/src/i18n/locales/zh-Hant/settings.json` | `frontend/src/i18n/locales/zh-Hant/settings.json` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `frontend/src/views/settings/components/GuardianReviewCard.vue` | `frontend/src/views/settings/components/RuntimeSettingsCard.vue` | 必要接入：设置帮助控件 24px、统一说明入口；UI 子模块 link 禁用透明背景修复映射到本地 BaseButton/BaseIconButton，不引入整套官方 UI 包。 |
| `frontend/src/views/settings/composables/useSettingsForm.ts` | `frontend/src/api/modules/settings.ts（useSettingsForm 调用的默认值工厂）` | 必要接入：OpenAI 请求国家/驻留默认值、前端表单文案及契约测试随新增迁移同步。 |
| `modules/ui` | `frontend/src/components/base/BaseButton.vue; BaseIconButton.vue` | 必要接入：设置帮助控件 24px、统一说明入口；UI 子模块 link 禁用透明背景修复映射到本地 BaseButton/BaseIconButton，不引入整套官方 UI 包。 |
| `release/notes.md` | `release/notes.md` | 必要接入：只同步已接入行为、兼容变化和版本；排除插件文档，不复制官方仓库 published 通道为本仓库发行状态。 |
| `release/version.yaml` | `release/version.yaml` | 必要接入：源码版本 3.60.3；不复制官方已发布渠道，published 继续为空 |

UI 两个文件 `src/components/button/Button.vue`、`src/components/icon-button/IconButton.vue` 分别接到本地 `BaseButton.vue`、`BaseIconButton.vue`；不引入官方 UI 包依赖。
