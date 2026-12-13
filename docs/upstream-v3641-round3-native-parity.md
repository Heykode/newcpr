# NewCPR 第三轮官方增量差异账

NewCPR `8da8e637808e3cdd86b0f690b3d59215e7864cd4`，分支 `codex/upstream-v3641-rc1`，
与核对时本地 `main` 的共同基线为 `fab460fabbcad68d37d4e8bb6dee329398f26aba`。
主仓 `a8e2893f6d952b190439eb335b548905b61177cb` 至 `3ed61f941ecd16ec4cd058465c0bdff3bb958660`；
UI `a894d25c1b714ff84a339a65b1ea2c1f47bd0be7` 至 `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb`。
按[合并清单](upstream-integration-checklist.md)对照固定树及中间提交。本轮含官方 rc.2 后的弹窗修复；
上述分支和本地基线不是部署版本，未访问生产环境。

## 接入与差异

### A1 周额度 `37857f8b`

- 按用户选择替换日额度，无双模式。原 `earlyFinish` 默认关闭、`limitPercent` 默认 80、范围 1 至 100，
  关闭、旧客户端省略和现有保存值不因升级重写。账号和组班次仍取并集。开启后任一有效账号周窗达到
  阈值即停新会话，`keep` 与 `rebind` 仍受原有资格、固定续接和容量约束，诊断和质量复测保持例外。
- OpenAI `quota/snapshot.rs` 取通用周窗最大使用率；xAI `credential/catalog.rs` 只认周账期。
  日、月、短窗、专属模型及未知值不能代替账号周读数。过期的排序信号不复活；有有效周期边界的
  截断等待新观测，不因预计重置、跨天或用卡推断恢复。无边界读数按快照有效期处理。
- `AccountQuotaSignals` → 普通选号及容量等待 → `account/duty.rs`；Redis 租约只提供运行信号。
  Admin 账号列表、详情与三语配置共用同一口径。原重置容差、权重、重置卡、预热和停用处理独立。
  覆盖 `weekly_quota_and_empty_members_respect_off_shift_session_policy`、
  `only_account_wide_weekly_quota_supplies_shift_threshold`、
  `weekly_cutoff_waits_for_a_new_reading_without_ranking_an_expired_window` 和
  `cached_weekly_cutoff_waits_for_new_billing_after_reset`。
- 固定官方 `quota/passive.rs` 和 `quota/snapshot.rs` 仍以整份快照时间判断旧周窗。本地复现：
  预计重置后仅上报模型专属额度，旧 90% 在当前调度缓存和重新加载后均变为未知。
  NewCPR 在 `quota/mod.rs` 合并时按实际采集时间保存最后有效的通用周读数，随原文档一起
  校验版本并写入。主动刷新排除上游同名内部字段；缺少周窗时不覆盖旧读数。新增
  `named_quota_cannot_clear_a_weekly_cutoff_or_renew_an_unbounded_reading`、
  `weekly_cutoff_uses_capture_time_even_in_a_partial_buffered_batch`，扩展
  `missing_window_keeps_its_confirmed_limit_across_refresh_and_restart`。只供排班，不重建原窗口。
- `account-schedule/PolicyDialog.vue` 使用内置 `BaseNumberInput`，其 `label` 会覆盖外传的
  `aria-label`，也不处理官方 `ZInputNumber` 的 `precision`。浏览器先复现阈值输入框名称只剩 `%`、
  保存发送 `86.5` 而服务端只接受整数。改用三语阈值名称，单位仍为 `%`，在弹窗内按官方零位精度
  取整，不改变共享组件。`account-schedule-policy.mjs` 核对 1 和 100 的上下界、取整至 87、
  既有阈值及换绑策略、保存请求、重读、停用和取消。

### A2 交付、重试与租约 `d43091d8`、`0adf0f79`

- Core `engine/retry.rs::StreamFailure::plan` 分离恢复决策和预算，`engine/mod.rs` 继续持有交付、
  取消与恢复观测。`AttemptCosts` 累计尝试成本，已计入的尝试不能再算。保留本仓未交付屏障、
  连接预算、归属保护、反复轮询的单次结算、质量及账务链。无插件外部执行，故不伪造其副作用。
  模糊发送只允许 Provider 显式声明的同号传输恢复，不证明普通重放安全。
  见 `uncertain_send_only_allows_explicit_transport_recovery_before_output_or_effects`、
  `ambiguous_transport_retry_keeps_the_account_without_claiming_replay_safety`。
- OpenAI `credential/selector`：常规路径在读取凭据后重新取时核对同一候选，失效则重选；
  `capacity_wait.rs` 在异步读取排除项后更新时钟，晋升后只豁免本次写入的请求间隔。
  拒绝时释放已得租约，不另造排队预算或重置重试上限。保留本地绑定代次、根会话等待、分池、
  额度保护、请求出口和实时并发。`selector_rechecks_expiry_after_credential_read_before_leasing`
  在旧路径复现到期后仍尝试租用。
- 共享限流修正：`subscription_sharing_usage_limit_exceeded` 即使和 `usage_limit_reached` 同现也
  只按限流处理。原本地路径会误作整号额度耗尽；按结构化错误优先级修复，用
  `rate_limits_share_replay_rules_and_require_an_unambiguous_send` 核对冷却与重放边界。

### A3 传输 `9a12491c`、`a78faf72`

`transport/profile/baseline.rs` 采用 CLI 0.177.3，保留原生设备与账号画像。Codex HTTP 在隐私处理后
对最终正文用 Zstd 流式编码器、等级 3；锁定对应依赖，保留原来的压缩开关和发送上限。
`http_compression_at_every_size_preserves_identity_and_bytes_across_profiles` 对照长度和实际字节；
旧版本在该样本也通过，不将版本同步称作已复现的压缩故障。WS 池用真实回环 socket 覆盖空闲回收、
续接、保活和活动流，不改变业务超时。SIWC 使用独立 HTTP 路径，不套用 Codex 请求压缩。

### B1 授权和能力 `2bc2aab4`、`eece6f52`

- `accounts/oauth/start` → `accounts/credentials.rs` 和 `handlers.rs` → Admin `use_case/mod.rs` →
  OpenAI `credential/oauth.rs` 和 `siwc/{client,grant,identity}.rs`。本仓用固定的平台分派而非插件注册表；
  仅 OpenAI 接受显式认证方式，旧客户端省略时首次仍走 OAuth。SIWC 注册单独提供非空 `agentName`
  （最多 512 字节），重授权沿用签发的客户端并锁定主体，不能切换认证方式。校验回调、PKCE、state、
  client_id、JWKS 签名、issuer、audience、nonce、时效与直接使用权限；缺权限返回 `sharing_disabled`。
  新授权和导入沿用维护出口及自有 CA，日常刷新使用账号出口。保留并发修订、回执、重登及审计。
- `account_capabilities` 分开授权、导出、刷新、额度和目录能力。SIWC 不读 Codex 额度，不参与
  Cookie 回写、被动额采、重置卡和专用审核；创建后本地累计用量由 `General` 独立投影。
  `needs_authentication_refresh`、401 过期落库、管理员与后台刷新识别 SIWC，拒绝错误的刷新主体和授权范围。
  覆盖 `siwc_registration_is_selected_only_at_start_for_openai`、`siwc_registration_preserves_pkce_and_rejects_ambiguous_callbacks`、
  `siwc_checks_signature_issuer_audience_nonce_and_time`、`siwc_requires_direct_scope_and_replacement_refresh_token`、
  `siwc_reauthorization_keeps_the_issued_registration_and_rejects_kind_changes`、`siwc_list_and_detail_accumulate_usage_since_creation`。
- 前端 `AccountCreateModal`、`useAccountOnboarding`、`useAccountMutations` 贯通新建、切换、改名和重授权。
  变更注册信息废弃旧链接和回调；模板、购入成本、分组、出站和质量参数仍走已有表单。列表、仪表盘、
  代理、用量及错误诊断透传认证类型；未知套餐仅 SIWC 回退为 `Agent`，不伪造订阅。
  `account-import-tasks.test.mjs` 复现新建 SIWC 成功后误报 OAuth，现按生成链接时的方式显示，
  保留普通 OAuth 和重授权提示。名称无效提示及新增成功文案使用三语资源。
- 本地成本适配：`authorization.rs` 和批量导入经 `repository.rs` 共用 `purchase_costs::update`。
  SIWC 只有主体，没有工作区，原绑定缺失会导致整笔事务回滚。追加 `0120`，仅成本账本以
  OpenAI 空工作区键关联 SIWC 主体；切换认证方式重算绑定，仍拒绝无工作区的普通 OAuth。
  `siwc_authorization_cost_and_receipt_commit_together`、`siwc_purchase_upgrade_preserves_history_and_isolates_authentication_kinds`
  及混合导入回归覆盖真实事务、幂等、原价保留、旧消费不补记、同主体跨平台和工作区隔离。

### B2 模型和执行 `2bc2aab4`、`76ce50f9`

- `credential/catalog` → Core `routing/catalog.rs`：区分 `Native` 和 `Adapted`，同模型优先原生元数据；
  简表和完整目录均可解析，专用模型隔离。快照携带认证方式，冻结分组和模型范围继续生效。
  `siwc_and_oauth_catalogs_respect_the_same_group_and_model_scope` 覆盖混合池。
- `provider/mod.rs::execute` 和 `provider/execution.rs` 按操作区分完整生成、独立端点、强制 WS 和有状态输入。
  仅完整输入可用 SIWC，Chat 复用原有转换。独立 Compact 即便同模型也不能走 SIWC，仍保留 OAuth
  模型资格；Images、Search、Live、Guardian 和透支探测保持专用。原先同模型直接复用选号能租到错误凭据。
  除官方 `siwc::prepare` 的拒绝与规范化外，`transport/request` 清除顶层账号、设备、状态及追踪字段，
  避免本仓扩展数据跨协议；不递归删除历史工具参数。`client_sse` 在隐私规则后重查，使用固定
  `/v1/responses`、完整 SSE、`store=false`；不透传业务头、Codex 头、Cookie、独立端点和连接状态。
  `compact_never_leases_a_siwc_account_even_when_the_model_matches`、
  `siwc_drops_account_and_turn_fields_without_touching_tool_output` 和
  `siwc_http_and_catalog_use_only_authorization_and_protocol_headers` 覆盖负例与回环请求。
- 官方已有 HTTP 账号的 WS 专用筛选。本仓新增此类传输后，普通选号和等待重查都须按凭据版本校验；
  只缓存本次请求的传输类型，不缓存令牌。健康的 HTTP 账号与已耗尽的 WS 池共存时，返回
  `websocket_account_unavailable` 和兼容账号已耗尽提示，不能把强制 WS 悄悄降级。
  `websocket_selection_distinguishes_http_only_accounts_from_exhausted_quota` 核对错误、租约和可用账号；
  `siwc_stateful_input_is_a_client_error_without_a_lease_or_an_outbound_request` 区分无历史输入和空池。
- 本仓的容量等待与直接选号分开实现。复查用 `websocket_transport_snapshot_conflicts_retry_before_acquiring_a_lease`
  复现传输预读遇到凭据冲突时普通选号可恢复、开启容量等待却直接失败。等待路径重读同一账号，
  重查冻结范围与模型，传输预读与租后复核共用三次冲突重试，不重启队列时钟。覆盖连续三次、
  连续四次以及租前三次加租后一次，分别核对最终账号、租用次数和失败后占用。

### B3 凭据与文件 `76ce50f9`

- `gateway-admin/model/credential_file.rs` 保留严格 `FileAccount`，内置三平台凭据版本 2 和文件信封版本
  1 分离。OpenAI 和 xAI 的授权范围改为数组，客户端及刷新信息随账号持久化；Antigravity 使用版本化
  Material。保留 xAI 未知到期与缺失 ID 令牌的省略语义。OpenAI 本地设备、Cookie、身份、导入代理、
  模型访问和绑定代次继续由各自原有模块负责，不能从导出文件伪造数据库内部修订。
- API 导出须显式确认，`fileName` 按部署时区生成。`documents` 只含平台文件；本地状态、
  ID、时间以 `localAccounts` 按平台及序号关联，重登资料沿用单独的 `relogin`。兼容旧文件，
  保留异步任务与审计。SIWC 混合导入先校验材料，刷新及访问令牌轮转不可串号。
  覆盖 `siwc_export_restores_registration_and_refresh_schedule_alone_and_in_mixed_files`、
  `unnamed_account_exports_and_reimports_with_verified_identity`、
  `state_binding_changes_for_tokens_device_principal_client_and_scope` 与三平台文件、刷新夹具。
- 恢复官方 `parse_codex_import_account` 对显式旧式 `authentication_kind: "siwc"` 的拒绝。
  本地 `parse_oauth_import_account` 在普通令牌解析前返回 `InvalidCredential`，不影响新版 SIWC
  或旧式 OAuth。覆盖 `legacy_siwc_tokens_never_fall_back_to_oauth` 和 `direct_import_accepts_snake_case_oauth_token_aliases`。
- 官方 `0057` 改接为追加 `0119`，不重写 0117、0118。只转换已知旧版内置凭据，保留新版本、
  未知平台及所有非凭据字段，冻结清单追加校验值。Store 解码允许数组展开，数据库和 Provider 仍约束
  256 KiB 业务材料与允许的结构开销。升级前停旧写入、保存原镜像和可恢复备份，按版本顺序迁移；
  `deploy/upgrades/v3.67.0.json` 止于 0116。本次没有批准新的上线计划，不能跨 schema 仅退镜像，
  发生故障须按独立恢复计划配套恢复数据库和对应版本。

### C1 下游密钥 `a3c2dcfb`

- `GET /api/admin/client-keys/options` 经管理员鉴权与 `use_case/client_keys.rs` 到 PostgreSQL
  `client_keys.rs`。按组在分页前过滤显式绑定，包含停用项，游标绑定分组，返回选择所需的四个字段，
  不返回密钥原文、预算或用量。保留已有完整列表的搜索和排序。
- `account-groups/useAccountGroups.ts` 只在禁用确认时按组取名，防止旧弹窗结果覆盖新组；
  重复游标清空不完整名单，保留服务端总数并显示三语错误。新一轮读取清除错误状态。
  `client_key_options_require_admin_and_only_return_selection_fields`、
  `client_key_options_filter_bindings_before_paging_with_tied_timestamps`、`pagination-and-group-access.test.mjs`
  分别核对鉴权、同时间排序和前端翻页。

### C2 状态和弹窗 `aed89964`、`c301a38c`、`25edda1a`、`3ed61f94`

- `AccountStatusBadge` 主状态和筛选口径一致，保护规则、模型冷却、账号错误与刷新重试可并列。
  桌面详情优先右侧、偏移 12，保留触摸和碰撞处理。`account-status-alignment.test.mjs` 与实际
  浏览器核对显示。`usage-key-model.test.mjs` 补诊断页 SIWC 标签，防止只改账号表。
- UI `dcf9876b` 再到 `ae52bbab`，最终行为移植进内置 `BaseModal`，外层只淡入淡出一次，
  面板只变换，不按中间版本再加一层透明度。保留插槽、焦点、关闭限制及减少动态效果。
  `account-oauth-onboarding.mjs` 覆盖注册、重填、模板、实际提交参数、进出过渡和窄屏。
- 冷缓存回放确认 Vite 在模板选择期间才完成虚拟图标目录的依赖优化，整页重载中断交互。
  `relogin-count-preview.mjs` 复用已有浏览器夹具的图标预加载方式，不改生产打包与模板逻辑。

### D1 分层回归 `dd5c489f`、`cad6d039`

保留本仓仍有独立业务断言的测试，不按上游目录重组删除。`quota_actions_match_list_and_detail_capabilities_for_each_authentication`
区分读、刷新和预测；`dashboard_account_metrics_with_cooldowns_should_only_reclassify_eligible_accounts`
等真实库用例区分模型冷却与整号不可用。导入后按已提交账号的只读范围确认平台、认证方式和能力，
不因批量首查阻塞提交回执。覆盖 `native_import_observes_only_capable_accounts_owned_by_the_provider`、
`credential_import_should_return_while_initial_quota_is_pending`、
`xai_import_store_failure_should_not_observe_quota_or_invalidate_provider_facts` 和
`xai_first_authorization_commits_before_refreshing_quota_and_survives_refresh_failure`。
敏感诊断导出识别 Cookie 数组，普通业务错误上下文仍保留。

### X 排除与保留

`cd2d09a3` 仅插件会话恢复；插件 CLI、SDK、运行时、管理、绑定编辑器、资源选择器和专属文案不接入。
不启用上游 API Key 账号、主动互联轮询、已退役的 Excel/BPS 路由、PRISM 或独立 Key 自助页。
保留用户授权的下游共享、原生托管状态、Team、重登、出口和 IPv6 策略、计费、账号设备和质量能力。
`653803c8`、`49e4db3e` 只涉及官方版本或发行渠道，不改本仓版本、发行索引或升级权限。
组件按最终锁定源码适配，未新增上游 UI 子模块、包或插件依赖。

## 隔离验收

### 复查修复

在指定 OVH 的独立环境中，修复前六项失败、三项对照通过。失败涵盖模型额度和短窗
更新丢失周读数、旧式 SIWC 降级、授权成本事务、混合导入和既有主体升级。修复后定向回归
Store 32 项、OpenAI 170 项通过，包括授权回执回滚、成本与日用量隔离、重导保价和业务备份恢复。
随后扩展缓冲批次用例，复现中间的负数读数被转成 0%：修正后跳过无效值，保留 93%；
后续真实的 0% 仍能解除排班限制。上述回归与下方的历史全量结果分别计数。
额度服务用合成观测、内存 Store 与回环刷新核对缓存和重新加载，不代表真实上游请求。

PostgreSQL 18 从 0119 升至 0120，六条合成账号逐行不变，核对升级前后导出恢复、重复应用、
认证方式切换、未知主体不绑定及旧账本金额不变。118 个迁移摘要通过，原 117 项前缀未改动。
本次升级超出原 0116 部署计划，未操作线上数据库。

### 复查前的合并验证

仅使用指定 OVH 隔离环境、合成账号、回环传输及专用 PostgreSQL 18、Redis 8。从 0116 的九行样本导出及恢复，
依次应用 0117、0118、0119，核对旧列、权限数组、大小上下界、未来版本、其他平台、重复执行和
升级后再次导出恢复。117 个迁移摘要及原 116 项前缀一致。Store 整组 796 项通过。

工作区首次完整执行有 5 项失败。按官方同号恢复规则区分模糊发送与普通重放，旧迁移断言固定到原终点，
凭据身份断言分开覆盖同主体续期和所有者变更。另两项暴露 xAI 将未知刷新到期时间写成 `null`，
已恢复缺省时省略字段。再次完整执行后上述 5 项均通过。一次编译超出容器内存限制，不计作测试结果。

定向失败用例先后复现租前资格过期、共享限流误判、Compact 误租、SIWC 顶层字段残留、
强制 WS 误选 HTTP 账号、等待路径未重试快照冲突，以及前端诊断标签、重复游标和授权成功提示错误。
架构检查发现 SIWC 测试放在未批准的生产模块，已移到原有 HTTP 客户端回环测试中，核对发出的请求和
拒绝时零请求，没有放宽架构规则。独立复测另补齐验证环境的 Cargo 搜索路径，启动及架构 61 项通过。

`cargo fmt --all -- --check`、工作区全目标全特性 `cargo check`、`cargo clippy`（`-D warnings`）
及 `cargo test --workspace --all-features --no-run` 通过。工作区完整复跑 5304 项通过，1 项默认忽略。
后续整组复测 Admin 567 项、启动及架构 61 项、OpenAI 库 123 项和集成 1470 项，均通过。
按最终 22 个测试程序的 `--list` 及完整用例名替换对应结果并去重，共 5313 项一一匹配：
5312 项通过，0 项遗留失败，1 项默认忽略（`mihomo::tests::official_kernel_relays_reloads_rejects_and_stops`
需联网下载内核）。这不是最后一次改动后重新跑完全部工作区的单次结果。

前端 `npm test` 836 项通过，零跳过。`vue-tsc -b --force`、`vite build` 和
`eslint . --max-warnings=0` 通过。排班弹窗通过 Chromium 和 WebKit 共六组浏览器回归：
每个引擎分别核对简中 1440、繁中 390、英文 320，确认策略草稿不提前发请求，保存后从接口读回。
两引擎另在 1440、390、320 宽度核对分组禁用、重复游标、长名称换行、Agent 标签和并列状态。
冷缓存重新启动、不注入诊断脚本，Google、Codex OAuth 和 SIWC 导入、模板、费用、弹窗进出过渡和
减少动效在两种浏览器的三种宽度均通过。浏览器只使用合成响应。

上述验证不证明真实 Provider、真实代理出口、线上配置、生产数据或发布资产。模拟选号与独立 Redis
测试不等同于生产全链路；快照检查不等同于真实提交身份和发布历史审查。

## 固定树路径索引

按两端净差异列出，批次包括中间提交。接入包含原生等价实现和测试；保留不代表文件相同，排除仅针对上文约定的产品边界。

### 主仓（253）

| Git | 官方路径 | 批次 | 处置 |
| --- | --- | --- | --- |
| M | `backend/Cargo.lock` | B1、B2、A3 | 接入：原生 Zstd、JWT 及传递依赖，保留本仓版本 |
| M | `backend/apps/plugin-cli/tests/main.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-admin/src/model/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| A | `backend/crates/gateway-admin/src/model/credential_file.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/src/model/mod.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | A1、B1、B2 | 接入：A1、B1、B2 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/src/ports/provider.rs` | B1、B2 | 接入：Admin use_case/mod.rs 构造 pending 前校验平台、认证方式和名称 |
| M | `backend/crates/gateway-admin/src/ports/store.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | A1、B1、B2 | 接入：use_case/accounts.rs 按 SIWC 创建时刻加载累计用量 |
| M | `backend/crates/gateway-admin/src/use_case/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/src/use_case/credential_mutation.rs` | B1、B2 | 接入：Admin use_case/mod.rs 构造 pending 前校验平台、认证方式和名称 |
| M | `backend/crates/gateway-admin/src/use_case/credentials/flow.rs` | B1、B2 | 接入：Admin use_case/mod.rs 构造 pending 前校验平台、认证方式和名称 |
| M | `backend/crates/gateway-admin/src/use_case/peer_link/upstream/projection.rs` | A1 | 排除：主动互联客户端及其上游额度投影 |
| M | `backend/crates/gateway-admin/tests/backup/policy.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-admin/tests/main.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-admin/tests/model/observability.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-admin/tests/model/plugins/contract.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-admin/tests/model/provider_credentials.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/tests/model/quota_forecast/projection.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | D1、A1、B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/gateway-admin/tests/use_case/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| A | `backend/crates/gateway-admin/tests/use_case/credentials/initial_quota.rs` | D1、B1、B2 | 接入：保留原生 openai.rs、xai.rs 并补阻塞及失败回归 |
| M | `backend/crates/gateway-admin/tests/use_case/credentials/mod.rs` | D1 | 接入：保留原生 openai.rs、xai.rs 并补阻塞及失败回归 |
| M | `backend/crates/gateway-admin/tests/use_case/credentials/openai.rs` | D1、B1、B2 | 接入：保留原生 openai.rs、xai.rs 并补阻塞及失败回归 |
| D | `backend/crates/gateway-admin/tests/use_case/credentials/xai.rs` | D1 | 接入：保留原生 openai.rs、xai.rs 并补阻塞及失败回归 |
| M | `backend/crates/gateway-admin/tests/use_case/mod.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-admin/tests/use_case/observability/service.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-admin/tests/use_case/peer_link/upstream/refresh.rs` | D1 | 排除：主动互联客户端及其上游额度投影 |
| M | `backend/crates/gateway-admin/tests/use_case/plugins/distribution.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-admin/tests/use_case/proxies.rs` | A1、B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/gateway-admin/tests/use_case/system/preflight.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-api/Cargo.toml` | A3 | 接入：A3 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/src/admin/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/src/admin/observability/export/privacy.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | D1、A1、B1、B2 | 接入：API tests/admin/accounts/mod.rs 授权与额度动作矩阵 |
| M | `backend/crates/gateway-api/tests/admin/accounts/mod.rs` | B1、B2、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/gateway-api/tests/admin/auth.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/admin/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/tests/admin/mod.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/tests/admin/observability/export/contract.rs` | B3 | 接入：本地 export/mod.rs 中新增 Cookie 数组脱敏 |
| M | `backend/crates/gateway-api/tests/admin/observability/query.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/admin/observability/response.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/admin/settings.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/data_plane/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/data_plane/models.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/data_plane/peer_link/mod.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-api/tests/data_plane/responses/http.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/data_plane/responses/websocket/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-api/tests/health.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/src/account/duty.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/src/account/selection.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/src/engine/budget.rs` | A2 | 接入：A2 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/src/engine/coordinator.rs` | A2 | 接入：A2 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/src/engine/mod.rs` | A2 | 接入：A2 对应的原生模块或回归 |
| A | `backend/crates/gateway-core/src/engine/retry.rs` | A2 | 接入：A2 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/src/routing/snapshot.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/account/duty.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/account/mod.rs` | D1、A1 | 接入：D1、A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/account/selection.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/engine/coordinator.rs` | A2、D1 | 接入：复用原生选号、租约或交付用例，补对应行为断言 |
| M | `backend/crates/gateway-core/tests/engine/execution/mod.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/engine/mod.rs` | A2 | 接入：复用原生选号、租约或交付用例，补对应行为断言 |
| M | `backend/crates/gateway-core/tests/engine/policy.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| A | `backend/crates/gateway-core/tests/engine/retry.rs` | A2 | 接入：复用原生选号、租约或交付用例，补对应行为断言 |
| M | `backend/crates/gateway-core/tests/error/contract.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/event.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| D | `backend/crates/gateway-core/tests/health.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/lifecycle.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/main.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/policy/contract.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/provider_ports/lease.rs` | D1、A1 | 接入：D1、A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/provider_ports/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/provider_ports/refresh.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/gateway-core/tests/upstream.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-host/tests/system_update/events.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-host/tests/system_update/operations.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-plugin/runtime/tests/adapter/command_line/execution.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/adapter/management/registration.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/callback/keys.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/data.rs` | D1、A1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/management.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/policy/mod.rs` | A1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/generation/policy/scheduling.rs` | X | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/package/validation.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/rpc/dispatch.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/rpc/session.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/runtime/tests/support/worker/mod.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/call/data.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/call/host.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/call/management.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/call/middleware/outbound.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/call/observation.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-plugin/sdk/tests/manifest.rs` | D1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `backend/crates/gateway-protocol/tests/openai/events.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-protocol/tests/openai/sse.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/src/postgres/client_keys.rs` | C1 | 接入：C1 对应的原生模块或回归 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/rows.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/gateway-store/src/redis/credential_leases/mod.rs` | A1 | 接入：redis/credential_leases.rs 沿用租约信号接口 |
| M | `backend/crates/gateway-store/tests/postgres/account_groups.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/tests/postgres/client_keys.rs` | C1、D1 | 接入：C1、D1 对应的原生模块或回归 |
| M | `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/tests/postgres/provider_accounts/admin_adapter.rs` | D1 | 接入：已有过滤和详情用例，仪表盘增量在 observability/mod.rs |
| M | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/tests/postgres/snapshots.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/gateway-store/tests/redis/credential_cooldown.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/antigravity/src/credential/api_key.rs` | B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/antigravity/src/credential/documents.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/antigravity/src/credential/oauth.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/antigravity/tests/billing/calculate.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/antigravity/tests/credential/api_key.rs` | D1、B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/antigravity/tests/credential/documents.rs` | D1、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/antigravity/tests/credential/oauth.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/antigravity/tests/profile/selection.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/antigravity/tests/support/mod.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/antigravity/tests/support/ports.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/antigravity/tests/transport/client.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/Cargo.toml` | B1、B2、A3 | 接入：B1、B2、A3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/admin/error.rs` | B1、B2 | 接入：对应 Provider 的 admin 模块，保留原生能力和错误映射 |
| M | `backend/crates/providers/openai/src/admin/provider.rs` | B1、B2、B3 | 接入：对应 Provider 的 admin 模块，保留原生能力和错误映射 |
| M | `backend/crates/providers/openai/src/admin/quota.rs` | A1 | 接入：对应 Provider 的 admin 模块，保留原生能力和错误映射 |
| M | `backend/crates/providers/openai/src/credential/admin.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/api_key.rs` | B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/openai/src/credential/catalog/mod.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/codec.rs` | B1、B2、B3 | 接入：credential/security.rs 复用本仓设备、绑定及大小校验 |
| M | `backend/crates/providers/openai/src/credential/eligibility.rs` | B1、B2 | 接入：selector 目录共用模型及传输过滤，保留普通和等待两条路径 |
| M | `backend/crates/providers/openai/src/credential/mod.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/oauth.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/refresh.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/repository.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/selector.rs` | A2、A1、B1、B2 | 接入：selector 目录共用模型及传输过滤，保留普通和等待两条路径 |
| A | `backend/crates/providers/openai/src/credential/siwc/client.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| A | `backend/crates/providers/openai/src/credential/siwc/grant.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| A | `backend/crates/providers/openai/src/credential/siwc/identity.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| A | `backend/crates/providers/openai/src/credential/siwc/mod.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/token_client.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/credential/types.rs` | B1、B2、B3 | 接入：B1、B2、B3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/lib.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/profile/baseline.rs` | A3 | 接入：transport/profile/baseline.rs 的原生 CLI 基线 |
| M | `backend/crates/providers/openai/src/provider/mod.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| A | `backend/crates/providers/openai/src/provider/siwc.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/transport/catalog.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/transport/client/backend.rs` | B1、B2 | 接入：原生 transport/client.rs 和 client_sse.rs 选择传输、目录和隔离头 |
| M | `backend/crates/providers/openai/src/transport/client/catalog.rs` | B1、B2 | 接入：原生 transport/client.rs 和 client_sse.rs 选择传输、目录和隔离头 |
| M | `backend/crates/providers/openai/src/transport/client/stream.rs` | B1、B2、A3 | 接入：原生 transport/client.rs 和 client_sse.rs 选择传输、目录和隔离头 |
| M | `backend/crates/providers/openai/src/transport/diagnostics/mod.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/transport/headers.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/src/transport/session.rs` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/admin/provider.rs` | B1、B2、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/compat/request.rs` | A3 | 接入：A3 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/credential/admin.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/credential/catalog/contract.rs` | B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/credential/contract/capacity.rs` | A2、A1 | 接入：复用原生选号、租约或交付用例，补对应行为断言 |
| M | `backend/crates/providers/openai/tests/credential/contract/mod.rs` | A2、D1、B1、B2、B3 | 接入：复用原生选号、租约或交付用例，补对应行为断言 |
| M | `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | A1、B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/credential/mod.rs` | B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/credential/oauth.rs` | B1、B2、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/credential/quota/mod.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/credential/quota/scheduling.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| A | `backend/crates/providers/openai/tests/credential/siwc/contract.rs` | B1、B2、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| A | `backend/crates/providers/openai/tests/credential/siwc/mod.rs` | B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/credential/token_client.rs` | D1、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/credential/types.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/provider/contract/capacity.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/provider/contract/catalog_startup.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/provider/contract/guardian_model.rs` | B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | A1、B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| M | `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/openai/tests/provider/live.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/provider/mod.rs` | B1、B2 | 接入：原生账号认证、能力或混合池用例 |
| A | `backend/crates/providers/openai/tests/provider/siwc.rs` | B1、B2 | 接入：transport/client.rs 以隔离 HTTP 客户端验证实际出站正文和拒绝分支 |
| M | `backend/crates/providers/openai/tests/support.rs` | A1、B1、B2、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/openai/tests/transport/canonical.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/transport/connection.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/transport/diagnostics/contract.rs` | D1、B1、B2 | 接入：transport/diagnostics.rs 区分共享用量限流与耗尽 |
| M | `backend/crates/providers/openai/tests/transport/protocol/responses.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/transport/request.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/transport/websocket/mod.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/openai/tests/transport/websocket_pool.rs` | A3 | 接入：回环连接的空闲截止和活动流回归 |
| M | `backend/crates/providers/xai/src/admin/api_key.rs` | B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/xai/src/admin/provider.rs` | A1、B3 | 接入：对应 Provider 的 admin 模块，保留原生能力和错误映射 |
| M | `backend/crates/providers/xai/src/admin/quota.rs` | A1 | 接入：对应 Provider 的 admin 模块，保留原生能力和错误映射 |
| M | `backend/crates/providers/xai/src/credential/api_key.rs` | B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/xai/src/credential/client.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/src/credential/import.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/src/credential/quota.rs` | A1 | 接入：xAI credential/catalog.rs 周账期信号及恢复用例 |
| M | `backend/crates/providers/xai/src/credential/repository.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/src/credential/token.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/src/credential/types.rs` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/tests/admin/api_key.rs` | D1、B3 | 排除：上游密钥账号专用，不影响下游访问密钥 |
| M | `backend/crates/providers/xai/tests/admin/mod.rs` | A1 | 接入：A1 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/tests/admin/provider.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/xai/tests/credential/client.rs` | D1、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/xai/tests/credential/contract.rs` | D1、B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/xai/tests/credential/discovery.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/xai/tests/credential/quota.rs` | A1 | 接入：xAI credential/catalog.rs 周账期信号及恢复用例 |
| M | `backend/crates/providers/xai/tests/credential/refresh.rs` | B3 | 接入：原生凭据和账号文件夹具，保留本地独立断言 |
| M | `backend/crates/providers/xai/tests/credential/selector.rs` | D1、A1 | 接入：selector 目录共用模型及传输过滤，保留普通和等待两条路径 |
| M | `backend/crates/providers/xai/tests/provider/contract/mod.rs` | D1、A1 | 接入：D1、A1 对应的原生模块或回归 |
| M | `backend/crates/providers/xai/tests/transport/catalog.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/xai/tests/transport/network.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/crates/providers/xai/tests/transport/response.rs` | D1 | 保留：原生测试按业务分层，不照搬上游删重和夹具重组 |
| M | `backend/migrations/.frozen-sha256` | B3 | 接入：追加 0119 与冻结摘要，去除密钥账号分支 |
| A | `backend/migrations/0057_credential_schema.sql` | B3 | 接入：追加 0119 与冻结摘要，去除密钥账号分支 |
| M | `docs/api.md` | C1、A1、B1、B2、B3 | 接入：现行原生接口或架构合同 |
| M | `docs/architecture.md` | A1、B1、B2、B3 | 接入：现行原生接口或架构合同 |
| M | `frontend/package.json` | C2 | 保留：内置 BaseModal 适配锁定行为，不改依赖和本地版本 |
| M | `frontend/pnpm-lock.yaml` | C2 | 保留：内置 BaseModal 适配锁定行为，不改依赖和本地版本 |
| M | `frontend/src/api/modules/accounts/credentials.ts` | B1、B2、B3 | 接入：api/modules/accounts.ts 授权参数与敏感文件类型 |
| M | `frontend/src/api/modules/keys.ts` | C1 | 接入：api/modules/api-keys.ts 增加独立选项查询 |
| M | `frontend/src/components/account-plan-badge/index.vue` | B1、B2 | 接入：AccountPlanBadge 和用量组件按认证方式显示套餐 |
| M | `frontend/src/components/usage-records-table/index.vue` | B1、B2 | 接入：AccountPlanBadge 和用量组件按认证方式显示套餐 |
| M | `frontend/src/composables/useAccountGroupCatalog.ts` | C1 | 保留：错误回调和失效接口供插件选择器使用，原生分组单独处理 |
| A | `frontend/src/composables/useApiKeyCatalog.ts` | C1 | 接入：useAccountGroups 与分组禁用确认，校验游标及弹窗归属 |
| M | `frontend/src/i18n/locales/en/accounts.json` | C2、A1、B1、B2 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/en/keys.json` | C1 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/en/plugins.json` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/i18n/locales/zh-Hans/accounts.json` | C2、A1、B1、B2 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/zh-Hans/keys.json` | C1 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/zh-Hans/plugins.json` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/i18n/locales/zh-Hant/accounts.json` | C2、A1、B1、B2 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/zh-Hant/keys.json` | C1 | 接入：对应语言的原生账号或密钥文案 |
| M | `frontend/src/i18n/locales/zh-Hant/plugins.json` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/providers/accounts.ts` | B1、B2 | 接入：原生 providers/catalog.ts 与认证类型展示 |
| M | `frontend/src/providers/catalog.ts` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `frontend/src/views/accounts/components/account-create-modal/AccountOAuthFields.vue` | B1、B2 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/accountCreate.ts` | B1 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/accountImport.ts` | B3 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/index.vue` | B1、B2 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/presenter.ts` | B1、B2 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/useAccountAuthorization.ts` | B1、B2 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-create-modal/useAccountOnboarding.ts` | B1、B2 | 接入：AccountCreateModal 与 useAccountOnboarding 管理认证方式和注册状态 |
| M | `frontend/src/views/accounts/components/account-quota-panel/index.vue` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `frontend/src/views/accounts/components/account-status-badge/index.vue` | C2 | 接入：C2 对应的原生模块或回归 |
| M | `frontend/src/views/accounts/components/account-status-badge/presenter.ts` | C2 | 接入：C2 对应的原生模块或回归 |
| M | `frontend/src/views/accounts/composables/useAccountMutations.ts` | B3 | 接入：B3 对应的原生模块或回归 |
| M | `frontend/src/views/accounts/index.vue` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `frontend/src/views/groups/components/AccountGroupDisableDialog.vue` | C1 | 接入：useAccountGroups 与分组禁用确认，校验游标及弹窗归属 |
| M | `frontend/src/views/plugins/components/PluginBindingEditor.vue` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/views/plugins/components/PluginConfigurationModal.vue` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/views/plugins/components/PluginFrontendAuthenticationEditor.vue` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/views/plugins/components/PluginResourcePicker.vue` | C1 | 排除：插件管理、运行时、CLI 或 SDK 专用 |
| M | `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | B1、B2 | 接入：B1、B2 对应的原生模块或回归 |
| M | `modules/ui` | C2 | 保留：内置 BaseModal 适配锁定行为，不改依赖和本地版本 |
| M | `release/notes.md` | X | 排除：官方版本和渠道，不接管本仓发行 |
| M | `release/version.yaml` | X | 排除：官方版本和渠道，不接管本仓发行 |

### UI（2）

| Git | 官方路径 | 批次 | 处置 |
| --- | --- | --- | --- |
| M | `src/components/dialog/Dialog.vue` | C2 | 接入：内置 BaseModal 的遮罩和面板共享单层淡入淡出 |
| M | `src/components/dialog/__tests__/dialog.browser.test.ts` | C2 | 接入：实际导入弹窗的双引擎过渡、窄屏与减少动态效果回归 |
