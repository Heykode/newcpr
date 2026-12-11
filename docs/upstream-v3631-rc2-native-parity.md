# CPR v3.63.1-rc.2 原生接入核对

## 固定范围

- 上次官方基线：`1f576de40c9f38b416421c14a5179653a7773f3a`（v3.63.0）。
- 本次官方目标：`66a9e4798f1400985c62b24d2b699f8414a93cd5`，另接入后续 GIF 修复 `8cc94aa5241e9b3834cdf81d10d1e974ed83f5c3`。
- NewCPR 起点：`5cfd52036d4011768a513975b1996e0a6ef4dc93`。保留此前两笔团队维护提交；这不是线上已部署版本的声明。
- 采用官方 Client Key 会话域。保留 NewCPR 账号凭据、持久设备、出口、并发和原生续接所有权合同。
- 排除插件管理/加载/执行、上游 API Key 账号、Excel/BPS 和废弃团队大整合。下游访问 CPR 的 Client Key 属于本次范围。
- 本记录描述源码集成与 OVH 隔离验证；本轮未提交、推送、打标签或部署。

## 逐提交清单

| 官方提交 | 行为 | 本地处理与实际入口 |
| --- | --- | --- |
| `b0ac9e202d25` | 插件账号页补分组 | 排除。逐行核对只有 `list_plugin_accounts` 和专属测试；既有 `account_groups_by_account` helper 未改变，普通账号列表已读取分组，无公共增量可提取 |
| `90567b7af822` | Cookie 写回保留模型目录 | 接入 `ProviderAccountStore::compare_and_swap_session_data` → Pg CAS；Cookie capture/clear → repository → catalog publication；选号 lease 冻结目录供 Fast、none 和 cyber 使用 |
| `38cd5ff5a68a` | 额度预热携带安装身份 | 接入 quota warmup 的 `client_metadata.x-codex-installation-id`，沿用账号设备与出口 |
| `283a7e1ccef5` | 排班加载不跳动 | 本地 account-schedule 保留控件尺寸，初始 policy 未加载时 invisible + inert |
| `206d102a2acc` | 点数消费标记、使用日志提示 | ProviderAdmin 解析本次响应额度头，Store 列表投影 → admin enrichment → API `quotaCreditsUsed` → 用量单元格；平台、Fast、模型、传输、错误、压缩和操作提示均接入 |
| `5a5293ae9849` | 订阅预测排除点数消费 | Provider observation 写标记；analytics source/projected/pending 与分组学习查询一致排除；不修改账单、累计费用、学习门槛或账号列表预测公式 |
| `54fc322e7de5` | 管理员 Key 遮罩弹窗 | 共享 ApiKeyResultDialog；管理员遮罩、复制完整值、退出清理；下游 Key 保留完整展示和 CCSwitch |
| `26a0ea235e3c` | 换号保持会话缓存标识 | 普通 Generate/Search/images/compact 使用可信 Client Key ID；无调用方 Key 的后台请求与 Live 使用安装身份；HTTP/WS 共用映射 |
| `125792d8ba0f`、`a0c3e63395e6` | RC1 版本和发行索引 | 不覆盖 NewCPR 的版本和发行索引 |
| `0281359cf6e9` | 点击操作时先关闭提示 | IconHintPopover 的捕获阶段关闭后执行既有按钮操作 |
| `5e8fe56bec3b` | 计划重置卡参与周额度排序 | 读取本地身份绑定的自动策略/库存/消费账本；Core 取未来计划与自然重置中较早者；实际消费与排序共用 jitter；确认消费清理旧卡 |
| `50fef4b037e4` | Chat 工具历史与图片 | 公共 parser 和 Responses/Messages/GenAI converter；OpenAI provider Chat 预处理缩短超长调用 ID、规范工具名并反向还原；保留显式跨消息匹配及 JSON 文本内图片 |
| `69cbbf94757c` | 默认 cyber standard | 仅 OAuth Generate、未显式传 access_programs、选中账号的目标模型目录明确允许时补入；null/空对象/显式值保持原样 |
| `0c8d3a596082`、`66a9e4798f14` | RC2 版本和发行索引 | 不覆盖 NewCPR 的版本和发行索引 |
| `8cc94aa5241e9b3834cdf81d10d1e974ed83f5c3` | GIF multipart 数字字段 | `frame_count` / `frame_duration_ms` 在真实 images multipart 入口按数字传递，复用现有字段校验 |

UI 子模块固定比较 `fb50a673cda3eb3537f79894c8460492036fc263` → `4da014a8a93812dae740fa9d1bdc58a211e30ca2`。变化是 Popover 箭头几何及测试；适配到内置 BasePopover，保留 cp 主题、focus/updatePosition 和现有消费者，不引入另一套 UI 包。

## 必要适配和错误边界

### 会话身份

官方 hash 使用 `codex-client-key-correlation-v1` 域，输入可信 Key ID 与原始标识；无 Key 时使用 `codex-account-correlation-v1` 与 installation。均保留官方零字节分隔及 UUIDv7 时间字段。同 Key 同原始会话换号仍相同，不同 Key 隔离；这不说明上游风控风险降低。

NewCPR 保留冻结 identity seed 和原值反查，以避免重试/重放重复 hash。仅 Provider 已提供 Key 和安装身份时合成完整 session/thread/window；底层无完整身份的调用只映射已有标识。保留本地 `conversation_id` 头别名。诊断 Provider 保留内部 Key，以继续执行跨 Key 续接校验；独立后台预热不伪造调用方 Key。Live 沿用创建时冻结安装身份。

保留已有对象形式 metadata 的额外换号清理；官方字符串分支与原生 response ID、turn-state、Cookie 所有权处理继续有效。设备和 WS 池仍按账号/Key/有效画像隔离。真实出站测试同时检查原始输入不变、hash 独立参考结果、凭据/设备差异及增量历史，不能用成功响应代替续接验证。

### Cookie 和目录

本地 Pg 同事务只推进凭据/预热 revision、更新时间及同套餐目录 revision，不改资料、分组、额度、错误或调度状态。复用持久设备锁；冲突返回原有 revision conflict。CookieDataUpdate 只暴露 cookies，令牌刷新不能借用此接口。

目录在 Pg 提交与内存发布之间按对应版本等待；取消由 RAII 释放。迟到成功/失败均不能覆盖更新版本，原目录内容和获取时间不重建。请求沿用已冻结目录；缺失目录继续原有可用性规则，Fast/none/cyber 不推测权限。

### 计划卡排序

官方使用其自动化状态，本地使用现有 Pg 策略/库存/消费账本；不引入第二套后台用卡器。只读已启用、身份匹配、未来且无剩余周额度条件的临期计划，待确认/执行中任务不作为确定计划。它只改变排序，不让耗尽账号变为可用。

仅周额度优先策略、多账号完整候选读取计划，其他策略、诊断、单账号和会话投影命中跳过。50ms 超时/数据库错误恢复原排序。普通选号与 Redis 状态并行读取。自然重置更早或计划已过期时仍使用自然重置。

确认 reset/already_redeemed 后，同一消费事务清理匹配库存，即使自动化已停用；按返回卡 ID 优先、请求卡 ID 次之，没有卡 ID 则撤销旧库存。身份变化不清理另一身份。计划读取只排除同身份已消费的匹配卡；另一张卡的成功记录或明确拒绝记录不撤销当前有效计划。同卡迟到库存回写仍被消费账本挡住；无卡 ID 时保留库存观察时间边界。事务失败不能触发新的上游消费，原请求沿用持久账本和未知结果保护。

### 点数、Chat 和 UI

点数标记只依据本次活动桶耗尽且有可用/无限点数，其他桶或仅有余额不够。列表从保留的响应头计算；预测从持久 observation 标记读取，历史无标记数据不追溯猜测。分析汇总对当前源做同快照点数扣除，保持 pending 更正和永久累计账本。

Chat 转换保留原入口校验、鉴权和现有错误出口；native Responses 不经过 Chat 专用工具名/调用 ID 规则。GIF 数字进入现有 multipart JSON 字段构建，未改变文件交付。

本地没有官方独立 UsagePerformanceHeader；该提交仅缩小其帮助入口间距，当前组合“性能”列无对应入口，因此不新增列或改变指标语义。AccountUpstreamBadge 的提示属于被排除的上游账号标识，其余用量提示已逐项接入。后台 Key 清理使用本地 BaseModal.afterLeave，防止关闭动画空白或迟到回调清除新 Key。

验证此前团队维护提交时，修正页面 `workspaceId` 的可空类型，并让导入 adapter 直接接收已有 `CredentialImportCommit`，消除重复拆参和 Clippy 参数数量错误；团队测试用词法作用域明确释放锁，保留原断言。普通导入、新账号入池、团队工作区入池的模式及参数保持原值；未增加离队保护或更改请求准入。

## 验证证据

全部构建、测试和浏览器运行位于用户指定的隔离验证主机，使用合成账号、回环协议和独立数据库/Redis。无生产改动或真实上游消费。

- 已通过：gateway-core 629、gateway-protocol 215、gateway-api 704、gateway-admin 538 项集成测试。
- 已通过：前端 809 项测试，类型检查、变更文件 ESLint、生产构建；Chromium/WebKit × 390/1280 × 明暗主题共八组交互与几何检查，并人工查看截图。
- Cookie 并发发布、真实 Pg 保留目录与点数预测源/投影/学习/累计一致性已覆盖。
- 重置库存遗漏已通过新增测试证明修复前失败；修复后重置卡 18 项测试通过。
- Provider、Store 最终回归、新增边界和静态检查已在 OVH 完成：Provider 1,444 项当前测试全覆盖，其中本轮相关 251 项通过；Store 790 项当前测试全覆盖，其中本轮数据库/Redis/导入回归 145 项通过，备份恢复回归 1 项通过；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。前端 809 项测试、类型检查、变更文件 lint、生产构建，以及 Chromium/WebKit × 390/1280 × 明暗主题 8 组浏览器检查通过。

运行适配的主要测试落点：`providers/openai/tests/provider/contract/{correlation,identity_isolation,raw_identity,cookies,reasoning_effort,chat_tools}.rs`、`tests/transport/{headers,qx_application,qx_profile,websocket}`、`gateway-store/tests/postgres/{reset_credits,provider_accounts/auth_recovery,provider_accounts/quota_forecast}`、`gateway-core/tests/account/quota_reset_priority.rs`、`gateway-api/tests/openai/images/multipart.rs`。原始日志/截图在仓库外，只有此脱敏结论进入源码。
