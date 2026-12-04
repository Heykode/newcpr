# 官方 v3.61.1-rc.6 原生接入差异账

## 固定范围

- 上次官方：`21cf139c968cd8a1600b51bde90692bf4ea0af03`。
- 本次官方：`b28eee6e182a19d6d52a4a0abdb537dc2352f54a`。
- NewCPR 基线：`bba0b09ef6c58c542b9670f15fec2da37920a51d`，实施分支 `codex/upstream-v3611-rc6`。
- 官方增加五个提交，两端文件树净变化 11 个文件；无迁移、依赖锁、前端或子模块变化。
  业务增量为 `8d4b0496e20c249b312ba61ef7b311d28c5619bb` 与
  `6bf182677a718808c80b633d2bca224b2cc6cd4a`（PR #849）；其余为 rc.5/rc.6 发行元数据。
- 保留 NewCPR 3.61.2 版本和发行源。实施后经用户授权，将上一批 rc.4 适配与本批修复一起
  提交、推送并合并主线；标签和部署不在此次授权范围。本地基线不是生产部署声明。

## 行为与实际接入

| 项目 | 官方规则与归因 | 本地调用路径及必要差异 | 验证 |
| --- | --- | --- | --- |
| Codex 显式 none | 所选账号的实际上游模型目录含 low 且不含 none，才替换顶层与 input.configuration_update 的显式字符串 none。官方后续修复，上次固定基线没有此规则。 | Responses 提前编码保留 → selector 取得 lease；Chat 在选号后转 Responses → provider 最终 OAuth 请求副本 → normalize_none_effort → catalog.should_replace_none_with_low。按账号/revision/plan 查已有快照，首次遇到 none 才读取，一次请求共用同一判断；无网络发现。 | 官方四组能力矩阵及本地 HTTP/WS、Chat、缺目录、账号隔离、重登修订、显式白名单目录外模型出站回归通过。 |
| 本地 minimal 别名 | 已批准的 minimal→none 是本地差异，不属于本次官方新增。 | 新 none 规则先执行，再执行既有 normalize_minimal_effort，避免 minimal 连锁变 low。保留不可变入站、选号输入和 minimal 的 requested/effective 摘要。Core 换号从原请求重新进入，使用新账号目录。 | minimal/带空白 minimal 的出站和 requested/effective 摘要通过；真实 Core 429 换号后第二次出站恢复按新账号目录判断。 |
| AGY 同名工具 | 同名并行调用和结果数量相等且全部缺 ID 时按各自出现顺序配对。官方 PR #849 扩展原先只接受唯一工具名的规则，不是本地上次漏合。 | 原样移植 transport/tool_ids.rs；client.generate 在 Claude 原生 JSON/Stream 路径执行。唯一工具名保留一侧已有 ID；重复同名混 ID、数量不等、冲突及畸形不猜测。JSON 局部插入保留业务原字节。 | 官方四项实际 JSON/SSE 传输用例通过；AGY 全套 152 项通过，实现和工具 ID 测试与固定官方字节一致。 |

错误边界继续由现有 Provider/传输处理：目录缺失或读取失败不新增请求错误，不猜测能力；
不匹配账号/修订/型号、不含 low 或支持 none 都不替换。AGY 不可关联历史保持原样交由上游判断，
不新增拒绝或恢复分支。账号身份、出口、调度、请求并发、每账号 WS opening 与回收均未改动。

## 11 个官方文件核销

以下路径相对仓库根目录。

| 官方文件 | 处理及本地落点 |
| --- | --- |
| `backend/crates/providers/antigravity/src/transport/tool_ids.rs` | 原样移植同名分组、稳定配对、碰撞避让。 |
| `backend/crates/providers/antigravity/tests/transport/tool_ids.rs` | 原样移植四项官方实际传输正反例。 |
| `backend/crates/providers/openai/src/compat/request.rs` | 拆出官方 effort 子规则为 normalize_none_effort；账号无关的默认字段归一不重复执行。 |
| `backend/crates/providers/openai/src/credential/catalog/mod.rs` | 原样接入 should_replace_none_with_low，复用本地 account_model 的 scope。 |
| `backend/crates/providers/openai/src/provider/mod.rs` | 在已取得 lease 的最终 OAuth 路径接入，先于本地 minimal 别名。 |
| `backend/crates/providers/openai/src/transport/request.rs` | 本地为 transport/request/mod.rs；已核对所有编码调用。预编码及观测仍无账号，不修改其签名或执行目录归一；实际发送由上一行覆盖，避免提前判断或重复归一。 |
| `backend/crates/providers/openai/tests/provider/contract/mod.rs` | 注册 reasoning_effort 测试模块，复用既有 Provider/目录服务夹具。 |
| `backend/crates/providers/openai/tests/provider/contract/passthrough.rs` | 官方四组能力矩阵的 OAuth HTTP/WS 用例适配至 reasoning_effort；额外覆盖本地 Chat/minimal、缺目录/账号隔离、重登、显式白名单目录外模型和 selection_retry 的真实 Core 换号。排除 API Key 凭据分支。 |
| `docs/api.md` | 同步两项公开行为，替换旧唯一工具名规则。 |
| `release/notes.md` | 功能内容记录于本账；不覆盖本地发行说明，标签说明待发布授权。 |
| `release/version.yaml` | 排除官方版本号和 published 索引，保留本地版本和发行合同。 |

本地同时更新 compat 模块导出、协议/目录/原生平台规范，清除与新行为冲突的当前条款。
没有新增插件产品代码；OAuth 公共修复已拆接，不引入上游 API Key 账号。
Antigravity 为已纳入平台；没有恢复 Excel/BPS/托管 State。

## 验证与边界

全部编译、格式化、测试、Clippy 与隐私检查在用户指定的 OVH 验证主机执行。
旧实现已在实际出站复现 Codex 应改 low 仍发 none，以及 AGY 同名并行缺 ID；修复后相应用例通过。

- OpenAI 全套 1413 项通过，包含原有 minimal、身份、账号/模型资格、续接、连接复用、每账号 opening 与空闲回收。
- 最终专项 7 项通过：官方能力矩阵及六个本地接入边界；HTTP/WS 实际出站覆盖，Core 429 换号用例使用 HTTP。
- AGY 全套 152 项通过；无新增错误映射或重试逻辑。
- 最终格式与两 Provider 的全部 target/feature Clippy 检查通过；架构 14 项、公共协议 208 项通过。
- 最终待提交快照执行全树隐私扫描，并核对本地与 OVH 文件哈希；原始扫描和一致性证据单独保留在仓库外。

全套 OpenAI 后仅移除编译器自动解引用的多余借用、补充一个目录外模型负例并整理该测试夹具；
最终源码重新编译并通过上述 7 项专项。全部原始日志在仓库外保存，不混入公开源码。
测试为回环 HTTP/WS 和合成账号数据，不代表真实上游或生产负载验证。
不把官方 PR 中的作者实测当作 NewCPR 自己执行的验证。

发布前复查再次核对上述 11 项官方文件、最终 OAuth 出站和 Core 换号调用链、AGY 实际传输
调用及现行规范，未发现本次引入的新缺陷或漏接。复用同一源码的有效 OVH 验证证据；
精确暂存内容、完整待发布历史和发布说明另经发布隐私门禁检查。

上一批两个传输偶发用例、官方迟到 runningSummaryGeneration 竞态及既有底层依赖风险
均不属于本次两项修复的结论；本轮未修改相关传输库或恢复逻辑。
