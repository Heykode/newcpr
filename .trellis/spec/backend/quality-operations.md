# Scheduled Quality Checks

## Account overview quality count

- `AccountSummary.codex_quality_normal` counts all OpenAI OAuth accounts except those
  whose last definitive quality result is `incorrect`. It is independent of account
  availability, quota, enabled state, filters and pagination; retain `normal` and the
  existing mutually exclusive scheduling counters unchanged.
- Migration 0115 adds `provider_accounts.quality_last_definitive_status`. Backfill from
  the rule's conclusive last status or latest surviving conclusive run. Missing historical
  evidence remains unknown and counts as normal for this display, not as proof of quality.
- Only fenced quality completion changes this value: a valid `correct` round restores,
  and `incorrect` (including the existing confirmed overload pair) excludes. Unknown,
  request errors, invalidated evidence, rule/account edits and expiring history cannot
  restore it. The field survives rule deletion; deleting the account removes it.
- Write only on a changed conclusive result inside the existing finish transaction.
  Do not update account configuration revisions, timestamps, scheduling, quota, cadence,
  action thresholds or inference paths for this read model. Business backups include it
  with the account row. Test upgrade, cleanup, stale claims and full-account preservation.

## Legacy Account Controls And Template Recovery Baselines

本节的所有权恢复仅用于缺少 `recoveryAction` 的历史规则。新显式恢复动作见下文；检测期间账号变更的证据保护适用于所有规则。

### 1. Scope / Trigger
Account-list switches, first activation from a monitoring template, and ordinary
account edits while a remediation template owns the account configuration.

### 2. Signatures
- AdminAuth/no-store `POST /api/admin/quality-ops/enabled` accepts
  `{id:string,revision:i64,enabled:boolean}` and returns the saved `QualityRule`.
- `POST /api/admin/quality-ops/templates/apply` additionally accepts optional
  `enable:boolean` (default false). First activation sends null target ruleId/revision.
- `QualityMonitoring` includes `detectionMode` for verdict wording. No new table or
  migration is needed. Restoration actions remain in the existing quality run history.
- Store `capture_edit_owners(tx, accounts)` and `preserve_edit_owners(tx, owners)`
  surround ordinary account saves and their audit inside the configuration transaction.

### 3. Contracts
- Switch writes carry only enabled plus CAS, never a browser's full config snapshot.
  Enable reuses authoritative config/reference validation and the due-now transition.
  Pause works even after a remediation template is deleted; atomically cancel leases,
  pending/running work and streaks, preserving recovery ownership and source metadata.
- Template application locks and rereads the real template before forcing enabled=true.
  Do not mutate the template or replace a concurrently created account rule.
- Capture only template owners whose existing scope and after snapshot still match.
  After a plain name/cost/unchanged-form save, advance the owner's audit baseline only
  if all managed settings remain equal. Preserve the serialized scope format and live
  claim fence; an in-flight check still cannot act using pre-edit evidence.
- Explicit scheduling intent and optional proxy/egress/model/State patches
  retain intent fences even for same-value writes. Actual enabled/weight/concurrency/
  group changes fail the snapshot equality check. Never revive an already-invalid owner.
- Unchanged group memberships keep created_at: delete only removed IDs, insert missing
  pairs with ON CONFLICT DO NOTHING. Recovery snapshots must not drift on a no-op save.
- Read monitoring for the current page in one query. Account badges show lifecycle
  and verdict only; do not join run history to add unsolicited restoration summaries.
  A correct verdict is not evidence that configuration restoration succeeded.

### 4. Validation & Error Matrix
- Missing/invalid enabled body -> 422; invalid id/revision -> 400; stale CAS -> conflict.
- Stale template/new-rule race -> failed per-account application without overwrite.
- Owner mismatch -> template_recovery_released; unavailable original references or
  credential/quota/independent-pause guards -> template_restore_blocked and later retry.
- Account deletion, rule revision and claim fences retain existing behavior.

### 5. Good / Base / Bad Cases
- Good: rename after degradation, then a passing round restores original groups/settings.
- Base: switching monitoring off leaves the account's current remediation in place.
- Bad: advancing an already-invalid baseline, rebuilding an absent pre-degradation
  snapshot, or restoring over a deliberate same-value route selection.

### 6. Tests Required
- Store templates tests cover rename/no-op recovery, true group/weight changes, explicit
  route intent, prior invalid scope, CAS switch, ownership retention and verdict projection.
- Rule-template tests cover disabled-template activation, forged snapshots, template
  revision conflicts and concurrent create-only rule conflicts.
- API auth/no-store and UI failure/cancellation/mobile flows exercise these contracts.

### 7. Wrong vs Correct
Wrong: remove audit revision from action_scope or rewrite every group membership.
Correct: keep claim protection, preserve unchanged memberships and advance only an
already-valid owner's baseline after a proven irrelevant edit in the same transaction.

## Pause And Group-Removal Thresholds

- Optional `failureThreshold` (1–100) controls disable_scheduling/remove_groups only.
  Missing/null means one; do not reinterpret their previously ignored excelFailureThreshold.
- Reuse persisted `excel_streak` and its round/identity/action-scope fences, not a parallel
  counter. A correct round clears progress; unknown/request errors hold it. Repeated or stale
  finish calls cannot increment it. Configuration/identity/egress changes invalidate evidence.
- Legacy pause/group ownership, manual override and auto-restore semantics remain intact when recoveryAction is omitted.
  Single/group/template editors share the threshold field; bulk changes require explicit opt-in.
- Two consecutive explicit overload tests count as one incorrect round and use the same configured threshold.

## Read-Only Model Suggestions

### Scope / Trigger
Quality-test/judge suggestions only; no scheduling, model restrictions or public discovery.

### Signatures
AdminAuth/no-store POST `/api/admin/quality-ops/models` takes
`{accountIds?:string[],group?:string,statuses?:string[],page:number}` and returns
`{models:[{id,name,reasoningEfforts}],nextPage,matchedAccounts,knownAccounts,failedAccounts}`.
`ProviderAdmin::quality_model_choices(account_id, exact)` owns provider-specific discovery.

### Contracts
One explicit account reads its own native catalog/egress. Retired Excel accounts
return no model suggestions; they never borrow another account's catalog. Aggregate reads are cache-only, with 100 candidates per page and
no pool-wide HTTP fanout. Only exact evidence supplies reasoningEfforts; aggregate is null.
An absent in-memory snapshot is not proof of an empty backing cache: fall back to
the existing read_account_catalog cache-only method, never a refresh-on-miss API.
Suggestions never restrict manually entered rule models or mutate account state.

### Validation & Error Matrix
Auth -> 401; schema -> 422; invalid page/scope -> 400. Account IDs cannot combine with
group/status filters. Exact failure propagates; aggregate failures increment failedAccounts.

### Good / Base / Bad
Good: exact-account catalog. Base: rule execution unchanged. Bad: borrow another
account's capability evidence or query all upstream accounts for a dropdown.

### Tests Required
Fake-provider exact/cache-only pagination; native loopback selected credential and zero
aggregate requests; retired-route isolation; API auth/no-store/scope; UI pagination/cancellation.
Cover an uninitialized in-memory catalog with both empty and populated backing caches;
neither aggregate read may send an upstream request. Run the full Provider admin suite.

### Wrong vs Correct
Wrong: pool sampler for exact account. Correct: account_catalog_documents for exact
scope, cached_account_models for aggregate scopes.

## Retired Excel Configuration

The dedicated Excel recovery worker, probe port and enable/disable action are removed.
In executable rules, old `enable_excel` deserializes as `none` and Excel-only recovery fields are discarded.
Run details use a separate read-only snapshot: preserve the recorded action and known historical
settings without making them writable. Run lists still omit configuration.
Migration 0105 normalizes known template copies without changing ordinary IDs/revisions,
references, settings or history. Legacy independent pause markers remain safety guards.
Shared `excel_streak` and `excelFailureThreshold` still drive ordinary remediation;
never remove them because of their historical names.

## Dynamic Group Rules

### 1. Scope / Trigger
- Group enrollment is administrative background work, never part of user scheduling.
  It reuses the existing fixed-account executor and database-wide admission.

### 2. Signatures
- Migration `0055_quality_group_rules.sql`: `quality_group_rules`, `quality_group_members`.
- AdminAuth/no-store routes: `GET groups`, `POST groups/save`, `POST groups/delete`
  under `/api/admin/quality-ops`.
- Save accepts `{id?,revision?,name,filter:{group,statuses},config}` with no accountId.
  Response is `{group,sync:{created,updated,failed}}`; the parent has already committed
  even when child synchronization fails. Delete accepts `{id,revision,deleteRules}`.

### 3. Contracts
- Empty group means all, `ungrouped` means no group, otherwise use a real group ID.
  Reuse account-list status semantics and active runtime cooldowns. OAuth/OpenAI only.
- One-minute reconciliation pages account candidates and owned updates by 100, without
  model requests. New enabled rules become due immediately in the shared save
  transaction and run through the existing leased worker queue.
- Shared configuration lock + parent config/filter/revision check + child CAS prevent
  stale propagation. Existing independent/other-group rules are not adopted.
- Deleting a child leaves a NULL-rule membership tombstone; deleting the actual account
  cascades the membership. Leaving a group retains the established child rule.
- Pause cancels owned leases/pending runs atomically. An unchanged pause must still work
  after its remediation template or selected account group disappears. Resumption needs
  valid references. Disabled parents synchronize edits but never enroll new accounts.
- Parent deletion either detaches children or deletes them, per explicit administrator
  choice. It never reverses account remediation already performed.

### 4. Validation & Error Matrix
- Invalid filter/status, bound accountId, duplicate statuses, bad config -> reject save.
- Stale parent/rule -> no overwrite. Expected ownership/tombstone races are no-ops;
  a still-pending target with invalid references is a failure, not successful sync.
- Account-list errors are not authoritative emptiness and never cause deletions.

### 5. Good / Base / Bad Cases
- Good: new matching account gets its own rule within the next reconciliation cycle.
- Base: manual rules, templates and global ten-job / per-round 1-8 bounds are unchanged.
- Bad: group pause unpauses an account, or a deleted account is recreated by late finish.

### 6. Tests Required
- Store `groups.rs` and `group_safety.rs`: ownership races, tombstones, CAS, stale
  templates, pause/resume, detach/delete, account cascade, 100+ pagination, no account edits.
- Keep frozen migration checksum and exact-schema/reopen integration test in sync.
- Browser `quality-groups.mjs`: filters, pause/resume, detach, partial batch deletion,
  fresh versions, account menu, 1440/390/320px; no external requests.

### 7. Wrong vs Correct
- Wrong: overwrite every matching account or report all conflicts as success.
- Correct: only own explicitly linked rules, and retain failed pending propagation.

## Monitoring Rule Templates

### 1. Scope / Trigger
- Monitoring templates reuse detection configuration, not the separate account
  templates used by failure remediation. They never create a new request chain.

### 2. Signatures
- Migration `0053_quality_rule_templates.sql` adds `quality_rule_templates` and
  nullable `quality_rules.source_template`; keep frozen migrations unchanged.
- Admin routes under `/api/admin/quality-ops`: `GET templates`,
  `POST templates/save`, `POST templates/delete`, `POST templates/apply`,
  `POST monitoring`. All require AdminAuth and no-store responses.

### 3. Contracts
- Template `{id,revision,name,config}` uses QualityRuleConfig without accountId.
  Real rule saves still require accountId. Applications contain a template id/revision
  and targets `{accountId,ruleId,revision}`; new rules use null ruleId/revision.
- Each account application is an independent transaction returning a success/error
  result. Lock configuration first, recheck template revision and rule CAS, and use
  the database's config/name instead of caller-supplied snapshots.
- Keep one rule per account. Replacement preserves rule id/history and cancels old
  leases through the existing save transaction. `sourceTemplate.id` is a live rule-template
  link: saving a template atomically synchronizes its linked account rules. Template
  deletion retains their last configuration, source snapshot and history.
- Account list responses include nullable qualityMonitoring with ruleId/revision,
  enabled/running/pending, nextRunAt, lastStatus/lastRunAt/lastAction and sourceTemplate.
  Read once for the current page; no per-account browser polling or model-path query.
- Creating an enabled rule or changing disabled to enabled makes it due immediately.
  Ordinary enabled-rule edits use the next configured occurrence; disabled rules stay
  unscheduled. This is owned by `PgQualityOpsStore::save_checked`, covering direct,
  template and group paths. Do not issue upstream requests from the save handler.
  Provider compatibility, account settings, quality ownership and probes are unchanged.

- Synchronization copies detection content, normal/exception cadence, thresholds and
  failure/recovery actions. Preserve each account's monitoring enabled/paused state;
  the template's enabled value is the default for explicit application only. Ordinary
  account scheduling, credentials, quota state and account-template save behavior do
  not change. Action-time account-template resolution remains ID-based.
- Keep standalone rule edits linked: they take effect now; the next rule-template
  revision replaces their configuration. Explicit selection of a different template
  replaces the link. Selecting a template on a group-owned rule transfers ownership
  and leaves a group exclusion, preventing two synchronizers from fighting.
- Save under the configuration lock and validate all linked targets before commit.
  Fail the whole template save on an incompatible target. Cancel old leases/runs and
  advance rule revision on effective config changes. Preserve pending/manual work;
  restart an invalidated running check with the new config. History is immutable.
- Cadence-only updates preserve completed failure counts and remediation ownership,
  clear incomplete overload confirmation, and recompute next time using the existing
  quality/quota cadence selector. Detection/action edits reset temporary evidence.
  When effective configuration is unchanged (for example, a rename), refresh only
  source metadata without rescheduling/cancelling probes.
- The existing 60-second maintenance loop catches up older applied source revisions
  on startup and retries failed templates independently. Claims cannot use a stale
  surviving template; deleted templates and group-owned rules retain their behavior.
  Up-to-date maintenance is read-only, with no per-model-request query or schema change.

### 4. Validation & Error Matrix
- Empty/bound/invalid template -> reject. Name: 1–128 non-control characters.
- 0, >1000, duplicate or invalid target IDs -> reject the entire application request.
- Stale template or rule revision -> no overwrite; account-level conflicts return
  a failed result while independent successful targets remain applied.
- State probes use the trusted native override even for accounts with an old Excel route marker.
- Read failure is not an empty authoritative catalog or an absent rule.

### 5. Good/Base/Bad Cases
- Good: apply a six-hour template to several accounts and preserve their exits.
- Base: legacy rules with SQL NULL source_template remain readable and editable.
- Bad: deleting a catalog entry cascades through active rules, updating historical
  question snapshots, or applying ordinary account templates merely because they were saved.

### 6. Tests Required
- `tests/postgres/quality_ops/rule_templates.rs`: CRUD/CAS, forged snapshots,
  replacement/history, cancellation, Excel guards, account list/detail projection,
  source deletion and unchanged account settings against isolated PostgreSQL.
- `tests/postgres/quality_ops/rule_template_sync.rs`: live propagation, interval-only
  evidence retention, quota cadence, stale claims, atomic rejection, legacy catch-up,
  group ownership transfer and ordinary account-template save isolation.
- Include the table in the exact schema snapshot; run migration/reopen validation.
- Admin validation and API auth/no-store tests cover the new contracts.

### 7. Wrong vs Correct
- Wrong: use browser account-page data as the overwrite version, or trust a posted
  template config. Correct: reread monitoring before confirmation and recheck all
  versions inside each application's transaction.

## Detection Execution

- Optional `intervalSeconds` in persisted rule/template JSON selects fixed delays of
  5–31536000 integer seconds. New UI defaults to 120; absent/null retains the exact
  legacy five-field Cron and timezone contract, never silently migrate old rules.
  Seconds take precedence over retained Cron fields. `next_run` is shared by save,
  template application and completion; checked timestamp addition rejects overflow.
  Initial enabled rules and disabled-to-enabled transitions are due immediately;
  ordinary edits and subsequent rounds retain the delay from save/completion, not
  from the previous start. Keep five-second worker
  scans, global admission, no-overlap and revision fences unchanged; actual starts
  may be later. Old strict-deserialization binaries cannot read seconds configs;
  reconcile configs before downgrade. No schema migration is required.

- Optional `exceptionIntervalSeconds` uses the same 5–31536000 integer bounds and
  is stored in the rule/template JSON. After a completed round, use this delay when
  the final quality status is `incorrect` or the account has an effective exhausted
  quota. Unknown/request errors, including invalidated evidence after account edits,
  use the normal schedule when quota is available; they do not establish recovery,
  clear definitive degradation, increment failure counts or execute recovery actions.
  Effective exhaustion follows the account directory contract:
  an unexpired (or unbounded) exhausted observation without a current credential,
  subject and settings-revision-passing Codex overdraft result. On rule edits, retain
  the last verdict only when detection mode is unchanged. New activation remains due
  immediately. Missing/null exception cadence falls back to the normal seconds or
  legacy Cron schedule without querying quota or depending on newer quota columns.
  Definite incorrect quality needs no quota query. Existing pending overload confirmations
  and business-error triggers retain priority over periodic cadence. Do not change quota
  state or request/account scheduling here.

- `AccountProbe::quality_retest` (target) and `quality_check` (judge) are separate
  from diagnostic `probe`. Both MUST use
  the persistent ordinary coordinator with its fixed-account quality selection. Never
  reuse `start_diagnostic`, synthesize a user API key, or call upstream HTTP directly.
- Only Core's target entry point may set the request-local `quality_retest` marker.
  The OpenAI fixed-target selector loads disabled targets and bypasses cached enabled,
  credential health, quota and cooldown eligibility. It still requires
  an existing in-scope account, live publication, matching credential revision and
  decodable credential. Judges enforce ordinary availability, including quality-owned
  pauses. Neither client JSON nor ordinary requests may request the target override.
- Fixed-account quality requests ignore only the target account's local model
  allowlist/denylist through a Core-only, request-local FrozenAccountScope override.
  Apply it before routing and pass the same scope to normal/queued selection. The
  original directory, other accounts, ordinary requests and client catalogs retain
  their policies; missing/out-of-scope accounts cannot gain access. This does not
  grant upstream model entitlement. Native state probes alone bypass a historical
  Excel route marker; answer checks and judges cannot execute the retired route.
- Provider transport, credentials, fingerprint, UA,
  egress and request interval remain authoritative. Quality checks bypass business
  concurrency and local user-facing model policy; only target retests additionally
  bypass cached availability. This never enables ordinary scheduling of an unavailable
  account or removes upstream entitlement, authentication or quota enforcement.
  A fixed quality account blocked only by its request interval waits within the original
  request deadline and cancellation scope, then reloads live safety facts. It does not
  consume a business wait-queue slot, switch accounts or inherit the ordinary hard-pin
  interval rejection. Redis lease races recheck the same account and interval; they
  must not turn a just-started parallel sample into `NoEligibleCredential`.
  Guard the common business-wait entry, including sticky, fallback and lease-race
  callers: quality work skips admission and returns to direct interval selection.
  Redis must continue rejecting promotion from business waiting to quality execution.
  Quality lease requests use a separate Redis active key in the same account hash
  slot, sharing interval/fence keys but never business active/waiting counts. Keep
  cancellation-safe ownership, deadlines and cleanup; never merely subtract in UI.
  Only explicitly configured
  quality failure actions may pause scheduling or remove selected group memberships.
  Legacy configs default to `none`; auto_restore defaults false. Explicit wrong answers
  trigger actions even when another sample failed; errors alone are inconclusive
  except for the explicit overload sequence defined below.
- Use isolated requests without user continuation or cache keys. The request kind
  is `account_quality_check`. Retain execution/cost audit but exclude it from
  ordinary client usage projections; account cumulative cost remains real.
- Business request/error lists, counts, dashboard totals/trends, diagnostic dimensions
  and account request-health timelines exclude quality successes and failures before
  pagination/aggregation, including existing history. Share the NULL-safe predicate
  in `usage_facts`; identify the trusted combination of request kind,
  `protocol=admin_quality_check` and `client_transport=internal`. Client turn metadata
  can forge request kind alone and must never hide a business request. Preserve NULL
  legacy kinds, unknown kinds and independent ops events with no request row.
- Quality results remain in quality operations. Direct administrator request-ID audit
  lookup, finalization, real account cost and provider feedback remain intact. Do not
  delete raw audit as a substitute for fixing projection scope.
- Core's trusted quality selection skips `RequestCaptureFactory::start` entirely,
  for both targets and judges; no new UI switch. Other requests cannot opt out via
  client metadata. Existing capture files remain subject to normal retention.
  Its audit-only `TraceContext` retains bounded sanitized finalization facts but
  does not emit `request_trace` or `request_dump`, including attempt/exchange clones
  and drop. Probe infrastructure, transport, protocol, timeout and availability
  failures still emit a bounded `quality_probe` warning without raw error text.
  Independent infrastructure warnings remain unchanged.
- Quiet only explicit quality upstream quota/rate-limit payload warnings using the
  existing classifier and structured code/type evidence. Bare/unknown 429, connection
  capacity, authentication, transport, storage and internal failures remain logged;
  ordinary traffic retains its warnings. Logging must not alter error classification,
  cooldown/quota updates, retry decisions, credentials, identity or scheduling.
- Test mixed historical facts against unchanged business projections (including all
  diagnostic dimensions, pagination and independent system errors), forged metadata,
  trusted target/judge capture bypass and HTTP/SSE/WS warning behavior.
- Bound output to 64 KB and request duration to 120 seconds. Inspect completion
  reason; truncated, filtered, tool-only and missing terminal output are not a
  successful answer. Commit the streaming delivery boundary only once.
- Cancellation must be awaited through coordinator finalization, including judge
  timeout. Dropping a live probe future is not cleanup.
- Judge only reference/actual answer data, not the original question; exclude the
  tested account and use an enabled configured group. Parse strict JSON with
  duplicate/unknown/trailing fields rejected. Judge errors never count against the
  target; only its explicit overload sequence can promote request failures.
- Reference judge presets name `candidate_answer`; send that field when the saved
  instructions name it, otherwise preserve the legacy `actual_answer` field. Send
  exactly two escaped values with `reference_answer`, never duplicate the answer
  or include the original question. Do not rewrite saved custom instructions.
- PostgreSQL owns global ten-job admission, five-minute renewable leases and
  rule revision fences. Five-second worker checks cancel changed/deleted rules;
  updates atomically invalidate old results. Do not schedule from browser polling.
- A round has 1–8 concurrent answer/judge samples. Cancellation waits for all active
  requests to finalize and never publishes a partial cancelled round as a verdict.
- One rule per account; enabled is required only for scheduled runs. Manual runs
  use a one-shot pending flag and never enable the schedule. Saving never queues
  an immediate run. Reference: ranxi2001/sub2api f80611d6; unlike its
  per-scan worker cap, CPR keeps a database-wide admission bound.
- Quality-owned scheduling pauses have a separate owner marker for remediation and
  opt-in recovery, not target retest eligibility. Retesting an unavailable target
  does not clear its manual pause; successful checks use the configured recovery action; only legacy autoRestore requires owned
  mutations through the existing policy transaction. Ordinary traffic and judges
  cannot request target retest eligibility or select paused accounts.
- Store action, recovery ownership, config revision and audit commit together. Lock
  runtime configuration before rule/account mutations. Rule/lease/identity fences
  reject stale actions. Same-identity credential rotation does not reset ownership.
- For legacy rules without recoveryAction, full-round pass plus opt-in auto_restore may undo only owned mutations. Explicit
  scheduling commands relinquish pause ownership, including repeated false writes;
  full account forms echoing the unchanged flag do not. Renaming must not prevent recovery.
  Historical independent Excel HTTP 403 pauses supersede quality ownership even when the account
  is already quality-paused. Do not clear auth/quota state. Group restoration requires
  the recorded remaining group IDs to be unchanged and target groups to exist; ignore
  rewritten timestamps of unchanged memberships and restore removed timestamps.
  A pause/delete of the rule never automatically re-enables or regroups its account.
- Runs preserve their configuration snapshot. List queries omit answers; details
  are authenticated and no-store. Retain seven days / 200 runs per rule.
- Regression coverage lives in Core execution, Admin parsing/Cron, API auth,
  Store lease/fence/retention tests and frontend `tests/browser/quality-ops.mjs`.
- Private Admin parsing/Cron and Store usage-predicate tests have exact owner/file
  entries in `apps/gateway/tests/main.rs`. Keep them private, inline, gated only
  by `cfg(test)`, and after implementation items. Do not expose test APIs or exempt
  entire directories. Validate the gateway architecture suite and Clippy with
  `--all-targets`, not only the modified libraries.
- Core quality trace tests must use the public quality executor under
  `tests/engine/execution.rs`, without exposing its private audit constructor.
  OpenAI's trusted quality logging marker remains private: only the exact inline
  `quality_logging_tests` module in `provider/failure.rs` has a test-only exception.
  Reject other files, names, visibility, external paths or non-test gates.
- New persisted tables must also be registered in the exact schema snapshot in
  `crates/gateway-store/tests/postgres/mod.rs`; a frozen migration checksum and
  feature-specific Store tests alone do not cover that integration contract.
- New failure-policy config fields are backward-compatible on upgrade, but older
  binaries using strict config deserialization cannot read them. Do not promise a
  binary-only downgrade; reconcile stored configs and owned account mutations first.

## Manual Checks While Paused

### 1. Scope / Trigger
- Pausing a schedule must not prevent an explicit one-shot check.

### 2. Signatures
- `POST /api/admin/quality-ops/run` retains `{id, revision}` and AdminAuth.
- `QualityOpsStore::enqueue` sets pending; `claim` consumes it under the existing lease.

### 3. Contracts
- Claim eligibility is `pending or (enabled and next_run_at<=now())`, plus the
  existing global admission and lease guards. Completion does not enable a rule.
- Paused manual runs retain configured verdict actions, current configuration
  fences and account checks. No new request route or schema is introduced.

### 4. Validation & Error Matrix
- Pending, live lease, stale revision or missing rule -> existing conflict.
- Accounts with historical Excel markers remain eligible for state probes through the trusted native route.
  A route change fences account mutations, not continued detection or manual runs.
  Historical paused rules remain paused until an explicit administrator action.

### 5. Good / Base / Bad Cases
- Good: pause, request one manual run, store its result and remain paused.
- Base: enabled rules still run on Cron and support a deduplicated manual run.
- Bad: a due Cron time causes a paused rule to run again after manual completion.

### 6. Tests Required
- Isolated PostgreSQL tests cover due-but-paused rules, single-run completion,
  duplicate enqueue, old completion fencing, deletion and Excel route changes
  before enqueue, while queued and while leased. Browser tests cover the same
  paused/queued/running button states without changing the enabled flag.

### 7. Wrong vs Correct
- Wrong: remove only the disabled button condition, or enable the rule temporarily.
- Correct: separate scheduled eligibility from explicit pending work at the store.

## State Probe Mode

- `detectionMode` defaults to `answer` for legacy rules. `state_probe` is one round
  of at most two serial HTTP SSE quality requests, 60 seconds per request, with no judge.
  Each shot shares one absolute deadline across interval waiting, preparation and
  response collection; completion of selection must not start another timeout window.
  Answer checks keep 120 seconds.
  It uses the ordinary coordinator, fixed account, credentials, request identity, quota,
  request interval and safety gates while bypassing the business concurrency cap.
  No direct upstream client or
  diagnostic availability bypass is allowed.
- `GenerateRequest::quality_probe` is trusted in-process context, never populated
  from client JSON. OpenAI also requires `AttemptContext::is_quality_check`.
  Each step sends at most once; ordinary retries invalidate the comparison instead
  of turning it into a State collector.
- Compare complete successful HTTP responses only: first State required; a nonempty
  different second State is suspect, equal/absent second State means no observed
  replacement. This follows reference PR 132, not a proven model-capability test.
  Do not add assumptions about State length or mandatory route cookies.
- First request has no State or account cookies; second carries only the transient
  State and optional `__cflb` / `__oailb` from the first response. Account Cookie
  persistence and ordinary session capture are disabled only for these requests.
  Stored results contain status, transport, length and comparison, never raw values.
- Each probe shot has a distinct session anchor before normal account identity and
  affinity derivation. Keep QX account-scoped projection; do not let identical probe
  prompts derive the same session or change ordinary client sessions. Probe payloads
  include the reference instructions, parallel-tool setting and encrypted-reasoning
  include field without modifying normal question or user requests.
- Preserve configured proxies, UA, fingerprint, identity and IPv6 selection policy.
  Each shot independently follows random/round-robin egress; the probe never pins an IP.
  State probes force HTTP because WS opening metadata is not response-local evidence.
  A proxy URL cannot prove that its public IP remained stable.
- Definite incorrect/degraded results and a completed explicit overload sequence
  invoke the configured policy. Other inconclusive, request errors and cancelled
  rounds do not. Existing auth and quota feedback remains unchanged.
- Native state probes keep their trusted fixed-account route and cannot be forged by client
  JSON. Answer checks and judges use the ordinary native eligibility contract.
- Ordinary template application and recovery preserve identity, model, policy-scope,
  revision and manual-edit fences. Independent historical pauses must not be auto-cleared.
  Old Excel-only ownership cannot reconstruct a complete ordinary template snapshot.
- Changing detection mode clears the latest rule verdict but retains mode snapshots
  in historical runs. Keep existing owned scheduling/group recovery behavior intact.

### Account changes during State comparison

`quality_probe::rejected(AccountChanged)` keeps the existing Unsupported/NotSent
control flow and inconclusive report, but attaches an existing ProviderDiagnostic
with stage `quality_probe` and code `account_changed`, plus the concrete client
message that account/egress state changed during the check. The provider does not
retry or bypass the identity fence. Ordinary scheduled checks and quota recovery
continue unchanged; no quota-exhaustion parking or additional scheduler is added.
The regression asserts the reason, verdict, diagnostic and absence of retry intent.

## Template Failure Threshold

- `excelFailureThreshold` defaults to 1 for legacy configs and accepts 1–100.
  New UI drafts explicitly set it to 2 without migrating saved rules/templates.
  Count definite incorrect rounds, never individual parallel samples. A correct
  round resets progress; unknown/request errors neither increment nor reset it.
  Two confirmed overload tests count as one failed round under this threshold.
- Persist progress in `quality_rules.recovery.excel_streak`, retaining unrelated
  recovery ownership. Count only after existing lease/revision fences within the
  finish transaction. Duplicate or stale completion cannot add evidence.
- Evidence is scoped to account identity and the existing outbound/policy action
  scope. A changed identity, UA, proxy or egress policy cannot inherit old progress.
  Saving any rule clears progress without queueing an immediate detection.
- Reaching the threshold applies the ordinary account template with its existing
  account/reference guards and audit. New recovery templates apply after a full healthy round; omitted recoveryAction retains legacy auto_restore.
- No migration is required for the JSON addition, but old strict-config binaries
  still require stored-config reconciliation before a downgrade.

## 动态账号模板动作

- `failureTemplate` 和新 `recoveryTemplate` 保持 `{id,revision,config}` 传输格式；实际关联依据 ID。
  保存、执行均读取账号模板目录最新配置，客户端快照不具权威性；执行历史记录本次实际采用的模板。
  列表批量读取最新引用；历史运行不能被今天的目录改写。监测规则模板的 sourceTemplate.id 为动态规则关联；参见 Monitoring Rule Templates。
  分组应用/纯暂停的配置校验只按账号模板 ID 比较引用，其余规则字段、分组过滤器及 revision 仍完整校验；
  不得把展示时刷新的模板快照误判成规则修改。处置模板版本变化或监测开关不得清除仍有效的旧恢复基线。
- `recoveryAction` 为 `none` / `apply_account_template`。新配置明确选择；缺失时兼容旧 autoRestore，
  不擅选恢复模板。异常与恢复不能选择同一模板。正常整轮即可应用恢复模板，不要求之前成功异常处置。
- 业务调度 enabled 与监测 enabled 分离。停用账号可以检测和应用模板；模板 enabled=true 可重新启用。
  人工修改后下一次新证据仍可动作；检测过程中 action_scope/身份变化则本次 unknown/evidence_invalidated，
  清除受影响异常计数，不处置。暂停监测取消租约、待执行和确认；显式手动一次检测继续支持。
- 凭据、到期、额度及历史独立保护仍阻止动作；模板不得更改认证、额度或封禁事实。
- 比较模板实际控制字段：enabled/concurrency/weight/groups，显式 icon/credential proxy/State/request proxy/
  model access/egress，以及未选择 preserve 的 outbound proxy。忽略模板名称/版本、未提供字段；
  groups/model sets 顺序不影响相等。相同则 template_unchanged/recovery_template_unchanged，不写账号或发布配置。
  幂等范围须与公共模板 helper 一致：直连/代理选择隐含的 IPv6 重置只控制 OpenAI，不能让其他平台每轮重复套模板。
- 配置锁 → 模板共享锁 → egress → account；沿用普通模板 helper。保存点原子回滚设置冲突，
  返回 template_blocked_settings；存储不可用回滚整个结果事务。成功动作、审计、配置发布和结果同事务。
- 目录缺失 template_unavailable；分组/代理缺失 template_blocked_references；账号保护 template_blocked_account。
  模板版本变化本身不是错误。旧 autoRestore 的 before/after 所有权恢复继续保留，但不能挡住新的失败模板比较。
- 验证覆盖：真实 PG 动态修改、停用账号、首次正常恢复、编辑中证据作废、重复应用、部分字段、引用缺失、
  事务冲突、全部 egress 模式和旧恢复兼容。普通导入/重登模板的版本选择合同不变。

## 明确过载快速确认与业务错误触发

- `AccountProbeError::is_upstream_overloaded()` 仅匹配结构化精确错误码 `server_is_overloaded`，
  不按 HTTP 状态、GatewayErrorKind 或消息文本识别。独立判题失败不构成被测账号过载。
- 第一次测试过载，在 finish 租约/revision/账号 scope 校验后保存 `recovery.overload_confirmation` 并设置 pending。
  复用工作队列下一周期快速确认，不等待普通 interval/cron，遵守十任务全局准入及账号请求间隔。
  两次连续同 scope/identity/model/mode 的明确过载，第二次记为一轮 incorrect，调用普通轮数阈值。
  多个并行过载样本或 state probe 内部两次 HTTP 请求不能充当两次确认。
- 正常、直接异常、其他错误都结束过载配对；直接异常自己计一轮。旧 overload_streak 不作为新证据。
  正常整轮清零失败计数；unknown/request_error 不增加失败计数。保存/暂停取消确认；重复 finish 不累加。
  分组原子暂停同样清除确认与异常计数，不依赖后续逐账号同步成功。快速确认租约中断时清除旧样本并重新排队，
  新一轮不能沿用中断前的样本；已完成首测且尚未开始确认的 pending 可以跨进程重启保留。
  原始答案仍保留 overloaded/requestErrors，不能伪装成错误答案。首次显示 overload_confirmation_pending。
- 日常业务上游 HTTP 503 **或**结构化精确错误码 `server_is_overloaded` 在已有 request finalization / intermediate ops-event 持久化路径按 account_id 索引安排 pending；HTTP 200、无 HTTP 状态的流内错误也适用。
  排除 admin protocol、quality/connection/prewarm request kind 和过期事实。实际上游状态码独立于发送状态；本地 503 没有上游状态或明确过载码，不触发。触发事件本身不算检测样本，也不增加异常轮数；消息文本不作为错误码证据。
  pending/运行中/关闭监测合并或跳过；FOR UPDATE SKIP LOCKED 避免业务等待质量锁。无需全池扫描、配置发布或新无限任务。
- 测试覆盖两次过载合一轮、阈值 1/N、错误中断、重登/编辑/取消、跨实例确认、业务中间/终态 503、
  排除自触发、本地 503、去重和配置版本不变。所有验证使用隔离主机与合成请求。

## 额度恢复即时复测

- 新增迁移 `0116_quality_quota_recheck.sql` 仅添加两个可空内部时间戳；不回写账号或规则配置、额度事实、身份与历史。
- `write_observed_quota` / `apply_provider_quota_access` 在原 CAS 写入里记录真正的 exhausted → allowed 转换时间到 `provider_accounts.quality_quota_recovered_at`。
  重复 allowed、旧凭据版本、旧额度文档和旧访问状态不能制造恢复事件；额度文档与访问状态各自的时间栅栏保持独立。
  不新增业务路径数据库往返，不在账号写入中获取质量规则锁。
- 既有五秒质量 worker 在 claim 时把恢复事件、已到达的 `quota_reset_at` 或 `quota_exhaustion_deadline` 转为 pending；每次最多 100 条，沿用全局十任务准入及租约。
  只对开启监测的规则触发；不会解除账号调度停用，不刷新上游、不修改额度状态，也不把推测的重置当作质量正常。
- 仅当前租约完成后，将该轮的 **开始时间** 记入 `quality_rules.quota_probe_checked_at`。旧数据回退到 last_run_at / updated_at。
  领取记录使用取得配置/准入锁后的 `clock_timestamp()`，不能沿用事务启动时的 `now()`；否则等锁期间的恢复会在完成后被重复触发。
  同一过去时间点不重复触发，跨进程与历史清理仍去重。运行中出现的更晚恢复会在完成后复测；中断、取消或过期 finish 不吞掉待验证事件。
- 复测后由统一 cadence selector 选频率：本轮明确 `incorrect` 或有效额度耗尽采用异常频率；其他无法判断/请求错误且额度可用时采用正常频率。
  改为正常频率不代表质量已恢复，不清除已有明确降质记录，也不执行恢复动作。普通过载双测、异常轮数阈值、处置/恢复模板、身份与编辑栅栏均保持原规则。
- 规则保存与质量模板同步使用同一判定。额度恢复触发只消费一次，即使复测仍无法判断，也不能循环立即重测；后续沿正常间隔。
- 回归：真实隔离 PostgreSQL 覆盖两个写入口、双时钟旧观测、并发规则锁、定时重置、租约中断、监测暂停、运行中恢复、重启/历史清理、迁移全行保留及业务 HTTP/SSE 过载码触发。
