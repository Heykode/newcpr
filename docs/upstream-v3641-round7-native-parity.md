# 官方 3.65.0 及后续修复与 NewCPR 原生实现

## 固定范围

- 官方主仓 `71a97e06a6f5fb262ab3a1875ebb982ba472af12` 至 `85e9933ee8709e321931d960301e38f3b5c3f4fe`，直接比较两端树，共 4 次提交、51 条路径。UI `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb` 和插件 `b02d267a19fd39bd004f408a685c4db51b555c99` 两端相同。本次固定提交未发现关联 PR。
- NewCPR `codex/upstream-v3641-rc1` 从 `15fe706918f8c28ddcd7797da4b303c25d714009` 开始。只核对源码和隔离环境，不以本地起点推断线上版本。
- `11fe2359`、`78f999f6` 只更新官方发行信息，不改变本仓版本、渠道或可安装资产。后两次是旧基线之后的功能增量，不是前轮漏合。不恢复插件、上游 API Key 账号、主动互联、托管 State、Excel 或自助入口。下游 Key、分组授权、原生账号与出口、排班每日周额度、亲和、租约、费用和审计仍走现有入口。

## 差异与调用链

### A、B：SIWC

`31110ac9`：Responses HTTP、WS 帧及先转 Responses 的请求进入原生 OpenAI Provider。协议 `reasoning_effort_override` 从后往前只认最后一条配置更新；最后一条未指定、空白或类型不对均取消覆盖。没有更新且带非空响应 ID 才能用已关联状态。非空字符串、无符号整数保留 JSON 类型，`reasoning_effort_text` 只用于观测。兼容旧字符串状态，不从其他 Provider 取值。

`provider/mod.rs` 在所选账号的请求副本上调用 `transport/siwc.rs::prepare`，先捕获覆盖，再移除更新项并投影到顶层；`provider/execution.rs` 用原生响应状态带回下一轮。普通 OAuth 继续按所选模型目录规范化，保留配置项；冻结恢复的最低档仍优先。`client_sse.rs` 在隐私规则后按现有合同再次收敛 HTTP/WS，不传旧覆盖，不重新注入已删除的数据。保留工具和用户内容、输出上限、原 WS 连接归属、HTTP 全量输入及禁止后台引用的约束。

### C、D：每账号业务重试

`85e9933e`：官方独立设置列在本仓对应 `requestTuning.maxSameAccountRetries`。`gateway-api` 请求、`gateway-admin` 覆盖值、PostgreSQL `request_tuning_json`、`to_core_request_tuning`、快照编译、`RoutingPlan`、`RetryBudget` 依次传递。取值 0–31，缺省 3，不含首次；显式 0 关闭业务重试。旧客户端省略或给 `null` 时在修订号事务锁内保留旧值，读取提供有效默认值。跟随已有 JSON 读写、审计及并发控制，不引入另一份权威列，不复制官方 0058 或更改冻结清单。旧版反序列化拒绝未知字段，写入新值后不能假定旧镜像可直接回读；回退前需备份并核对配置兼容性。

Core 每个请求按实际账号分别计数。过载、容量和可恢复普通 503 共享次数，由最后一次失败的策略决定是否可换号；普通服务错误耗尽返回最后错误，客户端失败轮次标记只抑制该策略，成功后按版本清除。保留 Retry-After、禁止同号、完全禁止重试和交付屏障。建连及 WS 恢复不借用业务次数；凭据恢复仍有自己的单次条件。保留 NewCPR 的 `maxRequestAttempts`（1–32，默认 32）及 `maxAccountSwitches`（0–31，默认 31），不把官方 `maxAccountRotations` 的默认 3 覆盖本地既有设置。

NewCPR 起点的 `map_client_error` 还用同一瞬时重试结构表示独立 JSON 与 Live HTTP 建连失败，原限制为额外两次。官方只把 `Http` 交给生成请求建连策略，不能直接用业务配置覆盖本地 `HttpJson` 保护。改由 `SameAccountEndpointConnectRetry` 表达原来的 500ms、1 秒同号退避；`cold_json_response_stream` 和 `cold_live_call_stream` 不引入生成请求的启动窗口。Core 要求本次未发送、可重放、未交付、未指定账号且仍有总路由次数，独立计数，耗尽不换号。`cold_response_stream_once` 持有共享预算时仍将符合条件的建连错误转换为 `SameAccountConnectionRetry`，不转换服务器业务拒绝。

### E、F、G：资格重选

额度仅认 `QuotaExhausted` / `AccountPoolQuotaExhausted`；账号模型资格由 OpenAI `ModelUnsupported` 或 xAI `ModelAccessDenied` 显式标记。Antigravity 继续使用原有额度分类。普通 429、通用权限或参数错误、并发和连接问题不推断额度；支出限制及禁止重试优先。按前一次失败及实际账号变化决定故障次数，资格重选不占用也不重置次数，仍消耗总路由次数。首次选号、过滤、同号恢复不计换号。

`StreamFailure::plan` 仍分开检查可安全重放、已发送状态、外部副作用、固定账号、原生续接和交付状态。Native prepare 必须未发送且有归属状态；排队超时、容量等待超限和原连接恢复各走原分支。跨 Provider 推进须未发送、候选存在并满足原有授权与续写模式，显式指定账号不能被重选。保留 `finish_retained_failure` 的响应、原子事件和特殊本地错误映射，不用资格标记作为重放证明。

NewCPR 在下一次实际选号前另有一次换号预检。若一次未发送的同号恢复在准备阶段遇到整池额度耗尽，前一个真实错误仍可能是普通故障，不能用它代替当前资格判断。`pending_rotation_exempt` 只把本次重选原因传给预检和实际记账，选号成功后清除；`last_retryable_failure` 仍用于空池时交回原错误。显式固定账号不能推进到其他 Provider，避免把原失败变成账号不匹配。

原生准备阶段另核对当前错误的发送状态。官方在此分支只对队列超时核对错误自身的发送状态，其余类别依赖准备阶段不得发送的 Provider 合同。NewCPR 的 `Provider::execute` 同样要求返回冷流；但如果实现意外报告 `Sent` 或 `Ambiguous`，不能仅凭此前请求未发送就重放。统一要求错误和请求水位都为 `NotSent`，不影响遵循合同的本地空选、容量及额度恢复，也不改变流内已有重放证明的处理。

### H、I：设置与诊断

沿用 `RuntimeSettingsCard.vue` 和同一份运行表单，三语区分业务重试、故障换号、路由总次数和传输恢复。数值输入清空不能当 0，保存时再次校验。`retry.decided` 记录是否豁免及静态原因；执行阶段记录每号配置、已用次数、实际故障换号次数和剩余路由次数，沿用原诊断管道，不附原始响应。

## 验证边界

只在指定 OVH 使用隔离服务、合成账号和回环上游。协议模拟、浏览器模拟管理接口、独立数据库及 Redis 测试分别取证，不代替生产多节点验证、真实供应商调用或完整发布历史检查。

- A、B：旧实现的 `siwc_http_applies_only_the_last_effort_without_touching_tool_history` 出站仍为基线档，`siwc_websocket_resumes_only_on_the_owner_after_output_limit` 帧中残留更新项。修正后回环检查实际请求、原连接增量和工具内容通过。另用 `siwc_effort_preserves_wire_type_and_only_inherits_on_native_continuation` 检查数字 0、64、非法档位和空 ID，`request_observation_only_inherits_native_openai_session_configuration` 检查观测与旧状态。传输回环显式传入前一轮覆盖值，未串接真实供应商的会话存储。
- C：`same_account_retries_round_trip_and_reject_invalid_updates_atomically` 覆盖 0、2、31，32 返回 400，负数、小数、字符串和布尔值返回 422，拒绝时修订号和配置不变。`request_tuning_overrides_should_round_trip` 和 `runtime_snapshot_compiles_account_busy_wait_defaults_overrides_and_frozen_values` 分别核对数据库旧端省略、显式 0、缺省 3、非法配置和旧计划冻结。
- D、E、F、I：`retry_settings_separate_account_eligibility_from_transient_failures` 用十种回环响应核对 HTTP 状态、上游调用、租约次数和具体账号。`refused_connections_respect_the_same_rotation_limit_over_http_and_websocket` 在业务重试为 0 时独立验证建连；`transient_policies_share_one_account_budget_and_keep_the_last_exhaustion_action` 正反顺序验证共享次数。`quota_and_model_reselection_neither_spend_nor_reset_fault_switches` 核对五个账号、排除集、诊断原因和实扣次数。
- D：`client_retry_budget_should_flow_through_http_and_live_websocket` 对 HTTP 路由与回环 WS 连接使用模拟 Provider 和失败标记。首次 503 共调用四次，同轮重送仅调用一次，成功后清除标记，后续请求恢复业务重试。两个入口均验证累计 4、5、6、9 次，HTTP 还验证 503 和正文。
- D 补验：`compact_connect_retries_keep_their_own_limit_and_respect_total_attempts` 在移植初版复现业务次数 0、总上限 4 时独立 Compact 仅尝试 1 次而非原来的 3 次。修正后业务次数 0 和 31 均尝试 3 次，总上限 2 时只尝试 2 次。混合计数及禁止重放由 `endpoint_connect_retries_do_not_spend_the_business_budget` 和 `endpoint_connect_retries_do_not_allow_replay_or_rotation` 验证，连同生成请求建连、业务拒绝和资格重选共 6 项通过。定向连接拒绝取证使用 Compact，图片、搜索和 Live 仅核对共享错误路径，不据此宣称每种端点均实测相同故障。
- G：旧版 `quota_reselection_with_zero_switches_obeys_the_configured_total_routing_limit` 在总上限 3 时只尝试一次，`local_prepare_recovery_respects_account_switch_budget` 在零换号时拒绝明确额度恢复。修正后分别验证总上限 1、3、32 以及原生额度可重选、普通容量不能重选。`prepare_quota_reselection_uses_current_cause_across_providers` 以两个模拟 Provider 复现前次错误阻挡下一次整池额度重选，修正后该分支通过，固定账号、容量和空选仍停止。`eligibility_is_not_replay_permission_for_sent_or_ambiguous_native_preparation` 先用违反冷流合同的模拟错误复现已发送后被重放，修正后 `Sent` 和 `Ambiguous` 均被阻止，七项相关回归通过。
- H：旧表单缺少默认值和保存字段，新增 `business retries default to three and round trip independently of transport and routing budgets` 检查有效值与十二种非法输入。前端 842 项无跳过，强制类型检查、构建、ESLint 零警告通过，简中、繁中、英文各 23 个相关文案绑定均有非空译文；`outbound-and-privacy.mjs` 在 Chromium、WebKit 各 1440、390、320 宽度通过，含帮助弹窗、清空、显式 0、31、刷新回读、调度权重、出口和隐私规则。
- H 补验：320 宽度下，Chromium 的高级设置箭头在旋转时超出按钮约 3 至 4 像素，动画结束后为 0。为图标预留空间并遵循减少动态效果偏好。重新构建后，两种引擎各三种语言在正常动画下逐帧检查最大溢出为 0，帮助弹窗、折叠后拒绝空值和 32、改为 0 后保存均通过。减少动态效果下的原六组浏览器回归亦通过。
- K：首轮全量检查发现新增 API 用例与 `interrupt.rs` 同名目录冲突，且未在 API 测试文件清单中登记。改为 `websocket/mod.rs` 直接声明同级 `retry_budget.rs`，只向同级测试暴露必要夹具。对照目录仅新增这一个文件，补齐清单，保留严格相等和模块布局检查。重新编译后 API 集成程序 711 项全部通过，工作区架构 14 项和 API 架构 5 项均通过。按最终模块名计数，不把同一个测试的旧路径再次计入。
- K 复验：首轮 OpenAI 集成程序和额外回归编译因隔离内存上限中断；修正 Clippy 报告的测试冗余复制后，按编译、定向、全量和静态检查的顺序串行复跑。最终 Rust 工作区全特性 22 个程序清单与当轮完整日志逐项一致，5,387 项通过，0 失败，1 项默认忽略（需联网下载内核的 `mihomo::tests::official_kernel_relays_reloads_rejects_and_stops`）。两个子进程重复输出各计一次。含 PostgreSQL 18、Redis 8、OpenAI 单测 129 项及集成 1,504 项。格式和工作区全目标、全特性 Clippy 拒绝警告通过。
- J、K：两份独立源码树 2,677 个文件内容和 Git 文件模式一致。核对下列 51 条官方路径及 4 条排除、118 个冻结迁移摘要、依赖锁和发行目录；Git 差异检查、Gitleaks 及隔离临时索引隐私检查通过。未对实际提交元数据或完整发布历史验收。

## 固定树路径索引

### 主仓

| 状态 | 官方路径 | 批次 | 本仓落点或边界 |
| --- | --- | --- | --- |
| M | `backend/crates/gateway-admin/src/model/settings.rs` | C | 接入：本仓 RequestTuningOverrides 读写、默认兼容及校验。 |
| M | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | C | 保留：账号用例共享嵌套覆盖值默认构造，无独立字段夹具。 |
| M | `backend/crates/gateway-admin/tests/use_case/freeze_recovery.rs` | B/C | 保留：冻结恢复沿用原生设置，最低档仍后置覆盖。 |
| M | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | C/I | 保留：使用本仓默认覆盖；决策字段在 Core 轨迹验证。 |
| M | `backend/crates/gateway-admin/tests/use_case/settings.rs` | C | 接入：tests/model/settings.rs 和 API、实库覆盖范围与往返。 |
| M | `backend/crates/gateway-api/src/admin/settings.rs` | C | 接入：嵌套字段、自定义校验错误与读取有效默认值。 |
| M | `backend/crates/gateway-api/tests/admin/mod.rs` | C | 保留：现有夹具使用默认覆盖值，旧客户端兼容由真实事务测试。 |
| M | `backend/crates/gateway-api/tests/admin/settings.rs` | C | 接入：保存、回读、缺省、无效值与修订号。 |
| M | `backend/crates/gateway-api/tests/data_plane/responses/websocket/interrupt.rs` | D | 接入：tests/openai/responses/websocket/retry_budget.rs 复用原生路由及连接。 |
| M | `backend/crates/gateway-core/src/account/selection.rs` | E | 保留：故障换号上限仍出自 RequestTuning，不另设调度字段。 |
| M | `backend/crates/gateway-core/src/engine/coordinator.rs` | D/G/I | 接入：计划冻结、预检、实际选号、候选推进和 Native 恢复、轨迹。 |
| M | `backend/crates/gateway-core/src/engine/retry.rs` | D/G | 接入：按账号已用次数与冻结预算比较，保留两种耗尽动作。 |
| M | `backend/crates/gateway-core/src/error/mod.rs` | D/E/F | 接入：移除 Provider 业务次数，提供明确模型资格与豁免原因。 |
| M | `backend/crates/gateway-core/src/routing/mod.rs` | C/D | 接入：RequestTuning 缺省 3，现有路由计划持有整份值。 |
| M | `backend/crates/gateway-core/src/routing/snapshot.rs` | C | 接入：拒绝超界设置，复用模型与独立端点计划。 |
| M | `backend/crates/gateway-core/src/settings/compiled.rs` | C | 接入：本仓快照编译及管理模型校验，不复制第二种设置结构。 |
| M | `backend/crates/gateway-core/src/settings/mod.rs` | C | 保留：沿用现有 routing 模块公开类型及默认上限。 |
| M | `backend/crates/gateway-core/src/settings/values.rs` | C | 接入：等效默认值及序列化位于 RequestTuning。 |
| M | `backend/crates/gateway-core/tests/engine/coordinator.rs` | D/G/I | 接入：共享计数、资格与故障混合、总上限、续接和轨迹。 |
| M | `backend/crates/gateway-core/tests/engine/retry.rs` | D/G | 接入：预算、固定账号、副作用、交付及无重放证明。 |
| M | `backend/crates/gateway-plugin/runtime/src/callback/error.rs` | E | 排除：插件回调不存在，原生错误由 Core 和 Provider 处理。 |
| M | `backend/crates/gateway-plugin/sdk/src/call/services/settings.rs` | C | 排除：不增加插件 SDK 或运行时。 |
| M | `backend/crates/gateway-protocol/src/openai/codex.rs` | A/B | 接入：最后更新解析与观测文本转换。 |
| M | `backend/crates/gateway-store/src/postgres/runtime_settings.rs` | C | 接入：原生 JSON 事务，旧客户端省略时保留覆盖。 |
| M | `backend/crates/gateway-store/src/postgres/snapshot.rs` | C | 接入：覆盖值编译为请求设置。 |
| M | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | C | 接入：零值、旧端、持久化；snapshot.rs 另验非法值、冻结值。 |
| M | `backend/crates/providers/openai/src/provider/execution.rs` | A/B | 接入：原生状态和捕获使用可选 JSON 值。 |
| M | `backend/crates/providers/openai/src/provider/failure.rs` | D/F | 接入：过载与普通 503 只带策略、延迟及抖动；标记明确模型拒绝。 |
| M | `backend/crates/providers/openai/src/provider/mod.rs` | A/B | 接入：捕获更新、SIWC 投影、观测与原生续接，保留冻结恢复强制档。 |
| M | `backend/crates/providers/openai/src/transport/siwc.rs` | A | 接入：清除更新项并写入推理档，HTTP 与 WS 复用。 |
| M | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | B/D | 接入：旧状态和数字观测、重试策略断言。 |
| M | `backend/crates/providers/openai/tests/provider/contract/recovery.rs` | D | 接入：本仓拆在 metadata_recovery.rs，策略及可重放条件保留。 |
| M | `backend/crates/providers/openai/tests/provider/contract/selection_retry.rs` | D/E/F | 接入：selection_retry/mod.rs 检查请求及租约次数、实际账号和终态。 |
| M | `backend/crates/providers/openai/tests/provider/failure.rs` | D | 接入：不再以 Provider 固定次数断言业务上限。 |
| M | `backend/crates/providers/openai/tests/transport/siwc.rs` | A/B | 接入：transport/client.rs 内私有回环及格式测试，另验协议只读语义。 |
| M | `backend/crates/providers/xai/src/provider/failure.rs` | F | 接入：仅 ModelAccessDenied 加标记，普通权限错误不豁免。 |
| M | `backend/migrations/.frozen-sha256` | C | 保留：本仓无新增迁移，校验本仓全部冻结摘要。 |
| A | `backend/migrations/0058_same_account_retries.sql` | C | 接入：等效字段落入现有 JSON，默认与范围在读取、保存和编译层执行，不复制 SQL。 |
| M | `docs/api.md` | J | 接入：本地字段、范围、错误合同与 SIWC 继承。 |
| M | `docs/architecture.md` | J | 接入：业务和传输预算、实际记账、状态与隐私边界。 |
| M | `frontend/src/api/modules/settings/index.ts` | H | 接入：本仓 api/modules/settings.ts 的 RequestTuning。 |
| M | `frontend/src/i18n/locales/en/settings.json` | H | 接入：英文标签、校验及策略说明。 |
| M | `frontend/src/i18n/locales/zh-Hans/settings.json` | H | 接入：简中标签、校验及策略说明。 |
| M | `frontend/src/i18n/locales/zh-Hant/settings.json` | H | 接入：繁中标签、校验及策略说明。 |
| M | `frontend/src/views/settings/components/RetryPolicyCard.vue` | H | 接入：原生 RuntimeSettingsCard 高级参数及帮助弹窗。 |
| M | `frontend/src/views/settings/composables/useSettingsForm.ts` | H | 接入：默认、草稿、保存校验和回读。 |
| M | `frontend/src/views/settings/composables/useSettingsFormRules.ts` | H | 接入：范围及本地化错误。 |
| M | `frontend/src/views/settings/constants.ts` | H | 接入：同账号 0–31。 |
| M | `frontend/src/views/settings/index.vue` | H | 保留：已有完整 requestTuning 双向绑定，验证实际页面保存。 |
| M | `release/notes.md` | J | 排除：官方发版说明不替代本仓说明。 |
| M | `release/version.yaml` | J | 排除：不改变 NewCPR 版本和发布渠道。 |
