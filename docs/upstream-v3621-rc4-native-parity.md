# 官方 rc.4 原生功能合并记录

## 固定范围

- 官方起点：`8b40e707fd3611d76078a293a8fcecf7ae90f60d`。
- 官方终点：`ad7ed6ba17833f6197cd56f889c487dcaf8ac1dc`，共 19 个提交、286 个变化文件。
- 官方 `v3.62.1-rc.4` 标签为 `2336d73d6de876be164e199b6bd8f80305741824`；本轮还包括标签后的安装头和画像修复。
- NewCPR 实施起点：`6bd76e55a19c306afa88e4e7cdd0786798eee04e`，版本 `3.63.0`。官方和本地版本独立，本记录不生成发行版本或部署授权。
- 插件产品功能、上游 API Key 账号不接入；混合提交中的原生公共行为独立核对。下游 Client Key、原生 OAuth 自定义 Responses 端点继续支持。
- Excel/BPS 与托管 State 不恢复。保留账号身份、出口、费用、保护、质量检测、动态模板和按账号限制正在建连的 WS 合同。

## 行为、入口和本地差异

| 行为与官方来源 | 本地实际路径 | 必要差异与验收边界 |
| --- | --- | --- |
| 每日排班 `3170b92d47` | Admin `account_schedules` → API `accounts/schedules` → StoreBundle 注册的 PG store → snapshot → Core duty → 三平台 selector；前端排班时间轴 | 个人/分组班次并集、跨夜、额度提前下班、Keep/Rebind、草稿预览、配置 CAS。原来没排班的账号不改变调度；账号请求并发、WS opening 限额保持原合同。 |
| 查询策略 `745bd15d3d`、`a77d38dd77` | `providerSettings` wire → Admin Provider 校验 → PG runtime settings → AGY workers；import/authorize 的 created_ids → quota_observation_targets | 默认定时刷新；关闭后仅新增首查及手动刷新，凭据续期继续。遗漏平台配置保留、显式空对象恢复默认；未变化的未知平台配置不阻挡其他设置保存。 |
| AGY 额度组与恢复 | credential/quota/groups、document、service → selection/feedback → Core QuotaState → PG读写/状态/候选 | 同组窗口耗尽不影响其他组；整号耗尽按实际 deadline 恢复。保留本地配额透支、暂停、观察时间与 CAS；不移植 peer connection 字段。 |
| Gemini Chat 签名 `1ee50b4e61` | provider/chat → chat_replay → execution 成功完成后记录 | 会话、账号版本、项目及历史匹配才恢复；有界进程内缓存，不承诺重启或多实例共享。失败、歧义及超限不缓存。 |
| AGY 画像 `9d30e17d7d`、`ad7ed6ba17` | profile/release、verification | 规范下载 URL；同版本新 build 重新核验；保持序号、回退、冲突保护。 |
| Codex 安装身份 `ad7209f180`、`ff100db4f6` | request/scope → HTTP/WS response_headers → qx_application；WS fingerprint/audit | Responses使用实际账号隔离后的 ID，不限定官方域名/Core版本；保留下游 Key 隔离。sampler角色不新增安装头；Images/Search/Live不发独立安装头。敏感日志脱敏；不保留会删除新头的旧规则。 |
| 公共能力路由 `f2c1de1568` | Core snapshot public models/plan/provider endpoint → operation account scope → native providers；API genai/models | 模型发现、Generate、CountTokens均按获准账号能力；Live非穷尽目录允许未知voice model，仍受权限限制。无插件贡献注册表，原生映射继续共用既有解析。 |
| 协议与价格 `f2c1de1568` | Protocol request feature detection；Admin pricing policy → Host导入 →各Provider billing | 只按协议有效位置判定图片/工具；各Provider音频/长上下文策略；不适用的来源不清空价格。系统更新直接消费共享Retry-After；本地无peer HTTP客户端。 |
| Grok临时换号 `f2c1de1568` | credential/selector → SelectedGrokSession.affinity_account_switched → provider/mod → native transport | Preferred临时借用不改主绑定；仅实际换号清除上个账号trace，业务头保留。插件拦截器不接入。 |
| 数据库和导出 `8fc756ffec` | account_groups/client_keys；provider_accounts/admin_queries；observability/search与analytics；Admin export → batch scopes →分平台凭据读取 →审计 | 保留本地套餐筛选、累计费用与保护；原生索引过滤和批处理接入。无plugin state/usage_data入口；批量scope仍复核Provider与认证方式。 |
| 凭据提交与目录复用 | openai/native_credentials/accounts；PG authorization/repository/model_catalogs | created_ids区分新增和重导；回执重放change=None，不重复查询；仅相同身份/目录/注册/套餐允许延续catalog etag，晚到额度按当前文档CAS合并。 |

## 复查发现与归因

- ProviderHttp模型权限前置检查及 `UnsupportedProviderEndpoint` 错误分类存在本地接入缺口；以官方正反例验证，拒绝范围用例已先证明修复前失败。不是仅修改错误文本。
- 导入后额度查询的归属/能力过滤需从混合互联实现拆出，沿本地三个原生账号入口接入。官方逐账号读取，本地复用批量 `credential_export_scopes` 仅读平台/认证方式，再校验 `quota_refresh` 并去重；无目标时不查库，停调度不阻断新增账号首查。已用跨平台账号负例证明修复前失败；不因此新增上游 API Key 账号。
- 本地迁移序号使用 `0114`，不覆盖官方同号或本地旧迁移。API文件树、内部依赖表、设置完整响应和数据库表清单必须同步更新。
- 历史图标/分析迁移保留测试固定到原终点 `0113`；新增 `0114` 另以旧数据完整性、默认值、AGY deadline回填和重复执行验证。
- WS 业务头采用官方插入顺序，但本地保留 `conversation_id` / `session_id` 别名，导致 HeaderMap 最终线级顺序与官方无别名夹具不同；本地完整 opening、压缩和帧结构继续独立锁定，不宣称字节完全相同。Live 只在 turn metadata 保留隔离安装身份，不再要求独立安装头。

### 二次隔离复查

复核固定官方范围、上述调用入口以及账号身份/路由边界，未发现新的确定生产缺陷或应接入但遗漏的公共行为。本轮仅增加签名缓存的隔离回归及本记录，没有修改生产行为。

- Codex 换号清除旧 turn state、trace 和相关元数据；认证、账号、Cookie 与安装头由当前请求上下文生成。`scope_request_to_account`、`response_headers` 和 `qx_application` 仍在实际 HTTP/WS 路径执行。
- WS 复用匹配账号、Client Key、会话、安装身份、画像和出口；精确 owner 恢复继续受同账号/Key/会话约束。普通请求并发与每账号 opening 限额独立，建好、失败、取消释放建连名额。
- 模型/平台路由仍受 Client Key、账号、分组和模型能力约束；新增每日排班只改变调度资格，不放宽权限或续接归属。
- Gemini 签名缓存包含 Client Key 派生会话、账号 ID、凭据版本、项目及完整历史。新增真实 Provider 入口测试固定相同会话名，验证换 Key、项目或凭据版本不恢复旧签名；返回原 Key/项目仍能恢复，排除因缓存完全失效而误通过。
- 直连 HTTP 可共享底层连接池，但没有共享自动 Cookie 状态；已有真实 TCP 用例在同一连接依次发送不同账号请求，核对认证、Cookie、turn state 和安装头不串用。显式代理 HTTP 及 WS 另有账号复用约束；这些合同不等于独占公网 IP。
- 未设置安装种子时沿用账号持久设备 ID；设置后按种子、Client Key 和账号派生稳定安装 ID。不能声称同账号下每个 Key 的安装 ID 在所有配置中都不同。

这些证据用于验证权限、状态归属和身份一致性；没有执行真实上游风控实验，不能据此承诺不会触发风控或封号。结论针对当前候选源码，未代表生产已切换到此候选。

## 迁移与发布要求

`0114_account_schedules_and_provider_settings.sql` 新建 `account_schedules`，新增 `account_schedule_policy`、`provider_settings_json` 和 `quota_exhaustion_deadline`。
排班默认为启用、旧会话保留、提前下班关闭；空班表保持既有账号行为。平台设置空对象使用Provider默认。
仅旧 AGY 耗尽记录按已有观测/恢复信息回填截止；Codex无新截止时保留旧耗尽逻辑。所有旧迁移和已冻结摘要保持原样。

本轮发行版本为 `3.64.0`，从 `3.63.0` 升级使用 `deploy/upgrades/v3.64.0.json` 固定计划。
部署按 `deploy/verified-deployment.md` 选择对应主线的已验证镜像；不能走无迁移快路径，也不能跨已变schema自动回滚镜像。
失败恢复按实际迁移状态人工处理；用户选择跳过备份时仍保留身份、镜像、schema和出口核验。

## 验证状态

验证在用户批准的隔离验证机执行，使用合成请求、真实 PostgreSQL/Redis 和真实浏览器；不调用生产账号执行额度消耗测试。

| 范围 | 已取得结果与证据 |
| --- | --- |
| 后端全工作区及失败项复跑 | `test-workspace-03`、`final-regressions-02`、`store-final-01`、`provider-final-02` 联合覆盖：Gateway 61、Admin 491、API 700、Core 635、egress 23、Host 141、Protocol 211、Store 765、AGY 169、OpenAI 1550、xAI 362 项通过。egress 另有 1 项原有 ignored。不是同一轮全绿记录：前轮失败已定位，并在修正后全部定向通过；未受影响的通过证据复用。 |
| 本地接入缺口 | `core-denied-before`、`quota-capability-before-02` 先证明拒绝权限和跨平台查询负例失败；修复后 Core/Admin 回归通过。真实原生入口包含 HTTP/WS 多版本及 Guardian 角色、Live 冻结画像并更新凭据/出口、Grok Preferred 临时借用后恢复主绑定。 |
| 真实持久化 | PostgreSQL/Redis 全套及 Store 12 项复跑通过，覆盖排班注册、个人/分组并集、跨夜、草稿、CAS、分页、失效目标、清空、旧数据升级、AGY deadline 回填和迁移幂等。原有质量检测、过载处置、编辑/重登保护及动态模板回归通过。 |
| 前端 | build、typecheck、ESLint 通过。全套 802 项中 797 项首轮通过，5 项因新增 schedules 模块使测试 loader 缺依赖映射而失败；补齐 loader 后相关 235 项全部通过，其余通过证据复用。 |
| 浏览器 | `browser-schedule-08` 覆盖桌面/手机、明暗主题、跨夜保存、409 保留草稿并重试、删除/未保存关闭、添加账号、班次冲突取消、双向横向滚动、手机无页面溢出和 AGY 查询模式切换；最终暗色截图已人工查看。 |
| 静态检查 | `final-clippy-03`：全工作区、所有 target/feature、locked、`-D warnings` 通过；格式化在同一验证机执行。 |
| 二次隔离回归 | `isolation-review-01` 的 Core 67、AGY 4、OpenAI 66、xAI 1 项通过；`isolation-replay-02` 的 5 项通过，包含新增的跨 Key/项目/凭据版本负例及原归属正例；`isolation-ws-02` 的 16 项通过，验证 Key 归属、opening 容量、成功/失败/取消释放及 busy/idle 复用。复用前轮未受影响的全套证据。 |

后续提交前核对完整候选源码与验证机字节一致，并扫描精确候选 index；完整发布历史在实际提交/发布阶段另验。
未调用真实官方付费上游或重新执行真实 OAuth 登录；模拟传输及真实数据库通过不等于真实官方上游验收。
Gemini Chat 签名缓存仍为官方同进程有界缓存，本地 WS 别名及原生存储适配保留；未部署、未执行生产 schema 迁移。

## 全部官方变化文件处置

以下逐项列出固定两端变化文件及本地落点。`必要接入` 包括目录结构差异、原生部分拆分、已有等效实现及保留发行合同；具体运行差异以上表为准。

| 官方文件 | 处置 | 本地落点 | 说明 |
| --- | --- | --- | --- |
| `.agents/skills/cpr-dev-guide/SKILL.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `.agents/skills/cpr-dev-guide/references/documentation.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `.agents/skills/cpr-dev-guide/references/plugin-boundaries.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `.agents/skills/cpr-github-pr/SKILL.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `.agents/skills/cpr-release/references/experimental.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `CONTRIBUTING.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `README.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `backend/apps/gateway/src/bootstrap/command.rs` | 必要接入 | `backend/crates/gateway-admin/src/lib.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/apps/gateway/tests/architecture.rs` | 必要接入 | `backend/apps/gateway/tests/architecture.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/apps/plugin-cli/README.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/apps/plugin-cli/src/main.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-admin/src/bootstrap.rs` | 必要接入 | `backend/crates/gateway-admin/src/lib.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/lib.rs` | 必要接入 | `backend/crates/gateway-admin/src/lib.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/model/account_schedules.rs` | 原样移植 | `backend/crates/gateway-admin/src/model/account_schedules.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/model/audit.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/account_schedules/mod.rs` | 排班事务直接使用本地审计结构，不新增重复枚举。 |
| `backend/crates/gateway-admin/src/model/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/model/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/model/provider_credentials.rs` | 必要接入 | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/model/settings.rs` | 必要接入 | `backend/crates/gateway-admin/src/model/settings.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/ports/account_schedules.rs` | 原样移植 | `backend/crates/gateway-admin/src/ports/account_schedules.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/ports/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/ports/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/ports/pricing.rs` | 原样移植 | `backend/crates/gateway-admin/src/ports/pricing.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/ports/provider.rs` | 必要接入 | `backend/crates/gateway-admin/src/ports/provider.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/ports/store.rs` | 必要接入 | `backend/crates/gateway-admin/src/ports/store.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/account_schedules.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/account_schedules.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/accounts.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/credential_mutation.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/openai.rs` | 原生 import/authorize、变更创建标记、能力/归属过滤；互联 API Key 分支排除。 |
| `backend/crates/gateway-admin/src/use_case/credentials/flow.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/native_credentials.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/peer_link/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/peer_link/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/peer_link/projection.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/peer_link/projection.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/src/use_case/peer_link/upstream/projection.rs` | 用户排除 | `—` | 使用上游 API Key 的互联账号查询；本地保留只读共享信息服务，不引入该调用者。 |
| `backend/crates/gateway-admin/src/use_case/peer_link/upstream/refresh.rs` | 用户排除 | `—` | 使用上游 API Key 的互联刷新；原生额度查询能力过滤单独接入。 |
| `backend/crates/gateway-admin/src/use_case/plugin_accounts.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-admin/src/use_case/settings.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/settings.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-admin/tests/main.rs` | 必要接入 | `backend/crates/gateway-admin/tests/main.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/model/account_schedules.rs` | 原样移植 | `backend/crates/gateway-admin/tests/model/account_schedules.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/model/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/model/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/model/provider_credentials.rs` | 必要接入 | `backend/crates/gateway-admin/tests/model/provider_credentials.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/model/quota_forecast/projection.rs` | 必要接入 | `backend/crates/gateway-admin/tests/model/quota_forecast.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/accounts.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/credentials/openai.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/openai.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/credentials/peer.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/openai.rs` | 仅拆原生导入归属/查询能力用例；peer API Key 用例排除。 |
| `backend/crates/gateway-admin/tests/use_case/credentials/xai.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/xai.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/freeze_recovery.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/accounts.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/proxies.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/proxies.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/service_contract.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-admin/tests/use_case/settings.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/settings.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/accounts/schedules.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/schedules.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/admin/settings.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/settings.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/src/data_plane/genai/models.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/genai/models.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/tests/admin/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/accounts/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/tests/admin/mod.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/tests/admin/settings.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/settings.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/tests/data_plane/genai/models.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/genai/models.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-api/tests/data_plane/peer_link/mod.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/peer_link/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/src/account/duty.rs` | 原样移植 | `backend/crates/gateway-core/src/account/duty.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/account/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/account/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/account/model.rs` | 必要接入 | `backend/crates/gateway-core/src/account/model.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/account/quota_settings.rs` | 原样移植 | `backend/crates/gateway-core/src/account/quota_settings.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/account/scope.rs` | 必要接入 | `backend/crates/gateway-core/src/account/scope.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/account/selection.rs` | 必要接入 | `backend/crates/gateway-core/src/account/selection.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/provider_ports/runtime_policy.rs` | 必要接入 | `backend/crates/gateway-core/src/provider_ports/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/provider_ports/session_affinity.rs` | 必要接入 | `backend/crates/gateway-core/src/provider_ports/session_affinity.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/routing/extensions.rs` | 用户排除 | `—` | 插件贡献别名注册表；本地原生 model_mappings 共用已有解析，无该扩展注册入口。 |
| `backend/crates/gateway-core/src/routing/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/routing/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/src/routing/snapshot.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/src/time.rs` | 必要接入 | `backend/crates/gateway-core/src/time.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-core/tests/account/duty.rs` | 必要接入 | `backend/crates/gateway-core/tests/account/duty.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/tests/account/mod.rs` | 必要接入 | `backend/crates/gateway-core/tests/account/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/tests/engine/execution/mod.rs` | 必要接入 | `backend/crates/gateway-core/tests/engine/execution.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/tests/engine/middleware/mod.rs` | 用户排除 | `—` | 插件中间件测试；原生公共协议/错误出口在 Core、Protocol、Provider 回归。 |
| `backend/crates/gateway-core/tests/engine/policy.rs` | 用户排除 | `—` | 插件策略生命周期测试；原生排班规则在 account/duty 与各原生 selector 接入。 |
| `backend/crates/gateway-core/tests/provider_ports/lease.rs` | 必要接入 | `backend/crates/gateway-core/tests/provider_ports/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs` | 必要接入 | `backend/crates/gateway-core/tests/provider_ports/session_affinity.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-core/tests/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/tests/routing/snapshot.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-host/src/peer.rs` | 用户排除 | `—` | 本地无 peer HTTP 客户端；公共 Retry-After 解析接入实际 system_update/metadata 调用。 |
| `backend/crates/gateway-host/src/plugin_distribution/http.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-host/src/pricing.rs` | 原样移植 | `backend/crates/gateway-host/src/pricing.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-host/src/system_update/metadata.rs` | 必要接入 | `backend/crates/gateway-host/src/system_update/metadata.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-host/tests/main.rs` | 必要接入 | `backend/crates/gateway-host/tests/main.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-host/tests/peer.rs` | 用户排除 | `—` | 本地无 peer HTTP 客户端；系统更新共享解析由 Host discovery 回归。 |
| `backend/crates/gateway-host/tests/plugin_distribution/lifecycle.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-host/tests/pricing.rs` | 原样移植 | `backend/crates/gateway-host/tests/pricing.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-host/tests/system_update/discovery.rs` | 必要接入 | `backend/crates/gateway-host/tests/system_update/discovery.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-plugin/runtime/src/adapter/middleware/request.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/src/callback/accounts.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/generation/data.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/generation/maintenance.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/generation/policy/mod.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/generation/policy/service/contract.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/support/environment.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/runtime/tests/support/worker/mod.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/README.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/docs/capabilities.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/docs/manifest.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/docs/upstream-adapters.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/docs/usage-data.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/src/call/services/settings.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/src/manifest.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-plugin/sdk/tests/manifest.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-protocol/src/request.rs` | 必要接入 | `backend/crates/gateway-protocol/src/request.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-protocol/tests/request.rs` | 原样移植 | `backend/crates/gateway-protocol/tests/request.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/src/admin_adapter.rs` | 必要接入 | `backend/crates/gateway-store/src/admin_adapter.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/bundle.rs` | 必要接入 | `backend/crates/gateway-store/src/bundle.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/account_groups.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/account_groups/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/account_schedules/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/account_schedules/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/account_schedules/query.rs` | 原样移植 | `backend/crates/gateway-store/src/postgres/account_schedules/query.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/admin_security_audit.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/admin_security_audit.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/client_keys.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/client_keys.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/execution/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/execution.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/accounts.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/accounts.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/buckets.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/buckets.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/usage_query.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/query.rs` | 本地 query/contributions 已按 dimensions[n] 精确过滤；nullif 仅用于展示。 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/worker.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/analytics/worker.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/plugins/state.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/authorization.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/authorization.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/core_adapter.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/core_adapter.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/mapping.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/mapping.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/model_catalogs.rs` | 原样移植 | `backend/crates/gateway-store/src/postgres/provider_accounts/model_catalogs.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/repository.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/repository.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/rows.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/rows.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/runtime.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/provider_accounts/runtime.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/runtime_settings.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/runtime_settings.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/snapshot.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/snapshot.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/postgres/usage_data/mod.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-store/src/postgres/usage_facts.rs` | 必要接入 | `backend/crates/gateway-store/src/postgres/observability/queries/search.rs` | 索引友好的过滤实际位于 queries/search；同名 usage_facts 仅保留本地完成事实谓词。 |
| `backend/crates/gateway-store/src/redis/credential_leases/mod.rs` | 必要接入 | `backend/crates/gateway-store/src/redis/credential_leases.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/src/value.rs` | 必要接入 | `backend/crates/gateway-store/src/value.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/gateway-store/tests/postgres/execution/mod.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/execution.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/plugins/state.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/admin_adapter.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/native_updates.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/authorization.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/authorization.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/quota/document.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/core_adapter.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/timestamps.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/timestamps.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/runtime_settings.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/gateway-store/tests/postgres/usage_data/mod.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/providers/antigravity/src/admin/provider.rs` | 必要接入 | `backend/crates/providers/antigravity/src/admin/provider.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/billing/calculate.rs` | 必要接入 | `backend/crates/providers/antigravity/src/billing/calculate.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/billing/catalog.rs` | 原样移植 | `backend/crates/providers/antigravity/src/billing/catalog.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/billing/mod.rs` | 原样移植 | `backend/crates/providers/antigravity/src/billing/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/api_key.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/providers/antigravity/src/credential/catalog.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/catalog.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/quota/document.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/quota/document.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/quota/groups.rs` | 原样移植 | `backend/crates/providers/antigravity/src/credential/quota/groups.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/quota/mod.rs` | 原样移植 | `backend/crates/providers/antigravity/src/credential/quota/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/quota/service.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/refresh.rs` | 原样移植 | `backend/crates/providers/antigravity/src/credential/refresh.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/credential/service.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/service.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/profile/release.rs` | 原样移植 | `backend/crates/providers/antigravity/src/profile/release.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/profile/verification.rs` | 必要接入 | `backend/crates/providers/antigravity/src/profile/verification.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/candidates.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/candidates.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/chat.rs` | 原样移植 | `backend/crates/providers/antigravity/src/provider/chat.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/chat_replay.rs` | 原样移植 | `backend/crates/providers/antigravity/src/provider/chat_replay.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/execution.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/execution.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/feedback.rs` | 原样移植 | `backend/crates/providers/antigravity/src/provider/feedback.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/selection.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/selection.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/provider/workers.rs` | 原样移植 | `backend/crates/providers/antigravity/src/provider/workers.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/src/transport/failure.rs` | 原样移植 | `backend/crates/providers/antigravity/src/transport/failure.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/antigravity/tests/credential/catalog.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/catalog.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/credential/documents.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/documents.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/quota/service.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/credential/refresh.rs` | 原样移植 | `backend/crates/providers/antigravity/tests/credential/refresh.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/profile/verification.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/profile/verification.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/provider/api_key.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/providers/antigravity/tests/provider/chat_replay.rs` | 原样移植 | `backend/crates/providers/antigravity/tests/provider/chat_replay.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/provider/execution.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/execution.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/provider/feedback.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/feedback.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/provider/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/support/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/support/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/antigravity/tests/support/ports.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/support/ports.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/src/admin/credentials.rs` | 必要接入 | `backend/crates/providers/openai/src/admin/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/admin/provider.rs` | 必要接入 | `backend/crates/providers/openai/src/admin/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/admin/quota.rs` | 必要接入 | `backend/crates/providers/openai/src/admin/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/billing/calculate.rs` | 必要接入 | `backend/crates/providers/openai/src/billing/calculate.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/billing/mod.rs` | 必要接入 | `backend/crates/providers/openai/src/billing/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/credential/quota/passive.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/credential/selector.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/selector/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/provider/mod.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/mod.rs` | 全 OAuth 原生实现已有 oauth_guardian_role；不移植服务于 API Key/插件的 effective_guardian 包装。 |
| `backend/crates/providers/openai/src/transport/client/json.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/client_json.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/transport/client/live.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/client_live.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/transport/client/stream.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/client_sse.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/transport/headers.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/headers.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/transport/protocol/responses.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/protocol/responses.rs` | 沿用 OAuth 角色判定；request/scoping 和 HTTP/WS 实际调用已适配。 |
| `backend/crates/providers/openai/src/transport/request.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/request/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/src/transport/websocket/audit.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/websocket/audit.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/openai/tests/admin/peer_info.rs` | 必要接入 | `backend/crates/providers/openai/tests/admin/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/admin/provider.rs` | 必要接入 | `backend/crates/providers/openai/tests/admin/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/compat/headers.rs` | 必要接入 | `backend/crates/providers/openai/tests/transport/headers.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/contract/capacity.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/contract/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/contract/mod.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/contract/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/reset_recovery.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/reset_recovery.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/scheduling.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/scheduling.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/slots.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/slots.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/snapshot.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/snapshot.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/credential/quota/warmup.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/warmup.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/capacity.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/correlation.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/correlation.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/outbound.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/mod.rs`、`backend/crates/providers/openai/tests/provider/contract/identity_isolation.rs` | 拆 HTTP/WS 安装头与 metadata 一致性，覆盖两个 Core 版本与普通/classifier/housekeeper/reviewer 角色，保留账号/下游 Key 隔离；不引入插件拦截器/API Key 夹具。 |
| `backend/crates/providers/openai/tests/provider/contract/passthrough.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/raw_identity.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/quota_usage.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/quota_usage.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/upstream_affinity.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | 用户排除 | `—` | 插件上游适配器；本地原生 HTTP/WS 单独验证。 |
| `backend/crates/providers/openai/tests/provider/live.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/live.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/support.rs` | 必要接入 | `backend/crates/providers/openai/tests/support.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/transport/headers.rs` | 必要接入 | `backend/crates/providers/openai/tests/transport/headers.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/openai/tests/transport/websocket/fingerprint.rs` | 必要接入 | `backend/crates/providers/openai/tests/transport/websocket/fingerprint.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/src/admin/api_key.rs` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `backend/crates/providers/xai/src/admin/credentials.rs` | 必要接入 | `backend/crates/providers/xai/src/admin.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/admin/provider.rs` | 必要接入 | `backend/crates/providers/xai/src/admin.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/admin/quota.rs` | 必要接入 | `backend/crates/providers/xai/src/admin.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/billing/calculate.rs` | 必要接入 | `backend/crates/providers/xai/src/billing/calculate.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/billing/mod.rs` | 必要接入 | `backend/crates/providers/xai/src/billing/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/credential/quota.rs` | 必要接入 | `backend/crates/providers/xai/src/credential/catalog.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/credential/repository.rs` | 必要接入 | `backend/crates/providers/xai/src/credential/repository.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/credential/selector.rs` | 必要接入 | `backend/crates/providers/xai/src/credential/selector.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/provider/failure.rs` | 必要接入 | `backend/crates/providers/xai/src/provider/failure.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/provider/mod.rs` | 必要接入 | `backend/crates/providers/xai/src/provider/mod.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/src/transport/session.rs` | 必要接入 | `backend/crates/providers/xai/src/transport/session.rs` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `backend/crates/providers/xai/tests/admin/mod.rs` | 必要接入 | `backend/crates/providers/xai/tests/admin.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/admin/provider.rs` | 必要接入 | `backend/crates/providers/xai/tests/admin.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/credential/quota.rs` | 必要接入 | `backend/crates/providers/xai/tests/credential/catalog.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/credential/refresh.rs` | 必要接入 | `backend/crates/providers/xai/tests/credential/refresh.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/credential/selector.rs` | 必要接入 | `backend/crates/providers/xai/tests/credential/selector.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 必要接入 | `backend/crates/providers/xai/tests/provider/contract/mod.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/crates/providers/xai/tests/provider/contract/scheduling.rs` | 必要接入 | `backend/crates/providers/xai/tests/credential/selector.rs` | 拆真实原生选择器临时换号追踪头回归；插件过滤/适配器部分排除。 |
| `backend/crates/providers/xai/tests/support.rs` | 必要接入 | `backend/crates/providers/xai/tests/support.rs` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/migrations/.frozen-sha256` | 必要接入 | `backend/migrations/.frozen-sha256` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/migrations/0054_account_schedules_and_quota_refresh.sql` | 必要接入 | `backend/migrations/0114_account_schedules_and_provider_settings.sql` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/migrations/0055_provider_settings.sql` | 必要接入 | `backend/migrations/0114_account_schedules_and_provider_settings.sql` | 对应本轮合同与本地夹具；实际验证结果见验证节。 |
| `backend/migrations/README.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `deploy/README.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `docs/api.md` | 必要接入 | `docs/api.md` | 接入排班 query/update、平台查询设置和当前安装身份合同；保留原生管理、质量运维与历史兼容字段。 |
| `docs/architecture.md` | 必要接入 | `docs/architecture.md` | 替换旧安装头合同，保留 NewCPR 现有架构；本轮其余接入及迁移见本差异账。 |
| `docs/development.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `docs/plugins.md` | 用户排除 | `—` | 插件或上游 API Key 专属入口/状态/测试；同提交公共优化另列。 |
| `frontend/src/api/modules/accounts/index.ts` | 必要接入 | `frontend/src/api/modules/accounts.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/api/modules/accounts/schedules.ts` | 原样移植 | `frontend/src/api/modules/accounts/schedules.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/api/modules/accounts/types.ts` | 必要接入 | `frontend/src/api/modules/accounts.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/api/modules/settings/index.ts` | 必要接入 | `frontend/src/api/modules/settings.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/components/HelpPopover.vue` | 必要接入 | `frontend/src/components/HelpPopover.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/en/accounts.json` | 必要接入 | `frontend/src/i18n/locales/en/accounts.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/en/settings.json` | 必要接入 | `frontend/src/i18n/locales/en/settings.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hans/accounts.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/zh-Hans/settings.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hans/settings.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hant/accounts.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/i18n/locales/zh-Hant/settings.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hant/settings.json` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/AccountIdentityCell.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountIdentityCell.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/AccountChecklist.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/AccountChecklist.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/PolicyDialog.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/PolicyDialog.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/ShiftConflictDialog.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/ShiftConflictDialog.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/ShiftEditor.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/ShiftEditor.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/ShiftTimeField.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/ShiftTimeField.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/Timeline.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/Timeline.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/index.vue` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/index.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/intervals.ts` | 原样移植 | `frontend/src/views/accounts/components/account-schedule/intervals.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/model.ts` | 原样移植 | `frontend/src/views/accounts/components/account-schedule/model.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/useAccountPages.ts` | 原样移植 | `frontend/src/views/accounts/components/account-schedule/useAccountPages.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/useScheduleCoverage.ts` | 原样移植 | `frontend/src/views/accounts/components/account-schedule/useScheduleCoverage.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/components/account-schedule/useScheduleDraft.ts` | 必要接入 | `frontend/src/views/accounts/components/account-schedule/useScheduleDraft.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/composables/useAccountsQuery.ts` | 必要接入 | `frontend/src/views/accounts/composables/useAccountsQuery.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/accounts/index.vue` | 必要接入 | `frontend/src/views/accounts/index.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/settings/components/AntigravityQueryCard.vue` | 必要接入 | `frontend/src/views/settings/components/AntigravityQueryCard.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/settings/composables/useSettingsForm.ts` | 必要接入 | `frontend/src/views/settings/composables/useSettingsForm.ts` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `frontend/src/views/settings/index.vue` | 必要接入 | `frontend/src/views/settings/index.vue` | 沿本地原生调用链接入，保留该层既有身份、并发、出口及质量运维合同。 |
| `release/notes.md` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
| `release/version.yaml` | 必要接入 | `docs/upstream-integration-checklist.md` | 保留 NewCPR 开发、发布和部署合同；本轮行为与迁移说明记入本差异账，不覆盖官方品牌/版本/插件文档。 |
