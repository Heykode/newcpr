# 第 36 轮：请求错误、账号模型目录与 HTTP 建流期限

承接[第 35 轮](upstream-round35-desktop-headers-and-quota.md)。官方范围为
`612a9361aee2535215e9d2c1489224062e170ecf` 至 `f2221877c458d9d6ca1d69c15e4401ccc0bfc6d6`，
共 7 笔、35 个文件。NewCPR 开发基线 `431f5af2313e96adb01a9c0b8218fc257da787df`，
与本地 `origin/main` 的共同基线为 `87e5332a88edfbfea25677dea523cf1cc5d4c26a`。
保留上轮工作区改动；沿用既有部署记录 `df040a4f3`，未访问生产。

## 提交对照

| 官方提交 | 接入行为 | 保留边界 |
| --- | --- | --- |
| `d82d430f` | 运维错误 `statusCode` 匹配任一侧，分侧查询条件取交集，非法值指出对应字段 | 复用已有前端查询参数和共享 `RequestSearchFilter`，不改变运维事件没有客户端状态的语义 |
| `bc974cf0` | 外部 Key 限频、并发、队满、排队超时写入一条失败请求，保留名称、准入时间和客户端 429 | 不伪造账号和尝试，不重复写入口事件，不参与执行并发、RPM 恢复及收费 |
| `7b8c749f` | HTTP 响应头与 WS 每轮元数据按实际发送模型的版本变化刷新对应账号目录 | 同组优先整目录；不延长其他模型的有效期，不改变出口、账号或额度状态 |
| `e7647b5d` | HTTP/SSE 连接、上传、响应头和错误正文共用 300 秒，成功开流后独立计算空闲期限 | 保留 15 秒连接上限、原有取消和发送不明禁止重放的合同 |
| `5ec52421` | 吸收发布说明每条一句、相邻条目不空行、句末不加句号、升级步骤依次分条的规则 | 沿用本仓发布流程与风险清单 |
| `08c84d05` | 核对官方说明的续接、听写与第 35、36 轮功能；[听写](api.md#语音听写)明确原始文件名、提示词及表单外发，按实际 Content-Type 解析 | 不重复改动第 34 轮听写和自动续接实现，不覆盖本仓版本或发布说明 |
| `f2221877` | 官方 RC 渠道更新 | 不引入官方发布渠道 |

## 适配核对

- `gateway-api/admin/observability` 的 `OpsQuery.details` 已能携带分侧状态，`gateway-admin`
  和 `gateway-store` 也已有对应字段。`queries/search` 按请求或事件来源过滤，`queries/ops`
  的列表、总数和分钟分页复用同一谓词。`UsageQueryFilters` 保留客户端状态码输入框；
  上游状态码沿用链接或钻取条件，可单独清除。`usageFilterParams` 和 `useOpsErrorsTable`
  可同时提交两侧条件。对照 `frontend/tests/browser/usage-filters.mjs` 的既有约定，
  官方这次没有新增界面控件，本轮未改前端或重跑浏览器测试。
- `gateway-core/engine/execution` 的模型和 Provider 端点共用 `start_without_continuation`。
  仅外部 HTTP JSON、SSE 和 WS 取得 Key 租约前的四类拒绝才由 `KeyLimit` 归类。
  复用协议观测，不从候选推测实际 Provider；正常执行仍取真实 Provider 补充的会话事实。
  预算、授权变更、内部探测、取消与账号排队不进入该分支。写入受原协调时限约束，
  不改变对外错误码。HTTP `openai/error` 用已观测 ID 标记响应，`diagnostics` 跳过重复入口事件。
- 官方 WS 在准备完成后复用该轮请求 ID；NewCPR 在 `responses/websocket` 的启动错误分支复用
  `KeyLimit::rejected_request_id`，仅未登记此类拒绝的错误保留入口关联 ID。
  官方没有本地独立的失败采集任务。HTTP 的拒绝终态不等于已启动执行采集，入口仍为匹配任务保留
  拒绝响应；已执行的失败继续由执行阶段采集，不另写入口错误。
- `gateway-store/postgres/snapshot` 经 `SnapshotClientPolicyFacts` 向 `ClientPolicy` 传递名称，
  不把名称加入排队时的授权比较。本地没有官方的统一拒绝枚举和请求观测 JSON 列；
  `KeyLimitRejection` 经 `execution_buffer` 的关键写入队列直接插入 `model_requests` 终态，
  使用历史引用和冻结名称，不依赖落库时仍有实时外键。`gateway-admin` 的代理来源规则、
  `admission_recovery` 与 `analytics/query` 共用同一组错误码。观测仍为尽力写入，队列饱和时可能丢弃。
- OpenAI `transport/catalog` 解析 `model_etag`，`transport/response_meta` 区分 HTTP、握手与
  `codex.response.metadata`。`provider/execution` 在解码前观察该轮标量头，使用实际上游模型。
  `credential/catalog/refresh` 在账号、凭据版本、套餐范围内合并通知和退避；只核对已有的模型条目。
  单模型版本不作为目录 ETag 持久化，保留本地 HTTP/WS 画像、Cookie、额度与出口选择。
- OpenAI `transport/client_sse` 在 `send_profiled` 和读取非成功正文时使用同一截止时间，
  不给成功流设置总时限。`transport/client`、`provider/failure`、`provider/observation`
  将建流超时标为发送不明，保留已知状态、请求 ID 和响应时序，不透传残缺正文或敏感内容。
  不自动重放；下游 HTTP 尚未提交时，仍可按原规则下发已收到的 `Retry-After` 等通用等待头。
  不改变独立 JSON、听写、WS 连接和 Live 的期限。

## 验证记录

在指定六核测试机的独立副本上使用锁定依赖、合成数据和回环上游。合并两轮后的库测试和
主集成测试全部通过：`gateway-admin` 9 + 628、`gateway-api` 2 + 769、`gateway-core`
7 + 687、`provider-openai` 123 + 1,652，共 3,877 项，无忽略项。第 35 轮复跑包含在内。

- 旧实现运行 `http_model_etag_coalesces_changes_during_account_backoff` 和
  `websocket_etag_observes_only_codex_metadata_for_the_sent_model` 均未触发预期刷新。
  合并后两项通过；单模型不能续期或替换整目录版本的对照用例前后均通过。
- `http_stream_setup_deadline_covers_headers_and_incomplete_errors_without_replay`
  在旧实现失败，合并后通过。阻塞上传和成功响应头、各数据块重置空闲计时的用例均通过。
  本地失败映射以借用方式读取已知响应头，避免后续诊断使用已移动的错误字段。
- `key_limit_returns_the_observed_id_without_a_second_ingress_error` 验证 HTTP 429 没有重复
  入口记录。`key_limits_exclude_probes_and_budget_rejections` 验证内部探测与预算拒绝不误归类。
  此项依据旧准入分支与新增测试核对，未对旧实现单独复现四类拒绝。
- 应用架构 18 项、存储专项 75 项通过。隔离 PostgreSQL 的
  `observability_queries_preserve_request_account_cost_and_diagnostic_facts` 在旧实现按通用
  `502` 查询客户端 502、上游 429 的请求得到 0 条，预期 1 条；合并后含独立事件的七组
  条件均通过，列表与总数一致。API 同时提交两侧状态及分侧非法值的回归通过。
- `runtime_snapshot_loads_enabled_plaintext_key_without_debug_exposure` 验证 Key 名称到达运行时策略。
  `key_limits_are_local_failures_without_execution_or_recovered_quota` 经缓冲队列写入四种拒绝，
  验证无实时 Key 仍可查询、仅计四次失败、无收费及执行并发、重启只恢复已过 Key 准入的账号排队。
  Redis 的准入续租、冷却、冻结和迟到恢复保护通过。
- 另用新隔离库补验 30 项：预算账本与缓冲、扣费幂等、Key 统计、运维错误跨来源分页、
  入池计划持久化及异常探测归属。三组共 4,000 项通过，0 失败、0 忽略；未重复计算
  旧版前测及第 35 轮首次运行。应用和存储层是选定专项，不代表全工作区所有测试。
- 官方发布说明中已在第 34 轮合入的项目也在本次回归范围内：
  `history_rejection_replays_only_automatic_continuation_before_output` 核对自动续接恢复及禁止重放边界；
  `transcription_forwards_multipart_and_response_verbatim`、
  `streaming_transcription_keeps_the_account_proxy_and_does_not_replay_a_503` 核对听写表单、响应与账号出口。
- 后端 `cargo clippy --workspace --all-targets --no-deps -- -D warnings` 正常退出，退出码为 0，
  补齐第 35 轮脚本未正常退出的复核。变更 Rust 文件格式、Git 空白、已测快照比对和变更树
  隐私检查通过。变更树检查不代替提交时的暂存区和发布前的完整历史检查。
- 未使用真实账号、真实上游或生产流量。未改数据库迁移、前端、版本和发布渠道。

## 两轮合并后复查

- 修复前在隔离环境运行 8 项对照：7 项失败，已执行 HTTP 失败采集的对照项通过。
  除[第 35 轮](upstream-round35-desktop-headers-and-quota.md)记录的 5 项额度问题外，
  `http_key_limit_keeps_one_failed_ingress_capture_and_one_rejection` 未采集到失败终态；
  `websocket_key_limit_uses_the_recorded_id_for_each_rejected_turn` 返回的 ID 与记录不一致。
- 初次修复后，应用 3 项、网关 107 项、OpenAI 8 项均通过，含前述 8 项。
  JSON 和 SSE 均只留一条拒绝，开启采集时能读取 429 响应；同一 WS 连接两次拒绝分别与各自记录匹配。
  普通执行失败不重复采集，HTTP 入口不重复写运维错误。
- 点数限制补测时编译曾被 `SIGKILL` 中断。将本次任务的部分产物移出内存盘后，原命令完成，
  3 项中 2 项通过，单独返回支出限制的用例失败。修复后重新构建，未放宽断言。
- 最后两组分别通过 161 项（完整额度模块及传输、目录刷新、客户端识别等）和 43 项（独立
  PostgreSQL、Redis、应用架构、诊断、HTTP/WS 采集与额度响应），0 失败、0 忽略。
  按包和测试名去重后 203 项，另计未再改动的网关用例 97 项，共 300 项：
  应用 17、网关 114、OpenAI 169。不与合并阶段的 4,000 项相加，不代表全仓测试。
  使用合成数据和回环上游，未连接生产账号或生产数据库。
- 修复后在同一六核环境重跑 `cargo clippy --workspace --all-targets --no-deps -- -D warnings`，
  退出码 0。变更 Rust 文件格式、变更树隐私、空白及测试副本一致性检查均通过。
