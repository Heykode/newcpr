# 官方 3.68.0-rc.2：分组档位、代理与批量调度

官方 `zyycn/codex-proxy-rs` 从 `3a3dd4ac8e775df07c5f3d272acb8c9ffdff8aea`
到 `7a7ba74d2a95dcd88c23386520cbdca4c211a506`，十笔提交。NewCPR 分支
`codex/upstream-v3660` 基线为 `8495cb7be3813a112a8e418ce1e127bfdb023681`，
与本地跟踪的 `origin/main`（`a3b1ae99e0783a09f300fcdd37391b3cf77d8b5a`）
文件树相同。未访问生产环境，未核实部署版本。

| 官方提交 | 处理 |
| --- | --- |
| `63955e6d0a7fa2a8338129ca1200618ff9acf50c` (#927) | 移植双栈出口检测地址、纯文本读取、地址校验和代理、应用夹具。 |
| `4b37d96915589d59fc6c983b0d3107481cbc0d3d` (#929) | 移植原生 Responses 快速档逐级回退和出站计费验证。 |
| `201d8640e7951bac639559f3b487248bf40d26c0` | 适配主题编辑布局。NewCPR 的主题存储、草稿、撤销、令牌、节日与隔离预览由本地主机和组件维护，不用上游 `ZThemeEditor` 替换。 |
| `1e94cd860ef87f0ef612a180bc4c65218e753cf6` | 适配跨页勾选、共享菜单、批量调度、定价回读、代理分配、班次时间选择、时间线动效及组件归属规范。 |
| `6760e6c27b6fbbdd47e3d227ebbdc45578cd579e` | 移植按版本逐项删除和快照发布；保留三类关联提示。管理端前后端须配套切换。 |
| `7bc140565d4221b95ea1bad8224e10eddca669f7` | 官方 UI v0.17.0 依赖、锁文件与子模块指针。本仓无此依赖与子模块，不引入第二套 UI。 |
| `1daa2338eb1b8461b6dbdd9a4772eab344f3cf19` | 官方版本与发行说明，仅作上游来源；不覆盖 NewCPR 版本。 |
| `ede02bf704933f691399763faa4c27cd8b21d3be` | 官方发行通道不指向 NewCPR 制品，保留本仓发布源。 |
| `2de4c7e54ef08f9db1bf0bff4c2994a83643d39c` | 核对 v0.18.0 按钮、图标和浮层变更。沿用本地 `BaseIconButton`、`BasePopover` 的变体、组合触发和延迟参数，吸收公共组件开发规范，不接入插件专属页面。 |
| `7a7ba74d2a95dcd88c23386520cbdca4c211a506` | 官方只固定 UI overlay 类型修复，未改宿主调用。NewCPR 不编译该库的 overlay 类型，不替换本地浮层实现。 |

## 出口与请求

`gateway-host::HttpProxyProbe` 的默认探测端点分 IPv4、IPv6 读取 icanhazip，
去掉首尾 ASCII 空白后只接受一个 IP。保留正文上限、超时、禁止重定向、地址族
校验和单栈成功；可选地区查询仍走相同代理并解析 JSON。直接出口、指定代理、
保存前测试、批测和应用自定义 CA 使用这条实现。独立诊断与业务出口选择未改变。
限制出站域名时，检测需允许 `ipv4.icanhazip.com` 和 `ipv6.icanhazip.com`。

`provider-openai` 在 `provider/mod.rs` 获得实际账号、映射模型后调用
`transport/protocol/responses.rs::fast_policy_tier`。Ultrafast 依次尝试
`ultrafast`、`priority`，Enabled 尝试 `priority`，均以该模型目录为准；
无支持档且已有字段则写 `default`，缺字段不补。显式 `null`、`flex`、
`default` 和非字符串不再阻止覆盖。保留 Disabled、Housekeeper 例外和本地
Chat 投影；官方对原生协议应用此回退，本地以转换前的 `is_chat` 区分，
避免对已省略档位的 Chat 误补 `priority`。不改模型路由、账号选择、计价公式或续接。
原先走标准档、现在命中快速档的请求按实际出站档计费，需重新核对成本预估。

## 代理管理

`POST /api/admin/proxies/delete` 鉴权后只接受 1 至 100 个 `{id, revision, bindingSnapshot?}` 的数组。
单条也使用数组；旧对象请求返回 422。`gateway-api::admin::proxies` 在批测和
删除前校验数量和重复 ID（含版本缺失或带未知字段的重复项），整批错误返回 400。
其余单项错误使用有序 `failed` 结果，不能仅检查 HTTP 200。

`DefaultProxiesService::delete_batch` 共享目标检查和顺序执行器，复用
`PgProxyRepository::delete_checked` 的导入保护、行锁、版本检查、审计和逐项事务。
不存在或版本过期按存储冲突处理；可继续的错误不阻塞后项，严重错误后的项
返回 `skipped`，仅发布最后一次成功提交的配置版本。删除只解绑业务出口；
独立维护引用保留，维护失败必须重新配置，未入池资料不静默改写。

补齐官方搜索变化立即清空选择的行为，防抖和前台读页期间禁止选择旧行。同筛选仍保留跨页勾选。
`useProxyDeletion` 从跨页 Map 冻结名称和版本。官方版本不随绑定变动，故额外通过
`delete-preview` 一次预览全部代理的业务、独立维护和跨代理去重的未入池资料数量。
前端必须携带每项快照。迁移 `0126` 用生成列及 GIN 索引筛选资料，只有发生变化的引用
与对应代理删除互斥。等代理行锁后重新读取，关联主体或角色变化即拒绝该项。
搜索和列表刷新不再禁用批量新增，批测、预览及删除仍互斥。
旧数组客户端省略快照仍仅校验代理版本，未增加对其他配置版本的依赖。
`deleteProxies` 每百条串行提交，确认成功才移除勾选，保留失败与跳过项。
返回数量异常或结果未知时停止后续批次，不重放；提示刷新失败和部分成功。
批测、停止和新增代理保持独立。发布时需同步刷新旧管理页面和外部调用方。

## 管理界面

- `BatchActionMenu` 复用 `BaseDropdown` 和 `BaseMenuItem`，支持键盘操作及选中数。
  账号、普通代理、分组、下游 API Key 和定价使用同一入口。沿用 `BaseTable`、
  `usePageSelection` 与本地多标签布局；分配代理排除已绑定行，定价同步按完整筛选
  结果保留有效跨页选择。`BaseConfirmModal` 忙碌时禁止关闭。
- 对应官方 `App.vue` 表格溢出提示，`BaseTable` 实测文本截断后延迟 350ms 展示，
  祖先滚动、离开或 Escape 取消待显示的浮层。账号、代理、分组、下游 Key 和模型
  价目中的自定义单元格标记具体文本，避开按钮、认证资料和自带详情的控件。
- `useAccountMutations` 的单行和批量启停仅发送 `accountIds` 与 `enabled`，
  冻结 1 至 1000 个目标，拒绝重叠写入；保留本地批编其他调度字段的能力。
  管理员显式启停沿用存储对质量暂停归属的处理，不重置健康错误或额度保护。
  `useAccountsQuery` 在写成功后更新开关、回读列表和统计；账号页同步失效预测缓存。
  批量成功只移除提交的选择，单行仅在原状态筛选确认移出时取消勾选。
  另补上跨页后触发的删除与导出上限校验：按平台每 200 个串行删除，失败、回包数量或账号集合不符即停止；
  超过 200 个时阻止打开导出确认，提交前再次校验，不改变批编及调度上限。
  `usePagedQuery` 的可选 `onFailure` 区分当前回读失败与被新查询取代；
  末页变空自动回退仍属原查询，手动翻页和自动回退不能混为一谈。
- `ShiftTimeField` 用本地 `BaseInput` 的原生时间选择器，模型固定为 `HH:mm`，
  保留次日、全天、暂不排班和周额度提前下班。`RequestHealthTimelineCard`
  使用可取消的逐帧定位与 CSS 波动，保留本地健康统计、焦点和减少动态效果偏好。
  轮询替换快照时按本地 `time` 重新定位并更新已打开的详情，已不可用的时段关闭浮窗。
  `DashboardHeartbeat` 使用原生动画，更新、减少动态效果或卸载时取消上一轮；
  刷新状态使用现有三语文案。`BaseMotionIcon` 和主题画布仍使用 GSAP，不删除依赖。
- 官方 `WebSocketPoolCard` 改用数字输入。本地 `OpenAiRequestSettingsCard`
  已使用步长 1 的数字框，清空后以无效值保留草稿，`validSetting` 校验安全整数和范围，
  不把空值当作允许的零。沿用 [按账号建连限制](upstream-v3570-native-parity.md)
  和池开关，不恢复全局 `maxConnecting`。额度条保留本地进度语义、未知状态和重置倒计时，
  不为组件更名改变额度值。
- `AppearanceSettingsSection` 按编辑容器实际宽度选择并排或切换预览，避免中间宽度
  下把预览挤到第二行。保留本地 QX 自定义、ShadowRoot 样式隔离和预览缩放。

## 验证

OVH 六核隔离容器，合成数据与模拟上游。旧实现配新断言时，数组删除收到
422，纯文本探测组 11 项失败，快速档组 3 项失败。切页与单行调度交错时，
两个新增用例分别复现误清选择和误报刷新失败。末页自动回退成功、失败分别
复现遗留勾选和遗漏告警。修复后 `accounts-refresh.test.mjs` 中七项 scheduling
用例全过。表格快速滑过的用例在旧实现停留 100ms 时已弹出提示。

| 验证范围 | 证据 |
| --- | --- |
| 管理服务与路由 33 项 | `gateway-admin` 7 项和 `gateway-api` 26 项；包括 `batch_delete_publishes_last_commit_once_and_preserves_ordered_failures`、`proxy_delete_rejects_duplicate_targets_and_preserves_partial_results`，覆盖版本、顺序、预检、冲突、跳过、快照与鉴权。 |
| 出口检测 16 项 | `gateway-host` 的 `proxy_probe` 15 项和应用 `proxy_probe_should_use_provider_custom_ca_for_https_proxies` 1 项；含地址族、纯文本、无效结果、地区查询、重定向和证书。 |
| 快速档与 Guardian 11 项 | `provider-openai` 的 `contract::fast_mode` 和 `contract::guardian`，检查模拟上游收到的 HTTP 请求、逐轮 WS 帧、计费记录、Chat 差异与关联保护。 |
| PostgreSQL 18、Redis 8 隔离环境 23 项 | `gateway-store` 的 `proxies`、`proxy_test_locks` 18 项；另跑 `provider_accounts` 的原子批改、停调筛选和刷新保留状态，以及 `quality_ops` 的模板调度和过载联动 5 项。 |
| 前端单测 874 项 | `node --test --test-concurrency=1 tests/*.test.mjs` 无失败、无跳过；含 `accounts-refresh`、`proxy-batch`、`native-settings-lifecycle` 的交错读写、分块、未知结果和定价同步回归。 |
| 表格和管理页面 | `shared-v3580` 在 Chromium 和 WebKit 验证悬停、滚动取消与移出关闭。`upstream-v3641-dialogs` 验证代理批测、停止、跨页部分删除、保留冲突与末页回退。`upstream-v3540`、`native-platform-settings` 覆盖下游 Key、分组图片模型全选、设置回读、定价。 |
| 账号操作 | `account-mobile-cards`、`account-quality-controls`、`account-purchase-cost`、`account-model-access` 覆盖跨页批编、启停、自动停调、质量控制及原有字段。额度刷新前等待真实轮询完成，再严格检查不额外查询列表。`account-egress`、`account-ipv6-settings` 核对导入默认出口、独立维护、IPv6 二级选项与模板保留语义。 |
| 名称与详情 | `account-custom-names` 通过真实账号列表验证长名称截断、悬停全文及编辑回显；合成样本覆盖批改、清空、512 字节边界和仅新账号应用名称。 |
| 排班、主题和仪表盘 | `account-schedule-policy` 验证三语、跨日、全天、无效时间、清空恢复与取消。`theme-preview` 验证自适应编辑和预览。`health-timeline` 验证移动、键盘、缩放后定位、刷新心跳与减少动态效果。 |

初次适配时以上 83 项后端测试、874 项前端单测和 14 组浏览器脚本通过。调整键盘事件类型
和排版后，复跑 `shared-v3580`（含 Escape 取消）、账号刷新 37 项，均通过。
10 个 Rust 文件通过 rustfmt 检查；`pnpm build`（vue-tsc 与 Vite）通过。
浏览器测试生成的 `.vite-team-preview` 依赖缓存与源码隔离后，原内存限额下
`pnpm lint` 全量通过，未更改项目检查规则。前后端源码与验证目录比对无差异。

### 复查修复

- 修复前隔离 PostgreSQL 实测：账号换绑后数量和代理版本均不变，旧确认仍提交成功。
  修复后管理服务 6 项、API 14 项、PostgreSQL 代理及锁 20 项全部通过。
  `proxies_delete` 覆盖同数量换绑、新增独立维护、并发写入未入池资料、跨代理去重和逐项重新确认。
  `proxy_delete_preview_checks_auth_and_preserves_binding_conflicts` 覆盖预览鉴权、输入、关联冲突和有效提交。
- 修复前界面换搜索仍有旧选择；时间线已更新，浮窗仍显示旧数据；同平台 401 个账号一次提交，
  201 个账号仍打开导出确认；错误账号回包没有阻止下一组。使用合成数据验证，不接触实际账号。
- 修复后 878 项前端单测无失败、无跳过。浏览器脚本 `upstream-v3641-dialogs`、
  `proxy-auto-location`、`health-timeline`、`account-mobile-cards`、`account-quality-controls` 通过。
  账号删除回包校验追加后复跑了 `account-quality-controls` 与 `upstream-v3641-dialogs`。
  `pnpm build`、`pnpm lint` 以及本次修复涉及的 9 个 Rust 文件格式检查通过。

### 代理删除与批量新增优化

- OVH 隔离 PostgreSQL 18 的 `gateway-store` 专项 100 项通过，含代理、资料持久化、
  历史迁移升级与备份恢复。升级前后的原始资料及版本一致，七个引用位置和已完成计划的过滤符合预期。
- 旧实现中，改动同一份资料的其他代理会使目标删除等待超过测试的 3 秒限制。新实现无须等待；
  改绑时新旧代理均受保护，回滚释放锁，并发新增关联仍触发冲突。以一万份合成资料、
  100 个各关联一份资料的代理计，逐项事务删除从 4.09 秒降至 0.76 秒，扩大回归时为 0.98 秒。
  仅统计存储层删除阶段，不含前端预览、网络或生产负载。
- 前端 878 项单测、构建及改动文件 ESLint 通过。`upstream-v3641-dialogs` 在 Chromium、
  WebKit 的 1440、390、320 宽度复核慢搜索期间能打开批量新增，批测时仍禁用。

未执行无过滤的后端工作区全套测试或全量 Clippy；未连接真实上游、实际账号、
公网出口探测服务或生产数据库。本轮是源码适配与隔离验证，不包含发布或部署。
