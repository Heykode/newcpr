# 原生模型目录合同

## 来源与调用路径

以下OpenAI目录合同固定参考为官方 v3.48.0 `975b73b33b6d247fbe08a9a23e88066467e71d7a`。
`GET /v1/models?client_version=...` → `ExecutionService::client_model_catalog` →
`CodexCredentialCatalogService::client_model_catalog`，只读已发布快照和本地账号事实。
后台 `restore` / `refresh_catalogs` 负责持久目录恢复、发现与发布。
本合同替代旧的三个账号取样、32 个客户端版本缓存及未知套餐豁免。

## 账号证据与发布

- 原生 scope 为账号 ID、credential revision、规范化套餐。相同套餐不能共享权限结论；
  套餐未知但账号自身成功目录存在时，同样以它作为资格证据。
- 显式 `reasoning.effort=none` 的出站兼容也按该 scope 和实际上游模型读取缓存：只有
  `supported_reasoning_levels` 含 `low` 且不含 `none` 才替换。缺失/不匹配时不借用同池
  账号或客户端别名的能力，不触发联网查询；重登后旧 revision 的快照不适用。
  具体字段范围、Chat 接入和本地 minimal 别名顺序见 protocol-compatibility 合同。
- PostgreSQL `provider_account_model_catalogs` 保存原始文档、模型 ID、hash、观察时间和 ETag；
  保存和恢复检查当前账号 revision/套餐，晚到旧写入不能复活旧身份。
  同 document_hash 的写入复用原 document，但合格的 observed_at、ETag、revision/套餐仍更新；不能为了减少写入跳过观测更新。
- 启动先恢复成功落库目录，不等待整个账号池联网。相同正文只解码/共享一份；
  单 Provider 错误不伪造目录，成功空目录仍撤回旧能力。
- 后台刷新并发 32，启动间隔 10ms；首个成功即可发布，后续每 128 条批量发布。
  失效通知与发布 revision 协调，旧批次不能覆盖新账号变更。
  Discovery 保留 15 秒总预算；Recovery（手动刷新及到期重试）凭据读取限 15 秒，
  网络响应头及正文使用 30 秒无进展超时，非空正文进展刷新期限。
- 客户端读取不触发网络，不按客户端版本另建远端缓存。原生版本参数仍校验
  64 字节及 ASCII 字母、数字、`.-+`。Redis ID 缓存 TTL 五分钟；距上次成功拉取或确认当前 ETag 一小时只决定刷新时机，
  不是调度证据有效期。
- 聚合仅限当前 Key 冻结授权范围及当前启用/身份状态，按模型分别选择合法来源。
  代表账号失效时扩大本地资格读取，不能漏掉同文档的其他合法候选。
  别名只改 slug；未知字段、null、对象与来源内顺序保留；响应 `private, no-store`。
- 即时及等待选号使用当前账号、凭据版本、套餐对应的最近成功目录；缺少映射后的模型时排除账号。
  目录超过刷新间隔、ETag 通知或刷新失败都不撤销排除；只有没有同 scope 的目录才交由上游验证，
  不在选号时联网。达到 128 个遗漏时使用 Store 下推查询，SQL 同样没有目录年龄截止。
- 匹配整目录 `x-models-etag` 只在内存续期，重启后按持久观测时间复查；不同的触发标记只去重，不冒充返回目录的版本，也不覆盖新的待刷新标记。
- Responses HTTP 头和 WS 每轮 `codex.response.metadata` 的标量头同组优先整目录版本。
  只有 `x-model-etag` 时按实际发送的上游模型核对已有条目的 `model_etag`，缺值或不同时合并刷新。
  不为目录外模型触发刷新，不从 WS 握手提取单模型版本，不用单模型版本延长目录期限或写入目录 ETag。
- ETag 变化合并触发后台刷新；按账号 ID、凭据版本、套餐单独登记失败，从 1 分钟倍增至最多 1 小时。
  等待最近账号期限或新通知；失败保留旧成功证据和待刷新 ETag，不修改账号健康、身份或会话。
  只有账号级查询失败进入该退避；存储/发布故障继续报给 Host，不伪装成账号失败。
  迟到失败不能覆盖新手动成功；新 ETag 不绕过当前退避。只有该账号新观测确认了 ETag 才清理通知，
  发布其他账号不能清除它；新成功目录新增模型后恢复可选。

## 本地必要接入

- 每轮目录刷新、单账号刷新及管理员导出从 runtime policy 读取当前全局客户端画像并冻结整套身份；
  使用选中账号凭据、代理、CA 和 IPv6，活动 IPv6 失败不能偷偷走 IPv4。
  目录请求保留 `version`、`originator` 和匹配的 `client_version`，不发送安装标识头。
  网络/客户端画像不成为模型权限缓存维度。
- 本地配置源为 `provider_outbound_user_agents.configuration_json`，只读取 configuration 模式；
  旧 default/custom/custom-auto-version 沿当前已发布画像。读取/解析失败返回错误，不回退成伪默认。
  预热复用相同全局选择；诊断从 Core 的配置快照冻结全局画像，不读取任意 Client Key 画像。
- 不再合成 Excel 模型或混合目录。历史 bridge 标识仅用于识别不可信旧缓存，
  不能成为原生账号权限证据。原生目录 scope/hash 保持原字节顺序。
- 客户端目录按具体型号排除旧 Excel 路由，覆盖普通列表/详情、别名以及 Codex/Anthropic
  目录。冻结路由与当前账号事实同时约束来源；同账号其他原生型号和其他原生账号的同名
  型号保留。相同文档的代表账号选择同样遵守该约束，代表资格变化才扩大本地查询，
  不因读取目录生成上游请求，不修改推理路径或全局账号权限判断。
- Core 继续保留已知 Provider 归属、模型映射、权限、能力及强制/排除 Provider。
  未知模型仅有唯一合格非完整目录 Provider 时可透传，多候选不能猜测。
  原生 Codex 不接受 Grok；已退役 Excel 路由不可用于绕过资格检查。
- 新模型发现、上游透传和本地价格独立；不以缺少定价认定请求不支持。
- 管理端观察时间来自实际成功目录；无时间返回 null，不把读取缓存当作新观测。

## 验证

官方账号级并集、身份/套餐变化、候选替补、启动持久恢复、并发发布、万账号恢复与遗漏筛选；
本地代理/IPv6/installation、旧目录隔离、未知套餐自身权限、排队提升前重查、管理员导出。
API 同时验证普通 OpenAI 列表、Codex 目录和显式 Anthropic 头下的分页/详情。
不把 mock 上游通过写成真实上游或生产验收。

## 8. 管理员指定账号导出

### Scope / Trigger

管理员显式下载单个账号的原生目录；不是客户端目录的后台聚合或推理路径。

### Signatures

- `GET /api/admin/accounts/models/catalog?accountId=...`。
- `AccountsService::model_catalog_document` 经所选 Provider 的同名 port，
  进入 `CodexCredentialCatalogService::account_catalog_documents`。
- 成功 envelope 的 `data` 为 `{modelCount, observedAt, catalog}`；
  `catalog` 为完整的 `{"models":[...]}`，响应 `private, no-store`。

### Contracts

只加载指定账号的凭据，允许显式指定已停用账号但不启用它。从持久化全局选择冻结
profile，保留原账号代理、IPv6、CA 和 Discovery 的 15 秒总预算。目录导出不同于模型列表手动刷新，不使用 Recovery。不得读取其他账号补结果、
回退套餐缓存、发布全局目录或生成模型调用。目录不发送安装标识头；读取目录不改写账号的持久设备身份。
保留原生对象未知字段、null、嵌套结构和模型数组顺序。

### Validation & Error Matrix

- 未登录：401，不调用 Provider；缺失、非法或额外 query 字段：400。
- 原生请求失败、空目录、失效出口：返回既有错误，不导出旧缓存或伪目录。
- 非 Codex 文档：拒绝；活动 IPv6 不可用：失败，不回退 IPv4。

### Good / Base / Bad Cases

Good：停用账号用自己的授权与出口导出。Base：普通模型列表行为不变。
Bad：以同套餐另一账号成功目录掩盖当前账号的 403。

### Tests Required

Provider 测试覆盖精确授权、禁用账号、原对象、失败、冻结 default/custom 画像、
代理认证和真实 IPv6 peer/负例；Admin 测试确认单账号派发且无 mutation；
API 测试实际执行认证、严格 query 和成功 no-store 路由。执行状态单独记录，
不能把仅新增回归代码视为通过。

### Wrong vs Correct

Wrong：用后台聚合目录或同套餐其他账号的缓存替代指定账号导出。
Correct：直接使用所选 `ProviderAccount` 和冻结 client 的既有辅助 GET。

## Antigravity 模型组客户端目录

固定官方增量见 `docs/upstream-v3553-native-parity.md`。AGY没有原生Codex目录，实际入口为
`ExecutionService::client_model_catalog` → `profiles_for_provider_scope`，按当前Key授权的
账号和分组裁剪成员、推理档位与默认档位。描述不一致或缺失时不承诺统一描述，图片取交集，
上下文取安全共同范围；模型映射覆盖同名项时使用目标画像，目标无画像则撤回旧项。
运行选路按具体型号和候选账号的输出上限排除超限者；未知上限仍交上游验证。
独立搜索只能选择同账号、同授权分组同时允许的原型号与搜索目标，不扩大严格绑定范围。
客户端目录入口回归必须覆盖实际fallback，不以snapshot helper通过替代。

## Antigravity 原生 GenAI 目录

固定官方目标为 `909b514074a90ebaa73a73c71dbbecbbe6fe91d3`。GenAI 列表与详情经 API service → ExecutionService → Antigravity CatalogService 读取完整模型对象；原有 Codex/Anthropic 协议过滤路径不借用此原生目录。

- Catalog 外层 flatten、Model 透明对象保存未知字段。名称、输出上限、搜索目标与分组仅在业务读取时解释。quotaInfo 在持久目录和公开模型中剔除，配额仍由独立快照管理。
- 同名模型从冻结范围允许的账号中选稳定的完整来源，不跨账号拼字段。Core 继续验证路由归属与映射；API 只重写资源名和支持方法，不伪造缺失 token 上限。
- GenAI 列表和详情按官方原生目录提供实际型号及其别名，不为本地合成基础模型组或其别名追加 fallback。此发现合同不撤销基础组指定合法思考档位的生成路由，也不改变普通 OpenAI 模型目录。
- AGY 菜单按 agentModelSorts、imageGenerationModelIds 顺序去重，辅助型号只允许权限内的详情和调用；分页与详情从本地目录读取。
- 旧 agentModelOrder 快照可解析但不作为新声明；刷新前按具体型号发现，未知扩展不能恢复。已有每小时目录刷新、配额成功更新目录以及显式刷新可补齐，不清空旧成功目录或身份。
- 回归覆盖元数据持久化、授权来源、别名/分页/详情、图像追加去重、非法协议对象、旧缓存刷新、非法已知配额及目录/凭据冲突保护。


`/v1/models` 与详情只由 `anthropic-version` 选择 Messages 格式，`Authorization`/`x-api-key` 仅鉴权；无协议头时非空 client_version 选择 Codex，否则 OpenAI。必须覆盖 Bearer、x-api-key、双认证头和显式协议头，不能按鉴权头猜协议。

## Cookie-only credential handoff

Follow upstream `90567b7af822`: only the Cookie update wrapper may call the
session-data CAS. PostgreSQL keeps profile, token expiry, refresh schedule, quota,
turn-state binding and durable device identity. It atomically advances the
confirmed catalog revision only when the stored plan still matches. Token or
plan changes never inherit an old catalog through this path.

Readers wait only when the exact revision they read has a pending Cookie
publication. Cancellation/conflict releases the watch guard; uncommitted versions
are never predicted. Keep in-flight catalog write tracking, source-set rechecks,
and newer-entry fences. Both immediate and capacity-wait selection retain the
selected account's catalog content for tier, reasoning and cyber decisions.

A generating OAuth request missing `access_programs` gets `cyber: standard` only
when its selected upstream model advertises that program. Preserve explicit null,
empty and other program values. Prewarm does not invent access programs.
