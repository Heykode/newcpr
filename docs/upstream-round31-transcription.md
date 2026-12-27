# 第 31 轮：语音听写分块上传

承接[第 30 轮](upstream-v3700rc3-round30-native-parity.md)，按官方两端源码比较
`7e64677f987bff8819d8508dadbf99205237dcbe` 至 `33286df7d79fda4c178ef55e5b3028df24b21ff9`。
仅 `33286df` 一笔，20 个文件，`modules/ui` 两端均为 `9db240a16a084c2a604a5691e2c54c481526b8f8`。
本地开发基线是 `4fc9a0fae1eb7d55d73699615fe54c73cf0fc529`，不是上次部署的源码。
沿用上轮部署记录 `df040a4f3`（与 `v3.78.0` 同树），本轮未连接生产环境。

## 接入与差异

旧版官方和本地都在解析完整听写表单后才进入 Provider 的权限检查。本轮是官方后续修复。
单机请求路径如下，不改变集群、前端、数据库迁移、账号代理策略、模型价格或发布版本。

| 官方落点 | 本地实际路径和验证边界 |
| --- | --- |
| `gateway-api` 依赖、`data_plane/openai/transcription` | `openai/router` 的 `POST /v1/audio/transcriptions` 进入 `openai/transcription::transcribe`，先鉴权并检查听写授权并集，完全禁用时不读取正文，返回 `403 transcription_disabled`。本地没有 `PreparedRootExecution`，上传限额取自入口鉴权快照；`openai/service` 调用 Core `start_inner_with_target` 时仍会重新鉴权。混合分组在 `execute_transcription` 通过 `require_group_feature` 收窄，不用 Live 的套餐限制。 |
| `Input`、`Form`、`decode` | 复用已有 `multer`，给 API 增加已锁定的 `async-stream`。按需每次最多送入 32 KiB，声明长度和实收字节都受 `responsesMaxDecompressedBodyBytes` 约束，包括结束边界后的内容。表单头、边界和文本等非音频数据合计上限 64 KiB。已经完整读入解析器的小表单立即校验；其他请求在首块非空音频后进入执行，后续继续校验重复字段、第二个文件及尾部格式。 |
| `gateway-core/operation`、`validation`、`error` | `operation/mod` 的 `RawHttpPayload` 保存首块和共享的 `HttpUpload`。克隆操作不复制流，只有一个发送方可取走；`middleware_body` 不把首块当完整正文，`replace_protocol_wire` 可更新上下文但拒绝替换流。`invalid_request_with_send_state` 保留已部分发送时的不确定状态。 |
| `providers/openai/provider/execution`、`transport/client/{transcription,json}` | `Transcription::from_payload`、`post_transcription` 和 `client_json::send_json_endpoint` 复用本地 `send_profiled_http`，保留业务出口、连接预算、账号画像、隐私处理和响应解码。用新边界及匿名文件名组装表单；后置 `language` 追加在文件之后。普通 JSON 仍可采集字节正文，听写不采集出站音频。独立入口转储或授权采集仍可能记录已读音频。 |
| `client_error`、`openai/endpoints`、上传失败出口 | `transport/client` 的 `Upload` 经 `provider/failure` 保留原始错误分类。`cold_json_response_stream` 禁止重放一次性上传，不改完整缓冲请求与其他媒体的重试规则。`openai/error` 只把 `InvalidRequest` 且代码为 `request_too_large` 映射到 413，表单格式错误为 400，Responses 解压错误走原有独立路径。`openai/endpoint` 用一次性渲染函数读取后置 `response_format`，在提交前只投影字符串 `text`，无效成功响应为 502。 |
| 取消、超时和提前响应 | `create_json_attempt` 沿用执行取消和显式截止时间。发送结束或任务中断时释放未读流，未完成尾部校验时不接受上游提前返回的成功。晚到的客户端错误不转换成可重试的网络错误；上游可能已收到部分音频。 |
| 中间件与 `transport/outbound` | 排除官方插件专属的整表单或纯音频缓冲模式、两项插件测试及其夹具，排除主动互联的路由头准备。这里没有需读取完整正文的插件挂载点，也没有改用绕开原代理的独立 HTTP 客户端。保留单机运行边界，不引入上游 API Key 账号或多节点协调。 |

接口合同见[语音听写](api.md#语音听写)、[架构](architecture.md)和后端协议规范。

## 验证

在指定的隔离测试机上使用离线依赖、单线程测试和合成数据。`openai/mod` 与 `openai/live`
夹具提供鉴权快照及上传检查，官方 `group_permissions` 的拒绝用例落在本地 `openai/transcription`。
旧版仅加入 `denied_transcription_never_polls_the_upload` 和
`transcription_enforces_the_frozen_limit_with_or_without_content_length` 时，两项均失败：
禁用分组仍轮询正文，声明超限的请求到达模拟执行器。移植后两项均通过。

构建使用 `cargo test --offline --locked -j1`，测试均指定 `--test-threads=1`。
初次 API 定向回归 90 项通过。受测试机内存压力影响，先后中止四包组合中的 OpenAI 测试编译和
三包组合中的 API 测试编译。两次中止均不计为通过，回收临时产物后分批验证，重叠用例不累加。

### OpenAI

```text
-p provider-openai --no-fail-fast --lib --test main --
transcription billing:: fast_mode:: provider::media provider::live image_endpoint standalone_search
account_proxy client_account_correlation_is_stable connection_budget transport::egress::
provider::contract::compact provider::contract::privacy provider::contract::raw_identity
provider::contract::precommit provider::contract::correlation provider::contract::cache_diagnostics
```

库测试 44 项、集成测试 137 项均通过。首次外层临时脚本在远端测试结束后报错，核对远端两项统计，
使用相同二进制以 `transcription billing::calculate` 复验，21 项库测试和 9 项集成测试通过，命令正常退出。

- `transcription_sends_audio_before_the_client_finishes_and_appends_late_language` 用回环 HTTP
  接收首块后才放行尾部，检查分块传输、完整音频与后置语言。
- `streaming_transcription_keeps_the_account_proxy_and_does_not_replay_a_503` 让模拟业务代理返回 503，
  代理收到一次完整音频，直连端未收到请求，Provider 返回禁止重试的错误。
- `transcription_releases_unfinished_uploads_on_cancel_timeout_or_premature_success` 验证取消、超时及
  提前成功时释放挂起的流，区分 `Cancelled`、`Timeout` 和 `Protocol`。
- `transcription_preserves_late_client_errors_and_prohibits_retry` 验证尾部超限保留错误码和发送状态。
  另覆盖账号选择、听写独立授权、免费和未知套餐、请求画像、隐私及无模型用量的响应。

### 网关与 Core

三包组合为 `-p gateway-core -p gateway-api -p codex-proxy-rs --no-fail-fast --test main`。
核对编译依赖清单后，在相同离线容器中直接运行已生成的网关和 Core 测试程序，筛选如下：

```text
operation::provider_http engine::retry engine::coordinator::prohibited connection_recovery_never_replays
connection_recovery_releases_lease deadline_before_first_event account::selection metering::
group_features_use_enabled_groups feature_filter_keeps architecture:: app_tree_matches
workspace_production_files bootstrap_owns cargo_library_root
```

网关 18 项、Core 51 项通过。`streaming_http_cannot_be_read_or_replaced_as_a_complete_body`
验证不可读取或替换流式正文，改写上下文仍保留同一消费权。另验证禁止重放、连接恢复、
取消与截止时间、分组授权、计量、工作区依赖关系和生产模块边界。

### API

```text
-p gateway-api --no-fail-fast --test main --
transcription openai::live openai::images openai::search openai::compact openai::video openai::error
openai::responses::http:: openai::responses::websocket::capture openai::responses::request::
oversized decompressed_body chat_enters_execution dropping_chat_body architecture::
```

首轮 169 项通过，`source_tree_should_match_frozen_machine_manifest` 和
`test_tree_should_match_frozen_rust_mirror` 失败。核对上次修改清单以来的文件变更，确认第 30 轮
已在路由和测试树注册听写，但 `gateway-api/tests/architecture.rs` 漏列 `src/openai/transcription.rs`
和 `tests/openai/transcription.rs`。仅补登记两个路径，仍对完整文件列表做相等比较。

相同筛选复跑 171 项全部通过，其中听写入口 10 项。`transcription_validates_fields_after_audio_during_execution`
验证在下一块到达前已开始执行，并正确处理文件后的语言和文本格式。结束边界后超限、精确等于上限、
跨块重复文件、无效成功正文和静音均有覆盖。尾部超限在解析流中检查，晚到的 400、413 通过
`transcription_reports_late_client_errors_before_response_commit` 在模拟会话中独立验证。
另覆盖 Responses HTTP 解压与交付、WebSocket 采集、Chat 取消、Live、图片、视频、搜索和 compact。

最终五组为 44、137、18、51、171 项，合计 421 项通过。验证副本中的后端、前端源码、示例配置和
版本文件按内容与工作区核对一致。未跑全工作区、浏览器、真实上游或生产流量验证；回环传输和
API 模拟执行器分层测试，不代表真实账号端到端验收。本轮未执行发布或部署。

## 两轮联合复查

以下是对第 30 轮单机适配的后续修正，不是 `33286df` 的听写改动。每项先在隔离环境用
新增用例复现旧行为，再用相同输入复测。以上 421 项是听写接入时的记录，不计入本次复测。

| 路径 | 旧行为与修复边界 |
| --- | --- |
| `gateway-store/bundle`、`postgres/observability/query_budget`、`execution`、`ops_events` | 后台总额大于一时给串行写入队列留一个名额，只有一个时按序共用。首次复查误将名额等待排除在取连接时限之外，已按下文更正。业务连接预留、费用公式和禁止重放提交状态不明的 SQL 均不变。 |
| `postgres/execution_buffer` | 关停时等待中的写入原本不受排空时限约束。现在在途写入和后续项共用两秒，继续原操作，不重复提交。超时项计入丢弃统计。队列满、数据库不可用或强制退出仍可能丢失内存中的记录。 |
| `gateway-core/engine/execution`、`routing/snapshot`、`policy`、`account/scope` | 排队期间别组配置发布导致 Key 误报 503。现在按当前 Key 逐组比对授权、账号和相关班表，仍检查有效期、限额与账号移出。即使权限并集未变，两个授权组互换权限也不放行。 |
| `providers/openai/credential/selector/capacity_wait` | 质量检查收到有明确重试时间的限频结果后过早重查。按 Redis 返回的间隔等待，保留取消和总截止时间，唤醒后重新核验固定账号。不占业务等待队列，不改变业务限频。 |
| `frontend/views/usage/composables/useUsageRecordsTable` | 单独刷新明细曾推进诊断翻页与图表切换的时间范围。现在只有整页查询更新分析范围；成功刷新明细只推进明细分页范围。 |

### 复测结果

旧版分别复现：占用唯一名额 350 毫秒时写入按配置的 150 毫秒超时、别组改动令等待中的 Key 失效、
收到 300 毫秒限频提示后不足 100 毫秒就结束检测、跨日刷新明细导致分析范围漂移。
另以暂停的测试时钟复现关停时等待中的写入超过排空时限。

修复版在指定的六核测试机分包离线运行。首次合包编译因资源不足中止，不计为通过。
最终按测试主进程去重，共 830 项通过：

- `gateway-core --test main` 全部 680 项。
- `gateway-store --test main` 76 项，使用隔离的 PostgreSQL 和 Redis，筛选 `postgres::query_budget`、
  `postgres::execution::`、`execution_buffer`、`cumulative_cost`、`backup::pg_dump`、
  `redis::capacity_wait::account_rpm` 和 `redis::client_admission::`。备份测试的子进程不重复计数。
- `provider-openai --test main` 中 `provider::contract::scheduling::` 和 `transcription` 共 31 项。
  固定账号限频用例验证等待、取消和中途停用；真实 Redis 的返回值在 Store 层另测。
- `frontend/tests/usage-*.test.mjs` 六个文件 43 项，含跨日刷新后的诊断翻页与费用、性能指标切换。

另在断网 Chromium 运行 `usage-key-model` 和 `usage-metric-cards`，1440、390 和 320 像素均通过。
诊断用例曾在 390 像素下等待金额提示框超时；修改测试使表格滚动到位后再点击，
保留完整金额和 Escape 断言，未修改通用弹窗。变更文件的 rustfmt、ESLint 及两轮差异检查通过。
受测源码按内容与工作区核对一致。未重跑所有包、接入真实上游或验证生产流量。

### 单机预算保护复核

以本地 `87e5332a8` 对照官方 `33286df`，两处规则已存在于 `eecf2e6`（#982），均适用于单机。
此前的 830 项是当时的结果，不是本次更正的验证。

- **本地扩大了保护范围。** 官方 `client_budgets/store::check_budget` 只对读取启用共享恢复。
  本地 `BufferedClientBudgetStore` 原来把开窗也包在里面，锁住 A 后重试时 B 被误拒。
  现在 `PgClientBudgetStore::admit_with_pending` 保护快照查询，`open_windows` 仅用剩余时间。
  `a_locked_budget_window_does_not_block_other_keys_after_timeout` 检查两步共用 1 秒、B 可用和 A 解锁恢复；
  `stalled_budget_read_has_a_total_admission_deadline` 保留整表阻塞、独占探测、取消与恢复的反例。
- **本地误取消了等待上限。** 官方 `observability/query_budget::connection` 要求等待名额和取连接共用一次时限。
  本地请求与运维写入通过 `request_connection` 复用后台 `checkout`，不再无限等待名额或重启时限。
  `request_writes_share_one_deadline_for_slot_and_connection` 检查两类写入超时、剩余时间和恢复。
  `request_cost_is_recorded_once_when_the_only_slot_returns_before_deadline` 设 1 秒时限，仍等待 350 毫秒，
  保留金额与次数断言。超时写入会记失败，终态缺失可能影响账号累计消费；独立的 Key 费用结算不变。
  本地保留串行写入及总额内的写入预留，不引入官方并行写入通道或多节点对账。

上述四项在修正前有两项失败：B 被拒、配置 1 秒的写入等待超过 1.5 秒仍未返回。
整表保护和期限内记账两项通过。修正后在指定六核隔离环境使用临时 PostgreSQL 和 Redis，
`gateway-store --test main` 定向 130 项全部通过，含上述四项、准入恢复、预算窗口与结算、
观测读写、关停、累计消费、统计、清理及备份进程模拟。按主测试进程计数，不重复计入子进程。
变更 Rust 文件格式和该包库及集成测试的 Clippy 通过，后端测试副本按内容核对一致。
未执行全工作区测试、生产流量验证或部署。
