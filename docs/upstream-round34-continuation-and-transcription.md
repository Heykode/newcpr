# 第 34 轮：自动续接、听写和临时数据隔离

承接[第 33 轮](upstream-round33-scheduling-and-usage.md)。官方从
`d75e47423cc6db7f35f108f272faa387af17ffbe` 到 `9de881874df6964f5dc4a2890abaa9da8daef66d`，
共 21 笔、74 个文件。`modules/ui` 从 `9db240a16a084c2a604a5691e2c54c481526b8f8`
到 `d51d12c05f0f76746351fb2fe03b1786db295cc2`。NewCPR 开发基线
`75e0989289c789644f2234a1e51e26a48c89f99b`，与本地 `origin/main` 的共同基线为
`87e5332a88edfbfea25677dea523cf1cc5d4c26a`。沿用上次记录的部署源码 `df040a4f3`，
本轮未登录生产机核实，不把开发基线当成线上版本。

## 请求链路

路径相对于 `backend/crates`，OpenAI 指 `providers/openai`。以下三项均为本轮官方变化。

| 提交 | 实际接入 | 不应改变的行为 |
| --- | --- | --- |
| `9de88187` #1007 | OpenAI `transport/client{,_sse}` 从真正使用的前缀记录是否自动续接。`provider/{execution,failure}` 判断原始 WS 错误与交付边界，`gateway-core/engine/{coordinator,mod}` 记住本轮历史不可用。`provider/mod`、`transport/protocol/responses`、`websocket/{coordinator,pool}` 在原账号用完整输入恢复一次。 | 仅 HTTP SSE Responses 在输出前收到 400、`unsupported_persisted_item_context` 且参数为 `previous_response_id`。显式续接、已交付或未知事件、禁止重试、错误参数或状态不符均不放宽。后续传输重试也不得再缩减本轮输入。 |
| `f29fd9dc` #991 | OpenAI `credential/{cookie,security,types}` 分离登录数据和临时数据。`selector/{mod,capacity_wait,cookies,cloudflare}` 在直接准入及排队晋升后读取快照；`provider/{execution,failure,live,observation}` 按实际使用的快照处理响应和错误。`gateway-core/provider_ports` 和 `gateway-store/redis/provider_session_affinity` 同时比较旧值、替换值和更新有效期。 | 临时数据不再推动凭据版本或目录结转，不随 `credential/admin` 的凭据导出返回。缓存故障不回写凭据。到期上限复用原 `account/selection` 的 720 小时，默认 24 小时；普通资源替换仍保留原过期时间。部署说明补充 Redis 数据保护要求。 |
| `b0e86bdd` | `gateway-api/openai/transcription` 传递原始表单和 Content-Type，`gateway-core/operation` 使用字节流。OpenAI `provider/execution`、`transport/client_{transcription,json,live}`、`response_meta` 按实际响应区分原文与 JSON。`gateway-api/openai/endpoint` 保留成功状态、正文和类型。 | 继续先鉴权和校验分组，完整请求体受冻结上限约束，一次性上传不可重放，提前成功不能掩盖尾部读取错误。出站诊断不记录音频正文。普通 JSON 端点不接收原始 HTTP 正文，Live 复用相同的响应头收集逻辑。 |

听写兼容变化：文件名、重复字段、顺序和扩展参数都会发给上游；不再按请求的
`response_format` 自行拼出纯文本或只返回 `text`。字段是否受支持由上游决定。
另见 [API](api.md#语音听写) 和 [架构](architecture.md)。

### 差异与依据

- **连接池**：本地按账号和出口领取连接，不另建官方的分支枚举。恢复只找空位，
  领取时持锁复核，不复用或驱逐已有历史；无空位仍检查本地出口配置，沿用外层快速路径时限和
  发送前回退。`fresh_http_branch_never_reuses_an_idle_or_contended_lane` 覆盖空位、
  抢占、满池及配置变化。官方 11 个场景移入 `provider/contract/tls_recovery`；
  旧实现加用例直接返回 400。新用例核对真实增量、恢复全量、保留扩展字段及下一次续接。
  本地 `upstream_code` 只允许持久化已知的诊断码，不扩大记录范围。改查原始错误和客户端可见
  错误，两者都要保留原码；可整包交付的 400 还要核对完整错误对象。
- **旧凭据**：官方单条更新只处理首个匹配项，本地旧数据可能有同名、同域、同路径的重复项。
  直接移植时 `cookie_capture_deduplicates_scopes_and_preserves_unrelated_cookie_order`
  未通过。仅对重复的登录或设备项保留原去重规则；同值无重复不升版本，删除不得影响其他路径。
  本地 `persist_cookie_data` 仍依赖 `CookieDataUpdate::account()` 发布目录，不能照删访问器。
- **独立状态探测**：本地 `quality_probe` 明确只使用本轮数据。直接移植后即使发出时没有使用
  普通快照，两次探测也读取了两次普通缓存，失败反馈还会拿到这份快照。仅对 Core 标记的
  `is_native_quality_probe()` 不加载普通快照，普通质量检查和业务请求继续走原路径。
  对照 `state_probe_wait_uses_each_shots_total_budget_not_business_wait_window` 和
  `concurrent_responses_merge_disjoint_updates_and_protect_newer_values`。
- **本地端点**：没有上游插件中间件对应的 `MiddlewareFraming`、图片错误包装或插件账号适配器。
  原始正文走现有 `ProtocolWireEvent`，不引入插件；上游 API Key 账号专属分支也不恢复。
  复测 `transcription_preserves_upstream_status_and_raw_body_with_safe_headers` 和
  `transcription_raw_response_mode_does_not_extend_to_json_endpoints`，核对单一 Content-Type、
  私有头过滤及普通搜索接口拒收非 JSON 正文。

## 界面

| 提交 | 接入与差异 |
| --- | --- |
| `1f7accd0`，UI `b803bd9`、`d51d12c` | 本地使用 `BaseForm` 而非官方 UI 包。设置页提供 `formOverflowKey`，`FormItem` 实测标题、说明是否被截断，`FormOverflowTooltip` 复用 `BasePopover`。触屏时等原生标签转发点击后再打开，避免误关或二次切换；其他页面不统一改成截断显示。 |
| `33dc6717` | `TableRefreshButton` 去除悬浮提示，保留无障碍名称、加载动画和禁用态。 |
| `4cd460d2` | 分组功能的 7 项帮助文案同步简体、繁体和英文，不改变实际授权，不引入日文。 |
| `8f6b77c6` #992 | 本地 `AccountQuotaSummaryCell/WindowGroup` 使用自有轨道，官方 `contain-paint` 单独使用时 Chromium 125% 仍测得 6/7/6、175% 为 10/9/10 像素。额外包装或改为 4px 高均未消除差异。保留原条高和 `contain-paint`，仅把组内间隔从 6px 改为 4px，使 16/20px 行高下相邻轨道的像素落点一致。 |
| `d7841569` | 账号排班、用量健康和性能卡片中没有官方废弃的 `text-z-base` 类，无对应改动。 |

`frontend/tests/browser/upstream-v3700.mjs` 用实际组件检查鼠标、Tab、Esc、触屏、
原生标签激活、必填和插槽、长短文案切换、非设置页以及刷新按钮。
Chromium 和 WebKit 在 1280px @125%、390px @150%、320px @175% 下分别检查紧凑和舒适
模式，12 组截图内三条填充的物理像素厚度均相等。不同浏览器、不同模式之间不要求绝对像素值相同。

## 依赖和规范

| 提交 | 处理 |
| --- | --- |
| `1c1ee69e`、`953f4858`、`112d9811` | 同步可用 Rust 锁定项，Antigravity 正式和测试依赖均升 `sevenz-rust2` 0.30。`jsonschema` 0.67 落到实际使用它的 OpenAI 包，保留高精度特性及配套宏，不引入插件运行时。 |
| `731b4ac2`、`2af11566`、`1fcbf09d` | 更新图标、Axios、国际化、路由、Vite、vue-tsc、Inter 和 JetBrains Mono 及锁文件；本地没有官方的 `@intlify/unplugin-vue-i18n` 构建入口。 |
| `570d05ff`、`66eb9bba`、`c1bc732b` | 固定 Node 26.15.1 和 Debian 镜像摘要；同步安装及发布 Action，包含本地使用相同安装步骤的 `build-cache`，更新工具链测试。不改工作流权限或发布渠道。 |
| `4356df22` | 在现有后端质量、协议规范和[合并核对清单](upstream-integration-checklist.md)补充请求与响应分别核对、未知字段保留、同输入对照和例外证据要求。 |
| `c15b9d79`、`e110812f`、`9c489013` | 核对官方 RC 和 3.70.0 正式版说明及渠道，不覆盖 NewCPR 版本和发布记录。未增加数据库迁移、集群或插件功能。 |

## 验证范围

在指定的六核隔离机验证。Rust 测试使用锁文件、离线依赖和单任务编译。按目标和用例名称去重后，
以下范围共 3,476 项通过，不代表全工作区所有测试：

| 目标 | 通过数 | 范围 |
| --- | ---: | --- |
| `provider-openai` | 1,763 | 修正后完整 `--lib --test main`，库 123、集成 1,640。两次独立状态探测对普通缓存的读取由 2 次降至 0 次，普通请求仍读取 1 次。涵盖同账号恢复、真实上传流、出口、取消、过期、并发写、目录结转和凭据导出过滤。 |
| `gateway-api` | 769 | 库 2、主集成 767，包括听写专项 9 项和其中的普通搜索反例。 |
| `gateway-core` | 693 | 库 7、主集成 686。 |
| `provider-antigravity` | 214 | 主集成 214。 |
| `gateway-store` | 19 | 隔离数据库容器，`CI=true`，定向运行 `redis::provider_session_affinity`。`resource_replacement_changes_lifetime_only_for_the_expected_snapshot` 核对真实 Redis 值和剩余毫秒数，旧快照不能覆盖或延长新值。 |
| `codex-proxy-rs` | 18 | 网关主集成筛选 `architecture::`、`app_tree_matches`、`workspace_production_files`、`bootstrap_owns` 和 `cargo_library_root`，未修改模块或测试豁免。 |

API、Core、Antigravity 首轮六个测试目标均报告成功，外层临时脚本在输出后另报变量未定义。
追加 API 反例后，听写专项 9 项正常退出。按最终 Cargo 日志定位这三包的六个测试程序，
在断网容器逐个完整复跑，1,676 项通过，六个退出码均为 0。表中采用复跑结果。

- Rust 工作区 `cargo clippy --workspace --all-targets --no-deps -- -D warnings` 及本轮 Rust 文件格式检查通过。
- 前端 `vue-tsc`、Vite 构建、变更组件和浏览器脚本的 ESLint 通过。额度倒计时、国际化、
  分页与分组、设置生命周期和运行设置共 87 项通过。另跑 `overlay-forms` 两种浏览器、
  三种宽度和明暗主题，以及 `fast-groups` 的 10 次模拟保存，均通过。
- 发行工具 Python 18 项、Ruby 工具链 3 项、工作流 10 项通过。隔离机的旧版 actionlint
  不认识既有 `queue` 和 `ubuntu-26.04`，只过滤这两条已知诊断，未改仓库校验规则。
- 使用合成数据和回环模拟上游，未使用真实账号或进行生产压测。没有构建多平台发行镜像、
  触发远端 CI、提交、推送或部署。临时工作树的隐私检查不能替代正式提交与发布历史检查。
