# Responses 换号时的会话标识隔离

官方 `ae9d09604c081c6cc268991b87d1e188b3648615` 到
`ee26bd9340f68cafbdb9d64637f27f62ecd911fc` 为单笔修复，涉及四个实现文件、三个测试文件和两份文档。
NewCPR 基线 `codex/upstream-v3660` 的 `b9d6c4ac2a9d3e652cb05cca1af6566381049c0f`，
与本地跟踪的 `origin/main` 共同基线为 `12f649fbe720eb5ea2baf9bdaf3ede383d2653f3`。
未连接生产环境核实部署版本。此项是官方后续修改，不是上轮漏接。

## 行为对照

| 范围 | 接入位置与边界 |
| --- | --- |
| 换号判定 | 保留 OpenAI `provider/mod.rs` 的账号、工作区归属及亲和判定。只有 `Different` 标记本次 `CodexResponsesRequest`，同账号或归属未知不省略标识。原生续接归属不符时仍要求重放，不因省略字段而获得续接资格。 |
| 请求副本 | 官方 `transport/request.rs` 对应本地 `transport/request/mod.rs`。清理协议头、正文、客户端和轮次元数据及 WS 镜像；请求 ID 与会话、线程或窗口 ID 同值时移除该副本，保留独立请求 ID 和显式缓存键。普通业务输入及真实工具结果不递归处理。 |
| HTTP 和 WS | 官方 `client/stream.rs` 的共用投影在本地由 `client_sse.rs` 分别调用 `project_response_body` 和 `project_response_copy`。`correlation.rs` 只在已识别的自动 Git 快照移除 `sessionId` 和 `threadId`，保留消息编号、路径和既有大小限制。 |
| QX 兼容 | `headers.rs` 最后调用 `qx_application::apply_response_headers`。换号当次跳过重建兼容头，复用已有映射处理独立请求 ID 或网关回退值、父线程及轮次头。正文 `conversation_id` 仍按原规则映射。非换号时仍使用原有映射，不改设置项。 |
| WS 复用 | `client_sse.rs` 的 `websocket_connection_profile` 使用实际握手头，省略编号的握手与正常握手分开匹配。`websocket_pool_key` 仍按本地会话、账号、Client Key、安装身份和出口区分连接，精确续接仍检查原连接归属。 |
| 本地边界 | `lib.rs` 初始化的会话身份在选号前固定本地会话键。保存的身份种子、代理归属、缓存键、安装身份及连接池的本地所有权不依赖这次省略的出站头。独立 Images、Search、compact、Live 不走该换号清理。未调整调度、代理、隐私规则、前端、依赖或数据库。 |

## 验证

OVH 六核隔离环境使用断网容器、临时 PostgreSQL 和 Redis 及模拟上游。
先仅同步测试，在旧实现上复现 HTTP、WS、独立请求 ID、自动上下文和额度换号五项失败；
归属未知的对照用例通过。官方测试中的共享指针适配为本仓的借用调用，父线程头按本仓入口显式提供。
原先手工种入亲和绑定的用例改为消费三次完整响应，验证 A、B、B 只在第二次省略会话信息。
原有跨账号但无前次归属的测试更名为 `client_key_correlation_is_stable_without_a_known_previous_owner`，
保留跨传输和客户端身份透传的断言。新增的 `account_switch_omits_session_fields_from_turn_metadata_and_desktop_git`
同时检查 HTTP 和 WS。未使用真实用户请求。

修复后原样重跑上述六项，6 通过、0 失败、0 忽略。两条传输的 `account_isolation` 用例还检查
QX 兼容别名和工具结果中的同名业务字段；`cross_account_scope_removes_only_account_bound_body_fields`
检查独立请求 ID；`affinity_quota_switch_should_clear_old_turn_state_without_a_provider_state_owner`
检查额度耗尽后换号、显式缓存键稳定及下一次请求恢复。

后端 `cargo test --offline --locked --no-fail-fast -j1 --workspace --lib --test main` 首轮
5526 通过、1 失败、1 默认忽略。SSH 中途断开，原测试进程继续执行，按远端完整日志中未过滤的
测试组统计，未重复计入子进程。唯一失败 `installation_alias_shape_keeps_account_fingerprint_routing_and_cache`
单独重跑复现：本地 `request_alignment::capture` 对换号请求也强制读取 `session_id` 兼容头。
该用例未提供显式会话信息，旧头来自 QX 回填，与本次换号规则冲突。只修改共享测试断言：
同账号必须有非空会话、线程、窗口头及一致的兼容别名，换号则要求这些头及 `conversation_id`
兼容头均缺席。两种情况都检查认证、账号、请求 ID、安装身份和原有路由、缓存及本地状态。

调整断言后在相同环境复跑 `request_alignment` 全部 8 项和上述 6 项，14/14 通过。
首轮后运行代码未改，合并两轮结果去重后 5527 项通过，无未解决失败；未重跑整个工作区。
默认忽略的 `gateway-host` 用例 `official_kernel_relays_reloads_rejects_and_stops` 依赖联网下载
Mihomo 内核，未执行。最终 Rust 源码与测试机按内容比对一致，rustfmt 和
`cargo clippy --offline --locked --workspace --all-targets --all-features -- -D warnings` 通过。
