# 原生错误保护、WS 生命周期与负载统计

## 1. 适用范围

适用于官方 #537、#547、#548 迁入后的 NewCPR 原生实现。
本规范补充既有协议、调度、额度、质量检测和身份合同，不引入插件执行器。

## 2. 接口与归属

- `requestTuning.accountErrorProtection` 经 Admin 配置、Core 编译策略、Store
  发布 Redis 策略；`ProviderStream` 对每次业务尝试反馈一次。
- `AccountProtectionGuard` 包含凭据修订、策略代次、重置代次和证据版本。
  `AccountProtectionState` 只保存到期时间、规则标识和恢复要求，不存错误正文。
- `register_downstream(key, cancellation)` 登记真实下游连接生命周期。
  `has_downstream_binding` 是换绑清理的依据；仅有非空连接标识不构成登记。
- `usage_concurrency(range, filter)` 查询现有 `model_requests`，贯穿 Admin、API
  和前端 `performance.load`，不新增或改写 SQL 迁移。

## 3. 行为合同

- 会话保护 `sessionErrorProtection` 顶层独立配置，默认关闭、无规则、3 次、600 秒窗口、冻结
  3600 秒。仅 Responses 真实逻辑会话进入检查，WS 逐帧识别，排除预热和缺失 ID。
  以 Client Key 记录、根会话和策略代次隔离；不记录原始会话。仅改提示文本不推进策略代次。
  失败反馈按实际上游尝试计一次；同次轮询恢复不能重复写。流失败在反馈结束或取消收尾时
  只记一次 `retry.decided`，冻结时 `retryable=false`，交付原错。后续请求通过鉴权和分组
  权限后，在模型路由及并发准入前返回 `400 session_frozen` 和剩余秒数。冻结不延长，成功清理须比较版本。
  存储不可用时按官方有界等待并保留正常重试预算，不等同于账号绑定故障。
- 账号错误保护默认 `enabled=false`、`rules=[]`；阈值 12、窗口 600 秒、保护
  7200 秒、恢复探测开启。只有管理员配置有效规则并启用后才累计。
- 同一失败命中多条规则仍只计一次。没有上游错误事实的本地失败不计；
  完整成功才清零，取消和提前断流不能作为成功。质量检测、诊断不累计。
- 只有实际访问上游的调用才反馈账号错误保护。纯本地计数不清空连续失败，
  但仍保留选号、权限、凭据版本、并发和 RPM。原生上游计数不能按操作名一起排除。
- 已校验的终态在等待保护反馈时如遇取消、超时或下游交付失败，保留该次用量和费用，
  不重复计费，也不将其视为客户端已收到终态。未通过事件校验的费用不入账。
- 跨组工具发现按每条实际子流的账号和凭据修订分别反馈，合并流不得再次反馈。
  首条流释放租约后再申请下一条；一侧没有候选不产生该侧的保护记录。
- 保护状态独立于额度冷却、模型限制和人工暂停；恢复保护不能解除这些状态。
  探测型保护到期仍阻止普通调度，探测成功才解除，失败按保护时长延后。
- 无关设置更新保留计数；凭据更新、手动恢复和策略修改阻止旧反馈改写新状态。
  关闭后停止新计数，已有保护到期解除。默认关闭且无遗留保护时选号不增加 Redis 读取。
- 上游 WS 每 25 秒主动 Ping，首次延后一个间隔，背压时暂停且恢复后跳过错过的 tick。
  Ping/Pong 写入最多 5 秒，不设 Pong deadline；心跳不刷新业务空闲或池回收时间。
  未绑定的闲置连接默认 300 秒回收；在线池设置调整 idleTimeoutMs/maxAgeMs 时，新连接使用新值，既有连接保留创建时寿命；
  已绑定且下游存活的空闲连接保留到下游断开、换绑或达到最大年龄。账号建连上限仅控制正在建立的连接。
- 流式事件、错误和终态交付都监听真实下游取消、receiver drop 和 pool shutdown，
  满队列不能阻止资源释放。Completed/Interrupted 在交付终态前保存续接并归还连接；
  Incomplete、Failed、二进制或终态后还有同帧文档时先丢弃连接。本地 session proxy hold
  在资源收尾后、可能阻塞的交付前释放；物理 socket 的连接许可仍随实际销毁释放。
  保留主动中断、多文档解析、opening metadata 恢复和终态单次交付。
- 下游心跳独立于业务写入：25 秒发送，首次未确认 Ping 后 30 秒无入站活动
  判定超时；重复 Ping 不能延后此期限，写心跳等待最多 5 秒。
- 收包活动依据底层真实字节读取更新，不必等完整 WS 消息解码。持续慢上传
  不误断；半帧停止上传且不回应心跳时仍关闭。保留 Axum 升级校验、原有
  owner、取消与租约释放，不能用无限延长心跳取代真实收包进度。
- 真实下游换绑时清理其旧链；精确续接转移物理连接所有权，旧下游取消不能
  关闭新所有者。没有生命周期登记的 lane 保留原有连接和续接归属。
- 关闭中的连接保留原会话归属，代理的物理连接许可随 socket 实际销毁释放。账号的建连名额在建连结束时释放。
  旧 `ResponseControl` 的等待必须在下一 owner checkout 或连接退休时结束并释放接收锁，
  不能抢占新所有者。正常响应终态后回池不撤销控制通道，允许同一下游发送迟到控制
  并接收 idle reply；binary/Ping/Pong 不是终止信号。上游真正关闭后，API 等待正在
  进行的结算，保留已排队请求，仅关闭空闲且仍属于失效 owner 的下游。
- 并发以请求生命周期事件扫描，包含跨时间桶和运行中业务请求；过滤与原统计
  一致。负载图增加平均/峰值并发和等待 P95，保留原调度图的容量 P95、覆盖率。
- 平均延迟按有效样本数整除，零毫秒计入，缺失不计，无样本返回 `null`。
  统计桶、事实查询和 Key × 模型分页保持一致，不能对局部平均值再平均。
- 账号模型的调用方错误只统计 `failed` 且客户端状态码为 `400..=499` 的请求。源记录、
  边界明细和待处理旧值撤销、新值合入共用条件。15 分钟和小时历史桶只累计失败行的
  调用方错误；取消的 408、499 不能抵消服务失败。保留计数下溢检查，不能把异常截为零。
- 增量修复极值、最后使用时间和币种存在性时只重读对应时间桶、分组和已发布前缀。
  复用已扣旧加新的直方图桶前核对分组数、非空分布样本数及零值数；不一致时
  回滚并保留待处理项。容量平均值依赖分布总和，单独补录调度槽位也要更新两种粒度。

## 4. 验证与错误矩阵

- OpenAI 大文本上传和控制路径均在非末分片后主动让出，保留小帧压缩阈值及非文本帧语义。
  验证持续可写时 Pong 先于最后分片、单片停滞五分钟后的不确定发送状态、连接清理和后续新请求。

### HTTP 全历史的连接内增量

- Codex OAuth 的 Responses SSE 与 Chat JSON/SSE `store=false` 新链生成请求，在独占池化物理连接后比较历史；
  显式续接、下游 WS、原生 Responses 非流式及预热旁路。入口协议在 Chat 转换前确定，不从上游正文或客户端扩展字段推断。
- 请求属性采用 Codex 的 model、tools、tool_choice、parallel_tool_calls、reasoning、store、stream、include、service_tier、prompt_cache_key、prompt_cache_options 和 text；每轮扩展不额外阻断续接。
  已鉴权下游 Key、入口协议和上一轮完整输入/输出的顺序摘要共同决定复用；允许空增量，历史或上述属性变化、输出不完整时不得误用旧 response ID。
- Chat JSON/SSE 可交替使用。上一轮须为单条可回填的非空助手纯文本，或单次普通函数调用（调用 ID、名称、原始参数完全匹配）。
  其余输入逐项保留缓存断点和工具结果等扩展字段。推理、拒答、加密项、非空标注或 logprobs、多项及空输出均不续接。
  Chat 已交付的流式标注、概率或其他不可回填内容不能因完成项或终态省略而重新取得增量资格。
  同一轮内分片 `item_id` 和输出项 `id` 可省略，出现时须为相同的非空字符串。即使正文相同，ID 冲突后下一轮也必须全量发送。
  该约束不跨轮比较重建的消息 ID，不替代函数 `call_id` 比较。验证冲突时覆盖有无逐项完成事件及后续正常恢复增量。
  `response.completed` 必须带 `status=completed`，`output` 可省略但存在时须为数组；仅取消该轮 Chat 自动匹配，不改变原生终态交付、连接回池或显式续接。
  验收须通过正常 Provider 初始化和 Chat 入口核对真实 WS 出站帧，不向 Chat 注入原生 Responses 会话状态。
- Responses 允许完整空输出。历史摘要区分 Input/Output，按固定 Codex ResponseItem 及嵌套回传结构投影，统一省略/null、reasoning 空 content 和 compaction 别名；未知类型保留原值比较。
  上游内部结果元数据与客户端分析字段不参与；客户端回传的工具结果元数据、调用位置/名称/参数参与。工具定义、schema、annotations、logprobs 和业务参数保留完整 JSON。
  规范夹具来自固定官方 Codex serde，不能以本地摘要算法生成预期。
- 摘要随 socket 生命周期回收；只裁剪出站副本。日志与大小检查使用实际出站帧，HTTP 回退
  和既有安全恢复使用未裁剪的请求。不得改变账号/出口隔离、建连名额释放或物理连接回收。
- 新状态替代旧的仅 response ID 状态；所有池调用者、事件归约器及夹具同步使用新状态，
  不保留仅为旧测试服务的运行时写入接口。

| 场景 | 必须结果 |
| --- | --- |
| 保护关闭或规则未命中 | 原请求执行结果保持不变 |
| 上游失败命中多规则 | 单次反馈，不重复累计 |
| 到期探测失败或取消 | 不恢复调度，不解除额度冷却 |
| 凭据更新后旧请求返回 | 不重新冻结或恢复新凭据 |
| lane 标识相同但没有生命周期登记 | 不凭此关闭旧 UA/凭据/线程连接 |
| 两个 lane 各有连接，再精确续接其中之一 | 不覆盖另一连接，不无限等待 |
| 已登记连接换绑或关闭 | 清理对应旧链，代理物理许可随实际销毁释放 |
| 下游心跳无回应但持续重复发送 | 仍按首次未确认期限结束 |
| 上游不回复 Pong / 持续回复 Pong 但业务停滞 | 前者不增加断开期限，后者仍按业务空闲期限结束 |
| 一条大消息连续慢上传 / 半帧停传 | 前者不误断，后者按原心跳回收 |
| 跨桶请求、质量探测、未来时间段 | 分别正确计入、排除、停止增长 |

## 5. 正常、基础与错误示例

正常：管理员配置 `code=busy` 后累计连续匹配失败，恢复探测成功仅解除错误保护。
基础：未启用保护的请求继续沿用原选号、身份、重试和结算。
错误：把所有 429 都改成该保护，或把仅带 lane 标识的请求当成真实下游生命周期。

## 6. 必须测试

- Core 验证匹配、单次反馈、成功/取消边界和关闭旁路。
- 隔离 PostgreSQL/Redis 验证设置保留、原子计数、凭据/策略栅栏、到期领取、
  过期索引及恢复不清除额度冷却；测试账号必须使用有效 `acct_` ID。
- Provider 回环测试保留旧 UA/凭据的精确续接、不同线程和 Key 的身份隔离，
  并测试已登记换绑、无登记 lane 冲突、Close 超时和真实物理容量释放。
  改变上游心跳后必须回查所有维护/GC/lazy-start 测试服务端：回应 Ping 并继续等待
  Close，保留原关闭期限；不得把“第一帧必须是 Close”误作生命周期合同。
- API 覆盖 Pong、持续业务入站、无回应超时、阻塞写、断开结算和单次错误转发。
- 浏览器覆盖保护保存/重载/规则编辑、账号状态及桌面/手机两种统计视图。

## 7. 错误做法与正确做法

错误：`downstream_connection_id != ""` 就回收所有同标识 socket。

正确：先核对 `has_downstream_binding`；无生命周期登记时仍按既有 lane 和
精确响应 ID 归属复用，真实下游才转移绑定和清理旧链。

错误：保护恢复调用通用账号解禁，或把关闭按钮直接当成清空所有冷却。

正确：只修改独立保护状态，保留额度、模型、人工启停及凭据修订边界。

## 遗留冻结原子迁移（v3.54.0）

所有读取、写入、清除、恢复和探测入口都把旧 probe 冻结迁入 account protection；
迁移和当前操作在同一 Lua 内执行，不能先读后删造成并发丢失或复活。
保留凭据修订、策略代次、重置代次与 observation_token 栅栏。发布策略时迁移遗留索引，
真实 Redis 验证读/写/清除竞争；旧新版实例混跑持续写 legacy 状态需另行验证，不能承诺无差异。

## Upload and Response Exclusions (v3.54.5)

1. Scope: Responses WebSocket upload, pooling, HTTP size fallback and continuation.
2. Signatures: `PumpCommand::Upload` carries the local compression threshold;
   `CodexWebSocketPoolKey::with_response_exclusions` receives final opening headers.
3. Contract: upload and peer reads progress together, Ping receives Pong, one send
   deadline bounds upload. Preserve the 1 MiB framing rule and compression threshold.
   An explicit 1009 before first response text uses the advertised-size decision;
   metadata text closes this recovery opportunity. Bare disconnect stays ambiguous.
   HTTP recovery after an explicit early rejection is not cancelled by the expired
   connection-only budget. Required warmup stays WebSocket; connection-local
   continuation asks the client for full replay.
4. Identity/error matrix: all final `x-codex-exclude` and `x-codex-exclude-stream-fields` names and values partition reuse and exact
   owner lookup, including forced keys and egress routing. Changed values cannot
   reuse an old exact connection; unchanged values preserve normal reuse.
   Preserve empty and repeated values; changing only the header name is also a different identity.
   With active privacy rules, the preliminary egress lookup may use a unique scoped response owner. Physical checkout still matches the final exclusion headers.
   The provider consumes the handshake models ETag only on the first actual generation, using `generate` from the projected upstream frame.
   Warmup preserves the pooled hint; later reuse cannot reconfirm it. On Responses only, strip both model refresh hints
   from client-facing HTTP, SSE and WS headers, including errors and metadata events. Preserve unrelated headers and payloads.
   A late interrupt acknowledgement must match the previous nonempty terminal ID on the same socket and an exact
   accepted/failed event type. It does not count as the new exchange's first reply or authorize a retry.
5. Good: peer rejection while uploading is observed promptly. Base: small payload
   stays below the configured compression threshold. Bad: replay after metadata.
6. Tests: partial upload/peer reply, ambiguous disconnect, Ping, compression,
   advertised and early 1009, slow upload budget, metadata/no replay, exact owner,
   repeated exclusion headers and local egress matching.
7. Wrong: finish blocking upload before reading a close. Correct: let pump upload
   progress and read simultaneously while retaining original delivery ownership.

## Parallel HTTP Histories

- Only eligible full HTTP histories with a client owner, nonempty array input,
  generation enabled, no storage and no explicit previous ID can select a lane.
  Keep native WS, persisted IDs, warmups and downstream cancellation scopes on
  their original paths. Exact continuation finds its own socket across lanes.
- Reuse idle sockets before expanding to three per physical identity. Compare
  sanitized prefixes outside the lock, prefer a complete match on ties and
  validate again after checkout. Never retain request bodies in the pool.
- Bound branch contention by one deadline across slot, account and proxy waits,
  including after the last sibling disappears. Do not evict for a branch.
  Start a separate opening idle timer only for a parallel opening. Preserve
  ordinary account admission, connection budgets, cancellation and shutdown.
- Check actual wire deltas on both branches, full input on eligible timeout,
  explicit ownership, proxy reductions, cancellation and no ambiguous replay.
  Do not replace the persisted-ID busy fallback test with a full-history case.

## Recent Model Load

Smart uses the existing load weight for `1 - clamped_concurrency_utilization - n/(10+n)`,
where n counts confirmed-sent attempts for the same provider/account/model in the last
60 seconds. Do not add a separate preselection gate or alter affinity, account weights,
request admission or per-account WS opening capacity. Count each attempt once; NotSent
and connection-only observations do not count. Candidate selection reads memory only.
A supervised worker snapshots every second to Redis with a 120-second TTL and bounded
2-second IO; startup restores only fresh buckets, and shutdown attempts a bounded flush.

## Client Retry Headers

HTTP and Responses SSE/WS failures retain actual `retry-after` and `retry-after-ms`
regardless of error kind, including client full-history replay after safe account rotation.
Recovery headers win, then the original HTTP headers, then buffered error events and body.
Do not synthesize retry headers from internal backoff durations or strip them from capacity
errors. Keep existing status/code mapping and original diagnostic/accounting facts.

- 隐私规则先在完整出站请求执行，再匹配同 Key/账号/连接的已清洗历史。稳定规则允许增量，规则结果或其他请求配置改变时保留完整输入，不能复用未清洗历史。
- HTTP/WS 临时取走正文，按修改记录逆序还原，错误、取消、换号和 WS 回退均须恢复。不得复制整份未触碰的大字段；隐私规则不按正文总量拒绝。保留单目标 1 MiB、累计输入文本 16 MiB、10000 步、取消检查及预览限制。自动上下文扫描跳过无关历史和图片不消耗规则步数。
