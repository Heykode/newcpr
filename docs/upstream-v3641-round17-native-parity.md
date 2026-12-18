# 官方 3.67.0 大请求发送优化

官方 `ee26bd9340f68cafbdb9d64637f27f62ecd911fc` 到
`886aff35b546ec9e4a405ce9611882ebeb0b2c40`，共三笔提交、十二个文件。
GitHub 未返回关联 PR。NewCPR 分支 `codex/upstream-v3660` 的起点为
`b8116e4f944d8aa0ed8828f088caf7188de11233`，与本地跟踪的 `origin/main`
共同基线为 `12f649fbe720eb5ea2baf9bdaf3ede383d2653f3`。未连接生产环境核实部署版本。

## 变更对照

| 官方提交 | 本地接入与边界 |
| --- | --- |
| `e789f5feaa32f0d1069a60f7c230da8829929967` | 在 OpenAI Provider 的 HTTP 编码和 WS 组帧中共用正文恢复逻辑，WS 上传直接消费已编码帧。同步混合工具结果与压缩取消测试。 |
| `44bca54e3df080ab5fe4b9e163ae390a032db475` | `tests/transport/latency.rs` 先确认回环服务端收到 WS 握手，再按池配置推进虚拟时钟。冷回退读取完整 POST 并解压验证正文；池关闭仍检查真实套接字 EOF 和关闭期限。生产建连预算和回退条件不变。 |
| `886aff35b546ec9e4a405ce9611882ebeb0b2c40` | 仅更新官方发行说明和版本。调度提示、`originator`、明确失效的刷新令牌及管理端错误映射见[第十五轮](upstream-v3641-round15-native-parity.md)，换号隔离见[第十六轮](upstream-v3641-round16-native-parity.md)。不覆盖 NewCPR 的 `3.72.0`、发行源或通道。 |

## 实际调用

- `provider/execution.rs::create_response_attempt` 在取消和截止时间约束下把同一个可变请求交给
  `client_sse.rs::create_response_stream_with_pool_account`。选路前检查账号和出口，发送前再次检查。
  HTTP 直发、建连回退和允许的超限回退经 `http_stream_with_metrics`；额度预热从
  `credential/quota/mod.rs` 直接进入 `create_response_stream_http_sse`，仍消费 SSE 终态。
  外层保留会话代理租约，直至响应流释放。
- 官方 `client/projection.rs` 对应 `transport/client_projection.rs`。`BodyProjection` 以原位占位
  保留字段顺序，复用 `input`、`tools`、`instructions`。识别出自动 Git 上下文或无法安全解析时
  为 `input` 保留副本；有隐私策略或开启 WS 审计时为相应发送路径保留完整副本。
  `normalize_codex_outbound_input` 只备份实际改写的输入项。WS 先取回发送部分，再按下标
  还原改写项，最后拼回历史前缀；错误返回和取消也经过相同的析构路径。
- 官方 `client/stream.rs` 对应 `client_sse.rs`。HTTP 在移出字段前从完整请求生成头，
  `send_response_http_sse` 保留 `fast` 映射、强制上游 SSE、仅缺省时补 `store=false`、
  QX 身份映射和换号隔离、隐私改写与对象校验。诊断使用实际出站正文，在异步压缩前归还
  原始字段。Guardian 采样请求仍不压缩，其他请求继续用 zstd。
- WS 的 `websocket/{handshake,model,coordinator}.rs` 和池化发送入口共用 `Utf8Bytes`，
  `payload_text()` 仍返回 `&str`，上传前记录实际字节数和能否重建连接。上传直接将帧交给
  `PumpedWebSocket::upload`，复用锁定的 tungstenite 依赖。保留发送前失败和发送后状态不明
  的区分、代理反馈和连接释放。公告超限及首条响应文本前的 1009 仍按续接要求判断，
  精确续接不能改用 HTTP，显式 WS 预热不能降级；允许回退的请求使用完整历史。
- 官方 `transport/outbound.rs` 改动仅为插件改写后的帧提供字节转换；本仓无该执行器，
  不引入插件或上游 API Key 账号。独立 JSON、Live、视频和中断控制消息不属于本次改动。
  未改调度、账号绑定、代理策略、前端、数据库和发布配置。

## 验证

OVH 六核隔离环境使用断网容器、锁定依赖、测试专用 PostgreSQL、Redis 和模拟上游。
先只同步测试，旧实现在四项对照中全部通过。本次是减少复制和消除测试时钟竞争，
不是已复现的线上请求丢失。更新实现后原样复跑四项，另加两项历史续接回归，六项全部通过：

| 用例 | 检查内容 |
| --- | --- |
| `queued_compression_yields_to_cancellation_and_releases_capacity` | 直接复用同一可变请求，排队时取消不发送；取消和重试后原文逐字节不变。重试解压后核对完整 JSON、工具、扩展、缓存断点、`fast` 转换与 `store` 缺省值。 |
| `cache_breakpoints_are_omitted_only_at_codex_oauth_input_boundaries` | HTTP 和 WS 均保留工具输出里的混合文本、图片、业务扩展及工具定义，只移除指定层次的缓存断点。 |
| `cold_websocket_should_fall_back_without_recording_a_successful_connect`、`pool_shutdown_should_cancel_and_join_a_background_websocket_opening` | 回退正文保留指令和输入，未泄漏 WS 专用时间戳；未建成的连接不记成功，池关闭后后台握手释放。 |
| `http_history_follows_completed_output_on_its_own_connection`、`http_history_incremental_upload_keeps_full_input_for_http_size_fallback` | 核对实际增量帧、原文和诊断；1009 后的 HTTP 正文包含完整历史，不带临时续接 ID。 |

后端 `cargo test --offline --locked --no-fail-fast -j1 --workspace --lib --test main`
按 `transport::`、`provider::`、`credential::`、`architecture::`、`openai::responses::`
筛选，四线程执行，2237 项通过。对同次构建的 `provider-openai` 两个测试程序使用上述过滤条件的
补集，另有 25 项单测和 67 项集成测试通过。新版去重后共 2329 项通过，0 失败、0 忽略；
其中 OpenAI Provider 单测 118/118、集成测试 1556/1556，其余为跨包定向检查。
已覆盖换号隔离、隐私改写、预热代理租约、UTF-8 大小边界、分片上传及不能重放的断连。
最终后端源码与测试机按内容比对一致，Rust 格式检查和
`cargo clippy --offline --locked -j1 --workspace --all-targets --all-features -- -D warnings` 通过。
未运行整个工作区的无过滤套件，未使用真实账号或真实上游，也未测量内存节省比例。
