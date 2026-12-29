# 分页状态与仪表盘比较

- 请求健康时间线刷新时，以 `time` 在新快照中重新定位已打开的浮窗并替换详情；
  时段消失、无请求或变为未来时段时关闭并清除高亮、波动和位移动画。

## 范围

管理端分页失败回退、弹窗异步请求生命周期及部署时区的昨日比较。
不改变账号调度、身份、出口、业务计费或诊断保留策略。

## 接口

- `usePagedQuery.execute({ page?, pageSize?, silent?, background?, onFailure? })` 返回是否接受本次结果。
  可选的 `onFailure` 只在当前读取失败时触发，包括末页越界后的回退读取；
  被新请求取代或显式失效时不触发。静默读可用它区分真正失败和被取代。
- `reloadFromStart()` 清空旧筛选的数据和总数，以已确认的每页数量查询第一页。
- `useStablePagedQuery.reset()` 取消请求，清掉数据、总数和错误，并将目标页、确认页一起重置到第一页；不主动查询。
- `ObservabilityStore::dashboard_card_metrics(TimeRange)` 独立读取五项卡片计数。
- 备份下载/删除使用 `{ backupId }`；Desktop 下载列表使用 `{ refresh? }`。

## 数据合同

- `useStablePagedQuery` 翻页时先更新控件目标；成功后保存确认页码；当前请求失败或显式取消时回退。
  分页器不维护第二份选中状态，父级不接受时不自行跳页。总页数缩小且当前页越界时通知父级。
  宽屏保留七个数字位置和前后五页跳转，窄屏按实测宽度收缩，隐藏方案不可聚焦。
- Dashboard 状态分布与整号可用数分开。当前凭据下仅模型限流时可计入限流并保留整号容量；
  不可用数使用 `cards.credentials.unavailable`，不能从状态分布相加。租约信号缺失不等于使用量为零。
- 首页汇总和独立趋势的 `kind=latency` 使用整个区间的首字 P95、总耗时 P95、吞吐 P50。
  不能用分桶极值替代区间分位数。折线保留各桶原值、准入耗时、选账号等待和容量指标；
  汇总展示精度与用量性能卡一致。昨日卡片仍按部署时区单独查询。
- 旧请求的成功或失败均不得覆盖新请求；筛选失败不得复活旧筛选结果。
- 操作错误列表清空旧结果时同步失效筛选快照。防抖窗口内撤销到原条件也须重查；
  手动刷新或翻页已加载相同条件时不重复请求。
- 下游 Key 列表只在当前请求成功时提交游标链；边界变化截断后续游标，旧游标返回空页最多从第一页重建一次。使用统计明细翻页、改每页数量失败或切出时取消，回到已确认页及大小。列表状态/错误来源仍不影响汇总。
- 备份创建成功后即使首页回读失败也继续追踪并阻止重复创建。删除中继续轮询但不占创建名额。只在标签页与文档可见时轮询，不因切回覆盖未保存设置。
- 额度预测使用 `useRequestState`，保留原共享缓存、刷新动作与关闭过渡帧。
- 昨日范围为部署时区上一自然日 `[start,end)`，不按固定 24 小时推算。
- PostgreSQL 通过现有查询预算聚合，排除已恢复请求和质量检测；Token 沿用完整交付事实。
- 保留现有首页查询缓存，不另设昨日缓存；不得以趋势范围代替独立昨日计数。

## 错误与边界

| 情况 | 行为 |
| --- | --- |
| 翻页失败 | 原列表及确认页码保持一致 |
| 筛选失败 | 第一页空列表，展示本次错误 |
| 弹窗关闭或账号变化 | 旧响应失效，不覆盖新账号 |
| 今日无请求 | 不展示涨跌箭头 |
| 缓存命中率未知 | 不把 null 当作 0 比较 |
| 昨日查询失败 | 返回既有管理端依赖错误，不伪造零值 |

## 示例

正常：今日 2 次、昨日 7 次，今天范围仍显示昨日 7 次。
空数据：今日无请求，隐藏箭头。
错误：第三页加载失败时仍展示第二页内容，却把控件留在第三页。

## 回归

账户列表测试覆盖页码/每页数量失败回退、旧错误、筛选清空；预测测试覆盖缓存和关闭。
管理服务测试覆盖跨日、窄趋势；数据库测试覆盖半开边界、修正回读、质量和恢复排除。
浏览器测试覆盖实际分页组件及桌面、390/320px 布局。

## 不可替代的合同

- TPS 优先使用有效的 `latencyDetails.upstreamResponseMs`，即同一完成响应的上游时间跨度。
  缺失时列表可用有效总耗时估算，必须显示 `≈` 并说明包含等待、重试和网络时间。
  不使用首 Token 差值或引擎时间；输出 Token 已包含推理，不重复扣除。
  两种时间均无效或没有输出 Token 时仍显示未知。估算不能补写上游计时，不能进入
  上游性能分位数样本；原 Token/金额仍按完整交付合同统计。旧记录不重新请求模型或重写历史。

错误：照搬官方返回结构或插件认证流程。
正确：沿用 NewCPR 的 `DashboardResult.today/yesterday`、认证修订与 cookie 过渡保护。
请求顺序使用有序移除；被动专项计时仍用于本项目诊断，不随官方删除。

## 独立统计卡片

官方 #556：summary、health、performance、cost、diagnostics 独立加载和失败，
切换指标仅查询所属卡片。只有 load 查询并发；保留本地 scheduling 图与 Key × 模型分页。
热点诊断保留七个维度；容器小于 48rem 时改用下拉，宽屏分段选项最小宽度为 15rem。
独立 scheduling 响应未包含请求活动数，空样本保留 null，不能按空 activity 数组补为零。
API、SQL 与缓存键都必须接收完整筛选，不能只传时间与 Provider。
带 metric 的 API 不得双层 flatten 严格查询结构；先取出指标，再用原筛选结构解析。
数字字段复用 query_number，路由测试必须带 Provider、账号、状态码和尝试次数，不能只测空筛选。
本地使用即时查询和恢复小时基线，缓存 2 秒/64 项，不移植不存在的 rollup 代次字段。
同键初始化等待、数据库及费用恢复共用 store 的查询总时限，失败不可缓存成成功。
更换筛选取消并清空旧数据；同筛选翻页失败保留旧页并显示错误。浏览器测试必须考虑
既有 GET 一次瞬时重试，测试信封必须包含 code/message/data，使用当前界面按钮名。

## 三语与管理会话适配

- 范围：v3.30.2 管理端适配；自有动态中文文案尚未全部翻译，不宣称全站覆盖。
- 更新状态归管理会话，不归弹窗。登出、认证失效和卸载中止请求、事件订阅与轮询，旧回包不得重启跟踪。
  布局只负责打开弹窗和侧栏摘要，完整版本、状态和详情由弹窗打开时统一加载一次。
  设置与排班有效会话保留未保存确认；失效时解除已有等待，不阻断登录跳转。
- 仅禁用有关联的分组时按游标查下游 Key 名称，切组/关闭即取消，失败使用关联数量。
  确认框里的分组名和关联名称必须能在任意连续字符间换行，不能截断受影响的名称。
  代理草稿只走探测；批测取消区分未发送与结果未知，禁止自动重放或跨代理回填。
  批测期间新增代理仍可编辑、保存和取消，仅暂时禁用测试连接和解析出口地区，并提示原因。
- 接口：`setLocale(Locale): Promise<boolean>`；`sessionFetch` 和 Axios 共用会话恢复状态。
  服务端 `RelativeTimeView` 提供 just_now/elapsed/absolute，旧 display 字段保留。
- 合同：先加载简中回退，只有最后一次语言选择生效；数字按语言格式化。
  相对时间用服务端计算结果，未来时间保留部署时区绝对值，不用客户端时间重算。
  登录代次变化后，旧成功响应和旧流帧也必须取消；仅明确 401/40101 才可恢复并重试一次。
  已接收的流式 POST、成功写入、503 不重放。CC Switch 明文只活在待确认状态，关闭/卸载清空。
- 边界：旧语言加载晚到不能覆盖新语言；迟到密钥 reveal 不能重开已卸载页面；未知时间用旧显示。
- 示例：快速点击英文再繁中，英文晚返回仍显示繁中；普通中文功能继续使用；不能把 JSON 对象构建成功当浏览器验收。
- 验证：三语资源、加载竞态、Blob 401、成功旧响应、SSE 旧代次、导入关闭/卸载；
  1440/390/320px 浏览器检查导入、余额、主题、登录语言持久化及使用统计公共筛选位于图表前、时间入口唯一，列表状态仍位于请求明细。
  隐藏的独立筛选输入不删除 URL/钻取参数；已有条件须显示为可移除标签。自定义起止时间一起应用，沿用原本地日界限。
- 正误：不能整体替换本地列表组件丢掉筛选/模板/余额功能；在原组件接入文案和生命周期保护。


### QX query presentation

The common usage toolbar wraps by field width; expanded filters auto-fit rather
than enforcing two columns. Display the effective time range on its button and
apply both custom boundaries together. Use the same date validation in URL drafts
and the picker: positive elapsed duration of at most 366 days, no future local
date and no rolling 30-day cutoff. Keep seconds and local daylight-saving
boundaries. Date and provider stay on one row; the compact provider menu and
the wide segmented control share their options and selected value.
Individual condition chips remove only
that condition, preserving time, selected accounts and the current view.
Chart and diagnostics placement may change with viewport width; their transforms,
request parameters, ranking and pagination remain unchanged. Full-width diagnostics
keep existing columns and horizontal scrolling where necessary. The wide
diagnostic selector and compact dropdown share all seven dimensions, including
Key × model, and the same loading state. Show the dimension of the returned
data in the heading. Stack trend values on narrow cards rather than clipping them.

## 用量详情与历史重放

- 列表不预读详情。错误摘要、完整详情、请求诊断和导出使用同一请求身份；
  首次打开复用已读详情，主动刷新仍读服务器。切换和关闭取消上一次读取，
  关闭清除成对记录，迟到响应不能覆盖当前弹窗或重新打开已经关闭的弹窗。
- 只有 `replay.verified` 才展示历史、缓存键和用量对比。`first` 不等于
  `recovery`：首次重放也可能失败。未核实的后续请求只能显示为候选，
  摘要和完整详情均不得将它标为已确认恢复。缺少用量时不补零。
- 同一弹窗内，顶部切换和诊断区的配对链接使用同一选中状态，详情、采集查询、导出参数与文件名指向同一请求。
  未核实的候选也遵循此规则。非配对链接和独立运维诊断面板保留面板内浏览及返回本次请求的能力。
  切换成对记录时保留各自的阅读位置及完整详情状态。测试必须覆盖
  读失败重试、旧记录、关闭后重新读取、关联切换、独立导出和窄屏滚动。

## 请求错误来源与独立列配置

- 官方 v3.53.0：请求明细 `recordStatus=error` 可附带
  `errorOrigin=proxy|upstream|connection|unknown`；其他状态携带来源应拒绝。
  来源按已保存事实解释，不能根据客户端状态码或错误文案猜测。
- 列表、总数、分页在同一来源过滤后计算，投影和 SQL 共享分类优先级。
  列表专属的状态/来源不进入图表与汇总；汇总/概览/指标 API 对误带这些字段的请求返回 400，不能静默忽略。公共时间、账号、模型等筛选继续联动。
- 成功/全部共用 `usage-records`，错误使用 `usage-error-records` 保存显示和顺序。
  错误首列固定、不可隐藏；操作右固定。时间窄列显示时间与日期，原完整值作为提示。
- 基础表格仅允许显式固定在左侧且处于该分区末尾的 custom 列按 grow 扩展；
  selection/actions 等固定宽度不受影响。列移动不能跨越左右固定分区。
- 数组操作须兼容继承的 Vue DOM 配置（ES2022 lib）；提高 target 不会自动提高 lib。
  涉及新内建 API 的改动使用强制重新类型检查验证，避免增量缓存漏掉构建兼容问题。
- 保留 NewCPR 原有全部视图、详情入口、分析图表和当前样式。验证实际组件的横向滚动、
  列排序、隐藏、恢复默认与视图隔离，不以单独类名断言替代浏览器检查。
