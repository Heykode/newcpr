# 官方 3.66.0 视频与 Live 合并记录

NewCPR 源码基线为 `ed50fe6150152b91085b98e1164f1cde828c8324`。
官方从 `f19b3c6b37fbbabc66afac32de264c6ed2e6a863` 到
`b117a55cd53095b3299a6f1c6888917b58aa8e7e`，按固定文件树核对 7 笔提交、45 条路径。
本次只涉及源码和验证，没有连接生产环境核验运行版本。

## 接入与差异

| 官方提交 | NewCPR 落点与行为 |
| --- | --- |
| `fd77cb0` | Core `provider_ports` 增加不透明资源存储，`routing/snapshot` 提供当前会话 TTL。Store `redis/provider_session_affinity` 原子创建、触碰、替换、删除、认领、续租与释放。OpenAI `provider/resources` 和 `provider/live` 在交付可解析的 Location 前写入归属。`gateway-core/live` 和 `gateway-api/openai/live/websocket` 在租约丢失时取消中继，正常关闭先释放占用。 |
| `4e0bf65` | `gateway-api/openai/{router,video}` 经 Bearer 鉴权、本地控制消息和 `start_provider_endpoint` 接入创建、确认、工具调用。`gateway-protocol/openai` 定义工具与协议版本。OpenAI `provider/{mod,video,execution}` 负责文件归属、权限、发送前复验与响应回写。`credential/{affinity,selector,scheduling_projection}` 接入会话亲和、模型权限和固定账号。`transport/{correlation,client_json,client_video}` 处理局部标识映射、握手及 JSON 或 SSE 交付。 |
| `031d140` | 两处上游开发指南并入本仓 [后端质量规范](../.trellis/spec/backend/quality-guidelines.md#transparent-forwarding)，要求验证未知扩展抵达对端并逐项说明改写依据。 |
| `758378e` | 文件请求头、透传和默认画像、MCP 客户端版本协商、会话头过滤、交互取消和结束清理随最终版传输实现接入。 |
| `6481662`、`a20ef9d` | 官方版本从 `3.66.0-rc.4` 转正式，四个通道指向 `3.66.0`。核对发行说明，保留 NewCPR 自有版本、发布源与通道，未执行发布。 |
| `b117a55` | 官方 README 赞助商介绍和图片只服务官方站点，不引入本仓。 |

本地 `provider/compact` 与 Images、Search 共用 `JsonTarget::Native`，视频使用独立分支。
NewCPR 的账号池只接受 OAuth，视频按模型或未识别模型权限核对，不套用 Images 和 Live 的 Free 限制。
文件确认及读取不能换号，遇到矛盾的固定账号约束时拒绝发送。账号变更后复核 OAuth 用户和工作区摘要。
Live 保留本仓账号出口、FedRAMP、凭据重读及安装身份，Redis 不存安装种子。
升级前仅存在于旧进程的通话登记无法迁移。共享存储故障时拒绝使用资源，已发送后的归属写入失败禁止重放。
视频文件直传使用客户端网络，控制面请求使用账号业务出口。具体调用见 [视频直传与读取](api.md#视频直传与读取)。

### 本仓出口与关闭顺序

- 官方在统一的 `AccountConstraints` 中检查文件归属。本仓即时与等待选号共用 `pinned_account`，文件确认和工具调用只允许创建账号，队满或超时不触发换号。文件归属中的创建会话摘要只用于业务出口和隐私化名，不参与后续选号。
- 官方 `transport/client/json` 的工具调用在隐私规则前返回。本仓在握手前执行显式规则，拒绝改变已授权的调用身份、文件引用和工具路由。无正文改写时仍发送原始字节。
- `video_confirmation_reuses_the_creation_session_for_managed_egress` 检查创建、确认、MCP 握手、工具调用、交互取消和清理都抵达模拟代理，直连目标未收到请求。没有可信会话时仍使用临时绑定。跨实例、节点失效或绑定过期后不保证同一公网 IP。
- Live 引导、事件连接与挂断读取当前业务出口，沿用引导的会话摘要，事件中继持有代理租约。账号路由标记在应用出口之后设置。模拟凭据刷新与真实存储一致，保留代理来源。正常关闭等待 `relay.close(None).await` 释放占用，并发占用仍拒绝。

未引入插件运行时、上游 API Key 账号、SIWC 或已退役的 Excel、BPS 和托管 State 功能。
下游 Client Key、原生调度及本仓管理功能保留。无前端、依赖、子模块或数据库迁移变更。

## 验证范围

- `gateway-store/tests/redis/provider_session_affinity` 用真实 Redis 验证跨实例排他、旧令牌隔离、确认保留到期时间与过期记录保护。
- `providers/openai/tests/provider/live` 和 `gateway-api/tests/openai/live/websocket` 覆盖跨实例重连、权限收回、画像与出口、关闭顺序和阻塞期间租约丢失。
- `gateway-api/tests/openai/video`、`providers/openai/tests/provider/video` 覆盖三条路由、受限工具、请求头、模型与会话选号、满载、过期、越权、重复文件 ID 和扩展字段保留。测试使用本仓 Provider 初始化与模拟上游。
- `providers/{xai,antigravity}` 更新测试端口以符合 Core 合同，不增加生产视频能力。API 架构清单登记新增源码与测试。

在六核测试机的隔离容器内运行，使用临时 PostgreSQL 和 Redis。下表为首次合并时的单元测试及 `tests/main.rs` 通过数，不重复计算子进程和定向复测。

| 包 | 单元测试 | 集成测试 |
| --- | ---: | ---: |
| `gateway-api` | 2 | 727 |
| `gateway-core` | 7 | 656 |
| `gateway-store` | 12 | 820 |
| `provider-openai` | 117 | 1535 |
| `gateway-protocol` | 0 | 219 |
| `provider-xai` | 4 | 365 |
| `provider-antigravity` | 0 | 175 |
| `codex-proxy-rs` | 0 | 62 |
| 合计 | 142 | 4559 |

共通过 4701 项，包含网关应用层的架构、依赖和启动检查。
首轮 OpenAI 回归期间，同名测试程序被并行构建替换，子进程重新启动时报文件不存在。停止并行重建并更新 Live 关闭断言后，单独使用最终程序完整复跑，未过滤或跳过用例。
七个受影响包均通过 `clippy --all-targets --all-features --no-deps -- -D warnings`。
上游由本地回环服务模拟，未访问生产服务，未执行真实视频上传或语音通话。

### 复查修复验证

修复前在六核隔离环境复现 5 项失败，覆盖视频排队误选其他账号、上传确认缺少隐私会话、MCP 跳过隐私规则、Live 缺少托管池时未拦截、事件连接丢失账号路由头。
修复后增加队满、超时、取消、通话中途切换至不可用代理池及中继租约释放断言。`provider-openai` 完整复跑通过 117 项单元测试和 1540 项集成测试，无过滤或跳过。该包全部目标和特性通过严格 Clippy 检查。本轮结果单独统计，不与首次合并重复累加。
