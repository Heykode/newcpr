# NewCPR 第四轮官方增量差异账

NewCPR 基线 `76482e33886b04c516e1d6487186092ed78dfc27`，分支 `codex/upstream-v3641-rc1`。
官方主仓 `3ed61f941ecd16ec4cd058465c0bdff3bb958660` 到直接子提交
`b0b74c7b546c1ec40a942d96bb91cc282b07d80a`，共一条提交、五个修改路径。
UI 固定 `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb`，插件指针未动。
这是官方对上一基线的后续修复，不是第三轮漏合。没有新增配置、依赖、迁移或前端改动。

## 路径与接入

| 官方路径 | NewCPR 落点与处理 |
| --- | --- |
| `backend/crates/gateway-core/src/engine/connection.rs` | 同路径 `ConnectionBudget::retry_delay` 原样接入。按请求 ID 和重试序号派生 900 至 1099 千分比，基准 200、400、800ms，等待必须小于剩余时间。 |
| `backend/crates/gateway-core/tests/engine/connection.rs` | 同路径沿用本地模拟时钟；验证三档半开区间、请求级抖动、重试次数和只剩 100ms 时拒绝退避。保留共享次数、发送后关窗和换号预留断言。 |
| `backend/crates/providers/openai/src/provider/failure.rs` | 同路径 `transient_http_connect` 与 `transient_websocket_connect` 接入官方类型判断，共用 `transient_connect_io` 的八种瞬时 I/O 错误。仅无底层原因的原生 TLS 错误精确匹配 `unexpected EOF`；不扩大证书、协议、rustls 和配置错误的恢复范围。 |
| `backend/crates/providers/openai/tests/provider/contract/recovery.rs` | 接入本地拆分的 `contract/tls_recovery.rs`。隔离默认 TLS 环境，读完 ClientHello 后分别触发 EOF、重置或告警；额外覆盖 CONNECT 成功后的重置，保留不可信证书反例。 |
| `docs/api.md` | 同路径说明建连退避和换号预留；同步 `.trellis/spec/backend/client-continuity.md`。明确区分业务拒绝与网络故障。 |

## 运行边界

- OpenAI `provider/mod.rs` 只为非续接的 Generate 注入共享预算。`transport/client.rs` 在 HTTP
  发送前申请建连次数，收到响应或非建连错误后关闭恢复窗口。`provider/execution.rs` 仅把
  `NotSent`、可安全重放且具有瞬时策略的 Transport/Timeout 转成 `SameAccountConnectionRetry`。
  `client_diagnostic` 保留 `tcp_reset`；`http_proxy_dial_failed` 仍要求代理 TCP 拨号失败证据。
- Core `engine/coordinator.rs` 计算等待，`engine/retry.rs` 核对请求发送水位、交付、续接、
  账号归属、禁重试信号和换号次数。先原号恢复；允许换号且至少剩两次建连时为换号预留
  一次机会和一半时间。取消和请求截止可中断等待。已发送或不确定时不借建连失败重放。
- 在退避期间中断，单次失败记录仍为 `NotSent`。官方 `finish_interruption` 和本地
  `finish_local_failure` 对已有尝试、未确认发送且未交付的请求保守地以 `Ambiguous`
  收尾，不表示已经发送，也不授权再次重放。本轮不调整该规则。
- `gateway-core` 的 `GatewayError::from_provider` 和 `gateway-api` 的 `openai/error.rs`
  继续处理恢复耗尽后的错误。无上游响应且尚未交付时，`responses/http.rs` 的
  `engine_error_response_with_headers` 和 `responses/websocket/protocol.rs` 的
  `initial_engine_error_event` 共享默认映射：传输失败为 502 `upstream_unavailable`，
  超时为 504 `request_timeout`。此处为源码核对，未复跑 API 端到端测试。
- WS 仍按自身协议重试或回退，HTTP 与新 WS 共享四次建连和 30 秒窗口。显式容量拒绝
  沿用 500ms 起步的业务退避和 `Retry-After`、`NO_MORE_RETRY` 规则，不改账号调度和租约。
- 复查补齐官方起始树的 `ConnectionBudget::startup_remaining()`、`prepare_attempt` 的
  退避截止与 OpenAI 重新选号截止。`provider/mod.rs::select_generate_credential` 同时
  覆盖 Chat 预选和 Responses 选号，超时丢弃选择 future、释放等待租约，沿用
  `ConnectionBudgetExhausted` 类型标记。Core 的准备和冷流错误边界均保留该次恢复前
  的真实建连错误，不伪造队列拒绝或重新开窗。首次排队、已发送响应、独立端点不套用
  这个时限，原有更早截止与取消仍生效。
- NewCPR 额外适配：关闭忙时等待时，快速选号会被刚准入的同一账号请求间隔阻挡。
  `prepare_attempt` 取退避与本次尝试剩余间隔的较大值，不占槽、不入队、不跳过
  `account/selection.rs` 和 Redis 的实时原子准入。间隔放不下且原退避仍可容纳时，
  仅可使用已授权的换号预留，沿用代理排除和固定归属；已开启等待的请求仍用原队列。
  这不是账户忙时自动打开排队，也不保证在其他请求竞争后必定取得同一账号。
- 显式 IPv6 是本地特有路径。`transport/client.rs::http_send_error` 不再将已进入
  TLS 的类型化握手错误改写为 `local_egress_unavailable`；保留原始错误供共享
  `transient_http_connect` 和诊断链分类。未识别为 TLS 的本地建连错误仍走出口映射。
  不改绑定策略、地址族、CA 或证书校验。

## 官方增量初次验证（复查修复前）

- 指定隔离主机、Linux 原生 TLS、合成账号和回环服务。旧版 `req_connect` 首次退避
  为 570ms；握手重置已报告 `tcp_reset`，但 `replay_is_safe()` 为假。EOF、告警和
  100ms 剩余预算对照通过。
- 更新后 Core 16 项、OpenAI 10 项定向通过，覆盖 `connection_backoff_doubles_from_200ms_with_ten_percent_jitter`、
  `native_handshake_reset_retries_same_account_without_excluding_the_proxy`、`connection_recovery_*`、
  `refused_connections_respect_the_same_rotation_limit_over_http_and_websocket` 及业务退避、取消和截止。
  握手重置验证到 Provider 的恢复指令；真实 Provider 与 Core 联合换号使用回环拒连场景。
- 另在 `gateway-core/tests/engine/coordinator.rs` 添加
  `connection_recovery_releases_lease_and_stops_on_cancel_or_deadline`，分别验证取消和请求截止。
  首次断言混淆单次失败和请求终态，按官方中断规则修正后，两条路径均证实退避前已释放租约、
  仅调用一次 Provider、未交付且只结算一次，发送记录依次为 `NotSent`、`Ambiguous`。
- 两包全特性测试按最终四个程序的用例清单逐项核对：Core 7 + 638，OpenAI 123 + 1474，
  共 2242 项通过，0 忽略。新增中断用例后重跑 Core 集成测试，其他三个程序沿用未变更的
  通过记录。工作区 Rust 格式和两包全目标、全特性 Clippy（拒绝警告）通过。
  两个生产文件均通过官方增量反向应用检查，反向应用后与本地基线仅有注释差异。
- 不连接真实账号或生产服务，未验证线上故障分布、其他平台 TLS 实现或线上延迟。

## 复查修复

官方起始树已限制首次建连后的退避和选号时长，属于本地漏接。本地关闭排队的快速
准入、显式 IPv6 出口及保留原始失败的错误合同则需单独适配。上节反向补丁核对仅
指初次接入，不包含本节的调整。复查均在指定隔离主机使用合成账号与回环服务。

| 复现与归因 | 修复与回归依据 |
| --- | --- |
| 关闭忙时等待，350ms 账号间隔超过首次退避，原先只试 A；31s 间隔也用不到就绪的 B。 | `selection_retry/connection.rs` 的 `connection_recovery_honors_own_interval_without_enabling_queueing` 和 `connection_recovery_unreachable_interval_still_allows_a_ready_spare` 经真实 Core 与 Provider、模拟租约，分别检查 A/A/B/B 和 A/B，无排队、无残留占槽。间隔从取得租约后的尝试起点保守估算，可能比存储实际准入稍晚。 |
| 显式 IPv6 握手重置和致命告警都误走 A/B，不可信证书虽被拒绝却丢失禁重试标记。 | `connection_recovery_bound_ipv6_reset_retries_before_rotating` 在 Linux 检查重置回到 A/A/B/B 且不排除代理；`connection_recovery_bound_ipv6_alert_does_not_rotate` 只试 A。`untrusted_certificate_never_requests_recovery` 同时验证默认出口和显式 IPv6。 |
| 30s 启动窗口仅余 100ms，恢复选号可等到队列超时；准备阶段将本地耗尽标记作为 `Timeout` 覆盖实际 `Transport`。 | `connection_recovery_bounds_{chat,responses}_selection_and_releases_waiters` 用相互独立的模拟时钟检查 60s 队列被提前中断、释放等待且不增加建连次数。`connection_recovery_preserves_original_failure_*` 核对准备与冷流均保留原错误、禁止再次重试并仅结算一次。 |
| 首版修复中，100ms 请求截止配合 350ms 间隔提前返回原错误，准备阶段也未将保留错误标为禁重试。 | 原退避本身就超过请求窗口时，仍由更早的请求截止中断。`connection_recovery_releases_lease_and_stops_on_cancel_or_deadline` 对 50ms 和 350ms 分别检查取消和请求截止。原错误断言在两个阶段都检查禁重试标记。 |

本地与官方错误出口的差异：官方在恢复选号超时时直接生成未发送的超时错误；本地
使用已有的类型化耗尽标记。仅当未发送、尚可重放且已有同号建连失败时才恢复该失败，
避免将本地等待误计为上游超时。没有符合条件的原错误时，不凭错误文本推断原因。

### 复查验证范围

- 修复后首轮定向 Core 14 项、OpenAI 22 项通过。补齐请求截止与禁重试标记的反例并
  修正后，重新运行两包全特性测试。按四个测试程序的 `--list` 与日志逐项比对：
  `gateway-core` 7 + 639，`provider-openai` 123 + 1480，共 2249 项通过，
  0 忽略、0 缺失。包含固定归属、无换号预算、禁止重放、HTTP 与 WS 拒连、
  不可达代理在新请求中重新参与选择、质检独立间隔等待、显式 IPv6 不可用时禁止降级。
  工作区 Rust 格式检查和两包全目标、全特性 Clippy（拒绝警告）通过。
- 联合回归使用模拟租约和真实回环连接。另用隔离 Redis 执行 `gateway-store` 的
  `redis::credential_leases` 及容量等待定向用例，20 项通过，覆盖原子间隔准入、
  跨池共享、排队提升、取消清理与租约释放。这不代表完整的 Provider 到 Redis
  请求链。本轮未连接真实账号、生产服务或外网上游，未复跑 PostgreSQL、网关 API
  端到端、前端或其他平台 TLS。
