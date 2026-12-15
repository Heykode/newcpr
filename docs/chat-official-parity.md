# Chat 官方接入记录

## 当前来源与边界

官方 `01917fde` 新增 Codex OAuth 上游 WebSocket 的 Chat JSON/SSE 增量续接，见[第十二轮合并记录](upstream-v3641-round12-native-parity.md)。客户端仍须提交完整 `messages`，不能用连接内优化替代客户端历史。

官方 `b13f2141f8dff9cd119afb57164a40e6713eadef` 的流式首角色帧修复见[第十轮合并记录](upstream-v3641-round10-native-parity.md)。首次 v3.57.0 接入来源为 `db22550e6172e7a3537eb53441ae9ce73bc50cd5`，旧 v3.35.1 转换器及验收记录保存在 Git 历史，不能继续作为当前拒绝字段或转换时机的要求。

rc.5 固定目标 `6159837a9005768c891c629f287c6a12c6bd3090` 更新匿名工具结果规则，后续 `66a9e479` 修复工具历史。现行配对与拒绝规则见[Chat 兼容边界](api.md#chat-兼容边界)。

`Chat HTTP -> 原始 Chat 路由 -> Provider/账号选择 -> 目标协议转换 -> 上游 -> Chat wire -> API JSON/SSE`。
Codex 和 xAI 目标是 Responses，AGY 是 GenAI。纯 Messages 转换 helper 不代表接入上游 API Key 账号或让 OAuth 支持 Messages。

## 真实调用路径与差异

| 官方职责 | NewCPR 落点与保留差异 |
| --- | --- |
| 公共 Chat 校验、工具、结果 | `gateway-protocol/src/chat_completions/`；仅适配本地 usage 字段名和格式 |
| API 入站 | `gateway-api/src/openai/chat/mod.rs`；鉴权、解压、原始模型及 session_context 进入既有 Core |
| 选号后转换 | `providers/openai/src/provider/chat.rs`、`providers/xai/src/provider/chat/`、`providers/antigravity/src/provider/chat.rs` |
| 连接内历史 | OpenAI `provider/mod.rs` 按转换前的协议标记请求；`transport/client_sse.rs` 仅在独占上游 WS 时对出站副本匹配。Chat 与 Responses 不共享历史，未命中则发送完整输入 |
| 执行和结算 | 本地 ExecutionSession/Redis 准入，保留身份、出口、严格亲和与费用；Excel/托管 State 已退役，没有插件执行器 |
| 跨尝试身份 | `ResponseExecutionSession` 从 `NewModelRequest.started_at` 传递同一入口时间，三平台复用 `ChatIdentity::from_request`，不以重试时间重建身份 |
| 流式前导 | 仅 Codex 流式转换器确认单独角色帧。`ProviderStream` 要求原事件可重放、非终态且一对一；`ChatEncoder` 去除重试补发的角色帧，不吞实际输出 |
| 交付校验 | `openai/chat/delivery.rs` 的 ChatDeliveryValidator 与 gateway-protocol 的 ChatAccumulator，经 `openai/encoding.rs` 对真实帧执行；首块、finish、usage、DONE 和尾部错误均校验 |
| 取消与保活 | 公共交付 owner 等待同一任务；15 秒初始保活不代表业务成功，断开只取消并收尾一次 |
| 原生 Responses | 保留原始交付与本地恢复合同，不使用 Chat 累加器 |

Codex 显式会话和可信补充提示在选号前以原租户命名空间参与 strict/preferred/relaxed；观测与实际选号读取同一身份。这不创建原生 response/WS 续接归属。无显式会话时仍使用原账号调度与目标请求自身的缓存提示，不推断额外持久账号绑定。

## 验证与限制

按层维护官方转换正反例、Provider 实际 loopback HTTP、API 交付/取消/结算和原生 Responses 防回退。旧 API 测试直接注入 Responses 帧的夹具已迁移：转换断言归协议/Provider，API 接收 Chat wire。没有通过删除错误断言或恢复旧转换器来通过测试。

首次接入时发现并用先失败、后通过回归验证了显式亲和漏接和交付校验漏接。当时完整结果、真实 PostgreSQL/Redis、浏览器证据与未执行的真实付费上游边界记录在 [v3.57.0 合并记录](upstream-v3570-native-parity.md)；rc.5 增量验证见[对应差异账](upstream-v3621-rc5-native-parity.md)。模拟上游通过不证明生产账号权限或上游额度扣减。
