# Proxy and Responses Delivery Contracts

## Saved Proxy Enablement

- `0072_outbound_proxy_enabled.sql` adds `enabled=true`. Disabling preserves the
  stored binding and credentials but projects no proxy or proxy location for new
  requests. Reenabling restores the stored route. Do not disable the account.
- A business URL change, unbinding, deletion or actual enablement toggle locks
  every affected account in the same transaction and invalidates the quota
  document, observation time and group-limit deadline together. Keep the snapshot
  for quota-paused accounts. Do not clear account-wide exhaustion, change the
  credential revision or invalidate a snapshot for a metadata-only edit, unchanged
  selection or maintenance-only update. Apply this per workspace on template
  application and recovery. Reimport still requires a matching authentication
  kind and a verified catalog to carry quota facts across credential revisions.
- A dedicated maintenance binding is not a business fallback. Retain its ID and
  fail closed when the saved proxy is disabled or missing. Disabled saved proxies reject new bindings/imports;
  omitted update fields preserve state. Keep existing connection-test admission.
- Delete accepts 1-100 targets in an array, even for a single row. Reject duplicate
  IDs before decoding individual revisions. Each target locks its revision after
  the existing configuration/import locks, clears `outbound_proxy_id` and
  `outbound_proxy_url` and audits business unbindings in its own transaction.
  Stale deletion must not unbind accounts or modify identity/scheduling fields.
  Return ordered results and publish only the last committed revision per batch,
  including when a later fatal error leaves the remaining targets skipped.
- The admin UI previews all selected IDs in one query. Count business and maintenance
  separately and count distinct pending profiles across all targets. Issue per-proxy
  snapshots over stable IDs and roles only. Compare each supplied snapshot inside
  the delete transaction under the egress, proxy and profile write fences. A membership
  change, even with identical counts, is a per-item conflict with no committed writes.
  Omission retains revision-only API compatibility; explicit null is not omission.
- Migration `0126` projects seven ordered proxy reference slots. Filter with indexed
  array overlap before expanding slots; retain duplicates and null positions. Changes
  to a slot lock the affected old and new proxy rows `FOR KEY SHARE`; identity changes
  cover every reference. The delete must take `FOR UPDATE` first and read the snapshot
  in a separate statement after any wait. Never lock the entire profile table on deletion.
- `HttpProxyProbe` uses separate IPv4/IPv6 icanhazip endpoints. Preserve the
  response cap, single-address parsing, CA verification, no redirect and no
  proxy-to-direct fallback. Location and custom trace parsing are independent.
- The ordinary managed pool excludes disabled records on its existing background
  refresh; preserve managed-source selection, in-flight leases and IPv6 policy.
- Verify real PostgreSQL roundtrips, API fields, reauthorization/relogin, stale
  revision conflicts, import locks and browser cancel/failure/restore/delete flows.

## Connection Test Proxy Diagnostics

- `ProxyConnectionHint` is diagnostic metadata only. It must not affect error
  kind, send state, retry policy, account switching, quota or account health.
- Carry hints from HTTP/WS and xAI transport through `ProviderDiagnostic`,
  both `observe_probe_failure` and `AccountProbeError::from_provider`, Admin
  events and SSE `proxyHint`.
  Expose hints only for Provider local failures; upstream/gateway errors stay distinct.
  Captured upstream status/code/body is upstream evidence even with `NotSent`;
  the local helper must use the same evidence rule as the main probe path.
- Use official values `invalid_configuration`, `unreachable`, `tunnel_failed`,
  `check_proxy`. HTTP connect failures with a selected proxy only suggest checking
  it; they do not prove the proxy caused the failure. WS hints follow the active
  dial stage, including timeouts; local target DNS and CA failures must not inherit
  a stale proxy-stage accusation.
- NewCPR account and managed exits both carry diagnostics. Keep source-bound
  IPv6 errors and connection-budget behavior. Preserve upstream HTTP rejection
  status when passing the selected account into the shared error mapper.
- Preparation uses the same safe diagnostic mapper in account exit and Live
  paths. Never render raw reqwest/URL credentials as a new diagnostic message.

## Upstream WS Message And Opening Compatibility

- New-chain pool profiles include the effective opening beta feature set and
  window ID, in addition to existing account/client/egress/session/auth identity.
  Sort and deduplicate comma-separated beta features. Compute compatibility
  from effective headers, so omitted and explicitly selected default beta remain
  equivalent. Do not alter outgoing headers or prompt-cache identity.
- Exact connection-local continuations still resolve their original socket even
  when the new-chain profile changes. Never replace owner resolution with a new
  opening that merely carries the previous response ID.
- Parse ordinary WS JSON once and preserve its raw wire representation. Only
  after single-document parsing fails, attempt recovery of at most 16 complete
  typed JSON documents from a message of at most 16 MiB. Validate the complete
  message before yielding recovered events. These are repair budgets, not new
  limits on ordinary valid single-event messages.
- Incomplete documents, garbage tails, untyped recovered documents and repair
  budget overflow become a payload-free `InvalidEventJson` protocol diagnostic.
  Retire the connection, preserve sent/ambiguous send state and do not grant replay
  or account-health penalties. Valid unknown single-event JSON retains its prior
  compatibility behavior.
- Preserve text/tool/event order and bytes. If a terminal has additional complete
  documents in the same message, do not forward the tail or return the connection
  to the pool. Never synthesize success or replay a possibly executed request.
- Native WS forwards parsed lifecycle/metadata immediately, regardless of the
  legacy prefetch setting. Check connection-limit errors at the first non-prelude
  body frame without pre-reading. Forwarding replaceable preludes leaves the
  independent replay barrier open; business, unknown and terminal events close
  it permanently. Preserve retry proof/budgets, cancellation, exact continuation,
  warmup and outgoing identity.

## WebSocket Context Window Boundaries

- Read window identity from the original `response.create` frame before provider
  identity projection: nonempty `client_metadata.x-codex-window-id` takes priority
  over the JSON string `x-codex-turn-metadata.window_id`. Only the first accepted
  frame may inherit an opening turn-metadata window when its own is absent.
- When both the last successful window and the new explicit window are known and
  differ, remove `previous_response_id` before shared request decoding and retire
  the connection-local response/private replay snapshot, even without an anchor.
- Commit the observed window only after successful execution finalization.
  Missing or malformed window hints do not imply a rollover. Later omissions
  never fall back to opening metadata. Preserve input/tool items, cache keys,
  scheduling, account identity, HTTP ingress and all transport retry policies.

## 1. Scope / Trigger

Apply when changing proxy import, account mutation, transport selection or
buffered Responses delivery. These contracts describe the CPR implementation,
not Sub2apiQX. The opt-in IPv6 and device-continuity extension approved on
2026-09-11 is specified in `client-continuity.md`; it does not import QX TLS
profiles or random fingerprint generation.

## 2. Signatures

- `POST /v1/responses`: only boolean `stream=true` selects downstream SSE;
  omitted, false or non-boolean values use buffered delivery. Preserve the
  original field for the existing Provider normalization and validation path.
- `decode_request_object`: consumes boolean `use_websocket` into protocol context.
- `websocket_upstream_request(&CodexResponsesRequest)`: normalizes a clone.
- `ExecutionSession::fail_delivery(GatewayError)`: finalizes a local delivery
  failure without reporting it as a client cancellation.
- Account mutations select `AccountProxySelection::{Direct, Url, Saved}`.
- `outbound_proxies` owns proxy credentials; `provider_accounts` retains both
  `outbound_proxy_id` and the resolved `outbound_proxy_url`.
- Migration 0005 adds managed proxies; 0001-0004 remain byte-identical.
- `AccountDirectoryItem.effective_concurrency_limit: NonZeroU32` projects to
  read-only `AccountView.effectiveConcurrencyLimit: u32`.

## 3. Contracts

- A stale proxy-test result must finish transaction rollback before returning
  its conflict, releasing the import-exclusion advisory lock. Transaction drop
  alone queues rollback and can spuriously reject the next valid operation on
  another pooled connection. Cover stale-then-current writes without retry sleeps.
- `stream=false` must not force HTTP. Preserve transport override, fallback and
  continuation ownership. Both HTTP and WebSocket send streaming upstream copies;
  only the downstream HTTP response is buffered into complete JSON.
  The official Chat ingress does not accept the legacy Chat-only use_websocket
  extension; native Responses overrides remain owned by the existing provider.
- The HTTP omitted-stream default is buffered and must not insert `stream=false`
  into the opaque request body. A downstream WebSocket `response.create` frame
  keeps its existing omitted-stream default of streaming and rejects explicit
  false or non-boolean values.
- Never mutate the original request's `stream` or copy downstream credentials
  into the selected account's identity. Reuse existing transport projection.
- Native buffered Responses uses `recover_response_output`. Official Chat uses
  the upstream `collect_response` completion-item contract instead. Following
  Sub2API `7ee00e1897`, a nonempty terminal output with no non-whitespace message
  text is supplemented from received `response.output_text.delta` events: fill
  the first empty message text part, add a part if needed, or append a message
  when none exists. Nonempty terminal text wins, and no received text means no
  synthesized reply. Preserve existing items, metadata, usage, terminal status,
  error/cancellation guards and call-identity-based tool argument recovery.
  This must not emit additional streaming events or alter transport, scheduling,
  headers, affinity or retries.
- Generate normalizes string `input` and the exact `fast` tier alias only in
  outbound copies. HTTP adds `store=false` only when absent. Preserve explicit
  values, `context_management`, local continuation intent and WS store policy;
  do not broaden the existing parameter removals. Body and routing tier hint
  must agree without changing the original request's affinity inputs.
- Account `outboundProxyId`: omitted preserves, empty string clears the explicit proxy,
  nonempty selects a saved, enabled proxy. Untested and failed last tests do not
  block explicit selection (official parity, 2026-10-30). Do not send a redacted
  display endpoint back as a connection URL when toggling account status.
- Single-account updates carry the same nullable `egress_mode` as bulk updates and
  commit it with proxy changes, scheduling and audit through the existing transaction.
  A complete deployment-default/proxy selection (`Account` source, explicit proxy selection,
  `Unchanged` egress) resets OpenAI overrides in mixed batches only; unsupported
  explicit IPv6 policies still fail atomically rather than partially applying.
- Import `clear_outbound_proxy` defaults false. Explicit true clears URL and saved
  proxy ID inside the import transaction and conflicts with a saved-proxy reservation.
  Wire settings and durable 2FA enrollment must preserve this flag and all three
  `egress_mode` states. Existing-account relogin remains credential-only.
- Template `preserve_outbound_proxy` defaults false for legacy compatibility. True
  omits the proxy mutation and cannot accompany a proxy ID. Both manual application
  and quality-remediation application honor it. New template preservation must also
  omit request source and IPv6 overrides, not silently clear them.
- Batch `concurrencyLimit`: absent preserves, `null` restores default, number
  sets the override. Use `deserialize_optional_nullable`; plain nested `Option`
  does not distinguish JSON null from an omitted field.
- Account directory/list/detail/refresh views expose the configured effective
  capacity separately from the nullable override. Resolve account override
  first, else the `SettingsStore.load_runtime_settings()` default; read the
  default once per page. Never write this projection into account settings.
  Valid limits are 1..u32::MAX; disabled/cooling accounts retain configured
  capacity rather than being presented as zero. Global changes appear on the
  next directory query; this is not a new scheduler or capacity refresh loop.
- Proxy connection changes update bound URLs and runtime config revision, but
  never rewrite provider credentials or increment `credential_revision`.
- File/token imports reserve a selected saved proxy before upstream preparation
  and revalidate before persistence. Cancellation must release the reservation.
- Proxy probing receives the same custom-CA builder as OpenAI transport.
  A proxy failure is not permission to connect directly.
- Unsaved proxy probes use the same four test slots and transport as saved
  proxy tests. They require admin authentication but never call the store,
  publish a revision, or update account bindings. Cancellation releases a slot.
- Editing a proxy with an empty URL keeps its saved credentials. The form can
  test that saved proxy by ID; a new URL is probed before an explicit save.
- Saved proxy selection and import reservation require enabled, not successful
  last-test status. Attach the saved WS capacity immediately when resolving a
  selection. Disabled proxies keep existing bindings but reject new selection.
- Ordinary proxy batches follow official `3a2ccbc5`: create groups of ten, test
  groups of two, stop on systemic/uncertain failures and permit editing only known
  failed/unstarted rows. Batch errors retain HTTP status and stable code. Strip
  successful credentials immediately and all retained credentials on disposal.
- Proxy input parsing follows the fixed official algorithm (four schemes, bracketed
  IPv6, encoded credentials, duplicate lines, 100 rows and 512 KiB). Full URLs still
  receive authoritative backend validation; display only redacted endpoints.
- Location normalization validates raw control characters before trimming city and
  region. Manual one-shot detection does not toggle saved automatic-location mode.
- When local account scheduling ends with no eligible account or no capacity,
  that terminal scheduling error takes precedence over a stale retryable
  account-authentication failure for client delivery. The earlier failure
  remains in intermediate request diagnostics; genuine final upstream 429/502
  responses keep their existing delivery contract.
- A terminal send-state update and final request write belong to the same
  session-owned future. Cancelling an event wait must not drop or restart the
  send-state update, replace the terminal reason, or lose pending cleanup.
- Local delivery failure stops remaining work and reuses the existing
  finalization/settlement/release path. Before commit it is Failed; after commit
  it is Incomplete. Preserve a pending provider error or already-started terminal
  write, including true cancellation. Do not create provider health penalties.
- A remote WS close 1009 is `InvalidRequest` with status 413 and code
  `message_too_big` before HTTP delivery. After streaming has committed, retain
  the already-sent HTTP status and deliver the error event instead. Preserve
  close details and send state, but do not spend
  recovery budget, replay the request, or classify it as an invalid account.
  The close handler adds no replay or post-send HTTP fallback policy.
- Empty-body HTTP 404 path-block detection must check the failure source.
  Parsed SSE/WS events pass no HTTP body to the classifier; this is not evidence
  that the actual response was empty. A structured missing-item 404 remains a
  request error, with its raw event/status preserved and no credential mutation
  or replay permission. Keep explicit auth/ban evidence ahead of generic status
  rules and preserve the existing actual-empty-HTTP behavior.
- Prepare the physical WS connection before reading its advertised maximum message
  bytes. Measure the final projected JSON UTF-8 bytes before compression; strictly
  exceeding the limit discards the socket and releases the lease before HTTP
  fallback or rejection. `NewChain`, `WebSocketNewChain`, `PersistedContinuation`
  and `ExternalUnknown` may fall back. Exact continuations request client replay;
  warmup returns `MessageTooBig/NotSent`. Missing/invalid limits mean no precheck.
  Size rejection must not consume failure budget or establish sticky HTTP mode.
  Keep the frozen account, identity, selected proxy and original request semantics.
  See `upstream-hardening.md` for handshake and reconnect boundaries.
- Shared `gateway_egress::http_client` and `for_destination` use explicit proxies
  first, then deployment `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` and `NO_PROXY`.
  Explicit source-bound IPv6 is still an explicit route. `ProbeRoute::Direct` alone
  bypasses deployment proxy discovery; `Deployment` follows it. API probes accept
  `useDeploymentProxy:true` with an empty proxy URL, and reject a simultaneous
  explicit URL. Environment is cached once; changing it requires process restart.

## 4. Validation & Error Matrix

| Input / state | Result |
| --- | --- |
| HTTP non-streaming, transport override absent | Existing transport policy, complete JSON |
| HTTP non-streaming, `use_websocket=false` | HTTP/SSE upstream, complete JSON |
| HTTP non-streaming, `use_websocket=true` | Existing WebSocket policy, complete JSON |
| Downstream WS frame with `stream=false` | Existing protocol rejection |
| Both proxy ID and URL supplied | Validation error before mutation |
| Batch with only a proxy ID | Valid update, other fields preserved |
| Proxy changed / in use by import | Conflict, no partial credential mutation |
| Local encoding fails before / after commit | Failed / Incomplete; cleanup and settlement once |
| Commit fails or finalization was already started | Preserve the existing terminal reason; no false success |
| Actual client disconnect/cancellation | Existing cancellation and detached cleanup contract |
| WS closes with 1009 before / after HTTP commit | HTTP 413 / streamed error; no replay or account-health penalty |
| Repeated SSE/WS missing-item errors with explicit 404 | Request-scoped errors; credential state and revision unchanged |
| Actual empty HTTP 404 / structured auth or ban with 404 | Existing path-block / explicit account-failure classification |
| New chain exceeds the physical connection limit | Discard before sending; `http2_ws_message_too_large` HTTP decision |
| Equal to limit, missing or invalid limit | Continue normal WS transport |
| Exact continuation / warmup exceeds limit | Client replay required / MessageTooBig; NotSent and no retry |
| Selected proxy + matching NO_PROXY | Selected proxy still wins |
| No selected route + environment proxy / NO_PROXY match | Deployment proxy / direct |
| Explicit direct probe + environment proxy | Direct; never reports the deployment exit |
| Retryable upstream 401 then local no-account/capacity failure | Local 503 contract; no stale 401 body or events |
| Retryable upstream 502 then local capacity failure | Preserve original upstream detail and raw response |
| Inherited account limit + changed global default | Query returns new effective value; override remains null |
| Explicit account limit + changed global default | Explicit override still takes precedence |
| `effectiveConcurrencyLimit` in an account mutation | Reject unknown read-only field; no account update |

## 5. Good / Base / Bad Cases

- Good: reauthorize through a selected proxy while preserving the new token after
  an unrelated proxy rename.
- Base: no selected account route follows deployment defaults; without matching proxy configuration it connects directly.
- Bad: status-toggle writes the masked endpoint and loses proxy authentication.
- Bad: buffered output forces HTTP for a connection-bound continuation.

## 6. Tests Required

- Keep WS parser boundary tests in the existing transport integration modules;
  do not add unaudited `#[cfg(test)]` modules or test-only public APIs to
  production parser files. Exercise the 16 MiB recovery boundary, larger valid
  single events and unknown JSON through real loopback WS messages. Run the
  full App test target, not only its `architecture::` filter: root-level
  production-hook checks are part of the same gate.
- Decode matrix: stream true/false x transport absent/true/false; local override
  stays out of wire body, previous-response ID survives.
- Actual loopback HTTP and WS: upstream stream true, original false, account,
  authorization, UA and session projection unchanged.
- Buffered JSON retains full text/tool output and token usage; cancellation and
  commit-failure regressions remain green.
- Cover local delivery failure during finalization, settlement and admission
  release; dropping the await must resume the original writes exactly once.
  Retain upstream status/request IDs, usage, cost and pending provider failures.
- Exercise 1009 before and after delivery on new/reused sockets, another close
  code as control, and Responses/Chat error status/body projection.
- Exercise three consecutive missing-item 404 events over both HTTP/SSE and WS,
  with `error` and `response.failed` envelopes. Check state/revision, raw details,
  retry safety and account scoring. Retain HTTP empty/nonempty 404 and explicit
  expiry, revocation, identity-verification and workspace-ban controls.
- Account-exhaustion regressions must cover retained atomic error events as
  well as raw bodies. Keep intermediate authentication diagnostics while
  finalizing once with the local error, without committing a stale response.
- PostgreSQL: migrate old URLs without dropping passwords; bound proxy edits
  preserve credentials/groups/scheduling, import locks release on cancellation,
  proxy-only batch preserves unselected fields.
- Set isolated `CPR_TEST_DATABASE_URL` and `CPR_TEST_REDIS_URL` for integration
  tests. A local environment-variable skip is not a successful integration test.
- Include passwords in both test URLs. Store bootstrap requires each password
  to be exactly 48 hexadecimal characters; trust-only or arbitrary-password URLs
  can pass low-level DB tests but fail the worker-lease StoreBundle test. Generate
  24 random bytes as hex, configure the isolated services consistently, and run
  that bootstrap test as an environment preflight before the full suite.
- Match transport fixture capabilities to request context. WS-only event/pool
  fixtures must use an existing required-WS context, preserve the wire body,
  and prove a slow opening cannot silently escape to unsupported mock HTTP.
  Keep fallback-policy tests on the real optional-WS path.
- Single-response HTTP fixtures must advertise `Connection: close` or actually
  read subsequent requests on the same connection. Holding the old socket while
  waiting for a new one can deadlock against the client's keep-alive pool.
- Test deadline/expiry semantics with controlled time after real socket setup;
  do not use total loopback wall time as a proxy for a transport budget.
  Preserve bounded waits and complete logs for serial and concurrent reruns.
- Finish compilation/static checks before a high-concurrency real-I/O timing
  run. Report contention failures separately rather than silently retrying them
  into an all-green claim; real socket tests are not virtual-time-only tests.
- Admin/API capacity regressions cover mixed inherited and explicit accounts,
  list/detail/quota-refresh projection, live global changes, disabled accounts,
  zero rejection, u32::MAX and refusal to write read-only projection fields.

## 7. Wrong vs Correct

Wrong: fix upstream's streaming requirement by forcing every buffered request
onto HTTP. This conflates downstream delivery with upstream connection policy.

Correct: normalize the provider's upstream request copy and keep the API's
existing complete-JSON collector. Protect this distinction with both transport
tests and downstream collector tests, not one decoder assertion alone.
