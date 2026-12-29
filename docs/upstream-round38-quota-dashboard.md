# 第 38 轮：额度恢复、并发观测与仪表盘分位数

承接[第 37 轮](upstream-round37-progress-tracks.md)。官方 CPR
`e11c7f26bdbd3449b05d4ac3c57471c714783c3e` 至 `363f8dd8240e45a307f595ad5d9f573325b1dba6`，
8 笔、61 个路径。UI 子仓未变，仍为 `e4567895fdb2e9e06d13e39d1f7d4f22e04594a6`。
NewCPR 工作基线与合并前部署基线均为 `f805a66ce89a99a683648bc9088a015626128ccf`。

## 接入与差异

| 官方提交 | NewCPR 处理 |
| --- | --- |
| `0d588dc6` 开发与回复规则 | 将简短追问的任务承接、开发与发布权限区分、按原问题所在讨论串回复纳入本仓合并指南。保留既有发布、隐私及验证要求，不复制另一套技能。 |
| `6e7b7729` #1013 套餐变化 | 手动与后台刷新共用 `persist_fetched_quota` 和 `reconcile_refresh`。保存耗尽时的已知套餐，排除别名、泛称与其细分名互换。新套餐明确放行、至少一个通用窗口且全部用量已知未满才可提前恢复。只有套餐名时保留原基线；再次被拒则按新套餐复核。保留已确认窗口全部到期后的放行、旧记录兼容、本仓微秒去重、点数和周重置证据。 |
| `1bb546bc` #1014 插件连接 | 按既有范围排除插件 Runtime、SDK 和专用 Host 收发。Host HTTP 满载让出一次调度是为了等待插件 WS 接收任务释放许可，大小信息供插件回调使用。内置 Codex 走 Provider 自有传输和租约，不套用插件消息上限、排队或续接行为。 |
| `e394da75` 仪表盘 | `AnalyticsSnapshot::dashboard_metrics` 与用量洞察共用 `selected_trend`，从分布合并区间指标，已有精确分位时回读完整区间。`PgObservabilityRepository`、Admin 适配与缓存、`dashboard_summary` 和 `dashboard_trend` 向同一趋势构造器提供区间值和分桶。API 汇总按性能卡精度格式化，原始点不舍入。保留本仓准入、选账号等待、容量、费用覆盖、独立的昨日查询和历史总计。 |
| `c29cf402` 并发额度 | 主动刷新和 HTTP、WS 被动观测均比较文档与访问版本。只有 `ObserveAccess` 可补写早于文档但晚于通用桶与访问结论的通用观测，不倒退具名桶、活动源、套餐或点数。冲突仅重读同一 Provider 和凭据版本的账号，不重复上游请求。分次上报逐条保留上限证据，整批只写一次，保留本仓周进度、真实使用、提前清零和 `PreserveAccess` 语义。 |
| `c29cf402` 设置和预热 | `PreparedQuotaPause` 和 `QuotaPauseDecision` 携带访问时间。PostgreSQL 额度提交、非空设置保存和预热更新核对访问版本，过期写入返回冲突；清空设置不依赖额度读数。全局 Cron 跳过暂停账号，桶级预热仍按原策略执行。 |
| `dcf9dc82` 整池耗尽 | 不再以本地暂停提前剔除耗尽诊断候选。仅暂停不算上游耗尽；在授权范围内均已耗尽时，经 Provider、Core 到 HTTP 初始响应与 WS 错误帧报告 429，SSE 已保活则在流内报告；有完整重置证据才提示重试时间。保留代理排除、严格子线程有界等待、质量复测和取得租约后的资格复核。普通透支不能越过本地上限。 |
| `03321344`、`363f8dd8` 预发布 | 仅是官方版本、说明及通道推进；不把 NewCPR 版本、索引或制品来源改成官方 `3.70.1-rc.2`。 |

## 验证

- 在六核隔离环境为原版生产代码接入新回归。Core 透支叠加暂停及 Provider 的套餐恢复、
  部分窗口、在途更新、并发设置、迟到观测、全局预热和整池耗尽共 10 项先失败，接入后通过。
- 本地读时钟独立：`openai_admin_projects_free_plan_from_cached_quota_when_account_claims_omit_it`
  用相隔 30 秒的窗口与文档复现保存时误取旧版本。仅保存上限的 `read_quotas` 从同一次读取取文档版本；
  账号展示、入池和对等查询仍取窗口时间，旧凭据版本仍拒绝。`quota_merge_can_only_replace_the_snapshot_it_read`
  验证 PostgreSQL 同文档时间补写、旧访问版本被拒和最新版本保存成功。
- `metadata_only_observation_does_not_refresh_quota_window_age` 与
  `delayed_refresh_keeps_the_window_time_when_only_metadata_arrived_first` 分别复现被动和主动更新
  晚于元数据提交时借用了较新的文档时间。`with_merged_clock` 在内存和持久化文档使用一致的窗口时间，
  取既有与本轮窗口采集时间的较新值，不回退较新的具名窗口，也不把点数或套餐当作窗口读数。
- `selector_should_escape_a_quota_exhausted_affinity_account` 覆盖耗尽、透支通过及同时本地暂停。
  Core 已拒绝暂停账号，但会话偏好误报 `hard_unavailable`，故与 Core 同步判断并保留 `quota_exhausted`。
- `weekly_cutoff_uses_capture_time_even_in_a_partial_buffered_batch` 复现逐条解析时中间无效占位中断整批。
  允许后续同桶替换无效占位，仍以采集时刻保留有效周读数；`malformed_final_window_rejects_the_whole_passive_write`
  验证最终文档仍无效时不写入。
- `dashboard_matches_usage_percentiles_across_full_and_partial_buckets` 在 PostgreSQL
  写入 20 个快请求、一个空桶和末段 1 个慢请求，核对整段与各桶的首字和总耗时 P95、
  吞吐 P50、费用覆盖与用量洞察一致。`dashboard_latency_uses_range_metrics_and_preserves_each_bucket`
  和 `dashboard_latency_formats_summary_without_rounding_the_series` 核对两入口及展示精度。
- OVH 六核隔离环境首轮网关 17、API 69、Store 125 项通过。修正后的 Admin 156、
  Core 56、OpenAI 341 项通过，覆盖乱序时间、严格子线程等待、队列释放、透支开关、
  在途周上限和全池耗尽。五个受影响模块的 Clippy（含测试，警告视为错误）和变更文件 rustfmt 通过。
- 追加网关、API 和存储定向复测 47 项通过，含 PostgreSQL 设置冲突和 Redis 的排队、提升、
  快速准入、队列压力。`only_future_pool_resets_produce_retry_hints`、
  `exhausted_pool_keeps_the_reset_hint_after_sse_keepalive` 和
  `account_selection_errors_distinguish_quota_from_websocket_requirements` 分别验证 HTTP、保活后 SSE 和 WS。
- 前端单测 889 项通过，无跳过。Chromium 运行 `codex-quota-overdraft.mjs` 核对桌面与手机
  的设置回填、账号状态与清除；`upstream-v3700.mjs` 在 1280、390、320px 两种密度下核对同组进度条。
- 不改前端源码、依赖、数据库结构、计价或发布配置。外部服务使用模拟响应，不连接真实账号或生产流量。
