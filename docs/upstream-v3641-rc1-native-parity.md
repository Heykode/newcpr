# 官方 v3.64.1-rc.1 及后续更新接入核对

## 比较范围

- NewCPR 工作树基线 `f8e1b087dacc606532e4fa148e639d2ae4c32c00`，含 PR #365 及周额度提前恢复修复。版本文件仍为 3.67.0。未读取生产环境，实际部署版本和迁移终点未知。
- 官方 `zyycn/codex-proxy-rs`：`c0eab4b5f67459bf76fd05c2271541969a7a61ec` 至 `23bddfdf8eef3fb92acaa961ce85c1c96bf52abc`，8 次提交、112 个路径。表中序号为两端 `git diff --name-only` 顺序，从 0 开始。
- 官方 UI：`a69bee700ad9d1f9942f48c2fbb5a9dd4d7c0eb3` 至 `4ff8a588a8028d239479ea17006cad66ae3587a9`，3 次提交、135 个路径。按最终状态对照内置组件，不引入第二套 UI 包。

## 行为差异账

| 官方来源、路径 | NewCPR 调用链与适配理由 | 核对依据 |
| --- | --- | --- |
| `78bb65cbd641` #880，1–9、13、19–21、28 | `GET /api/admin/settings` 返回 `quotaResetWindowWeights` 和只读默认值。`POST /api/admin/settings/update` 经 `gateway-api/admin/settings`、`gateway-admin/model/settings`、Store 原有 `admin_adapter` 直传至 `postgres/runtime_settings`。顶层改为 `QuotaResetConfig`，权重仍是 0 至 10 的十分位数；`toleranceMinutes` 必填且须为 0 至 1440 的整数。缺字段、空、越界、小数、陌生字段和提交只读默认值均为 422，不落库。Smart/Sticky 嵌套对象仍只收原三个权重。未增加旧请求兼容分支。 | `quota_reset_weights_are_independent_complete_and_round_trip`、`smart_reset_windows_round_trip_and_reject_invalid_weights`、`settings_response_should_cover_the_full_runtime_settings_contract`。本地共用夹具沿用类型默认值，不按官方测试文件逐份复制。 |
| 同上，19–21、26–27 | 官方 SQL 保留原文，因 `0056` 已用于日志清理，顺延为 `0117_quota_reset_tolerance.sql`。JSONB 默认值改为四字段；仅对缺键行补零，保留权重，两个修订号改为原 `config_revision + 1` 并更新时间。`postgres/snapshot` → `SnapshotSettingsFacts` → `AccountSelectionPolicy` 在编译新请求计划时生效，不回写在途计划。 | 冻结清单、`connect_and_migrate_should_apply_all_migrations_once_and_reopen_cleanly`、`quota_reset_weights_upgrade_and_persist_through_runtime_snapshot` 分别检查 0093 原合同、0116 自定义权重升级、默认值、持久化及重读；`scheduling_settings_are_frozen_in_existing_plans`。 |
| 同上，10–16 | `account/scheduling` 与 `selection::select_ranked` → `select_quota_candidate`。资格、亲和、权重、容量过滤后，正容差且至多一个正权重才分组。固定最早未来重置为锚，含右端、不串联。用本地实际容量而非全局固定并发计算负载，叠加 0.8 倍剩余比例：已分类用本窗口，未分类用账号整体，未知按一半。以最高分为准处理浮点误差，同分按较早重置、利用率、上次使用、ID 排序。无时间仅用后三项；零容差、多个正权重保留旧排序。 | `nearby_plans_balance_weekly_remaining_and_load_without_chaining_deadlines`、`equal_group_scores_prefer_the_earlier_reset_in_both_orders`、`tolerance_keeps_affinity_and_weight_and_reanchors_after_capacity_filtering`、`tolerance_without_reset_times_uses_capacity_and_unknown_balance_is_neutral`、`smart_scheduling`。 |
| 同上，22–25 | OpenAI `credential/quota/snapshot` 给支持的窗口投影 `remaining_rank`。计划用卡的时间取计划，余额取周窗口，不用跨周期最低余额。xAI 对应入口为 `credential/catalog::quota_scheduling_signals`，仅投影有依据的周期。Antigravity `credential/quota/document::model_signals` 保留未分类信号；全零权重才纳入通用时间，不虚构周期或增加探测。 | `quota_selection_uses_the_current_planned_credit_deadline`、`billing_projects_only_recognized_periods_with_quota_evidence` 和各平台额度用例。 |
| 同上，23，本地等待路径 | `providers/openai/credential/selector` 初选已有同模型近期负载。`capacity_wait::wait_candidates` 从协调器取得的租约只有当前占用，不能当成近期请求量。仅对额度优先在质量检查隔离处理前补取 `account_feedback.recent_requests`，使重选与普通路径口径一致。缺租约继续返回协调器错误；不改预约、强绑定、等待预算、可用性与提前恢复。 | 同一计划用卡用例使用两种选择路径、相反的短期与周窗口余额以及同模型 20 次近期请求。选择器夹具用测试协调器，真实 Redis 的租约与队列另测，不据此宣称合成了一条生产链路。 |
| 同上，34、36、42、44、46、72、76、79–80、90–91 | `api/modules/settings.ts` → `useSettingsForm` → `RotationStrategyCard` 沿用页面内联保存，代替上游独立弹窗。`ResetWindowWeightsFields` 编辑不覆盖分钟；非空整数校验与权重校验分开。问号说明、三语、多窗口提示和恢复默认同步。旧的整对象权重校验会误拒合法 30 分钟。 | `runtime-settings`、`v350-admin-regression` 与模拟管理接口的浏览器保存回读。 |
| `4abbc019266c`，35、41、43、45、49、93–104、109 | `theme/core`、`derive`、`useThemeEditor`、组件面板和 `ThemeTokenLabel` 保留 `--cp-*` 与 `qianxing`。预设按来源替换继承尺寸，保留用户修改与材质；单项恢复按有效全局设置重新派生。预览按草稿和系统模式计算、影子树隔离，手机画板最低缩放 10%。 | `theme-interactions`、`theme-preview` 的预览加载、组件页、宽度、撤销、保存、刷新与旧配置迁移。 |
| 同上，36、52、55、61、109；`3711f0423f7f` | 主题派生接入 `BaseButton`、`BaseIconButton`、菜单、侧栏、分段、开关、通知、浮层和表格分页。颜色选择器默认不透明，分组显式开启，主题字段走白名单。`BaseSwitch` 的关闭态前景色应用到内联文字，避免子元素覆盖。`BaseModal` 遮罩过渡背景色和背景滤镜，面板继承时长和曲线；保留关闭清理、Esc 分层、焦点归还与减少动效。登录底纹和排班时间刻度使用点阵。 | `overlay-forms` 核对关闭态计算颜色、键盘、焦点、嵌套浮层和缩窄；`modal-exit-lifecycle` 核对离场属性、临时表单、快速重开和明文清理。 |
| `09dd990c0f4a` → `23bddfdf8eef`，35、37–38、40–41、43、45、47–49、61–63、93、97 | `useFestival` → 主题 Store → 布局、侧栏、登录和预览。圣诞按本地 12 月 20 至 26 日，春节按北京时间除夕至初七，历表限 2001 至 2100 年。隐藏暂停、恢复及日界重算，减少动效仅静态。登录链接的 `festival=christmas` 或 `festival=spring` 只预览挂饰，不持久化，不引入初版开关。 | `theme-interactions` 日期边界；模拟页面跨日、恢复可见、登录挂饰与减少动效。 |
| `4abbc019266c`，29–33、39、50–51、53–54、60、65–71、73–75、77–78、81–89、92、105–109 | 本地卡片标题、选择空态、滚动条、下游 Key 等继续使用已有属性与插槽，不批量改为 `Z*` API。表格展开已有同等时长计算。官方 UI 独立包的新展示组件、示例、无调用的扩展属性及全库动效类替换不作整包迁移。规范按本地 `docs/api.md`、`docs/theme.md`、迁移说明与前后端规范维护。 | 两端固定源码及真实消费者对照。未逐组件验证全部样式或声明 UI 包完全等价。 |
| `d6a11a3ba890`，0；17–18、56–59、64；`98a52ebf1f4c`、`1e6d49f46709`，110–111 | 保留本仓库开发和发行规范。排除插件 SDK、运行时、管理页、上游 Key 账号、独立 Key 自助、官方版本和发行通道。不恢复 Excel/BPS、PRISM 等退役入口；不替换 Team、质量、计费或下游 Key 业务。 | Git 范围与项目合并清单。未操作主线、制品、真实账号或部署。 |

## 复查修复与来源

| 来源 | 复现、处置与验证 |
| --- | --- |
| 官方仍有的宽松输入，本地收紧 | `QuotaResetConfig::deserialize` 在解析 `QuotaResetValues` 前限制 JSON 对象。原来 `[0,1,0,30]` 返回 200，按位置存成对象，字段顺序错误也会静默保存。`quota_reset_weights_are_independent_complete_and_round_trip` 现验证 422，GET 配置和修订号不变。四字段对象照常往返，Smart/Sticky 不变。快照和设置读取也使用该类型；直接写入数据库的非对象不受支持。 |
| 官方 UI `4ff8a588` 已修，本次补接 | 对应 `checkbox/Checkbox.vue`、`radio/Radio.vue`。`BaseCheckbox`、`BaseRadio` 的普通选中标记由主按钮文字色切到 `text-cp-text-light-solid`。主按钮白底、文字设为主色时，原标记与底色相同。`overlay-forms` 检查勾、横线和圆点的实际颜色及禁用、错误态。 |
| 官方仍按数值猜测尺寸来源，本地修复 | `useThemeEditor`、`normalizeThemeCustomization`、主题 Store 与两个 Token 面板通过可选 `profile.id` 和 `profile.inherited` 保留预设填入的尺寸。只信任与来源相符的标记；无法识别的旧值按手动保留，可能需要用户单项重置。手动圆角 8px 经过默认 8px 的预设再切换不再变成 6px；只改主色后再换预设，高度从 36 跟随到 42。单项重置主色回到来源配色，无来源才用默认；只清除来源标记也能保存。`theme-interactions` 与 `theme-preview` 覆盖撤销、重读和重置。 |
| 本地主题派生与通用底色不同 | `ThemeGlobalTokenPanel` 展示实际容器底色，`BaseColorPicker.confirm` 让 `ThemeColorTokenField` 能区分同色确认和未编辑。`setSeedColor` 对显式 `colorBgBase` 不按通用 Seed 默认值删除。原来的纯白回退暖白已由 `theme-interactions` 与 `theme-preview` 覆盖，包括明暗、柔光及重置。 |
| 说明遗漏，算法正确 | 根据官方 `23bddfdf` 的 `docs/api.md`，`AccountCandidate::next_reset` 对未分类重置使用账号整体余额。补齐规范与 `quota_selection_uses_overall_balance_only_for_unclassified_windows`：三权重全零、同负载同重置，5 小时选第一账号，换成未分类 24 小时选第二账号。计划用卡仍取周余额。 |

### 修复后的 OVH 验证

- 四个包定向测试合计 153 项通过：`gateway-api` 14、`gateway-core` 55、`provider-openai` 82，另用专用 PostgreSQL 18 跑 `gateway-store` 新装重开、权重升级和快照往返 2 项。工作区格式和前三个包全目标 Clippy `-D warnings` 通过。未重跑完整 Rust 工作区、Redis 或真实上游，不与下方初次集成结果相加。
- 前端 821 项通过，无跳过，ESLint、类型检查、生产构建通过。`theme-preview` 在 Chromium 核对桌面和窄屏预览、桌面同色确认、重置、保存和刷新。`overlay-forms` 双引擎明暗 12 组通过。Vite 首次重载后窄屏点击超时，依赖稳定后原样复跑通过。类型检查首次触及 Node 堆上限，调整临时容器后通过。
- `platform-icons` 首次误找默认 RGBA 输入；更新为默认 HEX 和显式透明度两例，校验实际回传值、独立错误 ID 和输入法。此前固定 48 个图标的断言也与既有响应式网格冲突（桌面实测 49 个）；按官方 UI 和本地 `IconPickerGrid` 的每页 7 行对照实际 CSS 列数、无障碍行列与按钮数。只更新测试，不改产品网格。Chromium 和 WebKit 的 1280、390 用例与该脚本 ESLint 均通过。

## 初次集成验收与升级边界

- 验收在 OVH 临时快照执行。使用独立无外网容器、只读依赖缓存、专用 PostgreSQL 18 和带认证的 Redis 8，不挂载线上数据、不向宿主发布端口。前端复用与 `pnpm-lock.yaml` 字节一致的安装缓存；不等同于联网全新安装。工作区格式检查、`cargo check --workspace --all-targets`、Clippy `-D warnings` 及迁移冻结清单 115 项通过。最后修改测试后已复查格式、编译和 Clippy。
- Rust 工作区首轮 5254 项通过、5 项失败、1 项默认忽略。按用例名核对下述两轮定向复测，5 项均已通过。剔除子进程重复输出和重复复测，合计 5259 项通过，无遗留失败；忽略项需联网下载 Mihomo 内核，未执行。该统计不是修改后重新跑完整工作区的结果。
- 旧 `useSettingsForm` 对完整配置逐值做权重校验，30 分钟的请求未发出。旧 `wait_candidates` 在 `waiting=true` 时没有同模型近期负载，错误选中后一个账号。分别只换回对应基线文件即可复现；修正后同一测试通过。开关内联文字计算样式在未修正时不随关闭态颜色改变，修正后双引擎均通过。
- PostgreSQL 的空库新装、重开、0093 历史断言、0116 旧权重升级和运行时快照均通过。另在临时表对同一 SQL 连跑两次，分别更新 1 行、0 行；已设容差行及修订号不变，缺键行的两个修订号、时间和新插入的默认值符合预期。应用层 3 个用例首轮因测试地址协议名不符合夹具限制而在连接前退出；按现有 CI 使用 `postgres` 协议后原二进制复跑 3 项通过。
- Store 其余 2 个失败来自跨版本升级预期。`native_settings` 的排班升级测试明确核对 0117 新字段、两个修订号及更新时间，其余数据仍做整行比较；`runtime_settings` 的请求默认值测试固定到 0112 验证一次修订及幂等性，不把 0117 的独立修订算给 0112。两组设置测试与新装测试合计复跑 41 项通过，含原有审计失败回滚断言。
- 前端最终单测 817 项通过，无跳过。全量 ESLint、`vue-tsc -b` 和 `vite build` 通过。`overlay-forms` 在 Chromium、WebKit 的 320、390、1440 明暗组合共 12 组通过。Chromium 在 1440、390 检查主题、弹窗及模拟设置页：0、30、1440 分钟请求体与回读、策略切换、跨日、恢复可见与减少动效。首轮出现窄屏等待超时、Vite 重新优化依赖触发刷新、模拟回读不一致；依赖稳定后原断言复跑通过，不能排除冷启动时序风险。
- 初次并行编译及类型检查遇到验证容器内存限制，改为单任务 Rust 编译、分开执行前端检查并调整临时容器资源，无需更改宿主或产品配置。上述定向复测不重复累计。
- 隐私检查仅针对 OVH 隔离快照中本次变更的文件，使用临时 Git 索引和测试身份。未暂存真实工作树，未验证实际提交身份和完整发布历史；提交、推送前仍须分别执行仓库规定的检查。
- 以 OVH 临时快照验证，不使用真实上游。配置 `toleranceMinutes: 0` 只恢复严格排序，不撤销迁移。旧端可能拒绝新增字段；前后端及外部设置调用方须同步更新。上线前另核实生产基线、备份和可恢复的迁移方案，不能假定可以直接回滚旧镜像。
