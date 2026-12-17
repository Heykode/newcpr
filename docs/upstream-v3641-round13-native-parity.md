# 原生能力对照：第十三轮

官方 CPR `9a4520d531e54e06823d3db8ac4dc51df7693180` 至
`f19b3c6b37fbbabc66afac32de264c6ed2e6a863`（3.66.0-rc.4），16 笔、206 条路径。
UI `dfa356f2b41868768d390b420ac21ae74c9b22e3` 至
`1f84213dbbe17b302d07ceb982e09ad39a9b59e5`，29 条路径。
NewCPR 以 `62236489c81e0b24d9f738aa7d78bb313c931ecd` 为源码基线；
本次只移植源码和隔离验证，未读取部署实例。上一轮参见[第十二轮](upstream-v3641-round12-native-parity.md)。

## 官方提交与本地调用链

| 提交 | 入口、接入及错误边界 | 核对依据 |
| --- | --- | --- |
| `0bf22fb` | 仪表盘 `MetricCard`、`RequestTrendCard` 对齐加载和有数据时的占位尺寸；沿用本仓卡片、图例及响应式布局。 | 对照两个组件的加载分支与正式内容容器。 |
| `4a5c16f` | 三个 issue 模板和 PR 模板补充使用场景、目标、预期及验证说明。沿用仓库已有隐私和发布约束。 | `.github/ISSUE_TEMPLATE`、`.github/pull_request_template.md`；不是新增 CI 工作流。 |
| `f7112d9` | `views/api-keys/utils/codexConfig.ts` 生成静态配置时不再声明 Daybreak 能力。保留远程压缩、托管认证标记及生图支持。 | 核对实际客户端配置生成器，不改已经分发的文件。 |
| `c561fdb` #906 | `gateway-host/config`、`logging/{mod,channel,sink,writer}`、`lib` 接入通道计数、分片同步与关闭排空；经现有系统服务和 Admin 端口提供 `GET /api/admin/system/logging`，只返回指标。`request_dump_ingress` 默认开，但仍受转储总开关限制。`file.async_rotation` 默认关，开启要求异步压缩。同步失败不当作已归档，保留本地维护清理和健康检查。 | `logging_metrics_require_admin_and_preserve_channel_counters`、`original_rejected_request_is_dumped_only_when_explicitly_enabled`、`logging/{writer,sink}` 验证阻塞、预留、轮转及关闭。Host 测试用既有 WS 依赖做实际握手。 |
| `1f25f84` | 仅缩短插件状态文案；未引入插件、运行时或插件翻译。 | 官方插件页常量及三语插件词条无原生消费者。 |
| `09036cc` | `provider/{mod,execution,failure}` 经 `session_transport` 记录失败预算和冷却，取五分钟与上游等待时间的较大值；只允许新请求恢复。426 沿用会话降级，1009 不污染后续请求，强制 WS 续接不改走 HTTP。 | `repeated_websocket_failures_exhaust_budget_then_use_http_and_report_http_failure`、`websocket_upgrade_required_immediately_enables_session_http_fallback`、`generate_compat`。 |
| `9816a79` | `client_sse` 通过 `WebSocketProjection` 临时转移大字段，在 `Drop` 归还原项和被裁掉的前缀。隐私改写路径保留完整原文，自动 Git 上下文可能修改输入，故不移动该输入。保留 Chat 回填及 ID 一致性校验。 | `transport/websocket/continuation` 核对真实增量与回退完整正文；`history` 核对异常、工具与加密历史。 |
| `1f06518` | `transport/protocol/timing` 按响应身份独立解析 API 开销、引擎、模型首字、模型生成、可见前推理。`provider/observation` 经既有 `provider_observation_json.upstreamTimingMetrics` 落库；用量列表、详情 SQL、映射、Admin、API、`views/usage/utils/records` 同步读出。保留非负小数及零，歧义和缺项不猜测，TPS 不变。 | `provider/contract/timing`、`postgres/observability/timing`、Admin/API 及 `usage-performance.test.mjs`。本地无官方独立 `key_usage` 逐请求页；密钥聚合不伪造单次耗时。不复制官方 `0060` 迁移或改旧迁移校验。 |
| `c227acf` #908 | `openai/images/http`、`endpoint` 经原生 Provider 的 `execution`、`client_json`、`images` 获取 JSON 或 SSE。API `images/stream` 首次交付前确认提交，保留原生帧，不额外合成 DONE。JSON 完整结算，SSE 截断、错误或断开不重发。仅生图 `stream:true` 协商，编辑仍走原链。`modelAccess` 补齐 2.6、2.5 的 Sunburst/Flare 和 2，保留原有 1.5 可选。 | `provider/contract/images`、`openai/images/stream` 覆盖分块预览、完成用量、JSON、首帧前错误和断开释放。沿用 `PendingExecution` 和原生事件，不引入插件中间件或上游 Key 账号分支。 |
| `6c02d80` | 三平台配置、Key 覆盖、预览及下游请求头按下节接入；平台识别与系统提示词仍归各 Provider。 | 平台头、配置、预览、Live 和浏览器回归。 |
| `302fef8` | 账号列 `groups` 通过 `useAccountsQuery`、Admin 排序枚举进入 `admin_queries`，按规范化分组名数组先排序再分页，以创建时间和 ID 稳定打平。分组排序时不假设局部替换后仍有序。 | `postgres/provider_accounts/plan_filters`、账号 API、`account-table-layout.test.mjs`。 |
| `59ecf76` | 列表按页关联业务代理，详情按同一摘要结构返回；`AccountProxyCell` 和共用地区工具区分代理池、停用、未测、位置及有效出口。桌面列默认隐藏，可保存；移动展开显示。停用仍保留绑定、业务使用部署默认；不把维护出口当业务出口。 | `postgres/proxies`、Admin/API 账号夹具、`proxy-location.test.mjs`、`upstream-v3660.mjs`。不改变账号共享绑定、隧道默认、维护失败处理和调度。 |
| `6d6d6b6` | `response_control` 捕获当前连接和中断策略；`websocket/{forward,interrupt}` 从创建事件跟踪响应。不可中断只返回对应控制失败，不吞当前响应、不重排下一项、不把旧控制发往新连接。原生 Codex 默认转发，拒绝策略单独验证。 | `captured_binding_never_redirects_old_control_to_a_replacement`、`unavailable_interrupt_keeps_response_and_queued_requests_in_order`、迟到及重复中断用例。 |
| `f157dbf` | OAuth HTTP 与 WS 最终出站只移除输入项及其 `content` / `output` 部件上的 `prompt_cache_breakpoint`；工具实参、嵌套扩展、原始历史保留。 | `cache_breakpoints_are_omitted_only_at_codex_oauth_input_boundaries`、WS 增量恢复。 |
| `78bf2ec`、`f19b3c6` | 核对官方版本、更新说明和通道指针；保留本仓版本、发布源、构建资产及发布权限。 | 不把官方 RC 标成 NewCPR 发布，不运行发布、标签或部署流程。 |

## 客户端身份

- `settings` 的 OpenAI 出站配置与通用 `RequestProfileCard`、单个及批量 Key 编辑共享
  Provider 画像协议。`passthroughConfiguration` 表示可选能力，不改原有默认、固定、
  `custom-auto-version` 和继承关系。仪表盘按 `version_policy` 显示透传，不展示某次请求的 UA。
- OpenAI `profile/{identity,selection}` 区分全局和 Key 专属字段。继承时由 Core 合并只读快照；
  全局拒绝 `installationSeed`，独立或继承 Key 保留自己的种子。`headers`、HTTP、WS、Live
  只放行实际提供的 `User-Agent`、`originator`、`version`，Git 上下文保持所送版本；
  认证、Cookie、安装身份、账号、代理和会话所有权不随入站头转移。
- xAI `profile`、`inference`、`stream`、`headers` 和 AGY `profile`、`execution`、
  `client`、`pool`、`headers` 按平台许可字段投影，缺项不生成。AGY 的系统提示词不因切换被丢弃。
  后台无下游请求时走默认协议画像，不拿某个 Key 的身份。xAI 静态配置不接受开启透传；
  已发布的请求快照保留该模式，不因序列化丢失。
- 对应测试：`passthrough_key_previews_keep_seed_without_changing_global_identity`、
  三平台 `transport` / `provider`、API `compact`、`responses`、`live/websocket`，
  前端 `outbound-user-agent`、`native-platform-settings`、`wire-profile-card`、`upstream-v3660`。

## UI 子模块

本仓用内置组件，故不换上游包或锁文件。29 条路径按用途处理：

- `form` 上下文、组合函数和组件接入 `BaseForm`，按钮、图标按钮、单选、复选、
  分段、开关、滑杆、输入、数字、标签、多行、颜色、图标和选择器继承禁用；
  显式 `false` 可覆盖。同步选择器逻辑、输入样式和主题颜色。开关滑块相对实际轨道定位。
- 上游表单、输入、开关、材质测试对照内置控件与 `upstream-v3660.mjs`，
  验证动态禁用、弹层收起、暗亮主题、移动宽度及非整数缩放。
  本地没有上游 DatePicker 三个文件的同类组件或 playground 两个展示入口，不增加第二套组件库。

## 本地复查

- 首轮 API 用例发现新增图片流文件未登记在结构清单中，且 Compact 和 Responses
  的旧预期在入站就移除了 UA。更新源与测试镜像清单，验证多值原字节可供 Provider
  选择，仍排除客户端 IP 与安装标识。日志阻塞用例补齐普通 API 和 WS，实际发出四类请求。
- `passthrough_key_previews_keep_seed_without_changing_global_identity` 复现已合法保存的
  Key 在预览时误走全局校验。预览改用 Key 解析器；全局仍拒绝种子，混用透传和自定义字段仍报错。
- `image_stream_allows_separate_completion_frames_before_done` 复现适配时额外拒绝了第二个
  合法完成帧。恢复官方逐帧处理，保留所有原始帧；只在上游确实报告用量时生成计量事实。
- WebKit 非整数缩放下复现开关滑块越界，修正定位后重新验证。出站设置独立测试页加载
  应用语言包；平台设置测试补齐当前接口的额度权重，校验保存其他设置不覆盖周权重。

## 隔离验证

使用指定测试机的临时容器、PostgreSQL 18 和 Redis 8。上游 HTTP、SSE、WS 使用本地
回环或模拟服务，前端使用模拟管理接口；没有向真实上游发送业务请求或调用付费生图。
各包按完整套件结果计数，单独复现、子进程及定向复测不重复计入。

| 范围 | 结果 |
| --- | --- |
| 核心与数据 | Admin 612、Core 663、Protocol 219、Store 828 项通过，包括分页、代理摘要、用量读写与历史兼容。 |
| 路由与宿主 | API 723、Host 173 项通过。仓库原本忽略的在线下载 Mihomo 内核用例未运行。 |
| OpenAI | 修复后重新编译，120 项单元、1,522 项集成通过，零过滤。单独复跑的两条修复前失败用例也通过。 |
| 其他平台 | Antigravity 175、xAI 369 项通过。 |
| Rust 合计 | 九包 `--lib --test main` 共 5,404 项通过，1 项忽略，零失败。首轮保留未改动包的完整结果；API、Host、xAI、OpenAI 用更新后的完整结果替换。九包 `clippy --no-deps --all-targets --all-features -- -D warnings` 及变更 Rust 文件 `rustfmt --check` 通过。 |
| 前端 | ESLint、类型检查、Vite 构建通过，单元测试 861 项通过，无跳过。 |
| 浏览器 | `upstream-v3660` 在 Chromium、WebKit 各跑明暗两色和 1280、390 两档宽度。`outbound-user-agent`、`native-platform-settings`、`upstream-v3602`、`wire-profile-card` 均通过；包含保存、刷新、草稿切换与窄屏交互。 |
| 账号列表 | `account-mobile-cards` 补齐模拟额度窗口的 `localUsage` 与预测能力后通过，验证桌面默认隐藏、勾选与刷新回读、移动详情、分组排序请求及原有布局。该文件追加检查后单独复跑 ESLint 通过。 |

最终前后端源码与隔离测试副本按文件校验一致。本轮不涉及提交、发布、部署或生产环境验证。

## 复查后的修订

上表是首次移植时的结果。以下修订不以首轮测试代替回归。

- `9816a79` 要求 WS 组帧避免复制大字段并恢复原文。NewCPR 的加密历史恢复在首发前
  保留了第二个请求引用，实测会触发写时复制，强制 HTTP 也受影响。`ColdResponse`
  只持有执行上下文，`encrypted_history` 让首个 `cold_response_stream_once` 独占借用
  请求。保留已知无效历史过滤、同账号单次恢复、交付后禁止重放和成功后才记忆的限制。
  `native_encrypted_history` 比较大输入首发分配并覆盖 HTTP、WS、取消和拒绝。
- `59ecf76` 只约定代理摘要与可选列。NewCPR 没绑定普通代理不代表没有 IPv6 策略。
  `admin_queries` 分页后与 `admin_adapter` 详情均在原查询内读账号覆盖和全局默认，
  经 Admin 目录和 API `effectiveEgressMode` 传给 `AccountProxyCell`。只展示策略，
  不泄露或预测具体源地址。旧接口缺失该字段时不推断 Codex 直连。保留代理池优先、
  禁用代理显示部署默认的现有规则。覆盖 `postgres/egress`、`account-mobile-cards`
  和 `upstream-v3660`。
- `6c02d80` 官方整页保存画像，本仓还支持独立存储 OpenAI UA。`postgres/native_settings`
  明确要求独立保存使旧设置版本失效。保留数据库条件写入；独立卡片保存成功后，
  `useSettingsForm` 在整页写入前回读，只有除 OpenAI 画像和版本时间外的基线未改变，
  才使用回读版本。并发冲突不提交、不丢草稿。覆盖 `runtime-settings`、`native-platform-settings`。
- `c227acf` 和上游 `docs/api.md` 要求完整图片 JSON 按原字节交付。上游代码也会将
  内容损坏的 2xx 回包记作完成，和本仓图片错误不得成功或重发的约定不符。`provider/images`
  在生成或编辑的 JSON 分支解析外层，不解码图片，不要求 `usage`。无效正文按协议失败，
  显式错误文档沿原生上游错误通道处理，两种情况都禁止重发。普通错误保留状态与正文；
  `server_is_overloaded` 和 `slow_down` 继续按官方 `capacity_error_for_client` 返回
  503 和 `server_error`。其他端点、非 2xx 上游拒绝及 SSE 完成事件仍走原路径。
  覆盖 `provider/contract/images` 和 `openai/images/stream`。

### 修订回归

- 指定隔离环境中，Admin 612、API 723、Store 828、OpenAI 1,645，四包
  `--lib --test main` 共 3,808 项通过，无失败或忽略。随后仅改图片网关测试夹具并新增
  普通错误与容量错误对照用例，重跑 `openai::images` 15 项全通过。去重后 3,809 项。
  四包 `clippy --no-deps --lib --tests -- -D warnings` 和修订文件 `rustfmt --check` 通过。
- 前端单元测试 862 项、类型检查、构建及修改文件 ESLint 通过。Chromium 和 WebKit
  验证平台设置保存、代理列和明暗色宽窄布局；Chromium 另验移动账号详情和独立 UA 卡片。
  前后端测试副本与工作树按文件核对一致。未访问生产环境或真实业务上游。
