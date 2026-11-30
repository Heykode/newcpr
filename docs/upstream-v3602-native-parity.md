# v3.60.2 公共更新接入记录

## 固定范围

- 官方 `0db3c6a215eeff2ade276d27ac34dc8e9f579719` → `a126c194f5e7f0c9804c466196c24135e63f17b5`，10 个提交、117 个文件。
- NewCPR 源码起点 `c967f0d925c690b9e4cbf1a951ec9f34b564b468`。本轮未读取或切换生产实例，此起点不代表线上部署版本。
- 官方 UI 子模块仍为 `6ae11ac8b3509307a7efd54e6e4c2fc8fae98b89`；没有新增数据库迁移。

## 行为与实际接入

| 行为 | 官方来源 | 本地入口及差异 | 验证 |
| --- | --- | --- | --- |
| 上传超时 | `5a5d07d1c7` | coordinator → PumpedWebSocket::upload → PumpCommand::Upload → handle_command → Upload::send_frame。接单独立截止，每个正文帧 flush 完成后重开 300 秒窗口；Ping 不延期。保留本地 compression_threshold、context takeover、owner、上游错误交付与按账号 opening | W1 |
| 原生 title 清理 | `a41a0498d1` | 账号、用量、Dashboard、代理、下游 Key、设置与主题逐消费者适配。保留组件标题、业务详情和本地额外控件，不全仓删除 title | U1 |
| 唯一详情可达 | 同上的必要适配 | LastUsedAtCell 完整时间、画像/预览/系统更新错误、完整费用金额和诊断成功数/比例通过 TextDetail 使用已有 BasePopover；热力图及详情视图的小时请求条使用单个选中读数，避免每格创建浮层。紧凑账号行继续使用无交互的条目；本地计算 helper 和有消费者的翻译保留 | U1 |
| Schema 公共依赖 | `0981996ef3` | 官方插件 runtime 排除；本地 provider::prepare 的 default_missing_format_name 确实调用 jsonschema，升级 0.63.2，保留 arbitrary-precision、1 MiB 限制、Draft202012、本地引用和拒绝外部检索 | W2 |
| HTTP/压缩/存储依赖 | `783e4578ba` | 本地依赖图精确更新；HTTP native-tls、WS rustls、tungstenite fork 与账号出口不变。sha2 的开发优化 profile 同步版本，防止失效 | W3 |
| 前端依赖 | `1bd27ef6c8` | 8 项版本组、9 个包（VueUse core/integrations 同组），保留本地依赖、ESLint 配置及 pnpm 合同 | U1 |
| 构建与工具 | `fa0bedd28b`、`25965cbfb3`、`9aea228fa8` | Node/Debian 摘要、install-action 和 Cosign；本地缓存工作流同一工具也更新 | B1 |
| 版本 | `964e22eb91`、`a126c194f5` | 3.60.2、更新说明；published 仍为空，不声称已有 NewCPR 正式发行资产 | B1 |

## 归因及保留边界

- 上传累计五分钟中断是官方旧版问题，本地同样存在；官方新回归在未修改实现的本地基线上失败，新实现通过。
- 不引入插件管理/加载/执行和上游 API Key 账号凭据；同提交中的原生 Codex Schema 校验、公共 UI 和依赖单独接入。
- 不恢复 Excel/BPS、托管 State。按账号请求并发与 WS opening、连接回收、压缩阈值、身份出口不在本次实现改动范围。
- 保留上一轮模板图标恢复/手动图标保护、诊断无历史套餐显示 `—`、Gemini 模型用量不显示独立标题。
- 官方删除了部分仅用于原生 title 的 helper；本地热力图和精确数值仍有详情消费者，因此保留对应计算与文案。既有本地 quota 重置、透支与预测解释保留。不能宣称管理端所有 native title 均已删除。
- S3 升级所需 smithy/sigv4/http-client 和 Schema 所需 referencing/regex 包随锁文件最小兼容图更新。官方新增直接 lru 0.19.x 的消费者在本地不存在，本地 S3 继续使用兼容 0.18.5；clap 不存在；zip 已为目标版本。

## 验证记录

验证均在用户指定的隔离 Linux 主机执行。本地仅编辑、静态比对、Git 与隐私检查。

| 编号 | 实际范围 | 结果 |
| --- | --- | --- |
| W1 | `fragmented_upload_can_outlast_five_minutes_with_write_progress` 在旧实现与新实现对照；`transport::websocket::` | 旧实现重现累计超时；新实现 84 项通过，包含慢上传、Pong、1009、已缓冲错误、压缩字典、复用和取消清理 |
| W2 | `provider::contract::request_alignment` 的既有 7 项，加新增 Schema HTTP/WS 实际入口回归 | 7 项原有回归通过；新增回归补齐合成会话身份后通过，覆盖命名反向引用、本地 `$defs` 与大整数、外部引用拒绝和非法类型 |
| W3 | TLS 指纹 8 项、原生 HTTP 11 项、真实 Redis 117 项、备份/S3/PostgreSQL 15 项、Host 配置 9 项 | 全部通过；S3 使用本地协议探针验证完整分片、取消和清理，导出测试覆盖压缩、校验和、子进程及暂存生命周期 |
| U1 | ESLint、完整前端单测、vue-tsc、Vite build | 789 项通过，零失败、零跳过；金额详情补齐后相关 8 项、类型检查与构建再次通过 |
| U2 | 浏览器真实组件及页面交互 | 详情组件 Chromium/WebKit × 明暗主题 × 桌面/手机 8 场景；画像卡片 6 场景、额度展示 3 宽度、平台图标双引擎回归通过；诊断完整金额、分页/重试/过期响应/筛选联动在 1440/390/320px 全部通过；账号手机卡片的主题、宽度、选中、刷新、排序及空态通过 |
| B1 | Rust fmt、全工作区 all-targets/all-features Clippy、网关二进制构建；官方摘要和本地消费者核对 | 全部通过；版本为 3.60.2，未修改正式发布资产状态 |
| P1 | 工作树差异检查、临时 index 隐私扫描、验证副本源码 SHA-256 核对 | 最终差异检查和精确候选内容隐私扫描通过；2181 个后端、前端及版本文件与隔离验证副本 SHA-256 一致 |

回归夹具同步：VM 单测为新增 `TextDetail` 注入显示 stub，真实交互由浏览器覆盖；
画像卡片独立页面显式加载中文语言包；诊断浏览器脚本改用已有的时间筛选弹层。
这些调整保留分页、失败重试和过期响应隔离断言，不改变业务实现来满足旧选择器。
费用列沿用上轮已接入的官方 80px 紧凑宽度。旧浏览器断言要求大金额在列内完全展开，
与该布局不符；本轮去掉 native title 时补充完整金额详情，并验证数值不变、文字框不越界、
所有被截断的测试大金额能打开完整数值及用 Escape 关闭，避免丢失原有查看能力。
本地保留的费用不完整标记使用两行 grid；收窄列宽后默认 auto 轨道存在最小内容宽度，
需要显式 `minmax(0,1fr)` 才能让数值框遵守列宽。此为本地 slot 与官方紧凑列的必要接入，
不改计费值、列宽或分页行为。

验证主机一轮链接因清理旧缓存时移除了被链接产物而失败，重新生成缺失缓存后构建及相关测试通过。
不将最初未命中实际备份模块的 Host 筛选视作备份验收；备份结果以上表的 Store 15 项为准。
原始日志、截图和环境资料均保存在仓库外。

本轮未执行生产切换、真实第三方账号请求、云端 S3 操作或正式多平台镜像发布。
上述结果不代替后续发布提交的 CI、Security Scan 与部署验证。

## 官方 117 文件核销

| 官方文件 | 本地落点 | 归类及说明 |
| --- | --- | --- |
| `.github/workflows/_quality.yml` | `.github/workflows/_quality.yml` | 必要接入：仅官方工具/镜像固定摘要；本地 build-cache 的同一 install-action 调用一并更新 |
| `.github/workflows/release.yml` | `.github/workflows/release.yml` | 必要接入：仅官方工具/镜像固定摘要；本地 build-cache 的同一 install-action 调用一并更新 |
| `.github/workflows/security.yml` | `.github/workflows/security-scan.yml` | 必要接入：仅官方工具/镜像固定摘要；本地 build-cache 的同一 install-action 调用一并更新 |
| `backend/Cargo.lock` | `backend/Cargo.lock` | 必要接入：精确更新适用依赖；lru 0.18.5 是 S3 的兼容依赖，官方 0.19.2 为本地不存在的直接消费者；clap 不引入，zip 已是 9.8.2 |
| `backend/crates/gateway-plugin/runtime/Cargo.toml` | `backend/crates/providers/openai/Cargo.toml` | 排除插件 crate；本地原生 Codex 使用 jsonschema，单独升级并验证实际 HTTP/WS 入口 |
| `backend/crates/providers/openai/Cargo.toml` | `backend/crates/providers/openai/Cargo.toml` | 必要接入：固定 h2 0.4.21；补齐本地原生 Codex 的 Schema 依赖升级 |
| `backend/crates/providers/openai/src/transport/websocket/control.rs` | `backend/crates/providers/openai/src/transport/websocket/control.rs` | 必要接入：上传命令显式传递 admission_deadline；保留本地压缩和关闭状态字段 |
| `backend/crates/providers/openai/src/transport/websocket/pump.rs` | `backend/crates/providers/openai/src/transport/websocket/pump.rs` | 必要接入：接单及逐帧超时按官方实现，保留本地 compression_threshold 参数 |
| `backend/crates/providers/openai/src/transport/websocket/upload.rs` | `backend/crates/providers/openai/src/transport/websocket/upload.rs` | 必要接入：单帧发送及 read-ahead 逻辑按官方实现，帧生成保留压缩阈值 |
| `backend/crates/providers/openai/tests/transport/websocket/fingerprint.rs` | `backend/crates/providers/openai/tests/transport/websocket/fingerprint.rs` | 原样移植：官方慢上传正例与停滞错误交付断言，同时运行本地压缩、复用和取消回归 |
| `deploy/Dockerfile` | `deploy/Dockerfile` | 必要接入：仅官方工具/镜像固定摘要；本地 build-cache 的同一 install-action 调用一并更新 |
| `docs/api.md` | `docs/api.md` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/package.json` | `frontend/package.json` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/pnpm-lock.yaml` | `frontend/pnpm-lock.yaml` | 必要接入：在隔离验证主机按本地依赖图生成，未覆盖为官方锁文件 |
| `frontend/src/components/AccountRequestTimeline.vue` | `frontend/src/views/accounts/components/AccountUsageWindow/AccountRequestTimeline.vue` | 必要接入：移除 native title；详情视图保留可选中读数，紧凑视图保持无交互；多根组件明确转发轨道 class |
| `frontend/src/components/LastUsedAtCell.vue` | `frontend/src/components/LastUsedAtCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/ProviderIconGroup.vue` | `frontend/src/components/ProviderIconGroup.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/account-model-access-field/AccountModelCleanupPopover.vue` | `frontend/src/views/accounts/components/AccountModelCleanupPopover.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/account-model-access-field/index.vue` | `frontend/src/views/accounts/components/AccountModelAccessField.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/components/account-plan-badge/AccountUpstreamBadge.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/components/account-plan-badge/index.vue` | `frontend/src/views/accounts/components/AccountPlanBadge.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/account-usage-window/index.vue` | `frontend/src/views/accounts/components/AccountUsageWindow/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/account-usage-window/presenter.ts` | `frontend/src/views/accounts/components/AccountUsageWindow/presenter.ts` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/request-profile/RequestProfilePreviewPanel.vue` | `frontend/src/components/request-profile/RequestProfilePreviewPanel.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageBillingCell.vue` | `frontend/src/views/usage/components/UsageBillingCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageClientIpCell.vue` | `frontend/src/views/usage/components/UsageClientIpCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageErrorCell.vue` | `frontend/src/views/usage/components/UsageErrorCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageModelCell.vue` | `frontend/src/views/usage/components/UsageModelCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsagePerformanceCell.vue` | `frontend/src/views/usage/components/UsagePerformanceCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageReasoningEffortCell.vue` | `frontend/src/views/usage/components/UsageReasoningEffortCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageRouteCell.vue` | `frontend/src/views/usage/components/UsageRecordsTable.vue` | 必要接入：本地内联 route 单元格同步去 title |
| `frontend/src/components/usage-records-table/UsageTimeCell.vue` | `frontend/src/views/usage/components/UsageTimeCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/components/usage-records-table/UsageTransportCell.vue` | `frontend/src/views/usage/components/UsageTransportBadge.vue、UsageRecordsTable.vue` | 无需改动：本地上下游传输分列展示，既有消费者没有 native title |
| `frontend/src/components/usage-records-table/index.vue` | `frontend/src/views/usage/components/UsageRecordsTable.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/i18n/locales/en/accounts.json` | `frontend/src/i18n/locales/en/accounts.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/en/dashboard.json` | `frontend/src/i18n/locales/en/dashboard.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/en/keys.json` | `frontend/src/i18n/locales/en/keys.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/en/proxies.json` | `frontend/src/i18n/locales/en/proxies.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/en/settings.json` | `frontend/src/i18n/locales/en/settings.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/en/usage.json` | `frontend/src/i18n/locales/en/usage.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | `frontend/src/i18n/locales/zh-Hans/accounts.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/dashboard.json` | `frontend/src/i18n/locales/zh-Hans/dashboard.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/keys.json` | `frontend/src/i18n/locales/zh-Hans/keys.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/proxies.json` | `frontend/src/i18n/locales/zh-Hans/proxies.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/settings.json` | `frontend/src/i18n/locales/zh-Hans/settings.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hans/usage.json` | `frontend/src/i18n/locales/zh-Hans/usage.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | `frontend/src/i18n/locales/zh-Hant/accounts.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/dashboard.json` | `frontend/src/i18n/locales/zh-Hant/dashboard.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/keys.json` | `frontend/src/i18n/locales/zh-Hant/keys.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/proxies.json` | `frontend/src/i18n/locales/zh-Hant/proxies.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/settings.json` | `frontend/src/i18n/locales/zh-Hant/settings.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/i18n/locales/zh-Hant/usage.json` | `frontend/src/i18n/locales/zh-Hant/usage.json` | 必要接入：删除不再引用的公共词条；保留仍由详情消费者使用的文案 |
| `frontend/src/layout/components/system-update-modal/index.vue` | `frontend/src/layout/components/SystemUpdateModal/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/layout/components/system-update-modal/presenter.ts` | `frontend/src/layout/components/SystemUpdateModal/presenter.ts` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/providers/openai/accounts/ApiKeyFields.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/accounts/components/AccountConnectionTestModal.vue` | `frontend/src/views/accounts/components/AccountConnectionTestModal.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/AccountFilters.vue` | `frontend/src/views/accounts/components/AccountFilters.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/accounts/components/AccountIdentityCell.vue` | `frontend/src/views/accounts/components/AccountIdentityCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/AccountUsagePanel.vue` | `frontend/src/views/accounts/components/AccountUsagePanel.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-concurrency-modal/AccountConcurrencyTable.vue` | `frontend/src/views/accounts/components/AccountConcurrencyModal.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/accounts/components/account-import-tasks/TaskDetail.vue` | `frontend/src/views/accounts/components/AccountImportTasks/TaskDetail.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-profile-modal/Metrics.vue` | `frontend/src/views/accounts/components/AccountProfileModal/Metrics.vue` | 个人信息中的累计和峰值 Token 按官方直接显示紧凑数值，不再打开精确数值浮层 |
| `frontend/src/views/accounts/components/account-profile-modal/ProfileHero.vue` | `frontend/src/views/accounts/components/AccountProfileModal/ProfileHero.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-profile-modal/TokenActivity.vue` | `frontend/src/views/accounts/components/AccountProfileModal/TokenActivity.vue` | 保留逐格读数，按数据和统计模式缓存标签。Chromium 和 WebKit 对照实测，滑入下一格时新建的日期格式化器从 365 个降到 0 个。热力图只有一个 Tab 停靠点，方向键选择日期 |
| `frontend/src/views/accounts/components/account-profile-modal/activity.ts` | `frontend/src/views/accounts/utils/accountProfileStatistics.ts、AccountProfileModal/TokenActivity.vue` | 保留本地统计计算和标签 helper，热力图点击/聚焦读数继续使用；不保留 native title |
| `frontend/src/views/accounts/components/account-proxy-field/index.vue` | `frontend/src/views/accounts/components/AccountProxyField.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-quota-forecast-modal/index.vue` | `frontend/src/views/accounts/components/AccountQuotaForecastModal/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-quota-panel/Entry.vue` | `frontend/src/views/accounts/components/AccountQuotaPanel/Entry.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-quota-panel/UpstreamPool.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/accounts/components/account-quota-panel/index.vue` | `frontend/src/views/accounts/components/AccountQuotaPanel/index.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/accounts/components/account-quota-summary-cell/Entry.vue` | `frontend/src/views/accounts/components/AccountQuotaSummaryCell/Entry.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | `frontend/src/views/accounts/components/AccountQuotaSummaryCell/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/accounts/index.vue` | `frontend/src/views/accounts/index.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/dashboard/components/DashboardHeartbeat.vue` | `frontend/src/views/dashboard/components/DashboardHeartbeat.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/dashboard/components/account-overview/DashboardAccountIdentity.vue` | `frontend/src/views/dashboard/components/DashboardAccountIdentity.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/dashboard/components/dashboard-metrics/MetricCard.vue` | `frontend/src/views/dashboard/components/MetricCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/dashboard/components/request-trend/index.vue` | `frontend/src/views/dashboard/components/RequestTrendCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/dashboard/components/wire-profile/index.vue` | `frontend/src/views/dashboard/components/WireProfileCard.vue` | 客户端标识按官方换行显示。旧样式在 320px、900px 会裁掉版本号末尾，修复后 Chromium 与 WebKit 在这两种宽度均完整显示；画像状态说明保留本地详情入口 |
| `frontend/src/views/groups/components/AccountGroupMetricsCell.vue` | `frontend/src/views/account-groups/components/AccountGroupMetricsCell.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/groups/index.vue` | `frontend/src/views/account-groups/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/key-usage/components/KeyUsageHeader.vue` | `frontend/src/views/api-keys/components/ApiKeyIdentityCell.vue` | 无需改动：无独立 Key 自助页；本地下游 Key 名称已直接显示且无 native title |
| `frontend/src/views/key-usage/components/KeyUsageSummary.vue` | `frontend/src/views/api-keys/components/ApiKeyStatisticsModal.vue` | 无需改动：无独立 Key 自助页；已有统计弹窗保留数值与详情，不新增无消费者的页面 |
| `frontend/src/views/keys/components/ApiKeyIdentityCell.vue` | `frontend/src/views/api-keys/components/ApiKeyIdentityCell.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/keys/components/ApiKeyModelUsageTable.vue` | `frontend/src/views/api-keys/components/ApiKeyModelUsageTable.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/keys/components/KeyReferenceAccountPicker.vue` | `frontend/src/views/api-keys/components/KeyReferenceAccountPicker.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/keys/index.vue` | `frontend/src/views/api-keys/index.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/plugins/components/PluginAssetPicker.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/PluginCapabilityTags.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/PluginCatalogPanel.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/PluginExtensionsPanel.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/PluginInstallModal.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/SourceCredentialPicker.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/plugins/components/plugin-management-frame/index.vue` | — | 用户排除：插件或上游 API Key 账号专属界面 |
| `frontend/src/views/proxies/components/ProxyRegion.vue` | `frontend/src/views/proxies/index.vue、frontend/src/utils/location.ts` | 必要接入：本地位置说明直接显示；代理失败原因改可聚焦/点击的详情 |
| `frontend/src/views/proxies/components/proxy-accounts-modal/ProxyAssignAccountsModal.vue` | `frontend/src/views/proxies/components/ProxyAssignAccountsModal.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/proxies/components/proxy-accounts-modal/index.vue` | `frontend/src/views/proxies/components/ProxyAccountsModal.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/proxies/components/proxy-form-modal/ProxyBatchResults.vue` | `frontend/src/views/proxies/components/ProxyBatchResults.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/proxies/index.vue` | `frontend/src/views/proxies/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/backup/BackupRecordsCard.vue` | `frontend/src/views/settings/components/backup/BackupRecordsCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/backup/BackupStorageCard.vue` | `frontend/src/views/settings/components/backup/BackupStorageCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/client-version/ClientDesktopOfflineDownloads.vue` | `frontend/src/views/settings/components/client-version/components/ClientDesktopOfflineDownloads.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/error-protection/ProtectionRuleRow.vue` | `frontend/src/views/settings/components/error-protection/ProtectionRuleRow.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/pricing/PricingTable.vue` | `frontend/src/views/settings/components/pricing/PricingTable.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/privacy/PolicyPreview.vue` | `frontend/src/views/settings/components/privacy/PolicyPreview.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/privacy/RulesTable.vue` | `frontend/src/views/settings/components/privacy/RulesTable.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/privacy/StepList.vue` | `frontend/src/views/settings/components/privacy/StepList.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/settings/components/prompt-rewrite/index.vue` | `frontend/src/views/settings/components/prompt-rewrite/index.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/theme/components/ThemeColorTokenField.vue` | `frontend/src/views/theme/components/ThemeColorTokenField.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/theme/components/ThemeGlobalTokenPanel.vue` | `frontend/src/views/theme/components/ThemeGlobalTokenPanel.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/usage/components/UsageCostCard.vue` | `frontend/src/views/usage/components/UsageCostCard.vue` | 无需改动：已核对本地实际组件没有此次删除的 native title/废弃 prop；组件标题、已有本地说明保留 |
| `frontend/src/views/usage/components/UsageDetailFieldGrid.vue` | `frontend/src/views/usage/components/UsageDetailFieldGrid.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/usage/components/UsageErrorDiagnosis.vue` | `frontend/src/views/usage/components/UsageErrorDetailModal.vue` | 无需改动：本地客户端和上游状态码显式显示，已有错误详情入口没有对应 native title |
| `frontend/src/views/usage/components/UsagePerformanceCard.vue` | `frontend/src/views/usage/components/UsagePerformanceCard.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `frontend/src/views/usage/components/UsageRecordDetailModal.vue` | `frontend/src/views/usage/components/UsageRecordDetailModal.vue` | 必要接入：沿本地调用者同步；详情保留差异见行为账 |
| `release/notes.md` | `release/notes.md` | 必要接入：版本及本地说明；不复制官方 published 资产状态 |
| `release/version.yaml` | `release/version.yaml` | 必要接入：版本及本地说明；不复制官方 published 资产状态 |
