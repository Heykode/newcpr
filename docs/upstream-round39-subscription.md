# 第 39 轮：独立订阅查询与付款状态

承接[第 38 轮](upstream-round38-quota-dashboard.md)。官方 CPR 从
`363f8dd8240e45a307f595ad5d9f573325b1dba6` 至 `6d75af3668e61ade555fcf8a459a7a4a48469160`，
仅 #1015，20 个路径。`modules/ui` 均为 `e4567895fdb2e9e06d13e39d1f7d4f22e04594a6`。
NewCPR 工作基线 `00a92cbe45165f7e713d13efac9d6a0e0a706be7`，上次部署基线
`f805a66ce89a99a683648bc9088a015626128ccf`，两者不同。

## 接入与差异

| 官方落点 | NewCPR 处理 |
| --- | --- |
| Admin 模型、Provider 端口、账号用例及测试（4） | `ProviderSubscription` 保留周期、续费、币种和采集时间，结束时间可空，增加套餐、生效、逾期、逾期开始及宽限截止。账号用例与测试的 `accounts/mod.rs` 对应本仓 `accounts.rs`。独立查询只调用 `ProviderAdmin::subscription`；`personal_info` 仍并发查询资料与订阅，单项失败不取消另一项，订阅仍要求有效结束时间。 |
| API 账号 `handlers.rs`、`wire.rs` 及两处测试（4） | 新增管理鉴权的 `GET /api/admin/accounts/subscription`，仅接受 `accountId` 和可选 `expectedProxyId`，沿用 `no-store`。两个接口共享 DTO；用本仓 `DeploymentTimeZone` 和 `timezone_datetime` 为所有时间提供 `Display` 字段，原始时间保留 RFC 3339。独立查询有套餐或有效结束时间即可返回对象，否则为 `data: null`。 |
| OpenAI `admin/error.rs`、`admin/provider.rs` 及对应两处测试（4） | 分别接入本仓 `src/admin/mod.rs` 和 `tests/admin/mod.rs`。按目录记录核对账号、服务商、认证类型、用户、工作区和凭据版本，发送前冲突返回 409。凭据读取区分版本冲突、存储错误和非法数据。资料与头像复用认证检查，移除重复的账号读取。 |
| OpenAI `credential/profile_statistics.rs` 及资料、账号请求测试（3） | 仅 OAuth，沿用当前凭据与全局请求画像。返回前重读身份和版本；账号消失、工作区、用户或版本变化时丢弃结果。原账号请求测试改用目录快照，不改变 Desktop 和 CLI 的请求身份。 |
| OpenAI `transport/client/backend.rs`、`transport/subscription.rs` 及测试（3） | 本仓 `client.rs` 暴露受限响应的字节视图。直接解析 JSON 对象，拒绝无效编码和显式不匹配的 `account_id`。付款时间仅解析 RFC 3339 或能表示四位年份的整秒，不猜毫秒。生效与逾期独立，缺值不推断。 |
| `docs/api.md`、`docs/architecture.md`（2） | 记录[接口字段](api.md#订阅信息)、调用边界和本仓传输差异，README 补充入口。 |

`expectedProxyId` 不是出口选择器。传入时，Admin 通过 `effective_outbound_proxy` 核对已启用的业务绑定及 ID，
Provider 再核对实际出口。绑定缺失、停用或不匹配则拒绝，不发送订阅请求。未传时，包括原个人信息查询，
沿用既有业务出口策略。订阅查询不改代理配置、凭据维护出口、额度、计费、调度或推理请求。

官方自定义路由的 404 回退在上轮基线已存在，不属于 #1015 的增量。NewCPR 的 `send_profiled`
使用既有账号出口和配置路径，单次请求限制 5 秒、64 KiB，404 与其他失败均按未知处理，不新增向其他地址的请求。
订阅不持久化，不触发凭据刷新、后台轮询或额度写回。

本轮前端为 NewCPR 补充接入。`AccountQuotaPanel` 打开「个人信息」，打开与刷新仍只发一次汇聚请求；
「仅查订阅」按账号能力显示，有绑定时带上已有业务代理 ID，不重查资料。`useAccountPersonalInfo`
让两种操作互斥，关闭或切换账号时使旧请求失效。订阅失败单独提示，不清空资料。
`Subscription.vue` 保留原周期与续费信息，分别展示套餐、生效与付款状态；明确未逾期时隐藏逾期日期，
不根据宽限时间推断付款状态。沿用简中、繁中、英文翻译。两种查询均以本次订阅的 `planType`
生成 `planTypeDisplay`，复用账号列表的 Provider 别名表，不借用账号行旧套餐或筛选选项。

## 上轮额度合并复查

以下是 NewCPR 对并发场景的修正，不是 #1015 新增的官方功能。用固定基线的官方额度模块
独立对照 12 项，8 项符合预期，4 项复现异常：沿用旧点数放行、忽略本次支出限制、拒绝新点数、
旧套餐读数借用新套餐名提前恢复。对照未运行完整官方服务。

- 对照 #469 和 `c29cf402`：迟到的 `/usage` 可以更新旧点数，但只改套餐名不能让旧余额变新。
  被动上报的点数与限制原因分开按采集时间比较；支出控制和超额上限仍取主动读数。
  没有可用点数证据时不凭旧余额放行，明确的支出限制仍有效。
- 对照 #1013：换套餐提前恢复只认本次 `/usage` 的套餐、明确放行和已知未满的通用窗口。
  普通请求先报耗尽、套餐名之后才变时，保留原耗尽套餐，不把改名算作一次恢复确认。
  同版本且访问时间没有前进时维持写冲突，不重发上游请求。保留所有已确认窗口到期后
  明确放行可覆盖滞后百分比的规则。
- 本仓桶预热：只有 `premium` 标记且唯一实际窗口是通用桶时，迟到读数也按原时间记录
  `codex` 使用，避免 0% 取整引起重复预热；不改较新的活动标记或独立具名桶。

## 验证

- 在六核隔离环境用旧实现复现：`subscription_failures_are_unknown_without_retry` 加入其他工作区的
  `account_id` 后失败，接入后通过。同组覆盖无效编码、非对象、超长、超时、无周期、非布尔付款状态及毫秒值。
- `subscription_queries_only_the_bound_account_and_keeps_a_plan_without_a_period` 核对独立请求次数、
  代理拒绝与旧接口的周期过滤。`subscription_rejects_stale_identity_and_proxy_changes_before_sending`
  核对换工作区、换凭据、读取中换代理及非 OAuth。`subscription_uses_the_matching_proxy_instead_of_the_origin`
  核对仅代理收到请求，`subscription_discards_response_when_credential_rotates_during_query` 核对在途结果丢弃。
- `subscription_checks_the_expected_proxy_only_on_its_own_route` 经管理路由验证停用代理返回 409/40901、
  旧接口带预期代理参数返回 400、账号不存在返回 404，均禁止缓存。Admin 9 项、API 5 项、
  OpenAI 19 项定向测试及网关 14 项架构检查通过，未忽略用例。
- 前端类型检查、变更文件 ESLint、构建及 889 项单测通过。Chromium `subscription.mjs` 在
  1280、390、320px 核对同时生效与逾期、未逾期、无周期、未知状态、长套餐、空结果、代理参数、
  冲突提示、请求互斥、切换账号与关闭重开。另核对 `Business` 别名及单查更新为 `Enterprise`；
  `subscription_displays_the_account_plan_alias_without_changing_the_raw_type` 验证 Provider 仍返回原始标识。
  浏览器和上游均使用模拟数据，未接入真实账号或生产服务。
- 复查时先复现三组 `delayed_usage_*` 和 `premium_marker_with_only_general_usage_skips_zero_percent_warmup`
  失败；再用 `plan_only_metadata_keeps_the_plan_of_a_passive_denial` 复现被动耗尽后换套餐未恢复。
  修后六核隔离环境通过 OpenAI 168 项、套餐映射和筛选 2 项、Admin 9 项、API 5 项，均无跳过。
  并发用例使用内存账号库和模拟上游，断言持久化状态及请求次数；本次未改数据库写入条件，
  未重跑真实 PostgreSQL。三个后端模块含测试的 Clippy 严格检查和变更文件 rustfmt 通过。
