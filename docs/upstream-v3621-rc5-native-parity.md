# 官方 v3.62.1-rc.5 原生更新接入

## 固定范围

- 本地基线：`d9c4b28124154424fabeea937f5dccf68169bc75`（NewCPR 3.64.0）。
- 上次官方终点：`ad7ed6ba17833f6197cd56f889c487dcaf8ac1dc`。
- 本次官方终点：`6159837a9005768c891c629f287c6a12c6bd3090`；rc.5 标签源码为 `23852b1f2ff175668856c60a0c7b81e6b60205a1`。
- 固定 compare 为 ahead，共 9 提交、30 文件；不以持续移动的 main 作为验收对象。
- 当前部署仍为上一轮 3.64.0，本轮仅实施及验证，无新增数据库迁移，不推进发行版本、通道或部署。

## 行为与真实入口

| 官方更新 | 本地入口及处理 | 差异与边界 |
| --- | --- | --- |
| #865 匿名工具配对 | API `openai/chat/http.rs` 保留原始 Chat，公共 parser → Core 选号 → OpenAI `provider/chat.rs` / xAI `transport/request/chat.rs` → Responses converter | 原样移植公共校验和配对逻辑。显式 ID 匹配当前批次调用；匿名结果顺序消费；重复/孤立结果省略，非 tool 消息清空待配对批次；具名独立结果不占调用。空最终输入 400。AGY GenAI 和 Messages 仍校验 ID，不新增另一套 API 转换。 |
| #861 隐私 UTF-8 兼容 | Admin preview → Provider privacy::preview；HTTP/WS 的账户隐私上下文 → carrier::prepare | 原样移植修复；样本和替换先用 bytes 校验，未命中 metadata 不写回。命中仍执行原 ASCII JSON 规则；普通 Header 替换保留明确 ASCII 错误和 SkipRule 语义。随 http 1.6.0 一起验证。 |
| #862 jsonschema | 原生 Codex `provider/mod.rs` → compat::default_missing_format_name → jsonschema Draft202012 | 单独迁入 0.64.1，不引入 gateway-plugin。保留 arbitrary-precision、1 MiB、有格式校验及禁止外部检索；官方不启用 arbitrary-precision，因此本地锁图保留其必要依赖。 |
| #861 后端依赖 | 本地 Cargo 图中的 http/sha2/zip/ipnet/aws-sdk-s3 | 固定到 1.6.0/0.11.3/9.9.0/2.12.3/1.163.0。锁文件重新求解使 tempfile 3.27.0 的 getrandom 依赖从 0.4.3 归并到现有 0.3.4，符合其 `>=0.3.0, <0.5` 声明，tempfile 版本与校验和未变。插件握手测试 lint 标注本地不存在，不引入该测试；本地真实 HTTP/WS 指纹及身份另验。 |
| #863 前端依赖 | 现有 package.json 和 pnpm-lock.yaml | 更新实际使用九项；未使用 @intlify/unplugin-vue-i18n 不新增。保留本地 UI、依赖和构建合同。 |
| #860/#864 CI/Node | `_quality`、security-scan、build-cache、release、build-frontend action；deploy/Dockerfile 与 release 工具链测试 | 更新三种现有 Actions 的固定摘要及 Node 26.14.0；不复制官方发布流程、权限和仓库通道。 |
| #858 resetAt/倒计时 | Admin quota_window_view/AccountQuotaWindowView；前端 AccountUsageWindow、AccountQuotaSummaryCell、AccountQuotaPanel/useUiClock | 已有等效功能。DateTime<Utc> 直接序列化为 RFC3339，未知为 null；显示时间继续由部署时区投影。详情已有倒计时及准确时间；共享30秒时钟，保留列表短格式及到期“待确认”，不把倒计时结束视为额度恢复。不新增每行 timer，不覆盖本地布局。 |
| rc.5 发布说明 | Codex Responses 安装 ID、AGY 同版本新 build 核验 | 已在上次固定终点接入，本次无源代码增量；不重复记成新功能。 |

插件管理、加载、执行及上游 API Key 账号产品继续排除；客户端访问网关的 Client Key 不在排除范围。
账号身份、出口、会话所有权、费用与质量运维、每账号 WS opening 配额规则不变；Excel/托管 State 不恢复。
Chat 配对修复属于官方旧版缺陷的后续修复，不归因为上次漏合。

## 验证记录

验证限用户指定的隔离验证机，使用合成请求及隔离 PostgreSQL/Redis，不调用生产账号付费上游。

- `protocol-before`：在旧生产实现上加入官方 rc.5 回归，77通过、3失败；失败点为匿名结果入口、孤立结果错误归属和当前批次配对，符合修复目标。
- `privacy-before`：HTTP 1.6.0 配旧隐私实现时25通过、3失败，复现 UTF-8 样本被拒及普通头替换错误提示被构造器覆盖。
- `backend-workspace`：`cargo test --workspace --all-targets --all-features --locked --no-fail-fast`，初跑5111通过、1失败、1原有忽略（需独立网络命名空间下载外部内核的测试）。真实隔离 PostgreSQL/Redis 参与，其中存储753通过、Codex Provider 1550通过、AGY 170通过、xAI 362通过。子进程重复输出未重复计数。
- 初跑唯一失败来自新增 API 测试对流式请求注入非流式 JSON；改为既有正确 Chat 分片夹具，并消费完整 JSON/SSE 验证结果，没有为此修改产品实现。`chat-api-final` 定向复跑整个 Chat API 模块33项全部通过，覆盖原始历史保留、流式/非流式交付、取消和原生 Responses 防回退。
- `privacy-final`：最终测试组织下29项全部通过，包含新增的重复 metadata 及未命中 UTF-8 原字节保留；原有规则回滚、取消和 WS ASCII 校验继续通过。没有修改隐私扫描规则或增加夹具豁免。
- `frontend-verify-02`：Node 26.14.0 下 build/typecheck、ESLint、802项测试全部通过。首次构建因验证容器的堆内存不足退出，调整验证容器内存后通过，未修改产品逻辑。
- `browser-quota-03`：真实 Vue 组件与 Router，在1440/390宽度、明暗主题下验证双窗口、倒计时和准确时间、过期/未知值、共享时钟到期待确认及页面导航；无页面异常。4张截图人工检查未见溢出或遮挡。使用合成额度数据，不能代表生产账号观测。
- `release-contracts`、`actionlint`：25项工具链、CI和发行合同测试及全部 workflow lint 通过；仅测试发行逻辑，没有发布资产。
- `cargo fmt --all -- --check` 及全工作区 `clippy --all-targets --all-features --locked -- -D warnings` 通过，未产生额外格式改动。
- 候选暂存树隐私扫描、全部2595文件的验证源码一致性、迁移树未变和 `git diff --cached --check` 通过。提交及可达发布历史扫描留到获得对应发布授权后执行。

验证边界：没有调用生产账号或付费真实上游，没有测试实际云备份服务或执行发布部署；回环网络和隔离数据库结果不能承诺线上永不出错。本次没有未解释的增量合并差异，原有外部内核测试的忽略条件保持不变。

## 实施后复查

- 再次沿官方全部30个变化文件及本地实际调用方核对，未发现未解释的功能漏接或新增运行缺陷。四个公共修复实现与固定官方源码一致，插件依赖提交中的 jsonschema 优化已单独接入原生 Codex。
- 发现 `protocol-compatibility.md` 的 Official Chat Parity 段仍引用旧固定版本；已更新至本次终点并将旧账明确为历史证据。这是规范同步遗漏，不影响运行实现。
- 复核 HTTP 1.6 的额外调用方：清理 turn state、安装 ID 投影及最终身份投影仍使用 ASCII metadata 编码；相关性 ID 改写保留原始其他成员字节，UA 入口仍执行 ASCII 校验。
- `review-wire`：在隔离验证机临时加入两项审查测试，全部通过。匿名 function/custom 工具结果经真实 WebSocket 发送，覆盖两种下游交付设置、重复/孤立结果省略、单次完成及原始请求不变；全孤立输入在 HTTP/WS 设置下均返回 `InvalidRequest/NotSent` 和 `messages` 字段，无网络连接、无重试标志或上游失败字段。临时夹具外置，测试源码已按原字节恢复。
- 错误路径源码核对：Provider 转换错误经 Core prepare failure 直接结束，不进入账号不可用换号分支，不建立流上的账号保护反馈；API 映射400，InvalidRequest 不计 Provider 熔断。未修改调度、身份、出口、费用或质量运维逻辑。

## 全部官方变化文件处置

发布前安全扫描发现基线已有的 `serde_json 1.0.154` 命中 2026-12-06
公布的 `RUSTSEC-2026-0649`、`RUSTSEC-2026-0650`。根据 RustSec 公告及
serde_json 官方 `v1.0.157` 修复，额外将锁文件更新到 `1.0.157`，修复
RawValue 反序列化校验与嵌套栈溢出，保留安全门禁。
这是发布检查发现的原生依赖修复，不属于上述固定官方 CPR 终点的增量。
更新后的 `gateway-protocol`、`gateway-admin` 全目标/全特性锁定依赖回归共
720 项通过。完整 CI 随后复现 jsonschema 0.64.1 对已移除内部 API 的编译依赖，
因此固定到库作者已合并的 #2088 提交
`e163ba157df4e70e7f23ffb4e8206520fd150ef9`。该提交尚未发布新版本，使用固定 Git
源码及其同修订 sibling crates；保留 `arbitrary-precision`、Draft202012、1 MiB
限制、格式校验与禁止外部检索，不降级 serde_json 或关闭校验。

与 jsonschema 0.64.1 发布源码 `608a28be9c1caece320005387e659b1a9e55c096`
相比，固定来源包含 19 个提交。除 #2088 的两处数字转换外，运行库还包含引用共享、
循环释放与长链栈保护、动态作用域哈希、数字比较及 ECMA 正则转义修复；移除
`num-cmp` 依赖。重新求解使 tempfile 的宽范围 getrandom 选择恢复到锁图已有的
0.4.3；tempfile 自身版本与校验和不变。CLI 发布、Python/Ruby 绑定、宏代码生成及其开发用 graph crate
不在当前启用特性或运行依赖内。完整差异已按实际依赖入口审查。固定来源后的
Codex Provider 全目标/全特性回归 1551 项通过，包含真实回环 HTTP/WS Schema
兼容测试；最终 CI 与安全结果以 PR 当前提交为准。

| 官方文件 | 处置 | 本地落点与原因 |
| --- | --- | --- |
| `.github/workflows/_quality.yml` | 必要接入 | 现有同类 CI/发布 action 及 build-cache、build-frontend；security.yml 对应 security-scan.yml |
| `.github/workflows/release.yml` | 必要接入 | 现有同类 CI/发布 action 及 build-cache、build-frontend；security.yml 对应 security-scan.yml |
| `.github/workflows/security.yml` | 必要接入 | 现有同类 CI/发布 action 及 build-cache、build-frontend；security.yml 对应 security-scan.yml |
| `backend/Cargo.lock` | 必要接入 | 按本地原生依赖图在验证机更新，不复制插件依赖 |
| `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | 已有等效 | admin/accounts 的 reset_at RFC3339/nullable 投影已存在；accounts/mod.rs 真实四类路由已覆盖有值、未知、过期和时区 |
| `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 已有等效 | admin/accounts 的 reset_at RFC3339/nullable 投影已存在；accounts/mod.rs 真实四类路由已覆盖有值、未知、过期和时区 |
| `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 已有等效 | admin/accounts 的 reset_at RFC3339/nullable 投影已存在；accounts/mod.rs 真实四类路由已覆盖有值、未知、过期和时区 |
| `backend/crates/gateway-api/tests/admin/observability/response.rs` | 已有等效 | admin/accounts 的 reset_at RFC3339/nullable 投影已存在；accounts/mod.rs 真实四类路由已覆盖有值、未知、过期和时区 |
| `backend/crates/gateway-plugin/runtime/Cargo.toml` | 拆分/排除 | providers/openai/Cargo.toml 单独更新 jsonschema；插件 crate 与专属握手测试不引入 |
| `backend/crates/gateway-plugin/runtime/tests/generation/upstream_adapter.rs` | 拆分/排除 | 插件专属测试；本地不存在对应 lint 标注，验证现有原生握手 |
| `backend/crates/gateway-protocol/src/chat_completions/request.rs` | 原样移植 | backend/crates/gateway-protocol/src/chat_completions/request.rs；保留本地测试中的公开模型夹具 |
| `backend/crates/gateway-protocol/src/chat_completions/responses/request.rs` | 原样移植 | backend/crates/gateway-protocol/src/chat_completions/responses/request.rs；保留本地测试中的公开模型夹具 |
| `backend/crates/gateway-protocol/tests/chat_completions/request.rs` | 原样移植 | backend/crates/gateway-protocol/tests/chat_completions/request.rs；保留本地测试中的公开模型夹具 |
| `backend/crates/gateway-protocol/tests/chat_completions/responses/request.rs` | 必要接入 | backend/crates/gateway-protocol/tests/chat_completions/responses/request.rs；保留本地测试中的公开模型夹具 |
| `backend/crates/providers/openai/src/transport/privacy/carrier.rs` | 原样移植 | backend/crates/providers/openai/src/transport/privacy/carrier.rs；测试沿用合成路径 |
| `backend/crates/providers/openai/src/transport/privacy/mod.rs` | 原样移植 | backend/crates/providers/openai/src/transport/privacy/mod.rs；测试沿用合成路径 |
| `backend/crates/providers/openai/tests/transport/privacy/mod.rs` | 必要接入 | tests/transport/privacy/changes.rs 增加重复/未命中 UTF-8 原字节回归；保留原 mod.rs 已审查夹具 |
| `deploy/Dockerfile` | 必要接入 | 只更新 frontend-builder Node 固定镜像；同步 release/tests/toolchains_test.rb |
| `docs/api.md` | 必要接入 | 就地更新匿名工具配对合同；resetAt 已有，保留本地契约 |
| `frontend/package.json` | 必要接入 | 更新实际使用九项；保留现有 UI 和本地依赖 |
| `frontend/pnpm-lock.yaml` | 必要接入 | 更新实际使用九项；保留现有 UI 和本地依赖 |
| `frontend/src/api/modules/accounts/types.ts` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/components/account-usage-window/presenter.ts` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/i18n/locales/en/accounts.json` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/views/accounts/components/AccountQuotaWindowDetails.vue` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `frontend/src/views/theme/fixtures/dashboard.ts` | 已有等效 | api/modules/accounts.ts、AccountUsageWindow/presenter、AccountQuotaSummaryCell/Entry、AccountQuotaPanel、useUiClock；不覆盖原布局/到期待确认 |
| `release/notes.md` | 发行隔离 | 官方版本/通道不覆盖 NewCPR；本轮更新说明记录于本账，发布阶段另按授权处理 |
| `release/version.yaml` | 发行隔离 | 官方版本/通道不覆盖 NewCPR；本轮更新说明记录于本账，发布阶段另按授权处理 |
