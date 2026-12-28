# 第 32 轮：并发 HTTP 完整历史复用 WebSocket

承接[第 31 轮](upstream-round31-transcription.md)，比较官方
`33286df7d79fda4c178ef55e5b3028df24b21ff9` 至 `99db0dc0e3e34f9472599134b2b00f30915574f0`。
六笔提交，192 个文件，`modules/ui` 两端均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
本地 `codex/fix-budget-isolation` 开发基线为 `10829fdab7516a6a5e0f2b0423bf157e81d16bb1`，
与 `origin/main` 的共同基线为 `87e5332a88edfbfea25677dea523cf1cc5d4c26a`。
上次部署记录为 `df040a4f3`，本轮未连接生产环境。

## 逐项取舍

| 官方提交 | 本地处理 |
| --- | --- |
| `87e37c6` #987 | 不接入插件 RPC v8 的帧、负载、流控及配套 SDK。不是 Codex 业务 WS 的大小限制。 |
| `f55e691` #988 | 不接入插件 RPC v9。核对 `gateway-api/request_context`、Core 的执行策略、请求投影及 WS 观察者：减少复制与跳过未命中策略仅用于扩展订阅和回调。本地没有这条插件执行链。Store 的 `postgres/usage_data` 批量操作是插件维护用量记录及聚合，不替换单机 `execution_buffer` 或 Key 结算。 |
| `f292d40` #986 | 上一基线已有单连接增量；多条完整历史并发复用是本次官方新增修复。按下表接入单机 Provider。同步中英文及繁体中文的建连等待帮助、部署说明和 API 合同；不新增配置或日语包。 |
| `e7703d6` | 在 `ci.yml` 的 `changes` 中先比较 PR 目标或已有 main 推送前的迁移清单，再决定能否复用 PR 验证。已有完整历史时直接读取，缺目标提交时精确获取。缺失、读失败、空基线、删除或修改旧行都失败。`_quality.yml` 保留当前 SQL 摘要和登记检查。没有改 SQL。 |
| `548ac45` | `release/publish` 接收可重复的显式 `--co-author`，只为指定作者生成 trailer。本地原来就不默认署名。保留 `--check`、发布前置检查和原子推送；不引入插件版本文件。 |
| `99db0dc` | `AGENTS.md` 按需进入现有 Trellis 索引，`ci_workflows_test.rb` 检查规范断链及不可达文件。沿用本地上游核对、依赖缺失不得算通过的规则；补齐截图、浮层、豁免和 Draft 要求。不复制官方独立组件库、技能清单及其专属元数据检查。 |

## 单机接入与保护

| 官方落点 | NewCPR 实际路径与边界 |
| --- | --- |
| `client/stream` | 本地 `transport/client_sse` 在投影和隐私处理后传入实际 WS 请求。仅 Responses SSE 或 Chat JSON/SSE 新链、已知下游 Key、非空输入数组、允许生成、不存储、无显式上轮 ID 的请求可参与。下游原生 WS、预热、非流式原生 Responses 及显式续接沿原路径。 |
| `continuation`、`pool/lanes` | 先选空闲、再选空位，每组相同物理身份按需最多三条。锁内只取输入和完整历史摘要，锁外优先最长匹配，同长度优先带输出的匹配。取得独占租约后 `prepare_continuation` 再验证完整前缀；匹配才发送增量，不匹配发全量。保留 Chat 与 Responses 各自的历史比较规则。 |
| `pool/state`、`relay/owner` | `http_lane` 只区分本机物理键，参与相等和散列；精确续接仍按逻辑归属及响应 ID 查找。实际换绑到下游时重置分支号。账号、Key、会话、安装身份、出口及握手排除项仍隔离。不引入跨节点转交和远端定位。 |
| `pool/mod`、`pool/capacity` | 本地 `acquire_for_route` 订阅连接池通知，候选被抢占重新选择。分支通过 `proxy_capacity::acquire(proxy, None)` 等待进程级物理名额，不占账号建连名额、不驱逐刚归还或无关的空闲连接。普通新会话保留原代理回收规则。名额随物理连接释放，不需要跨节点轮询或处理迟到的远端租约。 |
| `coordinator`、`pool/lease` | 参与并发竞争后，连接、账号和代理等待共用固定截止；其他分支退出不重新计时。新分支取得建连名额后单独计算握手连续无进展时限。普通账号排队仍计入首次等待，保留账号并发上限、连接预算、熔断、关闭和取消。 |
| 失败与回退 | `client_sse` 只在传输合同允许时把等待到期或池忙映射为发送前 HTTP/SSE 全量回退。显式连接内续接仍由 `provider/failure` 区分占用和历史丢失；不迁移到其他分支。保留出口错误、强制 WS 和发送状态不明时禁止重放的处理，未改 Core 重试、API 交付或费用计算。 |

## 复查修正

- 官方 `f292d40` 只对参与分支竞争的请求执行分支截止判断。首次无竞争的空闲连接命中不因同步比较历史而变成池忙；已进入排队或竞争的请求仍沿用原截止。
- 本地有在线连接池开关、账号和出口快照。等待空闲分支或代理名额时沿用账号排队的复查间隔，到期先区分撤销和池忙。托管代理在发送前按本次请求原有的池键复查，不改选出口，不中断已发出的响应。
- `transport.fallback` 的 `preconnectContinues` 取自实际等待阶段，不再由是否存在连接池键推断。账号排队和非池化握手超时为 `false`，等待已启动或共享的池化握手超时为 `true`。

## 合并初验

在指定六核隔离机使用断网容器、合成请求和回环服务。合并前只移入两条官方协议回归，
两项均失败，第二个并行请求未取得独立 WS。合并后直接核对出站内容：

- `parallel_http_histories_reuse_their_own_websockets_after_both_return` 让两条连接都归还，
  先续接第二条，再续接第一条，检查各自的响应 ID、尾部输入、扩展字段及显式续接归属。
- `parallel_http_histories_fall_back_with_full_input_after_busy_budget` 占满三条连接，
  第四个请求等到截止后解压 HTTP 正文，核对完整输入且未误带上轮 ID。
- `parallel_http_histories_wait_for_reuse_at_proxy_or_conversation_limit` 通过回环代理验证
  单代理限额、三分支上限、取消后降限、归还复用及未多开连接。
- `parallel_http_wait_stays_bounded_after_last_sibling_is_cancelled` 用可控时钟在 300 毫秒预算
  中途取消原分支，另一会话归还的闲置连接仍占唯一名额。检查原截止后即回退，且另一会话仍能复用原连接。

`cargo test --offline --locked -j1 -p provider-openai --lib --test main --no-fail-fast -- --test-threads=1`
全包库测试 118 项、主集成测试 1628 项通过，均无忽略或筛除，包含上述四项。另覆盖 Chat 历史、
账号出口、隐私、持久化 ID 遇忙回退、强制 WS、握手进展、连接回收与发送状态不明时禁止重放。
变更的 Rust 文件通过 rustfmt；`cargo clippy --offline --locked -j1 -p provider-openai --lib --test main --no-deps -- -D warnings` 通过。

`cargo test --offline --locked -j1 -p codex-proxy-rs --test main -- architecture:: app_tree_matches workspace_production_files bootstrap_owns cargo_library_root --test-threads=1`
编译后端全部 11 个工作区成员，网关架构 18 项通过，另 46 项不在筛选范围。

前端 `node --test tests/runtime-settings.test.mjs` 40 项通过。`native-platform-settings.mjs`
在 Chromium 以 1440、390、320 像素验证模拟保存、重载、帮助文本、浮层边界和 Escape 关闭。
复跑曾因成功通知消失后定位器下标变化超时，改为一次关闭当前通知并等待消失，保留原业务断言。
最终三种宽度共 9 次模拟写入，无意外请求或页面错误；改动文件 ESLint 通过。另在独立副本
使用开发基线的语言文件和对应旧文案断言，留存改动前后的合成页面截图，不计入测试总数。

`actionlint` 按项目现有兼容参数通过，`bash -n release/publish` 通过。`sha256sum --check --strict`
及文件名比对覆盖 131 份 SQL。`python3 -m unittest discover -s release/tests -p 'test_ci_*.py'`
通过 18 项；`release/tests` 中的 `ci_workflows_test.rb`、`publication_test.rb`、`publish_test.rb`
分别通过 10、14、10 项。临时 Git 仓库覆盖迁移清单只增不改、缺失基线、显式多作者、默认无署名
和只读预检。未执行真实 GitHub 发布、推送或部署。

以上共 1856 项，浏览器和静态检查另计。未跑其余包的全量测试，未用真实账号或上游流量，
不据此推断实际缓存命中率、延迟或费用变化。

## 复查修复验证

在同一六核隔离机的独立断网容器中，修复前新增的五个用例均命中对应失败：
三条连接全忙时未及时响应在线关闭、等待到期未识别已删除账号、准备回退后删除账号仍向回环代理发出请求、
无竞争的空闲历史命中被拒绝、仅排队却报告后台建连。账号撤销的等待与发送边界分开验证，未接入生产调度。

修复后补全模拟完成事件的类型并扩展排队输入，定向 11 项通过。覆盖三条连接全忙和单代理满额两种撤销，
托管代理收到零请求且未被判定为网络故障；可控时钟模拟无竞争命中时已到截止点，并断言等长时优先
复用含上轮输出的连接。普通及完整历史请求只排队时均不报告后台建连，实际池化握手仍报告继续。
使用初验的 Provider 全包命令复跑，库测试 122 项、主集成 1629 项，共 1751 项通过，零忽略、零筛除。
定向用例已包含在内。变更文件 rustfmt 和 Provider Clippy 严格检查通过。
使用初验的网关架构命令复跑，首次隔离副本缺少前端路由和侧栏源码，补齐 `frontend/src`
后原样复跑，18 项通过，46 项不在筛选范围。本次未使用真实账号或生产流量。
