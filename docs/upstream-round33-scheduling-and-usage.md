# 第 33 轮：账号调度、请求处理与用量查询

承接[第 32 轮](upstream-round32-parallel-http.md)。官方比较范围为
`99db0dc0e3e34f9472599134b2b00f30915574f0` 到 `d75e47423cc6db7f35f108f272faa387af17ffbe`，
四笔提交、118 个文件。两端 `modules/ui` 均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
NewCPR 开发基线为 `c7554abfaa9f1fd270b8fd816e8eeba79effd00c`，与 `origin/main` 的共同基线
为 `87e5332a88edfbfea25677dea523cf1cc5d4c26a`。上次部署记录为 `df040a4f3`，本轮不接触生产。

## 官方改动与接入

`098d1ad`（#990）分六组处理。以下路径相对于 `backend/crates`。

| 官方行为 | NewCPR 落点与保留边界 | 主要回归 |
| --- | --- | --- |
| 释放容量通知队首 | `gateway-core/concurrency` 按释放序号补偿入队和换队竞态，高优先级队位二分查找。`provider_ports`、Redis `credential_leases` 将共享通知接入 xAI、Antigravity；空队时减掉逐项锁，实际准入前仍用 `can_try`。 | `release_between_capacity_read_and_first_enqueue_only_rechecks_the_new_head_once`、`changing_queues_rechecks_an_intervening_release_but_not_its_own_departure`、`cancelling_a_head_during_local_broadcast_promotes_its_successor_once` |
| 单机真实排队适配 | OpenAI 使用 Redis `capacity_wait` 而非另一套内存 FIFO。入队前注册唯一 token，释放、队首退出、晋升后尚有余位时只唤醒对应池队首，离开时注销。本机无通知时仍按原周期复核。并发、间隔、RPM、Shared/Reserved、取消、截止均由原路径裁决。 | `actual_release_only_wakes_the_matching_pool_head_and_head_cancellation_promotes_once`、`redis::capacity_wait` |
| 批量读取冷却和保护 | Redis `credential_cooldown`、`account_error_protection` 复用指纹、每批最多 128 项，最多四批并发。保留单项错误、原序、探测状态和观察令牌。因本地读取会迁移和清理旧修订，同一账号跨批必须保序，不能只让返回值有序。 | `cooldown_batches_keep_valid_freezes_when_another_batch_cannot_repair_its_index`、`cooldown_batch_preserves_order_partial_errors_and_observation_tokens`、`protection_batch_preserves_revisions_probe_state_order_and_partial_errors` |
| 冻结范围和预选 | `gateway-core/account/{scope,duty,selection}` 从已排序目录构造 `IndexMap`，稀疏限制按授权集合遍历，保留冻结范围、首个同 ID、权重与排班。无排班时短路。OpenAI `credential/selector` 并行准备独立运行事实；Strict 忙绑定仅等原号，晋升后完整复核；只有冻结范围上界不超过一时才省略跨号重扫。 | `frozen_directory_keeps_account_order_and_filters_sparse_restrictions`、`strict_bound_waiters_recheck_only_their_account_until_capacity_opens`、`movable_waiters_use_other_accounts_even_before_queue_promotion` |
| 强制 WS 传输资格 | `account/store`、PG `provider_accounts/core_adapter` 有序读取首错前的快照。OpenAI `credential/selector/model_eligibility` 每批 128，单项仍直读。`credential/repository` 共用解码，按账号和版本仅复用传输选择；前项冲突后丢弃旧批次，在冻结范围内重查，准入后重读。xAI `into_complete` 仍要求整批成功。 | `websocket_transport_batches_keep_order_and_only_reload_the_winner`、`websocket_batch_retries_a_prefix_change_before_a_later_store_failure`、`websocket_batch_rechecks_remaining_accounts_after_disable_and_delete`、`postgres::provider_accounts::core_adapter` |
| HTTP 交付 | 本地原生 Responses 无官方插件改写后的重复验证层。`gateway-protocol/openai/sse` 的单行借用路径接入实际 `gateway-api/openai/chat/delivery`；复杂帧和 DONE 保留完整解析，首帧、身份、错误和终态仍逐项校验。Core `engine/coordinator` 借用取消令牌，不改变截止或取消顺序。 | `borrowed_sse_data_matches_full_parsing_and_rejects_ambiguous_frames`、API 的 Chat 和 Responses 交付测试 |
| 请求事实 | `gateway-protocol/request` 合并图片判断；`openai/codex` 和 API `responses/request` 提取会话与轮次，保留 WS 帧优先级、空值、预热及重放。Provider `credential/affinity` 从原正文和上下文读取观测键，不再为日志编码出站请求；保留 Key 隔离、合法调度提示和 Guardian 的实际选路。 | `responses_image_input_and_generation_are_independent_of_item_order`、`client_turn_follows_frame_metadata_and_accepts_replayed_compaction_items`、`empty_previous_response_id_cannot_become_a_cache_preference` |
| 出站与续接 | OpenAI `provider/mod`、`transport/protocol/responses`、`provider/{execution,observation}` 共用出站配置更新和压缩判断，原始数值档位用于续接，观测仍展示文本。`encrypted_history` 修改正文后重算。`transport/{request,session,canonical}` 和 `automatic_context` 复用会话锚点及借用字段；数组仍按本地规范化规则匹配。`string_digests` 只索引未转义长字段，完整字节一致才计算并缓存摘要。 | `shared_semantics_keep_numeric_overrides_distinct_from_observation_text`、`empty_update_clears_history_and_inheritance_without_hiding_compaction`、`string_digests_require_exact_matches_for_fields_with_identical_samples` |
| 用量、并发和最近账号 | PG `observability/analytics/{counts,query}` 合并整桶、边段、待处理和恢复成功的计数，先扣旧贡献再加新贡献。`queries/usage` 跳过零桶、限制页区间，`queries/accounts` 收窄最近成功记录。并发按开始和结束时刻分别聚合，同刻交接和零时长不制造峰值。继续隔离内部质量记录，不改计价、成本、利润和周额公式。 | `projected_pages_match_recovered_pending_and_moved_source_rows`、`concurrency_sweeps_overlaps_boundaries_running_and_quality_filters`、`recent_account_usage_limits_tied_successes_by_name_then_id` |

## 保留差异

- 单机没有官方插件中间件、独立 `upstream_adapter` 或 `peer_link` 分发。保留选号前构造的实际
  出站请求，供质量、额度策略、会话、设备和出口使用。早期额度资格读取的是改写前正文，
  不跨改写复用其判断。未引入插件 SDK、上游 API Key 账号及多节点链路。
- 官方的 `model_contains` 模糊模型候选试读不适用于本地。`details.requested_model` 与
  `details.upstream_model` 是独立精确条件，同时提供时取交集；`model` 仍匹配请求或上游任一侧。
  `search` 可匹配非模型字段，仍需回源，不能用少量模型提示代替完整搜索。
- `8bbe36a`：合并 Core 权限、额度设置和选择矩阵、Chat 请求、OpenAI 身份用例及 Antigravity
  共用 Aicode 夹具。`transport/count` 对空内容、正常用户消息、工具历史分别验证拒绝计数且未发送，保留能力查询断言。本地账号维护、
  配置、代理、执行缓冲、xAI 和授权等独有断言不因上游去重而删除；不引入仅适用于已排除模块的夹具。
- `71edd30`：`parallel_http_histories_fall_back_with_full_input_after_busy_budget` 建立三条
  连接时暂停测试时钟，真正争用时恢复并保留外层看门狗。不修改实际握手、繁忙预算或完整历史回退。
- `d75e474`：核对官方 `3.70.0-rc.4` 版本与说明，不覆盖 NewCPR 的版本、发行说明或版本标签。
  本轮无前端、数据库迁移或部署配置变化。

## 性能对照

在六核隔离机用开发基线与本轮 `string_digests.rs`、同一编译参数和依赖对照。1 MiB 未转义
合成文本，16 KiB 分块，交替顺序，预热 10 轮后取 101 轮中位数，每轮核对正文及两次匹配的摘要。
从接收开始累计耗时：只接收 10.24 → 3.05 ms，含首次匹配 10.45 → 10.27 ms，
含第二次匹配 10.63 → 10.49 ms。这是独立组件测试，不能外推到线上吞吐、整次请求耗时或费用。

## 故障复核

初次运行真实 PostgreSQL 和 Redis 定向测试，160 项中 158 项通过。两个失败均在注入
`NOSCRIPT` 的批量读用例中，原因不同：

1. 账号保护读取会按请求的凭据版本清理旧状态。第一个批次因脚本缺失重试时，后批同一账号
   的新版读取先清理了旧状态。按账号划分可并行的连续批次后，原有跨版本断言通过，复跑 159/160。
2. 冷却测试代理按字节读入，每个换行都重新解析整段 RESP。独立计时复现时，一次重试的请求与
   回复分别耗时 793 和 1259 ms，已超出连接的 2 秒限制。仅在测试代理使用缓冲读取并定位最短
   完整前缀，保留后续帧，未修改业务超时或放宽错误断言。复跑测得同组帧分别为 31 和 38 ms。
   三项缓存未命中重试和 `fault_proxy_preserves_pipelined_frames_and_embedded_newlines` 均通过。
   计时仅用于定位测试夹具的开销，不是生产 Redis 性能数据。

## 验证范围

仅在指定的六核隔离测试机运行。Cargo 使用 `--offline --locked -j1`，测试使用
`--test-threads=1`。以测试目标和完整用例名去重，以下 4,217 项最终均通过：

| 目标 | 数量 | 范围 |
| --- | ---: | --- |
| `gateway-api` | 770 | 库与主集成 |
| `gateway-core` | 693 | 库与主集成 |
| `gateway-protocol` | 234 | 库与主集成 |
| `provider-antigravity` | 214 | 库与主集成 |
| `provider-openai` | 1,754 | 库 122、主集成 1,632，含下述定向复测 |
| `provider-xai` | 373 | 库与主集成 |
| `gateway-store` | 161 | 真实临时数据库，筛选 `redis::capacity_wait`、`redis::credential`、`postgres::provider_accounts::core_adapter`、`postgres::observability`、`postgres::analytics` |
| `codex-proxy-rs` | 18 | 主集成的 `architecture::`、`app_tree_matches`、`workspace_production_files`、`bootstrap_owns`、`cargo_library_root` |

六包 `--lib --test main` 首轮 4,036/4,038。两项新增断言分别因预热复用了已冻结路由的请求、
强制 WS 测试的最后一个账号不在模拟实时容量表而失败。分别用独立的预热请求、
在 129 个仅 HTTP 候选之后放置有名额的 WS 账号。保留跨路由隔离、晋升前不重读全池、
晋升后重读、`128 + 2` 分批及恰好 131 次凭据读取的断言。只改这两份测试文件，
同一配置定向复跑 `scheduling_projection::`、`websocket_transport_batches`、
`websocket_batch_retries`、`websocket_transport_snapshot_conflicts`、`cache_preference::`
共 28 项全过，包含原两项，不重复计数。未在调整夹具后重跑六包全量。

存储和架构均为定向测试，并非整个工作区全量。未访问真实上游或使用真实账号，
未做生产压测、发布、推送或部署。工作树隐私检查不替代正式提交和发布历史检查。

## 复查修正

- 官方 `scheduling_projection` 的 `missing_later_row_does_not_mask_an_earlier_snapshot_change`
  和 `later_store_failure_does_not_mask_an_earlier_snapshot_change` 要求先处理前项冲突。
  本地首次适配中等待路径只重读冲突账号，随后仍消费旧批次的错误。隔离机用模拟存储复现：
  暂停前项并注入后项读取故障、停用前项并删除中间账号，关闭等待时均成功，开启时均在发送前失败。
  修正后批次全部通过才过滤候选，等待者沿用队位、截止与三次共享预算；没有前项冲突的真实
  读取错误仍须退出，不得通过重试掩盖。
- 对齐官方 `provider/execution` 的流式请求释放时机。`stream_semantics` 丢弃摘要不用的推理
  强度文本，保留续接原始值；`encrypted_history` 首轮移交语义，恢复按改写后的正文重算。
  构建观测后立即释放语义，不改变公开解析结果或实际发送内容。

修正后在同一六核隔离机的断网容器运行两个受影响包的 `--lib --test main`，
OpenAI 122 + 1,633 项、Antigravity 214 项，共 1,969 项通过，无失败或忽略，包含上述两项
修正前失败的用例、无前项冲突的拒发、共享重试上限、加密历史恢复和计数拒发。
两包严格 Clippy 和本次修正的 Rust 文件格式检查通过。这里的数量与前轮重叠，不累加。
本次复测使用模拟存储和回环服务，未重跑数据库专项或访问真实上游。
