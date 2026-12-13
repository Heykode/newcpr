# 官方 3.64.1-rc.3 增量与 NewCPR 原生实现

## 基线

- 主仓直接比较 `b0b74c7b546c1ec40a942d96bb91cc282b07d80a` 与 `81740f38b844350005180895eea0123d17205a43`，七次提交。UI 子模块两端均为 `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb`，无子模块增量。
- NewCPR 分支 `codex/upstream-v3641-rc1`，本轮起点 `296f4c879f1cce07f5b19dcfad95e645c104782c`，与本地 `main` 的共同基点为 `fab460fabbcad68d37d4e8bb6dee329398f26aba`。本记录描述源码接入，不推断已部署版本。未查询生产、执行部署或替换 NewCPR 的发行版本。
- 保留 NewCPR 原生账号与出口、客户端 Key、模型与分组权限、排班策略、Redis 等待、成本及审计。插件、插件命令行、上游密钥账号、主动互联、退役托管状态和 Excel 路由不随混合提交恢复。

## 差异与调用链

### B：每日周额度

`9cfb988` 修正排班提前下班的口径。`account/duty.rs` 的 `WeeklyQuotaProgress` 按部署时区累计当天账号级周窗的正向变化。旧读数只作基线；今天新开始的周期可从零计。当日重置不冲销此前消耗，日界清空消耗但保留读数。`ShiftUsage` 按整数百分比判定，多班次共享，昨日快照不拦今天。保留原开关、阈值与会话策略，不增加第二种算法。

OpenAI 在原额度文档保留 `_cpr_weekly_readings`，增加 `_cpr_weekly_progress`，主动刷新和被动批次按采集时间更新并随原 CAS 写回。显式区分同长主副窗，具名桶镜像、无效负值和短窗不冒充周消耗。原有限期读数不因局部刷新续期，调度排序和今日用量分开。xAI 在 `credential/catalog.rs` 与 `repository.rs` 记录和恢复，启动注入部署时区。Admin 列表、详情和直接/等待选号使用同一信号；Antigravity 无对应周事实时不构造数值。

### C1：传输与续接

`0eb1436` 新增 SIWC 传输偏好。原生 `credential/transport.rs`、授权/刷新、导入导出和选号共享 `prefer_websocket` 或 `http`。列表与详情仅投影显式偏好和修订号。单账号 `accounts/update` 使用事务锁和版本核对只写 transport；旧表单拒绝，批量编辑不推断或覆盖。沿用本仓状态版本迁移、保护与审计，不复制插件表单或暴露整份凭据。

`provider/mod.rs` 在账号隔离前检查引用，在决定是否必须 WS 时考虑 SIWC 强制不存储。`selector` 的直接与等待分支均核对候选，普通新链保留已有发送前回退预算，原连接续接不可降级。没有原连接归属的 ID 走完整重发错误，不把增量交给其他账号。`transport/siwc.rs` 合并两种传输的请求处理，保留工具历史和输出限制；只转换明确为 message 的 system 项，排除账号及 Codex 专用元数据。WS 打开、租约、终态和原连接归属由本仓连接池负责；仅 `max_output_tokens` 且带响应 ID 的未完成终态允许显式续接。

### C2：模型额度

`5a0ecd8` 将 SIWC 的 `subscription_sharing_usage_limit_exceeded` 在 HTTP 和流错误分类为模型额度耗尽。`provider/failure.rs` 与 `execution.rs` 传递所选账号，不据此写整号失败。Redis 按账号、版本、模型保存待探测状态和代次，与普通模型冷却独立；过期只是允许探测，不是普通请求放行。`SchedulingCooldowns` 在本仓选择器归类耗尽，未增加可持久化整号冷却种类。目录的部分受限状态不等于整号暂停。

`gateway-admin` 在独立工作循环内调用固定账号及模型的 `FreezeRecovery`，保护、停用、额度暂停和权限仍生效。官方使用定时任务租约，本仓沿用常驻任务和 Redis，在每项探测前按代次原子领取，避免多个实例重复发送。领取与探测共用 45 秒截止，中断后 60 秒可重领。成功仅解除本次领取的代次，额度拒绝优先采用有效重试时间，否则按 5/15/30/60 分钟，其他失败短暂顺延；手动连接测试只解除开始时已存在且同模型的限制。自动诊断按所选目录使用最低推理档，手动请求不改。管理 API 的 `recoveryProbeRequired` 区分探测时刻与普通冷却结束时刻。

### D：模型资格与目录

`2b5e36e` 和 `44dac4c`（#884、#886）由协议 `RequestFacts`、Core `Feature::Daybreak`、发布能力、目标模型及账号复核共同约束。显式蓝/红档必须有对应资格，不能以白名单或别的账号代替。共享正文不合并账号权限；目录 `feature_sources`、客户端冻结范围、别名和 API `project_daybreak` 共同过滤已知档位，保留未知值及无关字段。Grok 不因混用 OpenAI Provider 而获得 OAuth/SIWC 资格；原生 xAI 仍独立提供。其他平台只适配公共结构，不伪造档位。

### E：文件日志

`3be41c9`（#885）接入 `gateway-host` 配置、队列、文件写入、轮转与退出。普通队列默认 4096 项和 64 MiB，重要记录有独立保留空间；异步压缩默认关闭。队列阻塞不拖住请求，失败标记日志完整性，正常退出排空。保留本仓独立报文文件及后台维护，三类归档由 `PgLogCleanupStore` 调用 `FileMaintenance::clean` 统一清理，写入器不另按旧配置删除；不引入插件 CLI 目录锁。

### F：管理端

内置账号编辑器只保存发生变化的传输偏好；模型刷新通知列表。双旗与长名称支持悬停和触屏，选择框按一次原生 change 打开提示，避免 label 转发 click 再关闭。保留移动卡片和自有多标签；零或缺失 Tokens 不展示虚假数值。同步三语排班、模型状态及客户端配置。`81740f3` 的发行版本和发布说明不覆盖自有渠道。

## 验证

指定隔离主机验证，使用合成请求、回环服务、临时 PostgreSQL 和 Redis。未测试真实上游、真实账号或生产负载；本次不涉及数据库迁移和发布历史检查。

| 批次 | 新旧差异、回归与边界 |
| --- | --- |
| B | `scheduled_daily_share_resets_at_local_midnight_without_carrying_unused_quota` 和 `weekly_reset_does_not_refund_usage_from_the_same_day` 通过。OpenAI 先复现已重置周窗当日进度从 25 变 0，以及同长主副窗把 29 算成 14；修复后 `expired_weekly_reading_retains_daily_progress_but_drops_ranking`、`undated_quota_should_expire_independently_of_dated_weekly_quota` 通过。跨午夜、重启、xAI 的 `weekly_share_uses_the_last_stored_reading_across_restarts` 通过。 |
| C1 | 先复现无类型 system 项被误改写、非流式下游的 WS 出站未启用流。修复后的回环 `siwc_websocket_resumes_only_on_the_owner_after_output_limit` 核对握手、终态及同连接的响应 ID 和新增输入；`siwc_http_normalizes_inputs_and_preserves_tool_history` 检查 HTTP。`transport_edit_only_changes_preference_and_rejects_stale_forms_atomically` 在 PostgreSQL 18 验证列表、详情、版本冲突、原子回滚和审计字段。 |
| C2 | 初版待探测模型被误报为无合格账号；修正后按额度耗尽分类。`siwc_sharing_quota_is_scoped_and_respects_retry_after_for_http_and_stream_errors` 检查 HTTP、流错误及重试间隔。Redis 8 的 `model_quota_requires_a_matching_probe_and_preserves_other_cooldowns` 与 Admin 的 `manual_success_only_recovers_the_exact_model`、`model_quota_recovery_is_independent_of_error_protection_and_never_switches_model` 通过。真实 Redis、模拟选号和回环传输分层验证，不代表真实上游联调。 |
| D | 先复现原生 OAuth 错误发布 Grok 档位，过滤后 `daybreak_catalog_retains_distinct_accounts_for_the_same_model_and_identical_documents` 通过。Core 的 `client_catalog_only_projects_published_features_from_authorized_accounts` 与 API 的 `native_catalog_projects_only_authorized_programs_per_alias_and_preserves_unknown_fields` 通过。 |
| E | `blocked_file_output_keeps_http_and_sse_responsive_and_reserves_errors`、`async_compression_keeps_writing_while_archive_output_is_blocked`、`file_queue_drains_every_record_before_normal_shutdown` 通过。保留本仓统一清理任务，不等于验证断电或强杀。 |
| F | ESLint 零警告、强制类型检查、838 项前端测试和构建通过。触屏选择时先复现提示瞬间关闭，修复后点击一次只选择一次。Chromium 检查模型列表清理后的焦点、刷新失败与批量编辑；Chromium、WebKit 检查合成授权导入与三语排班。 |

### 集成回归

- 全特性工作区首轮 5341 项通过、7 项失败、1 项默认忽略。Gateway 三项架构检查通过调整测试归属和目录结构解决，未放宽门禁。管理 API 夹具补齐缓存档位和传输偏好；两个档位选择用例按原生入口声明 OpenAI 协议和当前请求档位。容量等待用例按官方整池额度耗尽分支精确断言 `QuotaExhausted`，其余阻断原因和空队列断言保留。
- 修正后 41 项定向回归通过，覆盖首轮全部失败项和 `siwc_external_response_requires_client_replay_before_sending`、`siwc_model_quota_blocks_only_the_rejected_model_even_after_probe_time`、`automatic_recovery_uses_the_lowest_advertised_effort_only`。续接要求原连接，模型额度到期仍须探测；未降低生产协议与账号资格要求。
- 多实例复查：`concurrent_model_quota_workers_claim_once_and_leave_a_retry_after_cancellation` 在只校验写回代次时复现同一计划发送两次。改为发送前原子领取后，两个共享模拟状态的工作任务只发送一次；取消后保留原退避级别，领取满 60 秒可重试。Redis 8 的 `model_quota_requires_a_matching_probe_and_preserves_other_cooldowns` 另行验证并发领取只有一个成功、旧代次不能写回、独立冷却仍保留。含这两项在内的 75 项定向回归通过，不等于多机联调。
- 首轮后整组复跑 Gateway、API、Host、OpenAI 的 9 个程序（2559 通过、1 默认忽略），并在领取修复后整组复跑 Admin 的 2 个程序（579 通过）。两项 SIWC 用例从 `transport::siwc::tests` 移入 `transport::client::connection_tests`，另增 5 项回归。首轮、整组复跑和定向结果按程序及用例名去重，对照最终全特性编译的 22 个测试程序清单：5354 项逐项匹配，5353 通过，首轮 7 项失败全部通过。仅 `mihomo::tests::official_kernel_relays_reloads_rejects_and_stops` 需要下载外部内核，按原设置忽略。这是分批复核结果，不是修复后再跑一次全部工作区。
- Rust 格式、全目标全特性检查通过。中间编译和 Clippy 曾触及隔离容器内存上限；清理本次过期编译产物后，最终全特性测试编译、全目标全特性 Clippy（`-D warnings`）均通过。观察脚本退出异常后独立回读远端任务状态及清单，确认各任务成功退出。
- 开发服务器冷缓存时，图标依赖重新优化触发页面重载，使一次提示检查超时。改用构建产物预览复核，Chromium 和 WebKit 在 1440、390、320 三种宽度的六组均通过，覆盖账号状态、待探测提示、长名称、单次勾选和双旗。切换 WS 到 SSE 并同时修改模型权限时，`connection` 只含 `transport` 和 `credentialRevision`，`modelAccess` 独立提交。
- 118 项冻结迁移摘要和 SQL 文件集合一致，未新增迁移。`gateway-core/tests/provider_ports/mod.rs` 中 5 条既有已审核示例的内容与旧版相同，逐条复核后追加本版精确记录，保留历史记录和全部扫描规则。快照使用隔离临时索引进行 Git 差异与隐私检查，不替代正式提交及发布历史检查。

### 合并后复查

固定官方目标不变。以下五项在指定隔离主机的修复前副本中分别复现。它们是对本仓实际存量格式、调度和管理入口的修正，不是五个新的官方提交。

| 复查入口 | 修复前现象及处理 |
| --- | --- |
| `weekly_partial_slots_keep_the_highest_daily_share_across_restarts` | 两个同长周窗分别累计 30%、5% 后，只报副窗曾令当日最大值变成 0%。OpenAI 主动刷新和被动合并共用时长、槽位与独立进度，缺报侧保留原有效期，跨日只留基线；排序、访问及展示仍取本次事实。 |
| `weekly_legacy_readings_recover_distinct_window_baselines` | 本仓旧版 `_cpr_weekly_readings` 没有周期键，非标准周窗从 10.8% 到 41.2% 曾记为 0%。从同一份可核实的原窗恢复实际时长和小数，保留旧截止；没有原窗证据时不能还原丢失的精度或非标准时长。 |
| `weekly_partial_billing_keeps_cutoff_without_reusing_rank_or_renewing_usage` | xAI 周账单缺少比例时，已确认的 30% 进度消失。固定官方 `providers/xai/src/credential/quota.rs` 也依赖当次读数投影；本仓在 `credential/catalog.rs` 保留原读数的边界和有效期，不沿用旧排序或重写访问事实。明确的其他周期暂停排班投影。 |
| `transport_edit_keeps_pending_model_quota_and_fences_old_probes` | SIWC 仅切换传输偏好，凭据版本前进而 Redis 待探测项停在旧版。本仓在保存事务成功后按原版本移交待探测项，换代而不重置退避和同模型的普通冷却。`transport_handoff_only_advances_pending_probes_from_the_previous_revision` 核对幂等与旧结果。PostgreSQL 提交和 Redis 交接不是跨库原子操作；交接有界重试，持续失败只告警，不能证明故障期间无短暂缺口。 |
| `admin_daybreak_matches_native_models_without_hiding_catalog_entries` | 回环目录中非原生模型的红档曾出现在管理端模型及账号汇总。OpenAI 管理端和客户端复用原生来源判定，管理端另核对账号模型权限，保留目录条目与原始下载，不放宽实际选号。 |

扩展验证：两个旧窗的整数值相同时，原文只剩副窗曾将主窗基线错配，实际 1%、预期 31%；按旧主副次序和匹配的原文恢复后通过。昨日副窗累计 35%，今日主动查询只返回主窗时取主窗当日 3%，余额排序只使用本次主窗。xAI 只返回预付余额也曾丢失进度；修正后覆盖热缓存、重启、明确月周期、恢复周周期和无重置边界过期。管理端同时验证拒绝名单和历史路由。含上述五项原始反例的 9 项重点回归通过。

首轮五包整组：Admin 579、Core 649、Store 814、OpenAI 1620、xAI 366，共 4028 项通过。按 10 个测试程序分别核对用例名称，子进程同名用例不重复计数。使用隔离 PostgreSQL 18、Redis 8 和回环传输，未连接实际上游。离线依赖副本曾缺少子目录，核对锁文件摘要并从本次离线包恢复后，五包全目标全特性 Clippy 通过。

追加换槽回归：官方 `quota/snapshot.rs` 的窗口键在时长唯一时不依赖主副槽位。复查修正同长双窗时，曾将不同长度双窗的换槽也限制为单窗承接。`weekly_distinct_durations_follow_the_period_across_slot_changes` 将 10000 和 10080 分钟两个周窗对调，实际 0%、预期 30%。按前后都唯一的时长匹配，保留缺报侧基线；同长双窗仍按槽位分别累计。首次编译触及隔离容器内存上限，清除过期测试产物后在原限制下复现上述断言。

最终验证：换槽后连续观测分别为 30%、31%、35%，10 项重点复测通过。五包全特性测试编译、Rust 格式和全目标全特性 Clippy（`-D warnings`）通过。最后只修改 OpenAI 的周窗匹配和相应测试，完整复跑该包 127 项单元、1494 项集成测试。用该结果替换首轮 OpenAI 结果，与其余四包按最终 10 个程序清单逐项核对，4029 项通过，无失败或忽略。本次复查未改前端或迁移，未重跑其余工作区、浏览器、真实上游或生产多机故障场景。

## 固定树路径索引

批次见上文，X 为发行排除项。非同名路径中，Rust crate 路径默认相对 `backend/crates`。原生接入不代表字节相同。

### 主仓（174）

| Git | 官方路径 | 批次 | 处置 |
| --- | --- | --- | --- |
| M | `backend/apps/gateway/src/bootstrap/startup.rs` | B | 接入：`backend/apps/gateway/src/bootstrap.rs` |
| M | `backend/crates/gateway-admin/src/freeze_recovery.rs` | C2 | 接入：`gateway-admin/src/use_case/error_protection.rs` |
| M | `backend/crates/gateway-admin/src/model/accounts.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | D、B | 接入：同路径原生实现 |
| M | `backend/crates/gateway-admin/src/ports/provider.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-admin/src/ports/store.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | C2、D、B | 接入：`gateway-admin/src/use_case/accounts.rs` |
| M | `backend/crates/gateway-admin/src/use_case/peer_link/upstream/projection.rs` | B | 排除：主动互联额度投影不属于下游服务 |
| M | `backend/crates/gateway-admin/tests/model/provider_credentials.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-admin/tests/model/quota_forecast/projection.rs` | B | 接入：`gateway-admin/tests/model/quota_forecast.rs` |
| M | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | C2、D、B | 接入：`gateway-admin/tests/use_case/accounts.rs` |
| M | `backend/crates/gateway-admin/tests/use_case/freeze_recovery.rs` | C2 | 接入：`gateway-admin/tests/use_case/error_protection.rs` |
| M | `backend/crates/gateway-admin/tests/use_case/proxies.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | C2、D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | C2、D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-api/src/data_plane/codex/catalog.rs` | D | 接入：`gateway-api/src/openai/models.rs` |
| M | `backend/crates/gateway-api/src/data_plane/genai/models.rs` | D | 接入：`gateway-api/src/openai/genai/models.rs` |
| M | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | C2、D、B | 接入：gateway-api/tests/admin/accounts/mod.rs 和 tests/admin/mod.rs 的真实路由与模拟存储 |
| M | `backend/crates/gateway-api/tests/data_plane/genai/models.rs` | D | 接入：`gateway-api/tests/openai/genai/models.rs` |
| M | `backend/crates/gateway-api/tests/data_plane/models.rs` | D | 接入：`gateway-api/tests/openai/models.rs` |
| M | `backend/crates/gateway-api/tests/data_plane/peer_link/mod.rs` | B | 接入：gateway-api/tests/openai/peer_link/mod.rs 的下游目录夹具 |
| M | `backend/crates/gateway-core/src/account/duty.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/account/model.rs` | C2 | 保留：通过 provider_ports 的作用域冷却及选号投影实现，不扩展整号枚举 |
| M | `backend/crates/gateway-core/src/account/selection.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/engine/execution/service.rs` | C2、D | 接入：`gateway-core/src/engine/execution.rs` |
| M | `backend/crates/gateway-core/src/engine/probe.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/engine/provider.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/operation.rs` | D | 接入：`gateway-core/src/operation/mod.rs` |
| M | `backend/crates/gateway-core/src/provider_ports/cooldown.rs` | C2 | 接入：`gateway-core/src/provider_ports/mod.rs` |
| M | `backend/crates/gateway-core/src/provider_ports/mod.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/routing/catalog.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/routing/mod.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/src/routing/snapshot.rs` | D、B | 接入：同路径原生实现 |
| M | `backend/crates/gateway-core/tests/account/duty.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-core/tests/account/mod.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-core/tests/engine/execution/mod.rs` | D、B | 接入：`gateway-core/tests/engine/execution.rs` |
| M | `backend/crates/gateway-core/tests/engine/policy.rs` | B | 保留：上游只改信号夹具，原生默认值或共享构造已覆盖 |
| M | `backend/crates/gateway-core/tests/provider_ports/lease.rs` | B | 接入：`gateway-core/tests/provider_ports/mod.rs` |
| M | `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-host/src/command_line.rs` | E | 排除：插件命令行的日志锁和退出守卫，网关仍排空日志 |
| M | `backend/crates/gateway-host/src/config.rs` | E | 接入：同路径原生实现 |
| M | `backend/crates/gateway-host/src/lib.rs` | E | 排除：插件命令行的日志锁和退出守卫，网关仍排空日志 |
| M | `backend/crates/gateway-host/src/logging/mod.rs` | E | 接入：同路径原生实现 |
| M | `backend/crates/gateway-host/src/logging/sink.rs` | E | 接入：同路径原生实现 |
| M | `backend/crates/gateway-host/src/logging/writer.rs` | E | 接入：同路径原生实现 |
| M | `backend/crates/gateway-host/tests/command_line.rs` | E | 排除：插件命令行的日志锁和退出守卫，网关仍排空日志 |
| M | `backend/crates/gateway-host/tests/config.rs` | E | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-host/tests/logging/mod.rs` | E | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-host/tests/logging/sink.rs` | E | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-host/tests/logging/writer.rs` | E | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/gateway-host/tests/support/host.rs` | E | 接入：`gateway-host/tests/support.rs` |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/data.rs` | B | 排除：插件执行或上游适配器专用测试，不恢复插件 |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/policy/mod.rs` | B | 排除：插件执行或上游适配器专用测试，不恢复插件 |
| M | `backend/crates/gateway-protocol/src/capabilities.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-protocol/src/request.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/gateway-store/src/redis/admin_account_runtime.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-store/src/redis/credential_cooldown.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/gateway-store/src/redis/credential_leases/mod.rs` | B | 接入：`gateway-store/src/redis/credential_leases.rs` |
| M | `backend/crates/gateway-store/tests/redis/credential_cooldown.rs` | C2 | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/antigravity/src/credential/catalog.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/providers/antigravity/src/provider/mod.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/providers/antigravity/tests/support/ports.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/src/admin/provider.rs` | C1、D | 接入：`providers/openai/src/admin/mod.rs` |
| M | `backend/crates/providers/openai/src/admin/quota.rs` | B | 接入：`providers/openai/src/admin/mod.rs` |
| M | `backend/crates/providers/openai/src/compat/mod.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/compat/request.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/admin.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/api_key.rs` | C1 | 排除：上游密钥凭据分支，不影响下游密钥 |
| A | `backend/crates/providers/openai/src/credential/catalog/daybreak.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/catalog/mod.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/codec.rs` | C1 | 接入：`providers/openai/src/credential/security.rs` |
| M | `backend/crates/providers/openai/src/credential/eligibility.rs` | D | 接入：credential/mod.rs 的模型资格判定供目录和选号共同使用 |
| M | `backend/crates/providers/openai/src/credential/mod.rs` | C1、D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/oauth.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/quota/mod.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/quota/passive.rs` | B | 接入：`providers/openai/src/credential/quota/mod.rs` |
| M | `backend/crates/providers/openai/src/credential/quota/service.rs` | B | 接入：`providers/openai/src/credential/quota/mod.rs` |
| M | `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/scheduling_projection.rs` | C1、D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/selector.rs` | C1、C2、D、B | 接入：selector/mod.rs、model_eligibility.rs、capacity_wait.rs 与 projection.rs |
| M | `backend/crates/providers/openai/src/credential/siwc/client.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/siwc/grant.rs` | C1 | 接入：同路径原生实现 |
| A | `backend/crates/providers/openai/src/credential/transport.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/credential/types.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/lib.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/provider/execution.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/provider/failure.rs` | C2 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/provider/messages/stream.rs` | C2 | 保留：本仓 Messages 非 SIWC 通道，不引入上游密钥适配器 |
| M | `backend/crates/providers/openai/src/provider/mod.rs` | C1、C2、D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/provider/observation.rs` | D | 接入：同路径原生实现 |
| D | `backend/crates/providers/openai/src/provider/siwc.rs` | C1 | 接入：职责迁至 transport/siwc.rs；内部状态回归放在 transport/client.rs 的 connection_tests |
| M | `backend/crates/providers/openai/src/transport/catalog.rs` | D | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/client/backend.rs` | C1 | 接入：`providers/openai/src/transport/client.rs` |
| M | `backend/crates/providers/openai/src/transport/client/stream.rs` | C1 | 接入：transport/client_sse.rs 和 websocket/handshake.rs 的分流及请求投影 |
| M | `backend/crates/providers/openai/src/transport/diagnostics/mod.rs` | C2 | 接入：`providers/openai/src/transport/diagnostics.rs` |
| M | `backend/crates/providers/openai/src/transport/headers.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/mod.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/protocol/responses.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/request.rs` | C1 | 接入：transport/request/mod.rs 与 transport/siwc.rs 兼容身份和响应引用 |
| A | `backend/crates/providers/openai/src/transport/siwc.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/websocket/continuation.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/websocket/coordinator.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/src/transport/websocket/exchange/stream.rs` | C1 | 接入：同路径原生实现 |
| M | `backend/crates/providers/openai/tests/admin/provider.rs` | C1 | 接入：`providers/openai/tests/admin/mod.rs` |
| M | `backend/crates/providers/openai/tests/credential/catalog/contract.rs` | D | 接入：`providers/openai/tests/credential/catalog/mod.rs` |
| M | `backend/crates/providers/openai/tests/credential/catalog/refresh.rs` | D | 接入：`providers/openai/tests/credential/catalog/mod.rs` |
| M | `backend/crates/providers/openai/tests/credential/contract/capacity.rs` | B | 保留：上游只改信号夹具，原生默认值或共享构造已覆盖 |
| M | `backend/crates/providers/openai/tests/credential/contract/mod.rs` | B、C2 | 接入：本仓 tests/credential/mod.rs 与 support.rs 的共享夹具，contract/mod.rs 区分整池耗尽与其他非容量阻挡 |
| M | `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/credential/mod.rs` | C1 | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/credential/quota/mod.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/credential/quota/scheduling.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/credential/quota/warmup.rs` | B | 保留：本仓在原生共享夹具适配，不复制上游测试组织 |
| M | `backend/crates/providers/openai/tests/provider/contract/capacity.rs` | B | 保留：上游只改信号夹具，原生默认值或共享构造已覆盖 |
| M | `backend/crates/providers/openai/tests/provider/contract/catalog_startup.rs` | D | 保留：本仓在原生共享夹具适配，不复制上游测试组织 |
| M | `backend/crates/providers/openai/tests/provider/contract/cookies.rs` | D、B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | D、B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/provider/contract/model_account_eligibility.rs` | D | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/provider/contract/passthrough.rs` | C2、D | 接入：tests/provider/contract/freeze_recovery.rs 对照自动和手动出站档位 |
| M | `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | B | 接入：tests/provider/contract/mod.rs 与 upstream_affinity.rs 的归属和重发断言 |
| M | `backend/crates/providers/openai/tests/provider/contract/transport.rs` | C1、C2 | 接入：同名传输测试、回环 WS 和 HTTP，插件专属中间件不启用 |
| M | `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | B | 排除：插件执行或上游适配器专用测试，不恢复插件 |
| M | `backend/crates/providers/openai/tests/provider/mod.rs` | C1 | 保留：沿用本仓现有测试树声明，SIWC 私有断言归属 connection_tests |
| D | `backend/crates/providers/openai/tests/provider/siwc.rs` | C1 | 接入：职责迁至 transport/siwc.rs；内部状态回归放在 transport/client.rs 的 connection_tests |
| M | `backend/crates/providers/openai/tests/support.rs` | C1、B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/openai/tests/transport/mod.rs` | C1 | 保留：沿用本仓现有测试树声明，SIWC 私有断言归属 connection_tests |
| M | `backend/crates/providers/openai/tests/transport/protocol/responses.rs` | C1 | 接入：同路径原生回归及其共享夹具 |
| A | `backend/crates/providers/openai/tests/transport/siwc.rs` | C1 | 接入：职责迁至 transport/siwc.rs；内部状态回归放在 transport/client.rs 的 connection_tests |
| M | `backend/crates/providers/xai/src/admin/provider.rs` | D、B | 接入：`providers/xai/src/admin.rs` |
| M | `backend/crates/providers/xai/src/admin/quota.rs` | B | 接入：`providers/xai/src/admin.rs` |
| M | `backend/crates/providers/xai/src/credential/quota.rs` | B | 接入：`providers/xai/src/credential/catalog.rs` |
| M | `backend/crates/providers/xai/src/credential/repository.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/providers/xai/src/lib.rs` | B | 接入：同路径原生实现 |
| M | `backend/crates/providers/xai/tests/admin/api_key.rs` | B | 排除：上游密钥凭据分支，不影响下游密钥 |
| M | `backend/crates/providers/xai/tests/admin/mod.rs` | B | 接入：`providers/xai/tests/admin.rs` |
| M | `backend/crates/providers/xai/tests/admin/provider.rs` | B | 接入：`providers/xai/tests/admin.rs` |
| M | `backend/crates/providers/xai/tests/admin/quota.rs` | B | 接入：`providers/xai/tests/admin.rs` |
| M | `backend/crates/providers/xai/tests/credential/catalog.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/xai/tests/credential/quota.rs` | B | 接入：`providers/xai/tests/credential/catalog.rs` |
| M | `backend/crates/providers/xai/tests/credential/selector.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `backend/crates/providers/xai/tests/provider/contract/mod.rs` | B | 保留：原生 xAI 测试通过公共 support.rs 初始化 |
| M | `backend/crates/providers/xai/tests/support.rs` | B | 接入：同路径原生回归及其共享夹具 |
| M | `deploy/README.md` | E、D | 接入：同路径原生实现 |
| M | `deploy/config.example.yaml` | E | 接入：同路径原生实现 |
| M | `docs/api.md` | C1、C2、D、B | 接入：同路径原生实现 |
| M | `docs/architecture.md` | C1、E、C2、D、B | 接入：同路径原生实现 |
| M | `frontend/src/api/modules/accounts/index.ts` | D、F | 接入：`frontend/src/api/modules/accounts.ts` |
| M | `frontend/src/api/modules/accounts/models.ts` | D、F | 接入：`frontend/src/api/modules/accounts.ts` |
| M | `frontend/src/api/modules/accounts/types.ts` | C2、D、F | 接入：`frontend/src/api/modules/accounts.ts` |
| M | `frontend/src/components/account-model-access-field/AccountModelOption.vue` | D、F | 接入：`frontend/src/views/accounts/components/AccountModelOption.vue` |
| M | `frontend/src/components/account-model-access-field/index.vue` | D、F | 接入：`frontend/src/views/accounts/components/AccountModelAccessField.vue` |
| M | `frontend/src/components/api-key-config-modal/client.ts` | D、F | 接入：`frontend/src/views/api-keys/utils/codexConfig.ts` |
| A | `frontend/src/components/daybreak-flags/index.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/i18n/locales/en/accounts.json` | C1、C2、D、B、F | 接入：同路径原生实现 |
| M | `frontend/src/i18n/locales/zh-Hans/accounts.json` | C1、C2、D、B、F | 接入：同路径原生实现 |
| M | `frontend/src/i18n/locales/zh-Hant/accounts.json` | C1、C2、D、B、F | 接入：同路径原生实现 |
| M | `frontend/src/providers/accounts.ts` | C1、F | 接入：原生 useAccountEditor.ts 与 AccountEditModal.vue 承载传输偏好，不引入插件编辑器 |
| M | `frontend/src/providers/openai/accounts/OpenAiAccountConnectionEditor.vue` | C1、F | 接入：原生 useAccountEditor.ts 与 AccountEditModal.vue 承载传输偏好，不引入插件编辑器 |
| M | `frontend/src/providers/openai/accounts/connection.ts` | C1、F | 接入：原生 useAccountEditor.ts 与 AccountEditModal.vue 承载传输偏好，不引入插件编辑器 |
| M | `frontend/src/providers/openai/accounts/useConnectionEditor.ts` | C1、F | 接入：原生 useAccountEditor.ts 与 AccountEditModal.vue 承载传输偏好，不引入插件编辑器 |
| M | `frontend/src/views/accounts/components/AccountBatchEditModal.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/components/AccountEditModal.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/components/AccountIdentityCell.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/components/AccountSettingsFields.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/components/AccountTableActions.vue` | D、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/components/account-connection-test-modal/useAccountConnectionTest.ts` | D、F | 接入：`frontend/src/views/accounts/composables/useAccountConnectionTest.ts` |
| M | `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | D、F | 接入：`frontend/src/views/accounts/components/AccountQuotaSummaryCell/index.vue` |
| M | `frontend/src/views/accounts/components/account-status-badge/index.vue` | C2、F | 接入：`frontend/src/views/accounts/components/AccountStatusBadge/index.vue` |
| M | `frontend/src/views/accounts/components/account-status-badge/presenter.ts` | C2、F | 接入：`frontend/src/views/accounts/components/AccountStatusBadge/presenter.ts` |
| M | `frontend/src/views/accounts/composables/useAccountsQuery.ts` | C2、F | 接入：同路径原生实现 |
| M | `frontend/src/views/accounts/index.vue` | D、F | 接入：同路径原生实现 |
| M | `release/notes.md` | X | 排除：不覆盖自有版本与发布说明 |
| M | `release/version.yaml` | X | 排除：不覆盖自有版本与发布说明 |
