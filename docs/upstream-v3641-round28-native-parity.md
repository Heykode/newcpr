# 官方增量：严格亲和额度等待与登录设备

承接[第 27 轮](upstream-v3641-round27-native-parity.md)。NewCPR 基线 `v3.77.0`
（`a39da65ba465763fee0f182dfb685283e5e9651f`），上轮部署记录的源码为同树 `28c251d9d`。
官方 `b8f8fac510f91989f6cba2713906b114cbe202b2` 到 `db1d0aff76de62a4faa5cc7f1d41e80a10a61b39`，
共 6 笔、17 个文件。两端 `modules/ui` 均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
两笔设备修复晚于官方 `v3.70.0-rc.2`。本轮未连接生产环境。

## 接入对照

| 官方提交 | 本地落点与差异 |
| --- | --- |
| `0e4f766daa` | 官方 `selector/scheduling` 对应 OpenAI `credential/selector/{mod,capacity_wait}`。即时、等待、重扫和晋升重读均排除暂停账号，撤销仅为该暂停设置的 `QuotaPolicyFiltered` 及 `provider/observation` 的拒绝映射。普通严格子线程留在有界队列，等待恢复或跟随根绑定。 |
| `5047ec2947` | `credential/devices/service::identity` 不再要求可选工作区 ID。账号列表 `AccountQuotaPanel` 经管理端查询、单台和全部登出入口进入同一服务。现有 `account_request` 和 `transport/devices` 已支持不发送缺失字段。保留 OAuth、到期、凭据版本、身份与维护出口复核，当前设备和凭据会话不得单独登出；401 不自动刷新或重放。 |
| `db1d0aff76` | `AccountDevicesModal` 查询使用静默请求，加载、查询失败、空列表、操作错误分别展示。仅有效列表显示全部登出并保留确认。沿用本地请求代次和取消保护；简中、繁中、英文更新，按用户选择排除日语。未改变 Team 维护页面。 |
| `00339036a0`、`2dee6cb805` | 官方版本说明、版本号和预发布渠道指针。吸收新增行为到 `docs/api.md` 与现有规范；上轮已接入的请求诊断、WS 上传、分组和模型组规则不重复引入。NewCPR 独立版本及渠道不覆盖。 |
| `5afe2f0a26` | 各语言 README 和赞助图片，无开发规范、代理、CI 或运行逻辑增量；不引入推广。 |

## 调度边界

Responses HTTP/WS 和原生 Provider 端点共用 `select_inner`。普通等待关闭时，
`select_unfrozen` 仍能从即时选号转入严格跟随；开启时直接进入 `select_with_capacity_wait`。
保留 NewCPR 的 Redis 等待租约、共享截止、冻结范围、实时并发和取消清理。
等待时重读最新授权内候选，避免沿用入队前的暂停原因；重建排除集合时仍执行本请求的代理排除，
额度恢复不代表该账号满足其他资格。固定账号、精确续接、质量复测、生图借号和 Preferred 仍走各自规则。

`IneligibleSessionAccountTimeout` 经 `SessionBound`、`map_selection_error` 到 Core 仍为
`ConcurrencyQueueTimeout`、未发送、禁止重试。HTTP 和 WS 映射 `429 concurrency_queue_timeout`。
额度暂停、模型失权、范围外和普通并发超时分别报告，不泄露范围外的账号状态。
队满、取消、真实策略拒绝不改写。不增加独立时钟或插队路径；严格等待仍可能占据 FIFO 队首。

## 复查修正

- 旧适配把即时选号的候选投影失效当作真实凭据冲突。对照官方 `selector/scheduling`
  的 `refresh_candidates`，`select_snapshot` 用 `Ok(None)` 请求完整重读，`select_unfrozen`
  在同一冻结范围内跳过缓存复用，仍重读会话绑定并发布新投影。凭据版本冲突及租后账号事实
  变化仍计入三次重试上限，准入竞争仍受取消与截止约束。等待路径沿用自己的重扫循环。
- 等待回退的旧分支仅追加排除项，导致已恢复的候选仍不可选。重读候选池后与正常重扫共用
  `reload_wait_exclusions`，按当前额度、代理和会话策略重新判断，保留本请求排除及已确认的坏凭据。
- NewCPR 的额外保护：官方对未确认的登出回执使用临时提示；本地管理接口可用 HTTP 200
  返回 `problem`。按本地设备管理合同，`request_unconfirmed`、`sign_out_unconfirmed`
  与身份变化一样清除旧列表，在弹窗内保留错误，等待手动刷新。其他问题仍按原规则处理。
  没有改动设备请求、重登或 2FA 维护流程。

## 首轮隔离验证

- 旧实现上，`quota_pause_preserves_strict_child_owner_and_other_modes_can_use_backup` 和
  `strict_child_wait_rechecks_quota_pause_and_releases_queue_slot` 均得到 `RequestPolicyDenied`；
  `strict_child_waits_for_quota_recovery_or_parent_migration` 在 95% 上限、96% 观测时未等待。
  `oauth_import_without_workspace_supports_device_management_without_refresh` 导入成功，查询被本地拒绝。
- 修复后 OpenAI 定向回归 73 项通过，无忽略项。包含上述四项、普通等待开关、排队中途暂停与恢复、
  队满与取消清理、恢复至 10% 后复用原账号、根迁移后跟随、模型失权、精确续接、代理排除、
  设备保护与 401 不重试。模拟上游检查了无工作区时的查询、单台登出前后复核和全部登出。
- 旧弹窗在初次加载期间仍有全部登出按钮。前端账号额度、状态及三语词条单测 23 项通过。
- 独立 PostgreSQL、Redis 环境串行执行 API 5、Core 20、Store 52 项，均通过且无忽略项。
  `strict_child_quota_timeout_preserves_reason_on_http_and_websocket` 验证同一 Provider 错误在
  HTTP 和 WS 的状态、正文与错误码；同时覆盖管理端鉴权及确认、共享截止、原生续接恢复、
  Redis FIFO、队满、租约晋升、取消释放与根绑定更新。与前述 Provider 用例合计 150 项。
- Chromium 使用模拟接口运行 `upstream-v3690`（1280、390、320 像素）与 `account-credits`
  （1440、390、320 像素）均通过。覆盖加载、失败、刷新恢复、旧设备清空、切换账号、
  登出确认和账号列表入口的成功空列表。`vue-tsc`、改动文件 ESLint、Rust 格式检查及
  前后端验证副本校验通过。

Provider 的额度变化使用测试租约协调器，真实 Redis 队列和 API 错误交付分别验证。
未运行全仓测试或真实上游端到端请求，未对真实设备执行登出。

## 复查隔离验证

- 修复前 `projection_refresh_preserves_the_credential_conflict_budget` 在缓存失效后再发生三次
  凭据冲突即报 `AccountSnapshotChanged`；`changed_owner_and_lease_contention_refresh_the_complete_pool`
  固定路由后，停用缓存账号被误记为 `account.snapshot_conflict`。
  `fallback_rescan_rechecks_recovered_quota_but_keeps_attempt_exclusions` 在额度恢复后仍报
  `NoEligibleCredential`。以上为模拟存储与租约的确定性复现，不代表线上已发生并发故障。
- 旧弹窗收到单台登出未确认回执后，仍显示旧设备。修复后 `upstream-v3690` 三种宽度通过，
  覆盖单台及全部登出未确认、刷新恢复与请求次数。账号额度、状态、标记及多语言单测 64 项通过，
  改动组件与浏览器脚本的 ESLint 检查通过。
- 修复后 OpenAI Provider 定向测试 211 项通过，零忽略。上述三项均通过，另覆盖健康缓存复用、
  停用、冷却、租约竞争、三次真实冲突后仍可成功、第四次仍冲突则停止、严格归属与取消、
  请求和代理排除、WS 传输资格、设备管理。`account-credits` 两个平台各三种宽度通过；
  `vue-tsc`、改动文件 `rustfmt --check` 和前后端副本校验通过。
- 复查未重跑独立数据库、Redis 或全仓测试；未使用真实账号或真实上游。
