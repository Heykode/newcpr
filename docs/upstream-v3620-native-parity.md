# 官方 3.62.0 原生适配记录

## 固定范围

- 本地基础：`278d7e2a72728fefdb042422102f6b2d20686991`（PR #340）。
- 官方起点：`b28eee6e182a19d6d52a4a0abdb537dc2352f54a`（3.61.1-rc.6）。
- 官方终点：`b20b0e2013f1238cc1290e826ff8332e9bfbf2c7`（3.62.0 及发布流程修复）。
- 固定 compare 为 ahead 7、behind 0，32 个变化文件；未发生历史分叉。
- 本次集成范围为源码复查、提交和合并主线，源码发行版本仍为 3.61.2；标签、正式 Release 和部署单独处理。本地主线不代表当前生产版本。

## 实际接入与保留差异

| 官方变化 | 本地实际路径、错误边界与测试 |
| --- | --- |
| 精确图片型号计费 | `providers/openai/src/billing/catalog.rs` 增加两种 gpt-image-2.6 型号，`billing/images.rs` 的 IMAGE_MODELS 匹配及 modality rates 生成费用事件。`tests/provider/contract/mod.rs` 覆盖生成、编辑、计费在交付前产生及相近未知型号不猜价。价目不授予账号模型权限。 |
| Codex 历史项回传 | `transport/client_sse.rs` 在普通 HTTP 流式新链取得独占池化 WS 后，经 `coordinator.rs::prepare_http_history` 调用 `continuation.rs`；`exchange/reducer.rs` 观察完整输出。新 `history.rs` 区分输入/输出，按固定 Codex ResponseItem 及嵌套结构计算只读摘要；未知类型保留原值。仅出站副本裁剪，原请求供合法 HTTP 回退。 |
| 历史字段边界 | 统一缺省/null、reasoning 空 content 与 compaction 别名；上游采样字段和客户端内部分析字段忽略，客户端宿主工具结果及调用位置/名称/参数必须比较。arguments、schema、工具定义、annotations、logprobs 保留完整 JSON。夹具源自 Codex `2d42293d1d32079068f1e4ed8aa70fdbf146ec01` 的独立 serde 输出，回环测试检查实际出站增量与全量分支。 |
| 本地 WS 适配 | 保留 Client Key、会话、账号、出口和物理连接隔离；只保留上一响应 ID、项数与摘要，不缓存正文。请求并发、每账号 opening、建好/失败/取消释放、空闲回收和原生精确续接不改。既有 continuation/pool 回归继续覆盖。 |
| 下游 Client Key | `gateway-api/src/admin/client_keys.rs` 直接序列化 ClientKeyCursorData，删除 CursorWire，encode/decode 统一校验；未知字段、空 ID、排序与值不匹配仍拒绝。只调整下游管理分页，不增加上游 API Key 凭据产品。API 文档保留本地禁止密钥材料搜索的约束。 |
| 发布说明 | 官方 `.github/scripts/release-notes.rb` 接到本地 `release/release-notes.rb`。预检和正式准备共用生成器，公开且在历史内的 Release 决定基线，正式版包含中间 RC，补齐 PR/直接提交；版本与说明一同冻结，工作流直接读取标签正文。保留本地安装、跨大版本迁移、SBOM/签名与自定义仓库说明。 |
| 验证证据 | 本地 `release/verified_image.py` 继续拥有 CI 证明校验；直接 main 或同树 PR 复用分别报告实际受测 SHA 和 job URL。`backend-validation` 汇总状态并成为 publish 的必要依赖。不引入官方第二套 Ruby evidence owner，不删除前端、安全、签名、平台、镜像和恢复门禁。 |
| 插件专属 HTTP 超限 | 官方 `gateway-host/outbound::HttpBody` 的累计 32 MiB 拒绝状态只供插件 HTTP/WS hostcall 与插件分发使用，bootstrap 通过 plugin_http 装配。本地无该运行能力，Codex Provider 使用原生 transport/egress，故排除此模块及专用测试，不向原生流增加总响应上限。同提交的游标、公共测试与文档分别接入。 |

## 32 文件处理账

- `.agents/skills/cpr-release/references/operations.md`：规则适配到 `.trellis/spec/guides/upstream-integration-and-release.md`，不复制官方协作配置。
- `.agents/skills/cpr-release/references/preparation.md`：规则适配到 `.trellis/spec/guides/upstream-integration-and-release.md`，不复制官方协作配置。
- `.github/scripts/release-metadata.rb`：适配到本地 `release/` 同名脚本。
- `.github/scripts/release-notes.rb`：适配到本地 `release/` 同名脚本。
- `.github/scripts/release-quality.rb`：适配到 `release/verified_image.py`，保留本地严格证明解析。
- `.github/workflows/release.yml`：局部接入冻结正文和 backend-validation，保留本地所有其他门禁与资产路径。
- `CONTRIBUTING.md`：规则适配到 `.trellis/spec/guides/upstream-integration-and-release.md`，不复制官方协作配置。
- `backend/crates/gateway-api/src/admin/client_keys.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/gateway-api/tests/admin/client_keys.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/gateway-host/src/outbound/http.rs`：排除：插件专属 HttpBody 及其测试；调用关系见上表。
- `backend/crates/gateway-host/tests/outbound/http.rs`：排除：插件专属 HttpBody 及其测试；调用关系见上表。
- `backend/crates/gateway-protocol/tests/chat_completions/responses/request.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/gateway-protocol/tests/chat_completions/responses/response.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/src/billing/catalog.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/src/transport/websocket/continuation.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/src/transport/websocket/history.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/src/transport/websocket/mod.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/admin/provider.rs`：无需移植：仅重命名旧测试和错误说明，无新增断言或运行逻辑；本地没有该测试模块，不引入整套官方账号测试。
- `backend/crates/providers/openai/tests/credential/quota/bucket_warmup.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/credential/quota/slots.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/provider/contract/mod.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/transport/websocket/history.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/transport/websocket/history_items.json`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/openai/tests/transport/websocket/mod.rs`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `backend/crates/providers/xai/tests/admin/provider.rs`：无需移植：仅重命名旧测试和错误说明，无新增断言或运行逻辑；本地没有该测试模块，不引入整套官方账号测试。
- `backend/migrations/README.md`：按本地实际合同就地更新，不复制插件/上游 API Key 段落；AGY 原生职责保留。
- `docs/api.md`：按本地实际合同就地更新，不复制插件/上游 API Key 段落；AGY 原生职责保留。
- `docs/architecture.md`：按本地实际合同就地更新，不复制插件/上游 API Key 段落；AGY 原生职责保留。
- `docs/development.md`：公共测试服务准备与早退边界接入 `backend/migrations/README.md` 和现行 Trellis 指南；本地没有该开发文档，不增加插件/API Key 调试指引。
- `release/notes.md`：记录官方版本基线；不覆盖本地 published 通道，不在普通集成阶段推进版本或发布说明。
- `release/publish`：合入该项；本地 API/测试结构差异按既有入口适配，不覆盖本地特有回归。
- `release/version.yaml`：记录官方版本基线；不覆盖本地 published 通道，不在普通集成阶段推进版本或发布说明。

## 验证记录

全部在用户指定的隔离验证主机执行。原始日志不入库；源代码核对、模拟测试和线上行为分别报告。

- 旧实现：5 项回归中 2 项按预期失败，分别为新图片型号缺少费用事实、等价 Codex 回传未发送增量；3 个负例通过。
- 新实现：上述 5 项全部通过，实际捕获出站 previous_response_id/input。
- 受影响整组：API 696 项、协议 208 项、OpenAI Provider 1535 项（单元 118、集成 1417），合计 2439 项通过，无失败或忽略。
- 真实隔离 PostgreSQL 的 Client Key 查询、排序、分页、有效期和更新回归 15 项通过。连接信息与隔离测试容器的映射先核对；设置 CI 要求防止未配置服务提前返回。不声称执行了全套 Store/Redis 测试。
- App 架构检查 14 项通过；workspace 全目标/全特性编译、Clippy（`-D warnings`）和 Rustfmt 检查通过。
- 发布工具 Ruby 回归 45 项、只读预检/实际临时仓库发布脚本及 Python 回归 77 项通过；工作流 actionlint 通过。所有 Git 写操作只发生于测试临时仓库，无真实发布。
- 初次发行 Python 测试容器缺少 GNU realpath，7 项缓存脚本用例因此失败；改在验证主机的标准 Linux 工具环境执行后 77 项全部通过，未修改业务代码或放宽断言。
- 首次格式检查发现测试模块顺序不符，调整后通过。
- 2553 个受审文件与验证副本 SHA-256 一致；完整候选树隐私检查通过。最终验证记录写入后重新核对快照。

未执行真实付费上游、生产流量压测、正式 Release 或部署；不把回环通过称为生产性能保证。
