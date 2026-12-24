# 官方 3.69.0-rc.2 后续至 3.69.0：额度、媒体、设备与列表

承接[第 23 轮](upstream-v3641-round23-native-parity.md)。NewCPR 源码基线为
`efc941ac7e8c01b15ecad46d8f797d9f8949d800`（`v3.75.0`），官方 `zyycn/codex-proxy-rs`
固定从 `b13a9093203726f6197a9e3ac28519c0506acd5d` 到 `67084e5d07d528ef2c4ca76eaf294509140f58e3`，
共 21 笔、162 个文件。`modules/ui` 从 `9126b37a482a61d75565ba9c41c1a164e003782e`
到 `5d10973cb56712e955aa60be021c667d0911e0e5`，两笔、7 个文件。
只做源码适配，未访问生产机或核实线上版本。

## 合并对照

| 官方提交 | 本地入口、行为与差异 |
| --- | --- |
| `c54a1e2` #957 | Antigravity `provider/execution`、`feedback` 与 `credential/refresh`、`query` 共享首次交付前 401 的凭据恢复。按账号和版本协调并发刷新，沿用部署方可选 OAuth 注册、出口、租约、取消后写回和失败退避。由 Core 根据交付状态、操作副作用和重试预算决定能否重试，原账号恢复不依赖换号次数。 |
| `56110ea` #959 | OpenAI `credential/quota`、`scheduling_projection`、`selector` 和 `capacity_wait` 将本地额度耗尽的有效恢复时间送至 Core 错误、API `openai/error` 和 Responses WebSocket。保活后的 SSE 复用现有 HTTP 错误投影。未知、过期或其他选号失败不编造时间。没有修改计费、利润、Fast 倍率或预计周额公式。 |
| `197e567` | `AccountQuotaPanel` 按能力打开 `AccountDevicesModal`，管理 API `admin/accounts/devices` 经 Admin 端口进入 OpenAI `credential/devices` 与 `transport/devices`。查看、单个登出和全部登出均依赖当前 OAuth 身份与凭据版本；操作复核维护出口。列表不预取设备，单台保护当前会话，全部登出需确认，未引入其他平台入口。 |
| `10047a1` #961 | `gateway-api/openai/video` 与 `gateway-protocol/openai/mcp` 保留现有文件和 MCP 入口，OpenAI `provider/media` 统一视频与 Sound 的发现、直调、模型权限和账号选择。付费资格由已知套餐判定；文件、任务按 Client Key、账号和身份绑定。`transport/client_video`、`client_json` 保留隐私规则，但不得在准入后更换目标或资源。公共音色预检与生成使用同一租约，不重放生成。客户端配置见[部署说明](../deploy/README.md#sound-和视频工具)。 |
| `cf4641d` #958 | `AccountQuotaPanel/AutoReset`、`reset-credits/automatic`、Admin `reset_credits`、Store 策略及消费账本按账号保存 `alsoOnExpiry`，缺省关闭，不把旧 `expiryEnabled` 解释为授权。周条件与独立临期取早，临期不受周额度查询失败或恢复等待限制；库存、原卡、原请求、未决、身份和版本仍需复核。沿用账号 JSONB，不引入官方全局设置迁移或插件 SDK。保留原 5 小时、7 天、临期附加周条件、手动及批量模式。 |
| `438010c`、`aa30e12` | `UsageRecordsTable` 复用 `AccountIdentityCell`，标题按当前自定义名、请求时名称、邮箱、账号 ID 取首个非空值，独立副行保留去重后的请求时名称和邮箱，保留套餐及按 ID 点击筛选。仅请求记录关闭头像，仪表盘保留头像；详情继续用 `UsageAccountCell`。 |
| `99bf8de`、`17c1820` | `LastUsedAtCell` 数据更新时立即重算，近期逐秒、其余复用界面时钟，保留绝对时间。`useTablePageSize` 接入账号、账号组、Key、代理、请求记录、模型价格及备份记录；只恢复合法条数，不跨标签改写当前查询。 |
| `424a998`、UI `3489667`、`5d10973` | 账号行展开按钮与 `BaseTable` 展开状态隔离，滚动时合成行；`BaseScrollbar` 直接更新滑块并处理缩放拖动。保留本地列设置、排序、移动布局和面板操作。 |
| `76324bd` | `stores/modules/theme`、`themeSnapshot` 和全局样式准备主题快照与屏外占位，保留现有主题选择、持久化和表格重绘。 |
| `6e2ac6b`、`4401b02`、`530e99e`、`bbed7db` | 合入适用的多语言标点和前端文案规范；在既有开发规范中补入维护者回复、评审及提交前兼容范围核对。不导入官方个人环境或新增平行流程。 |
| `7ab7937`、`88bdafb`、`81e8db6`、`9d26b3f`、`3f2c02f`、`67084e5` | 核对 rc.3、rc.4、正式版的版本和发布通道，不覆盖 NewCPR 版本、发布渠道、锁文件或部署流程。已有 pnpm 12.30.1。 |

沿用已确认的排除范围：日语、插件、上游 API Key 账号、SIWC、宽松亲和及独立 Key 自助页。
保留下游 Client Key、QX 画像、业务与维护出口隔离及 Team 管理。

## 复查差异

- 官方 `provider_accounts/reset_credit_automation` 和 `accounts/reset_credit_automation` 排除停用账号。
  本地原有账号级策略只检查了策略启用，现由 `PgResetCreditsStore` 在扫描、检查完成、领取、
  取执行参数及首次消费许可时核对账号启用状态。停用保留策略，面板与排序均隐藏计划；
  已登记的原请求仍走显式确认，不改变手动或批量用卡。
- 官方 `cf4641d` 在额度复查后重算独立临期。NewCPR 另有持久队列，入队时的周触发标志不能
  决定执行时的临期资格。按当前时间、冻结原卡和本次新鲜库存复核，仍校验 90 秒时效、
  策略版本、身份与其他消费。短窗口预留库存复核时间；失败且已到计划时，按剩余时间的
  三分之一安排再次检查，间隔限制在 1 至 60 秒，最后不足一次检查时不循环。不是消费重试。
- 名称去重、可见数字字段标题及设备操作失败后的弹窗错误为本地界面修复。旧列表失效时
  只允许重新查询，不从失败响应推断登出成功，不重放操作。

## 关键回归入口

下列路径相对于 `backend/crates/`，覆盖上游功能以及 NewCPR 的接入差异。

| 范围 | 测试入口与检查点 |
| --- | --- |
| 首次交付前 401 | `providers/antigravity/tests/credential/refresh.rs`、`tests/provider/execution.rs` 和 `gateway-core/tests/engine/coordinator.rs`：取消时已开始的轮换仍提交，并发请求共用一次轮换，已输出后不重放。 |
| 额度恢复时间 | `providers/openai/tests/provider/contract/quota_usage.rs`、`gateway-api/tests/openai/error.rs`、`responses/http.rs`、`responses/websocket/forward.rs`：限定候选范围、同一账号取完整恢复时间、池中取最早时间，HTTP、保活后 SSE 及 WebSocket 均可见。 |
| 设备 | `gateway-api/tests/admin/accounts/devices.rs`、`providers/openai/tests/credential/devices/`：鉴权、禁止缓存、确认参数、错误列表、凭据变化、单台操作前后复核和全局请求次数。 |
| 媒体 | `gateway-api/tests/openai/video.rs`、`gateway-protocol/tests/openai/mcp.rs`、`providers/openai/tests/provider/media/` 和 `contract/model_account_eligibility.rs`：握手、分页、套餐、公共音色、资源归属和不可重放。`privacy_preserves_checked_sound_routes_and_resources_before_any_network_call` 与 API 两项目录镜像测试先失败，修复后通过。 |
| 重置卡 | `gateway-admin/tests/model/reset_credits/`、`gateway-api/tests/admin/reset_credits.rs` 和 `gateway-store/tests/postgres/reset_credits/`：旧策略反序列化、临期查询截止、周额度恢复保护、原卡复核与延迟库存。 |
| 界面复查 | `frontend/tests/browser/upstream-v3690.mjs`：自定义名与请求快照共存、无邮箱和重复字段、设备操作失败与刷新、切换账号及重开。`account-credits.mjs`：两种模式中提前量、周剩余上限的可见标题、窄屏布局和保存值。 |

## 验证范围

验证使用指定的六核隔离机、合成数据及回环模拟上游，不使用生产账号或真实卡。
不代表已验证真实第三方授权、实际设备登出、付费媒体生成或线上升级。

- 前端 `lint`、类型检查与构建、880 项单测通过。`upstream-v3690` 在 Chromium 和 WebKit 的
  1280、390、320 像素宽度下检查设备列表按需加载、当前设备保护、登出确认、分页恢复、
  相对时间、展开、主题切换、滚动拖动和请求记录筛选。`account-credits` 另验账号面板入口和
  周额度与临期组合保存。`upstream-v3680`、`usage-columns`、`table-sort` 通过。
  `account-mobile-cards` 首次误将批量操作的回读识别为排序请求，改为等待目标排序响应后通过。
- 后端首轮在隔离 PostgreSQL、Redis 上运行七包的 `--lib --test main`，5,033 通过、5 失败。
  管理端用例使用了错误的会话 Cookie 名；Antigravity 两个用例分别混用了注册来源、误将
  并发场景的请求间隔设为一小时。仅修正测试设置，不放开鉴权或业务间隔。
  单台登出计数、连接本地续接断线分类在原二进制上各串行复跑 12 次，双线程复跑 10 次均通过。
  首轮偶发原因未确定，保留原判断及断言。
- 针对两处适配遗漏，用新断言和修复前实现单独复现：`planned_reset_rejects_a_consumed_card_restored_by_a_late_inventory_read`
  读到了已消费卡的未来计划，`sound_accepts_the_official_extended_paid_plan_names` 对 `promax`
  返回 `NoEligibleAccount`。前者将面板和调度共用的消费过滤放到 Store，后者补齐官方已知
  `promax`、`edu_plus`、`edu_pro`，未知套餐仍不得调用付费工具。
- 修复后七包专项回归 698 项全部通过（Admin 14、API 17、Core 8、Protocol 4、Store 46、
  Antigravity 129、OpenAI 480）。逐名核对覆盖首轮 5 项失败、上述 2 项反例和临期查询
  截止等新用例。此数与首轮有重叠，不作累加，未再跑一轮全量。
  七包 `cargo clippy --offline --locked --all-targets -- -D warnings` 通过。
  前端与后端分别按内容校验，与对应测试快照一致。

## 复查验证

- 修复前隔离 PostgreSQL 的 `paused_account_keeps_policy_without_scanning_or_queueing` 和
  `paused_account_blocks_queued_and_claimed_auto_work` 分别在领取检查和领取任务时失败。
  `mixed_expiry_revalidates_the_frozen_card_across_a_weekly_rollover` 未能领取跨周的原卡任务；
  `mixed_expiry_rechecks_before_a_short_window_closes_after_timeout` 在只剩 50 秒时仍等待 60 秒。
- 修复前浏览器复现历史名称缺失、无邮箱重复显示、数字输入框无可见标题；账号变化、
  会话提前失效和未确认结果三种场景均无弹窗内错误。首次适配后发现空副行触发了默认
  插槽，改为明确区分是否提供插槽。修正后 Chromium、WebKit 在 1280、390、320 像素通过。
  WebKit 切换账号后一次 Escape 关闭超时，增加关闭按钮可用和焦点归属断言后连续两轮
  通过，偶发原因未确定，未调整全局弹窗行为。
- 前端 lint、类型检查、构建、880 项单测通过；`account-credits` 验证两种模式标题与提交值，
  `usage-columns` 验证浅色和深色列设置，均覆盖 1440、390、320 像素。
- 修复后在相同隔离环境复跑七包专项，703 项通过、0 失败（Admin 15、API 17、Core 8、
  Protocol 4、Store 50、Antigravity 129、OpenAI 480）。`reset_credits::` 覆盖上面四条
  数据库反例及新增的短窗口退避边界测试，包含不同卡、缺失或过期观测的拒绝路径。
  这组结果与上次专项重叠，不累加。未用真实卡、真实设备或线上账号复测；
  上次 Clippy 结果不代表本次改动已重新检查。
