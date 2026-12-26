# Component Guidelines

> How components are built in this project.

---

## Overview

<!--
Document your project's component conventions here.

Questions to answer:
- What component patterns do you use?
- How are props defined?
- How do you handle composition?
- What accessibility standards apply?
-->

(To be filled by the team)

---

## Component Structure

Check the public entry and actual consumers before changing a shared component.
Keep primitive controls in `src/components/base`, cross-view compositions such as
`BatchActionMenu` in `src/components`, and business-specific state in its view.
Prefer slots and host wrappers to adding domain flags to a base control.
Keep simple controls in one file. For a component directory, use its existing
entry, local `types.ts` and `context.ts` as needed; keep private components,
composables and pure utilities under their owner. Move only reused logic to
shared modules. Update imports, consumers, examples and interaction tests together.
Check prop types, defaults, keyboard handling, busy states and theme overrides.

For each changed public component or subcomponent, map the intended behavior to
its reference, user action and expected result. Check model updates, event order
and payloads, slots, exposed methods, imports and rendered styles. Distinguish
unsupported APIs from unverified ones. Exercise a minimal default instance and
the actual host view, including empty/disabled options, keyboard and pointer,
interrupted transitions, scrolling and narrow layouts. A teleported panel
must stop accepting input when its owner closes; verify focus on return.
For shared changes record the tested callers and remaining differences.

Selection uses stable business IDs across pages. The header checkbox reflects
only selectable rows on this page. Announce the total count separately from
the menu label. Use `BaseDropdown` with `BaseMenuItem` for keyboard navigation.
Keep a frozen target snapshot for destructive actions; never replay unknown
results or infer success from the batch HTTP status.

Use a separate `useColumnRuler` per persisted layout. Commit only on Save;
Escape, loading and unmount discard drafts. Reset includes widths, visibility
and supported column order. Keep selection, expansion, index and action controls
out of resizing unless explicitly enabled. Share measured widths and sticky
offsets across the header, displayed rows and ruler. Preserve the previous
layout with retained rows while loading. Never derive billing from displayed
cache rates; distinguish missing samples from measured zero.

---

## Props Conventions

<!-- How props should be defined and typed -->

(To be filled by the team)

---

## Styling Patterns

- QX presentation uses the existing theme compiler and shared Base components. The
  `qianxing` color profile supplies warm surfaces and terracotta accents; explicit
  seed and component/token overrides still win, and existing nondefault profiles remain.
- `themeDesignVersion` migrates only the untouched former default once. Do not reset
  customized themes on initialization or when the user later selects an old profile.
- Bundle QX Display with its OFL license; use it for headings and system fonts for
  body text. Preserve semantic chart colors, table column keys and density overrides.
- QX is a layout and interaction design, not only a palette. Use outlined fields,
  compact navigation, a top bar with the mobile menu, restrained panel geometry,
  flexible field widths and visible removable filter conditions. The menu must not
  float over content. Keep route-guard cancellation, mobile focus trapping and
  focus restoration intact.
- Form actions wrap when their minimum readable width does not fit. Avoid fixed
  two-column filter layouts across unrelated viewport sizes or squeezing a long
  date range behind ellipsis. Preserve customized theme tokens and dimensions.
- Shared visual work must not rewrite request health, hotspot ranking, analytics SQL,
  queue/affinity rules, sorting, pagination or account eligibility. Keep presentation
  tests aligned with approved layouts instead of restoring obsolete UI restrictions.

---

## Accessibility

<!-- A11y requirements and patterns -->

(To be filled by the team)

---

## Common Mistakes

<!-- Component-related mistakes your team has made -->

(To be filled by the team)

### Asynchronously Persisted Switches

- A native checkbox can retain its clicked state when its controlled value is
  unchanged after a rejected API save. Do not assume an unchanged model prop
  restores the DOM automatically.
- Keep a local displayed value for the pending edit and reconcile it with
  confirmed settings after the save completes. Disable repeated changes while
  saving; retain a visible failure state and allow retry.
- Follow `DetailedCaptureControl.vue` for this request-local pattern. Do not
  change the shared `BaseSwitch` merely to implement one feature's persistence.
- Browser regression coverage must assert the actual checkbox state after
  rejection, then a successful retry; API-payload assertions alone are not enough.

### Modal Exit Lifecycle

- `BaseModal` emits `afterLeave` after its real transition. Preserve visible
  content, titles and confirmation counts until that event, rather than replacing
  them with empty defaults when the open model becomes false.
- Closing still cancels requests and invalidates stale responses immediately.
  Delayed visual cleanup must not allow a closed request to update another modal.
- Clear editable drafts, selected targets and plaintext keys on `afterLeave`,
  only if that modal is still closed. A late callback cannot erase a rapid reopen.
- Multi-root modal wrappers must explicitly forward each modal's leave event;
  single-root wrappers may forward undeclared listeners to their `BaseModal` root.
- Verify non-reduced-motion exit frames, rapid reopen and sensitive-content
  removal in desktop/mobile browsers, plus composable cleanup regressions.
- `BasePopover.closed` fires after the panel's leave transition completes, only
  while still closed. Consumers restore focus after that event, without taking
  focus away from another control selected by the user. A disabled cleanup trigger
  returns focus to its caller's available fallback. Cover normal/reduced motion,
  cancellation, outside clicks and rapid reopen in browser regressions.
- Hover/click help tests must verify the panel is open at the moment Escape is
  sent. Viewport changes can dismiss hover content; avoid mixing delayed focus
  opening with a click that toggles it closed.

### 界面文案与校验时机

- 复用既有业务组件和处理函数，布局与操作位置以当前批准设计为准。标题、按钮只写名称或动作，不重复字段值、
  状态和已清楚的交互；详细规则放已有 Popover，关键错误与不可逆后果就近展示。
- 自编 UI 文案用短语或短句，结尾不加句号，省去分号；完整句子之间可以用句号。
  同步检查弹层、提示、错误和各语言资源，保留缩写、URL、版本、小数、代码、原始日志和用户输入中的标点。
- Tooltip 放短名称，Popover 放多段说明或链接，帮助入口兼容键盘与触屏。
- 官方 ZPopover 的 `reference` 插槽接入本地 BasePopover 时使用 `trigger`；帮助内容保留命名 dialog，
  图标放既有 FormItem `label-extra`，按现有 BaseIconButton 的 `label`/`size` 接口适配。浏览器须确认入口真实出现且能打开，不能仅凭类型检查。
- 账号、API Key、代理行菜单使用官方 v0.12 的 `BaseDropdown` 键盘逻辑和共享 `RowActionMenu`。
  方向键、Home/End 跳过禁用项；Enter/Space 激活；Escape/Tab 关闭；选择后恢复触发按钮焦点。
  `BaseMenuItem` 只在 Dropdown 内设置 `menuitem` 和 `tabindex=-1`，其他消费者保持普通按钮。
  浏览器测试按 `menu/menuitem` 定位，不为旧按钮断言去掉官方菜单语义。
- `BaseIconButton.pressed` 未提供时省略 `aria-pressed`，显式 false 必须保留为 `aria-pressed="false"`。
- 新增表单项不在尚未编辑时显示必填错误；失焦或提交后提示，提交始终完整验证。
  动态规则使用稳定身份，删除前项不能把后项的输入状态移到其他规则。
- 运行设置的 `maxSameAccountRetries`（默认 3）与 `maxAccountSwitches`（默认 31）是独立的
  0–31 整数；`maxRequestAttempts` 为 1–32。清空不是 0，折叠后保存仍须校验。
  三语提示区分故障换号、资格重选和 WS 传输恢复；浏览器验证显式 0、保存及刷新回读。
- API Key 安装 ID 默认空，生成只填草稿，保存后发送；清空删除该 Key 覆盖。
  代理测试结果放选择器旁，出口 IP 放详情，不新增说明卡片。

### 主题与共享侧栏（官方 UI 4ff8a588 适配）

- 浅色 `soft` 卡片最外层阴影使用 `0 10px 20px -14px` 和原有 `0.28` 透明度。
  保留内层、暗色、普通材质和强度缩放；零强度和 `qianxing` 的无阴影规则仍优先。
- `createTheme({ name, preset, colorId, primaryColor, customization })` 统一派生。
  `themeCustomization.profile` 记录尺寸来源 `id` 和预设填入的 `inherited` 键，只有与来源尺寸相符的标记有效。
  切换 `themeProfiles` 只替换继承项，保留手动项、来源不明的旧配置、直接 Token 和独立材质。
  改主色保留尺寸来源；单项恢复或手输当前默认尺寸后重新跟随预设。碰巧等于下一预设的手动值仍可重置，
  只改来源也计入未保存修改。保存、撤销、重读必须保留来源。
  明暗预览由草稿模式和系统偏好决定，不污染正式页面。默认/柔光材质侧栏默认圆角为 0/18px；
  显式尺寸优先。千行暖白保留本地色板、输入描边、6px 控件和 10px 卡片。
  持久化键 `codex-proxy-rs-theme` 不变，无 `themePreset` 的旧配置补 `default`。
- 预设底色仅参与表面派生，不写回 seed；背景字段显示实际容器底色。显式确认 `colorBgBase` 即使与通用底色相同也保留，只有重置才恢复自动派生。
  单选和复选的普通选中及半选标记使用 `text-cp-text-light-solid`，不能借用主按钮文字色；检查正常、禁用、错误态的实际颜色。
  输入标签、分段轨道与输入框分别覆盖，透明度按真实 Token 白名单判断，账号分组显式启用透明度。
- `BaseModal` 外层只过渡 `opacity`，面板只过渡 `transform` 并继承时长和缓动，不叠加两次淡出。保留离场清理、焦点和滚动锁；减少动效时长归零，减少透明度时禁用遮罩模糊。
- `useFestival` 只根据本地圣诞与北京时间春节自动生效；登录链接只预览挂饰，状态不持久化。隐藏暂停，恢复可见重新计算，减少动效只显示静态标识。
- 本地 CSS Token 与直接覆盖键仍为 `--cp-*`。移植官方无前缀 Token 消费者时，
  同步调整过滤、预览和显示；派生变量列表不得因错误前缀变成空白。
- `BaseSidebar` 是公共布局；`AppSidebar` 承担本地菜单与路由。
  `defaultActive` 和 `updateActiveIndex` 必须对应真实路由，拒绝跳转不高亮目标。
  手机点击菜单先收起遮罩和焦点锁，再等待 route guard，避免离页确认框被遮挡。
- `BasePopover` 的 `enterable=false` 禁止鼠标驻留，不抹掉键盘 focusin 和离开清理；
  `role` 只接受 tooltip/dialog。折叠侧栏使用 tooltip，分组 Popover 保留触屏点击。
- 折叠多子项侧栏支持键盘直接进入已打开或未打开的浮层，跳过禁用项，退出时恢复父项的导航顺序。
  账号模板应用中禁用重复提交，不能把等待状态当成整个浮层被禁用；失败保留菜单和就近错误，成功才自动关闭。
- 浏览器验收包含五预设、两材质、明暗、旧存储/保存刷新、自定义覆盖、被取消的导航、
  手机焦点与真实多分组几何布局。复用 `theme-preview.mjs` 和 `upstream-v3330.mjs`，
  单次场景扩展放仓库外；仅类型通过不能证明遮挡和重叠不存在。

### 输入控件（官方 UI v0.11.0）

- `BaseForm.disabled` 通过 `useFormDisabled` 传给控件。控件缺省值为 `undefined`，
  显式 `false` 可覆盖父表单。动态禁用时关闭已展开的选择器、颜色与图标弹层，
  不留下键盘或鼠标提交入口。禁用文字相对禁用容器底色保持可读。
- `BaseSwitch` 的滑块相对实际轨道定位；明暗、窄屏、非整数缩放及自定义宽度
  都要核对两端内边距，不能依赖容器查询单位在各浏览器中的取整一致。
- Input、Textarea、Select、InputTag、NumberInput 共用 `controls/input-styles.ts` 的行高、
  内缩、禁用和错误状态。尺寸接现有 `sm/md/lg`；NumberInput 默认仍为 `sm`。
  输入/标签/选择器的默认宽度放在组件层，让调用方宽度类可以覆盖。
- `BaseSelect` 保留官方字符串/数字泛型、单选/多选、搜索/remote、清空、折叠标签、
  键盘导航和禁用选项。单选清空返回 `undefined`，页面接入时保留其空筛选或不接受清空的业务合同，
  不把共享控件缩成仅字符串、不支持清空的实现。
- `BaseInput` 的自动填充 CSS 动画和监听名称必须一致；专属 `cp-input__field` 选择器的
  动画样式不使用 scoped 名称改写。验证浏览器真实动画事件同步 model，不只派发 input。
- `BaseInputTag` 支持回车/空格提交、失焦保存、IME、退格删除、最大数量、只读/禁用、
  拖拽排序及折叠弹层。溢出标签的 Popover 使用本地 `trigger` 插槽和 `teleported=false`，
  内部焦点移动不误提交；`BasePopover` 默认仍 Teleport。
- 账号分组继续使用既有多文字标签布局，不能因为输入控件标签更新改成图标叠加。
- 浏览器检查实际设置保存重读、标签及选择器键盘/手机交互；旧测试辅助导入和
  schema 要同步，不以还原旧组件行为通过检查。

### PWA window controls overlay

Follow the official display-mode/geometrychange flow: a draggable blank titlebar,
settled visual viewport height, body inset, full-height page slot, mobile sidebar
and toast offset. Use local cp theme tokens and update theme-color on theme commit.
Normal browser tabs have no inset. Check actual browser geometry at short and mobile
viewports after resize/zoom; CSS class assertions alone cannot establish no overlap.
Quota-reset settings share the three-window input component with Smart, but each
strategy keeps its own object and reset defaults. Keep the existing inline layout.

### v3.54.1 shared display rules

- Request country has its own card with four policy descriptions and an explicit
  Codex OAuth scope. HelpPopover supports structured default-slot content while
  keeping the plain content prop for existing consumers. Preserve keyboard/touch access.
- Account and group forms share the model access editor; blocklist wording must
  not imply account-only behavior. Keep the 15 Codex account plan filters separate
  from upstream API-key account types.
- Shared usage tables always pass the original timestamp to UsageTimeCell and
  define the 128px time width in shared columns, including dashboard callers.
- Cost chart legend, lines and tooltips derive from one series definition. Empty
  activity can fill zero; active buckets with unknown prices remain null. Missing
  comparison estimates do not generate tooltip rows.
- Proxy create/test displays and completion notifications share batch summaries.
  Pending/running/skipped are not completed; location detection is independent of
  connectivity. Preserve optional location access and prioritize connection errors
  over location messages. Reuse lifecycle fencing and stop behavior.
- Local BaseTable uses sticky th backgrounds, not the upstream thead pseudo-element.
  Do not replace the local library merely to copy a submodule bump. Check actual
  WebKit and Chromium scrolling, fixed columns and expanded rows before parity claims.
  Use `data-overflow-tooltip` on the truncated text node in custom slots, not a
  whole composite cell or a control with its own details. Show only actual
  overflow after 350ms; leaving, ancestor scroll and Escape cancel pending opens.


### v3.58.0 公共组件与客户端配置

- BaseModal 的 open=false 立即触发已有消费者取消，但内容、body lock 和退出画面保留到真实 afterLeave；快速重开不能被旧回调清空。离场完成才销毁子组件，归还焦点并清理明文。不要机械改名为官方 closed 而遗漏本地调用方。
- Popover/Select 共用有界浮层定位，resize/scroll 仅打开时监听；Popover 支持键盘 focus-visible、Escape 和跨 Teleport 的 composedPath 检查。表格普通文本只有溢出才显示全文浮层。
- Segmented 显示确认后的受控值，异步更新不提前移动指示条；无选中值时首个可用项可以键盘进入，disabled 项不可进入。
- Toast 使用现有字符串 ID 服务；鼠标悬停和焦点进入分别暂停计时，两者都离开才继续。长文可换行和滚动。
- Key 有效期用浏览器时区的 datetime-local 编辑到秒。未改有效期的更新省略 `validity`；只改一端时，另一端原样保留服务端的 RFC3339 值，避免丢失回拨小时或亚秒精度。按实际时间校验；两个边界同时清空才恢复长期，7/30 天从本地零点按日历日计算。状态、详情、表单及有效期错误提示使用当前语言。批量编辑仍只更新用户勾选的字段，不以默认 false 覆盖混合值。
- 三平台配置共用 clientConfig 与 CC Switch helper；Codex 保留 auth.json 兼容载荷，Grok Build 为 Responses，Antigravity 为 GenAI。无独立用量服务时 usageEnabled 必须保持 false。
- 代理目标默认只测试打开菜单的行，仅当该行属于多个勾选项时才显示可选的批测及数量。批测最多并发 2，取消必须中止排队且忽略迟到结果；409 要求重新读目标版本。保存与结果不能更新常规出口诊断。
- 普通代理仅同一搜索允许跨页选择；搜索变化立即清空勾选并废弃旧预览，防抖和读页中不允许选择旧行。
  批量新增不依赖列表选择，搜索和列表刷新时仍可打开，批测、删除预览或提交期间禁用。
  至少一条创建成功才清搜索并刷新首页；结果未知或单独复测只回读当前页，明确全失败保留列表状态。
  关联和分配弹窗在搜索变化时立即使旧请求失效，防抖和加载期间禁用旧行、翻页及提交。
  分配弹窗保留已主动选择的账号，关闭或切代理才重置。
  单条和批量删除均冻结目标及版本，确认前统一读取去重计数及每项关联快照。预览异常不执行删除；确认后每 100 条串行提交，保留失败和跳过的目标。


### Shared controls from UI v0.14.0

`BaseModal.bodyScrollable` defaults to true; false gives the body a min-height-constrained flex column so inner scrollbars can retain fixed copy controls. Preserve modal focus, drag, exit cleanup and scroll-lock behavior. The icon picker uses the local Popover `trigger` slot, including its panel ID; upstream `reference` is not a local slot.

Ignore composition Enter (including legacy keyCode 229) in Select, InputTag, ColorPicker and IconPicker. Color errors use per-instance IDs and only reference existing messages. Tooltip ancestor scroll closes both an open tooltip and a pending delayed open; unrelated panel scrolling must not close it. Keep table minimum rows at 40px, symmetric edge padding, correctly accumulated right sticky offsets and centered sort indicators.

- HelpPopover 使用 24px 帮助按钮，支持桌面悬停/点击与触屏点击；禁用的 link 按钮和图标按钮背景保持透明，不影响其他变体的禁用样式。

### 列表窄字段与窗口统计

- 列表错误浮层直接使用当前页返回的上游 message 与 retryAfterMs；完整详情只在打开详情时读取。
- 账号显示优先名称，缺失时使用邮箱、账号 ID；邮箱与名称不同才显示副行，排序统一使用 name。
- 额度摘要的 Token 数与当前代表窗口来自同一条 localUsage；未知显示 —，零值保留 0，不能借用日累计替代。
- 新增提示优先使用已有 Popover，避免浏览器 title 与浮层重复；异步图标保持尺寸，响应式网格换列后保留焦点。

## Pending actions and confirmations

Validate confirmation, execution, success, failure and cancellation in the real component, including background controls. A pending confirmation is not a running operation. Show each action's loading feedback at its active control; other conflicting controls are disabled without duplicate spinners. Service restart requires explicit confirmation and server restartSupported; same-version completion requires a new instanceId. Keep focus restoration and prevent dismissal while submitting.

Shared account badges own their radius/appearance; consumers must not override them. Dashboard rows respond to available container width, and reduced-motion mode must update to the current value without a stale animation baseline.

### Usage icon hints and generated keys

- Use `IconHintPopover` for short usage labels, preserving keyboard and touch access.
  Custom action triggers close their hint in the click capture phase, before the action.
  Do not nest an icon button inside the model filter button.
- `HelpPopover` supports compact triggers and an explicit hover delay. Popover arrows
  align with narrow triggers for start/end placements, retaining viewport flipping,
  no-arrow geometry and the existing focus/updatePosition API.
- Generated admin Keys use a masked `ApiKeyResultDialog`; copying still uses the full
  original Key. Client Keys share the dialog with their existing CCSwitch action.
  Clear plaintext only after the exit transition, with the existing rapid-reopen guard.
- Schedule controls reserve their layout while the initial policy is loading, but
  stay invisible and inert. Do not replace this with display:none.
