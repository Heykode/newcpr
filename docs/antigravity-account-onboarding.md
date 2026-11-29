# Antigravity 账号添加与采购成本修复

## 固定基线

- 本地：`3a0478e9ef9f403570f3afaeeef99a7740e661de`。
- 部署源码：`480340afdab00f9293d9024cb64d86def508a29f`，v3.58.0。
- 官方核对目标：`95a89e9010fc0d8dc3f722bba1ade55d5a6e8045`，v3.59.0。
- 本次仅同步账号添加与授权完成相关公共流程，不是全量 v3.59.0 合并。

## 根因与处理

Google OAuth 与账号文件导入均通过 Provider 验证 Google subject；Antigravity 没有
Codex 工作区 ID。0057 的采购成本绑定同时要求 user/workspace 非空，导致填写金额后
账号、设置与成本的保存事务失败。错误发生在 Store，不能归因于 Google 回调格式。

0108 仅为 Antigravity 使用 provider + Google subject 建立成本绑定；账本的空 workspace
表示此平台不存在工作区，账号自身的身份字段保持原样。Codex 继续使用非空 user +
workspace，金额与消费账本不改动。迁移回填已有 Google 账号的绑定，不追认无身份快照的
历史请求；已有累计消费但无绑定时标记历史覆盖不完整。邮箱不作为成本身份。

## 差异与实际接入

| 行为 | 官方来源 | 本地入口/适配 | 验证 |
| --- | --- | --- | --- |
| Google 回调解析、state 校验、令牌兑换 | providers/antigravity/credential 的 oauth.rs、authorization.rs | 固定源码相同，不重写解析器；经过 native OAuth 路由 | Provider 既有正反例 |
| Google 账号文件解析 | 同目录 documents.rs | 固定源码相同，仍使用官方 accounts/credential 文档；不猜测第三方平铺格式 | Provider 文档测试 |
| 采购成本 | 官方无此本地扩展 | 0108、purchase_costs；导入、OAuth、编辑共用绑定规则 | 真实 PostgreSQL 失败前/修复后、历史升级与 Codex 隔离 |
| 完成回执 | Admin model、credential_mutation、credentials/flow；Store provider_accounts/authorization | 0109、AccountStore、原生与 OpenAI complete 入口；Provider/flow/owner 摘要绑定 | 并发、owner、回滚、持久化、过期测试 |
| 账号与回执同事务 | 官方 Store authorization.rs | 复用本地 import_in_transaction/rotate_in_transaction，保留设备身份、出口、State 保留、成本、重登与审计 | 既有账号 Store 回归及回执写入失败整体回滚 |
| 提交后的 OAuth claim 清理 | 官方 credential_mutation | 已提交且有回执时，Redis 清理失败只记录警告；数据库失败仍 abort claim | Admin cleanup failure 与成功重放 |
| 首次额度查询 | 官方 publish_credentials_and_observe_quota | native 导入/OAuth 发布后异步查额度；OpenAI 保留既有首查，回执重放不重复查 | 慢查询不阻塞、失败不回滚、只查一次 |
| 前端授权生命周期 | 官方 useAccountAuthorization | 保留本地双步骤、模板与 2FA；冻结 provider/settings/监测模板，返回设置/切换平台时清除授权，取消与迟到结果隔离 | 前端单测与真实浏览器模拟接口 |
| 账号模板 | 本地 account_templates 与 AccountCreateModal/model | 保留原合同：模板不存采购价格，用户填写金额随导入/OAuth 提交；应用模板不覆盖已有成本 | 模板、成本、跨平台参数回归 |

回执仅保存摘要、账号 ID 与 revision，有效期为官方的 24 小时，成功写入时有界清理。
保留在现有业务备份中，恢复后过期校验继续有效；不保存 flow、code、callback 或凭据。
它解决已提交后丢响应/重复确认，不承诺恢复首次事务失败前已被 Google 消耗的一次性 code。

## 保留与排除

- 保留 NewCPR 的 SQLx/PostgreSQL、设备身份保护、独立维护出口、成本账本、模板及质量监测。
- 不引入插件管理/执行、上游 API Key 账号或主动互联产品。
- 没有修改 Codex 请求准入、WebSocket 建联额度、调度、推理转换或费用计算路径。
- 官方 Box 表示与本地内存表示不同，不属于服务行为；本次不做无关类型重构。
- 本地 Store 没有官方 with_cleanup 错误容器；回滚失败使用现有 Unavailable 错误边界，保留原错误类别诊断。
- 普通导入与凭据轮换保留本地原有的连接数据库前参数校验；OAuth 在查回执后进入共享事务时同样校验，防止事务提取改变非法参数的错误优先级。

## 验证记录

全部编译、测试与浏览器验证在用户指定的 OVH 验证环境执行，使用隔离 PostgreSQL、
Redis 和模拟上游；本地只做源码编辑、比较与结果整理。

- 成本根因：`google_purchase_import_uses_verified_subject_without_codex_workspace`
  在旧代码真实失败，修复后通过；没有 workspace 的 Google 账号可填写采购金额，
  未验证身份仍被拒绝，同邮箱不同 subject 不串账，删除后重导可恢复原成本绑定。
- 账号 Store：原有账号、成本、工作区、设备、出口和 State 保留回归通过。
  新增授权回执覆盖并发提交、重放、owner 隔离、持久化、整体回滚和过期回收。
- 升级与恢复：新增迁移首次应用/重开、Google 旧账号绑定、Codex 整行及账本保留、
  业务备份恢复通过；恢复同时核对 Google 成本绑定和授权回执。迁移冻结摘要全部通过。
- 后台管理 477 项、API 账号接口 84 项、Antigravity Provider 115 项测试通过。
  后台模板夹具已注册 Antigravity，与实际启动时的三个原生 Provider 一致。
- Codex `loopback_reauthorization_rebinds_selected_account_and_rejects_incomplete_identity`
  集成测试通过，覆盖重新授权后的身份绑定和设备安装 ID 保留。
- 前端类型检查、60 项添加/成本/模板/出口测试通过；补齐返回步骤后的授权失效处理后，
  账号导入单测最终 43 项通过，相关文件 lint 通过。
- 浏览器模拟接口验证 Google/Codex 带金额与模板的 OAuth、返回修改金额后重新生成链接、
  旧模板预填/重开及 1440/390/320 宽度；截图已检查，没有发现裁切或遮挡。
- 事务提取的参数校验顺序回归已复现；恢复后导入子集 4 项、轮换子集 9 项、
  授权子集 13 项及 Codex 重新授权集成用例通过（子集存在重叠，不合计为独立用例数）。
- Admin/Store/API 的 all-targets、all-features Clippy（`-D warnings`）通过；最终
  Store 小修正再次通过同等检查。本地与 OVH 的 29 个变更源码/测试/迁移文件摘要一致。
- 未对生产应用部署本次代码，未使用真实上游推理请求验证；不将模拟 OAuth 兑换和
  浏览器接口测试描述为真实 Google 网页登录。

本次包含 0108、0109 两项数据库迁移，后续发布应按仓库的版本迁移部署流程处理，
不能作为无 schema 变化的普通快速切换。
