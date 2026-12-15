# 原生能力对照：第十一轮

上次官方基线 `a1640b762170828b66f0e0cb1eb335ee0aa04675`，本次固定到
`dab1690fcc01adeb66ef538ed5c40530e0cade12`。14 笔、208 条路径。UI 子模块另核对
`e010644435ad9b15f700f72b333e20a727667e11` 到 `dfa356f2b41868768d390b420ac21ae74c9b22e3`。
NewCPR 工作树基线 `c51c2b93db252b4c69d10bb02c4f6b12987c2cff`，不代表已部署版本。
本轮只做源码适配和隔离回归，不读取或更新生产环境，不增加迁移。

## 逐笔对照

| 官方提交 | 实际接入、调用点与保留差异 |
| --- | --- |
| `f35f9b5a` #894 | `RuntimeSnapshotHandle::publish` 先替换快照并清除暂停时间，解锁后释放旧引用。原生 HTTP/WS 继续执行已有的首角色帧重放、交付后禁止重试和去重规则。插件请求阶段、代次目录隔离、运行时回调、插件出站及管理框架没有本仓入口，不引入。 |
| `5d96fa20` | 仅官方 RC 版本号，不替换 NewCPR 的版本。 |
| `1e50adef` | 仅官方 RC 发布通道，不让本仓升级器安装上游产物。 |
| `15a7b256` #896 | `UsageTimeRangePicker` 与 URL 草稿共用 `usageTimeError`。本仓保留秒级输入、今天、昨天、近 7/30 天及同次应用；后端已有 `TimeRange` 的正区间和 366 天限制。起点不限最近 30 天，实际能查到的历史由保留期决定。 |
| `ea110ca3` | 锁定 `ecdsa 0.17.1`、`elliptic-curve 0.14.3` 及依赖所需的 `crypto-bigint 0.7.11`、`ctutils 0.4.8`。不整体覆盖本仓锁文件。 |
| `2dfd7d2a` | UI `9e3651e`、`8cf0e8d`：本仓 `BaseTablePagination` 只有可见页码组参与位移动画，首页跟随上一页，隐藏方案继续测量。`SidebarNav`、`SidebarEntry` 不再全局禁用悬停，保留本地折叠标签动效和减弱动态效果设置。 |
| `891c481e` | 把平台私有数据采集、写入、读回、解释、展示和导出追踪要求并入现有后端质量规范。 |
| `46f0da5d` | UI `dfa356f2`：`BaseModal` 复用 `--app-titlebar-inset`，`useModalDrag` 同时观察面板和遮罩尺寸；内容切换及可用区域改变后重新约束拖动位置。 |
| `a41e3c7c` | WebSocket 历史重放详情、用量对照及诊断导出，见下表。不新增自动重试或主动重放。 |
| `862a432e` | 清理 `close_policy` 的空请求参数、未使用的操作错误、无调用的 JSON Lines 观察分支和聚合入口常量参数。OpenAI、xAI 继续走原 SSE 分帧；连接测试仅接受布尔 `success=true`，错误仍按 `error` 解析。趋势图删除未传入的样式和坐标参数。其余差异见下文。 |
| `70a04d50` | Dashboard 指标及趋势、账号概览、分组监控和用量卡按实际可用宽度布局。`RequestTrendCard` 窄卡改为逐行显示以保留单位，`WireProfileCard` 原已换行。保留分组置顶、翻页、告警、费用五项与图表。`UsageDiagnosticCard` 仍占整行，因多出 Key × 模型及其分页，七项分段与下拉在 48rem 切换，选项、加载禁用和查询共用。未引入上游 UI 依赖。 |
| `1cdb183f` | 按相同键且旧译文一致的条件更新账号、概览、用量和设置英文文案；管理密钥状态说明允许换行。错误保护表单保留本地较宽的两列布局。英文标签、可用宽度及弹窗检查并入 `docs/theme.md`。 |
| `6fe16fbc` | `UsageQueryFilters` 内日期与平台同排，紧凑模式平台菜单与宽屏分段使用同一选项和筛选状态。保留错误排查与请求共用的筛选面板。 |
| `dab1690f` | `BaseTable` 操作列按按钮数取基础宽度，右侧固定、内部左对齐。覆盖账号、排班覆盖条、分组、下游 Key、代理及关联账号、请求和错误、定价、备份、隐私规则。账号头像原已禁止收缩，保留手机卡片显式尺寸。 |

## 重放诊断

| 阶段 | 接入与错误边界 |
| --- | --- |
| 请求准备 | `provider-openai` 生成按客户端隔离的轮次指纹；父响应 ID 使用与历史数据相同的字节摘要。Core 保留质量请求的独立审计模式；普通请求将指纹放入 `TraceContext`，异步执行缓存计入字节数。 |
| 出站证据 | `transport/evidence` 记录前 64 个输入项摘要与白名单类型，保留分块摘要。只比较已发送的最终尝试；同尝试多个同阶段事件、证据截断或不完整时不推断未知部分。 |
| 终态写入 | `PgExecutionStore` 在原终态事务内按 Key、亲和、轮次、时间窗匹配唯一失败，跳过预热。两个无轮次的旧请求仍能形成候选；一侧缺失或轮次不同不匹配。保留独立质量触发和传输恢复。 |
| 详情读取 | `queries/usage` 调用 `queries/replay`。按时间索引每段最多取 256 个候选；核对次数、时间、成功终态及父子响应哈希。首次重放失败和最终恢复分开；多后继不任选其一。列表不增加关联查询。 |
| 解释与输出 | `load_usage_detail` 为详情和导出共同入口。同一已注册平台比较缓存键与历史前缀，跨平台或未注册不比较。释放额外证据，移除内部轮次指纹，保留原请求的诊断时间线。输入少于缓存或缺字段时未缓存量为空。 |
| 交互 | `UsageDetailModal` 包含原有错误摘要、完整详情、费用和尝试链、请求诊断、捕获与下载。仅已核实的重放展示对比。成对请求按需读取，关闭失效，切换取消旧响应，分别恢复滚动位置；旧记录不显示成已确认重放。 |

## 清理边界

`862a432e` 是多模块清理，不是删除同名能力的授权。`useUsageRecordsTable` 的页码、失败状态
仍被页面、失败回滚和刷新逻辑读取，`requestActivityByBucket` 仍区分性能、费用图的无活动和缺样。
保留本仓测试直接覆盖的 `capture_event`、本地计价事实流、对外管理接口和账号维护的筛选能力。
仓内 `StreamCapture::new` 不再需要分帧格式，两个 SSE 调用方和分帧用例一并更新。
账号连接测试仍可显示历史 `status` 进度；`test_complete` 缺少明确成功标志时进入失败路径。
`RequestDiagnosticsPanel` 仍调用 `downloadBlob` 下载 ZIP，并使用独立最短等待时间，不能只保留 JSON 下载。
本地凭据刷新、身份校验和连接熔断继续使用原接口，不跟随上游移除内部参数和导出。
不改代理、调度、模板、团队管理和发布流程。
未移植插件、上游 Key 账号、SIWC、托管 State 或 Excel 专属代码。

## 验证范围

合并前在隔离 PostgreSQL 运行 `ambiguous_continuation_failures_do_not_claim_the_next_request`，
未被错误关联的失败数为 0，预期为 2。强制重编后同一用例通过。最终数据库回归包含这次修复，
不重复累计早期单项和 `postgres::execution` 33 项。
其中 `replay_uses_the_turn_and_response_chain_across_parallel_branches` 覆盖不同轮次、首次失败、
最终恢复、父响应及存在多个后继的情况。

| 范围 | 隔离回归及检查结果 |
| --- | --- |
| Rust | `cargo test --offline --locked`，`gateway-core`、`gateway-admin`、`gateway-api`、`provider-openai`、`provider-xai` 的 `--lib --test main` 共 3977 项通过，未忽略用例。包括快照冻结与发布、HTTP/WS 首帧、交付后停止重试、SSE 分帧和出站证据。 |
| Store | PostgreSQL 18 实库，`gateway-store --test main` 的 `postgres::execution::` 和 `postgres::observability::` 共 86 项通过。没有执行该测试目标其余 728 项。未新增迁移。 |
| 详情与导出 | `replay_turn_matches_across_transports_only_within_the_same_client_key` 检查跨传输和客户端隔离；`cache_key_and_first_history_change_are_independent` 及不完整块、重复事件反例检查证据边界。`replay_detail_and_export_only_compare_attempts_from_one_registered_provider` 检查同平台、跨平台、未注册平台、时间线及 ZIP 内容。 |
| 前端 | `pnpm test` 852 项通过，无跳过；`pnpm format:check`（ESLint）和 `pnpm build`（类型检查及 Vite）通过。最后补齐窄卡间距时，320px 的性能选项单侧内边距从 12px 收到 8px，保留本地调度在内的五项。复测相关 8 项单测、变更文件 ESLint 和三宽浏览器用例，不重复计数。 |
| 弹窗与列表 | Chromium `post-v3291`、`usage-v3540`、`usage-columns`：模拟 48px 标题栏与拖拽、101 条并发记录可滚至末行、失败摘要与完整详情、切换滚动位置、请求去重、错误浮层、明暗主题键盘操作及独立列偏好。未核实记录的完整详情原误显已恢复，修正后与摘要一致。 |
| 时间与下载 | `usage-filters`：按秒验证 366 天及多一秒、跨月、公共筛选与捕获面板；`usage-status-export` 在 1440/390px 分别按 `errorId`、`requestId` 下载，核对文件名和模拟 ZIP 字节；实际压缩包内容由后端测试核对。 |
| 图表与账号 | `usage-key-model`、`usage-metric-cards`、`v3292-followup`、`account-plan-filters`、`post-v3360`：回归指标失败隔离、按需加载、诊断分页回滚、取消迟到响应、数值完整性、侧栏与页码、15 项套餐及额度。修正前缺少昨日趋势提示，390px 趋势固定一行，1440px 诊断无分段；修正后三个宽度均通过。 |
| 多语言与共享组件 | `upstream-v3302` 验证三语切换、导入弹窗、余额、主题、语言持久化及英文诊断选择器。`upstream-v3641-dialogs` 在 Chromium 和 WebKit 验证系统更新按需读取、代理批测期间的弹窗操作和草稿探测参数。均通过。 |

浏览器默认覆盖 1440/390/320px，使用合成数据和模拟管理接口。未执行全工作区 Clippy、
真实客户端与线上上游联调、实际安装的 PWA 或生产环境验证。
