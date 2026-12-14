# 官方 3.64.1-rc.3 之后的增量与 NewCPR 原生实现

## 基线

- 官方主仓固定树 `81740f38b844350005180895eea0123d17205a43` 至 `71a97e06a6f5fb262ab3a1875ebb982ba472af12`，六次提交、35 条路径变更（含一次重命名）。UI 子模块两端均为 `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb`。无插件、数据库迁移或子模块增量。
- `Heykode/newcpr` 分支 `codex/upstream-v3641-rc1`，本轮起点 `1e8835d932b5e8d0ebfcae9892c90e5dc5ad8fbb`。本记录只描述源码适配，未查询生产或推断已部署版本。
- `f71c3fc7` 是官方发行通道更新，排除该索引，保留 NewCPR 独立渠道。客户端画像基线另行接入。保留原生账号、权限、下游 Client Key、排班每日周额度、Redis 租约、出口、费用和审计。不恢复插件管理、加载和执行、上游密钥账号、主动互联、托管 State 或 Excel 路由。

## 差异与调用链

### A：关停交接

`611f262e` 在连接等待后、写队列关闭前交接剩余请求。`bootstrap.rs` 把同一 Core 的 `shutdown_executions()` 交给 `HostBundle::serve`。本仓 `engine/execution.rs` 尚未按官方拆分；原生执行通过鉴权后、路由前登记，和准入排队、执行共享取消信号。启动失败自动释放登记，成功后由 `DefaultExecutionSession` 连同异步收尾持有，等待已有终态写入、结算和并发释放，不另起第二套计费或租约任务。

`execution_drain.rs` 在同一把锁下关闭入口并取出在途集合，锁外取消，等待最后一个登记释放。晚到的执行沿用 `Cancelled` 错误映射。HTTP/WS 等待预算不变；其后交接最多占 `min(2 秒, 后台预算的一半)`，超时记录警告，Worker 用剩余时间收尾，最后关托管出口。写入已交接不等于已持久化，强杀、超时或数据库持续失败仍可能丢失未写入的数据。

### B：预测来源

`7896ffbd` 把 `prediction_source_thread_id` 纳入 `transport/correlation.rs` 的线程映射。`qx_application.rs` 用于 Responses HTTP 与 WS 的正文、元数据及请求头；`request/raw_json.rs` 的已知字段替换和端点头部处理也使用同一映射。来源等于父线程或派生线程时结果一致，换下游 Key 隔离，同 Key 换号稳定。无 Key 的后台请求仍按安装身份处理。保留 `prediction_source_turn_id` 和客户端轮次，原始选号与续接锚点不变。

复查补接：`81740f38` 已有 `guardian_classifier_source_thread_id` 和 `guardian_cache_key`，不是本轮官方新增。补入同一线程域，并在映射原始元数据前检查入口角色。审核请求的 `guardian:<uuid>` 对照父线程，分类请求的 `guardian-v2:<uuid>` 对照编码轮次元数据中的分类来源。匹配才保留前缀；普通键、错误前缀、非法 UUID 和不匹配的来源仍整体映射。复用本仓原值表，重复投影和换 Key 均从原始锚点推导，不使用依赖专用模型的传输角色判断。

### C：自动 Git 上下文与隐私

`71a97e06` 新增无 `call_id` 的 `agent` / `codex_git_state` 独立字符串输出；旧消息包裹仍支持。`automatic_context.rs` 共用定位、XML 和 JSON 编解码，替换本仓原先仅处理旧消息的关联解析。比官方多一道边界：其他 `function_call_output` 不再按普通消息回退，即使同时携带 `role` 和 `content` 也不改真实工具结果，包括显式 `call_id: null`。

官方 `transport/client/stream.rs` 先同步版本再映射关联。本仓 `client_sse.rs` 的 HTTP、WS 发送副本共用 `qx_application.rs::project_body`，先由冻结画像更新已有字符串或空版本字段，再映射 `sessionId` 和 `threadId`。两步独立限制 1 MiB，避免先扩展短 ID 导致本可容纳的投影被跳过。CLI 即使继承 Desktop 发布资料也将 `appVersion` 置空。不额外生成字段，不修改未知类型。SIWC 跳过两种投影。格式损坏或超出限制时该步保留输入；显式隐私规则仍按配置跳过并回滚整条规则，或拒绝请求。先应用隐私再比对 WS 历史。

本仓兼容：`provider/mod.rs` 在选中 OAuth 后调用 `normalize_custom_history_ids`。仅以共享解析器确认完整的独立自动快照后才跳过该项的工具配对，避免打断旧 `custom_tool_call` 的 `fc_` ID 修正。保留加密、引用、未知形态和配对检查，损坏快照、显式空 `call_id` 不视为有效自动快照；隐私定位仍能识别损坏副本并按配置处理。

`presets.ts` 的工作区预设先化名项目、替换用户名，再删除远端、提交、变更状态及自动快照内容；单独的 Git 预设只含后四步。新规则默认关闭，旧规则按保存的步骤执行，不改存量。`RuleEditor.vue` 在同轮属性更新完成后读取选中项，避免新建或重开弹窗时复制空白规则或上一条草稿。保留总计 32 步限制、预览校验和明确应用草稿的流程。

### D：客户端基线

`9372079b` 原样同步 `transport/profile/baseline.rs` 的 CLI 和各平台 Core `0.177.4`、Desktop `26.1209.41427`、构建 `40556`、核验时间和 Windows/Linux 双架构包大小及 ETag。沿用既有更新器、请求快照、自定义配置与版本门禁；不替换网关发行版本。

### E：出站隧道

`edf4b773` 接入实际共用入口 `AccountOutboundField.vue`。保留按 ID 区分同地址代理、已绑定缺项、旧模板与代理池、默认出口、IPv6、Mihomo 和独立凭据路由。`BaseSelect` 仅为非搜索单选提供可选 `selection` 插槽，未使用者保留原布局。选中项与选项共用 `AccountProxyOption`；数字含零，延迟只展示成功结果。`AccountProxyHint` 在下拉项中用独立浮层锚点，避免嵌套按钮或截获选择点击。

本仓保留差异：官方选项和收起态均截断文字。为让触屏用户区分同地址、长名称仅末尾不同的代理，展开列表时名称和地址均完整换行，收起态仍保持紧凑。只改变选项排版，不改变代理 ID、测试目标或凭据路由。

本仓没有官方 `ProxyRegion`，代理列表地区列和隧道复用 `ProxyCountryFlag`，通过 Vite 打包固定依赖 `circle-flags` 的两字母图标。`utils/proxyLocation.ts` 要求测试成功、无地区解析失败或冲突、两种 IP 均与探测快照相符；兼容未请求地区解析和旧响应省略该字段。手动地区不产生国旗。目标站结果还须命中所测 IP。保留本仓地区配置、失败文案和测试反馈。

## 验证

仅在指定隔离主机使用合成数据、回环服务和临时数据库。未使用真实账号、外部上游或生产负载，未验证正式发行历史。

| 批次 | 验证依据与结果 |
| --- | --- |
| A | 旧实现仅在隔离副本加空交接以适配新接口，Core 四项、Host 四项先失败。接入后 Core 四项和 Host 十二项定向通过。`shutdown_releases_capacity_granted_before_the_admission_reply` 核对延迟回复；`shutdown_cancels_charged_execution_and_rejects_new_admission` 核对已知费用和晚到请求；`detached_early_failure_resumes_cancelled_store_write_and_settles_once_for_all_transports` 逐阶段核对写入、结算、释放和交接；`stalled_execution_handoff_shares_the_worker_shutdown_budget` 用暂停时钟验证总时限。 |
| B | 旧版跨 Key、跨传输和图片用例未通过新增断言。接入后 `client_keys_scope_ids_independently_of_account_installations`、`account_correlation_preserves_turns_across_transports_and_account_switches`、`image_generation_and_edit_preserve_the_client_turn_identity` 通过；图片保持原始业务正文。 |
| C | `desktop_git_rule_only_updates_the_standalone_agent_snapshot` 和 `malformed_later_git_copy_rolls_back_workspace_and_all_snapshots` 在旧版失败，新版通过。`privacy_history_matching_uses_the_sanitized_request` 对回环帧检查首次清空、增量输入和历史变化后的完整重发。`existing_four_step_workspace_rule_does_not_acquire_new_deletions` 验证原有四步不变。 |
| C/D | CLI 回环最初使用了不在候选集的合成账号，调整为既有合法候选。仅回退发送入口会触发未使用方法的编译错误，未将其作为反例；同时回退发送入口和画像方法后，`cli_git_snapshot_uses_core_version_without_inherited_desktop_or_tool_edits` 复现版本字段未更新。恢复新版后该项和两个关联用例通过。未联网下载官方安装包。 |
| C/E | `privacy-presets.test.mjs` 两项先失败，接入后通过。浏览器首次打开 Git 预设仍是空名称、单个默认步骤；修复编辑器初始化时序后，按四步、六步依次添加并重新编辑第一条，名称、步骤、选择器、停用状态和应用草稿内容正确。修正模拟通知接口缺少通道数据产生的错误提示，并增加提示断言。六组交互均核对模拟设置保存、刷新重读和取消编辑；取消不额外提交，调度权重及容差保持原值。 |
| E | `proxy-location.test.mjs` 覆盖双栈、地区冲突、手动配置和旧响应。`outbound-and-privacy.mjs` 使用构建产物及模拟 API，Chromium、WebKit 在 1440、390、320 三种宽度均通过，覆盖国旗解码、零绑定、长名称、同地址不同 ID、禁用项、点击、触屏、键盘、测试刷新与保存时不覆盖凭据代理。抽查窄屏截图。前端 841 项通过、无跳过，强制类型检查、生产构建及 ESLint 零警告通过。 |

### 首轮集成回归

- Rust 全工作区、全特性测试接入临时 PostgreSQL 18 和 Redis 8。按最终编译的 22 个程序和用例名称去重后，5,370 项逐项匹配，5,369 项通过，零失败。唯一默认忽略项 `mihomo::tests::official_kernel_relays_reloads_rejects_and_stops` 要求联网下载外部内核。Rust 格式检查和全工作区、全目标、全特性 Clippy（`-D warnings`）通过。
- 保留原生排班周额度的跨日、同日重置和停用行为。实库覆盖运行配置、调度权重、画像归档与审计、并发租约和队列清理；与回环协议、模拟浏览器接口分层验证，不等于生产环境端到端联调。简体中文六组交互之外，另在 Chromium 窄屏抽查英文和繁体中文的 0、1、42 绑定数、国旗名称和两类预设。
- 118 项冻结迁移及 SQL 文件清单一致。锁文件仅新增 `circle-flags`，依赖包 SHA-512 和 265 个两字母图标逐一核对。`tests/transport/privacy/mod.rs` 既有合成路径正则未变，人工复核后追加当前文件的精确审核记录，保留历史记录与检查规则。隔离临时索引的 Git 差异和隐私检查仅针对当前源码快照，不替代正式提交身份或完整发布历史检查。

### 复查修复

- 修复前，隔离副本的八个反例全部失败：HTTP、WS 分别覆盖贴近上限的快照、审核及分类复合缓存键、自动快照与旧工具历史共存。六项新增或加强的常驻用例也分别复现失败。修复后原始反例和相关用例共 20 项通过，临时补丁未进入源码。
- `git_snapshot_versions_free_space_before_scoping_short_thread_ids` 覆盖小快照、上限前一字节和超限原文。`guardian_cache_keys_reference_the_scoped_source_thread_on_http_and_websocket` 区分父线程与分类来源；`guardian_cache_reprojection_uses_the_original_anchor_and_frozen_role` 另核对安装域、同 Key 和换 Key。账号切换及图片用例检查轮次元数据与请求头。`automatic_git_snapshot_does_not_break_custom_history_pairing` 核对配对、损坏快照、显式空值、加密与引用。
- `outbound-and-privacy.mjs` 增加同地址、长公共前缀的两个选项，逐项检查名称及地址的实际文本宽高和重新展开后的选中 ID。旧版在文本宽度断言失败；修复后 Chromium、WebKit 各三种宽度通过，另检查两种引擎的窄屏截图。前端 841 项全部通过，强制类型检查、构建、ESLint 零警告通过。
- 移除临时反例后，`provider-openai` 全特性单元 127 项、集成 1,502 项全部通过。两个测试程序列出的 1,629 项与实际结果逐项一致，无忽略或过滤。Rust 工作区格式检查通过。复查只重跑受影响的 Provider 和前端，不把首轮全工作区及数据库结果当作本次复测；未访问真实账号、上游或生产服务。

## 固定树路径索引

### 主仓

| 状态 | 官方路径 | 批次 | 本仓落点或边界 |
| --- | --- | --- | --- |
| M | `backend/apps/gateway/src/bootstrap/server.rs` | A | 接入：本仓 bootstrap.rs 将 Core 交接传入 serve。 |
| A | `backend/crates/gateway-core/src/engine/execution/drain.rs` | A | 接入：engine/execution_drain.rs 维护原生登记与关闭。 |
| M | `backend/crates/gateway-core/src/engine/execution/mod.rs` | A | 接入：engine/mod.rs 声明新模块。 |
| M | `backend/crates/gateway-core/src/engine/execution/scope.rs` | A | 接入：execution.rs 启动参数持有登记。 |
| M | `backend/crates/gateway-core/src/engine/execution/service.rs` | A | 接入：execution.rs 在路由前登记并共享取消令牌。 |
| M | `backend/crates/gateway-core/src/engine/execution/session.rs` | A | 接入：原生会话及断连收尾持有登记至释放。 |
| M | `backend/crates/gateway-core/src/lib.rs` | A | 接入：同一执行服务对外暴露关停入口。 |
| M | `backend/crates/gateway-core/tests/engine/execution/mod.rs` | A | 接入：tests/engine/execution.rs 检查准入、计费和异步释放。 |
| M | `backend/crates/gateway-host/src/lib.rs` | A | 接入：交接和 Worker 共享预算，保留托管出口顺序。 |
| M | `backend/crates/gateway-host/tests/serve.rs` | A | 接入：正常、超时、监听失败及任务中止。 |
| M | `backend/crates/providers/openai/src/automatic_context.rs` | C | 接入：双格式定位、受限编解码、真实工具隔离。 |
| M | `backend/crates/providers/openai/src/profile/baseline.rs` | D | 接入：transport/profile/baseline.rs 客户端和安装包基线。 |
| M | `backend/crates/providers/openai/src/transport/correlation.rs` | B/C | 接入：预测来源与两类快照共用映射。 |
| M | `backend/crates/providers/openai/tests/provider/contract/correlation.rs` | B/C | 接入：HTTP、WS、图片、CLI 和跨账号，另测跨 Key。 |
| M | `backend/crates/providers/openai/tests/provider/contract/privacy.rs` | C | 接入：匿名化、历史复用与实际续接增量。 |
| M | `backend/crates/providers/openai/tests/transport/privacy/changes.rs` | C | 接入：后续副本失败撤销路径和快照修改。 |
| M | `backend/crates/providers/openai/tests/transport/privacy/mod.rs` | C | 接入：新旧步骤、独立上下文和工具反例。 |
| M | `backend/crates/providers/openai/tests/transport/privacy/workspace.rs` | C | 接入：跨载体保留空对象及命中计数。 |
| M | `deploy/README.md` | A | 接入：关停预算、告警与持久化边界。 |
| M | `docs/api.md` | B/C | 接入：预测字段、版本投影、规则范围与失败策略。 |
| M | `docs/architecture.md` | A | 接入：本仓 Core、Worker 与托管出口生命周期。 |
| M | `frontend/src/i18n/locales/en/accounts.json` | E | 接入：英语绑定数。 |
| M | `frontend/src/i18n/locales/en/settings.json` | C | 接入：英语预设与字段。 |
| M | `frontend/src/i18n/locales/zh-Hans/accounts.json` | E | 接入：简体绑定数。 |
| M | `frontend/src/i18n/locales/zh-Hans/settings.json` | C | 接入：简体预设与字段。 |
| M | `frontend/src/i18n/locales/zh-Hant/accounts.json` | E | 接入：繁体绑定数。 |
| M | `frontend/src/i18n/locales/zh-Hant/settings.json` | C | 接入：繁体预设与字段。 |
| R096 | `frontend/src/views/proxies/utils/location.ts` → `frontend/src/utils/proxyLocation.ts` | E | 接入：共享出口地区与国家名，保留代理页专属文案。 |
| A | `frontend/src/views/accounts/components/account-proxy-field/AccountProxyOption.vue` | E | 接入：AccountProxyOption、AccountProxyHint 和共享国旗。 |
| M | `frontend/src/views/accounts/components/account-proxy-field/AccountProxyTestBadge.vue` | E | 接入：延迟、双栈提示与选项点击分离。 |
| M | `frontend/src/views/accounts/components/account-proxy-field/index.vue` | E | 接入：AccountOutboundField 和 BaseSelect 选中项插槽。 |
| M | `frontend/src/views/proxies/components/ProxyRegion.vue` | E | 接入：本仓代理列表地区列与 ProxyCountryFlag。 |
| M | `frontend/src/views/proxies/components/ProxyTargetResultCard.vue` | E | 接入：同时核对出口快照和目标站 IP。 |
| M | `frontend/src/views/settings/components/privacy/presets.ts` | C | 接入：新预设、建议路径和合成样本。 |
| M | `release/version.yaml` | F | 排除：独立发行索引，不覆盖 NewCPR 渠道。 |
