# Codex Proxy RS 架构

本文说明模块职责、请求流程、状态存储和必须保持的约束。
具体 HTTP 字段见 [接口文档](api.md)，部署参数见 [部署文档](../deploy/README.md)；上游 URL、超时、
重试间隔和 UI 布局属于源码或配置，不在架构文档重复维护。

## 1. 系统定位

Codex Proxy RS 是单进程、单副本运行的多 Provider AI 网关，同时提供：

- 面向客户端的 OpenAI Responses、Chat 兼容、Anthropic Messages、GenAI、Images、standalone Search 和模型目录协议；
- 面向管理员的 `/api/admin/*` 控制面和 Vue 管理端；
- OpenAI、xAI 与 Antigravity 三个编译期 Provider；
- PostgreSQL 持久化、Redis 协调状态以及 S3/R2 数据库备份。

`/v1/chat/completions` 保留原始协议参加路由，在选中 Provider 和账号后直接转换为其原生协议，返回 Chat wire。系统不存在 Provider Instance 层，也不支持通过复制应用容器进行多副本
扩容。Client Key 限定账号分组，而不是绑定某个 Provider；一次请求的 Provider 候选由账号范围、模型
能力和运行时健康共同决定。

## 2. 运行拓扑

```mermaid
flowchart LR
  Client[API Client] --> API[gateway-api]
  Browser[Vue Admin] --> API

  API --> Core[gateway-core]
  API --> Admin[gateway-admin]

  Core --> Registry[Provider Registry]
  Admin --> Registry
  Registry --> OpenAI[provider-openai]
  Registry --> XAI[provider-xai]
  Registry --> AGY[provider-antigravity]
  AGY --> GoogleUpstream[Cloud Code / AICode]
  OpenAI --> OpenAIUpstream[OpenAI upstream]
  XAI --> XAIUpstream[xAI upstream]

  Core --> Store[gateway-store]
  Admin --> Store
  OpenAI --> Store
  XAI --> Store
  AGY --> Store
  Store --> PG[(PostgreSQL)]
  Store --> Redis[(Redis)]
  Store --> Object[(S3 / R2)]

  Host[gateway-host] -. lifecycle / workers / update .-> API
  Host -. lazy client distribution resolver .-> Admin
  Host --> StoreLinks[RG-Adguard / Microsoft CDN]
```

`backend/apps/gateway` 是唯一组合根，按 Host → Store → Provider → Core → Admin → API → Worker 的顺序
初始化具体实现。其余 crate 只暴露自己的配置、端口和 Bundle，不自行定位别的实现。

## 3. Workspace 边界

| 路径 | 责任 |
| --- | --- |
| `backend/apps/gateway` | 读取顶层配置、连接 Bundle、注册 Provider 与 Worker |
| `gateway-protocol` | 跨层共享的 OpenAI/Anthropic/GenAI wire contract、SSE 编解码与无业务 owner 的解析事实，不依赖其他 workspace crate |
| `gateway-core` | operation、canonical event、请求快照、路由、admission、attempt 协调、交付边界和计量 |
| `gateway-admin` | 管理领域、用例、Provider/Store 端口、审计语义和备份策略 |
| `gateway-api` | HTTP/WS/SSE 解码与交付、Admin wire、静态管理端；不直接访问 Store 或具体 Provider |
| `gateway-store` | PostgreSQL、Redis、S3/R2、`pg_dump` 适配器；不拥有业务策略 |
| `gateway-host` | 配置加载、日志、HTTP 生命周期、Worker 监督和系统更新 |
| `providers/openai` | Codex OAuth、账号选择、目录、额度、Responses/Images/Search transport、Chat 转换 |
| `providers/xai` | xAI OAuth session、账号选择、目录、额度和 Grok/Responses 转换 |
| `providers/antigravity` | Google OAuth、账号目录/额度/亲和、Cloud Code 和 AICode 选路、GenAI 及兼容协议转换 |
| `frontend` | Vue 管理端，仅通过 Admin API 读写状态 |

依赖方向遵守四条规则：

1. Core 仅新增对无业务 owner 的 gateway-protocol 请求事实的依赖；不依赖 HTTP 服务、数据库、Redis 或具体 Provider。
2. Provider 之间不互相依赖，也不决定跨 Provider fallback。
3. API 只调用 Core/Admin 抽象；Store 只实现端口。
4. 具体实现只在组合根相遇。

组合根的 workspace architecture tests 冻结成员清单、依赖 DAG、公开模块面、源码纪律以及生产/测试模块
镜像关系；具体行为边界由各 crate 的集成测试维护。

### 3.1 Rust 模块组织约定

后端采用目录模块的 `mod.rs` 风格；以下规则由组合根的 workspace architecture tests 扫描全部生产源码与
测试模块树：

1. crate root 作为顶层门面，声明模块并暴露该 crate 的配置、Bundle、端口或稳定领域合同；目录节点使用
   `目录/mod.rs`，叶子模块使用 `名称.rs`，不混用 `名称.rs` 与 `名称/` 两套入口。
2. 生产源码不使用内联 `mod name { ... }`、`#[path]` 或 `include!` 隐藏文件归属。`lib.rs` 和各级
   `mod.rs` 是模块门面，负责声明子模块、选择性 re-export 与少量同层协调。
3. 子模块默认私有；只有真实的跨 crate 生产合同才能使用 `pub`。adapter/provider 的公开根模块由
   allowlist 冻结，变更必须同步完成边界审计，不能为测试或兼容路径创建第二 owner。
4. owner 级依赖保持单向。两个模块互相引用时，应把共享值对象、端口或生命周期能力提升到共同 owner，
   不能依靠同一 crate 内可见性掩盖循环边界。
5. 每个 crate 的 `src/` 与 `tests/` 平级，行为测试默认不放在生产源码中。`tests/` 镜像 `src/` 的模块目录形态：例如
   `src/foo/mod.rs` 对应 `tests/foo/mod.rs`，`src/foo/bar.rs` 对应 `tests/foo/bar.rs`。一个生产模块可以没有
   测试；额外场景测试必须放在最近的生产 owner 目录下。根级 `support` 及其测试夹具子模块、冻结的 crate/workspace 架构场景
   是明确例外。

官方独立排队预算由 `gateway-core::concurrency` 共同拥有；账号选择可依赖该模块，
该模块只向下依赖公共错误类型，不反向依赖 engine 或 routing。架构检查精确记录这条新依赖。

私有时钟和连接租约的白盒回归有以下精确例外，由架构检查按 crate、文件、名称和
`#[cfg(test)]` 限定；不为测试扩大生产 API，不允许 `#[path]`、`cfg_attr` 或混合生产条件：

- `gateway-core/src/runtime/account_concurrency.rs` 的私有内联 `tests` 模块，
  验证宽限期边界和重复暂停不延长截止时间。
- `gateway-host/src/handoff.rs` 的私有内联 `tests` 仅验证槽位锁与后台所有权，
  不向生产 API 暴露可重定向的控制目录。
- `providers/openai/src/transport/websocket/pool/mod.rs` 的私有 `tests`、
  `lifecycle_tests` 外置模块，验证并发预留、取消、关闭和资源释放顺序。
- `providers/openai/src/transport/websocket/coordinator.rs` 的
  `shared_opening_deadline_does_not_double_charge_account_capacity_wait` 单测，
  验证等待预算不重复扣除。

Provider计价覆盖断言位于OpenAI/xAI私有`billing/calculate.rs::tests`，xAI画像错误断言位于`admin.rs::error_tests`；它们只增加精确owner例外，不允许生产路径挂载或公开测试API。xAI 字节头的真实 HTTP 回归仅在 `transport/inference.rs::tests`，对应精确 owner 替换已删除的旧会话重放测试，不公开请求头或端点修改 API。Antigravity沿官方测试入口在测试crate中挂载私有模块，保持生产模块私有。

以上代码只在测试构建中编译。CI 同时执行库单测和 `tests/main.rs` 集成测试，
不再只运行集成测试；其他位置继续遵守原有模块纪律。

补充会话亲和不属于私有状态例外。其派生、迁移、日志脱敏及持久 `lc_` 身份回归通过公开
Provider 观测/执行接口、Store 端口和隔离初始化测试，位于
`providers/openai/tests/provider/contract/affinity.rs` 及已有合同日志测试，不在生产 `src/` 挂载测试。

较大的模块门面只负责组合和 re-export：账号 Admin HTTP 边界按 `wire`、`credentials`、`handlers`、
`presenter` 划分；Provider 执行按 continuation、stream、failure、observation 和 worker 等职责拆分；xAI
请求转换按 response、tools 与 history 拆分。各子模块之间只使用 owner 内最小可见性。

### 受管 State 生命周期

账号导入、凭据更新或重登提交成功后，通过现有账号事实通知唤醒 State 维护队列；
仍检查开关、账号状态及五账号准入，不另起绕过限制的任务。周期扫描保留为恢复与通知丢失的兜底。
采集按账号的实际套餐分类：Team/Business 及对应 self-serve 别名使用团队形状，个人套餐使用个人形状。

OpenAI Provider 独占采集、封装校验、注入和响应观察，PostgreSQL 原子发布账号与模型的当前值及待切换值。
采集与业务调度分离：最多五个采集账号动态补位，账号内模型并发、同键去重；每个模型批次为
1、5、10、10……，每个账号与模型单批最多 10 个请求，没有总次数或整任务时限。单请求保留超时，真实认证、额度和限流事实仍生效。
持续未成功的账号会持续占用采集席位；这些异步任务共享进程资源，不是独立硬件资源。

探测复用正常请求的编码、账号身份和公共画像，独立按请求轮询 IPv6，不携带旧 State，
不申请业务并发租约，也不修改普通业务出口、粘性评分或线程/cache 编号。
首次只采集当前值，剩余十五分钟采集下一份，剩余一分钟切换；无替代值时停止对应模型的新链，
已发送请求及精确原生续写保留原有归属。WS 内部按账号、模型、版本和截止时间限制新链复用，不把版本写进缓存键。

关闭开关保留缓存及原计时。普通响应 Cookie 材料更新与身份 binding 分离。
同一已确认用户、工作区、设备及套餐的 Token 刷新、重登和重新导入，在凭据事务内保留未过期的模型 State，
不重置采集或过期时间。认证代际仍递增，旧探测、响应观察及错误写入不能影响新凭据。
身份不完整或变化时不继承；已经过期或拒绝清除的 State 不恢复。凭据错误期间保留缓存但暂停使用，
恢复后只对缺失或临近到期的模型安排采集。
新 WS 链按认证握手及 State 版本隔离，不复用旧 Token 的连接；精确续写仍按原连接所有权处理，
线程标识、提示缓存键和调度评分不变。
业务回包只做版本绑定的健康观察，不发布新 State；缺失回包头不代表失效，两次连续异常或明确拒绝触发替换/重采。
封装时间加一小时是本地寿命策略，不是上游保证。列表仅展示安全诊断元数据。

### 3.2 `gateway-core` 内部 owner

`gateway-core` 内共享事实按语义 owner 划分，不再借用 `engine` 作为通用命名空间：

| 模块 | 唯一责任 |
| --- | --- |
| `validation` | 纯值对象校验错误和文本约束，不依赖事件、执行错误或路由 |
| `identity` | Provider 身份值 `ProviderKind`，只依赖纯校验 |
| `account` | Provider 账号/credential/quota 值对象、持久化端口与请求级账号选择；`scope` 持有分组、账号目录和冻结账号范围 |
| `metering` | 标准化 Usage、金额、费用估算与费用明细；不表示账号或开票系统 |
| `upstream` | 跨 Engine、Event、Error 与 Provider 共用的 transport 名称、发送状态和不透明上游值 |
| `lifecycle` | 取消信号、连接注册与 drain 合同 |
| `engine` | attempt、发送/提交屏障、执行编排和持久化调用时序 |
| `routing` | 冻结路由事实、请求计划以及运行时快照的表示与编译 |
| `runtime` | 当前快照的发布、读取、revision 订阅与周期对账任务 |

`event` 通过 `validation` / `upstream` 使用基础值，不再依赖承载原始事件的执行错误；账号值对象和
选择策略通过 `identity` / `account::scope` 使用身份与范围，不依赖路由计划。`routing` 和 `error` 的
既有公开类型路径保留 re-export，定义与 Core 内部使用均归属上述 owner。架构测试约束这些叶子依赖。

`engine::observation` 统一维护单次响应的用量、费用、时间和响应 ID，并负责重试前清理；协调器继续
独占发送、提交、重试和终结顺序。Provider 上报费用优先于本地估算，丢弃的 attempt 不得污染最终计量。
等待账号保护反馈时若请求中断，协调器只接收已校验事件的用量和费用，不将未交付的终态当作成功。
Codex 本地计数不访问上游，不回写账号错误保护；实际发往上游的计数仍按正常调用处理。
Client Key 费用账本独立累计各次 attempt 的实际费用，不能因请求重试而清空已产生的费用或未知计费状态。

## 4. 数据面请求生命周期

```mermaid
sequenceDiagram
  participant C as Client
  participant A as API Adapter
  participant E as Core Engine
  participant P as Provider
  participant S as Store / Ops queue

  C->>A: authenticated request
  A->>E: Operation + client context
  E->>E: freeze snapshot and compile routing plan
  E->>S: enqueue request / attempt observations
  E->>S: check Key budget against recorded usage
  E->>P: one candidate, one credential, one attempt
  P-->>E: cold canonical stream + raw wire
  E->>E: enforce send and downstream commit barriers
  E-->>A: committed response stream
  A-->>C: JSON / SSE / WebSocket
  E->>S: settle charge idempotently
  E->>S: enqueue terminal observation and metering
```

请求开始时冻结 `RuntimeSnapshot`、Client Key 的账号范围及账号模型政策、模型映射、Codex 客户端最低版本、Provider
候选顺序和调度策略。
运行中的请求不再拼接新旧配置，也不在热路径查询分组关系。

Client Key 鉴权完成后，模型入口从有界请求头识别 Desktop、CLI/Core 和手机远控，使用同一
`RuntimeSnapshot` 检查独立的客户端限制和最低版本。只约束 OpenAI；混合目录过滤该平台，
生成和重试按选中平台判断，长连接每轮重查。启用仅 Codex 时不识别的客户端返回 `403`；
有最低版本要求但版本缺失、非法或过低时返回 `400`。只读共享不走模型门禁。
Responses 上传在鉴权后、读取首帧前校验编码。接收时只索引未转义长字符串的范围，
历史匹配核对完整字节后才计算并缓存摘要。逻辑会话在 Core 并发准入前检查 Redis 冻结状态，
不改变请求画像、下游密钥额度或账号保护策略。失效账号的迁移开关则由各 Provider 在选号时执行，
不改变精确续接的账号和连接归属。

核心不变量：

- 一个客户端请求对应一条 `model_requests`；attempt 是请求内事实，不建立第二张权威表。
- Provider 的一次 `execute` 只选择一个 credential 并返回一个冷流；换号、重试和 fallback 由 Core 决定。
- `not_sent`、`sent`、`ambiguous` 是单调的上游发送边界；结果不明确时不能假定上游未收到请求。
- downstream commit 是不可撤回的交付承诺。commit 后禁止换号、重试和 fallback。
- 同一会话中断读取再恢复时，保留待重试的账号和传输方式，直到 Provider 返回准备结果；
  只等待剩余退避时间，不重新消耗建连换号预算。
- Provider 标记退避参数及耗尽动作，Core 按请求冻结 `maxSameAccountRetries`（默认 3，每账号独立）。
  容量拒绝与普通可恢复服务错误共用次数，前者耗尽可换号，后者返回原错。同号业务退避消耗总路由次数，
  与建连、WS 传输恢复、OAuth 刷新及账号额度冷却分开。
- 独立 JSON 端点和 Live 通话创建的瞬时 HTTP 建连失败仅在本次未发送时按原号退避两次，计入总路由
  次数，和同账号业务错误分开计数。生成请求持有共享建连预算时，由其原有建连窗口接管。
- `maxAccountSwitches` 按相邻实际选号计故障换号。账号或模型额度耗尽、账号明确不支持目标模型可在零
  次时重选，不扣减也不重置故障次数；不是重放许可。准备、流失败和候选推进均须遵守各自的归属与发送限制。
  `request_tuning_json` 按修订号加锁保存，旧客户端未提供的新字段沿用锁内旧值，不改冻结迁移。
- 跨 Provider 只在账号范围和能力都允许，且请求尚未到达上游或已被证明可安全重放时发生。
- 可恢复观测写入失败不能替换已经确定的客户端协议结果。
- 协议层提取必需搜索事实，缓存键读取只保留原始字符串，由各调用方决定空白和隔离策略。
  Core 成功终态向当前 Provider 查询传输恢复关系，优先使用实际响应传输，没有响应观测才用准备值。
  从前次完成到本次开始的关联窗口为 `[0, 30s]`。完整重放只关联唯一匹配的续接失败，找到两条即停止匹配；
  OpenAI HTTP/SSE 成功仅关联同下游 Key、会话和 Provider 的符合条件的 WS 失败
  （上游不可用、发送状态不明、尚未承诺下游交付）。保留原始失败、质量和账务事实，不触发额外重试。

Responses 按 Provider 声明的目录完整性编译候选。全局模型映射是精确映射，未命中时模型名
原样交给候选 Provider。OpenAI 在即时和等待选号中检查该账号自己的有效目录：按账号、
credential revision、套餐取最近成功目录，已知缺少模型时排除。成功拉取或收到匹配 ETag 满一小时后后台复查；
刷新通知、失败或等待期间继续保留排除，没有同身份目录才交由上游验证。
WS 握手中的模型 ETag 只交给该连接第一次实际生成；`generate=false` 预热不消耗它，后续复用不重复确认旧 ETag。每次响应正文里的模型与 ETag 事件仍独立处理。
人工白名单显式允许目录外模型的合同保留，健康、额度、亲和、续接归属和等待预算仍生效。
账号目录持久化在 PostgreSQL，后台有界并发刷新；启动恢复和客户端目录读取不等待远端网络。
仅登录会话或设备 Cookie 更新通过专用 CAS 在同事务结转同套餐的已确认目录 revision，保留原内容和观察时间；令牌轮换或套餐不匹配不结转。内存发布按精确 revision 协调，迟到刷新不得覆盖更新的目录。
旧 Excel 合成来源不充当原生模型资格证据，不再合成 Excel 模型。
Images 与 standalone Search 是 OpenAI Provider 自有端点：两者都不参与文本模型映射，只在 Client Key
的账号范围确实包含 OpenAI 账号时生成单一 OpenAI 候选。Images 不要求模型字段；Search body 中的模型
及其他字段保持原始 bytes 并由上游解释。

OpenAI 的[视频直传与读取](api.md#视频直传与读取)、[Sound](api.md#sound-声音生成)和 [Live 通话](api.md#live-请求)同样走 Provider 自有端点。
API 处理入口鉴权、已初始化通知和 ping。Provider 负责选号、身份隔离、上游握手和分页发现，
协议层使用锁定的 rmcp 解析与生成消息。文件确认和引用操作要求原文件归属，文件字节由客户端直传。
[白名单](../backend/crates/providers/openai/src/provider/media/allowlist.rs) 与
[准入策略](../backend/crates/providers/openai/src/provider/media/policy.rs) 共同约束发现与直调。
`FrozenAccountScope` 冻结原始绑定用于历史记录，目录只聚合启用组。入口和 Provider 按本次所需的功能
逐项收窄启用组，模型资格、Fast 和重试沿用收窄后的范围。`media/discovery` 优先复用一个租约；
声音账号无视频授权时，归还首个租约再从视频组选号，分别筛选工具并合并目录。`media/request` 的上传和确认
复用连接器权限；无模型 MCP 和文件按账号范围检查，绑定模型的文件及 Live 还需模型资格。拒绝不重试。
`media/sound.rs` 处理任务归属和公共音色检查，`transport/client_video.rs` 在同一租约内先预检再调用。
创建后用资源类型和 ID 的摘要在共享 Redis 中绑定创建 Key、账号与 OAuth 身份摘要。
Store 原子比较记录版本，文件确认只更新下载地址摘要并保留准入时的到期时间。
Live 事件连接使用 30 秒独占租约，每 10 秒续租，续租和释放同时核对占用令牌，失去租约时停止中继。
文件、Sound 任务和通话不会随会话换号，归属读取失败时拒绝访问。

[语音听写](api.md#语音听写)在 API 鉴权和听写权限检查后，校验表单类型、边界和请求快照的总量限制。
Core 持有原始表单首块和可选的一次性上传流，克隆操作不复制消费权。
Provider 在选号时按 `GroupFeature::Transcription` 和 OAuth 资格收窄范围，沿用账号业务出口，
不套用 Live 的付费套餐条件，不重建表单，不将音频写入出站请求诊断。一次性上传失败时禁止自动重试；
完整消费上传流后才接受上游成功响应，保留上游正文和 `Content-Type`。

管理端在启动时注册唯一的隐私策略实现和安装种子处理方。保存、预览和运行快照共用同一编译器；
批量编辑 Client Key 在行锁内逐把合并，不能把种子写给其他平台。数据面入站和 Provider 出站
共用 `gateway_protocol::request` 的客户端凭据识别规则，透传画像不放行客户端凭据或原始安装标识。
Responses 通过 `transport/client_projection` 临时移出正文，出站结束、取消和出错时逆序恢复输入、
续接前缀、隐私及身份改写。HTTP 回退以恢复后的原请求重新投影，不叠加上一次处理。

重置卡确认由 Store 在消费事务内登记 `recovery_check_at`，Admin 复用现有检查租约，
按[复查计划](api.md#自动重置卡的周额度模式)主动读额度。Provider 只报告对应耗尽记录的周窗口是否仍待确认；
库存、独立临期和旧阈值检查不充当恢复证据。计划不凭空写回可用额度。

过载等待策略由运行设置快照冻结到路由计划。仅当 Provider 明确标记容量拒绝且上游建议等待时间
超过 `maxRetryAfterSeconds` 时才使用该策略。未超限时继续遵循上游等待建议。
Core 负责预算和可重放性，精确 WebSocket 续接由传输层暂存原连接并按最终决定归还或释放。
HTTP SSE 仅在成功终态后短暂收尾，不将迟到的结束块再次交付、计量或记入诊断。
OpenAI HTTP 和 WS 编码器针对大字符串预留尾部空间。WS 大文本在分片之间主动让出执行时间；
上传期间仍驱动入站心跳和回复，单片写入及刷新超时与接单超时独立。

## 5. Provider 与协议边界

Core 只理解 `Operation`、能力要求、Provider 候选、稳定错误和 canonical event，不读取 Provider SDK
类型。Provider 独占 credential schema、OAuth、账号选择、模型目录、额度投影和上游 transport。

内置平台共用版本化账号文件外壳，认证材料由各 Provider 严格解析。迁移 0120 只转换已知旧版
JSON 字段，不变更账号 ID、凭据 revision、轮换时间或绑定关系。凭据版本不是授权流程版本。
迁移 0121 在购入成本账本中为历史 OpenAI SIWC 主体保留空工作区键；0122 已归档并移出
这类账号，保留分组、下游 Key 绑定和历史成本。归档按敏感数据保护，不是运行时账号来源。
普通 OAuth 仍须有工作区。旧版授权文件显式声明 SIWC 时不得回退到 OAuth 令牌解析。
独立 Compact 保留模型筛选但仅走 Codex JSON。目录与请求仍须经过分组和模型权限校验。
Daybreak 在路由快照声明能力，再由当前账号的目标模型目录确认。客户端目录仅投影已发布且该密钥可见的来源。
排班只计部署时区当日的账号周额度增量。原始读数和每日进度随额度快照原子更新，排序和额度暂停仍用真实读数。

Core 将流故障的重试判断、交付屏障与单次尝试的成本记录分开。模糊发送不是安全重放证明，
只能按 Provider 明确允许的同账号传输恢复执行，不能据此普通换号重放。租约取得前重新核对账号资格，
容量等待重查不得丢失周额度、冷却、排班或请求截止约束。
OpenAI 在原额度文档及其版本校验内保存排班周读数。每次按通用周窗实际采集时间判断有效性，
不借用其他桶或整批响应的最后时间。保留的读数只供排班和管理端班次判断，不拼回额度访问或容量排序窗口。

- 原生 Codex 是透明边界。Responses 请求保留未知字段和字段顺序；SSE、WebSocket、Images 与 standalone
  Search 的业务正文按原始字节转发。canonical facts 从同一数据旁路提取，只用于路由、观测和计费。
- Responses 的业务扩展头保留原始多值字节；传输头与下游环境头分别由 `gateway-protocol/http` 分类。
  API 仅应用传输边界；环境头由 OpenAI/xAI Provider 出站过滤，Codex 会话别名单独处理。下游链路元数据和压缩协商不跨越该边界，
  上游认证、请求画像与传输字段仍由 Provider 生成；响应方向的诊断头不受请求过滤规则影响。
- xAI 原生 Responses 保留原始 wire，只提取生命周期、用量和费用，首字直接观察语义增量；Chat 从原生事件转换。续接仅保存账号/session 元数据，失效要求客户端完整历史重发。上游结构化错误的 message/code/type 可以透出，账号指纹先脱敏；已删除旧工具改写、自动密文恢复及压缩补偿。
- response ID 是不透明 UTF-8 bytes，不假设 UUID、固定长度或跨 Provider 可复用。
- 请求画像以配置为启动基线；三平台的后台OAuth、刷新、目录、额度及资料操作读取全局画像，生成请求可由下游Key覆盖。同一轮操作冻结身份，版本检查只更新对应平台的运行时发布资料，不回写 `config.yaml`。
- Antigravity 原生 GenAI 保留 wire，不插入网关 SSE 心跳；Chat 在选号后直转 GenAI。Responses/Messages 转换已退役，当前内置 OAuth 账号没有 Messages 执行目标。
- Core 根据授权成员裁剪基础模型目录，再按实际型号/账号检查输出上限；强制搜索将候选限定在同时允许原型号和搜索目标的同账号、同分组。基础模型组的非流式单一搜索工具请求可用任一获准具体成员证明资格，由 Core 合并同账号搜索候选并标记 `dedicated_web_search`；AGY 执行器消费该标记，显式完整型号保留普通生成。完整 JSON 经 grounding 转成来源和引用事件，计费仍按实际型号。
- AGY 原生 GenAI 生成和计数前置平台系统提示词；普通 Chat 转换不前置画像提示词。客户端系统指令及改写结果、工具说明和元数据继续保留。内部转换错误保留 source，公开提示不泄露原始内容。
- AGY quota worker 先读取轻量版本，再按成功生成完成时间查询活动；额度文档保存同次目录确认的模型组成员，Admin/PG 用明确型号集聚合窗口 Token，整号预测与恢复继续只接受 AccountWide。

### 生成协议与转换

`gateway-protocol` 拥有原生协议解析与 Chat 到 Responses、Messages、GenAI 的直接转换，不经另一平台协议中转。
Core 冻结原始入口协议和能力约束，Provider 在选定账号后完成获准的转换；不能按转换后的正文或客户端头推断入口资格。
转换器只保留本次响应身份、工具名称映射及流式状态，不保存账号、调度、连接或历史副本。
Chat 身份使用请求入口的 ID、创建时间和原始模型。仅当原事件为可重放的非终态前导、转换结果
恰好一帧且转换器明确确认仍是前导时，Core 才保留标记。Chat 出口在同一请求内去除重试产生的重复角色帧。
正常 EOF 刷新最后内容并交付终态，尾部用量先于完成；错误或取消不能合成成功终态。
Chat API 复用统一 generation 的提交、取消和终结生命周期，finish 与 usage 必须等待执行终态确认。
GenAI 目录与原生传输按 Antigravity OAuth 账号发现结果选路。有项目的账号保留 Cloud Code
目录、额度和计数，生成仅在迁移标记与许可均满足时使用 AICode；无项目账号使用 AICode，
不提供原生计数。目录刷新时合并同账号同版本的并发查询，不在账号间共用路由或退避状态。

### 账号出站代理

账号业务出口用于推理、额度、目录和资料等请求。OpenAI 的 OAuth 服务端交换、刷新及设备管理
优先使用独立维护出口。未独立配置时沿用业务出口；独立维护绑定不可用时停止操作，不改用其他出口。
已选代理连接失败不回退。普通业务代理未绑定或被禁用时，由公共 `gateway-egress` 按目的地址应用
`HTTP_PROXY` / `HTTPS_PROXY`，其次 `ALL_PROXY`；命中 `NO_PROXY` 或无适用代理时直连。
支持对应小写变量，WS/WSS 分别对应 HTTP/HTTPS；显式代理不受 `NO_PROXY` 影响。
环境初始化后缓存，修改需要重启。TLS 仍验证证书；已有明确 IPv6 源地址路由不被部署代理覆盖。
用户浏览器访问第三方授权页时的出口不受网关设置控制。

连接池按出口隔离。修改代理推进配置 revision，使后续请求使用新出口；已执行请求可沿原连接完成。
代理变更不推进 `credential_revision`，不会使进行中的令牌刷新因凭据版本冲突而丢失结果。

代理独立保存和测试，通过 `outboundProxyId` 绑定账号；账号保留解析后的 URL 供 Provider 使用。
连接配置改变时在同一事务内同步关联账号并清除旧测试结果。删除代理时解除业务绑定，独立维护绑定需另行处理。
关联账号支持单独移除：在原子更新中校验当前代理 ID，只清除账号的代理 ID 和 URL，
保留账号其他设置；提交配置版本与审计后复用快照发布流程，后续请求按剩余出口策略选择。
代理目录只携带关联数量；账号明细通过独立分页读端口按需查询，复用代理 ID 索引，
在同一个只读快照中统计并读取有界页面，不在目录中聚合完整账号数组。
文件及 AT/RT 导入在上游凭据交换前取得 PostgreSQL 会话级共享咨询锁，直到凭据提交后释放。
代理修改、删除和测试结果写入通过同一资源的事务级独占锁检查，导入期间直接返回冲突。
锁连接不占用提交所需的连接池槽位，也不持有空闲事务；每进程最多增加四个导入保护连接。
一次导入的业务代理和凭据维护代理共用一个保护连接；不同代理分别加共享锁，相同代理只加一次。
请求取消或进程退出时关闭会话并释放锁。探测器由组合根注入 OpenAI 的 HTTP 客户端构建函数，
复用其自定义 CA 加载与证书校验规则，Host 不依赖具体 Provider 包。
迁移 `0005_managed_outbound_proxies.sql` 将已有 URL 按完整连接信息合并为共享代理，保留认证及账号绑定。

导入器在认证交换前解析并校验账号出口。sub2api 的代理引用按完整 URL 登记为共享代理并绑定账号；
其 SOCKS5 配置按远端 DNS 语义转换为 SOCKS5H。账号导入只迁移账号及出口，不迁移下游 Key、余额或历史用量。
代理认证信息仅通过敏感账号导出返回，列表、详情、Debug 和普通审计不得暴露；数据库及备份按凭据保护。
输入字段、协议支持与导入校验见 [账号 API](api.md#5-账号)。

### Codex 原生生图与认证

管理端导出的 Codex 配置使用代理 Bearer 密钥，并声明服务端托管账号认证。
客户端据此开放原生生图工具，图片生成和编辑仍进入现有 Images 路由，不新增独立的登录或图片代理服务。
这只解决客户端能力识别；模型能力、客户端限制和上游账号的实际生图权限仍分别检查。

`X-OpenAI-Actor-Authorization` 是客户端能力标记，不是账号凭据。API 解码和 OpenAI Provider
都过滤该 header，网关继续校验 Client Key，上游认证由服务端账号产生。
仅含代理密钥的本地 `auth.json` 可以与新配置共存。配置示例维护在
[部署文档](../deploy/README.md#客户端配置)。

客户端到代理与代理到上游的传输选择相互独立。客户端的 `supports_websockets = false`
不禁止 Provider 使用上游 WebSocket。响应终态前的 Close 1000 仍视为失败，
后续恢复请求成功也不改写原失败请求的结果。

### 错误与诊断三层边界

普通请求诊断与连接续接、独立报文捕获分离。`TraceContext::capture_request` 走原有捕获开关，
时间线只记正文长度。OpenAI 比较已保存的缓存键摘要；两侧均具备旧版历史证据时才比较正文前缀。
新记录只统计输入结构，不能以计数相同替代历史匹配。物理连接内的续接摘要仍单独维护。

错误信息按用途分成三层，不能用同一个 `message` 同时承担协议、界面和诊断职责：

1. **数据面协议错误**：`/v1/*` 继续遵守 OpenAI/xAI wire 合同。可交付原始上游响应时保留其状态、headers、
   content type 和 body；本地 fallback 使用数据面稳定机器码与安全英文，不受管理端中文化影响。
2. **控制面展示错误**：`/api/admin/*` 由 API 统一 HTTP 状态与数值业务码，由 Admin/API owner 提供安全中文
   文案。extractor rejection、namespace 404 和 method 405 也使用同一 JSON 信封；任意 Store、Serde、
   Provider `Display` 不得直接跨越 HTTP 边界。
3. **原始上游诊断**：只在连接测试、运维错误详情等明确诊断界面展示已经捕获的原始字段，不翻译、不补造，
   也不塞入普通 Admin 错误信封。原始 body 不进入 Debug、普通日志或持久化错误消息。

连接测试的 `gateway` / `provider` / `upstream` 来源以及 `not_sent` / `sent` / `ambiguous` 发送状态由 Core 在
仍持有完整执行错误时一次判定；Vue 只能根据稳定字段生成摘要，不能匹配英文错误句子反推来源。

OpenAI 的空正文 HTTP 404 路径保护只适用于真实 HTTP 错误响应。SSE/WS 的结构化错误事件不能因为
分类器没有传入 HTTP body 而被当成空响应；历史条目不存在的请求错误不得累积为账号凭据无效。
显式凭据失效、身份验证和账号/工作区封禁信号仍按原规则处理，不以 404 状态码一概放行。

## 6. 路由、账号范围与 continuation

Client Key 与账号分组形成授权范围：

- 没有分组关联表示 `AllAccounts`；
- 有关联时只允许已启用分组成员的并集；
- 已绑定分组为空或全部禁用时得到空池，绝不回退为全部账号；
- 分组可以包含多个 Provider，账号也可以属于多个分组。

账号选择综合启停状态、credential/quota 事实、Redis cooldown、并发上限、权重、请求间隔和会话亲和。
`account::AccountModelAccess` 拥有管理员模型政策的校验与精确匹配语义，存入账号行的 `model_access_json`，
由 `RuntimeAccountDirectory` / `FrozenAccountScope` 随配置快照冻结。Provider 在额度、亲和与租约之前
按映射后的上游模型筛选账号；重试和 fallback 使用同一冻结政策。上游目录和凭据不承载或改写该政策。
客户端目录的政策过滤判断范围内整个候选池，原生模型对象仍由 Provider 独占解释。

账号编辑在一个事务中更新调度事实，批量更新只应用显式提供的字段。导入与首次 OAuth 可携带统一账号设置，由 Admin 传递给 Store，
与凭据在同一事务中提交；Provider 仍独占凭据解析。未附带设置的导入、重新授权和后台刷新保留已有分组、
权重、并发与模型政策。模型政策变更推进配置 revision，不推进 credential revision。管理端导入和账号编辑共用设置表单，凭据输入独立于设置。

后台导入由 Admin 的进程内有界队列持有，Host 注册 `account_import` daemon。
API 负责鉴权、4 MiB/200 项限制和请求指纹，Worker 复用原有 Provider 导入服务；
不在队列层识别账号、生成设备或替代存储事务。任务按管理员主体隔离并轮转执行。
停止只跳过待执行项；关闭时先停收新任务、排空在途项，超出 Host 关闭预算的结果
按不确定处理，不自动重放 RT。队列/幂等结果不持久化，账号提交仍持久化。

Continuation 仍受原请求的 Client Key、账号范围、Provider 和发送/交付边界约束：

- native continuation 固定创建它的 Provider 与账号；
- OpenAI 按 native → replay owner → replay any 推进，并保留官方 `previous_response_id` 语义；
- xAI 原生续接仅保存账号/session 元数据，失效返回 `previous_response_not_found`，由客户端提交完整历史重发；
- scope 外账号、跨 Key 复用或不明确发送结果均 fail closed。

Codex OAuth 的 Responses SSE 和 Chat JSON/SSE 完整历史由独占租用的上游 WS 比较。连接只持有上一轮的响应 ID、项数和
绑定 Client Key、入口协议与请求属性的前缀摘要，随连接回收，不保存完整 transcript。增量只改写出站副本，
本次完整请求仍可用于安全回退；实际发送帧用于大小检查与审计。账号和出口等池键隔离、
按账号建连名额与既有空闲回收继续由原连接池管理。
非空完整历史优先复用空闲连接，同一池键最多三条物理连接。`http_lane` 参与物理键的相等与散列，
不参与按响应 ID 查找逻辑归属，绑定真实下游时恢复为下游自己的连接键。
`pool/lanes` 在锁内只取输入及完整历史摘要，锁外按长度比较；选路不能替代领取租约后的增量校验。
分支等待和握手分别计时。普通新会话保留原代理回收策略，并发分支不为腾出名额驱逐空闲连接。
Responses SSE 自动续接遭明确拒绝时，Provider 校验真实增量和错误证据，Core 控制原账号重试并在本次请求内禁用旧历史。
恢复只尝试空位，领取时再核对是否被占用；允许回退时仍按原发送前规则处理，不改变显式续接。
续接属性按固定官方实现比较 model、tools、tool_choice、parallel_tool_calls、reasoning、store、stream、
include、service_tier、prompt_cache_key、prompt_cache_options 和 text；其他请求扩展不额外阻断增量。
Responses 历史项按 Codex ResponseItem 及嵌套回传结构计算只读摘要，统一缺省值、空 reasoning content 和别名；未知类型按原值比较。
上游采样元数据和客户端内部分析字段不参与比较；客户端工具结果元数据及其调用位置、名称、参数必须保留。
正文、工具参数、工具定义、schema、annotations 和 logprobs 不合并，也不改写或保存正文。
两种协议都允许空增量，只有 Responses 接受完整空输出。Chat 从转换前的入口判定协议，按转换后、已清洗的出站内容匹配。
只接受一条纯文本助手回复或一次普通函数调用；跨轮忽略回填时重建的消息 ID，保留函数调用 ID、名称和原始参数。
同一轮内，`ChatStream` 用首个有效输出项 ID 的摘要核对分片、完成项和终态。ID 可省略，格式无效或冲突只取消该轮 Chat 自动续接资格。
用户消息和工具结果按完整项比较。未完成、缺失输出项、无法回填或前缀不匹配继续走完整请求。
Chat 在 `HttpHistory::observe` 中同时检查流式字段和完成状态；流中已出现的不可回填信息不能被精简终态覆盖。
不改变原生 Responses 的历史比较、物理连接归还时机或显式续接 ID 提取。


会话绑定由 Store 保存带代次的账号事实，Provider 在取得租约后、发送前执行 CAS；冲突释放租约并重读。
响应完成只更新健康与 Guardian 观测，不写回主绑定。Strict 开启排队时满载保留绑定，关闭排队或获准错误重试后可迁移；
Preferred 临时借用保留主账号、持续不可用才迁移。升级时旧宽松配置归入 Strict。
`FrozenAccountScope` 保留 Key 的原始启用组，功能过滤只收窄当前请求。OpenAI 在准入时按原授权判断
是否失去最后一个组，沿用迁移开关和原子改绑；临时限制不构成失权。
Antigravity 模型组拒绝随额度快照保存最后截止时间。Store 在分页前过滤，与详情和概览按同一时限展示；
整号容量独立计算。指定账号测试只清除先于测试且同组的拒绝，完整额度采样另行维护每个窗口的用量起点。
精确 native continuation 有独立 owner；Strict 与当前共享绑定冲突要求完整重放。

RoundRobin 使用按 Client Key 和 Provider 隔离的成功分配游标。立即取得执行槽且未命中亲和时，
Store 原子比较绑定代次和游标并同时提交；亲和命中、固定账号、租约失败和已入队等待不消耗位置。
CAS 冲突等待租约释放后重新选择，不挤占凭据快照冲突预算；原取消和截止继续生效。

公共 wire 事实和请求观测由 `gateway-protocol::request` 提取；Provider 只提供实际所属会话的
旧 reasoning override、端点模型与 continuation。Core 优先采用真实会话 owner，避免候选排列改变日志。
协议标识常量与 Provider 身份各自使用，Messages effort、预热与图片事实不再由多个 Provider 重复解释。

正常选号按冻结账号 ID 范围读取 Store，冷却与保护状态采用每批最多 128 项的 Redis 脚本，
独立批次最多四批并行，同一账号跨批保序。单项错误不丢弃邻项事实；NOSCRIPT 只重试未执行项。
强制 WS 的传输资格按原候选顺序分批预读，首错前的结果先行判断，最终准入仍重读所选凭据。
Provider 的完整候选投影从读取开始保留 200ms，最多 32 项、
合计 8,192 个候选；同范围填充合并。缓存按 Key、范围、模型、策略、容量池及本地路由/请求资格隔离。
健康绑定仍实时检查账号、冷却、运行状态、凭据和最终租约。Strict 原绑定仅并发忙时可直接等该账号，
晋升后仍做完整复核；投影失效或无法使用该绑定时按原策略重查。

### 近期模型请求负载

`AccountFeedbackStats` 按 Provider、账号和上游模型维护 60 个秒桶。`ProviderStream`
在首次确认发送时记录 attempt 开始时间，后续片段不重复计数；明确已发送的失败也计数。
三个原生 Provider 将该计数接入候选，选号、等待评分和诊断共用 `configured_smart_score`，
负载项为 `1 - clamp(当前并发/并发上限, 0, 1) - n/(10+n)`，沿用 `loadWeight`。
资格、账号权重、绑定、独立请求并发和按账号 WS opening 名额保持各自原有约束。

选号只读内存；Core 负责快照周期，Store 在初始化时恢复并注册 Redis 快照 daemon，Host 监督运行。
每秒替换保存、TTL 120 秒，单次存储等待最多 2 秒，关闭时尝试补刷。启动仅恢复 60 秒以内的桶，
墙钟回拨、损坏或不可用的快照重新积累；保存失败交由监督器重试，不让 Redis IO 占用选号锁。
此统计是单实例可丢失缓存，不是多副本聚合，也不恢复已退役的托管 State。

### OpenAI 账号等待

可选的账号忙时等待由 OpenAI selector 编排，复用既有排序和亲和；Core 为同一请求的所有 attempt
提供共享、单调时钟预算，Store 通过 Redis 管理独立等待登记及执行槽晋升。配置沿既有
`RequestTuning` JSONB 发布，不新建账号队列数据库或粘性状态机。

等待设置和授权范围按请求冻结；候选账号的可用性、凭据、容量与运行信号在等待中复核。
实时容量沿已有 `AccountConcurrencyHandle`，旧请求不能抬高最新账号并发限制。
只读轮询不推进轮转游标、不查询上游额度；等待人数不计入 Smart 的执行负载。
每次只等待一个账号，先获得执行槽再进入 WS 连接池，避免反向持有两种资源。

等待登记具有唯一 token 与原始截止时间；Redis 原子检查人数及晋升，取消清理由 Store 的有界
worker 管理。迟到操作必须受到取消标记约束；基础设施不可用时保守拒绝，不能当成空池或无限容量。
普通与 Reserved 池分别按账号保持 FIFO，新请求及跨账号重查不能越过目的账号的已有等待者。
两池共用账号的滚动 60 秒 RPM 窗口。账号 `rpmLimit` 优先于全局 `maxRpmPerAccount`，0 不限。
Redis 在授予执行名额时原子检查和计次；排队、续租不重复计次，释放名额不返还次数。
可移动等待者每 500ms 重查完整候选池；冻结范围至多一号时跳过跨号重扫。固定 owner 与严格绑定
只等原账号。释放、队首取消或晋升后仍有空位时，本机可通知对应池队首提前复核。
通知不授予执行权；原有 100ms 加抖动的轮询仍兜底。
绑定迁移重读共享代次并保留原截止，不计入上游尝试次数。跨账号准入后释放原等待 token。
Redis 数据丢失后的多副本强一致不在该协调合同内。
刷新名额、账号刷新与后台任务使用另一条通用租约路径。等待申请回包时取消，
由当前运行时接续同一条命令，仅凭该次返回的租约 ID 和围栏释放。没有成功回包、
运行时关闭或释放失败时依赖 TTL 回收，不额外申请，也不重复处理业务调度的 token。
启用等待的 native 容量退出携带明确恢复限制，不能因普通容量错误自动改绑或跨账号重放。
关闭普通等待时，普通严格根绑定可因满载改选合格账号，准入 CAS 迁移主绑定；严格子线程及 required/native owner 继续固定归属。

### 实时队列查询

管理端 `POST /api/admin/queues` 由 `QueueStore` 直接复用选号与准入仓库，不走历史统计缓存。
按 Redis 时钟统计有效租约和 OpenAI 等待登记，普通池加上 xAI、Antigravity 选择器的进程内等待。
Guardian 预留独立统计；Key 使用准入端的进程内等待和 Redis 租约。查询不分配、晋升、唤醒或回收队位。
蓝绿交接时 Redis 计数反映共享命名空间，进程内等待只反映处理该次查询的实例。

### Client Key 限额与结算

日金额、七天金额、并发和 RPM 按 Client Key 跨账号、跨 Provider 合计，零表示不限；修改限额不重置已用金额。
Core 负责准入与结算时序，Store 持久化费用账本，Admin 负责限额配置。
Key 有效期保存在 `client_api_keys`，每次鉴权用当前时间检查；不需要到期时重建快照。
管理员手动重置与准入开窗、结算共享 Key 行锁，清零所选周期后立即从重置时刻开启 24 小时／168 小时窗口。
保留未选周期、限额和历史账本；本期到期后恢复原生日历规则，迟到费用仍按完成时间归属。

单机运行时，预算快照读取和必要的开窗事务共用 1 秒准入时限。快照读取超时才触发同类读取的
单请求恢复探测。单个 Key 开窗等待行锁超时仍返回 `key_budget_unavailable`，不触发共享恢复。

- 日窗口按北京时间零点划分；七天窗口从首次准入当天零点开始，到期后由下一次使用重新开启，不固定为周一。
- 金额优先使用 Provider 上报的 USD，否则按现有模型价格估算；订阅账号的估算费用不代表上游订阅账单。
  费用归属请求完成时间，跨日请求计入完成日，延迟写入仍保留原完成时间。
- 准入检查已结算金额，不预占未来费用。达到任一金额阈值后拒绝新请求，已准入请求仍可完成并使总额超过阈值。
- SSE 持有并发名额直到终态；WebSocket 每个 `response.create` 独立准入，空闲连接不占名额。
  Core 在每次请求开始时重新鉴权并冻结当前策略，既有连接也应用已发布的限额与授权范围变更。
  换号和内部重试复用同一名额，Key 与账号并发上限同时生效；预算拒绝或启动失败释放名额。
- Key 准入取消覆盖入队预算检查和等待。Redis 实际释放名额后唤醒同进程该 Key 的队首，
  由它重查原子准入；100ms 定时重查仍覆盖跨实例释放及租约到期。
- 外部 Key 限频、并发、队满和超时由 Core 在准入点区分，保留当时的 Key 名称与请求事实。
  异步观测队列直接写一条失败终态，不创建运行租约、上游尝试和费用事件，HTTP 入口不重复记录。
  HTTP 与 WS 限流回包沿用该请求 ID。开启详细失败采集时，未进入执行阶段的 HTTP 拒绝仍由入口采集。
  按失败请求统计，但不计入执行并发或重启后的 RPM；已通过 Key 准入的账号排队超时仍恢复 RPM。

账号的并发槽位随上游流释放：读到 EOF、读取出错或网关终止读取时归还，不等待费用结算、保护反馈或记录写入。业务完成事件后仍可读取尾部用量。
完成、失败、取消和断连使用同一结算路径，在结束时以网关请求 ID 幂等累计已取得费用。
HTTP 交付出错时等待失败终结；客户端断连只中断等待，原任务继续结算和归还名额。
缺少用量或价格、无法取得 USD 费用的尝试按零累计，不创建待核账记录，也不会阻断 Key；
内部重试中已经取得的费用仍须累计。发送状态只决定重放是否安全，不能据此推断费用。
请求日志继续保留真实错误、用量与费用来源，账本按零累计不表示上游实际免费。

统计查询在同一快照内先确定边界及待重建的明细区间，只在其补集读取完整汇总桶。
账号窗口按原始起点合并原生和补录数据；每条补录优先取总 Token，缺失时才加输入和输出。
费用与缓存节省共用同范围、筛选和粒度的金额观测，独立生成各自的摘要和趋势。

结算写入失败时，进程内保留精确费用并重试。停机排空共用 3 秒期限，多 Key 首轮仅在
结算事务内设置 10ms 锁等待。遇锁先保留原批次，其他 Key 处理完后在剩余期限内再等锁；
其他写入错误仍跳过本轮该 Key 并返回首错。正常写入保持 5 秒超时。未确认的批次按原请求 ID
重排，不重复扣费；队列不跨进程持久化，进程退出后无法恢复的费用不会形成欠账。
PostgreSQL 不可用时拒绝所有新的计费请求，Redis 继续管理并发/RPM 租约。
账本独立于可丢弃的请求观测日志，日志清理不重置金额；费用事件保留至删除 Key，已有日志不会回填为账本费用。
字段与错误合同见 [Client Key API](api.md#7-client-key)。

## 7. 控制面与 revision

管理写入遵循统一流程：

```text
HTTP validation
  -> Admin use case
  -> Provider prepare/verify when needed
  -> PostgreSQL transaction + audit
  -> publish committed runtime snapshot
  -> notify Provider-derived caches
```

会改变路由快照或安全配置的 mutation 在同一 PostgreSQL 事务中提交业务事实、推进内部
`config_revision` 并写入脱敏审计。运行设置另有`settings_revision`，以API的`configRevision`进行草稿CAS，价目/管理Key等非设置写入不使设置草稿失效。备份存储独立使用`storageRevision`；其他账号/分组mutation保持各自既有合同。

额度、cooldown、目录 generation、请求统计和自动 credential refresh 属于运行时观测，不推进全局
revision；credential 轮换只推进账号自己的 `credential_revision`。Redis 通知用于缩短收敛延迟，
PostgreSQL 周期对账才是正确性基础。

## 8. 状态所有权

| 状态 | 唯一权威 | 说明 |
| --- | --- | --- |
| 账号、credential、分组、Client Key、设置、审计、请求与备份记录 | PostgreSQL | 业务持久化事实 |
| Client Key 金额窗口与费用事件 | PostgreSQL | 准入与幂等结算的权威账本，独立于请求观测与日志保留策略 |
| admission、lease、cooldown、circuit、会话亲和、continuation、OAuth pending、目录 cache | Redis | 可重建、可过期的协调状态 |
| 日志、OAuth 恢复记录、在线更新状态、备份暂存 | `.runtime/` | 部署节点本地运行文件 |
| 重置卡库存与消费结果 | OpenAI upstream | PostgreSQL 保存身份绑定的最近库存观测、自动策略和幂等消费账本；缓存不代表新的上游事实 |
| Provider 公开模型与请求画像 | Provider/runtime cache | 由官方目录或发布源刷新，不写成第二份业务配置 |
| Windows 安装包临时直链 | Host 进程内短缓存 | 按需解析、严格校验、到期前丢弃；不写 PostgreSQL/Redis，也不代理包字节 |

账号对外状态不是独立列，而是 PostgreSQL credential/quota 事实与 Redis cooldown 的统一投影：
`normal`、`quota_exhausted`、`rate_limited`、`disabled`、`error`。只有明确上游证据才能恢复或终态化账号，
本地时钟和不确定响应不能伪造事实。

PostgreSQL schema 由迁移目录按编号管理。已应用迁移按字节冻结，后续 schema 变化只能新增编号迁移，
详见 [迁移规则](../backend/migrations/README.md)。

GenAI 模型发现经 API `openai/genai/models` → `OpenAiService::genai_model_catalog` → Core `client_model_catalog` → Antigravity `CatalogService`。Provider 读取持久目录并按冻结账号范围选择一个完整来源，Core 负责可路由性与别名，API 按原生生成/计数能力、模型 ID、AGY 聊天及生图菜单过滤和分页。未知模型字段原样保留，公开目录剔除配额；列表、详情不会访问上游或执行计费请求。
目录持久化保存完整外层声明和模型对象，业务读取名称、输出上限、搜索目标与分组时不改写原对象。配额读取对已知字段保持严格解析，异常快照不部分发布；旧缓存可读，完整声明由既有后台或显式目录刷新补齐。

## 9. Credential、额度与主动重置

credential 与 quota 是两组独立事实：credential refresh 不等于 quota refresh，额度接口的 401/403
也不能单独证明 refresh token 永久失效。

- OpenAI 支持 OAuth、AT/RT 与 OAuth JSON，导入识别 camelCase 和官方 `auth.json` 的 snake_case token 字段；
  RT-only 导入先换取 AT，AT-only 导入没有
  自动续期能力。OAuth 身份只从官方 JWT claims 投影，不信任导入文档顶层身份字段。
- OpenAI 手动与后台续期先取得账号刷新租约，再复核凭据版本，租约覆盖 RT 交换和提交。
  登录会话和设备 Cookie 捕获共用该租约；占锁时跳过可再次捕获的 Cookie，401 反馈仍须按
  revision 条件写入，遇到 Cookie 版本变化仅对同一出站 AT 有界重查。
- OpenAI 临时 Cloudflare Cookie 由 Redis 按本地账号及 OAuth 身份隔离，不参与凭据版本、目录结转或凭据导出。
  每条最长 30 天，未指定期限时保留 24 小时。并发响应按名称、域、路径比较原快照，迟到写入不得覆盖新值。
  挑战和路径拦截仅缩短或清除当前请求实际使用且未变化的临时条目。缓存失败跳过，不写回 PostgreSQL。
- 有 RT 且 AT 尚未到期的 OAuth 账号收到模型端 401 时先使 AT 到期交给续期；新 AT 首次成功前
  再被拒则写入终态，防止本地恢复候选规则重复续期。成功在异步核查前固定失败观察边界，
  仅清对应令牌的较早记录；核查期间新到的 401/风控记录保留，持久状态另保留请求开始时刻防线。
- xAI使用OAuth session；Antigravity使用Google OAuth/PKCE并保留账号主身份与凭据版本。上游API Key不是受支持的账号credential。
- Provider返回credentialRefresh/reauthorize/credentialExport等能力；管理端按能力显示并在执行前验证。导出采用label、createdAt、updatedAt、accessTokenExpiresAt和scopes，继续兼容旧输入。Antigravity本地用量为部署时区当天及前六日，独立于上游分组额度周期。
- 新账号导入和 OAuth complete（包括重新授权）在 credential 提交后尽力读取一次额度；失败只留下观测，不回滚账号事务。
- 人工 OAuth 按本次 ID token/AT 更新 user/workspace，保留本地槽位名称与设置。同身份重新授权保留最近额度快照、耗尽、窗口提示和预热进度；身份变化清旧
  Cookie/principal、额度耗尽与重置证据；普通 RT 续期保留身份和资料。设备重绑、凭据 CAS、
  State binding revision 在同一 PG 事务内完成，活账号重复身份回滚，目标仅有历史设备归档时允许重绑。
- `oauth_identity_key` 将本地 ID、上游 user 和 workspace 纳入账号/session-proxy client 的池 key，
  以及 Session continuation、Guardian 与头像缓存；历史 State 保留既有 revision 防线。
- 普通 Responses、文本与额度刷新按头名前缀分桶：通用 `x-codex-primary-*`、
  `x-codex-secondary-*` 更新 Codex 额度，即使 active-limit 为 `premium` 也不迁移。
  仅图片生成/编辑端点在活动计量项为 `image_gen` 或 `imagegen_premium` 且没有对应独立 key 时迁移通用窗口，成功与失败路径一致；
  具名额度不覆盖 Codex 周窗口，也不改变账号级套餐访问结论。保留原观测时间和写入权限。
- 被动合并和历史观测共用镜像去重：主窗口相同时，还需核对通用桶有事实的次窗口。仅返回通用窗口的 `premium`
  成功请求以 `codex` 记录使用时刻，原活动标识和点数判定不变。
- quota refresh、正常推理返回的 rate-limit headers 和后台健康任务汇入同一额度事实；套餐只用于展示与
  目录 cache 隔离，不创建套餐专属状态机。

Antigravity 在首次交付前收到 401 时，与后台续期按账号和凭据版本合并刷新。已发起的交换独立完成写回。
只有同一身份已有不同且有效的凭据时，Core 才能依据交付状态、副作用及剩余预算决定是否在原账号重试。

OpenAI 订阅及付款状态按需读取，不是额度事实。个人信息并发汇聚资料统计和有有效周期的订阅；
独立查询只读订阅，可返回无结束时间的套餐。两者共用 Provider 订阅端口，发送前和返回时
核对身份与凭据版本，按账号业务出口访问。预期代理只校验已有绑定，不改变出口。
订阅不由 quota、导入或后台任务触发，不持久化，也不影响调度。汇聚时单项失败不丢弃另一项可用结果。
「个人信息」打开或刷新时只发汇聚请求，「仅查订阅」只更新订阅区域。两者共用请求状态，
关闭或切换账号时取消等待并忽略旧响应。字段见[订阅信息](api.md#订阅信息)。

主动额度重置是 OpenAI Provider 的不可逆上游操作：列表查询和消费都使用本轮冻结的全局请求画像；
本地 PostgreSQL 保存已观察库存、身份绑定策略及消费账本，同一账号通过持久消费许可协调。
消费请求携带调用方生成的 UUIDv4 幂等键，发送结果不明确时必须复用原键。确认消费在同事务清除对应旧库存，再按现有流程刷新卡片与 quota，不能直接改本地重置时间。
未来临期计划只为周额度优先排序提供提示，和执行器共用确定性偏移；身份不匹配、待确认或已消费的卡不参与，读取失败沿用自然重置排序。
混合模式取周额度检查和临期计划中的较早时间。临期独立于周额度，不绕过原卡、身份、未决请求或版本复核。

### 额度预测

账号列表的 `load_account_usage_by_windows` 按账号和起止时间合并相同查询，在同一 PostgreSQL
快照内批量读取各窗口，再按原模型范围分别汇总。原生请求以完成时间计入，导入贡献按来源时间计入。
恢复的全局历史没有账号归属，仍不分摊到单个账号。这项批量优化不改变下述预测或计价公式。

只读调用链为 Admin 账号预测 → Store 有界历史 → Provider 额度事实解释 → 配对采样 →
周/月投影 → NewCPR 当前窗口美元估值。HTTP 层继续负责鉴权、参数验证与错误封装；
预测不参与调度和结算，不刷新上游额度，不增加数据库迁移。

- 查询起点取当前窗口起点与账号创建时间较晚者。Store 保留请求开始、完成时间和累计用量；
  Provider 核对账号级归属、额度桶、槽位和时长。历史事实必须位于自己的额度窗口内。
  已标记的点数消费从订阅来源、投影、pending 更正及分组学习中排除，扣除沿同一快照进行；计费和永久累计继续保留这部分消费。
- reset 时间偏移本身不触发换段。已过期读数不能预测剩余，累计仍由周期证据决定。
  同窗口回落只重建采样，不表示新周期；缺少明确套餐的读数跳过，明确套餐变化才重建累计。
- 当前查询范围包含旧周期时，需要两条独立旧请求的到期时间均已过去，随后两条独立新请求
  都回落超过 1 个百分点，才从新段首条观测重新累计。后一请求必须在前一请求完成后开始，
  确认请求还须在首条新读数的窗口内完成；快照、复制读数和并发重叠请求不能充当确认。
- 等待确认时保留来源累计并暂停预测。内部结构字段传给美元后处理，按所选窗口匹配，
  不按提示文案判断，也不将普通 Token 样本不足扩大为美元不可用。
- 确认后保留 NewCPR 的美元动态公式：当前窗口已知费用乘以 `100 / used_percent`；
  Token 则使用确认后的配对周期累计。两种来源可能不同，不宣称和官方增量美元公式等价。
  列表估值和分组监控没有详情历史状态，不因本变更新增历史查询。

## 10. 观测与后台任务

请求观测通过有界进程内队列异步投影到 PostgreSQL。队列满、Store 暂不可用或进程退出超时时，允许丢失
可恢复观测并累计指标，但不允许改变客户端响应。Usage 详情中的 attempt 因此是 best-effort，并通过
`attemptsComplete: false` 明示不完整性。

请求与运维记录写入、报表、清理和备份快照均在[后台连接预算](../deploy/README.md)内等待名额和取连接，
两步共用一次时限。协议收尾和回滚完成后才归还名额。写入超时计入失败，不重放提交结果不明的操作；
请求终态未落库可能造成账号累计消费缺项，不影响独立的 Client Key 费用结算队列。

只有完整交付客户端的成功响应进入 Token、延迟和成本聚合。实际 `service_tier` 只接受上游响应事件确认，
不能用请求期望值替代。

Worker 由各 Bundle 贡献、由 Host 统一监督：

- Store：过期请求恢复、历史保留和 PostgreSQL/Redis 观测队列；
- Core：`runtime` owner 的 RuntimeSnapshot 周期对账和 Redis change 订阅；
- Admin：S3/R2 备份 daemon，负责调度、执行、删除收敛与保留清理；
- Admin：分组监控 daemon，每 10 秒复用已有额度/费用事实采样，将最新聚合结果独立持久化；
  普通页面只读共享结果，手动请求与正在运行的采样合并，不修改账号、调度或计费事实；
- Provider：credential refresh、quota/catalog 健康和官方版本/etag 检查。

OpenAI 客户端版本在启动时检查，此后每次检查完成一小时再检查。CLI 新预设与旧自定义
UA 自动同步共用官方 npm 版本服务；固定 UA 保持原值。同版本缓存每天续期、保留 30 天，
续期保留原核验时间；失败保留当前画像并在下轮重试。CLI/平台画像在每个进程更新本地状态。

Antigravity 启动恢复有效制品缓存，每小时核验版本与 CL，二者及核验时间绑定同一制品。缓存每天续期、保留 30 天，持久化成功后一起发布画像；失败保留当前画像。Windows 安装包仅解析受限 7z 内容，不执行安装程序。

周期任务的 Redis lease 只保证单周期互斥，不构成多副本 leader 选举。备份 daemon 依赖单副本部署边界，
自更新也只替换处理请求的当前进程，因此正常运行必须保持单副本。
分组监控同样依赖该单副本边界。其采样失败保留旧快照和真实采样时间，下一轮重试，
不把非关键展示的失败升级为网关就绪失败；持久 Plan 学习状态独立于最新监控快照。

## 11. 生命周期、安全与恢复

仅[单机蓝绿部署](../deploy/verified-deployment.md#单机蓝绿轮换)允许兼容应用在切换时短暂共存。
控制目录由部署器独占写入；每槽使用独立进程锁，后台所有者持有共享目录中的唯一 `workers.lock`。
候选只校验迁移，不重做启动恢复；保留进程内写入队列、快照和导入收件端，不同时运行两份定时任务。
交接期间同一 Key 的待结费用按请求 ID 共享，准入与 PostgreSQL 已入账事件去重。继任者先接回
残留收据再运行后台任务。Redis 仍拥有并发、排队和租约；进程内连接、已完成的导入列表及
可丢失的统计缓存不提供跨进程迁移保证。正常运行不启用每请求费用文件写入。

入口重载后先通知旧槽的 Responses WS 在当前轮结束后关闭；原 Nginx 工作进程仍能将已接收的
请求交给旧槽，退出后才暂停旧槽登记。Host 的 HTTP 登记覆盖读取请求体到响应正文结束，
流式接口不重复准入；WS 升级后独立登记。入口交接和应用排空共用 120 秒，回切同理，
不复制进行中的业务操作。最终关停不重复等待普通 HTTP 预算，后台收尾 30 秒，
自入口切换起 180 秒仍未退出视为失败。手动停机和普通单实例更新仍按原配置执行。

启动只有在配置、PostgreSQL、Redis、Provider、Core、Admin、API 和 Worker 全部初始化成功后才进入服务。
健康检查综合 Core、Store 与 Worker 状态，但不会把单个 Provider 的业务降级等同于整个进程失活。
组合根在启动时只把 Host 的 `ClientDistributionResolver` 能力注入 Admin；此时不访问 RG-Adguard，下载
HTTP Client 构造失败也不会阻断网关启动。外部解析在已认证管理员首次打开客户端下载弹窗时惰性执行，
失败时按架构使用 OpenAI 官方稳定地址。Microsoft Store 内容通道返回的 HTTP/80 临时链接保留原始 scheme，
不会被错误改写到该 host 不保证支持的 HTTPS 虚拟主机。

关闭分为两段：先拒绝新业务并排空 HTTP/WS，再由 Core 和 Worker 共用后台收尾预算。
等待存量请求期间 `/livez` 保持可响应，`/readyz` 返回 503，`/healthz` 继续聚合检查。
Core 在路由前登记执行，覆盖客户端准入、会话和断连后的异步清理。连接等待结束后原子关闭登记入口，
取消在途执行，保持写入队列及托管出口可用。等待最后一个执行释放，最多使用 2 秒且不超过后台预算的一半；
随后取消 Worker，使用剩余预算排空队列和释放租约，最后关闭托管出口。并发释放及费用结算仍由原会话负责。
尚未首次运行或正在重启退避的 `OpsFlush` 收到已取消的上下文后执行一次有界排空，
其他处于退避期的任务直接停止。
Compose 的 `stop_grace_period` 必须覆盖两段预算之和。请求交接不等于落库，超时可能丢失未持久化的费用和观测，
不执行隐式业务重放。预算及日志见[优雅关停](../deploy/README.md#优雅关停)。
额度、目录、冻结探测及快照同步在关闭时可取消；已取得的额度事实完成写回，OAuth 停止领取新账号并等待已发出的令牌交换。重置卡 worker 的在途取消保留持久消费 ID，过期 claim 转结果未知，禁止用新 ID 自动重试。收尾超时日志包含 worker 标识。
账号执行租约另由官方 `SchedulingLeaseCleanup` 监督，接入实际 Redis 直接申请/晋升和
`CapacityWaitCleanupWriter`。停止后取消仍持有 guard 的请求、停止续期、释放本实例 member，
申请闸门覆盖 Redis 写入至登记；Store 最多 drain 2 秒，Host 外层截止仍可更早终止。
不可达或预算耗尽时依 TTL 回收，不删除其他实例的租约，也不改变在线严格/优先调度。

安全边界：

- Provider credential 以 Provider schema 的明文 JSON 保存在 PostgreSQL；数据库和备份必须按敏感数据保护。
- `host.logging.oauth_recovery` 默认关闭，开启后将 OAuth 原始 AT/RT 写入独立文件；
  与普通文件日志开关分别控制，不输出到普通日志或 stdout。`.runtime/logs` 同样属于敏感数据。
- `host.logging.request_dump` 默认关闭；开启后独立请求转储包含原始请求头和正文，
  可能包含密钥及用户内容，只能在明确的排障范围内使用，不能作为普通日志公开。
  `file.retention_days` 和 `request_dump_retention_days` 保留旧配置校验。实际由管理端运行日志任务按
  固定截止时间清理三类归档，同时检查部署时区的文件日期和修改时间；不按文件数量淘汰。
  `request_dump_ingress` 从属于转储开关，默认开启；独立采集不反向启用入口转储。
  `file.max_file_size_mb` 只控制轮转；已关闭分片压缩成功后才删除原文件。异步归档默认关闭，
  `file.async_rotation` 要求 `file.async_compression`，只将关闭分片的同步移交后台。
  各文件通道按条数和字节数非阻塞接收，WARN/ERROR 有独立预留，正常关闭时排空并同步。
  `file_logging` 健康探针持续报告本次进程的拒收和写入缺口，
  不将压缩/清理失败伪装成保留完成。容量规划须覆盖完整时间窗口，不能靠提前删窗口内分片解决磁盘不足。
- Provider 将安全诊断的阶段、原因码与消息独立于错误大类和发送状态传入 Core；
  `attempt.failed` 保存这些字段，最终错误记录优先持久化诊断消息。重试包装不能覆盖底层诊断，
  也不能因为错误更详细而改变已有重试安全边界。
- 真实 secret 不进入普通日志、Debug、fixture 或 audit details；明文只能通过账号导出、Key reveal、
  备份设置等明确的敏感 Admin 合同返回。
- OAuth pending flow 使用有期限、带 owner 的一次性 claim；事务成功后才消费，失败释放 claim。
- 在线更新校验 Release host、大小、SHA-256 和归档路径，并只允许同一大版本内更新。
- 管理编辑的审计在修订号锁内比较写入前后的业务值。账号编辑先拿出口设置锁再锁账号，
  不将凭据或出口地址传入审计事件；显式调度意图对质量恢复归属的保护与审计字段独立。
  画像的全局与独立写入口共用修订锁，替换和删除从留存项中剔除后再计算容量。
  全局重置将非默认行恢复为 `default`，保留 `legacy_selection` 归档；受影响行数补足
  结构化画像投影看不到的旧版 UA 变更。迁移 `0119` 按对象和数组的分隔符数量扣除
  PostgreSQL `jsonb` 输出的额外空格，不移除键或值内的空白，不改写已有数据。

PostgreSQL 备份恢复属于人工维护操作。当前没有部署级维护模式开关，需要先停止应用，
离线处理快照中的非终态任务、计划游标和到期清理条件，再重新验证对象存储并恢复计划。
关闭计划开关只阻止新计划任务，不会停止 Worker 的任务恢复和删除流程。
未经核对就启动旧快照，可能触发远端对象删除；操作步骤见 [部署文档](../deploy/README.md#人工恢复数据库)。

### 在线升级预检

[发行打包](../release/migration-manifest.rb)在无外网的临时 PostgreSQL 中从空库回放冻结迁移，
按[共用目录查询](../backend/crates/gateway-store/src/postgres/migrations/catalog.sql)记录每步结构差量。
`migration-manifest.json` 不超过 1 MiB，绑定版本和平台二进制摘要。安装程序只读取清单数据，不执行包内 SQL。

下载校验后、文件替换前，先核对发行身份和迁移编号，再在同一只读快照核对已应用历史的成功状态和
SQLx 校验和。已全部应用时不检查无关对象。待迁移对象按首次变动前的预期结构检查，新建对象须不存在；
表列按名称，视图按输出顺序，并比较索引、约束和触发器的部分属性。总时限 5 秒，单条语句 4 秒。
这不检查业务数据是否满足新约束、视图语义、函数体、磁盘空间、后续锁竞争或预检后的变化。
旧版更新器和[已验证镜像部署](../deploy/verified-deployment.md)不经过这个安装入口。

仅为尚未应用的迁移登记前置修复，已应用的迁移仍需新增编号补偿。每个目标编号最多一个
`backend/migrations/repairs/NNNN_description.sql`，以 LF 保存并按[冻结规则](../backend/migrations/README.md)
登记相对路径及 SHA-256。首行格式 `-- cpr:repair 对象名 已知异常摘要 预期摘要`，摘要为上述查询返回的
64 位小写十六进制值。脚本须自行核验摘要未覆盖的条件，不得显式提交、改写迁移记录或使用非事务操作。
完整迁移取得会话锁后，先按本仓冻结清单核验历史前缀。历史中间缺记录时停止，不重跑旧迁移；
清单本身的历史空号不算缺失。遇到已登记修复的待执行迁移时，在事务内锁定对象，
标准输入跳过修复，已知异常使用编译进网关的脚本修复并复查，
其他差异停止。修复、原迁移及其记录一起提交或回滚。新增脚本需验证三种输入、失败回滚和重复执行；
涉及迁移变化按停流升级处理，不能用普通蓝绿轮换跳过。

## 12. 修改与验收

变更应落在拥有该事实的边界：协议适配进 API，执行策略进 Core，Provider 差异进对应 Provider，持久化
实现进 Store，生命周期进 Host，管理规则进 Admin。不要用兼容 shim、第二套状态机或跨层旁路绕开 owner。

从仓库根目录执行，后端命令进入 `backend/` 以使用 `rust-toolchain.toml` 固定的工具链。
Compose 的 `extends` 需要同目录的 `config.yaml`，该文件不进 Git。仅验证配置结构时，
在临时目录使用示例，不读取或覆盖部署配置，也不启动服务：

```bash
(
  set -e
  cd backend
  export RUST_MIN_STACK=16777216
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo test --workspace --lib --test main --locked
)
pnpm --dir frontend test
pnpm --dir frontend format:check
pnpm --dir frontend build
(
  set -e
  fixture=$(mktemp -d)
  trap 'rm -f "$fixture/compose.yaml" "$fixture/config.yaml"; rmdir "$fixture"' EXIT
  cp deploy/compose.yaml "$fixture/compose.yaml"
  cp deploy/config.example.yaml "$fixture/config.yaml"
  docker compose -p newcpr-check -f "$fixture/compose.yaml" config --quiet
)
```

线程栈设置与当前 CI 一致。PostgreSQL/Redis 集成测试需按
[迁移文档](../backend/migrations/README.md#本地测试库) 配置专用测试库；未设置环境变量时，本地相关测试会跳过。
前端以 `frontend/tests` 回归、lint、类型检查和构建验证，布局与交互变更还需在真实浏览器中核对；验证在用户指定的隔离环境执行。

行为、配置或边界变化必须同步其唯一文档 owner：用户入口写入根 README，HTTP 合同写入 `docs/api.md`，
部署操作写入 `deploy/README.md`，架构不变量保留在本文。

### 二进制重启交接

替换进程带 `--restart-handoff` 启动，在建立异步 runtime 前等待父进程 stdin 管道 EOF。旧进程先释放更新
操作锁，再关闭交接管道；正常退出及异常退出都会释放等待。容器部署继续沿已有部署流程。

### 无显式会话的选号偏好

`derive_cache_preference` 按官方 `1240f225` 从显式缓存键或开头文本派生客户端隔离的偏好；
只有 Strict/Preferred 且无真实会话、restored/native continuation 或 Guardian 时使用。
逻辑账号身份按每帧 metadata 优先解析，传输身份仍单独派生；内容偏好不进入 continuation observation、
turn alias、会话恢复或账号状态所有权。Preferred 缓存读写失败只停用本次请求的偏好，适用于投影、
直接选号、等待重查和准入；CAS 冲突释放槽并重选，不当作存储故障放行。cache preference 的分流
不产生真实 `account_switch`，也不能仅凭这类 `affinity_hit` 推断旧状态属于所选账号。
本地 Guardian 父线程成功记录独立保留；内容偏好没有主绑定完成回写。

## 官方 v3.42.0 原生合同

- Key 准入与账号排队独立计时；后续账号重选、Provider 切换和重试共享账号等待预算。
  队满或超时释放队位后，仅在配置及会话策略允许时立即重选一次。严格根会话取得新租约后
  通过已有 Redis 绑定版本提交迁移；必须跟随根绑定的后代和固定账号不跨号。Codex 原生续写的增量只发给原账号。
  已知会话的原账号排队超时后，Core 保留原错误并排除原账号。Provider 在同一 Codex 路由只查一次立即可用的账号，沿用该亲和模式的绑定规则。替代账号准入并归还执行租约后才向客户端交付重发提示。
- OpenAI 出站安装身份由 Key 安装种子、Key ID、选中账号 ID 确定性派生；空种子沿用账号
  安装身份，不修改账号凭据。模型目录缓存隔离派生身份，Live 仅保存引导时按种子派生的安装身份，不把种子写入 Redis。
- OAuth 推理成功只解除冷却，额度访问由新鲜额度观察维护。点数使用须逐账号显式开启；
  关闭时撤销仅凭点数的放行，数据库拦截迟到观察。关闭时额度失败不触发点数补查。
- 自动使用点数开启且通用套餐窗口耗尽、上游尚未明确点数可用性时，原生推理可在取得账号租约后复用额度预热的原子领取机制，一次性发出真实推理请求，不单独发送测试请求。领取按耗尽观测时间持久化；取消或重启不补发。明确无点数、支出/工作区限制、额度拒绝或管理员用量上限仍阻止探测，恢复调度仍以新的上游额度确认作为依据。
- Host 更新发现从更新仓库 main 的 `release/version.yaml` 中 `published` 通道表取当前
  major/通道候选；最多缓存五份精确 tag 详情，版本接口只读本地状态。安装下载前固定通道、
  目标和校验值，安装包是最后一项远端资源；后续校验、替换及重启使用本地文件。
- 发布工作流在共享发布锁内 check 未公开状态、公开发行资源并核验后按文件 SHA 生成索引提交；
  NewCPR 主线要求在候选分支显式执行既有 Privacy Guard，成功后非强制快进 main，不绕过保护；中断时使用
  `index_only` 完成已发布版本的索引，不重复发布。单体安装及现有镜像签名链保持原 owner。

完整范围与接入差异见 [v3.42.0 记录](upstream-v3420-native-parity.md) 和 [v3.42.1 补齐记录](upstream-v3421-native-parity.md)。

## 官方 v3.45.1 原生接入

- Messages 入口完成鉴权、解压和验证后，进入现有 Core 执行链。Provider 将请求转 Responses，
  使用已选账号的身份、出口和原生传输；源用量先记入观测，再由官方转换器生成目标事件。
  一个源事件可产生多个目标事件，终态只在最后交付；提交/结算失败不能留下成功的 message_stop。
- CountTokens 也是独立 Operation，复用模型/账号准入，使用有并发界限的本地 tokenizer 任务，
  支持截止和取消，不调用上游推理、不写入虚假上游成功用量。
- `quota_settings`（0096 将旧 `quota_limits` 转为每桶配置）和 `quota_paused` 贯穿 Store、Admin、选号、等待重查及页面；更新校验配置、
  凭据 revision、观察时间和 merge-base，保留 PR #260 的成功回写时序保护。
- Cron 预激活、周额度自动重置、错误来源投影和预算重置使用现有运行时与数据层，新增迁移
  `0088`–`0090`，不重写历史 schema。插件运行时、上游 API-key 账号及其专属 CPR 互联转发不在当前批准范围；混合提交的公共修复单独接入。

调用落点、已保留差异和验证边界见 [本次合并记录](upstream-v3451-native-parity.md)。

## 官方 v3.45.2 原生接入

成功分配轮询、`NO_MORE_RETRY`、原生 service tier、Messages effort、协议观测归属、
Codex 异步压缩配置与帮助布局沿上述现有调用链接入；不新增数据库迁移或部署门禁。
具体源码映射、排除范围和本轮验证边界见 [v3.45.2 合并记录](upstream-v3452-native-parity.md)。

## v3.48.0 请求与后台模型操作

Responses 的流式交付在普通、错误和终态的背压等待中响应下游取消和 pool shutdown。
成功终态先保存续接/归还 socket，失败先丢弃，再交付终态；本地代理会话 hold 同步释放。
Responses、Images、Search 和 compact 的会话/缓存标识在出站副本按 `correlationScope` 映射。
默认 `client_account` 按可信 Client Key 与本地账号映射，换号首包即使用新映射；显式 `client_key`
使相同 Key 换号沿用映射。两种模式均清除旧账号状态。选号和历史匹配仍使用原始锚点；
账号设备身份、连接池和原生续接所有权仍独立隔离。后台和 Live 使用安装身份域。
关联映射保留 UUIDv7 时间和合法窗口结构，显式缓存键不强制等于线程，
缺失键不补造；已认证 Responses HTTP/WS 发送有效的账号/下游 Key 隔离安装标识头，Guardian sampler 不新增该头。模型目录、独立 JSON/Images 和 Live 不发送安装标识头；下游同名头不能覆盖账号身份。

目录整轮刷新、单账号刷新/导出和预热通过 `ProviderRuntimePolicyPort::load_request_profile`
读取持久化全局配置；本地 owner 为 `provider_outbound_user_agents`。诊断使用 Core
已发布快照的同一全局画像。账号凭据、代理、IPv6、CA 继续由已有账号出口负责。
请求保留期支持完整正 u32 天数；实际清理和统计保留超大跨度边界。
原生统计由 RequestAnalytics 后台任务维护可重建事实、预聚合及精确版本队列，
读取按一致性快照返回覆盖范围和新鲜度；长期账本独立。后台只增加 PWA manifest，不缓存业务 API 或支持离线操作。

### v3.49.0 调度与 Messages 接入

Core 的 `account::scheduling::ResetWindowWeights` 统一实现重置评分。独立额度策略
从 runtime_settings JSONB 经 Store、SnapshotSettingsFacts 到冻结的 AccountSelectionPolicy；
全零保留原排序，非零严格比较窗口得分，不覆盖智能调度的系数。已有亲和与资格规则先执行。
Messages 在转换为 Responses 之前解析 Claude 显式会话，按 Client Key 派生独立亲和键。
选号和安全诊断使用相同身份；后续复用既有租约、绑定和换号流程，不生成原生 turn 归属。

## 官方 v3.50.0 原生接入

额度桶配置从 Admin/UI 经 Core 值对象写入 Store；0096 追加迁移保留旧上限。
预热 worker 复用账号出口和凭据，持久进度 CAS 独立于额度观测，成功请求与预热记录通用桶使用证据。
Core 将本请求确认不可达的代理入口传入 Provider 直接及等待选号；WS 与 HTTP 共享建连换号规则。
原生续接仅迁移绑定并要求客户端完整重放，API 出口清理容量错误等待头且保留内部事实。
具体来源、模块映射、保留差异和验证边界见 [v3.50.0 接入记录](upstream-v3500-native-parity.md)。

## v3.54.1 请求国家与管理界面

请求国家策略属于 Codex OAuth 原生出站准备，使用已经冻结的配置和选号后的代理位置。
`provider-openai` 在 OAuth 归一化分支内调用 `apply_request_country`，代理位置优先于已启用
的全局位置；一般时区和结构化位置对齐独立执行。

账号与分组复用现有 `AccountModelAccessField`，后端仍按账号与分组的权限交集判断。
概览和分析统计复用 `UsageRecordsTable` 与 128px 时间列，不再通过页面专属参数决定时间格式。
费用图的图例、曲线和提示从同一序列定义派生；空桶可以补零，有请求但未知费用保持未知。
批量代理新增、测试列表及通知共用统计规则，地区识别失败不改变连接测试成功状态。
具体来源、保留差异和验证范围见 [v3.54.1 接入记录](upstream-v3541-native-parity.md)。


### v3.54.5 原生路径边界

严格 Images 借号把实际执行账号与会话主绑定分别交给同一准入 CAS；本地 Redis 代次、队列容量、退役路由隔离和身份防线继续生效。Guardian 专用模型计划在 Core 执行入口核对严格父绑定的候选范围，不合格则重建原模型计划。WS 池同时核对最终响应排除头与原账号、出口、线程、凭据身份；上传由 pump 同时处理写入、读取和控制帧。

配额限制时长随拒绝事实保存于 `quota_limit_window_minutes`，各账号查询统一解析。PostgreSQL 分别保护文档与访问时钟；同身份重授权保留事实但推进凭据版本。后台维护包括停用 OAuth 账号，客户端选号与预热不因此放宽。恢复规则和失败边界见 [账号 API](api.md#v3545-配额与原生调度补充)。


### v3.58.0 公共接入

- 原生 AGY 独立搜索识别客户端辅助型号 `gemini-3.1-flash-lite-preview`，Core 将它解析到每个授权账号的真实搜索型号；显式映射、同名原生型号和诊断直达不走辅助分支。账号/分组权限、输出上限、Provider 限制和既有隐私/价格配置保持有效。
- 选号阶段的整池额度耗尽使用 `account_pool_quota_exhausted`；真实上游额度耗尽使用 `quota_exhausted`；下游 Key 的 RPM、并发和预算分别分类。HTTP、WS 和恢复判断共用分类，不据错误文案修改调度行为。
- 代理目标配置由代理管理服务和 Store 持有，通过 revision 防止覆盖并在同一事务写审计。站点诊断复用代理出口与探测并发名额，结果不覆盖常规出口 IP、位置或 lastTest。
- 三平台客户端配置复用现有密钥 reveal 和关闭后清理流程，按 Codex Responses、Grok Build Responses、Antigravity GenAI 输出。CC Switch 不开启本仓库尚未提供的独立用量入口。

本轮来源、适配与验证边界见 [v3.58.0 接入账](upstream-v3580-native-parity.md)。

## 提示词规则的原生接入

规则由管理 API 校验并保存在 runtime_settings，快照按平台索引和复用编译结果。
Coordinator 把冻结规则传给每次 Provider 尝试；Codex、xAI、AGY 在选号后应用，
保持原有账号身份、缓存亲和、出口、预算和独立请求/建连准入。Chat 在转换前改写，
原生 Responses 在已编码正文只替换定位文本，AGY 计数先移出封套再改写。
本地没有插件执行层；不为提示词功能恢复插件中间件或上游 API Key 凭据产品。


### 平台图标与统计写入（v3.60.1）

`PlatformIconField` 组合内置品牌目录和 Provider 默认值，交互由本地 `BaseIconPicker` 管理；Vite 从同一目录生成懒加载图标模块与供 API 校验的 `platform-icons.json`，完整 dist 随原发行链路打包。
`provider_accounts.platform_icon` 只由账号管理、导入、授权和模板事务写入；不进入 Provider 凭据、执行快照或调度热路径。后台导入解析模板后一次性校验所有图标。
热点诊断的 providers 是查询临时聚合，不重复写入 MetricState JSON；facts、小时聚合和带 Key/账号筛选的贡献路径均按实际 provider 收集。

续写恢复在原请求终态事务内按客户端 Key、亲和指纹、轮次指纹和恢复时间窗匹配。
预热请求不参与；存在多个匹配失败时不归因。历史记录双方均缺轮次时，只保留唯一的候选关系。
轮次指纹复用诊断快照，不新增数据库列，也不改变转发、调度或请求重试。
Store 查询详情时按时间索引为每段最多取 256 个候选，按响应标识的作用域指纹核对父子链；
Admin 仅将同一已注册 Provider 的两条已发送最终尝试交给该 Provider 比较。
比较后释放额外轨迹并移除内部轮次指纹，详情与导出共用结果，普通列表不触发该查询。
模型目录 hash 相同保留原 document，仍推进合格的观测与 ETag。统计 facts 移除 source_version，pending 队列仍持久化 change_version 并精确 ACK；回填不再为冗余事实列取得序列值。

OpenAI Responses 从 HTTP 响应头和 WS 每轮 `codex.response.metadata` 核对版本，同组优先
`x-models-etag`。仅有 `x-model-etag` 时，只核对当前账号、凭据版本和套餐下实际发送的模型。
已有条目的 `model_etag` 缺失或变化时合并后台刷新，遵守账号退避。单模型标记不续期或替代目录版本。
`gateway-protocol/openai/headers` 统一识别两种刷新提示；仅在 Responses 交付时从响应头和元数据事件的
`headers` 中移除。普通 `ETag`、业务正文和其他端点的同名头不受这条规则影响。

## Fast 分组与续期状态

Fast 在账号选定后由冻结账号范围解析器按 Key、账号、实际模型合并，HTTP/WS 和每次换号共用。未启用、未绑定或不授权该模型的分组不影响该账号档位；普通请求并发、WS opening 及物理池回收合同保持。

AGY 普通令牌续期不解除资源服务确认的验证/封禁。Admin 续期通过 preserve_credential_state 标记，在 PostgreSQL 的提交事务中保留当前访问状态与错误事实，不能用准备阶段的旧状态覆盖新拒绝；显式重新授权仍走原恢复规则。
