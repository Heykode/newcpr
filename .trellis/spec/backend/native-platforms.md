# 原生多平台合同

适用内置OpenAI、xAI与Antigravity；共享合并规则见`docs/upstream-integration-checklist.md`。
插件产品、上游API Key账号与主动互联转发不属于已接入能力。

## 平台与请求

- Antigravity使用Google OAuth/PKCE，凭据提交仍使用本地账号身份、revision及Store事务；真实目录决定模型可用性，价格表不创建可用模型。
- Antigravity OAuth 注册由部署配置提供，不能将客户端注册值写入源码或测试。未配置时不能加载旧注册目录、领取账号任务、写退避或标记凭据失效；历史额度读取、其他平台启动与请求不依赖该注册。合成测试使用虚构注册值。
- GenAI模型列表、详情、generateContent、streamGenerateContent与countTokens使用原生权限与协议；Chat 使用原始协议参与路由，选中 AGY 后直接转换为 GenAI。AGY 拒绝原生 Responses 和 Messages。原生 GenAI 生成和计数仍前置平台提示词；普通 Chat 转换不前置画像系统提示词，独立搜索保留专用提示词。客户端系统指令、工具说明和元数据继续保留。搜索工具遵循原生 GenAI/Chat 的转换合同。
- 普通基础模型组请求先按思考档位解析实际型号，再核对账号/分组权限；显式型号保留。不支持的档位不能偷偷选择别的模型。例外仅为原生非流式独立搜索：唯一工具为 googleSearch/google_search 对象且未提供 thinkingConfig，可用同账号的任一获准具体成员证明分组资格，路由到目录声明且同账号/分组允许的搜索目标。混合工具、流式及显式 thinkingConfig 不走该例外；Provider 使用 Core 的 dedicated_web_search 标记，不根据工具重复猜测执行类型。
- Antigravity 的普通原生 Gemini 生成在已选型号 `gemini-*` 的最终出站副本中处理混合工具。同时含非空函数声明和 Google 搜索时，当次优先函数，只删除搜索字段及因此变空的工具对象。保留函数选择、签名、历史及其他工具；删除搜索后只剩函数时，才移除 `toolConfig` 的 `includeServerSideToolInvocations` 标记。工具与配置字段兼容驼峰和下划线。独立搜索、计数、直接 Chat、其他型号不进入此处理。参考 CPA `dbe641f2` 的 Responses 行为和 Sub2API `f53641e5` 的原生 Gemini 按字段处理；本地不整块丢弃工具，也不删除 `codeExecution`。
- 同一原生 Gemini 出站副本仅为函数 `parameters` 中缺失且可明确推导的对象/数组类型补 `OBJECT` / `ARRAY`，遍历属性、items 和联合分支。保留已有类型、联合分支、nullable、历史实参、默认值/示例及 JSON Schema 载体；冲突或重复关键字不猜测。采用工具子树局部字节插入，避免反复重编码完整请求。固定 CPA / Codex Plus Plus 来源、实际入口、保留差异与回归见 `docs/gemini-tool-schema-compatibility.md`。
- 原生 Claude 生成在相邻 model/user 轮次按工具名配对：同名各一个时沿用一侧已有 ID；同名并行且调用/结果数量相等、两侧全部缺 ID 时按同名出现顺序补稳定且避碰撞的 ID。数量不等、同名并行混有 ID、冲突或畸形不猜测关联；Chat、Gemini、搜索和计数不执行补齐。生成请求按目标家族剔除已确认属于另一家族的 thought 签名/正文，同家族及未知签名保留；响应签名不改写。字段编辑复用现有原始 JSON 处理，保留业务字段原字节及 mixed_tools 规则。
- 原始JSON校验后交付原始字节；SSE保留原始帧、独立usage和EOF。原生GenAI首帧前及帧间不插入网关SSE心跳，首帧前失败保留HTTP错误；其他协议保活与取消/结算仍由统一交付owner管理。
- GenAI 的 x-goog-api-key 只用于网关 Client Key 鉴权，不发往上游；诊断导出在纯文本、JSON 对象、头部二元组及 name/value 对象中均须脱敏，不能只更新文本正则。
- 管理固定账号探针可检查目录未收录型号；普通请求必须遵守账号目录和人工模型限制，两者不能共用绕过。

## 身份、隐私和调度

- 三平台后台操作读取全局画像，同轮冻结；全局选择透传时没有入站客户端，后台操作仍使用各自的默认协议画像。下游 Key 覆盖仅用于对应模型请求，未覆盖时继承全局；不迁移既有自定义环境与自动跟版配置。
- 仅显式透传时，OpenAI 可沿用 `User-Agent`、`originator`、`version`，xAI 可沿用 `User-Agent` 和 `x-grok-client-{identifier,version,mode}`，AGY 可沿用 `User-Agent` 和 `x-goog-api-client`。保留实际多值，缺失不补；认证、账号、安装身份、传输与出口仍归各自所有者。AGY 的 `systemPrompt` 独立于透传选择。
- OpenAI 解析器与前端选项共享 `recognizedUserAgentPrefixes`；完整自定义中的未知 UA 需配套 originator/Core version。仅 Key 可配置 `installationSeed`，独立和继承预览都需校验并保留该字段；禁止在全局预览或应用时接受 Key 专属字段。
- 保留持久设备、安装种子、账号出口和精确WS owner。OpenAI使用Redis等待；xAI/Antigravity使用进程内等待加Store原子准入。
- xAI/Antigravity 的普通请求在仅请求间隔未到时也进入既有账号队列；开关、人数和共享超时预算不变。每次唤醒重查账号资格，实际发送仍须通过 Store 原子并发与间隔准入。队首优先使用本轮 Store 对该账号返回的重试时间，否则按快照的间隔到期时间重查，范围 1–100ms。并发满且无提示时按 100ms 重查；非队首保持晋升通知及既有 500ms 重查。取消立即归还等待位置。
- 短间隔不使 Preferred 主绑定失格；Strict 普通根请求仅间隔阻塞时仍可选择其他 Ready 账号，并发满时按既有严格等待规则处理。required/native 固定归属不通过队列失败换号绕过；cooldown、失效、停用、模型及权限限制不进入普通容量等待。差异和验证见 `docs/native-request-interval-wait.md`。
- 三平台共享 strict/preferred 及 TTL；临时分流不抢占主绑定，原生续接优先。只有从未绑定的 WS 不发失效提示；已绑定 owner 释放须通知空闲下游。
- 仅当请求选择 OpenAI 时执行 Codex 身份与最低版本门禁。混合目录按平台过滤，长连接每轮重查。出站会话关联 `client_account` 默认按 Client Key 和本地账号隔离；显式 `client_key` 同 Key 换号沿用关联标识，不共享安装标识、设备、文件、连接或原生续接所有权。后台和 Live 保留安装作用域。
- 缓存偏好不代表真实会话；禁止迁移不能锁死纯缓存请求，指定账号诊断不建立或更新缓存偏好。显式会话和精确续接仍按归属策略处理。
- Antigravity 目录、额度及模型默认思考强度随账号取得。项目账号保留 Cloud Code 路由，无项目账号使用 AICode，不能借用其他账号的项目或许可。
- 新建工作区匿名化预设按项目化名、用户名、Git 远端、提交、变更状态、自动 Git 快照六步执行；独立 Git 预设只取后四步，保留路径。已保存规则按原步骤执行，不自动升级。编译结果冻结到请求快照，在原生 HTTP、WS 最终出站执行；禁用不执行。按账号/Key/会话隔离，换号/会话轮换别名。单条规则的所有副本与步骤原子提交；已识别快照损坏时整条跳过回滚或拒绝请求。
- HTTP 库升级后，隐私预览按原始字节接收 UTF-8 样本；未命中规则的 metadata 请求头不重新编码。命中后仍使用既有 ASCII JSON 编码，普通请求头替换继续执行 ASCII 校验，错误及 SkipRule 保留原值的行为一致。

## 设置、价目与只读共享

- settings_revision与全局config_revision分开；设置草稿CAS只受设置修改影响，事务与审计一起成功或回滚。
- 原生价目按Provider支持档位校验，默认/同步/覆盖有明确优先级；在请求计划冻结，未知价格不伪造金额。账单图片单价和倍率快照兼容旧数据；本地费用不是上游额度扣减证据。
- OAuth池只读共享必须由下游Key显式授权，默认关闭，继续受分组、模型和各共享项约束。不得暴露账号凭据或以共享权限启用主动转发。
- Antigravity近七日统计按部署时区当天及前六日；空用量保留窗口类型，与上游模型分组额度独立。
- Provider能力由后端声明；不支持的导出必须在读凭据前拒绝，未知平台身份覆盖包括显式null也拒绝。

## 验证

按固定官方提交维护文件差异账，复用有效范围内既有测试。隔离PG/Redis、真实loopback传输及浏览器分别记录；模拟协议通过不等于真实Google授权或付费上游验证。

## 每日排班与平台查询设置

- 排班使用部署时区，个人及所属分组班次取并集；没有任何班表的账号沿用既有调度，已加入但班次为空表示不在班。策略关闭时不限制调度；Keep 保留已有会话归属，Rebind 仍须遵守原生续接的固定账号边界。质量检测的管理探针不受排班阻挡。
- 排班配置随请求快照冻结，普通选择及容量等待在异步读后重新评估当前资格。提前下班只取各账号级周窗当日消耗的最大值，不计日窗、短窗和模型专属窗，不把缺失值当作耗尽。按部署时区零点清除当日消耗，保留上次读数；当日周重置不抵扣已用量，实际额度恢复仍须独立证据。无边界窗口按采集时刻计算有效期。专属桶、短窗和不完整刷新不得覆盖已有周读数，调度缓存与重读同口径。请求并发和每账号 WS opening 限额仍是独立规则。
- OpenAI 同长主副周窗分别累计，时长在前后快照中均唯一时可按时长承接换槽；旧整数读数仅用同一快照中可核实的原窗补足精度和周期。局部刷新保留缺报侧的排班基线与原有效期，不将旧窗口拼回排序、访问或展示。xAI 缺报周比例时沿用已确认的排班进度，明确的其他周期暂停使用该进度，直到取得有效周读数。余额不等于周用量。
- OpenAI 选号只允许 OAuth，申请租约前检查认证方式，保留模型和免费套餐限制。运行时读取和手动刷新须核对凭据与账号的认证方式。已退役的 SIWC 账号仅归档，不能回退为 OAuth。
- OpenAI 标准文件的 `authenticationKind` 和旧格式显式提供的 `authentication_kind` 只接受 `oauth`。第三方文件的 `type` 也可表示来源，不能一律当作认证字段。先筛平台，明确属于 OpenAI/Codex 的 `api_key`、`apikey`、`siwc` 记录须在刷新前拒绝，其他平台跳过；保留未声明认证方式的旧 OAuth 文件。
- Daybreak 已知档位在发布、客户端目录和实际选号时按目标模型、有效原生来源与密钥范围核对，别名不得扩权。管理端模型档位和账号汇总只采纳账号权限允许的原生 OAuth 模型，排除需上游密钥的模型和历史 Excel 路由，不隐藏原目录条目或改写目录下载。没有资格的显式档位不得改为标准档，未知扩展字段保留。
- 独立 Compact 保留模型范围检查；完整输入和工具历史不得因为清除顶层身份字段而被删改。强制 WS 链按凭据传输资格筛选，排队重查同样执行，不把纯 HTTP 账号视为可用 WS，亦不将可用纯 HTTP 池误报为整池额度耗尽。
- 内置平台凭据版本 2、文件版本 1 与待授权状态版本独立演进。保留旧文件导入；新文件中本地状态和重登资料不能污染严格凭据对象。升级冻结迁移只能追加，禁止旧进程跨凭据 schema 写入。
- 排班草稿查询不落库，更新沿 settings revision CAS，并和审计一起提交；冲突保留前端草稿。StoreBundle 必须注册实际 PostgreSQL 排班实现。
- `providerSettings` 省略平台时保留已有值，平台显式空对象使用其默认；只验证发生变化的平台配置。AGY 关闭后台查询后仍允许新增首查和手动刷新，令牌续期照常，不借续期偷偷触发目录查询。
- 导入及 OAuth 新完成通过 `created_ids` / `CredentialChange` 区分新增和更新；回执重放不重复查询。异步额度目标须以批量只读 scope 核对 Provider、认证方式及 `quota_refresh`，去重且不阻挡已保存账号的返回；停调度不阻断新增首查。
- AGY 额度与目录分别验证；额度格式失败可发布同次已验证的目录，旧额度不覆盖。OAuth catalog etag 标识注册来源，不是目录正文摘要。额度组合并使用观测版本 CAS，晚到全量结果保留较新的组拒绝事实。

## 模型组、搜索和额度活动

- 客户端菜单必须从 ExecutionService 的协议过滤目录取得授权画像；Codex 只显示 Responses 可执行模型，Anthropic 只显示 Messages 可执行模型。GenAI 的基础模型与 agent 菜单分别按真实成员及顺序投影。映射覆盖同名模型后不能保留旧画像。
- Chat 直接转 GenAI，使用公共 Chat 转换层；原生 GenAI 保留自身参数合同。AGY 原生 Responses/Messages 转换已随本轮批准的官方协议边界退役。
- 原生 GenAI/Chat 的搜索按目标协议工具、同账号及授权范围执行；已退役的 Responses 独立搜索转换不能作为当前可用入口。上游完整 JSON 转下游 SSE 不等于逐 Token 流。
- AGY 额度 worker 批读快照版本，仅为新版本分批读取额度文档。开启后台刷新时，健康快照满五分钟且观测后有成功生成则补查；已使用窗口重置两分钟后独立复查，不要求新生成。按实际采样时间去重，合并拒绝记录不当作重新采样。失败保留快照，已选中的到期窗口推迟五分钟重试。缺少匹配快照、整号耗尽到期仍独立处理。同一身份仅续期令牌时，PostgreSQL 保留快照并沿用原观测时间。
- Codex `reasoningPreset` 仅从当轮元数据读取 `ultra` / `persistent`，当前 WS 帧优先，子代理不继承。不从消息文本猜测，不改变请求强度、服务档位或续接基线。
- OpenAI `gpt-6.3-astra` 只内置标准及 Fast/Priority 的长短价，输入超过 272000 才用长价。缓存写入时长明细必须与汇总对账；独立写入价内置型号 12 小时双倍、30 分钟原价，纯自定义型号不继承倍率。音频同档同价可同步，异价或无效须平台明确允许只取文本价。
- AGY 主动额度查询写回时，Store 在锁定账号行后用新语句核对启用状态、凭据版本及有效代理 URL。冲突结果不落库，也不得恢复[业务代理变更事务](proxy-and-delivery-contracts.md#saved-proxy-enablement)已清除的快照和模型组限制。
- 同次目录确认额度组完整成员后保存bucket_models；未知保持未知，不从缺失数据推测0。
- AGY 各桶独立保存用量起点。首次满额、提前恢复满额和正常跨期分别按完整采样、恢复采样和已知重置点处理；连续满额或余额反馈不重复截断，过期窗口不附加旧 Token。
- 模型组拒绝随快照保存最晚截止时间，整号耗尽按最早可恢复组判定。只有允许反馈的指定账号诊断正常完成生成，且未启用或返回点数，才能解除发出前同组已有拒绝。计数、搜索、普通生成和较新的拒绝不适用。

## 账号目录的名称与套餐排序

- `sortBy=name` 使用 `AccountIdentityCell` 主标题：完整自定义名称优先，否则取邮箱、
  原始名称、上游账号 ID、本地 ID 中首个非空值的 `@` 前部分。不区分大小写，
  同名继续比较后续指定列，分页前完成排序。
- `AccountListContext` 传递运行时快照和可选的 `AccountPlanSort`。仅 `sortBy=planType`
  需要解析器；缺失时报错，质量管理的无排序读取不依赖 Provider 注册表。
- 在同一查询预算、连接和只读快照里按原条件筛选，按 Provider 声明提取已有 OAuth 观测的套餐字符串：
  OpenAI `plan_type`、AGY `tier.id` 与 `plan_description`、xAI `subscriptionTier`。
  不取全量额度正文，不逐号回查或触发刷新，不写回套餐、改变额度窗口或调度资格。
- 复用 `resolve_account_plan` 和 Provider 别名。明确套餐优先，空白或 `unknown` 才补全；
  AGY 描述不能为空或与账号套餐冲突。无名称的按“未知套餐”。
  展示名、创建时间、ID 同向排序后分页。默认仍为创建时间和 ID 降序。筛选只认原始值与已有别名组。
- 回归覆盖三平台混排、同名同时间、正反向跨页、空页汇总、筛选交集、缺失解析器和大列表。

## xAI 原生会话与请求头

- 原生 Responses 保留原始 SSE，仅提取生命周期、用量和计费事实；Chat 从原生 wire 转换。不维护中间正文状态，不改写客户端工具字段。
- 持久会话仅保存 account_id 与 session_id；旧缓存的 transcript、instructions、response_stored 不参与解码、复制或历史拼装。原生 previous_response_id 仍按既有归属固定账号，失效时返回 previous_response_not_found，由客户端携带完整历史重发。
- 下游业务头保持原始字节与同名多值。认证、账号身份、传输管理头及下游代理/CDN/浏览器/SDK 环境头在 Provider 出站时过滤；OpenAI 与 xAI 共用环境头分类，Codex 的 session_id 别名单独处理，不能在 API 入口全局删除。
- Grok session、conversation group 按下游 Client Key 隔离；已知换号时清除旧 traceparent/tracestate/sentry-trace/baggage，其他业务头和正文不受影响。
- 默认画像同步 Grok CLI 1.0.92，显式保存的画像仍生效。直连与账号代理使用相同 TLS/HTTP2 参数，出口和身份合同不变。

## OpenAI 在线设置与升级

- openaiRequestSettings 的国家策略默认 default（发送 null）；迁移只把旧 follow_location 改为 default、旧 us 驻留改为 null，保留其他国家/驻留/路由和 Guardian 配置，并推进设置修订号。
- openaiRequestSettings 保存国家策略、OAuth Guardian 开关、residency（默认 null）和 accountRoutingOverride。null 显式清空；请求和后台任务冻结当轮保存值，HTTP/WS/后台 OAuth 都应用。
- openaiWebsocketPool 保存 enabled、maxAgeMs、fastPathBudgetMs、idleTimeoutMs、streamIdleTimeoutMs。流式 idle=0 使用传输默认；设置更新不重建共享池，连接寿命在创建时冻结。
- fastPathBudgetMs 控制允许 HTTP 回退时的等待。普通建连排队计入首次等待；[完整历史并发分支](native-protection-and-ws.md#parallel-http-histories)等连接和代理名额共用一个固定期限，取得新建连名额后单独计时。只有 TCP 连通或实际读取代理、TLS、Upgrade 数据才刷新建连空闲时限。同一 opening 的等待者共享进展，停滞后不能重新计时。保留 15 秒建连上限、连接预算、已发送保护和强制 WS 归属。
- 本地每账号有效并发只限制同时 opening；成功、失败、取消释放。存活 busy/idle/closing 不占 opening；不新增抢先回收不匹配 idle 的行为，物理出口容量继续生效。普通请求并发独立且不变。
- 首次升级只导入一次旧 YAML；旧数据库寿命/流式超时覆盖优先。之后数据库为权威，Core 初始化必须在首个请求前发布池设置，不能等后台刷新才生效。
- AGY observed_plan 进入 AttemptRecord 和 PostgreSQL usage/ops 历史。None 代表未观测，显式未知不借用当前账号套餐；新旧历史不可用当前可变显示名重写。

- 提示词改写规则按配置顺序首次命中，平台范围为空代表全部；未改变内容的命中也终止。快照复用已编译规则，选号依据原请求，选号后改写首条系统指令，重试从原请求开始。Codex 出站会话标识依据原请求，Chat 顶层 `instructions` 在身份派生后改写，`messages` 中的系统指令在转换前改写。Grok Chat 沿用官方转换顺序，未提供显式缓存键时，改写后的系统指令可能改变 `prompt_cache_key`。AGY countTokens 解封套后使用同一规则。省略更新字段保留，显式空列表清空；规则内容不写入诊断日志。

## 原生账号添加完成边界

OAuth 完成先按 provider、flow 摘要和管理员身份查询持久化回执。账号导入或重新授权、
本地成本/设备/出口/审计及回执必须同事务提交，不能先落账号再另写回执。回执只记录
摘要、账号 ID 和 revision，重放不重新兑换 code、不重复轮换凭据或首查额度。
Store 成功后 Redis claim 清理失败只告警；Store 失败仍释放 claim 并报告失败。
导入和新完成的 OAuth 发布配置后异步查询额度，失败不回滚已保存账号。
Google 身份仍是经过验证的 subject，没有 workspace；采购成本绑定的特别规则只在
成本账本层处理。固定官方来源及验证记录见 `docs/antigravity-account-onboarding.md`。

## AGY 资源拒绝与画像核验

- 生成、计数、目录和额度共用结构化 Google 错误；HTTP 200 内 RPC 错误也分类。仅明确 VALIDATION_REQUIRED/账号停用原因改变访问状态，普通 403 不推测封禁；验证链接只进受控诊断。
- 普通 AT 续期保留提交时的访问状态及错误，显式重新授权维持原恢复规则。Admin 轮换标记必须传到 PostgreSQL 更新语句，在事务提交时保留，不能只复制准备时快照。
- 版本、CL 与核验时间属于同一制品；启动恢复有效缓存，每小时核验，写入成功才发布。固定版本不得套用其他版本 CL，无证据时省略。Windows 7z 仅读取受限内容，不执行安装器。

## 后台关闭

- 取消额度读取、目录、快照同步和冻结探测；Codex/Grok 已取得的额度事实继续写回。OAuth 停止领取新账号，已经开始的交换及凭据写回在宿主预算内完成。
- 重置卡沿持久消费账本取消，保留原 request ID，过期 claim 归入 unknown，不能自动创建新消费。Host 超时告警包含 worker 标识，取消不增加请求并发或改变 WS opening/回收。
