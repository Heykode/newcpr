# Codex HTTP 历史增量接入记录

## 固定范围

- 上次官方基线：`3078dd999322b148caaa0135e317157108aa8623`。
- 本次官方目标：`d185a639a98a57328d0e623d8c0284bc8293c7c1`，单提交、14 个文件，官方版本仍为 3.61.0，无关联 PR。
- 本地实施基线：`967e2e4678ceb631ac92e8079f98c59cfa45a9dd`，包含尚未发布的 Google 资料与 RT 导入功能。
- 最近一次只读核实的生产源码为 `6628cfacb42e0126fdf3a6dd74f4ba822b518c71`；本次只接入源码，不切换生产。
- 范围为 Codex OAuth 普通 HTTP/SSE 的池化上游 WebSocket 增量发送；无前端、依赖或数据库迁移变更。

## 行为与实际调用路径

1. 生产 `lib.rs` 通过 `config.session_identity()` 加载持久会话锚点，再构造 Provider。`CodexProvider::execute` 继续以已鉴权的 Client Key 覆盖协议适配器携带的身份；本地已有同等赋值，不重复添加。
2. `client_sse::prepare_response_transport_inner` 先保留完整请求，再构造实际出站副本。取得物理连接的独占租约后，按官方条件调用 `PreparedWebSocket::prepare_http_history`。
3. `WebSocketContinuationState` 原样采用官方实现：模型、工具、指令及未知请求属性（除 input/client_metadata）与下游 Key 共同参与前缀摘要；只匹配上一轮已完成的输入和输出，有新增输入才裁剪并附带 response ID。
4. `exchange::reducer` 对本地已解析的每个事件调用 `observe`；保留现有多文档解析、错误额度及创建事件归属，不增加第二次 JSON 解析。完整终态优先，缺项、乱序或 incomplete 使历史摘要失效。
5. `client_sse` 的发送时间、最终帧大小检查和证据记录仍在真实编码处。审计的传输/回退分类使用原请求，payload 使用实际裁剪后的副本。
6. HTTP 大包回退继续接收完整原请求；自动增量产生的 response ID 不写入 Provider 原请求，因此不把某条连接的增量交给替代账号。其他重试、错误分类和客户端交付沿用既有合同。

## 官方逐文件核销

以下路径均省略 `backend/crates/providers/openai/` 前缀，文档除外。

| 官方文件 | 本地处理 |
| --- | --- |
| `src/provider/mod.rs` | 已有权威下游 Key 赋值，实际 Provider 回归验证，无重复改动 |
| `src/transport/client/stream.rs` | 接入本地 `src/transport/client_sse.rs`；保留真实出口、时间、审计与大小回退位置 |
| `src/transport/protocol/responses.rs` | 更新身份字段用途说明 |
| `src/transport/websocket/continuation.rs` | 原样加入官方历史状态与摘要算法 |
| `src/transport/websocket/coordinator.rs` | 加入独占租约后的历史准备；保留本地建连预算及取消合同 |
| `src/transport/websocket/exchange/reducer.rs` | 将旧 completed-ID 更新替换为完整事件观察 |
| `src/transport/websocket/exchange/stream.rs` | 使用新状态类型，交付和回收逻辑保持原实现 |
| `src/transport/websocket/mod.rs` | 注册新模块 |
| `src/transport/websocket/pool/mod.rs` | 移除旧状态导出 |
| `src/transport/websocket/pool/state.rs` | 替换旧类型引用，限制状态可见范围；不覆盖本地池键隔离 |
| `tests/transport/websocket/continuation.rs` | 移植官方九轮报文测试；换 Key 时本地新建物理连接，按本地合同适配服务端夹具 |
| `tests/transport/websocket/mod.rs` | 注册新测试 |
| `docs/api.md` | 纳入普通 SSE 完整历史的自动增量条件与旁路合同 |
| `docs/architecture.md` | 纳入摘要随物理连接回收、原请求用于安全回退的合同 |

本地附加接入：`pool/tests.rs` 和 `pool/lifecycle_tests.rs` 改用新事件状态构造夹具；
`tests/provider/contract/privacy.rs` 验证真实 Provider 鉴权身份、隐私和原生 WS 路径（该轻量夹具无生产身份服务，使用既有归属会话元数据建立稳定连接）；
更新现有 WS 规范及未发布版本说明。

## 保留差异与排除

- 本地只有原生 Codex 的此客户端，因此不移植官方上游 API Key 协议及插件 payload 判定；不会引入相应账号、管理或执行能力。
- 下游 Client Key 是网关鉴权身份，不属于排除的上游 API Key 功能。既有池键还隔离账号、出口、凭据/连接画像和真实下游连接；历史摘要不能绕过这些隔离。
- 保留按账号 WS opening 名额、建好/失败/取消释放及空闲回收；不改独立请求并发、代理物理连接许可、会话选择和 Strict 路由。
- 隐私规则、原生下游 WS、显式 previous-response 续接、非流式、预热和非池化连接按官方条件旁路；不扩大功能适用范围。
- 只存摘要、项数和 ID，不恢复 Excel/BPS 或托管 State，不保存完整 transcript，不改 Gemini/Grok 链路。

## 验证

验证使用用户批准的远程隔离主机，全部上游请求为回环模拟。

- 旧代码加官方九轮测试：第二轮缺少自动 `previous_response_id`，按预期失败，证明覆盖新增能力。
- 新增 4 项回归通过：官方九轮实际 WS、10 类配置/协议边界、增量上传后 1009 的完整 HTTP 回退、Provider 正常/隐私/原生 WS 三种入口；同时断言原请求保持完整。
- `provider-openai --lib` 118 项、集成 `transport::` 595 项、`provider::contract::` 368 项全部通过（共 1081 项，已包含上述新增用例）。覆盖按账号 opening、池生命周期、出口、旧续接、取消、错误恢复、Chat 及隐私合同。
- 变更 Rust 文件格式检查、`provider-openai --all-targets --all-features` Clippy 和应用架构 14 项通过。Clippy 指出的测试无界编号循环改用独立连接 UUID 后，重新验证对应 Provider 用例通过；未改运行时代码或放宽断言。
- 开启隔离测试进程的 WS 审计后重新执行官方九轮用例：9 个文件全部保留 `new_chain` 和允许回退的原请求分类，3 个实际增量帧带续接标记，input 仍为脱敏占位符；实际输入内容由回环报文断言验证。
- 提交前核对 19 个变更文件与远程验证快照的 SHA-256 一致，并对精确暂存内容执行隐私检查；发布前另行扫描完整可达历史。
- 未验证真实上游延迟、费用或生产负载，不作相应提升承诺。

## 提交前复查

- 逐项核销官方 14 个文件及本地接入调用者，未发现尚未接入的适用改动。
- 非适用请求会清空连接历史摘要；显式续接先校验物理连接归属，再进入请求处理。失败、取消、缺少终态及终态尾帧继续销毁连接；中断响应使摘要失效，不复用未完成输出。
- 检查增量后的最终编码、大小预检、1009 回退及既有安全恢复：自动生成的续接 ID 不回写原请求，不会把某条连接的增量输入交给替代连接或账号。
- 本次只替换连接续接状态及接入历史准备，不改账号请求并发、按账号 opening 配额、出口与 Key 隔离，也不修改 Gemini/Grok 请求实现。
- 复查未发现需新增修复的问题；复用上述已通过的远程验证，不将模拟回归等同于真实上游或生产负载验证。
