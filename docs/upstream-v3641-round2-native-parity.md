# NewCPR 第二轮官方增量差异账

本次接在 NewCPR `2a6c22143858e7c383054a90b7a2e05c45a78d8b` 之上，不重做上一轮，不把工作树当成线上版本。
上游主仓 `23bddfdf8eef3fb92acaa961ce85c1c96bf52abc` 至 `a8e2893f6d952b190439eb335b548905b61177cb`；
UI `4ff8a588a8028d239479ea17006cad66ae3587a9` 至 `a894d25c1b714ff84a339a65b1ea2c1f47bd0be7`。
归因按上述两端源码差异，不把后续修复算成上轮漏合。未读取部署状态。执行范围遵守[合并清单](upstream-integration-checklist.md)。

## 调用链与差异

### A1 协议和恢复 `ab87bce5`

- `gateway-protocol` 的 Chat 和 Responses 入口提取必需搜索事实，`operation/mod.rs` 消费。`prompt_cache_key` 返回原始字符串，OpenAI 的 `credential/affinity.rs`、Responses 传输和 xAI `transport/request/identity.rs` 各自处理空白与隔离；不把可选工具强制视为必需。
- `engine/coordinator.rs` 在成功终态取响应观测，缺失才取准备值。Provider 指定可恢复的传输，OpenAI HTTP/SSE 对应 WS；失败终态不产生传输恢复。`engine/mod.rs` 的错误分类经 `execution_buffer.rs` 到 PostgreSQL `execution.rs`，原始错误、质量触发、费用快照和交付边界不变。不增加重试、不修改真实出站协议。
- 两条关联均从上次结束算至本次开始，含 0 和 30 秒。完整重放只选最近一条；传输恢复限同下游 Key、会话、Provider，且为上游不可用、发送不明、未交付的 WS 失败。`required_search_depends_on_the_protocol_and_tool_choice`、`recovery_uses_the_observed_transport_only_on_success` 和 `transport_recovery_is_inclusive_and_requires_same_key_and_undelivered_session` 分别覆盖协议、协调器和真实库；不把分层用例当作真实厂商重连。

### A2 画像和审计 `93f274a4`

- API → Admin `model/settings.rs` 与设置、下游 Key 单改/批改 → `postgres/{mod,runtime_settings,client_keys,outbound_user_agent}.rs`。提交含删除最多 256 项，单项编码上限 64 KiB；事务内剔除被替换项后计留存，批量对每个 Key 独立合并，失败回滚。保留已知平台约束和旧客户端省略语义，不自动删旧数据。
- 本仓 `load_request_profile` 缺值使用内存默认，不产生官方首次初始化写入。两个独立出站配置并发争最后一个名额才是本仓实际可写路径。`profile_bounds_count_deletions_and_measure_the_encoded_object`、`request_profiles_check_retained_entries_and_audit_actual_changes`、`concurrent_profile_writes_reserve_the_last_slot_once_and_audit_only_changes` 分别覆盖输入、合并、并发。
- `changed_settings` 比较业务值，不计修订号、定价或独立管理员密钥。`changed_fields.rs` 在配置锁内读取可编辑字段，分组排序，金额按精确十进制值比较；URL 和画像不以原文进入审计，最终只写字段名和作用域转变。账号编辑保留 `custom_name`、购入成本、出口、配额和质量恢复归属，图标只在明确提交时比较。批改取字段并集，无变化不伪造字段，不取消原有审计事件或修订号。
- 回归还包括 `settings_revision_audit_failure_rolls_back_and_key_rotation_preserves_drafts`、`batch_key_changes_preserve_unselected_fields_and_roll_back_the_whole_selection`、`platform_icons_are_account_owned_and_survive_native_credential_changes`。`concurrent_price_edits_preserve_other_models_and_sync_preserves_manual_prices` 先保存相同的非默认设置草稿，隔离定价变化后核对字段为空。

### A3 备份与清理 `b49d566a`

- `admin/backups.rs` 传天数，Admin `use_case/backup.rs` 与 `backup/task.rs` 共用 `build_backup_seed`。对象键和期限按一次创建时刻计算，零天不过期，无法表示返回 400，手动入队存储版本失效返回 409。保留本仓旧归档格式保护。
- `postgres/backup.rs` 事务内核对启用、Cron、时区、游标、保留期及存储版本。失效计划不推进；当前计划遇已存在的活动任务或同一计划时刻仅撤销插入，推进已处理游标；其他错误整体回滚。旧异常计划不饿死手动任务。`retention_cutoff` 用于按天清理与账号统计，未改变手动零天清理语义。
- `overdue_schedule_uses_creation_time_for_expiration`、`invalid_existing_schedule_does_not_block_queued_manual_backups`、`invalid_backup_lifetime_is_rejected_before_queue_or_schedule_changes`、`storage_rotation_pauses_schedule_and_rejects_stale_verification`、`scheduled_insert_dedupes_by_logical_time`、`cutoff_preserves_utc_time_and_ignores_disabled_or_unbounded_windows`。插件专用 `usage_data` 不迁入；原生 `PageSize` 仍为 1 至 200，下游 Key 独立游标不改。

### B1 账号与仪表盘 `ee56a8cf`

- OpenAI、xAI 的 OAuth 声明可预测，Antigravity 的模型组额度只读及刷新、不做整号预测。Admin `use_case/accounts.rs` 在调用 Provider 或读预测历史前分别检查，API `accounts/wire.rs` 输出独立能力；不支持返回 400，不与样本不足混用。原生 `use_case/openai.rs` 已检查后台刷新。`resolve_account_usage` 保留空窗口周期；不引入上游 Key 消费窗口。
- Provider 实例的正反例：`openai_quota_capabilities_require_oauth`、`xai_quota_capabilities_require_oauth`、`model_group_quota_capabilities_exclude_account_forecasts`。除 OAuth 之外还核对未知类型不会意外获得能力。
- `accounts/index.vue`、额度面板、预测弹窗和缓存分别检查读、刷新与预测；刷新撤权时不再请求报告。表头说明按保留期累计 Token 排序，单行展示所属窗口。`quota_read_refresh_and_forecast_are_independent`、`read_only_quota_allows_read_but_rejects_refresh_and_forecast` 及 `accounts-refresh`、`account-forecast-cache` 用例覆盖拒绝与重新读取。
- `provider_accounts/runtime.rs` → `observability/admin_adapter.rs` → Admin → `observability/presenter.rs` → `useDashboard`。沿用 Redis 冷却、保护与租约端口；模型限制只认当前凭据版本且未到期，计入限流展示但不扣除其他模型可用的整号容量。保留显式并发上限和透支通过判断。不以展示的 `normal` 代替 `available`，卡片用 `credentials.unavailable`。缺租约时使用量和剩余槽位未知，空池为零。
- `dashboard_account_metrics_with_cooldowns_should_only_reclassify_eligible_accounts`、`dashboard_reuses_one_bounded_account_snapshot_for_counts_and_slots` 和 `missing_slot_detail_counts_model_limited_accounts_as_available`。模型限制组合用例使用受控端口；单独的 Redis 测试不等同于生产仪表盘全链路。

### B2 互联 `ac60ce51` 与 B3 系统更新 `6617cd27`

- 本仓为 `gateway-api/openai/peer_link` → `PeerLinkService` 下游导出，不存在对应主动上游共享刷新消费者。不引入上游 Key、轮询、403 分类和退避。保留 `requires_authentication_explicit_sharing_and_bound_groups_and_rejects_query_overrides` 和 `account_identifiers_are_isolated_per_key_and_peer_queries_have_separate_rate_limits`，只证明导出侧合同。
- Admin 校验显式目标，Host `system_update/{mod,release,discovery,metadata}.rs` 统一运行版本，安装前核对目标、通道和大版本。保留本仓目标去空格、发行索引、资产校验、更新状态和重启流程。`startup_and_updater_require_a_parseable_running_version`、`invalid_targets_do_not_create_state_or_request_assets` 验证无效输入，不实际更新。排除插件启动、SDK、包体校验和重启兼容确认。

### C1 至 C4 管理端

| 来源 | 原生接入、边界与回归 |
| --- | --- |
| C1 `323840ca`、UI `a894d25c` | `useStablePagedQuery` → `useOpsErrorsTable` 立即选择，失败或主动取消回到确认页，筛选变更不复活旧结果。`BaseTablePagination.vue` 受父级控制，宽屏七数字、跳五页，页数缩减通知，窄屏按宽度收缩。保留既有 `usePagedQuery` 与下游 Key 游标链、主题和三语；`pagination-and-group-access` 及双引擎覆盖。 |
| C2 `276d014d` | 管理布局按认证状态启停 Pinia `system-update`，保持侧栏、关于和更新弹窗订阅。关弹窗继续跟踪，退出或销毁时中止连接和轮询，世代隔离旧回包，不取消服务器任务。设置与排班草稿在会话有效时拦截；失效后解除已有等待。`system-update` 和实际离开确认用例。 |
| C3 `7e4496b2` | `account-groups` 仅禁用有关联分组时按游标读取名称。关闭或切换即取消，读取失败或游标重复保留计数，避免无限循环。提示只失去该组授权，不改后端授权。`pagination-and-group-access` 覆盖首屏、保存、删除、零关联、多页、重开和失败。 |
| C4 `a8e2893f` | `useRequestState`、`useProxyBatchTesting` 和 `useProxyBatchTest` 控制互斥、取消和结果归属；已发未确认与尚未发送分开，不自动重放。`proxies/index.vue` 新地址只探测，保留已存代理和绑定。`proxy-batch` 覆盖错配、晚到与失败分类。沿用原生批量表单和解析、共享分析类型，不为目录移动引入第二套组件。 |

### D1 文档 `8a633fba`

更新 API、架构、主题和对应 Trellis 合同。保留自有 Team、计费、质量、调度、出口、托管、周额度恢复、节日与发行流程。不恢复退役 Excel/BPS、PRISM，不新增插件和独立 Key 自助入口。官方第二轮移植时未改 SQL，保留 `0117`；下述复查修复另增本仓迁移 `0118`。现有 `v3.67.0` 升级计划仅覆盖至 `0116`，不能用于包含 `0117`、`0118` 的部署。

## 验证范围

在获准的隔离主机运行，使用专用 PostgreSQL 18、Redis 8、回环传输和模拟外部服务。旧前端上只读仍刷新、预测入口显隐、受控分页、代理取消和更新会话用例失败；分组用例因旧实现等待预取而中断，不算完整旧套件。刷新后撤销预测的定向用例另复现一次多余请求，新逻辑不再发起。未逐个在旧后端重放全部新增断言。

初轮后端发现手动备份测试错误命中旧归档保护、八个 API 正例未声明刷新能力、购入成本测试在 `0108` 读取 `0110` 才有的图标列。修正夹具并改为显式编辑时才读写图标，保留拒绝用例和旧迁移终点。这 10 项在工作区复跑中逐项通过。一次并行编译内存不足，不计入验收。前端设置页首次遇开发服务器依赖重载，使用相同断言重跑。

新增恢复边界用例首次因合成请求 ID 缺少 `req_` 前缀而未进入断言。修正后在 PostgreSQL 验证恰好 30 秒时记录 `30_000` 毫秒，超出 1 微秒、已交付、不同 Key 或会话均不关联，并保留原失败类型。三个 Provider 能力用例首次因合成账号 ID 缺少 `acct_` 前缀失败，修正 ID 后保留全部 OAuth 和未知类型断言。未放宽生产 ID 校验。

Rust 工作区复跑剔除两个子进程重复报告后，原始结果为 5250 通过、28 失败、1 默认忽略。28 项中有 3 项运行了旧 ID 夹具；另 25 项位于 OpenAI 集成测试，补编替换同路径程序期间，24 项通过 `current_exe()` 启动隔离子进程时找不到程序，1 项等待子进程回环请求超时。后续停止补编，固定程序复测。不修改业务逻辑、断言、超时时间或忽略列表。

两组各 7 项定向测试均通过，覆盖保留期限、画像、价格审计、传输恢复与三种 Provider 能力，重叠项不累加。最终 `cargo fmt --all -- --check`、工作区全目标全特性 `cargo check` 和 `cargo clippy`（拒绝警告）通过。既有 115 项迁移冻结校验通过，包含 `0117`。

OpenAI 集成测试程序独立整组复跑 1453 项全部通过，包括上述 25 项和账号能力用例。以最终测试程序 `--list` 清单为准，按程序和完整用例名核对工作区复跑及其后的复测，5280 项一一匹配，无缺项或多项：5279 通过，0 遗留失败，1 默认忽略（需联网下载内核的 `mihomo::tests::official_kernel_relays_reloads_rejects_and_stops`）。这是全量加复测的去重结果，不是单次全绿。

前端修复后 830 项通过、零跳过，强制类型检查、ESLint 和生产构建通过。Chromium 与 WebKit 在 1440、390、320 宽度核对简中、繁中和英文分页、方向跳转、键盘、拒绝更新、缩页及会话失效。1440、390 宽度另验设置保存重读、节日开关和减少动态效果。分组禁用两页名称用例在两引擎都复现长名称溢出（659 对 334 或 400），改为完整换行后复测四组均无溢出。代理编辑新地址只发草稿探测；批测中止后两条已发结果待确认，第三条未发。上述浏览器用例只使用合成响应。

不覆盖真实 Provider 远端、真实代理出口、外部对象存储、在线更新、生产流量、发布身份或完整 Git 历史。快照结果不代替发布门禁。

## 第二轮复查修复

- A2：旧 `0082` 限制 `jsonb::text` 为 16 KiB，导致合法的 16 KiB 提示词连同字段名写入失败。
  新增 `0118`，保留模式与 UA 校验，按紧凑 JSON 字节限制整项 64 KiB。历史行整行对照、
  全局设置写入、独立画像写入、嵌套对象的 65536/65537 字节边界及拒绝后的配置与修订号均在 PostgreSQL 验证。
- A2：旧全局重置删除记录，`custom` 和 `custom-auto-version` 不出现在结构化投影中，变更字段为空。
  同一事务仅更新非默认行，保留迁移归档，合并实际重置和结构化投影差异，仅记一次字段名。
  `request_profiles_reset_audits_legacy_overrides_once_and_preserves_archive` 同时核对省略、缺失与重复重置。
- C1：`useOpsErrorsTable` 同步清空失效快照和已确认页。旧版撤销筛选后列表为空、总数仍为 37；
  `pagination-and-group-access` 覆盖真实筛选参数、防抖期间撤销、同一轮撤销与手动翻页不重复请求。
- C2、C4：`upstream-v3641-dialogs.mjs` 在旧版观察到开窗两轮请求、批测中两个探测按钮仍可用。
  布局保留会话清理与侧栏读取，弹窗独占完整加载。批测只暂停草稿探测，编辑、保存和取消仍可用。
  Chromium、WebKit 各在 1440、390、320 宽度验证连续两次打开各一轮请求、批测提示和按钮恢复后的草稿探测。

## 固定树路径索引

路径按两端固定树净差异列出；重命名按目标计一项。批次含同一路径的中间提交。接入指必要接入（含本仓等价测试），保留指本仓已有行为或无需迁入的组织差异，排除服从上文边界。不是文件逐字节相同或每个厂商都已实测的声明。

### 主仓（186）

| Git | 官方路径 | 批次 | 处置 |
| --- | --- | --- | --- |
| M | `README.md` | D1 | 保留：本仓部署、迁移顺序与产品边界 |
| M | `backend/apps/gateway/src/bootstrap/command.rs` | B3 | 排除：插件装配；公共运行版本改在 Host 验证 |
| M | `backend/apps/gateway/src/bootstrap/plugins.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/apps/gateway/src/bootstrap/server.rs` | B3 | 排除：插件装配；公共运行版本改在 Host 验证 |
| M | `backend/apps/gateway/src/bootstrap/startup.rs` | B3 | 排除：插件装配；公共运行版本改在 Host 验证 |
| M | `backend/apps/plugin-cli/README.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/backup/policy.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/backup/task.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/accounts.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/backup/mod.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/client_keys.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/observability.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/plugins/mod.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | B1 | 保留：原生周期语义；排除上游 Key 窗口 |
| M | `backend/crates/gateway-admin/src/model/retention.rs` | A3 | 接入：Admin 公共截止函数与原生保留期测试 |
| M | `backend/crates/gateway-admin/src/model/settings.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/model/usage_data/mod.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-admin/src/ports/backup.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/ports/peer.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/src/ports/system.rs` | B3 | 排除：插件重启确认变更；保留原生鉴权和重启 |
| M | `backend/crates/gateway-admin/src/ports/usage_data.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/use_case/backup.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/use_case/client_keys.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/use_case/credential_mutation.rs` | B1 | 保留：原生后台刷新已查能力，无上游互联 |
| M | `backend/crates/gateway-admin/src/use_case/observability/service.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/use_case/peer_link/upstream/accounts.rs` | B1 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/src/use_case/peer_link/upstream/mod.rs` | B1 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/src/use_case/peer_link/upstream/refresh.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/src/use_case/plugins/artifacts.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/use_case/plugins/instances/configuration.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/use_case/plugins/official.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/use_case/settings.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/src/use_case/system/preflight.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/src/use_case/system/service.rs` | B3 | 保留：原生 Admin 校验，去除插件依赖 |
| M | `backend/crates/gateway-admin/src/use_case/usage_data/mod.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-admin/src/use_case/usage_data/validation.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-admin/tests/backup/policy.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/backup/support.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/backup/task.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/model/mod.rs` | A2 | 保留：现有 settings 测试模块已经注册 |
| M | `backend/crates/gateway-admin/tests/model/retention.rs` | A3 | 接入：Admin 公共截止函数与原生保留期测试 |
| A | `backend/crates/gateway-admin/tests/model/settings.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/backup.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/observability/dashboard.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/peer_link/upstream/mod.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/tests/use_case/peer_link/upstream/refresh.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-admin/tests/use_case/plugins/usage_data.rs` | A3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/tests/use_case/system/preflight.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-admin/tests/use_case/system/service.rs` | B3 | 保留：原生 Admin 校验，去除插件依赖 |
| M | `backend/crates/gateway-admin/tests/use_case/usage_data/contract.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | B1 | 保留：原生空窗口周期；能力从 wire 输出 |
| M | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/src/admin/backups.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/src/admin/client_keys.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/src/admin/observability/presenter.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/src/admin/system.rs` | B3 | 排除：插件重启确认变更；保留原生鉴权和重启 |
| M | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/tests/admin/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/tests/admin/observability/response.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-api/tests/admin/plugins/usage_data.rs` | A3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-core/src/account/model.rs` | B1 | 保留：整号状态仍由 Core 判定，模型限制属展示层 |
| M | `backend/crates/gateway-core/src/engine/coordinator.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-core/src/engine/mod.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-core/src/engine/observation.rs` | A1 | 接入：engine/mod.rs 持有终态和恢复事实 |
| M | `backend/crates/gateway-core/src/engine/provider.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-core/src/operation.rs` | A1 | 接入：operation/mod.rs 复用协议事实 |
| M | `backend/crates/gateway-core/tests/engine/execution/mod.rs` | A1 | 接入：对应 execution.rs 与本地质量、账务链路 |
| M | `backend/crates/gateway-host/src/peer.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-host/src/plugin_distribution/mod.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-host/src/system_update/config.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/src/system_update/discovery.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/src/system_update/metadata.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/src/system_update/operations.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/src/system_update/release.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/tests/config.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-host/tests/peer.rs` | B2 | 排除：主动互联客户端，保留下游共享导出 |
| M | `backend/crates/gateway-host/tests/system_update/operations.rs` | B3 | 接入：B3 对应原生调用链或回归 |
| M | `backend/crates/gateway-plugin/runtime/src/package/validation.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/runtime/tests/package/validation.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/README.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/docs/capabilities.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/docs/manifest.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/docs/upstream-adapters.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/docs/usage-data.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-plugin/sdk/src/manifest.rs` | B3 | 排除：插件专用能力、合同或文档 |
| M | `backend/crates/gateway-protocol/src/capabilities.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-protocol/src/chat_completions/request.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-protocol/src/request.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-protocol/tests/request.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/admin_adapter.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/bundle.rs` | B1 | 保留：已有冷却与租约端口，扩展 Redis 实现 |
| M | `backend/crates/gateway-store/src/postgres/backup.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/client_keys.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/control_plane.rs` | A2 | 接入：postgres/mod.rs 与 runtime_settings 测试 |
| M | `backend/crates/gateway-store/src/postgres/execution/mod.rs` | A1 | 接入：对应 execution.rs 与本地质量、账务链路 |
| M | `backend/crates/gateway-store/src/postgres/execution_buffer.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/observability/admin_adapter.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/observability/analytics/accounts.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/observability/mapping.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | A2、B1 | 接入：A2、B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | B1 | 保留：本仓已有累计用量排序和状态筛选 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/repository.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/runtime.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/retention.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/runtime_settings.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/src/postgres/usage_data/aggregates.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-store/src/postgres/usage_data/mod.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-store/src/postgres/usage_data/records.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-store/tests/postgres/backup.rs` | A3 | 接入：A3 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/client_keys.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/control_plane.rs` | A2 | 接入：postgres/mod.rs 与 runtime_settings 测试 |
| M | `backend/crates/gateway-store/tests/postgres/execution/mod.rs` | A1 | 接入：对应 execution.rs 与本地质量、账务链路 |
| M | `backend/crates/gateway-store/tests/postgres/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/pricing.rs` | A2 | 接入：并发价格编辑后重交相同设置，审计字段应为空 |
| M | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | A2 | 接入：A2 对应原生调用链或回归 |
| M | `backend/crates/gateway-store/tests/postgres/usage_data/mod.rs` | A3 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/gateway-store/tests/postgres/usage_data/read.rs` | A3、B1 | 排除：插件用量服务；原生分页和保留期另核对 |
| M | `backend/crates/providers/openai/src/admin/provider.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/providers/openai/src/provider/mod.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/providers/openai/src/transport/correlation.rs` | A1 | 接入：credential/affinity.rs 取原始键 |
| M | `backend/crates/providers/openai/src/transport/protocol/responses.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/providers/openai/tests/admin/provider.rs` | B1 | 接入：原生 Provider 的 OAuth 与未知类型能力对照 |
| M | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/providers/xai/src/admin/provider.rs` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `backend/crates/providers/xai/src/transport/request/identity.rs` | A1 | 接入：A1 对应原生调用链或回归 |
| M | `backend/crates/providers/xai/tests/admin/quota.rs` | B1 | 接入：原生 Provider 的 OAuth 与未知类型能力对照 |
| M | `backend/migrations/README.md` | D1 | 保留：本仓部署、迁移顺序与产品边界 |
| M | `deploy/README.md` | D1 | 保留：本仓部署、迁移顺序与产品边界 |
| M | `docs/api.md` | D1、A1、A2、A3、B1 | 接入：修订本仓现行合同 |
| M | `docs/architecture.md` | D1、A3、B1 | 接入：修订本仓现行合同 |
| M | `docs/development.md` | D1 | 保留：沿用本仓开发和验收流程 |
| M | `docs/plugins.md` | D1 | 排除：插件专用能力、合同或文档 |
| M | `docs/theme.md` | D1 | 接入：修订本仓现行合同 |
| M | `frontend/package.json` | C1 | 保留：锁定 UI 行为转入内置分页，无依赖升级 |
| M | `frontend/pnpm-lock.yaml` | C1 | 保留：锁定 UI 行为转入内置分页，无依赖升级 |
| M | `frontend/src/api/modules/accounts/types.ts` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/api/modules/dashboard.ts` | B1 | 保留：现有 Dashboard 与 Usage 共用类型，不搬目录 |
| M | `frontend/src/api/modules/key-usage.ts` | B1 | 排除：独立 Key 自助页；保留下游 Key 管理 |
| M | `frontend/src/api/modules/settings/system.ts` | C2 | 保留：沿用现有 Pinia 订阅及 API 请求参数 |
| M | `frontend/src/api/modules/usage.ts` | B1 | 保留：现有 Dashboard 与 Usage 共用类型，不搬目录 |
| R100 | `frontend/src/api/modules/analytics.ts` → `frontend/src/api/types/analytics.ts` | B1 | 保留：现有 Dashboard 与 Usage 共用类型，不搬目录 |
| A | `frontend/src/composables/useAdminDraftGuard.ts` | C2 | 接入：设置和排班复用登录状态及原有离开确认 |
| M | `frontend/src/composables/useStablePagedQuery.ts` | C1、C4 | 接入：C1、C4 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/en/accounts.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/en/dashboard.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/en/groups.json` | C3 | 接入：C3 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hans/accounts.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hans/dashboard.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hans/groups.json` | C3 | 接入：C3 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hant/accounts.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hant/dashboard.json` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/i18n/locales/zh-Hant/groups.json` | C3 | 接入：C3 对应原生调用链或回归 |
| M | `frontend/src/layout/components/AppSidebar.vue` | C2 | 保留：沿用现有 Pinia 订阅及 API 请求参数 |
| M | `frontend/src/layout/components/system-update-modal/index.vue` | C2 | 保留：沿用现有 Pinia 订阅及 API 请求参数 |
| R088 | `frontend/src/stores/modules/system-update.ts` → `frontend/src/layout/composables/useSystemUpdate.ts` | C2 | 接入：Pinia store 由管理布局按会话启动、销毁 |
| M | `frontend/src/layout/index.vue` | C2 | 接入：C2 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/components/account-quota-forecast-modal/index.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/components/account-quota-forecast-modal/useAccountQuotaForecast.ts` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/components/account-quota-panel/index.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/components/account-schedule/index.vue` | C2 | 接入：C2 对应原生调用链或回归 |
| M | `frontend/src/views/accounts/index.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/dashboard/components/DashboardOverview.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| M | `frontend/src/views/dashboard/components/account-overview/index.vue` | B1 | 接入：B1 对应原生调用链或回归 |
| A | `frontend/src/views/groups/components/AccountGroupDisableDialog.vue` | C3 | 接入：account-groups 页面原生确认框与按需读取 |
| M | `frontend/src/views/groups/composables/useAccountGroups.ts` | C3 | 接入：C3 对应原生调用链或回归 |
| M | `frontend/src/views/groups/index.vue` | C3 | 接入：C3 对应原生调用链或回归 |
| M | `frontend/src/views/key-usage/composables/useKeyUsage.ts` | C4 | 排除：独立 Key 自助页；保留下游 Key 管理 |
| M | `frontend/src/views/plugins/composables/usePluginInstallation.ts` | C4 | 排除：插件专用能力、合同或文档 |
| M | `frontend/src/views/plugins/composables/usePluginManagement.ts` | C4 | 排除：插件专用能力、合同或文档 |
| M | `frontend/src/views/plugins/composables/usePluginUpdateCheck.ts` | C4 | 排除：插件专用能力、合同或文档 |
| M | `frontend/src/views/proxies/components/proxy-form-modal/ProxyBatchCreateFields.vue` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| M | `frontend/src/views/proxies/components/proxy-form-modal/ProxyBatchResults.vue` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| A | `frontend/src/views/proxies/components/proxy-form-modal/batchInput.ts` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| M | `frontend/src/views/proxies/components/proxy-form-modal/index.vue` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| M | `frontend/src/views/proxies/components/proxy-form-modal/useProxyBatchCreate.ts` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| M | `frontend/src/views/proxies/composables/useProxies.ts` | C4 | 接入：proxies/index.vue 与 useProxyBatchTesting |
| M | `frontend/src/views/proxies/composables/useProxyBatchTest.ts` | C4 | 接入：C4 对应原生调用链或回归 |
| M | `frontend/src/views/proxies/utils/batch.ts` | C4 | 保留：原生批量输入、解析、结果组件；复用 C4 取消逻辑 |
| M | `frontend/src/views/settings/composables/useSettingsLeaveGuard.ts` | C2 | 接入：C2 对应原生调用链或回归 |
| M | `modules/ui` | C1 | 保留：锁定 UI 行为转入内置分页，无依赖升级 |

### UI（11）

| Git | 官方路径 | 批次 | 处置 |
| --- | --- | --- | --- |
| M | `playground/components/pagination.md` | C1 | 保留：无独立演示站，验收内置表格 |
| M | `playground/examples/PaginationDemo.vue` | C1 | 保留：无独立演示站，验收内置表格 |
| M | `src/components/pagination/Pagination.vue` | C1 | 接入：BaseTablePagination 与 pagination.ts |
| A | `src/components/pagination/__tests__/pagination.browser.test.ts` | C1 | 接入：分页单测与双引擎浏览器用例 |
| M | `src/components/pagination/__tests__/pagination.test.ts` | C1 | 接入：分页单测与双引擎浏览器用例 |
| M | `src/components/pagination/types.ts` | C1 | 接入：BaseTablePagination 与 pagination.ts |
| M | `src/components/pagination/utils/pagination.ts` | C1 | 接入：BaseTablePagination 与 pagination.ts |
| M | `src/locale/lang/en.ts` | C1 | 接入：内置 ui.json 三语与现有类型 |
| M | `src/locale/lang/zh-Hans.ts` | C1 | 接入：内置 ui.json 三语与现有类型 |
| M | `src/locale/lang/zh-Hant.ts` | C1 | 接入：内置 ui.json 三语与现有类型 |
| M | `src/locale/types.ts` | C1 | 接入：内置 ui.json 三语与现有类型 |
