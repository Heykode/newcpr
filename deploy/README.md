# 部署与运维

日常源码更新优先使用[已验证镜像部署](verified-deployment.md)：复用 CI 产物、
先准备后切换，并统一处理备份和回滚。不要为了更新单台服务器重复执行完整 Release。

首次安装请先[准备配置](#准备)。
本文补充客户端配置、权限、备份和升级；部署命令从安装目录 `codex-proxy-rs/` 执行，
其中 `deploy/` 存放 Compose 文件和配置，`.runtime/` 存放持久化数据。

需要维护的配置文件：

- `config.yaml`：应用行为与真实凭据，由 `config.example.yaml` 复制得到并被 Git 忽略。
- `compose.yaml`：镜像、容器网络、端口、目录映射、健康检查和资源限制。

后端不使用 `.env` 配置文件。Compose 环境变量用于容器地址、镜像选择和构建发布；
应用设置与凭据保存在 `config.yaml` 中。已有部署不要重新复制模板覆盖配置。

`store.pool.acquire_timeout_seconds` 默认 5 秒，业务连接的单次锁等待上限取该值与 5 秒中的较小值。
迁移和显式设置锁等待时限的事务有自己的截止时间。统计投影、观测查询、账号详情主查询、导出读取、请求与运维记录写入、
历史清理和备份快照共用一组连接名额；池上限扣除向上取整的 20% 后是这些操作的合计上限。
例如池上限为 20 时后台最多占用 16 条，其中 1 条留给请求与运维记录的写入队列，准入与结算仍可使用整个池。
只有 1 个后台名额时，写入队列与其他后台操作按顺序共用。上述操作等待名额与获取池连接
共用一次 `store.pool.acquire_timeout_seconds`，拿到名额后不重新计时。`pg_dump` 进程另建连接。

管理统计查询使用 `store.pool.observability_query_timeout_seconds`，省略时为 120 秒，
覆盖统计排队、获取连接和查询消费。它不修改模型请求截止时间、账号等待策略或普通 SQL
的 30 秒超时；统计连接归还前会恢复原来的 SQL 超时。Web 统计请求默认等待 120 秒，
普通管理请求仍为 30 秒。取消查询后，回滚和协议收尾期间仍占用原统计连接名额。

Antigravity 客户端画像校验所需的下载/解包临时文件放在运行数据目录的 `antigravity/` 下，
避免依赖容器 `/tmp` 的容量。该目录需要应用进程可写并留有临时磁盘空间；匿名文件随校验完成、失败或取消释放，
不作为持久安装包缓存。画像缓存与版本回退仍由原流程管理，不改变模型请求的出口或账号身份。

## Antigravity OAuth

仅使用 Codex 或 xAI 时无需配置此项。使用 Antigravity 时，在不入库的 `deploy/config.yaml`
顶层添加 `antigravity` 段，填写同一份经授权且具备所需 Google API 权限的 `client_id`、
`client_secret` 和已登记的 `redirect_uri`，然后重启应用。配置文件和备份按敏感数据保护。
回调使用 HTTPS 或本机回环 HTTP；仅当注册的回调就是 `https://antigravity.google/oauth-callback`
时才可省略该字段。不要把示例地址用于真实授权。普通 OAuth 注册不保证能访问这些资源。

缺少注册、字段不全、值为空或回调校验失败时，Antigravity 不发布模型、不执行账号请求或定时续期；
已有账号和额度观测保留。配置文件语法错误和未知字段仍会阻止启动。
多实例请保持同一份注册。更换客户端或回调后须重新授权；只轮换同一注册的密钥不改变注册指纹。

## 准备

PostgreSQL 最低版本为 16，默认 Compose 使用 PostgreSQL 18。使用外部数据库或升级现有部署时也须满足此要求。

首次安装从包含 `deploy/` 的源码目录执行。已有实例保留原配置；修改前先备份。

```bash
mkdir -p .runtime/data .runtime/logs
install -d -m 0750 .runtime/postgres .runtime/redis
draft=$(mktemp deploy/.config.yaml.XXXXXXXX) &&
  cp deploy/config.example.yaml "$draft" &&
  printf '请编辑临时配置：%s\n' "$draft"
```

为 PostgreSQL 与 Redis 分别生成一个密码：

```bash
openssl rand -hex 24
openssl rand -hex 24
```

仅首次安装时，将两个 48 位十六进制结果分别写入上一步生成的临时配置 `"$draft"` 的：

- `store.database.password`
- `store.redis.password`

另行设置 `admin.default_password`。去除首尾空白后至少 12 个字符，不能是常见弱口令，
也不要使用 `$` 或控制字符。YAML 单引号字符串中的单引号写作两个单引号。
确认三项均已填写后，在同一终端使用安装了 `deploy/rollout-requirements.txt` 中
PyYAML 的 Python 3 校验。保留模板中的字段、密码锚点及末尾的 Compose 桥接区。
校验只针对首装草稿，不回显密码、不改写原文。使用同目录硬链接发布完整配置，
已有 `deploy/config.yaml` 时不会覆盖；若失败，检查并妥善处理仍包含密码的临时文件。

```bash
if python3 deploy/check_initial_config.py "$draft"; then
  sudo chown "$(id -u):10001" "$draft" &&
    chmod 0640 "$draft" &&
    ln -T -- "$draft" deploy/config.yaml &&
    unlink "$draft"
fi
```

PostgreSQL 与 Redis 密码必须是 48 位十六进制字符。Compose 通过 `config.yaml` 的凭据桥接区
引用同一密码；三个值都不需要额外导出为环境变量，数据库和 Redis 密码也不能嵌入连接 URL。

Linux 上应用容器以 `10001:10001` 运行，需要允许该组写入应用数据和日志目录：

```bash
sudo chown -R "$(id -u):10001" .runtime/data .runtime/logs
chmod 0770 .runtime/data .runtime/logs
```

`config.yaml` 通过 Compose `configs` 只读挂载。普通 Compose 对本地文件保留宿主机的
UID/GID 和 mode，因此配置由当前用户持有，并只向容器组 `10001` 开放读取权限。

模板中的 `openai` / `xai` 保留请求画像启动基线。v3.57.0 的 OpenAI 请求设置和 WebSocket 池
改为管理端在线配置，分别持久化为 `openaiRequestSettings` 与 `openaiWebsocketPool`。首次升级时导入旧 YAML
中的 residency、account_routing_override 与 ws_pool；已有数据库连接寿命和流空闲超时优先，
原国家策略及 Guardian 值保留。一次导入完成后数据库权威，重启不会再用 YAML 覆盖在线修改。
v3.60.3 的新增迁移将已保存的 follow_location 改为 default（空值）、us 驻留改为 null，其余值保留；需要原值时可升级后在管理端重新保存。从 v3.60.2 升级使用 `deploy/upgrades/v3.60.3.json`，该方案不代表已执行部署。
池设置保留 enabled，并提供连接寿命、响应预算、空闲寿命和流空闲超时；同时建连上限仍按每账号
有效并发计算，建好、失败或取消即释放名额。普通请求并发不变。上游地址、额度刷新与 OAuth
等未在线化项仍由 Provider 默认值管理。运行后，Provider 检查官方版本并更新运行时请求画像，
不回写 `config.yaml`；检查失败时继续使用上一份有效画像。OpenAI 启动即检查，完成后每小时检查；
同版本缓存每日续期并保留原核验时间。固定自定义 UA 不会因自动检查改变。版本检查不等于重新核验 TLS。

同一会话的 HTTP 完整历史并发时，符合自动续接条件的请求最多使用同一池键下三条 WS。
“建连等待时间”（默认 800 毫秒）分别限制并发分支等待空闲连接或代理名额的总时长，以及建连期间
连续无进展的时长。只有握手阶段会因 TCP 连通或收到握手数据重新计时。调大也会延长繁忙时的回退等待。
代理满额时，新会话仍可回收同代理未绑定的空闲连接，并发分支只等待归还或释放。等待到期且允许回退时
以完整输入改走 HTTP/SSE，已启动的握手可在后台继续。

`openai.wire_profile.location` 集中配置请求地区，省略时默认为 `US / Ohio / Piketon / America/New_York`。
自定义时完整填写 `country`（两位大写国家代码）、`region`、`city` 和 `timezone`（IANA 时区）；修改后重启生效。
它统一 Responses 的 Web Search 地区与带环境标记的日期、时区，不修改普通聊天内容或 epoch 时间戳，
也不替代 `residency` 约束或随官方版本检查变化。

## 启动

### 安装管理端应用

使用 Chrome、Edge 等支持 PWA 的浏览器访问管理端，可通过地址栏或浏览器菜单安装
NewCPR，之后以独立窗口打开首页，沿用现有登录流程。

安装要求 HTTPS，或本机的 `http://localhost`、`http://127.0.0.1`；普通 HTTP 局域网
地址不满足条件。入口是否出现还取决于浏览器、访问交互及是否已安装。应用仍需联网
访问网关，不提供离线使用，也不新增业务请求缓存。

### 启动服务

```bash
docker compose -f deploy/compose.yaml config --quiet
docker compose -f deploy/compose.yaml pull
docker compose -f deploy/compose.yaml up -d --no-build --wait
docker compose -f deploy/compose.yaml ps
```

流量就绪检查：升级后确认 `/readyz` 返回 `204`，负载均衡器可使用此接口决定是否接入流量。

```bash
curl -i http://127.0.0.1:8080/readyz
```

`204 No Content` 表示运行时快照、PostgreSQL、Redis 可用，不代表每个上游账号都可用。
`/livez` 只检查进程能否响应，不应作为流量就绪判断。
独立监控仍使用 `/healthz` 检查日志和关键后台任务；镜像及 Compose 的默认综合检查保持不变。
若服务发现同时依赖容器健康状态，应在确认新接口可用后同步调整应用容器的检查路径。

不要把未脱敏的 `docker compose config` 或 `docker inspect` 输出上传到工单；它们会包含
PostgreSQL/Redis 启动密码。日常校验使用 `config --quiet`。

## 公网访问

Compose 默认只绑定 `127.0.0.1`。从其他设备访问时，在应用前配置 HTTPS 反向代理，
不要把 PostgreSQL 或 Redis 暴露到公网。

反向代理需要保留 `Authorization`，支持 `/v1/responses` 的 WebSocket Upgrade，
并关闭 SSE 响应缓冲。读取超时应覆盖长时间生成任务。
客户端使用 `https://你的域名/v1`，不要使用前端开发服务的 `5173/dev/v1`。
当前应用只支持单副本，不能通过复制容器扩容。仅[单机蓝绿轮换](verified-deployment.md#单机蓝绿轮换)
可在正式部署器控制下短暂共存；不要手动复制应用、修改活动槽或绕过单一后台所有权。

流式响应在首个上游事件提交后，每 15 秒无输出会发送一次 SSE 注释保活，
并设置 `X-Accel-Buffering: no` 和 `Cache-Control: no-cache, no-transform`。
反向代理仍需允许这些响应头生效；首个事件到达前的等待也需要足够的读取超时。

OpenAI Responses 上游 WebSocket 每 25 秒发送 Ping 保活，并回应上游 Ping；Ping/Pong 写入最多等待 5 秒，
不因等待 Pong 超时主动断开。入站背压期间暂停主动 Ping，恢复后不集中补发。
心跳不刷新业务空闲期限或连接池回收时间，也不跨 WS 转发或转换为 SSE 事件。

若 Codex 在压缩或长时间生成时出现 `error decoding response body`，这表示
客户端读取 HTTP 响应体失败。请结合网关请求诊断中的 `upstream.read.failed`、
`downstream.body.closed` 和反向代理日志判断断开位置，不能仅凭此消息认定是 JSON 格式错误。
SSE 注释保活用于防止传输链路空闲断开，不会重置 Codex 等待完整 SSE 事件的超时；
若报错为 `idle timeout waiting for SSE`，再检查客户端的 `stream_idle_timeout_ms`。

### URL 子路径部署

源码构建可通过 `CPR_WEB_BASE_PATH` 指定前端部署前缀，默认值为 `/`。
管理端请求和生成的客户端地址沿用同一前缀，前缀以 `/` 开头和结尾，例如部署到 `https://example.com/proxy/`：

```bash
CPR_IMAGE=codex-proxy-rs:subpath CPR_WEB_BASE_PATH=/proxy/ \
  docker compose -f deploy/compose.yaml build codex-proxy-rs
```

直接构建前端时，Vite 默认值为 `/`；公开示例保存在 `frontend/.env.example`。
在不纳入 Git 的 `frontend/.env.local` 中配置以下内容，再执行 `pnpm --dir frontend build`：

```dotenv
CPR_WEB_BASE_PATH=/proxy/
```

进程环境中的同名变量优先于 env 文件，Docker 构建使用上方 Compose 构建参数。
路径在构建时确定，修改运行时环境变量或只转发路径不会改变已发布镜像中的前端资源。

后端仍按根路径提供服务，反向代理需要剥除请求前缀，并为登录和刷新 Cookie 的 `Path`、
站内根相对 `Location` 补回前缀，保证 Realtime 客户端沿返回地址连接和挂断。
以下 Caddy 示例适用于 Caddy 在宿主机、应用使用默认本机端口的部署：

```caddyfile
example.com {
    redir /proxy /proxy/ 308

    handle_path /proxy/* {
        reverse_proxy 127.0.0.1:8080 {
            header_down Set-Cookie "(?i)(;[[:space:]]*Path=)/([^;]*)" "${1}/proxy/${2}"
            # 仅改写站内根相对路径，保留外部 URL
            header_down Location "^/([^/].*)?$" "/proxy/${1}"
            flush_interval -1
        }
    }
}
```

Caddy 与应用同在容器网络时，将回源地址改为 `codex-proxy-rs:8080`。
合并到已有站点时，将子路径处理放在兜底路由之前，保留浏览器的 `Origin` 和鉴权头。
管理入口为 `/proxy/`，模型客户端使用 `/proxy/v1`。

子路径部署需要使用同一前缀构建并验证对应镜像；升级按本仓库的验证部署流程执行，不可换用根路径构建产物。
验收时检查子页面刷新、登录续期、头像资源、SSE 与 WebSocket，并保留默认根路径部署的验证。

## 客户端配置

在管理端创建客户端密钥，打开「使用密钥」，按操作系统复制 `config.toml` 和 `auth.json`，
或通过 CCSwitch 导入。已有文件先备份，合并后完全退出并重启 Codex。

Linux/macOS 默认目录为 `~/.codex/`，Windows 为 `%USERPROFILE%\.codex\`；
设置过 `CODEX_HOME` 时以该目录为准。Provider 设置应写入用户配置，不要只写到项目目录。
配置层级见 [官方配置参考](https://learn.chatgpt.com/docs/config-file/config-reference)。

### config.toml

以下示例与当前管理端模板的配置项一致。替换地址和密钥，模型可改成该密钥有权限使用的模型：

```toml
model_provider = "OpenAI"
model = "gpt-5.6-terra"
review_model = "gpt-5.6-terra"
model_reasoning_effort = "max"
service_tier = "default"

[model_providers.OpenAI]
name = "OpenAI"
base_url = "http://127.0.0.1:8080/v1"
wire_api = "responses"
supports_websockets = false
requires_openai_auth = false
# 填写代理密钥，真实账号由服务端管理。
experimental_bearer_token = "<client-api-key>"

[model_providers.OpenAI.capabilities]
remote_compaction = "v2"

[model_providers.OpenAI.http_headers]
# 供客户端识别服务端托管认证，本身不是密钥。
X-OpenAI-Actor-Authorization = "proxy-managed"

[features]
image_generation = true
goals = true
```

`OpenAI` 是自定义 Provider ID，大小写要与 `model_provider` 一致。合并配置时修改已有表，
不要重复添加 `[features]` 或 Provider 表。更换模型时也要检查其支持的推理强度。
密钥以明文保存，文件仅供本人读取，不要提交到 Git。

### auth.json

```json
{
  "OPENAI_API_KEY": "<client-api-key>"
}
```

这份文件可以保留，用于兼容已有客户端和 CCSwitch。新配置从 `experimental_bearer_token`
读取代理密钥，不会因为仅含 API Key 的 `auth.json` 存在而关闭生图。
真实 OpenAI OAuth 账号文件用于管理端账号导入，不要当作代理配置分发给客户端。

### 生图和 WebSocket

新模板已启用原生生图。Codex 可在任务需要图片时调用 `image_gen.imagegen`，
再通过代理的 Images 接口生成或编辑图片；也可以在需求中明确要求生成并使用图片。
需要支持该能力的客户端、支持图片输入的对话模型，以及有生图权限和额度的 OpenAI 账号。
代理不会增加上游权限，xAI 账号不能承接这些 Images 请求。

本项目已用 Codex CLI 0.153.4 验证过原生生图，这不是最低支持版本声明。
生图不要求开启 WebSocket。要启用客户端 WebSocket，把当前 Provider 的
`supports_websockets` 改为 `true`，并检查反向代理是否允许 Upgrade。

客户端到代理、代理到上游是两段独立连接。客户端关闭 WebSocket 后，
服务端仍可能用 WebSocket 访问上游；客户端开关不控制服务端连接池和 HTTP 回退策略。

### Sound 和视频工具

只配置模型 Provider 不会自动连接媒体 MCP。按需为客户端单独配置服务，在启动环境提供
Client Key 对应的 `CPR_KEY`，将示例域名替换为实际 HTTPS 网关，再重启客户端。

```toml
[mcp_servers.cpr]
url = "https://gateway.example.invalid/v1/openai/backend-api/ps/mcp"
bearer_token_env_var = "CPR_KEY"
```

在 `/mcp` 查看工具。[Sound](../docs/api.md#sound-声音生成) 需要有权限的付费 OAuth 账号，
生成结果可能保存在上游账号。文件上传见[视频直传与读取](../docs/api.md#视频直传与读取)。
无模型的 MCP 工具不受模型黑白名单限制，请在分组的 OpenAI 设置中单独控制
[声音生成和视频理解](../docs/api.md#分组功能权限)。使用 Live 时，提供语音账号的启用分组须同时允许
通话和实际语音模型，账号自身的模型限制仍然生效。

**升级前检查绑定多个分组的 Key。** 任一组关闭某项功能不再限制其他组，停用组也不再否决。
若要整把 Key 禁用某项功能，请在所有绑定组中关闭。需要 FedRAMP 路由的旧版 PAT 须重新导入验证。

### 旧版配置

仅含代理密钥的 `auth.json` 配合 `requires_openai_auth = true` 仍可用于已有请求，
但 API Key 登录本身不会启用原生生图。需要生图时换用上述 Provider 配置。

以已核验的 Codex 0.153.4 为准，管理端已移除以下旧字段：

| 字段 | 处理 |
| --- | --- |
| 顶层 `disable_response_storage` | 无有效配置定义，删除 |
| 顶层 `network_access = "enabled"` | 无有效配置定义，删除；不是客户端 API 的联网开关 |
| `features.responses_websockets_v2` | 已标记移除，使用 Provider 的 `supports_websockets` |

`image_generation` 和 `goals` 仍有效。不要为了接入代理，顺带扩大命令沙箱的联网或文件权限。

### 登录与生图排查

- 仍提示登录：确认实际读取的用户配置目录、选中的 Provider 和客户端版本，再完全退出重启。
  新 Provider 使用 `requires_openai_auth = false`，不依赖本地 ChatGPT 登录。
- 没有生图工具：检查配置是否被覆盖、Actor 标记是否保留、模型是否支持图片输入。
  官方客户端还会检查缓存登录状态；已核验版本在本地账号为 Free 时会隐藏生图。
  先备份并区分本地真实账号文件与代理密钥文件，不要直接删除全部登录状态。
- 已调用生图但失败：查看服务端账号的凭据、权限、额度和请求错误，不能只凭文本对话成功判断。
- `401`：检查代理密钥是否正确、是否启用；Actor 标记不能代替密钥。
- `400` 且错误码为 `client_version_too_old`：更新客户端至要求的最低版本或更高版本。
- `400` 且错误码为 `client_version_unavailable`：检查客户端和反向代理是否正确传递 `User-Agent` 与 `version`。
- `429`：在错误列表选全部平台，清空账号筛选，按 Key 名称和时间定位。Key 排队超时为
  `key_concurrency_queue_timeout`，没有上游状态和账号。也可用 `requestId` 和
  `clientStatusCode=429` 查询运维错误接口。
- 地址包含 `5173/dev/v1`：这是开发代理地址，依赖 Vite 服务。日常使用改成后端或 HTTPS 地址；
  验证 WebSocket 时直接连接后端，当前 Vite 代理未显式开启 WebSocket 转发。

其他客户端使用 Responses API、`/v1` Base URL 和代理密钥即可，不需要 Actor 标记。
管理端生成的 Codex 配置同时包含指向同一网关的 `model_catalog_url` 和
`experimental_realtime_ws_base_url`。修改网关地址时同步检查模型目录和 Live 语音地址，
避免正文、模型列表与语音请求指向不同服务。

路由与请求格式见 [API 参考](../docs/api.md#3-openai-数据面与模型目录)。

Responses 通过上游 HTTP/SSE 请求时，每次尝试的连接、上传、等待响应头及读取错误正文共用
300 秒。收到成功响应头后单独按 300 秒空闲超时计时，持续输出可以超过五分钟。

### 三平台配置与 Key 有效期

密钥列表的「使用密钥」可选择 Codex、Grok Build 或 Antigravity，再按系统复制对应配置。
Codex 使用 `/v1` 和 `config.toml`、`auth.json`；Grok Build 使用 `/v1` 和 `.grok/config.toml`；
Antigravity 使用服务根地址和 `.gemini/config/config.json`，协议为 `genai`。
部署有路径前缀时保留前缀。WS 开关只适用于 Codex 客户端，不控制服务端上游连接池。
「导入客户端」同样按所选平台生成 CC Switch 链接；本仓库未提供独立 Key 用量入口，导入不启用用量查询。

创建或编辑下游 Key 时可设置成对的生效/到期时间，界面按浏览器本地时间输入，精确到秒。
7 天、30 天从今天零点按本地日历计算；「长期有效」同时清空两个边界。
到期只拒绝新请求，已开始的请求仍完成；已有 WebSocket 的下一次请求也会重新鉴权。
重置预算不会修改有效期：日额度立即重新计 24 小时，周额度计 168 小时。

代理行菜单的「自定义测试」可保存共享 HTTPS 目标并测试，最多同时测两条所选代理。
HTTP 403 等结果表示已取得目标响应，不代表目标授权成功；测试不改代理出口设置或常规连通性记录。


## 优雅关停

收到停止信号后，应用进入排空状态，`/readyz` 和新业务请求返回 `503`，等待存量请求期间保留探针。
整个 drain 共享一个从停止信号
起算的绝对截止点（`host.drain_timeout_seconds`，默认 30 秒），逾期放弃等待，存量连接随
进程退出终止。连接等待结束后，Core 拒绝新执行并取消剩余模型请求。请求收尾与后台 worker
共用 `host.worker_shutdown_timeout_seconds`（默认 30 秒），与前一段预算按最坏情况串联。
请求收尾最多使用 2 秒且不超过后台预算的一半，期间保持写队列和托管出口可用，以便提交
终态、费用和并发释放。所有执行释放或请求收尾超时后，后台 worker 使用剩余时间排空队列并清理资源。
其中请求与运维记录的写入队列最多排空 2 秒，正在等待名额或执行的写入也计入这段时间，不另行重试。

出现「请求收尾超时」时仍可能有写入未交接；出现「后台任务收尾超时，强制终止」时检查
`worker` 字段。交给队列不等于已经落库。数据库持续失败、耗尽预算或强制退出都可能丢失
内存中的费用或观测，重启不会重放这些队列。

Compose 的 `stop_grace_period` 为 75 秒，覆盖默认 30 秒 HTTP drain、30 秒 worker 收尾和额外调度
余量。若调大任一应用超时，也必须把 `stop_grace_period` 调到大于两段超时之和；否则 Docker 会在
宽限期结束时 SIGKILL。

## 本地开发

本地开发需要克隆源码仓库，以下命令从仓库根目录执行。PostgreSQL 和 Redis 可继续由 Compose 启动：

```bash
docker compose -f deploy/compose.yaml up -d postgres redis
cd backend
cargo run --config apps/gateway/jemalloc.toml -p codex-proxy-rs
```

后端会从当前目录向上查找 `deploy/config.yaml`。`host.runtime_data_dir` 是运行数据的统一根目录，
相对数据和日志目录均以该配置文件所在目录解析；Compose 把监听地址和数据库、Redis 地址固定
覆盖为容器内部服务名，并把前端静态目录指向容器内构建产物。PG/Redis 集成测试所需的
`CPR_TEST_DATABASE_URL` / `CPR_TEST_REDIS_URL` 约定见
[迁移文档](../backend/migrations/README.md)。

启动加载器兼容并忽略已废弃的 `openai.tls`、`openai.fingerprint` 和
`host.logging.file.max_files`，只打印字段路径，不打印其值。忽略旧字段不会重新启用旧 TLS
或指纹模式。其他未知字段、拼写错误和错误类型仍拒绝启动；缺少必填项时给出字段路径。
`openai.wire_profile.location` 仍是有效的地区回退配置，不属于忽略名单。

## 持久化与备份

Compose 使用以下绑定目录：

- `.runtime/data` → OpenAI 会话锚点密钥、更新状态、临时更新目录与备份暂存区
- `.runtime/logs` → 应用文件日志
- `.runtime/postgres` → PostgreSQL
- `.runtime/redis` → Redis AOF

普通 `docker compose down` 不会删除这些目录。删除 `.runtime` 会永久清除本地状态。

PostgreSQL 是账号、Client Key、运行设置、请求记录与审计的权威存储；账号 credential 当前按
Provider schema 以明文 JSON 保存于 PostgreSQL。Redis 只保存可重建、可过期的协调状态，例如
会话亲和、lease、cooldown、OAuth pending flow 与套餐模型目录 cache。
Redis 还会短期保存 OpenAI 账号的 Cloudflare Cookie。请按敏感数据保护 Redis 访问、持久化文件与备份。
过期后由后续上游响应重新建立，不从 PostgreSQL 回填。

OpenAI 主动额度重置卡及其消费结果由上游持有，不写入 PostgreSQL/Redis，也不属于本地备份内容；
管理端只在当前浏览器会话中保留最近一次查询结果。

数据库可用管理端的 S3/R2 逻辑备份，或停库后备份 `.runtime/postgres`。
不要在 PostgreSQL 写入期间直接复制数据目录作为一致性备份。要保留 OAuth 的 AT/RT 恢复记录，需保持
`host.logging.oauth_recovery: true` 并备份 `.runtime/logs`；恢复记录位于独立文件集，与普通日志使用同一
运行日志清理策略。若希望保留短期 Redis 状态和会话锚点，也同时备份 `.runtime/redis` 与
`.runtime/data`。

文件日志由管理端「日志清理」中的运行日志策略统一管理，**没有文件数量淘汰上限**。
`host.logging.file.retention_days` 和 `host.logging.request_dump_retention_days` 兼容旧配置，
仍要求正整数（缺省 7 和 1），不单独触发清理，也不为请求报文提供独立的最短保留期。

文件名统一为 `codex-proxy-rs-<类别>.YYYY-MM-DD[.N].log[.gz]`，类别分别为
`application`、`oauth-recovery`、`request-dump`。专用 tracing target 为 `oauth_recovery` 和
`request_dump`；普通日志保留各 Rust 模块的 target，便于按模块过滤。
程序只管理上述规范名称的日志，旧命名文件由运维手动清理。
手动或定时任务按固定截止时间清理已归档的 `.log.gz`，要求文件名日期不晚于部署时区的截止日，
且文件修改时间早于截止时刻。当前 `.log`、待压缩分片和临时文件不在删除范围内。
`max_file_size_mb` 仅决定分片大小（默认 20 MiB），不决定保存时长，单条大记录不会被截断。
关闭的分片压缩为 `.log.gz`；成功压缩、同步并发布归档后才删除原文件，保留原修改时间。
启动和轮转不会代替管理端执行过期清理。检索时须同时读取 `.log` 与 `.log.gz`。

升级旧配置时删除 `host.logging.file.max_files`；该字段已移除，旧配置会校验失败而不会继续按数量删日志。
报文开关仍为 `host.logging.request_dump`，默认关闭；开启时原始报文按块完整写入独立文件，
数据库请求诊断仍是有界摘要，不能用摘要事件数代替全量报文完整性。
`host.logging.request_dump_ingress` 默认开启，从属于 `request_dump`。关闭后跳过 HTTP 入口
转储，保留模型、上游转储及独立授权采集；单独开启此项不会启用报文转储。

`host.logging.file.async_compression` 默认关闭，开启后各通道独立异步归档。写线程切换分片后继续写入，
重启时补处理已关闭分片。积压的 `.log` 占用额外空间，正常退出等待归档完成。不同实例使用独立目录。
`host.logging.file.async_rotation` 默认关闭，只能与异步压缩同时开启。启用后由后台同步关闭的
分片，减少轮转阻塞，但会扩大异常断电时可能丢失的数据窗口。管理员可通过
`GET /api/admin/system/logging` 查看各通道的队列压力、拒收及同步耗时。

普通日志、恢复日志和请求转储各有独立的非阻塞队列，共用 `host.logging.file` 设置，重启生效。
`queue_capacity` 默认 4096 条，`queue_size_mb` 默认 64 MiB，均为正整数，包含在写记录。
任一额度不足时拒收，WARN/ERROR 另有 512 条、8 MiB 预留。扩大队列会增加内存上限。
正常退出会排空已接收队列并同步文件。`file_logging` 健康探针在拒收或写入/同步失败后
报告 `Unhealthy`，本次进程内恢复写入也不会清除已有缺口；归档维护失败报告 `Degraded`。
这不是断电、强杀或磁盘故障下的零丢失承诺；已删除的历史文件也不能靠升级恢复。
容量不足时不会提前删除保留窗口内日志，必须根据完整日期的压缩后实际用量规划空间，并监控磁盘余量和
健康探针。Docker stdout 的独立轮转不承担应用文件日志的完整保留承诺。

完整运行时、Provider、revision 与恢复边界见 [架构文档](../docs/architecture.md)。

## 密码语义

- `admin.default_password` 只在首次创建管理员时使用。
- PostgreSQL 官方镜像只在空数据目录初始化时使用 `database.password`。
- Redis 在每次容器创建时使用 `redis.password`。

已有 PostgreSQL 数据目录后，直接修改 `database.password` 不会修改数据库用户密码，只会导致
应用无法连接。轮换时必须先在 PostgreSQL 中修改用户密码，再同步更新 `config.yaml`。Redis
密码变更后需要用新配置重新创建 Redis 和应用容器，不需要删除 Redis 数据目录。
安排维护窗口，避免应用和 Redis 在过渡期间使用不同密码。

## 镜像升级与源码构建

### 应用空闲内存回收

Linux x86_64 和 aarch64 网关使用 jemalloc，不需要 `LD_PRELOAD`。其他平台沿用系统分配器。
GNU 镜像和独立二进制共用[编译配置](../backend/apps/gateway/jemalloc.toml)；
直接用 Cargo 编译时也要传入上面的 `--config`，省略则使用 jemalloc 自身默认值。

默认 `narenas:4` 限制自动分配的 arena 数量，`background_thread:true` 启用后台回收，
`dirty_decay_ms:50,muzzy_decay_ms:50` 控制两类空闲页的渐进回收，`thp:never` 只影响分配器管理的数据映射。
如需调整，在启动进程前通过环境变量 `_RJEM_MALLOC_CONF` 覆盖相应项，移除覆盖并重启即恢复编译默认值。
它不是管理端热更新项，也不设置内存上限。对比时统一请求大小、并发和停流后的采样时间，
同时观察匿名内存、RSS、CPU 及请求延迟。仍在使用的缓冲不会被回收。

### 默认发布平台

当前默认只发布 **Linux AMD64（x86_64）**：包括 Rust 程序
`codex-proxy-rs`、带前端的 Linux AMD64 安装包和 `linux/amd64` Docker 镜像。
适用于 x86_64 Linux 服务器；操作系统名称不是 CPU 架构，
新服务器部署前先运行 `uname -sm` 核对，ARM64 机器不能直接使用该原生程序。

唯一生效的平台清单是 `release/platforms.yaml`。不再默认生成 Linux ARM64
和 macOS ARM64 产物，但不删除它们的源码兼容能力，也不影响本地开发。
前端构建、后端测试、安全检查、镜像验证及签名继续保留。
此调整不改变已经运行的容器、历史发布包、账号数据或运行配置。

以后需要恢复其他平台，在 `platforms` 列表下追加需要的条目：

```yaml
  - os: linux
    arch: arm64
    runner: ubuntu-24.04-arm
    target: aarch64-unknown-linux-gnu
    binary: codex-proxy-rs
    archive: tar.gz
    docker: true
    dockerPlatform: linux/arm64

  - os: darwin
    arch: arm64
    runner: macos-15
    target: aarch64-apple-darwin
    binary: codex-proxy-rs
    archive: tar.gz

  - os: darwin
    arch: amd64
    runner: macos-15-intel
    target: x86_64-apple-darwin
    binary: codex-proxy-rs
    archive: tar.gz
```

这些是恢复配置示例，不是第二份生效清单。新增前应重新核对 runner、Rust target
与原生依赖，执行 `ruby release/tests/platforms_test.rb` 和工作流检查，再按发布流程
构建、测试新版本；不移动历史标签或覆盖历史发布包。只恢复 Linux ARM64 时，
macOS 构建仍会跳过；恢复 macOS 后其任务自动启用。

发布工作流在展开矩阵前跳过没有目标的非 Docker 构建任务，打包只接受预期跳过；
有目标的任务失败、取消或意外跳过时不得发布。不应通过删除质量门禁来减少耗时。

### 升级步骤

> [!WARNING]
> 以下命令只适用于同一大版本内的升级，不支持跨大版本在线升级。跨大版本请使用全新的
> `.runtime/` 数据目录重新部署，并重新导入或重新授权 Provider 账号与客户端 Key。

Docker 安装从安装目录拉取发布镜像并重建应用容器：

```bash
docker compose -f deploy/compose.yaml pull codex-proxy-rs
docker compose -f deploy/compose.yaml up -d --no-build --wait codex-proxy-rs
```

源码构建需要克隆源码仓库并准备配置与数据目录，以下命令从仓库根目录执行：

```bash
docker compose -f deploy/compose.yaml build codex-proxy-rs
docker compose -f deploy/compose.yaml up -d --no-build --wait
```

需要跨临时 BuildKit builder 保留源码编译缓存时，可使用下面的可选构建入口；它只构建镜像，
不启动服务。缓存导出沿用官方 tar 流方案，校验 crate 和 rlib 后才替换旧缓存；失败不会覆盖
有效旧缓存。日常 CI/Release 仍直接挂载 Cargo 缓存，不额外复制一次。未承诺此可选路径更快。

```bash
bash release/build_source_image.sh my-builder /tmp/cpr-buildkit-cache amd64 newcpr:local
```

仓库维护者发布新版本时必须从干净且已同步上游的分支运行：

```bash
release/publish X.Y.Z
```

将 `X.Y.Z` 替换为待发布版本。脚本需要 Git、Ruby 和已登录的 GitHub CLI，
负责更新 `release/version.yaml`、创建版本提交和带注释 tag，并原子推送分支与 tag。
它不会登录任何服务器，也不会拉取镜像或调用管理端在线更新。

源码提交、仓库发版和运行实例升级是三种独立状态：本地 commit 不等于 Release，Release/tag 和镜像
已生成也不等于实例已升级。判断某项修复是否在线前，应先通过管理端版本接口或容器 image digest
确认运行实例的实际 revision；实例只有在执行上面的 Compose pull/up，或成功完成管理端在线更新后
才会改变。

构建元数据仍可作为一次性进程环境传入，不需要 `.env` 文件：

```bash
CPR_VERSION="$(ruby -ryaml -e 'puts YAML.load_file("release/version.yaml").fetch("version").delete_prefix("v")')" \
CPR_GIT_SHA="$(git rev-parse HEAD)" \
CPR_BUILD_TIME="$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
docker compose -f deploy/compose.yaml build codex-proxy-rs
```

### 管理端在线更新

Compose 已显式装配正式发布构建所需的运行参数：

- `CPR_UPDATE_REPOSITORY`：只接受 `owner/repository`；默认 `Heykode/newcpr`。
- `CPR_GITHUB_API_BASE`：正式环境必须为 `https://api.github.com/repos`。
- `CPR_UPDATE_CHANNEL`：`stable` 会拒绝 prerelease。
- `CPR_UPDATE_EXE_PATH`、`CPR_WEB_DIST_DIR`：分别指向容器内二进制和前端静态目录。
- 更新临时目录、状态文件和锁文件默认由 `host.runtime_data_dir` 派生；
  `CPR_UPDATE_TEMP_DIR`、`CPR_UPDATE_STATE_FILE`、`CPR_UPDATE_LOCK_FILE` 仅用于显式覆盖。
- `CPR_ENABLE_SELF_RESTART=true`：允许管理端确认后手动重启，也用于更新或回滚后的重启；Docker 进程退出后由
  Compose 的 `restart: unless-stopped` 拉起新进程。

Release 必须提供当前 OS/架构的 `codex-proxy-rs_<version>_<os>_<arch>.tar.gz` 与
`checksums.txt`。服务会在替换前再次查询远端最新版本，校验下载 host、声明大小、SHA-256 和
归档路径，并在替换前进行[数据库只读预检](../docs/architecture.md#在线升级预检)。
缺少迁移清单的旧包、历史冲突、无法识别的结构差异或预检超时都会停止更新，保留现有程序和备份。
不要手改迁移记录或校验和。二进制或静态资源任一替换失败时恢复旧文件。
成功后的旧二进制和旧静态目录分别保留为 `*.backup`，管理端 rollback 会交换当前文件与这份备份，
不会撤销已提交的数据库迁移。更新状态和跨进程锁可在以下位置排查：

```text
.runtime/data/update-state.json
.runtime/data/update.lock
.runtime/data/update-tmp/
```

## 备份与恢复

### 备份内容与限制

管理端新建备份采用流式压缩的 `.sql.gz` 业务归档，保留业务配置、账号身份、
额度账务和全局小时用量，不含请求明细、详细错误采集及审计日志。
完整范围、统计精度和新旧格式兼容见 [业务备份说明](../docs/business-backup.md)。

- 运行时镜像的 `pg_dump`/`pg_restore` 在构建期从与 compose 服务端同一固定
  `postgres:18-bookworm` 镜像（`Dockerfile` 的 `POSTGRES_IMAGE`）COPY 到
  `/usr/lib/postgresql/18/bin` 并加入容器 PATH，版本与服务端严格一致；运行时只从
  Debian 官方源补 `libpq5` 依赖，不引入第三方 APT 源，也不依赖运行时动态安装。
- 备份暂存目录为 `host.runtime_data_dir/backup-staging`；Compose 默认对应
  `/app/.runtime/data/backup-staging`，由 `.runtime/data` 卷持久化，权限 `0700`（仅 `cpr`
  用户可读写）。部署卷至少预留一个最大数据库归档的空间。
- OAuth 恢复记录通道使用 `oauth_recovery` 结构化日志事件；当前 OpenAI Provider 每次成功取得
  AT（以及存在时的 RT）后，都会在账号资料补全、过期时间计算和数据库写入前写入独立的
  `codex-proxy-rs-oauth-recovery.YYYY-MM-DD[.N].log` 文件集。事件含原始 AT/RT，并以 `provider`
  字段标记来源，与普通日志一样按日、按大小分割，按 `retention_days` 保留完整日期。
  `host.logging.oauth_recovery` 默认关闭，显式开启后才写独立文件，与普通文件日志开关分别控制。
  开启时不会被普通日志级别筛掉；关闭时不会写入普通文件或 stdout，即使 `RUST_LOG` 提高此 target 的级别。
  有界队列满时会等待写入，避免拥堵时静默丢记录。
  `.runtime/logs` 因此属于敏感数据，必须按现有普通日志的访问控制和加密备份策略处理。
- S3/R2 存储、Cron 计划、保留策略与备份记录都保存在 PostgreSQL（`backup_settings` /
  `backup_records`），备份记录行在删除成功后硬删除，操作历史进入 `admin_audit_events`。
- 手工备份的 `expiresInDays` 在创建时生成独立 `expires_at`；计划备份按当前 `retentionDays` 生成
  `expires_at`，并同时受 `retentionCount` 清理规则约束。到期只进入删除流程，不构成在线恢复点。

### 人工恢复数据库

新业务归档使用匹配版本的 PostgreSQL 客户端恢复到空目标库：

```bash
set -o pipefail
gzip -dc backup.sql.gz | psql -X --single-transaction --set=ON_ERROR_STOP=1 --password \
  --dbname='postgresql://restore_user@127.0.0.1:5432/restore_db'
```

升级前生成的 custom 格式 `.dump` 仍使用原命令：

```bash
pg_restore --no-owner --no-privileges --password \
  --dbname='postgresql://restore_user@127.0.0.1:5432/restore_db' backup.dump
```

示例中的账号、空目标库和归档路径需按实际情况替换，密码由命令交互输入。

恢复期间与恢复后的边界见 [架构文档](../docs/architecture.md#11-生命周期安全与恢复)。
当前没有在线恢复 API，也没有供部署者直接启用的“维护模式”开关：

1. 先备份现有数据库，并停止应用；在独立的空数据库中恢复归档，检查数据和迁移版本。
2. 应用保持停止，离线核对备份设置与记录。禁用快照中的旧计划，处理非终态记录
   （`queued/dumping/uploading/deleting`）、旧调度游标和到期清理条件，再决定哪些记录保留。
3. 确认不会误执行旧任务或删除恢复前的远端对象后，再启动应用；重新测试 S3 连接并设置计划。

只关闭计划备份不会停止 Worker 的任务恢复和到期删除。无法确认这些记录的影响时，
不要把恢复后的数据库直接接入运行中的应用。具体处理应根据目标库数据制定，不提供清空生产记录的通用命令。


### v3.42.0 合入后的升级边界

本轮新增迁移0086，必须使用包含迁移的升级计划，不走拒绝数据库变更的快速镜像切换路径。旧迁移不改编号或 checksum。升级前保留数据库与配置备份；迁移后不自动回滚旧镜像。

迁移新增默认关闭的账号点数开关，将 Key 的旧安装 ID 配置改为身份种子，并把 Key/账号等待字段改名、秒数限制到1..120。旧 Key 的上游有效身份会重新派生；账号设备、凭据、出口和账号 ID 保留。关闭新功能不能替代数据库降级。

发布索引使用 `published-channels.rb check VERSION` → 发布资产 → `publish VERSION`：先验证公开资产完整，再更新 main 的 `release/version.yaml` 中 `published` 通道。NewCPR 的受保护主线使用 `PUBLISHED_CHANNELS_CHECKED_MAIN=true`：从精确 main 提交建立临时索引分支，按文件 SHA 写入，显式触发现有 Security Scan 的 `privacy_only`，等待该候选提交检查成功，再以非强制快进更新 main。检查失败、超时或 main 并发前进均停止，保留候选供检查；不会关闭分支保护。只有发布和索引恢复 job 增加所需 `actions: write`。并发冲突失败后重新读取并恢复，不能覆盖其他通道。索引恢复使用 release workflow 的 `index_only` 和原已公开 tag，重验完整资产后推进，不重建或覆盖已发布包。普通部署标签不自动进入发布通道；空通道表返回“尚未发布”。发布和恢复共用仓库发布锁。本次代码合入本身不发布版本或切换生产服务。

正式版、Alpha/Beta/RC 发布从 `main` 发起；Exp 从 `experimental/<purpose>` 发起。
版本不接受 build metadata，工作流核对 `v<version>` 标签提交是触发分支提交的祖先后再构建。
已公开稳定版的 latest 提升失败时，可在 release 工作流使用 `recover_latest` 和原标签：
先重验公开附件、版本镜像与 `sha-<commit>` 镜像摘要一致，再幂等恢复 GitHub/Docker latest，
最后推进发布通道索引；发现已有更高版本不会回退。它不重建制品，也不等同于生产部署。

系统更新的“通道最新”显示所选通道实际已发布版本；即使低于当前版本也保留显示，但不允许降级。
无法取得可信通道结果时该字段为空，不能用当前版本冒充远端版本。


### v3.42.1 队列与接入修复升级

已完成 v3.42.0 迁移的实例升级至 v3.42.1 没有新增数据库迁移，使用普通已验证镜像部署，无需 `--migration-plan`。仍需核对运行版本、源码提交、健康与出口，并保持实例既有 IPv6 禁用策略。用户明确要求免备份时使用 `--skip-backup`，只切换应用，保留受保护服务及旧镜像。

实际队满和等待超时现在分别交付 HTTP 429 的 `concurrency_queue_full`、`concurrency_queue_timeout`，下游监控应按错误原因区分，不能继续统一记为账号池不可用。严格子线程等待根绑定与 FIFO 机制保留；有空闲执行槽不代表没有排队，升级也不会自动开启排队重选。完整更新及验证边界见 [版本说明](../release/notes.md#v3421)。

### v3.42.2 账号分组布局修复

本版包含 v3.42.1 的全部修复，并恢复账号分组文字标签原有的桌面与手机布局。从 v3.42.0 或 v3.42.1 升级均没有新增数据库迁移，沿用上述普通已验证镜像流程与实例网络策略。版本标签、实际镜像源码和健康检查须分别核对；完整更新见 [版本说明](../release/notes.md#v3422)。

### 发行提交名称

`release/publish` 备版提交使用 `chore: bump version to <version>`；发布通道推进使用
`chore(release): update release channels to <version>`。恢复同版本发行前同时检查旧标题
`chore(release): prepare v<version>` 和 `chore(release): v<version>`，即使 tag 已被删除也不能
重复生成备版提交。没有通道变化时不新增通道提交；实际发行和部署继续遵守既有制品证据流程。

## 部署默认出站代理

没有业务显式代理或 IPv6 源地址路由时，HTTP/WS 及版本下载统一读取网关进程的
`HTTP_PROXY` / `HTTPS_PROXY`，其次 `ALL_PROXY`，并应用 `NO_PROXY`（含对应小写变量）。
WS/WSS 分别匹配 HTTP/HTTPS；显式代理优先，不受 `NO_PROXY` 绕过。没有适用代理时直连，
代理连接失败不静默换出口。环境首次读取后缓存，调整后须按既有部署流程重启；本段不授权修改生产配置。
账号页“部署默认出口”测试会跟随这些配置；设置中的服务器直连探测仍只测直连。

### PWA 标题栏

支持窗口控件覆盖层的 Chrome/Edge 安装窗口可隐藏系统应用标题，通过顶部空白区域拖动。
正文、手机侧栏和通知避开标题栏，窗口缩放后重新计算高度；普通浏览器标签页不留标题栏空白。
该功能要求浏览器支持，不改变现有登录和联网要求。

### v3.54.1 基础镜像模板

本版同步官方 PostgreSQL 18.7 与 Redis 8.10.3 对应的固定镜像摘要，应用构建中的
PostgreSQL 备份客户端与 Compose、CI 的 PostgreSQL 来源一致。从 v3.54.0 升级无新增 SQL 迁移。
这些是仓库模板与构建环境的更新，不表示生产数据库或 Redis 已升级。现有实例的基础服务
仍由受保护服务规则管理，应用部署不得顺带重建；基础服务升级需要单独计划和授权。

在线重启前会提示在途请求可能中断；同版本重启也须确认新进程 instanceId 后才刷新页面。收尾超过预算时，以日志「后台任务收尾超时，强制终止」的 worker 字段定位任务。该按钮不替代经校验的镜像部署流程。
