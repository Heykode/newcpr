# Client Continuity Contracts

## Diagnostic Selection and Quota Evidence

- Production provider lists exclude disabled accounts. An explicit administrator
  diagnostic may recover only its pinned account through a direct repository
  read, followed by the existing provider/exclusion/lease checks. Ordinary
  required-account requests must not use that bypass. In-memory test stores
  must reproduce the production enabled-only list behavior.
- Diagnostic selection never enables an account. Preserve existing per-provider
  feedback rules; OpenAI diagnostic health updates are not equivalent to enabling.
- Same-window quota recovery requires two consecutive fresh observations of a
  known account-wide reset with known non-exhausted usage. Persist candidate
  evidence with the exhaustion fact and a microsecond observation watermark.
  Missing windows, unknown usage, renewed limits or mismatched reset interrupt
  evidence; old/duplicate/pre-exhaustion observations cannot advance it.
  New exhaustion invalidates prior evidence, and legacy documents need fresh
  evidence. Keep existing reset-advance recovery and credential/enabled state.

## 1. Scope / Trigger

Apply to OpenAI outbound identity, account import/rotation/deletion, IPv6 policy,
WebSocket pooling, and HTTP fallback. Preserve the unified protocol-specific TLS
policy, account selection, billing and downstream streaming/buffered delivery.

### Deployment Routing Headers (v3.33.0 Adaptation)

`openai.wire_profile.residency` and `account_routing_override` are optional
strings. An absent or null value omits its header; an explicit empty string
remains an explicit value. Preserve existing residency configuration and keep
the new override unset by default. Downstream callers cannot supply either
managed header. Custom UA parsing and artifact version refresh preserve both
deployment values without changing the selected account or its device identity.

HTTP and WS opening requests use the same frozen profile. New WS chains must
partition by these headers, including absent-versus-empty values. Exact
continuations retain the existing connection ownership rules; this configuration
does not replace sticky scheduling, account credentials or proxy selection.
Regression coverage lives in `providers/openai/tests/transport/profile_contract.rs`.

### Unified Profile Supersession (Migration 0018)

The approved unified profile supersedes the independent TLS/session choices and
no-ALPN policy documented historically below. Default, custom, automatic-version,
structured presets and explicit client identity passthrough do not select transport.
Only client identity headers may pass through, never account or installation identity. Native
reqwest HTTP advertises h2 then http/1.1; WS retains the original Rustls stack.
Remove the obsolete QX OpenSSL transport, not its applicable regression coverage.
The shared session projection owns both normal mapping and the explicit
Responses account-switch omission in section 17. Neither is a UA setting.
Scheduling, device persistence, seeds, exact continuations and replay boundaries
remain authoritative. Native reqwest retries are disabled explicitly.

Migration 0018 archives the exact previous row selection before canonicalizing
UA and dropping TLS/session columns. Saves leave `legacy_selection` untouched.
Pinned legacy QX defaults become explicit custom CLI UA; independent null UA
becomes auto-updating Default. Old mode commands are rejected, not silently
ignored. Rollback requires a schema-compatible restore as well as the old binary.
Custom Desktop controls its auxiliary Desktop surface; custom CLI retains the
default auxiliary Desktop snapshot for legacy consumers. Avatar requests use the current
global identity and preserve the complete CLI/custom UA; they must not synthesize
an incomplete Desktop UA. `verified` describes UA artifact selection,
not full handshake verification. CA remains additive and never selects a backend.

Tests must exercise actual H2/H1 negotiation, streamed delivery and pool reuse,
unchanged Rustls WS ClientHello, both UA grammars, strict certificate/proxy checks,
HTTP and WS identity projection, original-seed continuation, cross-Key/account
isolation and migration/backup persistence. Do not treat skipped DB tests as pass.
Native TLS fixtures need a distinct CA and signed server leaf so both macOS trust
evaluation and Linux OpenSSL exercise a valid chain, not platform-specific trust
of a self-signed leaf. Register each new migration in `.frozen-sha256` without
editing prior entries.

## 2. Signatures

### Structured UA Configuration (Migration 0082)

- Explicit `configuration` mode imports the pinned upstream selection/identity
  parsers and platform release verification. Never auto-convert existing
  default/custom/custom-auto-version strings or change production selections.
- Keep release observations and selected configuration under the same request
  snapshot lock. Restore verified caches before resolving saved selections at
  startup. Failed validation must not publish a partial identity.
- The existing artifact-cache port is scoped by ProviderKind only; platform
  channels use separate namespaced keys. Do not collide with legacy Desktop
  and CLI caches or change the generic cache contract for this feature.
- Preserve the legacy auxiliary Desktop snapshot for consumers that require it;
  avatar downloads preserve the selected CLI/custom request identity. Include the
  configuration document in quality recovery action fences and targeted
  UA audit fields. Business dumps include the entire table, including the new
  nullable column. Old binaries do not understand the new mode.
- Keep current UA version/system editors and legacy auto-version semantics;
  selecting the new preset is explicit. Latest/Fixed and release history lag
  belong to the new selection parser; do not claim that legacy auto selections
  have silently switched to platform-specific releases.

- `ProviderDeviceCodec`: provider-owned credential interpretation. Generic stores
  may replace the installation ID through this codec, not parse OAuth tokens.
- `provider_device_identities`: provider/user/workspace tuple and installation ID.
  Migration 0007 is independent of deletable account rows.
- `ProviderEgressStorePort`, `ProviderEgressConfig`, `CodexEgressRuntime`:
  migration 0008 stores policy, ordered sources, overrides and durable affinity.
- `GET/POST /api/admin/settings/openai-user-agent` and POST `/preview`:
  default/custom commands use migration 0009, not a replacement of all settings.
- IPv6 API signatures are documented in `docs/ipv6-egress-control-plane.md`.
- `RuntimeSnapshotPublisher::{refresh, publish_committed}` and the
  `runtime_snapshot` reconciliation worker publish account capacity alongside
  the immutable request snapshot.

## 3. Contracts

- `random_ipv6_*` wire values use one process-local round-robin cursor shared
  across accounts, rotating modes and provider services. Advance atomically in
  `CodexEgressRuntime::select`, not per account or client pool. Retain the last
  source across reloads, skip disabled/cooling sources and preserve all-cooling
  error behavior. Fixed/default modes and strict WS continuations do not advance
  it. Existing attempt pinning and safe HTTP fallback keep their source.
  This is not a distributed cursor or an exclusive in-flight IP lease.

- Account batch and template `egressMode` distinguishes omitted (preserve), null
  (inherit global), and the five existing EgressMode values. Old templates serialize
  without the field. Require OpenAI accounts for explicit changes; validate final
  proxy policy atomically after applying both settings, preserving historical
  affinity, credentials and fingerprint. Publish only after the transaction commits.
- Bulk/template IPv6 controls reuse the existing generation and affinity hooks, not
  the request hot path. Following the user-approved a5a844a adaptation, normal HTTP
  uses the pinned reqwest pool and TCP/H2 keepalive defaults: 90-second idle expiry,
  no per-host idle-count override, 15-second TCP keepalive and no periodic H2 PING.
  Source-bound IPv6 retains its separate 60-second/one-idle-connection pool and
  existing keepalive policy. These are idle connection policies, not request
  deadlines or account concurrency limits. Do not reset UA, account/profile cache
  keys, CA/TLS selection, proxy/source binding, native retry suppression, 15-second
  connect timeout or exact WebSocket owners when aligning HTTP defaults.

- Default and custom UA are explicit independent modes. A custom string equal to
  the current default is still custom. Verified release updates change only the
  default profile. Parsing custom text is not artifact or TLS verification.
- `custom-auto-version` is an explicit opt-in, preserving the original custom
  environment and persisted UA. Existing custom selections stay pinned. CLI/Exec
  uses the shared official npm release service, validating stable versions and
  matching platform dependencies without prereleases or version regression.
  A failed lookup retains the current profile. Update both CLI version positions;
  Desktop uses the verified bundled Core/Desktop tuple instead. Never substitute
  CLI release numbers into the Desktop application version. Freeze the resolved
  version with the existing request snapshot, including HTTP/WS fallback.
  Each process reconciles the shared CLI cache without a leader lease, so a
  local profile cannot remain stale behind another instance. CLI and platform
  release checks run at startup and one hour after each completed check. The
  former GitHub `rust-v` fetcher is retired; only its validated legacy cache is
  read during upgrade. Same-version cache renewal runs daily, retains the
  original verification time and uses the 30-day TTL. Failed writes do not
  advance the renewal cursor; Redis CAS and in-memory publication reject downgrades.
  Migration 0071 only expands the allowed mode; it does not rewrite existing
  selections. Old binaries cannot interpret the new mode once opted in.
- Desktop artifact scanning follows official CPR `d83d3eb8`: only the nested
  `/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex` binary is Core.
  The legacy `/Contents/Resources/codex` path and `codex-cli/bin/codex` launcher
  are not candidates. Keep unique-entry, range, size, deflate, Mach-O and version
  validation; appcast selects the artifact without an old-package fallback.
- OpenAI dashboard `attributes` reports the explicit selection as
  `版本策略: 固定自定义` or `版本策略: 跟随官方`, following the upstream convention.
  Its `release` still describes the default Desktop profile, not a custom UA.
  Show custom identity as active independently, retaining default-check errors
  in a separate diagnostic area. A release failure preserves both the previous
  valid default profile and the custom selection; it never disables scheduling.
- Freeze one effective profile for a prepared request and its permitted fallback.
  Do not mix a newly published version header with an older opening UA.
- The coordinator captures the optional provider-owned public profile once on
  first provider entry and shares it across all attempts, including account
  switches and HTTP fallback. New executions capture current settings again.
  Snapshot default and custom selections atomically, retaining the independent
  Desktop auxiliary profile for CLI UA. Never include authentication, cookies,
  installation IDs, connection owners or conversation state in this snapshot.
  Provider account rebinding and exact-continuation socket ownership remain
  authoritative; background account operations still use their own profile path.
- Device recovery requires complete provider/upstream user/upstream account
  identity. Never match by email or a newly generated local ID. Restore only
  device facts; preserve freshly supplied authentication material.
- Preserve valid active installation IDs. Ambiguous existing archives fail
  validation instead of silently changing devices. Deployment preflight must
  detect this condition before restarting production.
- Official `ad7ed6ba` adds the nonempty valid scoped installation header to
  authenticated Responses HTTP/WS, including configured upstreams. Guardian
  sampler does not synthesize this header. Model catalog, independent JSON/Images
  and Live endpoints do not emit it; downstream copies remain untrusted.
  Include installation identity in the hashed WS connection profile because
  opening headers are immutable. Keep durable identity and account/Key scoping.
- Account/import/delete and affinity mutations share transactions. Acquire the
  egress settings fence before device/account locks; preserve existing managed
  proxy/config revision lock order.
- Credential-only CAS reads the complete account/device archive binding in one
  snapshot, verifies the active installation and projects incoming credentials
  without the global device lock or an archive UPSERT. Lock and revalidate the
  account's revision, principal and credential before projection so deletion and
  recreation with a reused local ID cannot pass an old snapshot. Keep the final
  CAS and account/State retention unchanged. Missing bindings use the serialized binding
  path before acquiring any account row lock. Never escalate from an account row
  lock to the registry lock, repair a conflicting archive during ordinary refresh/import, or permit a
  binding mutation without advancing the account credential revision.
- Verify lock scope with real PostgreSQL: hold the registry/unrelated-account
  locks while a bound credential CAS completes, verify same-account conflicts,
  missing-archive lock order and rollback, and race CAS with import/delete.
  This removes demonstrated lock contention, not a measured upstream TTFT cost.
- No source pool means normal import still works. A historical fixed binding
  survives deletion, but only live accounts count as occupants when allocating
  vacant addresses. A missing historical address must not be silently replaced.
- `None` account mode inherits; `Some(Unchanged)` explicitly disables source-pool
  selection, not operating-system IPv6. Ordinary direct connections use the
  deployment's available network families.
  Active local IPv6 and an account proxy cannot coexist.
- Opt-in selection reads immutable runtime state, not PostgreSQL per frame.
  Publish only after commit; failed reload fences stale outbound state.
  Serialize the entire reload read/publication, including failures. Publication
  version checks alone cannot order a delayed success against a failure fence.
- Exact connection-local continuation keeps its original socket, source and
  profile across mode updates. Disabling its source or deleting its account is
  not permission to move that continuation elsewhere.
- Fresh/random policies never authorize post-payload replay. A safe pre-send
  fallback uses the selected account, IPv6 source and frozen profile.
- Explicit IPv6 source binding must never silently become IPv4. Ordinary
  `unchanged` direct HTTP and WS use the upstream dual-stack connector, without
  forcing IPv4 (official parity, 2026-10-30). Account proxies retain their own
  dual-stack dial and State probes retain their independent egress.
  HTTP and WS use their existing protocol-specific TLS/ALPN. This changes TCP
  address selection, not account scheduling, identity or continuation ownership.
  WS connector errors must retain the underlying I/O kind while redacting
  endpoint details, so pre-send failures keep their existing diagnosis.
- A local egress failure during a shared WebSocket opening remains a typed
  local error for every waiter; it must not become `SharedConnectFailed` or
  count against the origin breaker. After a committed policy reload, retire
  only idle/connecting slots whose live account or source is no longer valid.
  Busy slots finish their current response and are fenced from returning to the
  pool; a mode-only update must not retire an exact continuation owner.
- Do not persist tokens, cookies, session IDs or TLS session keys in device/IPv6
  archives. Do not add per-request body audits for this feature.
- Standalone image/search/compact body identity uses the selected lease,
  not a downstream installation alias. Scope only known account fields while
  preserving opaque business bytes; see `protocol-compatibility.md`.
  This does not add per-request identity storage, network probes or a second
  device-generation mechanism.
- Bound simultaneous Codex WebSocket openings per account across sessions, profiles,
  hosts and egress routes within the process. Read the effective limit from the
  live account snapshot. Missing accounts and expired or unpublished snapshots
  fail closed. A limit decrease applies to subsequent openings and preserves
  existing exact owners. Ordinary request admission has its own lease.
- An opening owns one account permit until handoff, failure or cancellation
  completes. A pending proxy wait takes no account opening permit. Physical
  proxy permits follow the underlying socket until destruction. Established
  idle sockets are reclaimed by timeout, age, disconnect, explicit retirement
  or proxy pressure. A new unrelated chain alone leaves them available for reuse.
- Keep the exact key reserved while a cancelled opening unwinds and while its
  socket closes. New same-key calls wait for ownership to end, and existing
  waiters retain the original local egress failure across repeated retirement.
  A different key can start a handshake as soon as an account permit is free.
  Retired continuations record a tombstone. A response already generating finishes
  before retirement. Keep physical close bounded.
- Capacity waits inherit request cancellation and the existing optional-HTTP
  decision deadline. Shared opening and request deadlines are combined without
  resetting or double-charging the wait budget. A disabled HTTP fallback must
  not be bypassed by the fast-path budget branch.
- The foreground decision deadline and origin opening health budget are
  different clocks. Queueing can shorten the remaining foreground wait without
  making a healthy short handshake an origin failure. Genuine slow openings
  and transport failures still count once, including after HTTP fallback.
- Snapshot availability during the 30-second grace period does not imply that
  suspension has cleared. Healthy same-revision reconciliation must recompile
  and publish before clearing suspension. Rejected older or conflicting
  publications follow the same failure protection as failed compilation,
  without lowering the revision high-water mark or extending an active grace
  period. Catalog-only failures may keep the last valid request snapshot.
- `websocketMaxConnecting` and startup `max_connecting` are legacy read-only
  compatibility inputs: accept and discard only those fields, never emit or
  persist them again. Other unknown fields remain invalid.

## 4. Validation & Error Matrix

### Request-Local Connection Recovery

- Native Generate shares a maximum of four opening reservations and a 30-second
  startup window across HTTP and fresh WS handshakes. HTTP reserves before send
  because reqwest hides cold connection versus pool reuse; WS reserves only at
  actual handshake. Reused WS sockets and waiters on another opening do not
  consume another reservation. Live sideband retains its own path.
- Recover only proven unsent failures, at most three retries with bounded
  backoff, on the selected account. Request-wide Sent/Ambiguous state, native
  continuations, retry prohibition and the business replay barrier remain binding.
  Retain the previous connection error when a typed local exhaustion marker
  interrupts the scheduled connection retry; never infer this from upstream text.
- Bound retry delays and Generate credential re-selection (both Chat and
  Responses) by `startup_remaining()` after the first opening. An inactive
  window is not a zero-duration window. Do not shorten initial admission,
  restart the queue clock, treat startup exhaustion as a queue rejection, or
  apply the timer to response generation. Release waiters on interruption.
- HTTP connection recovery uses 200/400/800 ms bases with request-scoped
  jitter in [900, 1100) per mille. The delay must be strictly below the remaining
  window. When rotation is allowed and at least two openings remain, reserve
  one opening and half the remaining time for another account. Do not change
  WS transport backoff or the separate 500 ms capacity retry base.
- With busy waiting disabled, overlap the same-account connection backoff
  with the remaining interval since the previous attempt began. Hold no
  execution or queue slot. Never waive live interval or concurrency checks.
  If the interval cannot fit, use only an already authorized rotation whose
  original delay still fits. Never carry the old account's interval to a spare.
  With busy waiting enabled retain the existing queue and promotion policy.
- For an unsent HTTP connect failure, accept a native TLS cause only when its
  immediate source is a transient network I/O error from the WS connect set,
  or the source is absent and the exact native TLS error is `unexpected EOF`.
  Do not retry certificate failures, protocol alerts or rustls errors on this
  basis. A handshake reset after CONNECT is not evidence of a dead proxy.
  A source-bound IPv6 HTTP client must preserve typed TLS causes for the
  same classification. Keep pre-handshake source/configuration failures local
  and never fall back to IPv4 or change trust settings.
- Convert the explicit HTTP connect marker to shared opening recovery only
  with a Generate opening budget, Transport or Timeout, NotSent and replay
  safety. A WS opening can return a business rejection before payload; never
  replace its capacity or server retry policy with a connection retry.
- Standalone OpenAI JSON and Live call creation do not borrow the Generate
  opening window. For transient unsent HTTP connection failures, keep the
  same-account delays (500 ms, 1 s) within the total routing limit. Do not
  spend a business retry or rotate on exhaustion. Test both 0 and 31 business
  retries as well as a lower total routing limit.
- Shorten only connect_timeout, preserving subsecond time. Never apply this
  window as a whole-response timeout. Production default, account proxy and
  explicit source clients retain their existing TLS, CA and egress builders.
  Arbitrary injected HTTP clients keep their original configuration and connect
  timeout because reqwest cannot reconstruct their settings. They still share
  the opening count and recovery eligibility window.
- A pooled background handshake owns its captured opening timeout and pool lease.
  Foreground HTTP completion does not cancel it or transfer its ownership.
  Successful WS payload send closes the recovery window immediately. Typed local
  budget exhaustion cancels the breaker permit rather than marking the origin bad.
- Do not copy fixed process-wide opening semaphores over the existing account
  concurrency policy. Preserve pool keys, exact owners, identity and exit selection.
- Verify real HTTP delayed headers/body, exhausted no-send, proxy/header retention,
  injected-client configuration, refused connection classification, WS fresh/reuse
  accounting, local breaker exclusion and background preconnect completion.
  On Linux, force EOF, TCP reset and fatal alert after ClientHello; check both
  direct and tunneled resets and retain the untrusted-certificate negative case.

| State | Required result |
| --- | --- |
| No IPv6 pool, unchanged mode | Original direct/proxy path |
| Proxy plus active local IPv6 | Reject, transaction rollback |
| Selected source not on this machine | Local configuration error before payload |
| IPv4-only upstream and explicit IPv6 | Fail, never silently use IPv4 |
| Policy write with stale revision | Conflict, no partial update |
| Source disabled while old socket exists | No new payload on that socket |
| Different email, same complete principal | Restore original installation ID |
| Same email, different principal | Never share a device based on email |
| Token refresh succeeds, runtime reload fails | Keep successful token; fence routes |
| Custom UA with invalid/control characters | Reject before persistence |
| Custom UA selected, default Desktop release check fails | Custom remains active; show default-check error separately |
| ZIP contains only the old Core path or launcher | MissingCore; retain the last valid profile without old-package download |
| ZIP contains duplicate nested Core entries | MissingCore; never select an arbitrary entry |
| Same revision becomes readable after a revision-query failure | Recompile and clear suspension before grace expires |
| Older/conflicting publication is rejected | Retain the latest snapshot only within the original grace period |
| An owner is closing | Fence that key until destruction and preserve unrelated continuations |
| Account eviction races with successful opening | Close the rejected socket under its original key and release the handshake permit |
| Capacity queue leaves less than a normal handshake budget | Foreground fallback may proceed; healthy opening does not trip the breaker |

## 5. Good / Base / Bad Cases

- Good: delete then reimport the same principal, restoring its installation and
  historical address while retaining new tokens.
- Base: all new controls disabled; original transports and account settings work.
- Bad: rotate UA/source mid-attempt or allocate a new fixed address on GET.
- Bad: evict a live continuation solely to implement "fresh connection".
- Good: three 100-ms successful openings following 750-ms capacity waits do not
  trip the origin breaker. Foreground decisions use `openai.ws_pool.fast_path_budget_ms`
  (default 800 ms; allowed 1–15000 ms), independent from background opening lifetime.
- Bad: treating a successful revision probe as recovery while leaving the
  snapshot's suspension timer armed.

## 6. Tests Required

- Isolated PostgreSQL: startup backfill, deletion/reimport, concurrent imports,
  incomplete identity enrichment, source occupancy, revision conflict, rollback.
- Loopback IPv6: real peer source, account pool isolation, four active modes,
  exact continuation, safe fallback, frozen UA, IPv4-only destination failure.
- Retain the original full `provider-openai` suite, including TLS ClientHello,
  non-streaming delivery, quotas, proxy separation, cancellation and backpressure.
- API authentication, preview/save, defaults/null handling and forbidden fields.
- Account capacity: more than sixteen independent accounts opening together,
  atomic same-account opening reservations across routing keys, live limit changes,
  completed sockets beyond the opening limit, simultaneous returns, cancellation,
  bounded close/shutdown, exact-owner preservation and eviction tombstones.
- Frontend typecheck/lint/build; never treat a missing database environment as
  evidence of successful persistence integration tests.
- Artifact/identity diagnostics: `transport::profile::desktop_artifact`,
  `artifact_failure_and_recovery_never_replace_custom_identity`,
  `admin_user_agent::dashboard_reports_explicit_custom_selection_even_when_equal_to_default`,
  and frontend `wire-profile-card.test.mjs`. Cover each release status for
  Default/Custom, legacy responses and xAI; run the isolated browser fixture
  in light/dark and desktop/narrow layouts without a production backend.
- Recovery tests must execute the reconciliation worker, including unchanged
  revisions, rejected publications and repeated failures. Assert that recovery
  clears suspension and that rejection starts, but never extends, the grace.
- Tests combining virtual deadlines with real TCP must resume the real clock
  before waiting for network close acknowledgement. `advance` and a single
  `yield_now` do not establish an I/O completion barrier; paused-clock automatic
  advancement can otherwise expire the server fixture before a real Close arrives.
- Hold a close flush pending and verify other keys can open and reuse idle sockets.
  Race account retirement against a successful handshake and verify only the exact
  key waits for destruction. Preserve the original typed local failure throughout.
- Exercise queued capacity followed by both healthy and genuinely slow/failing
  openings. Assert breaker state as well as foreground HTTP fallback timing.
- Run both library and integration tests (`cargo test --workspace --lib --test
  main --locked`). Capacity/close private-state regressions are library tests,
  so `--test main` alone is insufficient. The exact test-only exceptions live
  in the gateway architecture gate and `docs/architecture.md`; do not delete
  regressions or grant a workspace-wide `cfg(test)`/path-hook exemption.
- Import upserts must keep `updated_at` at least as new as the stored
  `updated_at` and incoming credential observation. PostgreSQL `now()` remains
  fixed at transaction start; an older transaction can acquire mutation locks
  after a newer transaction has committed the same principal. Using only
  `greatest(now(), incoming_observation)` can violate the account time
  constraint. Preserve the existing update timestamp, without weakening the
  constraint, changing lock order or rejecting explicitly imported tokens.
  Keep both the real concurrent-import test and a deterministic legal row
  where stored `updated_at > created_at > importing transaction time`.

## 7. Wrong vs Correct

Wrong: a default Desktop release check failure means a custom CLI UA is broken.

Correct: report the explicit custom selection independently, and retain the
default release diagnostic with its own scope. Do not change request settings.

Wrong: "fresh" always means a different physical socket, including a continuation
whose previous response exists only on the original connection.

Correct: resolve that continuation's physical owner first. Fresh/random policy
applies only when starting an independent connection is semantically permitted.

Wrong: the foreground deadline expired, so the origin handshake was slow.

Correct: capacity queueing spends foreground time but not handshake health
time. Observe actual opening duration and its outcome independently.

## 8. 人工 OAuth 重授权与凭据更新入口

### 适用范围

以官方 `1a2a4a56` 为准，人工 OAuth 可以把选中的本地账号槽位更新为本次登录的
上游身份。它与本地文件替换、自动重登和普通 RT 续期是不同入口，不能共用旧的
“必须与旧主体连续”预检查。合成 JWT 测试验证投影规则，不代表验证了 JWT 签名。

### 签名与调用链

- OAuth start/complete → `CodexCredentialAdmin::prepare_oauth_rotation(current,
  secret, Some(metadata), expires, next_refresh)` → `PreparedCredentialRotationFacts`
  → `PgAdminAccountStore::commit_authorization`。
- `rotate_with_workspace_policy(command, false, true)` 在同一事务完成设备、凭据、
  identity、额度及 State 归属变更；最后一个布尔值仅标记人工重授权。
- 普通 RT 成功调用同一 preparer，传 `metadata=None`，保留 profile；本地文件替换
  继续由 `prepare_candidate_oauth_replacement` 处理，自动切 workspace 有独立入口。

### 合同

- 本次 ID token 优先，缺失字段从本次 access token 补全；必须有非空 user，workspace
  可缺失，不拿旧 ID/RT 为本次登录补身份或凭据。新 email/plan 替换旧值，包括缺失值。
- 只有 user/workspace 实际变化才生成 `replacement_identity=Some(...)`，并清旧
  Cookie/principal。同身份重授权保留额度访问证据，但清旧额度快照；换身份额外清耗尽、
  evidence、reset/observation 时间。普通 RT 续期保留旧资料和额度。
- 人工重授权保留当前本地 name、自定义名称、启停、分组、权重、并发、安装 ID 和
  已配置出口政策。设备表在全局设备锁下重绑；已删除目标的设备归档不能阻止换身份，
  只有没有活账号引用的目标归档可在本事务替换。普通导入仍复用历史设备，不更改此规则。
- 凭据 revision/CAS、重复账号与 pending claim 校验继续生效；失败整体回滚，成功后
  消费 claim、通知 account facts、发布 snapshot，并异步尝试初始额度观测。
- 原生 HTTP/WS 使用的账号 client 与 session-proxy client 都给池 key 加入
  `oauth_identity_key`（本地槽位 + 上游 user + workspace）。Session continuation、
  Guardian 和头像缓存采用同一身份边界。State 由现有 binding revision 隔离旧归属。
- 同身份 RT/profile 更新保留合法原 socket 续接；更换身份不能续用原 socket。
  Local file/relogin 入口保留已批准的 email/workspace 一致性检查，不扩散到人工 OAuth。

### 校验与错误矩阵

| 场景 | 结果 |
| --- | --- |
| OAuth 从 A 登录成 B，或同 user 换 workspace | 允许准备，提交后绑定 B，清旧身份状态 |
| ID=A、AT=B，ID 所需字段完整 | 按官方 ID 优先，不再套文件导入的冲突检查 |
| 本次两种 token 都没有 user | Invalid credential，释放 claim，零账号写入 |
| 当前本地身份缺失，本次 user 完整 | 可修复绑定；workspace 缺失也可保存 |
| 目标身份已有活账号、revision 变化或提交失败 | 冲突/失败，凭据、设备、配置 revision 一起回滚 |
| 目标只有已删除账号的设备归档 | 允许人工授权重绑，保留当前槽位安装 ID |
| 普通 RT 续期返回 opaque AT | 正常轮换，不增加身份查询，不改既有身份 |

### 正常、基线与反例

正常：人工登录 B 成功后，本地槽位、名称和并发设置仍在，上游 user/workspace 已是 B。
基线：同身份续期不清额度、不破坏原响应的物理 socket 归属。
反例：将 A 的 Cookie、头像、Guardian/WS 续写或耗尽状态带给 B。

### 必要回归

Provider `reauthorization_entry_adopts_new_identity_and_rejects_incomplete_credentials`
覆盖真实 start/complete 与 claim；`reauthorization_binds_the_selected_slot_to_the_new_oauth_account`
覆盖新身份与 Cookie/RT。Store
`oauth_reauthorization_rebinds_device_preserves_local_settings_and_rolls_back_duplicates`
在真实 PG 验证事务、归档、设置与 State；WS 的
`exact_continuation_reuses_owning_socket_after_connection_profile_updates`
同时验证同身份可续接、换身份不能借用旧 socket。
App `loopback_reauthorization_rebinds_selected_account_and_rejects_incomplete_identity`
在真实 PG/Redis 与模拟 OAuth callback 验证新身份实际写入所选槽位、保留名称和安装 ID，
以及不完整身份拒绝且数据库零变更。旧的人工 OAuth“换主体即拒绝”断言已废弃。

### 错误与正确做法

错误：旧测试要求重授权主体冲突就拒绝，因此把官方允许换身份的代码改回旧检查。
正确：按本次官方 OAuth 合同更新旧断言，保留真实重复账号/CAS/不完整凭据负例，
本地设备和 State 接入不能额外否决官方允许的人工登录。

## 9. Optional QX-Compatible Transport

- The global `qx-compatible` mode is explicit, not inferred from a UA string.
  Preserve `default` and `custom` UA semantics. CPR HTTP uses explicit native-tls;
  CPR WS retains Rustls. Do not introduce a third selectable TLS profile.
  The optional OpenSSL backend uses public APIs and locked vendored dependencies.
  Functional compatibility is not exact Go ClientHello or risk-control equivalence.
- Freeze both effective selection and the independent Desktop surface in one read.
  `CodexWireProfileState::frozen()` preserves both; recreating a state from only a
  QX wire profile is insufficient for later Desktop-only auxiliary requests.
- Include backend identity in WS pool keys, even if two UA strings are identical.
  Exact continuations restore the original owner profile before opening or sending.
  Account capacity remains shared across all profiles.
- Native HTTP preserves streaming through the existing response interface, never
  buffers a complete SSE response to adapt libraries, and disables transparent
  pooled-request replay. Configuration/connect errors are distinct from uncertain
  post-send errors. Token retry decisions must retain that distinction.
- Request deadlines include response-body polling. Cancelling or dropping a body
  must release its resources. Use cached async construction so cold native trust
  loading does not block a runtime worker; hot requests should hit bounded caches.
- QX application policy uses plain JSON; Native retains zstd, independently of
  TLS and UA. Managed identity headers apply after passthrough. Account/key-scoped
  correlation mapping applies only to the outbound copy. Explicit cache keys map
  independently, preserving equal originals across sessions; omitted keys remain
  omitted. Never force cache=thread or feed a projected cache into scheduling.
- Account scoping must also normalize an opaque
  `x-codex-turn-metadata` passthrough mirror before header projection, including
  when the account is otherwise the same. A downstream installation alias in
  that header must not override the selected account's installation identity.
- Any rewritten turn metadata sent through QX body or HTTP/WS header projection
  must use the existing ASCII JSON representation. Escaped Unicode is wire
  representation only; parsing it upstream must retain the original Unicode
  values.
- Authenticated Responses HTTP/WS send the valid account/Key-scoped installation
  header; Guardian sampler roles do not synthesize it. Independent JSON/Images
  and Live omit it. Existing WS openings do not change per frame. Test both
  header absence/presence and preserved body identity at the real Provider path.
- Auxiliary service factories must use `profile.frozen()`, not
  `CodexWireProfileState::new(profile.snapshot())`: the latter turns the selected
  CLI profile into the default and loses the independent Desktop fallback.
  Test quota/reset/profile-statistics service entry points, not just transport
  helpers, while the live global selection is QX.
- QX quota's reference client is a separate Chrome impersonation surface. This
  change does not implement that third backend. Quota/reset, profile statistics,
  avatars and Desktop artifacts retain CPR's Desktop surface and native HTTP.
  QX authorization operations use their own UA/originator policy without chat IDs.
- Add migrations; never rewrite 0009 or other frozen SQL. Global QX selection
  does not imply per-account overrides or import/export support for such overrides.
- Treat durable UA selection as authoritative even when the save receipt is lost
  or its future is cancelled after commit. The Admin-owned reconciliation task is
  registered with Host, runs on every process without a leader lease, and shares
  the save mutex across the entire database read and provider publication.
  Successful cycles run every five seconds; failed cycles use bounded backoff.
  A five-second cycle deadline includes waiting for that mutex. Read, validation,
  timeout or cancellation failures preserve the last valid selection; preview is
  read-only. Do not create a detached publisher or replay the mutation to recover.
- Construct the old rustls WS custom-CA connector only on the CPR path.
  QX trust loading belongs to the native async opening and its deadline.
  A plain `ws://` regression may prove unused CA work is skipped, but does not
  replace real `wss://` certificate and hostname rejection tests.
- Preserve loopback TLS/CA rejection, proxy/IPv6, streamed deadlines, cancellation,
  same-UA backend isolation, old-owner continuation and global save/reload tests.
  Report native platform and exact linked OpenSSL version; do not label another
  library build's vector as verification of the deployed binary.

## 10. Independent Selection and Session Isolation

- `Independent { user_agent, tls_profile, session_policy }` is one atomic global
  selection. UA null follows verified CPR releases; custom values remain fixed.
  Both other choices are mandatory. Parsing Desktop/CLI does not select TLS.
  Keep legacy mode semantics, migration 0012, and frozen auxiliary Desktop state.
- Derive QX session/thread from length-prefixed, domain-separated SHA-256 over
  trusted Key ID, durable installation, workspace, and original anchors. Preserve
  raw seeds across projection and owned session restoration. Genuine RFC4122
  UUIDv7 inputs preserve their first six timestamp bytes and scope the random
  portion; other inputs use deterministic UUIDv4, without invented timestamps.
- Pool key equality/hash, routing owners, logical matches and tombstones include
  a non-reversible caller-scope digest. QX opening profiles also include projected
  session/thread; new threads must not inherit another opening's immutable headers.
  Exact continuation resolves the original owner before applying current settings.
- Cleared turn state must stay cleared through passthrough and known body mirrors,
  including flat JSON turn-metadata. Unknown opaque business content is not a
  license for recursive deletion. Retain complete input and valid current state.
- Content fallback normalizes supported string/message/text-block forms. String
  first-user text, tools and nontext now participate: this intentionally migrates
  weak content-only affinity, not explicit or restored local conversation IDs.
  Same content never proves permission to use a prior response or shared socket.
- Tests must cover actual Provider HTTP/WS projection, trusted Key overriding
  untrusted adapter aliases, saved seeds, cross-account/cross-Key changes, new
  thread openings, same-Key reuse, tombstones, old owners, and full selected TLS
  ClientHello matrix. Profile snapshots alone do not prove transport selection.

## 11. Native HTTP Dependency Boundary

- CPR account HTTP, IPv6 HTTP and token clients explicitly use
  `build_reqwest_native_client_with_custom_ca`. Custom CA bundles are additive;
  `CODEX_CA_CERTIFICATE` takes precedence over `SSL_CERT_FILE`. Invalid/missing
  bundles fail closed, without disabling hostname checks or reverting to Rustls.
- The legacy `build_reqwest_client_with_custom_ca` explicitly retains Rustls
  with or without a CA bundle. XAI clients and Host update/download clients also
  select Rustls explicitly. Cargo feature unification must not silently switch
  those clients when OpenAI enables reqwest native-tls.
- Keep the official default HTTP no-ALPN policy; compiling reqwest's `http2`
  feature alone does not enable `native-tls-alpn`. QX keeps its own HTTP/2
  negotiation and OpenSSL configuration. Do not conflate these implementations.
- Native ClientHello tests compare the linked native backend on the same OS;
  exact vectors from another OpenSSL version are not Linux release verification.
  Preserve native extension order; normalize only Rustls's randomized order.
- Use isolated child processes for CA environment tests and proper CA-signed
  server certificates. Cover both CA variables, precedence, missing/invalid
  bundles, untrusted issuers and wrong hosts through real loopback HTTPS.
  Give the synthetic CA a distinct subject from the leaf and verify its chain;
  same-subject fixtures can fail OpenSSL trust while passing the macOS backend.
- The HTTP/WS selection matrix must include a real WS pool and account owner.
  Stop capture at ClientHello; a TLS-rejecting fixture cannot serve later
  connection restart attempts. Never disable WS coverage to avoid a timeout.

## 12. Location and Weak Identity Characterization

- Current Generate encoding replaces search `user_location`, including explicit
  downstream locations, and rewrites marked user environment XML date/timezone.
  Missing configuration uses the default location; it does not disable rewriting.
  There is no admin toggle. Tests documenting this behavior are not approval to
  change that policy.
- Weak content identity is derived after location encoding. Search location changes
  can change the fallback seed; a marked first-user environment date can change it
  across days. Fixed encoded-date fixtures exercise the real hash, not the wall
  clock. Do not claim an end-to-end midnight simulation from such fixtures.
- Explicit identity and restored owned seeds remain stable across location changes.
  Verify real Provider calls and reject foreign Key state before upstream send.
- The pre-existing first-user-only fallback can group different questions when the
  first user message is an identical environment block. This is a same-owner weak
  grouping limitation, not evidence of cross-account transcript leakage.
- macOS-only loopback tests do not verify Linux native TLS. Isolated Linux
  loopback tests verify that platform's protocol and reuse behavior, not upstream
  generation, risk acceptance or production throughput. Do not change the native
  no-ALPN policy as part of verification.
- Linux integration verification must preserve database endpoint guards. Use
  container-local loopback PostgreSQL/Redis with the authenticated password shape
  from CI, not host databases or relaxed assertions. Enable CI's fail-on-missing
  infrastructure checks and record the exact builder and runtime image.

## Client Pool Test Boundary

- A pool's maximum idle count is not a hard bound on total socket creation.
  The pinned Hyper client can finish speculative dials after an idle checkout wins.
- Do not cap accepted sockets to the number of concurrent requests: an unfinished
  or unused speculative dial can occupy the cap and deadlock a streaming barrier.
  Give each accepted connection a response-visible synthetic ID, and verify reuse
  from connections that actually carry requests. Keep same-connection sequential
  reuse, HTTP/2 multiplexing, concurrent HTTP/1 streaming, and reuse between waves.
- Include an established TCP dial that deliberately sends no TLS or HTTP bytes.
  It must not block the normal streams or count as an application connection.
  Bound request counts, deadlines and fixture shutdown, not socket admission.
  Separate accepted TCP counts from used connections in diagnostic output.
  This is functional loopback verification, not upstream throughput evidence.

## Responses Compression Boundary

- Complete account/session projection and serialization before deciding HTTP
  compression. Both session policies use ZSTD level 3 at 1024 UTF-8 bytes or
  above, independent of selected TLS/UA. Set Content-Encoding only for encoded
  bodies and keep downstream transport headers filtered. Other endpoints retain
  their existing behavior. Do not introduce post-send retries for encoding errors.
- WS thresholds are negotiated connection state: 128 bytes with client context
  takeover, 512 with client_no_context_takeover, none without permessage-deflate.
  Server-only no_context_takeover does not change the outbound threshold.
  Preserve the existing handshake offer, level 6 and library-owned frame masking.
- Bypass compression before touching the dictionary for a small data message.
  Compressing then discarding the result breaks context takeover synchronization.
  Control frames and inbound decompression must keep their existing paths.
- Test real HTTP bytes and raw WS frames, threshold boundaries, multibyte UTF-8,
  compressed/plain alternation, negotiated dictionary resets and pool reuse.
  Existing TLS, identity and pre-send fallback regressions remain required.
  Synthetic compression timing is not end-to-end latency or upstream acceptance.

## 13. 官方 Rustls 默认画像与安全依赖

- Rustls 安全基线升级至 0.23.46（上游 7c38aabf）；保留原 features 和 provider。
  本地 macOS 升级前后各 40 次采样，四条路径的算法、扩展集合、key share、ALPN
  和稳定扩展内容一致。该记录不代表 Linux 或生产上游验证；发布仍需对应平台验收。

- `ensure_rustls_provider` 是现有进程默认 Rustls provider 的初始化 owner。
  CPR WS、显式 Rustls HTTP helper、共享该 provider 的代理、XAI/Host 等消费者
  均受影响，不能将它描述为 OpenAI 私有配置。宿主预装 provider 必须保留。
  CPR 默认 native HTTP 和 QX OpenSSL 主链路不由这份签名列表控制。
- 按用户批准对齐官方 `21d84af2`：使用未改写的 aws-lc 默认 provider，
  删除旧十项签名白名单。当前 Rustls 0.23.46 默认十三项，包含 ML-DSA。
  保留现有配套依赖版本和全部证书、主机名校验，不将默认列表再次硬编码到运行时代码。
- 普通直连 WS 使用官方 `connect_async_tls_with_config`，保留连接预算与超时。
  仅无显式代理、无源地址绑定且环境代理解析为无代理时进入该分支。
  显式代理、源地址及环境代理隔离继续走账号拨号器，不允许隐式绕开账号出口。
- 依赖升级不得仅为通过测试而修改参考值。要么保留已批准画像，要么在重新采样、
  审阅并批准目标后版本化改变；不得退回漏洞版本或屏蔽安全告警。
- 已批准对齐官方且完成源码核对、实际采样后，应同步更新过时测试预期，
  不得为了通过旧测试保留已决定替换的旧行为。一次性对比实验可在仓库外验证，
  不自动增加永久 CI 测试。
- 合并其他传输改动后，保留主分支 native HTTP、Rustls helper/WS 和 QX 的
  各自断言与扩展顺序语义。旧架构采样不能冒充合并后架构的对照；
  使用当前主分支和同一采样器重新比较安全依赖前后差异。
- 兼容验证覆盖宿主预装与并发初始化、正常 HTTPS/WSS、错误证书/主机名、
  代理内外层校验及重复采样。随机扩展顺序、临时公钥和 session ID 不纳入
  逐字节相等承诺。
- TLS 密钥切换边界回归将完整明文
  EncryptedExtensions 追加到 ServerHello 同一记录，断言
  `KeyEpochWithPendingFragment` 和 `unexpected_message`。合法服务端 flight
  必须成功；普通证书负例不能冒充这个边界回归。
- 本地 macOS 结果不代表 Linux 发布二进制、数据库 TLS 或真实上游验收。未执行的
  持久化/网络测试必须单独记录，不把提前返回写成通过。

## 14. Account Client Cache Restoration

- Ordinary direct account HTTP requests reuse the base client's direct pool.
  Retain that original client across proxy rebinding so removing a proxy cannot
  reuse the proxy pool. Authentication, Cookie, State and the frozen UA remain
  request-scoped; account or UA cache invalidation must not tear down the shared
  base pool. Preserve ordinary direct dual-stack routing and independent IPv6/probe clients.
- Account HTTP cache clients (including proxied requests) retain the process-wide
  256-entry LRU keyed by account/proxy, additive CA and frozen UA. Do not replace
  LRU with clear-all eviction or remove account isolation from proxy clients.
- Token refresh has its own 128-entry LRU keyed by account/proxy, CA, frozen
  UA and token endpoint. Both automatic and manual refresh pass the account ID.
  Pre-account authorization/import and credential lease/CAS semantics stay intact.
- LRU capacity counts cached clients, not sockets, account admission or requests.
  Eviction drops cached references; live requests retain their clients and finish.
  Configuration/account callbacks invalidate affected caches. Reapplying an
  unchanged effective UA must not evict warm pools during periodic reconciliation.
  Routine Cookie persistence must not acquire a new cache-invalidation hook.
- WS direct, proxy and source-bound dialing use the official default TCP
  NODELAY policy; do not force NODELAY to implement response delivery or retries.
  SOCKS buffering remains handshake-only. Preserve compression, flush
  acknowledgement, 1200-ms/64-KiB precommit buffering, replay safety and ownership.
- Regression coverage must use real loopback sockets for direct sharing with
  isolated request headers, proxy account/profile separation, runtime UA changes
  on the same base client, LRU pressure and eviction during a partial response.
  Isolate global-cache pressure tests in a child process so unrelated tests
  cannot invalidate their expected hot entries.
- Unrelated tests using separate Tokio runtimes must not share synthetic account
  IDs with a process-cached client. A runtime teardown can drop that client's
  connection tasks while another test is using its pool. Give independent
  fixtures unique account IDs and include them in the frozen request scope;
  keep reuse assertions within one runtime rather than weakening retry policy.
- Quota seed helpers need the same isolation as conversation fixtures. Test two
  helper instances for distinct account IDs, and characterize runtime teardown
  with a held real response: a deliberately shared ID loses its old-runtime
  connection, while a distinct ID's response finishes. Before shutting down the
  owner runtime, verify that the shared fixture actually reused the warmed
  connection; consuming a response body does not await asynchronous pool return.
  Do not change production
  account identity or pool keys to compensate for independent test runtimes.

## 15. Committed Configuration Without Catalog Waits

### Scope / Trigger

Account/configuration publication must not wait for a remote model catalog.
The fixed provider registry remains unchanged; this does not add plugins.

### Signatures

`RuntimeSnapshotPublisher::publish_committed` and subscription refresh use
`RuntimeSnapshotCompiler::compile_with_cached_catalog(previous)`.
Explicit/background catalog refresh continues through `compile()`.

### Contracts

Register committed-refresh priority before acquiring the shared refresh lock.
Cancel an active background compile, but keep facts reads, publication and
failure fences serialized. Revision-store reads retain their existing failure
semantics. Preemption itself must not suspend the published snapshot/capacity.
Reuse only model capabilities, presentations and exhaustive-provider facts;
recompile current permissions, account scope, settings and account concurrency.
Publish snapshot and live concurrency atomically under the existing fence.
Leave catalog generations empty so background reconciliation remains due.

### Validation & Error Matrix

- Pending commit versus slow catalog: cancel catalog work, publish cached facts.
- Store/revision failure or rejected publication: retain existing suspension.
- Catalog-only failure: retain the last valid snapshot under existing rules.
- Recovery at the same revision: recompile and clear suspension as before.

### Good / Base / Bad Cases

Good: a capacity change publishes while a catalog request is held pending.
Base: inference only acquires its immutable snapshot, without catalog I/O.
Bad: dropping the refresh lock while reading lets stale success undo a fence.

### Tests Required

Keep runtime overlap/failure/suspension regressions. New tests must hold a catalog
future, assert prompt committed publication, preserved catalog, revoked account
scope, pointer-identical capacity, notifications and later reconciliation.

### Wrong vs Correct

Wrong: cache the whole previous snapshot to make a save fast.
Correct: cache catalog facts only, recompiling committed authority and capacity.

## 16. WebSocket Exit Diagnostics

### Scope / Trigger

Describe why a response stream ended before its terminal event; do not change
the pump, heartbeat intervals, retry counts, connection ownership or wire profile.

### Signatures

`CodexWebSocketExchangeError::StreamEndedBeforeTerminal` carries a static safe
reason, an optional existing keepalive timeout and the last event type.
`ClosedBeforeTerminal` remains reserved for an actual received Close frame.

### Contracts

Both variants retain `ProviderErrorKind::Transport` and
`UpstreamSendState::Ambiguous`. Preserve discard, connection observations,
quota capture timestamps and existing recovery decisions. Do not invent a
Close code, expose endpoint/authentication data or treat EOF as proof of NotSent.

### Validation & Error Matrix

- Actual Close: `upstream_close`; code 1009 retains `message_too_big` and 413.
- Pump EOF: `stream_eof`, not a fabricated upstream Close response.
- Existing Pong/liveness timeout: retain its safe reason and configured duration.

### Good / Base / Bad Cases

Good: distinguish a received Close from local keepalive expiry.
Base: normally completed responses follow the same delivery path.
Bad: better diagnosis authorizes post-send replay or changes account health policy.

### Tests Required

Exercise real Close, empty Close, EOF and local timeout with loopback WS.
Assert error class/send state, discarded ownership, safe diagnostics and
unchanged original quota/opening observation times.

### Wrong vs Correct

Wrong: turn every pump exit into `ClosedBeforeTerminal` with an absent code.
Correct: use the pump's recorded reason while preserving transport recovery rules.

## 17. Client Key Correlation Scope

Follow upstream `26a0ea235e3c` at the outbound-copy boundary. Normal model
requests derive identifiers from the trusted Client Key ID and the original
anchor using `codex-client-key-correlation-v1\0`, key, `\0`, anchor and SHA-256.
Changing the selected account or its installation does not change the mapping
of identifiers retained on the wire.
Requests without a caller Key (such as background warmup), and fixed-account Live use
`codex-account-correlation-v1\0`, installation, `\0`, anchor instead. Diagnostic Provider requests retain their authoritative internal Key and continuation ownership. No plaintext
API secret is used. Preserve genuine UUIDv7 timestamps and local original IDs.
Scheduling receives the original request; credentials, device identity, connection
pool ownership, TLS and egress remain account-scoped. Cross-account continuation
cleanup still runs, including the reviewed local object-metadata cleanup.

- Per `ee26bd93`, only `RequestAccountScope::Different` omits session, thread
  and window IDs on the current Responses send. Cover HTTP and WS headers,
  protocol metadata (including encoded and WS copies), automatic Desktop Git
  contexts and `ws_request_header_oai_client_session`. Never rebuild omitted
  headers from frozen local seeds, compatible aliases or prompt cache keys.
  Drop request IDs reusing these values; retain independent IDs or map the
  current gateway request ID. Keep parent references, context window, explicit
  cache keys and original routing anchors. Test A to B to B: only the middle
  request omits IDs. An unknown prior owner is not a switch.
- Equal retained session/thread/parent/cache references use the same mapping.
  Include `prediction_source_thread_id` and `guardian_classifier_source_thread_id`
  in this domain, including encoded metadata; preserve `prediction_source_turn_id`
  like other turn references.
  Only `window_id`, `x-codex-window-id` and `codexWindowId` with a UUID plus a
  canonical u64 suffix preserve a composite thread window. `context_window_id`
  is independent; malformed windows map as opaque values. Do not force metadata
  aliases onto a different root identity or hash an already projected value.
- Ordinary explicit prompt cache keys are independent of thread identity; equal
  keys may share across sessions within the same Client Key scope. Only link
  `guardian:<uuid>` for a reviewer matching the original metadata parent and
  `guardian-v2:<uuid>` for a classifier matching its encoded source thread.
  Use the decoded role, not the model-dependent header. Preserve the prefix
  and scope its UUID once; treat all other keys as opaque, even on reprojection.
  Omitted keys remain omitted. Local frozen seeds still stabilize wire session
  headers and owned replay, but must not synthesize an outbound cache key.
- Turn, parent-turn and root-turn IDs stay unchanged in headers, outer metadata
  and historical `internal_chat_message_metadata_passthrough.turn_id`.
  The private `correlation_originals` map stores mapped-to-original identifier
  strings only, allowing repeat projections and account changes without rehashing
  an earlier outbound value. Never serialize it or retain complete input payloads.
- Except on explicit Responses account switches, preserve traceparent,
  tracestate, sentry-trace, baggage, their WS metadata copies and repeated headers.
  Apply the same exception to client-supplied x-openai-fedramp. Keep deployment residency and
  account routing authoritative, including omission/null versus explicit empty.
  Apply across API decoding, Provider filtering, JSON span editing, final HTTP/WS
  projection and Live. Trace-only changes keep existing socket/cache identity;
  account/Key/UA changes remain isolated. Explicit privacy rules run separately.
- Only recognized complete Desktop Git context is edited, with XML node/byte
  bounds and explicit content classification respected. Support the legacy wrapper
  and a standalone `agent` / `codex_git_state` function output with no `call_id`.
  On the HTTP/WS copy, sync existing string/null appServerVersion and appVersion
  from the frozen Responses profile first (null application version for CLI).
  In passthrough mode retain the supplied versions, including null.
  Then map only sessionId and threadId as correlations, or remove them on
  explicit account switches, before explicit rules.
  Each pass enforces the 1 MiB limit on its own input and output, so a shorter
  version can leave room for expanded IDs.
  Leave turnId, workspace paths and other content intact by default. Historical
  current_date is preserved rather than rewritten to the gateway wall clock.
- Native Search/images/compact use lossless known-field JSON span edits. Search
  root `id` is a thread reference; other endpoint root IDs stay unchanged. Preserve
  duplicate keys, number lexemes and unrelated bytes.
- Regression tests must capture real loopback HTTP/WS sends, same-account and
  cross-account/Key projections, history references, image header/body agreement,
  duplicate Search IDs, metadata objects and frozen profile publication.

This contract follows upstream session continuity semantics. A shared downstream
Key shares this scope; it does not establish lower upstream risk controls, fewer
account bans or different rate limits.

## Turn-State 全量回传

按官方 v3.52.1，转发本次请求携带的 turn-state；即使仍在同一账号、同一轮，
也不从上次响应或会话恢复客户端未发送的值。WS 握手的轮次头只用于首次执行，
当前帧的状态优先；帧内的元数据不会变为出站元数据头。
未知归属的完整请求保留客户端回传的状态，首次请求、失败后重试和进程重启均不要求本地 proof 缓存。
这不代表认可其 previous_response_id、parent_response_id 或账号归属；无主续接仍走已有历史重放。
明确换号时清理 header、passthrough 及已知正文镜像，包括字符串和对象形式的嵌套 metadata；
不因旧会话的轮次不同而丢弃客户端在本次请求中发送的状态。普通粘性命中只参与选号，不证明响应所有权。
对应 HTTP/WS 全量请求、失败 token、换号和不完整历史回归位于
`provider::contract::turn_state` 与 `identity_isolation`。

## 下游 Key 安装身份种子

- `installationSeed` 是 Key 专属的 UUID 种子。官方 SHA-256 域分隔和长度前缀将种子、稳定 Key ID、账号 ID 派生为 UUID 形式的安装身份；种子本身不发送给上游。未设置仍使用账号持久设备 ID。
- 只设置种子使用 `{"inherit":{"installationSeed":"UUID"}}`，保持继承当前全局画像；完整自定义画像保持自身 UA 配置。全局 UA 不接受种子。生成仅改草稿，保存后生效，清空仍按 Provider null 补丁删除。
- 迁移0086把旧 `installationId` 配置转换为种子，已有 Key 的有效身份会重新派生，相关连接/缓存自然隔离；账号设备记录不改写。
- 同一个 Key 和账号跨请求/进程/UA版本得到同一派生身份；更换 Key、账号或种子得到不同身份。HTTP、WS、目录和 Live 共用此派生入口，Live 续接沿用创建时冻结画像。
- 模型请求的 session/thread/window/cache 按第 17 节使用 Client Key；改变安装种子只改变设备与新连接身份，不改变同 Key 同原始会话的缓存标识。Live 仍使用冻结安装身份。不改真实 turn ID、出口或 credential revision。

## Guardian Parent Routing Snapshot

官方 `aa0ce5203` 的父响应路由快照以 Key、选中账号、原始 response ID 隔离。
仅保留父 WS 握手的 `__oailb` / `__cflb`，复用原 Cookie jar 过期时间；
HTTP 和 WS 仅在同 origin/path 应用，不持久化或写入日志。快照 ID 隔离 WS 复用池。
普通粘性选号命中不证明 Guardian 父响应所有权：无显式 owner 的 Guardian 先清理
不可信引用，再恢复查到的父响应。普通请求的 scope 及调度规则不因此变更。
回归包括不同 Key、不同账号、未知父响应、重复 Cookie、过期和错误路径、
已建立连接可继续使用但新连接不得把过期 Cookie 重新续期。

### Upload progress timeout (v3.60.2)

- The pump admission deadline and body write deadline are separate. Admission waits
  at most 300 seconds; after acceptance each data fragment must finish writing and
  flushing within its own 300-second window. Total upload duration is unbounded
  while fragments continue to flush. Incoming Ping/Pong does not reset this timer.
- Keep negotiated compression thresholds and dictionary ownership when generating
  frames in the pump. Preserve buffered upstream errors, 1009 handling, cancellation
  ownership and account opening permits.
- The upstream slow fragmented upload regression must fail with a cumulative
  deadline and pass with per-fragment windows on the approved validation host.
