# 官方 3.66.0-rc.1 及标签后账号排序修复与 NewCPR 原生实现

## 固定范围

- 官方 CPR `85e9933ee8709e321931d960301e38f3b5c3f4fe` 至 `cd3fd5dd184fc2b9463aed20ca71a189d1faaf82`，直接比较两端树，4 次提交、20 条路径。对应 UI `ae52bbab26799de6f3d7a9f26fd7c57387ee37eb` 至 `e010644435ad9b15f700f72b333e20a727667e11`，1 个文件。两端插件均为 `b02d267a19fd39bd004f408a685c4db51b555c99`。本次固定提交未发现关联 PR。
- NewCPR `codex/upstream-v3641-rc1` 从 `ed4c0b21773a9cabdfbe5b51979572b2793b1cea` 开始。只核对源码与隔离环境，未以分支起点推断线上版本。
- `c597d2f0` 引入 UI 阴影调整；`c932b964` 是官方候选标签，`a47f7916` 更新官方通道。`cd3fd5dd` 是标签之后的目录修复，不能把它算作候选标签已包含的行为。保留自有发行信息、锁文件、下游 Key、分组与原生账号边界。不恢复上游 API Key 账号、插件、主动互联、托管 State、Excel 或自助入口。

## 差异与调用链

- A：官方从 ID 升序改为创建时间、ID 升序。NewCPR 已按创建时间和 ID 稳定排序，依照账号管理约定保留新号在前。`useAccountsQuery` 请求和缓存键在缺省、清空或偏好损坏时使用 `addedAt desc`，后端无排序同向；仍可选择升序。`useTableSort` 保存用户选择。账号创建时间与本地 ID 不替换成上游时间或最近更新时间。
- B、C：`GET /api/admin/accounts` 经 `ListQuery::validate`、`DefaultAccountsService::list` 和 `AccountStore::list_accounts` 到 `PgAdminAccountStore`。已有 `planType` 筛选仍走 `resolve_account_plan_filter`，按保存值和别名交集筛选。新增 `AccountListContext` 携带运行时和只读注册表；质量管理的 `quality_ops/groups.rs`、`models.rs` 不排序，仅传运行时。`load_account`、代理目录和 Core 账号接口不变。
- C：`AccountPlanSort` 只使用匹配认证方式的已观测字段，复用 `resolve_account_plan` 和 OpenAI `plans.rs`，不在 SQL 维护第二份别名。明确账号值优先；空白或 `unknown` 才补全。AGY 非空描述沿用 `resolve_observed_plan` 的冲突判定。SIWC 不读 OAuth 快照，无明确套餐按 `AccountPlanBadge` 的 `Agent`；其他缺失名称按 API 的“未知套餐”。官方的上游 API Key 分组不引入。分页后的 `read_quotas`、`presenter.rs` 仍用原有投影，单号读失败仍显示可用账号事实。
- D：xAI 缓存展示属于旧差异。官方前一基线已有该投影，本地 `transport` 已识别 `subscriptionTier`，但 `credential/catalog.rs::billing_presentation` 没有保留它，`admin.rs::project_quota` 固定返回空套餐。现从已解析账单取字符串，额度窗口、计费、调度资格和账号字段不变，不增加订阅请求。
- E：`load_admin_account_page` 继续用原查询预算、同一连接与 `AnalyticsSnapshot::new_for_accounts`。仅套餐排序按 `DIRECTORY_CTES` 读取候选 ID、账号信息和套餐标量，不拉取候选额度正文。保留前 17 个绑定；候选查询以第 18 个参数传路径，分页查询按 ID、标签数组连接，按名称、创建时间、ID 同向排序后再 `limit/offset`。相对官方直接取文本，先检查 JSON 字符串类型，避免数字或对象被转为展示名，正常字符串不受影响。无解析器返回 `Invalid`，数据库错误按 `admin_store_error` 和 `map_store_error` 传递，存储不可用返回 HTTP 503，不退回原值排序。保留全局汇总、空页、用量与末次使用、重登次数、模型冷却、错误保护和透支状态。
- E 本地性能修复：旧 `filtered` 在状态表与账号表间按 ID 再连接一次。批量导入且尚无统计信息时，宽搜索叠加平台、状态过滤可能选中逐行重扫状态表的计划。改为在计算状态时为每一行生成 `matches_filter`，全局汇总仍使用所有账号，筛选结果再叠加状态。普通、用量和套餐排序均复用，未更改生产预算或连接数。
- F：`deriveSoftSurfaceMap` 仅替换浅色柔光最外层为 `0 10px 20px -14px`，保留 `0.28`、暗色、普通材质、强度、零阴影及 `qianxing`。沿用本地主题编译器和卡片组件。

## 验证

- 指定 OVH 隔离环境。旧版默认新号优先已通过；五账号套餐升序跨页错位、xAI 缓存返回空值、浅色柔光外层仍为 `0 16px 28px -20px` 均先复现。修正后 `directory_orders_by_creation_and_groups_displayed_plans_before_paging`、`terminal_admin_list_sorts_created_at_before_pagination_with_stable_ties`、`codex_plan_filters_match_aliases_before_paging_and_keep_provider_intersection`、xAI `cached_subscription_tier_is_visible_without_changing_quota_or_account_plan`、管理 API 的排序 URL 与 `plan_sorted_list_surfaces_store_failures_and_projects_the_observed_plan` 定向通过。主题交互 13 项通过。
- `native_plan_sort_uses_registered_labels_and_saved_quota_without_refreshing` 的首版合成 ID 未满足 Core 前缀合同，修正夹具后，三平台真实注册表、AGY 额度读取、12 条账号正反向跨三页、持久化快照无变化及模拟服务未收到请求均通过。
- `plan_sort_keeps_large_equal_time_groups_stable_and_filters_on_raw_values` 首轮一万账号结果正确但慢，改用仅测试的单个查询连接槽位、每次查询 5 秒预算复现超时。修正后，跨套餐边界的两页、末页、空页和两种原始值筛选均在各自预算内通过，全局汇总均为一万。后端定向共 13 项通过，含停用状态、保留期内用量排序和质量管理汇总。全量执行期间再次确认套餐、用量、同时间创建、模型冷却和透支状态的目录用例通过。
- 隔离 PostgreSQL 18 同条件临时表 `EXPLAIN ANALYZE` 显示旧筛选连接丢弃 99,990,000 对行，候选和分页 SQL 分别约 16.79 秒、16.65 秒；同样参数改后约 49 和 75 毫秒，重复测量约 50 和 78 毫秒。仅为该合成数据的数据库执行时间，不是线上或完整请求延迟。
- 前端 843 项无跳过，强制类型检查、ESLint 零警告、生产构建通过。Chromium、WebKit 各 1440、390、320 三种宽度，实际操作桌面表头与移动排序控件，验证升序、降序、清空、重载、SIWC 徽标和三页导航。仅更改套餐展示名的额度刷新使账号移至末页，当前页重新回读补齐。多排卡片浅色、暗色柔光和 `qianxing` 均通过。WebKit 首次使用行矩形轮询超时，截图次序正确；改为逐行等待可见并断言完整 ID 序列，双引擎六组通过。
- Rust 格式检查、工作区全特性测试编译、全目标全特性 Clippy 拒绝警告通过。首轮全量使用隔离 PostgreSQL 18 和 Redis 8，5,392 项通过、0 失败，1 项需联网下载内核的 `mihomo::tests::official_kernel_relays_reloads_rejects_and_stops` 按默认设置忽略。按各组完整结果和 22 个程序的 `--list` 逐项核对，排除两条子进程重复输出，5,393 项无缺失或多计。含管理端 570、API 712、Store 804、Antigravity 173、OpenAI 1,504、xAI 363 项集成测试。
- `backend/apps/gateway/tests/bootstrap.rs:394` 的既有回环数据库拒绝用例触发 `authenticated-url`。人工比对前 539 行与原审核版本内容一致，仅在 `reviewed-examples.json` 追加该行与新版文件的精确审核记录。保留历史记录，未放宽检查规则。
- 两份独立源码树的 2,678 个文件内容和 Git 模式一致。主仓 20 条路径、UI 1 条路径和 4 条排除逐项核对；118 个冻结迁移摘要、依赖锁及发行目录、Git 差异检查、Gitleaks 和隔离临时索引隐私检查通过。未检查新的实际提交元数据或完整发布历史。
- 管理 API 使用路由和测试 Store，数据库与真实 Provider 单独验证；浏览器使用模拟接口。可重复读快照覆盖一次请求内的筛选、排序和分页，不冻结多次请求之间的并发写入，也不保证后续额度读取永远与此前观测同步。未访问真实上游或生产服务。

## 与 NewCPR 主线合并后的复验

- 主线 `741161151a` 已冻结售价迁移 `0117_account_sale_price.sql`。前几轮记录中的分支迁移号是当时的测试基线，合并后额度容差、请求画像大小、凭据结构和 SIWC 成本身份依次为 `0118`、`0119`、`0120`、`0121`。四份 SQL 内容不变，主线冻结清单只追加。运行过旧分支迁移的持久库不得直接升级，见 `backend/migrations/README.md`。
- `siwc_purchase_upgrade_preserves_history_and_isolates_authentication_kinds` 从主线 `0117` 开始，验证已有成本、售价、利润、无用量时的空利润，以及 `0120` 至 `0121` 的绑定变化和重复启动。混合导入同时保留 SIWC 隔离与 OAuth 利润断言。指定 OVH 隔离 PostgreSQL 18、Redis 8 环境中，存储模块单元测试 12 项、集成测试 804 项全部通过，包括业务备份恢复。119 个迁移摘要和编号唯一性、工作区 Rust 格式、存储模块全目标全特性 Clippy 通过。
- 预览服务保留图标预加载与可选关闭热更新。旧排序脚本等待 `email` 请求超时，按实际表头改为 `name` 并等待初始列表请求，旧偏好仍回退为默认排序。独立 Chromium 桌面和移动回归连续两次通过；套餐排序与主题双引擎六组、成本售价编辑与布局通过。前端 845 项通过，更新排序夹具后另跑该组通过，类型检查、ESLint 和生产构建通过。浏览器使用模拟接口，未访问生产实例。本节未重跑整个 Rust 工作区，也不代表已发布。

## 固定树路径索引

### 主仓

| 变更 | 官方路径 | NewCPR 落点 | 处置 |
| --- | --- | --- | --- |
| M | `backend/crates/gateway-admin/src/ports/provider.rs` | 同路径 | 接入：注册表、字段路径及名称，不引入上游 API Key 分支 |
| M | `backend/crates/gateway-admin/src/ports/store.rs` | 同路径 | 接入：列表上下文，保留单号接口 |
| M | `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | `gateway-admin/src/use_case/accounts.rs` | 接入：列表传注册表，质量管理只传运行时 |
| M | `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | `gateway-admin/tests/use_case/accounts.rs` | 接入：账号测试替身 |
| M | `backend/crates/gateway-admin/tests/use_case/mod.rs` | 同路径 | 接入：共享测试替身 |
| M | `backend/crates/gateway-api/tests/admin/mod.rs` | 同路径及 `admin/accounts/mod.rs` | 接入：列表上下文、排序参数、结果及错误出口 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | 同路径 | 接入：保留原运行时状态与质量监控 |
| M | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 同路径 | 接入：展示名同快照排序，默认方向保留降序 |
| M | `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | 本地无该列表调用，检查 `provider_accounts/model_cooldown.rs`、`quality_ops`、`quota_overdraft.rs` | 保留：按真实调用点适配运行时参数 |
| M | `backend/crates/gateway-store/tests/postgres/provider_accounts/admin_adapter.rs` | `provider_accounts/plan_filters.rs`、`model_cooldown.rs` 和 `apps/gateway/tests/bootstrap.rs` | 接入：五账号、混合注册表与规模用例 |
| M | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 同路径 | 接入：保留状态筛选和用量排序 |
| M | `backend/crates/providers/antigravity/src/admin/provider.rs` | 同路径 | 接入：OAuth 的 `tier.id`、`plan_description` |
| M | `backend/crates/providers/openai/src/admin/provider.rs` | `providers/openai/src/admin/mod.rs` | 接入：OAuth 的 `plan_type` |
| M | `backend/crates/providers/xai/src/admin/provider.rs` | `providers/xai/src/admin.rs`、`credential/catalog.rs`、`tests/admin.rs` | 接入：OAuth 的 `subscriptionTier` 与既有缓存展示 |
| M | `docs/api.md` | 同路径 | 接入：排序、筛选、展示及默认方向 |
| M | `frontend/package.json` | 本地主题源码 | 排除：官方 UI 包引用 |
| M | `frontend/pnpm-lock.yaml` | 本地依赖锁 | 排除：不切换 UI 依赖 |
| M | `modules/ui` | 见下表 | 接入：只移植源码变化 |
| M | `release/notes.md` | 本仓发行记录 | 排除：官方发行说明 |
| M | `release/version.yaml` | 本仓发行渠道 | 排除：官方版本及通道 |

### UI

| 变更 | 官方路径 | NewCPR 落点 | 处置 |
| --- | --- | --- | --- |
| M | `src/theme/derive/components.ts` | `frontend/src/theme/derive/components.ts`、`frontend/tests/theme-interactions.test.mjs` | 接入：浅色柔光最外层及回归 |
