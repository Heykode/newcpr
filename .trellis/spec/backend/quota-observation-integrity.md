# Quota Observation Integrity

## Owners And Authority

Protocol parses quota-only facts. Transport stamps observations when received.
Provider execution chooses passive-write authority. The existing quota service
owns persistence and recovery; PostgreSQL independently fences document and
access clocks by credential revision. Do not add a second scheduler or epoch.

`QuotaRefreshAuthority::PreserveAccess` on a passive failure preserves access and
does not learn plan changes. Active refresh retains its established recovery
policy. Failure-triggered usage readback is scheduled only when the account
explicitly enables `autoUseQuotaCredits`; fresh usable credits may restore access. Passive
failure observations preserve access authority. Successful OAuth inference clears
cooldown but does not itself grant quota access: fresh subscription observations
determine exhaustion, including a fully consumed window.

Transparent terminal-only responses can lack canonical completion facts. Observe
their explicit successful terminal for quota only; do not change canonical
billing, raw delivery, affinity or continuation to obtain that evidence. EOF,
malformed terminals and explicit failed statuses are not success.

## Capture And Merge

- Carry `CodexRateLimitObservation { rate_limits, observed_at }` through buffering.
- Sort a buffered batch by capture time. Preserve reached limits after each
  partial window, then persist the batch once. Never stamp old opening headers
  with failure or flush time.
- Only `ObserveAccess` may fill a delayed, non-mirrored general bucket. Its
  capture time must precede the document but follow both the general and access
  clocks. Never replace newer named buckets, active source, plan or credits.
  A delayed `/usage` replaces older credit facts, including missing balances
  and restrictions, as a normal refresh would. Compare passive credit flags,
  limit reason, spend control and overage limit at their own capture times.
  An explicit true or false supersedes the same older field only. A balance
  update alone cannot clear a spending limit, or vice versa.
  Old documents without a general clock use the document time; explicit null
  means no general reading yet.
- Check each passive weekly reset against the latest accepted general window,
  including a reset without a percentage. Fall back to the matching scheduling
  reading and its progress when the boundary is unavailable. A regression of
  more than 60 seconds rejects that sample's entire general bucket and related
  metadata, not independent named buckets. Re-evaluate after a CAS conflict.
  Active observations can still correct a reset.
- Keep equal-duration primary and secondary readings separate. Carry progress
  across a slot change only for an unambiguous match. A reset-only window
  participates in that match even without a scheduling reading. Retain confirmed
  boundaries across short-only or undated samples and restarts, without adding
  missing windows to display, ranking or daily usage. An explicit `reset_at: null`
  is valid; discard legacy progress missing the field without discarding the
  quota snapshot or access decision. Rebuild on the next valid reading.
- Metadata-only samples advance an existing document's CAS version, not the
  quota-window clock. Without an existing observation, retain metadata for the
  first window in that batch; do not write an empty quota or report invalid data.
  Fence merges, nonempty settings saves and warmup claims on the document
  and access versions. PostgreSQL and the memory store reject same-version
  merges unless the delayed general write advances access before the document
  time. Retry with current settings only for the same provider and credential
  revision, without refetching upstream.
- Current SSE/WS error headers use the Codex quota whitelist. Exclude plan,
  authentication, Cookies and turn state. Respect SSE event labels when JSON
  omits `type`; do not rewrite downstream error bytes.
- Follow official `0d444923` (v3.44.0): ordinary Responses, Live, usage refresh
  and text/compact observations keep generic `x-codex-*` windows in `codex`, even
  when `x-codex-active-limit` is `premium` or another name. Header prefixes own
  the buckets; active-limit alone does not reassign ordinary model quota.
- Only image generation/edit endpoints use `parse_image_rate_limit_headers`.
  Move a generic window only if the active limit is `image_gen` or
  `imagegen_premium` and its own key is absent. Preserve explicit named
  buckets, including a name-only entry. A non-image marker such as `premium`
  leaves the generic window in `codex`, updating the existing weekly window
  rather than duplicating it. A dedicated image window must not overwrite
  that weekly window or independently change its access state.
- Carry the image endpoint context through both successful JSON responses and
  `OpenAiFailureContext`; preserve capture time and passive-write authority.
- Verify parser positive/negative cases, ordinary premium headers exhausting
  core quota, and image generation/edit success/failure in the existing Provider
  tests. The old global active-limit reassignment rule is retired; do not restore
  it to satisfy v3.43.1 assertions.

Historical quota observations use the same canonical window parser as current
snapshots. Follow v3.51.0 `history_window -> observed_quota_window -> quota_windows`:
merge only the recorded response into an empty document, discard default windows
that mirror named buckets, and match the exact window key. Never borrow a current
snapshot to fill a missing historical bucket. This shared native parser does not
enable the excluded plugin quota-history query API.
When the generic primary matches a named primary, drop the generic copy only if
the same named bucket also matches any meaningful generic secondary. A zero
secondary with neither duration nor reset is a placeholder, not an independent
window. Apply this check before weekly readings and snapshot replacement.

## Reset Facts

For explicit quota exhaustion, accept positive numeric or numeric-string
`resets_at` only when future and representable. Otherwise use a positive,
checked `resets_in_seconds`. The relative fallback is anchored when the error
classifier parses the envelope; it is not an exact socket-arrival clock.
Never convert ordinary Retry-After into a quota reset or a missing reset into
permanent exhaustion. Exhausted reset checks start after 10 seconds, retry no more
often than 30 seconds for the first five minutes, then five minutes. Unknown/future
resets retain the 30-minute fallback; ordinary accounts retain their previous cadence.

## Credits And Reset Recovery

Adapted from upstream #469. `has_credits=true` or `unlimited=true` is sufficient
only without explicit spend-control exhaustion or a non-subscription limit reason.
Numeric balance alone is not proof. Preserve all displayed subscription percentages.
Credits are disabled by default. Explicit opt-in plus usable fresh evidence permits
`CreditsAvailable` access while retaining subscription reset facts; turning the
option off revokes credit-only access, including late writes fenced by the SQL trigger.
Fresh permitted credits clear recovery markers; never retry the business request because the
background readback restored access. Credential revision and independent access
observation fences remain authoritative.

When opted in and credit availability is unknown, only a qualifying exhausted
general window may admit one real request per exhaustion batch. A repeated
exhausted observation does not create a new batch. Revalidate the account after
lease acquisition, retry changed snapshots within the existing budget and return
an unused claim on admission conflict. Do not reissue a sent probe on restart.

After every recorded exhausted window reset has passed, a fresh explicit allowed
observation can recover even if displayed usage is still 100%. Unknown resets,
windows not yet reset, and boundaries older than the latest denial retain the
existing recovery rules. A change between known, distinct plans can also recover
early when access is explicitly allowed and at least one general window is
reported, all with known nonfull usage. The new plan must come from that same
`/usage` response, never from the merged display metadata. Retain the original
plan when metadata changes after a passive denial, without counting a recovery
observation. Persist the exhausted plan across incomplete refreshes; aliases
and family refinements do not qualify. A new denial
starts recovery on the new plan. Duplicate/out-of-order observations cannot advance recovery.
Test credits depletion, spend/workspace limits, delayed readback after newer denial,
multiple reset windows and failure throttling on isolated stores.

## Validation

Cover HTTP errors, HTTP SSE, WS, State probes and standalone JSON callers.
Keep success recovery, original raw error, plan, identity revisions and
HTTP/WS fingerprint assertions. Test original sample time, out-of-order batches,
stale-success access, malformed reset and active-only named buckets.

The in-memory account store must emulate PostgreSQL's independent access clock,
including a quota snapshot with no access timestamp. Real PostgreSQL/Redis tests
must run against disposable stores, not silently skipped integration targets.
Do not reset an existing account, rotate its credential or replace a running
container to make validation pass.

## Acceptance Boundaries

Local and Linux protocol/provider regression, real PostgreSQL account tests,
Redis credential tests and application bootstrap tests cover this change.
An isolated full application with synthetic upstream verifies failure authority,
successful recovery, error-envelope quota facts and independent named buckets.
Keep successful synthetic inference distinct from a real-upstream quota denial.
An upstream rejection verifies error handling, not successful inference or WS
acceptance. Do not clear exhaustion to turn such a result into a pass.

Operational evidence stays outside Git. Capture a pre-test container baseline,
use independent stores and resource limits, and retain failed attempts alongside
successful reruns. A test-store capacity failure or an unresolved pre-send lease
failure is not proof of an upstream quota or identity defect. Do not fold lease
redesign into this quota patch without a separately verified cause and scope.

## Live Error Evidence

Treat upstream `invalid_encrypted_content` as an input/history rejection, not
proof of credential corruption. The existing mapping to
`continuation_recovery_required` can coexist with `continuation_requested=false`:
the rejected data may be full replay input rather than a native previous-response
binding. Do not repair telemetry by mutating error semantics, dropping opaque
history or allowing unproven post-send replay.

Acceptance should pair each intentionally malformed request with a valid request
and assert credential/quota state, finalization and lease cleanup. For encryption,
first obtain valid upstream history, verify unmodified HTTP/WS replay and compare
outbound hashes, then mutate one character and restore the original. A fabricated
bad ciphertext alone neither tests preservation nor establishes production cause.

Use successful trace `upstream.connection` events for connection-reuse proof;
dedicated connection-failure columns may be empty on successful turns. Client-Key
rate rejection, upstream quota denial and account authentication failures are
different test outcomes. A one-account run cannot validate account-switch
cleaning, and unchanged tokens/device identity do not imply an unchanged
credential CAS or Cookie material.

## Window Recovery (v3.54.5 target)

`QuotaState.limit_window_minutes: Option<u16>` belongs to the latest exhaustion
fact. Persist it as `provider_accounts.quota_limit_window_minutes` via migration
0100, carry it through every account query, and clear it on allowed/unknown access.
An older quota document may update independently but cannot replace a newer access
clock or window hint. Credential revision fences apply to both writes.

Match a positive denial duration to exactly one generic account-wide window;
named buckets never identify a subscription window. Preserve other reached
windows. With no matching baseline, a future denial reset creates an unmatched
boundary. Recovery after that boundary needs explicit allowed access and all
previously known generic windows with known nonfull percentages. Time alone
never grants access or changes displayed percentages.

NewCPR also handles an early weekly reset when a passive snapshot has already
replaced the exhausted window. For an unmatched `UsageLimitReached` with both
the generic 5-hour and 7-day windows, require a weekly hint or an unhinted
deadline beyond the short period and within a week of denial. Two consecutive
fresh active queries must each satisfy the complete allowed check above, show
weekly usage below 10%, and place the new weekly start after the denial and
no later than the observation. The new end must advance past the denial reset
and not move backwards between confirmations, allowing one second of timestamp
drift. A named window still full at the denial boundary blocks early recovery.
Keep the optional first observation in `unmatched.early_week_reset`, scoped
to the existing denial and freshness clocks. Legacy documents start without
that evidence. A failed check breaks the pair. Preserve normal due recovery,
pending windows, polling frequency, and the authority of manual and worker
refreshes. Passive observations do not count towards the pair.

Two fresh known nonfull observations may recover a pending window when access is
explicitly allowed, even while reset keeps advancing. Missing percent/window or
a reached limit breaks consecutive evidence. Unknown access retains the same-window
nonforward rule; a forward reset plus usage below 10% still proves a new window.
An unknown baseline must first be anchored. Duplicate, out-of-order and
pre-exhaustion observations cannot advance evidence. Legacy numeric candidate
records preserve pending baselines but need fresh confirmation after upgrade.

Disabled OAuth accounts still receive initial and periodic quota observations;
selection, catalog prewarm and bucket warmup remain restricted to enabled accounts.
Refresh success never enables an account. A pending account-level denial does not
turn every displayed window into 100%; preserve measured and unknown percentages.

Validation: unmatched reset, unique/ambiguous duration, drifting reset, missing
percent, newer denial, stale observation, legacy candidate, disabled initial/reset
maintenance; real PostgreSQL must verify independent clocks and hint clearing.
Good: two fresh allowed 40% observations restore a drifting window. Base: known
reached windows remain blocked. Bad: infer recovery from elapsed wall time alone.
Wrong: zero the UI or reuse an old candidate. Correct: keep measured usage and
require the current denial's fresh evidence.

## Quota Bucket Warmup (v3.50.0)

Passive successful requests and semantic output record per-generic-bucket usage timestamps even
at rounded zero percent. Active refresh preserves this evidence; named/image buckets do not mark
generic subscription use. Bucket progress is durable and separate from quota observations.
If `premium` is only a marker and the sole observation is a generic bucket with
a real window, keep `active_limit` intact but record usage against `codex`.
This applies to delayed general readings too: preserve the newer active marker
and use the original request's capture time for the usage evidence.
Do not extrapolate this exception to a dedicated bucket, unknown marker,
metadata alone, or a failed request without usage evidence.
The worker rechecks five minutes after a registered reset and claims one combined request only
when the enabled bucket is still unused. A CAS fences credential revision, progress revision,
settings, observation time, enabled/access/pause state and model policy. Configuration or identity
changes cannot reuse a stale claim; ordinary credential rotation keeps same-identity progress.
No automatic replay after an ambiguous claimed request. Global Cron uses the same warmup sender,
records successful use, skips quota-paused accounts and remains independent from
per-bucket opt-in. Existing account egress,
credential ownership and local observation clocks remain authoritative.

To detect early resets, the bucket worker can refresh usage after 30 minutes without a
general quota observation. Require an opted-in general window longer than five hours,
previous nonzero or limit evidence, a future reset, an allowed model and no pending credit
reset for that window. Plan-only and named updates do not postpone the check. Skip active
cooldowns (including protection pending recovery). Exhausted, paused and expired used
windows stay on the regular quota schedule, including its reset grace.
Reserve one account-wide `next_probe_at` by progress CAS before fetching; failure,
cancellation and restart retain the interval. Budget extra checks across 30 cycles, never
charge normal due warmups against that budget. An early clear starts the same five-minute
idle recheck at observation time; it does not immediately generate a model request.
Persist the first observed clear of a previously used, opted-in general window
with the quota snapshot. Further zero readings or named updates must not move
that boundary past rounded-zero usage, including across a worker restart.

Use each observation's own capture time for its bucket-use evidence, not the maximum
time of the buffered batch. A newer active refresh wins even if an old stream completes later;
recheck freshness after each CAS conflict. Preserve the independent access clock.

Successful reset-credit consumption (`reset` or `already_redeemed`) registers only enabled
weekly generic buckets five minutes after confirmation. Persist the most recent redemption
request/card identity to keep retries idempotent. Compare precise usage time against the
consumption start; same-second prior usage must not cancel the new warmup. Decode legacy
integer-second progress and usage timestamps alongside precise timestamps.
