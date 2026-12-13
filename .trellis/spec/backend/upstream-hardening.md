# Selective Upstream Hardening

## 1. Scope

Applies to the local adaptation of upstream #298, #291, #286, #287, #295,
the verified gaps in #297, #225 and #224, and the approved non-plugin
v3.24.1 changes pinned at `eea16f5275cc20c8893ee9b568301152f329089d`.
Preserve the local QX identity, finite concurrency, Redis wait ownership and transport policies.
This contract does not authorize production changes or wholesale upstream merges.

## 2. Signatures

- `RequestTuning.smart_scheduling: SmartSchedulingConfig` is frozen in the
  request plan and propagated to `AccountSelectionPolicy`.
- Runtime settings persist `requestTuning.smartScheduling` in the existing
  JSONB object; no schema migration is needed.
- `ResponseControl::activate` returns an `ActiveResponseInterrupt` owner.
  `interrupt(response_id)` targets only that live owner.
- `ResponseControl::bind` stores a weak reference to the existing upstream WS
  pump. `ResponseControlBinding::send` uses the captured connection; controls
  never select an account or start another execution.
- `ProviderModelCapabilities::with_catalog_accounts` restricts discovery
  visibility; the runtime snapshot carries the source map across cached
  catalog publication.
- `ProviderLeasePort::load_waiting_counts` reads existing Redis wait leases.

## 3. Contracts

Smart fields are `loadWeight`, `quotaWeight`, `healthWeight`, `latencyWeight`,
`resetWeight`, `queueWeight`, `preferHigherWeight` and `resetWindowWeights`. Defaults are
`1, 0.8, 1, 0.5, 0, 0, false`. Weights are finite, `0..=10`, in tenths,
with at least one positive value. Smart and Sticky share scores. Higher
account-weight switchback is opt-in; required/native/replay owners never
relax. Queue pressure is read only during fallback wait admission, without
advancing the round-robin cursor. `resetWindowWeights` contains `fiveHour`, `weekly`,
`monthly`, each finite `0..=10` in tenths; omission defaults all three to zero.
A supplied object must contain all three keys. All-zero window weights disable the
reset dimension and exclude its coefficient from near-best tolerance. For each
recognized account-wide period, keep the nearest future reset and score
`H / (H + remaining_seconds)`, with `H = period_seconds / 7`; monthly uses 30 days.
The weighted average denominator includes all configured periods even when missing.
Unknown, model-specific, missing and expired windows score zero. The separate
`quota_reset_priority` policy uses top-level `quotaResetWindowWeights`, independent
of Smart's three-field `ResetWindowWeights`. The top-level `QuotaResetConfig`
requires a JSON object with the same three coefficients plus integer `toleranceMinutes` (0..=1440).
Reject positional arrays, incomplete, null, unknown or invalid values and posted read-only defaults
with 422, even when another strategy is active. Never validate minutes as a weight.
Migration 0117 adds zero only where missing, retaining 0093 weights and advancing
both revisions. Keep defaults response-only and freeze configuration per plan.

After eligibility, affinity, weight tiers and capacity, zero minutes preserves
strict earliest-time or weighted ranking. Multiple positive weights always use
weighted ranking. Otherwise anchor the inclusive group at the earliest valid
future reset; do not chain adjacent times. Prefer highest `load + 0.8 * remaining`
using the actual limit, same-model recent requests (including wait refresh),
and the selected window fraction for recognized periods. Planned credits use weekly;
unclassified windows (all weights zero only) use the account-wide remaining fraction.
Unknown remaining fractions score 0.5.
Resolve ties by earlier reset, then utilization, last use and account ID. Missing
times cannot outscore a known time; with none, use the latter three tie breakers.
Check `quota_reset_priority`, `quota_selection_uses_the_current_planned_credit_deadline`,
`quota_selection_uses_overall_balance_only_for_unclassified_windows`,
`quota_reset_weights_upgrade_and_persist_through_runtime_snapshot`, API roundtrip,
frozen-plan and frontend settings tests before changing this contract.

The frontend renders these defaults below Smart/Sticky, without a master
switch, and provides a reset command. Clone nested defaults and saved values.
Missing/null overrides inherit defaults; invalid edits must not reach storage.
Downgrading to a strict older binary may require removing only the new
`smartScheduling` override after backing up runtime settings.

Disabled scheduling and credential health are independent. OAuth refresh and
revision-fenced health writes may update disabled accounts but cannot enable
them. Preserve quota/profile clocks and reject stale credential revisions.
Execution completion is clamped to `started_at` when the wall clock rolls back.

An immediate selection validates the full account snapshot before acquiring
a scheduling lease, then rechecks account facts after acquisition and before
claiming affinity. Retry snapshot conflicts at most three times, within the
initial candidate universe and frozen scope. Corrupt unpinned credentials
remain locally excluded, not account-health failures or snapshot retries.
All-busy snapshots and lease races without retry hints are capacity errors.

Account switching strips top-level `client_metadata.parent_response_id`;
nested opaque metadata stays intact. Ingress and Provider both reject downstream
`x-openai-account-routing-override`; deployment configuration remains authoritative.
Official v3.39.1 supersedes the earlier `x-openai-fedramp` rejection: it is a
business header and must survive both boundaries, including repeated values.

WS control messages retain their raw text. Unknown modes, unknown/retired IDs
and non-JSON controls go transparently to the existing socket, where upstream
owns validation. They must not start inference or bypass queued-create admission.
For `mode: discard_partial_items`, retain interruption intent only for IDs from
`response.created` actually delivered during the current logical execution.
Coalesce duplicates until the response ID or socket binding changes; a replay-safe
pre-output retry retargets retained intent to the newly delivered ID. Clear the
logical execution's intent on terminal/cancellation. Controls after terminal may
still reach the original socket without recreating a request. A continuation after
`response.incomplete` with reason `interrupted` remains valid. While processing controls,
pin the same `ExecutionSession::next_event` future: settlement is not
cancel-safe. Deferred create frames and incoming frames share one bounded
32-slot budget.

Only explicitly marked replaceable native HTTP SSE/WS preludes (`response.created`, empty
`response.in_progress` and protocol metadata) may precede recovery. Unknown
events, semantic output and terminal failures reach the replay barrier. A prelude
marker is not replay authorization: preserve provider replay proof, attempt limits,
hard continuation owners and the prohibition on `UpstreamSendState::Ambiguous`.
Native events are forwarded immediately regardless of saved prefetch bytes.
HTTP response commitment is distinct
from the monotonic business replay barrier.
Keep raw WS text separate from raw SSE; never infer success from opaque frames.
Filter protocol metadata headers in active, settlement and idle phases, retaining
business fields. Do not expose `codex.rate_limits` to downstream clients.

The physical WS handshake advertises `x-codex-websocket-max-message-bytes`.
After preparing the socket, compare the final UTF-8 frame length with that limit;
only strictly larger frames are rejected. Missing/invalid values impose no local
limit; zero rejects any nonempty create frame. There is no fixed threshold or
size hysteresis. The retired saved setting is read and discarded, not serialized.
Discard the socket and release its lease before fallback: new chains, persisted
continuations and external-unknown requests may use HTTP; exact connection-local
continuations return `ClientReplayRequired`, while warmup returns `MessageTooBig`
with `NotSent`. Preflight rejection consumes no WS failure budget. A new physical
connection reads its own limit. After successful oversized HTTP fallback, request
downstream reconnection only after its matching terminal was written and the input
queue is empty. The hint is transient, never persisted, and not restricted by UA.
HTTP `store:false` still requires full replay for downstream WS deltas. Existing
sent-frame 1009 recovery remains enforced. Retired Excel sessions must not continue on Codex.

## 4. Validation Matrix

### Atomic Failure Observations

- Read response observations attached to a failure batch before taking the
  current attempt or restoring a previous batch. Follow upstream `b8479b59`.
- Only observe diagnostics here; never consume metering or canonical facts
  ahead of the existing retry/terminal owners. Explicit error identity/status
  wins over observed fallback. Reset discarded observations before the next
  account and preserve transport compatibility checks.
- Test missing error ID/status fallback, explicit-value precedence, successful
  account isolation and retained terminal delivery without duplicate charges.
  No-active-attempt finalization must not fabricate a new account identity;
  previous attempt diagnostics remain in its intermediate failure record.

### v3.29.6 建连恢复

- WS origin breaker 只统计真实 opening 结果；前台快速回退不是建连失败。
  用代次隔离过期结果，同一 closed 代成功不能作废其他尚未完成的 opening。
  保留 NewCPR 动态 RequestTuningHandle。
- NotSent 建连失败先恢复原账号；允许换号时为其后续账号预留一次 opening 和半个剩余窗口。
  沿用现有换号上限、路由次数、required owner、身份剥离和已发送水位线。
- 无可选账号时消费兜底状态并回到原账号，跨 Provider 必须清除旧账号兜底。
  不把本地恢复预算解释为上游 429 冷却或新的生成超时。
- 测试包括零换号配置、固定账号、原生续接、Sent/Ambiguous/禁止重试，以及慢 WS 成功复用。

### v3.28.0 Adaptation

Client-turn failure markers are scoped by client key, thread and turn. Keep
the 300-second TTL, 100ms per-operation budget and atomic compare-delete.
Only RetryThenReturnError transient retries are suppressed; never convert
this into account cooldown, client rejection or a transport-recovery limit.
Preserve capture factories when installing the retry port, in either order.

Freeze `requestTuning.maxSameAccountRetries` per request (default 3, integer
0–31, excluding the initial attempt). Count transient retries per account across
both exhaustion policies. Overload/capacity may rotate, ordinary server errors
return the last failure. Do not share this counter with connection openings,
WS transport recovery or credential recovery. Preserve old clients' omitted or
null override under the settings revision lock; an explicit zero is not omission.
Count only actual fault switches, not eligibility reselections. Keep NewCPR's
separate `maxAccountSwitches` and `maxRequestAttempts` limits.

Group image policy is a frozen client-scope policy. Any bound group's denial
applies even when the group is disabled for selection. Image input is not image
generation. Missing update fields preserve the saved value.

Diagnostics export is an authenticated read of saved evidence, redacted only
at export. Keep ordinary detail views and request forwarding unchanged. Status
filters must be identical across list/count/minute-page queries and preserve
quality-check isolation without filtering summary/cost queries.

Initial concurrency changes apply only to fresh installations detected under
the migration lock. Configuration revisions cannot reliably identify a fresh
install because historical migrations also increment revisions. Existing
databases, including manually configured defaults, must retain their values.

| Condition | Required result |
| --- | --- |
| Wrong/retired response ID, unknown mode or opaque control | Forward unchanged on the existing socket; upstream validation; no extra admission |
| Duplicate valid active interrupt | At most one control per response ID/socket binding |
| Replay-safe pre-output retry changes response ID/socket | Retained interrupt follows the newly delivered ID once |
| Semantic/unknown output, terminal failure or ambiguous send | No recovery justified by a replaceable prelude |
| Smart weights invalid/all zero | Reject save; preserve old settings |
| Switchback off | Original preferred account remains preferred |
| Switchback on with hard owner | Original owner remains mandatory |
| Repeated snapshot conflict | Bounded infrastructure failure, no lease reservation |
| Snapshot only saturated | Capacity unavailable, not missing credentials |
| Model discovered only outside the frozen account scope | Hide from public catalog, do not turn discovery into inference authorization |
| Disabled OAuth refresh | Update credentials/health, preserve disabled state |
| Clock rollback | Complete once, never leave a request running |

## 5. Good / Base / Bad Cases

- Good: interrupt the current response, consume its terminal, then continue
  on the same account/socket.
- Base: old settings with no Smart override retain previous scoring and
  preferred-account behavior.
- Bad: introduce a second queue, use live weights mid-request, retry an
  ambiguous send, or permit a model merely because a different account
  discovered it.

## 6. Required Tests

- Core: weight validation/default equivalence, score tolerance scaling,
  reset times, frozen plans and discovery scope.
- Provider: original-socket interruption and continuation, oversized HTTP
  seed followed by rejected delta, disabled refresh, bounded snapshot races,
  finite capacity and both Smart selection paths.
- API: control frames must not recreate the pending execution future;
  queued creates, overload, disconnect and settlement still work. Cover duplicate
  active interrupts, retired IDs, transparent unknown/non-JSON controls, retry
  retargeting, raw business messages and all metadata-delivery phases over real WS.
- Core/Provider: retain the existing ambiguous-send regression without weakening
  it; prove semantic and unknown output block recovery after a replaceable prelude.
- Store: real isolated PostgreSQL credential CAS/clocks and finalization;
  real Redis password authentication and a named ACL user with default disabled.
- UI: save/reload/reset and responsive controls with all API/upstream traffic
  blocked in the standalone fixture.
- Full-size transport fixtures share a test-only lock without relaxing payload
  sizes or deadlines. Resume paused Tokio time before waiting on real TCP so
  automatic virtual-time advancement cannot win the I/O timeout race.

## 7. Wrong vs Correct

Wrong: recreate `next_event()` for each interrupt/control frame.

Correct: pin it once and process controls alongside that future until it
resolves, preserving exactly-once settlement and response ownership.

Wrong: reset the interrupt's sent flag on every duplicate, or let a prelude
marker authorize retry of an ambiguous send.

Correct: reset only when the delivered response ID/socket binding changes;
check send certainty and explicit replay proof independently of the prelude.

Wrong: acquire capacity before verifying a stale account snapshot.

Correct: verify first, then reserve once; bounded re-read must not consume
the request interval or replace a hard continuation owner.

## 8. Timing, Reads And Resource Ownership

- `ResponseEventSignals.output_start` is an observation boundary, not delivery
  permission. Merge it in `CodexCanonicalDecoder` before passing it to Provider
  observation. Keep semantic, reasoning and text boundaries independent. Test
  structural-only frames through both real HTTP/SSE and WS, including a delayed
  request origin and subsequent content. A protocol-only unit test is insufficient.
- Usage-row throughput prefers the completed upstream duration. Only the list may
  fall back to total request time with an explicit approximation marker; upstream
  performance aggregates exclude that estimate. Absent TTFT does not hide throughput.
- Dashboard counts and capacity share one minimal account-facts snapshot. Reuse
  the existing status resolver, including disabled-account priority. Bounded
  Redis reads (128 per batch) preserve every result and order; they are not a
  model-request concurrency limit. Synthetic account IDs must use `acct_`.
- HTTP drain keeps writer workers and managed egress alive. After drain, close
  Core admission, cancel registered executions and wait for pending admissions,
  sessions and detached finalization before closing writer queues. Limit this
  handoff to min(2 seconds, half the worker budget), then stop/join workers
  with the remaining budget and stop egress. Dropping the host or its
  shutdown future must cancel/abort owned tasks, including handles already moved
  into a join loop. Use isolated child processes for global logging/signal tests.
- The downstream WS read/write futures belong to one managed pump task. Blocked
  writes cannot hide cancellation or Close; tungstenite owns automatic Pong and
  Close acknowledgements. Preserve heartbeat, queue sizes, delivery acknowledgements
  and active-response expiry behavior. Verify single Pong and Close over real TCP.
- Backup export creates its private partial file before spawning, owns process
  cancellation through both stdout copy and child wait, and removes only the
  partial file on drop. Completed files stay available for recovery. Multipart
  SDK futures are owned by the upload future, never detached workers; cancellation
  drops part retries before remote abort. Recovered completion also cleans staging.
- Reset-card mutex entries live while an active consumer or waiter owns them.
  Release the final strong reference under the map mutex before removing its
  dead weak entry; otherwise concurrent drops can leak indexes or split locks.
- Empty budget windows (`end <= start`) expose zero current usage and no reset
  timestamp. Do not change settlement, historical ledger or reset locking.
