# v3.59.0 原生链路接入与差异账

本次按 `docs/upstream-integration-checklist.md` 执行。范围是现有 Codex、xAI、
Antigravity 原生账号池及公共管理界面；不恢复插件执行、上游 API Key 账号或 BPS Excel。
此文记录固定版本的实施与证据，不替代共用合并规则，也不代表已经发布或部署。

## 固定基线

| 对象 | 固定提交 |
| --- | --- |
| 上次官方 CPR v3.58.0 | `fbf1aa1d9be212c2867143508e6124d8975461e2` |
| 本次官方 CPR v3.59.0 | `95a89e9010fc0d8dc3f722bba1ade55d5a6e8045` |
| 本地实施起点 | `8a55b42f325b4ecc96ef779bd3470dcdd1d9ffee` |
| 最近主线/部署 merge | `3a0478e9ef9f403570f3afaeeef99a7740e661de` |
| 部署镜像源码，与上述 merge 树一致 | `480340afdab00f9293d9024cb64d86def508a29f` |
| 官方 UI v0.13.5 | `8228b10d8f4b02bda468a075f7f87358630c0581` |
| 官方 UI v0.13.6 | `0a24a90657b6c7957e736c24f37911e87576aa7c` |

本地起点包含尚未部署的输入框边框修复，已保留。官方增量共 10 个提交、82 个文件；
UI 子模块增量 2 个提交、62 个文件。两套文件清单在下文分别逐项登记。

## 行为、入口与保留差异

| 行为及官方来源 | 本地实际调用链、差异理由 | 验证入口 |
| --- | --- | --- |
| 提示词规则（`71cfdcb33e2b`、`e6def7b634cf`、`ddd33da737d4`） | 设置页 → settings API → SettingsService → AdminAdapter → PostgreSQL → SnapshotFacts → RuntimeSnapshotCompiler → RoutingPlan → AttemptCoordinator → AttemptContext → 原生 Provider；按平台筛选、首命中停止、正则捕获组、空替换、名称、服务端预览 | Core settings / runtime / coordinator，API admin::settings，Store runtime_settings / native_settings，浏览器 native-platform-settings |
| Codex 生成 | 原生 Responses 在身份/缓存亲和生成后改写。Chat 的 `messages` 在选号后、转换前改写，顶层 `instructions` 直接透传到转换结果，在派生本地会话身份后改写。每次尝试从原请求开始 | provider-openai contract/prompt_rewrite：OAuth HTTP 对照关闭、开启和重复执行的出站会话头与正文，以及原生 WS 实际帧；Core coordinator 实际重试注入 |
| xAI 生成 | 选号后改写，原生 Responses 在捕获 instructions 和 transcript 之前编辑，续接比较沿用已发送指令。Chat 沿用官方转换前改写顺序，无显式缓存键时改写可能影响出站 `prompt_cache_key`，按用户选择保留 | provider-xai contract：原生/Chat、两次执行、原请求保留、捕获状态指令断言；现有续接回归 |
| AGY 生成与计数 | 选号后改写；原生 GenAI / token-count 先解开 generateContentRequest 封套，再改写系统文本；Chat 转换前改写。普通 Chat 不再前置画像系统词，原生生成/计数仍前置，独立搜索仍使用专用指令 | provider-antigravity execution / transport count；Protocol genai/request/prompt_rewrite |
| 配置保留与快照 | 本地保存命令使用可选 rules：省略/null 保留、`[]` 清空；旧客户端保存其他设置不会清空规则。官方 Vec 在此按本地部分更新合同适配。相同规则复用编译 Arc，更新不改变在途计划 | API 省略/null、Store 保存/清空/拒绝无效规则、AdminAdapter 审计、Core 快照复用与冻结 |
| 数据库升级 | 官方 0050 改为本地追加 0107，只新增默认空 JSON 数组和类型约束；历史迁移字节不变。业务备份沿现有整表导出，加入规则两轮恢复断言 | 0106 → 0107 完整旧字段比较、重复迁移、冻结清单、实际 pg_dump/gzip/psql |
| 使用记录（`c74c570228ca`、`98954aefb6b4`） | 列表先显示 errorCode，摘要按语言显示原因，原始错误保留在详情。Codex 已识别的具体错误码优先于通用类别，保留本地 WS close code、续接到期和进程中断解释 | 三语言 upstream-v3590 测试覆盖具体码与通用类别同时出现的记录；UsageErrorCell 浏览器验证及原有 usage 回归 |
| 参考账号（`30487dfbf1fe`） | 下游客户端 Key 的额度对齐选择器按名称/邮箱/ID 回退，邮箱不重复；保留页面失活与异步请求取消。该功能不是上游 API Key 凭据功能 | 浏览器 upstream-controls：命名、邮箱相同、空名称、ID 回退、实际选择 |
| UI 公共修复（`30487dfbf1fe`、`f5d3c55d75ab`） | 本地 BaseModal 共享独立 effect scope；Textarea 缩小；可搜索 Select 对齐/字重/加载文字；Segmented 独立背景；标签透明底色及文字对比度。保留 cp 命名空间、QX、qianxing 边框修复 | Chromium/WebKit、深浅主题、手机宽度；旧滚动锁实现失败/新版通过；theme-interactions |
| 费用测试（`1d875def09bd`） | 当天累计费用夹具使用 now()，避免跨午夜误判；不改生产计费 | Store account_groups |
| 版本/通道（`4fc8f836be0b`、`95a89e9010fc`） | 官方发布元数据不直接覆盖 NewCPR 当前已发布元数据；后续发布需使用本仓库真实标签/制品 | 本轮无提交、推送、发布、部署 |

额外说明：

- 官方生成规则通过插件 middleware terminal 包装接入；本地不存在该执行系统，因此把
  同一改写语义接到已有 Provider 执行位置。选号仍使用原请求的身份和亲和事实，不为
  文本改写重建路由、账号租约、预算、会话或每账号 WebSocket opening 限额。
- 官方规则和协议定位/原始 JSON 编辑实现优先原样采用。本地 ProviderKind 没有 serde，
  仅在规则字段增加校验式序列化适配，不扩大其他身份类型的合同。
- 管理端固定账号探针沿既有独立上下文，不自动应用请求规则；这不是经用户请求入口
  的推理链。Compact、图片和独立搜索未新增生成规则路径，遵循官方仅 Generate 的边界。
- 后端仍保留已有 AGY 画像 systemPrompt，移除的是前端该编辑入口；切换画像不删除旧值。
  转换入口原有 previous_response_id 边界不因本次改写能力而放宽。
- 插件 SDK/服务注册及上游 API Key Messages 计数专属分支排除；协议公共定位、
  原始 JSON 精确编辑、计数解封套、规则编译和管理预览都单独接入，不按提交整体忽略。
- 空规则/未命中不会复制整段历史；只在命中时做写时复制。已有 no-op 分配回归保留。
  本轮不是吞吐基准测试，不把这些证据解释为生产性能数值承诺。

## 验证记录

所有编译、测试、构建和浏览器验证在用户指定的隔离验证主机执行；本地仅编辑、
静态复查与隐私检查，未访问生产数据。测试使用合成账号、模拟上游及真实隔离
PostgreSQL/Redis；没有调用真实上游付费生成，也没有执行生产流量压测。

- 合并后复查用相同请求切换规则，在修复前复现了 Codex Chat 的顶层指令导致出站 `session-id` 变化，以及日志摘要被通用类别覆盖。修复后 22 项 OpenAI 与 37 项前端定向回归通过，包括原生 Responses、Chat 两种指令位置、原生 WS 改写及三语言摘要。前后端实现和测试文件与验证副本哈希一致。
- 第一轮前端 782 项 Node 回归通过，新增三语言错误摘要 3 项通过；类型、Lint、构建通过。
- Chromium 和 WebKit 在 1440/390/320 宽度验证新增规则、服务端预览接线、确认、
  取消草稿、保存重读、单平台切换及已存多平台组合保留、AGY 旧画像保留及已有隐私/价格/WS 设置。
- Chromium 和 WebKit 深浅主题验证多弹窗锁、textarea 收缩、可搜索选择器、额度参考
  账号四种标签回退及去重、错误码/本地化摘要/原始错误详情；截图已人工查看。
- 旧 bodyScrollLock 在相同双弹窗卸载用例上失败，新实现通过；不是仅对照类名。
- 105 条迁移哈希全部匹配，历史清单严格原样保留，仅追加 0107。
- 隔离 PostgreSQL/Redis 的 77 项 Store 回归通过，包括真实 AdminAdapter 保存/省略/清空、
  审计不含规则文本、旧设置和快照保留、0106 → 0107 迁移以及两轮业务备份恢复。
- Core 608 项、Protocol 196 项、AGY 115 项、OpenAI 1489 项通过；API settings 45 项通过。
  这些包括 HTTP/WS/Chat 出站、Core 实际重试注入、快照冻结、未命中不分配、原始 JSON
  局部编辑以及现有账号池/续接回归。xAI 344 项通过，包含改写后的续接状态捕获。
- 应用装配、架构依赖与启动合同 61 项通过；全 workspace、所有 targets/features 的
  Clippy（`-D warnings`）及 Rust 格式检查通过。
- 最终导入格式调整后，Protocol 196 项、该包 Clippy 和全仓 Rust 格式复检通过。
  交付源码与隔离验证副本逐文件哈希一致，完整差异账无漏项；工作区差异与临时索引
  隐私检查通过，真实 Git 索引未改动。

验证环境曾遇到其他任务复用旧 `/workspace` 构建位置导致缓存串用；本轮后续改用
唯一源码挂载路径，受影响检查重新执行。只保留正确源码对应的通过证据。

本轮没有提交、推送、标签、发行或部署。后续部署包含 0107 结构升级，须走仓库
既有迁移部署合同，不能把它作为无迁移的快速镜像替换。

## CPR 全文件清单（82 项）

“接入”表示本次代码已落入下列本地路径；是否验证以验证记录为准。路径同名时不重复展开调用链，参见上表。

| 官方文件 | 处理 | 本地落点或理由 |
| --- | --- | --- |
| `backend/Cargo.lock` | 必要接入 | `backend/Cargo.lock` |
| `backend/crates/gateway-admin/src/model/settings.rs` | 接入 | `backend/crates/gateway-admin/src/model/settings.rs` |
| `backend/crates/gateway-admin/src/public_service/settings.rs` | 用户排除 | 插件服务注册专属；管理端预览另接 API → SettingsService，不遗漏公共能力 |
| `backend/crates/gateway-admin/src/use_case/settings.rs` | 接入 | `backend/crates/gateway-admin/src/use_case/settings.rs` |
| `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/accounts.rs` |
| `backend/crates/gateway-admin/tests/use_case/freeze_recovery.rs` | 本地无需移植 | 本地无该独立夹具；所有现有 RuntimeSettings 构造点补齐新字段并编译验证 |
| `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 接入 | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` |
| `backend/crates/gateway-admin/tests/use_case/service_contract.rs` | 用户排除 | 插件 SDK/宿主序列化镜像测试；本地管理 API 字段完整性与保存回归保留 |
| `backend/crates/gateway-admin/tests/use_case/settings.rs` | 接入 | `backend/crates/gateway-admin/tests/use_case/settings.rs` |
| `backend/crates/gateway-api/src/admin/settings.rs` | 接入 | `backend/crates/gateway-api/src/admin/settings.rs` |
| `backend/crates/gateway-api/tests/admin/mod.rs` | 接入 | `backend/crates/gateway-api/tests/admin/mod.rs` |
| `backend/crates/gateway-api/tests/admin/settings.rs` | 接入 | `backend/crates/gateway-api/tests/admin/settings.rs` |
| `backend/crates/gateway-core/Cargo.toml` | 接入 | `backend/crates/gateway-core/Cargo.toml` |
| `backend/crates/gateway-core/src/engine/coordinator.rs` | 必要接入 | `backend/crates/gateway-core/src/engine/coordinator.rs` |
| `backend/crates/gateway-core/src/engine/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/engine/mod.rs` |
| `backend/crates/gateway-core/src/engine/prompt_rewrite.rs` | 必要接入 | AttemptContext 共享改写方法 + 三个原生 Provider；不建立插件 middleware |
| `backend/crates/gateway-core/src/operation.rs` | 必要接入 | `backend/crates/gateway-core/src/operation/mod.rs` |
| `backend/crates/gateway-core/src/routing/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/routing/mod.rs` |
| `backend/crates/gateway-core/src/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/src/routing/snapshot.rs` |
| `backend/crates/gateway-core/src/settings/compiled.rs` | 必要接入 | 本地 RuntimeSnapshotCompiler：复用未变编译规则、冻结在途计划 |
| `backend/crates/gateway-core/src/settings/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/settings/mod.rs` |
| `backend/crates/gateway-core/src/settings/prompt_rewrite.rs` | 必要接入 | `backend/crates/gateway-core/src/settings/prompt_rewrite.rs` |
| `backend/crates/gateway-core/src/settings/values.rs` | 必要接入 | 本地 SnapshotSettingsFacts / RuntimeSnapshot / RoutingPlan |
| `backend/crates/gateway-core/tests/main.rs` | 接入 | `backend/crates/gateway-core/tests/main.rs` |
| `backend/crates/gateway-core/tests/operation.rs` | 必要接入 | `backend/crates/gateway-core/tests/operation/mod.rs` |
| `backend/crates/gateway-core/tests/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/tests/routing/snapshot.rs` |
| `backend/crates/gateway-core/tests/settings/mod.rs` | 必要接入 | `backend/crates/gateway-core/tests/settings/mod.rs` |
| `backend/crates/gateway-core/tests/settings/prompt_rewrite.rs` | 必要接入 | `backend/crates/gateway-core/tests/settings/prompt_rewrite.rs` |
| `backend/crates/gateway-plugin/sdk/docs/capabilities.md` | 用户排除 | 插件 SDK 能力及类型镜像专属；公共规则、预览和计数已独立接入 |
| `backend/crates/gateway-plugin/sdk/src/call/services/settings.rs` | 用户排除 | 插件 SDK 能力及类型镜像专属；公共规则、预览和计数已独立接入 |
| `backend/crates/gateway-protocol/Cargo.toml` | 接入 | `backend/crates/gateway-protocol/Cargo.toml` |
| `backend/crates/gateway-protocol/src/genai/mod.rs` | 接入 | `backend/crates/gateway-protocol/src/genai/mod.rs` |
| `backend/crates/gateway-protocol/src/genai/tokens.rs` | 接入 | `backend/crates/gateway-protocol/src/genai/tokens.rs` |
| `backend/crates/gateway-protocol/src/lib.rs` | 接入 | `backend/crates/gateway-protocol/src/lib.rs` |
| `backend/crates/gateway-protocol/src/prompt_rewrite/mod.rs` | 接入 | `backend/crates/gateway-protocol/src/prompt_rewrite/mod.rs` |
| `backend/crates/gateway-protocol/src/prompt_rewrite/wire.rs` | 接入 | `backend/crates/gateway-protocol/src/prompt_rewrite/wire.rs` |
| `backend/crates/gateway-protocol/src/request.rs` | 接入 | `backend/crates/gateway-protocol/src/request.rs` |
| `backend/crates/gateway-protocol/tests/main.rs` | 接入 | `backend/crates/gateway-protocol/tests/main.rs` |
| `backend/crates/gateway-protocol/tests/prompt_rewrite/mod.rs` | 接入 | `backend/crates/gateway-protocol/tests/prompt_rewrite/mod.rs` |
| `backend/crates/gateway-protocol/tests/prompt_rewrite/wire.rs` | 接入 | `backend/crates/gateway-protocol/tests/prompt_rewrite/wire.rs` |
| `backend/crates/gateway-protocol/tests/request.rs` | 接入 | `backend/crates/gateway-protocol/tests/request.rs` |
| `backend/crates/gateway-store/src/admin_adapter.rs` | 接入 | `backend/crates/gateway-store/src/admin_adapter.rs` |
| `backend/crates/gateway-store/src/postgres/runtime_settings.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/runtime_settings.rs` |
| `backend/crates/gateway-store/src/postgres/snapshot.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/snapshot.rs` |
| `backend/crates/gateway-store/tests/postgres/account_groups.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/account_groups/mod.rs` |
| `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` |
| `backend/crates/providers/antigravity/src/provider/count.rs` | 接入 | `backend/crates/providers/antigravity/src/provider/count.rs` |
| `backend/crates/providers/antigravity/src/provider/execution.rs` | 接入 | `backend/crates/providers/antigravity/src/provider/execution.rs` |
| `backend/crates/providers/antigravity/src/transport/client.rs` | 接入 | `backend/crates/providers/antigravity/src/transport/client.rs` |
| `backend/crates/providers/antigravity/src/transport/request.rs` | 接入 | `backend/crates/providers/antigravity/src/transport/request.rs` |
| `backend/crates/providers/antigravity/tests/provider/execution.rs` | 接入 | `backend/crates/providers/antigravity/tests/provider/execution.rs` |
| `backend/crates/providers/antigravity/tests/transport/count.rs` | 接入 | `backend/crates/providers/antigravity/tests/transport/count.rs` |
| `backend/crates/providers/openai/src/provider/messages/count.rs` | 用户排除 | 上游 API Key 的 Messages 计数专属入口；共享计数 helper 和 AGY 原生计数已接入 |
| `backend/crates/providers/openai/tests/provider/contract/messages/mod.rs` | 用户排除 | 对应 API Key Messages 专属夹具；本地无该入口，不新增该产品 |
| `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 接入 | `backend/crates/providers/xai/tests/provider/contract/mod.rs` |
| `backend/migrations/.frozen-sha256` | 接入 | `backend/migrations/.frozen-sha256` |
| `backend/migrations/0050_prompt_rewrite_rules.sql` | 必要接入 | `backend/migrations/0107_prompt_rewrite_rules.sql` |
| `docs/api.md` | 必要接入 | `docs/api.md` |
| `docs/architecture.md` | 必要接入 | `docs/architecture.md` |
| `docs/theme.md` | 必要接入 | `docs/theme.md` |
| `frontend/package.json` | 必要接入 | 本地使用源码 Base 组件；按固定 UI 两端 SHA 移植，保留现有依赖管理 |
| `frontend/pnpm-lock.yaml` | 本地无需移植 | 官方 UI 包版本指针；本地未依赖该包，不制造第二套组件实现 |
| `frontend/src/api/modules/settings/index.ts` | 必要接入 | `frontend/src/api/modules/settings.ts` |
| `frontend/src/components/ProviderSelect.vue` | 必要接入 | `frontend/src/components/ProviderSelect.vue` |
| `frontend/src/components/usage-records-table/UsageErrorCell.vue` | 必要接入 | `frontend/src/views/usage/components/UsageErrorCell.vue` |
| `frontend/src/components/usage-records-table/errors.ts` | 必要接入 | `frontend/src/views/usage/utils/errors.ts` |
| `frontend/src/i18n/locales/en/settings.json` | 接入 | `frontend/src/i18n/locales/en/settings.json` |
| `frontend/src/i18n/locales/en/usage.json` | 接入 | `frontend/src/i18n/locales/en/usage.json` |
| `frontend/src/i18n/locales/zh-Hans/settings.json` | 接入 | `frontend/src/i18n/locales/zh-Hans/settings.json` |
| `frontend/src/i18n/locales/zh-Hans/usage.json` | 接入 | `frontend/src/i18n/locales/zh-Hans/usage.json` |
| `frontend/src/i18n/locales/zh-Hant/settings.json` | 接入 | `frontend/src/i18n/locales/zh-Hant/settings.json` |
| `frontend/src/i18n/locales/zh-Hant/usage.json` | 接入 | `frontend/src/i18n/locales/zh-Hant/usage.json` |
| `frontend/src/providers/antigravity/request-profile/AntigravityRequestProfileEditor.vue` | 必要接入 | `frontend/src/providers/antigravity/request-profile/AntigravityRequestProfileEditor.vue` |
| `frontend/src/providers/antigravity/request-profile/profile.ts` | 接入 | `frontend/src/providers/antigravity/request-profile/profile.ts` |
| `frontend/src/views/keys/components/KeyReferenceAccountPicker.vue` | 必要接入 | `frontend/src/views/api-keys/components/KeyReferenceAccountPicker.vue` |
| `frontend/src/views/settings/components/prompt-rewrite/RuleEditor.vue` | 必要接入 | `frontend/src/views/settings/components/prompt-rewrite/RuleEditor.vue` |
| `frontend/src/views/settings/components/prompt-rewrite/index.vue` | 必要接入 | `frontend/src/views/settings/components/prompt-rewrite/index.vue` |
| `frontend/src/views/settings/composables/useSettingsForm.ts` | 必要接入 | `frontend/src/views/settings/composables/useSettingsForm.ts` |
| `frontend/src/views/settings/index.vue` | 必要接入 | `frontend/src/views/settings/index.vue` |
| `modules/ui` | 必要接入 | 固定 UI 62 文件逐项分类，见下表；生产改动落入本地 Base 组件和 theme |
| `release/notes.md` | 发行阶段保留 | 本次功能与兼容变化记录在本差异账；本轮不替换现有已发布说明 |
| `release/version.yaml` | 发行阶段保留 | 不将官方发行通道指向尚未发布的 NewCPR 资产；后续按用户发布授权处理 |

## UI 全文件清单（62 项）

官方 UI 包新增的通用测试覆盖多个既有组件，本地未引入其发布/测试工具链或整个
组件包。生产实现的 9 个文件全部适配；对应受影响行为用现有 Node/Vite 和真实浏览器
验证。其余仅测试/文档/发行文件逐项保留下述说明，不声称执行了官方完整 UI 测试套件。

| 官方 UI 文件 | 处理 | 本地落点或理由 |
| --- | --- | --- |
| `.github/workflows/ci.yml` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `README.md` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `package.json` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `playground/guide/installation.md` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `pnpm-lock.yaml` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `release/notes.md` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `src/.npmignore` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `src/components/button/__tests__/button.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/card/__tests__/card.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/checkbox/__tests__/checkbox.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/color-picker/__tests__/color-picker.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/config-provider/__tests__/config-provider.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/confirm-dialog/__tests__/confirm-dialog.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/date-picker/__tests__/date-picker.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/dialog/__tests__/dialog.browser.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/dialog/__tests__/dialog.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/dialog/utils/bodyScrollLock.ts` | 必要接入 | `frontend/src/components/base/BaseModal/bodyScrollLock.ts` |
| `src/components/dropdown/__tests__/dropdown.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/empty/__tests__/empty.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/form/__tests__/form.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/icon-button/__tests__/icon-button.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/input-number/__tests__/input-number.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/input-tag/__tests__/input-tag.browser.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/input-tag/__tests__/input-tag.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/input/__tests__/input.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/loading/__tests__/loading.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/markdown/__tests__/markdown.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/menu-item/__tests__/menu-item.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/motion-icon/__tests__/motion-icon.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/notification/__tests__/notification.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/page-header/__tests__/page-header.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/pagination/__tests__/pagination.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/popover/__tests__/popover.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/popover/__tests__/popover.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/radio/__tests__/radio.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/scrollbar/__tests__/scrollbar.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/segmented/Segmented.vue` | 必要接入 | `frontend/src/components/base/BaseSegmented.vue` |
| `src/components/segmented/__tests__/segmented.browser.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/segmented/__tests__/segmented.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/select/Select.vue` | 必要接入 | `frontend/src/components/base/BaseSelect.vue` |
| `src/components/select/__tests__/select.browser.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/select/__tests__/select.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/sidebar/__tests__/sidebar.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/skeleton/__tests__/skeleton.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/slider/__tests__/slider.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/switch/__tests__/switch.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/table/__tests__/table.browser.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/table/__tests__/table.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/tag/__tests__/tag.test.ts` | 本地无需移植 | 仅新增既有 UI 组件通用测试，没有本次生产行为改动；本地原测试保留 |
| `src/components/textarea/Textarea.vue` | 必要接入 | `frontend/src/components/base/BaseTextarea.vue` |
| `src/components/textarea/__tests__/textarea.browser.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/components/textarea/__tests__/textarea.test.ts` | 回归适配 | 本地 browser/upstream-controls、native-platform-settings、theme-interactions；不引入 UI 包 Vitest 工具链 |
| `src/theme/core/color.ts` | 必要接入 | `frontend/src/theme/core/color.ts` |
| `src/theme/core/resolve.ts` | 必要接入 | `frontend/src/theme/core/resolve.ts` |
| `src/theme/derive/colors.ts` | 必要接入 | `frontend/src/theme/derive/colors.ts` |
| `src/theme/derive/components.ts` | 必要接入 | `frontend/src/theme/derive/components.ts` |
| `src/theme/types.ts` | 必要接入 | `frontend/src/theme/types.ts` |
| `tests/setup.ts` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `tsconfig.build.json` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `tsconfig.json` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `tsconfig.node.json` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
| `vitest.config.ts` | 本地无需移植 | 官方独立 UI 包的构建、测试、安装或发行元数据；本地维护自身工具链和发行 |
