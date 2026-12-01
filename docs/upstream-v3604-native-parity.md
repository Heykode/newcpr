# v3.60.4 测试与版本同步记录

## 固定范围

- 官方 `fa187c503144d9fa5fec4f69d3a43feaafd98a80` → `294e9c8bd87a4dff5736bf4bf783b70b8db89f7d`，4 个提交、4 个文件，线性增量。
- 本地起点为 `origin/main` 的 `26d9c7eef02d35ddc2777c25b202e0ca845c3b27`；此提交已包含上轮功能和配置快照测试修复。
- UI 子模块保持 `5f38c8bacd53e4669c0cfa57b961c8d97085ff9f`，插件子模块未变化。本次官方增量没有新增生产源码、依赖或数据库迁移。
- 合入及复查阶段未读取或切换生产实例。源码基线不代表当前线上版本，部署须另行核对。

## 发布前主线整合

合入及复查改动保存为 `e102d06159` 后，同步发布前主线
`f1c581777b5a26d175df6f63a71f6dac0e33113b`。自动合并无冲突，保留主线已合入的
Gemini 工具 Schema 缺失类型兼容修复、与签名处理共存的回归及 Live 测试夹具修正；
这些属于既有主线改动，不计为上述四个官方提交的新增内容。详情见
[Gemini 工具参数兼容记录](gemini-tool-schema-compatibility.md)。

最终候选相对该发布前主线仍只有本记录列出的五个文件差异，生产源码、依赖及迁移
完全一致。下表保留合入与复查阶段的隔离验证证据；整合后的最终提交须通过仓库 CI
和 Security Scan，并由统一部署入口验证对应镜像，不能直接复用整合前的源码清单。

## 提交、文件与实际处理

| 官方提交 / 文件 | 本地落点与处理 | 归因与边界 |
| --- | --- | --- |
| `6bf109e7848a` / `backend/crates/gateway-store/tests/postgres/mod.rs` | 保留 `snapshot.rs` 的实际版本读取、递增与返回值断言；`runtime_settings.rs` 使用当前版本检查冲突和回滚 | 官方将测试库三种版本统一重置为 1，以解除旧断言对迁移累计版本的依赖。本地 `df117b7dafca` 已修复该类问题，且共用 `create_with_migrator` 覆盖不含新版列的历史 schema；不把重置 SQL 放进共用建库路径，不改变生产约束或迁移 |
| `c9fb2ac46536` / `backend/crates/providers/openai/tests/provider/contract/mod.rs`：驻留夹具 | 新增 `transport.rs::http_routing_settings_override_and_clear_stale_request_profile`；复用同文件 WS 握手及 `chat.rs` 的 HTTP Chat 回归 | 原有测试已显式设置驻留和路由；补齐原生 HTTP 的旧冻结画像覆盖/清空反例，确认当前设置优先于旧值，不恢复旧 us 默认 |
| 同上：客户端标记与正文 | 新增 `transport.rs::downstream_client_markers_preserve_instruction_content_with_empty_country`，经原生 OAuth Provider → HTTP 捕获完整正文 | 按官方保留字符串/分块 developer 消息、user 消息、instructions 和工具描述，携带下游标记时默认国家为 null。保留未知块字段；仅排除已有账号身份元数据，并检查唯一终态与无重试。官方上游 API Key 测试分支不引入 |
| `1b92c552b97e` / `release/notes.md`、`release/version.yaml` | 版本更新为 3.60.4，追加本仓库增量说明，保留历史说明；新增 `deploy/upgrades/v3.60.4.json` | 签名、帮助按钮、国家/驻留的生产实现已在上轮固定 SHA 中合入，不计为本轮新增功能。新升级计划仅将既有 0112 迁移的目标版本对齐至 3.60.4 |
| `294e9c8bd87a` / `release/version.yaml` | `published: {}` 保留 | 官方稳定及预发布通道对应官方已发布资产，不能复制为本仓库已发布状态 |

## 入口与保留差异

- 国家默认沿既有 Core 设置 → RequestAttemptContext → 原生 OAuth Provider → HTTP/WS 请求体传递。`reasoning_replay.rs` 已覆盖默认 null、跟随位置、自定义、透传的缺失/null及正文保留。
- 驻留和路由由当前请求设置传入既有 HTTP/WS 发送路径；显式值和清空的回归继续使用本地真实入口。本次新增测试不修改共享 helper 或错误映射。原生 HTTP 同时验证旧冻结画像含残留值时，显式新值覆盖和空值清除均生效。
- 数据库使用真实隔离 PostgreSQL 迁移和配置更新；保留实际迁移结果，不用统一版本重置隐藏升级副作用。历史 schema 的初始化入口继续可用。
- 从 3.60.2 升级的两端迁移树分别为 `a741e674eed63d7dd81bf3430451cabfc7c48884` 和 `b63fa6f4d8323aaa1019124f475d12e4202cf559`，仅增加 0112；从 3.60.3 升级迁移树相同，无需跨迁移计划。
- 没有插件实现或上游 API Key 账号的新增生产改动；混合测试仅拆取原生 Codex 分支，不恢复插件、Excel/BPS 或托管 State。请求并发、WS opening 名额、连接回收、账号身份和出口均无代码差异。

## 验证

验证在用户指定隔离主机执行；本地只编辑、静态核对和执行隐私检查。上述官方增量及复查修正没有修改生产实现，因此没有将新增测试通过描述为生产缺陷修复。

复查发现一处本地新增测试的适配错误：旧画像残留值最初写入快照顶层，本地解码实际读取 `selection`，因此先前通过的结果没有证明旧值覆盖/清空。在隔离主机加入解码断言后，原夹具以 `None != Some("stale-region")` 失败。现改用 `CodexWireProfileState` 的真实构造与序列化入口，保留解码后的驻留和路由残留值断言，再验证出站请求的新值覆盖及空值清除。只修正测试，生产请求实现未改；先前该场景的覆盖结论由修正后的重跑结果替代。

| 范围 | 实际命令 / 证据 | 结果 |
| --- | --- | --- |
| 原生 OpenAI | `cargo test -p provider-openai --locked --test main provider::contract::transport::`；`request_country_`；`chat_selected_oauth_converts_tools_and_keeps_actual_usage_and_public_model` | transport 5 项、国家策略 2 项、HTTP Chat 1 项全部通过；包含新增旧画像覆盖/清空及正文保留反例 |
| 复查补测 | 原夹具加入解码断言后单测失败；修正后重跑上述 transport 5 项、`cargo fmt --all -- --check` 和 `cargo clippy -p provider-openai --all-targets --all-features --locked -- -D warnings` | 失败确认是夹具没有携带旧值；修正后 5 项通过，格式及模块 Clippy 通过。其余未变范围复用此前验证，重复用例不累加计数 |
| 数据库 | `cargo test -p gateway-store --locked --test main postgres::snapshot::`；`postgres::runtime_settings::`，CI 模式下使用真实隔离 PostgreSQL | 快照 4 项、设置/迁移 34 项全部通过；无跳过 |
| 格式及编译 | `cargo fmt --all -- --check`；`cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`；App architecture | 新增测试两处格式差异经远程 rustfmt 修正，格式、全工作区 Clippy 及 14 项 App 架构回归全部通过 |
| 发布和升级 | `python3 -m unittest discover -s release/tests -p 'test_*.py' -v`；既有 ReleaseMetadata 校验版本/说明/平台及空发布状态；重算实际迁移 Git tree | 77 项通过；3.60.4 元数据有效；计划与实际迁移树一致。Git 对照确认 3.60.2 → 本地起点仅新增 0112 及冻结清单 |
| 源码一致性 | 合入及复查阶段的本地与远程 SHA-256 清单 | 复查修正后重新核对 2,276 个前后端、发布及部署文件，SHA-256 一致；相对前次已验证清单仅上述测试文件变化。此清单对应发布前主线整合之前的源码，不作为最终整合提交的镜像证据 |
| 隐私 | 仓库外临时 index 生成候选 tree，执行 `tools/privacy/check.py tree` | 初次及最终候选树检查均通过；最后仅补记此结果并单独扫描文档。真实 index 未暂存；提交时仍须检查 exact staged 和完整发布历史 |
- 上述隔离验证不使用真实上游账号，不执行生产流量或负载压测。用户随后单独授权提交、推送、合并、标签及免备份部署；发布和部署结果以对应 GitHub 检查及私有部署记录为准。
