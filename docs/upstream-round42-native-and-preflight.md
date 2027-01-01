# 第 42 轮：原生请求、用量与更新预检

上次官方基线 `f2e8ce60f9b27033a5858423904abf32588dac28`，本次固定至
`d12996de41533477f3e3348286bc0fe326a7a908`（26 笔，含 `3.72.0-rc.2` 通道更新）。
NewCPR `codex/round42-cpr` 的起点和本轮开始时的部署源码均为
`fdbe725bdc0636b74cd88df1e62d508effcdbaf8`（`v3.83.0`）。
本轮未改版本、发行通道、数据库迁移文件、生产配置或部署策略。

## 差异账

| 官方提交 | 判定与实际接入 |
| --- | --- |
| `190e5f2b` | 拆分核对 #1046。Core `concurrency` 和 `engine/capacity_wait` 使用可控单调时钟；`engine/retry` 只在本次未发送、请求未曾发送且允许重放时考虑准备恢复，换账号受剩余路由次数、固定账号与换号预算约束。保留原生连接回退、Guardian、续接和账号归属。NewCPR 已有首次排队起算的共享等待预算，OpenAI `credential/selector/capacity_wait` 沿用账号重验、取消、并发/间隔/RPM、严格/优先和游标争用处理；不移植插件评分、独立 Provider、任务、SDK、RPC、插件计费和上游 Key。 |
| `63c74852`、`3468a45f` | README、徽章及关联示例按两端内容核对；不在本仓文档中承诺未引入的插件能力，也不更换本仓徽章、语言或发布地址。 |
| `6cf3a197` | 仅为插件 WebSocket 端点把 101 纳入完成口径。本仓原生 WS 以每次响应的交付情况判定，握手不是一次完成的推理。 |
| `87485ee9` | 原生用量页由 `queries/usage` 调 `analytics/counts` 按状态从刻钟汇总、边界事实和同快照变更定位，补回恢复记录。NewCPR 的“全部”保留未交付的执行审计，按具体错误来源仍读正文；不引入插件数据隔离条件，保留本地 Key 限流统计。 |
| `af963c57` | `engine/coordinator` 先接收同一已验证事件的全部身份、用量和费用，再异步标记发送，取消前已推进内存发送水位。纯观察和非法事件不推进；保留本仓跟踪、交接检查点和结算。 |
| `586440bd` | `redis/client_admission` 对领取、续租共用毫秒换算，零及不足一毫秒的租约不提交到 Redis，不空扣 RPM。 |
| `2cf13a49` | [原生基准](../backend/benchmarks/README.md)复用本仓锁文件与测试端口，覆盖路由、数据库、HTTP、SSE、WS，提供分位数、交替对照和重复批次。不是官方整套容器压测；不含插件、并发负载、生产账本或跨批次单进程资源曲线。 |
| `77207422`、`b77c3b66`、`40eead32`、`1cb68287`、`9fc7ccdf`、`d4eab9cf` | CLI、插件 API 发布兼容检查、插件运行时装配、stdio 优先级/基准和回调文档均依赖未启用的插件链路，不改变原生流式交付。 |
| `51335686` | 代理删除从 PostgreSQL 事务到管理端批量结果区分导入占用、关联快照改变、代理已修改或删除和残留引用。删除失败先回滚解绑，内部保留错误来源。沿用账号级解绑、批量部分成功发布和分组关联提示；停用提示区分业务默认出口与独立维护出口，不修改出口策略。不接入插件管理资源。 |
| `73637151`、`67a40bfb` | #1048 维护巡检针对 Mesh 中继，#1049 针对集群空 Redis 恢复选主。本仓单机启动和蓝绿脚本排除集群；不增加节点、选主或恢复开关，保留 120 秒排空和相同迁移历史要求。 |
| `e8e9c43a` | `/v1/messages/count_tokens` 经 `ModelCapabilities` 到 Codex OAuth `provider/count`，沿用账号授权、提示词重写与协议校验。使用 o200k 本地估算，有界阻塞任务支持取消和截止；不向推理端发请求，不开放 Messages 生成、通用计数或要求原生协议的请求。选择器的 `LocalCount` 不领取一次性点数探测，只有真实推理能返回探测证据。 |
| `2350c4fd` | `usage_cost_source` 区分成功无价计数与缺价，贯通源查询、Worker、汇总、账号窗口、Key/模型、明细、额度学习和预测。已有实际费用仍优先。NewCPR 的 Key 用量输出由 `analytics/key_usage` 组装，零请求或全免费为零，混有缺价不冒充全免费；没有官方插件通用统计接口。已入桶的历史汇总沿用原归类，源表和新投影使用新规则。不重写历史账本、定价、Fast 倍率或保本价。 |
| `d41e0bcc` | OpenAI 代理握手测试在准备阶段冻结 Tokio 时钟，隔离分支取消预算，保留真实超时保护；未放宽生产超时。 |
| `1e701054`、`88a8a620`、`3ba32a0b`、`d12996de` | 两次候选版及发布通道更新只作溯源。NewCPR 使用自己的版本、通道与资产。 |
| `2bbb4e6e` | `release.yml` 调用 `migration-manifest.rb` 回放冻结 SQL；`package_release.py` 为每个平台绑定版本和二进制摘要。Host 完成下载校验、解包后，经 Admin 到 `PgMigrationStore` 在只读快照核对历史及待改对象，再替换文件。管理端更新弹窗保留最近失败版本、时间和错误。当前 131 份迁移到 133，历史空位 59、92 按真实清单核对，不补号；未来新增按顺序追加。仅编译时登记的修复可随目标迁移在事务内运行，当前无修复脚本。不执行清单提供的 SQL。独立二进制更新要求安装包有清单，旧包缺清单会停止；镜像部署不走此入口。 |
| `2ebe6470` | 将实现与审查共用行为依据、首个偏离点、版本组合和验收边界并入[合并清单](upstream-integration-checklist.md)，不引入其他工作流或重复门禁。 |

### 迁移历史的适配

官方 `0069_plugin_providers.sql` 的视图列顺序修正不适用于本仓 `0069_usage_history_and_indexes.sql`。
本仓仅按已冻结的实际迁移编号核对前缀。`connect_standalone` 的蓝绿交接仍走 `exact_history`；
普通启动及完整迁移保留 `fresh_install` 标识和会话锁，按官方 `full` 的顺序，先核验前缀再执行待办。
隔离库中模拟已经执行到 133、只丢失 112 的情况，旧路径会重跑 112 并重置显式设置的地区。
修正后同一输入拒绝执行，地区设置不变；这与清单本身没有 59、92 不同。
`full_migration_refuses_history_gap_before_replaying_settings_defaults` 和
`connect_and_migrate_should_apply_all_migrations_once_and_reopen_cleanly` 分别验证异常历史拦截及正常建库、重开保留设置。

### 复查与修复

以下差异以本轮固定官方源码核对，故障在修复前的 NewCPR 合并版用合成请求复现。

- `af963c57` 处理了首次写发送状态被取消的时序。更早一步，`ProviderStream` 等待账号保护反馈时已持有通过校验的终态，取消会丢弃整批用量和费用。测试中同一响应正常结算 25 个费用单位，取消时却结算 0。现将原事件与反馈写入分开保存；正常交付或中断结算只接收一次计量，后者不提交成功终态、身份或续接状态。保留原反馈时限、费用来源优先级和重放规则。
- `e8e9c43a` 的本地计数仍使用普通 `ProviderStream::new` 和凭据版本。接入通用账号保护后，未访问上游的计数会回写成功。仅 Codex 本地计数改为 `ProviderStream::local`，不启用上游错误保护反馈；选号、凭据版本、并发、RPM 和实际访问上游的计数保持原样。协议规范同步取消旧的本地计数禁令，不开放 Messages 生成。
- `2350c4fd` 的费用分类已进入详情，但列表未提供 `costCoverage`，本地计数筛选返回 400。列表与详情现共用费用分类；页面优先显示实际金额，仅明确免费时显示“不计费”，未知费用仍为占位符。`local_tokenizer` 只在上游传输筛选中显示为“本地计数”，不改变客户端传输枚举、原始诊断字段或历史汇总。

## 验证

仅在 OVH 六核隔离测试环境使用合成账号、请求和数据，不接入真实上游或生产。

### 复查修复后

后端定向回归 279 项通过（API 18、Core 236、PostgreSQL/Redis 14、OpenAI 5、AGY 6），不与初次合并或中间复测累加。
前端 894 项单测、类型检查、改动文件 lint、生产构建及 Chromium 桌面与手机宽度回归通过。

| 场景 | 验收结果 |
| --- | --- |
| 保护反馈中断 | `cancelling_during_protection_feedback_keeps_validated_terminal_metering_once` 验证立即成功、反馈超时后成功、取消和下游交付失败。每次只结算一次，保留 7 个 Token；有上游费用时取 40 而非估算 25，取消和交付失败仍分别为 `Cancelled`、`Incomplete`。 |
| 本地与上游计数 | `oauth_messages_count_locally_without_billable_usage` 确认本地计数无上游请求、无保护成功反馈。`local_count_between_failures_preserves_the_protection_threshold` 验证阈值为 2 时，两次失败之间插入本地计数仍触发保护，插入上游成功则不触发。另测 AGY 原生计数、取消及错误返回。 |
| 列表、筛选与汇总 | `local_tokenizer_search_distinguishes_free_counts_from_missing_prices` 验证新计数在列表及投影完成后的汇总均归为免费，缺价为 0。API 验证上游筛选返回 200、误用客户端筛选返回 400；浏览器核对费用、传输标签、筛选参数和清除操作。 |

### 初次合并

后端分三轮通过 668、226、32 项，按用例名去重共 698 项。首轮覆盖相关模块，
第二轮复测计数、额度、代理、更新和排队，第三轮针对完整迁移调整复测 PostgreSQL 和 Redis。
各轮有重叠，不代表最终快照执行了全仓所有用例。下表列出的回归均已通过。
前端通过 892 项单测、类型检查、改动文件 lint、生产构建与 Chromium 桌面及移动端回归。
发布平台测试通过 7 项、261 条断言。隔离 PostgreSQL 回放 131 份迁移，
经实际打包脚本核对清单内每步 SHA-384、真实版本号和合成二进制发行身份。
Rust 预检读取包内清单，已迁移到 58、91、132 和 133 的库均为就绪；132 的设置表多一列时，
第 133 步报结构冲突，撤销测试列后正常。未执行 GitHub 托管构建、正式发布、生产升级或真实修复脚本。

| 场景 | 验收用例及边界 |
| --- | --- |
| 发送、重试与等待 | `cancelling_the_first_send_write_keeps_the_entire_validated_event` 复现旧路径取消丢计量，`preparation_recovery_requires_an_unsent_failure_and_an_open_replay_window` 复现无预算仍重放；并覆盖账号等待、连接回退和代理握手取消。 |
| Redis 准入 | `client_admission_rejects_zero_ttl`、`submillisecond_grant_cannot_consume_rpm_without_a_live_slot` 覆盖无效租期与 RPM。 |
| 计数与费用 | `oauth_messages_count_locally_without_billable_usage`、`cancelled_local_count_returns_no_usage_or_result`、`local_count_never_claims_the_one_inference_credit_probe`、`free_count_tokens_detail_reports_non_billable_without_estimated_cost` 分别覆盖本地估算、取消、探测隔离与明细。 |
| 用量与额度 | `projected_pages_match_recovered_pending_and_moved_source_rows` 对照独立源查询；`key_statistics_preserve_local_days_missing_cost_and_key_scope_through_rollup` 覆盖跨日、空 Key、免费及缺价；`quota_forecast_pairs_completed_usage_and_preserves_missing_pending_and_excluded_counts` 覆盖额度预测。 |
| 代理 | `managed_proxies_persist_bind_update_all_accounts_and_protect_stale_tests` 验证残留外键阻止删除时解绑回滚、解除引用后可删除。`batch_delete_keeps_distinct_proxy_conflicts_and_their_sources` 核对四类错误和内部来源。 |
| 更新 | `migration_preflight_checks_identity_history_and_pending_inputs_without_writes`、`system_passes_database_preflight_and_safe_notices_to_host`、`migration_preflight_rejects_invalid_archive_before_replacement`、`migration_preflight_failure_preserves_program_and_web_files` 覆盖清单、错误提示和失败不替换。浏览器检查失败后重新打开弹窗。 |
| 基准 | `quick 4` 在隔离环境运行路由、事实、整小时统计、HTTP、SSE、WS 六组冒烟样本；不作性能提升或线上容量推断。 |
