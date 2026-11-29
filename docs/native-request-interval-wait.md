# 原生平台请求间隔等待修复

## 基线与归因

- 本地修复基线：`46de609b6f55af8ea58c00754295a55c6f578e6b`。
- 既有官方合并基线：`fbf1aa1d9be212c2867143508e6124d8975461e2`。
- 已核对的后续官方版本：`95a89e9010fc0d8dc3f722bba1ade55d5a6e8045`。

请求间隔是本地增加的限制，上述官方实现没有相同的间隔准入规则。本地 AGY 接入时
复用了仅接受并发不足的等待筛选，没有接齐这一限制；xAI 使用相同 helper，亦受影响。
因此这是本地接入缺口，不能归因于 Google 限流或声称官方也有同一问题。

账号还有并发空位，但前一次请求启动后间隔未到时，普通选择排除该账号，旧等待筛选
也排除该账号，最终返回未发送的 NoEligibleAccount。修复只补齐这种本地阻塞的等待。

## 运行路径与保留差异

| 层/入口 | 本次处理 | 保留的边界 |
| --- | --- | --- |
| Core `AccountSelector::wait_candidates` | 将 RequestInterval 纳入候选 | 普通选择仍拒绝提前发送；停用、额度、冷却、权限、模型限制照常排除 |
| Core `wait_for_capacity` / `CapacityWait` | 按选中队列账号的剩余间隔缩短队首重查 | 1ms 下限、100ms 上限；并发满仍 100ms；非队首晋升和 500ms 重查、排序、人数、共享截止不变 |
| Core `ProviderSessionAffinityState` | Preferred 临时分流保留主绑定 | Strict 仅间隔阻塞时仍可选其他 Ready 账号；并发满按既有严格等待；固定归属不放宽 |
| AGY `provider/selection.rs` | 既有 GenAI/Chat 生成与 CountTokens 入口直接使用修复后的公共等待 | 取消、凭据终检、共享预算、队列失败换号复用原实现；未新增生产分支 |
| xAI `credential/selector.rs` | 使用公共等待；取消即时打断等待；关闭队列时将合格但受阻账号归为容量不足 | 上游冷却仍独立分类，不等待、不伪造额度或健康状态 |
| Store 调度租约 | 不改生产实现，测试真实 Redis 原子间隔和执行计数 | 等待不占执行并发；同账号跨竞争者仍由原子租约决定准入 |
| Core Key 准入、OpenAI/Codex | 不改准入入口或 Provider 代码 | Key 的原等待方法仍使用默认 100ms；Codex 保留自己的 Redis 等待实现 |

队满/超时继续映射为 429 `concurrency_queue_full` / `concurrency_queue_timeout`；关闭等待时
容量不足仍为 503，保留各平台的容量错误提示。取消仍是 NotSent，不记录为上游失败。
开启既有队列失败换号时只做一次立即重选，未找到可用账号保留原队列错误；显式固定账号
不走该路径。间隔本身不构成可以跳过实际 Store 准入的许可。

## 验证边界

测试与编译使用用户指定的远程验证主机，合成账号、独立源码副本及隔离 Redis namespace。
修复前，AGY 的三个间隔用例和 xAI 的两个间隔用例均复现未入队失败。

Provider 用例覆盖 AGY GenAI/Chat 与 xAI 的连续五请求、排队关闭、队满、超时、取消回收、
CountTokens 等待、模型资格重查、Strict/Preferred/Relaxed 分流，以及队列失败换号对固定归属的保护。
Core 用例覆盖候选资格、短间隔唤醒与 FIFO；Store 用例直接使用真实 Redis，核对五次
原子准入至少间隔 50ms、执行计数为五及释放后归零。

Provider 测试使用内存端口；真实 Redis 测试覆盖 Core 选择/等待和 Store 租约组合，
不冒称完整线上 Provider 与 Redis 端到端测试。未发送真实付费上游请求或改动生产实例。
Responses 到 AGY 的协议边界、Google 返回的真实 429 及上游账户配额不在此次修复范围。

2026-11-29 远程验证结果：Core 主测试集 594 项、AGY 主测试集 120 项、xAI 主测试集
343 项通过；随后新增 CountTokens 用例，两平台最终 11 项间隔用例全部通过。真实 Redis 租约组 11 项
通过；Codex 凭据/调度合同 103 项及严格亲和恢复 13 项通过。Core 主测试集包含 Key
准入、并发队列及取消回收回归。修复前失败证据与完整运行日志保留在仓库外。

受影响四个 crate 的 `cargo clippy --all-targets -- -D warnings` 通过；格式化、差异空白检查
及最终内容的隐私扫描通过。验证源码逐文件 SHA-256 与本地候选内容一致。
