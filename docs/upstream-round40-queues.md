# 第 40 轮：实时队列、额度纠偏与 Responses 交付

承接[第 39 轮](upstream-round39-subscription.md)。官方 CPR 从
`6d75af3668e61ade555fcf8a459a7a4a48469160` 至 `11fd864f082d5ef0b3b12e5408a453e32645cf06`，
18 笔提交、120 个路径。`modules/ui` 均为 `e4567895fdb2e9e06d13e39d1f7d4f22e04594a6`。
NewCPR 工作分支 `codex/round40-cpr` 从 `origin/main` 分出，共同基线为
`5741906ffa39f037bc469d705c7df662875cd813`，与上次部署源码
`b1658c0827cc4f53234b8f0d6174ed8ea8e11c26` 同树。本轮没有数据库迁移。

## 接入与差异

| 官方提交 | NewCPR 调用路径及边界 |
| --- | --- |
| `add445df` #1027 | OpenAI `websocket/coordinator` 初始化续接状态，`continuation` 分开记录上一终态 ID 与失败后能否保留连接。本仓支持拼接事件，因此在 `exchange/stream` 逐条过滤旧回执，先于首帧判定和 `reduce_websocket_event`。API `responses/websocket/forward` 和 `protocol` 在前导后仍采用明确的客户端错误、状态、关联 ID 及等待头，其他流内错误保留网关映射。没有增加换号或重试次数。 |
| `b46a68f0` #1028 | Store 的 `postgres/observability/analytics` 从 `accounts` 调用 `account_windows`，按账号、起止时间和原序号批量聚合；复用 `query` 和 `contributions` 的投影、源记录、跨界修正、待处理变更及导入用量逻辑。保留本仓恢复数据合并和错误类型，不改计价和利润公式。 |
| `c4e04ffa` #1029 | OpenAI `credential/quota/mod.rs` 每条被动反馈先比对通用周窗，冲突重读后重判。`snapshot` 优先使用已有窗口的重置时间，即使缺百分比；缺窗再查排班读数。回退超过 60 秒时跳过整组通用事实和关联元数据，独立具名桶仍进库，主动查询仍可校正。保留本仓同长主副周窗独立进度、单窗换槽和点数证据。仅有套餐且无存量额度时等待同批首个有效窗口。 |
| `40123298` #1031 | `POST /api/admin/queues` 经原管理会话、`AdminJson`、Observability 用例和 `QueueStore` 读取合计 1 至 200 个账号和 Key。`bundle` 共享实际准入及选号仓库；`redis/queues` 按 Redis 时钟批量读取未过期租约和等待票。普通池额外汇总 xAI、Antigravity 的本地等待，预留池独立；Key 复用本地等待队列与 `active_counts`。不回收或唤醒，失败字段返回 `null` 而非零。不含插件调度写入、集群订阅或质量检测池。 |
| `b43ae7ea` #1033、`90e71245` | 按后一笔限定范围：`gateway-protocol` 统一识别两种模型 ETag，Provider `response_meta` 与握手仍内部使用。API 只在 Responses 的 HTTP JSON、SSE、WS 成功与失败出口和元数据事件中过滤；普通错误也遵循原可转发头规则。Chat 和 Live 不移除同名头。PG 修订队列测试在占满连接前读取动态基准，避免依赖服务器响应速度。 |
| `dd001fe4` | `responses/ingress` 仅用可信范围内的正文长度提示控制未压缩缓冲增长；`compat/request` 移动原字符串。`client_sse` 与 WS 帧编码共用 `protocol/responses`，依据最终出站字段估算容量。保留原解压限制、增量裁剪和 JSON 编码。 |
| `7e60d397` | Linux x86_64、aarch64 网关启用 jemalloc；GNU 目标编译参数接入 Dockerfile、独立二进制 action、CI 镜像脚本和变更检测。本仓没有上游 `services.app-runtime` 配置桥，进程级覆盖见[构建说明](../deploy/README.md#应用空闲内存回收)。不改部署拓扑、蓝绿排空时限或运行配置。 |
| `ef176c75`、`3b0bb4e3` | 将先找最早偏差、按实际调用方评估兼容性、实施与复查用同一标准纳入[合并清单](upstream-integration-checklist.md)。已有透明转发和证据要求继续使用，不复制上游专用工作流。 |

**前端为本仓补充接入**。`useAccountConcurrency` 复用弹窗五秒刷新周期与取消信号，
普通和 Guardian 预留展示各自读数，质量检测只查原明细。计数请求跨过下一轮刷新时，
隐藏旧值并继续等同一个请求，明细照常刷新。切换账号、并发池、隐藏或关闭时才取消。
`useKeyQueues` 按当前页分批查询，
支持手动刷新，切页、隐藏标签页或隐藏并发列时取消旧查询，不在后台持续轮询。
桌面保留并发上限和 RPM，移动端在名称下补充实时读数。计数不可用时显示未知。
不同池独立采样，进程内等待只代表当前实例，不代表蓝绿交接时两个实例的合计。

**旧进度**：显式 `reset_at: null` 是有效字段；旧版缺此字段的排班进度不参与累计，
保留额度快照和访问结论，下一次有效周读数重建基线。完全没有进度键的原始快照仍可作基线。
交接期若旧实例最终写回旧格式，该笔进度也按此规则处理。

**复查修正**：本仓允许同长主副周窗交替缺报，不能用单窗展示键比较两个窗口。
防倒退和排班共用时长、槽位匹配，前后都只有一个该时长的窗口时才允许跨槽承接。
只有重置时间的窗口也参与匹配，但不借用另一窗的用量。现有读数无法还原边界时，
用额度文档内的可选 `_cpr_weekly_resets` 保留边界，不补入展示或排序。
主动、被动采集共用排班记录逻辑；只有被动回执做倒退检查。损坏的私有读数仍按原解析错误处理，
与旧版缺少重置字段的进度区分。

## 排除

- `24619ad0` #1016 属插件 SDK 的订阅读取。官方将空订阅判定移到 API 以便传递原对象。
  本仓无此消费者，原 Transport 已对无套餐且无有效结束时间的订阅返回空值，不新增插件端口。
- `ebdc57ca` #1019、`e3fddbff` #1021 属多节点中继 mTLS 及证书轮换，不是单机蓝绿切换。
  `df0549ec` #1032 属插件请求绑定编辑器，不恢复插件菜单、加载器、专用接口或语言包。
- `85a9ab52`、`0d0941ab`、`7b3103f7`、`11fd864f` 为官方 `3.70.1-rc.3`、`3.70.1-rc.4`
  版本及发布渠道记录，不替换本仓版本、发行源或下载资产。

## 验证范围

六核隔离环境，模拟账号和上游。使用 `cargo test --offline --locked --config apps/gateway/jemalloc.toml`
分批跑定向回归，按测试目标和用例名去重，首轮共 516 项通过：网关应用 21、Admin 44、
API 187、Core 7、Store 18、OpenAI 239。Store 使用临时 PostgreSQL 和 Redis。
六个包的 `cargo clippy`（`--lib --test main -- -D warnings`）和变更文件 `rustfmt --check` 通过。

- 旧实现的 `late_weekly_feedback_after_an_early_reset`、`weekly_progress_restarts_without_a_saved_reset`
  先失败，移植后通过，覆盖同批反馈、并发重读、60/61 秒、重启与独立具名桶。
  适配中补测 `weekly_reset_without_a_usage_percentage` 和 `first_plan_only_observation`，
  分别复现了接受旧周期、首次仅套餐时报错；按原始窗口边界和官方首窗规则修正后通过。
- 复查时新增或扩展的 6 条周窗回归均先失败后通过：同长双窗交替缺报、仅有重置时间后
  短窗覆盖并重启、同长缺比例窗不能借用另一窗的基线、主动校正换槽后接续、
  旧进度遇到无重置时间的读数、损坏的历史读数拒绝覆盖。主动校正用回环 `/usage`
  把重置时间调早一天，拒绝比新边界还早 61 秒的满额回执，接受 18% 新读数并确认日耗 8%。
  修正后重跑 `provider-openai --lib --test main -- quota`，8 项单元测试、223 项集成测试
  通过，包含上述 6 条和请求续接，不与首轮相加。
- `continuation_full_client_replay_selects_another_account` 核对真实回环 WS 的增量输入、单帧迟到回执与错误交付；
  `response_controls_use_the_original_socket` 复核拼接消息中旧回执被忽略、当前回执仍交付；
  `explicit_recovery_after_created` 检查前导后的错误状态、重试及关联 ID。
  `response_metadata_hides_only_refresh_hints`、`buffered_response_preserves_long_model_names`、
  `delivery_parity`、`live_success_preserves_model_refresh_headers` 及内部模型目录测试共同核对过滤范围。
  `string_and_message_inputs_keep_wire_identity_affinity_and_cache` 对照 HTTP 与 WS 出站请求；
  `transport::websocket::continuation` 验证增量上传和完整输入回退。
- `usage_projection` 核对相同模型跨账号、重叠区间、跨边界、未投影变更与导入用量。
  `full_revision_backlog` 和 `blocked_revision_readers` 检查积压、取消与恢复。
  Admin 的 `account_cumulative_costs_should_remain_independent_of_window_usage` 单独验证累计费用不随窗口变化。
- `pools_have_independent_execution_waiting_and_ordinary_observation` 和 `monitor_reads_live_key_leases_without_mutation_and_observes_release`
  直接比对等待票、有效租约、空队列、重复 ID 和释放；`queue_pressure` 检查只读查询不推进轮换。
  API 的 `live_queues_require_admin_and_reject_invalid_or_unbounded_queries` 覆盖鉴权、参数、数量边界和空值。
  新模块曾遗漏在 `gateway-api` 源码清单中，补登记后 `source_tree_should_match_frozen_machine_manifest`
  与测试目录镜像检查通过，没有放宽目录规则。

前端类型、变更文件 ESLint、构建和 892 项单测通过（含复查新增的跨轮慢计数回归）；
`post-v3291`、`table-sort` 在 1440、390、320px 检查并发详情分页、切池、队列刷新、读数可见性与排序。
`key-queues` 覆盖 201 个 Key 分批、翻页取消、迟到结果、隐藏页和读数不可用。移动端修正名称区域
伸入固定操作列的问题，保留原操作和溢出提示。
CI 构建脚本 3 项、部署脚本 26 项、工作流 10 项（277 个断言）通过。未制作正式发行镜像，
未在 ARM 或真实上游、生产流量、蓝绿交接环境做实测。

独立抽取基线与本轮编码函数，在 Linux x86_64 用相同输入逐字节比对。单个 1,443,231 字节的
转义文本请求重复 160 次，缓冲容量从 2,097,152 降到 1,558,359 字节。另用 4 个线程、
2 核上限、每轮 576 次混合尺寸编码，停流 500 毫秒后采样。交错两轮的旧版系统分配器峰值
54,008 KiB，停流后 10,212–10,344 KiB；新版 jemalloc 峰值 67,128–69,800 KiB，
停流后 11,692–11,800 KiB。新版编码搭配系统分配器单次峰值 54,052 KiB。
这只说明编码缓冲缩小，不代表网关常驻内存降低。上线需另测完整请求下的 RSS、CPU 与延迟。
