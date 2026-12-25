# 官方增量：分组失权、请求诊断与模型组额度

承接[第 26 轮](upstream-v3641-round26-native-parity.md)。本地起点 `08447a835b1ddfa5eee5410c4560aae56be4fdb5`，
官方从 `cece9bd4a7a483980b267ecb9644d6f0a2dbffee` 到 `b8f8fac510f91989f6cba2713906b114cbe202b2`，
8 笔、66 个文件。两端 `modules/ui` 均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
本轮是源码适配，未连接生产环境或确认在运行版本。

## 接入对照

| 官方提交 | NewCPR 路径与行为 | 保留差异与边界 |
| --- | --- | --- |
| `62ee7d3` | 核对 `release/version.yaml` 的 3.70.0-rc.1 通道变动。 | 仅官方发行资产索引，不是新版程序或流程改良。NewCPR 沿用自己的发布入口与资产，不改版本。 |
| `da18ac2` #972 | `FrozenAccountScope::for_feature` 收窄请求组与平台，`excluded_by_client_groups` 只查原始启用组。OpenAI `credential/selector/admission` 在 Preferred 准入时检查最后一个授权组，允许失效迁移时沿用原 CAS。 | 保留本地目录平台排除、Fast/Ultrafast、排班、缓存偏好和真实续接归属。单次排除、功能过滤、保留另一组授权或关闭迁移不据此改绑，不放宽准入。 |
| `7ef6e2c`、`5e8d886` → `e3fa37a` | 以前两笔之后的最终树为准。Core `capture_request` 只写正文长度；API 的 Chat、Messages、GenAI、Responses HTTP/WS，OpenAI 的 JSON、Live、SSE、WS coordinator 及 xAI `network` 共用该入口。`transport/evidence` 统计输入、工具及推理项，保留关联标识摘要、缓存键摘要和前一响应是否存在。 | 不引入中间分块指纹。移除 `JsonFingerprint`、`input_evidence`、`provider/cache_diagnostics` 和 `requestSummary.cacheFingerprints`。本地独立报文捕获先经过原开关，不因没开时间线而失效；响应和错误事件仍按原上限处理。无独立的上游 Messages API Key 客户端。 |
| `e3fa37a` | `provider/mod` 保留账号前后状态摘要，补 `scope` 区分同号、跨号和未知，兼容 `accountStateReusable`。`protocol/responses` 与 `protocol/websocket` 共用序列化缓冲，长字符串额外预留 4096 字节；编码失败仍释放 WS 预留。 | `admin/replay` 只凭已有证据独立比较缓存键和历史。新记录或新旧混合时 `history=null`，旧记录仍可比；连接内真实增量摘要、交付和重试不依赖诊断。保留本地额外关联头、QX、UA 和计费观测。 |
| `e574f4a`、`b8f8fac` | `websocket/upload` 按 1 MiB 切分长文本，非末片后让出执行时间。`pump` 的 Upload 和 Send 均异步取帧，正文上传仍同时读心跳。 | 保留小帧压缩阈值和非文本帧路径。单片写入和刷新时限不由心跳延长；超时仍保留发送不确定性，测试等待首字节后使用虚拟时钟，验证清理与新连接。 |
| `96e2e3c` #973 | Antigravity `credential/quota/{document,groups,service}` 维护各桶起点、已知成员和拒绝，`provider/execution` 只在指定账号、允许反馈、生成以 Stop/Length/ToolCall 完成且无点数放行时，限时合并测试前的同组拒绝。 | 不以搜索、计数、普通生成或失败解除限制，不清除较新拒绝、其他组或耗尽窗口。Admin `quota_usage_window` 截断提前满额窗口，跨期沿用已知重置点，未知归属和已过期窗口不附加本地用量。 |
| `96e2e3c` #973 | Core `QuotaState` → Store 的快照、分组、目录分页、详情、Dashboard → API `presenter/wire`。部分受限参与状态筛选，不扣整号容量。 | 本地展示归属 `provider_accounts/runtime` 和 `observability/admin_adapter`。刷新、轮换按快照保存条件同步处理组限制。 |
| `cf4641d` #958 → `96e2e3c` #973 | 补齐 `proxies::{update,remove_account,delete_checked}` 和 `provider_accounts/repository` 的业务出口变更事务，快照、观测时间与组限制一起失效，保留额度暂停依据和整号耗尽。AGY 连接校验拒绝旧出口的在途结果。 | 保留同主体工作区联动、维护出口、导入锁、版本和审计。`quality_ops/template_recovery` 恢复业务出口也按当前工作区判断，不回填旧额度。重导入仍校验认证方式及目录续接；目录不匹配清除旧事实。 |
| `96e2e3c` #973 | `AccountStatusBadge` 汇总有效组和预计恢复时间；`useAccountsQuery` 到期回读，返回前台时兼顾零百分比但有本地 Token 的重置窗口。连接测试按当前列表 ID 更新状态，移出当前列表后保留身份和测试结果，隐藏旧状态。 | 复用本地主题、错误保护和单模型冷却，短屏固定标题并滚动正文。简中、繁中、英文同步。不引入日语、上游 API Key 账号或插件执行器。 |

## 升级注意

官方 `0066` 对应新增 `0131_quota_group_limit.sql`，冻结清单只追加新文件。旧 Antigravity OAuth 快照
按组拒绝的最晚截止时间回填，新字段随快照清空。整号耗尽仍按首个可恢复组判断。旧程序清空快照时
不会同步清空新列，部署需走迁移审查流程，不能直接回滚旧镜像。

## 验收

隔离环境的旧版对照：`preferred_session_migrates_when_the_primary_leaves_the_last_authorized_group`、
`request_diagnostics_keep_counts_without_content_fingerprints` 和
`fragmented_upload_sends_pong_before_final_continuation` 分别复现绑定未迁移、缺少新计数、Pong 晚于末片。
`send_timeout_should_abort_stalled_pump_and_allow_next_request` 在旧版即通过，属于时序回归保护。

OpenAI 定向回归 37 项通过，包括上述四项、旧记录重放、新旧记录混合比较、实际出站增量和连接清理。
迁移文件集合与冻结清单逐项核对、SHA-256 校验通过。

复查对照：

- 旧版停用业务代理后模型组限制未清，恢复模板后两个工作区仍保留旧出口快照，同目录重导入换出口则丢失整号耗尽记录。
  `business_proxy_changes_invalidate_only_unpaused_quota_snapshots`、
  `template_restore_shares_only_changed_routes_across_workspaces` 和
  `reimport_reuses_only_observations_matching_the_verified_catalog` 覆盖这些路径、暂停保留、旧结果写回冲突和目录不匹配清理。
- 初次六包定向回归 136 项通过、1 项失败。入口拒绝发生在 `capture_request` 前。在仅有一个线程局部订阅器时，
  让无订阅器的线程先触发 `TraceContext::dump`，可单独复现两开关全开仍无事件。
  测试保留一个空分发器，避免 `tracing-core` 按首次调用线程缓存禁用结果，不改 Host 全局订阅器或线上日志策略。
  `original_rejected_request_is_dumped_only_when_explicitly_enabled` 覆盖四种组合及原始字节、完成标记和脱敏断言，单独和并发均通过。

修复后在隔离 PostgreSQL、Redis 环境执行六包定向回归，Admin 46、API 12、Core 38、Store 79、
Antigravity 51、xAI 2，共 228 项全部通过。按用例名核对覆盖首次 137 项及 `credential::quota_tests::service`
的 31 项，另 60 项覆盖代理、模板、凭据续接和生成等关联路径。上述 OpenAI 37 项为本轮前序验证，不在 228 项内。
工作区 Clippy（全部目标、全部特性、警告视为错误）通过。隔离镜像缺少 `cargo-fmt`，
直接用 `rustfmt --check` 检查七个受影响包的库和测试入口及子模块，通过。未运行全工作区测试套件。

前端：`account-status-alignment`、`accounts-refresh`、`account-quota-countdown`、`codex-quota-overdraft`、
`diagnostics-bundle`、`i18n` 共 104 项通过；`vue-tsc` 和本轮前端文件 ESLint 通过。
`account-row-refresh` 在 1440 和 390 像素下以模拟接口检查单行刷新、组恢复时间去重、弹层宽度、
测试成功状态更新和移出当前列表后隐藏旧状态。390×480 下同时存在多组限制及模型冷却时，旧版弹层高 684 像素；
修复后验证上下边界、两列表末项、底部建议和 Escape 关闭。未用真实上游账号测试。

### 发布前历史数据库回归

在候选 `fc5fde1f3878ac75d85d7118f669945728728d27` 上，CI 的排班升级测试失败，隔离库复现。
从 `0113` 升级后，两条账号记录均新增 `quota_group_limited_until`，旧预期缺少该列。
现明确要求旧行不含该列、升级后该列为空，继续比较完整账号记录、排班和整号耗尽时间。

修正后扩大回归，24 项中 23 项通过。剩余的 `siwc_purchase_upgrade_preserves_history_and_isolates_authentication_kinds`
在 `0121` 中间状态调用了需要 `0131` 新列的当前账号查询。改用 `fetch_one` 读取当时已存在的
`upstream_account_id`，仍要求账号存在且该字段为空。保留费用、身份隔离和 `0122` 归档断言。
两项均只调整历史库测试，不修改运行时查询或已冻结的迁移。

修复后在隔离 PostgreSQL、Redis 上串行验证，以下 65 项全部通过，无忽略项。两处测试文件的
`rustfmt --check`、迁移文件集合和冻结摘要检查通过。

```sh
cargo test -j1 -p gateway-store --test main -- postgres::native_settings:: \
  postgres::provider_accounts::purchase_costs:: _upgrade_ migration \
  quota_group_limit_backfills_latest_deadline_and_clears_with_snapshot \
  permissions_migrate_independent_denials_and_merge_partial_writes --test-threads=1
```
