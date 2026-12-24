# 官方 3.68.0 至 3.69.0-rc.2 后续：亲和、准入、平台与诊断

NewCPR 源码基线 `08412bb8085c9d773e9e052694323ac6879b4ec7`，承接
[第 22 轮](upstream-v3641-round22-native-parity.md)。固定对比官方 `zyycn/codex-proxy-rs`
的 `cccbd5d69a0940926681e686d4c304b16f8afc79` 至 `b13a9093203726f6197a9e3ac28519c0506acd5d`，
29 笔、245 个文件。`modules/ui` 从 `ae33f5189a241b3507fd6df1b2aa8d728ac9e2ca`
到 `9126b37a482a61d75565ba9c41c1a164e003782e`。本轮只做源码适配，不代表已发布或部署。
上次记录的线上基线为 `v3.74.0`，本轮不访问生产机。

## 合并对照

| 官方提交 | 实际接入与保留差异 |
| --- | --- |
| `d8114a7` #950 | `gateway-api/openai/auth` 认证后记录 OpenAI 客户端限制。Images、Video、Search、Live 的固定入口先检查；共享入口在 `gateway-core/engine/coordinator` 选中 OpenAI 时检查，含重试。拒绝不作为上游故障改派。目录在 `execution` 排除该来源，保留其他平台的同名模型。GenAI 按原生协议校验；WebSocket 每轮重认证、重读策略。HTTP 版本拒绝保留版本信息与诊断码，WS 仍按事件协议投递。 |
| `15b22b2` | 管理 API、运行时快照、设置页与三平台选择器只保留严格和优先。`0128` 对应官方 `0063`，原 `preferred` 保留，原 `strict` 和 `relaxed` 均为 `strict`。设置 JSON 只更新 `mode`，保留扩展字段；写入旧模式不再合法。未发布的 `3.75.0` 迁移计划同时包含 `0127` 和 `0128`，不修改已冻结 SQL。 |
| `15b22b2`、`5df4333` #952 | OpenAI 由 Client Key 与实际所选账号隔离会话、线程、缓存、Guardian、Git、MCP、文件及视频关联，保留 QX 设备画像、原生续接、开窗及业务/维护出口。显式会话和补充会话头受原账号失效保护；纯缓存提示不提供下班后归属，不阻断失效后重选。指定账号探测不读写缓存偏好。xAI 区分内容和显式会话，原生 owner 优先。 |
| `48e2e45`、`ca6d568` | `gateway-store/postgres/observability/analytics/accounts` 沿用开始时间聚合，在账号额度查询按完成时间 `[start,end)` 补入、扣除跨窗请求并校正极值。按 PostgreSQL 微秒精度测试。不改通用分析桶、采购成本账本、保本价或预计周额公式。 |
| `445c658`、`7318933` | 按 rc.2 修正后的最终选路，由 `antigravity/credential` 的 OAuth、目录与额度服务把账号路由交给 `provider/execution`、`transport/routing`。项目账号保留 Cloud Code；迁移开关及许可满足时才尝试 AICode，只有交付前明确的授权范围拒绝允许回退。无项目账号走 AICode，无原生计数。保留本地工具、流式计费和代理边界。前端支持手动授权码；注册来源不匹配的旧凭据须重授，不跨来源复用目录。 |
| `3ebde44`、`afe218e`、`8a41dbf` | 合并同账号、凭据版本、出口、画像和套餐的并发查询，按账号退避，保留额度窗口及积分观测。目录默认思考档位由选中账号经 `ProviderCallMetadata`、`AttemptRecord` 写到首试及重试，显式档位优先。同步 Gemini 参考价与 Flash tiered 映射，保留同步价、自定义价及倍率。 |
| `b1ffa4a`、`cb89e2e`、`5042aba`、`38af80c` | 本地 `AccountSelector` 在可用候选耗尽后才选等待者，保留并发与请求间隔两类可等待条件。`gateway-protocol/string_digests` 跳过转义字符串；`responses/websocket` 复用解析对象；核心只为活动观察者复制事件。没有官方插件中间件的重复校验入口，不引入该层。 |
| `43fbb5a`、`c8dbd37`、`5d0c668`、`585de18` #954 | OpenAI 隐私规则仅复制命中字段；`transport/evidence` 复用未变字段与输入前缀。HTTP SSE 和 WebSocket 传递已解析帧及原文，保留尾帧、回退与加密历史恢复；发送后释放不再使用的正文。核心诊断合并 delta，保留本地业务结果、缓存统计与脱敏。 |
| `600d721`、UI `8432f3d`、`9126b37` | `BaseTable` 只在设置标尺调整列宽，保留草稿、保存、取消、重置、排序与隐藏列。使用本地列配置和双列设置布局；窄屏账号筛选及导入平台适配。设置说明仅溢出时弹出全文。用量思考档位缺失显示横线；缓存写入已由 `UsageTokenCell` 提供，不重复添加。价格来源用状态文字。 |
| `f004b81` | 前端、构建镜像与安全扫描统一使用 pnpm 12.30.1，保留本地依赖和审计规则。 |
| `4ed77ee`、`f1a01cb`、`fb2604c`、`6ececd6`、`dfbb8d7`、`cda3f9b` | 核对 3.68.1、rc.1 和 rc.2 的版本及通道提交，不覆盖 NewCPR 私有发布渠道、版本、部署流程或迁移编号。 |
| `eb3868a`、`7f1bdd8`、`b13a909`、UI `6fc1a13` | 不移植官方赞助、项目宣传及日语支持。保留简中、繁中、英文，分离同批组件和布局变化。不恢复插件、SIWC、已退役入口或上游 API Key 账号；下游 Key 和既有 Team 管理保持独立。 |

## 验证范围

- 常规出站在选择账号后，以可信 Client Key ID 和本地账号 ID 隔离。真实 UUIDv7
  保留时间戳，其他标识使用完整十六进制摘要；规范的 UUIDv7 复合窗口才保留后缀。
  `transport/correlation` 处理 `ws_request_header_*` 镜像、Guardian 及
  `memory_consolidation` 的来源校验。`qx_application` 保留本地会话种子和重复投影，
  切换账号首包就使用新映射，旧账号轮次状态和追踪信息另行清理。QX 有线程时延续
  `x-client-request-id` 与出站 `thread-id` 一致的约定，即使原请求另传了不同的请求标识。
  固定 Live 和后台仍按安装身份映射；安装种子变化不影响同一 Key 和账号的普通请求缓存键。
- `gateway-api/openai/responses/request` 是补充会话头的可信入口，过滤重复值，按原六种来源优先级
  写入非传输上下文。测试用该上下文调用 Chat 和 Responses，不从业务正文或任意透传头重建。
  xAI 的 `credential/selector` 只将显式会话或真实续接账号作为绑定；临时分流时两种来源均清理旧追踪。
- `credential/model_groups` 保留本地目录的展示名、可选档位顺序和来源账号限制。AICode 的
  `modelId` 与体验名称不必相同；使用 `inputTokenLimit`、`supportedFeatures` 识别上下文与图片能力。
  `billing/calculate` 按官方快照核对 Argon、Carbon 的输入、输出和缓存用量，未覆盖本地同步或手动配置。
- 使用指定隔离测试机的 PostgreSQL、Redis、回环模拟上游及浏览器，未使用生产数据。
  未执行真实 Google 授权、付费模型请求、生产升级或发布。
- `client_access` 覆盖混合目录、映射、共享模型、重试和 WS 动态策略；
  `cache_preference`、`affinity_modes`、`correlation` 覆盖缓存、显式会话、原生归属和切号。
- 在本轮适配中先复现、修正后通过的用例：
  `catalog_filter_shares_the_directory_without_changing_execution_scope` 要求只过滤目录展示，
  不修改执行范围；`invalid_stored_projects_do_not_turn_into_projectless_accounts` 阻止无效的
  历史项目或新路由被当成无项目账号；`window_aliases_preserve_structure_without_reinterpreting_opaque_ids`
  和 `internal_cache_keys_reference_the_scoped_source_thread_on_http_and_websocket` 核对窗口格式、
  父线程及内部缓存键的映射。这些是合并期间的修正，不代表线上已发生故障。
- 旧测试中把 GenAI 入口直接判为 Codex 拒绝、把优先模式临时分流当永久迁移的预期已更新。
  继续断言原生协议错误、显式归属保护及主账号恢复后子线程、Search、Compact、图片和 Live 的实际去向。
- `affinity_upgrade_changes_only_the_mode_and_preserves_the_settings_row` 与
  `terminal_admin_quota_windows_assign_crossing_requests_by_completion` 分别核对整行迁移与跨窗统计。
  `transport/routing`、`credential/catalog`、`credential/quota` 核对账号路由、退避及授权边界。
- `account-custom-names` 在首次受控展开时复现共享面板引用未初始化；将入场定位移到挂载完成后，
  同一长名称悬停、编辑和关闭流程复测通过。模拟数据补齐监控摘要，不改变实际账号统计。
- 前端冻结依赖安装、生产构建、lint 和 880 项单元测试通过。Chromium 与 WebKit 覆盖表格列宽、
  对话框和设置；另验账号模板、默认出站、IPv6 开关、账号名称、窄屏用量列与设置说明关闭。
  设置页实测严格、优先保存及刷新；语言资源只覆盖原三种语言。
- 后端首轮运行八个包的库与主测试，按失败原因和后续改动分批复验。扩大回归中
  OpenAI 1,596 项、xAI 352 项、API 13 项、Core 47 项及 Store 两项专项通过；
  Antigravity 两个旧夹具问题分别是模拟换凭据时丢失套餐，以及把上游固定写入的
  `consumer` 当成下游透传值。按真实套餐归属和官方 OAuth 头约定修正，不放宽账号筛选。
- 后续针对修正的 291 项全部通过：Antigravity 207 项、API 68 项、协议 2 项、
  OpenAI 14 项。覆盖 AICode 生成和 Cloud Code 计数的单值头、跨项目和换凭据签名隔离、
  16 次请求的缓存键矩阵，以及 Responses 多帧解压、超限、取消与摘要释放。
  各轮有重叠；逐名核对原失败项及五个改名用例，不等同于最终源码重跑整个工作区。
- 复查发现平台停止按套餐 ID 推断名称后，仪表盘仍只读 ID，未像官方
  `observability/service` 和本地账号列表一样使用已观测的许可证名称。
  `dashboard_uses_only_matching_observed_subscription_names` 在修正前返回 ID 映射名，
  复用 `resolve_account_plan` 后通过。覆盖 ID 相同、缺失和冲突三种情况，不追加刷新。
  隔离机执行 `cargo test --locked --offline -j1 -p gateway-admin --test main`，614 项通过。
- 升级说明与计划均包含 `0127` 及 `0128`。与官方 `445c658` 的必要差异：不内置第三方注册值，
  由 `GatewayConfig.antigravity` 接入部署方授权的 Google OAuth 客户端。固定 Google 端点、
  权限范围、PKCE、手动授权码和注册指纹规则保留。配置见[部署说明](../deploy/README.md#antigravity-oauth)。
  未配置时只保留客户端版本任务，不领取账号续期、目录和额度租约，不发布旧目录；
  授权、导入、轮换和主动查询拒绝执行，已保存的额度仍可读，不因缺配置写入凭据失效。
- 隔离机运行 `cargo test --locked --offline -j1 -p provider-antigravity --lib --test main`，208 项通过；
  `unavailable_registration_is_not_an_account_failure` 覆盖缺失、单字段、空白密钥与非法回调。
  使用隔离 PostgreSQL 和 Redis 运行 `cargo test --locked --offline -j1 -p codex-proxy-rs --test main -- bootstrap:: architecture::`，
  45 项通过。`antigravity_registration_is_optional_and_redacted` 接入前因未知配置字段失败，接入后通过；
  `configured_antigravity_starts_a_bound_flow_with_the_registered_callback` 覆盖合成注册的授权发起与回调地址。
  不代表已通过真实 Google 授权或 API 权限验证。
