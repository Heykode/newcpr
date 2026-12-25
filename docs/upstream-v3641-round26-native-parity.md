# 官方 3.70.0-rc.1：分组路由与账号辅助请求

承接[第 25 轮](upstream-v3641-round25-native-parity.md)。NewCPR 源码基线
`7e22d32c97dab757583d0cd23ff8d3e1f244cbd2`，官方固定从
`81ff5a540057e85929c32321abbb75f620eb5f97` 到 `cece9bd4a7a483980b267ecb9644d6f0a2dbffee`，
7 笔、75 个文件。`modules/ui` 保持 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
仅核对源码，不访问生产环境，不将源码基线当作线上版本。

## 接入与边界

| 提交 | NewCPR 执行路径 | 适配及保留差异 |
| --- | --- | --- |
| `0098281` | PostgreSQL 分组快照 → `routing/snapshot` → `GroupPermissions::aggregate`、`FrozenAccountScope::for_feature` → `engine/execution` 的生图与协作请求、续接、规划和重试。`gateway-api/openai/models` 使用启用组的功能并集。 | 每项操作须有同一启用组允许账号、全部功能及所选模型。保留原始历史绑定、下游身份、目录平台排除、账号限制和 Fast/Ultrafast。没有共同授权时返回已有功能拒绝，授权范围内空池仍按原错误处理。无插件中间件，不引入插件改写后复核入口。 |
| `0098281` | `AttemptContext::require_group_feature` → `provider/execution`、`media/{request,allowlist,discovery}` 和 `live`。直调、上传、确认按连接器；通话创建及重连同时核对模型。 | 工具目录先选声音账号，必要时释放租约再选视频账号，按连接器过滤并合并分页；单侧无容量时保留可用结果，其他错误正常上报。复用本地借用式 Provider 和原文件、通话归属检查。 |
| `a1a5e3b` | `UsageDiagnosticCard` 诊断分段选择设最小宽度。 | 保留本地七个维度、48rem 以下下拉和 Key × 模型分页，不套用官方较少选项的断点。 |
| `c75506c` | `credential/account_request` 绑定同一账号的认证、工作区、安装 ID、路由和出口，经 `transport/headers` 分配额度、重置卡、订阅、统计和登录设备请求头。 | 预设显式标记 Desktop/CLI，自定义按解析结果，CLI 不带桌面头，设备固定 WebView。仅额度加品牌和定价头。沿用设备维护出口和版本复核、订阅过期响应丢弃、额度 5xx 退避及消费幂等。 |
| `be3360b` | `credential/{admin,refresh,token_client}` 授权码使用独立表单；手动刷新及 RT 导入标记 `forced`，自动临期 `proactive_expiry`，提前失效有原始到期证据时 `unauthorized_recovery`。 | 保留现有代理、账号连接池、失败分类及已发送请求的重试边界。 |
| `0d24ccd` | `token_client` 验证 PAT → `types`、`security` 编解码 → `admin`、`repository` 轮换 → 账号和模型客户端。`profile_statistics` → `profile_avatar` 复用账号出口及 IPv6 检查。 | PAT 只信 `whoami`，旧记录默认 false，换令牌清除，导出不包含标记。Estuary 使用当前凭据；Auth0 公共来源无认证、Cookie 或路由标记。排除上游 API Key 账号及其专用测试。 |
| `1fcf7fa` | 账号编辑实际使用 `AccountSettingsFields` → `AccountOutboundField`，已不展示多余提示。同步清理旧 `AccountProxyField` 和三套语言资源。 | 保留代理停用警告、出口测试及选项，不引入日语。 |
| `cece9bd` | 对照官方发布说明，更新现有 API、架构、部署说明和开发规范。 | 不覆盖 NewCPR 版本，不重复合入上一轮已处理的排序、请求投影、重置卡复查等项目。不恢复 SIWC、宽松亲和、Excel 或托管 State。 |

## 升级注意

- 设置页保留 `effectiveDesktopUserAgent` 并标为桌面端参考 UA。CLI 的账号请求不取该参考值，透传模式下后台仍使用平台默认身份。
- 需要整把 Key 禁用的功能应在所有绑定组中关闭。停用组不再否决启用组；无启用组的受限 Key 没有候选。无模型 MCP 和文件操作要用功能开关限制。
- 旧版 FedRAMP PAT 需要重新导入验证。没有新增 SQL；从更早版本升级仍须考虑上一轮 `0129` 分组权限迁移的旧版不兼容和 `0130` 周额度复查迁移。

## 验收

仅在指定的 OVH 六核隔离环境执行，使用临时 PostgreSQL 18、Redis 8、合成账号和容器内回环模拟上游。
未使用生产数据库、真实账号、在线授权、实际额度消费或真实媒体通话。

- 分组：`group_features_use_enabled_groups_and_require_a_common_grant` 和
  `feature_filter_keeps_the_model_and_fast_policy_in_the_granting_group` 覆盖开关组合、停用组、模型限制、Fast 及原始绑定。
  `generation_and_retry_use_only_groups_authorizing_the_entire_operation` 在 JSON、SSE、WS 三种入口验证普通、生图、协作和组合请求，
  并比较发送前可安全重试时的两次候选。首次生图未到达模拟 Provider，按官方测试补齐模拟模型的工具能力及目录后通过，未放宽实际准入条件。
- 媒体：`split_groups_discover_only_tools_from_the_authorized_owner` 及 `split_groups_never_borrow_another_groups_account`
  覆盖两侧或仅单侧有资格账号时的工具发现和执行；`live_sideband_requires_one_group_authorizing_both_call_and_model`
  核对重连不拼接通话和模型权限；`media_group_denials_reach_http_without_retry_or_generic_policy_code` 核对三类拒绝、403 及禁止重试。
- 账号：`desktop_requests_bind_device_and_routing_to_the_selected_account` 经管理入口交替请求两个账号，核对额度、重置卡、消费、统计、订阅。
  `profile_subscription_and_avatar_follow_global_identity_changes` 对照 CLI 与 Desktop；
  `pat_fedramp_routing_follows_verified_token_until_replaced` 核对验证标记、替换和导出。
  `early_access_token_rejection_uses_unauthorized_recovery_reason` 和
  `refresh_tracks_the_online_global_profile_while_pkce_uses_plain_form_headers` 区分提前拒绝、临期、手动刷新与授权码交换。
- 前端：类型检查、变动文件 ESLint 和 8 份测试共 239 项通过。`usage-key-model`、`fast-groups`、`account-egress` 和
  `outbound-user-agent` 浏览器用例通过，覆盖热点维度与分页、筛选失败恢复、分组开关、账号出口和身份预览保存。
  热点诊断与 UA 页覆盖 1440、390、320 像素；调整桌面参考标签后重跑 UA 的 20 项单测，不重复计数。

### 执行结果

- 首轮 `gateway-api`、`gateway-core`、`gateway-store`、`provider-openai` 的 `--lib --test main`
  共 4,005 项，4,003 项通过，不重复计算派生进程。除前述分组测试夹具外，
  `desktop_account_ua_uses_client_kind_even_with_a_custom_originator` 复现了桌面预设改名后账号 UA 被拼成 Core 格式。
  改用 `client_kind` 区分预设，保留完整自定义 UA 和模型请求的既有格式。
- 修正后定向回归 1,257 项，两处原失败均通过。设备用例 `current_missing_and_changed_credential_never_post`
  首轮通过，定向回归时有一次列表请求返回 `request_unconfirmed`，预期 `device_missing`，完成数为零。
  未更改设备逻辑、重试或断言；同一测试程序串行复测 13 项、按原过滤条件并发重跑 Provider 集成 1,079 项均通过。
  该次模拟请求失败的原因未确定。以上各批有重叠，不是重新执行全部四模块。
- 移除分组测试中两处冗余复制后，网关、API 和 Core 的架构、模块边界、路由快照和执行回归 112 项通过。
  全工作区 `cargo check --all-targets`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`
  和改动 Rust 文件的 `rustfmt --check` 通过。最终前后端源码与测试快照按文件内容核对一致。
- 已逐条核对 `credential/token_client` 和 `transport/profile_avatar` 的七处历史合成样例，行内容未变，
  更新对应文件的精确复核记录，保留旧版记录。尚未暂存或发布；提交及发布检查须对实际暂存内容和历史执行。

## 第 25、26 轮联合复查

以下四项均在隔离环境的改动前代码上用新增测试复现。数据库使用临时 PostgreSQL，媒体使用回环模拟。

| 归因 | 复现与修正 | 回归用例 |
| --- | --- | --- |
| 第 25 轮用卡适配 | 确认消费后回读中断，旧批次阻止到期检查。扫描时核对原请求、批次、账号身份、卡片和完成凭据，只补全已确认结果；未知结果仍需人工确认，迟到回读不能清除新库存。 | `confirmed_auto_reset_survives_interruption_before_batch_readback` |
| 第 26 轮跨组发现 | 声音成功、视频返回 400 时，保护失败落到声音账号。官方在每个实际请求上挂保护；本地由 Core 向合并流传入同一策略，每条子流在开始读取前按自己的账号和凭据修订挂载，外层不重复记录。 | `split_discovery_protects_each_real_account_once` |
| 旧版临期模式 | 下一次扫描晚于错峰时间。仅临期及旧混合模式按计划提前唤醒；不改变周条件、库存检查或独立临期权限。 | `legacy_expiry_wakes_at_the_planned_time_before_the_next_scan` |
| 本地名单展示 | 名称排序不识别自定义标题。数据库按桌面和手机主标题排序，同名继续比较次级条件后分页。 | `directory_sorts_by_visible_identity_before_secondary_order_and_paging` |

`table-sort` 浏览器回归在 1440、390 像素通过，覆盖排序参数、优先级及增删操作；页面使用模拟接口，不代替数据库排序验证。

修复后在同一六核隔离环境按用卡、账号目录、账号保护、媒体和请求执行过滤运行，
`gateway-admin` 12、`gateway-api` 3、`gateway-core` 61、`gateway-store` 34、
`provider-openai` 35，共 145 项通过，0 失败、0 忽略。运行中的后端快照与工作区按文件核对一致。
本次为定向回归，未进行全量测试、真实账号请求或实际用卡。
