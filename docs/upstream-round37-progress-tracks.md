# 第 37 轮：额度与容量进度条

承接[第 36 轮](upstream-round36-request-errors-and-model-refresh.md)。官方 CPR
`f2221877c458d9d6ca1d69c15e4401ccc0bfc6d6` 至 `e11c7f26bdbd3449b05d4ac3c57471c714783c3e`，
1 笔、6 个路径。UI 子仓 `d51d12c05f0f76746351fb2fe03b1786db295cc2` 至
`e4567895fdb2e9e06d13e39d1f7d4f22e04594a6`，1 笔、2 个文件。
NewCPR 基线 `ace56408e847dab482f6d757046458110afb67eb`。

## 接入与差异

| 官方变化 | NewCPR 接入 |
| --- | --- |
| UI 轨道统一使用绘制隔离 | 在 `styles/index.css` 定义 `cp-progress-track`，只作用于轨道，不裁切标签、时间、提示或插槽。沿用本仓组件，不导入官方 UI 子模块、依赖清单和锁文件。 |
| 列表普通窗口和无上限累计用量 | `AccountQuotaSummaryCell/WindowGroup` 将既有隔离移到共享样式，保留 6px 高度、非零最小宽度、过量状态及倒计时。`Entry` 的 4px 详情条复用同一规则。本仓没有原版的累计装饰满条，无窗口时保留近七日或本地用量展示，不构造使用率。 |
| 额度预测 | `ForecastCapacity` 在单层轨道保留官方外层容器底色、12px 已用实心段和推算虚线。进度值限制在 0 至 100，未知时不输出 `aria-valuenow`；读屏说明和可见比例沿用原始显示值。保留初步估算、数据缺失提示、Token 和费用。 |
| 仪表盘容量 | `AccountOverviewCard` 保留 10px 轨道、非零至少 3px、零或无有效分母时空填充。超额时只限制填充宽度，保留真实占用文字，装饰条对读屏隐藏。本仓 `DashboardCapacityInfo` 没有独立无限容量标志，不从默认并发推断整池无限。 |
| 其他本地同类轨道 | `AccountUsageWindow` 只改额度分支，`AccountRequestTimeline` 仍用原始外形。`AccountQuotaPanel/Entry`、`ResetCredits` 下的 `UsageLimits` 分别保持已用与剩余含义；`AccountOverviewCards` 下的 `AccountGroupMonitorCard` 仅复用绘制样式，保留动态并发和告警色。 |

## 验证

- 六核隔离环境使用合成数据。`post-v3360.mjs` 从真实额度详情复制五条 4px 轨道，
  在 Chromium 160% 缩放下按截图中线统计黑色像素。旧版为 `7,7,6,6,6`，
  接入后为 `6,6,6,6,6`。1440、390、320px 下核对仪表盘微小占用、满值、归零、
  未知、零分母及无额度窗口展示。复查发现 7 / 5 时填充宽 1890px，轨道仅 1350px；
  修正后两者等宽且占用仍显示 7 / 5。
- `quota-forecast-layout.mjs` 在 Chromium、WebKit 的 1280、390、320px 浅深主题下
  核对周 30% 切至月 70% 后的实心段宽度、读屏值、虚线、长名称、说明层和关闭操作。
  初版轨道透明，与指标卡底色对比失败；恢复容器底色后通过。打开预测只读取模拟接口。
- `upstream-v3700.mjs` 在 1.25、1.5、1.75 设备像素比下验证紧凑及舒适两种密度，
  同组进度条实际厚度一致。`group-monitor.mjs` 在 1440、390、320px 下验证分组监控、
  轮询、失败和恢复。
- `codex-quota-overdraft.mjs` 在基线和新版均曾于设置开关处失败。旧夹具缺少当前
  设置字段，且初始模型名与返回值相同，不能证明表单已回填。按现有设置用例补齐模拟响应，
  等待绑定时长回填后再核对模型与开关。两版均通过桌面与手机的透支状态、满条及清除回归。
- `v350-admin-regression.test.mjs` 的新增断言在旧预测条上因缺少进度语义失败；
  更新后未知、零和满值均通过。前端单测 889 项通过，0 失败、0 跳过。
  `vue-tsc -b`、变更 Vue、TypeScript 和测试文件 ESLint、前端测试副本一致性检查通过。
- 未改后端、请求链路、额度计算、计费或调度；未验证真实账号、生产流量或实体设备。
