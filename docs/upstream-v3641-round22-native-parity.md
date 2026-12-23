# 官方 3.68.0-rc.4 至 3.68.0：会话保护、客户端限制和管理端

NewCPR `codex/upstream-v3680-final` 基于 `origin/main` 的
`df09713bce85f78832d301cd054860d8cf17e387`，与已部署 `v3.74.0` 的 `1b8cd522d` 同树。
上轮基线见 [rc.4 适配](upstream-v3641-round21-native-parity.md)。本次核对官方
`zyycn/codex-proxy-rs` 的 `95d1e7bdb8281be2ebaf815d083809afa17dd760` 至
`cccbd5d69a0940926681e686d4c304b16f8afc79`，21 笔、124 个文件。
正式版源码标签指向 `8e365e998c360759448e999784758f7343a0b8a2`，最后一笔是通道更新。
组件库 `modules/ui` 从 `36871541ccb3b423dc183b783c44faa5da9da0da` 到
`ae33f5189a241b3507fd6df1b2aa8d728ac9e2ca`，5 笔、39 个文件。
记录的是源码适配，不是 NewCPR 的版本发布或生产迁移。

| 官方提交 | NewCPR 处理 |
| --- | --- |
| `65741dc` | 账号页移动端筛选换行后的安全留白，保留卡片、展开、筛选与跨页选择。 |
| `71723a6` | 请求列表、详情和回放使用传输类型显示函数，识别 `internal`，保留未知值兜底。 |
| `202da6e` #944 | 原账号失效迁移开关，接 OpenAI、Antigravity、xAI 选号与管理设置。 |
| `1b5280d` #945 | SQLx 固定到 `c9fdac4208b3dbee6fe5f35f9fa18f9f169211ca`，同步锁文件。由驱动关闭池化 PostgreSQL 连接的 rustls 会话恢复，不修改业务上游的 TLS 配置。 |
| `a52ed3b` #946、`cbebf9c` | 请求级缓存命中率、数据列调宽，输入输出数值跟随对应箭头颜色。 |
| `9f42a11` #947、`88c092c` | 模型入口可要求识别 Codex 客户端，复用客户端识别和预热判定；与最低版本分开。 |
| `7fbd9b3` | 模型映射宽屏并排，窄屏保留单列。 |
| `85e5ec8`、`5121e7a` | 会话错误规则、倒计时、跨传输保护、三语设置。原账号保护和探测仍单独保存。 |
| `27463ef` | 只将上游 `cyber_policy` 标为策略警告，不把同名本地错误标为上游。 |
| `4cd28f3` | 采用官方合并后的 `0062` 内容，在 NewCPR 追加 `0127` 及冻结哈希。 |
| `ce6c3e5` | 将公告的渠道、标签、链接、迁移提示、授权和回执核对补入已有发布规范；不复制官方专属发布技能、收件目标或发布工作流。 |
| `6279ee8` | Responses 鉴权后、读取上传前拒绝不支持的编码，保留合法分块和压缩上传。 |
| `26ab6e5` | 长代理名在确认框内换行；保留本地分别说明请求和维护绑定的删除提示及逐项结果。 |
| `41ee538` | 可见图表跟随尺寸、侧栏动效、平台图标和 Markdown 提示去重。 |
| `025588a`、`712827e`、`8e365e9`、`cccbd5d` | 核对 rc.5 与正式版版本、公告、部署说明及通道。发布说明含前几轮已接入的累计内容，不覆盖本地版本、更新源、发布记录和部署策略。 |

## 请求、调度和存储

- 官方 `data_plane/auth` 对应 `gateway-api/openai/auth`。先鉴权，再按识别结果检查最低版本；
  `requireCodexClient` 默认关闭，开启后无法识别的模型调用返回 `403 codex_client_required`。
  识别依据是请求头，不是身份认证。模型列表、HTTP、Messages、GenAI 和 WS 升级共用判断，
  协议错误沿用对应转换。`/v1/cpr/link` 仍检查 Bearer、下游 Key 及共享权限，不走模型客户端门槛。
  `responses/ingress` 在消费首帧前校验编码，不替换原始 wire、摘要索引或上传上限。
- `migrateSessionOnAccountLoss` 默认 `true`。禁用时，`provider_ports/session_affinity`
  和 `account/model` 区分账号被删、禁用、失效与临时无资格。原账号失效的已绑定会话返回
  `400 session_migration_blocked`。不将下班、额度、临时并发、限流和模型不匹配当作永久失效。
  OpenAI 在 `credential/selector` 对直接、根和迁移来源绑定查询真实账号，防止使用过期的投影。
  `capacity_wait` 按最新绑定复核重扫、等待与晋升时的账号状态，`admission` 在提交绑定前
  复核三种模式的主账号。仅优先模式且允许迁移时可在可选缓存偏好存储故障时放弃偏好；
  保留精确续接归属、Guardian 偏好、排队、调度和租约要求。Antigravity `provider/selection`
  及 xAI `credential/selector`、`transport/session` 沿各自绑定路径接入。
- `sessionErrorProtection` 默认关闭，初值为 600 秒内 3 次，冻结 3600 秒。
  `responses/request` 和 `websocket/forward` 提供有界会话标识，不计预热、无标识请求。
  `gateway-store/bundle` 注入 `redis/session_protection`；`engine/execution` 在鉴权及分组权限检查后、模型路由前
  按下游 Key、会话和策略版本读取。`engine/coordinator` 处理准备阶段及流中真实上游错误，
  待决反馈由会话持有。达到阈值停止重试，保留本次上游失败；后续请求才返回
  `400 session_frozen` 与剩余时间，HTTP 带 `Retry-After`。成功只清理已观察到的计数，
  并发迟到的成功不能解冻、失败不能延长冻结。保护状态不可用时按官方保留正常重试预算。
- 官方 `settings/{values,compiled}` 的职责由本地 `account/error_protection`、`routing/snapshot`
  和管理端模型承接。`admin/settings`、`gateway-admin/use_case/settings`、`admin_adapter`、
  PostgreSQL `runtime_settings`、`snapshot` 同步读取、校验、保存和审计。官方更新接口要求
  提交三项；本地旧管理端省略字段会保留现值，显式 `null` 拒绝。仅改变提示文案不推进保护代次。
  `0127_session_and_codex_client_settings.sql` 不改旧迁移，部署须核对 `v3.75.0` 迁移计划，
  不可直接用无迁移快速切换，也不套用官方未发布的 `0062` 至 `0064` 恢复操作。

## 管理端与组件库

- `6843f59`：`BaseTable` 按实际显示行渲染选择单元格，保留本地受控选择、跨页勾选与加载保留行。
  本地未提供上游的表格合计行 API，不把分页小计当全量统计。
- `7d5d94f`：本地 `BaseTable`、`useTableResize`、`TableResizeHandle` 和 `RulerActions`
  实现参考线、固定列、键盘、单列恢复和草稿保存/放弃；保留已有列显隐与排序键。
  账号、请求列表、错误记录及错误排查分别持久化。官方密钥管理源码只启用表头拖动，
  本地按正式版说明为下游 API 密钥列表也提供可保存的标尺。其他独立表格如分组、代理、
  模型统计、定价、隐私、备份及首页沿用实例内调宽。操作、勾选、展开列不参与调宽。
  本地默认最小值为 64 像素，允许列自定义；持久化宽度最大 4096 像素，忽略无效偏好。
- `1c844fe`：`BasePopover` 共享定位监听和观察器，按需绑定锚点和外部点击；
  同一应用只保留一个空闲面板。重叠和嵌套使用独立节点，插槽属于原触发器，保留本地
  浮层所有者、离场禁用和回焦。非传送面板保持本地实例。
- `43a0987`、`ae33f51`：Markdown 移除重复标题；`SidebarNav` 与 `useMenuIndicator`
  跟随布局更新选中态，保留本地主题、页面入口和减少动效设置。`BaseChart` 对可见图表刷新尺寸。
- `usage/utils/records` 区分总输入和普通输入。命中率用缓存读取除以总输入；空值、零分母、
  越界和接近 0/100% 的显示分别处理。`UsageTokenCell`、详情、回放和首页使用相应展示，
  不改计费、模型价格、预计周额、Fast 或保本价。`useSettingsForm` 和 `ProtectionFields`
  复用规则编辑，保留单独保存、错误定位和回读。
- 按[合并清单](upstream-integration-checklist.md)不接插件加载、管理、执行及其 SDK、
  插件目录表格、上游 API Key 账号。独立 Key 自助页及 `/v1/usage` 沿用
  [既有边界](upstream-v3641-round2-native-parity.md)；不影响管理员下游 Key、模型统计与请求记录。
  不恢复 SIWC 或已退役入口，不替换 QX、Team 维护、出口、模板、排班和入池逻辑。

## 复查修正与补验

在指定隔离环境中补验了以下四个回归用例，修正前失败、修正后通过。
这里记录的是第 22 轮的行为，不计入下方初次适配的结果。后续亲和模式变更见
[第 23 轮](upstream-v3641-round23-native-parity.md)。

- `queued_session_rechecks_owner_loss_before_switching_accounts`：排队期间及取得替代租约后停用原账号，
  核对三种亲和、严格子线程、等待名额回收、保留绑定、新会话、原账号恢复及允许迁移对照。
- `frozen_session_precedes_unknown_model_without_admission` 和
  `threshold_stops_retry_and_blocks_only_later_requests_across_transports`：普通未知模型与冻结会话对照，
  HTTP/WS 的错误优先级、倒计时、上游次数及冻结前后的逐次重试诊断。
- `interrupted_stream_failure_releases_lease_and_keeps_single_attempt`：待决写入中断后继续或取消，
  只在最终决定后记录一次 `retry.decided`。流失败反馈和取走决策分别由同一会话持有，不追加修正日志。

## 初次适配验证记录

在指定的 OVH 隔离环境执行，业务上游使用模拟服务，浏览器使用合成数据。
未对生产账号、真实模型、正式数据库或外部 TLS 服务发起验证请求。

| 范围 | 实际验证 |
| --- | --- |
| 客户端与上传 | `codex_only_requires_a_recognized_client_even_without_minimum_versions`、`truncated_product_names_should_not_match_known_clients`、`required_codex_client_rejects_unknown_clients_before_model_dispatch`、`codex_client_and_version_checks_run_before_websocket_upgrade`、`responses_reject_invalid_credentials_and_unsupported_encodings_before_reading_body` 通过。 |
| HTTP 和 WS | `threshold_stops_retry_and_blocks_only_later_requests_across_transports`、`unmatched_facts_and_unavailable_storage_preserve_the_normal_retry_budget` 通过。覆盖达到阈值的原错误、后续 400、剩余秒数、同连接另一会话、规则不匹配和保护存储不可用。 |
| 管理与核心 | `gateway-admin` 9 + 613 项，`gateway-core` 7 + 660 项通过。`gateway-api` 首轮 2 + 740 项通过，新增 WS 测试漏登记于 `tests/architecture.rs`。登记文件后，严格镜像检查与相关定向测试共 10 项全部通过。 |
| 迁移清单 | 125 个 SQL 文件与 `.frozen-sha256` 双向比对及严格校验通过。`session_settings_upgrade_preserves_all_existing_runtime_fields` 验证从 0126 升级时已定制的并发、亲和与其他整行字段保持不变，并重复执行迁移。 |
| 前端 | `pnpm build`（含类型检查）、`pnpm lint` 和 880 项单测通过，无跳过。追加设置页断言后单独复查该文件的 ESLint。 |
| 组件与真实页面 | `upstream-v3680` 在 Chromium、WebKit 验证拖动、键盘、草稿、重置、刷新、加载中取消、弹层复用和重叠、焦点、保护范围、图表及 Markdown。`upstream-v3680-rc4`、`overlay-forms`、`table-sort`、`account-templates` 通过。 |
| 账号和密钥 | `account-mobile-cards` 验证 490 像素高窗口的列菜单、标尺保存、代理显隐及移动卡片；`modal-exit-lifecycle` 验证下游密钥列宽保存、重载、快速重开与离场清理。 |
| 请求和设置 | `usage-columns` 浅深两色、1440/390/320 像素验证列宽及显隐独立恢复、焦点顺序，以及总输入 120、普通输入 90、输出 40、缓存读 20、写 10、命中率 16.7%。`native-platform-settings` 同三种宽度验证新开关、冻结提示、账号保护独立性、保存和重载；账号保护仍在 `requestTuning` 内，会话保护在顶层。 |
| 工作区 | `cargo clippy --workspace --all-targets --all-features --offline --locked -j1 -- -D warnings` 通过，网关应用 `architecture::` 14 项通过。静态检查不代替全工作区运行时测试。 |

### 存储升级与复测

在临时 PostgreSQL 18、Redis 8 上运行。`gateway-store` 首轮 12 个库测试通过，
834 个集成测试中 832 项通过、2 项失败。两处均只修订测试，不改已冻结迁移或放宽比较：

- `schedule_upgrade_preserves_existing_rows_and_backfills_only_agy_deadlines` 从 0113 升级，
  旧的整行期望没有列入 0127 新增的四个字段。纳入明确的默认值后，继续精确比较完整设置、
  原账号、额度截止时间和排班记录。
- `overload_migration_preserves_existing_settings_and_round_trips_ordered_delays` 在只有
  0125 结构时就调用最新读取器。保留 0124 至 0125 的独立整行对照，再执行后续迁移后读写
  当前设置，不让正式读取路径默默接受不完整的数据库结构。

修订后定向重跑 8 项存储测试和 3 项 API 测试全部通过。包括上述两项、0126 升级、
通知计划、`codex_client_requirement_and_minimum_versions_round_trip_into_the_snapshot`、
`session_policy_revision_survives_omission_and_message_only_changes`，以及 Redis 的
`concurrent_failures_freeze_once_and_late_feedback_cannot_extend_or_clear` 和
`only_observed_counter_can_be_cleared_and_matching_failures_renew_the_window`。
没有在修订测试后重复跑完整的 834 项。

### 服务商与汇总

- OpenAI 118 + 1564 项通过，包括 `disabled_account_blocks_only_bound_sessions_until_reenabled`、
  `preferred_primary_migration_distinguishes_temporary_and_persistent_unavailability`、
  `cache_preference_storage_timeouts_follow_the_affinity_mode`，覆盖三种亲和模式、临时分流、
  账号重新启用、准入等待开关及偏好存储故障。原有额度、调度、QX、HTTP 与 WS 回归同批执行。
- Antigravity 178 项通过，包括 `disabled_primary_migrates_the_session_binding`。
  xAI 4 + 365 项通过，包括 `unavailable_primary_migrates_binding_and_conflicted_claim_retries`。
- 七个直接涉及的后端包首轮合计 5107 项，5104 项通过，3 个失败项按上文修订测试并定向复测通过。
  不重复计入子进程、定向复测或网关应用的架构检查。
