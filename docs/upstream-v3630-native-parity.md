# 官方 v3.63.0 排班界面接入

## 固定范围

- 上次官方终点：`6159837a9005768c891c629f287c6a12c6bd3090`。
- 本次官方终点：`1f576de40c9f38b416421c14a5179653a7773f3a`。
- 本地及部署基线：`8c447d5d1ab87a28a10792b7a21df4d8b1b9780d`（NewCPR 3.65.0）。
- 官方比较为 ahead，4 提交、14 文件；稳定版发行说明包含此前 RC 已接入内容，不能重复计作新增功能。

## 行为与接入

| 官方来源 | 本地实际路径与处理 | 需要保留的合同 |
| --- | --- | --- |
| `4497b348c1c62c698162d77243d6f651fbe5f0b6`：策略弹窗 | `account-schedule/PolicyDialog.vue` 与 `index.vue` 删除预览区及 summary 参数 | 下班旧会话策略、每日额度提前下班和阈值正常编辑保存；帮助浮层及取消行为保留 |
| 同上：布局 | `AccountChecklist.vue`、`ShiftEditor.vue`、`ShiftTimeField.vue`、`Timeline.vue` | 用现有 Base 控件、cp 主题和原生排班弹窗接入；只缩小这两个消费者的套餐标签，保留共享徽标配色/圆角 |
| 同上：移出与提示 | `Timeline.vue` 的操作列采用 actions/center；`BaseIconButton` 使用 label/size/variant 接口，显式 14px 图标 | 原生表格的 actions 配方仍固定右侧；鼠标、焦点提示与原有确认、草稿删除链保持一致，不触发账号删除 |
| 同上：汇总及刷新 | `useScheduleDraft` → `projectScheduleSummary` → `useScheduleCoverage`、`index.vue` | 按 cohort 合并覆盖区间，保留 targetCount/visible/bands；当前在班人数从时钟和 bands 派生。移除预览所需 available/offDuty/current 投影，不改服务端接口 |
| 同上：加载 | `index.vue` → `useAccountPages` → `usePagedQuery` → `queryAccountSchedules` | 普通加载显示 BaseEmpty，后台刷新保留时间轴；删除预览按分钟查询，保留时钟过期刷新、请求取消、分页确认、草稿与版本保护 |
| `6e349f93a767c7164fbef3fc92e2b4c5e222461e`：JSON 安全更新 | 本地 Cargo.lock 已是 serde_json 1.0.157 | 无需再次改依赖；保留 jsonschema 官方修复提交 e163ba157df4e70e7f23ffb4e8206520fd150ef9 与 arbitrary-precision |
| `c394aa48e9cee5b2246928eeb7748fe2a14486cb`、`1f576de40c9f38b416421c14a5179653a7773f3a` | 官方版本、累计说明、通道更新，只记录范围 | 保留 NewCPR 版本与独立发行通道，不把官方配置写入自有发行入口 |

`account-schedule` 路径均位于 `frontend/src/views/accounts/components/`。
其保存入口仍为 `updateAccountSchedules`；无后端源码、迁移、路由、身份、出口、WS 并发或质量运维行为变更。
本次没有插件管理/加载/执行及上游 API Key 账号功能增量；共享的排班优化完整接入，不恢复 Excel/BPS 或托管 State。

## 复查发现的本地布局缺陷

旧版及初次接入均使用 BaseTable 默认比例分列，但覆盖条按固定的账号/操作栏宽度布局。
桌面下账号栏被放大，排班与覆盖条的起点、长度不一致；旧版截图及原有代码均可确认此差异。
本次浏览器回归在修复前测得起点约 353px 与 260px，失败符合预期。

只在 Timeline 使用已有 `column-layout="content"`，让时间轴 `grow: 1`，固定两侧列；
并将时间轴单元格内边距与覆盖条统一为 12px。公共 BaseTable 不变，不增加计时器或查询。
修复后在 1440/1024/390/320px 的起点、比例与固定列检查全部通过，横向滚动场景也复跑通过。1440px 下两者起点均为 260px、首段宽度均为 344px。

## 逐文件清单

| 官方文件 | 归类 |
| --- | --- |
| `backend/Cargo.lock` | 已有等效安全版本，不覆盖原生依赖图 |
| `frontend/src/i18n/locales/en/accounts.json` | 对齐删除预览专用键与带账号名的移出文案 |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | 同上 |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | 同上 |
| `frontend/src/views/accounts/components/account-schedule/AccountChecklist.vue` | 必要接入：原生徽标 |
| `frontend/src/views/accounts/components/account-schedule/PolicyDialog.vue` | 必要接入：原生弹窗、帮助与表单 |
| `frontend/src/views/accounts/components/account-schedule/ShiftEditor.vue` | 必要接入：原生控件布局 |
| `frontend/src/views/accounts/components/account-schedule/ShiftTimeField.vue` | 原样区间布局改动 |
| `frontend/src/views/accounts/components/account-schedule/Timeline.vue` | 必要接入：原生操作列、图标与提示 |
| `frontend/src/views/accounts/components/account-schedule/index.vue` | 必要接入：原生加载组件及刷新条件 |
| `frontend/src/views/accounts/components/account-schedule/useScheduleCoverage.ts` | 原样移植 |
| `frontend/src/views/accounts/components/account-schedule/useScheduleDraft.ts` | 原样移植对应改动，保留既有 HTTP 环境 UUID 生成 |
| `release/notes.md` | 累计说明已拆分，不覆盖 NewCPR 发行说明 |
| `release/version.yaml` | 自有发行信息，不移植官方版本与通道 |

## 验证

全部在用户指定的 OVH 隔离验证环境执行，使用合成账号与模拟管理 API；本地没有运行测试或构建。

| 范围 | 结果 |
| --- | --- |
| 前端单元回归 | `node --test tests/*.test.mjs`：802 通过，0 失败、0 跳过 |
| 代码检查 | 全量 ESLint 仅发现删除预览后的多余空行；清理后复检通过。布局修复后再次检查整个 account-schedule 目录通过 |
| 类型与构建 | 最终源码 `vue-tsc -b --force --pretty false` 与 Vite 生产构建均通过 |
| `browser-schedule` | 策略精简及阈值保存、移出提示/取消/确认、跨夜和全天、保存版本失败后重试、添加与重叠取消、未保存关闭保护通过；布局修复后整套复跑通过 |
| 刷新与草稿 | 策略弹窗跨分钟没有新增查询；时钟过期触发一次刷新，保留未保存策略；明暗、桌面/手机和英文/繁中编辑器检查通过 |
| `browser-loading` | 初次/翻页加载期间不显示旧时间轴，真实翻页与搜索重置、查询失败及显式重试通过 |
| `browser-alignment` | 修复前定位到起点/比例不一致；修复后 1440/1024/390/320px 的实际几何尺寸通过，另验证双向滚动同步并检查截图 |
| 文件与隐私 | OVH 核对候选源文件 SHA-256，最终变更的暂存内容隐私检查及 whitespace 检查通过；原始证据与一次性验证脚本均在仓库外 |

提交前再次沿 `useAccountPages`、`usePagedQuery`、`useRequestState` 核对刷新、取消、翻页与草稿保留，确认收窄后的汇总字段满足全部调用方，删除的预览文案没有残余引用。逐项对照固定官方增量，未发现新的缺陷或漏接；复用同一最终源码已通过的回归证据。

验证覆盖当前前端改动及实际组件交互，不代表真实上游推理或生产性能压测。后端、依赖、迁移和发行配置未改，本轮未再次运行无关的后端全量测试；本次验证阶段未推送、打标签或部署。
