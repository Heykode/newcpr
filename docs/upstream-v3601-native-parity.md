# v3.60.1 原生与公共更新接入记录

## 固定范围

- 官方主仓：`95a89e9010fc0d8dc3f722bba1ade55d5a6e8045` → `0db3c6a215eeff2ade276d27ac34dc8e9f579719`，16 个提交、131 个文件。
- 官方 UI：`0a24a90657b6c7957e736c24f37911e87576aa7c` → `6ae11ac8b3509307a7efd54e6e4c2fc8fae98b89`，5 个提交、38 个文件；包含 v3.60.1 后的图标尺寸与诊断表格修复。
- NewCPR 实施起点：`0bb0cf0a2dec343546eb8b29a2ab850ba5d6f0b5`（PR #320 后）。这是源码比较基线，不代表已部署版本；本轮未读取或切换生产实例。
- 本地合并内容已提交为 `a4df002576`。本轮未推送、打标签、发布或部署。`published` 不宣称官方发行资产已经成为 NewCPR 资产。

## 行为与真实调用链

| 项目 | 官方来源 | NewCPR 实际接入与边界 | 验证组 |
| --- | --- | --- | --- |
| 自定义账号图标 | `3cc9c71ab5` | 创建/编辑、同步导入、后台导入任务、OAuth complete、模板保存/应用与重登新账号设置 → Admin command → 同一账号事务 → `provider_accounts.platform_icon`。显示字段不进入 Provider 凭据或请求调度 | V1、V2 |
| 图标显示与资源 | 同上、`102131056b`、`0db3c6a215` | 构建生成 `platform-icons.json`；API 从实际静态目录读取，非空且不在目录返回 400，目录不可读返回 503。省略/null 保留，空串恢复默认。账号/用量/Dashboard/代理/预算参考账号统一读当前账号 ID 的图标 | V1、V3 |
| 模型目录协议 | `3fe4248fd6` | `openai/models.rs` 列表和详情只以 `anthropic-version` 选择 Messages；Bearer 与 x-api-key 只鉴权。无协议头时保持 OpenAI/Codex 的 client_version 分支、权限与目录故障合同 | V1 |
| 热点平台 | `0d731c5059` | API diagnostics → Admin observability → Pg analytics。facts、整小时 rollups、Key/账号贡献分别累积去重 providers；同名模型一行、多平台图标；账号套餐/认证继续使用同一历史快照，图标按当前账号读取 | V2、V3 |
| 目录重复写入 | `c94a443620` | 原生 OpenAI/AGY 目录仓库按 document_hash 复用原正文，仍更新 ETag、观测时间和凭据版本；保留迟到写入 fencing | V2 |
| 统计写入 | 同上 | worker 投影不再存 source_version，也不为回填占用 change sequence；持久 pending 队列精确 change_version ACK、源并发更新、重建和当前账单逻辑保留 | V2 |
| 额度与账号表单 | `4b8825a28f`、`c89152ce08`、`7c16190936` | 参考账号平台图标、预算对齐固定区域、额度预测分组、调度启停分段按钮、账号设置两列；保留本地批量 opt-in、出口、异步取消、采购与自定义名称 | V3 |
| 公共 UI | UI 5 个提交 | 图标分页搜索网格、键盘/IME、无箭头浮层、祖先滚动取消 tooltip、ColorPicker 错误 ID、InputTag/Select IME、弹窗内部滚动、表格间距/最小行高/右 sticky 顺序 | V3 |
| 客户端配置 | 图标及 UI 提交中的公共改动 | 本地 `ApiKeyUseModal.vue` 接入，去除 OS 切换、统一路径及固定复制按钮；保留 Codex config.toml + auth.json 双文件与既有 WS 默认值 | V3 |

## 必要适配与明确排除

- NewCPR 的账号模板、重登和批量编辑是额外入口，图标字段沿已有事务传播；模板预填后的最终表单优先，版本 fence 保留。模板字段省略不强制清掉已有账号的图标；编辑账号的“恢复默认”明确发送空串。
- 后台批量导入在模板解析完成后统一校验图标，只读取一次目录。导入字段省略时不序列化 `platformIcon`，保持旧任务去重指纹形状。
- 用量列表复用现有 account join，Dashboard 复用 `pa.*`；不增加推理链查询。单账号详情增加一次按主键读取图标的管理查询。目录正文复用来自 SQL 语义，未据此宣称实际 WAL 或吞吐提升百分比。
- 本地 Key × 模型是独立分页扩展，走原始记录路径，不展示平台列；模型/账号等维度均走维护聚合并返回新平台信息。非 Key × 模型维度显式传分页会被原有校验拒绝，不能绕过维护聚合取得另一套结果。
- AccountIdentityCell 保留本地手机整行邮箱、2FA、质量标记及 meta 布局接口；Dashboard 的认证小图标保留本地展示，平台图标使用统一目录。BaseModal 保留退出后清理、拖拽、焦点与滚动锁。
- ProviderSelect 保留本地默认文字展示；显式图标模式接入官方 13px 图标尺寸。复查修正了本轮移植时样式绑定落到标签外的问题；浏览器反例证明旧写法失败，修正后无属性文本泄露，class 透传、两种展示及切换均通过。
- UI 的 DatePicker/DatePickerTimeField 在本地没有组件或消费者；日期仍用现有浏览器时间控件。UI 文档站、演示与独立包发布不引入应用。
- 插件管理、安装、运行、plugin_artifacts 版本列与索引变更排除；上游 API Key 凭据字段排除。混合提交里的图标、模型协议、统计、目录及公共 UI 已单独接入。下游 Key 的参考账号和客户端配置照常更新。
- 官方删除的 `client_api_key_charge_events_client_api_key_id` 索引在本地不存在，不对不同表结构盲目执行删除。官方独立 `/v1/usage` 测试只补图标夹具，本地没有该入口；已有下游 Key 统计真实调用方已适配。
- 不覆盖本仓 AGENTS/Trellis/隐私/部署政策，不引入官方 CodeGraph 强制流程；验收采用本仓共享清单。Excel/BPS、退役 State UI、插件与上游 API Key 产品均不恢复。

## 测试合同维护

- 五项历史迁移测试原先将全表 JSON 比较一直延伸到最新迁移，新版本合法新增 `platform_icon: null` 后产生误报。按共享清单将这些旧迁移的整行断言固定到对应历史终点，保留全部原断言；新增 `platform_icons` 测试独立验证 0109 升级至当前版本的默认值、其他账号字段不变、pending 精确版本保留及重复迁移幂等。
- 新增图标目录缺失的 API 测试补齐已有入口要求的 `x-request-id`，确保测试进入目录校验错误分支。
- 提交后复查发现两项本地遗漏：质量监控应用含图标的账号模板后，恢复未还原图标；账号诊断缺少历史套餐时渲染了空徽标。已分别用真实 PostgreSQL 和组件渲染复现。恢复只比较并还原模板明确设置或清空的图标，旧记录不取得新字段的恢复权；诊断页沿用官方缺省占位符。
- 浏览器夹具补齐应用 i18n、动态图标预优化和限定 API 拦截范围，避免开发服务器首次依赖优化、缺少注入或误拦源文件造成假失败；未用测试环境修正替代产品修复。

## 验证记录

验证仅在用户指定的隔离主机执行，合成凭据与隔离数据库不连接真实上游账号。原始日志与截图保留在仓库外。

- V1：Admin 单元 9 项、集成 477 项通过；API 单元 2 项、集成 687 项累计通过（全量 686 项通过，目录缺失夹具补齐请求头后该项定向通过）。模型协议鉴权组合、图标拒绝/默认/清空及新增入口已覆盖。恢复旧协议判断和旧导入序列化后 5 项回归全部失败，候选代码下同 5 项全部通过。
- V2：Store 单元 12 项、集成 720 项累计通过（全量 715 项通过，五项历史迁移测试固定终点后定向全部通过）。覆盖真实 PostgreSQL/Redis、迁移、同身份重导入/重登、授权写入、事务回滚、备份恢复、三平台诊断、目录更新和 pending 精确确认。迁移树、历史 SQL 未变、frozen hash 与未发布元数据核对通过。
- V3：前端 788 项 Node 回归及后续相关 55 项通过；最终全量 lint、类型检查和生产构建通过，资源目录含 359 个图标且图标实现分块懒加载。Chromium/WebKit 桌面/手机、明暗主题图标选择、IME、键盘、ColorPicker 错误 ID、嵌套弹窗、滚动 tooltip、客户端双文件复制通过；模板预填/最终编辑、批量设置、参考账号/预算、表格排序、更新弹窗重开均通过。额度预测补验 1280/390/320 宽度、长名称提示、图标、周期切换与无横向溢出；人工查看桌面亮色及 320px 暗色截图。
- 最终隔离副本与工作区逐字节比对 2,178 个后端/前端源文件一致；Rust 格式及 `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` 均通过。Core、Provider 执行层及后端依赖锁文件无变更。
- 提交后两项修复单独验证：合并提交上的图标还原与套餐占位断言均失败；修复后 18 项 PostgreSQL 模板和旧记录恢复测试、8 项前端诊断测试通过，`gateway-store` 全目标和全特性 Clippy、前端类型及相关文件 lint 通过。修复涉及的 5 个源码、测试文件与隔离验证副本逐字节一致。
- 未执行真实上游推理压力测试、正式发布资产安装或生产升级；不以静态对比承诺零缺陷。

## 主仓逐文件核销

下表包含固定 compare 的全部文件；“接入”表示行为已有本地落点，验证结论以 V1–V3 最终记录为准。

| 官方文件 | 本地落点 / 处理 | 归类与理由 |
| --- | --- | --- |
| `.agents/skills/cpr-dev-guide/SKILL.md` | `AGENTS.md、docs/upstream-integration-checklist.md` | 保留本地政策：已覆盖任务范围、实现及验收规范 |
| `.agents/skills/cpr-dev-guide/agents/openai.yaml` | `AGENTS.md、docs/upstream-integration-checklist.md` | 保留本地政策：已覆盖任务范围、实现及验收规范 |
| `AGENTS.md` | `AGENTS.md、docs/upstream-integration-checklist.md` | 保留本地政策：已覆盖任务范围、实现及验收规范 |
| `CONTRIBUTING.md` | `AGENTS.md、docs/upstream-integration-checklist.md` | 保留本地政策：已覆盖任务范围、实现及验收规范 |
| `backend/crates/gateway-admin/src/model/accounts.rs` | `backend/crates/gateway-admin/src/model/accounts.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/model/client_keys.rs` | `backend/crates/gateway-admin/src/model/client_keys.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/model/observability.rs` | `backend/crates/gateway-admin/src/model/observability.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/model/provider_credentials.rs` | `backend/crates/gateway-admin/src/model/provider_credentials.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/model/proxies.rs` | `backend/crates/gateway-admin/src/model/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/use_case/accounts/mod.rs` | `backend/crates/gateway-admin/src/use_case/accounts.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/src/use_case/observability/service.rs` | `backend/crates/gateway-admin/src/use_case/observability/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/tests/use_case/accounts/mod.rs` | `backend/crates/gateway-admin/tests/use_case/accounts.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/tests/use_case/observability/dashboard.rs` | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | `backend/crates/gateway-admin/tests/use_case/observability/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-admin/tests/use_case/proxies.rs` | `backend/crates/gateway-admin/tests/use_case/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | `backend/crates/gateway-api/src/admin/accounts/credentials.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | `backend/crates/gateway-api/src/admin/accounts/handlers.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/accounts/import_tasks.rs` | `backend/crates/gateway-api/src/admin/accounts/import_tasks.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | `backend/crates/gateway-api/src/admin/accounts/presenter.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/accounts/wire.rs` | `backend/crates/gateway-api/src/admin/accounts/wire.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/observability/presenter.rs` | `backend/crates/gateway-api/src/admin/observability/presenter.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/observability/wire.rs` | `backend/crates/gateway-api/src/admin/observability/wire.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/admin/proxies.rs` | `backend/crates/gateway-api/src/admin/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/data_plane/models.rs` | `backend/crates/gateway-api/src/openai/models.rs` | 必要接入：模型格式与鉴权分离及正反例（V1） |
| `backend/crates/gateway-api/src/lib.rs` | `backend/crates/gateway-api/src/lib.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/src/session/state.rs` | `backend/crates/gateway-api/src/admin/auth.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | `backend/crates/gateway-api/tests/admin/accounts/handlers.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/admin/errors.rs` | `backend/crates/gateway-api/tests/admin/errors.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/admin/mod.rs` | `backend/crates/gateway-api/tests/admin/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/admin/observability/response.rs` | `backend/crates/gateway-api/tests/admin/observability/response.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/admin/proxies.rs` | `backend/crates/gateway-api/tests/admin/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/data_plane/models.rs` | `backend/crates/gateway-api/tests/openai/models.rs` | 必要接入：模型格式与鉴权分离及正反例（V1） |
| `backend/crates/gateway-api/tests/data_plane/peer_link/mod.rs` | `backend/crates/gateway-api/tests/openai/peer_link/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-api/tests/key_usage/fixtures.rs` | `—` | 无需移植：独立 usage 入口在本地不存在；已有 key_usage 共享调用已适配 |
| `backend/crates/gateway-store/src/postgres/client_keys.rs` | `backend/crates/gateway-store/src/postgres/client_keys.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/aggregate.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/aggregate.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/contributions.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/contributions.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/key_usage.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/key_usage.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/metrics.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/metrics.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/query.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/query.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/analytics/usage_query.rs` | `—` | 无需移植：独立 usage 入口在本地不存在；已有 key_usage 共享调用已适配 |
| `backend/crates/gateway-store/src/postgres/observability/analytics/worker.rs` | `backend/crates/gateway-store/src/postgres/observability/analytics/worker.rs` | 必要接入：聚合 providers 或移除事实 source_version，保留 pending ACK（V2） |
| `backend/crates/gateway-store/src/postgres/observability/mapping.rs` | `backend/crates/gateway-store/src/postgres/observability/mapping.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/observability/model.rs` | `backend/crates/gateway-store/src/postgres/observability/model.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/observability/queries/accounts.rs` | `backend/crates/gateway-store/src/postgres/observability/queries/accounts.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/observability/queries/usage.rs` | `backend/crates/gateway-store/src/postgres/observability/queries/usage.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/plugins/artifacts.rs` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_adapter.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | `backend/crates/gateway-store/src/postgres/provider_accounts/admin_queries.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/provider_accounts/model_catalogs.rs` | `backend/crates/gateway-store/src/postgres/provider_accounts/model_catalogs.rs` | 必要接入：相同正文复用、ETag/观测更新与迟到保护（V2） |
| `backend/crates/gateway-store/src/postgres/provider_accounts/repository.rs` | `backend/crates/gateway-store/src/postgres/provider_accounts/repository.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/provider_accounts/rows.rs` | `backend/crates/gateway-store/src/postgres/provider_accounts/rows.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/src/postgres/proxies.rs` | `backend/crates/gateway-store/src/postgres/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/analytics.rs` | `backend/crates/gateway-store/tests/postgres/analytics.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/analytics_buckets.rs` | `backend/crates/gateway-store/tests/postgres/analytics_buckets.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/backup_export.rs` | `backend/crates/gateway-store/tests/postgres/observability/backup_export.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/admin_adapter.rs` | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/authorization.rs` | `backend/crates/gateway-store/tests/postgres/provider_accounts/authorization.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/core_adapter.rs` | `backend/crates/gateway-store/tests/postgres/provider_accounts/core_adapter.rs` | 必要接入：相同正文复用、ETag/观测更新与迟到保护（V2） |
| `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | `backend/crates/gateway-store/tests/postgres/provider_accounts/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/proxies.rs` | `backend/crates/gateway-store/tests/postgres/proxies.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/snapshots.rs` | `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/crates/gateway-store/tests/postgres/usage_data/mod.rs` | `backend/crates/gateway-store/tests/postgres/observability/mod.rs` | 必要接入：图标读写、呈现或对应夹具（V1/V2） |
| `backend/migrations/.frozen-sha256` | `backend/migrations/.frozen-sha256` | 必要接入：新增 0110/0111；旧迁移保持；插件/不存在索引排除（V2） |
| `backend/migrations/0051_account_platform_icons.sql` | `backend/migrations/0110_account_platform_icons.sql` | 必要接入：新增 0110/0111；旧迁移保持；插件/不存在索引排除（V2） |
| `backend/migrations/0052_storage_write_efficiency.sql` | `backend/migrations/0111_storage_write_efficiency.sql` | 必要接入：新增 0110/0111；旧迁移保持；插件/不存在索引排除（V2） |
| `docs/api.md` | `docs/api.md` | 必要接入：按本地入口更新合同，不复制排除功能说明 |
| `docs/architecture.md` | `docs/architecture.md` | 必要接入：按本地入口更新合同，不复制排除功能说明 |
| `frontend/build/platform-icons.ts` | `frontend/build/platform-icons.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/env.d.ts` | `frontend/env.d.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/package.json` | `frontend/package.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/pnpm-lock.yaml` | `frontend/pnpm-lock.yaml` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/accounts/credentials.ts` | `frontend/src/api/modules/accounts.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/accounts/management.ts` | `frontend/src/api/modules/accounts.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/accounts/types.ts` | `frontend/src/api/modules/accounts.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/dashboard.ts` | `frontend/src/api/modules/dashboard.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/keys.ts` | `frontend/src/api/modules/api-keys.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/proxies.ts` | `frontend/src/api/modules/proxies.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/api/modules/usage.ts` | `frontend/src/api/modules/usage.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/ClientImportModal.vue` | `frontend/src/components/ClientImportModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/PlatformIconField.vue` | `frontend/src/components/PlatformIconField.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/ProviderIconGroup.vue` | `frontend/src/components/ProviderIconGroup.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/ProviderSelect.vue` | `frontend/src/components/ProviderSelect.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/account-model-access-field/index.vue` | `frontend/src/views/accounts/components/AccountModelAccessField.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/api-key-config-modal/client.ts` | `frontend/src/views/api-keys/utils/clientConfig.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/api-key-config-modal/index.vue` | `frontend/src/views/api-keys/components/ApiKeyUseModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/usage-records-table/UsageReasoningEffortCell.vue` | `frontend/src/views/usage/components/UsageReasoningEffortCell.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/usage-records-table/index.vue` | `frontend/src/views/usage/components/UsageRecordsTable.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/components/usage-records-table/presenter.ts` | `frontend/src/views/usage/utils/records.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/en/accounts.json` | `frontend/src/i18n/locales/en/accounts.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/en/keys.json` | `frontend/src/i18n/locales/en/keys.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/en/usage.json` | `frontend/src/i18n/locales/en/usage.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hans/accounts.json` | `frontend/src/i18n/locales/zh-Hans/accounts.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hans/keys.json` | `frontend/src/i18n/locales/zh-Hans/keys.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hans/usage.json` | `frontend/src/i18n/locales/zh-Hans/usage.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hant/accounts.json` | `frontend/src/i18n/locales/zh-Hant/accounts.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hant/keys.json` | `frontend/src/i18n/locales/zh-Hant/keys.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/i18n/locales/zh-Hant/usage.json` | `frontend/src/i18n/locales/zh-Hant/usage.json` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/providers/catalog.ts` | `frontend/src/providers/catalog.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/providers/openai/accounts/ApiKeyFields.vue` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `frontend/src/providers/openai/accounts/OpenAiAccountConnectionEditor.vue` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `frontend/src/providers/platformIcons.ts` | `frontend/src/providers/platformIcons.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/AccountConnectionTestModal.vue` | `frontend/src/views/accounts/components/AccountConnectionTestModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/AccountEditModal.vue` | `frontend/src/views/accounts/components/AccountEditModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/AccountIdentityCell.vue` | `frontend/src/views/accounts/components/AccountIdentityCell.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/AccountSettingsFields.vue` | `frontend/src/views/accounts/components/AccountSettingsFields.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/account-create-modal/AccountSetupFields.vue` | `frontend/src/views/accounts/components/AccountCreateModal/AccountSetupFields.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/account-create-modal/index.vue` | `frontend/src/views/accounts/components/AccountCreateModal/index.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/account-quota-forecast-modal/ForecastCapacity.vue` | `frontend/src/views/accounts/components/AccountQuotaForecastModal/ForecastCapacity.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/account-quota-forecast-modal/Skeleton.vue` | `frontend/src/views/accounts/components/AccountQuotaForecastModal/Skeleton.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/components/account-quota-forecast-modal/index.vue` | `frontend/src/views/accounts/components/AccountQuotaForecastModal/index.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/composables/useAccountEditor.ts` | `frontend/src/views/accounts/composables/useAccountEditor.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/constants.ts` | `frontend/src/views/accounts/constants.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/index.vue` | `frontend/src/views/accounts/index.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/accounts/utils/accountCreate.ts` | `frontend/src/views/accounts/components/AccountCreateModal/model.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/dashboard/components/account-overview/DashboardAccountIdentity.vue` | `frontend/src/views/dashboard/components/DashboardAccountIdentity.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/keys/components/ApiKeyBudgetAlignment.vue` | `frontend/src/views/api-keys/components/ApiKeyBudgetAlignment.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/keys/components/KeyReferenceAccountPicker.vue` | `frontend/src/views/api-keys/components/KeyReferenceAccountPicker.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/login/components/LoginBackground.vue` | `frontend/src/views/login/components/LoginBackground.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/login/components/LoginPanel.vue` | `frontend/src/views/login/components/LoginPanel.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/plugins/components/PluginDetailModal.vue` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `frontend/src/views/plugins/components/PluginInstallModal.vue` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `frontend/src/views/plugins/index.vue` | `—` | 用户排除：插件产品或上游 API Key 账号专属 |
| `frontend/src/views/proxies/components/proxy-accounts-modal/ProxyAssignAccountsModal.vue` | `frontend/src/views/proxies/components/ProxyAssignAccountsModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/proxies/components/proxy-accounts-modal/index.vue` | `frontend/src/views/proxies/components/ProxyAccountsModal.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/settings/components/privacy/RulesTable.vue` | `frontend/src/views/settings/components/privacy/RulesTable.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | `frontend/src/views/usage/components/UsageDiagnosticCard.vue` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `frontend/vite.config.ts` | `frontend/vite.config.ts` | 必要接入：公共界面/资源与本地组件合同（V3） |
| `modules/ui` | `frontend/src/components/base、controls、theme` | 必要接入：UI 增量逐项见下表，不增加子模块 |
| `release/notes.md` | `release/notes.md` | 必要接入：版本/更新说明；不复制官方 published 资产状态 |
| `release/version.yaml` | `release/version.yaml` | 必要接入：版本/更新说明；不复制官方 published 资产状态 |

## UI 逐文件核销

| 官方 UI 文件 | 本地落点 / 处理 | 归类与理由 |
| --- | --- | --- |
| `README.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `package.json` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/.vitepress/config.ts` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/components/dialog.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/components/icon-picker.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/components/index.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/components/popover.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/examples/IconPickerDemo.vue` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `playground/guide/installation.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `release/notes.md` | `—` | 无需移植：独立 UI 包文档站、示例与发布元数据 |
| `src/components/color-picker/ColorPicker.vue` | `frontend/src/components/base/BaseColorPicker/index.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/color-picker/__tests__/color-picker.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/date-picker/DatePicker.vue` | `—` | 无需移植：本地没有该组件/消费者，保留原生日期控件 |
| `src/components/date-picker/__tests__/date-picker.test.ts` | `—` | 无需移植：本地没有该组件/消费者，保留原生日期控件 |
| `src/components/date-picker/components/DatePickerTimeField.vue` | `—` | 无需移植：本地没有该组件/消费者，保留原生日期控件 |
| `src/components/dialog/Dialog.vue` | `frontend/src/components/base/BaseModal/index.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/dialog/__tests__/dialog.browser.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/icon-picker/IconPicker.vue` | `frontend/src/components/base/BaseIconPicker/index.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/icon-picker/__tests__/icon-picker.browser.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/icon-picker/__tests__/icon-picker.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/icon-picker/components/IconPickerGrid.vue` | `frontend/src/components/base/BaseIconPicker/components/IconPickerGrid.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/icon-picker/index.ts` | `frontend/src/components/base/BaseIconPicker、controls/locales` | 无需原样导出：本地直接组件导入和消息结构；实际消费者已接入 |
| `src/components/icon-picker/types.ts` | `frontend/src/components/base/BaseIconPicker/types.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/input-tag/InputTag.vue` | `frontend/src/components/base/BaseInputTag.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/popover/Popover.vue` | `frontend/src/components/base/BasePopover.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/popover/__tests__/popover.browser.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/popover/__tests__/popover.test.ts` | `frontend/tests/browser/platform-icons.mjs、shared-v3580.mjs、table-sort.mjs` | 必要接入：按本地组件接口在隔离浏览器验证；不引入独立 UI 包测试框架 |
| `src/components/select/composables/useSelect.ts` | `frontend/src/components/base/controls/useSelect.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/table/Table.vue` | `frontend/src/components/base/BaseTable/index.vue` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/components/table/utils/columns.ts` | `frontend/src/components/base/BaseTable/columns.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/index.ts` | `frontend/src/components/base/BaseIconPicker、controls/locales` | 无需原样导出：本地直接组件导入和消息结构；实际消费者已接入 |
| `src/locale/lang/en.ts` | `frontend/src/components/base/controls/locales/en.ts` | 原样语义移植：图标搜索/清空/空结果三语言 |
| `src/locale/lang/zh-Hans.ts` | `frontend/src/components/base/controls/locales/zh-Hans.ts` | 原样语义移植：图标搜索/清空/空结果三语言 |
| `src/locale/lang/zh-Hant.ts` | `frontend/src/components/base/controls/locales/zh-Hant.ts` | 原样语义移植：图标搜索/清空/空结果三语言 |
| `src/locale/types.ts` | `frontend/src/components/base/BaseIconPicker、controls/locales` | 无需原样导出：本地直接组件导入和消息结构；实际消费者已接入 |
| `src/shared/floating-position.ts` | `frontend/src/components/base/controls/floating-position.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/shared/utils/keyboard.ts` | `frontend/src/components/base/controls/keyboard.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
| `src/theme/derive/components.ts` | `frontend/src/theme/derive/components.ts` | 必要接入：本地 Base 组件和主题合同（V3） |
