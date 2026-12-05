# 官方 3.62.1-rc.1 原生适配记录

## 固定范围

- 本地基础：`d2ea40efa9cbcf61039bf089523386e5b61ab937`，本地发行版本为 3.62.0。
- 官方起点：`b20b0e2013f1238cc1290e826ff8332e9bfbf2c7`。
- 官方终点：`8b40e707fd3611d76078a293a8fcecf7ae90f60d`。
- 官方候选标签 `v3.62.1-rc.1` 指向 `0ebf6739e203420161685579fa4bb51e80e8c5c9`；本轮还包含其后的发行流程修复。
- 固定 compare 为 ahead 6、behind 0，共 29 个文件，无历史分叉。
- 本轮授权包含代码集成、复查修正、指定验证主机上的测试及提交。推送、主线合并、标签、Release 和部署分别处理；本地基线不作为当前线上源码的证明。
- 本轮没有前端、数据库迁移或依赖升级；不推进本地版本及 published 通道。

## 实际调用链与必要适配

| 变化及来源 | 本地落点与行为 |
| --- | --- |
| 模型端 OAuth 拒绝的有界恢复（`47ccdeb7`） | `transport/diagnostics.rs` → `provider/failure.rs::apply_failure` → `credential/selector/mod.rs::record_credential_expiry`。模型端 `token_revoked`、`token_invalidated` 和身份拒绝不再绕过官方恢复判断。有 RT 且到期时间明确的未到期 AT 首次被拒时，条件写 AT 到期并记录拒绝版本；后台按照既有刷新周期及退避处理。新令牌首次成功前再次被拒进入终态，不扩大请求重试/换号预算。 |
| 本地刷新候选差异 | NewCPR 的 `ProviderAccount::needs_authentication_refresh` 和 PostgreSQL 候选查询已有 `Expired + AccessTokenExpired` 的恢复支持。因此终态必须写 `Expired + CredentialExpired`；否则会把官方已停止的恢复重新唤醒。自然到期且仍在官方恢复窗口内使用 `Ready + AccessTokenExpired`。无 RT、无到期时间及窗口耗尽走终态。Core/SQL 候选条件不改，真实数据库用例核对两种原因的边界。 |
| 刷新接口终态 | `credential/token_client.rs` 和既有 refresh worker 对 RT 明确失效、已使用、已撤销及刷新接口 401 的终态判断保留。模型接口拒绝 AT 不等同于刷新接口拒绝 RT。被旧版标为终态的历史账号没有自动数据迁移。 |
| Cookie/RT 账号锁（`47ccdeb7`） | `capture_response_cookies`、`apply_cookie_recovery` 和 OAuth 拒绝写入共用 `ProviderLeaseRequest::Refresh`。生产 `RedisProviderLeaseCoordinator` 以账号 ID 互斥，凭据版本变化不产生第二把锁。Cookie 写回占锁失败可以跳过，401 事实仍需条件写入及同 AT 重查，不得被吞。 |
| 锁内凭据复核 | 手动入口 `admin/mod.rs::prepare_refresh` 先取 `acquire_refresh_guards`，再按 revision 重读凭据，guard 随 prepared rotation 保持到应用事务边界；后台 `credential/refresh.rs` 取锁后 `load_complete_data` 复核，旧候选返回 Stale。保持 `refresh_for_account` 的身份、出口及客户端隔离。 |
| 成功/失败观察边界（`72e82c56`） | 新 `credential/recovery_feedback.rs` 算法按官方移植；OAuth 拒绝、Cloudflare challenge 和 path block 分别记录。成功在任何异步核查前固定 observation boundary，仅清理此前且符合出站令牌版本的记录；Cookie 推进 revision 时再核对 AT 内容。核查期间的新失败保留。挑战退避仍为 10/30/90/120 秒，路径封禁阈值仍为 3 次。 |
| 持久状态防迟到 | 保留本地 `request_started_at` + Store 条件写：迟到成功不能覆盖更晚的持久身份错误。普通请求和诊断分别保持账号写权限；诊断可核查停用账号但不能启用账号。官方内存 observation boundary 与本地持久时间条件分别保护不同状态，不互相替代。 |
| 原生执行器接入 | `provider/execution.rs` 的 Responses HTTP/WS 逐事件完成及 `finish()` 两处都传递出站 revision/authentication；Chat 转换复用同一原生执行器。compact、search、图片生成/编辑的 `cold_json_response_stream` 和 `provider/live.rs` 补齐成功反馈，失败均进入携带实际凭据的 `OpenAiFailureContext`。只在允许账号变更时回写。 |
| 原有亲和与并发 | 保留发送前的账号绑定、`verify_followed_root` 和 Guardian parent binding。删除成功函数原来未使用的亲和参数及仅为这些参数保留的字段；不移动绑定时机。请求并发、严格/优先/宽松、按账号 WS opening、建好/失败/取消释放及空闲回收没有改动。 |
| 发布说明（`b987cca4`、`15aabfc8`） | `release/publish` 保留随标签提交的手写中文说明，删除旧 `release-notes.rb` 生成器。`release-metadata.rb::previous_tag` 从当前历史可达、公开且非 draft 的 Release 选择比较起点；正式版从上一正式版，预发行优先同 X.Y.Z 的非实验预发行，再退到正式版。`.github/workflows/release.yml` 发布时追加安装/文档说明与 GitHub 自动 changelog，实验版仅保留手写正文。保留本地签名、构建证据、正式资产、发布通道和部署门禁。 |
| 本地发布说明格式 | 本地 `release/notes.md` 保留多个历史版本，官方只有当前版本。预检和发布正文统一调用 `notes_body`，截取当前版本至下一版本标题，防止夹入历史内容或用历史内容掩盖当前版本空说明。旧生成器也直接读取标题后的全部内容；此项是复查补齐的本地格式适配，不归因为官方 OAuth 缺陷。 |

## 排除功能内的公共优化

- 官方 `provider/messages/stream.rs` 是上游 API Key Messages 专属执行入口，本地不引入该入口。其公共失败反馈参数已接到本地原生 `failure.rs` 及全部调用者。
- 官方 `provider/upstream_adapter.rs` 及对应测试属于插件执行/账号连接；专属入口、RPC 和插件生命周期不引入。其共享 selector、锁、成功/失败恢复语义已在原生执行器、JSON 端点和 Live 接入。
- 官方图片/Live 新测试借用插件 connection probe 注入拒绝；本地改用真实原生请求的模拟 HTTP 401 → 凭据轮换 → 成功 → 再次 401 验证，不引入插件测试夹具。
- 不引入插件管理、加载、执行或上游 API Key 账号功能；下游客户端 Key 不在排除范围。不恢复 Excel/BPS、托管 State；Gemini/Antigravity 业务代码未改变。

## 29 文件处理账

| 官方文件 | 本地处理 |
| --- | --- |
| `.agents/skills/cpr-release/references/operations.md` | 适配到现行 Trellis 发行规范，替换旧冻结自动正文规则 |
| `.agents/skills/cpr-release/references/preparation.md` | 适配正式版比较起点及版本递增规范，不复制协作配置 |
| `.github/scripts/release-metadata.rb` | 接入本地 `release/release-metadata.rb`，保留本地平台矩阵与元数据 |
| `.github/scripts/release-notes.rb` | 同步删除本地旧生成器、引用与失效断言 |
| `.github/workflows/release.yml` | 接入 GH_TOKEN、previous_tag 输出及发布正文拼接，保留本地门禁 |
| `CONTRIBUTING.md` | 相关规则统一接入 `.trellis/spec/guides/upstream-integration-and-release.md` |
| `backend/crates/providers/openai/src/admin/provider.rs` | 接到本地 `admin/mod.rs` 的真实手动刷新入口 |
| `backend/crates/providers/openai/src/credential/admin.rs` | 刷新 guard 拆分及生命周期接入 |
| `backend/crates/providers/openai/src/credential/mod.rs` | 注册 recovery_feedback 模块 |
| `backend/crates/providers/openai/src/credential/recovery_feedback.rs` | 算法原样移植，按本仓库格式整理 |
| `backend/crates/providers/openai/src/credential/refresh.rs` | 后台刷新锁内版本复核，保留本地刷新候选和终态合同 |
| `backend/crates/providers/openai/src/credential/selector.rs` | 接到本地 `selector/mod.rs`，结合诊断权限、持久时间保护及 Guardian |
| `backend/crates/providers/openai/src/provider/execution.rs` | 原生流的两处终态、JSON 成功及失败均接入 |
| `backend/crates/providers/openai/src/provider/failure.rs` | 所有原生失败反馈传递实际出站 authentication |
| `backend/crates/providers/openai/src/provider/live.rs` | Live 成功/失败反馈接入 |
| `backend/crates/providers/openai/src/provider/messages/stream.rs` | 排除 API Key Messages 专属入口；共享反馈已拆出 |
| `backend/crates/providers/openai/src/provider/upstream_adapter.rs` | 排除插件专属入口；共享恢复语义接到原生 |
| `backend/crates/providers/openai/tests/admin/mod.rs` | 移植锁后重读；额外验证本地手动刷新连接隔离 |
| `backend/crates/providers/openai/tests/credential/contract/cooldown_reads.rs` | 本地对应 `model_cooldown.rs` 签名接齐，保留成功不清模型冷却断言 |
| `backend/crates/providers/openai/tests/credential/contract/mod.rs` | 移植有界恢复、同 AT/Cookie 版本、成功核查中失败及 Cookie 锁忙正反例；更新冲突旧预期 |
| `backend/crates/providers/openai/tests/credential/refresh.rs` | 移植 Cookie/RT 竞争和后台锁后重读；原手动 scope 检查由真实 admin 入口回归接替 |
| `backend/crates/providers/openai/tests/provider/contract/account_eligibility.rs` | 原生恢复用例接到本地 `oauth_recovery.rs`，不引入 API Key 账号或插件夹具 |
| `backend/crates/providers/openai/tests/provider/contract/upstream_adapter.rs` | 插件专用测试排除；共享完成语义由原生请求测试覆盖 |
| `backend/crates/providers/openai/tests/support.rs` | 测试 Refresh lease 模拟按账号互斥，增加可控凭据读取屏障 |
| `docs/api.md` | 更新模型端 OAuth 拒绝恢复说明 |
| `docs/architecture.md` | 更新账号锁和成功观察边界 |
| `release/notes.md` | 仅记录官方来源，不覆盖本地发行说明 |
| `release/publish` | 保留手写说明，清理自动生成步骤，保持只读预检边界 |
| `release/version.yaml` | 仅记录官方版本，不复制 published 通道或提前升本地版本 |

本地额外接入文件包括 `transport/diagnostics.rs`、`provider/mod.rs`、
`selector/capacity_wait.rs`、HTTP/WS streamed-error 测试、Live 测试夹具可见性、
真实 PostgreSQL/Redis 回归及发行测试（含 `platforms_test.rb`）；均服务于上述合同，没有扩展产品范围。

## 验证记录

全部在用户指定的 OVH 隔离环境执行，原始日志不入库。

- 旧实现上的 `oauth_recovery_rejects_unexpired_access_token_before_refresh` 按预期失败：旧实现写 Expired，新合同要求保持 Ready 并使 AT 到期。新实现此用例已通过；不将未匹配到测试的首次试跑计为验证。
- 原生恢复矩阵通过：Responses HTTP、compact、search、图片生成/编辑、Live 均实际执行模拟 401 → 换 AT → 成功 → 再次 401，检查成功完成事实及恢复再授权；未使用插件 connection probe。
- 官方有界恢复、Cookie/RT 竞争、锁后重读及观察边界正反例已接齐。保留本地迟到成功、诊断权限、HTTP/WS 原始错误、账号连接隔离和调度回归。
- 真实 PostgreSQL/Redis 15 项回归通过，无跳过；包括生产 `RedisProviderLeaseCoordinator` 跨 revision 互斥、不同账号隔离和 Drop 释放，PostgreSQL AT 到期条件写、Cookie CAS 保留到期时间、旧 revision/旧观察不覆盖轮换，以及恢复候选与 Core 合同一致。测试环境强制 CI，服务映射及认证单独核对。
- 发行 Ruby 34 项通过；其中 publish 新增可达公开 Release、draft 过滤参数、无 Release 的标签、错误预发行标记、正式版/RC/实验版基线与发布正文矩阵。既有只读预检、临时仓库发布、恢复、通道及 CI 证明检查保留。
- 提交前复查在 OVH 复现多版本说明串入正文、空目标说明被历史正文误判有效两项失败；统一当前版本提取后，publish 9 项、227 个断言通过。多平台测试还暴露新 Release 查询所需环境/接口未模拟的问题，补齐隔离的查询夹具后，其余发行 Ruby 测试及 actionlint 通过；未放宽平台、打包或发布门禁断言。
- 发行 Python 77 项通过；Alpine 容器首次因缺少 GNU realpath 的 `-m` 支持导致 7 项环境失败，使用同一验证主机标准 Linux 工具复跑全部通过，未修改业务代码或放宽测试。
- actionlint 按项目固定版本及已有兼容参数通过。远程副本不含 `.git`，首次自动发现未找到项目；改为显式传入工作流文件后通过。
- 新端点测试初始夹具缺少 Responses started 事件和 compact 的有效 compaction 项；按现有协议合同补齐夹具，并增加成功完成断言。原 streamed-error 的旧终态预期已依据新模型拒绝规则更新。
- OpenAI 完整回归 1545 项通过：118 项单元测试、1427 项集成测试，无失败或忽略；覆盖原有 HTTP/WS、路由/亲和、账号状态、Cookie/续期、并发及连接池回归。cargo fmt 全工作区检查通过。
- workspace 编译及 OpenAI/Store 全目标 Clippy（`-D warnings`）通过。Clippy 首次指出新增测试的 7 处多余借用，清理后通过；实现代码未因此改动；清理后的 5 项模型冷却/严格模式/排队回归重新通过。
- 初次集成的 2556 个候选文件与 OVH 验证副本 SHA-256 一致，删除的旧生成器在验证副本也不存在。完整候选树与对应隔离 index 隐私扫描通过，未增加扫描豁免。提交前按复查后的最终快照重新核对文件、精确 index、提交说明及完整可达历史，提交结果另行报告；本记录不表示已发布。

性能边界：新成功反馈仅在请求完成时执行；普通 Responses 保留原有账号读取，在已有失败记录且 revision 不同时才额外核对令牌。Cookie 写锁仅覆盖 Cookie 变更，刷新锁不占用模型请求并发槽；后台多一次锁内凭据读取。未修改逐 token 处理、请求并发或 WS opening/回收。未执行生产负载压测，不把上述代码与隔离测试证据称为生产性能保证。

未执行真实上游 OAuth 交换、付费模型调用、正式 Release 或部署；不能由模拟测试推断所有历史失效账号会恢复，也不承诺消除上游风控。
