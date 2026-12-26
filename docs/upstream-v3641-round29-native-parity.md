# 官方增量：请求排队、恢复与用量统计

承接[第 28 轮](upstream-v3641-round28-native-parity.md)。NewCPR 的
`codex/upstream-r28-quota-devices` 工作基线为 `9da69528a76ca05aed8bf41b8993075a431e1626`，
不是最近的部署记录。与 `origin/main` 的共同祖先也是上次发布基线
`v3.77.0`（`a39da65ba465763fee0f182dfb685283e5e9651f`，部署记录为同树的 `28c251d9d`）。
未连接生产环境。官方从 `db1d0aff76de62a4faa5cc7f1d41e80a10a61b39` 更新至
`cadf9860a3913297c5d8dc9d1eeb2bbf0c9326e1`，线性增量 30 笔、75 个文件，
`modules/ui` 两端均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
不改变本地版本、数据库结构、依赖、模型单价、请求身份或账号维护出口。

## 请求与调度

| 官方提交 | 接入位置与差异 | 核对入口 |
| --- | --- | --- |
| `33a3fcd30` | Core `engine/execution::start_without_continuation` 在准入外层监听取消，覆盖入队前预算检查、队位和 Redis 回包。保留本地分层截止、RPM 拒绝与先登记清理责任。 | `engine::execution` 的取消、队满、关闭与三种客户端传输 |
| `731ab19a3` | `engine/key_wait` 复用 `concurrency` 的独立 FIFO，保留总量 1024 和 Key 错误映射。`ClientAdmissionPort` 经 `BufferedClientAdmissionPort` 共享 Redis 实现的队列；真正删除成员才通知同 Key 队首，后台释放队列关闭后排空。100ms 兜底，不承诺跨实例 FIFO。 | `capacity_notifications_only_wake`、`key_queue_reclaims_cancelled`、`buffered_release_wakes` |
| `4e6ccb197` | `AccountFeedbackStats` 与 `RecentRequests` 改为嵌套索引，查询借用平台、模型和账号；保留快照字段和停机期间过期计算。 | `candidate_health_and_recent_load_lookups_do_not_allocate`、`account::recent_requests` |
| `57fa78919` | `lifecycle::CancellationToken::cancelled` 就地登记监听器，保留登记后的取消复查和原始原因。 | `abandoned_cancellation_futures_release_their_waiters` |
| `0dc609837` | `engine/coordinator::prepare_attempt` 等 Provider 准备结果返回才消费恢复账号与传输钉选，恢复读取仅等待剩余退避。本地建连间隔只在首次等待时折算，保留换号预算、送达和重放限制。 | `interrupted_retry_preparation`、`interrupted_backoff`、`retry_after_at_or_below` |
| `a9a0bc597` | 官方公共失败终结对应本地 `PendingExecution` 和 `ResponsesStreamState`。交付失败时移交唯一会话并正常等待，HTTP 断开不丢弃原终结任务；Core 继续幂等结算、释放。共用入口包括原生 JSON、Images、Live；未改成功提交时机。 | `disconnect_during_failed_commit`、`engine::execution` 的中断结算和释放 |
| `66c3c563d` | `responses/websocket/connection` 入队原始 `Utf8Bytes`，不改变二进制拒绝、控制帧、队列上限或业务解析。 | `openai::responses::websocket` |
| `b1e381085` | Protocol `openai/sse` 单次定位 LF/CRLF，按偏移消费小帧、大帧复用缓冲；保留跨块、超限透明转发及尾帧。 | `openai::sse` |
| `6f028d987` | `select_quota_candidate` 不分组时也用 `next_reset` 排除已过期或未启用的窗口。未修改周额度、排班或费率。 | `earliest_reset_ignores_elapsed_windows_even_without_grouping` |
| `af6402819` | xAI `credential/selector` 并发读容量与独立轮询游标。本地已有 `admit_account` CAS，命中偏好、指定账号或绑定冲突不多推进。无插件选号分支。 | `round_robin_only_advances_for_a_new_assignment` |
| `6f78725fb` | xAI 已按 `required_account` 选择是否启用 `with_periodic_recheck`。补官方回归：非队首可取其他空位，固定账号不漂移。 | `smart_queue_weight_changes_the_selected_wait_queue` |
| `bc0630fd0` | Core `wait_targets` 借用仍合格的队位，xAI、Antigravity 实际调用；单目标免评分。OpenAI 采用 Redis `capacity_wait`，已有 `reload_wait_target`、单账号切片复查和独立晋升，不换成本地 FIFO。 | `queue_recheck_reuses_the_existing_target`、各 Provider 选号和严格跟随 |
| `88d2df7ce` | 两种业务调度入口均进入 `RedisCapacityWait::acquire_scheduling`，直接申请与等待晋升已有 `Ownership` 和唯一 token，不重复释放。通用 `acquire_with_limits` 补 `PendingAcquisition`：取消时接续原回包，只有实际授权才按本次 ID 和围栏释放；保留本地间隔、清理队列、关闭预算及 TTL。 | `redis::capacity_wait` 的迟到写、晋升、跨池及关停；`cancelled_acquisition` 的刷新容量、刷新互斥和后台任务 |
| `5d985281a` | `credential_leases` 每批 128、最多 4 批并发，复用脚本、借用 ID、按序返回。NewCPR 保持 `active:reserved` 隔离，围栏和最后调度时间共享；失败不返回半个池。 | `redis::credential_leases` 的 3000 账号、重复项和非法数据 |
| `5117efc02` | `client_budget_buffer` 停机时跳过失败 Key，继续写其他 Key 并返回首错。补官方串行排空遇锁的缺口：多 Key 首轮给 `client_budgets` 的结算事务设局部锁等待，推迟被锁的整个批次；同 Key 后续费用不得越过它。共用 3 秒，未确认项按原 ID 回队。 | `shutdown_keeps_draining_other_keys`、`shutdown_revisits_deferred_charges` |
| `591627eee` | Host `workers::supervise_daemon` 在首次运行前或重启退避期间收到停机，只给 `OpsFlush` 一次已取消上下文，其他任务退出。 | `shutdown_during_restart_backoff_runs_only_flush_tasks_with_cancellation` |

## 管理与统计

| 官方提交 | 接入位置与差异 | 核对入口 |
| --- | --- | --- |
| `e4b35201b` | Admin `accounts::batch_update` 对普通修改使用 PostgreSQL `credential_export_scopes` 一次读平台，在提交前核对全部 ID。额度、点数、业务代理来源及启用 Turn State 仍走逐号能力校验，不绕过本地限制。 | `accounts_batch_update` |
| `f0cf89af0` | Admin `observability/store_cache` 将费用和缓存节省映射到一份金额观测；`metrics` 仍按原指标展示，时间范围、粒度、筛选不混用。 | `cost_and_savings_share_one_observation` |
| `c934b28ba` | `Cache` 只淘汰选中的空闲键，新读与过期重载不额外查代次；复用及失败回退复核代次和有效期。 | `analytics_cache` 同时刷新、过期、同时间戳和失效 |
| `c12f786fb` | Store `analytics/query::bucket_plan` 对边界和待重建明细取补集，再划分完整小时、刻钟及整天。`counts`、`key_usage`、`accounts`、`forecast` 和诊断共用区间；分页经 `queries/usage::projected_usage_counts` 调用 `completed_request_counts`。本地 `All` 保留未交付等业务审计，详见下文。 | `usage_page_and_totals_count`、`usage_summary_keeps_sparse_history` |
| `bfcbf3f42` | `analytics/contributions` 按原始窗口起点合并补录与原生账号数据，不用 PostgreSQL 往返截断后的时间作键。 | `account_usage_merges_imported_and_native_tokens_for_precise_ranges` |
| `46e92f032` | 补录按行优先用总 Token，缺失才回退输入加输出；不修改价格、既有账本和原始记录。 | `account_window_falls_back_to_components_per_import` |
| `c1ec60f04` | `account_usage_windows` 只遍历目标账号的有序区间；无模型维度的分组按账号和空模型键直查。 | `postgres::observability`、账号和分组用量 |
| `e8d5e9fea` | `proxies/index.vue`、`useProxyAccounts`、`useProxyAccountAssignment` 共用 `useProxySearch`。两个弹窗同步废弃旧请求，在防抖和读页时阻止选择、翻页、分配和解绑。`useProxyBatchCreate` 区分创建与复测：有成功才重置首页，未知或复测只回读原页，全部明确失败不重置。 | `proxy-auto-location`、`proxy-batch.test.mjs` |
| `d1b681c58` | 无官方 `install.sh`。`deploy/README.md` 首装通过 `check_initial_config.py` 对照示例模板校验结构、版本、口令和 Compose 引用，再用同目录硬链接防覆盖。临时文件不进 Git 或镜像。未修改现有实例启动规则，未运行安装器。 | `test_initial_config.py`、已存在文件 |
| `cadf9860a` | `gateway-host/tests/system_update` 测试夹具退出时只恢复其真实子目录的权限，不跟随符号链接，不修改包内文件权限。 | `system_update` |

## 排除

- `f588d8a03` 批量读取主动上游互联的账号摘要，仅由上游互联服务为请求历史和诊断补充。
  本地未开启主动消费，现有下游导出不调用该端口。未引入无消费者的 `get_accounts` 或上游凭据账号。
- `c1607d81a`、`cc08bb217`、`4fa8220f0` 仅涉及插件 SDK 的请求登记、回调回收和运行时 RPC。
  不启用插件。公共请求取消、后台写入和下游 Key 仍按上表独立接入。

## 本地差异与回归

- 精确区间样例包含一次失败、一次未交付成功和一次已交付成功。官方 `All` 只取已交付成功与
  非成功两行；NewCPR [数据库合同](../.trellis/spec/backend/database-guidelines.md) 要求业务审计
  保留三行，`Success` 与 `Error` 各一行。旧版重复计算首个刻钟，分页总数为四。回归同时核对
  未满页的明细、逐页结果、越界空页和汇总，未交付的 1800 Token 不纳入 120 Token 的用量。
- `a9a0bc597` 移交会话后，Live 的提交失败路径若仍先调用 `fail_delivery`，客户端收到 500
  但状态记录为空。按本地 `openai/endpoint` 的顺序，先记录实际返回状态，再移交失败结算。
  `live_commit_failure_records_the_returned_status_before_session_handoff` 通过路由核对返回值、
  记录状态与唯一的失败终结，不改变成功响应。

## 隔离验证

初次适配在指定测试机上使用独立副本。后端 `cargo test --offline --locked -j1`，单线程运行测试，
存储使用临时 PostgreSQL 和 Redis。前后端源文件已与工作区逐文件校验。以下为实际执行范围，
共 1908 项后端测试通过（不重复计入单独复测），不是全仓 CI。

- **旧版对照**：入队前预算检查无法取消、读取中断丢失固定账号和传输、过期窗口影响排序、
  退避中停机漏排空、失败响应断连中断结算均先复现后通过回归。取消监听器的 10000 次
  轮询由 10000 次分配降至零。单个 Key 写入失败时，另一 Key 的落库费用由 0 恢复为 0.25。
  原生与补录的窗口合计由 120 修正为 200，混合补录由 80 修正为 100，精确分页对照见上。
- **Core、Protocol、API**：Core 682、Protocol 227；API 的架构、Responses（含 HTTP 和 WS）、
  原生端点、Live、图片、Compact 与搜索 281 项通过，包含上述两条失败结算回归。
- **Admin、Host、Store**：分别通过 141、86、188 项。Store 首轮 187 项通过，精确分页
  按上述业务审计合同加强断言后独立复测通过。覆盖暂存费用、Key 准入、迟到租约与取消、
  容量晋升、账号分组、周额度预测、诊断和超长稀疏历史。
- **服务商**：xAI `credential::selector` 50 项、Antigravity `provider_tests` 下的
  `selection`、`affinity`、`round_robin` 29 项通过。OpenAI 224 项通过，覆盖
  `credential::contract`、`scheduling`、`affinity`、`guardian`、`selection_retry`、
  `quota_continuation`，以及严格子请求、队位回收和晋升后的凭据复查。
- **前端**：`vue-tsc -b --force`、改动的 5 个文件 ESLint、代理与账号出口相关的 31 项
  单元测试通过。Chromium `proxy-auto-location` 在 1440、390、320 像素宽度通过，
  使用模拟接口，核对关闭重开、搜索重置、单条与批量创建后仅刷新一次及原有代理操作。
- **首装**：用合成配置执行文档中的校验与防覆盖步骤，拒绝 6 类非法输入、接受含单引号
  的合法值，二次发布保留原文件摘要。未安装服务、未连接真实上游或生产实例。

## 复查修复验证

在新的隔离副本对照修复前后，不把以下定向复测与上面的初次适配结果相加。

- Store 在真实临时 PostgreSQL 和 Redis 上单线程通过 85 项。修复前取消的两类申请
  超过 2 秒仍占位；修复后可重新取得名额，且同 owner 另一个授权仍可独立释放。
  单连接写池首个 Key 被行锁阻塞时，正常 Key 由 0 恢复为 0.25，解锁再排空两者均为
  0.25；短时锁在同轮释放时，原 Key 两批共 33 笔费用合计 0.33。
- 代理及账号出口 33 项单测、10 个前端文件 ESLint 和 `vue-tsc -b --force` 通过。
  改前 Chromium 复现防抖期间旧行仍可解绑，批量单测复现无效输入仍通知创建完成。
  修复后在 1440、390、320 像素通过模拟接口回归；另以单测控制旧页迟到、操作回调、
  全失败、部分成功、结果未知与单独复测。
- 首装校验 3 组用例及命令行检查通过。此前真实示例填入合成密码后截断到 `admin`
  末尾仍可通过，现拒绝该截断、尾部不全及引用错配。完整模板可通过，硬链接不覆盖既有文件。
  未实际安装、未连接生产或真实上游。关停预算耗尽、进程强杀和 Redis 回包永久丢失仍受上述边界限制。
