# CPR v3.58.0 原生功能接入核对账

本轮是固定版本的选择性移植，不是直接合并官方完整产品树。逐文件清单与行为边界共用本账，不以文件相同代替入口验收。

## 固定来源

- 上次官方基线：`01cebb810dd13dff4620dadb2022b978eebba4b8`
- 本轮官方目标：`fbf1aa1d9be212c2867143508e6124d8975461e2`，v3.58.0，13 个提交、161 个文件。
- UI：`305d01af72f7a6353a5c01ec10ac27eae3ec8450` → `8228b10d8f4b02bda468a075f7f87358630c0581`，v0.13.5，46 个文件。
- 本地开发基线：`64705033ba`，Excel 退役；另接入 `e6647bd1a74495cd6eadc2281409b2eaf35d7e1f` 和 `de2380b6649b3fee20224cb584daf050fc3c6431` 的原生目录隔离修复。最终复查另接入源工作树的六文件浮层焦点补充修复；保留本轮已验证的客户端身份夹具，适配共享 Popover 新版键盘焦点规则。源工作树保持原状。
- 本账记录源码实施与验证；标签不代表部署，不把开发工作树当作当前线上版本。本轮未重新核验生产源码。

## 行为账与调用链

| 行为 | 官方来源 | 本地真实接入与错误/边界 | 回归证据 |
| --- | --- | --- | --- |
| 细分错误与去除队列依赖环 | 7633a6236855、3ec00a152cfe | Provider OpenAI/AGY/XAI → Core GatewayError/执行准入/恢复 → API openai/error → HTTP/WS/GenAI；usage 显示原错误信息 | API local_pool_exhaustion、WS locally_exhausted_account_pool；Core queue/key_wait/coordinator；Provider selector；Store budget；本地采集/诊断导出和增量/重建统计 |
| AGY 辅助搜索 | 44cc0757a3dc | GenAI 解码独立搜索 → RuntimeSnapshot helper → 每账号目标权限/输出上限 → AGY candidates/execute；显式映射与同名原生型号优先 | native_search_helper_routes_only_to_each_authorized_accounts_own_target；native_search_routes_the_client_helper_and_groups_and_preserves_grounding |
| 下游 Key 有效期 | 9684b9d00f83 | API create/update/list → Admin 校验 → PgClientKeyStore → snapshot → 每次 authorize；Pg budget 和被动 peer_link 再检查当前有效期 | wire/admin invalid pairs、PG roundtrip/clear/admission、existing_websocket_rechecks_key_expiry_without_a_snapshot_update |
| 重置立即开窗 | 9684b9d00f83 | reset-budget → Admin → Key 行锁内 resetAt、24h/168h、审计；结算保留 late-charge fence；不修改未选窗口 | manual_reset_opens_selected_windows、late_charges_and_new_usage、budget_reset 原子/审计测试 |
| 代理目标 | 0cfaca2a2b15 | targets GET/POST 与 targets/test → Admin → CAS Store/HttpProxyProbe；首响应、不跟跳转、trace 有界；配置与常规 lastTest 分离 | API site_tests_use_saved_targets、Host 真实模拟代理、PG proxy_test_targets、前端取消/并发/过期版本 |
| 三平台配置 | 2ec300ecf446 | reveal → useApiKeyUse/ClientImportModal → clientConfig/ccswitchImport → Codex、Grok Build、AGY；关闭后清明文 | client presets 前缀/协议；桌面和手机配置切换 |
| 账号体验 | 2ec300ecf446、4c49ddb47998 | 测试型号 filterable+真实 ID；邮箱溢出全文；AGY 预测入口及 handler 防护；原生额度窗口不引入互联陈旧数据 | 原账号 SSR/浏览器；测试型号和全文共享组件检查 |
| 表单和生命周期 | be58d38aef2b、0cfaca2a2b15、UI 0.13.5 | 密码/调度 Form 校验；BaseModal 退场保留内容；settings/privacy 即时取消、afterLeave 清理；Toast hover/focus 暂停 | modal-exit-lifecycle；Node 生命周期/校验；共享控件浏览器 |
| 迁移与恢复 | 591dead0ec82 | 官方未发布迁移合并为本地追加 0106；不改历史 0001–0105；备份恢复保留新列 | validity_upgrade_preserves_existing_keys_settings_and_retired_route_facts；business backup restore |

## 本地消费链补齐

- 新的 `account_pool_quota_exhausted` 继续经过 Core 恢复与 HTTP/WS 错误出口；采集证据和前端诊断导出原先只有旧分类白名单，现补入稳定新分类，仍不复制错误原文。
- 本地统计原来按 `rate_limited`/`quota_exhausted` 或 HTTP 429 计数。WS 握手已是 101、上游状态缺失时，分类拆分不能丢失原来的限额计数；增量、整桶重建及迟到 ops 投影同步识别新类别。此适配不改原生转发或调度。
- 源工作树补充修复的 `BasePopover.closed` 在实际退场结束后通知，快速重开不发送旧通知；账号缺失模型清理保留外部新焦点，入口禁用后回到可用刷新按钮。与本次位置计算和键盘焦点规则合并后重新做浏览器验证；未恢复 Excel 功能。

## 保留差异与理由

1. 每账号 WS opening 名额、请求并发、连接回收、身份/出口及现有严格模式保持原合同；本轮只替换适用错误分类，不改发送状态或换号预算。Key 预算公开错误码仍保留本地 `key_daily_budget_exceeded`/`key_weekly_budget_exceeded`。
2. 仅追加 0106；已有北京时间自然日/七天日历规则在手动窗口结束后继续执行。官方插件 origin 分支不导入；本地管理员 reset 使用 24h/168h。
3. AGY 本地模型能力用 `generation_protocol` 判断同名原生型号；保留 model presentation、pricing、privacy、tuning 和现有账号目录。Excel-only 目录来源过滤同步接入，历史日志继续可读。
4. 本地只有管理员会话，无官方独立 Key 登录和 `/v1/usage`；不凭本次增量新增这些产品。CC Switch 明确 `usageEnabled=false`。Codex 继续输出 config/auth 并兼容旧 CC Switch JSON 载荷；macOS/Linux 相同路径共用一个选项。
5. 有效期使用浏览器原生 `datetime-local`，新输入精确到秒；编辑时保留未改端点的原始 RFC3339 值（包括回拨小时和微秒），两端未改时不发送 `validity`。省略该字段的更新也不在审计中列入有效期。状态、详情、表单和有效期校验均使用当前语言。时间展示沿用浏览器时区，API 返回原始 validity 与查询时 status，不新增官方部署时区 display 字段。
6. BaseModal 保留即时 model=false 和 afterLeave 名称，所有现有取消观察仍在关闭时执行。官方延迟 model 更新和 closed 改名不机械移植。全体 BaseModal 消费者共享退场后销毁；直接控制 v-if 的父组件另核对。
7. Toast 保留字符串 ID 服务，将 hover/focus 暂停、剩余时长、长文本滚动接入。本地无消费者的 appendTo、dedup、actions 等库 API 不扩展；不是整个官方通知模块的逐字复制。
8. 共享控件保留 QX、多文字分组标签、2FA/customName、自定义主题及 cp token。原生账号没有 notes 或互联 stale/amount，不新增专属数据。批量 Key 编辑已有“仅勾选字段生效”，保留这一行为，单个共享开关对齐分段选项。
9. 排除插件和上游 API Key 账号产品、主动互联刷新；但同提交内有效期校验、通用错误、表单/浮层/生命周期均分别接入。保留已有被动共享和 Antigravity/xAI 原生能力。
10. 更新本地版本和更新说明，但 `published` 仍为空，不能宣称已生成官方发布通道或安装资产。
11. 自定义目标默认只测当前代理；仅当当前行也在多选集合内时，才提供带可见数量的批测选项。管理操作限流保留安全业务提示并返回 `42902`；`42901` 继续专用于登录尝试过多。限额数值和请求转发不变。

## 验证状态

所有编译、格式化、测试和浏览器验证均在指定隔离验证主机执行，本机仅编辑与同步源码。

| 范围 | 已执行结果与边界 |
| --- | --- |
| 后端分包回归 | Admin、API、Core、Host、Store、OpenAI、Antigravity、xAI 已做分包完整运行，并对变更后的旧断言、夹具及验证环境失败逐项定向复测；不是声称一次全量运行从未失败 |
| Key/代理/数据库 | 有效期管理写入与清空、真实 PostgreSQL 准入、0105→0106 升级及重跑、预算重置、目标配置 CAS 和真实业务备份恢复补测共 46 项通过；真实 WS 在不更新快照时到期后再次请求被拒绝，HTTP models 同样拒绝 |
| 错误与搜索 | OpenAI 耗尽回归 16 项、affinity 恢复 13 项、Core snapshot 31 项及 AGY 分类补测通过；采集和统计新增两项真实 PostgreSQL 回归通过 |
| 修复前后对照 | 关闭新增 AGY 辅助路由入口、恢复 OpenAI/xAI 分类及采集/统计的原代码后，五项断言分别失败；恢复合并源码后五项全部通过。前端诊断导出另有旧代码失败、新代码通过的对照；编译失败不计作缺陷复现 |
| 合并后复查 | 浏览器覆盖回拨小时内仅差一微秒的密钥改名、只改一个端点、显式清空、简繁英切换、未选行单测及选中行批测；代理路由用四个挂起探测核对第五个响应的状态、码和文案；PostgreSQL 按配置版本核对改名、改期、清空三条审计。原实现已分别观察到时间偏移、批测错行及标签缺失、未翻译、错误登录提示和审计多记字段 |
| 复查修复验证 | 后端定向 45 项通过（Store client_keys 15、API proxy_capacity 1、proxies 12、wire 8、auth 9），前端定向 18 项、类型检查、修改文件 ESLint 与生产构建通过；Chromium 1440/390 下复验有效期与代理请求载荷、三语言和三客户端配置。此处是复查修复的定向结果，不与前一阶段 781 项全量结果混计 |
| 前端 | 全部 781 项 Node 测试通过，类型检查、ESLint、生产构建通过；追加浮层合入后再次通过类型检查、修改文件 lint、三项模型权限测试和生产构建 |
| 浏览器 | Key 创建/编辑/秒精度与本地时区、三平台配置、代理目标保存/403/手机布局通过；表单/分组代理/主题覆盖 1440/390/320。模型清理正常/减少动画、取消/外部焦点/快速重开通过；1440/390 弹窗退场与明文清理、Chromium/WebKit 共享控件与 Toast 暂停通过；全部使用合成 API |
| 迁移 | 104 条迁移冻结哈希已核验，历史文件未修改；仅追加 0106 |
| 最终静态检查与隐私 | 合并阶段 `cargo fmt --all -- --check` 与全工作区/所有 target/所有 feature 的 Clippy（warnings 为错误）通过；复查修复后 2,144 个后端/前端文件与 OVH 验证源码哈希一致，完整候选 Git 树隐私扫描通过 |
| 发布前补查 | 同步主分支的质检模块等内容移动后，OVH 工作区架构检查 14 项通过。PR CI 随后发现新增 `admin/proxy_capacity.rs` 漏登记到 API 测试文件清单；OVH 复现相同失败，补齐清单后 API 架构检查 5 项与代理限流回归 1 项通过。此补修只更新测试清单，不改业务实现；较早的定向结果不代表最终 CI 全量已通过 |

IPv6 回归最初因临时容器的 localhost 仅有 IPv4 映射失败；补上容器内 IPv6 回环映射后，同一测试程序通过。未改应用出口、验证主机网络或生产 IPv6 策略。原有 `official_kernel_relays_reloads_rejects_and_stops` 仍为 ignored：它需要隔离 Linux 网络命名空间并下载内核，本轮未执行。

真实生产账号和真实上游推理未调用，未新增生产吞吐压测，不能据模拟协议声称真实上游全功能验收、性能保证或零缺陷。源码提交与发布还需执行暂存内容和完整发布历史的隐私门禁。

## 官方文件清单（161 项）

以下每项归属上述行为账；“本地已有/不适用”不代表导入相应官方产品。

| 官方路径 | 分类 | 接入位置或理由 |
| --- | --- | --- |
| `backend/Cargo.lock` | 必要接入 · K | 已有 chrono 依赖，锁文件无需重复修改 |
| `backend/crates/gateway-admin/Cargo.toml` | 必要接入 · K | 已有 chrono dependency |
| `backend/crates/gateway-admin/src/model/audit.rs` | 必要接入 · P | Store mutation_audit 的 update/proxy_test_targets/targets；本地无该 enum |
| `backend/crates/gateway-admin/src/model/client_keys.rs` | 必要接入 · K | backend/crates/gateway-admin/src/model/client_keys.rs |
| `backend/crates/gateway-admin/src/model/proxies.rs` | 必要接入 · P | backend/crates/gateway-admin/src/model/proxies.rs |
| `backend/crates/gateway-admin/src/ports/proxy.rs` | 必要接入 · P | backend/crates/gateway-admin/src/ports/proxy.rs |
| `backend/crates/gateway-admin/src/use_case/client_keys.rs` | 必要接入 · K | backend/crates/gateway-admin/src/use_case/client_keys.rs |
| `backend/crates/gateway-admin/src/use_case/key_usage.rs` | 不适用 · N | 无对应入口；CC Switch usageEnabled=false |
| `backend/crates/gateway-admin/src/use_case/observability/errors.rs` | 必要接入 · E | backend/crates/gateway-admin/src/use_case/observability/errors.rs |
| `backend/crates/gateway-admin/src/use_case/peer_link/mod.rs` | 必要接入 · K | 同路径；被动共享每次检查 Key is_active |
| `backend/crates/gateway-admin/src/use_case/peer_link/upstream/cache.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/gateway-admin/src/use_case/peer_link/upstream/refresh.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/gateway-admin/src/use_case/peer_link/upstream/service.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/gateway-admin/src/use_case/plugin_resources.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-admin/src/use_case/proxies.rs` | 必要接入 · P | backend/crates/gateway-admin/src/use_case/proxies.rs |
| `backend/crates/gateway-admin/tests/use_case/client_keys.rs` | 必要接入 · K | backend/crates/gateway-admin/tests/use_case/client_keys.rs |
| `backend/crates/gateway-admin/tests/use_case/observability/errors.rs` | 必要接入 · E | backend/crates/gateway-admin/tests/use_case/observability/errors.rs |
| `backend/crates/gateway-admin/tests/use_case/peer_link/upstream/mod.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/gateway-admin/tests/use_case/peer_link/upstream/refresh.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/gateway-admin/tests/use_case/plugins/distribution.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-admin/tests/use_case/plugins/mod.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-admin/tests/use_case/proxies.rs` | 必要接入 · P | backend/crates/gateway-admin/tests/use_case/proxies.rs |
| `backend/crates/gateway-api/src/admin/client_keys.rs` | 必要接入 · K | backend/crates/gateway-api/src/admin/client_keys.rs |
| `backend/crates/gateway-api/src/admin/proxies.rs` | 必要接入 · P | backend/crates/gateway-api/src/admin/proxies.rs |
| `backend/crates/gateway-api/src/client_error.rs` | 必要接入 · E | backend/crates/gateway-api/src/openai/error.rs |
| `backend/crates/gateway-api/tests/admin/client_keys.rs` | 必要接入 · K | backend/crates/gateway-api/tests/admin/client_keys.rs |
| `backend/crates/gateway-api/tests/admin/mod.rs` | 必要接入 · K | 同路径测试 fixture 的 validity 默认值 |
| `backend/crates/gateway-api/tests/admin/proxies.rs` | 必要接入 · P | backend/crates/gateway-api/tests/admin/proxies.rs |
| `backend/crates/gateway-api/tests/data_plane/error.rs` | 必要接入 · E | backend/crates/gateway-api/tests/openai/error.rs |
| `backend/crates/gateway-api/tests/data_plane/responses/websocket/forward.rs` | 必要接入 · E | backend/crates/gateway-api/tests/openai/responses/websocket/forward.rs |
| `backend/crates/gateway-api/tests/key_usage/fixtures.rs` | 不适用 · N | 无对应入口；CC Switch usageEnabled=false |
| `backend/crates/gateway-core/src/concurrency.rs` | 必要接入 · E | backend/crates/gateway-core/src/concurrency.rs |
| `backend/crates/gateway-core/src/engine/coordinator.rs` | 必要接入 · E | backend/crates/gateway-core/src/engine/coordinator.rs |
| `backend/crates/gateway-core/src/engine/execution/failure.rs` | 必要接入 · E | backend/crates/gateway-core/src/engine/execution.rs |
| `backend/crates/gateway-core/src/engine/execution/service.rs` | 必要接入 · E | backend/crates/gateway-core/src/engine/execution.rs；保留 maxWaitingPerKey |
| `backend/crates/gateway-core/src/error/mod.rs` | 必要接入 · E | backend/crates/gateway-core/src/error/mod.rs |
| `backend/crates/gateway-core/src/policy/mod.rs` | 必要接入 · K | backend/crates/gateway-core/src/policy/mod.rs |
| `backend/crates/gateway-core/src/routing/mod.rs` | 必要接入 · S | backend/crates/gateway-core/src/routing/mod.rs |
| `backend/crates/gateway-core/src/routing/snapshot.rs` | 必要接入 · S | 同路径；另接入 Key validity 和 Excel 原生目录隔离 |
| `backend/crates/gateway-core/tests/engine/coordinator.rs` | 必要接入 · E | backend/crates/gateway-core/tests/engine/coordinator.rs |
| `backend/crates/gateway-core/tests/engine/execution/mod.rs` | 必要接入 · E | backend/crates/gateway-core/tests/engine/execution.rs |
| `backend/crates/gateway-core/tests/error/contract.rs` | 必要接入 · E | backend/crates/gateway-core/tests/error/mod.rs |
| `backend/crates/gateway-core/tests/policy/contract.rs` | 必要接入 · K | backend/crates/gateway-core/tests/policy/mod.rs |
| `backend/crates/gateway-core/tests/routing/snapshot.rs` | 必要接入 · S | backend/crates/gateway-core/tests/routing/snapshot.rs |
| `backend/crates/gateway-host/src/proxy_probe.rs` | 必要接入 · P | backend/crates/gateway-host/src/proxy_probe.rs |
| `backend/crates/gateway-host/tests/proxy_probe.rs` | 必要接入 · P | backend/crates/gateway-host/tests/proxy_probe.rs |
| `backend/crates/gateway-plugin/runtime/src/callback/error.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-plugin/runtime/tests/callback/key_facts.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-plugin/runtime/tests/support/environment.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-store/src/postgres/client_budgets/store.rs` | 必要接入 · K | backend/crates/gateway-store/src/postgres/client_budgets.rs |
| `backend/crates/gateway-store/src/postgres/client_keys.rs` | 必要接入 · K | backend/crates/gateway-store/src/postgres/client_keys.rs |
| `backend/crates/gateway-store/src/postgres/plugins/resources.rs` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `backend/crates/gateway-store/src/postgres/proxies.rs` | 必要接入 · P | backend/crates/gateway-store/src/postgres/proxies.rs |
| `backend/crates/gateway-store/src/postgres/snapshot.rs` | 必要接入 · K | backend/crates/gateway-store/src/postgres/snapshot.rs |
| `backend/crates/gateway-store/tests/postgres/account_groups.rs` | 必要接入 · K | backend/crates/gateway-store/tests/postgres/account_groups/mod.rs；旧升级断言固定原终点 |
| `backend/crates/gateway-store/tests/postgres/client_budgets/store.rs` | 必要接入 · K | backend/crates/gateway-store/tests/postgres/client_budgets.rs |
| `backend/crates/gateway-store/tests/postgres/client_keys.rs` | 必要接入 · K | backend/crates/gateway-store/tests/postgres/client_keys.rs |
| `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | 必要接入 · K | backend/crates/gateway-store/tests/postgres/observability/backup_export.rs |
| `backend/crates/gateway-store/tests/postgres/proxies.rs` | 必要接入 · P | backend/crates/gateway-store/tests/postgres/proxies.rs |
| `backend/crates/gateway-store/tests/postgres/snapshot.rs` | 必要接入 · K | backend/crates/gateway-store/tests/postgres/snapshot.rs |
| `backend/crates/providers/antigravity/src/credential/catalog.rs` | 必要接入 · S | backend/crates/providers/antigravity/src/credential/catalog.rs |
| `backend/crates/providers/antigravity/src/provider/candidates.rs` | 必要接入 · E | backend/crates/providers/antigravity/src/provider/candidates.rs |
| `backend/crates/providers/antigravity/tests/credential/quota/service.rs` | 必要接入 · E | backend/crates/providers/antigravity/tests/credential/quota/service.rs |
| `backend/crates/providers/antigravity/tests/provider/execution.rs` | 必要接入 · S | backend/crates/providers/antigravity/tests/provider/execution.rs |
| `backend/crates/providers/openai/src/provider/observation.rs` | 必要接入 · E | backend/crates/providers/openai/src/provider/observation.rs |
| `backend/crates/providers/openai/tests/admin/peer_info.rs` | 用户排除 · U | 不接入主动互联；被动共享已通过 is_active 对齐 |
| `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 必要接入 · E | backend/crates/providers/openai/tests/provider/contract/mod.rs |
| `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | 必要接入 · E | backend/crates/providers/openai/tests/provider/contract/affinity_recovery.rs；会话排除错误由 observation.rs 与 API 合同验证 |
| `backend/crates/providers/xai/src/provider/failure.rs` | 必要接入 · E | backend/crates/providers/xai/src/provider/failure.rs |
| `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 必要接入 · E | backend/crates/providers/xai/tests/provider/contract/mod.rs |
| `backend/migrations/.frozen-sha256` | 必要接入 · R | backend/migrations/0106_client_key_validity_and_proxy_test_targets.sql 与 .frozen-sha256 |
| `backend/migrations/0049_client_key_validity_and_proxy_test_targets.sql` | 必要接入 · R | backend/migrations/0106_client_key_validity_and_proxy_test_targets.sql 与 .frozen-sha256 |
| `deploy/README.md` | 必要接入 · R | deploy/README.md |
| `docs/api.md` | 必要接入 · R | docs/api.md |
| `docs/architecture.md` | 必要接入 · R | docs/architecture.md |
| `frontend/package.json` | 必要接入 · B | Base 组件源码；不新增 UI 子模块依赖 |
| `frontend/pnpm-lock.yaml` | 必要接入 · B | 本地依赖不变，无 lock 变更 |
| `frontend/src/api/modules/keys.ts` | 必要接入 · K | frontend/src/api/modules/api-keys.ts |
| `frontend/src/api/modules/proxies.ts` | 必要接入 · P | frontend/src/api/modules/proxies.ts |
| `frontend/src/components/ClientImportModal.vue` | 必要接入 · C | frontend/src/components/ClientImportModal.vue |
| `frontend/src/components/account-usage-window/presenter.ts` | 不适用 · Q | frontend/src/views/accounts/components/AccountUsageWindow/presenter.ts |
| `frontend/src/components/api-key-config-modal/client.ts` | 必要接入 · C | frontend/src/views/api-keys/utils/clientConfig.ts、codexConfig.ts、ccswitchImport.ts |
| `frontend/src/components/api-key-config-modal/index.vue` | 必要接入 · C | frontend/src/views/api-keys/components/ApiKeyUseModal.vue |
| `frontend/src/components/usage-records-table/UsageErrorCell.vue` | 必要接入 · E | frontend/src/views/usage/components/UsageErrorCell.vue |
| `frontend/src/components/usage-records-table/errors.ts` | 必要接入 · E | frontend/src/views/usage/utils/errors.ts |
| `frontend/src/i18n/locales/en/accounts.json` | 必要接入 · A | frontend/src/i18n/locales/en/accounts.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/en/keys.json` | 必要接入 · K | frontend/src/i18n/locales/en/keys.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/en/plugins.json` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/i18n/locales/en/proxies.json` | 必要接入 · P | frontend/src/i18n/locales/en/proxies.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | 必要接入 · A | frontend/src/i18n/locales/zh-Hans/accounts.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hans/keys.json` | 必要接入 · K | frontend/src/i18n/locales/zh-Hans/keys.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hans/plugins.json` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/i18n/locales/zh-Hans/proxies.json` | 必要接入 · P | frontend/src/i18n/locales/zh-Hans/proxies.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | 必要接入 · A | frontend/src/i18n/locales/zh-Hant/accounts.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hant/keys.json` | 必要接入 · K | frontend/src/i18n/locales/zh-Hant/keys.json；仅本地原生消费者 |
| `frontend/src/i18n/locales/zh-Hant/plugins.json` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/i18n/locales/zh-Hant/proxies.json` | 必要接入 · P | frontend/src/i18n/locales/zh-Hant/proxies.json；仅本地原生消费者 |
| `frontend/src/providers/catalog.ts` | 必要接入 · A | 保留现有原生 Provider 菜单排序，三平台客户端选择单独定义 |
| `frontend/src/views/accounts/components/AccountBatchEditModal.vue` | 本地已有 · L | frontend/src/views/accounts/components/AccountBatchEditModal.vue |
| `frontend/src/views/accounts/components/AccountConnectionTestModal.vue` | 必要接入 · A | frontend/src/views/accounts/components/AccountConnectionTestModal.vue |
| `frontend/src/views/accounts/components/AccountEditModal.vue` | 本地已有 · L | frontend/src/views/accounts/components/AccountEditModal.vue |
| `frontend/src/views/accounts/components/AccountIdentityCell.vue` | 必要接入 · A | 同路径；保留多标签、customName、2FA 与手机全文 |
| `frontend/src/views/accounts/components/AccountQuotaWindowDetails.vue` | 不适用 · Q | 本地 AccountQuotaPanel/Entry.vue 不存在互联陈旧金额视图 |
| `frontend/src/views/accounts/components/AccountSecondaryText.vue` | 必要接入 · A | 同路径；只在溢出时弹出全文，本地无 notes 不新增字段 |
| `frontend/src/views/accounts/components/account-create-modal/AccountSetupFields.vue` | 必要接入 · A | 本地无 notes 字段；不加入官方备注占位符 |
| `frontend/src/views/accounts/components/account-create-modal/index.vue` | 本地已有 · L | frontend/src/views/accounts/components/account-create-modal/index.vue |
| `frontend/src/views/accounts/components/account-import-tasks/index.vue` | 本地已有 · L | frontend/src/views/accounts/components/account-import-tasks/index.vue |
| `frontend/src/views/accounts/components/account-quota-forecast-modal/index.vue` | 必要接入 · A | 列表入口和 handler 防护，既有 forecast composable 保持按需请求 |
| `frontend/src/views/accounts/components/account-quota-panel/Entry.vue` | 不适用 · Q | frontend/src/views/accounts/components/AccountQuotaPanel/Entry.vue |
| `frontend/src/views/accounts/components/account-quota-panel/index.vue` | 必要接入 · A | 本地面板无整号预测按钮；列表隐藏 AGY 预测，互联刷新提示不适用 |
| `frontend/src/views/accounts/components/account-quota-summary-cell/WindowGroup.vue` | 不适用 · Q | frontend/src/views/accounts/components/AccountQuotaSummaryCell/WindowGroup.vue 已显示数值 aria 文本 |
| `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | 必要接入 · A | frontend/src/views/accounts/components/AccountQuotaSummaryCell/index.vue |
| `frontend/src/views/accounts/composables/useAccountConnectionTest.ts` | 必要接入 · A | frontend/src/views/accounts/composables/useAccountConnectionTest.ts |
| `frontend/src/views/accounts/index.vue` | 必要接入 · A | 同路径；AGY 预测禁用，原有 afterLeave 调用保留 |
| `frontend/src/views/groups/components/AccountGroupFormModal.vue` | 本地已有 · L | frontend/src/views/groups/components/AccountGroupFormModal.vue |
| `frontend/src/views/key-usage/composables/useKeyConfig.ts` | 不适用 · N | 无对应入口；CC Switch usageEnabled=false |
| `frontend/src/views/key-usage/index.vue` | 不适用 · N | 无对应入口；CC Switch usageEnabled=false |
| `frontend/src/views/keys/components/ApiKeyBatchEditModal.vue` | 本地已有 · L | frontend/src/views/api-keys/components/ApiKeyBatchEditModal.vue |
| `frontend/src/views/keys/components/ApiKeyCreatedModal.vue` | 必要接入 · C | frontend/src/views/api-keys/components/ApiKeyCreateModal.vue |
| `frontend/src/views/keys/components/ApiKeyFormModal.vue` | 必要接入 · K | frontend/src/views/api-keys/components/ApiKeyCreateModal.vue |
| `frontend/src/views/keys/components/ApiKeyLimitFields.vue` | 必要接入 · K | 本地 ApiKeyCreateModal 已独立控制列尺寸，不需官方 xl→lg |
| `frontend/src/views/keys/components/ApiKeyPeerSharingField.vue` | 必要接入 · K | frontend/src/views/api-keys/components/ApiKeyPeerSharingField.vue；批量仍按明确勾选字段生效 |
| `frontend/src/views/keys/components/ApiKeyStatisticsModal.vue` | 本地已有 · L | frontend/src/views/api-keys/components/ApiKeyStatisticsModal.vue |
| `frontend/src/views/keys/components/ApiKeyStatusBadge.vue` | 必要接入 · K | frontend/src/views/api-keys/components/ApiKeyStatusBadge.vue |
| `frontend/src/views/keys/components/ApiKeyValidityFields.vue` | 必要接入 · K | frontend/src/views/api-keys/components/ApiKeyCreateModal.vue 与 utils/validity.ts |
| `frontend/src/views/keys/composables/useApiKeyEditor.ts` | 必要接入 · K | frontend/src/views/api-keys/composables/useApiKeyMutations.ts |
| `frontend/src/views/keys/composables/useApiKeyFormRules.ts` | 必要接入 · K | frontend/src/views/api-keys/composables/../utils/formValidation.ts |
| `frontend/src/views/keys/composables/useApiKeyUse.ts` | 必要接入 · C | frontend/src/views/api-keys/composables/useApiKeyUse.ts |
| `frontend/src/views/keys/constants.ts` | 必要接入 · K | 本地并发/RPM 列为 md，已有更紧凑布局 |
| `frontend/src/views/keys/index.vue` | 必要接入 · C | 本地 api-keys/index.vue 使用既有 afterLeave；三平台通过 useApiKeyUse 接入 |
| `frontend/src/views/plugins/components/PluginConfigurationModal.vue` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/plugins/components/PluginDetailModal.vue` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/plugins/components/PluginInstallModal.vue` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/plugins/components/PluginRollbackModal.vue` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/plugins/components/plugin-management-frame/PluginExternalLinkDialog.vue` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/plugins/components/plugin-management-frame/bridge-runtime.ts` | 用户排除 · X | 不接入专属产品；公共变更分别归入 E/K/F/B |
| `frontend/src/views/proxies/components/ProxyActions.vue` | 必要接入 · P | frontend/src/views/proxies/index.vue 行菜单 |
| `frontend/src/views/proxies/components/ProxyTargetDialog.vue` | 必要接入 · P | frontend/src/views/proxies/components/ProxyTargetDialog.vue |
| `frontend/src/views/proxies/components/ProxyTargetEditor.vue` | 必要接入 · P | frontend/src/views/proxies/components/ProxyTargetEditor.vue |
| `frontend/src/views/proxies/components/ProxyTargetResultCard.vue` | 必要接入 · P | frontend/src/views/proxies/components/ProxyTargetResultCard.vue |
| `frontend/src/views/proxies/components/proxy-form-modal/index.vue` | 本地已有 · L | frontend/src/views/proxies/components/ProxyCreateModal.vue |
| `frontend/src/views/proxies/composables/useProxyTargetTest.ts` | 必要接入 · P | frontend/src/views/proxies/composables/useProxyTargetTest.ts |
| `frontend/src/views/proxies/index.vue` | 必要接入 · P | frontend/src/views/proxies/index.vue |
| `frontend/src/views/proxies/utils/location.ts` | 必要接入 · P | frontend/src/views/proxies/utils/location.ts |
| `frontend/src/views/settings/components/QuotaResetPriorityModal.vue` | 必要接入 · F | frontend/src/views/settings/components/RotationStrategyCard.vue、ResetWindowWeightsFields.vue |
| `frontend/src/views/settings/components/ResetWindowWeightsFields.vue` | 必要接入 · F | frontend/src/views/settings/components/ResetWindowWeightsFields.vue |
| `frontend/src/views/settings/components/SmartSchedulingModal.vue` | 必要接入 · F | frontend/src/views/settings/components/RotationStrategyCard.vue |
| `frontend/src/views/settings/components/privacy/PolicyPreview.vue` | 必要接入 · F | frontend/src/views/settings/components/privacy/PolicyPreview.vue |
| `frontend/src/views/settings/components/privacy/RuleEditor.vue` | 必要接入 · F | frontend/src/views/settings/components/privacy/RuleEditor.vue |
| `frontend/src/views/settings/components/privacy/usePrivacyPreview.ts` | 必要接入 · F | frontend/src/views/settings/components/privacy/usePrivacyPreview.ts |
| `frontend/src/views/settings/components/settings-access/ChangePasswordModal.vue` | 必要接入 · F | frontend/src/views/settings/components/AdminPasswordCard.vue |
| `frontend/src/views/settings/composables/useSettingsLeaveGuard.ts` | 必要接入 · F | frontend/src/views/settings/composables/useSettingsLeaveGuard.ts |
| `frontend/src/views/settings/index.vue` | 必要接入 · F | frontend/src/views/settings/index.vue |
| `frontend/src/views/settings/utils/scheduling.ts` | 必要接入 · F | RotationStrategyCard/ResetWindowWeightsFields 的数值 FormRule；保留现有数值对象 |
| `frontend/src/views/usage/components/UsageErrorDetailModal.vue` | 本地已有 · L | frontend/src/views/usage/components/UsageErrorDetailModal.vue |
| `frontend/src/views/usage/components/UsageRecordDetailModal.vue` | 本地已有 · L | frontend/src/views/usage/components/UsageRecordDetailModal.vue |
| `frontend/src/views/usage/composables/useUsageRecordDetail.ts` | 本地已有 · L | 同路径；watch(open, flush:sync) 已立即 invalidate；afterLeave 才清内容 |
| `frontend/src/views/usage/index.vue` | 本地已有 · L | 同路径；沿用 afterLeave 和原立即取消 |
| `modules/ui` | 必要接入 · B | frontend/src/components/base 与 frontend/src/theme |
| `release/notes.md` | 必要接入 · R | release/notes.md |
| `release/version.yaml` | 必要接入 · R | release/version.yaml |

## UI 子模块文件清单（46 项）

| 官方 UI 路径 | 分类 | 本地落点或理由 |
| --- | --- | --- |
| `README.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `package.json` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/confirm-dialog.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/date-picker.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/dialog.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/input.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/notification.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/table.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/components/textarea.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `playground/guide/installation.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `release/notes.md` | 不适用 · D | 不引入上游 UI 包元数据、playground 和独立 release |
| `src/components/button/utils/surface.ts` | 必要接入 · B | frontend/src/components/base/BaseButton/BaseIconButton |
| `src/components/color-picker/ColorPicker.vue` | 必要接入 · B | frontend/src/components/base/BaseColorPicker |
| `src/components/confirm-dialog/ConfirmDialog.vue` | 必要接入 · B | frontend/src/components/base/BaseConfirmModal/BaseModal |
| `src/components/date-picker/DatePicker.vue` | 必要适配 · T | frontend/src/views/api-keys/utils/validity.ts 与 ApiKeyCreateModal.vue |
| `src/components/date-picker/components/DatePickerCalendar.vue` | 必要适配 · T | frontend/src/views/api-keys/utils/validity.ts 与 ApiKeyCreateModal.vue |
| `src/components/date-picker/components/DatePickerTimeColumn.vue` | 必要适配 · T | frontend/src/views/api-keys/utils/validity.ts 与 ApiKeyCreateModal.vue |
| `src/components/date-picker/components/DatePickerTimeField.vue` | 必要适配 · T | frontend/src/views/api-keys/utils/validity.ts 与 ApiKeyCreateModal.vue |
| `src/components/date-picker/composables/useDatePicker.ts` | 必要适配 · T | frontend/src/views/api-keys/utils/validity.ts 与 ApiKeyCreateModal.vue |
| `src/components/dialog/Dialog.vue` | 必要接入 · B | frontend/src/components/base/BaseModal |
| `src/components/form/FormItem.vue` | 必要接入 · B | frontend/src/components/base/BaseForm/FormItem |
| `src/components/input/Input.vue` | 必要接入 · B | frontend/src/components/base/BaseInput/controls/input-styles |
| `src/components/input/styles.ts` | 必要接入 · B | frontend/src/components/base/BaseInput/controls/input-styles |
| `src/components/notification/components/NotificationItem.vue` | 必要接入 · B | frontend/src/components/base/BaseToast/toast/ToastItem |
| `src/components/notification/components/NotificationList.vue` | 必要接入 · B | frontend/src/components/base/BaseToast/toast/ToastItem |
| `src/components/notification/index.ts` | 必要接入 · B | frontend/src/components/base/BaseToast/toast/ToastItem |
| `src/components/notification/service.ts` | 必要接入 · B | frontend/src/components/base/BaseToast/toast/ToastItem |
| `src/components/notification/types.ts` | 必要接入 · B | frontend/src/components/base/BaseToast/toast/ToastItem |
| `src/components/popover/Popover.vue` | 必要接入 · B | frontend/src/components/base/BasePopover/controls/floating-position |
| `src/components/popover/composables/usePopoverPosition.ts` | 必要接入 · B | frontend/src/components/base/BasePopover/controls/floating-position |
| `src/components/segmented/Segmented.vue` | 必要接入 · B | frontend/src/components/base/BaseSegmented |
| `src/components/select/Select.vue` | 必要接入 · B | frontend/src/components/base/BaseSelect/controls/SelectTags/useSelectPosition |
| `src/components/select/components/SelectTags.vue` | 必要接入 · B | frontend/src/components/base/BaseSelect/controls/SelectTags/useSelectPosition |
| `src/components/select/composables/useSelectPosition.ts` | 必要接入 · B | frontend/src/components/base/BaseSelect/controls/SelectTags/useSelectPosition |
| `src/components/table/Table.vue` | 必要接入 · B | frontend/src/components/base/BaseTable |
| `src/components/table/utils/columns.ts` | 必要接入 · B | frontend/src/components/base/BaseTable |
| `src/components/tag/components/TagOverflow.vue` | 必要接入 · B | frontend/src/components/base/controls/TagOverflow |
| `src/components/textarea/Textarea.vue` | 必要接入 · B | frontend/src/components/base/BaseTextarea |
| `src/locale/lang/en.ts` | 必要适配 · T | DatePicker 提示不适用；本地有效期用原生浏览器控件 |
| `src/locale/lang/zh-Hans.ts` | 必要适配 · T | DatePicker 提示不适用；本地有效期用原生浏览器控件 |
| `src/locale/lang/zh-Hant.ts` | 必要适配 · T | DatePicker 提示不适用；本地有效期用原生浏览器控件 |
| `src/shared/floating-position.ts` | 必要接入 · B | frontend/src/components/base/controls/floating-position.ts |
| `src/theme/core/resolve.ts` | 必要接入 · B | frontend/src/theme/core/resolve.ts；保留 cp/QX/custom 覆盖 |
| `src/theme/derive/colors.ts` | 必要接入 · B | frontend/src/theme/derive/colors.ts；保留 cp/QX/custom 覆盖 |
| `src/theme/derive/components.ts` | 必要接入 · B | frontend/src/theme/derive/components.ts；保留 cp/QX/custom 覆盖 |
| `src/theme/types.ts` | 必要接入 · B | frontend/src/theme/types.ts；保留 cp/QX/custom 覆盖 |

分类索引：E=错误分类、队列构造器、Core 恢复与 HTTP/WS 出口；K=下游 Key 有效期、即时预算窗口、Store/快照/被动共享；P=代理自定义目标、revision CAS、探测、审计与界面；S=AGY 原生辅助搜索与真实目标权限；C=三平台配置及 CC Switch，保持现有 reveal/清理；A=原生账号展示、可搜索测试型号、AGY 预测入口；F=表单字段校验与关闭取消/退场清理；L=BaseModal 共用销毁时机和已有 afterLeave/立即取消消费者；Q=本地原生额度没有互联 stale/amount 字段，现有可访问数值文本保持；X=插件安装、配置、运行、SDK 和专属存储；U=上游 API Key 账号的主动互联刷新与专属测试；N=本地无独立 Key 登录/用量页面及对应服务；R=本地版本/文档/附加迁移；不复制官方发布资产状态；B=官方 UI 公共行为适配到本地 Base 组件与 cp/QX 主题；D=上游 UI 包发布/演示/文档，本地无该子模块产品；T=秒精度 datetime-local 保留本地表单，不引入无消费者的 DatePicker 组件。
