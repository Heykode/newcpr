# 原生能力对照：第九轮（验证中）

本轮基线 `cd3fd5dd184fc2b9463aed20ca71a189d1faaf82`，目标为
`f287348ed29ba33ffb092912d3f2881eddb2df50` 和
`1e96483accfb21acb260e90f101bd09fcd96ef5b`。合计 159 条上游路径。
这是适配记录，不是发布或全量等价声明。

| 上游范围 | NewCPR 对照点 | 保留差异与验证边界 |
| --- | --- | --- |
| SIWC 退役 | `0122_retire_openai_siwc.sql`、账号授权及导入、凭据、传输、刷新、Redis 模型探测、账号编辑 | 保留旧迁移与历史统计标签；额外归档账号出口覆盖。组和下游 Key 保持绑定，空组不得退化为无组授权。 |
| OAuth 文件与传输 | `credential/admin.rs`、`credential/oauth.rs`、`transport/request`、`provider/mod.rs` | 非 OAuth 标记不能降级为令牌导入。保留同主体出口、工作区身份、维护代理、显式 HTTP 和原连接续接限制。 |
| 目录与推理档位 | `credential/catalog`、`selector/model_eligibility.rs`、`gateway-protocol/src/openai/codex.rs` | 已有目录快照和冻结模型范围；保留原生 Daybreak 及数字档位，普通 OAuth 不删除配置更新。仍需核验端到端行为。 |
| 管理端 | `use_case/accounts.rs`、`native_credentials.rs`、`openai.rs` | 列表和详情共享透支窗口投影。现有批量更新按平台通知后统一发布，首次额度读取与账号提交分离。待回归发布次数、读失败与回执重放。 |
| 下游 Key | `model/client_keys.rs`、`admin/client_keys.rs`、`postgres/client_keys.rs` | 复用 `validate_for` 校验值类型，查询核对排序和方向；保留现有选项分页和请求配置。 |
| 调度与费用 | `engine/retry.rs`、`engine/coordinator.rs`、`engine/execution.rs` | 准备失败与流失败共用路由预算；保留指定账号、换号豁免、等待预算与前次 401 处理。未启动结算、取消与交付顺序待回归。 |
| SSE 与 WS | `openai/responses/http.rs`、`openai/responses/websocket/forward.rs`、`provider/observation.rs` | 本仓直接交付，不引入插件中间件。待核实待交付状态、终态、取消移交及断开后的租约释放。 |
| 凭据反馈、xAI 与 Antigravity | `credential/selector`、`provider/failure.rs`、`transport/inference.rs`、`transport/network.rs`、对应合同测试 | 沿用本仓 Cookie CAS、迟到反馈和代理限制。xAI 容量与空响应信号由传输层持有。待验证模型冷却、代理握手和迟到额度反馈。 |

不引入上游插件、上游 API Key 账号、主动互联，不恢复已退役的 Excel 或托管 State 入口。

## 验证记录

- 隔离环境前端单测 844 项通过，无跳过。`vue-tsc`、ESLint、Vite 构建通过。
  Chromium 与 WebKit 的 Google 和 Codex OAuth 导入回归通过，覆盖 1440、390、320 三种宽度。
- Rust 全工作区 `cargo check --tests --all-features`、`cargo clippy --all-targets --all-features -- -D warnings`、
  格式检查、迁移冻结摘要及 `git diff --check` 通过。静态检查不替代测试执行。
- PostgreSQL 18 合成数据从初始迁移升级至 0121，再分别验证 0122 的空池与混合池：
  空池版本不变；混合池归档旧账号、成员与排班，保留组、下游 Key 关系、历史成本绑定和同主体 OAuth 排班，版本增加一次。
- Rust 全量测试构建受验证机内存与磁盘限制，未完成旧版失败对照、运行时测试、Redis 集成和发布前检查。不得据此发布。
