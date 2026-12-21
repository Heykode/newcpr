# 账号模型限制

## 1. 范围

人工账号模型政策适配官方 PR 105，不包含自动封禁。修改账号设置、
配置快照、候选筛选、导入导出或前端账号表单时遵循本合同。

## 2. 接口

- `AccountModelAccess { mode, models }` 经校验反序列化，字段不可直接构造。
- 账号设置和批量补丁的 `model_access: Option<AccountModelAccess>`。
- API 字段为 `modelAccess`，账号响应始终返回有效政策。
- `0035_account_model_access.sql` 新增 `provider_accounts.model_access_json`。
- `FrozenAccountScope::allows_model(account_id, upstream_model)` 筛选候选；
  `allows_provider_model` 在整个授权池判断目录可见性与普通路由候选资格，
  先过滤模型权限再判断未知模型是否有唯一候选；强制 Provider 不扩大授权。

## 3. 合同

匹配映射后的精确上游模型 ID，不改变评分、粘性键、设备、代理、WS 池键。
普通选择和容量等待都先检查冻结政策，再检查现行凭据、额度及租约。
粘性和指定账号不绕过政策。官方原生 OAuth 路径不再受旧 State 开关限制；
精确 allowlist 命中允许目录遗漏的模型，all/denylist 不能借此绕过目录约束。
不要从旧合同恢复 retired State gate。
管理员诊断、无模型的独立 Images/Search 延续既有例外。
单请求冻结政策，不中断已经执行中的请求。

受信任的质量运维固定账号检测额外豁免该账号本地模型白黑名单：Core 在路由前
创建仅本次检测有效的 FrozenAccountScope，普通与容量等待选择复用此范围。
不修改原始目录或持久政策，不扩大其他账号权限，不允许缺失或范围外账号，
不切换到诊断模式，也不绕过凭据、额度、冷却、并发或上游真实模型权限。

省略设置保留已有值，新账号默认 all。设置只推进配置版本，不修改
凭据或 State 绑定版本、采集计时及已保存槽位。重登、重新授权、
Token 刷新和未提供政策的导入必须保留名单；旧模板也不得重置它。
导入 settings 显式政策覆盖文档政策，未提供则采用文档或保留旧值。

共享账号模板可选 `modelAccess` 复用同一校验类型。省略或 null 保留，
未配置时序列化省略该字段，兼容旧模板和质量规则快照。明确政策经
`settings()` 进入既有批量修改、质量规则事务应用和新账号入池；
已有账号重登继续保留设置。保存模板不修改账号，不新增选号或网络探测。

## 4. 校验与错误

| 输入 | 结果 |
| --- | --- |
| `all` 和 `[]` | 明确取消限制 |
| `allowlist` / `denylist` 和 1–256 个 ID | 接受，精确匹配并去重 |
| 空名单限制、通配符、控制字符、保留前缀、超长 ID | 拒绝 |
| 设置省略或 null | 保留；不是取消限制 |
| 模型限制被拒绝 | 不获取租约，不发送请求 |
| 关联分组更新失败 | 包括模型政策在内整笔事务回滚 |

## 5. 示例

正常：只发送 `{accountIds, modelAccess}`，并发、State 和代理不变。
默认：旧库升级后 all，未显式配置的用户行为不变。
错误：把 allowlist 写进凭据，导致登录覆盖；或允许粘性账号绕过名单。

## 6. 验证

- Core：精确校验、映射别名、分组快照及整个授权池目录。
- OpenAI：普通/等待选择、软粘性、固定账号/重试、目录外 allowlist 与权限组合。
- Store：真实 PostgreSQL 迁移、model-only 补丁、原子回滚和续期保留。
- Frontend：只提交勾选字段、编辑基线、不共享响应式数组、关闭清理、
  目录失败可保留/手填模型、桌面和窄屏布局。
- 老迁移测试用老结构 SQL 写入夹具，不得用新 Repository 访问不存在的新列。

## 7. 错误与正确做法

错误：只在普通选号处筛选，容量等待结束后可选到禁止账号。
正确：共享同一 scope 判断，两个路径均在凭据、额度和评分前调用。

错误：分组编译时重新构造 `RuntimeAccount` 却丢失政策。
正确：保留 `.with_model_access(account.model_access().clone())`。

## 编辑器增量

采用官方分组、搜索、全选、手填 ID 与完整名称悬浮。编辑期间取消自定义模型时，
候选仍保留到保存/关闭，允许重新勾选；目录分页不应丢失已选或本轮自定义项。
模型选项与 checkbox 容器均允许收缩，手机长名称不能撑宽页面。

## 分组共同授权与档位（v3.54.0）

分组增加 allow_subagents（默认 true）、model_access_json（默认 all）和 ultrafast。
受限 Key 的候选须来自同时允许账号及映射后模型的有效绑定分组，禁止跨组拼接资格；
目录、实际路由和容量等待使用相同 FrozenAccountScope，并与账号自身规则相交。
子代理/生图按各自权限拒绝优先合并；管理员诊断、质量运维及无模型端点保留已有豁免。
Fast 多组优先级为 Disabled > Enabled > Ultrafast > Default；以真正选中账号的模型目录
判断支持档位，不能仅用规划阶段展示信息替代账号能力。编辑器提供图片模型快捷项。
原生 Responses 的 Ultrafast 依次强制采用目录声明的 `ultrafast`、`priority`，Enabled
只强制采用 `priority`。无可用快速档时把已有顶层 `service_tier` 改为 `default`；
显式 `null` 或非字符串也覆盖，缺失则不补。以转换前的协议区分 Chat，不能因转换移除 `auto`、`default` 或 `null`
就触发回退。Chat 保留原有的 Enabled、Disabled 及模型支持时强制 Ultrafast 的行为。
每次选号和每轮 WS 请求单独计算；观测、路由提示和费用以实际出站请求为准。
