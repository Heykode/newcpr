# 官方 3.68.0-rc.3 至 rc.4：请求历史、建连等待和管理端

NewCPR `codex/upstream-v3660` 从 `3790be59851ca105026445f7ec85617cbbcac3a2`
继续适配。官方 `zyycn/codex-proxy-rs` 比较区间为
`7a7ba74d2a95dcd88c23386520cbdca4c211a506` 至 `95d1e7bdb8281be2ebaf815d083809afa17dd760`，
共 22 笔、82 个文件。以下只描述该区间，不表示已发布或已部署。
合并目标 `main` 的 `a3b1ae99e` 与共同基线 `8495cb7be` 同树。合并范围还含
[rc.2 适配](upstream-v3641-round20-native-parity.md) 的迁移 `0126`，本区间无额外迁移。

| 官方提交 | NewCPR 对应处理 |
| --- | --- |
| `99e419dae` | 安装 Action 固定到 2.91.3，发布 Action 固定到 3.0.6；覆盖本地质量、缓存、安全扫描和发布工作流。 |
| `e8ea44795`、`6f90480ae`、`816ebf1d6` | 更新 Rust 锁、AWS/Redis、压缩与解析依赖，sevenz-rust2 0.28、jsonschema 0.66.1。无插件运行时，不引入插件依赖。 |
| `6b23b34a6` | 更新 Vue、Pinia、路由、国际化、Vite、Vue 插件、vue-tsc 和 pnpm 锁。 |
| `688149feb`、`49fede4a3`、`e34c7e11f`、`9a79c0721` | 在原生侧栏和公共控件实现适用交互，保留 11 个入口、本地主题、移动焦点和版本管理。 |
| `1395aca2f` | 组件开发规范补公开 API、事件时机、真实调用方、异常状态与动效检查；不复制上游组件库发布和文档站工具。 |
| `55efe0ff9`、`f24b15087`、`c71d8f6f8` | 圣诞旋转雪花、浅色春节对比度、节日层移出滚动容器。保留本地日期、隐藏暂停、减少动效。 |
| `cc9eed5ca` | Antigravity CLI 1.6.1、制品验证、原生生成、请求头、套餐与额度。 |
| `6728bf639` | 连接池输入全宽左对齐。排班比例和主题高度继续用现有小号右对齐步进框。 |
| `9bc0b21d9` | 直连、源地址绑定和代理握手的进展计时，三语设置帮助同步。 |
| `9a7821237` | 明确换号时的推理过滤与历史、工作区匹配。 |
| `93dea1f87` | Responses 鉴权后接收，在分块上传时预计算大字段摘要。 |
| `b43c562f3`、`316dfa86b`、`bba94881d`、`95d1e7bdb` | 仅对应上游预发布版本、通道、更新说明；不替换本地版本、更新源或发布历史。无新增迁移。 |

## 请求和连接

- `gateway-api/openai/responses/http` 在鉴权后进入 `ingress::receive`。单帧、小型已知长度
  identity、gzip、deflate 沿用原解码器；分块 identity 和 zstd 可边收边处理。zstd 逐帧限制窗口，
  拼接帧共用已鉴权快照的解压上限，错误和超限不进入执行。上游独立 `data_plane/body` 的
  窗口常量在本地由 `responses/request` 共享。保留本地诊断的原始 wire；分块 zstd 同时持有
  压缩字节和解压缓冲，不能直接推断峰值内存下降。接收计时包含鉴权，部分解压计时与接收重叠。
- `gateway-protocol` 的 `JsonBodyBuffer` 只为至少 4 KiB 的片段建立候选。`GenerateRequest`
  使用弱引用，不改变相等语义或池生命周期。OpenAI `transport/request` 传给
  `websocket/continuation` 和 `history`；仅最终字节完全相等才复用。未命中、转义、改写、
  索引过期及普通解码均可重算。保留 Chat 的输出 ID 核对和非增量协议边界。
- `scope_request_to_account` 区分明确换号、同号、未知；不修改选号、租约、计费或缓存键。
  `client_sse` 先按隐私处理后的完整历史匹配，后从发送部分去除旧会话字段和未引用的旧加密推理。
  `compat/request` 与 `client_projection` 先还原断点改写和被移除项，再接回历史前缀。
  HTTP 回退从完整原件投影。保留显式/隐式引用、工具、压缩和本地明文摘要转换。
- QX 比官方多匹配会话、线程和窗口。`qx_application` 使用冻结的原始锚点生成仅供本地匹配的
  标识；`correlation` 在隐私摘要中按原顺序还原已映射的轮次键。不写回握手。不跨账号、
  下游 Key、工作区、出口或精确续接归属共享连接。工作区变化的第三轮必须完整重发。
- `websocket/{coordinator,handshake,progress,pool}` 保留账号和代理容量、原始出口选择、熔断、
  连接上限和取消语义。排队只扣首次等待；TCP 连通和实际读到握手数据刷新空闲计时。
  同一次后台建连已经停滞后不再给后来者新等待额度。必须使用 WS 或已发送业务的请求不改走 HTTP。

## Antigravity 和管理端

- `profile/{artifact,selection,view}` 同步 CLI 版本、提示来源、二进制完整数字边界和跨块验证。
  `transport/{account,client,headers,json,request}` 与 `provider/{affinity,chat}` 区分 CLI 和 Desktop
  的账号元数据。仅原生 JSON/流式生成采用合法 CLI 轨迹，保留显式 session 字段。保留本地
  Gemini 混合工具和 schema 修复、Claude 工具 ID 修复、Chat 隔离、计数和独立搜索。
- 本地只使用个人 OAuth，`provider/execution` 不另设 API Key 分支；构造和发送两处统一过滤下游
  私有头，不影响普通业务多值、显式 UA 透传及换号追踪头清理。`credential/quota` 允许空额度组，
  空 paid ID 回到有效 current tier。`admin/provider` 只为两个已知 Team ID 兜底，不猜测其他档位。
- 上游 UI 子模块 `241c4aef` 至 `36871541` 按调用点迁移，不另装组件库、插件菜单和示例站。
  `AppSidebar` 保留“关于”、语言、主题、更新、登出与展开入口；宿主负责路由守卫和移动遮罩。
  `SidebarNav` / `SidebarEntry` 折叠单子项直达，禁用不触发；多项浮层 300/300 ms，
  提示 800/200 ms。`BaseModal`、`BaseSelect`、`BasePopover` 在所属窗口关闭时收起传送的面板，
  离场时不可交互。质量抽屉原本通过 `v-if` 卸载，未换成新的抽屉框架。
- `views/accounts/index` 在动态组件分支明确 `BaseTable<AccountRow>`，不更换移动列表或改变数据。
  本地 `BaseNumberInput` 的默认小号与显式小号均已右对齐，连接池使用 `BaseInput`，保留本地
  每账号建连上限，不恢复全局 `maxConnecting`。

## 验证

仅在 OVH 六核隔离环境使用冻结依赖、回环模拟上游、合成数据和临时数据库。
未使用生产账号或真实上游，未验证公网性能、发布或部署。以下数字不把定向复测重复加到全组。

| 边界 | 代表用例 |
| --- | --- |
| 鉴权、分块解压、长字段改写 | `responses_authentication_rejects_invalid_credentials_before_reading_body`、`streamed_responses_preserve_input_and_bound_concatenated_zstd`、`string_digests_require_exact_bytes_even_after_chunk_splits_or_edits` |
| 换号首包、完整回放与增量续接 | `cross_account_full_replay_only_omits_unreferenced_encrypted_reasoning`、`switched_account_filters_only_the_first_frame_and_continues_under_workspace_privacy` |
| 读到握手分片、共享等待超时、强制 WS | `websocket_opening_uses_the_idle_interval_between_handshake_reads`、`shared_websocket_opening_falls_back_after_stalling_and_stays_expired`、`required_websocket_new_chain_does_not_escape_through_the_opening_budget` |
| AGY 制品、CLI 会话和头部 | `cli_version_may_follow_packed_data_but_must_match_the_whole_number`、`cli_agent_sessions_survive_multiple_steps_without_overwriting_client_values`、`native_and_translated_requests_forward_business_headers_with_account_identity` |
| AGY 套餐、空额度组 | `account_and_request_plans_prefer_paid_description_then_known_team_tiers`、`informational_workspace_group_keeps_the_plan_without_inventing_windows` |

- 首轮 `gateway-api`、`gateway-core`、`gateway-protocol` 通过 1624 项，唯一失败为源码冻结
  清单缺 `ingress.rs`。补登记后 20 项定向复测全过，包括冻结清单、鉴权前不读正文、
  分块解压、长串摘要和诊断顺序。
- 首轮 `provider-openai` 和 `provider-antigravity` 通过 1858 项，唯一失败为官方新测试未计入
  NewCPR 原有的 `reasoning_text` 到 `summary_text` 无损转换。保留精确数组比较，修正预期后
  重跑 18 项全过，包括三轮换号、分段握手、停滞后共享等待、CLI 会话和明文兼容。
- `gateway-store` 的 Redis、备份和 PostgreSQL 代理删除筛选组通过 146 项。
  使用临时 Redis 8、PostgreSQL 18 和模拟 S3，未跑全部存储测试。
- 先检查上述五个直接改动的 Rust 包，再对全部 11 个工作区成员运行
  `cargo clippy --workspace --all-targets --all-features --offline --locked -j1 -- -D warnings`，
  均通过。全工作区静态检查不代替全工作区运行时测试。
- `vue-tsc` 升级复现动态表格 59 处插槽类型错误，声明桌面表格泛型后通过。
  前端单测 878 项通过。侧栏布局调整后重跑 `pnpm build`（含类型检查）通过。
- Chromium 复现程序关闭弹窗后列表仍可操作。修复后 `upstream-v3680-rc4` 在 Chromium、WebKit
  的 1440 和 390 像素视口通过，覆盖关闭和回焦、折叠单项和多项、禁用、节日长页面、
  减少动效、11 个菜单入口和无更新状态的底部按钮布局。`account-mobile-cards` 通过。
- `modal-exit-lifecycle` 旧断言与 `76482e338` 已接入的单层淡出冲突。按该提交和
  `account-oauth-onboarding` 的既有合同核对外层 `opacity`、内层 `transform`，追加离场禁用检查。
  `overlay-forms` 首次加载超时发生在 Vite 预构建期间，仅分离首屏加载与交互超时。两组复测均通过，
  后者覆盖 Chromium 和 WebKit、320/390/1440 像素及浅色和深色。
- CI 和发布脚本契约分别通过 8 和 14 项。`actionlint` 1.7.7 排除其无法识别的既有
  `concurrency.queue` 和 `ubuntu-26.04` 两类诊断后通过。未触发 GitHub Actions 或实际发布。

## 复查修复

- `upload_digests_survive_first_event_wait_but_not_delivery_or_cancellation` 在修复前收到
  15 秒心跳时已无法取得索引。原生 HTTP Responses 改由首事件等待任务持有强引用；
  修复后实际分块上传的长字段在等待中能查中，首事件返回和提前断开两种路径均释放。
  `cargo test --offline --locked -j1 -p gateway-api --lib --test main` 通过 2 + 734 项。
- Chromium 的 `account-templates` 在修复前复现提交即收起菜单。区分外部禁用和本次请求忙碌后，
  验证等待期禁止重复操作、409 错误保留在原菜单、刷新后手动重试、成功关闭及跨页选择。
  质量监测模板本来就在点选时主动收起，保留这一独立交互。
- `upstream-v3680-rc4` 在修复前按 Enter 后焦点仍在父项；修复后 Chromium 和 WebKit
  在 1440、390 像素均通过即时进入、延迟打开后进入、跳过禁用项、方向键、Home/End、
  Escape 回焦、Tab 离开和键盘选中路径断言。真实侧栏仍为 11 个平铺入口，多子项用组件样例验证。
- 最终前端 `pnpm lint`、`pnpm build`（含类型检查）及两份 HTTP Rust 文件的 `rustfmt --check` 通过。
  `node --test --test-concurrency=1 tests/*.test.mjs` 878 项全部通过，无跳过。
  `cargo test --offline --locked -j1 -p codex-proxy-rs --test main architecture::` 14 项全过。
  按 Git 文件清单复核前后端待提交源码与实测目录，未发现内容差异。
