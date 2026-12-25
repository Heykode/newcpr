# 官方 3.69.0 后续：分组功能、组合排序、请求投影和用卡复查

承接[第 24 轮](upstream-v3641-round24-native-parity.md)。NewCPR 源码基线为
`935e8e6b78b2d6ebaaddbd6160d5200c691b99f4`，包含本地 2FA 进度修复。
官方固定从 `67084e5d07d528ef2c4ca76eaf294509140f58e3` 到
`81ff5a540057e85929c32321abbb75f620eb5f97`，6 笔、116 个文件（含子模块指针）。
`modules/ui` 从 `5d10973cb56712e955aa60be021c667d0911e0e5` 到
`9db240a16a084c2a604a5691e2c54c481526b8f8`，1 笔、10 个文件。
这里只记录源码适配，不把本地基线当作当前部署版本。未访问生产环境。

## 合并对照

| 来源 | 官方行为与本地执行路径 | 接入差异和失败处理 |
| --- | --- | --- |
| `71c553d` #964 管理 | `AccountGroupFormModal`、`useAccountGroups` → 管理 API、Admin 命令和 `postgres/account_groups` → `snapshot`、`GroupPermissions`、`FrozenAccountScope`。创建默认允许，更新仅合并明确修改的开关。 | 保留扁平接口、Fast/Ultrafast、模型编辑和旧 `disableFast`。用本地开关及按需帮助。迁移 0129 对应官方 0065，把旧生图、子代理权限转为 JSONB，移除旧列；升级后旧二进制不能直接复用新表。 |
| `71c553d` #964 请求 | 功能权限按所有绑定组取交集，账号池只用启用组。Core `engine/execution` 保留生图和子代理校验；`openai/models` 使用相同快照。`gateway-protocol/openai/mcp`、`provider/media/{allowlist,policy,request}` 和 `client_video` 共享发现、调用、上传及确认策略。 | 无模型 MCP 和文件只省略模型条件，不放宽账号、套餐、授权、文件与任务归属。显式模型在 `provider/execution` 及 `credential/selector` 校验。Images、搜索不享受例外。Live 创建和重连分别检查，已连接通话与挂断不变。`ProviderError` 禁止重试，经 `GatewayError` 和 `openai/error` 返回[具体拒绝码](api.md#分组功能权限)。 |
| `fa28f89` | `AccountQuotaPanel` 将标题和工具放同一行，套餐与最近刷新另起一行。 | 复用本地小号 `BaseIconButton` 以及个人信息、设备、设置、重置和刷新入口，不替换成本仓没有的 `ZIconButton`。 |
| `057cb74` | `automatic_context`、`privacy/{carrier,selector,rule,changes,workspace}` 仅计实际目标与操作，去掉 32 MiB 正文总量门槛，保留文本、步骤、预览和取消限制。 | 保留完整 Git 快照判定，不把真实工具输出当作自动上下文。失败按策略回滚当前规则或拒绝；不放宽入口、WS 帧及媒体归属限制。 |
| `0fd3912` #966、UI `9db240a` | `BaseTable` 和 `useTableSortState` 维护优先级，`useAccountsQuery` 将有序字段和方向传入 `admin/accounts/wire`。Admin 列表、质量运维与 `provider_accounts/admin_queries` 在同一快照内筛选、聚合、组合排序后分页。 | 保留重登次数、套餐别名、用量提示、默认新号在前及下游 Key 单列游标。拒绝重复列、错长、非法方向。隐藏列移除排序，移动卡片独立编辑。排序影响本地替换时重读页面。UI 示例、类型、事件、读屏说明和测试对应本地组件、三种语言及浏览器回归，不引入外部 UI 包或演示站。 |
| `9d9a477` | `client_sse`、`client_projection` 临时移出 HTTP/WS 正文，`edits` 记录传输、画像和隔离改写，隐私回滚与增量 `continuation`、`coordinator` 同步。取消、失败、回退均恢复原始字段与历史前缀。 | `qx_application`、`correlation`、`profile` 保留 QX、Desktop/CLI、透传和账号隔离。`client_json` 对未变化的 JSON 使用原字节，`client_video` 只比对受保护的媒体标识，禁止隐私改写改变已授权资源。本仓没有单独的上游 Messages 客户端，不新增该入口。 |
| `81ff5a5` #965 | OpenAI `credential/quota/recovery` → `admin` 主动刷新及缓存读取 → `ProviderQuota` → `AutoResetConfig`、`ResetCreditsService`、`PgResetCreditsStore`。自动消费确认和首次复查同事务落库，即时回读后按 10、30、60、120 秒及后续 5 分钟复查。 | 迁移 0130 独立保存周复查时间，早醒不跳过计划。按原请求、身份、版本及确认时间核对即时读数。无库存仍复查，周窗口仍待确认不重新触发。保留旧五小时、七天及独立临期授权，结果不明不换卡。xAI 及不适用的空额度只补默认值，不接入消费。 |

## 范围与验证

- 同步 `README`、部署说明、API、架构和现有前后端规范。官方插件资源和运行时夹具、日语、上游 API Key 账号不接入。没有恢复 SIWC、宽松亲和、Excel 或托管 State。互联使用本地既有额度投影，不新增官方插件或账号来源。
- 管理和存储：`account_query_preserves_sort_priority_and_independent_directions`、`directory_orders_by_creation_and_groups_displayed_plans_before_paging`、`permissions_migrate_independent_denials_and_merge_partial_writes`、`group_feature_permissions_merge_independently_with_deny_precedence` 及分组创建、编辑、遗漏字段和非法输入。
- 请求：`provider/media/{files,sound,allowlist}`、`provider/live`、`openai/error`，以及 `transport/headers`、`provider/contract/privacy`、`transport/privacy` 的取消、历史还原、隐私回滚和 WS 转 HTTP。
- 用卡：`weekly_recovery_waits_for_confirmation_on_refresh_and_cached_reads`、`weekly_reset_fence_requires_confirmed_consumption_and_fresh_recovery`、临期与原操作幂等测试。提前唤醒只读缓存，确认后的有效观测只能结束等待，不授权用卡（`early_cached_recovery_never_queues_a_card_or_delays_the_deadline`）。旧阈值与临期并用时，即使用量未达标也要复核已临期的缓存卡，仍遵守可选周剩余条件（`legacy_expiry_rechecks_cached_card_even_below_both_usage_thresholds`）。
- 前端：`accounts-refresh`、`table-sort`、`query-recovery` 单测及 `table-sort`、`fast-groups`、`account-mobile-cards`、`account-credits`、`upstream-v3690` 浏览器用例。
- 验证仅使用隔离数据库、缓存、模拟网络和合成账号，不进行真实上游消费、通话或生产迁移。

## 本轮验收

- 六核隔离环境，PostgreSQL 18 和 Redis 8。首轮 `gateway-admin` 630、`gateway-api` 753、`gateway-core` 671、`gateway-protocol` 226、`gateway-store` 855、`provider-openai` 1,715，共 4,850 项通过。按外层套件汇总，不重复计算测试派生的子进程。分组旧权限升级、并发部分写入、六列组合排序跨页、用卡确认和复查间隔均已覆盖。128 份 SQL 的冻结摘要匹配，原清单完整保留。
- 合并前对同一用例验证：`cancelled_opening_restores_unknown_fields_without_copying_their_contents` 发现取消前额外复制大字段；`privacy_large_images_are_sanitized_once_on_websocket_size_fallback` 在发送前返回 `InvalidRequest`。首轮两项均通过。测试只覆盖相应用例，未对生产负载作性能推断。
- 首轮后的两项本地适配反例先失败后通过：旧混合阈值漏复核临期卡、提前唤醒未用已确认的新缓存结束等待。修复后同环境定向复测 103 项通过，覆盖用卡、分组权限、组合排序、媒体拒绝和大正文回退；不是重新执行全部六模块。`media_group_denials_reach_http_without_retry_or_generic_policy_code` 验证三项媒体拒绝均未发送、禁止重试、返回 403 和各自错误码。
- 前端类型检查、改动文件 ESLint 和 881 项单测通过。以上五组浏览器用例及 `upstream-v3540` 均通过，覆盖组合排序与旧单列偏好、移动卡片、分组开关与模型快捷选择、设备和自动重置操作。额度标题与工具、第二行套餐信息在 1440、390、320 像素视口实测。
- 后端全工作区 `cargo check --all-targets` 通过。按 Clippy 提示合并一处 QX 元数据嵌套条件后，全工作区全目标及全功能 Clippy（拒绝警告）、14 项架构测试和 32 项身份隔离、透传及传输回归通过。镜像未提供 `cargo fmt`，直接用 `rustfmt --check` 校验所有改动的 Rust 文件。最终前后端源码已与隔离快照核对一致。
