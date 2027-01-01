# Codex Proxy RS 接口

本文列出 v3 源码中的公开 HTTP 接口，路由以
`backend/crates/gateway-api/src` 中的 router 为准。配置 Codex 请先看 [客户端配置](../deploy/README.md#客户端配置)；
运行实例是否包含这些功能，应结合其版本和 revision 确认。

## 1. 鉴权与公共约定

### 客户端接口

所有 `/v1/*` 请求都使用管理端创建的 Client Key：

```http
Authorization: Bearer sk_...
```

Messages、count_tokens 及模型列表/详情也接受 `x-api-key: <Client Key>`；同时提供认证头时
优先使用 `Authorization`，无效 Bearer 不回退到另一个头。Messages 错误使用 Anthropic 封套。
客户端密钥只用于本网关鉴权，上游账号凭据由服务端选取。

Codex 原生生图配置还会携带 `X-OpenAI-Actor-Authorization: proxy-managed`。
它仅用于客户端识别服务端托管认证，不能代替 Client Key。网关和 OpenAI Provider 都会过滤该请求头，
上游账号身份只由服务端选中的账号提供；不要把真实账号 token 放进该标记。

Client Key 通过账号分组限定路由范围：未绑定分组时可使用全部账号，绑定一个或多个分组时只能使用
至少一个启用的绑定分组中同时允许[请求功能](#分组功能权限)及所选模型的成员账号。分组可以混合 `openai`、`xai` 与 `antigravity` 账号；同一请求只会在模型能力明确匹配且满足
重放安全边界时跨 Provider fallback。

Client Key 鉴权后，`requireCodexClient` 控制是否只允许能从请求头识别的 Codex 客户端。
默认 `false`，未知客户端仍可用。该检查和最低版本只约束 OpenAI。仅限 OpenAI 的入口
在鉴权后检查；混合平台 Key 的目录移除受限平台，生成及重试在选中该平台时拒绝，
不影响其他平台的同名模型。Responses WebSocket 每轮使用当前策略。未识别时
返回 `403 codex_client_required`，Messages 按协议映射。只读 `/v1/cpr/link`
仍校验密钥和共享权限，不检查客户端及版本。识别依靠 User-Agent 产品段或
`originator: Codex Desktop`，单独的 `version` 不算身份；请求头不能证明软件来源。

`minCodexDesktopVersion` 与 `minCodexCliVersion` 独立生效；只接受 SemVer，`null`
表示不限制，比较忽略构建元数据。已识别客户端缺少所需版本、版本非法或过低时返回
`400 Bad Request`。桌面端优先使用 `version`，未提供时取 UA 后缀 `(Codex Desktop; <应用版本>)`。
若 `version` 与 UA 前缀 `Codex Desktop/<Core 版本>` 中的有效 Core 版本完全相同，
且 UA 包含应用版本后缀，则按后缀校验。共享 App Server 的 TUI 按 Core 版本检查。
手机远控标记完整且未提供应用版本时只识别身份，不能用远控版本代替
应用版本；显式提供非法应用版本仍按版本规则拒绝。

低版本响应使用 OpenAI 风格错误格式：

```json
{
  "error": {
    "message": "Codex CLI 0.151.0 is below the minimum required version 0.152.0. Upgrade Codex CLI and retry.",
    "type": "invalid_request_error",
    "code": "client_version_too_old",
    "client": "codex_cli",
    "current_version": "0.151.0",
    "min_version": "0.152.0"
  }
}
```

已识别但缺失或携带非法版本时，`code` 为 `client_version_unavailable`，`current_version` 为 `null`。

### 管理接口

除登录、会话状态和登出外，所有 `/api/admin/*` 请求都需要以下任一鉴权方式：

- 浏览器登录后得到的 `cpr_admin_session` Cookie；
- `x-api-key: <admin-api-key>`。

请求无需自带 `x-request-id`；缺失时服务端自动生成 UUID 并在响应头回传同一 request ID。
`api.request_id_header` 可改变注入与回传的 header 名，管理端鉴权不依赖该名字。
管理端响应统一带 `Cache-Control: no-store`。

配置了 CORS 白名单 origin 时，跨域请求以凭据模式放行，仅允许 `GET`/`POST` 方法和
`authorization`、`content-type`、`x-api-key` 与 request ID 四个请求头，不使用通配符。

普通成功响应使用以下信封：

```json
{
  "code": 200,
  "message": "OK",
  "data": {}
}
```

所有 `/api/admin/*` 错误（包括 JSON/Query rejection、未知路由和错误 HTTP method）统一返回
`application/json`：

```json
{
  "code": 40001,
  "message": "请求参数不合法",
  "data": null
}
```

管理端本地产生的 `message` 是可安全展示的中文文案；Store、Serde、Provider 内部 `Display` 和原始上游
body 不进入这个通用信封。稳定业务码如下：

| HTTP | `code` | 含义 |
| ---: | ---: | --- |
| 400 | `40000` | 请求体不是合法 JSON |
| 400 / 405 / 415 / 422 | `40001` | 通用请求、方法、Content-Type 或字段错误；HTTP 状态保留具体语义 |
| 400 | `40002` | 时间范围不合法 |
| 401 | `40101` / `40102` / `40103` | 缺少管理员会话 / 登录凭据错误 / 管理 API Key 错误 |
| 404 | `40401` | 资源或管理接口不存在 |
| 409 | `40901` | 资源状态冲突 |
| 429 | `42901` | 登录尝试过多 |
| 429 | `42902` | 管理操作限流，提示具体原因，例如代理测试已达并发上限 |
| 500 | `50001` | 服务内部错误 |
| 502 | `50201` | 上游服务请求失败 |
| 502 | `50202` | 不可逆上游操作的执行结果未知；刷新状态后再决定是否重试 |
| 503 | `50301` | 依赖服务暂不可用 |

未知 `/api/admin/*` 路径使用 `40401`，不会落入 SPA；已存在路径使用错误 method 时返回 `405`、
`40001`，并保留标准 `Allow` header。request ID 继续通过配置的响应 header 返回。

### 管理写入一致性

管理写入不要求客户端提供全局配置版本。会改变路由快照或安全配置的写入由后端在事务内推进
内部 `config_revision`，并用于快照发布与审计。账号更新和分组查询/写入的部分响应会返回
`configRevision` 作为已提交事实，但它不是客户端 mutation 的前置条件。

## 2. 健康检查

| 方法 | 路由 | 鉴权 | 说明 |
| --- | --- | --- | --- |
| `GET` | `/livez` | 无 | 进程可响应时返回 `204`，不查询外部依赖 |
| `GET` | `/readyz` | 无 | 未进入排空且运行时快照、PostgreSQL、Redis 可用时返回 `204`，否则返回 `503` |
| `GET` | `/healthz` | 无 | 综合检查运行依赖、日志和关键后台任务，健康时返回 `204`，否则返回 `503` |

三个接口均返回空正文，依赖探针并行执行并共用 2 秒截止时间。后台维护故障保留在综合健康告警中，不影响 `/readyz` 的流量就绪判断。
排空期间保留探针，新业务请求即使复用连接也返回 `503`，已接收的请求在原截止时间内收尾。

## 3. OpenAI 数据面与模型目录

OpenAI 模型目录是发现结果，不是推理白名单。列表尚未包含的新模型可经原有模型映射、
Client Key 账号范围及调度规则发往上游；实际不支持的模型仍由上游返回错误。
此规则同时适用于即时选账号和账号并发等待，不放宽账号权限、健康或额度限制。

`/v1/responses` 的 HTTP、SSE 和 WebSocket 出口不发送单账号的 `x-models-etag` 与
`x-model-etag`，包括错误响应和响应元数据事件的 `headers`。网关内部仍使用这些提示刷新账号模型；
其他端点不因这条规则过滤同名头。业务正文中的同名字段不变。

除下述 JSON 入站解压和 multipart 上传保护外，Responses、Images 和 standalone Search HTTP body、
WebSocket message 和 frame 不设置网关私有长度上限；协议可接受性由上游决定。

| 方法 | 路由 | 说明 |
| --- | --- | --- |
| `POST` | `/v1/responses` | OpenAI Responses JSON；`stream=true` 返回 SSE，否则返回完整 JSON |
| `GET` | `/v1/responses` | 通过 HTTP Upgrade 建立 Responses WebSocket |
| `POST` | `/v1/chat/completions` | 原始 Chat 路由和选号后直转目标协议，返回 Chat JSON/SSE |
| `POST` | `/v1/messages` | 原生 Messages 入口；当前内置 OAuth 账号没有可执行目标 |
| `POST` | `/v1/messages/count_tokens` | Codex OAuth 按目标模型和账号授权范围在本地估算输入 Token |
| `POST` | `/v1/responses/compact` | 显式上下文压缩；模型准入后走独立 HTTP JSON，不自动调用 |
| `POST` | `/v1/alpha/search` | Codex standalone web search；JSON 请求与响应正文原样转发 |
| `POST` | `/v1/audio/transcriptions` | 上传录音进行[语音听写](#语音听写)，原样返回上游成功响应正文 |
| `POST` | `/v1/openai/backend-api/files` | 创建[视频](#视频直传与读取)或 [Sound 状态文件](#sound-声音生成)，获取上传地址 |
| `POST` | `/v1/openai/backend-api/files/{file_id}/uploaded` | 由创建文件的账号确认上传 |
| `POST` | `/v1/openai/backend-api/ps/mcp` | 发现和调用视频工具和 [Sound](#sound-声音生成) |
| `POST` | `/v1/images/generations` | 原生图像生成；`stream:true` 支持逐帧 SSE，也接受上游返回的完整 JSON |
| `POST` | `/v1/images/edits` | JSON 原样转发；multipart 文件转换为现有 JSON 图片输入 |
| `GET` | `/v1/models` | 当前 Client Key 范围内的公开模型；支持 OpenAI、Codex 和 Messages 三种格式 |
| `GET` | `/v1/models/{model_id}` | 返回 OpenAI 或 Messages 格式的单模型详情 |
| `POST` | `/v1/live`、`/v1/realtime`、`/v1/realtime/calls` | Codex Live 语音通话引导，支持 JSON、SDP 和 multipart |
| `GET` | `/v1/live/{call_id}`、`/v1/realtime/calls/{call_id}` | 通话 sideband WebSocket |
| `POST` | `/v1/realtime/calls/{call_id}/hangup` | 挂断当前 Key 所属通话 |

### Messages 请求

Messages 入口保留鉴权、协议校验、错误信封和 CORS。Codex/xAI/AGY OAuth 均不执行 Messages 生成，不会转为 Responses 或 GenAI。
Codex OAuth 的 `count_tokens` 使用重写后的文本、工具定义和调用内容在本地用 `o200k_base` 估算，返回 `{"input_tokens":整数}`，不计图片、音视频或二进制文档。结果不代表上游实际结算量。仅计数，不发送推理请求，不公开原生生成能力。
`/v1/models` 携带 `anthropic-version` 时，列表及详情仅返回 Messages 可执行模型；当前 OAuth-only 组合可返回空列表。分页默认 20，范围 1..1000，支持 after_id/before_id。普通 OpenAI 目录独立。
Authorization 优先于备用 Key 头，缺失/无效鉴权不能被空目录掩盖。

### 语音听写

`POST /v1/audio/transcriptions` 在读取正文前验证 Client Key 和[听写权限](#分组功能权限)，禁用时返回 `403 transcription_disabled`。
混合分组只从允许听写的组中选择 ChatGPT OAuth 账号，使用账号业务出口。
不按 Live 的套餐门槛排除免费或未知套餐，实际资格和额度由上游决定。听写与 Live、Sound 分开授权。

请求须带唯一的、含非空 `boundary` 的 `multipart/form-data` Content-Type，正文不能为空，否则返回 `400`。
网关原样转发表单，包括原始文件名、文件字节、提示词、字段顺序、重复字段和扩展参数。发送前请移除无关隐私信息。
字段是否有效由上游判断。`model` 不参与网关的模型映射、模型限制或计费。

网关通常边接收边转发表单。收齐成功响应后保留上游正文和 `Content-Type`，包括资源引用及会话元数据。
`response_format=text` 和 `stream=true` 也随表单转发；上游仍可返回 JSON，网关不提取纯文本或模拟 SSE。
上传过程中发现超限或读取错误时，上游可能已收到部分数据，网关会中止上传，不自动重放一次性上传流。
听写转发不创建临时文件，也不把音频写入出站请求诊断。另行开启[入口报文转储](../deploy/README.md#持久化与备份)
或命中独立的原始报文采集任务时，采集内容可能包含已读取的音频。

整个表单共用鉴权时的 `responsesMaxDecompressedBodyBytes` 上限（默认 64 MiB），包括分块上传与结束边界后的数据。
不再对非音频字段单独限长。总量超限返回 `413 request_too_large`。

### 视频直传与读取

第三方客户端用同一把 `Authorization: Bearer <Client Key>` 调用三个 JSON 接口。
网关先按[分组功能权限](#分组功能权限)检查视频理解，只选择该 Key 有权使用的 OpenAI OAuth 账号。上游仍须允许视频工具。
客户端自行调用工具并按需将结果交给模型。原版 Codex 的工具发现和 `/v1/responses` 输入格式保持不变。

1. 向 `/v1/openai/backend-api/files` POST 文件信息，例如 `{"file_name":"clip.mp4","file_size":95737,"use_case":"codex"}`。文件大小限制由上游决定。可选字段包括 `codex_model`、`codex_thread_id`、`codex_connector_id`（默认 `connector_openai_video_tool`）和 `codex_action_name`（视频用 `get_metadata` 或 `video_view`）。指定 `codex_model` 后，创建、确认和使用文件时均检查账号与分组的模型限制。
2. 保存 `file_id`，直接向返回的 `upload_url` PUT 视频，带上 `upload_headers`、`x-ms-blob-type: BlockBlob` 和准确的 `Content-Length`。不要向存储服务发送 Client Key、OAuth 凭据或 Cookie。上传和下载地址含临时授权，避免写入日志。
3. 向 `/v1/openai/backend-api/files/{file_id}/uploaded` POST 确认参数，通常为 `{}`。收到 `status: "retry"` 时稍后再确认。成功后保存最新的 `download_url`。
4. 向 `/v1/openai/backend-api/ps/mcp` POST JSON-RPC 2.0 请求。可直接调用工具，也可先发 `initialize`、`notifications/initialized` 和 `tools/list`。仅通知和 `ping` 在本地处理。初始化返回上游协商的版本和服务信息。每次调用都由网关完成上游握手，返回与请求 ID 匹配的 JSON 结果。上游要求表单或链接确认时，网关回复 `cancel`。

`tools/list` 优先复用一个账号。若声音账号不在视频授权范围内，网关读完并释放首个租约后再从视频组选号，
分别合并分页，只保留各自获准的工具。按白名单、所选账号资格和上游实际目录返回 `video_understanding.get_metadata`、
`video_understanding.video_view` 以及符合条件的 Sound 工具。保留工具参数定义和 `_meta`（包括连接器、文件参数等），
不返回分页游标或页面级 `_meta`。发现工具不绑定文件，调用时仍使用文件所属账号。

获取元数据时使用已确认的文件 ID 和下载地址。结果包含 `source_ref`、时长、尺寸和音轨信息。

```json
{
  "jsonrpc": "2.0", "id": 1, "method": "tools/call",
  "params": {
    "name": "video_understanding.get_metadata",
    "arguments": {"path": {"file_id": "file_example", "download_url": "<download_url>"}}
  }
}
```

也可用已确认文件的 `sediment://{file_id}` 提取画面和音频。从 `result.content` 读取文本、图片和音频块。以下示例提取前两秒。

```json
{
  "jsonrpc": "2.0", "id": 2, "method": "tools/call",
  "params": {
    "name": "video_understanding.video_view",
    "arguments": {"source_ref": "sediment://file_example", "start": 0, "end": 2, "fps": 1, "modalities": ["frames", "audio"]}
  }
}
```

网关保留业务参数及扩展字段，按 `openaiRequestSettings.correlationScope` 映射线程和会话标识，生成 `params._meta._codex_apps` 并管理上游 MCP 会话。
文件接口默认不添加 `User-Agent`、`originator` 和 `version`。MCP 默认使用画像的 `originator` 和 `codex-mcp-client/<Core 版本>`，握手沿用该版本，不额外添加 `version`。选择身份透传时，三个接口都保留客户端已有的身份头。

创建文件时按会话亲和策略选号。确认和读取时重新检查创建 Key、原账号权限与 OAuth 身份。
开启账号繁忙等待后，确认和读取只等待创建账号。队满或超时不会换号。
文件确认和工具调用沿用创建时的会话摘要执行工作区匿名化。若隐私规则改写工具名、调用身份、文件引用或网关生成的工具路由，网关在 MCP 握手前拒绝请求。
归属记录保存在共享 Redis 中，按会话亲和保留时间续期。下载地址只保存 SHA-256 摘要。归属丢失或过期后需重新上传。
创建、确认和工具调用使用账号的业务出口。使用代理池时，后续操作复用创建时的会话摘要，忽略后续请求提供的新会话标识。
创建时没有可用会话标识的请求仍使用临时绑定。代理节点失效、切换实例或绑定到期时，公网 IP 可能变化。
视频文件由客户端直接上传，上传流量不经过网关的账号代理。
归属无效、文件尚未确认或下载地址不匹配返回 `400 video_file_unavailable`。
其他连接器、未开放的工具或缺少必要文件引用返回 `400 invalid_video_request`。

### Sound 声音生成

与视频共用 MCP 和文件端点。分组允许 Sound 时，工具发现优先选择可用的付费 OpenAI OAuth 账号，免费或未知套餐仍可发现获准的视频工具。
直接调用同样校验权限，不因跳过发现而开放其他工具。生成结果可能保存在上游账号中。

- `sound.generate_audio` 创建任务，`sound.get_audio_result` 使用 `task_id` 查询。`retry_task_id` 只能引用当前 Client Key 在原账号上的任务。生成与延长不自动重放。
- `sound.extend_audio` 二选一传 `voice_id` 或 `source_state`。状态文件照视频流程直传，创建时指定 `codex_connector_id: "connector_openai_audiogen"` 和 `codex_action_name: "extend_audio"`，确认后传 `{file_id,download_url}`。同时引用任务和文件时二者必须属于同一账号。
- `sound.list_voices` 只接受公共目录 `source: "voicecaster"`，不接受 `after` 或 `limit`。`sound.get_voice` 和使用音色的延长请求会在同一会话中核对公共目录，不提供私人音色、个人生成历史或创建音色。
- 无效参数、任务归属不符和非公共音色分别返回 `invalid_sound_request`、`sound_task_unavailable` 和 `sound_voice_unavailable`。隐私规则不得改写已校验的媒体路由和资源标识。

### Live 请求

Live 通话引导和每次事件连接都检查 [Live 分组权限](#分组功能权限)、Key、模型与账号范围。后续操作绑定原账号和
创建通话的 Key，复核当前账号权限，使用当前凭据与出口，并保留通话创建时的画像。
引导、事件连接和挂断均使用账号当前的业务出口。选择 Mihomo 或普通代理池时，沿用引导时的会话摘要，无可信会话时使用临时绑定。代理池不可用时返回 503，不回退到固定代理或直连。
`GET /v1/realtime?call_id=...` 是 sideband 别名；不带 call ID 的直接连接不受支持。
Live 引导正文最多 16 MiB，音频本身通过 WebRTC 连接上游，不经本网关中继。
通话登记由共用同一 Redis 命名空间的实例共享，按会话亲和保留时间过期。
同一通话只允许一个活动事件连接。断开后可重连，实例异常退出时需等待原占用租约失效。
挂断成功或上游报告通话已不存在时清除登记。存储不可用时拒绝访问，不切换账号。
翻译、独立转写、client secrets、
旧版 sessions 和 SIP 控制返回 501，不代表支持完整的公共 Realtime API。

Codex 的 review 等子代理请求仍使用 `/v1/responses`，并通过 `x-openai-subagent` 请求头携带子代理类型；
网关不提供独立的子代理请求路径。

HTTP Responses 只有布尔 `stream=true` 才向下游返回 SSE；省略 `stream`、显式
`false` 或非布尔值都走完整 JSON 交付，原字段保留给既有 Provider 规范化与校验路径。
该选择只决定下游交付方式，不强制改变上游传输，也不会向原始请求体补写 `stream=false`。
OpenAI Provider 沿用既有 WebSocket/HTTP 选择，将上游请求副本规范为流式，并在收齐后返回
完整结果、工具调用及用量。显式 `use_websocket=false` 仍选择 HTTP/SSE；该本地开关不进入上游请求体。
下游 WebSocket 帧仍遵循原来的流式协议，不接受 `stream=false`。

### Chat 兼容边界

在官方 v3.62.1-rc.5 兼容基础上接入 v3.63.1-rc.2 `66a9e4798f1400985c62b24d2b699f8414a93cd5` 的工具历史修复。Chat 原始正文参与路由和选号，随后由 Codex/xAI 直接转换为 Responses，或由 AGY 转换为 GenAI。不会为转换再次选号。
默认 stream=false；流式与非流式都保留请求模型身份。工具、结构化输出、reasoning_effort、文件/图片和搜索字段按公共校验及所选目标的具体能力处理，目标不支持的参数返回字段错误；不能把转换支持当作上游模型支持。
`stream_options.include_usage` 控制流式用量分片。Chat 正文中的 `use_websocket` 不是该转换协议的传输开关；上游 HTTP/WS 由 Provider 的连接池配置及选择策略决定。普通账号并发、身份、出口和亲和仍由原链路控制。

每轮仍须提交完整的 `messages`。使用 Codex OAuth 上游 WebSocket 时，Chat 的 JSON 与 SSE 请求均可增量续接。
对于 `store=false` 的生成请求，网关先应用隐私规则，再在同一物理连接上核对 Client Key、入口协议、模型、工具、推理等配置和完整历史前缀。
匹配时只向上游发送 `previous_response_id` 和剩余输入（可为空），工具定义及本轮元数据仍随请求发送。实际用量以上游返回为准。

上一轮必须只有一条可原样回填的助手纯文本回复，或一次调用 ID、函数名和原始参数均匹配的普通函数调用。
历史被编辑、换连接、含推理项、拒答、多项输出或不能完整回填时发送完整输入。仅流式分片中出现的非空标注或 `logprobs` 也会阻止续接；
完成事件与响应状态不一致时，下一轮同样发送完整输入。同一轮的分片、完成项和终态可省略输出项 ID，
但提供时必须是相同的非空字符串，否则下一轮发送完整输入。跨轮回填允许重建消息 ID。连接只保留响应 ID、项数和摘要。
Chat 与原生 Responses SSE 分开匹配；原生 Responses 非流式、显式续接、下游 WS 和预热不使用此优化。

Codex 转换为 Chat 流时，收到首个无输出的 `response.created` 或 `response.in_progress` 就发送
`role: assistant`。如果只有这个角色帧，且满足既有安全重试条件和预算，仍可重试或换号。
同一请求沿用响应 ID、创建时间和原始模型，角色帧只发一次。交付正文、推理或工具调用等实际输出后不再透明重试。

API 接收 Provider 返回的 Chat wire，并用官方累加器及交付校验器检查身份、工具、终态、usage 和 DONE。未知辅助事件按目标转换合同处理，终态后继续产生业务输出失败。缺少用量保持未知，结算不造数。
HTTP 提交前保留可下发的上游状态、正文和头；转换/无效响应失败沿官方错误边界返回。提交后只发送 Chat error 和一次 DONE。成功 finish/usage 等待执行收尾，不在取消、提交失败或缺少终态时伪造成功。
API 的旧 Chat→Responses 转换及旧拒绝字段清单已退役。原生 Responses 的独立恢复规则保持。具体接入与验证见 `docs/chat-official-parity.md`。

Chat 中 system/developer/assistant 的缺省、null、空字符串正文及空工具调用列表按空占位处理；空数组仍保留有效工具调用和拒绝历史。全部为空占位时返回 400。文本块显式 `text:null` 作为空字符串，缺少 text 或其他非字符串仍拒绝；保留空白及缓存断点。函数 `parameters:null` 按省略处理。可选映射值为 null 不覆盖已有目标字段。`stop` 在 GenAI 映射为 `stopSequences`，Responses 继续忽略。

Chat 转 Responses 时，显式 `tool_call_id` 可跨消息配对，每个调用只接收一次结果。
ID 缺省或为 `null` 时，具名结果作为独立输出并保留 `namespace`，匿名结果按当前批次的调用顺序配对。
重复或无法配对的结果省略；遇到非 tool 消息仅结束匿名结果的当前批次，显式 ID 仍可匹配历史调用。最终无有效输入返回 400。
显式空 ID 仍返回字段错误；可选调用 ID 为 null 按省略处理，具名独立结果可保留 namespace。公共入口保留原始历史，由选中 Provider 转换；Messages 和 GenAI 仍要求有效 ID 及匹配历史。
工具结果字符串若是仅含文本块和内联 Base64 图片块的 JSON 数组，且至少包含一张图片，按内容块转换；其他字符串保持文本。
自定义 grammar 格式展开到目标支持的结构。Codex OAuth 出站将不合法或冲突的工具名映射为合法别名，
超长历史 call ID 成对缩短，JSON/SSE 返回时恢复客户端工具名称；不改变客户端原始正文。
`web_search_preview`、`web_search_preview_2025_03_11` 在顶层、历史工具声明和 allowed-tools 选择中归一为
`web_search`，未知未来别名保留。此规则不承诺模型实际支持相应工具。

### 显式上下文压缩

`POST /v1/responses/compact` 要求非空 `model` 和字符串/数组 `input`，允许
`instructions` 字符串或 null。普通请求不会自动触发它，不增加每次请求的预计算开销。
该操作经正常模型及账号准入后，使用账号绑定的 HTTP JSON 请求 `/codex/responses/compact`；
模型映射、代理、设备身份和用量结算复用现有实现。

响应原始 JSON 和不透明 `compaction.encrypted_content` 保留，可作为后续 Responses
输入。非 null `previous_response_id` 明确拒绝，要求提交完整输入，避免无法确认所属账号时
跨账号续接。`stream`、`background`、`use_websocket` 在此入口不支持。
收到空/损坏的压缩结果不得成功；缺失用量不得猜成零费用。
New API 若在请求投影时移除 tools/reasoning/text 等字段，此入口不能恢复它们。

### 图片上传

multipart `/v1/images/edits` 在鉴权后解析 `image`、`image[]` 或 `image[数字]`，
最多 16 张 PNG/JPEG/WebP，遮罩 `mask` 最多一张且为 PNG。单部分最多 50 MiB，
整个表单最多 64 MiB，超限 413；图片签名与媒体类型须一致。要求非空 model/prompt，
未知、重复或冲突字段返回 400；暂不接受压缩 multipart 或流式图片响应。

上传图片转换为 `images[].image_url` 的 data URL，遮罩为 `mask.image_url`，随后进入
原图片路径，不写本地文件、不主动抓取 URL、不新增编排模型。已有 JSON 请求不重建，
响应也不改变。本地模拟只验证上传转换和路由，不能证明 Codex 私有图片后端接受该格式；
真实编辑、工具权限及压缩能力仍须有可用账号后验收。

### 入站与传输

Responses HTTP 先鉴权，成功后才读取正文。`request_trace` 的收包时间从请求进入网关开始计算，
包含鉴权和分块接收期间的处理时间，与分块 zstd 解压时间有重叠，不能把各阶段直接相加。
分块接收未压缩或 zstd 正文时可预计算长字符串摘要。仅无 `previous_response_id` 的流式请求
可在历史匹配时复用摘要，且必须核对完整字节；未命中或内容已改写时重新计算。
响应请求 ID 按 x-request-id、x-oai-request-id、x-openai-request-id、x-ms-request-id 顺序选择合法非空值；最终错误头优先于旧 opening 身份，x-gateway-request-id 继续标识网关请求。

`POST /v1/responses`、Chat 和 compact 在鉴权后按 `Content-Encoding` 解压，再解析 JSON；支持单一 `gzip`、
`deflate`（zlib 封装）和 `zstd`，缺省、空值或 `identity` 直接使用原始正文。gzip 多成员与 zstd
多帧连续解码，所有成员或帧共用鉴权时的 `responsesMaxDecompressedBodyBytes` 上限（默认 64 MiB，
最高可配置为 256 MiB），超限返回 `400 request_too_large`。zstd 回溯窗口独立限制为 64 MiB，
不能满足该限制的帧按解码失败处理。这个限制保护入站解压资源，不是
模型上下文或 Token 上限，也不新增这些 JSON 接口未压缩正文的长度限制。
[语音听写](#语音听写)使用同一配置限制完整的 multipart 表单，超限返回 `413`。
不支持的编码、逗号分隔的叠加编码和重复 `Content-Encoding` 头返回
`400 unsupported_content_encoding`；压缩正文损坏、截断或解压后不是合法 JSON 返回
`400 invalid_json`。本地错误不包含原始正文或解压库细节。WebSocket 文本帧不经过这条解压路径。
Responses 不透传下游的逐跳头、反代元数据（如 `cf-*`、`x-forwarded-*`、`forwarded`、`via`、
`cdn-loop`）以及 `Accept-Encoding` / `Content-Encoding`。链路元数据和编解码能力
由各段传输层独立管理；其余业务扩展头继续透传，不使用固定业务头白名单。
此规则同时适用于上游 HTTP 和 WebSocket，不影响上游响应的 `cf-ray` 等诊断信息。

另外过滤下游 `x-stainless-*`、`sec-ch-ua*`、`sec-fetch-*`、`Origin` 和 `Referer`；
这些字段描述的是下游 SDK、浏览器和页面环境，不作为网关出站身份继承。
先提取 `session_id` 的会话语义，再丢弃其原样透传值；同时存在时仍以 `session-id` 为先。
`openaiRequestSettings.correlationScope` 控制出站会话、线程、窗口和显式缓存键的映射。
默认 `client_account` 按可信 Client Key ID、所选本地账号 ID 与原始标识稳定映射，换号首包即使用新映射。
`client_key` 只按可信 Client Key ID 与原始标识映射，同一 Key 换号沿用映射，不同 Key 仍隔离。
Responses 的规则覆盖 HTTP/WS 请求头、正文、`client_metadata`、对象或字符串形式的轮次元数据及 `ws_request_header_*` 副本。
换号时清除旧账号的 `ws_request_header_oai_client_session` 和轮次状态，不改变原始选号锚点。
换号首包只从出站副本移除 `encrypted_content` 为非空白字符串且未被引用的 `reasoning` 项。
显式 `item_reference`、仅含 ID 的引用、压缩历史及工具密文仍保留。下一次同账号请求不再过滤。
即使 `prompt_cache_key` 与会话编号同值也保留其映射，未提供时不补造；不影响本地选号和历史匹配。
安装编号继续使用选中账号的持久设备及 Key 安装种子。无 Client Key 的后台请求和 Live 按安装身份映射会话；文件、原生 response ID、连接及账号状态仍遵守原有归属。
未知业务头不受上述下游环境头过滤影响，原始入站头仍供本地鉴权、CORS 和观测读取。
除 Responses 明确换号时清理外，保留 `traceparent`、`tracestate`、`sentry-trace`、`baggage` 及对应
`ws_request_header_*` 副本，包含重复头、client metadata 和对象/字符串 turn metadata。
`x-openai-fedramp` 同样在明确换号时清理客户端值。所选账号的 OAuth 声明或 PAT 的 `whoami`
结果为 FedRAMP 时，模型请求仅发送一个由网关设置的 `x-openai-fedramp: true`，客户端不能覆盖。
地域及账号路由头仍以部署配置为准。
按官方 `ad7ed6ba`，已认证 Responses HTTP/WS 使用经过账号/Key 隔离的有效非空
`x-codex-installation-id`，配置的 Responses 上游同样适用。Guardian sampler 不补该头；
模型目录与独立 Images/JSON、Live 不发送安装头，也不接受下游伪造值。
正文设备身份和账号/Key 隔离保留。真实 UUIDv7 关联标识保留创建时间，其他值使用 64 位十六进制摘要；
UUIDv7 加规范 u64 的窗口保留后缀，context window 独立映射。普通显式缓存键独立于线程，
同 scope 的相同原值映射相同；没有传缓存键时不补造。turn 引用和加密内容保持原值。
常规 Responses、Images 和 Search 的 `prediction_source_thread_id`、`guardian_classifier_source_thread_id` 与线程、父线程、派生来源
`forked_from_thread_id` 共用上述关联映射域。
`prediction_source_turn_id` 和 `clientUserMessageId` 仍取客户端原值。选号、续接归属使用原始锚点。

常规 Responses 的 `prompt_cache_key` 有三种明确引用线程的例外：Guardian 审核请求的
`guardian:<uuid>` 必须匹配 `client_metadata.x-codex-parent-thread-id`；分类请求的
`guardian-v2:<uuid>` 必须匹配 `client_metadata` 下字符串 `x-codex-turn-metadata` 中的
`guardian_classifier_source_thread_id`；非 Guardian 的 `memory_consolidation:<uuid>` 必须匹配
同名子任务和父线程。仅 UUIDv7 匹配时保留前缀，后缀与对应线程一起映射。
角色、前缀或来源不符、UUID 无效时仍按普通键整体映射，不因角色头或模型名推断关联。

常规 Responses 的 HTTP 和 WS 出站副本先按本次画像同步自动 Git 快照的 `appServerVersion`、`appVersion`，
再按关联范围映射 `sessionId`、`threadId`，应用显式隐私规则。两次投影各自遵守 1 MiB 限制。
只更新已有的字符串或 null 版本字段，非 Desktop 的应用版本置 null；不改普通对话、项目内容或真实工具结果。
完整的独立自动快照不占用工具调用配对，因而不会阻止已配对的旧 `custom_tool_call` 移除不兼容的
`fc_` 项目 ID。显式 `call_id: null`、损坏快照、加密或带引用的历史不因此放宽。
Responses 转发当前请求回传的 turn-state；不从历史会话补取，明确换号时清除。
`x-codex-turn-id` 按普通业务扩展头透传，不再提取为内部轮次字段；正文、`client_metadata` 和 `x-codex-turn-metadata` 的轮次信息继续有效。
WS 握手的轮次状态与元数据头仅用于首次执行，当前帧的状态优先；帧元数据和原始请求头分别转发。
Beta 和计时选项按收到的请求头透传。轮次状态不授予未知 response ID 或其他账号状态的使用权。

OpenAI Responses 在统一请求编码阶段，将 `input` 数组中显式指定
`type: "message"` 且 `role: "system"` 的消息转换为 `role: "developer"`。
仅修改编码副本，原始入站请求保持不变；消息内容、顺序、扩展字段和顶层
`instructions` 保留，不递归修改嵌套角色，也不修改省略 `type` 的消息。
HTTP/SSE 与 WebSocket 共用此规则，发送阶段不再重复转换角色。

选定 OAuth 账号并完成身份范围处理后，只对 `input` 数组内显式 `type: "reasoning"`
项移除顶层 `status`；有非空字符串 `encrypted_content` 时，同时移除非空数组 `content`。
明文 `reasoning_text` 在可无损转换且没有现有摘要时转为 `summary_text`。
除上述明确换号过滤外，保留加密内容、未知类型及嵌套字段。不因此增加重试、
更改账号选择、缓存键或允许跨账号复用密文。流内明确 `invalid_prompt` 归类为请求错误，
不作为账号不可用或容量累计冻结的依据。

Responses 使用上游 HTTP/SSE 时，每次尝试从发送起，连接、上传、等待响应头和读取错误正文共用 300 秒，
连接另有 15 秒上限。错误正文超时保留已知的上游状态和请求 ID，不透传残缺正文或据此重放请求。
成功响应头开启独立的 300 秒正文空闲计时，每收到一个数据块重新计时，不限制持续输出的总时长。

Responses WebSocket 用文本 `response.create` 发起生成，同一连接串行执行。当前响应期间收到的后续创建帧
留在有界接收队列中，待当前响应完成终结和写出后再逐条校验、准入与执行，不因请求提前到达而断开。
接收队列容量为 32 个事件，超载仍关闭连接；Ping/Pong、客户端关闭和服务关闭不等待队列中的请求执行。

控制消息不创建新的推理请求。复用同一条上游 WebSocket 后，只忽略 `response_id` 与上一轮终态非空 ID
完全相同的 `response.interrupt.accepted` 和 `response.interrupt.failed`。这两种迟到回执不算本轮首帧，
不改变重放条件；本轮回执、归属不明的回执及未知事件仍按原顺序交付。

上游 WS 每 25 秒发送 Ping 保活并回复上游 Ping，Ping/Pong 写入最多等待 5 秒，不设等待 Pong 的断开期限。
绑定的上游 WS 发生 Close（任意关闭码）、EOF 或读写失败时，网关在当前请求结算完成且下游空闲后
以关闭码 1000 和 `Reconnect with full input.` 通知客户端重连。已接收的创建请求先按原合同执行，
新请求绑定的新上游不受旧连接失效通知影响；续接竞争仍遵守完整重放合同。

入站背压期间暂停主动 Ping，恢复后跳过错过的 tick；心跳不刷新业务空闲或连接池回收时间。
下游 WS 独立探活；Ping/Pong 不跨段转发，也不转换为 SSE 事件。

下游 WS 无法消费的裸 `error` 会依据已有响应快照包装为 `response.failed`；
带非成功 `status`/`status_code` 的错误，以及 `websocket_connection_limit_reached`、
`previous_response_not_found` 控制错误仍保留原样。包装不增加重试、不生成成功用量，
也不把失败记为成功。

原生续接在仅交付可重放前导事件（如 `response.created`）后，若上游明确拒绝且满足完整重放条件，
WebSocket 错误帧仍返回 `status: 400` 和 `previous_response_not_found`，保留关联 ID 和上游等待提示。
客户端须移除旧 ID 并携带完整历史重发；网关不把原增量输入转交其他账号。
已交付语义输出、发送结果不明或普通限流不因该规则获得重放资格。

客户端使用 HTTP/SSE 时，OpenAI Provider 仍可能选择上游 WebSocket。
客户端配置的 `supports_websockets` 只控制第一段连接，不是服务端传输策略开关。
上游在响应终态前发送 Close 1000 仍属于失败，不能按“正常关闭”计为成功。

Codex OAuth 的 SSE 客户端可以每轮提交完整历史。复用同一上游 WS 时，若同一 Client Key 的
请求配置和历史前缀匹配上一轮已完成的输入、输出，网关使用 `previous_response_id` 和新增输入续接。
换连接或历史不匹配时发送本次完整输入。此优化用于 `store=false` 的流式生成请求；显式续接、
下游原生 WS 沿用各自的传输合同，不自动裁剪历史。启用隐私规则也允许该优化：先完成隐私改写，再比较实际出站历史；规则结果或配置不匹配时退回完整输入。

仅对 `/v1/responses` HTTP 流式请求，若上游 WS 以 400 `unsupported_persisted_item_context`
拒绝网关自动补入的 `previous_response_id`，且 `error.param` 正好指向该字段，网关在尚未提交输出且允许重试时，
用原账号重发一次本轮完整输入。优先使用新 WS，发送前可按原规则回退到 HTTP。
客户端显式续接、Chat 和已经输出正文的请求不触发此恢复。

符合自动续接条件且带非空完整历史的 HTTP 请求（Responses SSE、Chat JSON/SSE）优先复用空闲 WS。
有多条空闲连接时选择匹配历史前缀最长的一条，等长优先包含上次输出的匹配；取得连接后再次校验。
同一实例内每个连接池键遇到并发才按需扩至最多三条，共用账号建连限制和代理物理连接上限。
等待超时且允许回退时，改用 HTTP/SSE 发送完整输入。该优化不保证上游缓存命中，计费依据仍为实际用量。

携带 `anthropic-version` 时，模型列表返回 Messages 格式
`{ data, first_id, last_id, has_more }`。支持 `after_id`、`before_id` 和 `limit`，默认 20、
范围 1–1000；未知游标/无效数量返回 400。详情使用相同的显式头选择格式，不根据 User-Agent 猜测。

`Authorization` 和 `x-api-key` 仅用于鉴权，不选择模型目录的响应协议。

`GET /v1/models` 默认返回 OpenAI 兼容列表 `{"object": "list", "data": [...]}`；请求携带非空
`client_version` query 参数（Codex 客户端）时改为返回 Codex 专用目录合同 `{"models": [...]}`。

OpenAI 后台按账号、凭据版本和套餐保存成功目录，重启先从数据库恢复，不等待全池联网；
客户端读取只检查本地资格，不按 `client_version` 触发远端查询。账号失败保留其最后成功目录，
成功空目录撤回旧条目；当前授权范围没有可用目录时返回 `503 model_catalog_unavailable`。
同名模型取合法来源的完整对象，不跨账号拼接字段。旧 Excel 合成目录不授予原生模型权限。

Codex 专用目录中的 `context_window` 与 `max_context_window` 分别表示默认上下文窗口和可覆盖上限。
OpenAI Provider 独立传递上游目录中的对应字段；任一值未知时，对应字段仍存在且为 `null`，
不会用另一个字段补齐，网关也不通过部署配置覆盖这些值。xAI 目录只声明一个窗口，
其 Provider 继续将该值同时作为默认窗口和可覆盖上限。

OpenAI 路径保留客户端 Responses wire 语义：请求 body 的未知字段和字段顺序保持不变（受控模型
映射除外），HTTP SSE 与 WebSocket 的上游业务事件字节原样转发，response ID 按 opaque 值处理而不
假设 UUID 或固定长度；OpenAI 上游错误 envelope 和允许下发的 opaque header 值也不由 canonical
观测结果重写，前述 WS 裸错误的交付包装除外。Images 的原始 JSON 请求不读取或重建，也不要求或映射模型字段；它固定使用 OpenAI Provider，
只在原始字节之外完成账号选择、鉴权头替换和端点路由，成功与失败响应正文同样保持原始字节。
`/v1/alpha/search` 使用相同的 OpenAI Provider 原生端点边界：body（包括 `model`）不解析、不映射，
`x-codex-turn-metadata` 在移除客户端账号身份并按当前 lease 重写 installation ID 后转发；上游账号
Authorization、Cookie 和 account ID 始终由代理管理。客户端标识默认按所选画像构造，仅显式透传时沿用平台允许的请求头。xAI 原生 Responses 保留原始 SSE，仅旁路提取生命周期、用量和计费；Chat 在 xAI Provider 内从原生事件转换。原生续接失效返回 `previous_response_not_found`，由客户端提交完整历史重发；网关会话只保留账号和 session 元数据，不拼装正文。

原生 OpenAI/xAI 出站会过滤下游代理、CDN、浏览器和 SDK 环境头，保留普通业务头及多值字节。Grok 会话和分组按下游 Client Key 隔离，已知换号清除旧追踪头。
上游结构化错误的 message/code/type 会透传给客户端，其中内嵌的账号指纹 UUID 已脱敏。模型映射是
全局精确映射，未命中时模型名原样交给候选 Provider；分组只限定账号集合，不参与模型改名。

OpenAI 的 Responses HTTP 请求协商 `zstd,gzip` 并流式解压；WebSocket 帧另行协商。
Chat 转换和预热默认请求省略 `tools,usage.attribution` 与 `delta.sequence_number,reasoning.added.encrypted_content`，
显式传入的 `x-codex-exclude`、`x-codex-exclude-stream-fields` 分别优先。原生 Responses 不主动裁剪。
非透传画像只同步已有字符串 `client_metadata.originator`，不新增或替换其他类型的值。
`tool_rate_limit_exceeded` 是工具级限流，保留上游错误，不据此冷却账号或模型。

OpenAI 明确返回 `server_is_overloaded`、`slow_down` 或模型容量不足错误时，代理在允许安全重放且
尚未交付输出的前提下，按 `requestTuning.maxSameAccountRetries` 在同账号退避（默认额外 3 次），
耗尽后才考虑通过现有调度换号。普通可重试的 `503 server_error` 共用本账号次数，但耗尽后返回最后错误，
不因此换号；其本地退避基准最多 2 秒并另加抖动。容量拒绝的默认间隔从 500ms 开始，
无有效上游提示时，默认指数退避单次不超过 8 秒；有效 `Retry-After`（秒数或 HTTP 日期，
包括 0）优先。重试仍受既有次数、活动租约、取消和交付边界约束，不新增换号预算。
若上游错误包含 `NO_MORE_RETRY`，跳过同账号恢复及等待；是否能换号仍按安全发送、
已交付输出、续接归属和既有换号次数判断，不能凭这个信号绕过限制。
已发送且命中官方错误码闭集的容量失败计入智能调度健康分，不触发 Provider 全局熔断，也不作为账号额度耗尽；
账号冷却继续由独立错误保护规则决定。最终 `server_is_overloaded` / `slow_down` 投影为
`server_error`，HTTP/WS 数字状态为 503。各类错误均保留上游实际提供的
`Retry-After` / `retry-after-ms`，不自行生成等待头；保留关联 ID、其他字段及内部原始诊断。
安全换号后的客户端完整重发指令也保留原失败的等待提示，已有恢复响应头优先，原 HTTP 头其次，
最后读取原流事件及响应正文中的等待头。
只有明确支持过载处理的容量拒绝且建议等待严格超过 `requestTuning.maxRetryAfterSeconds`（默认 240 秒），
才应用 `overloadWaitAction`。`return_error` 返回原错误，不迁移绑定；`retry_same_account`
按 `overloadRetryDelaysSeconds` 重试，沿用现有同账号次数、总尝试和截止时间。原生精确续接只在原连接
上重试最后一次成功的响应 ID，失败轮次不会成为新起点。重试成功不下发失败轮次的等待头。
默认 `switch_account` 或同账号重试不可用时，仍须满足换号条件。
原生续接在有效输出前可安全换号，且有持久会话绑定、
替代账号及换号预算时，先迁移绑定，再返回 `previous_response_not_found` 要求客户端携带完整历史。
当前增量输入及原账号的 `previous_response_id` 不发送到新账号；不满足条件则保留当前错误。

OpenAI 原生生成请求的 HTTP 与 WS 新连接共享最多 4 次建连、30 秒的启动预算。请求明确未发送时，
HTTP 遇到 TLS 握手意外中断（EOF、TCP 重置）等瞬时建连失败，或 WS 新建连接遇到
连接拒绝、网络不可达等瞬时故障，先在原账号上恢复，再按预算重选。
HTTP 建连重试按 200、400、800ms 指数退避，每次加入约 ±10% 抖动；剩余时间不足以
完成退避时不再等待。允许换号且至少还可建连两次时，首次同账号重试最多使用一半剩余
建连时间，并为重选保留一次建连机会。WS 仍按自身传输策略重试或回退 HTTP。
首次建连后的恢复退避和重新选号也受剩余启动时间限制；更早的请求截止、取消和排队
截止仍有效。首次选号不消耗启动时间，已发送请求的响应时长也不受此窗口限制。
关闭忙时等待时，同号建连退避至少覆盖本次尝试尚未过去的账号请求间隔，不占用等待
名额或执行槽，重新准入仍检查实时资格和间隔。间隔无法在剩余时间内满足时，仅在已有
换号预留且原退避仍可容纳时改试其他账号。开启忙时等待时继续使用原队列。
显式绑定 IPv6 也按原始 TLS 握手错误分类，不降级到 IPv4。证书、TLS 协议和配置错误
不进入该恢复；已发送或发送状态不明时不能据此重放。
确认账号代理 TCP 入口不可达后，本请求跳过相同主机/端口的账号；
下一请求重新尝试。SOCKS/CONNECT 隧道拒绝不能直接证明代理入口不可达。
无替代账号时，已确认坏入口返回原错误；其他瞬时失败可继续用原账号剩余预算。
固定账号、严格子线程根归属、取消、截止和安全重放边界继续生效。
独立 Compact、图片、搜索和 Live 通话创建不使用生成请求的启动窗口。明确未发送的瞬时 HTTP
建连失败，在允许重试时仍按 500ms、1 秒最多退避两次，只重试原账号，受总路由次数约束。
这些尝试不占同账号业务重试次数，也不因 `maxSameAccountRetries` 的设置而增减。
明确额度耗尽继续走现有账号隔离与安全换号流程，
包括 WebSocket 握手返回的 429；不会因其长 `Retry-After` 而转入同账号传输恢复等待。

本地 Codex 可用范围内的账号池因额度耗尽而拒绝时，返回 `429 usage_limit_reached`。
同一账号取所有阻塞窗口中最晚的重置时刻，池内取最早的完整未来时间；
未知或已过期的提示不参与计算。存在有效时间时，错误对象增加 `resets_at`（Unix 秒）和
`resets_in_seconds`（向上取整），HTTP 返回对应的 `Retry-After`。
已发保活的 Responses SSE 和 WebSocket 在错误事件内附带建议，不修改已交付的 HTTP 状态。
真实上游错误保留原有透传逻辑；提示时间不改变后台额度复查时间、计费或周额预测。

## 4. 管理员认证

| 方法 | 路由 | 请求 | 说明 |
| --- | --- | --- | --- |
| `POST` | `/api/admin/auth/login` | `{ username?, password }` | 创建管理员会话并设置 Cookie |
| `GET` | `/api/admin/auth/status` | 无 | 返回当前 Cookie 是否已认证 |
| `POST` | `/api/admin/auth/refresh` | 无 | 检查 Cookie 并按需续期，返回 `authenticated`，有效时更新 Cookie |
| `POST` | `/api/admin/auth/logout` | 无 | 删除当前会话并清除 Cookie |
| `POST` | `/api/admin/auth/password` | `{ currentPassword, newPassword }` | 仅管理员会话可修改密码，成功后撤销所有旧后台会话 |

改密必须提供当前密码，单独的管理员 API Key 不授予改密权限。新密码去除首尾空白后至少
12 个字符，原文最多 1024 字节，不接受控制字符、常见弱口令或与当前密码相同的值。
每位管理员的所有会话共用 15 分钟内 10 次改密尝试额度；存储不可用时拒绝改密。
密码与安全审计在一个 PostgreSQL 事务中提交，并检查原密码哈希未被并发修改。
后台会话绑定已加盐密码哈希的摘要，密码更改后旧会话即使仍在 Redis 中也不再通过认证。
不含该摘要的旧版后台会话需要重新登录；管理员／客户端 API Key、上游账号 Cookie 和凭据不受影响。

续期不能超过登录时确定的绝对有效期，且必须通过当前密码摘要校验和 Redis 原子比较。
旧会话没有绝对有效期字段时仅检查、不延长；过期、退出或改密撤销的会话不能复活。
前端首次进入页面只读 status；点击、滚动和聚焦不再触发续期。业务接口鉴权失败时
共用一次 refresh，失败请求及恢复期间的新请求等待该结果；成功后原请求最多重放一次。
登录、退出和续期按先后次序处理，旧请求不能覆盖新认证状态。已过期或撤销的会话仍需重新登录。

## 5. 账号

账号 API 使用统一路由，不存在 Provider Instance 或 Provider 专属账号路由。需要 Provider 的请求只接受
`provider: "openai" | "xai"`。

可选 `customName` 是本地展示名称，不改变账号凭据、上游姓名或邮箱。原始输入最多
512 UTF-8 字节且不含控制字符，校验后去除首尾空白。编辑时省略保留，`null` 或空白清空；
导入时省略或空白保留已有名称。数据库通过追加迁移 `0080_account_name_bytes.sql` 对齐边界。

| 方法 | 路由 | 主要 query/body | 说明 |
| --- | --- | --- | --- |
| `GET` | `/api/admin/accounts` | `page`、`pageSize`、`provider`、`groupId`、`search`、`status`、排序字段 | 分页查询账号与汇总 |
| `GET` | `/api/admin/accounts/detail` | `accountId` | 查询账号详情、额度和本地用量 |
| `GET` | `/api/admin/accounts/export` | `accountIds`、`confirm=export_sensitive_accounts` | 显式导出最多 200 个账号的敏感 Provider 文档 |
| `POST` | `/api/admin/accounts/import` | `{ provider, data, settings?, outboundProxyId? }` | 导入或按上游身份更新账号，可同时应用调度、分组设置与默认代理 |
| `POST` | `/api/admin/accounts/refresh` | `{ accountId }` | 按账号认证方式刷新凭据，不刷新额度 |
| `POST` | `/api/admin/accounts/recover` | `{ accountId }` | 停用账号仅启用；已启用账号显式清除本地错误/额度/cooldown，不访问上游 |
| `POST` | `/api/admin/accounts/rotate` | OpenAI rotation 字段 | 手工替换 OpenAI OAuth token |
| `POST` | `/api/admin/accounts/update` | `{ accountId, enabled, concurrencyLimit, rpmLimit?, weight, groupIds, outboundProxyId? }` | 更新调度、并发、账号 RPM、权重（1–100）、分组与出口 |
| `POST` | `/api/admin/accounts/batch-update` | `{ accountIds, enabled?, concurrencyLimit?, rpmLimit?, weight?, groupIds?, outboundProxyId?, ... }` | 1 至 1000 个不重复的账号，至少指定一项更改；同一事务只更新指定字段 |
| `POST` | `/api/admin/accounts/delete` | `{ provider, accountIds, deleteRelogin? }` | 每次删除同平台 1–200 个账号；管理页分平台串行分批，失败停止，保留未确认成功的勾选 |
| `POST` | `/api/admin/accounts/schedules/query` | `{ scope, page, pageSize, revision?, search?, groupId?, targets?, clear?, summaryMinute?, includeSummary? }` | 查询排班目录、草稿投影及覆盖统计 |
| `POST` | `/api/admin/accounts/schedules/update` | `{ revision, policy?, targets, clear? }` | 按配置版本原子保存排班，返回新版本 |
| `GET` | `/api/admin/accounts/quota` | `accountId` | 读取当前额度，不强制访问上游 |
| `POST` | `/api/admin/accounts/quota/refresh` | `{ accountId }` | 访问 Provider 并刷新额度，同时同步额度所属状态 |
| `GET` | `/api/admin/accounts/subscription` | `accountId`，可选 `expectedProxyId` | 只读当前订阅和付款状态，不查询个人资料 |
| `GET` | `/api/admin/accounts/personal-info` | `accountId` | 按需汇聚 OpenAI/Codex 官方个人资料、累计活动与订阅信息，不更新额度或 credential |
| `GET` | `/api/admin/accounts/reset-credits` | `accountId` | 查询 OpenAI 上游主动额度重置卡，不读取本地库存 |
| `GET` | `/api/admin/accounts/devices` | `accountId` | 按需查询 OpenAI OAuth 登录设备和版本 |
| `POST` | `/api/admin/accounts/devices/sign-out` | `accountId`、`version`、`scope` 和对应确认字段 | 登出单台或全部设备 |
| `GET` / `POST` | `/api/admin/accounts/reset-credits/automatic` | 查询传 `accountId`，保存另传 `revision`、`config` | 读取或更新单账号自动用卡策略 |
| `POST` | `/api/admin/accounts/reset-credits` | `{ accountId, creditId?, redeemRequestId }` | 使用 UUIDv4 幂等键消费一张 OpenAI 上游重置卡 |
| `GET` | `/api/admin/accounts/models` | `accountId` | 优先读取 Provider 模型目录缓存，缺失时有限实时拉取；返回 `{ models, observedAt, observedAtDisplay }` |
| `POST` | `/api/admin/accounts/models/refresh` | `{ accountId }` | 强制拉取最新模型并覆盖缓存，响应结构与模型目录查询相同 |
| `POST` | `/api/admin/accounts/connection-test` | JSON：`accountId`、`modelId`、`interface`、`stream`、`prompt` | 通过 SSE 返回实时连接测试事件，不作为业务 Responses 用量记录 |
| `POST` | `/api/admin/accounts/oauth/start` | `{ provider, name, accountId?, outboundProxyId?, credentialProxyId? }` | 创建授权流程；`accountId` 表示重新授权 |
| `POST` | `/api/admin/accounts/oauth/complete` | `{ provider, flowId, callbackUrl, settings? }` | 消费 OAuth callback；首次授权可附带账号设置，重新授权保留原设置 |

模型目录查询和刷新响应中的 `observedAt` 表示 Provider 最近一次成功获取目录的时间，
`observedAtDisplay` 按部署时区格式化；Provider 未提供观察时间时分别返回 `null` 和 `—`。
`models` 只表示上游目录返回了这些模型 ID，不表示所有端点均已验证可用。
连接测试仅验证所选模型在 Provider 测试路径上的请求；目录观察时间不改变路由或账号能力判断。

OpenAI 后台目录发现保留 15 秒总预算；失败按账号、凭据版本和套餐独立退避，从 1 分钟倍增至最多 1 小时。
手动刷新及到期重试的凭据读取限 15 秒，网络响应头和正文分别按 30 秒无进展判断超时，持续收到正文可超过 30 秒。
前端手动刷新不额外设置总超时，关闭相关组件或更换目标会取消请求；其他平台保留原来的前端时限。

账号列表、详情和额度响应的 `quota.modelRateLimits` 返回当前凭据版本仍有效的模型限流：
`[{ model, until, untilDisplay }]`。只有部分模型受限时，目录可显示 `rate_limited`，但整账号的
`rateLimitedUntil` 不因此伪造；其他模型仍按自身资格选择。到期后界面重新读取状态、筛选和统计。

原生 Codex 的 `turn_rate_limit_exceeded` 只记录当前账号、凭据版本、上游模型的冷却，优先使用
Retry-After，缺省 60 秒；成功反馈不提前清除该模型限流，当前已发送失败不因记录冷却而透明重放。
后续选号因模型限流无可用账号时提供重试提示；HTTP 的 Retry-After 向上取整为秒，WS 同时保留可用的错误头。
严格绑定、固定账号及根/子线程归属继续生效，不能为回避冷却跨越账号授权范围。

账号列表的单行调度开关和跨页批量启停均用 `POST /api/admin/accounts/batch-update`
的 `{ accountIds, enabled }` 最小补丁，不回写列表中的并发、权重、分组或出口。
显式调度操作按管理员意图处理，不清除账号健康错误或额度限制。
批量成功仅取消本次提交的勾选；失败保留勾选。

账号列表支持以下稳定值：

- `provider`: `all`、`openai`、`antigravity`、`xai`；
- `groupId`: 分组 ID、`ungrouped`，或省略以不过滤；
- `status`: `normal`、`quota_exhausted`、`rate_limited`、`disabled`、`error`；
- `sortBy`: `name`（按列表主标题，不区分大小写；优先完整自定义名称，否则依次选取邮箱、原始名称、上游账号 ID、本地 ID 并取 `@` 前部分）、`status`、`planType`、`usage`、`lastUsedAt`、`reloginCount`、
  `groups`、`addedAt`（或 `createdAt`）、`expiresAt`；
- `sortDirection`: `asc`、`desc`。

账号目录先筛选、排序，再分页。`sortBy` 与 `sortDirection` 同时省略或成对传入，可使用等长的逗号列表，
例如 `sortBy=status,usage&sortDirection=asc,desc` 先按状态升序，同状态按用量降序。
不允许空项、未知值或重复字段（`createdAt` 与 `addedAt` 是同一字段）。所有指定条件相同时才按末列方向
比较本地 ID；若末列是套餐或分组，先比较创建时间。下游 Key 列表仍只支持单列。

省略排序时按本地创建时间 `addedAt` 降序，时间相同按本地 ID
降序（新号在前）。`sortBy=planType` 按套餐展示名排序，同名时依次比较创建时间和本地 ID，
三项均遵循 `sortDirection`。没有可用名称的账号
按“未知套餐”归组。`planType` 筛选仍匹配账号保存的原始值；`openai:<原始值>` 匹配同名别名组，
与 `provider` 取交集，不把额度快照补全值纳入筛选。

`sortBy=groups` 比较各账号按名称排序的小写分组名数组，同名按创建时间和 ID 排序；
未分组升序在前、降序在后。列表与详情的 `outboundProxySummary` 是绑定代理的名称、启用状态、
探测结果与地区摘要，不包含认证信息，不代表维护代理或代理池的实时出口。

管理目录状态优先判断启停：`enabled=false` 一律返回 `disabled`（页面显示“暂停”）；
启用账号再按凭据错误、额度耗尽、限流、额度上限暂停、正常的顺序派生状态。
`status=normal` 不包含暂停账号，`status=disabled` 包含所有关闭账号。
状态排序、数据库分页和全局 `summary` 采用相同口径，五态计数互斥且相加等于总账号数。
列表与详情复用现有状态解析器；启停不清除凭据、错误或额度记录，重新开启后展示真实状态。
“正常”不表示此刻并发空闲，也不保证满足某个请求的分组、模型或路由条件。

账号视图和 Dashboard 账号概览的 `planType` 保留原始值，`planTypeDisplay` 使用 Provider 给出的最终名称。
OpenAI 区分 `ProLite`、`Pro`、`ProMax`；`self_serve_business_prolite` 显示为 `Business Premium`，
`self_serve_business_usage_based` 显示为 `Business`。保留空格、括号和未知 OpenAI 套餐的原始拼写。
未提供专属名称规则的 Provider 沿用通用大驼峰格式。
账号套餐为空或 `unknown` 时，目录可从已观测的 OAuth 额度快照补全 `planType`：
OpenAI 使用 `plan_type`，Antigravity 使用 `tier.id`，xAI 使用 `subscriptionTier`。
Antigravity 的非空 `plan_description` 在不与账号套餐冲突时用作展示名。缺少展示名时
`planTypeDisplay` 返回“未知套餐”。排序不触发上游刷新，不回写账号套餐。

账号列表、详情及返回完整账号视图的刷新接口包含只读 `effectiveConcurrencyLimit`：
账号配置了 `concurrencyLimit` 时使用该覆盖值，否则继承本次查询读取的运行参数
`maxConcurrentPerAccount`。同一列表使用同一份默认值，后续查询会读取全局参数的变更；
原 `concurrencyLimit` 仍为可空配置字段，继承时保持 `null`，不会将有效值写回账号。
`rpmLimit` 同样返回账号配置值。更新和批量更新时省略即保留，`null` 继承全局 `maxRpmPerAccount`，
`0` 表示该账号不限，正整数上限为 4294967295。账号模板留空不会清除已有账号的 RPM 配置。
有效上限为 1–4294967295 的整数，`0` 不表示无限制，也不是合法配置。
该字段表示配置容量，不是剩余容量；停用、冷却或异常不会把它改成 `0`。

账号列表、详情及返回完整账号视图的刷新接口还包含只读 `reloginCount` 和
`lastReloginAt`（可空时间戳）。只累计失效重登功能成功登录并原位替换已有号池
账号凭证的次数；首次获取、首次入池、未推送、失败、普通 Token 刷新和手工 JSON
导入不累计。手动与自动重登使用同一统计，重复推送不重复计数。
计数从此功能启用起记录，不回填猜测历史；修改或删除 2FA 资料不清零，
账号原位重新导入保留计数，删除号池账号后新建则开启新的统计。

`GET /api/admin/relogin` 的每条资料同样返回 `reloginCount`、`lastReloginAt`，
对应的 `reloginAccountId`，以及只读布尔值 `hasTotp`。`hasTotp` 只表示该资料的
密码与 TOTP 材料通过本地格式校验，不返回或派生任何密钥内容；账号列表用它按
邮箱大小写无关匹配并展示 2FA 标记。按已锁定身份/工作区、明确工作区选择或唯一邮箱
候选关联号池统计；同邮箱多工作区未明确目标时计数为 `null`，不能将其当作 0
或合计值。尚未入池的资料计数为 0，账号 ID 和最近成功时间为空。

运行中的邮箱验证另返回可空 `emailVerification`：`challengeId`、`expiresAt`、
`state`（`waiting` / `verifying` / `resending`）、`notice` 和 `automatic`。
`notice` 为 `required`、`incorrect`、`resent`、`resend_limited`、
`mailbox_unavailable` 或 `mailbox_timeout`。该状态仅来自当前进程，不改变持久任务状态。
管理员 `POST /api/admin/relogin/input` 接受 `id`、`challengeId`、`action` 和可选 `code`：
`email_otp` 必须提交 6 位 ASCII 数字，`resend_email` 与 `cancel` 不接受 `code`。
200 仅表示受理，最终验证状态由列表轮询；验证码格式错误返回 400，未知字段或
字段类型错误沿用 422；任务结束、过期、
步骤变化或重复提交返回 409。取消复用任务取消与迟到结果隔离，不自动推送或重试。
请求验证码不回显、不记日志、不落库；所有入口仍要求管理员认证，列表和输入接口的
成功响应设置 `Cache-Control: no-store`。

凭证替换、成功事件去重和计数在同一数据库事务中提交；号池已提交而重登资料库
收尾失败时，计数仍保留，但资料状态仍按原合同进入“推送待核实”，不自动重放。
已有账号推送在提交前完成凭据格式与身份检查；此阶段失败只返回操作错误，保留
已获取凭据及资料版本，不标为“推送结果未确认”，可在修正原因后再次确认推送。
进入提交边界后的结果不明仍按不确定结果处理，不自动重放旧凭据。仅当数据库明确
回滚了版本冲突，且重新检查确认只是 Cookie 等不改变绑定的更新时，最多尝试三次
准备与写入；仍冲突则保留缓存凭据，提示重新推送，不要求重新登录。
正常响应 Cookie 更新不会使排队任务、账号菜单确认或已获取的新凭据失效，也不会
重置自动重登的失败次数。原账号删除、用户/工作区变化或真正替换过凭据仍拦截旧任务。
此规则不改变普通 JSON 导入、账号调度开关、设备身份或已有 State 的有效期。
OpenAI 原位替换接受重登文档中的 `email`、`account_id`、`type: codex` 元数据，
邮箱和工作区必须与新令牌声明一致，元数据不能代替令牌主体或覆盖原设备身份。

重登列表另有 `lastAttemptAt`，表示最近一次尝试开始时间，包括失败；不改变成功统计。
`maintenance.securityStatusStale` 为 `true` 时，`totpEnabled` 与 `passwordEnabled`
是未重新确认的缓存，不能作为当前状态或分步操作的依据。查询设备等操作不重置该标记。
`maintenance.totpProgress` 只包含排队、开始、结束时间、步骤和是否跳过停用。
排队时取消或领取失败时，`startedAt` 和 `step` 均为 `null`，不新增 `totpIssue`。
旧记录可能没有这些字段，不能据此推断操作成功。

`POST /api/admin/relogin/history` 接受 `{id,before?}`，按尝试 ID 倒序返回至多 50 条
`items` 和 `nextCursor`。记录包含 `source`、`startedAt`、`finishedAt`、`result`、
`message`、`accountId`、`workspaceId`、`pushResult`、`pushMessage`、`pushedAt`。
登录与推送结果独立，旧版未保存的详情不回填。
`POST /api/admin/relogin/totp` 接受 `{id}`，仅管理员可按需读取 `{secret}`；
响应 `Cache-Control: no-store`，审计只记录访问动作和条目 ID，不包含敏感内容。
账号更多菜单的立即重登直接调用已有 `/api/admin/relogin/accounts/queue`，仍提交
`entryId`、`revision` 与完整 `target`；队列接受不等于登录/推送成功。

重登列表新增 `importedAt`（可空）并按导入时间倒序返回，最新导入在最上方；
更新已有资料会更新导入时间，后台重登、开关调整和状态刷新不会改变该排序依据。
旧资料从有效 UUIDv7 ID 读取创建时间，无法还原时返回空值，不使用最近更新时间冒充。
`poolAccounts` 返回同邮箱的号池账号 `id`、`workspaceId`、`planType`、`enabled`、
`status`、`errorReason`、`errorMessage`，不含凭据。状态复用账号管理的运行状态解析，
暂停调度与凭据错误分别保留。缓存凭据“已验证”和历史“已同步”不能证明号池当前正常。
工作区设置只接受已知的同邮箱号池工作区或当前验证凭据的工作区；未知 ID 返回错误，
不清除现有缓存。实际登录仍需验证该工作区可访问及账号主体一致，不因本地记录绕过验证。

未锁定工作区的手动获取遇到并列最高套餐时，`status` 与 `recovery.state` 返回
`awaiting_workspace`，并返回 `workspaceChoices: [{ id, name, planType }]`。
候选只包含本次发现的并列最高工作区，按实际 ID 去重，最多 64 个；不包含会话或凭据。
名称可为空，最多 128 个字符；ID 非空、最长 128 字节，不含空白或控制字符。
等待不触发自动重试，不占并发；旧资料缺省候选为空。

`POST /api/admin/relogin/workspace/resume` 要求管理员权限，请求示例：

```json
{ "id": "relogin-example", "revision": 7, "workspaceId": "workspace-example" }
```

三个字段必填，拒绝额外字段。必须匹配当前资料版本、等待状态及候选 ID；原有目标账号
已删除或身份/认证绑定变化时拒绝。队列暂停或账号仍有任务时返回冲突。
成功仅将本次选定工作区的手动获取重新排队，返回空数据的普通成功 envelope，
不授权推送、不改已有推送目标或工作区模式。新会话重新验证工作区后缓存凭据，
仍由既有推送接口单独确认。不能用此接口处理原工作区自动恢复或推送不确定状态。

账号视图新增 `cumulativeCosts`，每个币种独立返回
`{ currency, estimatedAmount, estimatedAmountDisplay }`，金额沿用精确十进制字符串。
该字段独立于 `usage` 的当前额度窗口，在账号展开详情展示为“累计消费”：
同一账号原位重复导入、额度重置和请求日志清理不清零。只累计现有成功交付口径下有明确
费用的请求，一条请求只计入一次；无已知费用时为空数组，不代表零费用。
升级时从仍保留的有效历史请求补算，已经清理的历史不能恢复；删除后新建的不同账号 ID
不会自动合并历史。此统计不更改官方额度、消费计算或调度规则。

`outboundProxyId` 绑定已保存且启用的代理（测试结果不作为绑定准入条件）；省略或 `null` 保留当前绑定，空字符串清除绑定。
`outboundProxyUrl` 已从账号更新、批改和 OAuth start 请求中移除，传入会拒绝。先保存代理，再用 ID 绑定；导入文档中的代理 URL 仍按导入合同解析。
清除显式代理后按账号其他出口策略或部署默认出口执行。列表和详情只返回
不含认证信息的 `outboundProxyEndpoint`（未绑定显式代理时为 `null`）；只有显式敏感导出包含完整 URL。
OpenAI 推理、额度、重置卡、资料和订阅使用账号业务出口。OAuth 服务端交换、刷新和登录设备管理
优先使用独立维护出口，未单独配置时沿用业务出口。已选代理连接失败不回退直连；停用和删除见下节。
浏览器打开的第三方 OAuth 授权页仍使用浏览器自身网络。
账号出口与连接隔离见 [架构说明](architecture.md#账号出站代理)。

### 独立代理管理 / Managed Proxies

所有端点要求管理员身份。所有响应只返回去掉认证信息的 `endpoint`，不会返回完整 URL。
All endpoints require admin authentication and redact proxy credentials from responses.

| 方法 / Method | 路径 / Path | 请求 / Request | 结果 / Result |
| --- | --- | --- | --- |
| `GET` | `/api/admin/proxies` | `page`、`pageSize`（1-200）、`search`（名称） | `{ items, page }` |
| `GET` | `/api/admin/proxies/accounts` | `proxyId`、`page`、`pageSize`（1-200）、`search`（账号名称或邮箱） | `{ items, page }` |
| `POST` | `/api/admin/proxies/accounts/remove` | `{ proxyId, accountId }` | `{ configRevision }` |
| `POST` | `/api/admin/proxies/create` | `{ name, proxyUrl }` | `201 { record, configRevision }` |
| `POST` | `/api/admin/proxies/update` | `{ id, revision, name, enabled?, proxyUrl? }` | `{ record, configRevision }` |
| `POST` | `/api/admin/proxies/test` | `{ id, revision }` | 最新代理记录 / Proxy record with test result |
| `POST` | `/api/admin/proxies/probe` | `{ proxyUrl, useDeploymentProxy?, detectLocation? }` | 探测指定代理；空 URL 默认强制直连，`useDeploymentProxy:true` 则探测部署默认出口，两者不能同时指定 |
| `POST` | `/api/admin/proxies/delete-preview` | 非空且不重复的代理 ID 字符串数组 | `{ business, maintenance, pending, snapshots }` |
| `POST` | `/api/admin/proxies/delete` | `[{ id, revision, bindingSnapshot? }, ...]` | 与输入顺序一致的逐项结果，成功项含 `data.configRevision` |

管理页先冻结名称和代理版本，再一次预览全部勾选项。`business` 和 `maintenance` 分角色统计绑定，
`pending` 按未入池资料跨目标去重。`snapshots` 按代理 ID 返回关联摘要，不含账号或资料明细。
删除时把对应摘要作为 `bindingSnapshot` 原样提交；事务内核对关联，数量相同但对象或角色变化也返回单项 409，
须重新预览确认。显式 `null`、空串或错误格式为单项 400。兼容只传 `id`、`revision` 的脚本，
但省略快照时只检查代理版本，不校验关联是否变化。

删除单个代理也须提交单元素数组。旧版对象请求返回 422；空数组、超过 100 项或重复 ID
返回 400，整批不执行。重复 ID 检查先于单项解析，缺少版本或带多余字段不能掩盖重复。
受理后返回 HTTP 200，须逐项检查 `data` 数组：

- `{"status":"succeeded","data":{"configRevision":12}}`：已提交。
- `{"status":"failed","httpStatus":409,"code":40901,"message":"..."}`：单项失败。
  参数错误、冲突等不阻断其他有效项；服务不可用等严重错误停止执行后续项。
- `{"status":"skipped"}`：前序异常，未执行。

管理端按确认时的版本每 100 项分批，成功项取消勾选，失败和未执行项保留。
响应不完整或请求结果未知时停止后续批次，刷新核对，不自动重放。

`record` 包含 `id`、`name`、`enabled`、`endpoint`、`hasAuthentication`、`revision`、`accountCount`、
`lastTestAt`、`lastTest: { success, latencyMs, exitIp, message }`、`createdAt`、`updatedAt`。
未测试时 `lastTestAt` / `lastTest` 为 `null`。连通性失败返回 HTTP 200 和 `lastTest.success=false`；
记录版本过期、重复 URL 返回 409，并发测试满载返回 429。

代理默认启用。省略 `enabled` 保留当前状态；禁用保留连接配置和账号绑定，原本使用该代理的
后续请求改为部署默认出口，且不再使用该代理的地区/时区。重新启用恢复原绑定。禁用代理不可用于新绑定或新授权。
业务代理地址变更、解绑、删除或实际切换启用状态时，受影响的账号同时清除旧额度快照、观测时间和模型组限制。
已因额度策略暂停的账号保留暂停依据。换出口不会解除整号额度耗尽；仅改名称、地区、维护代理或重复保存相同配置不清快照。
每条删除独立检查导入锁和代理版本，在同一事务中解除业务代理绑定并写入审计，
保留账号凭据、身份和调度参数。每批只发布最后一次成功提交的配置版本。
独立维护绑定不会因禁用或删除而回退到默认出口；维护中断，需重新启用原代理或改绑。
未入池资料引用已删除代理时也需重新配置。列表的 `businessAccountCount`、
`maintenanceAccountCount` 和 `pendingProfileCount` 仅代表单个代理，同一账号可同时有两种绑定。
NewCPR 的托管代理来源保持独立：普通代理池在后台目录刷新后排除禁用节点，不改变正在执行的租约，
也不改变 Mihomo 来源或 IPv6 配置。

代理列表只返回关联账号数量。关联账号按需查询，每项包含 `id`、`name`、`email`、`provider`、`enabled`、
`authenticationKind`、`planType`、`planTypeDisplay` 和 `groups: [{ id, name, color, enabled }]`，
不返回账号凭据。默认每页 20 条，按名称、ID 稳定排序；搜索不区分大小写，匹配名称或邮箱的字面子串。
不存在的代理返回 404，未绑定账号或没有匹配结果时返回空页。数量与当前页来自同一个数据库只读快照。

移除关联账号只清除指定账号的代理绑定与连接地址，使其使用部署默认出口，保留凭据、调度参数与分组。
若账号已不再绑定请求中的代理，则返回 409；成功后在同一事务中更新配置版本与审计，并发布运行时快照。

更新省略 `proxyUrl` 保留认证；连接配置改变时清除测试结果并更新所有绑定账号。
Omit `proxyUrl` to preserve credentials. Connection changes invalidate the previous test and update all bound accounts.
Tests persist only when the requested revision still matches. Connectivity failures use HTTP 200 with
`lastTest.success=false`; stale revisions and duplicate URLs return 409.
The test concurrency limit returns 429.

默认经所选出口并行探测 `https://ipv4.icanhazip.com/` 和 `https://ipv6.icanhazip.com/`，
各响应限 1024 字节，只解析去除首尾 ASCII 空白后的一条 IP 地址。探测整体上限 15 秒，
每进程最多同时测试 4 条。`exitIpv4`、`exitIpv6` 分别返回实际可用地址；单栈成功也算连通，
双栈成功时 `exitIp` 和耗时采用 IPv4 结果。位置查询仍是可选的独立步骤。
探测器复用 OpenAI 的证书信任配置：优先读取非空的 `CODEX_CA_CERTIFICATE`，
其次读取 `SSL_CERT_FILE`，并保留系统根证书；证书配置错误不会回退为不验证证书。
出口测试通过不表示 Provider 账号权限或额度可用；账号可用性使用账号连接测试。
导入请求可以携带顶层 `outboundProxyId`，在令牌交换前解析为默认出口；文件中显式的代理配置优先。
`settings.defaultExitForNewOnly: true` 表示表单中的部署默认出口尚未被手动修改；它与模板和其他显式出口字段互斥，只为新账号设置部署默认 IPv6 策略，不清除重复导入账号原有代理或策略。同一 OpenAI 登录身份已有工作区时，新工作区仍继承其现有出口。
文件及 AT/RT 导入从凭据交换到落库期间保护所选代理；此时修改、删除或写入测试结果返回 409，
避免已轮换的凭据因代理状态变化而丢失。完成导入或请求取消后自动释放保护。
OAuth 等待回调期间不持有保护；提交仍拒绝已删除、连接配置改变或测试失败的代理。

Exit tests use the dedicated IPv4 and IPv6 icanhazip endpoints in parallel. One valid address
is enough for connectivity. Provider access still requires the account connection test.
Imports accept a top-level `outboundProxyId` as the default exit before token exchange; explicit per-account
settings in the document take precedence. Credential imports reserve their selected proxy until commit;
concurrent proxy mutations return 409. OAuth commits still reject a deleted, changed or failed proxy.

### 每日排班

排班接口需要管理员鉴权。查询 `scope` 为 `roster`、`account` 或 `group`，页码从 1 开始，
`pageSize` 为 1–100。响应含 `revision`、`policy`、`items`、`total`；首次查询可返回 `groups`，
`includeSummary=true` 返回覆盖人数与时间段统计 `summary`，以及按部署时区计算的 `clock`。
查询中的 `targets`、`clear` 只预览草稿，不写入数据库。

保存的每个 target 为 `{kind:"account"|"group", id, action}`；
`action` 使用 `{"set":[{"id":"UUID","start":1200,"end":480}]}` 或字符串 `"remove"`。
分钟范围为 0–1439，结束小于开始表示跨夜，相同表示全天；同一对象班次不能重叠。
`set:[]` 表示该对象已加入排班但没有班次，`remove` 移出排班，`clear:true` 先清空所有班表。
个人与所属分组班次取并集；没有任何班表的账号沿用原调度。

策略为 `{enabled,offShiftSession,earlyFinish,limitPercent}`，默认
`{enabled:true,offShiftSession:"keep",earlyFinish:false,limitPercent:80}`。
`keep` 允许已有会话保留原账号，`rebind` 按正常选号规则重新分配；仍受账号资格与容量约束。
`earlyFinish` 开启后，任一账号级周额度窗口的**当日增量**达到 `limitPercent`（1–100）即停止接收新会话。
同日多班次共用限额，按部署时区零点清零，不结转余额。昨日最后读数为今日增量起点，例如从 10% 到 35%
计 25%。新接入时仅当周窗在今天开启才从零计算，否则首条读数只作基线。周窗重置或读数下降不抵扣当日
已用量。日窗、短窗和模型专用额度不参与；无周读数时只按班次判断。账号实际额度和暂停策略独立生效。
OpenAI 的主、副周窗分别累计，取当日增量的最大值。只更新一个窗口、模型专属额度、短窗或元数据时，
缺报周窗保留自己的排班进度，不补入本次额度展示或排序。xAI 账单缺少周比例时也保留已确认的进度；
明确改为其他周期后，直到重新取得有效周读数才参与提前下班。局部刷新不延长无重置时间读数的有效期。
OpenAI 被动反馈的通用周窗重置时间比同一窗口已确认的时间早超过 60 秒时，忽略这条反馈中的
通用额度、套餐、点数与访问结论，独立具名额度仍可更新。相差不超过 60 秒按同一周期计量。
旧排班进度缺少重置字段时保留账号额度和访问状态，按下一次有效周读数重新建立进度。
账号列表的可选 `scheduleDuty` 为 `onDuty`、`offDuty`、`quotaReached`。
固定账号的质量复测和连接诊断不受排班限制；普通账号请求并发与 WS 建连名额合同不变。

保存和带版本查询均校验 `revision`；版本或对象冲突返回 409，前端保留草稿供重新核对。
成功保存同时发布调度快照，不需要重启。

### 账号连接测试 SSE

`POST /api/admin/accounts/connection-test` 通过 JSON 请求体固定探测指定账号（GET 查询参数入口仅供旧客户端兼容），不参与普通账号轮换。成功流沿用
`test_start`、`request`、`content`、`test_complete` 事件；失败事件为：

```json
{
  "type": "error",
  "source": "upstream",
  "gatewayErrorCode": "rate_limited",
  "sendState": "sent",
  "proxyHint": null,
  "error": "upstream unavailable",
  "providerErrorCode": "usage_exhausted",
  "providerErrorType": "invalid_request_error",
  "upstreamStatus": 429,
  "upstreamContentType": "application/json",
  "upstreamBody": "{\"error\":{...}}"
}
```

- `source` 为 `gateway`、`provider` 或 `upstream`：分别表示尚未进入 Provider、Provider 本地且未发送、
  已发送/可能已发送或已经捕获到上游事实。
- `gatewayErrorCode` 是 `GatewayErrorKind` 的稳定机器值，管理端据此生成中文摘要。
- `proxyHint` 仅在 Provider 发送前失败且有代理诊断时返回：`invalid_configuration` 表示代理配置无效，
  `unreachable` 表示无法连接代理端点，`tunnel_failed` 表示代理隧道协商失败。
  `check_proxy` 表示本次使用代理且建连失败，不能据此判定故障在代理；无提示时为 `null`。
- `sendState` 为 `not_sent`、`sent`、`ambiguous`，非 Provider 错误为 `null`。
- `error`、`providerErrorCode`、`providerErrorType`、`upstreamStatus`、`upstreamContentType` 和
  `upstreamBody` 是实际捕获的原始诊断字段；缺失时为 `null`，不会由本地猜测或翻译。

同步导入的 `data` 必须是 JSON object，Admin API 请求上限为 64 MiB；Provider 可以收紧限制，
当前 xAI 导入上限为 16 MiB。内部 schema 由目标 Provider 独占解释：

- OpenAI 接受单账号 OAuth 文档、`accounts` 数组（最多 200 项）、CPR 账号 bundle 和含代理引用的 sub2api 导出；
- OpenAI OAuth token 字段接受 `accessToken`、`refreshToken`、`idToken`，以及官方
  `auth.json` 中的 `access_token`、`refresh_token`、`id_token`，可以嵌套在 `tokens` 等账号 object 内；
  每项至少包含 AT 或 RT。仅含 `OPENAI_API_KEY` 的客户端代理配置不是 OAuth 账号导入材料；
  RT-only 会在导入时换取 AT，AT-only 不具备自动续期能力；
- OpenAI 与 xAI 的账号条目接受 `outboundProxyUrl`；OpenAI 还会解析 sub2api 的 `proxy_key` 和顶层 `proxies`。
  代理在 token 刷新前绑定。缺失、重复、停用、带到期时间或配置回退策略的 sub2api 代理会拒绝导入；
- xAI 从单账号 object 或 `accounts` 数组中提取 OAuth token；并发、优先级等字段不参与认证；
- xAI 批量导入逐条独立校验：失败条目跳过并记录日志，不中断其余条目，仅当没有任何条目成功时整个导入才报错；
- xAI API Key 不是受支持的账号 credential；
- 导入不会只凭文件外形写入账号；目标 Provider 使用认证材料完成必要的 token exchange 或已认证账号资料补全。

管理端的 OpenAI `AT` / `RT` 标签每行一个 token，最多 200 行；每行转换为独立的
`accounts` JSON 任务条目，交给后台队列执行。Admin API 本身不接收纯文本 token 列表。
同步导入接口仍保留，例如：

```json
{
  "provider": "openai",
  "data": {
    "accounts": [
      { "accessToken": "eyJ..." },
      { "accessToken": "eyJ...", "refreshToken": "rt_...", "idToken": "eyJ..." }
    ]
  }
}
```

OAuth 模型请求收到 401 时，具有刷新令牌和已知未到期访问令牌的账号会先将访问令牌
标为到期，交给后台按照既有周期和退避续期。
新令牌首次成功请求前再次被拒，才停止此自动恢复并显示凭据过期；模型接口的
`token_revoked` 不单独证明刷新令牌已失效。刷新接口确认的终态失败仍需重新授权。
此规则不会批量重置历史失效账号，也不会绕过账号停用、额度或并发限制。

RT-only 使用同一形状，只提交 `refreshToken`。不得把真实 token 写入日志、issue、fixture 或文档。

账号导入与首次 OAuth complete 可附带 `settings: { enabled, concurrencyLimit, rpmLimit?, weight, groupIds }`。
`rpmLimit` 可省略，已有账号保留原值，新账号继承全局设置；其余四项必填。
普通导入 `concurrencyLimit: null` 继承运行参数，否则为 1–4294967295 的整数；
`weight` 为 1–100，`groupIds` 为完整分组集合。设置应用于本次导入的全部账号，包括匹配到的已有账号，
与凭据在同一事务内提交；分组不存在时整次回滚。省略 `settings` 时新账号使用默认设置并保持未分组，
已有账号保留原有分组、权重、并发与 RPM 设置。模板预填的 `preserveBlankScheduling: true` 使并发、RPM 和权重的空值保留已有配置；新账号默认继承并发和 RPM，权重为 1。
重新授权不接受 `settings`，普通 credential refresh/rotation 也保留账号设置。

管理端先配置账号设置，再选择 OAuth、AT/RT 或账号文件完成导入。返回设置保留输入；更改出站配置会使
旧 OAuth 链接失效。文件中显式的出站配置优先于表单代理，未指定时使用表单代理。
账号列表的每个 item 返回轻量 `groups: [{ id, name, enabled }]`。

### 敏感账号文件

`GET /api/admin/accounts/export` 由管理员显式确认。文件信封为 `version: 1`，含 `exportedAt`、
按部署时区生成的 `fileName`（`cpr-accounts-YYYY-MM-DD.json`）和 `documents`。内置平台文档为
`{ provider, accounts }`。每项以 `authenticationKind` 区分认证方式，包含 `label`、身份资料、
`credentials`、可选的 `connection`、`modelAccess` 和 `outboundProxyUrl`。凭据的 `schemaVersion`
为 2；授权范围为 `scopes` 数组。不要把凭据版本、文件版本和授权流程的内部版本混用。

本地扩展 `localAccounts` 通过 `provider` 和 `index` 关联状态、内部 ID 及时间，不参与凭据解析；
`relogin` 保留独立的敏感重登资料。导入不将这些字段作为上游身份或授权证明。管理端兼容旧版
`{ provider, document }` 包装和已有单平台导入格式。该文件和数据库备份均按密钥保管，不可写入日志。

### 通用额度桶设置

账号额度窗口的 `resetAt` 返回 RFC3339 时间，未知时为 `null`；`resetAtDisplay` 是按部署时区生成的显示文本。
客户端用 `resetAt` 计算倒计时，倒计时结束后显示待确认，实际恢复仍以新额度观测为准。

OpenAI OAuth 账号的 `capabilities.quotaSettingsSupported` 为真。通过
`/api/admin/accounts/batch-update` 的 `quotaSettings` 配置通用桶，例如
`{"accountIds":["acct_example"],"quotaSettings":{"codex:18000s":{"limitPercent":95,"warmup":null}}}`。
键来自 `quota.windows` 中 `accountWide: true` 的窗口 `key`；`limitPercent` 是 1–100 的整数，
省略或 `null` 表示不设上限。`warmup` 省略或 `null` 关闭预热；开启时为
`{"model":"example-model"}`，模型 ID 非空且不超过 128 字节。
省略 `quotaSettings` 保留原配置，空对象关闭全部桶设置，提交映射替换全部桶设置。
迁移 0096 保留旧窗口上限，预热默认关闭。任一通用窗口触顶时暂停接收新请求，
在途请求继续，状态为 `quota_paused`，`quota.pausedWindows` 给出触发窗口。
缺少观测或仅到达 resetAt 不视作恢复；触发窗口观测全部低于阈值或解除配置才恢复。
该状态独立于上游额度耗尽、cooldown 和手动启停，专属模型窗口不参与判断。
同一响应内分次上报的窗口逐条判断上限，不会因下一条只带周窗口而忘记五小时暂停。
具名窗口先写入时，迟到但比已有通用窗口和访问结论都新的有效观测可补写通用窗口，
不覆盖较新的套餐、点数、活动桶或具名窗口。并发保存非空上限设置时同时核对快照和访问时间；
读取之后额度已经改变则返回冲突，不能用旧用量解除暂停。
只有本地上限暂停不等于整池耗尽；可选范围内账号均已确认上游耗尽时，即使同时暂停，
HTTP 初始响应或 WebSocket 错误帧仍报告 429，按已知的完整恢复时间给出重试提示。
SSE 已发保活时保留 HTTP 200，在 `response.failed` 事件中返回额度错误及可用的重试提示。
严格子线程不向暂停账号发送请求，也不自行换号。即使关闭普通并发等待，仍按原队列上限和时限
等待根账号额度恢复或主线程迁移。等待期间触发暂停不会重置时限；超时时仍确认暂停则返回
`429 concurrency_queue_timeout` 并说明额度原因，队满仍返回 `429 concurrency_queue_full`。
优先模式可临时选择其他健康候选。质量重测的既有诊断豁免不扩展到普通透支请求。

手动或自动用卡确认成功后，已开启预热的通用周桶从确认时间起满 5 分钟复查。
同次用卡重试保持原进度；使用证据保留精确时间，并兼容旧秒级记录，同秒用卡前的使用不算新轮次使用。
桶预热独立于全局 Cron。已观测窗口重置满 5 分钟后复查，只有本轮未使用的通用桶才预热；
正常请求即使用量取整为 0% 也保留使用证据，主动刷新不会清除，具名桶不算作通用桶使用。
`premium` 仅为活动标识且只返回通用额度窗口时，使用证据记在通用桶；有独立额度明细时仍按各自归属处理。
同批到期窗口合并一次请求，持久 CAS 防止跨进程、重启重复领取；已领取请求超时或取消不自动重放。
已登记周期曾有用量或触顶，而到期前的新观测归零且未触顶时，以观测时刻登记提前重置，满 5 分钟后复查，仍空闲才预热。
始终为 0% 的窗口仍按原边界处理。边界、确认及使用时间均保留亚秒精度，兼容旧整秒记录。
无重置时间则等待观测；停用、凭据不可用、额度耗尽、调度暂停或模型不允许时不执行预热。
重置后的复查失败最多每 5 分钟重查。预热沿账号原有出口执行，不绕过账号的代理或固定 IPv6。

为发现提前重置，正常账号连续 30 分钟无新通用额度数据时，后台可额外查询一次额度。
仅限开启重置预热、周期大于 5 小时、本周期已观察到非零用量或触顶且尚未到期的通用窗口。
仅更新套餐或具名额度不推迟复查。同一账号的多个窗口共用一次查询，失败或重启仍保留 30 分钟间隔，积压时分批查询。
冷却或冻结期间跳过额外查询；已耗尽、额度暂停或有已使用窗口到期的账号仍由常规额度任务复核。

### 账号模型限制

账号列表返回 `modelAccess: { mode, models }`。单账号编辑、批量编辑及导入的 `settings`
接受同名可选字段：`all` 配合空数组表示不限制；`allowlist` 只允许名单内模型；
`denylist` 禁止名单内模型。后两种模式要求 1–256 个精确模型 ID，每个最多 256 字节，
不接受空 ID、前后空白、控制字符、保留前缀或通配符。匹配全局模型映射后的上游 ID。

省略或 `null` 保留已有政策，新账号默认 `all`。批量只改模型限制时不需提交其他字段。
重新授权、Token 刷新和模板应用不重置政策。导出文件携带政策，文件未携带时保留已有值；
导入表单显式设置的政策优先于文件。更改政策只更新配置版本，不更换凭据、设备或 State。

普通请求在评分和获取账号租约前筛选；粘性、重试及容量等待不能绕过限制。
OpenAI OAuth 账号白名单精确包含映射后的上游 ID 时，允许请求目录外模型，由上游判定是否支持。
没有白名单豁免时，检查该账号当前凭据和套餐对应的最近成功目录；
目录缺少模型时不选该账号，一小时复查间隔、ETag 通知和刷新失败不会撤销排除。
没有同身份目录时交给上游验证，不借同套餐其他账号的权限。
账号禁用、Key 分组、认证、冷却、额度与并发限制继续生效。
已开始请求使用其冻结配置；旧 State 开关不构成原生 Responses 的额外资格条件。

目录全选与取消全选只影响当前搜索结果。自定义模型取消勾选后保留到本次编辑结束，可再次选择；
保存以最终勾选项为准，关闭编辑丢弃草稿。刷新目录不改写名单，长模型名可悬浮查看完整内容。

### 受管 State

运行设置的 `turnStateInjectionEnabled`、账号的 `turnStateInjectionEnabled` 和
`turnStateModels` 模型范围共同决定是否启用。关闭停止注入及采集，不删除已有缓存或延长计时。
账号级 State 字段为 `turnStateInjectionEnabled`，与调度字段 `enabled` 相互独立。

运行设置的 `turnStateProbeProxyId` 选择探测出口：`null` 使用 IPv6 池，字符串引用
代理管理中已测试成功的代理 ID，不复制代理 URL 或凭据。更新请求省略此字段保留原选择，
显式 `null` 切回 IPv6。正在被选用的代理不可删除，须先切换探测出口。
代理探测复用独立 HTTP 客户端，每次新建连接，不复用业务连接池；代理失败不会回退直连。
修改代理 URL 后使用新配置重新采集，已有有效 State 不因出口变化被清空。
新建连接不保证动态代理每次提供不同公网 IP，出口分配由代理服务决定。
此设置只影响 State 采集，不改变正常用户请求的代理、身份、Cookie 或 WS 路由。

账号列表和详情的 `turnState` 只返回安全元数据：

- `enabled`：全局及账号 State 开关是否同时启用。
- `requiredModels`：设置中的受管模型；`readyModels`：当前账号可用、距离 State 到期超过一分钟的模型。
- `models[]`：`model`、`refreshStatus`、`probeAttempts`、`successfulProbeAttempt`、`lastProbeReason`、`active`、`standby`。
- `probeAttempts` 为本次采集任务累计尝试数，等待响应期间也定期更新；`successfulProbeAttempt` 为采集成功的那一次尝试序号，未成功或旧记录未知时为 `null`，不等同于并发批次总尝试数。
- 槽位为 `null` 或 `{ chars, capturedAt, expiresAt }`，不包含原始 State。旧记录采集时间未知时为 `null`。
- `standby` 沿用存储字段名，仅表示刷新期间的待切换值，不代表常驻备用。
- `refreshStatus` 为 `missing/queued/refreshing/cooldown/ready/failed`；诊断原因是安全代码，
  不是上游原文。`probeAttempts` 是本次采集任务累计发起的尝试数，不是成功数或终身总数。

关闭开关或账号异常时仍可显示绑定匹配且未过期的缓存，但 `readyModels` 为空。
字符数和回包是否相同仅是诊断事实，不保证上游接受、模型质量或实际寿命。

### 后台导入任务

| 方法 | 路径 | 作用 |
| --- | --- | --- |
| `POST` | `/api/admin/accounts/import-tasks` | 接受 `{ submissionId, items }`，返回 202 和任务摘要 |
| `GET` | `/api/admin/accounts/import-tasks` | 当前管理员的任务摘要列表 `{ items }` |
| `GET` | `/api/admin/accounts/import-tasks/detail?taskId=...` | 任务摘要及逐条结果 |
| `POST` | `/api/admin/accounts/import-tasks/stop` | `{ taskId }`，跳过未开始项，在途项继续完成 |

每项复用同步导入的 `{ provider, data, settings?, outboundProxyId?, template? }`，不改变账号识别、
设备复用、导入事务、设置或套餐同步。JSON 文档保持整体，不在前端擅自拆开内部账号；
因此“条目成功数”与“已入库账号数”可以不同。OAuth 和重新授权仍走原接口。

`template` 为已有账号模板的 `{ id, revision }`。服务端校验并冻结所选版本，模板更新
冲突时不猜测新版配置。选中模板后同时应用于新账号与本次更新的已有账号，不选则维持
原导入规则；保留独立账号名称、采购成本和既有身份。模板代理可保留、直连或指定，
复用原账号模板库，不额外增加“覆盖已有账号”的开关。

任务请求最多 4 MiB、1–200 项；进程内共用 3 个执行槽位、最多 8 个活跃任务和
100 个保留任务。任务间轮转，已完成结果保留 1 小时。相同管理员及 `submissionId`
在保留期内重复提交相同内容返回原任务，内容不同返回冲突；提交 ID 不包含令牌。
请求与结果按管理员主体隔离，而不是按某一次网页请求 ID 隔离。

结果状态为待执行、执行中、成功、失败、待核对和已跳过，对应
`pending/running/succeeded/failed/unknown/skipped`；结果不包含导入凭据。
逐条结果保留 `accountIds`，并附带以实际入库 ID 为键的 `accountEmails`（邮箱或 `null`）。
邮箱是导入成功时的展示快照，随任务一起过期；读取任务不额外查询账号或上游。
面板优先显示邮箱，无邮箱或旧服务未返回该字段时显示 ID，不依赖账号列表当前分页。
无法确定上游交换或数据库提交结果时标为 `unknown`，不自动重试。
停止任务不撤销已提交账号，也不强行中断可能正在轮换 RT 的条目。
任务由服务端持有，关闭网页不取消；服务重启不保留进程内任务及幂等记录，
重新导入前应核对已入库账号和凭据状态。

### 凭据更新

OpenAI 的 CPR 导出保持 OAuth 账号的既有 token 与过期时间字段。
`cookies` 仅含登录会话及设备标识的快照，不含 Redis 中的临时 Cloudflare Cookie；导入时不使用文件内的 Cookie。

OpenAI rotation 请求字段为：

```json
{
  "provider": "openai",
  "accountId": "acct_...",
  "idToken": "...",
  "accessToken": "...",
  "refreshToken": "..."
}
```

OAuth start 使用：

```json
{
  "provider": "openai",
  "name": "account name",
  "accountId": null
}
```

重新授权已有账号时，start 请求仍携带 `provider` 和展示用 `name`，只额外提供目标 `accountId`；
客户端不得提交 `credentialRevision`、旧 token 身份或其他并发控制字段。complete 请求也不重复提交
`accountId`，后端通过 `flowId` 中保存的目标绑定完成授权。

### OpenAI OAuth 传输与模型授权

要求上游 WebSocket 的预热、新链和原连接续接不能降级到 HTTP。显式配置
`connection.transport: "http"` 的 OAuth 不能接此类请求。若存在可用的纯 HTTP 账号而缺少
可用的 WebSocket 账号，返回 `websocket_account_unavailable`，提示可改用 HTTP/SSE；
已失效或已耗尽的纯 HTTP 账号不能单独触发这一提示。

OpenAI OAuth 在账号列表、详情及单账号更新中使用 `connection: {transport,credentialRevision}`。
`transport` 只接受 `prefer_websocket` 和 `http`。不修改时省略；更新使用打开表单时的凭据版本，
版本冲突则整次保存回滚。批量编辑不接受该设置。账号文件的 `connection` 只含传输方式。

`access_programs.cyber` 显式选择 `daybreak_blue` 或 `daybreak_red` 时，必须有当前账号及实际目标模型的
原生目录授权。别名按映射后的模型判断，客户端密钥的分组与模型限制仍然有效。无匹配项时不降为标准档。
管理端模型目录的 `daybreak` 数组只显示该账号允许且可原生使用的 `blue`、`red` 档位，
账号汇总取这些档位的并集。无资格的模型仍保留目录条目，档位为空；原始目录下载不变。

### OpenAI 身份、额度与状态

- 图片生成和编辑的成功、失败响应都按额度头区分通用和图片窗口。只有 `x-codex-active-limit`
  为 `image_gen` 或 `imagegen_premium` 且没有对应专属额度头时，才把通用窗口归给该图片计量项。
  `premium` 等非图片标识不改变通用周额度归属。
  通用主窗口与具名主窗口相同时，若通用次窗口有独立额度数据，仍更新通用额度；完全重复的窗口继续去重。
- OAuth 文件导入接受 camelCase 与 snake_case 的三个 token 字段，内部统一保存为
  `accessToken`、`refreshToken`、`idToken`，不接受含义模糊的 `token`。
  仅有 refresh token 时先换取 access token。
- OpenAI 账号的认证类型只接受 `oauth`，适用于标准文件的 `authenticationKind` 和旧格式
  显式提供的 `authentication_kind`。未声明认证方式的旧 OAuth 文件和下述 PAT 导入仍受支持。
- 第三方混合文件按 `platform` 或 `provider` 识别平台，跳过其他平台的记录。明确标为
  OpenAI 或 Codex 的记录若使用 `type=api_key`、`apikey` 或 `siwc`，即使带有 OAuth 字段，
  也会在刷新前拒绝该导入文档。未标平台的旧格式仍按原有 `type` 规则筛选。
- 普通 OAuth 的身份补全复用官方 `token_data.rs::parse_chatgpt_jwt_claims`：优先解析 `idToken`，缺失字段再由
  `accessToken` 补齐；`email` 优先 JWT 顶层值、其次 `https://api.openai.com/profile.email`，用户 ID
  优先 `chatgpt_user_id`、其次 `user_id`。该路径不调用 `whoami`，也不信任导入文档顶层的
  `userId/accountId`。新 ID/AT 的用户或 workspace 字段明确冲突时拒绝导入，不能用优先级
  掩盖冲突；没有足够主体字段的新账号仍可按既有 unresolved 语义导入。本地解析不等于 JWT 验签。
- `at-` 开头的 Codex Personal Access Token（PAT）可直接粘贴到现有 **AT 导入** 入口，或使用
  `{"accessToken":"at-..."}` JSON；也接受官方 `auth.json` 的 `personal_access_token` 字段
  （兼容 `personalAccessToken`）。导入时向 OpenAI auth 的
  `/api/accounts/v1/user-auth-credential/whoami` 验证令牌，使用全局客户端身份和默认 `Accept: */*`。
  响应中的用户 ID、账号 ID、套餐和 `chatgpt_account_is_fedramp` 必填，`email` 可缺失。
  FedRAMP 标记随已验证的凭据保存，不写入账号导出文件，令牌替换时不沿用。旧版导入的 FedRAMP PAT 需要重新导入。
  不从导入文件的身份字段或附带的 ID token 回退补齐。验证失败不导入，接口区分提示
  PAT 格式无效、被上游拒绝、验证服务不可用和身份响应无效，不回显令牌或原始上游响应。
  PAT 不保存附带的 refresh token、ID token 或推测的过期时间，不参加 OAuth RT 刷新；
  失效后需取得新 PAT 再导入。普通 JWT 导入行为不变。
- 首次 OAuth 和人工重新授权保留回调 `state`、PKCE 与官方 token exchange。回调地址只承载
  `code`/`state`，不以 host/path 形式作为拒绝条件。本次 ID token 优先，缺失字段由本次 AT 补齐。
  授权码交换使用表单，不附加 Core 的 UA、`originator` 或模型版本头。手动刷新和 RT 导入的
  `refresh_reason` 为 `forced`，自动临期续期为 `proactive_expiry`。仅在本地到期时间已到且
  早于令牌原始 `exp` 时，自动续期使用 `unauthorized_recovery`。
- 人工重新授权可以更换选定槽位的上游 user/workspace；必须能从本次凭据取得 user，workspace
  可缺失。采用本次 email/plan，不补用旧 ID/RT。身份变化清除旧 Cookie/principal、额度快照与
  耗尽证据，并隔离旧头像、Guardian、WS continuation 和 State；保留本地名称、设置及安装 ID。
  真实重复账号或提交 revision 冲突仍回滚；仅有已删除账号的设备归档不阻止合法重授权。
- 本地文件替换/自动重登保留各自的 email/workspace 连续性检查，不将这些额外入口规则套到人工
  OAuth。普通手工“刷新”和后台 RT exchange 保留已有身份与资料；省略的 token 字段由刷新链路
  分别保留，不因 opaque AT 增加身份查询。
- 账号文件导入和 OAuth complete（包括重新授权）在提交后异步尝试初始额度观测。观测失败只记录
  告警，不回滚账号；普通 RT 续期不等于手工额度刷新。同身份人工重授权保留快照、额度访问证据、窗口提示、暂停与预热进度，
  换身份另清旧耗尽/重置事实，新观察再决定新身份可用性。
- OAuth pending flow 先取得带过期时间的独占 claim，只有账号事务提交成功后才消费。失败会释放 claim，
  但上游 authorization code 本身通常只能交换一次；已完成过 token exchange 时应重新创建 OAuth flow。
- `GET /accounts/quota` 只读取最后一次落库快照；`POST /accounts/quota/refresh` 才访问上游。access token
  已过期时，额度刷新要求先走 credential 刷新或重新授权，不会拿过期 token 探测额度。
- OpenAI 已耗尽账号在最早未恢复窗口的 `resetAt + 10 秒` 到期后进入复核；重置后的前 5 分钟
  最多每 30 秒复核一次，之后每 5 分钟重试。没有已到期边界时沿用 30 分钟兜底周期。
  后台每 30 秒检查触发条件。各窗口独立确认恢复，时间到期本身不会直接解除账号耗尽。
- OpenAI 未耗尽账号的非零用量窗口超过 `resetAt + 2 分钟` 后也会主动刷新，并沿用 30 分钟重试节流；
  零用量窗口不触发这类额外刷新。以成功上游观测更新额度，不因时间到期直接清零本地用量。
- OpenAI 长周期通用窗口开启重置预热后，满足上述空闲复查条件时也可在原定重置前查询额度。
- 账号级窗口在明确放行时，也可通过连续两次新鲜、已知用量且未触顶的观测恢复，允许 `resetAt` 持续前移。
  缺失窗口、未知用量或再次触顶会中断该窗口证据；旧观测、重复观测、
  耗尽前观测不推进恢复。新一轮耗尽不复用旧进度，额度恢复不改变凭据错误或启停状态。
- 手动或后台主动刷新确认从一个已知套餐换到另一个已知套餐后，若上游明确放行，
  且至少返回一个通用窗口、所有返回的通用窗口用量均已知且未触顶，可提前恢复访问。
  套餐别名、同族泛称与细分名互换不算换套餐。仅收到新套餐名时继续等待；
  新套餐再次耗尽则改按新窗口复核。已确认的原耗尽窗口全部到期后明确放行的规则仍适用。
- `POST /accounts/recover` 对停用账号只设置启用，保留额度、凭据错误、cooldown、
  State 设置及身份字段。对已经启用的账号，仍是管理员对本地错误/额度/cooldown 的强制恢复；
  它不验证上游是否已经恢复，下一次真实请求仍可重新写入失败事实。
- 成功额度观测会 revision-fenced 写入 quota；明确 `Allowed` 投影为 `normal`，明确耗尽投影为
  `quota_exhausted`。额度观测不会清除凭据过期、无效或封禁事实；这些事实统一投影为 `error`，并由
  `errorReason` 区分。额度接口的 401/403 也不足以判定 refresh token 永久失效，credential 终态只由
  OAuth refresh 的明确永久错误写入。`refresh_token_expired`、`refresh_token_reused`、
  `refresh_token_invalidated` 即便随 401 返回也立即失效；其他刷新 401 保留有界恢复，不凭文案封禁账号。
- Responses 的响应头、`codex.rate_limits` 和 SSE/WS 错误事件中的额度白名单字段合并进同一 quota 快照，
  保留原始采集时间；迟到的旧样本不覆盖新快照，仅有套餐或 credits 元数据时不刷新旧额度窗口的年龄。
  失败或纯观察不能恢复账号可用，也不从新增错误头学习套餐、Cookie 或 State；OAuth 推理成功只解除冷却；
  账号是否可用由新鲜额度观测决定，窗口耗尽不会因同一请求成功而被覆盖。Free、K12 等套餐共用该状态机，不增加专属额度路径。
- 明确的额度耗尽错误保留有效的 `resets_at`，支持数值和数字字符串；没有有效未来绝对时间时使用正数
  `resets_in_seconds`。普通 `Retry-After` 仍是临时冷却，不作为额度重置时间。缺失或非法 reset 不增加
  永久冻结，现有周期复核不变。活动具名桶的通用额度头归入该桶，`premium` 保留普通桶语义；
  此归属修正不新增按模型或额度桶硬阻断规则。
- 账号展开区的 Token 结构、模型排行和列表 Token 汇总优先使用账号级周额度窗口，无可统计的周窗口时
  使用月额度窗口；`usage.windowLabelDisplay` 随选中的窗口返回“周额度窗口”或“月额度窗口”。查询边界
  严格为 `[resetAt - windowSeconds, resetAt)`，不是自然周/月或最近 7/30 天；额度刷新若返回了更早的
  重置时间，会按新边界重新聚合。没有可用的账号级周/月用量时，可使用账号级滚动日用量；
  缺少可用窗口时，Codex/xAI 按最近 24 小时（`daily`）、AGY 按部署时区今天及前六天
  （`recent_week`）展示本地用量。没有观测的数值保持为空，不使用 5 小时额度或历史累计替代。
  各额度条与 Dashboard 的百分比选择不受影响。
  金额原值保持完整精度，USD 展示值
  小于 1 美元时最多保留四位小数，其余保留两位。
- `usage.quotaWindow` 返回上述同一消费源窗口的 `key`、`period`（`weekly`/`monthly`/`daily`）、
  `usedPercent`、`resetAt` 以及后端统一计算的 `estimatedUsd`、`remainingUsd`；
  无可统计窗口时为 `null`。预计周额度使用本轮原始 USD 消费
  `* 100 / usedPercent`，只接受未过期周窗口、有限正金额和正百分比，不设 5% 门槛。
  缺失数据不借用历史累计、模型专属窗口或 Plan 学习值；列表与美元预测详情共用
  Admin `current_window_estimate`，前端只格式化，不维护第二份公式。
- 账号列表每 10 秒静默刷新，预计周额度随同一响应重新计算，不经过五分钟历史预测缓存，
  列表不再自动预取历史预测。手工额度刷新只替换响应中的账号行并同步状态汇总，不触发整页 loading；
  若新状态不符合当前筛选，该行从当前页移除。以上读取不触发上游额度或凭据刷新。

### OpenAI 出站画像

`GET/POST /api/admin/settings/openai-user-agent` 读取或保存全局出站选择；
`POST /api/admin/settings/openai-user-agent/preview` 仅校验并预览，不持久化。
模式为 `default`、`custom`、`custom-auto-version` 或 `configuration`。`custom` 必须提供完整 Desktop/CLI `userAgent`；
`default` 使用 CPR 默认并自动更新。TLS/session 统一执行，不接受旧
`qx-compatible`、`independent` 模式及其选择字段。迁移 0018 先备份并转换已有设置，
非空完整 UA 自动识别 Desktop/CLI，空字符串拒绝。UA、TLS、会话策略不互相推断。
回读不再包含 `tlsProfile`、`sessionPolicy`、`qxDefaultUserAgent`。`effectiveDesktopUserAgent`
保留桌面端参考值，选择 CLI 时不代表额度、重置卡、资料或订阅实际使用的 UA。
QX 兼容并不表示 TLS 指纹逐项等价；设备档案和精确 WS 续接身份保持原有权威。
详细格式、分请求类型的边界与回退方式见 [QX 兼容画像](qx-compatible-profile.md)。

完整预设配置由现有 `provider_outbound_user_agents.configuration_json` 保存；后台模型目录
发现、手动刷新、导出及定时预热，每轮读取并冻结当前全局画像，版本参数与请求头使用
同一份身份，不借用单个 Key 的覆盖。管理端账号连接诊断从本次发布快照取得全局画像。
旧 `default`、`custom` 和自动同步版本模式继续通过已发布画像生效；读取或解析失败
会返回错误，不静默切换成另一套客户端身份。授权码交换不依赖全局画像。

`custom-auto-version` 保留用户环境并自动同步客户端版本。通过 `configuration` 选择
`{"mode":"passthrough"}` 才开启透传；未设置独立画像的下游密钥继承全局选择。
支持透传的平台在选项中返回 `passthroughConfiguration`。OpenAI 接受 `User-Agent`、
`originator`、`version`；xAI 接受 `User-Agent` 与 `x-grok-client-{identifier,version,mode}`；
Antigravity 接受 `User-Agent` 和 `x-goog-api-client`。没有传入的标识不补造；
安装身份、认证、账号和出口不从这些头推断。无下游请求的后台操作使用各自协议画像。

### Codex 账号辅助请求

额度查询、重置卡查询与消费、个人资料统计和订阅使用全局客户端身份，不使用单个 Key 的覆盖。
全局选择透传时，后台无入站客户端，使用平台默认身份。账号认证、工作区、设备和出口来自同一账号快照。
OAuth 声明或 PAT 验证结果为 FedRAMP 时附加 `x-openai-fedramp: true`。点数余额取自额度响应的 `credits`。

- Desktop 使用桌面 UA、`originator`、WebView 与窗口类型、语言和账号安装 ID（`oai-did`）。
  有桌面版本时发送版本，非 `0.0.0` 时附加 `prod` 构建标记。只有额度查询附加 `OAI-App-Brand` 和 `x-openai-codex-pricing-chooser`。
- CLI 使用 Core 账号 UA 与认证头，不附加 `originator`、模型版本或桌面专用头。完整自定义 UA 按解析出的客户端类型处理。
- 订阅保留 `account_id`，不指定 `Origin`、`Referer` 或 `Accept`。Estuary 头像随当前账号认证与路由，不带设备 ID 或 WebView 头；
  Auth0 公共头像不携带账号认证、Cookie 或路由标记。

### OpenAI 个人信息

`GET /api/admin/accounts/personal-info?accountId=...` 需要管理员会话，当前由 OpenAI/Codex OAuth
账号提供。后端并发读取资料统计与订阅，一次返回；每次请求均重新查询，不自动重试或
刷新 credential，不读取本地 usage/billing 记录，也不缓存或估算统计结果。

响应 `data` 包含：

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `profile` | object 或 null | 官方个人资料、累计统计与活动洞察；查询失败为 null |
| `profileError` | string 或 null | 资料查询失败时的安全错误提示；成功为 null |
| `subscription` | object 或 null | 当前绑定账号的订阅周期；无可用周期或查询失败为 null |

两部分的查询结果独立：资料失败时仍返回可用订阅，订阅失败时仍返回资料。账号不存在、查询参数不合法或
无管理员会话时，仍返回标准错误；请求期间账号身份或 credential revision 改变时拒绝整份结果。

#### 官方资料与累计统计

`profile` 包含：

- `displayName`、`username`、`imageUrl`：官方账号资料；
- `summary`：累计文本 Token、单日峰值 Token、最长任务时长、当前连续天数和最长连续天数；
- `dailyUsage`：按日期返回的 Token 活动；
- `activityInsights`：快速模式占比、上游原样返回的推理强度及占比、Skill 探索/使用数、聊天总数，
  以及插件与 Skill 调用排行。

官方未返回的字段保持 `null`，不使用本地数据补齐；`hasStatsError: true` 表示账号资料可用，但官方统计
部分不可用。access token 已过期或官方返回 401 时，通过 `profileError` 提示先刷新 credential 或重新授权。
原账号级 `GET /api/admin/accounts/usage-statistics` usage/billing 报表接口及其查询链路已移除。

#### 订阅信息

`GET /api/admin/accounts/subscription?accountId=...` 要求管理员会话，只查订阅，不同时读取个人资料。
可选 `expectedProxyId` 只能核对已绑定的业务代理，不能指定新出口。指定后如无绑定、代理停用或
绑定不匹配，返回 409，不发送订阅请求。省略时沿用账号现有业务出口策略。
发送前发现账号身份或凭据版本冲突也返回 409。

后端使用当前凭据、绑定的上游账号 ID 和账号出站代理访问 `/backend-api/subscriptions?account_id=...`，
不枚举其他账号，不返回上游订阅 ID 或原始响应。

独立查询只要有套餐或有效周期结束时间即返回 `data` 对象，否则返回 `null`。
有套餐但结束时间未知时 `expiresAt` 与 `expiresAtDisplay` 均为 `null`。
原 `personal-info` 中的 `subscription` 仍要求有效结束时间。两接口的订阅对象共用以下字段，
每个时间另有按部署时区格式化的同名 `Display` 字段。

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `planType` | string 或 null | 上游订阅套餐标识 |
| `planTypeDisplay` | string 或 null | 按本次订阅的套餐标识解析，沿用账号列表的显示名称，未知套餐保留原名 |
| `isActive` | boolean 或 null | 订阅是否生效 |
| `isDelinquent` | boolean 或 null | 付款是否逾期，独立于订阅生效状态 |
| `delinquentSince` | RFC 3339 字符串或 null | 逾期开始时间 |
| `graceEndsAt` | RFC 3339 字符串或 null | 宽限截止时间，不凭时间推断是否逾期 |
| `startsAt` | RFC 3339 字符串或 null | 上游本期开始时间 |
| `expiresAt` | RFC 3339 字符串或 null | 上游本期结束时间，不代表自动续费账号最终失效 |
| `willRenew` | boolean 或 null | 自动续费状态；未知不推断为 false |
| `billingPeriod` | string 或 null | 上游计费周期标识 |
| `billingCurrency` | string 或 null | 上游计费币种 |
| `observedAt` | RFC 3339 字符串 | 本次查询时间 |

订阅不写入额度快照或数据库，不参与账号状态或调度；单次上游查询最多 5 秒、响应最多 64 KiB，不重试。
返回的上游账号标识不符，或请求期间账号身份、工作区、凭据版本变化时丢弃订阅结果。
上游查询失败或缺少可用数据时保持未知，不据此标记免费、过期、欠费或禁用。

### OpenAI 登录设备

仅管理端按需调用。查询返回 `version`、`checkedAt`、`checkedAtDisplay` 和 `devices`，设备 ID 为摘要。
列表不返回原始会话标识。操作使用维护出口，复核原账号和凭据版本，状态过期需刷新。
有效的 OpenAI OAuth 账号无需提供可选的工作区 ID；缺失时不发送工作区头。
登录设备始终使用 WebView 请求头和全局身份的 UA；收到 401 不自动刷新并重试。

- `scope: "one"` 传 `deviceId`，只能操作 `canSignOut` 为真的设备。重新查询确认设备消失后才计入 `completed`。
- `scope: "all"` 需 `confirmed: true`，包括当前设备。`allRequested: true` 仅表示上游已受理，不代表所有设备已即时退出。
- 查询失败时弹窗仅显示一次失败状态，保留刷新；收到有效列表后才显示全部登出操作，空列表与查询失败分别展示。
- 同时查看 `problem` 的 `code`、`message`。即使 HTTP 200，`request_unconfirmed` 或 `sign_out_unconfirmed` 也不表示登出成功。
  账号变化、会话提前失效或登出结果未确认时，管理端清空旧列表并在弹窗内保留错误；刷新只重查列表，不重发登出请求。

### OpenAI 主动额度重置卡

`GET /api/admin/accounts/reset-credits?accountId=...` 每次都查询 OpenAI 上游。它与批量库存缓存、
自动检查和消费账本分开。查看设置不会开启自动消费。

`/api/admin/accounts/reset-credits/automatic` 使用账号级配置，默认关闭。以当前 `revision` 保存，
返回 `config`、`revision`、`checkedAt`、`message` 和可选的未来临期用卡时间 `nextConsumeAt`。

- 停用账号保留可编辑的自动用卡策略，不再显示未来用卡时间，不发起新检查或放行尚未获准的自动消费。重新启用后按原策略检查。已获消费许可的操作不撤销，未决结果仍须用原请求确认。
- `onLowWeeklyQuota=false` 保留 5 小时及 7 天已用阈值、`expiryEnabled` 和可选周剩余上限。仅临期和混合阈值模式都按已知卡片的计划时间提前唤醒，不因此跳过额度或库存复核。
- `onLowWeeklyQuota=true` 使用账号级周剩余阈值 `maxWeeklyRemainingPercent`（缺省为 0），满额不触发。确认消费后，周条件等待新观测确认恢复。
- 周模式额外开启 `alsoOnExpiry` 后，临期可独立触发，不受周阈值、周额度查询失败或恢复等待限制。`expiryLeadMinutes` 为 1 至 1440 分钟，默认 10 分钟，实际计划含稳定错峰。旧配置缺失新开关时保持关闭，隐藏的 `expiryEnabled` 不作为授权。
- 周额度任务排队后原卡进入独立临期，即使原周窗口已切换也按当前时间复核；仍要求同卡和有效观测。检查失败时保留更早的计划，已临期且未过期则按剩余时间缩短下一次检查的等待，不重发消费请求。
- 两条件同时满足也只处理一张卡。发送前复核身份、策略版本、库存和原卡；未决操作不允许换卡或换请求号。临期计划可提前周额度排序，不会使额度耗尽的账号立即可用。

查询响应：

```json
{
  "availableCount": 1,
  "credits": [{
    "id": "credit_...",
    "status": "available",
    "title": "...",
    "expiresAt": "2026-08-31T12:00:00Z",
    "resetType": "..."
  }]
}
```

消费请求的 `redeemRequestId` 必须是小写、带连字符的 canonical UUIDv4；`creditId` 可省略，由上游选择
可用卡。一次请求发出后若传输结果不明确，重试必须复用完全相同的 `redeemRequestId`、`creditId` 和
账号。服务通过 PostgreSQL 按账号协调消费，并在 credential 需要刷新时以同一命令重试一次；它不会对不明
结果自动创建新消费。

若服务无法确认不可逆消费是否完成，返回 HTTP `502` / 业务码 `50202`；客户端应先刷新卡片与额度状态，
并在确需重试时复用原 `redeemRequestId`。明确的上游 HTTP 拒绝仍使用 `50201`，不会误标为结果未知。

```json
{
  "accountId": "acct_...",
  "creditId": "credit_...",
  "redeemRequestId": "8fbf302d-11df-4bd5-82e4-08e4b3df7874"
}
```

消费响应只返回上游结果 `code` 和可选 `credit`。消费端确认成功后应重新 GET 卡片列表，并显式调用
`POST /api/admin/accounts/quota/refresh` 回读官方额度；不得直接改写本地 `resetAt`。xAI 不支持该能力。

## 6. 账号分组

分组是 Provider-neutral 的账号集合；一个组可包含任意 Provider 账号，一个账号也可属于多个组。

| 方法 | 路由 | 主要 query/body | 说明 |
| --- | --- | --- | --- |
| `GET` | `/api/admin/account-groups` | `page`、`pageSize`、`search`、`enabled` | 分页查询分组；返回账号可用性、并发槽位（Redis 不可用时 `usedSlots=null`）及成功请求 USD 用量 |
| `GET` | `/api/admin/account-groups/monitor` | `groupIds=grp_a,grp_b,grp_c`、可选 `refreshForecasts` | 只读监控，一次一至三个不同分组；需要管理员认证，拒绝未知字段及不存在的分组 |
| `POST` | `/api/admin/account-groups/create` | `{ name, description, color }` | 创建空分组；`color` 严格为 `#RRGGBBAA`，返回时统一大写 |
| `POST` | `/api/admin/account-groups/update` | `{ id, name, description, color }` | 更新名称、描述和颜色 |
| `POST` | `/api/admin/account-groups/enable` | `{ id }` | 启用 |
| `POST` | `/api/admin/account-groups/disable` | `{ id }` | 禁用；已绑定 Key 保持受限，不回退到全部账号 |
| `POST` | `/api/admin/account-groups/delete` | `{ id }` | 删除未被 Client Key 引用的组 |

创建和更新支持 `fastMode: "default" | "enabled" | "disabled" | "ultrafast"`，分别为跟随客户端、
开启 Fast、关闭和 Ultrafast。多分组优先级为关闭、Fast、Ultrafast、默认。
只合并当前 Key 已绑定、仍启用、且同时授权实际所选账号、请求所需的全部功能与上游模型的分组。无绑定分组的全账号 Key 保持默认。换号用同一请求快照按新账号重新计算，Fast/Ultrafast 仍以实际账号模型目录能力为准。

| 分组档位 | OpenAI Responses 顶层 `service_tier` |
| --- | --- |
| `default` | 跟随客户端。 |
| `disabled` | 将 `priority`、`fast`、`ultrafast` 改为 `default`，保留其他值。 |
| `enabled` | 支持 `priority` 时强制使用，否则已有字段改为 `default`，缺失字段不补。 |
| `ultrafast` | 依次强制使用模型支持的 `ultrafast`、`priority`，即使原值为 `null`、`default` 或 `flex`。两档均不支持时已有字段改为 `default`，缺失字段不补。 |

上述快速档逐级回退只适用于原生 Responses。Codex Chat 转换时会省略 `auto`、`default`
和 `null`，与未指定档位一样，不因此补上 `priority`。Chat 仍保留分组强制 Fast、
关闭 Fast 和模型支持时强制 Ultrafast 的行为。

HTTP 和每轮 WebSocket 请求都按实际所选账号及映射后的模型判断，费用估算以实际发送的档位为准。

旧 `disableFast` 字段继续兼容：创建时旧字段为 true 保留关闭意图；更新时显式
`fastMode` 优先，否则旧 true/false 映射为关闭/默认，两字段均省略则保留原设置。

创建和更新另支持下列六项功能开关和 `modelAccess: { mode, models }`（默认 all）；更新时省略的设置保持原值。
`mode` 为 all/allowlist/denylist，规则沿用账号模型限制。受限 Key 必须存在同时授权所选账号和映射后模型的有效分组，不能跨两个组拼接权限；账号自身限制继续生效。
`GET /api/admin/account-groups/models` 返回可配置模型目录，供分组编辑器使用。

### 分组功能权限

六项开关均默认 `true`。未绑定分组的普通 Key 不受这些开关限制。功能目录取启用绑定分组的并集。
实际选号时，同一启用分组必须包含所选账号、允许请求的全部功能，并允许请求指定的模型。
停用组不参与授权。重试沿用请求开始时冻结的范围；套餐、账号、额度和上游授权仍然生效。
例如，只有 A 组允许生图、只有 B 组允许声音生成时，生图请求不能转到仅属于 B 组的账号，即使 A 组已无可用账号。
以下拒绝码以请求已到达相应检查为前提；空池可能先返回 `503 no_available_provider`。

| 开关 | 没有启用的绑定分组允许该功能时的行为 |
| --- | --- |
| `allowImageGeneration` | 原生生图、编辑及明确请求生图工具返回 `403 image_generation_disabled`，不限制图片输入 |
| `allowSubagents` | 可识别的协作子代理请求返回 `403 subagents_disabled`，模型目录的 `multi_agent_version` 为 `disabled` |
| `allowSound` | 隐藏 Sound 工具，直接调用、创建文件、确认上传返回 `403 sound_disabled` |
| `allowVideoUnderstanding` | 隐藏视频工具，直接调用、创建文件、确认上传返回 `403 video_understanding_disabled` |
| `allowLive` | 创建返回 `403 live_disabled`，重连返回 `403 realtime_call_scope_mismatch`，不主动断开现有通话，创建方仍可挂断 |
| `allowTranscription` | 听写返回 `403 transcription_disabled`，不影响 Live 和 Sound |

无模型的 MCP 握手、发现、调用和文件操作不使用模型黑白名单，仍校验功能、账号范围和资源归属。
两种工具均被禁用时，成功的 `tools/list` 返回空列表。创建文件时未指定连接器按视频处理。

### 分组列表和监控

列表数据为 `{ items, page, configRevision }`，其中 item 返回 `memberCount`、按 Provider 聚合的
`providerCounts` 和 `clientKeyCount`。查询分组成员使用账号列表的 `groupId` 筛选，
不提供独立的分组成员路由；账号的 Provider 不代表整个分组的 Provider。

监控数据为 `{ viewerScope, generatedAt, rateWindowSeconds: 60, items }`。`viewerScope` 仅用于
当前 origin 的管理员置顶偏好隔离，不含会话凭据。监控不会刷新上游额度、登录身份或写入分组配置。
后台采样只更新专用额度学习、生命周期与快照表，不修改账号业务状态或计费事实。

| 监控 item 字段 | 口径 |
| --- | --- |
| `totalAccounts/eligibleAccounts/estimatedAccounts` | 成员数、可调度成员数、已知额度成员数；组内账号去重 |
| `remainingUsd/remainingStatus` | 汇总可估算账号选中窗口的剩余值；个人学习优先，否则使用同平台、同套餐、同结构窗口和时长的最近最多三个账号样本平均值 |
| `expectedExpiryUsd/expiryStatus` | 同 Provider、同套餐最近最多五个尚未恢复的确认失效账号的平均寿命所预测的浪费额度；不是 Token 有效期或额度重置 |
| `consumeUsdPerMinute` | `(generatedAt-60s, generatedAt]` 成功完成推理费用，按历史 `routing_group_refs` 授权范围归属，可跨组重叠 |
| `quotaConsumeUsdPerMinute` | 本组可调度共享账号在所有分组的分钟费用；组内账号去重 |
| `etaMinutes/etaStatus` | 剩余额度除以上述共享账号消耗；不减去预计过期额度，零消耗不返回无限时长 |
| `usedSlots/totalSlots` | 可调度账号的共享占用/动态槽位，不是分组独占并发 |
| `lowSample/earliestResetAt` | 样本不足提示、最早额度源窗口重置时间 |

状态包括 `ready/partial/learning/unknown/disabled`，ETA 另有 `idle/empty`。未知、读取失败、
缺失费用返回 `null`，已记录的零保留为 `0`。部分额度可展示已知小计，但不推算 ETA。
寿命复用现有账号 `created_at`。迁移 `0016_monitor_account_lifecycles.sql` 只保存监控生命周期：
身份使用现有 Provider/上游用户/空间标识，缺少用户标识时按本地账号 ID 隔离，不按邮箱合并。
`banned/account_banned` 立即形成样本；`invalid/credential_invalid`、`expired/credential_expired`
连续两分钟后计入，使用原状态观测时间而不是每次轮询时间。普通 access token 到期、
临时 401、网络错误、限流、额度耗尽和正常账号被删除不形成失效样本。
恢复要求当前 `ready`、token 未过期，并有开始于失效及当前凭据状态更新时间之后的成功推理；
仅清错误、重新导入不足以撤销样本。恢复后退出平均值，原创建时间保留；同 Provider/Plan
取最近最多五个尚未恢复的失效账号，较早样本可替补。确认失效历史保留跨删除，
再次失效更新同一账号记录。寿命是入池到失效的跨度，包含中间不可用时间；
超出平均寿命保持未知，不是官方失效时间承诺。

Store 统计使用同一只读重复读快照，每条 SQL 最多 2 秒。监控读取并发最多 2；
后台每 10 秒统一采样所有分组，全轮共享账号去重，当前额度加载并发最多 2、单轮最多 60 秒。
每轮读取缓存额度，并按各窗口观察时间对齐已完成推理费用，更新专用学习结果；无需加载 Token 配对历史、
健康图或累计费用。寿命同步只写监控表，随后业务统计仍使用只读重复读快照。
采样通过 Admin 的独立监控 worker 接入现有 Host 生命周期，无人打开页面也运行，不修改请求调度。
采样失败仅记录监控警告、下一轮重试，不因展示预测失败而改变网关就绪状态。
新增 `0015_group_monitor_snapshots.sql`，每组只持久保存最新一份结果、配置版本和采样时间，
整轮事务发布；失败不覆盖旧结果或其时间。配置变更后等待新版本快照，删除组级联清理其快照。
前端每 10 秒只读取可见的一至三个组，后台标签页暂停，数据超过 45 秒或请求失败标记陈旧。
账号列表独立每 10 秒刷新。普通读取只取保存的快照，不触发采样，也不重新标记 `generatedAt`；
尚无有效快照返回 `503`。仅右上角立即刷新/重试携带 `refreshForecasts=true`（严格布尔值，默认 `false`），
触发同一个全局采样后返回当前页。重叠后台/手动调用合并，普通快照读取不等待采样锁。
按钮加载时禁用、拒绝重复点击，失败保留旧数据和当前分页，不刷新账号列表或其独立预测缓存。
移除本监控原有的 300 秒预测缓存；重算依赖 CPR 已有上游快照，不请求上游额度或身份刷新，
因此不承诺上游数据本身即时更新。历史学习数据保留，但旧 3 个百分点样本不进入新规则的样本池。
仅展示有绑定账号或已置顶的组；绑定条件取 `memberCount > 0`，不要求账号正常或存在流量。
全空目录初始化时允许只读一个现有组以恢复管理员置顶偏好，此组不会自动展示或持续轮询。
分组置顶只影响本机显示顺序，不改变调度优先级；分组额度及并发不能跨组直接求和。

### 动态额度口径

账号列表与美元预测详情的 `总额度 = 当前窗口 USD 消费 * 100 / 已用百分比`；
`剩余额度 = max(总额度 - 当前窗口消费, 0)`。金额和比例必须有限且大于零，
窗口必须有效，不设 `$5`、`3` 或 `5` 个百分点门槛。

- 列表每 10 秒读取时即时计算，保留原预计周额度公式；分组后台每 10 秒独立学习，前端每 10 秒读快照。
- 分组按窗口记录起点；首次有效记录已用小于或等于 80%，且此后新增使用至少 20 个百分点，才用
  `新增已知消费 / (新增使用百分点 / 100)` 学习容量。不要求至少消费 5 美元，不允许不足 20 个百分点提前用完就学成。
- 周与 5 小时窗口分别对齐费用，每次选新增使用百分点较大的合格窗口学习；平局优先短窗口。
  学成后随每 10 秒采样得到的新有效数据继续更新，达到 80% 后也不停止；相同数据不重复改写样本，
  不额外请求上游刷新。正常重置沿用最近个人值，并为新周期重建起点；无个人值则借同类样本。
- 同平台、同明确套餐、同结构窗口和时长保留最近最多 3 个不同账号的有效学习结果；有 1/2 个也可求均值。
  同账号更新只占一个样本，继承不回流，删除账号/空池/重启保留样本。
- 卡片使用个人估值优先；本周期多个个人窗口已合格时选增量较大者，否则选最近学成的个人窗口。
  只有参考值时从有参考的窗口中选择当前使用率较大者。余额为该窗口容量乘剩余比例，重置时间也来自该窗口。
  已学成的 5 小时窗口可独立显示，不被尚未学成的周窗口遮蔽。完全无可估算账号时显示“学习中”，混合分组显示已知小计。
- `capabilities.quota`、`quotaRefresh` 和 `quotaForecast` 分别表示额度读取、主动刷新和整号预测。
  `POST /api/admin/accounts/quota/refresh` 和 `GET /api/admin/accounts/quota-forecast` 分别校验对应能力；
  不支持时返回 `400`，不以空报告冒充成功。有预测能力但样本不足时仍返回带原因的报告。
  OpenAI、xAI 的 OAuth 账号支持预测；Antigravity 模型组额度可读、可刷新，不参与整号预测。
  账号用量列按保留期内累计 Token 排序，单行仍展示所属额度窗口的用量。
- `GET /api/admin/accounts/quota-forecast` 保持原周/月格式；近期配对样本只预测剩余 Token，
  预计总量为本周期已记录 Token 加预测剩余。单条历史 reset 时间偏移不截断累计；
  缺少套餐的读数跳过，明确套餐变化或独立请求确认新周期后才重建累计。
  疑似跨周期且仍待确认时保留来源用量、暂停 Token 与美元估算，保留 `unavailableReason`。
  确认后美元值仍使用当前窗口费用的动态函数；月/周折算仍标注，剩余不折算。
  Token 周期来源与当前窗口费用可能不同，不用历史金额补齐缺失的当前费用。
  该等待状态只属于加载历史的详情接口，不改变列表动态估值或分组监控。
  独立请求判据见[额度预测架构](architecture.md#额度预测)。
  详情缓存有效期 10 秒，打开时每 30 秒重新读取，不触发上游额度刷新。
- 监控复用 `0014`，以 `monitor-v3:` 隔离旧门槛的结果，不迁移或删除旧记录。新规则从首次有效观察重新学习。
  账号列表与详情不读写这些样本，寿命生命周期保持独立。

点数消费的 Token 和等价费用仍计入账号用量与永久累计；已由 Provider 标记的该笔消费从订阅周期累计、预测及分组学习样本中排除。返回的额度读数仍可用于采样，历史无标记记录不追溯推断。

## 7. Client Key

| 方法 | 路由 | 主要 query/body | 说明 |
| --- | --- | --- | --- |
| `GET` | `/api/admin/client-keys` | `cursor`、`limit`、`search`、`sortBy`、`sortDirection` | 游标分页查询 |
| `GET` | `/api/admin/client-keys/options` | `groupId?`、`cursor?`、`limit?` | 按需返回 `{ items: [{ id, name, prefix, enabled }], nextCursor }`，不含密钥正文；按组只查显式绑定，包含已停用项。切换组须重新分页 |
| `POST` | `/api/admin/client-keys/create` | 创建字段 | 创建带账号范围的 Client Key |
| `GET` | `/api/admin/client-keys/reveal` | `id` | 显式读取完整明文 Key |
| `POST` | `/api/admin/client-keys/update` | 更新字段 | 原子更新名称、分组范围和限额 |
| `POST` | `/api/admin/client-keys/enable` | `{ id }` | 启用 |
| `POST` | `/api/admin/client-keys/disable` | `{ id }` | 禁用 |
| `POST` | `/api/admin/client-keys/delete` | `{ id }` | 删除 |
| `POST` | `/api/admin/client-keys/batch-update` | `{ ids, enabled?, groupIds?, maxConcurrency?, requestsPerMinute?, dailyLimitUsd?, weeklyLimitUsd?, providerRequestProfileOverrides?, installationSeed? }` | 仅修改提供的字段；1–1000 个不同 Key，整批事务提交 |
| `GET` | `/api/admin/client-keys/statistics` | `id`、`period=7d/30d`、`metric=costUsd/tokens/requests`、可选 `asOf` | 返回预算概览、dates、asOf、totals、modelCount 和趋势 series |
| `GET` | `/api/admin/client-keys/statistics/models` | 同上 | 模型明细含 totals、peakRequests、activeDays；与趋势复用 asOf |
| `GET` | `/api/admin/client-keys/budget-reference-accounts` | `id`、`search`、`cursor` | 搜索分页返回该 Key 可访问的参考账号 |
| `GET` | `/api/admin/client-keys/budget-alignment` | `id`、`accountId` | 预览预算 revision 和参考窗口 windows |
| `POST` | `/api/admin/client-keys/budget-alignment` | `{ id, accountId, windowKey, startsAt, endsAt, revision }` | 重验参考窗口，以独立预算版本一次性对齐本期日或周窗口 |
| `POST` | `/api/admin/client-keys/reset-budget` | `{ id, period: "daily" | "weekly" | "all" }` | 清零指定日／周窗口的已用金额 |

### 列表查询

| 参数 | 默认值 | 约束 |
| --- | --- | --- |
| `limit` | `50` | 整数 `1`–`65535` |
| `search` | 不筛选 | 去除首尾空白后最多 256 字节，不允许控制字符或被识别为密钥材料的搜索内容；空字符串等同未提供 |
| `sortBy` | `createdAt` | `name`、`enabled`、`createdAt`、`lastUsedAt` |
| `sortDirection` | `desc` | `asc`、`desc` |
| `cursor` | 第一页 | 原样传入上一页 `nextCursor`；非空且最多 512 字节 |

响应 `data` 为 `{ items, nextCursor, total }`，`total` 为符合搜索条件的总数，`nextCursor: null` 表示结束。
翻页保持搜索与排序条件；可调整 `limit`，改变搜索或排序时重新从第一页查询。游标绑定排序字段与方向，无效参数返回 `400` / `40001`。
搜索按名称和标签进行不区分大小写的字面包含匹配，不搜索密钥值或可见前缀；`%`、`_`、`\` 按普通字符处理。
名称排序不区分大小写，`lastUsedAt` 空值始终排在末尾，排序值相同时按 Key ID 同方向排序。

### 创建与更新

创建字段为 `name`、可选 `label`、`groupIds`、`maxConcurrency`、`requestsPerMinute`、可选
`dailyLimitUsd`、`weeklyLimitUsd`、`customKey`、`providerRequestProfileOverrides`、`peerSharing` 和 `validity`。
更新携带 `id`，不接受 `customKey`。`groupIds` 必须显式提交：空数组派生 `routingScope: "all"`，非空数组派生 `routingScope: "groups"`。
列表返回 `groups` 和仅供展示的 `providerKinds`；Client Key 不保存 `providerKind`。
创建成功为 `201`，`data` 为 `{ id, prefix, plaintextKey }`；reveal 为 `{ id, plaintextKey }`，调用方应安全保存明文 Key。
更新、启用、禁用和删除返回 `{ id }`；完整配置通过列表读取。明文密钥不进入普通 Debug 或审计。

金额字段为非负十进制字符串，最多 10 位整数与 10 位小数，`"0"` 表示不限额。
创建时省略金额字段默认为零；更新时省略或 `null` 保留当前值，修改限额不会清空已用金额。
`maxConcurrency` 和 `requestsPerMinute` 是非负整数，零表示不限。

列表增加 `dailyLimitUsd`、`weeklyLimitUsd`、`dailyUsedUsd`、`weeklyUsedUsd`（均为字符串）、
`dailyResetsAt`、`weeklyResetsAt`（RFC3339 或 `null`）。
管理端日／周金额显示两位小数，悬停可查看原始值；记账和限额比较保留完整精度。
日窗口按北京时间零点重置；周窗口从首次准入当天零点起持续七天，到期后在下一次使用时重新开启。
费用按请求完成时间归属窗口。并发按同一 Key 的执行中请求累计，包含 SSE 与每个 WebSocket
`response.create`；空闲连接不占名额，内部重试不重复占用。
修改 Key 策略对既有 WebSocket 连接的下一次请求同样生效，已开始的请求保持原有快照。

任一已结算金额达到限额后拒绝新请求，已准入请求可完成并使金额超过阈值。
HTTP 返回 `429`，`error.code` 为 `key_daily_budget_exceeded` 或 `key_weekly_budget_exceeded`，
并附 `Retry-After`；WebSocket 每次 `response.create` 执行相同检查并返回协议错误事件。
只累计上游上报或按用量与模型价格计算出的 USD 费用；无法取得费用的尝试按零累计，
保留错误和用量诊断，不产生待核账记录或阻断。内部重试中已经取得的费用仍会累计。
预算存储不可用时返回 `503`、`key_budget_unavailable`。

自动结算按网关请求 ID 幂等执行。账本独立于使用统计日志，记录保留至删除 Key，
不受 `usageRetentionDays` 影响。

手动重置预算与准入、结算共用 Key 行锁，并在同一个事务内写审计。不更改限额、Key 到期时间、
启停状态或历史费用记录。所选周期的 start 为重置时刻，日 end 为其后 24 小时、周 end 为其后 168 小时，
已用金额清零；从未使用或窗口已过期的 Key 同样立即开启所选窗口。后续新请求保留这些边界。
重置前完成但延迟结算的请求不回扣新窗口，未选择的周期保持不变。手动窗口结束后恢复正常日历窗口规则。
前端不自动重试重置操作；响应不明确时先刷新列表确认已用金额，再决定是否重新操作。

批改拒绝空变更、重复 ID、不存在的 Key 和非法分组；失败整批回滚。修改限额或画像不重置用量、预算窗口与未选择字段。画像使用 `providerRequestProfileOverrides`，旧 `openaiClientProfileOverride` / `xaiClientProfileOverride` 已拒绝。

统计日期按部署时区计算，`asOf` 为不晚于当前时间的毫秒时间戳，趋势与模型表应使用同一个值。未知费用为 null 并标记 `hasMissingCost`，估算费用用 `hasEstimatedCost` 标注，不将缺失当成确定零。
用量列表和详情均返回 `costCoverage`。成功且没有计费信息的 `count_tokens` 计入 `costCoverage.notBillable`，不作为额度预测或缺价样本。没有请求或只有免费计数时 Key 费用为零，混有缺价推理且没有已知金额时仍为 null。上游明确报告的费用保留。
`upstreamTransport=local_tokenizer` 仅筛选本地计数，不是客户端传输选项，也不代表发生了上游网络请求。是否计费以费用事实为准，不由传输类型推断。
预算对齐只接受缓存中当前有效的 86400 秒日窗口或 604800 秒周窗口，不用 5 小时窗口代替一天，也不发起上游刷新。确认重读账号访问范围和窗口边界；失效或变化返回冲突。
独立预算 revision 在 Key 行锁中校验，与结算共享锁；同版本同参数的最近一次重试幂等，冲突参数拒绝。按永久费用账本的 `completed_at` 重算所选窗口，保留另一周期、历史费用和限额；到期后恢复 Key 自身日/周规则。
参考账号资格重读与预算写事务并非全局配置 CAS；不承诺阻止二者之间发生的所有管理员配置变化。

### 自动重置卡的周额度模式

每账号自动重置设置增加 `onLowWeeklyQuota`，默认关闭。开启后，以账号级七天窗口剩余
百分比不高于 `maxWeeklyRemainingPercent`（0–100，未填按 0）为提前用卡条件，忽略旧的
5 小时、7 天已用阈值与 `expiryEnabled`。满额、未知用量和无有效重置边界不触发周额度用卡。
自动用卡只有在 `reset` 或 `already_redeemed` 确认后才等待周额度恢复。先持久化首次复查，再立即回读。
回读中断时，到期检查会按原请求号、账号身份和卡片核对已完成的消费记录，补全批次状态，不重发消费；真实未知结果仍须手动继续确认。
若仍未恢复，在确认后第 10、30、60、120 秒安排复查，之后每 5 分钟一次；错过的时点不补发。
即使用掉最后一张卡也继续检查。只刷新额度，不重发消费。只有确认之后的新观测回到阈值以上或满额，
且 Provider 不再等待周窗口二次确认，才允许下一次周额度触发。仅临期模式的恢复条件是周剩余为正；
其他窗口仍耗尽不延长周复查，也不会因周恢复而解除其他窗口的限制。
只有另行开启 `alsoOnExpiry`，临期卡才可独立触发，不受上述周额度条件和恢复等待限制。
重置时间变动本身不能解除等待，同身份编辑设置保留等待；身份改变后重新保存才清旧等待。
不可确认的消费结果仍保留既有去重保护。

## 7.1 Antigravity 原生接口

使用本实例下游 Client Key，原生端点为：

| 方法 | 路由 | 作用 |
| --- | --- | --- |
| GET | `/v1beta/models` | 当前 Key 有权使用且支持 GenAI 的模型目录 |
| GET | `/v1beta/models/{model}` | 模型详情 |
| POST | `/v1beta/models/{model}:generateContent` | 非流式生成 |
| POST | `/v1beta/models/{model}:streamGenerateContent?alt=sse` | SSE生成 |
| POST | `/v1beta/models/{model}:countTokens` | 项目账号使用 Cloud Code 原生计数；无项目的 AICode 账号不支持 |

Antigravity 手动 OAuth 支持粘贴授权码，也保留完整回调地址校验。缺少有效的[部署注册](../deploy/README.md#antigravity-oauth)
时，授权和主动查询不可用，已保存的额度仍可读取。旧授权使用的客户端注册信息
与当前配置不一致时，需要重新授权；不能复用旧令牌或把旧目录当成新授权的能力。项目账号的目录、
额度和计数走 Cloud Code；生成只有在账号迁移标志与许可均满足时才尝试 AICode。
无项目账号使用 AICode，不借用其他账号的项目。已开始交付的生成不会因授权范围错误自动重放。

基础模型组按实际目录和思考档位解析执行型号；模型及账号范围检查保持。Codex 菜单不再显示只有 AGY 可执行的模型。

GenAI 列表和详情经 `ExecutionService::client_model_catalog` 读取当前 Key 授权范围内的完整原生模型对象，保留未知扩展字段，仅投影 `name: models/{id}` 与 `supportedGenerationMethods`。同名模型选择一个完整的授权账号来源，不跨账号混拼；`quotaInfo` 不进入公开目录。缺少版本、上下文及输出上限时不补默认值。
列表和详情只提供上游实际型号及可映射到它的别名，不额外补充本地合成基础模型组或映射到这些组的别名。显式基础模型组生成请求仍按合法思考档位路由；依赖发现列表的客户端应选用返回的具体型号。
普通列表按模型 ID 排序；AGY 桌面端/CLI 列表按 `agentModelSorts` 排序，并追加 `imageGenerationModelIds` 中的生图型号、去重。声明之外的辅助型号不进入选择器，其详情及直接调用仍校验账号权限。客户端如何合并聊天型号、显示思考强度、生图分类和标签，取决于客户端自身支持。
分页默认 50 条，上限 1000；`pageSize=0` 使用默认值，`pageToken` 要求保持相同分页大小。列表和详情均重新鉴权并读取本地目录，不触发上游查询。目录读取失败或原生协议对象无效时，返回 HTTP `503`、Google RPC 状态 `UNAVAILABLE` 和消息 `Model catalog is unavailable.`。目录读取成功但找不到所请求的模型时，详情返回 `404 NOT_FOUND`。
注册信息匹配的旧版持久目录仍可读取；刷新成功前无法补回曾被旧解析器丢弃的扩展字段和生图声明。旧 `agentModelOrder` 不替代新上游声明，刷新前按具体型号发现，刷新后按新目录排序。
基础模型组的非流式独立搜索可以不指定思考档位：仅限 `generateContent`、唯一工具为 `googleSearch` 或 `google_search` 对象，且未提供 `thinkingConfig`。目录须声明搜索目标，同一账号及分组必须同时允许至少一个具体成员型号和搜索目标；不能拼接不同账号的权限。显式完整型号仍按该型号普通生成，混合工具、流式或显式无效档位不适用此例外。
AGY 生成、计数、目录及额度共用结构化错误分类，保留状态、ErrorInfo.reason 和重试时间，HTTP 200 内 RPC 错误同样处理。验证链接与 metadata 仅进受控诊断，不向模型客户端发送。明确要求验证写入 invalid/account_unverified，停用写入 banned/account_banned；普通权限拒绝不推断封禁。后台目录与额度跳过失效/封禁账号，普通令牌续期保留提交时访问状态；完成验证后须显式恢复或重新授权。

AGY 画像启动恢复有效制品缓存，每小时核对已使用平台的发布包版本与 CL，CLI 同时验证 SHA-512。版本和 CL 核验后一起生效，失败保留当前画像；无可用证据时使用内置版本并省略 CL。固定版本只使用与同一制品匹配的 CL。顶层 hasFingerprintSet/has_fingerprint_set 不向 OAuth 生成请求发送，工具参数中的同名字段保留。

AGY CLI 内置版本和默认提示词来源为 1.6.3。CLI 的 `loadCodeAssist` 携带 `metadata.ideType=ANTIGRAVITY`，
Desktop 仍发送空元数据。原生生成有完整合法的 CLI 轨迹标签时派生 `requestId`，仅缺少 `sessionId`
和 `session_id` 时补会话；不作用于计数、独立搜索或 Chat。透传不转发下游环境、反代鉴权、账号选择和本地会话头。
套餐描述优先使用上游值，缺失时仅对两个已知 Gemini Team 档位显示 `Team Standard` 或 `Team Premium`。

AGY 支持原生 GenAI 与 Chat；原生 Responses/Messages 转换已退役。原生 GenAI 生成和计数仍前置画像系统提示词；普通 Chat 转换只发送调用方系统指令及其改写结果，独立搜索保留专用提示词。客户端全局/项目规则、工具说明和元数据继续保留。
Claude 原生生成在相邻 model/user 轮次按工具名补齐缺失 ID：同名调用和结果各一个时可沿用一侧已有 ID；同名并行调用与结果数量相等且全部缺 ID 时，按同名出现顺序生成稳定且避碰撞的配对。数量不等、同名并行混有 ID、冲突和畸形不猜测配对；保留参数、结果、签名与未知字段的原始 JSON 字节。Gemini、Chat、独立搜索和计数不进入补齐。
生成请求根据已知原生封套识别 Claude/Gemini 签名来源，只清理已识别的异家族思考历史；同家族、未知格式和计数保持原样。导入 Gemini 的工具历史中，各轮首个工具调用缺少签名时使用 `skip_thought_signature_validator`。原生响应签名不改写；格式识别不证明签名真伪或跨账号可用，未知旧历史仍可能需要客户端新建会话。
原生 GenAI SSE 不插入网关心跳，首帧前失败保留 HTTP 错误。搜索按目标原生工具和目录权限执行，不再提供旧 Responses web_search 独立转换入口。
账号页展示 Google AI 点数及自动使用开关；默认不开启。套餐显示优先 Google 订阅描述，原始套餐 ID 继续用于策略；新用量/错误历史保存当时显示名，旧记录静态回退。

账号目录/详情的 `usage.windowKind=recent_week` 表示部署时区当天及前六天的本地统计，独立于模型分组额度周期。
额度刷新会用同次目录确认模型组完整成员；5 小时/周窗口只汇总这些型号的本地 Token，已知无用量显示 0，成员无法确认仍为未知。
模型组窗口过期后不再附加旧用量。正常跨期从已知的重置时间开始统计，提前恢复满额时只截断对应窗口；
连续满额采样不重复清零。首次观测为满额时以完整采样时间为界，起点不得早于 `resetAt - windowSeconds`。
组拒绝有效时，`quota.windows[]` 可包含 `groupDeniedUntil` 和 `groupDeniedUntilDisplay`，分别为截止时间和部署时区显示值。
同一组的多个窗口共用拒绝时间。部分组受限时列表显示“限流中”，不扣除整号可用槽位；所有组耗尽则优先显示额度耗尽。
已启用账号的指定模型连接测试正常完成生成，且未允许或观测到点数放行时，只解除测试发出前已存在的同组拒绝。
测试不重置用量，不覆盖其他组、在途新增拒绝或已耗尽窗口。
模型组用量不参与整号容量预测、自动恢复或分组监控。开启后台刷新时，健康账号在快照达到五分钟且观测后有成功生成时补查。
已使用且有明确重置时间的窗口在重置两分钟后另行复查，即使其他组仍可用、期间没有新请求也适用。
窗口复查失败保留已有数据，该窗口触发的重试推迟五分钟。首次观测、缺少匹配快照、整号耗尽到期和手动刷新仍可独立触发。
账号页自动刷新读取已保存的结果。同一身份续期令牌会沿用已有快照及其观测时间。
查询结果返回时，若账号已停用、凭据版本或实际代理已改变，网关丢弃这次结果，不覆盖当前额度、套餐和目录，也不恢复换出口时清除的快照。
`capabilities` 描述刷新、重授权、凭据导出、模型目录下载和额度/资料操作能力；批量导出在读取任何明文凭据前检查全部所选账号。

## 8. 运行设置

账号预激活的 `accountWarmupCron` 使用分号连接多条独立五段表达式，例如
`30 1 * * *;45 8 * * *`，按部署时区执行，任一规则命中即可，同一分钟只触发一次。
逗号保留为单个 Cron 字段的列表；不产生小时/分钟交叉组合。总长度最多 255 UTF-8 字节，
每条均须合法，不接受尾分号、空规则或换行。停用可保存空字符串；启用必须有规则和模型。
管理界面以标签编辑，回车或离开输入框保存当前规则；既有单条 Cron 无需迁移。
历史迁移 0088 曾关闭旧的单时间计划；本次多规则更新不清空现有 Cron。全局预热跳过
额度耗尽或已达到调度上限的账号，不停止其正常额度复核。只对明确空闲窗口
预热，真实 0% 用量允许检查，未知用量不能当作空闲。

预热每轮采用当前 OpenAI 全局客户端画像，保留实际选中账号的凭据和出口，并在 `client_metadata.x-codex-installation-id` 携带该账号的持久安装身份。


| 方法 | 路由 | 说明 |
| --- | --- | --- |
| `GET` | `/api/admin/settings` | 读取运行设置 |
| `POST` | `/api/admin/settings/update` | 按版本原子更新运行设置；可选字段省略时保留 |
| `POST` | `/api/admin/settings/prompt-rewrite/preview` | 管理鉴权下预览单条提示词改写规则，不保存配置 |
| `GET` | `/api/admin/settings/client-downloads/codex-desktop/windows` | 提取 Codex Desktop Windows 离线安装直链；`refresh=true` 强制刷新进程内短缓存 |
| `GET` | `/api/admin/settings/admin-api-key` | 只返回管理 API Key 是否存在 |
| `POST` | `/api/admin/settings/admin-api-key/delete` | 删除管理 API Key |
| `POST` | `/api/admin/settings/admin-api-key/regenerate` | 重新生成并一次性返回完整管理 API Key |

设置更新字段包括：

```text
configRevision
modelMappings
refreshMarginSeconds
refreshConcurrency
maxConcurrentPerAccount
maxRpmPerAccount
openaiGuardianReservedConcurrency
sessionAffinityTtlHours
accountAffinity
migrateSessionOnAccountLoss
requireCodexClient
sessionErrorProtection
providerRequestProfiles, providerSettings
codexPrivacyPolicy
promptRewriteRules
openaiRequestSettings
openaiWebsocketPool
overloadWaitAction
overloadRetryDelaysSeconds
requestIntervalMs
rotationStrategy
quotaResetWindowWeights
minCodexDesktopVersion
minCodexCliVersion
usageRetentionDays
opsEventRetentionDays
auditRetentionDays
requestTuning
```

`configRevision` 必须使用读取设置时返回的正整数版本号，保存成功返回新的版本号。
数据库在同一事务中锁定配置行并校验版本；过期版本返回 HTTP 409，不写设置或审计。
前端遇到 409 保留当前草稿，不自动刷新或重试覆盖；重新加载后再编辑保存。
从 v3.55.2 起，该字段投影独立的设置编辑版本；修改价目、轮换管理 Key 或修改其他路由资源不会使设置草稿误冲突。真实运行设置变更仍推进编辑版本并拒绝过期草稿。
缺少版本号的旧页面或脚本需要重新读取设置并携带该字段，不能以服务端当前值代填绕过保护。

全量保存必须包含 `maxRpmPerAccount`、`openaiRequestSettings`、`openaiWebsocketPool`、`overloadWaitAction`
和 `overloadRetryDelaysSeconds`；旧页面须刷新。后两项是顶层字段，策略为 `switch_account`（默认）、
`return_error` 或 `retry_same_account`。间隔默认 `[30,60,120]`，每项为 0 至 4294967295 的整数秒；
按顺序使用，允许重复，0 表示立即重试，间隔不足时沿用最后一项。空数组不做超限同号重试。
请求组包含 `requestCountry`、`correlationScope`、`oauthGuardianReviewModel`、`residency`（默认 null）与 `accountRoutingOverride`（默认 null）。两种头覆盖接受 null 显式清空，新请求和后台操作读取保存值。
初装和升级时 `openaiRequestSettings.correlationScope` 默认为 `client_account`，可选 `client_key`。
全量保存时该字段与顶层 `maxRpmPerAccount` 都必须显式提交；旧脚本需先读取当前设置，不能靠省略字段恢复默认值。
连接池组包含 enabled、maxAgeMs（默认 3300000）、fastPathBudgetMs（默认 800，1..15000）、idleTimeoutMs（默认 300000，非零）、streamIdleTimeoutMs（默认 300000，0 表示传输默认）。已创建连接保留创建时寿命；在线修改不重建共享池。每账号有效并发只限制同时建连，成功/失败/取消释放，普通请求并发独立不变。
普通建连排队仍计入首次等待。完整历史的并发分支等待空闲连接、账号建连名额和代理名额共用一个 `fastPathBudgetMs` 期限，其他分支归还、取消或重试均不延长。
并发分支开始建连后单独按连续无进展计时。TCP 连通、实际收到代理、TLS 或 WS 握手数据后重新计时。
共享建连沿用已有进展；停滞到期后，仅允许回退且尚未发送业务请求的调用改用 HTTP/SSE。
后台建连可继续，但不能重置已耗尽的前台等待。仍受 15 秒建连上限和剩余连接预算限制。
请求诊断中，`websocket_fast_path_budget` 回退的 `preconnectContinues` 仅在已启动或共享池化建连时为 `true`；仅等待名额或非池化建连超时为 `false`。
旧 YAML 及旧数据库 tuning 在首次启动一次导入，之后数据库权威。enabled=false 保留，不提供全局 maxConnecting 覆盖账号上限。
Guardian 开关默认 true，仅结构化同步审核且有权限的原生账号优先使用 `codex-auto-review`，不覆盖显式模型映射或已确认的续接模型。
国家策略为 `{"mode":"default"}`（默认，发送 null）、`{"mode":"follow_location"}`（代理位置优先于已启用全局位置，无位置发送 null）、`{"mode":"passthrough"}`（保留原字段）或 `{"mode":"custom","country":"JP"}`（两个大写 ASCII 字母）。策略仅用于 Codex OAuth 账号，在实际选号后应用于原生 HTTP/WS 正文的顶层 `request_country`。透传保留客户端显式 null 或字段缺失，不改写 `client_metadata` 中的同名字段。时区和搜索位置覆盖独立处理；本地没有上游 API Key 账号运行路径。
本地自动重置卡 `AutoResetConfig.onLowWeeklyQuota` 与全局 UA `/api/admin/settings/openai-user-agent` 仍使用各自接口，不复制官方完整 settings 结构。

`rotationStrategy` 可取 `smart`、`quota_reset_priority`、`round_robin`、`sticky`。
`requestTuning.smartScheduling.resetWindowWeights` 为 `{ fiveHour, weekly, monthly }`，各项
接受 0–10、一位小数。省略整个对象补三个 0；显式提供时须包含三项。全部为 0 时额度重置不参与
评分和近似最优容差；否则对有效的账号通用 5 小时/周/月窗口取加权评分，缺失或过期窗口计零。
每个周期取最近的未来重置，分数为 `H / (H + 剩余秒数)`，`H=周期秒数/7`，月按 30 天计算。
模型专属窗口不计入。智能调度参数保存在现有 `requestTuning` JSONB 中。

`smart` 与 `sticky` 共用负载评分：`1 - clamp(当前并发/并发上限, 0, 1) - n/(10+n)`，
其中 `n` 是同 Provider、账号、上游模型最近 60 秒已确认发送的请求数，仍由 `loadWeight` 加权。
先合并各评分维度，再筛选近似最优账号；10 是固定评分尺度，不代表上游 RPM 限额。
未知模型、未发送或发送不明的尝试不增加计数；当前在途压力仍由并发项反映。
近期计数从内存读取，后台每秒保存短期 Redis 快照，重启仅恢复仍在 60 秒窗口内的部分。

`quota_reset_priority` 使用独立的顶层 `quotaResetWindowWeights`。即使当前是其他策略，
更新设置也必须提交四字段 JSON 对象，例如 `{"fiveHour":0,"weekly":1,"monthly":0,"toleranceMinutes":30}`。
三个系数各为 0–10、最多一位小数；容差为 0–1440 的整数分钟。数组、缺失、null、未知字段、
非法数字或回传只读的 `quotaResetWindowWeightsDefaults` 均返回 422，配置不变。
读取的默认值为四项全零。Smart/Sticky 的 `requestTuning.smartScheduling.resetWindowWeights`
仍只接受原来三项权重，不能传分钟。迁移 0118 保留旧权重并给缺少容差的配置补零。

资格、亲和、账号权重层和可用容量优先。容差为零时不分流：全零系数按最早重置，
否则按加权重置分。启用两个或更多窗口时始终按加权分，保存容差但暂不使用。
正容差且至多启用一个窗口时，以可选账号最早的有效未来重置为起点，包含右端点，
不逐个延长。只启用一个窗口时不借用其他周期；全零时也考虑未分类的有效重置。
组内按 `负载分 + 0.8 × 剩余比例` 降序，负载分沿用上文的实时并发及近期请求公式。
已识别周期使用本次重置窗口的剩余比例，未分类窗口使用账号整体剩余比例，未知取 50%。
同分先选较早重置，再按并发占用率、上次启动时间、账号 ID 比较；
全无有效时间时仅使用后三项。更新后新请求使用新快照，已有计划保持不变。
OpenAI OAuth 的临期自动用卡不依赖周剩余额度且库存身份有效时，未来计划可提前周窗口排序时间。这包括周额度模式另行开启 `alsoOnExpiry` 的情况。取计划与自然重置中较早者，分流使用周窗口余额。计划到期、卡已消费、已排队或执行结果待确认时不采用该计划。实际用卡仍由原后台任务执行，不解除额度耗尽限制。

Codex Responses 最终 HTTP/WS 请求按官方移除 `max_tokens`、`max_output_tokens`、
`max_completion_tokens`，不再把这些值当输出上限传给上游；`temperature` 和 `prompt_cache_retention`
继续移除。此规则不扩展到 xAI、Compact、Images 等其他入口。

Codex OAuth 生成在选定账号后，若该账号和实际上游模型的缓存目录包含 `low` 且不包含
`none`，则将顶层及 `input` 中 `configuration_update` 的显式 `reasoning.effort="none"`
改为 `low`。缺目录、模型不匹配、目录含 `none` 或不含 `low` 时保留原值；不增加请求时
目录查询。HTTP、WebSocket 及 Chat 转 Responses 共用此规则，换号重新按当次账号判断。
本地既有 `minimal → none` 别名在该步骤之后执行，不继续改成 `low`，原入站正文和选号输入保持不变。
正式生成请求未携带 `access_programs`，且所选 OAuth 账号的目标模型目录的 `available_access_programs.cyber` 列表包含 `standard` 时，补入 `{"cyber":"standard"}`。预热、目录未知或未声明支持时不补；显式 null、空对象及其他值原样保留，换号按新账号重新判断。

两个 `minCodex*Version` 字段为 `string | null`，只设置最低版本，不存在最大版本字段。

`usageRetentionDays` 默认 31，支持 `1..=4294967295` 的整数天数，不再设 31/3650 天
业务上限。极大天数超出可表示日期时保留现有历史，不发生日期溢出。
日志清理页的 `requests.retentionDays=0` 是独立的显式全部清理选择；运行设置的
`usageRetentionDays=0` 仍非法。迁移 0091 将已保存的 1–30 天请求清理期限同步到统计
保留设置，其余选择保留，迁移本身不删除历史。运行日志、审计及详细采集的分类设置
仍遵循各自边界，详见 [日志清理](log-cleanup.md)。

`migrateSessionOnAccountLoss`、`requireCodexClient`、`sessionErrorProtection` 为顶层字段。
新版管理端始终提交三项；为兼容旧管理端，省略保留原值，显式 `null` 无效。
`migrateSessionOnAccountLoss` 默认为 `true`，两种亲和模式均适用。关闭后，已绑定的原账号
被停用、删除、封禁、过期或凭据失效时，首次选号、排队重查或最终准入返回 `400 session_migration_blocked`，
不换号、不续期或改写绑定；新会话和已过期的绑定按当前策略选号。账号恢复后仍有效的绑定可继续。
临时限流、额度耗尽、下班、模型限制、并发满不等同于账号失效。

以下调度参数位于设置顶层，不放在 `requestTuning`：Guardian 独立并发初始值 5；
会话绑定有效期默认 24 小时、范围 1–720；亲和模式默认 `strict`，可选 `preferred`。
严格模式已有绑定遇到并发满：开启等待时只等原账号，队满或超时失败；关闭等待时可改选合格账号并迁移主绑定。
本地请求间隔仍由原子准入执行，但仅间隔阻塞不额外禁止根请求选择其他就绪账号。
根请求遇到允许切号的错误，且尚有故障换号次数或满足下述资格重选条件时，可选择其他合格账号；取得租约后、
发送前原子更新绑定，之后沿用新账号，旧请求完成不能恢复旧账号。严格子线程只跟随当前根绑定，
等待根恢复或迁移；原生 Images 的主账号缺少本次生图资格时，可按生图借号规则临时选择合格账号并保留主绑定。
优先模式共享主绑定，临时满载、短期冷却或接近额度重置时可借用其他账号并保留原主账号；
原账号失效且允许迁移，或额度长期耗尽时迁移主绑定。额度恢复窗口复用账号等待时限。
OpenAI 优先模式下，主账号离开当前 Key 的最后一个启用授权组且允许失效迁移时，新账号准入成功后原子改绑。
仍在另一个授权组、本次功能或模型受限、临时排除以及关闭失效迁移，均不会因分组变化改绑。
两种模式均先检查账号权限、模型、凭据、额度与容量。严格模式旧 native owner 与当前绑定冲突时要求
客户端完整重放；其他精确续接沿独立 owner 约束执行，不能以亲和设置绕过发送安全边界。
排队期间可跨账号的请求每 500ms 检查整个候选池；固定归属和已进入严格并发等待的绑定只等待原账号。
普通 Chat 和 Responses 优先使用有效的原生会话，空白的 `session-id` 不遮挡 `session_id`。
缺少原生会话时，本地提示按 `x-session-affinity`、`x-session-id`、`x-opencode-session`、
`x-conversation-id`、`x-qx-affinity-codex-session`、`x-qx-affinity-claude-session` 顺序读取。
重复或无效的来源跳过。同一 Client Key、头名和值在两种接口共享绑定，不同来源分开。
其中 `x-session-id` 和 `x-conversation-id` 仅在 `strict`、`preferred` 普通生成选号时使用，
不覆盖原生续接、不创建 Responses 轮次别名，也不生成缓存键。提示头不随生成请求转发。
Live 的同名通话引用不受影响。
没有可用会话或提示的 Responses 请求按客户端显式 `prompt_cache_key`，否则按模型、instructions、
开头 system/developer 消息及首条 user 文本派生客户端 Key 隔离的选号偏好。后续对话、工具及图片 URL 不参与。
该偏好服从 `strict`/`preferred`，不受真实会话失效迁移开关限制。指定账号的探测不建立或改写该偏好。
`preferred` 遇到纯缓存偏好存储故障可放弃偏好继续正常选号。`strict` 或真实会话存储故障时仍拒绝发送，
CAS 竞争仍需重选。内容偏好不创建真实会话、turn 别名或续接 owner。
同根不同子线程可复用 turn；跨根拒绝。Responses 同 turn 的根/子线程跟随身份变化也拒绝；
独立图片端点按根匹配并合并 follow-only 约束。真实续接始终核验账号和 socket 归属。
旧客户端省略参数时保留数据库值。
`openaiGuardianReservedConcurrency = R > 0` 时，每账号普通池保持原上限 L，
Guardian/review 使用额外的 R 个名额；例如 L=10、R=3，可分别运行 10 和 3 个。
两个池的在途数、负载评分和等待人数分别计算，账号请求间隔仍共享；R=0 共用普通池。
启用账号等待时，审批在独立队列按入队顺序执行，不能插到已有审批前面；取消及超时释放位置。
沿用本项目已有 sticky/fallback 人数和共享等待截止，不新增全局排队上限，关闭等待仍立即返回容量结果。
设置的 JSON 字段名和已保存值保留；不改变账号画像、UA、出口或亲和模式。
0078 起新建库的普通账号并发为 3、Guardian 为 5，Key/账号排队人数为 10，等待为 30 秒。
账号排队通过已有 sticky/fallback 两组字段同时设为 10 人、30 秒并开启账号等待。
升级只调整 configRevision=1 且并发、Guardian 和排队各字段仍为旧默认的配置；
已保存或自定义配置保持原值，质量检测继续使用独立的 60 秒预算。
刷新提前量默认 300 秒，升级仅把历史 3600 秒值改成 300；其他值不覆盖。
后台刷新按账号增加稳定错峰，请求内提前量不变；这不会重置账号的设备身份或出口。

新增的独立参数同样位于 `requestTuning`：

| 字段 | 默认 | 作用 |
| --- | --- | --- |
| `openaiLocationOverrideEnabled` | `false` | 是否覆盖 OpenAI 搜索地区和环境上下文时区 |
| `maxWaitingPerKey` | `0` | 单个下游 Key 的等待人数上限，整数 0–1024；0 关闭 |
| `keyQueueTimeoutSeconds` | `30` | Key 并发排队最长时间，整数 1–120 秒 |

地区开关关闭时保留客户端原值；开启时使用配置文件的 `openai.wire_profile.location`，
未自定义时为 `US / Ohio / Piketon / America/New_York`。开关不清空地区配置，
不更换 UA、TLS、账号设备档案或系统时区。已开始请求使用冻结的开关值。

`maxRpmPerAccount` 是单个账号的默认滚动 60 秒请求上限，范围 0–4294967295，默认 0 不限。账号 `rpmLimit` 优先。
普通池和 Guardian 池共用该账号的计数。执行名额首次授予时计入，排队和续租不重复计入，释放名额不退回次数。
账号 RPM 与下游 Key RPM 独立。

Key 排队只处理并发已满，不等待 RPM 或预算额度恢复。队列按进程维护，
同 Key 先进先出，各 Key 共用每进程 1024 个等待名额；Redis 仍是全局并发准入权威，
多实例之间不保证全局 FIFO。等待不重复记 RPM，不提前返回成功，不占上游账号。
获得名额后继续原调度。Key 与账号从各自首次入队分别计时，Key 等待不扣减账号等待窗口；
账号排队跨重试和 Provider 共用同一截止时间，两层均受显式请求总截止时间约束。
排队满或超时返回 HTTP 429，错误码分别为 `concurrency_queue_full`、
`concurrency_queue_timeout`。已取消的准入通过有时限的 Redis 标记防止迟到写入重新占位；
清理故障时仍依赖租约到期收敛，不声称网络故障下立即释放。

上述字段缺失或为 `null` 时仍继承表中的兼容默认值；新建库显式保存上述新初始化策略。
升级不会自动开启地区覆盖；Key 排队仅在符合上述未修改旧默认条件时初始化为 10。
降级到不认识这些字段的旧版本前，应备份并移除这三个新增设置字段。

`requestTuning` 中的重试与选择参数（保存后仅影响新请求）：

| 字段 | 默认 | 范围及语义 |
| --- | --- | --- |
| `maxSameAccountRetries` | `3` | 整数 0–31，每请求、每账号独立的额外业务重试次数。0 禁止同号业务重试，不禁用建连、WS 传输恢复或凭据恢复 |
| `maxAccountSwitches` | `31` | 整数 0–31，只计故障引起的实际换号。0 禁止普通限流、容量或建连故障换号 |
| `maxRequestAttempts` | `32` | 整数 1–32，首次实际选号、同号业务重试和资格重选共用。筛选候选不计入 |

仅账号、模型或模型组额度耗尽，以及上游明确判定当前账号不支持目标模型时，可在故障换号次数为 0
时重选，不扣减也不重置该次数。普通 429、通用权限不足、忙时等待超时不享受豁免；支出限制、
下游 Key 超限仍终止请求。重选不能突破分组授权、固定账号、原生续接归属、交付及安全重放限制；
没有替代账号时保留原有终态错误处理。`maxSameAccountRetries` 省略或为 `null` 时沿用已保存值，
未设置时返回 3；显式 0 可保存。旧版不识别新字段，写入后回退旧版本前须先处理配置兼容性。

`requestTuning` 中的 OpenAI 账号忙时等待参数：

| 字段 | 默认 | 范围 |
| --- | --- | --- |
| `accountBusyWaitEnabled` | `false` | boolean |
| `maxWaitingPerAccount` | `10` | 整数 1–1000 |
| `accountQueueTimeoutSeconds` | `30` | 整数 1–120 秒 |

缺失或 `null` 使用默认，`false` 不被默认值覆盖；零不表示无限等待。设置更新仍是全量替换，
应保留其他 `requestTuning` 字段。关闭后新请求使用原有快速选择路径；已开始的请求保持冻结设置。
普通等待接纳授权范围内、其他资格合格而并发满或请求间隔未到的账号；冷却、停用、失效和无额度不进入普通队列。
严格子线程可有界等待根绑定恢复或迁移，但仍不能发送到失格账号。
两个模式共用每账号等待总人数和统一时限，不增加执行并发。严格根请求队满或超时默认失败；
开启 `switchAccountOnQueueFailure` 后可进行一次不排队的重选，成功准入后迁移绑定。
可移动等待仍可按官方规则检查其他候选，精确续接只能使用原 owner。等待受请求总截止及共享阶段预算限制，换号不重置，阶段超时不叠加新预算。
已知 Codex 原生续写在原账号等待超时，且尚未发送、没有待交付输出时，严格和优先模式都可在换号预算内检查一次其他账号的即时空位。此恢复独立于 `switchAccountOnQueueFailure`。有空位时先归还名额，再返回 `400 previous_response_not_found`，客户端去掉旧 ID 并携带完整历史重发。没有空位仍返回 `429 concurrency_queue_timeout`。队满、Key 排队失败、显式固定账号和必须跟随根线程的子请求均不触发这项恢复。
等待期间不向上游发送业务请求，不提前提交 SSE；正常取得原账号名额后继续原有 HTTP/WS 传输。
Redis 故障拒绝准入，取消正常释放登记；故障或进程退出时由原截止时间限制残留。

旧四项 sticky/fallback 配置仅接受后丢弃，现行人数与时限以表中两项为准。
关闭开关不等于配置已兼容旧二进制；降级前按目标版本核对字段并备份设置，保留其他运行设置。

OpenAI WS 请求现在按物理连接握手中的 `x-codex-websocket-max-message-bytes` 检查大小：

- 先完成握手，再比较身份投影和协议归一化后的最终 JSON UTF-8 字节数；严格大于上限才拒绝。
  等于上限可发送，缺失或无效上限不触发本地大小预检；`0` 拒绝非空请求。压缩不改变计算口径。
- 超限时先释放连接和租约。新链、可持久化续接和外部未知响应可改走 HTTP；精确连接内续接要求
  客户端完整重放，显式 WS 预热报消息过大，均不先发送、不消耗 WS 故障重试预算。
- 不再保存线程固定阈值或大小滞后记忆；后续新物理连接使用自己的握手上限。HTTP 回退保留选定账号、
  身份、UA 和出口。大包 HTTP 成功后，仍须终态写完且下游队列为空，才通知 WS 客户端重连。
  上游 HTTP `store:false` 成功后，客户端仅携带旧 ID 的增量续接仍要求完整重放。上传期间持续读取上游并回复 Ping；首条响应文本前的明确 1009
  使用同样的大小回退选择，收到元数据或其他文本后不得自动重放，单独断管仍按不确定传输失败处理。
- 诊断使用 `http2_ws_message_too_large`，记录 `payloadBytes`、`limitBytes`，不采集正文。
- 旧 `requestTuning.websocketLargeRequestThresholdBytes` 兼容读取后丢弃，不再展示、生效或重新保存。

`websocketHttpFallbackEnabled` 已退役：兼容读取历史 boolean/null 值，但不再生效、展示或
保存。故障后的 HTTP 回退按传输要求、错误分类和恢复预算自动判断；必须使用 WS
恢复的请求仍不得在失败后回退，与发送前的大请求传输选择不同。
临时降级至少 5 分钟，更长的上游重试等待优先。期满由新请求重新尝试 WS，正在恢复的请求
不跨传输反复切换。426 保留会话级禁用，1009 只影响当前请求。

### WebSocket 正文上传超时

接单等待独立限制为 300 秒；接单后每个正文分片写入并刷新完成后开启新的 300 秒窗口。
大文本上传在每个非末分片之后主动让出执行时间，给心跳及其他请求留出处理机会；心跳本身不重置写入时限。
连续 300 秒不能完成一个正文分片时触发 `send_timeout`，上传总时长可超过五分钟。
上传继续读取上游帧并回复 Ping，心跳不会延长写入等待。保留上游先返回的业务错误及关闭事实。
压缩阈值、上下文字典、按账号建连名额和请求并发不变。

### 可配置错误保护

`sessionErrorProtection` 独立于账号保护。默认关闭且规则为空。启用时 `rules` 至少一条，
与账号保护共用匹配方式。`threshold` 默认 3（2 到 1000），`windowSeconds` 默认 600
（60 到 3600），`durationSeconds` 默认 3600（300 到 604800）。`message` 为 1 到 1024
个字符的单行文本，不可含首尾空白或控制字符，与规则合计不超过 64 KiB。
`{remaining_seconds}` 替换为向上取整的剩余秒数。只改文本不改变倒计时；修改其他策略字段
使用新计数。对象拒绝未知字段。

Responses 普通 HTTP、流式 HTTP 和 WS 每次 `response.create` 按下游密钥记录和逻辑会话
隔离。子线程共用根会话，WS 优先当前帧。预热与无有效会话 ID 的请求不参与，不用 IP 或缓存键推断。
同一次上游尝试命中多条规则只计一次，每次匹配重启计数窗口，实际重试独立计数。成功只清理本请求
观察或写入的未冻结计数。触发冻结时停止重试并返回原错；后续请求通过鉴权与分组权限检查后，在模型路由前返回 `400`、
`invalid_request_error`、`session_frozen` 和 `Retry-After`。WS 用 `type: error` 帧与
`headers["retry-after"]`，连接可继续使用。冻结不续期，到期自动解除，无需探测。

`requestTuning.accountErrorProtection` 包含 `enabled`、`rules`、`threshold`、
`windowSeconds`、`durationSeconds`、`probeEnabled` 和可空 `probeModel`。
默认关闭、无规则；启用前必须配置有效规则。规则内条件为且关系，规则间为或关系，
同一次上游失败只累计一次。字段支持 `provider/status/code/type/message`，
操作符为 `equals/contains`，候选值中的 `null` 表示字段缺失，不等于空文本。

保护使用独立 Redis 状态，不改写账号手动启停或普通额度冷却。开启恢复探测时，
到期仅进入等待探测，成功才解除该项保护；失败按保护时长延期。质量检测和诊断不累计保护失败。
凭据、规则策略和手动恢复有独立版本栅栏，旧结果不能恢复或重新冻结新状态。
旧客户端省略该配置会保留已保存值；明确关闭使用 `enabled:false`。
关闭后停止累计新失败，已有保护到期解除，不继续要求探测。

账号视图的 `errorProtection` 返回到期时间、是否要求探测和命中规则，
不返回原始上游错误正文。使用统计 `performance.load` 及每个时间点的 `load`
返回平均并发、峰值并发、准入等待 P95、账号选择等待 P95；
并发按业务请求生命周期计算，内部质量检测等探测不计入。

Windows 离线包接口固定解析 Microsoft Store Product ID `9PLM9XGG6VKS` 的 Retail 包，不接受调用方提供
产品 ID、上游地址、ring 或文件名。后端只返回通过包名、架构、Microsoft CDN host/path、scheme 和失效
时间校验的 `x64` / `arm64` MSIX 直链，不代理安装包字节。Store 内容通道返回 HTTP/80 临时地址时保留
原始 scheme，不强制改写为该 host 不保证支持的 HTTPS。动态链接不足 10 分钟即失效时不会下发；某个架构
解析失败时只将该架构降级到 OpenAI 官方 HTTPS 稳定 MSIX，并通过 `warning` 说明。响应形状为：

```json
{
  "resolvedAt": "2026-09-01T06:30:00Z",
  "cached": false,
  "warning": null,
  "packages": [
    {
      "architecture": "x64",
      "source": "microsoft_store",
      "version": "26.825.6671.0",
      "fileName": "OpenAI.Codex_26.825.6671.0_x64__2p2nqsd0c76g0.msix",
      "sizeBytes": 744250000,
      "downloadUrl": "http://dl.delivery.mp.microsoft.com/filestreamingservice/files/...",
      "expiresAt": "2026-09-01T07:30:00Z"
    }
  ]
}
```

`source` 为 `microsoft_store` 或 `official_openai`。Store 的四段 package version 只用于下载展示，不参与
Desktop 三段 SemVer 门禁，也不会自动回写最低版本设置。门禁规则见
[鉴权与公共约定](#1-鉴权与公共约定)，解析器职责见 [架构文档](architecture.md#11-生命周期安全与恢复)。

### v3.55.2 原生平台设置与共享

`accountAffinity`（strict/preferred）与 `sessionAffinityTtlHours` 现为三平台通用设置。
更新时兼容旧 `openaiAccountAffinity`、`openaiSessionBindingTtlHours` 和
`openaiSessionAffinityTtlHours` 名称，响应统一使用新名称。原生续接的固定账号归属仍优先。
`providerSettings` 保存各平台的业务策略；省略某个平台保留原配置，对该平台显式提交空对象恢复默认。
当前 Antigravity 支持 `{"antigravity":{"backgroundRefresh":false}}`，默认 `true`。
关闭时停止定时主动额度/模型目录查询（含窗口重置复查），保留新增账号首查和手动刷新，不停止 OAuth 凭据续期。
只校验实际变化的平台设置，未变化的未知平台配置不会阻止其他运行设置保存。

`providerRequestProfiles` 按 `openai`、`xai`、`antigravity` 保存全局画像；管理端后台操作使用全局画像，
下游 Key 可按平台独立覆盖推理画像。未知平台的配置或清空操作均拒绝，不能静默写入。
全局和每个下游 Key 分别限制为 256 项，每项紧凑 JSON 编码后最多 64 KiB；提交项和合并后的
结果分别检查。省略保留，显式清空占一次提交项，但不再占留存名额。批量编辑按各 Key 的
原有覆盖独立合并，任一失败则整批回滚。设置、账号和下游 Key 编辑审计记录实际变化的字段名，
批量取并集；同值保存可以有审计事件，但不应列出未变化字段或记录配置值。
全局画像显式传 `null` 也会将旧版固定或自动跟随版本的自定义 UA 恢复为默认值。
实际重置仅记录 `provider_request_profiles_json` 字段名；已是默认或没有覆盖时不重复标记。

| 方法 | 路由 | 作用 |
| --- | --- | --- |
| GET | `/api/admin/settings/client-profiles?provider=antigravity` | 读取平台预设、默认值和当前配置 |
| POST | `/api/admin/settings/client-profiles/preview` | 预览平台画像，不保存 |
| GET | `/api/admin/settings/pricing` | 平台支持的档位、内置/同步/覆盖价目 |
| POST | `/api/admin/settings/pricing/update` | `provider`、`models`、`change`；替换、倍率、重置或删除 |
| POST | `/api/admin/settings/pricing/sync/preview` | 读取并投影已注册模型的外部参考价 |
| POST | `/api/admin/settings/pricing/sync` | 按确认的预览与选中模型重新校验后保存 |
| POST | `/api/admin/settings/privacy/preview` | 预览隐私规则，执行策略通过运行设置保存 |

`codexPrivacyPolicy` 默认关闭；规则按请求快照编译，预览不写配置。启用时在 HTTP/WS 最终出站正文上执行，
先于 WebSocket 历史复用判断。新建预设默认不启用，不自动追加步骤到已保存的旧规则。
隐私规则不再以整份正文超过 32 MiB 为由拒绝请求。单个目标文本、正则替换结果及编码后的上下文各限
1 MiB，累计处理输入文本限 16 MiB，字段选择、目标处理和匹配合计最多 10000 步。定位自动上下文时
跳过普通历史和图片不扣步骤。预览、入口和传输层的独立限制不变。

「按账号与会话匿名化工作区」依次执行以下六步。「清理 Git 元数据」只执行第 3 至 6 步，保留原路径。

1. 按 Client Key、账号、会话和原路径对 `turn_metadata` 的 `$.workspaces` 项目名生成稳定化名。
2. 替换工作区路径键中的用户名；不改实际执行目录、正文或工具参数。
3. 删除 `$.workspaces.*.associated_remote_urls`。
4. 删除 `$.workspaces.*.latest_git_commit_hash`。
5. 删除 `$.workspaces.*.has_changes`，保留其他字段，空对象仍为 `{}`。
6. 在 `desktop_git_context` 用 `$.*` 清空快照，包括分支、版本、会话和工作树标识，保留消息顺序和 XML，`<git>` 内变为 `{}`。

自动 Git 快照包括原有用户消息中的 `<external_codex_git_state>` 包裹，以及 `namespace=agent`、
`name=codex_git_state`、没有 `call_id` 的 `function_call_output` 字符串输出中的 `<environment_context>`。
显式携带 `call_id`（即使为 null）的工具输出不属于自动快照。损坏的已识别副本会使整条规则失败：
`skip_rule` 撤销同一规则在所有副本上的修改，包括前面完成的路径匿名化；`reject_request` 拒绝请求。

`$.workspace_kind`、`$.prediction_source_thread_id` 和 `$.prediction_source_turn_id` 属于 `turn_metadata`。
Responses 明确换号时自动清理 `ws_request_header_oai_client_session`，不依赖隐私规则。
如需每次都清理，WS 正文会话字段用 `request_body` 的 `$.client_metadata.ws_request_header_oai_client_session` 匹配；
自定义轮次元数据若也带同名字段，需要另配 `turn_metadata` 的 `$.ws_request_header_oai_client_session`。

价目档位由各平台声明，参考价格不会增加可用模型。图片缓存价与文本缓存价分别记录并用于费用推算；
历史账单优先读取请求当时保存的快照，不使用当前价目重算。
同步外部价目时，音频输入价与同档文本输入价相等可共用单价。任一档音频输入异价或无法解析时，
仅明确允许单独取文本价的平台可导入；预览与确认使用相同校验。

`GET /v1/cpr/link` 使用下游 Client Key 鉴权，不接受查询参数，返回 `Cache-Control: no-store`。
Key 的 `peerSharing` 包含 `enabled/sharePool/shareQuota/sharePlans`，默认全部关闭；
未开启返回403。共享套餐须先开启账号池共享，并且只能读取 Key 授权分组内的本地 OAuth 账号事实。
接口按共享选项公开池、额度、套餐和 Key 的预算/并发/RPM 信息，不返回账号凭据，
不主动查询或转发到另一套 CPR。缺失或过期的模型额度观测不视为可用。

## 9. 备份

全部备份端点位于 `/api/admin/settings/backups/*`，内部由独立 BackupService 承担，不并入设置用例。响应继续使用 `AdminEnvelope`，wire 字段 camelCase，`Cache-Control: no-store`。

| 方法 | 路由 | 请求 | 说明 |
| --- | --- | --- | --- |
| `GET` | `/api/admin/settings/backups` | 无 | 读取存储配置、`secretConfigured`、验证状态与调度配置 |
| `POST` | `/api/admin/settings/backups/storage/update` | S3 配置 | 更新存储配置；`secretAccessKey` 为空字符串会校验失败 |
| `POST` | `/api/admin/settings/backups/storage/test` | `{ storageRevision }` | 测试已保存的存储配置（Put/Head/Get/Delete 探针） |
| `POST` | `/api/admin/settings/backups/schedule/update` | 调度配置 | 更新 Cron、时区与保留策略 |
| `GET` | `/api/admin/settings/backups/records` | 查询参数 | 分页查询备份记录 |
| `POST` | `/api/admin/settings/backups/create` | `{ expiresInDays? }` | 创建手动备份，返回 `202 Accepted`；`expiresInDays` 为过期天数（0 或缺省表示不过期） |
| `POST` | `/api/admin/settings/backups/download-url` | `{ backupId }` | 创建 5 分钟有效预签名下载地址（仅 completed） |
| `POST` | `/api/admin/settings/backups/delete` | `{ backupId }` | 请求删除（进入 `deleting`，由 Worker 收敛硬删除） |

读取设置响应（不返回已保存的 Secret）：

```text
storageRevision, endpoint, region, bucket, accessKeyId, secretConfigured, prefix,
forcePathStyle, verified, scheduleEnabled, cronExpression, scheduleTimezone,
retentionDays, retentionCount, nextRunAt, lastVerifiedAt, updatedAt
```

更新存储请求字段：

```text
storageRevision, endpoint, region, bucket, accessKeyId, secretAccessKey?, prefix, forcePathStyle
```

`secretAccessKey` 省略时保留已保存密钥；显式空字符串校验失败，首次配置必须提供密钥。保存必须携带读取时的 `storageRevision`，过期返回 `409`。已有备份记录时，endpoint/region/bucket/forcePathStyle 不允许变化（存储身份锁定，`409`）；只允许轮换凭据与修改 prefix。

保存相同配置保留验证状态、定时计划及配置版本。存储配置实际变化时，会同时使验证失效、暂停定时计划并清空下次运行时间；连接测试通过后需重新启用计划。

更新调度请求字段：

```text
storageRevision, scheduleEnabled, cronExpression, scheduleTimezone, retentionDays, retentionCount
```

`cronExpression` 为 5 段格式；`retentionDays`/`retentionCount` 为 0 表示禁用对应清理。启用计划前必须已保存完整存储配置且通过连接测试。

记录列表查询参数：

```text
page, pageSize, status, trigger
```

`status` 可取 `queued/dumping/uploading/completed/failed/deleting`；`trigger` 可取 `manual/scheduled`。记录响应字段：

```text
id, triggerKind, status, scheduledAt, objectKey, sizeBytes, sha256, attemptCount,
errorCode, errorMessage, startedAt, completedAt, expiresAt, createdAt, updatedAt
```

对象键与 `expiresAt` 均以实际 `createdAt` 为基准；补跑不使用过去的 `scheduledAt` 起算寿命。
手动使用 `expiresInDays`，计划使用当时的 `retentionDays`，零天不设到期时间。
无法表示的到期时间返回 `400`；手动任务生成后、入队前存储版本变化返回 `409`。
计划入队同时核对启用状态、Cron、时区、原游标、保留天数和存储版本；过期计划不推进游标。
Worker 按 `expiresAt <= 当前时间` 判定到期。

连接测试响应：

```text
{ storageRevision, ok, stage, code, message }
```

`stage` 为 `putObject/headObject/getObject/deleteObject`。探测成功后以 `storageRevision` CAS 写入 `lastVerifiedAt`；测试期间配置变化则返回 `409`，不将旧测试结果用于新配置。计划启用同样核对 `storageRevision`，未保存草稿不能用于测试或启用计划。

备份错误映射（`AdminErrorCode` 既有体系）：

| HTTP | 场景 |
| --- | --- |
| `400` | 配置、Cron、时区或状态参数无效 |
| `404` | 备份记录不存在 |
| `409` | 已有活跃任务、状态冲突或存储身份锁定 |
| `502` | S3 兼容服务返回无效或失败响应 |
| `503` | PostgreSQL、`pg_dump` 或对象存储暂不可用 |

审计动作：`backup.s3_config_updated`、`backup.s3_connection_tested`、`backup.schedule_updated`、`backup.created`、`backup.download_url_created`、`backup.delete_requested`。审计详情与记录表均不保存 Secret、数据库连接串或预签名 URL query。

## 10. Dashboard、用量与错误

请求列表与首页最近请求的 `quotaCreditsUsed` 从本次历史响应推断：成功推理的活动额度桶明确耗尽、套餐不可继续且点数可用时为 true；失败、预热或依据不足时为 false。该标记不表示具体扣点金额。

请求记录的输出速度按输出 Token 数除以完整请求耗时计算，与后端汇总口径一致；
总耗时缺失或为零时不产生速度。OpenAI 首响应计时包含首个非前导结构事件，
不把 created、in_progress、心跳、额度或失败事件当成首响应。
首正文、首推理与真实语义输出独立判断，不因计时提前而改变交付或安全重试边界。

| 方法 | 路由 | 说明 |
| --- | --- | --- |
| `GET` | `/api/admin/dashboard/summary` | Dashboard 汇总；支持 `kind`、`startTime`、`endTime` |
| `GET` | `/api/admin/dashboard/trend` | Dashboard 趋势；`kind=usage|latency|errors` |
| `POST` | `/api/admin/queues` | 管理员只读查询，按输入顺序返回账号和 Client Key 的实时并发与排队数 |
| `GET` | `/api/admin/usage/records` | 请求记录分页列表 |
| `GET` | `/api/admin/usage/records/detail` | 按 `id` 查询请求详情 |
| `GET` | `/api/admin/usage/records/summary` | 当前筛选条件的请求汇总 |
| `GET` | `/api/admin/usage/insights/overview` | 用量、成本与成功率洞察 |
| `GET` | `/api/admin/usage/insights/diagnostics` | 按维度聚合诊断 |
| `GET` | `/api/admin/operations/errors` | 运维错误分页列表 |

`/api/admin/queues` 请求体接受 `accountIds`、`clientKeyIds` 两个可选字符串数组，合计 1–200 个 ID。
`data.accounts[]` 含 `accountId`、`ordinary`（普通）和 `reserved`（Guardian 预留），后两者各含
`inFlight`（执行中）及 `waiting`（排队）。`data.clientKeys[]` 直接含 `clientKeyId`、`inFlight` 和 `waiting`。
`0` 表示已读取且没有请求，`null` 表示对应计数不可用。查询不领取名额或推进队列，不含质量检测池。
Redis 租约按查询时未到期的记录统计；进程内等待只反映当前实例。各计数独立采集，不构成原子快照。

用量查询可组合页码/游标、时间范围、Provider、Client Key、账号、模型、route、transport、状态码、
request/response/upstream ID、outcome 与搜索文本。诊断 `dimension` 可取 `model`、`keyModel`、
`account`、`apiKey`、`provider`、`transport`、`failureClass`、`status`。只有 `keyModel` 接受
`currentPage` 和 `pageSize`，默认第 1 页，每页 20 条。

用量查询的 `startTime`、`endTime` 成对提交，以实际时间差校验，须大于零且不超过
366 × 24 小时。没有“只能从近 30 天开始”的限制；结果仍取决于数据保留期。
页面使用浏览器本地时间输入、按 UTC 提交，跨夏令时也按实际时长计算。

详情和诊断包中的 `replay` 仅用于 WebSocket 续写失败后的历史重放诊断，不会执行请求。
`failure` 是原始失败，`recovery` 是已关联的后续成功请求；`verified=false` 时仅作候选，
不能据此确认重放。`verified=true` 表示已确认首次重放，首次也可能失败。
`before`、`first`、`next` 分别为原父请求、首次重放、恢复后的直接后继，并非按时间相邻取样。
各阶段的 `inputTokens`、`cachedInputTokens`、`uncachedInputTokens` 区分未知与零。
`accountChanged`、`cacheKeyEqual` 和 `history` 缺少证据时独立返回 `null`。
新 OpenAI 诊断不再采集历史正文指纹。任一侧为新记录时 `history` 为 `null`，不能通过计数相同推断内容一致。
两侧旧记录证据完整时仍可返回 `equal`、`instructions`、`tools`、`message`、`tool_result`、`input`。
比较结果不证明缓存命中或失效原因。列表不查询额外样本，详情不附加其他请求的原始轨迹。

专用账号筛选 `accountSearch` 只匹配请求或错误事件当时保存的账号名称、邮箱，
区分大小写，`%`、`_`、`\` 均按普通字符处理。账号改名或删除不改变历史匹配结果。
同一条件用于明细、分页总数和顶部统计；按账号 ID 多选及通用搜索仍独立生效。

请求健康统计使用最终结果：服务错误数为服务失败与未完成之和；有效样本为成功、服务失败与未完成。
调用方 4xx 只从最终失败记录计入，取消请求（包括取消时的 408、499）单独统计；中间重试不增加最终失败数。
账号额度窗口和滚动用量的模型成功率使用同一口径。历史汇总按终态区分时，取消行上的 4xx 不抵扣服务失败。
`successRate`、`errorRate` 无有效样本时返回 `null`，图表保留空值，不显示为零或百分之百。
诊断的 `errorCount` 包含未完成；取消与未完成分列。费用与 Token 继续使用既有成功用量口径。
历史备份中已聚合且缺少原始结果的信息无法反推，恢复时保留其已有事实。

请求列表及详情额外返回 `errorKind`、`websocketCloseCode`、`continuationUnavailableReason`、
`upstreamConnectionExitReason` 和 `recovered`。详情的 `upstreamError` 只提取已保存错误中的
`code/type/message/param` 及关闭原因、最后事件，不导出完整原始正文或请求头。
旧记录缺少或无法解析这些字段时返回未知，不根据错误文案猜测；客户端与上游传输方式分别展示。

用量列表和详情的 `latencyDetails` 可附带 `upstreamApiOverheadMs`、`upstreamEngineMs`、
`upstreamModelTtftMs`、`upstreamModelGenerationMs`、`upstreamPreVisibleInferenceMs`。
各项独立取自上游观察，单位毫秒，保留零值，未知时省略，不改变首字延迟和 TPS 的计算。

账号维度诊断的 `authenticationKind`、`accountPlanType` 和历史名称来自同一条最新请求快照；
其他维度不返回账号属性。请求与错误列表的套餐也读取当时快照，账号改套餐或删除后不会改变。
追加迁移 `0079_account_plan_snapshots.sql` 之前没有保存的套餐返回 `null`，不拿当前套餐回填历史。

列表及 Dashboard 最近请求的 `accountCustomName` 按内部账号 ID 关联当前自定义名称，
不按邮箱关联，也不改写历史请求。修改或清空自定义名称后，下次查询显示最新值；
账号已删除或未关联时为 `null`，请求本身仍保留。

请求列表、详情与错误记录的 `clientApiKeyName` 按内部 Key ID 关联当前名称；重命名后
显示新名称，删除后为 `null`，不暴露 Key 秘钥，不改变请求归属和额度结算。

Codex 主线程的 `reasoningPreset` 读取 `x-codex-turn-metadata` 中的 `reasoning_effort`，
识别 `ultra` 和 `persistent`，WebSocket 优先读取当前帧。子代理、缺失或未知预设返回 `null`；
不再从历史消息或请求强度猜测。使用统计优先显示主线程预设，否则显示 `reasoningEffort`。
预设只用于观测，不改写请求中的推理强度，也不等同于服务档位 `ultrafast`。

新请求的本地计算费用保存当次单价、分项金额和长上下文档位，读取历史不重新定价。
`billing.longContextBillingApplied=true` 表示当次 CPR 估算确实使用了长上下文价档，
费用详情按钮显示黄色；这不是订阅实际扣费或 State 有效性的证明。
旧记录只有总额时仍保留总额；可验证的旧明细继续兼容展示，但不猜测黄色标记。
上游直接报告的费用保持优先，不能被本地估算明细替换。
该存储变更使用追加迁移 `0033_request_billing_snapshots.sql`，不改写旧账本或旧迁移；
升级不能走禁止迁移变更的镜像快速切换，也不能直接回滚不含此迁移的旧二进制。

OpenAI 本地估算包含 `gpt-6-sol`、`gpt-6-luna` 的标准、Flex、Fast、
缓存读写和长上下文价档，按实际发送的模型计价，不因响应模型名不同改用另一型号的价格。
输入超过 272,000 tokens 时切换长上下文价档；未知模型后缀和未知服务档位不猜测价格。
`gpt-6.2-astra` 和 `gpt-6.2-sol` 支持标准、Fast/Priority 与 Ultrafast 的普通及长上下文价，
包括缓存读写；Ultrafast 按对应上下文标准价的 6 倍估算，两者都没有 Flex 价。
两者的 `web_search_preview` 调用使用推理模型工具价。
`gpt-6.3-astra` 内置标准、Fast/Priority 的普通和长上下文价，不提供 Flex 或 Ultrafast 内置价。
音频和视频帧使用上游报告的输入 Token，不另加视频读取费。
有独立缓存写入价的内置型号按 `cacheWrite` 计算 30 分钟写入，12 小时写入按两倍计算。
只有 `cache_write_tokens` 汇总时按 30 分钟计算。若提供 `usage.input_tokens_details.cache_write_tokens_details`，
则 `ttl_30m_tokens` 和 `ttl_12h_tokens` 必须齐全且合计等于写入总量，否则不估算。
混合时长的明细显示加权单价，写入 Token 只计一次。仅有自定义价格的型号不套用内置时长倍率。
这不改变上游模型目录、账号模型政策或 State 配置，也不把旧型号别名改指向新型号。

汇总与洞察中的请求数与 outcome 分布覆盖筛选范围内业务请求；token、缓存、延迟与成本聚合仅统计
已完整交付客户端的成功响应。

质量检测自动与业务观测隔离，不需要额外设置：检测成功、失败及关联错误不进入请求列表、
运维错误列表、Dashboard 请求计数/趋势、诊断聚合及账号请求健康时间线，历史记录同样适用。
检测结果仍在质量运维查看；必要的原始执行审计及账号实际累计消费保留，管理员按 request ID
仍可直接读取审计详情。识别同时校验内部协议和传输来源，不能只凭客户端填写的请求类型隐藏记录。
质量检测不启动详细错误采集；已有采集材料继续按原保留/清理规则处理，不自动删除。
检测过程的内部脱敏审计保留，但不输出到运行时间线日志和原始报文转储。
运行日志不逐条输出已明确分类的检测额度耗尽/限流错误；不明 429、鉴权、传输及系统故障仍保留。
检测频率、账号身份、出口、调度及额度/鉴权反馈不变。

详情接口按 `id` 可读取成功、失败或未完成请求。新增 `trace`（历史未采集记录为 `null`）和
`relatedRequests[]`（`requestId / relation / outcome / completedAt`）；`relation` 为 `recovered_by` 或
`recovers`。`trace` 是执行终态时的有界脱敏时间线，包含 request、attempt 和 exchange 关联、阶段、
事件摘要及淘汰计数；普通用量列表不携带此字段。

请求正文事件只记 `body.bytes`。OpenAI 输入和出站阶段记录输入项、消息、推理项和工具数量及首个推理项位置；
出站还保留关联头与缓存键摘要、是否提供前一响应标识，不再生成 `cacheFingerprints`。
不改变请求缓存键、连接内增量续接校验或独立报文捕获。终态事件中的缓存计数独立保留，
元数据截断不丢失已提取的计数；缺失为 `null`，不能当成零命中。

错误记录中的“已自动恢复”表示系统关联到了后续成功请求，不会把原来的失败记录改为成功。
`upstreamSendState = ambiguous` 表示无法确认该次上游执行结果，不代表后续恢复请求失败；
恢复关联也不等于逐字节验证过两次请求正文。

Dashboard 的 `accountUsage[]` 由后端提供 `usageWindow`、`metricLabel`、`metricValue`。
`usageWindow` 复用账号额度窗口合同，缺失额度事实时为 `null`；窗口标签、百分比、触顶状态、重置时间
和本地用量由 Provider/Admin 投影。前端不得从套餐缺失推断免费套餐，也不得从显示时舍入的百分比推断
触顶。滚动窗口使用相应时间范围的本地用量，独立于 Dashboard 的今日统计范围。

OpenAI 的 `serviceTier` 只接受上游响应生命周期事件确认的实际 `response.service_tier`；请求里的
期望档位只保留在 request summary，不能冒充响应事实。计费展示把 `priority`/`fast` 映射为 `Fast`，
`ultrafast` 映射为 `Ultrafast`，`flex` 映射为 `Flex`；估算明细的标准档显示为 `Standard`。
费用列优先读记录的实际档位，缺失时才读费用明细。Fast 显示单闪电，Ultrafast 显示双闪电；
没有费用明细时仍可显示实际档位，但不会提供费用详情按钮。无对应模型或档位价目时不估算。

OpenAI 账号队满或超时后的重选记录为 `account.queue.reselect`；绑定 CAS 迁移成功后，
`account.binding.migrated` 保存拒绝原因 `reason`、原账号 `fromAccountId` 和新账号 `toAccountId`。
首次认领、临时分流和失败重选不记录为绑定迁移。账号队满/超时分别返回 HTTP 429 与
`concurrency_queue_full` / `concurrency_queue_timeout`；真实账号容量不足仍是 HTTP 503，
不能仅凭状态码认为严格子线程的根绑定等待或 FIFO 队首阻塞已经消失。

## 11. 版本、更新与重启

| 方法 | 路由 | 主要 query/body | 说明 |
| --- | --- | --- | --- |
| `GET` | `/api/admin/system/version` | 无 | 本地构建与已缓存的运行通道摘要，不主动联网 |
| `GET` | `/api/admin/system/logging` | 无 | 已启用的文件日志通道、队列用量与峰值、拒收及同步指标，不含日志正文 |
| `GET` | `/api/admin/system/update/detail` | `refresh`、`channel`、`summaryOnly` | 有界查询发布索引；返回 policy、retryAt 和候选版本 |
| `GET` | `/api/admin/system/update/events` | 无 | SSE 更新事件流 |
| `POST` | `/api/admin/system/update` | `{ targetVersion, channel }` | 返回 `202` 和 `operationId`，后台执行在线更新 |
| `GET` | `/api/admin/system/update/status` | 无 | 查询当前更新或回滚状态 |
| `POST` | `/api/admin/system/rollback` | 无 | 回滚到保留的上一版本 |
| `POST` | `/api/admin/system/restart` | 无 | 请求进程重启 |

运行版本在启动、查询和安装检查中统一解析。更新必须显式提交非空、可解析的目标版本；
目标与通道不兼容时在下载或写入更新状态前拒绝。关闭弹窗不停止已接受任务的跟踪；
登出、会话失效或管理布局卸载时关闭本会话的 SSE 和轮询，不取消服务器任务。

版本接口另返回进程级 `instanceId` 和 `restartSupported`。启用在线重启时，即使无更新也可手动确认重启；未启用时按钮禁用。重启前重新读取实例，提交后须等到不同 instanceId 和目标版本才刷新页面；POST 响应丢失只探测、不重复提交。

在线更新仅在当前部署模式、Release 资产和进程重启能力都满足要求时可用，且只在同一 major 版本内
提供：跨大版本目标会以 `40901` 冲突拒绝，需按发布说明重新部署。
实例升级和仓库发版见 [部署文档](../deploy/README.md#镜像升级与源码构建)。

更新任务不依赖 HTTP 连接存活。接受响应不表示安装完成；通过 status 的
`operation.status` 和 `needRestart` 判断结果。终态先落盘再发送 SSE，SSE 按
`operationId` 归属；浏览器重开后读取状态，提交响应丢失时先查询而不自动重复 POST。
`preflight` 阶段在文件替换前[只读核对数据库](architecture.md#在线升级预检)。未通过时任务为
`failed`，保留已有程序与备份。已登记的可修复差异在进度中列出迁移编号，实际修复在目标程序启动时复核执行。
已完成但未重启的更新拒绝再次提交。Host 关闭或任务中断收敛为失败，
孤立的 running 状态只在没有执行锁时恢复。没有新版本时仍可显示当前 Release 说明。
这不替换经校验镜像部署流程，也不自动执行生产容器切换。

## 请求地区覆盖

- 使用 `requestTuning.openaiLocationOverrideEnabled` 控制全局地区，默认关闭；
  代理地区独立生效。
- `requestTuning.openaiRequestLocation` 可保存 `{country, region, city, timezone}`。
  全局开启但旧数据为 `null` 或未设置时使用官方默认地区，不读取
  `openai.wire_profile.location` 启动配置。
- 代理创建、更新和查询支持 `requestLocation`。更新时省略表示保留，`null` 表示
  清除，完整对象表示替换。国家代码必须是两个大写 ASCII 字母，地区和城市须为
  1 至 128 个非控制字符，时区必须是有效的 IANA 时区。
- 账号出站隧道按代理 ID 绑定，`accountCount` 为绑定数。国旗只取 `detectedLocation`：
  `lastTest` 成功、IPv4 和 IPv6 均与探测快照一致且没有地区失败或冲突。不从手动配置推断实际出口。
  目标站测试另要求本次出口 IP 命中该快照。
- 选中账号所绑定代理的地区优先，其次为已开启的全局地区；两者都没有时保留
  客户端原请求。更换或移除代理会清除账号对象中旧代理的地区。
- 按官方规则改写结构化环境/客户端时间上下文的时区和 Web Search 位置，
  保留历史日期及显式标为其他类型的内容；不改变服务器时区、
  出口连接、TLS、UA、账号设备编号、Token、Cookie 或账号并发设置。
- 地区覆盖只在账号选定后作用于上游副本，观察和选号前不注入。
  同一原始请求的身份和调度输入不随地区开关或位置变化而改变。
- 不包含上游 #126 的容量冻结、自动降低并发或恢复探测任务。


## v3.42.0 配置兼容

- 账号响应增加 `autoUseQuotaCredits`，默认 false；账号批量更新可显式设置此字段，仅支持 OpenAI OAuth。关闭立即撤销只凭点数放行的状态；开启对已耗尽账号异步刷新额度。该开关不等于额度重置卡自动使用，也不改变本地额度透支探测设置。

Codex OAuth 账号开启自动使用点数后，通用套餐窗口触顶且上游未明确点数是否可用时，下一笔符合调度条件的原生推理可尝试一次。使用真实推理请求，不额外发送测试请求；请求可能扣点。同一耗尽期间只有一个请求能取得持久探测资格，取得后即使请求取消或进程重启也不会补发。

上游明确没有点数、存在支出或工作区限制、已确认额度拒绝，或账号达到管理员配置的用量上限时，不进行探测。探测后仍须由上游确认套餐或点数可用，账号才恢复正常调度。这与本地 Codex 额度透支探测是两个独立功能。

- Key 画像的 `installationSeed` 替代 `installationId`；支持 `inherit.installationSeed`。种子只参与 Key+账号的确定性派生，不发送到上游。迁移0086保留旧值作为种子，因此旧 Key 的有效上游身份会变化，账号持久设备号不变。
- `requestTuning` 增加 `switchAccountOnQueueFailure=false`。开启后，允许换号的请求在账号队满/超时后只做一次立即选号。严格根请求成功准入 B 后绑定 B；Preferred 保留旧软绑定；真实 owner、required 账号和普通严格子线程仍不可跨号；满足生图资格借号条件的子请求使用本次借号决策并保留主绑定。
- Key/账号等待秒数分别使用 `keyQueueTimeoutSeconds` / `accountQueueTimeoutSeconds`，范围1..120；旧名称作为输入 alias 接受，新响应只使用新名称。升级将旧值大于120的部分限至120，并保留显式关闭和人数设置。
- OAuth Responses 按官方移除不支持的顶层选项，归一化 token 上限别名，保留有效上下文选项与业务嵌套字段。此清理仅用于对应的 OAuth 请求。

### 错误来源与交付诊断

使用日志返回 `errorOrigin`（`upstream`、`proxy`、`connection`、`unknown`），以保存的上游错误、
状态和连接退出事实判断，不从任意文案或客户端状态码猜测。SSE 返回 HTTP 200 仍可能在流内失败。
`attempts[].downstreamCommitted` 的 null 表示未记录，不能解释为 false；`attemptsComplete:false`
明确提示尝试链路可能不完整，不把现有日志拼成已证明完整的请求历史。

`GET /api/admin/operations/errors` 的 `statusCode` 匹配客户端或上游任一侧。
`clientStatusCode` 和 `upstreamStatusCode` 只匹配指定侧，多个条件须同时满足。
运维事件只有上游状态，不借用关联请求的客户端状态。

外部请求在 Key 准入时因限频、并发已满且不排队、队列已满或排队超时被拒绝，
分别记为 `key_rate_limited`、`key_concurrency_limited`、`key_concurrency_queue_full`、
`key_concurrency_queue_timeout`。错误来源为 `proxy`，客户端状态为 429。可在全部平台按当时的 Key 名称查找。
只记录准入耗时，不产生上游状态、平台、账号、尝试、执行耗时或费用。计入失败数，不计入执行并发。
账号排队仍使用 `concurrency_queue_full`、`concurrency_queue_timeout`，不改变客户端错误码。


### v3.54.5 配额与原生调度补充

- 严格会话主账号仍启用且在授权池内，但模型权限或套餐不支持本次原生生图时，根线程和后代可临时借用合格账号；后续聊天保留原绑定。主账号只是繁忙、冷却或无额度时不能据此借号，required 和原生续接归属也不放宽。
- Guardian 同步审核的严格父账号不在专用模型候选中时，使用客户端原模型并跟随父账号。
- 最终握手全部 `x-codex-exclude` 和 `x-codex-exclude-stream-fields` 的头名及值参与 WS 池身份，包括重复和空值。排除项改变后的精确连接续接要求客户端完整重放；普通请求使用匹配的新连接。
- 握手 `x-models-etag` 只在该连接第一次实际生成时确认，`generate=false` 预热不消耗它，后续复用不重复确认旧目录。
- 同用户、同工作区重新授权保留额度快照、耗尽、窗口提示、暂停与预热进度；更换身份清除。凭据版本仍前进，旧请求不能覆盖新凭据事实。
- 停用的 OAuth 账号继续初始/周期额度维护，刷新成功保持停用。账号仍待恢复时显示最新实际比例，缺失为 null，不把所有窗口强制显示为 100%。
- SIWC 退役后，HTTP 429 中的 `subscription_sharing_usage_limit_exceeded` 不再单独分类。只有该错误码时按临时限流处理；同时带有 `error.type=usage_limit_reached` 时按额度窗口耗尽处理。发送结果不明时均不授予安全重放资格。
- 已确认 `usage_limit_reached` 的正 `limit_window_minutes` 只匹配唯一通用窗口，同时保留其他触顶窗口。无法匹配时，原截止时间到达后需上游明确放行，覆盖所有已知通用窗口且比例已知、未触顶。
- 对原有 5 小时和 7 天通用窗口的账号，若拒绝指向周额度，或缺少时长提示且拒绝时距截止超过 5 小时、未超过 7 天，可提前确认周重置。连续两次手动或后台额度刷新都须满足上述放行和窗口条件，且周用量低于 10%，新周截止时间晚于旧截止时间，按 7 天反推的周期起点在本次拒绝后、观测时已到达。秒级截止时间允许 1 秒误差。具名额度在同一截止时间仍触顶时不能据此提前恢复。
- 明确放行下，已匹配窗口两次新鲜、已知未满观测可解除限制，即使 reset 继续向后移动。旧时钟、缺比例、再次拒绝和触顶均不能凑恢复证据。
- 共享错误处理识别结构化 `api_key_spend_limit_exceeded`、`project_spend_limit_exceeded`、`organization_spend_limit_exceeded`：HTTP/握手需 429，流内可无状态或 429。保留客户端错误码、标记选中账号额度拒绝并终止本次请求；不因 Retry-After 重试。这不增加上游 API Key 导入能力。


## 7.8 下游 Key 有效期与自定义代理目标（v3.58.0）

创建、更新和列表的 `validity` 为 `{ startsAt, expiresAt }`，时间使用 RFC3339 带时区格式。
两项为空表示长期有效；否则必须成对提供且起点早于终点，包含起点、不包含终点。
创建省略时为长期；更新省略或 `null` 时保留，显式传入两个空字段才清除。列表的 `validityStatus`
为 `scheduled`、`active` 或 `expired`，与 `enabled` 独立。授权按每次请求时钟校验，无需等快照刷新；
预算准入也校验持久化范围，既有请求可完成，后续 HTTP/WS 请求重新准入。

| 方法 | 路径 | 请求 / 响应 |
| --- | --- | --- |
| GET | `/api/admin/proxies/targets` | 返回 `{ revision, targets: [{ name, url }] }` |
| POST | `/api/admin/proxies/targets` | 携带当前 `revision` 替换全部目标，成功返回递增 revision；旧版本返回 409 |
| POST | `/api/admin/proxies/targets/test` | `{ proxyId, targetName, revision }`，返回 `{ proxyName, result }` |

所有接口使用既有管理鉴权。目标最多 32 个，名称去空白后唯一、1–100 字符，URL 最多 2048 字节，
必须为 HTTPS 且不得含凭据或 fragment。测试只使用已保存目标；未知目标 404，版本冲突 409。
结果为 `http`（`status`、`latencyMs`、`exitIp`）或 `failed`（`message`、`latencyMs`）。HTTP 403/429
仍表示收到目标响应，不等于代理连接失败。只统计首个响应头，不跟随重定向；仅有限长度的 trace 响应可解析 IP。
与既有探测共享并发名额，不写回 `lastTest`、位置或账号配置。客户端批测并发为 2，关闭即取消，旧响应不回填。


### v3.58.0 原生搜索与错误分类

AGY 原生独立搜索可使用 `gemini-3.1-flash-lite-preview` 辅助型号，按账号目录选取真实搜索目标。
此别名仅用于独立搜索，不增加普通生成型号；实际目标仍受 Key 分组、账号模型权限、Provider 限制和输出上限约束。
显式模型映射和同名原生型号优先，诊断直达仍使用指定目标。

请求日志新增 `account_pool_quota_exhausted`、`quota_exhausted`、`key_rate_limited`、
`key_concurrency_limited`、`budget_exhausted`，区分本地号池、上游额度与下游 Key 拒绝。
HTTP 与 WS 错误使用同一分类，日志历史不改写。Key 预算仍保留本地公开错误码
`key_daily_budget_exceeded`／`key_weekly_budget_exceeded` 和重试时间。
错误提示对齐不意味着增加账号额度或更改排队、严格模式、换号权限。

## 7.9 提示词改写（官方 v3.59.0）

`GET /api/admin/settings` 返回有序 `promptRewriteRules`。通过已有
`POST /api/admin/settings/update` 与 `configRevision` 一起保存；省略或 null 保留旧规则，
显式 `[]` 清空。规则包含 `name`、`providers`、`matchMode`（`prefix` / `regex`）、
`pattern`、`replacement`；平台范围为空表示全部。名称去空白后不得为空，匹配内容不得为空。
正则使用 Rust regex 语义，支持捕获组替换，不支持前后查找和反向引用；无效或过大的表达式拒绝保存。

`POST /api/admin/settings/prompt-rewrite/preview` 使用既有管理鉴权，正文为
`{ "rule": { "name": "示例", "providers": [], "matchMode": "prefix", "pattern": "Old", "replacement": "New" }, "text": "Old instruction" }`，
返回 `{ "matched": true, "output": "New instruction" }`。预览不保存设置，只验证当前规则。

按配置顺序取首个命中，命中后即使结果不变也停止。只匹配首条系统指令的开头，
不遍历用户消息、工具结果或全部历史；空替换文本删除匹配内容。Responses/Chat 优先
`instructions`，否则取首条 system/developer 消息；GenAI 取首个系统文本 part。
AGY 原生计数解开 `generateContentRequest` 后应用同一规则。Codex 本地 Messages 计数在选号后应用计数改写，不增加上游 API Key
入口。生成改写在账号选择之后执行，重试始终从原请求开始。


### 账号平台图标

账号导入、首次 OAuth complete 的 `settings.platformIcon`、单账号/批量编辑的 `platformIcon` 可选择内置单色品牌图标，例如 `DeepSeek`。
省略或 null 保留已有覆盖，新账号默认跟随 Provider；空字符串清空覆盖。非空值必须在同次构建的 `platform-icons.json` 中，未知值返回 400；目录读取/解析失败返回 503。省略、null、清空不依赖目录可读。
图标与凭据及账号设置在原有事务内提交；刷新、同身份重导入（未指定图标）和重登保留原值。模板保存、应用、重登新账号配置与后台导入任务同样传递该字段；后台任务解析模板后统一校验，未指定字段不改变旧请求指纹结构。
图标仅为展示元数据，不改变 provider、身份、套餐、模型权限、计费或并发。
账号列表/详情、用量列表、Dashboard、代理关联账号和预算参考账号返回当前 `platformIcon`（默认 null），按内部账号 ID 关联；删除账号后历史用量仍保留，图标回到默认。

默认热点诊断中，同名模型合并成一行，`providers` 返回当前筛选范围实际出现的平台集合；账号项附当前 `platformIcon`，历史名称、套餐与认证不由当前图标回填。
本地 Key × 模型分页继续使用原始记录路径，不展示平台列；其他维度不接受分页参数，模型/账号诊断使用维护聚合。
Dashboard、用量汇总及热点诊断的平均延迟只计算有效用量中有延迟记录的样本，包含零毫秒。
结果舍去不足一毫秒的部分，无样本时返回 `null`。
`kind=latency` 时，首页汇总和独立趋势的 `summary[]` 按整个查询区间的有效样本计算
首字 P95、总耗时 P95 和吞吐 P50，与同区间未筛选的用量性能卡一致。
`points[]` 中每个点只统计本时间桶，不用分桶极值代替汇总。

### 通道版本查询

系统版本及更新详情的 `latestVersion` 是所选通道实际发布版本；查询失败或无已验证发布时为 null。
低于或等于当前版本时仍可查看其版本与说明，`hasUpdate` 为 false，更新入口不会降级。
