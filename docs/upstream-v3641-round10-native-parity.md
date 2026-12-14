# 原生能力对照：第十轮

官方 `zyycn/codex-proxy-rs` 从 `1e96483accfb21acb260e90f101bd09fcd96ef5b` 到
`a1640b762170828b66f0e0cb1eb335ee0aa04675`，共 9 笔、46 条路径，无子模块变化。
NewCPR `codex/unified-account-maintenance` 工作区基于 `ceca0f45ccbd1fd48204deab5cce8d90d643f7f9`，
与 `origin/main` 的共同基线为 `7cab20fa831025e60ae701987d5779ee28dc7594`。
这不是发布记录，未连接生产环境核验部署版本。

## 逐笔对照

| 官方提交 | NewCPR 接入与差异 |
| --- | --- |
| `650bc8bb` #887 | `taiki-e/install-action` 固定至 2.90.19，覆盖质量、缓存预热及安全检查，保留现有工具版本和校验。 |
| `79ef1730` #888 | `dtolnay/rust-toolchain` 固定至 `d915a31d`，同步本仓质量、缓存、安全和 `build-binary` 组合动作。Rust 版本仍由本仓工具链决定。 |
| `217bde4b` #891 | `frontend/package.json` 和 pnpm 锁文件更新两款字体、Lucide、es-toolkit、vue-i18n、vue-router、Node 类型、ESLint、Vite、vue-tsc。保留本仓独有依赖和测试脚本。 |
| `fb247b3c` #889 | `backend/Cargo.lock` 同步 serde、chrono、memchr、S3、Smithy runtime API 和 types、Redis、getrandom 及间接依赖。保留本仓原生依赖图。 |
| `3b9455db` #892 | `deploy/Dockerfile` 同步 Node 26.15.0 及镜像摘要，`release/tests/toolchains_test.rb` 同步仓库声明断言。 |
| `ab0ccbae` #890 | 官方修改插件运行时；本仓实际使用方是 `provider-openai`。正式版 jsonschema 0.65.0 已含兼容修复，取代临时 Git 固定版本，保留高精度、禁用默认特性及外部检索限制。 |
| `b13f2141` | [Chat 首角色帧](chat-official-parity.md)：协议识别和生成、Core 转换和重试、三平台身份及 API 去重一起接入。 |
| `fe3393a1` | 按影响选规范、问题追踪、测试、错误提示、界面验收、Issue/PR 操作与发版说明融入现有指引，详见下表。 |
| `a1640b76` | `.github/ISSUE_TEMPLATE/` 新增接口、常规问题、功能建议三张简表，README 提供反馈指引。区分客户端与网关结果，禁止原始请求、私密附件和网络地址。 |

## 开发规范取舍

| 领域 | 吸收或保留 |
| --- | --- |
| 入口与审查 | `AGENTS.md` 保留 Trellis 管理块；按受影响行为检查规范，区分只读审查和写操作，续接重新核对代码及证据。`skills/codex-proxy-rs/` 修正平台、Chat、测试及工具链指引。 |
| 服务端与测试 | `.trellis/spec/backend/` 的质量与错误规范分别落地职责、有效反例、过滤命中、错误事实与公开提示。保留本仓架构、冻结摘要、升级与真实持久化回归，不采纳删除迁移专项测试的要求。 |
| 管理端 | `.trellis/spec/frontend/quality-guidelines.md` 区分加载、刷新、单行、批量与取消；检查迟到响应、重复提示、逐行查询、截图与实际交互。 |
| 协作与发布 | `.trellis/spec/guides/upstream-integration-and-release.md` 补充只改正文、远端结果核对及用户可感知的升级说明。保留隐私审查、授权、受保护主线和已验证镜像要求。 |
| 后续同步 | [合并清单](upstream-integration-checklist.md)及 `skills/newcpr-upstream-review/` 明确非业务更新也要逐项比对。无插件运行时，不复制插件 SDK、打包工具或另一套上游技能配置。 |

## 回归中发现的既有差异

上一轮移除 SIWC 后，`gateway-api/tests/admin/accounts/mod.rs` 将无额度读取能力的样本改为
OAuth，仍断言旧的 `general`。原测试单独运行实际为 `daily`。`resolve_account_usage` 在没有
可用窗口时取平台 `account_usage_lookback()`；默认滚动日，AGY 为近七日。按该合同修正
测试，保留四种能力组合，增加列表、详情和额度页的一致性以及空额度窗口和未知用量断言。
只修正测试及对应文档，不改变统计、调度或账号权限。

另有四处可追溯至上一轮的差异：

| 复现 | 对照与处理 |
| --- | --- |
| `account_correlation_preserves_turns_across_transports_and_account_switches`、`git_snapshot_versions_free_space_before_scoping_short_thread_ids` | `client_sse.rs` 的 WS 分支误用不带版本快照的入口，Git 自动上下文保留旧版本。恢复将请求副本和已有快照交给 `project_response_copy`，不扩大处理范围或字节上限。 |
| `retry_settings_separate_account_eligibility_from_transient_failures` | `provider/failure.rs` 漏掉官方仍保留的 `ModelUnsupported` 标记。仅恢复明确模型资格拒绝的分类，沿用 Core 的权限、重放和预算判断，不放宽通用错误。 |
| `rate_limits_share_replay_rules_and_require_an_unambiguous_send` | 官方 `f287348e` 已删除共享额度特判。本仓运行时代码一致，旧测试和 API 文档仍要求特判。区分普通限流、仅旧码、旧码加额度类型、仅额度类型，分别检查三种发送状态。 |
| `connect_and_migrate_should_apply_all_migrations_once_and_reopen_cleanly` | 全新建库及重开后实有 74 张表，旧清单 73 张，差集仅为迁移 0122 的归档表。补上表名，保留完整表清单、迁移数、重开和数据保留检查。未修改任何 SQL。 |

## 验证范围

使用指定隔离环境、回环服务和合成数据。未新增迁移，未引入插件、上游 API Key 账号、主动互联，
未恢复 SIWC、Excel 或托管 State。未调用真实上游、运行远端 GitHub 工作流、发布或部署。

- `cargo test --locked -p gateway-api --test main replayed_chat_stream_delivers_one_role`：
  原实现交付 5 帧，预期 3 帧；接入后相同用例通过。保留后续正文和终态。
- `cargo fmt --all -- --check` 和全工作区 `clippy --all-targets --all-features --locked -- -D warnings`
  通过。按 `cargo test --workspace --lib --test main --no-run --locked --offline` 的 21 个目标
  分批运行，使用 PostgreSQL 18、Redis 8。首轮与复测按目标及用例去重后 5,379 项通过，
  1 项按仓库设置忽略（Mihomo 需下载外部内核），无剩余失败。这不是单次全绿的 CI 结果。
- 复测：API 713 项、OpenAI 集成 1,492 项、应用集成 62 项分别整组通过。Store 集成首轮
  804 项通过，唯一失败的建库重开用例补正清单后单独通过；原有归档与成本历史升级用例通过。
  在独立的 Redis 命名用户环境下另跑 123 项 Redis 集成测试，全部通过，不计入新增用例。
- `pnpm install --frozen-lockfile`、`pnpm test`（844 项，无跳过）、`pnpm format:check`、
  `pnpm build` 通过。使用 Node 26.15.0 与 pnpm 11.7.0，未构建完整发布镜像。
- `frontend/tests/browser/` 下的 `account-oauth-onboarding.mjs`、`team-maintenance.mjs`
  在 Chromium 和 WebKit 通过，覆盖导入、母号标记、筛选、维护操作及桌面和窄屏布局。
- 按清单及锁文件核对：前端 10 项声明、解析版本和完整性摘要一致，后端上游更新的 28 个包
  版本和校验和匹配；本仓另有 `jsonschema-macros`、`jsonschema-macros-core` 两项同步至 0.65.0。
- `actionlint` 使用现有工作流参数；发布脚本测试 44 项、发布预检合同、Python CI 测试
  18 项通过。用示例配置在临时目录执行 `docker compose config --quiet` 通过；
  `sha256sum -c .frozen-sha256` 覆盖全部 120 个迁移文件。
- 核对三张 Issue 表单的 YAML、字段和必填项，以及本轮 18 份文档的 105 个本地链接。
  未在 GitHub 实际发帖或验收在线表单渲染。

## 两轮合并后的复查

仍以 `a1640b76` 为官方依据。以下结果单列，不与上面的首次合并验证累加。

| 范围 | 官方依据与本仓处理 | 回归证据 |
| --- | --- | --- |
| 凭据一致性 | 官方 `credential/repository.rs` 核对解码类型与账号声明。本仓运行时读取、选号后重读和手动刷新共用 `decode_for_account`，不一致时沿原入口返回无效凭据。 | `runtime_rejects_mismatched_oauth_account_kind` 修复前失败、修复后通过。 |
| 选号 | 对照官方 `credential/eligibility.rs` 的模型、Images 和 Live 套餐判断。本仓无上游 API Key 账号或插件路由，`account_in_scope` 仅允许原生 OAuth；保留作用域、模型和路由限制，未知套餐不当作 Free。 | `selector_excludes_mismatched_oauth_account_before_leasing` 修复前失败、修复后通过；既不申请租约也不读凭据。 |
| 混合导入 | 官方 `admin/document.rs` 可将 `api_key`、`apikey` 分流至密钥导入。本仓先筛平台，对明确属于 OpenAI/Codex 的这两种 `type` 及已退役的 `siwc` 在解析文档时拒绝，忽略大小写及首尾空白。这是按本仓支持范围做的限制，不是官方独立的 SIWC 拦截。 | `mixed_import_does_not_treat_other_openai_account_types_as_oauth` 修复前失败、修复后通过；另验旧 OAuth 可导入及其他平台跳过。 |
| 近七日用量 | 参照官方 `account-quota-summary-cell` 的正数展示和紧凑行不重复显示。本仓 `AccountQuotaSummaryCell` 在没有额度窗时仅在头部显示正数，保留周期、费用和账号类型。 | `account-quota-countdown.test.mjs` 的正数、零、未知三例均先失败后通过。 |
| 生命周期 | 参照官方 `credential/contract/capacity.rs`、`workers.rs`、`credentials/initial_quota.rs`。只补断言，不改运行逻辑。 | `cancelled_or_timed_out_session_claim_returns_the_only_lease` 验证唯一名额可复用；`cooperative_shutdown_propagates_cancel_before_dropping_all_guards` 覆盖免租约任务；`authorization_receipt_replay_skips_exchange_commit_and_quota_even_after_cleanup_failure` 验证两平台重放只重新发布相同版本，不重复提交和首查。 |

- 隔离环境运行 `provider-openai`、`gateway-admin`、`gateway-host` 的 `--lib --test main`，
  2,366 项通过，1 项按仓库设置忽略（需外部内核的 Mihomo 测试）。本次复查不改 Redis 逻辑。
  工作区 `cargo fmt --all -- --check` 及这三个包的 `clippy --all-targets --all-features --locked -- -D warnings`
  通过。格式调整后复跑 12 项，覆盖上述后端回归、旧导入、模型和套餐边界，全部通过，不重复计数。
- 前端 847 项通过，检查和构建通过。`post-v3360.mjs` 在 Chromium 的 1440、390、320 像素宽度
  验证近七日显示和横向溢出。未改变用量采集或结算。
- 补充本仓 [候选升级计划](../deploy/upgrades/v3.69.0.json) 和[升级说明](../deploy/verified-deployment.md)。
  从 `v3.68.0` 仅新增迁移 `0122`；119 个旧 SQL 摘要不变，全部 120 项冻结校验通过。
  临时 Git 树验证计划匹配及版本、目录不匹配时的拒绝路径；发布 Python 测试 77 项通过。
  PostgreSQL 18 合成数据演练覆盖空池、混合池、备份恢复、归档、空组及下游绑定、成本引用、
  排班和出口保留、配置版本及禁止旧类型写入。未更新正式版本，发布前须按实际版本和主线迁移目录复核。
