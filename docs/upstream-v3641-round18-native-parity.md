# 官方 3.67.0 后续：账号弹窗、增量统计与 Ultrafast 回退

官方 `zyycn/codex-proxy-rs` 从 `886aff35b546ec9e4a405ce9611882ebeb0b2c40`
到 `ecdd36882f968c9cb71fdafd085473b6d1f540d3`，七笔提交、二十一个文件。
NewCPR 分支 `codex/upstream-v3660` 的基线为 `9a2e871e6c6f678b6c28fe82bfa1258b2a097aa5`，
与本地跟踪的 `origin/main` 和 `v3.73.0` 文件树相同。未连接生产环境核实部署版本。

## 接入与差异

| 官方提交 | NewCPR 处理 |
| --- | --- |
| `39c94c9c05a7968b73b0fe3f93e11e68eb1c8661` | 仅更新官方发行通道，不替换本仓库的版本与发行源。 |
| `c7a75596e56f1281c951438c9a6a60dc70a7d541` | `AccountEditModal` 和 `AccountCreateModal` 重新授权分支共用 `AccountIdentityCard`，保留本地套餐、平台与认证图标、质量标记、真实邮箱复制和忙碌态。账号类型没有官方备注字段，不增加无数据来源的开关。 |
| `3a7895230d665f3d4cc1622a228f75f8d3efe782` | `AccountConnectionTestModal` 的 `AccountIdentityCell` 启用 `showPlan` 时窄屏允许换行。使用本地 `AccountPlanBadge` 的多行样式；保留列表移动卡片、排班、2FA 和 Daybreak。 |
| `d827c5ab500f006b9a61d0828e9efc932c126182` | `accounts/index.vue` 单个删除确认允许长文本任意位置换行。保留自定义名称优先、账号回退标识和同步删除 2FA 选项。 |
| `7e3770df9da49990da3e2724a91dbdaeb6c6631b` | 仅替换 README 推广链接，不引入。 |
| `2b07ded410b12bb8711480d1106f357e6e0c13a3` (#920) | 复用增量直方图、减少读取复制、统一平均延迟；保留仍有实际消费者的容量和调度覆盖率指标。 |
| `ecdd36882f968c9cb71fdafd085473b6d1f540d3` (#922) | OpenAI Responses 按实际账号与映射后模型的目录声明回退档位；显式值与缺失字段分开处理。 |

## 统计读写

`update_summaries` 对 15 分钟和小时桶调用 `apply_changes`。撤销旧贡献、合入新贡献后，
删除空组；需修复极值、最近使用时间或零金额币种存在性的非预测组保留更新后的分布。
`repair_groups` 按原桶、维度、结果和已发布前缀每批最多一千组调用
`push_fact_statistics_by_currency`，重算统计及费用，不逐样本重新计算对数桶。
分组缺失、索引无效、非空分布计数或零值数不符时返回错误，投影事务回滚。
完整构建、预测、账本、保本价、数据库结构与直方图版本不变。

官方删除的调度样本在本地仍由 `gateway-admin` 的观测用例和 `gateway-api` 的
`presenter`、`wire` 提供。`UsagePerformanceCard` 的调度图显示容量 P95 和三项覆盖率，
用量洞察 API 还返回容量均值。为此保留 `worker` 的槽位投影、
`MetricState` 的容量与等待样本、`Histogram.sum` 及原有响应字段。
只补录槽位时也要更新统计，不采用官方仅更新明细的断言。完整聚合按本地六种有效分布过滤。

`admin_adapter::usage_diagnostics` 的常规查询使用 `AnalyticsSnapshot::diagnostics`，
Key × 模型默认页和指定页由 `queries/usage.rs` 直接读明细。两路都包含零毫秒、
忽略缺失延迟、舍去不足一毫秒的部分，无样本返回空值。Dashboard 和汇总原已整除。
常规诊断复用 `request_metrics` 已算好的 P95，不改变其舍入规则。

## 请求与费用

`CodexProvider::execute` 在选定账号后、发出请求前，将转换前的 `is_chat` 和出站正文
顶层 `service_tier` 的 JSON 值传给 `fast_policy_tier`。Ultrafast 组优先强制使用
可用的 `ultrafast`；仅在原生 Responses 不支持该档、支持 `priority` 且顶层字段
完全缺失时补 `priority`。此时显式 `null`、`default`、
其他值和嵌套字段不覆盖。原有 `fast` 别名转换独立执行。默认、强制 Fast、关闭、
分组共同授权、多组优先级、Housekeeper 例外、换号后重新判定和代理策略均不改。

官方 `ecdd3688` 在 Chat 转换前用 `OPENAI_PROTOCOL` 限定分组档位策略。NewCPR
原有 Chat 与原生 Responses 共用选号后的档位控制，保留分组强制 Fast、关闭 Fast
和支持时强制 Ultrafast，避免取消现有管理设置。新增回退与官方一样不适用于 Chat；
不能拿转换后的字段缺失判断客户端意图，因为 `chat::prepare` 移除 `auto`、`default`，
转换器的 `optional` 也会省略 `null`。

HTTP 及 WS 新连接的路由提示由 `transport/headers.rs` 读取出站档位，复用连接不重发握手。
每轮正文、`provider/observation.rs` 请求观测及 `provider/execution.rs` 交给解码器的计费档位
使用该轮出站请求。上游响应档位单独记录。回退后的费用估算可能高于原来的标准档，
不改定价表或历史费用。官方文档提及的上游 API Key 账号和插件中间件按本仓合并清单排除，
不影响客户端 Key 的分组策略。

## 验证

OVH 六核隔离环境，断网容器、模拟上游、合成账号、专用 PostgreSQL 和 Redis。
`account-mobile-cards.mjs` 在旧实现上复现桌面长身份挤出弹窗。更新后 Chromium
在 1440 和 320 像素宽度验证编辑、重新授权、连接测试、删除确认；核对套餐与标题
位置、复制真实邮箱、保留同步删除 2FA、取消不提交。原有明暗主题及 320、390、
430、767 像素列表检查也通过。未向真实授权或模型服务发起请求。

只同步测试后在旧实现上执行六项后端对照，四项失败、两项通过。更新实现后同组六项全部通过：

| 用例 | 对照结果 |
| --- | --- |
| `usage_summary_preserves_counts_latency_samples_and_costs_across_read_paths` | Provider、Key × 模型默认页及指定页对 404 / 3 的结果由 135 改为 134；复核零值、缺失样本和费用。 |
| `inconsistent_histogram_repair_keeps_the_pending_change_for_retry` | 人为写入不一致的样本数，旧版直接完成，新版回滚、保留队列；纠正样本数后重试成功。 |
| `incremental_deletions_repair_extrema_last_usage_and_zero_currency_presence` | 两版均通过。校验删除、极值移入已有桶、首字延迟为零及仅补录容量后的两种粒度。 |
| `ultrafast_fallback_respects_explicit_tiers_and_bills_the_outbound_request` | 旧版缺省时不补档，新版发出 `priority`。核对 HTTP 正文、路由提示、请求观测和费用，覆盖显式 `null`、字符串和数字。 |
| `ultrafast_fallback_recomputes_and_meters_each_websocket_turn` | 旧版第二轮缺省时不补档，新版同一连接依次发送 `null`、`priority`、`default`，核对实际续接 ID、观测和每轮费用。 |
| `fast_group_policy_only_changes_the_supported_top_level_service_tier` | 两版均通过。保留各档位、目录不支持、已有显式值、嵌套字段及幂等行为。 |

OVH 上使用 `cargo test --offline --locked --no-fail-fast -j1 --workspace --lib --test main`
按下列模块筛选，三个测试线程，共 1839 项通过、0 失败、0 忽略，包含上述六项，不重复计数：

- `postgres::analytics`、`postgres::observability`、`postgres::snapshots`、
  `postgres::provider_accounts::usage_projection`、`postgres::retention`。包括
  `extrema_rebuild_reads_only_its_bucket_when_history_is_large`，在其他时间桶插入
  三十万条历史事实后检查顺序扫描行数。
- `provider::`、`transport::`、`openai::responses::`、`billing::`、`routing::snapshot`、
  `account::fast_mode`、`observability::`、`architecture::`。包括 HTTP 和 WS 路由提示、
  Guardian 分流、换号、历史续接、过载及计费。

前端 `tests/*.test.mjs` 串行执行 864 项全部通过，无跳过；全量 ESLint、`vue-tsc -b`
和 Vite 生产构建通过。后端 Rust 格式检查与
`cargo clippy --offline --locked -j1 --workspace --all-targets --all-features -- -D warnings`
通过。前后端测试源码与本轮工作树按文件内容
核对一致。未运行后端无过滤全套测试，未做生产流量验证或性能提升幅度测量。

### 复查：Chat 与原生 Responses 的档位边界

OVH 六核隔离容器中，先仅增加测试，再应用修复。使用同一组 54 项定向测试，
修复前 53 项通过、1 项失败，修复后全部通过。对照使用临时分组测试入口，
共用仓库原有的选号、模拟模型目录、回环 HTTP 上游及费用采集逻辑。

- `chat_does_not_inherit_the_responses_ultrafast_fallback`：修复前非流式 Chat
  显式 `default` 在仅支持 `priority` 的模型上被改写为 `priority`，默认组对照无此字段。
  修复后流式和非流式的 `default`、`auto`、`null`、未传字段均不补档，
  `priority` 和 `flex` 仍保留。检查出站正文、路由提示、请求观测和模拟用量的费用估算。
- `chat_keeps_explicit_fast_group_controls`：修复前后均通过，保留分组强制 Fast、
  关闭 Fast 和支持时强制 Ultrafast。原生 HTTP 及 WebSocket 回退用例同组通过。

首次编译完整测试入口时触及容器内存限制。调整测试资源后，在独立副本中仅将
`provider-openai` 的 `main` 测试目标重命名为 `qa_openai_main`，以单独选中
原始 `tests/main.rs`。核对源码、测试、锁文件及其余清单内容一致，运行该入口全部
1,560 项集成测试，0 失败、0 忽略、0 过滤，包含上述定向用例。原始工作区的
全目标、全特性严格 Clippy 和本次改动文件的 Rust 格式检查通过。未请求真实上游或核对线上账单。
