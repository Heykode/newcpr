# 第 30 轮：账号限频、关联范围、听写和存储优化

承接[第 29 轮](upstream-v3641-round29-native-parity.md)，官方比较范围为
`cadf9860a3913297c5d8dc9d1eeb2bbf0c9326e1` 至 `7e64677f987bff8819d8508dadbf99205237dcbe`。
共 16 笔、511 个文件，`modules/ui` 两端均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
NewCPR 基线为 `v3.78.0` 的 `c6a02d880644f6b2f1108b85e6d86b512d7a2cf3`，
与上次部署记录 `df040a4f3` 同树。本轮以单机启动为运行边界，未连接生产环境。

## 逐笔核对

| 官方提交 | 接入位置及保留差异 |
| --- | --- |
| `c6144bb` #976 | 部分接入。`gateway-host/serve` 在排空期间拒绝新业务并保留探针；`gateway-api/health` 入口及依赖返回后均检查就绪，`/livez` 不访问依赖。OpenAI `lib` 注入 `quota_guard`，手动、定时和失败后额度刷新共享账号锁，不占用 OAuth 刷新锁。用卡继续使用本地 `postgres/reset_credits::begin_consume` 的事务锁、未决记录和同请求保护。集群限制见下。 |
| `53e2577` | 排除插件中间件和 SDK。`providers/openai/provider/mod` 仍按显式原生续接归属、前序会话身份和租约换号信息处理出站副本，未让插件决定归属。 |
| `7ea852b` | `useAccountsQuery`、`accounts/index` 和 `useAccountMutations` 区分手动与后台刷新，保留筛选、分页及选择；列表刷新与单行额度刷新分开。 |
| `c6b64a1` #977 | `apps/gateway/main`、`bootstrap` 和 Store 的 `config`、`postgres/migrations` 接入 `migrate`、`--check`、`--rolling`。保留单机初装标识与迁移锁。检查和滚动模式只针对已初始化集群，不是本批单机升级方式。 |
| `596b7ac` #979 | `gateway-core/settings/openai`、Store 持久化和设置页面接入 `correlationScope`。OpenAI `provider/mod`、`provider/execution` 与 `transport/correlation` 覆盖 Responses HTTP/WS、独立 JSON 与媒体。默认 `client_account`；`client_key` 对相同 Key 沿用映射。Live、无 Key 后台请求保留安装域，换号清理、设备、连接池、文件与原生续接所有权不随设置放宽。 |
| `c040861` #978 | `maxRpmPerAccount` 经 Store 快照进入 Core 选号策略，`rpmLimit` 贯穿 API、Admin、账号列表/详情、单改、批改、导入、模板、质量恢复及入池表单。OpenAI 直接申请与等待晋升、xAI 和 Antigravity 传入有效值。`redis/capacity_wait` 在授予执行槽时按 Redis 时间检查共享的 60 秒窗口。独立于 Key RPM；等待和续租不多记，释放不返还。 |
| `eecf2e6` #982 | 部分接入。准入预算、批量信号、租约、统计、目录和请求写入见下。沿用本地分层等待截止及费用账本，不宣称具备多节点结算保证。 |
| `885f35b` #980 | `gateway-store/backup/s3` 仅将明确的 `404 NoSuchKey` 视为已删除；其他未找到、拒绝或服务异常仍报错。 |
| `81ea246` #984 | 排除面向插件的备份归档通道；本地备份快照和 `pg_dump` 的共享连接预算单独接入，不新增插件调用。 |
| `591880c` | 将 PR 反馈上下文和对照现有界面的核对规则写入现有 `.trellis/spec` 发布与前端规范，不另建工作流。 |
| `ec3d695` #985 | `gateway-api/openai/router`、`transcription` 先鉴权再解析单文件；OpenAI `execute_transcription` 验证 `allowTranscription`，限定 OAuth，使用业务出口。`client_transcription` 处理上传，跳过音频正文诊断。`endpoint` 只交付文本，缺少合法 `text` 返回 502。与 Live、Sound 各自授权，不排除免费及未知套餐。 |
| `f11549d` | 官方未发布的 0067、0068 对应本地追加的 0132、0133。既有 SQL 和校验和不改，升级默认不绑定集群、按账号隔离关联、账号 RPM 继承且全局不限。 |
| `44d5f48` | `providers/openai/transport/profile` 解析桌面平台制品及 Chromium 主版本，更新缓存键和画像选择，保留本地 QX 与客户端透传模式。 |
| `b55c84c`、`c45ccab` | 官方版本及发行通道不覆盖 NewCPR 自有版本、索引和镜像来源，不据此推进本地发布。 |
| `7e64677` | 复用 `TableRefreshButton`、`useRefreshSpin`。用量列表只在最新有效响应成功后推进查询快照，额度和周额预测刷新不延迟数据更新。复用本地 `usePagedQuery` 的后台语义、已有宽版用量面板及自有设置布局，保留简中、繁中和英文。 |

## 存储与请求

- `postgres/admission_reads` 分别约束快照版本、选号目录及预算读取；超时后仅让一次真实请求检查恢复。
  `engine/execution` 在等待与预算检查后复核本地 Key 策略，取消可打断等待。失效快照按
  `runtime_configuration_unavailable` 分类，数据面映射为 503，管理端探测仍保留错误来源。
- `redis/credential_cooldown`、`account_error_protection` 每批 128 项，逐项保留错误和观测版本；
  `lease_renewal` 使用已知剩余首租，未知租龄立即核实。`gateway-host/logging` 避免 SQL 探针过滤抑制应用日志。
- 官方 `SharedCatalogSync` 首次延迟及 WS `registration.superseded()` 优化针对集群共享目录和跨节点连接登记。
  单机 `providers/openai/lib` 启动时恢复目录，`credential/catalog/refresh::refresh_catalogs` 仅在尚未恢复时重试；
  `transport/websocket/pool/lease` 仍由进程内任务跟踪，不引入空的跨节点登记。
- `bundle` 共享观测名额，接入请求及事件写入、管理端查询、统计、清理和备份。`provider_accounts`
  在数据库内做管理目录分页、筛选和版本读取。详情只读取所需投影；凭据导出按已确认的平台和类型复核。
  xAI 指定目标查询不依赖全表读取，目录按批核对 ID、平台和凭据版本，保留本地模型并集。
- `postgres/execution` 重复上报相同发送状态时锁行复核、不改写整行。续接恢复最多取两个候选判断唯一性，
  单独保留本地质量触发、传输恢复和诊断字段。`observability/analytics/worker` 将按请求 ID 对齐的费用与
  事实一次写入并返回，增量撤销与重算仍在同一事务。未改价目、Fast 倍率、周额预测或保本价公式。
- 旧模板缺少新增字段时，`quality_ops/template_recovery` 只比较原快照持有的字段，不清空后来设置的
  维护代理和 RPM。手动更新省略 RPM 保留、显式 null 继承、0 不限；模板空值保留已有设置。
- `AccountUsagePanel` 的模型列已经是官方目标尺寸 `lg`。本地 `RotationStrategyCard` 独立布局，含额度重置权重，
  不套用官方两张并排卡片的列缝计算。

## 未完成边界

`0132` 只是部署身份、租约、导入任务及待结算表的结构准备。`serve` 仍是单机，拒绝角色参数、
`CPR_CLUSTER_ID` 和已绑定数据库。独立的探针路由不是 Worker 角色启动入口。
未接通集群绑定、时区与 Redis 协调代次、角色隔离、跨节点 mTLS 与 WS 复用、分布式队列及唤醒、
跨进程导入幂等、任务和备份接管、跨节点配置复核、发送前登记与取消对账、未知费用待核、
集群重启及更新保护。单机的内存导入队列和本地账本不等同于上述能力。
未引入插件运行时、上游 API Key 账号、主动互联、日语或已退役的 Excel、SIWC、宽松模式。

本批没有滚动兼容声明。旧迁移树为 `71b261b2f0fe0e2fe7d79234a4f12d49e242171d`。
正式发布时须按目标版本和迁移树另行核对升级计划，停流后完整迁移，不能直接滚动替换或跨库回退镜像。
参见[迁移说明](../backend/migrations/README.md)。

## 验证

隔离环境使用临时 PostgreSQL、Redis、模拟上游和合成数据。各次筛选有交集，不相加为全量测试数。

| 范围 | 验证结果 |
| --- | --- |
| 网关入口 | `codex-proxy-rs --test main` 全部 64 项通过，无过滤、无忽略。使用临时 PostgreSQL 和 Redis，覆盖配置加载、启动组合及生产模块边界。 |
| Core、API、Admin、Host | 组合回归 297 项通过，覆盖分组授权、模板、设置、听写、错误映射、探针及排空。后续 Core 定向复验 101 项通过：两种账号探测在快照不可用时原先均返回内部错误，修正后在联系 Provider 前即报告配置不可用。 |
| Store | 134 项定向回归通过。旧模板恢复曾把缺少 RPM 的历史快照误判为人工修改，修复后既能恢复模板，又能保留后来设置的限频。混合费用重放后请求归属和统计一致。 |
| 请求与目录 | 108 项中 107 项首轮通过，唯一失败是新增预算用例的模拟 ID 缺少 `acct_` 前缀。修正后连接预算组 7 项全部通过。覆盖重复发送状态不改写行、账号目录分页、后台限额与准入隔离。Redis 故障注入已匹配新脚本的键和参数数量，取消、丢失回包与停机清理均通过。 |
| OpenAI | 277 项通过。听写误用 Live 的准入条件导致免费套餐被拒，修正后免费与未知套餐均通过。手动和定时额度刷新共锁时模拟上游未收到请求，释放额度锁而保留 OAuth 刷新锁后只查询一次。另覆盖关联范围、媒体、原生续接、缓存偏好与客户端画像。 |
| 其他 Provider | Antigravity 17 项、xAI 112 项通过，含指定目标与跨批次目录读取。 |
| 前端 | 10 组定向测试、改动文件 ESLint 与完整 `vue-tsc` 通过。模拟浏览器验证设置、分组权限、模板应用及空值保留、账号单行刷新。补验预测缓存和刷新等 67 项通过。 |
| 额度预测 | 原浏览器测试依赖已移除的原生 `title`，长名称截断后也缺少查看完整名称与邮箱的入口。使用现有弹层补回，按可访问名称检查图标、账号、周月切换及 Escape 层级。Chromium、WebKit 在 1280、390 和 320 像素下分别验证明暗主题。 |

`account_rpm_upgrade_preserves_settings_and_rejects_rolling` 从 0131 升级，验证原请求设置、默认值、
不兼容滚动及校验和错误。冻结迁移清单和 SHA-256 全部匹配。前后端、示例配置及版本文件与隔离验证副本按内容核对一致。
未执行全工作区测试、生产流量验证、真实上游调用或多节点联调；没有修改生产数据或执行发布。
