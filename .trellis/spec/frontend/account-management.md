# Account Management Contracts

## Unified maintenance directory

- Keep one sidebar entry at `/team-maintenance`. Redirect the old relogin route with its query intact. One directory poll feeds settings, account selection, team details and the responsive list.
- Only explicit team.mother registration earns a visible, nonshrinking role marker. Preserve it after long names on narrow screens; do not infer registration from a plan. Workspaces with missing or failed snapshots do not establish member roles.
- Preserve cross-page selection but clear it on role, mother and workspace changes. Do not silently drop registered mothers from mixed team commands: disable the whole action and recheck pending targets. Generic maintenance remains independent of the current team.
- Compare managed proxy bindings by ID. Disambiguate duplicate names in the list and selectors. A shared test IP does not establish binding identity.
- Show one maintenance route for a mother. Registration preserves it. Present the old mother proxy for explicit reconciliation only. Batch credential settings distinguish omission, explicit null and a selected proxy ID.
- Team enrollment defaults to preserving both child routes. Allow returning to preservation after choosing an override. Omit unchanged fields and keep an explicit credential reset distinct from omission.
- Keep the space desk and original team commands on the same confirmation path. Freeze each personal source and separately confirm a batch transfer or subsequent removal. Drop a checked mother when its selected workspace changes or disappears. Count a shared workspace once and keep unknown capacity distinct from zero.
- Scope history, reports and reviews to the selected mother and workspace where applicable. Identify active reviews across workspaces even if their original workspace disappears. Abort stale reads and exports. Apply one filter to visible tasks and both exports; never expose controls for a hidden batch. Label manual seat and number confirmations as such.
- Keep contact groups independent of scheduling groups. Display inbox messages as plain text only. Mailbox configuration stays on the server and deletion affects only local copies.
- Keep automatic seat recovery separate from manual review records. Show preparation, dwell, switch, removal and release verification explicitly; manual exit is not automatic success. Login preparation concurrency is shared across mothers, not the number of dwelling tasks.
- Preserve automatic-task selection and confirmation during snapshot polls; clear them on mother/workspace changes. Freeze revisions and task IDs on confirmation. Do not display login codes in the inbox or add public forwarding actions.

## Overview Codex quality count

The overview summary shows `Codex 正常` using `summary.codexQualityNormal`, supplied by
the account directory for the whole pool. Do not derive it from the current page,
`summary.normal`, quota state or the latest inconclusive monitoring result. Preserve
the total, quota-paused count and existing account refresh lifecycle. This display
counts unknown/untested Codex accounts unless an earlier definitive failure remains
unrecovered; it does not represent currently schedulable accounts.

## Account Deletion And Shared 2FA Material

- Single/batch confirmation dialogs offer “同步删除 2FA”, reset to unchecked on every
  open, without an extra explanatory paragraph. Only selected accounts' material is
  eligible; the backend preserves material still shared by unselected accounts.
  This does not turn upstream 2FA off. Reuse one option contract on mobile and desktop.
- Freeze selected accounts and deletion intent at submit; disable duplicate submissions
  and controls while busy. Send optional deleteRelogin with the existing per-provider
  deletion batch, never issue separate library requests from the browser. Split each
  provider into serial chunks of at most 200. Check `deletedCount` and the exact returned
  ID set before clearing a chunk. Stop on failure, inconsistent receipts or disposal. Reject exports
  above 200 both before opening and on confirmation; batch updates still allow 1000.
- Preserve partial successes across provider batches and remaining selection on failure.
  Refresh account/group/library availability after confirmed deletion. A refresh failure
  must not relabel a successful deletion as failed or trigger automatic replay.
- Persistence, active-worker coordination and rollback tests follow
  [Optional Material Deletion](../backend/account-relogin.md#optional-material-deletion-with-account-removal).
- Quality switches and badge results follow
  [Account Menu Switch](./quality-operations.md#account-menu-switch-and-result-badge).

## Mobile Account Cards

- Selection-only toolbar actions, including batch quality checks, use their natural
  width at every breakpoint. Do not restore full-width triggers on mobile or tablet;
  the parent toolbar owns wrapping. Verify the selected state, not only an empty selection.
- Below 768px, render `AccountMobileList` instead of `BaseTable`, never both hidden
  trees. The page still owns querying, refresh, selection, expansion and mutations.
  Resizing must not issue list requests or clear selected/expanded account IDs.
- Mobile core fields are independent of desktop column preferences. Preserve filters,
  pagination and the existing sortable keys, with page selection and cross-page counts.
  Disable table mouse-drag selection on mobile; card clicks never toggle scheduling
  or selection implicitly. Editing, deleting and menus reuse the existing handlers.
- Reuse `AccountIdentityCell.mobile`, quota summary `comfortable`, action sizes and
  `AccountGroupMarks.layout = 'wrap'`. Their defaults preserve desktop appearance.
  Keep full email wrapping, monitoring and 2FA indicators. Extra columns,
  including purchase cost and relogin count, remain in each card's expanded details.
- Keep mobile metadata compact: provider avatar, plan, status and monitoring share
  one strip below the ordinary-weight email, with a reserved scheduling-switch column.
  Capacity and groups share the bottom row. Wrapping group roots and their popovers
  use the full available column width so badges do not wrap prematurely.
- Mobile credits, observed cost and forecast share a wrapping billing row; the
  desktop wrapper uses `display: contents` to retain separate table-cell rows.
  Preserve credit precision, unknown values and the explicit forecast action.
- Keep the mobile health timeline in the existing usage-header row between token
  usage and authentication type, not in a new row or duplicated in expanded details.
  Compact mode reuses the same six buckets, thresholds and popover details; absent
  history stays explicitly unknown. Do not add health requests or change polling.
- `AccountPurchaseCell.align` defaults to centered desktop text. Mobile details
  explicitly opt into right alignment; a parent's `text-right` cannot override a
  child's `text-center`. Test actual text bounds for numbers and unknown markers,
  not merely cell bounds or inherited classes.
- `AccountQuotaPanel.mobile` owns its frame and width. It has a fragment root, so
  passing a class from the caller cannot remove its desktop padding. Mobile metadata
  must wrap, and balances/details use container width, not old table offsets.
- Browser tests must select `[data-account-card]` on mobile, and still assert actual
  table headers/cells on desktop. Check 320/390/430/767px, both themes, expanded bounds,
  cancel paths, batch editing, unknown quota/capacity, and quota refresh without a GET.
  Use synthetic APIs in the isolated test server; no production credentials or traffic.

## Account Quota Panel

- Prefer `accountWide` windows with observed usage at the `AccountQuotaPanel`
  consumer before ordering/grouping. If no account-wide usage is known, show
  model-group windows so native Antigravity quotas remain visible. Do not invent
  account-wide totals from model windows or convert unknown usage into zero.
- Preserve credits, overdraft, refresh, profile and reset/settings actions. With no applicable windows, retain the existing unobserved state.
  Verify mixed/model-only/empty data and desktop/mobile presentation.

## Account Menus And Quota Settings

- Account row menus reuse `RowActionMenu` on desktop and mobile. Keep immediate
  relogin, quality, catalog export and their existing disabled/busy guards;
  menu keyboard support must not change action payloads or select the account row.
- Quota settings keep the bucket title and compact warmup switch on one row.
  Limit/model controls use `validateEvent=false`; editing clears the field error
  and submission always validates the complete draft before saving. Do not restore
  empty rule triggers to suppress validation or remove model validation on submit.

## Account Group Summaries

- Desktop `AccountGroupMarks.layout = 'stacked'` centers text badges in at most
  two rows, measures the available width, truncates long names and reserves `+N`
  for hidden groups. Mobile `wrap` shows every name with natural wrapping.
- Keep the full-name popover accessible by keyboard, pointer and touch. Its
  trigger must grow with the badges; the fixed-size `BaseIconButton` and its
  internal grid are intended for a single icon, not multiple text badges.
- Verify rendered badge bounds, clipping and separation in the actual account
  table and mobile cards. SSR markup and packing-helper tests alone cannot
  validate the layout of a substituted base component.

## First-Step Import Templates

- The existing relogin retry dialog edits `retryIntervalSeconds` (default 30,
  range 1..86400) for both expired-account recovery and new 2FA enrollment.
  Enrollment progress continues polling during `waiting`/`cooldown`, displays the
  retry state, and refreshes accounts on confirmed settlement. Terminal/uncertain
  states stop polling. Disposing the view aborts reads only, never accepted jobs.

- The template picker belongs to `AccountSetupFields`, before editable settings,
  not the credential-entry step. Selection copies scheduling/groups and present
  optional model fields; it never replaces account name or purchase metadata.
- The template list and apply menu show names only. Blank template concurrency
  and weight stay blank on reopen and prefill. Send `preserveBlankScheduling: true`
  for a template form with either value null, including OAuth and enrollment.
  Deselecting the template or reopening a plan without a template reference
  restores the ordinary weight default if still blank. Single and opted-in bulk
  edits still clear the override when concurrency is blank.
- Account and monitoring templates share one responsive first-step row: equal-width
  controls on desktop and stacked controls on narrow screens. A monitoring selection
  is revision-fenced and is applied only after the account commit is known. Credential
  task, OAuth and 2FA enrollment paths preserve successful accounts when this
  post-import action fails and surface a warning instead of replaying credentials.
- Preserve partial legacy exits through a draft/patch snapshot until the visible
  exit changes. Do not turn omitted IPv6/source settings into global inheritance.
  Keep proxy IDs distinct from redacted endpoints and reject incompatible provider exits.
- Final visible edits are authoritative. Credential imports send the frozen template
  selection plus `templateSettingsOverride:true` and final settings/proxy. No-template
  imports retain old semantics. Clearing selection keeps the filled draft but stops
  applying the template; reopen resets it. Do not display an obsolete template summary
  beside edited form values.
- OAuth and 2FA reuse prefilled settings through their existing APIs, not template-import
  flags. OAuth flows freeze provider, authentication method, purchase inputs, scheduling and monitoring-template
  revision when the link is generated. Closing or switching provider, mode, step or proxy
  aborts the modal request and ignores stale results; expiry does not cancel an
  in-flight completion. Reauthorization remains settings-free; 2FA existing-account behavior remains
  credential-only. Do not restore the retired State control.
- Do not expose SIWC registration or submit agentName or authenticationKind to OAuth start.
- Verify form/submission regressions and `browser/account-import-template.mjs` with
  synthetic data on desktop/mobile, including manual edits, back/reopen and final payload.

### Batched Document Submission

- Split OpenAI account documents into individual jobs, then submit at most 200
  entries and 4 MiB per request. Preserve xAI document-level deduplication.
- Keep successful batch progress and uncertain submission IDs in the open form.
  A manual retry skips confirmed batches and reuses the uncertain batch payload/ID.
- Open task progress only after all batches are confirmed and the import form
  closes. Opening it after each successful batch stacks dialogs when a later
  response fails. Accepted server jobs remain recoverable through task listing.
- Cover a 201-account JSON document with a lost second response in both the
  onboarding unit tests and `browser/import-tasks.mjs`. Reload must recover two
  tasks without posting credentials. The existing 200-line token input limit
  remains separate from document batching.

## Codex Credit Visibility

- Render `quota.credits` in both the account-list usage cell and ordinary quota panel.
  A reset-card query or consumption confirmation must never be a prerequisite.
  Credits and reset-card inventory are different upstream facts; neither creates
  a recharge or consumption action. Non-OpenAI accounts do not display Codex credits.
- Reuse the same presenter for compact/full views. Preserve decimal-string precision
  and distinguish zero, unavailable balance, no credits and unlimited credits.
- Expanded rows live inside a horizontally scrollable table. Constrain the mobile
  balance to the viewport and assert its actual text bounds, not just DOM presence
  or its own scrollWidth. Test 1440/390/320px with synthetic APIs and zero reset cards.
- Coverage: `tests/account-credits.test.mjs` and `tests/browser/account-credits.mjs`.

## Batch Reset Credits

The optional reset-credit column reads server inventory snapshots, not upstream on every poll.
Account selection is frozen before preview. Confirmation resubmits the same batch ID after an
uncertain response; never create a replacement job automatically. Reset types are explicit when
multiple windows exist, and the server selects the earliest valid expiry within that type.
Cancelled previews must not reappear as actionable confirmations after an unrelated query failure.
Batch history persists server-side; page disposal aborts only reads, never clears accepted jobs.
Single-account panels restore pending card/request IDs from the server, including after page reload.
Do not substitute a newly available card when the original operation remains unknown.
Column preferences migrate to version 5 once and continue respecting subsequent manual hiding.
The account toolbar has no separate batch query button: opening the consume preview is the
authoritative refresh. History returns and displays account name plus email independently,
falling back to the durable account ID after deletion.

## Complete Account Row Replacement

### 1. Scope / Trigger
Quota refresh/recovery may update a complete returned row without a list reload.
Single and cross-page scheduling actions send only `accountIds` and `enabled`
through `batchUpdateAccounts` (1-1000 unique IDs). Invalidate affected forecast
caches, patch the confirmed switch and reread membership, status and summary.
Keep automatic stops distinct from manual scheduling. Prevent overlapping writes
on the same IDs. On batch success clear only the submitted selection; on write
failure keep it. A failed reread does not undo a confirmed write.

### 2. Signatures
`replaceAccount(account, { authoritative: true, previous })` carries the row captured
before the mutation. The page wrapper uses `Parameters<typeof replaceAccountQuery>[1]`
and forwards it while preserving forecast invalidation.

### 3. Contracts
Fast replacement requires the same row object, accepted query key and unchanged
membership/summary/supported stable sort fields. Invalidate pending reads before
replacing only the matching ID; do not mutate other rows or total/summary values.
Disposed pages ignore late completions.

### 4. Validation & Error Matrix
Changed status/groups/search identity, dynamic sort, different filter/page or newer
row -> silent server reconciliation using existing last-page fallback. Missing rows
are never appended speculatively. Failed/superseded reconciliation retains selection.

### 5. Good / Base / Bad Cases
Good: refreshed quota appears with no list GET and the expanded panel stays mounted.
Base: partial switches still reread and correctly remove filtered-out selections.
Bad: a late quota response overwrites a row refreshed since the operation started.

### 6. Tests Required
Run composable/caller tests and the actual account page browser fixture at desktop
and narrow widths. Assert network counts, retained DOM, stale-read cancellation,
concurrent mutation snapshots, filters, ordering, summary and pagination.

### 7. Wrong vs Correct
Wrong: update the mutation and query signatures but drop options in the page wrapper.
Correct: forward options through every layer and prove the actual click avoids a GET.

## Monthly Purchase Cost

The `purchaseCost` column follows priority; column preferences migrate from v3 to v4
once and respect later hiding. Shared fields serve import, single and opt-in batch
edits. Monthly cost and sale price are independent: blank imports omit the field;
explicit edit clearing sends `amountCny: null` or `salePriceCnyPerUsd: null`.
Reopening batch edit resets both opt-ins and drafts. Single editing compares against
the opened snapshot and a sale-only edit must not resubmit the cost or cycle anchor.
Keep the sale price in enrollment plans and OAuth snapshots, outside reusable templates.

Use server decimal strings for calculation results. The unit is CNY per USD usage,
not a dimensionless markup. Render two lines in the same cell: 成本 (breakeven)
and 利润 (`profitCny`, green with its sign), both with two decimals. Show a dash
for missing values, including profit without a price or usage; known zero is 0.00.
Keep precise values, units, the Shanghai anniversary period and incomplete-history
warnings in the tooltip. Reuse normal account-list refreshes.
Never infer principal identity from email or erase usage while editing a price.

## Unified Account Egress

- `AccountOutboundField` is shared by editing, bulk editing, onboarding and templates.
  It selects the deployment default, a saved proxy by ID, Mihomo pool
  or IPv6 pool. Request exit selection remains independent from the removed Excel route.
- Selecting Codex during creation or import starts at the deployment default.
  An untouched default uses `defaultExitForNewOnly`, so reimport preserves an
  existing account's route and IPv6 strategy; a genuinely new identity gets an
  explicit `unchanged` override. A new workspace inherits its existing login
  identity's route, including an absent IPv6 override. Selecting even the
  already-visible deployment default is explicit; templates retain their
  revision-fenced snapshot.
- Options and the selected proxy show the same endpoint, linked account count
  (including zero) and successful latency. Only show a flag for a matching,
  successfully tested pair of detected exits without failed/conflicting detection.
  Never infer it from manual location. Clicking a count or latency inside an
  option must still select it. Do not nest buttons or change credential routing.
  The closed selector stays compact; expanded options wrap the full label and
  endpoint without hover. Check actual text bounds and selection by ID on touch
  devices with two same-endpoint names that differ only after a long prefix.
- Ordinary proxy-pool allocation is no longer offered in either egress selector.
  A saved `proxy_pool` value remains visible as a disabled current-setting option
  until explicitly changed; never silently convert it to direct or guess a proxy ID.
  Unrelated edits and historical template drafts retain their existing egress contract.
- `accountEgressPatch` is the single submission mapping. Preserve omits all egress
  fields; managed pools only change `requestProxySource`. Direct/saved-proxy selections
  restore the account route and disable OpenAI IPv6 overrides. IPv6/global selections
  clear an old saved proxy explicitly. Hidden draft fields never select another exit.
- In mixed-provider imports, a compatible `preserve` or legacy template exit remains
  selected when switching to batch mode. Show credential-maintenance egress for
  batch setup, but send it only for OpenAI items.
- IPv6 has fixed/round-robin and reused/fresh connection options. Keep the existing
  global inheritance choice inside the IPv6 secondary selector, serialized as null.
  Legacy top-level `inherit` drafts remain readable without an automatic write.
  Direct is labeled `部署默认出口`; ordinary proxies appear by name in the primary selector.
  Only disabled proxies are unselectable; last-test failures remain advisory.
  Keep the existing
  global rotation and historical fixed bindings. Single-account editing has one atomic
  save; there is no independent IPv6 write. Cancellation sends no mutation.
- Bulk edits use only `updateProxy` for the entire egress selection, unchecked/reset on
  every open. Mixed platforms allow direct/saved proxy; OpenAI overrides reset in the
  same transaction, without assigning IPv6 policies to other platforms.
- `egressMode` omission preserves, null inherits, and a mode sets an override. Imports
  carry `clearOutboundProxy` when a selected exit explicitly removes an old proxy;
  missing/false retains legacy import semantics. All five onboarding modes share this
  contract. Login credential retrieval does not gain model-route transport capabilities.
- Templates distinguish target-account preservation from global inheritance using
  `preserveOutboundProxy`; missing means the old direct selection. Unchanged legacy
  partial configurations roundtrip exactly. Ambiguous old selections display as keeping
  the template's existing configuration, not as global inheritance.
- Single-account editing opts out of `preserveProxy` and owns one cancellable
  configuration read per open. `accountEgressFromAccount` initializes the saved
  selection once: managed pool, account proxy, then explicit IPv6/direct override
  or global inheritance. Never materialize a global policy as an account override.
  `AccountOutboundField.egressReadState` reuses that read; its other consumers keep
  status-only reads that do not populate drafts. Cancel, account change and disposal
  abort reads, and late results cannot overwrite a user-edited selection.
- The editor compares against its opening baseline using `sameAccountEgress`,
  ignoring inactive proxy/IPv6 drafts. Unchanged or reverted selections omit all
  three egress fields on save. Unknown/loading/failed selections stay blank and
  disabled; unrelated edits remain saveable without an egress patch. No read,
  cancellation or retry publishes a runtime configuration change.
- Account list/detail endpoints expose the saved `outboundProxyId` independently
  of the redacted endpoint. Match catalog names by ID, including disabled bindings;
  unchanged saves still omit the proxy patch. Older servers or removed catalog
  entries keep a disabled bound-proxy option. Never infer IDs from endpoints (two
  proxy credentials may share one endpoint) or submit the endpoint as a URL.
  Explicit replacement retains existing enablement/test eligibility checks.
  Dormant proxies under a managed pool are not presented as the selected route.
- Regression coverage in `account-egress.test.mjs` and `browser/account-egress.mjs`
  exercises every saved mode, save/reopen, cancellation, stale reads, failure,
  same-endpoint proxies, one GET per editor open, and unchanged template/batch
  opt-ins at desktop and narrow widths.

## 2FA Enrollment

- Keep ordinary avatar styling, 2FA and independent quality badges; no Excel indicators.
- OpenAI import adds the 2FA mode, durable enrollment submission and progress display.
  Clear password/TOTP text only after accepted submission; never persist it in browser
  storage. Reuse the login library list for safe progress and refresh pool on settlement.
  Cancel/stale reads on disposal, avoid overlapping polls and display read failures.
- The replacement checkbox must use `show-label`; its `label` prop alone is accessibility
  text. All five import modes must fit at 320px without truncation. Do not modify
  global base controls for one form.
- Relogin exports capture selected IDs before confirmation and require a second explicit
  click. Cancel never reads secrets. Export one file per action, with errors surfaced.
- Synthetic browser coverage: `browser/account-2fa-enrollment.mjs`; live login compatibility is a separate verification.

## Account Model Access

- Follow the shared contract in `../backend/account-model-access.md`.
- Enable `AccountSettingsFields.modelAccessAvailable` for account single/batch
  editing, imports and shared account templates. Templates default to preserve;
  omission/null never clears a target account's policy. Explicit all clears it.
- Template form initialization and serialization clone model arrays independently.
  Reuse the exact-ID validator and field, including manual IDs without an account
  catalog. Saving a template does not mutate accounts; application uses its revision.
- Import defaults to preserve; single edit defaults old responses to all and only
  submits changed policies. Clone the model array so editing does not mutate rows
  or pending payloads. Batch `updateModelAccess` is unchecked and reset every open.
- Manual exact IDs remain editable when catalog reads fail or omit a stored model.
  Only load a catalog for an enabled restricted field with an account ID. Abort and
  invalidate when the account/enable state changes or the component unmounts.
- Test all eight batch opt-in fields together and independently, plus catalog errors,
  import validation, narrow viewports and explicit clearing with all.

## Custom Account Names

- `Account.customName?: string | null` is independent display metadata. Prefer it
  in `AccountIdentityCell`; without it, preserve the old title behavior exactly.
  Keep actual email visible under a custom title, including secondary-meta layouts.
  Use ordinary escaped text and truncation; full names remain available in account
  editing and secondary identity details. Do not change avatar
  identity, sort semantics, credential documents or email-based relogin matching.
- `UsageRecordsTable` supplies its own secondary slot. The title prefers the current
  custom name, then the request-time name, email and account ID. Keep distinct
  historical name and email visible after trimming, once each, even when the
  secondary slot has no content. Only the title filters by the original account ID.
- Edit and reauthorization share `AccountIdentityCard`. Keep the actual account
  copy action in the reauthorization slot. On narrow screens, wrap the plan and
  icons before squeezing out the title, including in the connection test. A
  continuous custom name must wrap in the single-account deletion confirmation.
- Single editing records the opened custom-name baseline and sends a name only
  when changed. Editing other settings must not replay a stale name from a refreshed
  account list. Explicit null/blank clears; imports omit blank names.
- Explicit import names are shared batch settings. Preserve them on every split
  AT/RT/JSON import item and 2FA enrollment; selecting multiple accounts must not
  silently erase the field. Blank imports still omit the field.
- Batch editing has eight opt-in fields including State, model access and custom name. Name
  editing follows the same unchecked-by-default/reset rules as all other fields.
  Only normalize and submit a checked name; unchecked invalid drafts are ignored.
- Shared `AccountSettingsFields.nameAvailable` defaults false. Enable it only in
  account editing/imports, not in templates. Template names identify templates,
  not accounts, and applying a template must preserve every account custom name.
- Relogin push confirmation resets the independent batch name on every open and
  shows it only when new accounts are included. Existing-only pushes omit it.
  Mixed pushes may send it but only the backend create-only branch applies it.
- Mirror Admin name validation: validate raw input at most 512 UTF-8 bytes with
  TextEncoder and no control characters, then trim. Block invalid names before
  leaving import settings. Verify unset,
  explicit clear, import/OAuth, reauthorization preservation, mixed pushes and
  template preservation with synthetic-only tests and mobile/light/dark screenshots.

## Background Imports and Independent Table Preferences

- Browser AT/RT and JSON imports submit server-owned tasks. Preserve JSON document
  boundaries, existing settings/proxy semantics and the synchronous OAuth path.
  Generate submission UUIDs through crypto.getRandomValues on non-secure HTTP too.
  Retry an unchanged uncertain submission with the same ID, never automatically
  retry an unknown credential exchange. Editing the input invalidates the ID.
- Recover task summaries from the server on mount; cancel only progress reads
  when closing/disposal, not accepted work. Stop skips pending items only.
  Refresh accounts when imported-account counts advance; fence stale detail
  responses by selected task and cancellation. Never persist tokens in browser
  task preferences or include them in task results.
- The import settings step exposes the default-off State switch for OpenAI and
  mixed batches. Send `turnStateInjectionEnabled` only for OpenAI documents and
  new OpenAI OAuth; reauthorization must still omit all import settings.
- Task history is process-local, actor-scoped, bounded to 100 retained batches,
  and expires one hour after completion; restart loses it. OAuth authorization
  does not create an import task. Never present this as a durable account-import
  audit. Keep the recent-batch selector visible even with one result and distinguish
  an initial read failure from an authoritative empty list.
- Task detail defaults to all items, not attention-only when any item failed.
  Keep the explicit attention filter, creation/completion times and expandable
  saved accounts, displaying `accountEmails[id]` before falling back to the ID.
  Emails are committed-import snapshots keyed by the actual account ID, independent
  of current account-list paging. Keep duplicate result entries and wrap long emails.
  Task reads must not add per-account lookups or upstream requests.
  Returning to the account list is not a batch filter.
- Account-column preferences already exist and remain authoritative. Usage and
  error tables use separate storage keys, keep required identity/actions and error
  columns visible, tolerate invalid stored values and retain original layout.
  New columns follow their defaults, reset does not affect other tables.
- Verify API/composable lifecycle tests plus synthetic desktop/mobile browser
  interactions, including submission response loss, reopen, stop, unknown result,
  persisted columns, reset, keyboard focus and layout.

## 1. Scope / Trigger

Apply when changing account connection tests, account column preferences,
capacity, health colors, drag selection, creation-time sorting, group marks,
batch editing, account list refresh, quota reset countdowns, or IPv6 address
pagination.

## 2. Signatures

- `useAccountBatchEditor` owns five `update*` flags and computed `hasUpdates`.
- `useAccountsQuery` exposes `refreshAccounts(): Promise<boolean>` and a
  `refreshing` ref covering all pending account list requests.
- `AccountQuotaWindowView.reset_at: Option<DateTime<Utc>>` serializes as
  `resetAt: string | null`; TypeScript accepts `resetAt?: string | null` for old
  servers. The existing China-time `resetAtDisplay` string remains unchanged.
- `quotaWindowResetPresentation(window, now)` returns
  `{ display, pending, title } | null`; all quota views share this presenter
  and `useUiClock()` rather than separate per-account timers.
- `POST /api/admin/accounts/batch-update` sends `accountIds` plus only selected
  `enabled`, `concurrencyLimit`, `weight`, `groupIds` and `outboundProxyId`.
- `useAccountConnectionTest({ reload })` owns the modal's asynchronous lifetime.
  The active controller and `testingAccountId` describe the current test. Terminal
  events clear busy state immediately; there is no minimum-duration wait. Abort,
  delayed close and old event callbacks retain generation checks so an old test
  cannot close, fail or clear the next test, including another run on the same account.
- `POST /api/admin/accounts/connection-test` accepts a JSON body with `accountId`,
  `modelId`, `interface`, `stream`, and `prompt`; it returns diagnostic SSE events.
  The equivalent GET query remains for legacy clients only.
- Local keys: `cpr.accounts.connection-test-settings` and
  `cpr.accounts.visible-columns`.
- `readAccountColumnKeys(raw)` migrates `addedAtDisplay` to `addedAt`.
- `GET /api/admin/accounts` accepts `addedAt` / `createdAt` and `asc` / `desc`.
  An absent, cleared or invalid sort preference falls back to `addedAt desc`.
- IPv6 updates submit `revision`, `defaultMode`, and the complete `addresses`.
- Account responses include `effectiveConcurrencyLimit: number`; the existing
  `concurrencyLimit: number | null` remains the editable override.
- Account tables opt into `BaseTable.columnLayout="content"` with `grow` weights
  on identity and usage columns. Other tables default to proportional sizing.
- `useAccountSwipeSelect` accepts DOM getters, ordered `rowIds`, `selectedIds`,
  `disabled` and `invalidationKey`; it exposes `onMouseDown`, `isDragging` and
  a viewport-clipped `overlayStyle`.
- `AccountStatusBadge.align` defaults to `left`; only the account-list caller
  opts into centered marks alongside the centered enable switch.
- `AccountSchedulingSwitch` distinguishes manual intent from authentication failure.
  An enabled account with backend `status=error` shows an off, read-only switch and
  an automatic-stop mark, retaining the error badge and recovery details. Existing
  account settings remain the explicit manual-pause control. Recovery restores the
  display only if manual enable intent remains true; it never sends a toggle API.
  Quota/rate-limit states do not masquerade as permanent authentication failure.
  Terminal reasons ignore leftover refresh-backoff timestamps.

## 3. Contracts

- Refresh the current account page and summary through `GET /api/admin/accounts`;
  retain filters, sort, page size, page and selected IDs. Neither the top-right
  manual refresh nor the 10-second timer triggers OAuth, models or upstream quota
  refresh. Use the existing query's non-silent error path for manual refresh.
- Initialize the account list at 100 rows per page. Explicit page-size selections
  remain authoritative and continue to reset pagination to the first page.
- Track actual pending list requests, including diagnostic silent reloads.
  Disable and animate the manual button while requests are pending; manual
  clicks and timer ticks must not start another list request then. Preserve
  mutation/diagnostic reloads that intentionally supersede older data.
- Automatic refresh stays silent and disposes its one timer with the page.
  A manual failure retains existing data, displays the error and allows retry.
  Keep the refresh icon next to the heading without a fixed header height that
  overlaps wrapped descriptions on narrow screens.
- Batch editing is opt-in for enabled state, concurrency, weight, groups and
  outbound proxy. All five application checkboxes start unchecked on every
  open and reset after close. Place each checkbox at its field header's right
  edge; disable the associated input until selected, including keyboard access.
- Only validate and submit selected fields. Editing then unchecking a field
  must omit it even when its retained value is invalid. Empty selected groups
  send `[]`, selected empty concurrency sends `null`, and selected direct
  connection sends `outboundProxyId: ''`. Omitted fields preserve existing values.
- A selected proxy in `preserve` mode remains a no-op. Disable saving without
  any effective update and guard the submit function too. Single-account
  settings retain their existing controls and behavior without application
  checkboxes.
- Opting out while a proxy menu is open must also close its teleported options.
  Test keyboard focus plus Space, not only pointer clicks, which can hide the
  bug by triggering outside-click dismissal.
- Normalize local storage in the serializer before computed properties read it,
  including cross-tab updates. JSON `null`, scalars, arrays and malformed JSON
  must not crash the connection-test UI.
- Retain string prompts and boolean `false`. The current OpenAI test supports
  Responses only; migrate an old Completions preference to Responses. Do not
  advertise unsupported conversion as a working endpoint.
- Preferences are browser-origin scoped, not shared server-side administrator
  defaults. No database migration is implied by persistence.
- An old model request must not replace a newer modal's model list, error or
  loading state. Invalidate ownership on close, switch and unmount.
- A delayed test completion (including `withMinimumDuration` cleanup) must not
  close, fail or clear the next test. Check the captured generation in success,
  error and finally paths.
- Render validation failures visibly, even before any SSE event exists.
- Connection-test proxy hints apply only to `source=provider` and
  `sendState=not_sent`. Use backend `gatewayErrorCode` for other failures;
  do not override structured classification with an unconditional HTTP-status guess.
- Store terminal failure text in the log's `failureMessage` and show it once in
  the status banner. Keep form/model-loading errors in `connectionTestError`.
  Request payload events mean preparation, not proof the upstream received data.
  Preserve generation fences and cancellation when changing this presentation.
- Send diagnostic prompts in a POST body, never in the browser URL. Consume SSE
  with `eventsource-parser`, incremental UTF-8 decoding and an AbortController.
  Do not automatically reconnect or repeat a real diagnostic request.
- Accept only an event-stream response. HTTP errors, login HTML, invalid event
  JSON and EOF without a terminal event must not appear as successful tests.
- Keep six real five-minute health buckets. Match the reference timeline's
  2px gaps and 1px segment corners, without shadows or rounded capsule ends.
  Use successCount / (successCount + errorCount + nonCompletionCount): at least 95% emerald-500,
  at least 80% amber-400, otherwise red-500. Empty/pending stays slate-400.
  These thresholds supersede the old any-mixed-result-is-yellow rule.
  Exclude pending from the denominator; expose one ended-request count and success rate.
  Do not round a below-threshold rate up across that threshold in the label.
  Do not label outcomes as measured latency, or pending as blue maintenance.
  Keep one active bucket popover at a time and expose the status in its
  accessible name. Verify computed colors and both theme backgrounds, not
  merely the presence of utility classes.
- Health `nonCompletionCount` counts `cancelled` plus `incomplete`, matching
  account hotspot diagnostics within the same time/account scope and excluding
  recovered requests. It is disjoint from `errorCount` (failed only), and is
  not an exact count of empty text responses. Missing
  buckets expose zero; backend aggregation, recovery exclusion and final
  request account ownership are unchanged by frontend color thresholds.
- Quota summary rows fill their original available column width. Give each
  cycle a row with four aligned columns: period label, flexible progress bar,
  that cycle's used percentage and reset countdown. Bars consume the remaining
  track space; do not copy QX's fixed 32px bar or halve the containing column.
- Use `cp-progress-track` on the painted quota or capacity track only, not on
  labels, popovers or request timelines. Check actual pixel thickness under
  fractional zoom. Forecasts distinguish measured fill from dashed projections;
  retain the container background and omit `aria-valuenow` when unknown.
  Keep dashboard slot text authoritative even above capacity, clamp the
  decorative fill to 100% and leave it empty at zero.
- Do not show an unlabeled highest-use percentage above the cycle rows.
  Render each known percentage even without local requests, retaining `0%`
  versus unknown `—`. Preserve the existing window costs and recent quota-group
  selection, but do not retain the old highest-use `cost / percent` estimate.
  The list shows `预计周额度：$50.00` using the backend current weekly estimate
  (`usage.quotaWindow.estimatedUsd`), or `预计周额度：—` when unavailable.
  `usage.quotaWindow` identifies the backend-selected account-wide source; never
  choose an unrelated percentage from the visible quota group. Both operands must
  be finite and positive, with no 5% threshold. Recompute on every row update.
  Keep the entry clickable for the weekly/monthly modal, whose USD values now
  use the same current-window calculation. Detail reads use the page cache
  (two in flight, 200 entries, ten-second TTL); the open modal rereads every
  thirty seconds. No automatic list prefetch.
  Hide expired source-window values; retain partial-cost warnings.
  A manual quota refresh invalidates its account and synchronizes the reset/plan
  signature before publishing updated row facts. Queue cancellation remains
  per consumer.
- Directory status is disabled-first: `enabled=false` projects `disabled`,
  displayed and filtered as "暂停". Reuse Core's existing `resolve_account_status`
  through the Store directory adapter; do not change scheduling or credential facts.
  SQL filtering, pagination, status sorting and summary counts use the same priority.
  The five status counts partition total; normal excludes paused accounts, but does
  not promise free concurrency slots or request-specific routing eligibility.
  Enabling reveals retained error/quota/cooldown facts instead of clearing them.
  Switch mutations immediately reread the current query and summary. Remove the
  toggled ID from selection only after the same status-filtered query confirms
  its removal. Preserve selection when paging or when the reread fails or is
  superseded. A newer query taking over is not a refresh failure.
  The 10-second timer, Dashboard availability and group lifespan logic stay unchanged.
- Pair each quota reset countdown with its own window key and duration label,
  never the group's highest-use or representative window. Preserve per-window
  progress percentages and the existing recorded window costs. Forecasts are
  separate, read-only paired-sample estimates, never balances or billing facts;
  follow `../backend/quota-forecast.md` for missing and partial data.
- Compute countdowns only from timezone-qualified `resetAt`, not from
  `resetAtDisplay`. Retain the absolute China-time value in details/tooltips
  and identify its UTC+8 timezone. Missing/invalid raw timestamps produce no
  countdown, even when a legacy display string exists.
- A real quota window with a valid reset time still gets a summary countdown
  when `usedPercent` is null. Keep its percentage unknown, not zero; distinguish
  these quota windows from the presenter's local-only rolling statistics mode.
- Retain every reported quota cycle when all percentages and reset times are
  unknown, including after a refresh loses observations. Show `—` for missing
  values; never collapse the group to its first window. Only local-only
  rolling request statistics use the compact fallback.
- At or after reset time display `待确认`, including when used percentage is
  zero. Do not reset percentages, clear limits, enable scheduling or send
  upstream requests based on the browser clock. Local request statistics stay
  rolling windows without quota reset labels.
- Countdown text uses QX-style units with a space between components:
  `6d 7h`, `2h 10m`, `25m`, `<1m`. Summary, popover and details use the same
  formatting; precision and expiry semantics remain unchanged.
- A cleared table sort remains cleared in UI state. Apply the default newest
  first order in request construction, not by forcing UI state back to `desc`.
- Persist account multi-sort through `useTableSortState`, and downstream-Key
  single-sort separately through `useTableSort`. Preserve legacy `{ key, direction }`
  preferences. Use mapped sortable fields in insertion order, drop hidden columns,
  and reset paging for any rule change. Only the first rule sets `aria-sort`;
  announce priority and direction for compound ordering. Mobile can change or
  remove each rule without losing the remaining rules.
  Accept only current sortable keys and `asc`/`desc`; corrupt or obsolete values
  fall back to the existing request defaults. Clearing removes the saved value.
  Do not react to other tabs' storage changes while a paginated query is active:
  its sort and cursor must remain consistent. Verify remount, invalid values and
  actual account/Key pages on desktop and mobile in the isolated browser suite.
- Retain intentional hidden-column choices. Preference watchers must not assign
  a fresh equivalent array to the same watched ref on every invocation.
- Composite group colors against the current theme surface before choosing
  contrasting text. Truncate names in the summary only. Every nonempty group
  summary, including a single long name, has a focusable hover/click popover
  with a 100ms hover delay. Show all names and disabled markers without
  truncation inside the bounded, scrollable popover.
- Only account-list callers request `AccountGroupMarks layout="stacked"`:
  13px labels, centered wrapping within two rows, separate overflow count.
  Measure actual label and container widths to show fitting short names beyond
  the former two-group limit. Reserve room for the count when truncating long
  labels, and recalculate on resize or group changes without network requests.
  Keep the measurement strip hidden, noninteractive and clipped.
  Inline summaries elsewhere
  retain their default size. Group and last-used columns stay 184px and 112px;
  preserve local padding, narrow-screen scrolling and hidden-column choices.
- Account status and plan columns center the header label, mark and switch on
  the same column axis. The two sortable headers place their indicators beside
  the label without shifting the label itself. Keep this CSS scoped to the
  account table; shared sort buttons and status badges retain their defaults.
  Verify actual DOM centers in all three sort states and both themes.
- Dragging starts only on an account identity icon or blank cell space after
  5px vertical mouse movement. Text, buttons, labels, inputs, native touch,
  modifiers and scrollbars do not arm selection. Click alone does not toggle.
  Select/deselect mode comes from the starting row's initial state. Shrinking
  restores exited rows; Escape restores the initial selection; other-page
  selected IDs persist. There is no automatic page change.
- Use current DOM geometry and an ordered ID snapshot, never cached row nodes.
  Same-ID background refresh can continue; order/filter/page/column/expansion
  changes, disabled state or external selection edits end the gesture.
  Flush pending movement before mouseup; blur, resize and disposal clear all
  listeners and animation frames. Clip below sticky header cells and within
  the actual scroll viewport.
- Capacity text and colors use the same effective upper limit. Do not fill
  editing forms with the inherited value or send `effectiveConcurrencyLimit`
  back in mutation bodies. Unknown in-flight values remain visibly unknown.
  Only the left in-flight number uses load colors: zero/unknown is neutral,
  active is success-text, at least 75% is warning-text, and full/over capacity
  is error-text. The separator and effective limit remain secondary text.
  Zero stays neutral even with a zero limit; an unknown limit does not imply
  saturation. Verify actual theme colors, contrast and maximum-u32 geometry.
- Pagination slices IPv6 display rows only. Saving a later page must not remove
  addresses on other pages. Clamp the page after deleting its final row.
- A fixed-height `BaseTable` needs an explicit height override (`h-96!`), since
  its root also has `h-full`. Verify the rendered scroll viewport, not just the
  presence of the height class. On narrow account tables, disable horizontal
  column pinning before the pinned columns consume the entire content viewport.

## 4. Validation & Error Matrix

| Input / event | Required result |
| --- | --- |
| Manual refresh / 10-second tick while a list request is pending | No duplicate request; button remains busy |
| Manual refresh fails | Keep data and selection, show error, re-enable retry |
| Automatic refresh fails | Keep data without a toast; next refresh can proceed |
| Same reset instant expressed as UTC / UTC+8 / UTC-4 | Same countdown in every browser timezone |
| Reset timestamp missing, invalid or without timezone | No countdown; retain legacy absolute time in details |
| Positive remaining time under one minute | `<1m`, not pending |
| Reset time reached or passed, including zero usage | `待确认`; preserve all quota and scheduling values |
| Multiple windows with different reset times | Each label/bar keeps its own countdown |
| 5H exceeds 7D, or 7D exceeds 5H | Each row retains its own percentage; no mixed top-level percentage |
| No local requests but known quota percentages | Still show all cycle percentages |
| Open/reopen batch editing | Five unchecked application boxes; associated inputs disabled |
| Select only weight or proxy | Send that field and selected IDs only |
| Edit then uncheck any field | Omit the retained value and skip its validation |
| No application selected, or only proxy `preserve` | No update request |
| Keyboard opt-out with proxy menu open | Close the menu and disable the trigger; retain the unsubmitted value |
| Explicit empty groups / concurrency / direct proxy | Send `[]` / `null` / `''` respectively |
| Stored `null`, array, malformed JSON | Usable defaults before first render |
| Old Completions preference | Responses UI and Responses request |
| Empty / whitespace prompt | Visible error, no test request |
| Prompt over 4096 UTF-8 bytes | Visible error, no test request |
| Control character except CR/LF/TAB | Visible error, no test request |
| Unicode / `+ & ? #` / newline | Exact prompt after JSON body decoding |
| 4096-byte Chinese prompt behind an 8KB HTTP header limit | POST succeeds; no prompt in URL |
| Fragmented UTF-8 / multiline SSE / burst events | Preserve all content in order |
| Terminal event followed by stale events | Cancel stream and ignore trailing data |
| HTTP error / HTML / premature EOF | Visible failure; no automatic replay |
| Account A response after opening B | B's state remains unchanged |
| Old cancelled test finishes after B starts | B's connection remains active |
| Stored `addedAtDisplay` | Creation column remains visible as `addedAt` |
| Delete every row on last IPv6 page | Return to previous valid page |
| Cancelled / incomplete / failed health requests | First two count as non-completion; only failed counts as errors |
| One, two, or many long group names | Bounded summary and complete names on hover/focus/click |
| Global default changes, override absent | New query shows new effective limit; override stays null |
| Success rates 79.99%, 80%, 94.99%, 95% | Red, yellow, yellow, green |
| Drag shrinks or reverses | Exited rows recover their initial selection |
| Row IDs reorder while dragging | End immediately; never select through stale indices |
| Same IDs receive background data | Keep valid gesture, use refreshed DOM geometry |

## 5. Good / Base / Bad Cases

- Good: test a disabled account without toggling its production enable switch;
  successful and failed diagnostics still update that account's health.
- Base: omitted options retain `Responses`, `stream=true`, and the original
  default prompt.
- Bad: interpret a mock browser success as proof of real New API conversion or
  real upstream availability.
- Good: a used-up window whose reset time has passed still shows `100%` and
  `待确认` until the backend reports recovery. Bad: infer recovery from time
  passage or replace a missing timestamp with `now + windowSeconds`.
- Bad: write an inherited capacity back into the nullable account override.
- Good: drag a current-page range while retaining accounts selected on page 2.

## 6. Tests Required

- `account-batch-editor.test.mjs` executes the real composable and scheduling
  parser, covering each opt-in field, invalid unchecked values, reopen/reset,
  no-op rejection, explicit clearing and selections spanning multiple pages.
- Browser: verify each right-aligned application checkbox, disabled controls,
  request bodies and single-account compatibility on desktop and narrow screens.
- `node --test tests/*.test.mjs`: storage, byte limits, exact POST payload,
  async ownership, column migration, sorting, and refresh regressions.
- Browser: real Vue components, intercepted local APIs, both themes, desktop
  and 390/320px screens, health hover/click, column toggles, prompt persistence,
  pagination and complete IPv6 save payload.
- Run frontend typecheck, ESLint and build after the final source edits.
- Backend: POST authentication and JSON extraction, legacy GET compatibility,
  plus an isolated PostgreSQL run for disabled
  diagnostic health writes, revision/time fences and sorting before pagination.
  Tests returning early without a database are not persistence verification.
- Local HTTP transport tests are not production verification. Maximum-size
  prompts must remain in the POST body; do not raise production proxy limits
  or shorten user input to accommodate legacy URL encoding.
- `account-health-timeline.test.mjs` compiles and renders the real Vue SFC to
  check empty, pending, successful, mixed and failed buckets, without inventing
  history, plus the non-completion value in the popover. Browser checks cover
  active bucket ownership and full-width quota.
- Match health and hotspot queries in an isolated PostgreSQL test, including
  recovered requests, time boundaries, account scope and empty buckets.
  API tests must exercise list/detail presenters, not only hand-built DTOs.
- Group regressions cover one/two long names, overflow count, complete popover
  names and keyboard focus; verify narrow screens and both themes in-browser.
- `account-quota-countdown.test.mjs` covers time boundaries, offsets, legacy and
  invalid timestamps, immutable quota state, local statistics and real SFC
  summary/detail rendering, per-cycle percentages, unchanged recorded costs,
  and the clickable current-window weekly estimate. The backend calculates raw
  USD window costs * 100 / usedPercent; the frontend only formats
  `usage.quotaWindow.estimatedUsd` for a weekly period and live reset boundary.
  There is no 5% threshold or historical/Plan fallback. List data updates
  immediately; the modal uses the same backend calculation.
  Browser checks all four row columns for fit/alignment, advance the shared
  clock, preserve one list request per 10 seconds, and prohibit upstream/mutation calls.
- Backend account-route regressions exercise list/detail/quota/refresh
  presenters and serialization, preserving each nullable UTC timestamp,
  subsecond precision, legacy display text and expired limit state.
- `account-table-layout.test.mjs`: opt-in widths, hidden flexible columns,
  proportional fallback, centered status/plan columns and unchanged defaults.
- `account-status-alignment.test.mjs`: real SFC rendering for default/explicit
  left and centered marks, every status, pill behavior and unchanged popovers.
- `account-capacity-cell.test.mjs`: real SFC rendering at zero/unknown,
  75%/100% boundaries, effective-limit precedence, nullable override fallback,
  zero limit, maximum u32 and an always-neutral right-hand limit.
- `account-swipe-select.test.mjs`: range restoration, 5px threshold, controls,
  DOM replacement, scroll/autoscroll, clipping, ownership and full cleanup.
- Browser: 2560/1920/1440/390/320px, both themes, live selection and Escape,
  native text selection, pagination, same-ID refresh vs reordered IDs,
  hidden columns and group/health popovers. Local mock APIs are not production.

## 7. Wrong vs Correct

Wrong: default batch application flags to true or send a proxy change merely
because the proxy mode was edited, even after its application checkbox is cleared.

Correct: default all application flags to false and gate both validation and
payload fields on their flags. A weight-only update sends
`{ accountIds: ['acct-a', 'acct-b'], weight: 17 }` without scheduling/group/proxy defaults.

Wrong: unconditionally clear the shared active test in an old async `finally`.

Correct: capture the run generation and clean up only while it still owns the
current test.

Wrong: parse `2026-09-13 12:10:00` in the browser's local timezone or declare a
quota usable when its countdown reaches zero.

Correct: calculate from `2026-09-13T04:10:00Z`, display `待确认` after expiry and
wait for authoritative backend quota data.

Wrong: read a stale row index after sorting and toggle whichever account now
occupies it. Correct: capture ordered IDs, end on an order change, and use the
existing account selection Set as the only selection owner.

## 8. Relogin Table Selection

The shared desktop/mobile selection toolbar includes batch enrollment planning.
Capture selected row IDs and revisions when opening the dialog; background polling
must not upgrade them. Support new and existing plans, all four execution modes,
and cancellation of waiting plans. Default to preserving each account's saved
settings; show the setup form only for new entries or explicit batch replacement.
Shared execution settings may be prefilled, but never copy the first account's
nickname, groups or proxies over other accounts. Successful rows are deselected;
partial failures remain selected and are individually displayed in the dialog.
Do not automatically retry with fresh revisions after partial success or a network
error. Keep the import-only plan dialog and endpoint's strict preconditions.

The relogin page reuses `useAccountSwipeSelect`. Keep its batch toolbar mounted,
with disabled controls when nothing is selected: inserting a toolbar during a drag
moves the row geometry and changes which rows the pointer reaches.
Polling must retain the same selection Set when no selected IDs disappeared.
Keep processing, credential verification and pool membership states separate.
The relogin table labels its cached JSON separately from current pool health.
Render `ready + synced` in the processing column only; never infer normal health from
membership or sync. Read safe `poolAccounts` from the same polled list response and
keep disabled and error filters orthogonal. Old servers without pool facts display
unknown, not normal. Uncertain pushes stay fenced even when the pool later recovers.
Keep newest material imports first using server `importedAt` order. Background changes
do not reorder entries. Display unknown import times honestly.
Share desktop spare width across identity, plan, egress and recent-operation columns;
do not let identity absorb it all while other facts are clipped. Under PLAN, prefer the
observed name for the exact workspace ID, falling back to a short ID. Allow names and
login-state labels to wrap; do not truncate a shortened ID again. Retain full IDs in
titles and the workspace picker. Known workspace choices are deduplicated; no free-text
ID editor. Text actions `重登` / `推送` have stable, non-wrapping widths. On viewports
below 1600px, the action column scrolls normally instead of covering other facts.
Mobile cards show the same observed workspace name and keep Web, Codex and pool
states separate in three compact cells. Give egress its own full-width row with a
non-wrapping, locally scrollable IP. Show the full wrapping workspace ID and success
count directly on the card, preserving zero/unknown count semantics. Use one history
entry per card; omit the duplicate OAuth detail and expansion control. Web-session
health, cached OAuth material and pool sync history remain distinct facts. Primary and icon actions have at least
44px touch height. The mobile filter dialog binds the existing filter state directly,
including active counts and reset; do not introduce separate filtering semantics.
Push confirmation captures row revisions and must not silently switch to a newer
credential returned by background polling. Keep action failures independent of
successful list refreshes, so polling cannot erase a failed push message.

Regression runners: `frontend/tests/relogin.test.mjs` and
`frontend/tests/browser/relogin.mjs` (isolated fake API, desktop/mobile screenshots).

`awaiting_workspace` renders a clickable processing status and reuses the login
workspace modal with captured `workspaceChoices` only, not pool IDs or a stored
preference. Start with no selection. Show name/plan/full ID; long names and IDs
must wrap inside 320/390px dialogs. Confirmation sends only ID, observed revision
and candidate workspace ID to `/api/admin/relogin/workspace/resume`, never a
separate preference save, generic queue or push. Lock double submission locally,
disable after a polled revision change, and show failures inside the modal.
Cancel sends nothing. Reopening resets choice/error; polling does not retry.
`browser/relogin-workspace-selection.mjs` covers these lifecycle/viewport contracts.
The backend executable contract is in `backend/account-relogin.md`.

The relogin toolbar's automatic-recovery settings dialog edits failed retries
(0..10, default 2, excluding the first attempt) and fixed retry interval
(1..1440 minutes, default 5). Keep string drafts separate from polled saved values;
opening resets drafts, cancel discards them, and failed saves retain them with an
inline error. Reject blank, fractional and out-of-range input without a mutation.
Concurrency/pause actions omit retry fields so they cannot reset saved settings.
Show server-projected `retriesUsed/maxRetries`, cooldown countdown or the short
`manual_required` cause; preserve the precedence and disabled push button for
uncertain delivery. Keep the status column wide enough for the extra line.
`frontend/tests/browser/relogin-retry-settings.mjs` covers zero persistence,
validation, polling, failed saves, legacy settings payloads and narrow layouts.

Both lists share `ReloginCountCell`, reading backend `reloginCount` and
`lastReloginAt`. Place the account columns in last-use, priority, relogin-count order, and the relogin
column after pool membership. Zero is neutral; unresolved workspace counts are
`null` and render as unknown. Do not derive counts from button clicks, statuses,
attempts or cached credentials. Last-success tooltips use explicit UTC+8 time.
The priority column reads the existing `Account.weight` without changing scheduling,
adding API calls or enabling unsupported sorting. Use a centered, fixed 88px column.
Account column storage uses `{ version: 3, keys }`: add priority to legacy arrays and
version-2 choices; only legacy arrays also add relogin count. Preserve other hidden
columns and respect version-3 choices, including an empty list, so hiding persists.
Use `relogin-count.test.mjs` and `browser/relogin-count.mjs` for regression; the
opt-in `relogin-count-preview.mjs` disables the backend proxy and serves only fake,
read-only data.

The account directory may mark an avatar with a compact top-left key badge only when
the safe relogin list reports `hasTotp=true` for the same normalized email. The badge
must not resize the identity cell, expose secret material or imply that cached credentials
or the pool account are currently healthy. Relogin-list read failures retain the last safe
projection and do not fail the account directory.

The identity avatar uses an inset ring and bottom-right shield only when
`provider === 'openai' && turnStateInjectionEnabled === true`. Gold means opted in
without a ready model. Green requires an unexpired model in the authenticated
account list's `turnState.readyModels`; its tooltip names both ready and pending
models. Partial readiness must not claim that every model can be scheduled.
Disabled, credential-error and quota-exhausted account status overrides historical
ready or refreshing State metadata. The avatar uses the error tone and the panel
shows the shared blocked reason while retaining valid cached slots. Distinguish refreshable access
token expiry from revoked credentials requiring relogin. Recovery uses the next
ordinary account-list snapshot; no optimistic readiness or extra polling.
The server readiness projection checks global/account policy, enabled status, model list,
binding revision, plan shape, credentials/quota/cooldown and the one-minute cutoff.
Cached metadata remains visible when switches are off; `enabled:false` restores the ordinary avatar.
Use the shared UI clock to age the projection, not a per-row timer or probe.
Missing projection or global-off never renders green. Missing opt-in fields and
non-OpenAI providers retain the original identity tone.
Keep the provider icon, fixed 36/40px avatar, separate top-left 2FA badge and
`data-swipe-select-handle` behavior. The existing mutation/list refresh supplies
updates; failed mutations must not invent an enabled mark.
Use `account-state-indicator.test.mjs` for rendered on/off/legacy/provider/2FA
regressions and `browser/account-state-indicator.mjs` with the read-only preview
plus intercepted synthetic mutations for menu toggles and both themes at narrow
widths. These UI checks do not validate upstream State acceptance.

The expanded account row places a persistent `State 注入` summary below the
left quota area; do not rely on avatar hover for operational detail. For every
configured model, show the safe current/next slots, character counts, capture time,
attempt count, safe failure reason, refresh/readiness label and local expiry countdown. The header
summarizes ready models and total valid slots. Missing slots say `未获取`, while
disabled, globally unavailable and empty-model states remain distinct.
Show the successful attempt ordinal separately from total attempts. Prioritize both
counts before the capture time in narrow rows, with full detail in the title.
The existing account-list timer uses three seconds while visible enabled healthy
accounts have queued/refreshing State models, otherwise thirty seconds. Keep one
timer, prevent overlapping reads, and dispose it with the page; never probe upstream.
Use `turnState.models` when available and preserve `requiredModels` /
`readyModels` as a compatibility fallback for older servers. Countdown aging
uses the shared UI clock and never creates per-account timers. Desktop uses two
slot columns; narrow screens stack slots and constrain the panel to the viewport
even though the surrounding account table remains horizontally scrollable.
Keep the summary outside the scroll region. Model rows use a stable 80px desktop
height or 96px narrow-screen height; cap the list at three rows and scroll further
models internally. One/two-model lists retain their natural height. Overflowing
lists are named keyboard-focusable regions; long model names retain full titles.
Neither the panel nor its title attributes may contain the opaque State value.
Each model has a compact refresh icon with a named tooltip for manual early
collection. Keep the fixed row height and existing internal scrolling. Disable it
when policy/account eligibility is unavailable, the model is queued/collecting,
or the authoritative cooldown has not expired. Use a synchronous per-model
submission guard and generation fencing for account changes and disposal.
Submit only account/model to the dedicated State command, never credential/quota
refresh. Successful queue acceptance rereads the ordinary account list; no extra
polling or optimistic State readiness. Display queue acceptance separately from
actual acquisition success. Backend queue deduplication remains authoritative.
There is no permanent spare placeholder. Show `待切换` only when a next slot exists;
off retains original countdowns, while cached slots do not imply scheduling readiness.
Cover the real SFC, legacy fallback, totals and countdowns in
`account-state-detail-panel.test.mjs`; the account browser regression expands a
real row and checks both themes at 1440/390/320px for clipping and overflow.

## Relogin Templates and Account Actions

- Email challenges use the shared `ReloginEmailVerification` component in desktop/mobile
  rows, maintenance dialogs and non-account maintenance tabs. Keep read-only task polling
  alive during long maintenance calls so a pending challenge cannot become inaccessible.
  Render runtime `emailVerification` independently of persisted task status; support the
  waiting filter, Enter submission, resend, cancel and expiry. Bind each submission to its
  entry and challenge, clear input on challenge changes/disposal, and never persist codes.
  HTTP acceptance is not verification success; wait for the task state. A failed automatic
  pickup must retain manual input. Do not duplicate a code in notifications or history.
  A successful resend notice means the upstream accepted the request, not that the
  message was delivered. If the task reports an unconfirmed send, remove the stale
  input and show the authoritative failure; verify this on desktop and mobile.
  Expose compact result details through TextDetail on hover, focus and click, not
  native title alone. Mobile result details must not also open operation history;
  keep the history action separate and test tooltip bounds and Escape dismissal.

- Keep the key badge independent from the account action's busy/blocked state.
  The menu uses a bounded current-page action query, immutable clicked target
  and version, independent error state, and cancellation for reads only.
- The account-menu `立即重登` action retains its existing operation guards and
  queues login plus automatic settlement to the selected account on one click; no
  second confirmation dialog. Preserve the request revision and backend target fences.
  Show progress, block duplicate submissions, refresh account
  facts/counts on completion, and retain actionable failures. Do not implicitly
  enable scheduling or require the per-entry automatic-relogin switch.
- Template management reuses import scheduling/group/proxy controls. Persist on
  the server; copy editable group arrays and retain template revision for save/delete.
  Missing group references must remain visible and explicitly removable.
- The shared `components/account-templates` editor/picker and `api/modules/account-templates`
  serve both pages from one catalog. State is only the account boolean switch, default
  off in new/edit forms; never include model/global State parameters. Applying a legacy
  untouched template preserves existing State, while explicitly saving it records the switch.
- Account management applies a clicked template to a copied set of selected IDs, including
  other pages, using the template ID/revision rather than client-side config. Disable
  application with zero or more than 1000 IDs; keep management available without selection.
  Refresh templates on menu open, retain visible mutation errors, and reread account/group
  facts after success without discarding cross-page selections. No permanent template binding.
- Own the submission lock in a local synchronous ref, not a parent-fed `defineModel` whose
  reflected update can lag until the next render. Test two clicks in one event-loop turn
  and assert one mutation. Abort stale catalog reads, never retry an uncertain mutation.
- New-account push reuses `AccountSetupFields` and the account-create converters,
  with OpenAI fixed and its platform chooser hidden. Reset on open, preserve the imported
  exit by default, and let a template prefill editable fields. Send final settings, proxy,
  optional monitoring selection and frozen template/row revisions; omit new settings
  for existing-only batches. Mixed batches apply them only to new imports. Show the
  workspace name or short ID while keeping the complete ID expandable. Desktop/mobile
  queue buttons explain pause and active tasks with the same helper; do not invent extra
  blocking conditions. Egress shows name, available last-success latency and a single-line
  address, with detection time in details, without starting extra probes.
  Show request failures inside an open confirmation as well
  as after closure; polling must not erase them or adopt new versions.
- List login confirmation and maintenance use the same workspace card and account plan
  badge. Named choices come only from the observed maintenance directory, deduplicated by
  ID; unavailable choices stay visible and disabled. Without a directory, keep the existing
  highest/original policies rather than inventing names or availability from pool targets.
  Explicit workspace selection queues `switch_workspace` with the displayed row revision;
  highest/original policies keep the ordinary queue endpoint and batch behavior.
  Authorize and force-login also queue, preserving their distinct login semantics. Display
  current queued/running status before historical maintenance results. Cancel refreshes the
  row; never turn off automatic recovery implicitly. Reading local material stays available
  while another task is queued.
- Verify CRUD, reload, cancellation, stale responses, no-template/mixed pushes and
  desktop/mobile layouts with synthetic endpoints only. Change themes through
  the actual theme control so generated CSS variables match the selected theme.

## 9. Group Monitor Overview

- Keep provisional-account counts off the cards. Existing help text explains
  peer fallback, shared dynamic capacity and mixed-lifespan expiry only.
  When occupancy is unknown, display neither a numeric numerator nor denominator.
  Concurrency progress uses the server's dynamic capacity, not configured limits.
- Keep total/normal in one compact left summary, with up to three monitor groups
  per page (two/one at narrower widths). Divide remaining width by the actual
  visible card count, including the last page. Default card height is about 128px.
  Do not restore the removed error/quota cards.
- Display a group when pinned OR `memberCount > 0`, regardless of enabled state,
  healthy-account count or traffic. A compact pin chooser includes empty groups.
  An all-empty catalog may read one existing group to initialize the viewer scope
  and restore pins, but must not keep displaying/polling an unpinned empty group.
- Pins are origin- and authenticated-viewer-scoped display preferences only.
  Latest pin goes first; toggling a pin returns to page one. Do not mutate group
  priority, membership, account selection or the account table's pagination.
- Query only visible IDs. Cancel older requests on page/visibility changes and
  scope disposal; guard publication by generation. Keep per-group sample times:
  a recent page-two reply must not make old page-one records look fresh.
- Monitor polling is independent at 10 seconds; account-list polling is also
  10 seconds. One refresh icon in the last visible card's header controls the
  entire visible monitor page without increasing card height. Disable it while
  loading and guard repeated calls. Initial load, automatic polling and
  page/visibility changes read shared server snapshots without a refresh flag.
  Only manual refresh/retry sends `refreshForecasts=true` to trigger a global
  sample. Background sampling continues without a visible page; never request
  upstream refresh. A successful GET must retain the server sample timestamp,
  so repeated reads of an old snapshot still become stale after 45 seconds.
  Preserve page, pins and existing values on failure, without refreshing the
  account list or its separate quota cache.
- A wholly unestimated remaining balance displays “学习中”; mixed groups display the known subtotal.
- Unknown data and failed reads are not zero. Retain stale values with a warning;
  hide balances when their source reset expires. Idle rate never implies infinite ETA.
- `tests/group-monitor-preview.mjs` is an opt-in local-only fixture server using
  the actual overview component and theme. It disables the regular backend proxy
  and rejects unsupported API operations; never present its samples as live data.

## 10. Native Catalog and Connection Tests

### Scope / Trigger

Account-row catalog downloads, existing connection tests and committed editor saves.

### Signatures

`getAccountModelCatalog({accountId}, options)` reads the authenticated catalog GET.
Completion events do not expose an upstream-returned model field.
Existing connection tests remain POST JSON with prompt, interface, stream and model.

### Contracts

Download `result.catalog` only, not the admin envelope or account credentials.
Deduplicate each account synchronously, abort pending reads on disposal, and
serialize Blob delivery across account exports because `useDownload` owns one URL.
Skip disposed queued downloads and recover the queue after a failed delivery.
Keep requested and mapped model identity; do not record or display the model declared
by the upstream response. Preserve run-generation cancellation fencing. Ignore the
legacy returned-model field if an older server still includes it. Raw downstream
responses and native catalog downloads retain their original model fields.
Never add active identification, extra model calls or automatic reconnects.
Single/batch save success closes promptly; account/group reloads cannot make a
committed mutation appear failed or retain the saving state.

Account model reads and refreshes expose `observedAt` / `observedAtDisplay` from
the last successful provider fetch. Show the timestamp only with a non-null
observation, beside the model catalog label, and clear it on account/context
changes. Failed refreshes preserve the last successful observation within the
same editor; stale completions cannot overwrite another account. Aggregated
known-model pages do not invent a per-account observation time. Catalog help
clarifies that listed model IDs do not prove support on every endpoint; Escape
closes the help before the account editor. Keep pagination and manual model entry.
Responsive browser checks must re-establish an open popover before testing Escape:
viewport changes can legitimately trigger hover-leave. Close through the popover's
own callback so delayed hover timers cannot reopen it after keyboard dismissal.

### Validation & Error Matrix

- Native request failure: error, no fallback file and no account mutation.
- Closed/disposed read: abort and suppress stale download/toast.
- Legacy returned model: ignored; it cannot change the selected request model.
- Reload failure after committed save: retain save success and handle rejection.

### Good / Base / Bad Cases

Good: two accounts fetch concurrently but deliver separate native JSON files.
Base: an old server omitting the new field still completes the existing test.
Bad: changing raw downstream model fields while removing diagnostic tracking.

### Tests Required

Use `account-model-catalog-export`, `account-save-publication`, `account-batch-editor`,
`account-test-settings` and `account-test-stream` Node regressions. The synthetic
`browser/account-native-catalog.mjs` checks downloaded bytes, exact POST input,
declared/absent models and both themes at 1440/390/320px. No production requests.

### Wrong vs Correct

Wrong: export the last globally cached plan catalog for a clicked account.
Correct: pass only that row's ID and download the selected-account native result.

## Concurrency Detail Refresh

- Read ordinary, Guardian reserved and quality pools independently. The UI never changes lease acquisition or release.
- Let details grow with the rows and scroll the viewport. Fetch pages of 100, bound each refresh by the first response's total, and deduplicate by lease ID. Missing legacy IDs retain every row.
- Refresh every five seconds only while the dialog and document are visible. Account/pool changes, dismissal and disposal abort pending reads and invalidate their generation.
- Allow one queue read per visible account and pool at a time. If it spans a refresh, hide the stale counts and keep refreshing details without canceling or duplicating the slow read.
- Publish only a complete detail refresh; keep the previous snapshot on transient detail failure. Read ordinary and reserved queue counts independently of the detail pages. Quality has no queue projection. A failed queue read or null field is unknown, never zero or a reason to discard details.
- For client keys, query the current page in batches of at most 200 while the concurrency column and document are visible. Support manual refresh, cancel superseded reads, and preserve the configured limits when counts are unavailable. Do not infer scheduling capacity from row counts.
- Test bounded pagination under changing totals, duplicate IDs, stale responses, hidden/closed lifecycle, old-server compatibility, key batches, refresh and mobile overflow.

## Codex Quota Overdraft Presentation

### 1. Scope / Trigger

The runtime overdraft switch and probe model are administrator settings. Account
rows may project probe state and per-window overdraft statistics for OpenAI OAuth
accounts. The UI is display/configuration only and never infers schedulability.

### 2. Signatures

- Runtime settings: codexQuotaOverdraftEnabled?: boolean and
  codexQuotaOverdraftProbeModel?: string | null.
- Account quota: optional quota.overdraft with status, probe metadata and
  window records keyed by the existing AccountQuotaWindow.key.
- Window statistics carry server-formatted request, token and USD cost strings;
  the browser preserves those exact displays.

### 3. Contracts

- Missing settings load as disabled with probe model gpt-6-astra.
- Save the trimmed model exactly; never apply aliases or hidden fallback models.
- Put the status above the existing quota summary and each active overdraft line
  above its existing 5h/7d progress row. Do not create a separate account column
  or large detail card.
- Keep the native quota percentage unchanged, including 100% while overdraft is active.
- Hide the feature completely for non-OpenAI accounts and absent/null projections.
- Detailed timestamps and reasons belong in the native title tooltip; table text
  stays limited to status, attempt progress, model or retry countdown.

### 4. Validation & Error Matrix

- Enabled with an empty model -> block save with a warning.
- More than 128 characters or any control character -> block save.
- Disabled with an empty draft -> persist the default probe model.
- Unknown reason codes -> show the server code in the tooltip, never invent success.
- Unknown/absent account state -> render no placeholder and preserve existing layout.

### 5. Good / Base / Bad Cases

- Good: a passed 5h/7d account shows one compact status plus exact per-window stats.
- Base: an old server omits every new field and the current settings/accounts UI is unchanged.
- Bad: turn 100% into remaining capacity, show stale state on xAI, or move overdraft
  into the ordinary account status column.

### 6. Tests Required

- runtime-settings.test.mjs: default, exact roundtrip and invalid model inputs.
- codex-quota-overdraft.test.mjs: status/reason/countdown and window-key mapping.
- browser/codex-quota-overdraft.mjs: actual settings page, desktop table,
  mobile cards, missing state, provider isolation, no external requests and overflow.

### 7. Wrong vs Correct

Wrong: duplicate probe details in a new account card and derive active windows from 100%.
Correct: render only the server projection inside the existing quota components and
match window statistics by exact stable window key.

## Relogin History and TOTP Detail

- Place `上次重登时间` immediately after the library identity column. Read `lastAttemptAt`
  for all outcomes; fall back to the existing successful `lastReloginAt` for old entries.
  This does not change `ReloginCountCell` or pool success-counter semantics.
- Clicking the timestamp lazily opens paginated history. Show acquisition and push
  results separately; a verified login with failed/uncertain push is not synchronized.
  No old detail is fabricated. Cancel stale reads on close, entry change and disposal.
- Clicking the library email lazily reads only TOTP via the authenticated no-store
  endpoint. Use `useCopyText`; never persist the secret or fetch it with the list.
  Cancel immediately on close and clear plaintext after the real leave transition;
  an old response/afterLeave callback cannot update or erase a reopened modal.
- Retain existing swipe handles and selection exclusions for interactive buttons.
  Verify real dialogs and the menu at desktop/mobile widths with synthetic data.

## Account controls (v3.50.0)

- Quota settings use account-wide keys and retain saved missing-window keys. Each bucket stores
  `{limitPercent, warmup}`. Validate integer 1..100 (empty clears), and require a model when warmup
  is enabled. Run form validation before batchUpdateAccounts; reload the current account after save.
  Old limits migrate unchanged; bucket warmup defaults off and is independent of global Cron.
- quota_paused is a distinct scheduling status. Dashboard limited-quota count includes paused and
  exhausted accounts. Keep local multi-group badges wrapping naturally on desktop and mobile.
- Concurrency details grow with actual request rows. Keep an accessible modal and viewport scrolling;
  do not restore a fixed empty inner height to satisfy an older layout assertion.
- Weekly reset opt-in and threshold remain in the existing per-account AutoReset panel.
  Both expiry lead and weekly remainder have visible labels, accessible names and
  units in legacy and combined modes. Hidden fields must not leave visible labels.
- Device queries show a single in-dialog failure state, distinct from a successfully
  loaded empty list. Keep refresh available on failure. Show the all-device action
  only with a loaded list and retain its confirmation, including for an empty list.
- Device sign-out with changed identity, invalidated session or unconfirmed result
  (including HTTP 200 with `request_unconfirmed` or `sign_out_unconfirmed`)
  clears stale devices and keeps the error in the dialog. Refresh only the list,
  never replay a mutation. Ignore late results across close/reopen or account changes.
- Warmup edits a `string[]` with `BaseInputTag`; read legacy/saved strings by splitting on `;`,
  and persist independent five-field rules joined by `;` (255 UTF-8 bytes total). Commas remain
  field lists. Enter and blur commit drafts before save; invalid/empty rules and line breaks are rejected.
  Enabling requires a rule and model; disabled/empty is allowed. Migration 0088 disabled the old
  single-time plan, but the multi-rule update preserves existing Cron. Runtime matches any rule
  using the existing deployment timezone and durable minute claim; overlapping rules do not
  duplicate a warmup. Only clearly idle 0% windows qualify.

### 部署默认出口（官方 v3.46.0）

账号维护的「出口不可用」涵盖业务和维护。动态请求策略与基础维护线路分开显示。
独立维护绑定单独计数，解除业务绑定时保留维护配置。未入池资料引用不计入池内账号数。
同一母号和工作区刷新期间保留有效选择并暂时禁用相关操作，成员核对失败或范围变化时清除选择。

账号出口选择器的内部 `direct` 值表示清除显式代理并写 `egressMode:unchanged`，保留模板、
单账号与混合 Provider 批量保存合同；界面展示为“部署默认出口”。实际 HTTP/WS 无显式路由时
跟随部署代理与绕过规则。探测将该选项映射到 `useDeploymentProxy:true`，强制直连探测独立保留。
禁止只重命名选项而漏掉 `accountEgressPatch` 的混合批量 OpenAI 覆盖清理；既有
`mixed providers explicitly choose common exits` 回归必须保留。Mihomo/IPv6 显式选择仍独立。

## Account Query Toolbar

- Keep labeled search, status, group, plan and provider filters separate from list
  tools. Applied filters have individual removal and a reset action; preserve the
  selected sort, selection and existing server paging/debounce contracts.
- Filters wrap according to usable width. List column preferences, template tools,
  batch controls and imports remain available on desktop and mobile. Never replace
  authoritative account filtering with filtering only the currently loaded page.
- Mobile and desktop representation switches keep using the same account handlers.
  Browser coverage verifies search removal, plan reset, retained sort, pagination,
  selection, groups, quota refresh and account actions.

### Codex plan filters

#### Scope

The account toolbar uses a fixed Codex catalog, independent of loaded accounts or
current filters. Include All plans and the 15 names in `codexPlanFilterOptions`;
do not add xAI, Other or Unknown options. Reserve enough plan-field width for full
option names; let the toolbar wrap its fields on narrow screens.

#### Signatures

`GET /api/admin/accounts?planType=openai:<raw-alias>` reaches
`AccountPlanFilter::Raw(String)`. `ProviderAdmin::plan_type_aliases(&str)` resolves
it to `ProviderPlans { provider_kind, plan_types }` before the Store query.

#### Contracts

OpenAI owns display names and aliases in `providers/openai/src/admin/plans.rs`.
Free includes `free/free_workspace/guest`; Business includes
`team/self_serve_business_usage_based`; Business Premium uses
`self_serve_business_prolite`. Enterprise includes
`business/ent26/enterprise/hc/enterprise_cbp_usage_based`; Edu includes
`edu/education`. Other entries are distinct, including ProLite, Pro and ProMax.
SQL matches the stored account plan, trims grouped values, and applies the alias
set and provider intersection before counting/paging. This change does not add
quota-snapshot fallback to filtering. Raw queries retain single-value matching.

`sortBy=planType` is independent of the filter. Send paired comma-separated
`sortBy` and `sortDirection` values. The server applies all keys in sequence
before paging. Only a final displayed plan or group rule adds a creation-time
tie break before ID. Do not re-sort a page locally.
Persist the choice on desktop and mobile. A changed plan or display name on
quota refresh requires reloading the current page, even if the ID is unchanged.

#### Validation and errors

- Known provider plus unknown plan: reject as invalid before querying the Store.
- Unknown prefix: retain raw query behavior; do not guess another provider.
- Conflicting provider filter: return an empty intersection, never override it.
- No matching accounts: keep all 16 selector entries; clearing removes planType.

#### Cases

Good: `openai:team` matches both Business aliases on OpenAI accounts.
Base: raw `business` still matches only that raw value, case-insensitively.
Bad: treating raw `business` as Business would contradict the Enterprise badge.

#### Required tests

Cover all display aliases, distinct Pro tiers, legacy raw queries, invalid groups,
provider intersection, SQL totals and every page. Browser checks at 1440/390/320px
select each option, check request values, clear filters and verify readable labels.

#### Wrong and correct

Wrong: derive options from the current page or filter already paginated records.
Correct: fixed UI options, provider-owned aliases, bound SQL before pagination.

### Shared controls and subpath hosting

Full-height pages use the layout-owned `--page-height`. NewCPR keeps its `h-13`
topbar, so deduct its height as well as the page padding and any PWA titlebar inset.
Verify the rendered desktop panel bottom, including padding, at normal and short
viewport heights; horizontal overflow checks alone do not cover this contract.

Base controls resolve size from explicit prop, nearest form, config provider, then their existing
fallback. Preserve local sm/md/lg, table column layout, multi-group wrapping and mobile cards.
`validateEvent: false` disables event-triggered field validation, not explicit form validation.
Table size, stripe and rowClassName must reach real rows; pagination supports hideOnSinglePage.
Numeric scrollbar height/maxHeight use px, including zero. Empty/loading/no-match select text
uses caller overrides when present. Keep NewCPR tokens and existing public component interfaces.

`CPR_WEB_BASE_PATH` is a build-time base (default `/`). Router history, management API requests,
static icons/PWA and browser session restoration use that base. Reverse proxies must strip the
prefix for backend routes and rewrite Cookie Path and relative Location, including Realtime calls.


## v3.54.0 Native Admin Integration

- Group forms persist modelAccess, Fast/Ultrafast and five independent permission
  fields (`allowImageGeneration`, `allowSubagents`, `allowSound`,
  `allowVideoUnderstanding`, `allowLive`). Default absent flags to true. Send
  only changed permission fields on update; explain Key-wide denials on demand.
  Model shortcuts add gpt-image-2 and gpt-image-1.5 with exact-ID deduplication.
- Client Key batch editing resets the draft when reopened and sends only selected
  patch fields. Closing statistics/alignment invalidates pending loads before the
  modal's leave transition; clear content after leave, preserving the existing body lock.
- Statistics trend/model table share the server asOf. Missing values remain unknown
  and estimated costs retain their marker. Reference account search is paginated;
  alignment is a one-period action, not an ongoing upstream budget controller.
- Runtime settings require Guardian and country policy fields. The independent
  user-agent and reset-credit forms keep their own save contracts.
- Usage errors keep the error column left, time second and actions right. A bounded
  keyboard-dismissable popover exposes the full detail; preserve specific local WS
  close/continuation reasons before the official generic reason/message fallback.
- Browser regression covers 1440/390/320px error details and the existing 15 Codex
  plan filters; group/key/settings dialogs use 1440/390px with synthetic network
  fixtures. Check geometry and interactions, not only classes or source text.

### 原生平台能力与额度显示

- 状态标签和筛选沿用服务端状态。按所有有效额度窗口汇总组拒绝，同组只列一次恢复时间；不覆盖整号限制或保护信息。截止时回读，返回可见页面时已重置但有本地 Token 的零使用率窗口也需刷新。
- 状态详情受可视区宽高约束，标题保持可见，正文可滚动。短屏同时显示多组限制和单模型冷却时，验证末项、底部建议均可到达，Escape 后可继续操作。
- 连接测试弹窗按账号 ID 使用当前列表状态；离开列表后保留原账号身份和测试内容，隐藏过时的状态标签。

- 平台选项包含Antigravity；账号入口、重授权、刷新和导出按后端capabilities，不按平台名猜测。选中账号缺失或不支持导出时阻止执行；打开确认窗和确认时都校验，跨页缓存保留。
- Codex固定15套餐独立保留；AGY/xAI套餐不混入Codex下拉列表。账号生图预设仅向OpenAI提供；混合平台批选不附加OpenAI预设。
- 额度分组与窗口使用统一国际化presenter，未知组名/时长保留fallback，不改写上游额度；已知窗口Token为0时显示0，缺少归属保持未知，不能互相替换。AGY本地近七日用量独立展示。
- 三平台全局/下游Key身份使用同一编辑器合同，未知UA补配套头，Key只发实际改变的覆盖值；安装种子与null清除语义不变。
- 浏览器覆盖AGY授权/文件入口、Key共享、已知/未知自定义UA，以及桌面/窄屏额度与设置；不能以静态类型通过代替交互验证。


## Account platform icons

Use `accountPlatform` for account-owned icon overrides and Provider defaults. The build-time catalog and API allowlist must come from the same icon package; load SVG components lazily. Icons do not indicate credentials, model entitlement or upstream address.

Account editing omits unchanged icons and sends an empty string for explicit reset. New import settings omit an unset icon, preserving an existing account on reimport. Template prefill keeps final form edits authoritative and retains its revision fence. Icon-only batch edits are valid. Preserve custom names, 2FA, quality marks, mobile layouts and lifecycle cancellation.

Validate the real picker in Chromium and WebKit: first-page bounds, search, disabled items, keyboard pagination, IME Enter, focus, nested Escape/Tab, scroll tooltips and narrow light/dark layouts. VM loaders may stub only display dependencies; they do not replace this browser validation.

### v3.60.2 native tooltip cleanup

Remove browser-native title attributes at the reviewed upstream consumers, not
component title props or existing explanatory dialogs. Keep unique failure reasons,
full timestamps, diagnostic counts and rates, and truncated monetary values available
through `TextDetail` (hover, focus or click). The personal information dialog displays
compact total and peak token counts as plain text. Cache heatmap labels by data and
display mode. Pointer selection updates one readout. The calendar has one Tab stop
and arrow keys move between available days. The local quota reset/forecast explanations and retired-product
exclusions remain separate contracts. Preserve the hidden Gemini quota heading,
shared UI clock and account table layout. No new request-side work is introduced.


## Google account profiles and direct RT import

- Antigravity RT mode wraps each line in the existing `provider=antigravity`, `version=1`, `accounts[{refreshToken}]` import contract. Preserve task idempotency, template revisions, purchase inputs and egress; never invoke OpenAI 2FA enrollment for Google.
- Profile management saves login notes independently of live provider accounts. OAuth handoff carries only a local profile ID/email hint. Existing onboarding owns actual templates, costs and identity verification; switching provider clears the hint.
- Fetch plaintext only after explicit view. Generate TOTP on the server so HTTP admin pages work without WebCrypto. Expire display using monotonic elapsed time, the server's remaining validity and conservative whole-second allowance. Do not copy a stale code after a background tab resumes.
- Stop reads and timers immediately on close; clear material after real modal exit/unmount. Fence late responses across account changes, close/reopen and disposal. A stale revision error preserves edited fields and never silently replays with a refreshed revision.
- A pending code-copy operation keeps its original read generation and returns nothing after that generation is replaced, even when a new profile has already loaded. Saving conflicts offer an explicit discard-and-reread action; refreshing list summaries must not discard the editor draft or silently advance its revision.
- An unmounted profile editor releases its parent's busy state even if its write response has not arrived. Verify a delayed list read that removes the active editor during a save. Long emails in deletion confirmation belong in wrapping body content, not an unbroken modal description.
- On narrow screens, profile details occupy their own row above actions; buttons must not squeeze the email into a narrow column. Check readable bounds as well as overflow, and switch the real runtime theme when verifying light/dark layouts.
- The Google profile list's same-email pool flag is informational, not credential or purchase identity. Deleting a profile must not delete or update any pool account. Verify the real import, copy, edit, delete and OAuth flow at desktop and narrow mobile widths.

## Daily Schedule Editor

- The policy dialog edits off-shift session handling and the account-wide weekly quota
  cutoff. Preserve `earlyFinish` and `limitPercent`. Missing weekly usage follows the
  shift; daily, short and model-specific windows do not trigger the cutoff. Do not
  infer recovery from midnight, an expected reset or use of a reset credit.
  Use the translated weekly threshold as the number control's `label` and `%` as
  its unit. The API requires an integer from 1 to 100; `step` alone does not round
  typed fractional input. Verify the submitted policy and its revision after editing.
  Its removed availability preview must not reintroduce minute-based server queries.
  Derive the current planned count from coverage bands and the sampled server clock;
  refresh when that clock expires, preserving the existing background/draft guards.
- Project editable cohorts to targetCount/visible/bands without changing the server
  summary contract. Initial/page loading uses the empty-state component; background
  refresh keeps the timeline. Preserve revision checks, cancellation and pending edits.
- The compact remove icon means removal from the schedule, through the existing
  confirmation and save flow. Use BaseIconButton.label and the right-sticky actions
  column; verify pointer/keyboard hints, translations and mobile coverage alignment.
- The timeline and coverage strip share fixed account/action widths and 12px
  horizontal content padding. Use the table's content layout with growth only on
  the timeline column; proportional columns misalign desktop bands even when the
  two scrollLeft values match. Assert rendered origins/scales as well as scrolling.
