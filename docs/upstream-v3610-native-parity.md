# 官方 v3.61.0 接入与验证记录

## 固定范围

- 本地基线：`19a262d64a6217ac97d42eb01d10262eb593a2ba`，NewCPR v3.60.4。
- 官方范围：`294e9c8bd87a4dff5736bf4bf783b70b8db89f7d` → `3078dd999322b148caaa0135e317157108aa8623`，22 个提交、221 个文件。
- UI 范围：`5f38c8bacd53e4669c0cfa57b961c8d97085ff9f` → `fb50a673cda3eb3537f79894c8460492036fc263`，2 个提交、7 个文件。
- 上次发布记录指向上述本地主线，镜像源码 `6628cfacb4` 与该主线 tree 相同；本轮没有重新读取或切换生产服务。
- 实施日期：2026-12-02。选择性移植原生 Codex、Grok、Antigravity 功能，沿用 [共同核对规则](upstream-integration-checklist.md)。

## 行为、实际调用链与保留差异

| 编号 | 官方来源和行为 | NewCPR 实际落点及适配 | 验证重点 |
| --- | --- | --- | --- |
| A | eae19e21 用重置卡后登记周桶预热 | `providers/openai/credential/quota/mod.rs::consume_reset_credit` → `bucket_warmup::register_weekly_reset` → Store CAS。成功/reset/already_redeemed 后按确认时间等 5 分钟；请求/卡片 ID 去重；只作用于启用预热的周桶。`BucketUseTime` 兼容整数秒和精确时间。 | bucket_warmup：重启、同秒使用、已用新轮次、重复卡、旧进度、配置和凭据 revision |
| B | e0b0ab14 额度采集时钟 | 本地已有 `transport/rate_limits.rs::CodexRateLimitObservation`；HTTP `client_sse`、WS exchange、diagnostics、provider observation/failure、JSON/image 与 warmup 已传采集时钟。此次将每条使用事实按自己的时间写入，补官方长流刷新/CAS冲突用例。 | 长流中刷新、具名桶、旧套餐/点数不得复活、重读重新筛选 |
| C | 7251546c / 9f979110 透传两种等待头 | Protocol 解析 → ProviderError 补头 → Core 换号恢复 → OpenAI continuation → HTTP error、已保活 SSE、流中 encoder、WS initial/commit/stream/settlement。只转交上游实值，不自行生成等待头。 | HTTP/SSE/WS，原始头优先、正文补头、非容量错误、唯一终态、完整历史重发 |
| D | 9e8a5a9b / d4d1114e 最终 Smart 综合负载 | `configured_smart_score` 使用 `1 - clamp(in_flight/limit,0,1) - n/(10+n)`，沿用 loadWeight；三个 Provider 候选与诊断接入。ProviderStream 每 attempt 首次确认发送计一次。 | 当前并发、同模型近期量、权重/亲和、跨模型、未发送不计、响应片段不重复 |
| D2 | 同提交近期请求恢复 | Core RecentRequests 秒桶/RecentRequestPersistence → StoreBundle 初始化恢复 → RedisRecentRequestRepository → Host 监督 daemon。每秒保存，TTL120秒、IO上限2秒；选号仅内存。 | 真实 Redis 替换/过期/损坏、恢复淘汰、取消补刷、慢存储；单实例缓存，不是多副本聚合 |
| E | 329503d9 / 30bcff34 名称排序及显示 | Admin enum → API sortBy=name → SQL lower(name/email/upstreamID/id)；usage 列表/详情/attempt/新旧 diagnostics 均名称优先，邮箱副行。 | 同邮箱不同名称、历史快照/删除账号、前后端一致 |
| E2 | db3324f9 / 95d545a7 错误浮层 | SQL 现有 saved_error 提取 message，mr.retry_after_ms → Store/Admin/API 窄模型 → UsageErrorCell；不悬停加载详情。新增字段 Debug 不输出正文。 | 列表/详情原因与等待时间，未知值，中断本地化；保留本地 WS/续接细分提示 |
| F | 43ca35b0 AGY 连接诊断 | transport::connection_test_error 仅诊断入口调用；Core probe 可携带无正文状态；Admin presenter/前端连接测试解释401/403/VALIDATION_REQUIRED。 | 不泄漏 token/验证链接，普通生成分类不变 |
| G | 983eca5f / 441c0126 窗口 Token / UI | 本地 AccountUsagePanel、AccountUsageWindow presenter、QuotaSummary/Panel；列表顶部 Token 取代表窗口 localUsage，未知为 —，0保留，窗口内无用量时隐藏重复数值。BaseSelect字重、IconPickerGlyph固定尺寸/移除原生title、Grid响应式列/焦点。 | 类型、SSR、真实两引擎/明暗/桌面手机；保留 cp tokens、平台图标、健康slot、费用预测，Gemini冗余标题不恢复 |
| H | 82cb91e1 / f57a3754 更新通道 | Host discovery/metadata/release → Admin/API nullable latestVersion → system.ts、Sidebar、SystemUpdateModal与通道label。 | 低/等/高版本、查询失败、缓存、资产校验和禁止降级；保留 NewCPR 品牌/发行源 |
| I | 9a5bf55b 分支检查及 latest 恢复 | 官方 .github/scripts 对应本地 release/*.rb；release.yml接入recover_latest，_quality.yml接入新增恢复回归，先检查公开附件/镜像digest再幂等提升与索引恢复。 | 稳定/预发布main、Exp分支、tag祖先、拒metadata、旧版不回退；保留受保护主线隐私检查，不含插件封装 |
| J | b4bb97d1 混合提交公共优化 | Grok decoder 在 completed/incomplete 后忽略同chunk/跨chunk尾帧；report_success 用 account_by_id 而非加载凭据，保留 revision/enabled。 | 尾帧唯一终态与计量、已有 selector/account-state 回归 |
| X | 同提交被排除功能 | 不接入上游 API Key 账号、导入/导出/连接编辑、任意地址、GenAI API Key目录/封套/连接池；插件runtime不引入。 | 原生 OAuth/JSON导入、授权、重登分派和现有测试；不是按提交标题整体排除 |

### 明确保留和无需移植的差异

- 本地账号并发为非零上限。官方“无限并发”用例适配为最大合法上限，仍验证近期负载有效；不新增零值无限并发语义。
- Codex 200ms 候选缓存仅用于已有可用绑定，绑定账号仍刷新实时信号；需要重新选号时清缓存并全量读取候选。保留该合同，不额外增加每次绑定请求的全池查询。
- 本地 ProviderKind 没有 serde 合同，近期快照存字符串，恢复通过 ProviderKind::new 校验；其余秒桶和持久化规则照官方。
- 本地被动额度已有采集排序、CAS 重筛和独立 access/metadata 时钟；保留 PreserveAccess/ObserveAccess 区分，防止失败或纯元数据解除已确认额度耗尽。只补此次缺少的逐条使用时间，不覆盖为较弱合同。
- HTTP/SSE/WS 保留本地结构化错误 param 和关联 ID 归属；等待头按本次官方行为更新。Chat/GenAI 的流内编码仍按各自协议，Responses 错误扩展不强塞入其他协议。
- 官方 CredentialsService::for_account 的调用者是连接凭据编辑。本地 update_account 直接用 AccountsService；原生导入与 OAuth 按 Provider 分派。既有 OpenAI rotate 入口继续是明确的 OpenAI 操作，不新增任意 Provider/API Key 凭据编辑入口。
- AGY supportedGenerationMethods/outputTokenLimit、可空 project、GenAI response解包和pool抽取服务新增公开API目录；原生 Cloud Code保留必需项目、原目录字段、画像/系统提示词与签名处理。xAI独立API目录能力交集、端点与认证分支同理。
- Base UI 在本地源码维护，不升级 @codex-proxy/ui 依赖；只移植适用源码和行为。官方 playground、logo及其独立测试工程不引入，用本地组件/browser验收对应行为。
- 无数据库迁移、Cargo/前端依赖变更；不恢复 Excel/BPS 或托管 State，不改变账号身份/出口、独立请求并发、按账号 WS opening 释放及空闲回收。

## 逐提交核销

| 官方提交 | 内容 | 处理 |
| --- | --- | --- |
| `eae19e211e395a4fc43408c6d0b5d11f1ab5bee0` | fix(openai): start weekly bucket warmup after reset-credit consume (#813) | 已接入，见 A 行为账 |
| `329503d967f535bbe3841973aca253535c0f817d` | fix(admin): use account display names in sorting and usage (#815) | 已接入，见 E 行为账 |
| `30bcff34198ecab37c6cd32e04726a009401a10b` | test(store): verify display names for accounts sharing an email | 已接入，见 E 行为账 |
| `db3324f90aa7c7671453cd0b1d4bf1945041af81` | fix(admin): show upstream errors and retry waits in request popovers | 已接入，见 E2 行为账 |
| `95d545a7d8e411527fabd0ccf83c27c5efdfd6fb` | perf(admin): show request error popovers without fetching details | 已接入，见 E2 行为账 |
| `43ca35b0279bb42f54ddac016eafe43741891dec` | fix(antigravity): explain Google account connection test failures | 已接入，见 F 行为账 |
| `3c38925716cf7c65b42d8ed298a2bb1070120507` | docs(skills): clarify frontend tooltip and list loading guidance | 适用规范写入本地前端spec |
| `7251546c75d1a374831e2a934698f014f99d9795` | fix(gateway): preserve upstream retry headers across capacity rotation | 已接入，见 C 行为账 |
| `914c4c24d363a6810666c9b9ce3b83a6783c5aa4` | chore: bump version to 3.60.5 | 本地最终版本3.61.0和实际能力说明 |
| `a5cddfe4a5576b76eaa5f894c62a7d7885699b8b` | chore(release): update release channels to 3.60.5 | 不复制官方发行索引；保留本地 published:{} |
| `9f979110d21481d577154a83e8a73ee0f4cfc3b3` | fix(gateway): forward upstream retry headers regardless of error kind | 已接入，见 C 行为账 |
| `b4bb97d1dca8b6d0c714e9bf76cbdc0bfbcd0321` | feat(accounts): add xAI and Antigravity API key upstreams (#816) | J 公共优化拆入；X 专属功能排除 |
| `e0b0ab14daf16f135c49099aec269af404e451f3` | fix(openai): preserve quota observation timestamps | 已接入，见 B 行为账 |
| `983eca5fe7fc5aeb4e00c2e093a10dbae97597fb` | fix(frontend): stabilize select text and hide empty token values | 已接入，见 G 行为账 |
| `441c0126135a4ac7423c95943d039c47c9ba2509` | fix(accounts): show token usage for the displayed quota window | 已接入，见 G 行为账 |
| `82cb91e1af1460fb53c90f9c2dc47ebfaf2f74ce` | fix(updater): report the published version for the selected channel | 已接入，见 H 行为账 |
| `f57a375407c633d42bdaa5d333cff56fdb105414` | feat(frontend): show compact release channel badges in the sidebar | 已接入，见 H 行为账 |
| `9a5bf55bdf3ed4acf8c9a1eaa12c80f6f871649b` | fix(release): validate release branches and recover latest promotion | 已接入，见 I 行为账 |
| `9e8a5a9b6127e39eac96e20dfdf4409e52b5119c` | feat(scheduling): balance accounts using recent model load (#820) | 已接入，见 D / D2 行为账 |
| `d4d1114e73e3dc607458ada16bfdf84e7bbcd2b3` | fix(scheduling): score recent model load alongside concurrency | 已接入，见 D 行为账 |
| `cad1a9245e0442e01be334aaa808964dee105133` | chore: bump version to 3.61.0 | 本地最终版本3.61.0和实际能力说明 |
| `3078dd999322b148caaa0135e317157108aa8623` | chore(release): update release channels to 3.61.0 | 不复制官方发行索引；保留本地 published:{} |

## 逐文件核销（221 个官方文件）

路径均相对仓库根目录；“排除/不适用”表示该次 diff 的语义，不表示永久忽略此文件。

| 官方文件 | 处理 | 本地落点 / 原因 |
| --- | --- | --- |
| `.agents/skills/cpr-dev-guide/references/frontend.md` | 必要适配 | `.trellis/spec/frontend/component-guidelines.md`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `.agents/skills/cpr-release/references/operations.md` | 必要适配 | `deploy/README.md`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `.github/scripts/publish-release.rb` | 必要适配 | `release/publish-release.rb`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `.github/scripts/published-channels.rb` | 必要适配 | `release/published-channels.rb`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `.github/scripts/release-metadata.rb` | 必要适配 | `release/release-metadata.rb`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `.github/workflows/release.yml` | 移植/接入 | `.github/workflows/release.yml`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/src/model/accounts.rs` | 移植/接入 | `backend/crates/gateway-admin/src/model/accounts.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/src/model/observability.rs` | 移植/接入 | `backend/crates/gateway-admin/src/model/observability.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/src/model/system.rs` | 移植/接入 | `backend/crates/gateway-admin/src/model/system.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | 必要适配 | `backend/crates/gateway-admin/src/use_case/accounts.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/src/use_case/credentials/mod.rs` | 不引入 | 官方 for_account 服务于连接凭据编辑；本地 update 直接走中立 AccountsService，没有该写死 OpenAI 的分支。 |
| `backend/crates/gateway-admin/src/use_case/observability/service.rs` | 必要适配 | `backend/crates/gateway-admin/src/use_case/observability/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/tests/use_case/credentials/mod.rs` | 不引入 | 对应上游 API Key 凭据分派测试；本地原生 Provider 管理分派使用既有测试。 |
| `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 移植/接入 | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-admin/tests/use_case/system/service.rs` | 必要适配 | `backend/crates/gateway-admin/tests/use_case/system.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | 排除 | 可选 transport/baseUrl/apiKey 连接编辑合同属于上游 API Key 扩展。 |
| `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | 不引入 | 只变更连接凭据旋转的 Provider 查找；本地账号 update 不旋转凭据。 |
| `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 移植/接入 | `backend/crates/gateway-api/src/admin/accounts/wire.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/admin/observability/presenter.rs` | 移植/接入 | `backend/crates/gateway-api/src/admin/observability/presenter.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/admin/observability/wire.rs` | 移植/接入 | `backend/crates/gateway-api/src/admin/observability/wire.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/admin/system.rs` | 移植/接入 | `backend/crates/gateway-api/src/admin/system.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/client_error.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/error.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/error.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/error.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/generation/http.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/responses/http.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/generation/keepalive.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/responses/keepalive.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/generation/response.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/encoding.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/responses/websocket/forward.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/responses/websocket/forward.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/src/data_plane/responses/websocket/protocol.rs` | 必要适配 | `backend/crates/gateway-api/src/openai/responses/websocket/protocol.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 排除 | API Key 连接编辑测试，不建立本地不支持的入口。 |
| `backend/crates/gateway-api/tests/admin/accounts/mod.rs` | 移植/接入 | `backend/crates/gateway-api/tests/admin/accounts/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/admin/observability/response.rs` | 移植/接入 | `backend/crates/gateway-api/tests/admin/observability/response.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/admin/system.rs` | 无需修改夹具 | 本地 ProgressSystem 不构造版本详情，不需要官方的 Some 字段修改；nullable 行为由 Host channels/discovery 和 Admin system 测试验证，该 API 用例不作为 null 序列化证据。 |
| `backend/crates/gateway-api/tests/data_plane/error.rs` | 必要适配 | `backend/crates/gateway-api/tests/openai/error.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/data_plane/responses/http.rs` | 必要适配 | `backend/crates/gateway-api/tests/openai/responses/http.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/data_plane/responses/mod.rs` | 必要适配 | `backend/crates/gateway-api/tests/openai/responses/mod.rs`；对应本地 tests/openai/responses/capacity.rs；容量投影测试更新为保留两种等待头和其他扩展。 |
| `backend/crates/gateway-api/tests/data_plane/responses/websocket/forward.rs` | 必要适配 | `backend/crates/gateway-api/tests/openai/responses/websocket/forward.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-api/tests/key_usage/fixtures.rs` | 不适用 | 本地没有此官方 Key 用量入口/夹具；新增错误窄字段仅接入受管理员鉴权保护的 usage API。 |
| `backend/crates/gateway-api/tests/support/mod.rs` | 已有合同 | `backend/crates/gateway-api/tests/support/mod.rs`；本地 VersionSystem 夹具目录不同；系统 nullable 合同由 admin/system 与 Host channels/discovery 验证。 |
| `backend/crates/gateway-core/src/account/mod.rs` | 移植/接入 | `backend/crates/gateway-core/src/account/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/account/recent_requests.rs` | 移植/接入 | `backend/crates/gateway-core/src/account/recent_requests.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/account/selection.rs` | 移植/接入 | `backend/crates/gateway-core/src/account/selection.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/account/store.rs` | 移植/接入 | `backend/crates/gateway-core/src/account/store.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/diagnostics/selection.rs` | 移植/接入 | `backend/crates/gateway-core/src/diagnostics/selection.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/coordinator.rs` | 移植/接入 | `backend/crates/gateway-core/src/engine/coordinator.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/execution/service.rs` | 必要适配 | `backend/crates/gateway-core/src/engine/execution.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/mod.rs` | 移植/接入 | `backend/crates/gateway-core/src/engine/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/probe.rs` | 移植/接入 | `backend/crates/gateway-core/src/engine/probe.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/provider.rs` | 移植/接入 | `backend/crates/gateway-core/src/engine/provider.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/engine/recent_request_persistence.rs` | 移植/接入 | `backend/crates/gateway-core/src/engine/recent_request_persistence.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/src/error/mod.rs` | 移植/接入 | `backend/crates/gateway-core/src/error/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/account/mod.rs` | 移植/接入 | `backend/crates/gateway-core/tests/account/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/account/recent_requests.rs` | 移植/接入 | `backend/crates/gateway-core/tests/account/recent_requests.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/account/smart_scheduling.rs` | 移植/接入 | `backend/crates/gateway-core/tests/account/smart_scheduling.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/coordinator.rs` | 移植/接入 | `backend/crates/gateway-core/tests/engine/coordinator.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/execution/mod.rs` | 必要适配 | `backend/crates/gateway-core/tests/engine/execution.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/mod.rs` | 移植/接入 | `backend/crates/gateway-core/tests/engine/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/policy.rs` | 必要适配 | `backend/crates/gateway-core/tests/engine/coordinator.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/provider.rs` | 移植/接入 | `backend/crates/gateway-core/tests/engine/provider.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/engine/recent_request_persistence.rs` | 移植/接入 | `backend/crates/gateway-core/tests/engine/recent_request_persistence.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/provider_ports/lease.rs` | 必要适配 | `backend/crates/gateway-core/tests/provider_ports/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs` | 移植/接入 | `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/src/system_update/discovery.rs` | 移植/接入 | `backend/crates/gateway-host/src/system_update/discovery.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/src/system_update/metadata.rs` | 移植/接入 | `backend/crates/gateway-host/src/system_update/metadata.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/src/system_update/release.rs` | 移植/接入 | `backend/crates/gateway-host/src/system_update/release.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/tests/system_update/channels.rs` | 移植/接入 | `backend/crates/gateway-host/tests/system_update/channels.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/tests/system_update/discovery.rs` | 移植/接入 | `backend/crates/gateway-host/tests/system_update/discovery.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-host/tests/system_update/release.rs` | 必要适配 | `backend/crates/gateway-host/tests/system_update/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-plugin/runtime/tests/generation/policy/mod.rs` | 排除 | 插件 runtime 不存在于本地；原生 AccountRuntimeSignals 调用方已单独补字段。 |
| `backend/crates/gateway-protocol/src/http.rs` | 移植/接入 | `backend/crates/gateway-protocol/src/http.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-protocol/src/openai/events.rs` | 移植/接入 | `backend/crates/gateway-protocol/src/openai/events.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-protocol/src/openai/sse.rs` | 移植/接入 | `backend/crates/gateway-protocol/src/openai/sse.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/bundle.rs` | 移植/接入 | `backend/crates/gateway-store/src/bundle.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/query.rs` | 移植/接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/query.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/postgres/observability/mapping.rs` | 移植/接入 | `backend/crates/gateway-store/src/postgres/observability/mapping.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/postgres/observability/model.rs` | 移植/接入 | `backend/crates/gateway-store/src/postgres/observability/model.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/postgres/observability/queries/usage.rs` | 移植/接入 | `backend/crates/gateway-store/src/postgres/observability/queries/usage.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 移植/接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/redis/credential_leases/mod.rs` | 必要适配 | `backend/crates/gateway-store/src/redis/credential_leases.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/redis/mod.rs` | 移植/接入 | `backend/crates/gateway-store/src/redis/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/redis/recent_requests.rs` | 移植/接入 | `backend/crates/gateway-store/src/redis/recent_requests.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/src/workers.rs` | 移植/接入 | `backend/crates/gateway-store/src/workers.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | 移植/接入 | `backend/crates/gateway-store/tests/postgres/observability/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 移植/接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/tests/postgres/snapshots.rs` | 移植/接入 | `backend/crates/gateway-store/tests/postgres/snapshots.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/tests/redis/mod.rs` | 移植/接入 | `backend/crates/gateway-store/tests/redis/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/gateway-store/tests/redis/recent_requests.rs` | 移植/接入 | `backend/crates/gateway-store/tests/redis/recent_requests.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/src/admin/provider.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/api_key.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/authorization.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/catalog.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/documents.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/mod.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/quota/service.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/credential/service.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/provider/candidates.rs` | 移植/接入 | `backend/crates/providers/antigravity/src/provider/candidates.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/src/provider/count.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/provider/execution.rs` | 移植/接入 | `backend/crates/providers/antigravity/src/provider/execution.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/src/provider/feedback.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/provider/selection.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/transport/api_key.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/transport/client.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/transport/failure.rs` | 移植/接入 | `backend/crates/providers/antigravity/src/transport/failure.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/src/transport/mod.rs` | 移植/接入 | `backend/crates/providers/antigravity/src/transport/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/src/transport/pool.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/src/transport/response.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/credential/api_key.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/credential/documents.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/credential/mod.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/provider/api_key.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/provider/execution.rs` | 移植/接入 | `backend/crates/providers/antigravity/tests/provider/execution.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/tests/provider/mod.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/support/mod.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/antigravity/tests/support/ports.rs` | 移植/接入 | `backend/crates/providers/antigravity/tests/support/ports.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/antigravity/tests/transport/client.rs` | 排除 | 新增 GenAI API Key 认证、无项目目录、公开 API 封套或其专属测试；原生 Cloud Code 保留，公共诊断与计数另列。 |
| `backend/crates/providers/openai/src/credential/quota/bucket_warmup.rs` | 移植/接入 | `backend/crates/providers/openai/src/credential/quota/bucket_warmup.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/credential/quota/passive.rs` | 必要适配 | `backend/crates/providers/openai/src/credential/quota/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/credential/quota/reset_credits.rs` | 必要适配 | `backend/crates/providers/openai/src/credential/quota/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | 移植/接入 | `backend/crates/providers/openai/src/credential/quota/snapshot.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/credential/quota/warmup.rs` | 已有并复核 | `backend/crates/providers/openai/src/credential/quota/mod.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/credential/selector.rs` | 必要适配 | `backend/crates/providers/openai/src/credential/selector/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/provider/execution.rs` | 已有并复核 | `backend/crates/providers/openai/src/provider/execution.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/provider/failure.rs` | 移植/接入 | `backend/crates/providers/openai/src/provider/failure.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/src/provider/mod.rs` | 已有并复核 | `backend/crates/providers/openai/src/provider/mod.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/provider/observation.rs` | 已有并复核 | `backend/crates/providers/openai/src/provider/observation.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/client/stream.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/client_sse.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/diagnostics/mod.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/diagnostics.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/mod.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/mod.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/response_meta.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/response_meta.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/websocket/exchange/mod.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/websocket/exchange/mod.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/src/transport/websocket/exchange/stream.rs` | 已有并复核 | `backend/crates/providers/openai/src/transport/websocket/exchange/stream.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/tests/credential/contract/capacity.rs` | 必要适配 | `backend/crates/providers/openai/tests/support.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/contract/mod.rs` | 移植/接入 | `backend/crates/providers/openai/tests/credential/contract/mod.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/contract/recent_load.rs` | 移植/接入 | `backend/crates/providers/openai/tests/credential/contract/recent_load.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | 移植/接入 | `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | 移植/接入 | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/quota/credits.rs` | 已有并复核 | `backend/crates/providers/openai/tests/credential/quota/credits.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/openai/tests/credential/quota/mod.rs` | 必要适配 | `backend/crates/providers/openai/tests/credential/quota/passive_observation.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/credential/quota/scheduling.rs` | 移植/接入 | `backend/crates/providers/openai/tests/credential/quota/scheduling.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/provider/contract/capacity.rs` | 必要适配 | `backend/crates/providers/openai/tests/provider/contract/upstream_affinity.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 必要适配 | `backend/crates/providers/openai/tests/provider/contract/quota_continuation.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/provider/contract/quota_usage.rs` | 移植/接入 | `backend/crates/providers/openai/tests/provider/contract/quota_usage.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | 必要适配 | `backend/crates/providers/openai/tests/support.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | 必要适配 | `backend/crates/providers/openai/tests/support.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/support.rs` | 移植/接入 | `backend/crates/providers/openai/tests/support.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/openai/tests/transport/mod.rs` | 已有并复核 | `backend/crates/providers/openai/tests/transport/mod.rs`；已携带采集时间的 observation，保留更早接入的排序/CAS/独立 access 时钟；入口见 B。 |
| `backend/crates/providers/xai/src/admin/api_key.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/admin/mod.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/admin/provider.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/credential/api_key.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/credential/catalog.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/credential/mod.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/credential/repository.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/credential/selector.rs` | 移植/接入 | `backend/crates/providers/xai/src/credential/selector.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/xai/src/provider/continuation.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/provider/failure.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/provider/mod.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/provider/stream.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/provider/upstream_adapter.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/provider/workers.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/catalog.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/config.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/headers.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/network.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/response.rs` | 移植/接入 | `backend/crates/providers/xai/src/transport/response.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/xai/src/transport/session.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/src/transport/upstream_error.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/tests/admin/api_key.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/tests/admin/mod.rs` | 必要适配 | `backend/crates/providers/xai/tests/admin.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/xai/tests/admin/quota.rs` | 必要适配 | `backend/crates/providers/xai/tests/admin.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/xai/tests/credential/selector.rs` | 移植/接入 | `backend/crates/providers/xai/tests/credential/selector.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 排除 | API Key 凭据、独立目录/端点/连接池、认证恢复或对应夹具；同提交的尾帧与轻量查询已拆入。 |
| `backend/crates/providers/xai/tests/transport/response.rs` | 移植/接入 | `backend/crates/providers/xai/tests/transport/response.rs`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `deploy/README.md` | 移植/接入 | `deploy/README.md`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `docs/api.md` | 移植/接入 | `docs/api.md`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `docs/architecture.md` | 移植/接入 | `docs/architecture.md`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/package.json` | 不引入 | 仅升级官方 UI 子模块包引用；本地维护 Base UI，按固定子模块源码移植。 |
| `frontend/pnpm-lock.yaml` | 不引入 | 对应上述 UI 依赖版本；本地依赖保持不变。 |
| `frontend/src/api/modules/accounts/management.ts` | 排除 | 这里只把上游 API Key connection.transport 改为可选；本地账号列表 name 排序另接 constants/API wire。 |
| `frontend/src/api/modules/settings/system.ts` | 必要适配 | `frontend/src/api/modules/system.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/api/modules/usage.ts` | 移植/接入 | `frontend/src/api/modules/usage.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/account-usage-window/presenter.ts` | 必要适配 | `frontend/src/views/accounts/components/AccountUsageWindow/presenter.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/api-key-account/ApiKeyConnectionEditor.vue` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/components/api-key-account/ApiKeyFields.vue` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/components/api-key-account/ApiKeyImportForm.vue` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/components/api-key-account/useApiKeyFormRules.ts` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/components/usage-records-table/UsageAccountCell.vue` | 必要适配 | `frontend/src/views/usage/components/UsageAccountCell.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/usage-records-table/UsageErrorCell.vue` | 必要适配 | `frontend/src/views/usage/components/UsageErrorCell.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/usage-records-table/errors.ts` | 必要适配 | `frontend/src/views/usage/utils/errors.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/usage-records-table/index.vue` | 必要适配 | `frontend/src/views/usage/components/UsageRecordsTable.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/components/usage-records-table/presenter.ts` | 必要适配 | `frontend/src/views/usage/utils/records.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/en/accounts.json` | 移植/接入 | `frontend/src/i18n/locales/en/accounts.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/en/usage.json` | 移植/接入 | `frontend/src/i18n/locales/en/usage.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | 移植/接入 | `frontend/src/i18n/locales/zh-Hans/accounts.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/zh-Hans/usage.json` | 移植/接入 | `frontend/src/i18n/locales/zh-Hans/usage.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | 移植/接入 | `frontend/src/i18n/locales/zh-Hant/accounts.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/i18n/locales/zh-Hant/usage.json` | 移植/接入 | `frontend/src/i18n/locales/zh-Hant/usage.json`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/layout/components/AppSidebar.vue` | 移植/接入 | `frontend/src/layout/components/AppSidebar.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/layout/components/system-update-modal/index.vue` | 必要适配 | `frontend/src/layout/components/SystemUpdateModal/index.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/layout/constants/system-update-channels.ts` | 移植/接入 | `frontend/src/layout/constants/system-update-channels.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/providers/accounts.ts` | 排除 | 新增 API Key 创建模式、连接编辑器与属性；保留原生 OAuth/JSON 分派。 |
| `frontend/src/providers/openai/accounts/ApiKeyFields.vue` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/providers/openai/accounts/connection.ts` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/providers/openai/accounts/useApiKeyFormRules.ts` | 排除 | API Key 专属表单/校验共享化，不恢复上游 API Key 入口。 |
| `frontend/src/views/accounts/components/AccountEditModal.vue` | 排除 | 按认证类型选择 API Key 连接编辑器，不影响本地原生账号编辑。 |
| `frontend/src/views/accounts/components/AccountSettingsFields.vue` | 排除 | connectionSharesSchedulingRow 专门适配新增连接编辑器；本地布局不需要。 |
| `frontend/src/views/accounts/components/AccountUsagePanel.vue` | 移植/接入 | `frontend/src/views/accounts/components/AccountUsagePanel.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/accounts/components/account-create-modal/index.vue` | 排除 | 新增 API Key 导入组件属性传递。 |
| `frontend/src/views/accounts/components/account-create-modal/presenter.ts` | 排除 | API Key 导入说明参数，未开放该模式。 |
| `frontend/src/views/accounts/components/account-quota-panel/index.vue` | 必要适配 | `frontend/src/views/accounts/components/AccountQuotaPanel/index.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | 必要适配 | `frontend/src/views/accounts/components/AccountQuotaSummaryCell/index.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/accounts/composables/useAccountConnectionTest.ts` | 移植/接入 | `frontend/src/views/accounts/composables/useAccountConnectionTest.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/accounts/constants.ts` | 移植/接入 | `frontend/src/views/accounts/constants.ts`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/theme/fixtures/dashboard.ts` | 已有合同 | `frontend/src/views/theme/fixtures/dashboard.ts`；本地示例不依赖新字段；usage 接口字段为可选，类型检查覆盖其既有消费者。 |
| `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | 移植/接入 | `frontend/src/views/usage/components/UsageDiagnosticCard.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/usage/components/UsageErrorDetailModal.vue` | 移植/接入 | `frontend/src/views/usage/components/UsageErrorDetailModal.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/usage/components/UsageErrorDiagnosis.vue` | 必要适配 | `frontend/src/views/usage/components/UsageErrorDetailModal.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `frontend/src/views/usage/components/UsageRecordDetailModal.vue` | 移植/接入 | `frontend/src/views/usage/components/UsageRecordDetailModal.vue`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `modules/ui` | 必要适配 | `modules/ui`；7 个 UI 文件逐项核销见下一表，不恢复子模块依赖。 |
| `release/notes.md` | 必要适配 | `release/notes.md`；只记录实际合入能力，保留本地历史及边界。 |
| `release/publish` | 移植/接入 | `release/publish`；按上方行为账接入实现、调用者或回归；保留本地领域合同。 |
| `release/version.yaml` | 必要适配 | `release/version.yaml`；版本升至 3.61.0，保留 NewCPR published:{}；不宣称已发行。 |

## UI 子模块逐文件核销（7 个文件）

| 官方 UI 文件 | 本地处理 |
| --- | --- |
| `playground/components/icon-picker.md` | 示例说明不引入；本地浏览器验证加载前后尺寸和交互。 |
| `playground/public/logo.svg` | 官方 playground 品牌资源不引入。 |
| `src/components/icon-picker/IconPicker.vue` | BaseIconPicker/index.vue 使用 IconPickerGlyph。 |
| `src/components/icon-picker/__tests__/icon-picker.browser.test.ts` | 转为本地真实组件浏览器场景，不引入官方独立测试工程。 |
| `src/components/icon-picker/components/IconPickerGlyph.vue` | 本地同名组件；16px尺寸，加载后移除svg title。 |
| `src/components/icon-picker/components/IconPickerGrid.vue` | 本地Grid响应式列数和键盘焦点；保留本地Popover/Scrollbar合同。 |
| `src/components/select/Select.vue` | BaseSelect placeholder使用普通字重。 |

## 验证结果与边界

所有编译、格式化、测试、构建和浏览器验证均在用户指定的隔离验证服务器；本地仅阅读、编辑、Git、静态比对与隐私检查。

- 前端：类型检查、ESLint、789 项测试及 Vite 构建通过。Chromium/WebKit × 明暗主题 × 1280/390/320 宽度的 12 组真实组件浏览器场景通过；验证异步图标尺寸/title、键盘导航/resize 焦点、名称邮箱、窗口 Token、错误浮层、选择交互与无横向溢出。暗色输入边框按本地主题使用 inset shadow，实测可见。最后补齐套餐徽标圆角后重跑正式前端检查通过；未重复全部浏览器场景。
- Rust workspace 首轮：4944 项通过，10 项失败，1 项沿用已有 ignore。失败分别是诊断 SQL 别名导致的 4 个用例、名称优先规则的旧断言、等待时间夹具、3 条等待头断言及一项旧 HTTP 连接对照超时。修正后 Responses/Chat/WS 216 项、额度 117 项、续接 5 项、近期负载相关 26 项、使用日志/诊断 53 项、分析 12 项、历史快照 14 项均通过，包含全部对应失败项及两个新增回归。HTTP 对照的复现、根因与测试修正见下节。
- 本地适配缺陷：下游 Key 诊断的 SQL 列名写为 plan_type_display，而读取要求 plan_display；首轮真实 PostgreSQL 的 4 个失败均报该列缺失，已改正。账号维度独立保留名称和邮箱，历史快照测试据官方新合同更新。
- 等待头测试同步：Chat 保活后使用自身 error 编码保留等待头；Provider 直接换号没有原失败上下文，不生成等待头，真实 Core 合并原失败与换号结果的用例验证透传。未通过放宽状态、正文或终态断言绕过失败。
- 旧行为对照：禁用近期负载评分后，原生 Codex 新会话选号用例失败；禁用用卡后的登记后，已完成旧周期再消费用卡的预热用例失败；替换为基线 WS forward 后，提交阶段等待头用例失败。以上是隔离旧行为对照，不是生产故障复现；对照完成已恢复候选源码。
- 发布工具：Ruby 41 项用例、688 条断言及 release_checks 通过；新增 latest 恢复用例已接入 `.github/workflows/_quality.yml`，之后 CI workflow 合同复测 8 项、186 断言和 actionlint 再次通过，沿用已有 CI 对旧 actionlint 不识别的 queue:max / ubuntu-26.04 的处理。未真正发布资产或提升 latest。
- 隐私：候选暂存树、完整树与现有 HEAD 历史通过。已有 IPv6 分类夹具逐行复核为本地解析、无网络请求；仅更新其新文件版本的精确审查记录，保留历史审查，未改扫描规则。最终文档收尾后对精确候选暂存树与完整树再次检查。

最终 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` 均通过；清理测试中多余的 Bytes 转换后，Core 换号/等待头回归再次通过。前后端受测源码与工作区 checksum 比较一致。未重新运行全部未受影响用例；沿用首轮对应通过证据。

默认忽略项为需要下载官方内核并在独立 Linux 网络命名空间执行的 Mihomo 验证；本轮未改该组件，也未执行该项。

未执行真实上游账号请求、生产压力测试或生产切换；协议测试使用合成流量及本地模拟上游，PG/Redis 使用真实隔离服务。短期统计保存可丢失，不能保证每次崩溃均恢复最后一秒。提交状态以 Git 为准；本记录不表示推送、PR 合并、标签、Release 或部署完成。

### HTTP 对照超时定位

- 原始 `native-h1-legacy` 在指定验证服务器连续独立执行 200 次，重现 2 次 20 秒超时；不需要全 workspace 同时运行。TLS、HTTP 库跟踪及请求阶段记录显示，同波七个请求已经收到首段，另一个尚未到达服务端。临时解除客户端首段 Barrier 后，整轮在 1.34 秒内结束，但八个请求只使用七条连接，原有并发连接断言失败。这证明最后一个请求排在仍未读完的响应后，客户端的等齐规则形成了循环等待；临时解除等待没有作为修复保留。
- 底层触发条件由独立合成用例进一步验证：Hyper 1.11.1 的 `client::dispatch::Receiver::poll_recv` 遇到 Tokio MPSC 因协作调度预算耗尽返回 `Pending` 时，调用 `want()`；随后取出已有请求时没有清除该需求状态，导致响应正文尚未结束时 `SendRequest::is_ready()` 仍为真。hyper-util 0.1.21 根据该状态归还 H1 连接，可以把后续请求排到这条连接后。此最小用例在真实 TCP/TLS 之外控制调度条件，确认错误就绪状态；原始随机失败没有逐次记录调度预算，不能声称每次均由唯一相同的低层时序触发。
- 归因：测试夹具、生产 HTTP 构造器及 Cargo 依赖在此次 v3.61.0 合并中均未改变；固定官方版本使用相同的 Hyper、hyper-util、Reqwest、Tokio 和 want 版本。相同的是相关底层实现，TLS 和账号出口仍有本地适配，不能据此宣称整个传输实现或触发概率完全相同。这是既有依赖行为与本地测试同步的交互，不归为本轮合并引入，也不据此声称已在官方服务或生产真实流量复现。
- 测试修正：每波先在服务端等齐请求，再返回响应头，避免未完成建连的请求竞争已有流式响应的连接。保留 20 秒期限、读首段后才放行尾段、完整正文、H1 每波连接数、跨波复用、H2 单连接多路复用和 pending dial 断言。首事件计时包含整波入场等待，不能用于生产性能比较；此夹具不再声称覆盖错峰到达时的底层就绪竞态。
- 验证：修正后的旧 H1 对照连续 300 次无超时，六种 H1/H2 A/B 模式与四种统一模式（含 pending dial）全部通过。未修改的原测试使用当前 HTTP 配置连续 300 次也通过，这仅是本次样本结果，不证明当前配置绝无相同风险。格式检查通过；诊断输出与临时故障干预均已移除。
- 未修正边界：没有修改或替换生产连接库，没有放宽超时、降低并发或修改业务请求链。底层就绪状态风险仍保留，后续应核对依赖上游修复；测试夹具通过不等于已消除生产中的潜在排队延迟。原始日志和最小复现源码保留在仓库外。

### PR 检查中的连接拒绝夹具

- 首次 PR 检查在 `refused_connections_respect_the_same_rotation_limit_over_http_and_websocket` 得到 `ws=false, rotations=2: Err(Deadline)`。该用例此前已存在，本次上游接入没有修改它；它先释放临时端口，再假定该端口一直拒绝连接，存在被并行测试重新占用的窗口。
- 指定验证服务器上，原用例单跑通过；受控地让另一个监听器占用释放的端口后，重现相同的截止错误。修正后相同抢占操作得到 `AddrInUse`，三个选号重试用例均通过。此对照确认了夹具竞态能够产生该失败，但 CI 没有保留当时的端口占用者，不能断言已经追溯到原失败的唯一原因。
- 两处连接拒绝夹具改为保留已绑定但未监听的 `TcpSocket`；代理恢复用例直接在同一 socket 上开始监听，不再释放后重新绑定。保留真实连接拒绝、15 秒期限、重试/换号次数、同账号约束及恢复后选号断言；没有修改生产重试和请求逻辑。
- 最终验证：移除临时诊断并强制从最终源码重新编译后，三个相关用例通过；连接拒绝用例以四个进程并行重复二十次全部通过。工作区格式检查及 OpenAI Provider 全目标 Clippy 通过，受测文件与提交源码校验一致。临时抢占逻辑和原始 CI 日志不进入提交。

### 提交前再次复查

- 重新核对固定官方提交、22 个提交的 221 个文件及 UI 的 7 个文件，核销表无缺项。逐段复核混合提交的凭据、目录、选择、响应及管理入口；API Key 专属功能继续排除，原生尾帧处理和轻量账号查询已接入。
- 再次沿 ProviderStream 计数 → 三平台候选 → Smart 评分 → Store 启动恢复及 Host daemon 追踪实际调用；近期计数不重复累计流式片段，未发送失败不计，Redis IO 在快照内存锁释放后执行。
- 再次核对重置预热的重复消费、凭据 revision、旧时间格式和 CAS 重读；等待头的 Core 恢复、HTTP、保活、流内和 WS 提交/结算出口；保留本地身份、param 和请求 ID 合同。
- 复核名称/邮箱 SQL 的全部映射、nullable 更新版本的前后端消费者、发布分支与 tag 祖先检查、公开资产和镜像 digest 校验、恢复任务权限与主线隐私检查接入。未发现新的漏接或需要修正的合并缺陷。
- 核验验证服务器日志，并对后端 1393 个文件、前端 809 个文件再次进行 checksum 比较；本次仅修改 HTTP 对照测试夹具，未改运行代码、依赖或超时。OVH 上的受测源码与工作区源码重新同步并通过定向测试；未新增全量测试、真实上游或生产性能验证。HTTP 对照的根因、修复范围和剩余验证边界见上文。
