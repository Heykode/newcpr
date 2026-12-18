# 官方 3.66.1-rc.2 合并记录

NewCPR 工作树基线 `901d4235d73fc81e3a029ec5bbe2e2b407cdf952`，保留未入池账号的自定义名称修复。
本地跟踪的 `origin/main` 为 `183431b08f42f29a5439d7700530e4ebea9c0cca`，未连接生产环境核实部署版本。
官方从 `b117a55cd53095b3299a6f1c6888917b58aa8e7e` 到 `ae9d09604c081c6cc268991b87d1e188b3648615`，
两端文件树相差 154 条路径、21 笔提交。以下编号是官方提交，不是本仓发行号。

## 接入与差异

| 官方提交 | 行为和本地落点 |
| --- | --- |
| `068ba6a` #912 | 补齐 `gateway-api/openai/responses/request` 空白头回退，OpenAI `credential/affinity`、`provider/mod` 在转换前为 Chat 选号，与 Responses 共用同来源绑定。原生身份优先，两个扩展头不充当原生会话、缓存键、轮次或续接归属。 |
| `4672d2a` | `transport/profile`、`qx_application` 使已有字符串型 `client_metadata.originator` 与非透传画像一致。不创建缺失字段，不修改透传值。 |
| `bccae71` #915 | `credential/token_client` 的过期、复用、失效三个明确刷新令牌错误立即终止，其余 401 走有限的瞬态处理。旧版 NewCPR 已能识别三种错误，但把其余 401 也一律判为失效。 |
| `f84d094` | 固定官方 rmcp 依赖，`gateway-protocol/openai/mcp` 与 API 的视频入口处理发现和控制消息。OpenAI `provider/video`、`transport/client_json`、`client_video` 在账号租约内握手、协商、分页发现、按允许列表及调用 ID 交付并关闭会话。保留本仓文件归属、OAuth 复核、代理和隐私处理。 |
| `3d22f88` #913 | `RuntimeSettingsCard`、表单、三语、API、Admin、PostgreSQL、审计、快照、Core `engine/{coordinator,retry}` 和 OpenAI `provider/{execution,failure}`、`transport/websocket` 接通三种过载动作。详见下文。 |
| `a0052f0` | `apps/gateway/bootstrap` 使用 `ProviderAdminRegistry` 注册隐私编译、预览及安装种子能力。Admin 单个和批量更新、Store 合并、Core 快照共用提供者。重复能力拒绝启动，未注册能力拒绝改写，其他平台画像保留。 |
| `80bf759` | `gateway-protocol/request` 汇总跨平台客户端凭据及身份头。API 入口和 OpenAI、Antigravity、xAI 出站按职责过滤，保留正常业务扩展及 Live 通话引用。 |
| `89f353a` | `useAccountConnectionTest` 委派 Antigravity 连接错误文案；保留本仓通用连接测试及其他平台错误处理。 |
| `f5e1a2d` | OpenAI `transport/client_sse` 在成功终态后有界读取迟到的分块尾部；`provider/execution` 交付终态不等上游关闭。过长或停滞的尾部放弃复用。 |
| `db78a7b` | `transport/client_encoding` 接入画像客户端，HTTP 协商与流式解码 gzip、zstd，保留最终 URL，按解压后大小执行限制。避免全局开启 reqwest 特性，保留 Range、显式请求头、视频和 WS 的原有边界。 |
| `09ac5ca` | `transport/headers` 的响应字段排除默认值由 Chat 转换和预热入口调用，保留客户端显式设置，不替原生 Responses 增设排除。 |
| `36c3db9` #917 | `transport/diagnostics` 与 `provider/failure` 识别工具级 429，保留请求错误，不授权重放、不写账号或模型冷却。仅文案相同不匹配。 |
| `7a3f57b` #918 | `transport/{canonical,evidence}` 记录推理条目和上游报告的移除事实。复用本仓解码器与诊断开关，不把推理正文作为新增诊断字段。 |
| `79dbe82` | `views/accounts/index.vue` 桌面表格随页面可用高度伸缩，保留移动卡片、展开区、批量操作和选择。同步适用的帮助段落样式，不替换本仓组件。 |
| `8f588c3`、`4746ce3`、`44f269e` | 将官方依赖版本和字段来源、实际调用路径验证、传输行为检查合入现有 `.trellis/spec/backend` 的质量与升级规范，不另装上游技能。 |
| `09e6d25`、`cc27663`、`34e58f0`、`ae9d096` | 核对两个候选版的版本和通道变更，不覆盖 NewCPR 版本、发布源或通道。未发布、未部署。 |

## 保留边界

- 官方把 `x-session-id`、`x-conversation-id` 作为业务头转发。NewCPR 已有六种本地调度头，
  沿用不转发、重复来源跳过、按来源与客户端隔离、旧键只读迁移和存储不可用拒绝发送。
  两个官方提示不在宽松模式下参与普通生成选号；其他四个来源及独立端点保留原契约。
  普通重试的 `account_state_owner` 不是原生续接证据。Live 通话引用单独处理。
- 只有明确支持该策略的过载错误且建议等待超过 `maxRetryAfterSeconds` 时才应用新动作。
  默认换号，可选择返回错误或按顺序重试原账号。保留零秒、重复值、空列表和切换模式前的间隔。
  同账号重试继续受次数、剩余尝试、截止时间、禁止重试信号和交付状态约束。
  精确 WS 续接只能重用原连接上最近成功的响应，失败响应不得替换续接目标。
- 官方迁移 `0061` 在本仓续号为 `0125_overload_retry.sql`，只给 `runtime_settings` 增加两列，
  默认 `switch_account` 和 `[30,60,120]`。设置全量写入须提供顶层 `overloadWaitAction`、
  `overloadRetryDelaysSeconds`，旧管理端需同步更新。候选升级计划见 `deploy/upgrades/v3.73.0.json`。
- 不引入插件、上游 API Key 账号、SIWC、Excel、BPS 或托管 State。下游 Client Key、
  账号维护、代理出口、排班与本地质量规则保持独立。

## 隔离验证

在六核测试机上对上述工作树增量验证。后端使用锁定依赖、断网容器和测试专用 PostgreSQL、Redis。

| 范围 | 证据与结论 |
| --- | --- |
| 后台同步 | 引入能力注册后按字典序枚举平台，`delayed_old_reconciliation_read_cannot_overtake_a_newer_save` 稳定超时。保留注册顺序后该用例通过，`gateway-admin --test main` 完整重跑 612/612 通过。 |
| 会话和工具限流 | `search_tool_rate_limit_passes_through_without_cooling_down_account` 暴露可记录错误码缺失；补入 `tool_rate_limit_exceeded`。按 `scheduling_hint`、`tool_rate_limit` 筛选，`gateway-api` 7/7、`provider-openai` 19/19 通过，含 HTTP、SSE 和 WS 的账号及模型冷却断言。 |
| 账号和设置界面 | Node 定向用例 62/62，全量 `tests/*.test.mjs` 864/864（零跳过），类型检查、ESLint 和生产构建通过。Playwright `account-mobile-cards`、`native-platform-settings`、`post-release-settings` 通过，含桌面高度、窄屏弹窗滚动和过载设置保存回读；浏览器用的是模拟接口。 |
| 过载设置复查 | Chromium 模拟慢保存时，新选策略被旧回包覆盖；输入非法间隔后切换策略，禁用的输入框仍阻止保存。按官方 `3d22f88` 的表单行为，加载和保存时由高级参数区 `BaseForm` 统一禁用控件，平时三种策略均可编辑间隔，仅同账号重试使用该值。`post-release-settings` 扩展后通过：保存中策略、间隔和等待上限均锁定，切换至返回错误后可直接修正非法间隔，保存并切回同账号重试仍保留顺序和零值。 |
| 请求画像与连接池 | `provider-openai` 首轮 1551/1555，四项单独复现。`4672d2a` 的两条隐私用例漏了原始 `originator` 和对应规则，预热用例的轻量 Provider 缺少既有会话；补齐输入，继续断言 HTTP、WS 最终改写值和预热出站内容。`09ac5ca` 的 Chat 默认排除头属于连接池隔离键，同连接历史隔离用例让 Responses 显式声明相同设置，保留六轮历史断言，不改变原生 Responses 的默认头。 |
| 数据库 | 123 项迁移冻结检查通过，迁移树与候选升级计划一致。`overload_migration_preserves_existing_settings_and_round_trips_ordered_delays` 从 0124 升级并验证旧字段、快照和约束；`business_backup_restore_preserves_ledgers_and_global_usage_without_details` 经两轮 `pg_dump` / `psql` 还原仍保留动作、零秒、重复间隔和最大值。两项通过。 |
| 原生续接 | `native_overload_retry_reuses_only_the_previous_completed_response_on_the_same_socket` 已通过，检查原连接上的上一轮成功 ID、退避及禁止重试信号。Core 另验同账号次数、策略显式标记和有序退避耗尽后的错误返回。 |
| 跨版本回归 | `schedule_upgrade_preserves_existing_rows_and_backfills_only_agy_deadlines` 从 0113 升至最新并重复执行迁移。原整行比较缺少 0125 的两列，先复现失败，再仅补入两项预期默认值。完整设置、修订号、账号数据及排班断言通过。该用例、上述两项数据库用例与四项请求夹具在最终测试源码上定向复跑 7/7 通过。 |
| HTTP 与刷新 | `transport` 下迟到分块、压缩 SSE、预热复用、尾部停滞和过长共五项通过；`token_client` 的明确拒绝、普通 `invalid_grant` 和状态码优先级三项通过。使用模拟上游，未以真实用户流量验证。 |
| 工作区回归 | `cargo test --workspace --lib --test main --locked --offline` 共 11 个包，按未过滤测试组统计 5526 项通过，0 失败，1 项默认忽略。含应用 62/62、Admin 612/612、API 729/729、Core 660/660、Store 821/821、Antigravity 175/175、OpenAI 1555/1555 和 xAI 365/365 集成测试。不重复计算定向复跑和测试内启动的子进程。 |
| 静态检查 | 全部 Rust 源文件通过 rustfmt 检查，`clippy --workspace --all-targets --all-features --locked --offline -- -D warnings` 通过。测试机前后端文件与工作树按内容比对一致。 |
| 验证边界 | `gateway-host` 的 `official_kernel_relays_reloads_rejects_and_stops` 默认忽略，依赖联网下载 Mihomo 内核，未运行。早期单独重编 API 测试时曾遇到 `SIGBUS`，原因未确认，后续统一工作区构建和完整测试成功。没有使用真实上游或连接生产环境。 |
