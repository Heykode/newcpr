# Reset Credit Consumption

- Admin-only `/accounts/reset-credits/history?page=1&search=...&before=...` returns ten
  confirmed batches per page, account display names and hasMore. It is separate from the
  active-job poll endpoint (recent thirty plus pending). Search is a literal substring of
  account ID/name/custom name/email; deleted accounts remain searchable by ID. The server
  cutoff excludes subsequently created batches. Reading history never refreshes or redeems.
- UI shows multiple batches, account search and paging, preserving original batch/account
  IDs for explicit unknown-result retries. Query-only inventory and consumption remain separate.

- Single-account and batch consumption both pass through `AccountsService.consume_reset_credit`.
  Preserve existing credential refresh and provider transport. Do not introduce model scheduling,
  alternate egress, fingerprint changes or transport retries.
- PostgreSQL owns operation identity, active-account exclusion and batch progress.
  Persist the request ID and exact card before forwarding; a completed request replays its stored
  result. Unknown results block new operations for that account indefinitely until resolved.
  Only an explicit retry may reuse the original request/card after the protection interval.
- Batch previews deduplicate accounts, select one available unexpired card with earliest expiry,
  and never guess across reset types or missing expiry metadata. Confirmation activates a frozen
  preview only once; execution rechecks the same card. A changed inventory skips rather than
  substituting another card. No automatic new-ID or next-card recovery is allowed.
- Worker claims are serialized by a short database transaction, with three global execution slots.
  The lock is never held over HTTP. Expired running claims become unknown, not queued.
  At a due check an interrupted automatic batch may be closed only from a completed
  redemption matching its job, original identity, request and exact card. Keep
  unknown ledger entries blocked. Late readback cannot clear newly observed inventory.
  Identity snapshots and claim tokens fence changed accounts and late completions.
- Readback failure after confirmed consumption cannot become another consume attempt.
  Refresh inventory and quota on bounded deadlines; retain success and show readback warnings.
- API cache reads never call upstream. Cached failure is unknown, never zero.
  The consume ledger is not request-log retention data and must not be cleaned as ordinary logs.
- Migration 0060 deliberately leaves 0059 for parallel work. Do not change frozen migrations.

Verification: earliest-expiry/type unit tests, real isolated PostgreSQL deduplication/recovery,
authenticated API routes, single-account OAuth same-ID regression, batch UI cancellation,
confirmation replay, pending-operation restoration and responsive synthetic browser fixtures.

## Automatic Account Policies

### Scope / Trigger
Account-scoped opt-in reset-card checks, not paid Codex balance spending or a Core hook.
Reuse AccountsService, existing identity/egress, ledger and three batch execution slots.

### Signatures
AdminAuth/no-store GET `/api/admin/accounts/reset-credits/automatic?accountId=...`;
POST same route: `{accountId,revision,config:{enabled,fiveHourUsedMillis,sevenDayUsedMillis,onLowWeeklyQuota,maxWeeklyRemainingPercent,expiryEnabled,expiryLeadMinutes,alsoOnExpiry}}`.
Result: `{accountId,revision,config,checkedAt,nextConsumeAt,message}`. Migration 0067 adds policies/jobs.
Default off, thresholds 100000; integers are thousandths of one percentage point.

### Contracts
- Legacy mode accepts zero or 100..100000; zero ignores that window. Both zero skips legacy checks.
  Only AccountWide 18000/604800-second windows qualify, not feature buckets.
  Require fresh post-refresh timestamps, finite used percentages and future resets.
- Durable 120-second check leases, at most three across instances, bounded scans and
  approximately 60-second due times capped by the next planned expiry in all
  enabled expiry modes. A scheduled wake-up never grants independent consumption.
  Disabled policies and disabled accounts are excluded from new checks. Account
  disablement preserves the editable policy, releases an interrupted check on
  completion, hides future use times and blocks unsent automatic work. Recheck
  enablement at queue, claim, execution and first durable permit; do not revoke
  admitted operations or change explicit manual and batch behavior.
- Native Codex OAuth only. Bind creation/upstream identity, not token revision;
  normal refresh preserves authorization. Replaced/deleted identities do not inherit it.
  Templates/imports do not overwrite the independent policy table.
- Freeze earliest eligible card and request ID; recheck policy, identity and manual
  operation fences at queue, claim and consume. Refresh quota again for quota-dependent work.
  Always recheck the exact card before a new consume, including independent expiry.
  Never change account enablement, ordinary routing or fingerprint settings.
- Legacy mode records last_trigger atomically with begin_consume, not enqueue. Unsent cancellation
  can be checked again. Sent/unknown operations keep the original request. Unchanged
  high usage with a new timestamp cannot spend another card. Confirmed recovery rearms.
- Unknown results block indefinitely; explicit original-ID resolution remains possible
  after disabling automation. Disabling cannot undo an already admitted request.

### Validation & Error Matrix
Missing admin -> 401; JSON schema -> 422; threshold -> 400; stale revision/non-native
enable -> conflict; missing store -> 503. Missing/stale quota blocks quota-dependent use.
Invalid or previously consumed cards must not be substituted.
Consume success plus readback failure -> success with warning, never another card.

### Good / Base / Bad
Good: 75.5%/0 checks only five-hour usage. Base: old accounts stay off.
Bad: assume a new observation timestamp proves the upstream reset took effect.

### Tests Required
Isolated PostgreSQL: CAS, identity/token rotation, concurrent claims, manual competition,
queued/claimed disable, unknown retry, unchanged quota, zero windows, unsent re-enable.
Run migration/reopen, API validation and synthetic mobile/desktop UI; no real redemption.

### Wrong vs Correct
Wrong: mark a cycle spent at enqueue, suppressing valid checks for days after cancellation.
Correct: legacy mode fences the durable consume permit; weekly mode fences only confirmed redemption under the same ledger lock.

## Weekly remaining quota and mixed expiry

- `onLowWeeklyQuota` defaults false. When enabled it ignores legacy five-hour, weekly-used
  and `expiryEnabled` triggers. Only AccountWide 604800-second quota with a future reset qualifies.
- `alsoOnExpiry` defaults false even for old weekly policies with a hidden `expiryEnabled`.
  With both weekly and `alsoOnExpiry` enabled, a freshly verified card in its expiry window
  bypasses the weekly threshold and recovery wait, never a pending operation or identity check.
  Bound quota reads by the planned expiry at inspection and before sending. Re-evaluate
  after quota refresh, including failure. A weekly job can reach independent expiry
  after enqueue. Re-evaluate the frozen card against current time at every admission,
  requiring matching inventory from this check and observations at most 90 seconds old.
  A rolled weekly window cannot block that path or authorize an unrelated card.
  Keep the earlier planned wake-up on a failed check. If it has already passed,
  schedule a bounded read-only recheck while the card is live, never a consume retry.
  Never reinterpret a weekly threshold as legacy opt-in.
- Finite used values are clamped to 0..100; remaining must be strictly below 100 and at or below
  `maxWeeklyRemainingPercent` (missing threshold means 0). Missing/invalid evidence does not consume.
- Migration 0090 persists `awaiting_weekly_recovery_since`. Set it only after the matching ledger
  claim confirms `reset` or `already_redeemed`, never at enqueue/begin. `no_credit` and
  `nothing_to_reset` permit later checks; ambiguous results retain existing unknown-operation fencing.
- Migration 0130 adds `recovery_check_at`. Save the first deadline in the same
  transaction as confirmed automatic redemption, before immediate quota readback.
  Schedule checks at 10/30/60/120 seconds from confirmation, then five minutes
  from the latest check. Do not replay missed deadlines or stop on empty stock.
  Early discovery wakes may end the wait using a confirmed cached weekly
  observation newer than the redemption. Otherwise retain the deadline. A cached
  read never authorizes a new use. Independently authorized expiry remains eligible.
  In legacy mixed mode, recheck a due cached card even below both usage thresholds,
  retaining the optional weekly condition and the final same-card check.
- Only a newer observation above the threshold (or a full window) with no pending
  Provider weekly confirmation rearms the weekly trigger. Expiry-only requires
  positive weekly remaining. Exhaustion of another window does not extend this
  check or become an authorization to route. A moving reset timestamp alone is not recovery.
  Policy edits on the same identity preserve the fence; explicit reauthorization of changed upstream
  identity clears old identity's recovery and legacy trigger fences. It does not enable the policy.
- Reuse existing per-account worker and durable ledger; do not add a second global automation worker.

## Planned reset priority

QuotaResetPriority may use a future automatic card-consumption time as a weekly
sorting hint, only when a real weekly reset is later. It never makes an exhausted
account available or alters quota facts. Use the same deterministic expiry jitter
for the plan and the executor. Read the existing identity-bound inventory and
exclude consumed, running, unknown, quota-dependent expiry and queued plans.
Independent mixed expiry qualifies regardless of the weekly threshold. Skip
lookup for other strategies, non-weekly weights, diagnostics, cached projections
and single-account pools. Timeout after 50ms and retain normal sorting on failure.
The account panel shares the identity, pending operation and redemption filters
with scheduling. It may display a conditional expiry without affecting sorting.

Confirmed `reset` or `already_redeemed` clears the matching cached card in the same
transaction as the consumption ledger, including disabled policies. An unspecified
card invalidates the old inventory; an unrelated returned card leaves it intact.
Preserve policy identity fencing. Cleanup does not issue another upstream consume.
