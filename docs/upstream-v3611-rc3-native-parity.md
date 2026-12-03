# 官方 v3.61.1-rc.3 接入与验证记录

## 固定范围

- 本地基线：`7e6d89320c3f68381608f11a44f26d0681188946`（NewCPR 主线 PR #335）。
- 官方增量：`d185a639a98a57328d0e623d8c0284bc8293c7c1` → `99c5864914f7ead1303cc0f0726081f0ef05bc0c`，24 个提交、160 个净变更文件。
- 前一完整基线为官方 `3078dd999322b148caaa0135e317157108aa8623`；`d185a639` 的 HTTP/SSE 池化 WS 历史增量已经合入，本轮只扩展隐私处理后的适用条件。
- 实施日期：2026-12-03。按 [共同核对规则](upstream-integration-checklist.md) 选择性接入原生 Codex、Grok、Antigravity。
- 本地版本继续为 `3.61.1`、`published: {}`，不复制官方预发布版本或发行索引。本轮没有重新读取、切换生产服务，工作区代码不代表线上版本。

## 行为、调用链与适配

| 编号 | 官方来源与行为 | 本地实际落点及保留差异 | 覆盖边界 |
| --- | --- | --- | --- |
| A | `5bc4e3e5`：Fast 按选中账号计算 | `routing/snapshot` 保存启用组 Fast → `FrozenAccountScope::matching_groups/fast_mode_for_account` 按 Key、账号、实际模型过滤 → `providers/openai/provider/mod` 选号后生成 tier。生图/子代理权限仍按 Key 全绑定组拒绝优先。 | 多组启停、模型允许/拒绝、未绑定组、显式覆盖、原生 Provider 最终请求。 |
| B | `cffb6b35`、`2821a5e3`：Chat 空历史及 nullable 字段 | 共享 parser 与 Responses/Messages/GenAI converter 原样增量；真实 Chat API 流/非流入口保留原始请求交付。全空历史、非法类型继续拒绝；目标转换器自己的限制仍保留。 | protocol 正反例、API lifecycle；旧 tool-name 非法断言改为官方 parser 确实拒绝的 text 数字。 |
| C | `e4f6e1d4`：请求 ID；`f2d95cc3`：错误原因 | `protocol/http` 四头优先级 → OpenAI transport diagnostics/failure → Core/API HTTP、SSE、WS。失败实际头覆盖残留 opening ID，保留 `x-gateway-request-id`。区分鉴权、权限、队满、排队超时、容量、传输和协议故障。 | protocol/header、HTTP 流与非流、WS metadata、额度续接 opening rejection；本地 Key 排队和 xAI 独立提示不机械替换。 |
| D | `6a6a167d`：隐私后仍允许历史增量 | `client_sse` 独占连接租约后，以已经清洗的最终出站正文匹配已完成历史；删除 `privacy.is_none()` 限制。 | 六轮真实回环 WS 模拟：稳定/变化的隐私、完整/增量、重复历史及安全回退。 |
| E | `7e98130c`：提前归零重置预热 | `quota/bucket_warmup::reconcile` 观测已用→归零时以观测时间重定位；`BucketTimestamp` 保存亚秒并兼容旧整数秒。沿用五分钟等待、CAS、凭据版本和一次性领取。 | 提前重置、同秒真实使用、重启后一次预热、旧状态读取。 |
| F | `2d0a5209`：后台停机优先；固定目标源码的 HTTP 分段计时 | API ingress 标记收包起点，Responses 记录收包/鉴权/解压/解析/prepare，不改变顺序；`run_until_cancelled` 接入 runtime/store/admin 与三平台 workers。Codex/Grok 令牌交换停止领取新账号，已发交换完成写回；额度查询可取消，已取得事实完成写回；AGY catalog/quota 按官方取消整轮。 | 后台挂起任务取消、已开始令牌持久化、HTTP gzip 鉴权及阶段 trace；保留 NewCPR drain 和账务排空。 |
| G | `bdc61870`：手动重启与实例确认 | Host `ProcessSystemOperations` 进程级 UUID + `self_restart_enabled` → Admin/API → store/modal。先确认、禁止重复提交/执行中关闭；新 instanceId 与目标版本都满足才刷新；响应丢失只探测。 | Host 能力/UUID、前端 store 测试、浏览器取消/焦点/忙碌锁定/错误恢复/不支持提示。 |
| H | `df5d50bb`、`dd234c36`、`060b275c`：AGY 结构化拒绝与状态 | transport HTTP/RPC-in-200、RetryInfo → provider feedback 与 credential catalog/quota。明确验证要求写 Invalid/AccountUnverified，明确停用写 Banned，普通 403 不推断封禁。401 只过期 AT。刷新经 CAS 或 Admin→Store SQL 保留提交时的状态。顶层指纹字段移除，工具参数不递归改写。 | 原生/Chat 错误信封、429/503、受控诊断、验证/封禁、晚到拒绝与令牌刷新竞争、真实 PG 轮换事务。 |
| I | `77c42cea`：AGY 已验证客户端画像 | archive/artifact/installer → verification cache → release/view/selection → async initialize。版本与 language-server CL 成组核验、缓存恢复、每小时检查；失败保留已验证旧画像。新增受限 7z/LZMA 依赖。 | 模拟发布包、缓存/回退/同版本异包、Windows 内嵌 7z 边界；没有使用真实账号做上游验收。 |
| J | `17e50df0`、`acd76a09`、`b5e691c6`、`3c560b92`：界面 | 0 Token 隐藏而未知保留；套餐徽标统一、窄卡采用容器宽度、数字/排序动画、图表按 series ID 增量更新；代理及隐私规则只在操作位置显示 loading。 | 类型/Lint/构建/现有前端回归；真实 Chromium/WebKit 明暗及桌面手机；保留本地 quotaPaused/quotaExhausted、平台图标与热力图实现。 |
| K | `80838744` 与文档 | 将适用的交互核对规范写入本地 `.trellis/spec/frontend`，同步 API、架构、部署文档和旧 Fast/隐私断言。 | 本文件逐文件账、实际调用者检查和隐私扫描。 |

### 明确保留或排除

- 插件管理、加载、执行、upstream adapter 及专用 RequestSettings/ExecutionSettings 覆盖架构不引入；A 的公共计算和原生调用独立接入。客户端使用的下游 API Key 仍正常支持。
- 上游 API Key 账号认证、导入/导出与专用 API 分支不引入；H 的结构化 Google 错误、账号反馈、状态保留和原生 OAuth 路径独立接入。
- 官方 HTTP-only 账号的 `WebSocketUnavailable` 分类依赖每账号传输配置；本地原生账号没有此配置，不为这条分类新增产品体系。其余公共错误提示和 ID 合入。
- 本地没有官方旧 RequestAttemptContext Fast 副本；candidate 携带冻结 scope 到实际选号点，不需要先增加再删除该副本。官方插件透传用例以本地真实 Provider 组隔离覆盖，不能据此声称插件能力一致。
- 本地冻结恢复和重置卡使用 daemon/持久 claim。取消作用于现有 worker；过期重置卡 claim 成为 Unknown，仅显式重试原请求身份可继续，不自动重新消费。核对 `reset_credits_expired_claims_become_unknown_not_automatically_replayed` 和相关 SQL。
- 保留账号身份、出口、普通请求并发、每账号 WS opening 名额及建好/失败/取消释放、空闲回收；不恢复 Excel/BPS、托管 State。历史字段只用于兼容读取和原生路由隔离。
- 保留 Google 资料、RT 导入、重登、模板、采购成本、平台图标、暗色输入边框及热力图性能逻辑。新增凭据状态保留仅用于 AGY 续期，显式重新授权仍按原路径更新。
- 本轮无新增 migration；本地主线已有 `0113`，后续部署是否涉及该升级必须按实际线上版本另核对。
- Hyper/Hyper-util/Reqwest/Tokio 本轮未升级，也未修改旧 H1 readiness 风险。已完成的隔离协议测试不能替代真实上游或线上长时间运行验证。

## 验证记录

所有编译、格式化、测试、构建和浏览器执行位于用户指定的 OVH 隔离目录；没有在本地运行这些测试，也没有操作生产服务。

- 前端：798 项测试通过，vue-tsc、ESLint、Vite production build 通过。
- 后端：全工作区 check、Clippy（all-targets/all-features，拒绝 warnings）通过；全量测试加针对失败项的修正复跑及新增 Grok 回归，共 5003 个不同测试通过。1 个既有在线下载内核测试保持 ignored，没有新增忽略项。PostgreSQL/Redis 使用真实隔离服务，备份恢复使用同主版本 pg_dump/psql。
- 重点复跑：API 系统 5 项、HTTP ingress 1 项、Chat 32 项；AGY 152 项；Codex 取消 1 项、隐私 9 项、严格排队 1 项、额度续接 5 项；Store 备份恢复 1 项；Grok refresh 26 项。以上是全量测试的子集或新增覆盖，不与总数重复相加。
- 浏览器：Chromium/WebKit × 明暗 × 1440/1280/390/320 共 16 组通过；两种引擎另验图表系列/坐标轴删除、保留图表实例、普通/减少动画切换及代理弹窗 loading。重启确认/取消/焦点、执行中禁止重复操作、响应失败释放及隐私测试/应用互斥均通过。
- 源码：160 个官方文件逐项核销，30 个标为原样增量的文件与固定目标一致；迁移冻结校验通过，本轮没有迁移文件变更。最终本地/OVH 源码哈希核对通过。
- 回退对照：Fast、隐私增量、提前重置预热、AGY 状态保留及 Grok 令牌轮换共五组（六项测试），恢复旧行为时均产生预期断言失败；恢复最终实现后全部通过。对照临时修改已恢复，脚本与原始日志留在仓库外。
- 隐私：最终工作树临时索引扫描通过；真实 Git 暂存区未修改。尚未提交、推送、打标签或部署。

首轮失败均已解释并复跑通过：AGY 内存测试 Store 漏接状态写回方法、Codex 模拟 usage URL 与实际端点不符、旧隐私/队列文案/Chat 非法值断言未更新、API fixture 的系统返回值或鉴权 Key 不符，以及验证容器缺少 PostgreSQL 客户端和 IPv6 localhost 解析。IPv6 用相同源码先复现失败，再仅补齐隔离容器解析后通过；没有修改生产网络或传输实现。

验证边界：回环协议和真实隔离数据库不代表真实账号的上游接受结果。本轮未使用生产账号发起模型请求、未实际重启生产服务；AGY 安装包解析覆盖合成制品，未做各平台真实安装验证。

### 二次复查

- 沿实际入口再次检查 Fast 选号与模型过滤、HTTP/SSE/WS 请求 ID、取消与令牌写回、AGY 错误反馈与凭据状态保留、画像缓存恢复，以及共享图表和重启状态机。本轮未发现新的本地适配缺陷或适用增量遗漏；160 项官方文件账无缺项，30 项原样增量仍与固定官方目标逐字节相同。
- 确认一项官方同样存在的界面缺陷，尚未修复：已打开的页面在后台实例或重启能力变化后，再打开更新弹窗，如果更新详情先于运行版本返回，`applyRunningSummary` 增加 `runningSummaryGeneration`，`loadVersion` 会丢弃整个迟到结果，连同新的 `version`、`instanceId`、`restartSupported` 一起丢弃。页面可能继续显示旧版本或错误地禁用/启用重启按钮；后端重启权限检查仍有效，不影响模型请求执行。
- 在批准的远程验证主机分别执行本地和固定官方的真实 store 源码，受控延迟版本响应，两边均复现相同断言失败；全新页面初始化、版本先返回两项对照在两边均通过。共六个场景执行，两个预期缺陷复现、四个对照通过，不能记为六项业务回归全通过。验证脚本和原始日志留在仓库外。
- 按用户此前“官方原有问题等待官方修复”的要求，仅记录该界面问题，不增加本地修法。完整刷新页面可重新取得运行版本与重启能力。本次复查未修改运行代码，前一轮全量验证仍对应相同运行源码；未提交、推送或部署。

## 逐提交核销

| 官方提交 | 官方内容 | 对应行为 / 处理 |
| --- | --- | --- |
| `ca4d02068a9a9021ccabb322db4cd93436b5ff5e` | chore: bump version to 3.61.1-rc.1 | 版本保留本地 |
| `66f650f097d2dffb55389ae844948cd5c1380c6b` | chore(release): update release channels to 3.61.1-rc.1 | 发行索引不复制 |
| `e4f6e1d4e31b0b9828aec7f6a48db1a002b670db` | fix(protocol): align response request IDs with Codex | C |
| `f2d95cc3fa362619effed8c42ed4c3ec5e94795f` | fix(errors): clarify account selection and upstream failures | C，HTTP-only 专属分类排除 |
| `17e50df06f3cd8ccee0b40dff961cce58344a39c` | fix(accounts): hide zero token usage in the account list | J |
| `cffb6b35d2f681391272889c4e16d8d416af0ecb` | fix(protocol): handle empty Chat history and nullable request fields | B |
| `6a6a167d41f12c78350fa7d54ef34d986ab0cc84` | perf(openai): trim SSE history after privacy processing | D |
| `2821a5e3bd93941cabb0e92bec06e61bd3ec63e9` | fix(protocol): handle empty Chat history and nullable fields (#831) | B |
| `7e98130cacabac23c758f5b4e3b665ddfd021571` | fix(openai): re-anchor bucket warmup after early quota reset (#830) | E |
| `5bc4e3e5c8683892d647647f8555cc31d1806732` | fix(routing): scope Fast policy to the selected account (#829) | A，插件专属分支排除 |
| `808387442b28b2d546dedd36ddf529ce7782cba2` | docs: strengthen frontend interaction verification | K |
| `acd76a09dc603ed16750d24240ed8822e5245b11` | fix(ui): keep loading feedback with the active action | J |
| `bdc618701be6c7c8f412faffd110602f186825c2` | feat(system): add confirmed manual service restart (#832) | G，插件检查排除 |
| `48aeccd0e0cfb821d57fa32159cf52abc8c2f7c3` | chore: bump version to 3.61.1-rc.2 | 版本保留本地 |
| `47620e217abbbd9c3e32e51b9a8d9984d5da87b8` | chore(release): update release channels to 3.61.1-rc.2 | 发行索引不复制 |
| `2d0a52096a82d827c36e4a23666f5fc13b39d478` | fix(workers): prioritize shutdown during background tasks | F |
| `b5e691c63dc369e29083033ad60e164a43941d1d` | fix(dashboard): animate incremental data updates | J |
| `df5d50bbf5a483a7f21a50d22b0a3a4a07929f11` | fix(antigravity): mark account unverified on upstream VALIDATION_REQUIRED | H |
| `dd234c361986abfce47d876b5dd663e7912700e1` | fix(antigravity): preserve structured Google denials | H |
| `3eefb8d1562ee7c7ee2e61a7d7026ddf169a66c6` | style: cargo fmt provider-antigravity failure.rs | H 格式整理 |
| `77c42cea98169c697fa9f9bb62e5a119f9bd78f2` | fix(antigravity): publish verified client profiles | I |
| `3c560b9276d5103ee3f08dbf3560d341de415876` | fix(ui): unify account subscription badges | J |
| `060b275ce629cc136e3a297eecd9ece1bba061b9` | chore(antigravity): integrate account verification feedback (#837) | H |
| `99c5864914f7ead1303cc0f0726081f0ef05bc0c` | chore: bump version to 3.61.1-rc.3 | 版本保留本地 |

## 逐文件核销（160 个官方文件）

“原样增量”仅指本轮对应源文件增量，不表示整套服务字节相同。路径相对仓库根目录；混合文件的排除仅针对本轮专属分支。

| 编号 | 官方文件 | 处理 | 本地落点 / 原因 |
| --- | --- | --- | --- |
| 1 | `.agents/skills/cpr-dev-guide/references/frontend.md` | 必要接入 | `.trellis/spec/frontend/component-guidelines.md`；交互、loading、固定尺寸与实际消费者核对，K |
| 2 | `backend/Cargo.lock` | 必要接入 | `backend/Cargo.lock`；只增加 AGY 7z/LZMA 依赖；HTTP 基础库未变，I |
| 3 | `backend/apps/gateway/src/bootstrap/startup.rs` | 必要接入 | `backend/apps/gateway/src/bootstrap.rs`；AGY initialize 等待缓存恢复，I |
| 4 | `backend/crates/gateway-admin/src/freeze_recovery.rs` | 必要接入 | `backend/crates/gateway-admin/src/workers/error_protection.rs`；本地 daemon 的 run_one 可取消，F |
| 5 | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | 必要接入 | `backend/crates/gateway-admin/src/model/provider_credentials.rs`；状态保留事实和 builder 补入本地，串接实际 PG 事务，H |
| 6 | `backend/crates/gateway-admin/src/model/system.rs` | 必要接入 | `backend/crates/gateway-admin/src/model/system.rs`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 7 | `backend/crates/gateway-admin/src/reset_credit_worker.rs` | 必要接入 | `backend/crates/gateway-admin/src/workers/reset_credits.rs`；本地持久 claim 的 run_one/check_auto_one 可取消，未知结果不自动重放，F |
| 8 | `backend/crates/gateway-admin/tests/use_case/system/service.rs` | 必要接入 | `backend/crates/gateway-admin/tests/use_case/system.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 9 | `backend/crates/gateway-api/src/admin/system.rs` | 必要接入 | `backend/crates/gateway-api/src/admin/system.rs`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 10 | `backend/crates/gateway-api/src/data_plane/error.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/error.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 11 | `backend/crates/gateway-api/src/data_plane/generation/http.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/responses/http.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 12 | `backend/crates/gateway-api/src/data_plane/mod.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/mod.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 13 | `backend/crates/gateway-api/src/data_plane/responses/http.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/responses/http.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 14 | `backend/crates/gateway-api/src/data_plane/responses/request.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/responses/request.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 15 | `backend/crates/gateway-api/src/data_plane/responses/websocket/protocol.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/responses/websocket/protocol.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 16 | `backend/crates/gateway-api/src/data_plane/router.rs` | 必要接入 | `backend/crates/gateway-api/src/openai/router.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 17 | `backend/crates/gateway-api/src/diagnostics.rs` | 必要接入 | `backend/crates/gateway-api/src/diagnostics.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 18 | `backend/crates/gateway-api/tests/admin/system.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/system.rs`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 19 | `backend/crates/gateway-api/tests/data_plane/chat_completions/http.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/responses/chat_official/lifecycle.rs`；原生执行 fixture 验证 nullable 历史及原始正文；不引入插件 middleware，B |
| 20 | `backend/crates/gateway-api/tests/data_plane/error.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/error.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 21 | `backend/crates/gateway-api/tests/data_plane/models.rs` | 不适用/排除 | 本轮 diff 只修改插件 RequestSettings Fast 类型与断言；本地无该覆盖系统。公共 Fast 由 A 的真实 Provider 覆盖 |
| 22 | `backend/crates/gateway-api/tests/data_plane/responses/http.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/responses/http.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 23 | `backend/crates/gateway-api/tests/data_plane/responses/websocket/forward.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/responses/websocket/forward.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 24 | `backend/crates/gateway-api/tests/data_plane/responses/websocket/mod.rs` | 不适用/排除 | 官方 middleware fixture 记录 prepared ID；本地没有该 fixture。请求 ID 覆盖位于本地 websocket/forward.rs，C |
| 25 | `backend/crates/gateway-api/tests/diagnostics.rs` | 必要接入 | `backend/crates/gateway-api/tests/openai/diagnostics.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 26 | `backend/crates/gateway-api/tests/support/mod.rs` | 必要接入 | `backend/crates/gateway-api/tests/admin/system.rs`；本地 ProgressSystem 成功 fixture 补 instanceId/restartSupported，G |
| 27 | `backend/crates/gateway-core/src/account/scope.rs` | 必要接入 | `backend/crates/gateway-core/src/account/scope.rs`；A：冻结分组策略及有效账号/模型匹配 |
| 28 | `backend/crates/gateway-core/src/engine/coordinator.rs` | 不适用/排除 | 本地 coordinator 未存 Fast 副本；现有 candidate scope 继续传到原生 Provider 选号处，A |
| 29 | `backend/crates/gateway-core/src/engine/execution/failure.rs` | 必要接入 | `backend/crates/gateway-core/src/engine/execution.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 30 | `backend/crates/gateway-core/src/engine/mod.rs` | 不适用/排除 | 本地 RequestAttemptContext 未存 Fast 副本；A 在选中账号后直接读取 candidate.account_scope，未新增一套覆盖架构 |
| 31 | `backend/crates/gateway-core/src/error/mod.rs` | 必要接入 | `backend/crates/gateway-core/src/error/mod.rs`；C/F：错误、ID 或阶段计时，接本地入口及 fixture |
| 32 | `backend/crates/gateway-core/src/lifecycle.rs` | 必要接入 | `backend/crates/gateway-core/src/lifecycle.rs`；F：取消优先、挂起工作与本地任务边界 |
| 33 | `backend/crates/gateway-core/src/policy/mod.rs` | 不适用/排除 | 官方 ClientSettings/with_settings 属于插件覆盖链；本地 ClientPolicy 持有冻结 scope，公共组策略在 A 接入 |
| 34 | `backend/crates/gateway-core/src/routing/mod.rs` | 不适用/排除 | 本地 RoutingPlan 没有本次要删除的 Fast 代理方法；scope 原有传递路径保留，A |
| 35 | `backend/crates/gateway-core/src/routing/request_settings.rs` | 不适用/排除 | 插件 ExecutionSettings/SettingOverride 专属架构排除；实际组选 Fast 已接 A |
| 36 | `backend/crates/gateway-core/src/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/src/routing/snapshot.rs`；A：冻结分组策略及有效账号/模型匹配 |
| 37 | `backend/crates/gateway-core/src/runtime/publisher.rs` | 必要接入 | `backend/crates/gateway-core/src/runtime/mod.rs`；F：取消优先、挂起工作与本地任务边界 |
| 38 | `backend/crates/gateway-core/tests/engine/coordinator.rs` | 不适用/排除 | 官方 coordinator Fast 副本测试被替换；本地无该副本，现有 scope 传递及 provider/contract/fast_mode 覆盖最终出站，A |
| 39 | `backend/crates/gateway-core/tests/engine/execution/mod.rs` | 不适用/排除 | 变更涉及官方 RequestSettings Fast 覆盖 fixture；本地无该插件执行设置，公共 scope 与原生请求在 A 验证 |
| 40 | `backend/crates/gateway-core/tests/error/contract.rs` | 必要接入 | `backend/crates/gateway-core/tests/error/mod.rs`；公共错误安全提示与真实上游正文优先级，C |
| 41 | `backend/crates/gateway-core/tests/routing/request_settings.rs` | 不适用/排除 | 插件 ExecutionSettings 覆盖专用测试排除；本地 FrozenAccountScope 显式覆盖与分组匹配独立覆盖，A |
| 42 | `backend/crates/gateway-core/tests/routing/snapshot.rs` | 必要接入 | `backend/crates/gateway-core/tests/routing/snapshot.rs`；A：冻结分组策略及有效账号/模型匹配 |
| 43 | `backend/crates/gateway-host/Cargo.toml` | 必要接入 | `backend/crates/gateway-host/Cargo.toml`；G：进程实例 UUID 依赖 |
| 44 | `backend/crates/gateway-host/src/system_update/operations.rs` | 必要接入 | `backend/crates/gateway-host/src/system_update/mod.rs`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 45 | `backend/crates/gateway-host/src/workers.rs` | 必要接入 | `backend/crates/gateway-host/src/workers/mod.rs`；F：取消优先、挂起工作与本地任务边界 |
| 46 | `backend/crates/gateway-host/tests/system_update/operations.rs` | 必要接入 | `backend/crates/gateway-host/tests/system_update/mod.rs`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 47 | `backend/crates/gateway-host/tests/workers.rs` | 必要接入 | `backend/crates/gateway-host/tests/workers/mod.rs`；F：取消优先、挂起工作与本地任务边界 |
| 48 | `backend/crates/gateway-plugin/runtime/src/adapter/upstream_adapter/execution.rs` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 49 | `backend/crates/gateway-plugin/runtime/tests/generation/policy/compatibility.rs` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 50 | `backend/crates/gateway-plugin/runtime/tests/generation/policy/mod.rs` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 51 | `backend/crates/gateway-plugin/runtime/tests/generation/upstream_adapter.rs` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 52 | `backend/crates/gateway-plugin/runtime/tests/support/middleware/mod.rs` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 53 | `backend/crates/gateway-plugin/sdk/docs/capabilities.md` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 54 | `backend/crates/gateway-plugin/sdk/docs/upstream-adapters.md` | 用户排除 | 插件 runtime/SDK/adapter 及其专用测试、文档；公共 Fast 见 A |
| 55 | `backend/crates/gateway-protocol/src/chat_completions/genai/request.rs` | 原样增量 | `backend/crates/gateway-protocol/src/chat_completions/genai/request.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 56 | `backend/crates/gateway-protocol/src/chat_completions/messages/request.rs` | 原样增量 | `backend/crates/gateway-protocol/src/chat_completions/messages/request.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 57 | `backend/crates/gateway-protocol/src/chat_completions/request.rs` | 原样增量 | `backend/crates/gateway-protocol/src/chat_completions/request.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 58 | `backend/crates/gateway-protocol/src/chat_completions/responses/request.rs` | 原样增量 | `backend/crates/gateway-protocol/src/chat_completions/responses/request.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 59 | `backend/crates/gateway-protocol/src/http.rs` | 原样增量 | `backend/crates/gateway-protocol/src/http.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 60 | `backend/crates/gateway-protocol/tests/chat_completions/request.rs` | 原样增量 | `backend/crates/gateway-protocol/tests/chat_completions/request.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 61 | `backend/crates/gateway-protocol/tests/http.rs` | 原样增量 | `backend/crates/gateway-protocol/tests/http.rs`；B/C：共享 Chat 兼容或四头 ID helper 及正反例 |
| 62 | `backend/crates/gateway-store/src/workers.rs` | 必要接入 | `backend/crates/gateway-store/src/workers.rs`；F：取消优先、挂起工作与本地任务边界 |
| 63 | `backend/crates/providers/antigravity/Cargo.toml` | 原样增量 | `backend/crates/providers/antigravity/Cargo.toml`；I：客户端画像、安装包/缓存及调用测试 |
| 64 | `backend/crates/providers/antigravity/src/credential/catalog.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/catalog.rs`；原生 OAuth 查询反馈、跳过 Invalid/Banned；GenAI API Key 分支排除，H/F |
| 65 | `backend/crates/providers/antigravity/src/credential/failure.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/failure.rs`；保留明确拒绝和 AT 过期；删除 API Key 无对应分支，H |
| 66 | `backend/crates/providers/antigravity/src/credential/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/mod.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 67 | `backend/crates/providers/antigravity/src/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/quota/service.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 68 | `backend/crates/providers/antigravity/src/credential/refresh.rs` | 原样增量 | `backend/crates/providers/antigravity/src/credential/refresh.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 69 | `backend/crates/providers/antigravity/src/credential/service.rs` | 必要接入 | `backend/crates/providers/antigravity/src/credential/service.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 70 | `backend/crates/providers/antigravity/src/lib.rs` | 原样增量 | `backend/crates/providers/antigravity/src/lib.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 71 | `backend/crates/providers/antigravity/src/profile/archive.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/archive.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 72 | `backend/crates/providers/antigravity/src/profile/artifact.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/artifact.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 73 | `backend/crates/providers/antigravity/src/profile/installer.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/installer.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 74 | `backend/crates/providers/antigravity/src/profile/mod.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/mod.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 75 | `backend/crates/providers/antigravity/src/profile/release.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/release.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 76 | `backend/crates/providers/antigravity/src/profile/selection.rs` | 原样增量 | `backend/crates/providers/antigravity/src/profile/selection.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 77 | `backend/crates/providers/antigravity/src/profile/verification.rs` | 必要接入 | `backend/crates/providers/antigravity/src/profile/verification.rs`；接本地 read_artifact 与 with_artifact_key 接口，核验/防回退规则保留，I |
| 78 | `backend/crates/providers/antigravity/src/profile/view.rs` | 必要接入 | `backend/crates/providers/antigravity/src/profile/view.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 79 | `backend/crates/providers/antigravity/src/provider/execution.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/execution.rs`；以原生 access_token 与 AttemptContext 适配错误交付，H |
| 80 | `backend/crates/providers/antigravity/src/provider/feedback.rs` | 必要接入 | `backend/crates/providers/antigravity/src/provider/feedback.rs`；公共反馈和可重试拒绝分类；API Key 认证分支排除，H |
| 81 | `backend/crates/providers/antigravity/src/provider/workers.rs` | 原样增量 | `backend/crates/providers/antigravity/src/provider/workers.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 82 | `backend/crates/providers/antigravity/src/transport/client.rs` | 必要接入 | `backend/crates/providers/antigravity/src/transport/client.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 83 | `backend/crates/providers/antigravity/src/transport/count.rs` | 原样增量 | `backend/crates/providers/antigravity/src/transport/count.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 84 | `backend/crates/providers/antigravity/src/transport/failure.rs` | 原样增量 | `backend/crates/providers/antigravity/src/transport/failure.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 85 | `backend/crates/providers/antigravity/src/transport/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/src/transport/mod.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 86 | `backend/crates/providers/antigravity/src/transport/request.rs` | 必要接入 | `backend/crates/providers/antigravity/src/transport/request/mod.rs`；顶层指纹字段删除接入现有 JSON 编辑器，不递归改工具参数，H |
| 87 | `backend/crates/providers/antigravity/tests/credential/documents.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/documents.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 88 | `backend/crates/providers/antigravity/tests/credential/fixture.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/credential/fixture.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 89 | `backend/crates/providers/antigravity/tests/credential/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/mod.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 90 | `backend/crates/providers/antigravity/tests/credential/oauth.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/credential/oauth.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 91 | `backend/crates/providers/antigravity/tests/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/credential/quota/service.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 92 | `backend/crates/providers/antigravity/tests/credential/refresh.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/credential/refresh.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 93 | `backend/crates/providers/antigravity/tests/profile/archive.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/profile/archive.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 94 | `backend/crates/providers/antigravity/tests/profile/artifact.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/profile/artifact.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 95 | `backend/crates/providers/antigravity/tests/profile/installer.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/profile/installer.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 96 | `backend/crates/providers/antigravity/tests/profile/mod.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/profile/mod.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 97 | `backend/crates/providers/antigravity/tests/profile/selection.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/profile/selection.rs`；I：客户端画像、安装包/缓存及调用测试 |
| 98 | `backend/crates/providers/antigravity/tests/profile/verification.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/profile/verification.rs`；本地缓存 API/fixture 名适配；官方 CL、缓存、回退正反例，I |
| 99 | `backend/crates/providers/antigravity/tests/provider/execution.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/execution.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 100 | `backend/crates/providers/antigravity/tests/provider/feedback.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/feedback.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 101 | `backend/crates/providers/antigravity/tests/provider/headers.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/provider/headers.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 102 | `backend/crates/providers/antigravity/tests/provider/mod.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/provider/mod.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 103 | `backend/crates/providers/antigravity/tests/support/ports.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/support/ports.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 104 | `backend/crates/providers/antigravity/tests/transport/client.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/transport/client.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 105 | `backend/crates/providers/antigravity/tests/transport/count.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/transport/count.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 106 | `backend/crates/providers/antigravity/tests/transport/pool.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/transport/pool.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 107 | `backend/crates/providers/antigravity/tests/transport/request.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/transport/request/mod.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 108 | `backend/crates/providers/antigravity/tests/transport/signatures.rs` | 必要接入 | `backend/crates/providers/antigravity/tests/transport/signatures.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 109 | `backend/crates/providers/antigravity/tests/transport/tool_ids.rs` | 原样增量 | `backend/crates/providers/antigravity/tests/transport/tool_ids.rs`；H/F：原生错误、状态和取消；接本地类型/fixture |
| 110 | `backend/crates/providers/openai/src/credential/quota/bucket_warmup.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/bucket_warmup.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 111 | `backend/crates/providers/openai/src/credential/quota/service.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/mod.rs`；本地 synchronize 无 now 参数，新增 synchronize_until 接 worker；保留调度和原始快照写回，F |
| 112 | `backend/crates/providers/openai/src/credential/quota/snapshot.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/quota/snapshot.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 113 | `backend/crates/providers/openai/src/credential/refresh.rs` | 必要接入 | `backend/crates/providers/openai/src/credential/refresh.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 114 | `backend/crates/providers/openai/src/credential/selector.rs` | 不适用/排除 | HTTP-only/required_protocol 选择分类依赖本地不存在的每账号传输配置；没有修改原生选号、opening 或回收 |
| 115 | `backend/crates/providers/openai/src/provider/failure.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/failure.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 116 | `backend/crates/providers/openai/src/provider/mod.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/mod.rs`；使用 lease.account().id() 和 candidate scope 得到实际账号 Fast，A |
| 117 | `backend/crates/providers/openai/src/provider/observation.rs` | 不适用/排除 | 仅对应 HTTP-only 账号 WebSocketUnavailable 新分支；本地无该配置。其余公共原因在 C 接入 |
| 118 | `backend/crates/providers/openai/src/provider/workers.rs` | 必要接入 | `backend/crates/providers/openai/src/provider/workers.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 119 | `backend/crates/providers/openai/src/transport/client/stream.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/client_sse.rs`；本地仅原生 Codex；删除隐私 guard，保留 NewChain/stream/独占条件，D |
| 120 | `backend/crates/providers/openai/src/transport/diagnostics/mod.rs` | 必要接入 | `backend/crates/providers/openai/src/transport/diagnostics.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 121 | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs`；本地真实 quota/warmup fixture 接提前重置和同秒使用回归，E |
| 122 | `backend/crates/providers/openai/tests/credential/quota/initial_sync.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/quota/mod.rs`；本地列表/初始调度 fixture 验证挂起查询取消及已取事实写回，F |
| 123 | `backend/crates/providers/openai/tests/credential/refresh.rs` | 必要接入 | `backend/crates/providers/openai/tests/credential/refresh.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 124 | `backend/crates/providers/openai/tests/provider/contract/messages/mod.rs` | 不适用/排除 | 仅官方 RequestAttemptContext Fast 副本 fixture；本地 Messages 使用现有 scope，公共 tier 见 A |
| 125 | `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/fast_mode.rs；backend/crates/providers/openai/tests/provider/contract/quota_continuation.rs`；原生分组隔离/续接 ID 接入；HTTP-only 设置专用测试排除，A/C |
| 126 | `backend/crates/providers/openai/tests/provider/contract/privacy.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/privacy.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 127 | `backend/crates/providers/openai/tests/provider/contract/session_binding.rs` | 必要接入 | `backend/crates/providers/openai/tests/provider/contract/affinity_recovery.rs`；更新独立账号队满/超时文案，保留绑定与禁止重试断言，C |
| 128 | `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | 不适用/排除 | 插件 upstream_adapter 专用 Fast 透传测试排除；原生 Fast 请求使用 A 的回归 |
| 129 | `backend/crates/providers/openai/tests/transport/diagnostics/contract.rs` | 必要接入 | `backend/crates/providers/openai/tests/transport/diagnostics.rs`；C/D/E/F：原生请求 ID、隐私历史、额度或后台取消，对应调用者及测试 |
| 130 | `backend/crates/providers/xai/src/credential/quota.rs` | 必要接入 | `backend/crates/providers/xai/src/credential/catalog.rs`；本地 quota 与 catalog 同文件，查询/持久化拆分供 worker 取消，F |
| 131 | `backend/crates/providers/xai/src/credential/refresh.rs` | 必要接入 | `backend/crates/providers/xai/src/credential/refresh.rs`；F：原生后台查询取消与令牌交换写回 |
| 132 | `backend/crates/providers/xai/src/provider/workers.rs` | 必要接入 | `backend/crates/providers/xai/src/provider/workers.rs`；F：原生后台查询取消与令牌交换写回 |
| 133 | `deploy/README.md` | 必要接入 | `deploy/README.md`；本地在线重启与 worker 超时日志；不复制官方部署命令，G/F |
| 134 | `docs/api.md` | 必要接入 | `docs/api.md`；公开协议、错误、Fast、预热、AGY、重启说明随实现更新 |
| 135 | `docs/architecture.md` | 必要接入 | `docs/architecture.md`；实际后台取消、画像缓存和状态持久化合同 |
| 136 | `frontend/src/api/modules/settings/system.ts` | 必要接入 | `frontend/src/api/modules/system.ts`；接本地 API 路径与类型，增加实例及重启能力字段，G |
| 137 | `frontend/src/components/AnimatedMetricValue.vue` | 必要接入 | `frontend/src/views/dashboard/components/AnimatedMetricValue.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 138 | `frontend/src/components/account-plan-badge/index.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountPlanBadge.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 139 | `frontend/src/components/base-chart/index.vue` | 必要接入 | `frontend/src/components/charts/BaseChart.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 140 | `frontend/src/i18n/locales/en/groups.json` | 必要接入 | `frontend/src/i18n/locales/en/groups.json`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 141 | `frontend/src/i18n/locales/en/systemUpdate.json` | 必要接入 | `frontend/src/i18n/locales/en/systemUpdate.json`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 142 | `frontend/src/i18n/locales/zh-Hans/groups.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hans/groups.json`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 143 | `frontend/src/i18n/locales/zh-Hans/systemUpdate.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hans/systemUpdate.json`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 144 | `frontend/src/i18n/locales/zh-Hant/groups.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hant/groups.json`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 145 | `frontend/src/i18n/locales/zh-Hant/systemUpdate.json` | 必要接入 | `frontend/src/i18n/locales/zh-Hant/systemUpdate.json`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 146 | `frontend/src/layout/components/system-update-modal/index.vue` | 必要接入 | `frontend/src/layout/components/SystemUpdateModal/index.vue`；本地 BaseConfirmModal/BasePopover；排除插件重启检查，G |
| 147 | `frontend/src/layout/components/system-update-modal/presenter.ts` | 必要接入 | `frontend/src/layout/components/SystemUpdateModal/presenter.ts`；G：手动重启能力/实例 ID、交互与本地 fixture |
| 148 | `frontend/src/stores/modules/system-update.ts` | 必要接入 | `frontend/src/stores/modules/system-update.ts`；保留本地更新状态机/通道和并发代次；按实例确认手动重启，G |
| 149 | `frontend/src/views/accounts/components/account-quota-panel/index.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountQuotaPanel/index.vue`；移除强制圆角覆写，使用统一徽标，J |
| 150 | `frontend/src/views/accounts/components/account-quota-summary-cell/index.vue` | 必要接入 | `frontend/src/views/accounts/components/AccountQuotaSummaryCell/index.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 151 | `frontend/src/views/dashboard/components/account-overview/DashboardAccountIdentity.vue` | 必要接入 | `frontend/src/views/dashboard/components/DashboardAccountIdentity.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 152 | `frontend/src/views/dashboard/components/account-overview/index.vue` | 必要接入 | `frontend/src/views/dashboard/components/AccountOverviewCard.vue`；保留本地额度暂停/耗尽状态，容器宽度控制四行布局和稳定 key 动画，J |
| 153 | `frontend/src/views/dashboard/components/dashboard-metrics/MetricCard.vue` | 必要接入 | `frontend/src/views/dashboard/components/MetricCard.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 154 | `frontend/src/views/dashboard/components/request-trend/useRequestTrendChart.ts` | 必要接入 | `frontend/src/views/dashboard/composables/useRequestTrendChart.ts`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 155 | `frontend/src/views/proxies/components/ProxyActions.vue` | 必要接入 | `frontend/src/views/proxies/index.vue`；本地行操作内联实现；弹窗活跃时行按钮不重复 loading，J |
| 156 | `frontend/src/views/proxies/components/proxy-accounts-modal/index.vue` | 必要接入 | `frontend/src/views/proxies/components/ProxyAccountsModal.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 157 | `frontend/src/views/proxies/index.vue` | 必要接入 | `frontend/src/views/proxies/index.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 158 | `frontend/src/views/settings/components/privacy/RuleEditor.vue` | 必要接入 | `frontend/src/views/settings/components/privacy/RuleEditor.vue`；J：组件行为移植，使用本地基础组件、主题和字段 |
| 159 | `release/notes.md` | 不适用/排除 | 官方发行说明含排除功能和官方制品；本轮实际变更记录在本文件，正式发布说明待发布授权 |
| 160 | `release/version.yaml` | 不适用/排除 | 保持 NewCPR 3.61.1/published:{}，不导入官方预发布发行索引 |

## 本地额外接入文件

官方凭据状态保留使用不同 Store 合同，本地补齐以下真实事务链：
- `gateway-admin/model/provider_credentials` → `gateway-store/postgres/provider_accounts/admin_adapter`、`rows`、`repository`：新增保留标志并用事务内当前值保护状态/观测时间/错误。
- AGY refresh/service 设置保留标志；OpenAI/xAI 明确重授权 fixture 使用 false。PG `state_retention` 回归覆盖准备后才发生的验证拒绝。
- `gateway-api/tests/openai/responses/chat_official` 接真实 Chat nullable 入口；`tests/openai/diagnostics` 接计时；`frontend/tests/system-update.test.mjs` 接重启实例和错误恢复。
- `providers/xai/tests/credential/refresh` 直接验证预先取消、已开始的令牌轮换落库以及停止领取后续账号。
- `.trellis/spec/backend` 的平台、Fast 和隐私规则及前端 component guidelines 替换过时合同，原始证据和临时脚本不进入源码。
