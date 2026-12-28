# 数据库迁移

sqlx 在服务启动、监听请求之前按编号执行迁移，并把文件 checksum 记入 `_sqlx_migrations`。
已应用迁移的字节与记录不一致时，服务会拒绝启动。

`0001_initial.sql` 定义数据库初始化基线，后续 schema 变更按编号新增迁移。
完整清单以本目录 SQL 文件和 `.frozen-sha256` 为准。

## 冻结规则

- 同一大版本内，已合入 main 的迁移文件**永久冻结**，一个字节都不能改——包括注释和
  空白。任何改动都会让该大版本的已部署实例在下次重启时因 checksum 失配而无法启动，
  且没有自动恢复路径。
- 同一大版本内的 schema 变更一律新增编号迁移，永远不回改
  旧文件。切换大版本时允许把已完成升级的 schema 折叠成新的 `0001` 基线，因为跨大版本
  不支持在线升级，目标版本必须使用全新数据目录部署。
- `.frozen-sha256` 是冻结清单（`sha256sum` 格式）。CI 会校验：清单内文件
  字节未变，且目录里每个 `*.sql` 都已入册。新增迁移时在同一提交里执行
  `sha256sum 000N_xxx.sql >> .frozen-sha256` 入册。
- 若同一大版本内确需修正已冻结迁移里的错误，用新迁移做补偿性变更（`alter` / 回填），
  不要动原文件。

从迁移目录检查已登记文件：

```bash
cd backend/migrations
sha256sum --check --strict .frozen-sha256
```

CI 还会检查是否遗漏新 SQL 文件。PR 对照目标基线，已有 main 分支的推送对照推送前提交，
在复用验证结果之前检查清单只增不改。应有的基线缺失、读取失败或清单为空均阻止通过。
遇到 checksum 不一致，先核对运行版本和文件来源；不要修改数据库中的 checksum 来绕过校验。

## 亲和模式升级兼容

`0068_preferred_account_affinity.sql` 仅扩大亲和模式的允许值，保留现有
Strict/Relaxed 设置和 Strict 默认值，不改账号、身份、出口或调度权重。
管理员保存 Preferred 后，旧二进制不能读取这个新枚举；回退必须先停服、
明确恢复兼容模式，并按照迁移感知的部署方案处理，不能直接回滚镜像。

## 账号限频与关联范围

`0132_multi_node_deployment.sql` 为备份任务增加租约字段，新增导入任务、待结算费用表及部署绑定字段。
旧库升级后默认未绑定。表结构不代表已启用多节点运行时；单机服务拒绝打开已绑定库，不要手工清除绑定。

`0133_openai_correlation_scope_and_account_rpm.sql` 保留已有请求设置，补入
`correlationScope=client_account`，更新 JSON 约束。全局每分钟请求上限初值为 0（不限），
账号级 `rpm_limit` 初值为 NULL（继承），显式 0 表示该账号不限。旧程序不能写入新约束要求的完整设置。

本批没有滚动兼容声明。发布时须按目标版本和迁移树制定迁移计划，停流并等待在途请求和后台任务结束，
停掉旧进程后执行完整迁移。单机 `serve` 启动时仍自动迁移；也可先单独执行 `migrate`。
`migrate --check` 和 `migrate --rolling` 针对已初始化集群，不是单机部署预检。
不得混跑新旧进程、强行滚动升级或仅回滚镜像。失败后保持停流，核对迁移记录和匹配的恢复点。

## 模型组限流

`0131_quota_group_limit.sql` 新增可空截止时间，并从 Antigravity OAuth 旧快照的组拒绝中回填最晚时间。
该列要求额度观测时间存在，须随快照保留或清空。部分受限不代表整号不可用。
升级后旧程序清空额度快照时不会清空新列，不能直接回滚旧镜像，需按迁移感知的部署流程处理。

## 本地测试库

0081_remove_global_fast.sql 删除废弃的全局 disable_fast 列，分组 fast_mode 与
其兼容列保留。运行配置和上游请求只使用分组策略；该迁移不修改其他已保存参数。
旧二进制依赖已删除列，升级后不可直接回滚旧镜像，需使用迁移感知的部署流程。

0078_concurrency_defaults.sql 对齐初始化并发/排队策略，保留已保存和自定义设置。
0079_account_plan_snapshots.sql 为新请求和错误事件保存历史套餐，旧记录保持未知。
0080_account_name_bytes.sql 将 custom_name 上限对齐为 512 个 UTF-8 字节，
兼容全部原有合法名称；旧前端可能无法编辑超过其 128 字符限制的新名称。
三项均为新增迁移，不修改历史 checksum，不更改账号身份和出口。

0077_codex_quota_overdraft.sql 增加默认关闭的 Codex OAuth 额度透支设置与
多实例探测状态表。状态表不替代 quota_access_state，探测失败仍由原额度耗尽和
quota_reset_at 控制调度；只有当前配置、凭据和额度周期均匹配的 passed 状态
可以对符合资格的文本请求放宽额度耗尽过滤。旧二进制忽略新状态表，回退前必须
关闭透支开关。

`0074_auto_reset_inventory.sql` 持久化自动重置卡的库存计划；原配置新增字段默认关闭，
不改变现有按额度阈值消费的行为。复用原有兑换操作 ID 和消费台账，不自动换卡重试未知结果。
开启到期用卡或周剩余额度条件后，旧二进制不认识这些配置字段，回退前需处理配置兼容。

`0075_proxy_websocket_capacity.sql` 为普通代理新增 WS 物理连接上限，默认 `0` 不限。
按完整代理 URL（含认证）在单进程合计，不是跨实例总额，也不是账号并发上限。
不更改账号绑定和出口选择。旧二进制不执行此预算，不能视为启用预算后的等价回退。

`0073_group_image_generation.sql` 为分组增加默认允许的生图权限。Key 绑定的任一分组
禁止生图时，Images 与 Responses 生图工具均被拒绝，普通图片输入不受影响。
旧客户端未发送新字段时保留已有权限。初始并发改为 5；启动迁移在锁内确认新建库，
仅新建库应用该初始值，已有库保留并发设置。旧二进制不执行生图权限，不能作为禁用组的
等价回退；本迁移不修改历史迁移、账号身份、累计费用或出口。

`0072_outbound_proxy_enabled.sql` 为保存的代理新增默认开启的开关，不改写账号或代理绑定。
禁用代理保留绑定但停止在运行态使用；删除代理会在管理事务中自动解绑。
旧二进制不识别禁用状态，回退前应处理禁用代理并遵循迁移感知部署流程。

`0082_outbound_client_profile.sql` 新增结构化 UA 配置文档，仅显式选择新预设或
完整自定义模式时使用。旧 default/custom/custom-auto-version 的模式、字符串、
时间戳均不重写。业务备份通过整表 pg_dump 包含新列；启用新模式后旧二进制
不识别该模式，回退须先恢复旧模式并遵循迁移感知部署流程。

`0083_shared_account_wait.sql` 将账号等待的旧四项退休，统一为
`maxWaitingPerAccount=10` 与 `accountConcurrencyWaitTimeoutSeconds=30`。
这是用户明确选择的旧值迁移，不是根据两组旧值猜测优先级。已保存的新两项保留；
等待开关、Key 队列、重试、UA 和其他设置不变。旧二进制不识别新字段，
回退须按迁移感知流程处理，不能仅替换镜像。

`gateway-store` 的 PostgreSQL/Redis 集成测试使用专用实例；测试创建随机 schema、Redis key 和临时认证用户，不得连接生产实例。
PostgreSQL 测试用户需要创建/删除 schema 和角色的权限，Redis 测试用户需要读写测试键、执行脚本和管理 ACL 用户的权限。
备份恢复测试的 `pg_dump`、`psql` 必须与 PostgreSQL 服务端版本匹配。

```bash
export CPR_TEST_DATABASE_URL='postgres://<user>:<password>@127.0.0.1:5432/<db>'
export CPR_TEST_REDIS_URL='redis://:<password>@127.0.0.1:6379'
unset CPR_DATABASE_URL CPR_REDIS_URL CPR_DATABASE_PASSWORD CPR_REDIS_PASSWORD
```

两条测试 URL 均须携带符合 Store 密码规则的密码；清除部署环境变量，避免覆盖测试设置。
测试服务未配置时部分本地用例提前返回，CI 则失败。提前返回可能仍显示通过，不能据此认定数据库已验证；已配置但连接失败时应失败。
服务启动可用 `docker compose -f deploy/compose.yaml up -d --wait postgres redis` 等待健康，但本项目验证按用户指定的隔离主机进行。
原始凭据和配置保留在仓库外，不分享未脱敏的容器检查输出。测试临时 schema 使用异步提交，只证明当前读写、迁移与事务行为；崩溃持久性另用隔离实例验证。

`0087_account_relogin_history.sql` 新增逐次重登历史表，与资料表通过外键关联，删除资料
时级联删除历史；不回填旧尝试，不改变号池成功次数、身份或调度。业务备份自动包含此表。
旧二进制不记录此历史；部署和回退遵循迁移感知流程，不删除历史表来绕过升级校验。

`0091_usage_retention_days.sql` 放宽 runtime usage/ops/audit 窗口为正数，不改旧迁移。
已有清理配置为 1..30 天时同步 usage/ops 窗口并推进配置版本；0 全清、31 天以上及
其他已保存设置保留。迁移本身不删除历史。旧二进制拒绝小于 31 天的 runtime usage
窗口，不能在采用短窗口后直接回滚旧镜像；发布必须使用审核后的迁移感知部署方案。

`0105_retire_excel_configuration.sql` 清理明确列出的 BPS Excel 模板、质检、入池计划和
图片运行参数，停用专属恢复触发器并清空专属恢复任务。保留普通模板 ID、版本、引用、
账号身份/凭据/并发/代理、历史使用与质检结果以及旧表/列。普通质检共用阈值不能删除。
升级须使用迁移感知部署流程，不能绕过模式检查或自动回滚旧镜像；详见 `docs/excel-removal.md`。

`0116_quality_quota_recheck.sql` 为账号增加最近真实额度恢复事件时间，为质量规则增加
最近完成探测的开始时间。仅为即时复测去重使用；不改写已有账号状态、额度、规则配置或历史。
升级后新二进制依赖这两个可空列，部署需按迁移流程处理；不得绕过镜像和 schema 校验。

`0117_account_sale_price.sql` 为已有成本身份增加可空的 `sale_price_cny_per_usd`。
不回填售价或利润，不修改月成本、周期、消费记录或用户计费。列表和编辑依赖新列，
升级按迁移流程处理，不能直接回退到缺少该迁移的旧镜像。

`0118_quota_reset_tolerance.sql` 扩展 `0093` 建立的 `quota_reset_window_weights_json`。
列默认值增加 `toleranceMinutes: 0`；仅给缺少该键的行补零，保留原权重，将
`settings_revision` 和 `config_revision` 置为原配置修订号加一，并刷新 `updated_at`。
Smart/Sticky 内嵌权重不变。旧程序严格拒绝未知键，调回零不等于回滚 schema。
升级须协调服务端、管理端和外部设置写入方，先备份、核实恢复方案并走迁移感知流程。

`0119_request_profile_size.sql` 调整全局请求画像的大小校验；`0120_credential_schema.sql`
为已知旧版凭据文档标记结构版本。`0121_siwc_purchase_identity.sql` 仅在成本账本内为
SIWC 主体绑定空工作区，保留已有 OAuth 与 Google 身份的成本、售价和历史消费。
`0122_retire_openai_siwc.sql` 归档旧 SIWC 账号、分组成员、排班和出口覆盖后移出账号池。保留分组、下游 Key 绑定及成本历史；仅有账号退役时递增配置版本。归档含敏感凭据，按原账号数据保护，不提供管理端导出。

`0123_team_management.sql` 增加团队任务归档、工作区统计、成员进出、资料分组、
自有号码和变更记录、席位复核、邮件同步和本地副本。只回填旧资料中仍保留的历史批次。
删除关联资料会解除号码绑定并重置验证状态。迁移不改账号池、代理、调度和请求计量。
新表和备份含联系方式及邮件内容，须按管理数据保护。使用带迁移的升级流程，
不要直接回退到无法识别新任务的旧版本。详见 `docs/team-account-maintenance.md`。

`0124_team_recovery_and_mail.sql` 新增恢复事件归档、私有邮箱配置和持久邮件同步任务。
仅回填现有恢复任务仍保留的事件，不修改账号池、凭据、出口或调度。
邮箱配置包含秘密字段，邮件同步任务和归档按管理数据保护；备份包含这些新增表。
新版本依赖这些表，升级须使用迁移感知流程，不能仅回滚镜像或删除迁移记录。

`0125_overload_retry.sql` 只给 `runtime_settings` 增加过载等待超限策略及有序秒数数组。
存量行默认 `switch_account`、`[30,60,120]`，不重写已有等待上限、账号、出口、调度或版本号。
先执行迁移再启用新程序，管理端全量保存需要这两个字段。升级使用迁移计划，失败时人工处理。

`0126_profile_proxy_refs.sql` 为账号维护资料增加七个固定位置的代理引用生成列和 GIN 索引。
触发器在引用改变时对相应代理行取 `KEY SHARE`，与删除的 `FOR UPDATE` 互斥。
原资料、版本、已失效的代理引用均保留，不新增级联删除。新增存储生成列会在升级时重写并锁定
资料表，须预留空间和维护时间，按迁移感知流程部署。新程序查询依赖此列，不能跳过迁移。

`0127_session_and_codex_client_settings.sql` 仅为 `runtime_settings` 增加四个字段。
原账号失效时默认允许会话迁移，默认不强制识别 Codex 客户端，会话错误保护默认关闭，
其独立策略版本从 1 开始。保留已有账号、并发、亲和、最低客户端版本和账号错误保护设置。
新程序读取这些字段，升级须使用对应迁移计划，不直接跨版本回退。

`0128_account_affinity_json.sql` 将 `runtime_settings.account_affinity` 转为
`account_affinity_json`。原 `preferred` 保持不变，`strict` 与旧 `relaxed` 统一为
`strict`。不改并发、会话失效迁移开关、版本号或其他设置。新旧程序的列名不同，
升级时不能混跑，也不能直接回滚镜像。接口仍使用字符串，未提交模式时保留整个对象。

升级前核对 `_sqlx_migrations`：已有 `0117` 时必须是主线的 `account sale price`。
运行过旧分支 `0117_quota_reset_tolerance.sql` 的数据库不能直接升级。隔离测试库应重建，
持久库应先停下并另行评估备份恢复及数据迁移，不得手改迁移记录或校验和。
