# 官方 3.68.0-rc.1：账号模型统计与视频工具定义

官方 `zyycn/codex-proxy-rs` 从 `ecdd36882f968c9cb71fdafd085473b6d1f540d3`
到 `3a3dd4ac8e775df07c5f3d272acb8c9ffdff8aea`，五笔提交。NewCPR 分支
`codex/upstream-v3660` 的本地基线为 `16aae5e42b052f6c0437eec9858d388aeade0a3e`，
与本地跟踪的 `origin/main` 的共同祖先为 `9a2e871e6c6f678b6c28fe82bfa1258b2a097aa5`。
本次不访问生产环境，未核实部署版本。

| 官方提交 | 处理 |
| --- | --- |
| `d46a4297054315fa05ce4573a06805ed209855e4` | 接入工具级元数据保留、跨页测试和 API 说明。 |
| `905a078f5d14c3c65d22300429e07dbf63a6f784` (#925) | 不引入插件路径规则、制品、SDK、界面及 `wildmatch`。空链复用和共享 `ExtensionSetId` 只作用于插件中间件与扩展快照，原生路由没有相应分派或复制。 |
| `9cb4447350894a940b55836e95a4a272e1612335` (#924) | 接入账号事实和汇总查询的错误计数修正。保留本地容量、覆盖率、历史贡献与费用逻辑。 |
| `77ee32405995bcc3a3085c40dbf59dcd4ba5d126`、`3a3dd4ac8e775df07c5f3d272acb8c9ffdff8aea` | 仅官方版本、发行说明和通道。沿用 NewCPR 的发行源；不更换汇总格式或数据库版本，不引入插件升级要求。 |

## 统计读取

`gateway-admin` 的账号目录、详情、额度和透支窗口通过 `usage_by_windows` 查询
`account_usage_windows`，滚动用量经 `provider_account_usage`。两者共用
`AnalyticsSnapshot::account_usage_states`。源记录、未覆盖时段的事实和待处理旧值、新值
通过 `usage_fact_aggregate_sql` 复用普通聚合的 `CALLER_ERROR_COUNT_SQL`。
仅最终 `failed` 且客户端状态码为 400 至 499 的请求计入调用方错误。
`RequestHealth::from_counts` 从失败数减去调用方错误；取消不能抵消真实服务失败。

`summary_counter_sql` 在按终态分行的 15 分钟、小时桶中只累计失败行的调用方错误。
按币种合并的事实已过滤，不二次引用终态。保留旧贡献的 `checked_sub`：
真实下溢仍返回存储数据错误，经管理端映射为 HTTP 400。历史桶无需重建；
不反推缺少终态的备份数据，不改计费、保本价或成功用量口径。

## 视频工具发现

`gateway-api` 的 `/v1/openai/backend-api/ps/mcp` 经 `video-mcp` 分派。
`VideoMcp::Discover` 在 `client_video::list_video_tools` 逐页调用 `VideoTools::read_page`，
保留允许工具首次出现的定义及 `_meta`，`into_reply` 用下游 ID 重建工具列表，
不返回页面级 `_meta` 和 `nextCursor`。握手、重复游标报错、会话清理、文件归属和
`tools/call` 原有隔离逻辑不变，不涉及 Chat、Responses 或出口选择。

## 验证

在 OVH 六核断网测试容器内使用独立 PostgreSQL、合成账号和模拟上游。
测试副本仅将 `gateway-store`、`gateway-protocol`、`provider-openai` 的集成测试目标
从 `main` 重命名为 `qa19`，保留各自完整的 `tests/main.rs` 和工作区依赖特性。
对照组与修复组的后端文件按内容校验，仅 `accounts.rs`、`aggregate.rs` 和 `mcp.rs`
三处实现不同。旧实现的四项对照均失败：

| 用例 | 旧实现的实测结果 |
| --- | --- |
| `model_success_rates_preserve_usage_across_window_and_rolling_reads` | 2 次成功、1 次服务失败、1 次未完成的有效样本，另有取消和调用方失败。实际成功率约 66.67%，期望 50%。 |
| `account_windows_ignore_legacy_caller_errors_on_cancelled_rows` | 在 15 分钟和小时桶的取消行注入旧版错误计数后，窗口结果与注入前不一致。 |
| `quota_windows_reconcile_moved_requests_and_pending_deletions_without_waiting_for_worker` | 移动请求后删除原账号的成功和取消记录，汇总更新前查询返回 `AdminStoreErrorKind::Invalid`。按代码追踪，旧明细会从零扣除取消的 408；管理端状态码按错误映射核对，未发起真实 HTTP 请求。 |
| `video_discovery_is_scoped_to_the_lease_and_keeps_tool_definitions` | 跨页去重后丢失两个允许工具各自的 `_meta`。 |

修复后同组四项全部通过。覆盖窗口和滚动查询、源记录和汇总、终态变更、
跨账号跨桶移动、待处理删除以及后台汇总完成后的结果一致性；同时核对用量、
费用、最近使用时间和排序。视频用例比对完整工具定义、下游请求 ID、会话和游标。

扩展回归按用例全名去重，共 292 项通过，含上述四项，无忽略：

- PostgreSQL 269 项：账号、分组、统计、日志清理、保留期、观测和快照。
  首次 268 项通过；`business_backup_restore_preserves_ledgers_and_global_usage_without_details`
  因测试暂存盘只剩 730 MiB，触发原有 1 GiB 空间保护。移回临时缓存后可用空间
  恢复到 1641 MiB，同一程序单独复跑通过，未修改保护条件或测试断言。
- 视频工具 15 项、快速模式 5 项、MCP 协议 3 项。包括工具发现、确认流程、
  文件归属、会话隔离、协议协商、HTTP 与 WebSocket 档位回归。

六个变更的 Rust 文件通过 `rustfmt --check`。原始后端工作区执行
`cargo clippy --offline --locked -j1 --workspace --all-targets --all-features -- -D warnings`，
首次受测试机内存限制中断，释放资源后以相同参数重试通过。
未运行无过滤的后端全套测试、前端测试、真实上游或生产流量测试。

复查后保留独立历史桶用例，并在模型成功率用例中增加组合回归：对同一批请求的
15 分钟和小时汇总分别注入两行取消误计，核对整点和非整点窗口及滚动读取，
再修改成功与失败终态、删除失败记录，对照待处理时与汇总完成后的结果。
OVH 隔离 PostgreSQL 中重跑这两项及跨账号移动和删除用例，3 项通过、0 忽略，
不重复计入前述总数。两份测试文件格式检查和原始工作区全目标、全特性严格 Clippy 通过。
