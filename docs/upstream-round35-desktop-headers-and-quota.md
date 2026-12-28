# 第 35 轮：Desktop 版本、Responses 请求头和长周期额度复查

承接[第 34 轮](upstream-round34-continuation-and-transcription.md)。官方从
`9de881874df6964f5dc4a2890abaa9da8daef66d` 到 `612a9361aee2535215e9d2c1489224062e170ecf`，
共 5 笔、23 个文件。NewCPR 开发基线 `431f5af2313e96adb01a9c0b8218fc257da787df`，
与本地 `origin/main` 的共同基线为 `87e5332a88edfbfea25677dea523cf1cc5d4c26a`。
部署源码沿用上轮记录 `df040a4f3`，本轮未登录生产机核实。

## 接入范围

以下路径相对于 `backend/crates`，OpenAI 指 `providers/openai`。前三项均为官方后续修复。

| 提交 | 实际入口与行为 | 保留边界 |
| --- | --- | --- |
| `247322f2` | 官方 `data_plane/auth` 对应 `gateway-api/openai/auth`。`authenticate_model_client` 和 `authenticate_openai_client` 经 `identify_codex_client` 识别 Desktop。只有 `version` 精确重复合法的 Core 版本且有应用后缀时才按后缀校验。 | 其他显式版本仍优先。非法版本、共享 App Server 的 TUI、手机远控、CLI 及 WS 升级前的拒绝规则不放宽。 |
| `7dafba18` | 官方 `transport/client/stream` 对应 OpenAI `transport/client_sse`。非透传 OAuth Responses 在最终改写后由 `headers::core_http_response_headers` 排序，WS opening 在 `websocket_header_pairs` 中排列两个排除头。 | 透传保留原有扩展头顺序。官方 Live 入口对应本地 `transport/websocket/model`，明确不使用新排序。不恢复上游 API Key 账号或插件。 |
| `612a9361` #1008 | OpenAI `provider/workers::OpenAiWarmupTask` 调用 `credential/quota/bucket_warmup::execute_bucket_warmup_at`，独立于全局 Cron 开关。官方 `scheduling` 对应本地 `quota/mod::quota_refresh_candidate`，与预热共用 `snapshot::earliest_used_window_reset`。 | 仅开启重置预热、周期大于 5 小时、有非零或触顶证据、尚未到期的通用窗口，且模型可用、无待确认用卡重置。耗尽、暂停和已到期的已用窗口仍走常规同步，普通到期宽限期不变。 |
| `6ae04c4c` | 补入已有 `.trellis/spec/guides/upstream-integration-and-release.md`：按用户可见结果归纳，单独复核升级风险，重点条目建议不超过 8 条，升级须知不限条数。 | 不替换本仓发布入口、权限及验证流程，不引入官方频道投递。 |
| `f8c3ca20` | 仅官方频道链接和二维码，按范围排除。 | 不变更 README、日语支持或品牌资料。 |

## 适配与依据

- **请求头**：本地 Responses 只有 Codex 协议分支。HTTP 和 WS 各自用同一份画像快照完成
  投影、组头和排序，保留 `qx_application` 的会话别名、重复扩展值及原有代理选择。
  HTTP 和 WS 透传原有顺序不同，分别按旧实现的回环结果断言，不把一种协议的结果套给另一种。
- **额度领取**：通用额度连续 30 分钟未更新才复查，单独刷新套餐或具名桶不推迟复查。
  `WarmupProgress.next_probe_at` 按账号共用，先按账号版本、快照时间和进度版本原子领取，
  再调用 `refresh_account`；并发竞争未领取不发请求，失败或重启保留间隔。
  每轮额外名额为符合基础条件的账号数除以 30 向上取整，不占正常预热名额。
  查到提前归零不会立即发模型请求，仍从观测时刻满 5 分钟后复核，使用过则跳过。
  旧进度无此字段仍能读取，不增加数据库迁移。
- **归零时刻**：官方 `612a9361` 规定从首次观测归零起五分钟、仍空闲才预热，但实现取下轮扫描时的快照时间。
  隔离复查发现，两轮之间的额外刷新会把边界推迟，甚至漏掉取整为 0% 的通用请求。
  本地在 `persist_fetched_quota` 和被动通用桶更新时随快照保存已启用窗口的归零时刻，
  连续为零沿用该时间。旧文档按原规则读取，仍保留使用证据、用卡分支与原子领取。
- **纯套餐响应**：本地旧实现用同一时间戳覆盖额度文档，真实 PostgreSQL 按设计拒写。
  与官方 `passive` 一致，文档按最新响应时间做版本校验；本地以独立字段保留窗口读数时间。
  `quota_snapshot_from_observation` 用读数时间投影，预热进度按文档版本校验；不放宽数据库并发检查。
- **冷却与冻结**：官方 `scheduling_state().is_active(now)` 包含普通冷却和需要主动恢复的冻结。
  本地 `gateway-store/redis/credential_cooldown` 分别提供 `read` 和按凭据版本的 `read_protection`。
  仅检查普通冷却会漏掉冻结。最初复用实时时钟推算冻结期限，测试把调度时间推进一分钟后，
  待恢复账号发出了额外请求。改用 `scheduling_cooldown_at`，把同一轮时间传给两种判断和
  `AccountProtectionState::scheduling_until`，不改普通同步、到期预热或恢复任务的触发条件。
  这是模拟时钟下复现的适配差异，不代表生产事故。
- **存储与错误**：`gateway-store/postgres/provider_accounts/core_adapter` 转到 `quota_warmup`，
  领取还核对启用状态、额度配置、访问状态和模型权限。读写失败沿用账号级失败统计，不占用其他账号的正常预热。
  `refresh_account_snapshot` 沿用既有账号出口和观测权限，仍按原分类处理额度耗尽、凭据异常和上游错误。
  后台复查没有新增客户端重试或错误映射。
- **压缩标记**：官方在隐私规则前写入 `content-encoding`；本地原来在请求构造器末尾追加。
  `privacy_rewrites_final_http_headers_and_body_once_per_attempt` 用同一条删除规则验证：
  标记提前写入时会被规则移除。保留本地原有的规则执行顺序，但在最终排序前写入标记，
  使实际回环请求能按 Core 顺序发送且压缩正文仍带 `zstd`，其他业务头和正文规则继续生效。

## 验证记录

在指定六核隔离环境使用锁定依赖、合成数据及回环模拟上游。旧实现加新用例复现了 Desktop
误用 Core、WS 升级失败、HTTP 和 WS 排序不符、空闲长周期不复查。旧版被动归零和自然到期保护
通过，未将其归为缺陷。透传用例先实测旧版，再按两种协议各自的顺序固定断言。

- `gateway-api` 库 2 项、主集成 768 项通过，包括 `desktop_should_use_app_suffix_when_version_repeats_core`
  和 `codex_client_and_version_checks_run_before_websocket_upgrade`。
- `provider-openai` 库 123 项通过，首次完整主集成 1,645 项通过、2 项失败。
  `backend_http_should_send_codex_context_without_browser_headers`、`official_websocket_wire_fingerprint_should_remain_aligned`
  和 `passthrough_keeps_exclusion_headers_in_extension_order_on_http_and_ws` 通过。
  额度主动复查、并发领取、失败后重启节流、冻结跨轮次、提前清零和普通到期宽限的用例通过。
- `idle_probe_budget_spreads_accounts_without_delaying_due_warmups` 起初在准备账号时返回
  `InvalidInput`，两个合成 ID 缺少 `acct_` 前缀，仅修正夹具。原有
  `current_missing_and_changed_credential_never_post` 首次读取模拟列表返回 `BadGateway`，
  同一测试程序单独重跑和设备服务模块 5 项单线程复跑均通过，未改设备处理或断言。
- 修正合成 ID 后按 `credential::quota::bucket_warmup::`、`credential::devices::` 和两项
  Desktop 校验筛选，双线程复跑 OpenAI 30 项、网关 2 项全部通过。含前述两项，不重复计数。
  设备首次失败的底层原因未确认，不把专项通过记为整套一次通过。
- 在[第 36 轮](upstream-round36-request-errors-and-model-refresh.md)的合并快照中，
  `provider-openai` 库 123 项及主集成 1,652 项全部通过，含上述两项首次失败的用例。
  Desktop、HTTP/WS 请求头、隐私改写、冻结与提前重置回归也通过。部署说明原将最低版本
  拒绝写为 `426`，已按官方和本地 `client_version_rejection_error` 及 WS 断言更正为 `400`；
  未改变客户端收到的错误或 WS 升级规则。
- 同一合并快照补验了排班、预测、入池、应用架构及隔离 PostgreSQL 和 Redis。
  `only_account_wide_weekly_quota_supplies_shift_threshold` 验证提前下班只取账号级周额度。
  `quota_forecast_excludes_openai_prewarm_but_preserves_inference_and_audit` 验证预测排除预热；
  `quota_warmup_claim_is_persistent_and_fenced_by_configuration_usage_and_account_state` 验证领取约束。
  入池结算防重复、冻结到期等待恢复及版本隔离均通过。最终计数及检查范围见第 36 轮。

## 两轮合并后复查

- 用真实隔离 PostgreSQL 运行 `plan_only_headers_update_postgres_without_refreshing_quota_or_replaying_old_plans`，
  修复前仅套餐更新返回未写入。内存仓库对齐同版本拒写后，原有空闲周桶测试中的套餐仍是旧值，
  点数耗尽用例也未撤销点数放行。修复后三项均通过；迟到的套餐不能回写，窗口时间、访问、
  暂停和凭据版本保持不变。没有修改 SQL 或数据库结构。
- `early_reset_keeps_rounded_zero_usage_before_a_named_update_and_restart` 修复前多发一次预热；
  `early_reset_probe_preserves_the_first_idle_boundary_across_later_refreshes` 修复前在首次归零满五分钟时
  未如期预热。修复后均通过，原有整秒进度、同秒先后顺序及自然到期处理沿用原规则。
- `metadata_only_observation_does_not_refresh_quota_window_age` 旧夹具缺少解析点数所需的
  `unlimited`，未验证真实写入。补全响应头并要求写入成功、点数可读，仍按旧窗口时间断言。
- 补查 `plan_only_keeps_credit_access_but_an_explicit_spend_limit_revokes_it`：初次修复将单独返回的
  支出上限也当成套餐元数据，导致仅靠点数放行的账号仍可用。官方 `passive` 与本地
  `has_usable_credits` 均要求点数受限时撤销这种放行。沿用既有点数判断，只有获得访问更新权限的
  观察才能撤销，失败响应仍保留原访问结论。
- 最后一次修复后，完整 `credential::quota::` 模块通过，包括上述支出上限、纯套餐和点数更新、
  同版本冲突、提前归零、自然到期、用卡重置、冷却冻结及重启保护。另用新建隔离库重跑套餐写入
  和排序。与请求诊断及传输层回归合并计数，见[第 36 轮复查](upstream-round36-request-errors-and-model-refresh.md#两轮合并后复查)。
