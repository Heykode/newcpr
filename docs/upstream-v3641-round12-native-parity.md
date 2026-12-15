# 原生能力对照：第十二轮

官方 `dab1690fcc01adeb66ef538ed5c40530e0cade12` 至
`9a4520d531e54e06823d3db8ac4dc51df7693180`，4 笔、13 条路径，无子模块变更。
NewCPR 工作树基线 `a2244b14cfbaba544c86ef72c329e23ad82c7576`。仅对照源码和隔离测试，
没有读取部署实例。本次不需要数据库迁移、依赖变更或配置开关。

| 官方提交 | 处理及依据 |
| --- | --- |
| `01917fde` #903 | 接入 Chat Completions JSON/SSE 经 Codex OAuth 上游 WebSocket 的增量续接。`websocket/history.rs` 和 `websocket/continuation.rs` 从官方实现起步，复查后补充 Chat 流式字段与终态校验。Provider 入口、传输选择和测试初始化按下表适配。 |
| `a02a4145` | 核对 `3.66.0-rc.3` 发布说明。历史重放诊断、窄屏、366 天查询、PWA 弹窗和依赖更新见[第十一轮](upstream-v3641-round11-native-parity.md)。新增的 Chat 客户端要求写入 API 文档；不改本地版本与待发布说明。 |
| `6bd094e9` | 只移动官方 RC、beta 和 alpha 索引，没有构建、发布工具或开发规范变化。保留 NewCPR 发布源，不能把官方产物当成本仓安装包。 |
| `9a4520d5` | 原样采用 `parse_image_rate_limit_headers` 的两个图片标识及专属头判断，迁入两个协议测试，扩展本地图片接口正反例。这是上一基线之后的修复，不是历史数据迁移。 |

## 实际入口与边界

| 环节 | NewCPR 路径及保留差异 |
| --- | --- |
| 协议标记 | `provider/mod.rs` 在 `chat::prepare` 之前已有 `is_chat`。本地没有官方插件和上游 API Key 账号的执行分发；在同一次 `encode_generate_request` 后标记 Chat，其他 `CodexResponsesRequest` 默认 Responses。既有选号、工具名转换和反向映射不变。 |
| 历史匹配 | `transport/client_sse.rs` 只在新链且非下游 WS 时允许 Responses SSE 或 Chat JSON/SSE 参加匹配。显式续接、预热及 `store=true` 不参加。`prepare_http_history` 在隐私处理后、持有物理连接时针对出站副本计算摘要，包含下游 Key、协议和请求属性。 |
| 输出与回退 | `exchange/reducer.rs` 调用 `observe`。按序完成项及完整终态共同约束历史；Chat 仅接受单条可回填文本或一次普通函数调用，原生 Responses 仍允许完整空输出。历史不匹配发送全量，不能以换连接替代协议隔离。原有终态 ID 提取保留 interrupted 语义。帧大小、审计和诊断按实际出站计算，HTTP 回退沿用完整输入。 |
| 额度观测 | `provider/execution.rs` 的生成、编辑成功响应和 `provider/failure.rs` 的失败响应共用 `observation::synchronize_passive_quota_headers`。仅 `image_gen`、`imagegen_premium` 缺自身标识头时重分配通用窗口；`premium` 等保留原标识但不复制周窗口。观察时刻、写入权限不变，不删除历史具名桶。复查修正镜像判定和使用时间归属。 |
| 文档与规范 | 更新 `docs/api.md`、`docs/architecture.md`、`docs/chat-official-parity.md`、`native-protection-and-ws.md`、`quota-observation-integrity.md` 及 `paged-query-and-dashboard.md`。没有新增请求字段或部署参数。 |

## 复查后的本地差异

以下是按官方明示行为与隔离复现作出的本地修复，不是官方已发布的后续补丁。

- #903 要求上轮可完整回填。流式引用、概率等在 `ChatStreamEncoder::push_event` 中累积，`output_item.done` 和终态可不重复。原历史匹配只看完成项和终态，漏掉了仅在流中出现的引用或概率。现在只取消这一轮 Chat 自动增量，不删除交付给客户端的字段；空数组和普通纯文本仍可续接。
- 完成事件与内部状态必须一致，且 `output` 存在时必须是数组。这是 Chat 编码器已有的校验，不是要求修改连接归还顺序。原实现可能在编码器拒绝该响应前记住历史。现在提前排除不合格的 Chat 历史，原生 Responses、显式续接、错误交付和连接回池不变。三项 `chat_history_rejects_*` 修复前均观察到第二轮错误携带 ID；修复后分别核对第二轮完整发送和第三轮恢复正常增量。
- `573b6b26d` 以隔离具名镜像为目的，协议事件比较主次窗口，原 `default_limit_is_named_alias` 却仅比较主窗口。`matching_primary_does_not_hide_a_distinct_general_weekly_window` 修复前回读不到 97% 周窗口。新判断要求同一具名桶覆盖通用主窗口及有效次窗口，保留仅主窗口重复和空占位的去重。实时合并和历史观察使用同一判断。
- #725 要求成功使用即使取整为零也跳过本轮预热；`0d444923`、`9a4520d5` 保留 `premium` 标识下的通用窗口。`premium_marker_with_only_general_usage_skips_zero_percent_warmup` 在主动刷新后复现多发一次请求。限于只有通用桶且有实际窗口的 `premium`，按本次采集时间记通用使用。独立 `premium`、图片、未知标识和失败写入权限不扩展，不修改点数判断和历史数据。

## 第十一、十二轮联合复查

- 官方 #903 要求只复用可完整回填的历史。`01917fde` 到 `9a4520d5` 的 `HttpHistory` 未核对同轮分片的输出项 ID。回环复现了正文相同而 ID 冲突时，编码器报告协议错误、下一轮仍只发送 1 项的问题。现在 `ChatStream` 以当轮 ID 摘要核对文本、内容、函数参数、完成项和完整终态。保留原协议错误；冲突后下一轮发送完整 3 项，后续正常轮仍可增量。跨轮重建消息 ID 不受影响。
- 官方 #897（`a41e3c7c`）的详情与下载共用一个选中 ID。NewCPR 保留独立诊断面板后，面板内配对链接曾只改变诊断区，顶部仍选中旧请求。现在 `RequestDiagnosticsPanel` 将配对链接交给 `UsageDetailModal.switchRequest`，复用弹窗缓存、请求取消和阅读位置。非配对关联和独立面板仍可单独浏览、返回。去掉无依据的“当前页面没有错误摘要”提示，保留采集缺失、尝试不完整和导出提示。
- 修复前 `chat_history_rejects_conflicting_item_ids_with_identical_text` 失败，修复后 7 项 Chat 历史专项通过，覆盖有无逐项完成事件、ID 一致或省略及后续恢复增量。浏览器修复前复现顶部选中项未切换；修复后 `post-v3291.mjs` 在 1440、390、320 px 下验证已核实和候选配对的双向切换、详情、采集查询、导出参数和文件名、阅读位置及独立面板往返。

| 联合复查离线验证 | 结果 |
| --- | --- |
| `cargo test --locked --offline --no-fail-fast -p provider-openai -p gateway-protocol --lib --test main -j 1` | 按各套件完整结果核对：协议 219 项、Provider 单元 120 项、集成 1,509 项，共 1,848 项通过，零失败、零忽略、零过滤。包含上述 7 项。 |
| 前端 | `node --test --test-concurrency=2 tests/*.test.mjs` 852 项通过，零失败、零跳过。`vue-tsc -b`、Vite 构建、4 个变更文件的 ESLint 及上述 Chromium 三档宽度复验均通过。 |
| 源码与静态检查 | 本次复查改动的 3 个 Rust 文件通过 `rustfmt --check`，Provider 通过 `clippy --no-deps --all-targets --all-features -- -D warnings`。构建后校验测试副本与工作树，所同步的前后端跟踪源码一致。 |

以上结果来自指定测试机的隔离容器、合成数据、内存 Store 与回环 HTTP/WS，不含真实上游、生产环境、PostgreSQL 或 Redis。以下两节为此前的独立验证记录，不累计计数。

## 首次复查修复验证

在指定测试机的隔离容器中，先以修复前的 NewCPR 合并代码复现“复查后的本地差异”中的 5 个失败用例，再用修复后代码复验。
另加 `premium_usage_requires_a_successful_generic_window_without_a_dedicated_bucket`，确认失败观测不计使用、独立 `premium` 不标记通用桶。6 项均计入下表，未重复计数。

| 首次复查时的源码离线验证 | 结果 |
| --- | --- |
| `cargo test --locked --offline --no-fail-fast -p provider-openai -p gateway-protocol --lib --test main` | 协议 219 项、Provider 单元 120 项、集成 1,507 项通过，共 1,846 项，零失败、零忽略、零过滤。 |
| 源码与静态检查 | 12 个变更 Rust 文件的 SHA-256 与工作树一致，`rustfmt --check` 通过；两个包的 `clippy --no-deps --all-targets --all-features -- -D warnings` 通过。 |

仅使用合成数据、内存 Store 与回环 HTTP/WS。未连接真实付费上游、生产实例、PostgreSQL 或 Redis。
下列初次合并中的 API、启动与其他测试结果不计入本次复验。

## 初次合并验证

使用指定测试机上的隔离容器、合成账号和回环 HTTP/WS。旧实现上，`image_headers_keep_codex_windows_for_non_image_active_limits`
复现 `premium` 错误分桶，图片接口出现多余具名窗口；`chat_history_requires_an_exact_prefix_and_one_replayable_output`
复现第二轮缺少 `previous_response_id`。原实现已有的图片标识正例继续保留。

- Chat 用正常 Provider 初始化及一条物理连接，十轮交替 JSON/SSE，验证文本、工具名回填、参数、工具结果、缓存断点、推理、多条消息、拒答和恢复增量。与官方夹具不同，本地 Chat 不接受注入的原生会话状态，测试使用稳定的 `prompt_cache_key` 和 `response.created`。
- `chat_history_stays_separate_from_responses_on_the_same_socket` 复用一条物理连接，六轮检查双向切换均全量、同协议可恢复增量。首版夹具错误地认为原生 Responses 的 `annotations` 缺省与空数组相同；保留不匹配反例并增加字段一致的正例，未改历史匹配实现。
- 图片生成、编辑各覆盖 HTTP 200、400 与三种活动标识的组合。`image_quota_headers_keep_the_codex_weekly_window_and_access_state` 核对图片日窗口和通用周窗口；`premium` 更新原周窗口至 97%，不增加具名窗口。初版断言把无周期的次级槽位也计为周窗口，现按周期、归属、键和用量逐项验证。

| 离线验证 | 结果 |
| --- | --- |
| `gateway-protocol` 和 `provider-openai` 的 `--lib --test main` | 协议 219 项、Provider 单元 120 项通过。Provider 集成首轮 1,500 项通过，仅上述跨协议夹具失败。仅调整该测试后重编，`chat_tools::`、图片额度和隐私历史专项 9 项全部通过，未把重复执行计作新增用例。 |
| `gateway-api --lib --test main` | 单元 2 项、集成 715 项通过，含 34 项 `chat_official` 和 90 项 Responses WebSocket 测试。 |
| `codex-proxy-rs --test main -- --skip bootstrap::` | 33 项通过，过滤 29 项。 |
| 静态检查 | 9 个变更 Rust 文件的 `rustfmt --check` 通过；两个变更包的 `clippy --no-deps --all-targets --all-features -- -D warnings` 通过。 |

部分编译曾因容器内存不足中止；释放本轮临时构建产物并分批重跑，以上结果仅统计实际执行的测试。
初次合并时未连接生产、真实付费上游、PostgreSQL 或 Redis；未执行前端回归、启动集成或发布流程。
模拟上游的真实出站帧可以证明是否裁剪输入，不代表线上缓存收益、计费或已有额度历史已更正。
