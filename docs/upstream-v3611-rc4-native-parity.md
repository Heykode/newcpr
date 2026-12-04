# 官方 v3.61.1-rc.4 原生接入差异账

## 固定范围

- 上次官方：`99c5864914f7ead1303cc0f0726081f0ef05bc0c`。
- 本次官方：`21cf139c968cd8a1600b51bde90692bf4ea0af03`，包含 rc.4 标记之后的慢目录修复。
- NewCPR 基线：`05f5fb4be68ca337cd91f264a98140ea8d0b007f`，版本 3.61.2；本次实施分支 `codex/upstream-v3611-rc4`。
- 官方历史分叉，按两个固定文件树核对 118 个净变化文件；没有 migration 或子模块变化。
- 本轮只实施、验证和复查；不包含提交、推送、标签或部署。生产未变更。

## 行为、入口、差异及证据

| 项 | 官方变化 | 本地真实调用路径与适配 | 回归证据 |
| --- | --- | --- | --- |
| A | turn_rate_limit_exceeded 按模型冷却 | Provider failure → selector record_model_cooldown → Core scoped port → Redis；HTTP/SSE/WS 都写账号+凭据版本+上游模型，Retry-After 优先，缺省 60 秒。成功反馈不提前清除，不透明重放；普通整账号冷却继续读本地配置。即时/等待选择器只为模型限流补重试提示，既有错误保护不伪装成模型等待。 | turn_rate_limit_is_model_scoped_across_http_sse_and_websocket 六组合；selector/model_cooldown 真实等候开关、固定账号无排队/不换号；API Retry-After 向上取整。 |
| B | 模型限流管理展示 | Redis 原子写模型事实和索引 → Admin runtime → PG list/detail/统计/筛选 → API quota.modelRateLimits → 状态弹层/共享时钟/到期回读。凭据版本/过期/禁用优先级保留；不把展示状态写成整号调度冷却。 | 真实 PG model_cooldown；真实 Redis 索引、期限、清理、revision；API list/detail/quota refresh；浏览器倒计时到期读取与 200 Badge 共享计时器。 |
| C | 独立目录退避与慢响应 | catalog refresh 按账号/revision/plan 退避 60 秒至 1 小时，成功分批发布，存储故障仍交 Host；Discovery 15 秒总预算，Recovery 凭据 15 秒、网络 30 秒无进展。transport/client_sse 保留冻结画像/出口。前端单个/批量编辑和连接测试传真实 provider，OpenAI 手动刷新取消通用总超时并连接 AbortSignal。 | catalog/recovery、catalog/mod、provider/workers、模型资格旧目录回归；真实浏览器慢刷新超过 30 秒及卸载取消；已有单账号目录导出/连接测试页面回归。 |
| D | Chat 工具兼容、搜索别名、根/子线程 | 公共 parser → Responses converter → provider/chat → compat/chat；名字合法化与反向恢复、长历史 call ID 成对缩短、独立工具结果/name/namespace/custom grammar。搜索别名在实际 HTTP/WS 出站归一。Chat 原始会话在转换前选号，本地既有实现继续使用。 | 共享 protocol 正反例；provider/chat_tools 的 JSON/SSE 与出站配对；search_aliases 的 24 种组合；Chat API 原始入站；根迁移/子跟随/严格等候；现有投影隔离回归。 |
| E | WS 全历史增量 | 原样采用 continuation 相关属性/历史比较；忽略指定 metadata、允许空增量/完整空输出。调用仍在原生 privacy 处理之后，Key/账号/物理连接隔离保留。 | 真实 WS continuation 捕获出站差量、工具结果、unknown property、空输出；全部池复用、空闲回收、按账号 opening 既有回归。 |
| F | AGY 校验制品临时目录 | Host runtime_data_dir getter → App bootstrap → AGY initialize → ReleaseService → profile archive/verification；运行目录 antigravity 下匿名临时文件，完成/失败/取消释放，不新增安装包持久缓存。 | AGY 全套 152 项，包括下载取消/失败、archive/profile 恢复、真实回环 transport；App bootstrap 架构检查。 |
| G | 下游 Key 大限额 | Redis client_admission 移除 Lua 精确整数上限对合法配置的误拒，保留真实计数、TTL、原子准入和恢复。 | 真实 Redis client_admission 大限额及既有隔离/续租/恢复。 |
| H | 更新弹窗 | pendingVersion、检查/安装/重启按钮、取消预检查、409 清理及焦点。官方插件 precheck API 不导入；本地 prepareRestart 使用原生 version/status 固定目标版本与实例，提交前再次校验。 | store 预检查目标变化不提交；Chromium/WebKit 普通确认/取消/取消预检查、待生效直接激活、409 与焦点。 |
| I | 高度/PWA/导入界面 | layout/styles h-page 与窗口留白，账号/分组/下游 Key/代理/主题使用统一高度。代理保留本地多 tab 的 flex 布局；设置价目没有官方固定公式，不强加满屏高度。保留暗色边框、平台图标、热力图及隐藏 Gemini 用量标题。 | 浏览器明暗 1440/390 的组件交互；完整账号页面明暗 1440/390/320 的目录导出、连接测试、无横向溢出。PWA 系统标题栏环境单列验证边界。 |
| J | DOMPurify 3.5.1 | 官方为间接依赖，本地直接依赖同时更新 manifest/lock；nullable 清洗结果用空 DocumentFragment，不回退未清洗 HTML。 | 前端类型/构建与真实浏览器恶意 HTML 清洗、代码正文可见。 |

### 保留差异和排除

- 原生 OAuth Chat 固定转换 Responses；官方 NativeProtocol 是混合 API Key/协议选择的缓存维度。本地没有该凭据产品，投影已有 route/path/requires_oauth 等资格维度；现有 Key、scope、model、并发策略、route、path、透支资格隔离测试继续执行。不声称支持官方所有协议目标。
- 插件管理/加载/执行、上游 API Key 账号及其专属协议排除；admission_recovery 的插件内部子请求过滤没有本地生产者，不能引入孤立分支。下游 Key 公共改进单独接入 G。
- Excel/BPS 和托管 State 退役入口不恢复。账号身份、出口、请求并发、每账号 WS opening 释放与空闲回收未改；Google资料、RT导入/重登、模板、采购成本沿原实现。
- 官方社区宣传、版本/发行索引不复制。开发指导中真实行为、最小正常路径限制及出站证据已合入共同检查清单。
- system-update 的 runningSummaryGeneration 迟到版本响应竞态在固定官方源码仍存在，按用户既有指令等待官方修复；本次按钮与预检查改进不宣称修复它。
- Hyper/H1 旧风险及依赖未改变。回环与浏览器使用合成数据，不代表真实上游或生产长期负载验收；200 Badge 的共享计时器验证也不等于完整生产性能证明。

### 再次复查修正

- 页面高度：官方布局没有本地 `h-13` 顶部导航栏。首次接入统一 `h-page` 时漏扣这 52 像素；真实账号页在高 1000 像素窗口中，面板底部加留白到达 1052。修正后为 1000，保留应用标题栏与正文留白规则。OVH 同一几何断言修复前失败、修复后通过；Chromium/WebKit 明暗模式覆盖桌面 1440×1000、1440×600 和手机 390/320 宽度，并复验目录导出与连接测试。此前只检查横向溢出，未覆盖此纵向问题。
- 透支与限流展示：本地旧 SQL 将已通过透支探测的耗尽账号提前返回正常/额度暂停，而行及详情仍按耗尽投影；本次新增的模型冷却又被这个提前返回遮住。OVH PostgreSQL 分别复现“正常筛选返回的行显示耗尽”和“模型限流筛选漏账号”。目录投影现应用已有透支资格，SQL 继续检查后续账号/模型冷却及暂停。仅修正管理端状态，持久额度、费用与 Core 请求资格不改。新增 12 种开关/暂停/冷却组合同时检查筛选、统计、列表、详情及原始额度未变。
- 重新沿实际入口核对模型冷却索引、凭据版本、成功反馈、删除清理、目录退避、Chat 工具映射、搜索声明及 WS 历史比较。混合排除文件逐段核销：插件恢复过滤没有本地生产者；API Key 协议维度不进入原生 OAuth；共享限额、Chat 与布局变化继续独立接入。118 项固定官方文件账无缺项。
- 修正后 Store 最终回归 156 项全部通过（PostgreSQL 账号 125 项、透支 1 项、Redis 30 项），包括上述 12 种状态组合；最终 fmt check、Store all-targets/all-features Clippy、前端类型/ESLint/生产构建及 Chromium/WebKit 页面回归通过。
- 本轮 OpenAI 针对性回归 99 项通过。上轮两条 HTTP/WS 偶发失败各独立重复 20 次均通过；没有得到原失败的完整底层因果证据，仍保留未定位边界，不能称作已修复或证明线上不会触发。

## 验证记录

验证在 OVH 隔离环境执行，未在本地或生产编译、测试、构建。

- `cargo check --locked --workspace --all-targets`、最终 fmt check、workspace/all-targets/all-features Clippy（warnings deny）通过。
- Admin 489、API 696、Core 627、Protocol 208；App 61、Grok 359、Antigravity 152 项通过。最后修改的 Chat 入站/错误头另复跑 API 33 项通过。
- Store 真实 PostgreSQL provider_accounts 124 项通过；真实认证 Redis cooldown/client_admission 30 项通过。首轮 Redis 27 项 NOAUTH 来自测试连接缺认证，修测试驱动后全过，没有为此更改业务代码。
- OpenAI 单元 118 项通过；整套集成首轮 1,401 通过、4 失败。两项旧目录测试未按新独立退避/刷新返回值更新，修正夹具后通过；两个未改动的 HTTP/WS 传输时序测试独立复跑通过，未复现根因，不能把一次复跑写成已修复旧传输风险。新增搜索别名、排队开关及 Chat 根/子线程回归最终通过。
- 前端完整测试首次 798 项中 797 通过，1 项 quota fixture 旧预期已更新；受影响状态、列表刷新、批量编辑、更新 store 的最终 230 项通过，类型、ESLint、生产构建通过。连接测试目录刷新补测 14 项通过，涵盖平台传递、更换账号/关闭/卸载取消及迟到响应隔离。DOMPurify 用真实浏览器验证清洗与正文可见，不仅断言未运行脚本。
- Chromium/WebKit × 桌面 1440/手机 390 × 明暗对应四组：模型到期状态回读、200 Badge 共享时钟、重启确认/取消/取消预检查、待生效激活、409、慢目录等待超过默认前端时限与卸载取消均通过。完整账号页明暗 1440/390/320 的目录导出及连接测试通过；初次 Vite 依赖冷优化重载与旧 fixture 漏 mock 的 update/detail 查询已定位，重新运行通过。
- 未进行真实上游账号请求、生产切换/负载测试；未验证真实安装 PWA 的操作系统标题栏与安全区环境。共享 CSS 规则已按固定官方接入，桌面浏览器布局通过不代替该系统级验证。


## 逐文件核销

下表覆盖固定两端全部 118 项。必要接入表示本地模块/存储/产品架构适配，不表示服务与官方字节相同。

| # | 官方文件 | 处理 | 本地落点/理由 |
| --- | --- | --- | --- |
| 1 | `.agents/skills/cpr-dev-guide/SKILL.md` | 必要接入 | 开发指导已归纳到 `docs/upstream-integration-checklist.md`，不复制官方工具环境。 |
| 2 | `README.md` | 排除 | 官方社区宣传，不改变本地产品说明。 |
| 3 | `backend/apps/gateway/src/bootstrap/startup.rs` | 必要接入 | `backend/apps/gateway/src/bootstrap.rs`；F |
| 4 | `backend/crates/gateway-admin/src/model/accounts.rs` | 接入增量 | `backend/crates/gateway-admin/src/model/accounts.rs`；A/B |
| 5 | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | 接入增量 | `backend/crates/gateway-admin/src/model/provider_credentials.rs`；A/B |
| 6 | `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-admin/src/use_case/accounts.rs`；A/B |
| 7 | `backend/crates/gateway-admin/tests/use_case/account_groups.rs` | 接入增量 | `backend/crates/gateway-admin/tests/use_case/account_groups.rs`；A/B |
| 8 | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/accounts.rs`；A/B |
| 9 | `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | 接入增量 | `backend/crates/gateway-api/src/admin/accounts/presenter.rs`；A/B |
| 10 | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 接入增量 | `backend/crates/gateway-api/src/admin/accounts/wire.rs`；A/B |
| 11 | `backend/crates/gateway-api/src/client_error.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/error.rs`；A/B |
| 12 | `backend/crates/gateway-api/src/data_plane/responses/websocket/protocol.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/responses/websocket/protocol.rs`；E |
| 13 | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/accounts/mod.rs`；A/B |
| 14 | `backend/crates/gateway-api/tests/admin/errors.rs` | 接入增量 | `backend/crates/gateway-api/tests/admin/errors.rs`；A/B |
| 15 | `backend/crates/gateway-api/tests/admin/mod.rs` | 接入增量 | `backend/crates/gateway-api/tests/admin/mod.rs`；A/B |
| 16 | `backend/crates/gateway-api/tests/data_plane/chat_completions/http.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/responses/chat_official/lifecycle.rs`；D |
| 17 | `backend/crates/gateway-api/tests/data_plane/error.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/error.rs`；A/B |
| 18 | `backend/crates/gateway-api/tests/data_plane/peer_link/mod.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/peer_link/mod.rs`；E |
| 19 | `backend/crates/gateway-core/src/error/mod.rs` | 接入增量 | `backend/crates/gateway-core/src/error/mod.rs`；A/B |
| 20 | `backend/crates/gateway-core/src/provider_ports/cooldown.rs` | 必要接入 | `backend/crates/gateway-core/src/provider_ports/mod.rs`；A/B |
| 21 | `backend/crates/gateway-host/src/lib.rs` | 接入增量 | `backend/crates/gateway-host/src/lib.rs`；F |
| 22 | `backend/crates/gateway-protocol/src/chat_completions/request.rs` | 接入增量 | `backend/crates/gateway-protocol/src/chat_completions/request.rs`；D |
| 23 | `backend/crates/gateway-protocol/src/chat_completions/responses/request.rs` | 接入增量 | `backend/crates/gateway-protocol/src/chat_completions/responses/request.rs`；D |
| 24 | `backend/crates/gateway-protocol/tests/chat_completions/request.rs` | 接入增量 | `backend/crates/gateway-protocol/tests/chat_completions/request.rs`；D |
| 25 | `backend/crates/gateway-protocol/tests/chat_completions/responses/request.rs` | 接入增量 | `backend/crates/gateway-protocol/tests/chat_completions/responses/request.rs`；D |
| 26 | `backend/crates/gateway-store/src/postgres/admission_recovery.rs` | 用户排除 | 插件内部子请求恢复过滤；无 internal_plugin/plugin_child_model 生产者，下游 Key 公共修复见 G。 |
| 27 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | 接入增量 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs`；A/B |
| 28 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 接入增量 | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs`；A/B |
| 29 | `backend/crates/gateway-store/src/postgres/provider_accounts/runtime.rs` | 接入增量 | `backend/crates/gateway-store/src/postgres/provider_accounts/runtime.rs`；A/B |
| 30 | `backend/crates/gateway-store/src/redis/client_admission.rs` | 接入增量 | `backend/crates/gateway-store/src/redis/client_admission.rs`；G |
| 31 | `backend/crates/gateway-store/src/redis/credential_cooldown.rs` | 接入增量 | `backend/crates/gateway-store/src/redis/credential_cooldown.rs`；A/B |
| 32 | `backend/crates/gateway-store/tests/postgres/admission_recovery.rs` | 用户排除 | 对应插件子请求恢复夹具；本地下游 Key 真实 Redis 回归保留。 |
| 33 | `backend/crates/gateway-store/tests/postgres/provider_accounts/admin_adapter.rs` | 必要接入 | `backend/crates/gateway-store/tests/postgres/provider_accounts/model_cooldown.rs`；A/B |
| 34 | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 接入增量 | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs`；A/B |
| 35 | `backend/crates/gateway-store/tests/redis/client_admission.rs` | 接入增量 | `backend/crates/gateway-store/tests/redis/client_admission.rs`；G |
| 36 | `backend/crates/gateway-store/tests/redis/credential_cooldown.rs` | 接入增量 | `backend/crates/gateway-store/tests/redis/credential_cooldown.rs`；A/B |
| 37 | `backend/crates/providers/antigravity/src/lib.rs` | 接入增量 | `backend/crates/providers/antigravity/src/lib.rs`；F |
| 38 | `backend/crates/providers/antigravity/src/profile/archive.rs` | 接入增量 | `backend/crates/providers/antigravity/src/profile/archive.rs`；F |
| 39 | `backend/crates/providers/antigravity/src/profile/artifact.rs` | 接入增量 | `backend/crates/providers/antigravity/src/profile/artifact.rs`；F |
| 40 | `backend/crates/providers/antigravity/src/profile/release.rs` | 接入增量 | `backend/crates/providers/antigravity/src/profile/release.rs`；F |
| 41 | `backend/crates/providers/antigravity/src/profile/verification.rs` | 接入增量 | `backend/crates/providers/antigravity/src/profile/verification.rs`；F |
| 42 | `backend/crates/providers/antigravity/tests/credential/documents.rs` | 接入增量 | `backend/crates/providers/antigravity/tests/credential/documents.rs`；F |
| 43 | `backend/crates/providers/antigravity/tests/profile/archive.rs` | 接入增量 | `backend/crates/providers/antigravity/tests/profile/archive.rs`；F |
| 44 | `backend/crates/providers/antigravity/tests/profile/verification.rs` | 接入增量 | `backend/crates/providers/antigravity/tests/profile/verification.rs`；F |
| 45 | `backend/crates/providers/antigravity/tests/provider/middleware.rs` | 不适用 | 仅为官方 middleware 专属夹具增加目录参数；本地无该入口，现有 AGY initialize/ReleaseService 调用已逐处更新。 |
| 46 | `backend/crates/providers/antigravity/tests/support/mod.rs` | 接入增量 | `backend/crates/providers/antigravity/tests/support/mod.rs`；F |
| 47 | `backend/crates/providers/antigravity/tests/transport/client.rs` | 接入增量 | `backend/crates/providers/antigravity/tests/transport/client.rs`；F |
| 48 | `backend/crates/providers/openai/src/admin/error.rs` | 必要接入 | `backend/crates/providers/openai/src/admin/mod.rs`；C |
| 49 | `backend/crates/providers/openai/src/compat/chat.rs` | 接入增量 | `backend/crates/providers/openai/src/compat/chat.rs`；D |
| 50 | `backend/crates/providers/openai/src/compat/mod.rs` | 接入增量 | `backend/crates/providers/openai/src/compat/mod.rs`；D |
| 51 | `backend/crates/providers/openai/src/compat/request.rs` | 接入增量 | `backend/crates/providers/openai/src/compat/request.rs`；D |
| 52 | `backend/crates/providers/openai/src/compat/search_tools.rs` | 接入增量 | `backend/crates/providers/openai/src/compat/search_tools.rs`；D |
| 53 | `backend/crates/providers/openai/src/credential/affinity.rs` | 已有实现 | `credential/affinity/` 的 Chat 原始会话推导已在转换前被调用；新增根迁移/子跟随真实 Provider 回归，见 D。 |
| 54 | `backend/crates/providers/openai/src/credential/catalog/mod.rs` | 接入增量 | `backend/crates/providers/openai/src/credential/catalog/mod.rs`；C |
| 55 | `backend/crates/providers/openai/src/credential/catalog/refresh.rs` | 接入增量 | `backend/crates/providers/openai/src/credential/catalog/refresh.rs`；C |
| 56 | `backend/crates/providers/openai/src/credential/eligibility.rs` | 用户排除 | NativeProtocol 新枚举依赖上游 API Key 的 Responses/Messages/GenAI 协议选择；原生 OAuth 资格保留，见 D。 |
| 57 | `backend/crates/providers/openai/src/credential/mod.rs` | 必要接入 | 官方导出默认限流常量；本地模型限流在 provider/failure.rs 固定 60 秒，普通整账号冷却继续使用配置。 |
| 58 | `backend/crates/providers/openai/src/credential/quota/mod.rs` | 必要接入 | 官方仅调整默认常量可见性；本地普通账号限流配置不改，模型缺省 60 秒在 Provider 生效。 |
| 59 | `backend/crates/providers/openai/src/credential/scheduling_projection.rs` | 已有实现 | 不引入 API Key NativeProtocol；本地投影已有 Key/scope/model/route/path/requires_oauth/overdraft 等维度，见 D。 |
| 60 | `backend/crates/providers/openai/src/credential/selector.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/selector/mod.rs + selector/model_eligibility.rs + selector/capacity_wait.rs`；A/B |
| 61 | `backend/crates/providers/openai/src/provider/chat/mod.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/chat.rs`；D |
| 62 | `backend/crates/providers/openai/src/provider/chat/response.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/chat.rs`；D |
| 63 | `backend/crates/providers/openai/src/provider/failure.rs` | 接入增量 | `backend/crates/providers/openai/src/provider/failure.rs`；A/B |
| 64 | `backend/crates/providers/openai/src/provider/mod.rs` | 接入增量 | `backend/crates/providers/openai/src/provider/mod.rs`；C |
| 65 | `backend/crates/providers/openai/src/provider/workers.rs` | 接入增量 | `backend/crates/providers/openai/src/provider/workers.rs`；C |
| 66 | `backend/crates/providers/openai/src/transport/client/catalog.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/client_sse.rs`；C |
| 67 | `backend/crates/providers/openai/src/transport/websocket/continuation.rs` | 接入增量 | `backend/crates/providers/openai/src/transport/websocket/continuation.rs`；E |
| 68 | `backend/crates/providers/openai/tests/credential/catalog/contract.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/catalog/mod.rs + catalog/recovery.rs`；C |
| 69 | `backend/crates/providers/openai/tests/credential/catalog/refresh.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/catalog/mod.rs + catalog/recovery.rs`；C |
| 70 | `backend/crates/providers/openai/tests/credential/contract/cooldown_reads.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/contract/model_cooldown.rs`；A/B |
| 71 | `backend/crates/providers/openai/tests/credential/contract/scheduling_projection.rs` | 已有实现 | 现有 scheduling_projection 回归覆盖 Key/scope/model/policy/route/path/overdraft 隔离；混合 API Key 协议夹具排除。 |
| 72 | `backend/crates/providers/openai/tests/provider/contract/chat_tools.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/contract/chat_tools.rs`；D |
| 73 | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/contract/mod.rs`；D |
| 74 | `backend/crates/providers/openai/tests/provider/contract/model_account_eligibility.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/contract/model_account_eligibility.rs`；C |
| 75 | `backend/crates/providers/openai/tests/provider/contract/privacy.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/contract/privacy.rs`；D |
| 76 | `backend/crates/providers/openai/tests/provider/contract/search_history.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/contract/search_history.rs`；D |
| 77 | `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/affinity.rs`；A/B |
| 78 | `backend/crates/providers/openai/tests/provider/workers.rs` | 接入增量 | `backend/crates/providers/openai/tests/provider/workers.rs`；C |
| 79 | `backend/crates/providers/openai/tests/support.rs` | 接入增量 | `backend/crates/providers/openai/tests/support.rs`；C |
| 80 | `backend/crates/providers/openai/tests/transport/websocket/continuation.rs` | 接入增量 | `backend/crates/providers/openai/tests/transport/websocket/continuation.rs`；E |
| 81 | `deploy/README.md` | 接入增量 | `deploy/README.md`；F |
| 82 | `docs/api.md` | 接入增量 | `docs/api.md`；A/B |
| 83 | `docs/architecture.md` | 接入增量 | `docs/architecture.md`；E |
| 84 | `docs/community/telegram-qr.png` | 排除 | 官方社区宣传图片，不纳入应用。 |
| 85 | `frontend/pnpm-lock.yaml` | 接入增量 | `frontend/pnpm-lock.yaml`；J |
| 86 | `frontend/src/api/modules/accounts/models.ts` | 必要接入 | `frontend/src/api/modules/accounts.ts`；C |
| 87 | `frontend/src/api/modules/accounts/types.ts` | 必要接入 | `frontend/src/api/modules/accounts.ts`；A/B |
| 88 | `frontend/src/components/ClientImportModal.vue` | 接入增量 | `frontend/src/components/ClientImportModal.vue`；I |
| 89 | `frontend/src/components/account-model-access-field/index.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountModelAccessField.vue`；C |
| 90 | `frontend/src/i18n/locales/en/accounts.json` | 接入增量 | `frontend/src/i18n/locales/en/accounts.json`；B |
| 91 | `frontend/src/i18n/locales/en/systemUpdate.json` | 接入增量 | `frontend/src/i18n/locales/en/systemUpdate.json`；H |
| 92 | `frontend/src/i18n/locales/zh-Hans/accounts.json` | 接入增量 | `frontend/src/i18n/locales/zh-Hans/accounts.json`；B |
| 93 | `frontend/src/i18n/locales/zh-Hans/systemUpdate.json` | 接入增量 | `frontend/src/i18n/locales/zh-Hans/systemUpdate.json`；H |
| 94 | `frontend/src/i18n/locales/zh-Hant/accounts.json` | 接入增量 | `frontend/src/i18n/locales/zh-Hant/accounts.json`；B |
| 95 | `frontend/src/i18n/locales/zh-Hant/systemUpdate.json` | 接入增量 | `frontend/src/i18n/locales/zh-Hant/systemUpdate.json`；H |
| 96 | `frontend/src/layout/components/system-update-modal/index.vue` | 必要接入 | `frontend/src/layout/components/SystemUpdateModal/index.vue`；H |
| 97 | `frontend/src/layout/components/system-update-modal/presenter.ts` | 必要接入 | `frontend/src/layout/components/SystemUpdateModal/presenter.ts`；H |
| 98 | `frontend/src/layout/index.vue` | 接入增量 | `frontend/src/layout/index.vue`；I |
| 99 | `frontend/src/stores/modules/system-update.ts` | 接入增量 | `frontend/src/stores/modules/system-update.ts`；H |
| 100 | `frontend/src/styles/index.css` | 接入增量 | `frontend/src/styles/index.css`；I |
| 101 | `frontend/src/views/accounts/components/AccountBatchEditModal.vue` | 接入增量 | `frontend/src/views/accounts/components/AccountBatchEditModal.vue`；C |
| 102 | `frontend/src/views/accounts/components/AccountSettingsFields.vue` | 接入增量 | `frontend/src/views/accounts/components/AccountSettingsFields.vue`；C |
| 103 | `frontend/src/views/accounts/components/account-status-badge/index.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountStatusBadge/index.vue`；B |
| 104 | `frontend/src/views/accounts/components/account-status-badge/presenter.ts` | 必要接入 | `frontend/src/views/accounts/components/AccountStatusBadge/presenter.ts`；B |
| 105 | `frontend/src/views/accounts/components/account-status-badge/useStatusClock.ts` | 必要接入 | `frontend/src/views/accounts/components/AccountStatusBadge/useStatusClock.ts`；B |
| 106 | `frontend/src/views/accounts/composables/useAccountBatchEditor.ts` | 接入增量 | `frontend/src/views/accounts/composables/useAccountBatchEditor.ts`；C |
| 107 | `frontend/src/views/accounts/composables/useAccountConnectionTest.ts` | 接入增量 | `frontend/src/views/accounts/composables/useAccountConnectionTest.ts`；C |
| 108 | `frontend/src/views/accounts/composables/useAccountsQuery.ts` | 接入增量 | `frontend/src/views/accounts/composables/useAccountsQuery.ts`；B |
| 109 | `frontend/src/views/accounts/index.vue` | 接入增量 | `frontend/src/views/accounts/index.vue`；I |
| 110 | `frontend/src/views/dashboard/components/account-overview/index.vue` | 必要接入 | `frontend/src/views/dashboard/components/AccountOverviewCard.vue`；H |
| 111 | `frontend/src/views/groups/index.vue` | 必要接入 | `frontend/src/views/account-groups/index.vue`；I |
| 112 | `frontend/src/views/keys/index.vue` | 必要接入 | `frontend/src/views/api-keys/index.vue`；I |
| 113 | `frontend/src/views/plugins/index.vue` | 用户排除 | 插件专属页面；共享 layout/styles 已单独接入 I。 |
| 114 | `frontend/src/views/proxies/index.vue` | 接入增量 | `frontend/src/views/proxies/index.vue`；I |
| 115 | `frontend/src/views/settings/index.vue` | 已有实现 | 本地价目在 settings/runtime 的 configurationScope 内，采用自然内容高度；无官方旧固定高度公式可替换，共享 layout 留白已接 I。 |
| 116 | `frontend/src/views/theme/index.vue` | 接入增量 | `frontend/src/views/theme/index.vue`；I |
| 117 | `release/notes.md` | 排除 | 不复制官方发行说明，本次维护本地差异账；正式版本说明待用户授权发布。 |
| 118 | `release/version.yaml` | 排除 | 不将 NewCPR 版本降成官方 rc，不导入官方发行索引。 |
