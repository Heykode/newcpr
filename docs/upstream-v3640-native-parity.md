# 官方 v3.64.0 及后续三次提交接入核对

## 比较范围

- 上次官方基线 `66a9e4798f1400985c62b24d2b699f8414a93cd5`，GIF 更新 `8cc94aa5241e9b3834cdf81d10d1e974ed83f5c3` 已接。由后者比较至 `zyycn/codex-proxy-rs` 的 `c0eab4b5f67459bf76fd05c2271541969a7a61ec`，13 次提交、112 个路径。下表序号按两端 compare 的文件顺序，从 0 开始。
- UI 指针 `4da014a8a93812dae740fa9d1bdc58a211e30ca2` → `a69bee700ad9d1f9942f48c2fbb5a9dd4d7c0eb3`，单独比较 9 个路径：对话框、浮层、分段控件、共享键盘逻辑，三套浏览器测试和两份示例文档。
- NewCPR 开始版本 `cb9ab7391d12ee38bfbad175dc73c9a3a8469757`，包括团队维护后续三次提交。核对时主线 `5a02f7a42eb23eacd20ae77e52d5da712126d9bb`；已部署源码 `49bebbfd05037957f5c1848b301c0541c5bd74d6`（3.67.0）。本记录描述工作区接入，不代表已上线。

## 行为差异账

| 官方来源与路径 | 实际接入、调用者和错误边界 | 验证依据 |
| --- | --- | --- |
| `2b3e3c483d` #879，0–1、12、16–17 | 价目同步预览和确认经 `gateway-host/pricing::model_price`、`rates` 和 `gateway-admin/ports/pricing`。普通或长上下文中任一档音频输入异价或解析失败，都须平台明确允许独立取文本价；同价可同步。没有另建上游凭据类型。 | `source_distinguishes_equal_audio_input_prices_from_separate_rates`、admin settings 同步与重新确认、Store pricing 并发更新和回滚。 |
| 同上，23–26、28–32 | `providers/openai` 的 `billing/catalog`、`calculate`、`images` 和 `transport/canonical`。`gpt-6.3-astra` 只内置标准、Fast/Priority，输入超过 272000 切长价。视频读取不另计工具费，音视频使用终态报告的输入。只用实际请求型号估价，不影响目录或模型权限。 | `gpt_6_models_should_use_published_prices_across_tiers_and_context_boundary`、`inline_audio_should_reach_codex_and_preserve_streamed_text_and_reported_usage`、catalog 和工具收费正反例。 |
| 同上，23–34 | JSON/SSE 和 WS 的最终累计 usage → `OpenAiBillingUsage` → 本地计费快照。保留本地 `cached_tokens`、`cache_write_tokens`。时长合计不符、字段缺失或溢出不估算；仅汇总按 30 分钟。独立写入价内置型号按 12 小时双倍、混合显示加权价，纯自定义型号不继承。图片端点仅调整共享函数调用。`websocket/history` 增补音频格式和断点字段对账，不放宽增量续接资格。 | `astra_cache_writes_use_reported_lifetimes_and_keep_aggregate_usage`、`copying_astra_prices_preserves_cache_costs`、`cache_lifetime_uses_the_effective_write_price_without_changing_tier_selection`、`websocket::history` 与 `continuation`。 |
| 同上，23、26，本地显式压缩入口 | `POST /v1/responses/compact` 走 `provider/execution` → `compact_response_metering`，不经过普通 Responses 解码器。补接同一 `with_cache_write_details`，只影响本地估价；有明细但不完整或与汇总不符时仍交付原始压缩结果、记录用量，不生成费用。 | `compact_prices_cache_lifetimes_without_changing_usage_or_output`：仅汇总、30 分钟、12 小时、混合、总量不符和缺字段。 |
| `face9ba1de`，20–22、75 | `antigravity/credential/quota` 的 `Document::next_window_refresh` → `QuotaService::refresh_due_accounts`。后台开启且账号有效时，按快照版本分批读变化文档，已使用窗口重置两分钟后独立复查，无需新生成。按采样时间去重，失败保留旧数据，选中窗口推迟五分钟，整号耗尽与首查逻辑独立。每次最多 32，最多并发 4；沿用 Store 身份、凭据和出口校验。`useAccountsQuery` 切回可见页时补读；现有 10 秒读库已覆盖官方每分钟刷新，不叠加定时器。 | `used_group_windows_refresh_after_reset_without_generation`、`failed_window_refresh_preserves_quota_and_defers_retry`、禁用后台、Store 快照与 `accounts-refresh`。 |
| `52c8fbe51a`，3–5、7、13 | `gateway-api/openai/responses::forwardable_response_headers` 统一处理连接选项、过滤及合法头名/值；`endpoint`、Responses HTTP/SSE、WS protocol 实际调用。保留失败自身请求 ID、turn state 和错误正文，不用握手 ID 冒充失败 ID。Live 继续用同一底层过滤规则及其特有头。 | `final_failure_headers_take_precedence_over_observed_opening_headers`、`opening_ids_stay_in_metadata_but_do_not_identify_initial_failures`、`turn_state_from_failed_http_response_survives_client_retry`、models 路由。 |
| `115b512854`，2、6、8–9、11；`01ed264b50`，15 | 管理端（含认证）和 `peer_link` 复用 `gateway-api::no_store`。本地默认补头，保留导出 `private, no-store` 及头像显式私有缓存，不允许上游自定策略进入这两条路由。互联失败仍单独设置 `Retry-After`。Live 仅修订测试说明。独立上游 usage 及 Key 自助接口不引入。 | admin 登录、导出、头像、`reveal_route_should_use_query_id_and_no_store_response` 和 `openai::peer_link` 鉴权、限流、权限与取消。 |
| `c0eab4b5f6`，10、14、18–19、33、38、41、79 | `gateway-protocol/openai/codex` 从本轮 turn metadata 读取主线程 `ultra` / `persistent`，WS 帧优先；子代理、未知预设不推断，删除历史消息猜测。`request` → `gateway-core/engine/execution` → PostgreSQL 观测 → 管理端 `observability/presenter` → `usage/utils/records`。请求强度和预设分开，旧有效强度可回显。不引入独立 Key 日志。 | `request_effort_and_message_history_do_not_imply_a_preset`、`websocket_preset_follows_each_frame_independently_of_the_request_effort`、`observability_semantics_should_reuse_codex_turn_metadata`、`usage-key-model`。 |
| `bcbdfcc599`、`64fe57bcd7`，42–51、65、71–78、82 | `utils/accountIdentity` 提供昵称优先的统一标签，账号行仍可显示邮箱；预测、下游 Key 参考账号与失效重登入池条件共用。`useSelectedAccounts` 跨页缓存只含已选行；批量编辑打开时锁定目标，成功仅清该批；删除和导出确认时重新检查当前选择及能力，缺行不提交。删除无引用的三语重复提示，保留共享失效提示。 | `account-batch-editor`、`account-quality-controls`、`account-model-catalog-export`、`account-mobile-cards`。 |
| `64fe57bcd7`，49–77 | 创建页 `AccountSetupFields` 使用公共 `ProviderSelect`，含批量导入，本地仍用 `form.provider`。保留 `useAccountOnboarding` 的重授权、2FA、模板、采购成本、代理与回退重试。编辑、测试连接、Token 活动与额度摘要原有组件已承接弹窗清理、取消、聚合和展示，不重复搬文件；保留本地双模板、排班、移动卡片和列表隐藏 Gemini 冗余行。 | 模板预填、OAuth 重新生成、2FA 防重、跨平台选择、默认 100 条与列表刷新回归；桌面和移动导入浏览器验证。 |
| `55baa777cd`、`64fe57bcd7`，39–41、80–84、107–108 | 下游 Key 的 `useApiKeysQuery` 接 `usePagedQuery`，成功再提交游标，变更边界丢弃后续游标。`useUsageRecordsTable` 保留本地汇总快照、状态与错误来源分离，手动翻页失败恢复页码和大小，换筛选清空旧数据。两处沿用 `BaseTablePagination` 的 `page-change` 事件。`UsageTransportBadge` 只格式化一次，保留上下游两列和独立列设置。保留本地名称、权限组件及长名称截断。 | `query-recovery`、`usage-key-model`、`usage-filters`、Key 范围与翻页测试。 |
| `e55894787f`、`64fe57bcd7`，97–98、106 | `SettingsBackupSection` → `useBackupRecords`：创建成功即跟踪，首页回读失败继续查询并防重；删除回执先写本地，删除中继续跟踪但不占创建名额。只在页面和标签可见时轮询，切回不覆盖配置草稿。 | `backup polling survives failed reads`、`saving one backup form preserves unsaved values in the other form`。 |
| `64fe57bcd7`，85–96、99–105 | `settings/constants` 统一控件、表单与保存校验。按本地后端保留 Key 等待 0–1024、账号等待 1–1000、正文按字节、每账号建连和本地开关。`ProxyTargetDialog` 配合 `ProxyTargetEditor` 已有加载及旧版本禁用；客户端版本组件与 `useClientDownloads` 已有防重、保留旧下载与错误反馈，保留拆分结构。 | `runtime-settings`、`v350-admin-regression`、代理目标、版本与下载回归；未连接实际代理或下载服务。 |
| `1a18b0b838`，36–37、70、109 | 本地内置 UI 在 `controls/keyboard`、`BaseModal`、`BasePopover`、`BaseSegmented` 及排班 `PolicyDialog` 接入 Esc 分层、输入法保护、焦点归还和选中项随宽度滚动。保留现有多标签、尺寸与主题，不再引入一套 UI 依赖。上游示例与浏览器断言作为本地用例依据。 | `overlay-forms`：Chromium、WebKit，320/390/1440，明暗主题，覆盖嵌套浮层、禁用后焦点、键盘选择、缩窄与无溢出。 |
| `a3d14082b7`、`5700519874`，35、110–111 | 更新 `docs/api.md` 和相关规范。官方发版说明中的历史变动不重复移植，不改 NewCPR 的版本、发行通道、制品与部署策略。 | Git 路径与固定提交对照；未运行发行或部署。 |

## 本地差异与验证范围

- 原项目使用下游 Client Key 会话作用域、按账号的设备和建连控制、独立请求并发，以及对象格式元数据的换号清理。未改动选号、质量判定、额度学习、团队维护或母号代理；未恢复离队拦截、Excel/BPS、插件、上游密钥账号、独立 Key 自助页及其专属错误映射。共享计费、请求观测、响应头、分页和控件单独接入。
- 新增保护依据：旧游标返回空页且总数仍为正可能反复翻同页，最多从首屏重建一次，再次不一致报错并回到确认页；切到错误面板中断每页数量修改时恢复确认页，返回后须重新发起未完成的翻页；图标与正文会形成重复的可访问名称，分段选项仅朗读一次标签。1280 宽工具栏错行在原版也能复现，质量与批量操作现在同组换行。浏览器脚本按现有 `name` 排序、可见用量和单选控件核对，不依赖旧的邮箱字段或已删除的标题属性。
- 后端原实现配新回归有六项失败（预设、窗口、音视频与缓存），接入后通过；前端旧版分页回退、备份跟踪、跨页批量目标、窄屏选中可见性及接入中发现的空页游标与取消回退均经失败和修复后复测。
- 复查补测（OVH 模拟上游）：显式压缩漏接时长明细时，12 小时写入样本误估为 0.08 美元，修复后为 0.15 美元，混合为 0.12 美元。21 项计费、8 项压缩和 1 项普通 Responses 对照通过，包含原有用例，不与此前总数累加。
- OVH 隔离验证：`gateway-admin`、`gateway-api`、`gateway-host`、`gateway-protocol`、`provider-antigravity`、`provider-openai` 共 3390 项通过，按仓库默认忽略一项需下载 Mihomo 内核的测试；上述组件 Clippy（全部目标、拒绝警告）与工作区格式检查通过。`gateway-store` PostgreSQL 653 项、Redis 123 项，首轮 769 项通过，另 7 项因测试 Redis 未配置认证在构造 Store 前失败，改用隔离的带认证测试实例后按原测试名复跑全部通过，未修改 Store 实现或用例。
- 前端 815 项通过，类型检查、生产构建、变更文件 ESLint 通过。浏览器使用模拟接口核对 `overlay-forms`、`account-mobile-cards`、`account-import-template`、`account-oauth-onboarding`、`account-2fa-enrollment`、`team-maintenance` 和 `native-account-backup`。最后一项含 AGY 已知零与未知用量区分、互联授权依赖、切换版本保留预设提示词、存储配置修订、定时备份及替换密钥清空输入。
- 手机列表复跑时，Vite 切换配置重新优化图标依赖并整页重载，导致一次「首屏仅请求一次」断言失败。依赖稳定后同一脚本和源码复跑通过，保留原断言；冷启动开发服务器仍可能触发此重载。
- 未连接真实模型、真实账号、对象存储、代理或团队；不据此推断上游可用型号、订阅扣费、在线时延或完整生产行为。未运行内核下载、全量发行、生产切换或真实账号写操作。
