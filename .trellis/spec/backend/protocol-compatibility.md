# Protocol Compatibility Contracts

## Native Compatibility Ownership

Pure Codex compatibility now lives under `providers/openai/src/compat/`.
Move the exact private-test owner entries in `apps/gateway/tests/main.rs` with
the source; never leave a deleted owner or widen the inline-test allowlist.
This module cannot acquire account, egress, session or socket ownership.

JSON dependency security upgrades must compile the actual `provider-openai`
consumer with its `jsonschema/arbitrary-precision` feature. Protocol/admin-only
tests do not exercise that graph. Preserve the native Draft202012, 1 MiB,
format-validation and denied external retrieval contracts. `serde_json` 1.0.155+
removed a test-only Number constructor used by jsonschema 0.64.1. The 0.65.0
release includes upstream #2088 and replaces the temporary Git pin. Do not import a testing
trait, disable precision, or downgrade below the security-fixed JSON version to
silence this compile error. Review the complete pinned dependency range and
rerun HTTP/WS schema compatibility plus workspace checks after changing it.

## 原生请求与图片流

- Responses HTTP 先鉴权再读取正文。分块 zstd 的所有帧共用鉴权快照的解压上限，
  每帧回溯窗口仍独立限制为 64 MiB。收包与解压计时可以重叠。接收时只索引未转义长字符串，
  历史匹配核对完整字节后按需计算并缓存摘要；改写或索引失效时重新计算，不得改变历史匹配。首个 `next_event`
  等待任务持有索引，心跳不提前释放；首次读取结束或取消即释放，不移交给交付流或连接池。
- Codex OAuth 在 HTTP 和 WS 最终发送前，仅去掉 `input` 项及其 `content` / `output`
  部件中的 `prompt_cache_breakpoint`。保留工具实参、其他扩展、原始历史和加密内容。
  WS 增量组帧临时移动的字段在成功、失败、取消和 HTTP 回退前都必须还原；
  断言真实增量、原始顺序以及回退发送的完整输入。
- WS 重试预算耗尽后冷却至少五分钟，较长的 `Retry-After` 优先。仅新请求可在冷却后重试 WS；
  426 仍按会话禁用，1009 仍只影响本次请求。控制消息按捕获的连接绑定发送，
  不支持中断时不能丢弃当前响应或重排排队请求。
- 仅图像生成的 `stream:true` 走协商交付。按首个原生输出选 JSON 或 SSE，
  预览不能等到完成才交付；不合成 `[DONE]`。以完整 JSON 或完成帧提供的实际用量计量，
  不累加预览。缺少完成、截断或显式错误不得记为成功、不得重发；断开需释放执行。

## 媒体 MCP 工具发现

- `tools/list` 优先复用一个账号。Sound 账号不在视频授权范围时，释放首个租约再从视频组选号，
  分别读取分页，只合并各自有权提供的视频和 Sound 工具，按名称去重，保留每个工具的
  `inputSchema` 和 `_meta`，包括 `connector_id`、`openai/fileParams` 及扩展字段。
  分页游标和页面级 `_meta` 不下发，重复游标仍触发协议错误。发现不改变文件归属。
- 发现和直调共用白名单。Sound 要求付费 OAuth，公共音色目录只开放 `voicecaster`，
  去掉分页项，音色 ID 要在同一租约内复核。生成与延长不可自动重放。
  隐私改写不能改变已核对的媒体路由、文件、任务、音色或目录范围。
- 用跨页重复工具、无关工具、含扩展的参数定义验证完整返回值，同时检查下游原始请求 ID、
  上游分页游标及会话一致性。不能把工具级元数据与 `tools/call` 的调用身份混用。

## Native Error Boundaries

- For local Codex pool exhaustion, use the latest known blocking reset per account and the
  earliest complete future hint within the permitted pool. Never infer a date for a missing
  blocking window. Verify HTTP, post-keepalive SSE and WS separately from upstream rejections.

- Follow upstream 958e13c3: administrator-owned errors use actionable Chinese;
  locally generated model API errors use English. Preserve genuine upstream
  status, body, code, type, param and message rather than replacing them with
  a generic local message. Unknown internal failures stay safe.
- Minimum-client-version rejection is 400 with its existing machine codes and
  version fields. Axum missing-upgrade rejection is still 426; these are distinct
  boundaries and tests must not replace all 426 expectations indiscriminately.
- WS close 1009 keeps a nonempty upstream reason, falling back only when absent.
  Retain 413, no replay and no account health penalty. SSE delimiter acceleration
  cannot change LF/CRLF selection, partial-frame retention or terminal semantics.
- Local Live transport errors and system update errors may contain private URLs.
  Public messages must be safe, while internal diagnostics retain controlled
  source chains/redaction facts. Diagnostic storage failure is best effort and
  cannot replace the original result. Do not change deployment algorithms as a
  side effect of aligning diagnostics.
- Port field-specific validation only for fields supported by the local API.
  Unsupported official extensions remain rejected by the existing JSON schema;
  do not invent an accepted field or leave an unreachable error branch for it.

## Native Search History

Upstream #478 applies only to OAuth native Responses with complete history.
When input contains `web_search_call` but neither top-level nor historical tools
declare search, add cached-only `web_search` (`external_web_access=false`). Lite
uses a separate developer `additional_tools` item before the final compaction
trigger; ordinary requests append top-level tools. NewCPR has no plugin header
override, so `responses_lite` is the effective flag.

The inserted top-level tool index is private request state: HTTP/WS parameter
cleanup preserves only this synthesized cached-only flag. Client-provided search
options still follow the existing normalization; never accept this marker from JSON.

No existing tools means `tool_choice=none`; existing tools retain their choice,
including required/function choices. Do not modify native previous-response
continuations, malformed tool structures or already-declared search.
Normalize the known web_search_preview aliases in top-level tools, historical declarations
and allowed-tools choices; preserve unknown future aliases. Preserve original history/IDs
and idempotence. HTTP/WS capture tests verify the
wire payload; synthetic success is not proof of a particular production 500 cause.

## Ordered Request Field Removal

- Responses ingress consumes `type` and the recognized boolean `use_websocket`
  with `shift_remove`, preserving all remaining JSON object fields in their
  original order. Window rollover removes only `previous_response_id` the same way.
- Do not change transport selection, session ownership or account identity while
  aligning this serialization behavior. Unknown `use_websocket` values retain the
  existing passthrough contract.
- OAuth authorization query order follows the pinned official Desktop contract:
  PKCE fields, then state/scope, then organization/simplified-flow flags. Keep
  NewCPR's existing values, callback and correlation validation.
- Unlike the upstream deletion, NewCPR still consumes passive engine timing in
  diagnostic `providerMetadata.upstreamTimingMetrics`; preserve it. The optional
  timing header is already absent unless supplied, so do not add default injection.
- Test frame type at beginning/middle/end, nested unknown-field order and local
  transport-switch removal, plus the existing ordered OAuth query assertion.

## Native Effort Alias And Invalid Encrypted History

- Native OAuth retains configuration updates. The last update overrides observed effort; missing or invalid effort restores the baseline. Only native continuations inherit the override.
- Native OAuth Generate normalizes explicit string `none` to `low` only when the
  selected account/revision/plan and actual upstream model's cached catalog contains
  `low` but not `none` (official `8d4b0496e20c249b312ba61ef7b311d28c5619bb`).
  Apply to the top level and input `configuration_update` entries, preserving other
  fields and unknown item types. Missing/mismatched catalog leaves values intact.
  Reuse the catalog snapshot frozen with the selected lease; never fetch a catalog
  during the request. Login/device Cookie-only CAS carries that snapshot across revisions of the
  same plan; a new account attempt selects its own snapshot. Responses HTTP/WS and Chat conversion share the final selected
  OAuth path. A new account attempt re-evaluates its own catalog from original input.
  Account-free observation/pre-encoding must not apply this rule.
- Temporary Cloudflare cookies belong to the identity-scoped Redis resource,
  not the credential, its revision or its export. Check both direct and queued
  admission. Stale responses must not overwrite newer values. Failure feedback
  can affect only entries actually sent and unchanged since selection.
- OpenAI Responses HTTP/SSE uses one 300-second per-attempt deadline from
  send through upload, response headers and any error body, with the existing
  15-second connect cap. Keep known status and request ID on timeout, never
  forward a partial error body or replay an ambiguous send. Successful headers
  start a separate 300-second idle timer reset by each chunk, not a total limit.
- Only automatic WS deltas for HTTP SSE Responses may recover from a 400
  `unsupported_persisted_item_context` naming `previous_response_id` before
  output. Respect retry prohibitions, pin the account, and replay full input
  once using a fresh lane or the existing pre-send HTTP fallback. Do not extend
  this to explicit continuations, Chat, downstream WS or unknown events.
- Native OAuth Generate maps trimmed `minimal` to `none` after selected-account
  scoping and after the explicit-none rule, for HTTP and WS alike; do not chain this
  alias into `low`. This is an explicitly approved alias, not a
  capability promise for all models. Preserve missing/other efforts, summaries,
  immutable ingress and account selection inputs.
  Persist requested/effective efforts through existing requestSummary fields.
- Adapted from ranxi2001/sub2api production `17c88b0124d6703ef8ff3d229f461c35ff0a4e82`:
  explicit invalid_encrypted_content can trigger one same-lease recovery before
  any client event, under the original deadline/cancellation. Ordinary retry
  settings do not repair a payload and are not modified by this repair.
- Share a request-local transport pin between the initial send and this sequential
  repair. Retain the selected IPv6 route, frozen profile and fresh-mode WS pool
  identity; cloning an account client alone would select another IPv6 address.
  Revalidate account/source availability without advancing the rotation cursor.
  Account rebinding clears the pin; ordinary requests keep their existing policy.
- Remove only rejected reasoning ciphertext, retain available plaintext summary,
  and avoid dangling stateless IDs. Do not remove compaction ciphertext, encrypted
  tool arguments, item references or exact/unknown continuation dependencies.
  Keep persisted previous_response_id: absence of tool output does not prove that
  input contains full history. No account rotation, proxy reselection, UA change,
  TLS change, tool replay after delivery or image-search normalization is added.
- After a completed recovery, retain only SHA-256 digests scoped to selected
  account, downstream Key and local conversation. Bounded in-process retention
  expires after one hour; eviction/restart merely loses the optimization, not
  account eligibility or session ownership. Failed/incomplete/cancelled recovery
  must not populate it. New ciphertext and other scopes remain untouched.
- Test real loopback HTTP 400/SSE and WS, immutable input and wire identity,
  one-shot termination, cancellation/zero buffer/post-output behavior, cache
  isolation/expiry, original/effective effort reporting and retired-route isolation.
  Direct test-host capability probes do not prove candidate production deployment.
- Private recovery-clock and request-normalization unit modules must be registered
  by exact owner/name in the App architecture audit. Preserve test-only/private
  visibility and rejection of path/cfg_attr hooks. Run the App architecture suite
  as well as provider tests before publication; provider tests alone cannot catch
  a missing registration.

## Official Chat Request Contract

The v3.57.0 integration uses the pinned `gateway-protocol/src/chat_completions/`
parsers and converters. API ingress keeps the Chat protocol and raw request; the
selected Provider converts directly to its native target and returns Chat wire.
Do not restore the retired API-owned Responses converter or use its old tests as
the current request contract. Keep native Responses normalization independent.

Official rc.5 (`6159837a`) permits anonymous Chat tool results at ingress without
rewriting the original payload. In Chat-to-Responses conversion only, explicit IDs
consume matching pending calls, anonymous results consume the next pending call,
and each call accepts one result. A non-tool message ends the previous batch.
Named ID-less results remain independent; unmatched/duplicate results are omitted
and an empty final input is rejected. GenAI/Messages retain their own ID checks.

Chat ingress must retain validated supplemental scheduling hints through
`OpenAiRequestHeaders::session_context`, without forwarding those local headers.
Before target conversion, Codex selection derives explicit account sessions and
supplemental hints in the existing tenant-scoped namespaces and applies the current
strict/preferred policy. This is account affinity, not native response or
WebSocket ownership. Request observations and actual admission must use the same
key; checking only the ingress context cannot prove that the selector consumes it.

## Downstream Environment and WS Error Projection

- Strip downstream `x-stainless-*`, `sec-ch-ua*`, `sec-fetch-*`, Origin and
  Referer at the existing ingress/provider passthrough boundaries. Do not
  broaden this to unknown business headers, traceparent/tracestate or bodies.
- Extract `session_id` alias semantics before dropping its raw passthrough.
  The selected account/Key projection remains the sole owner of generated
  session/thread/installation headers, including the regenerated QX aliases.
- Native WS bare errors may become `response.failed` for delivery, using the
  observed response snapshot. Preserve consumable status errors and special
  continuation/connection-limit control codes. Do not change canonical
  failure, billing, finish-gate or SSE semantics.
- Cover real HTTP/WS outbound headers, repeated downstream WS frames, opaque
  business bytes, unchanged identity and single terminal failure delivery.

### Organization Extension Headers

#### Scope And Signatures

API `passthrough_header_name` and Provider `provider_managed_header` own the
existing request filters. No public API, database or runtime configuration changes.

#### Contracts

- Match merged upstream PR 117 (`1e6d69a3499ea67762289042aa84e22745f2cb27`)
  for `chatgpt-organization-id`, `chatgpt-org-id`, `x-openai-organization` and
  `x-openai-project`: preserve them as opaque request extensions at both API
  ingress and Provider decoding. Keep duplicate values and existing transport
  representability rules; Connection-nominated fields remain hop-by-hop.
- Continue filtering `chatgpt-project-id`, `openai-organization`,
  `openai-project`, authentication, cookies and account IDs. Installation,
  session and fingerprint ownership stay unchanged.
- This request-side alignment does not relax response metadata redaction and
  does not grant per-frame mutation of WebSocket opening headers.

#### Validation Matrix

| Input | Result |
| --- | --- |
| Four extension names, mixed case and repeated values | Preserve normalized names and values |
| Extension nominated by Connection | Drop at ingress |
| Existing managed organization/project/credential header | Keep existing filter |
| Non-ASCII header bytes | Preserve over HTTP; retain existing WS representability rule |

#### Good, Base And Bad Cases

Normal extensions survive both filters; ordinary requests stay unchanged.
Relaxing all organization headers or allowing downstream account credentials is wrong.

#### Tests Required

- Cover API decoding and real loopback HTTP/WS output, duplicates and identity.
- ID-preservation tests must include messages, tool calls, reasoning, encrypted
  history, unknown/shorthand items, phase, references and explicit continuation.
  A mock success proves outgoing
  encoding, not upstream acceptance or production error-rate improvement.

#### Wrong Versus Correct

Wrong: delete the response-side redaction list or all project-related filters.
Correct: remove only the four request-side rules verified against the pinned upstream.

## Scope

Apply when modifying Chat conversion, Responses HTTP delivery, explicit compaction
or multipart image editing. These contracts extend, not replace,
`proxy-and-delivery-contracts.md`.

## Ownership

- `gateway-protocol/chat_completions` owns pure Chat request/response conversion.
- API retains Chat wire for routing and delegates target conversion to the selected Provider.
  Codex/xAI target Responses; AGY targets GenAI. No second account selection is allowed.
- `gateway-api/openai/chat/delivery.rs` owns the official Chat accumulator and delivery validator;
  `openai/encoding.rs` invokes it on actual encoded frames. Native Responses retains its separate path.
- Local ExecutionSession owns admission, deadline, cancellation, usage, cost and finalization.
  Raw Provider events carry canonical observations before translation; one-to-many translation keeps
  the terminal envelope on the last wire event only.

## Delivery

- Chat defaults to buffered output; downstream stream and upstream transport are independent.
  Provider receives the original Chat fields, including local transport context. Do not restore the
  retired API-owned Chat-to-Responses conversion or old converter rejection lists.
- Build ChatIdentity from the request ID, ingress time and original model, not
  the current attempt. Preserve validation of tools, identities, snapshots,
  incomplete reasons, usage and malformed wire.
- A Codex streaming `response.created` or `response.in_progress` can emit the
  first assistant role immediately. Only a [safe prelude](./precommit-controls.md)
  translated into one standalone role chunk retains eligibility. Suppress
  duplicate role-only chunks before output across retries, including a role
  inserted by a new converter. Never discard mixed role/content, reasoning,
  tool, refusal, usage, error or finish frames.
- Streaming requires an initial valid chunk, one finish per choice, usage only after finish and one
  DONE. Business output after finish fails. Validate a whole terminal batch before committing it.
- Before HTTP commitment preserve upstream status, body, allowed headers and request identifiers;
  projection/invalid wire failures use the official error boundary. After commitment send Chat error
  SSE plus one DONE, without successful finish/usage. Never substitute Responses error frames.
- The buffered path consumes Chat wire in ChatAccumulator. Provider converters own source-protocol
  collection. Native Responses keeps its existing snapshot and recovery behavior.
- Successful terminal delivery waits for execution finalization. Missing terminal, body drop,
  commit failure, cancellation or malformed trailing SSE cannot become success.
- Wait for the same pending execution; after admission Chat retains the 15-second initial keepalive.
  Heartbeats record HTTP status, not business commitment or successful execution.
- Real source/target wire tests belong to Provider/protocol suites. API tests provide Chat wire and
  verify HTTP status, full body, headers, finalization, cancellation and sibling Responses behavior.
  Follow docs/upstream-integration-checklist.md; do not claim parity from codec equality alone.

## Compaction

- Require model and complete input, preserve opaque encrypted output and future
  fields. Reject non-null previous_response_id until owner-safe routing exists.
- Use the same account/model constraints, affinity, identity, proxy and capacity
  rules. No automatic compression or input-token pre-counting.
- A successful HTTP envelope alone is insufficient: require valid nonempty
  compaction output. Missing billing facts cannot be synthesized.

## Transcription Uploads

- Check the Client Key and transcription permission before polling the body. Keep
  the Provider's mixed-group and OAuth selection checks. Read the form against
  the authenticated snapshot's request limit, counting actual bytes including
  the epilogue. Return `413 request_too_large` even for late overflow.
  Require exactly one multipart Content-Type with a nonempty boundary and a
  nonempty body. Preserve the form bytes; do not validate fields or filenames.
- A buffered first chunk is not a complete body. Only one sender may take the
  remaining stream. Never replay it or capture audio in outbound diagnostics.
  Explicit ingress dumps and raw capture tasks may include consumed audio.
  Keep account egress, privacy and profile processing on the normal client.
- Verify forwarding before the last chunk arrives, late language/format fields,
  cancellation, read errors and premature upstream success. Preserve successful
  upstream response bytes and Content-Type, including non-JSON content. Never
  synthesize text or SSE based on form fields.

## Image Uploads

- Authenticate before consuming multipart. Bound the form to 64 MiB, each part
  to 50 MiB and input images to 16.
- Parse with multer, validate file signatures and MIME, reject duplicate scalar
  fields/masks/indexes and mixed indexed/unindexed inputs.
- Normalize to images[].image_url and mask.image_url data URLs without fetching
  remote content, writing files or adding a second model orchestration path.
- Local JSON equivalence is not proof of private Codex image-edit support.

## Standalone Account Identity

### Scope / Trigger

- Image generation/edit, standalone search and explicit compact share
  `execute_raw_json_endpoint`. After selecting the lease, scope the outgoing
  body from the original immutable payload to that lease's installation ID.
  Re-execution on another account must not reuse an already-scoped body.

### Signatures

- `scope_raw_json_to_account(body: &Bytes, installation_id: &str) -> Bytes`
- `scope_raw_turn_metadata(raw: &str, installation_id: &str) -> Option<String>`
  is the header projection; body metadata retains its own JSON whitespace.

### Contracts

- Reuse the existing Responses account-identity and account-bound-state key
  lists. Remove those keys at the root and in object-valued `client_metadata`;
  replace existing installation aliases, including duplicate/escaped keys.
  Do not invent missing installation fields, client metadata or request headers.
- Scope known identity fields in JSON-object turn-metadata strings. Header
  projection remains ASCII, but unknown duplicate members and number lexemes
  survive. Header projection removes actual CR/LF outside strings after JSON
  validation; escaped newlines inside strings survive. Opaque/nonstring body
  turn metadata remains opaque; undecodable header metadata is omitted as before.
- Do not descend into input/history, images, commands, tools, ordinary
  `metadata`, or future business extensions. Session correlation fields such
  as search `id`, image `session_id` and `conversation_id` are not account IDs.
- Use borrowed raw JSON member values rather than a whole-object Value/Map
  round trip. A clean body remains byte-identical. For changed bodies, retain
  untouched member bytes, duplicate unknown keys, precise numbers, escaping
  and order. Apply the change to every duplicate known identity member.
### Validation & Error Matrix

| Input | Outcome |
|---|---|
| Malformed/nonobject raw body | Existing passthrough, no new validation/size gate |
| Opaque/nonstring body turn metadata | Preserve existing value |
| Invalid/nonobject header metadata | Omit header as before |
| Pretty JSON header metadata | Scope, ASCII-escape, remove actual CR/LF, send |
| Compact model denial/nonempty previous response | Existing rejection before projection |

### Good / Base / Bad Cases

- Good: clean body returns the original bytes; changed bodies retain unknown
  duplicate members and precise number lexemes.
- Base: an existing installation alias becomes the selected account's value.
- Bad: an old account ID or turn state survives at an owned scope. A similarly
  named field inside business `input` is not this failure and must survive.
- Compact's existing model mapping can normalize its payload independently;
  the byte-preservation contract here belongs to identity projection.

### Tests Required

- Verify actual loopback outgoing bytes for all four endpoints, clean/dirty
  payloads, two-account switching and immutable original input. Keep the
  existing raw upstream error, proxy/IPv6, single-completion, Chat/Responses
  and WS account-isolation regressions.

### Wrong vs Correct

- Wrong: deserialize the entire payload to a map and serialize it again, or
  reuse the prior attempt's scoped body after switching accounts.
- Correct: `scope_raw_json_to_account(&request.body, lease.installation_id())`
  after lease selection, borrowing untouched member bytes from the original.

## Evidence

- Exercise real local New API converter fixtures, retaining their provenance.
  Converter output is not a captured production channel request.
- Test API delivery and actual provider encoding, not only intermediate JSON.
  Official `75be1287e` supersedes #606: final Codex HTTP and WS requests omit
  max_tokens, max_output_tokens and max_completion_tokens. The shared Codex encoder
  also applies this filter on its copy; preserve the original protocol payload and
  assert absence in both encoded and final-wire requests.
- Compile before timing-sensitive socket suites. Missing database fixtures are
  not successful integration tests. Real upstream capabilities require accounts
  and separate approval; mock completion must never be reported as production
  acceptance.

## Official Chat Parity

The current fixed upstream is `6159837a9005768c891c629f287c6a12c6bd3090` (v3.62.1-rc.5).
`docs/upstream-v3621-rc5-native-parity.md` records this increment;
`docs/chat-official-parity.md` records the current runtime bindings.
The v3.61.1-rc.4 difference ledger is evidence for its historical baseline only.
The former v3.35.1 API converter and its rejection list are historical, not current requirements.

Keep the copied shared parser and per-target converters, target-specific parameter errors,
function/custom tools and stream/JSON usage contracts. The local OAuth registry has no native
Messages execution target; retaining a pure protocol converter does not enable an upstream API Key
account. Native Responses, HTTP/WS and scheduling require their own regressions.

## Buffered Output Recovery

### Scope and Signatures

`openai::output_recovery::recover_response_output(&mut Value, borrowed_events)`
owns pure JSON recovery for native Responses complete-JSON delivery.
The caller still decides terminal/failure status. Native SSE/WS and official Chat
are not recovery consumers; Chat uses its copied upstream collection contract.

### Contracts

- A nonempty terminal output remains authoritative. Only empty tool input may
  be supplemented from the same call; never append unrelated historical items.
- With empty/missing output, prefer each raw done item, retaining opaque search,
  image and future fields. Recover other identifiable items from received text,
  reasoning or tool deltas, not invented success or image previews.
- Sort indexed items, retain unindexed arrival order and deduplicate only with
  identity evidence. A missing index is not zero or proof of another item's
  identity. Distinct call IDs must never share argument recovery.
- Use borrowed event references; do not create a second full event/image cache.
  Missing status on a native terminal does not itself prohibit recovery.

### Validation and Error Matrix

| State | Result |
| --- | --- |
| Correct nonempty terminal | Preserve its output and envelope |
| Empty terminal with done and independent delta items | Keep both, preferring each item's done |
| Empty tool input with matching identity | Restore actual received arguments/input |
| Conflicting call identities at the same position | Do not copy arguments between calls |
| Unindexed done beside a distinct indexed delta | Retain both; do not infer shared identity |
| Failure or missing terminal | Existing failure contract; never synthesize completion |
| Real empty terminal without recoverable content | Preserve existing empty-result behavior |

### Examples and Required Tests

Good: recover a complete image item without decoding its payload or losing
unknown fields. Base: a complete correct terminal stays unchanged.
Bad: replay a different tool's arguments merely because its index is reused.

Required tests cover mixed done/delta, missing IDs/indices, ordering, duplicate
events, custom/function identity conflicts, absent status, unknown fields,
native Responses JSON delivery, unchanged native/Chat streaming, and proof that
official Chat buffering uses its own copied upstream collector instead.

Wrong: enable recovery in a stream encoder or use canonical metering to invent
client output. Correct: recover only the complete response from borrowed wire
events, then use the existing encoder and single execution finalization.

## Codex Generate Compatibility

- Normalize explicit `input[]` items with `type=message` and `role=system`
  to `role=developer` in `adapt_codex_responses_body`, on the encoded copy.
  Preserve the original protocol payload, item order/content/extensions,
  nested roles, shorthand messages and top-level instructions. HTTP and WS
  share this encoding owner; do not duplicate role conversion in send paths.
- Align with upstream `f3236d041098bfa49698a95d3dc4b63174563181`:
  default absent `store` to false, preserving explicit true/false/null and
  unknown values. Internal store interpretation, transport and session capture
  must read this same encoded value. Explicit true follows existing persisted
  continuation semantics; missing/false retains replay/connection-local guards.
- Official `75be1287e` removes `max_tokens`, `max_output_tokens`,
  `max_completion_tokens`, `temperature` and `prompt_cache_retention` from final
  Codex HTTP/WS generation requests. Do not alias an output limit back into the
  payload. Preserve `top_p`, `frequency_penalty` and `presence_penalty`.
  Response incomplete-reason interpretation is unchanged. Do not apply this filter to
  Compact, Search, Images or other providers.
- Convert string input during encoding on a copy, before account selection.
  The existing string/list content-anchor equivalence must keep routing,
  session and cache identity unchanged. Preserve the original protocol payload.
- Preserve call_id links, references, compaction and unknown shapes. Keep the full
  encrypted history locally. Only the explicitly switched Codex outbound copy omits
  unreferenced reasoning items with nonblank string ciphertext. Do not omit linked
  items (including ID-only references), other ciphertext, or later same-account history.
  Match the privacy-projected WS prefix before filtering the tail. Never restore
  omitted identifiers to the handshake. Reproject HTTP fallback from the original.
  On the selected OAuth send copy, omit an `item_` message ID only when it is
  unreferenced and has complete inline plain-text content. Preserve references,
  encrypted/tool/unknown content and other IDs. Do not rewrite `item_` to `msg_`,
  and do not add store/conversation gates absent from the pinned official helper.
  Account selection and identity derivation still precede the outbound mutation.
- For legacy `fc_` IDs on custom tool calls, exclude only complete standalone
  `agent` / `codex_git_state` snapshots from tool pairing. Require absent
  `call_id`, bounded valid XML and a single Git JSON object. Never skip the
  encrypted/reference checks. Explicit null, malformed snapshots and unpaired
  calls must not enable repair. Leave the snapshot itself to the wire projections.
- `normalize_plaintext_reasoning` may move nonempty content consisting solely of
  `{type: reasoning_text, text: string}` parts into an absent/null/empty summary.
  Preserve order/text; do not overwrite existing summaries or drop unknown fields.
  Only missing/null/empty ciphertext permits this conversion. An unreferenced `rs_`
  ID is removed in stateless mode to avoid an impossible store lookup; explicit
  store=true retains it. This conversion never alters encrypted IDs or ciphertext.
- Ordinary requests create client_metadata["x-codex-installation-id"]. Guardian
  sampler only replaces an existing installation key and never creates it. Replace
  existing installation_id/installationId aliases but never create missing aliases.
  Keep the selected durable installation, credential version and all session,
  cache and pool algorithms unchanged.
- Retain same-account opaque metadata mirror scoping and ASCII serialization
  after local identity projection. These prevent stale device aliases and lost
  Unicode-bearing WS headers; they do not prove upstream error-rate improvements.

### Validation

- Assert role normalization immediately after encoding, original payload
  immutability, and matching HTTP/WS loopback wire bodies.
- Test absent/false/true/null store through HTTP SSE and WebSocket, including
  captured continuation scope and downstream WebSocket transport requirements.
- Test unsupported-field removal, string/list input equivalence, tool-call/result
  linkage and encrypted/compaction history preservation.
- Test account switching after request normalization; no normalized body may
  be reused as the source for a later account.
- Compare missing/legacy/malformed installation aliases through real HTTP/WS
  requests: account, device, fingerprint headers, affinity, seed and cache key.
- Initialize the Provider with an isolated persisted identity secret when
  verifying generated lc_ conversation IDs; comparing two null values is not
  evidence of stable identity. Require canonical response completion.
- Removing a legacy alias on a subsequent request must reuse the same eligible
  socket; a different client key or account must not reuse it.

### Request error classification and retry exhaustion

- `CodexUpstreamFailure` parses `error.param` for HTTP and streamed failures.
  Structured parameter rejection codes, or `invalid_request_error` with a non-model
  parameter, take precedence over broad model wording for 400/422 or statusless
  stream errors. Explicit authentication/429 handling remains intact.
- Apart from the explicitly approved native `minimal` alias above, no model-effort
  mapping or silent downgrade is introduced. The actual upstream remains
  authoritative; other efforts pass through unchanged. Invalid parameters
  must not update account/model health or supply account-rotation replay proof.
- Statusless `invalid_request_error` retains request scope after specific auth,
  model, quota and capacity classification. Unknown tool/parameter capabilities are
  not manufactured by deleting the user's options.
- Core routing/account-switch exhaustion consumes `last_retryable_failure` via
  the same `finish_retained_failure` path as empty account selection. Preserve raw
  response, status and atomic terminal events exactly once, without another attempt.
  Cancellation/deadline and unrelated provider infrastructure errors keep their own
  semantics. Quota exhaustion or explicit account-model rejection can exempt a
  reselection from the fault-switch count, never from replay proof or total attempts.
- Tests cover typed HTTP classification, HTTP-SSE/WS parameter failures and unchanged
  account health, original response bodies, atomic terminal delivery, complete message
  IDs versus references/opaque history, and lossless versus unrecognized reasoning parts.

## Anthropic Messages ingress

- Preserve native Messages validation, authentication precedence, error envelopes and CORS.
  Responses/Messages/GenAI do not convert into one another. Chat alone supports target conversion.
- Built-in OAuth accounts do not execute Messages generation. Only Codex OAuth accepts
  Messages `count_tokens` locally. Keep account/model authorization and prompt rewriting,
  count text and tool segments with `o200k_base`, and emit only `input_tokens`. Do not
  dispatch upstream, satisfy native-only routes, report billable inference usage or
  treat a successful free count as a missing price or a quota-learning sample.
  Keep local estimation scoped to Codex OAuth Messages `count_tokens`; do not enable
  generic counting or Messages generation. Reject unsupported operations before upstream I/O.
- Anthropic `/v1/models` and detail call the protocol-scoped catalog with `anthropic`, sort before
  cursor pagination, and return only executable models. An empty OAuth-only menu is valid. Generic
  OpenAI discovery remains independent. Errors use the Messages envelope.
- Native Responses preserves explicit service_tier; translated Codex Chat omits auto/default.
  Observations still report the original protocol rather than relabeling converted Chat as Responses.

### Protocol observations and session ownership (v3.45.2)

- `gateway-protocol::request` owns body/context facts, including image generation,
  compact, request/subagent kind and reasoning effort. Replacing a body refreshes
  its facts; context cannot manufacture image generation. Use wire protocol
  constants independently of Provider identity names.
- Messages logs explicit `output_config.effort` (trimmed, including unknown strings);
  a thinking token budget does not invent an effort. Native Responses retain
  numeric effort observations. `generate=false` determines prewarm; an empty
  authoritative turn-metadata value must not fall back to a lower-priority alias.
- Core chooses the explicitly targeted Provider or the candidate that owns actual
  restored Provider session state, falling back to the first candidate only when
  no owner exists. Candidate order must not erase or fabricate session settings.
- Providers supply requested endpoint model, continuation and an optional previous
  reasoning override from their own real session. They do not reinterpret the
  common wire facts; xAI cannot inherit an OpenAI session override.

## Guardian 身份与传输（v3.54.0）

- 在入口合并身份之前保存结构化 Guardian 角色；HTTP 正文/头各自必须完整且不冲突，
  重复或错误类型标记拒绝推断；WS 仅当前帧正文参与识别，不沿用握手身份。
- 仅在原始角色、缓存前缀和来源 UUIDv7 都匹配时保留复合缓存键前缀。审核角色取
  `client_metadata` 中的 `x-codex-parent-thread-id`，分类角色取其字符串
  `x-codex-turn-metadata` 中的 `guardian_classifier_source_thread_id`。
  非 Guardian 的 `memory_consolidation` 只在同名子任务、前缀与父线程一致时保留前缀。
  该规则独立于专用模型和角色头选择，不反写选号、亲和或续接锚点。
- reviewer 的专用模型 hook 在 Core 规划中生效，尊重显式映射、账号目录、分组与账号
  模型限制及续接 owner。无合格原生账号则按普通模型规划；不得转入 Excel。
  已确认的 reviewer_model 决定续接，不能因开关改变而把旧 handle 交给另一模型。
- 显式 Guardian 角色头优先；自动 reviewer 标记仅在实际专用模型上生成。
  classifier/housekeeper 保留其 sampler 传输；普通与 reviewer HTTP 正文使用 zstd，
  不再按小正文大小跳过，classifier/housekeeper 不压缩。WS 消息压缩仍按原独立规则。
  HTTP zstd 压缩在 blocking pool 执行，提交前按可用 CPU 数限制并发；取消等待或尚未启动任务可释放资源，已运行任务持有许可直到真实结束，不能声称取消会强杀工作线程。
- `x-codex-turn-id` 作为普通扩展头透传，不再提取为 typed context.turn_id，也不在 HTTP、WS 或 Live 额外屏蔽；正文、client_metadata 和标准 x-codex-turn-metadata 中的轮次身份继续按既有合同解析。
- Desktop 入口仅在 `version` 精确重复 UA 前缀中的合法 Core 版本且有应用版本后缀时改用后缀；
  其他显式版本仍优先，非法版本不能借此回退。核对 HTTP 和 WS 升级前的最低版本校验。
- 非透传 OAuth Responses 在上下文、隐私及编码头处理完毕后按 Core 顺序发送 HTTP 头；
  WS 握手把两个排除头排在 `version` 后。透传画像及 Live 不套用新排序。
  在实际出站请求核对顺序、多值字节、会话别名及压缩头与正文的一致性。
- 所选 OAuth ID token（缺失时 access token）的 FedRAMP claim 决定受管理标记；
  PAT 只信任 `whoami` 的布尔结果，旧记录默认 false，换令牌清除，导出不携带该字段。
  下游不能覆盖该账号的 true。无 claim 的同账号扩展按既有透传合同处理。
  模型目录、预热、Images/Search 和 Live 辅助调用复用账号客户端及池隔离。
- 后台额度、重置卡、个人资料及订阅使用同一账号快照和全局客户端身份。区分 Desktop WebView 与 CLI，
  设备固定 WebView；仅额度有品牌和定价头。公开头像无账户凭据、Cookie 和路由标记。
  PKCE 表单不附加 Core 身份头。RT 导入与手动刷新使用 `forced`；正常临期为 `proactive_expiry`，
  确认到期时间早于 JWT 原始 `exp` 的提前失效才用 `unauthorized_recovery`。
- WS opening 不携带 turn-state；在连接就绪后编码本次 payload、填开始时间，
  编码失败丢弃已检出的连接；请求证据来自最终发送正文。
- HTTP/SSE 回退产生 ReplayRequired 的续接在确认归属后以 NotSent 拒绝，
  返回 previous_response_not_found 供完整历史重放；历史 Excel 状态不得转给原生上游续接。
  成功重放只关联真正要求恢复的同 Key/会话 failed 或 incomplete 记录，
  不改写原错误终态与计费事实。

## Antigravity GenAI 与 Chat

- For personal OAuth, filter downstream environment, account and session headers
  even in passthrough mode. Only native generation with valid CLI or Cascade labels
  can derive request and session identifiers. Preserve explicit session fields.
  Count, search and translated Chat must not acquire native trajectory identifiers.
- Only the two known Gemini Team tier IDs get a fallback label. Prefer the actual
  description and tolerate quota groups without buckets.
- AGY accepts native GenAI and Chat; Responses/Messages compatibility is retired by approved scope.
- Platform system text is prepended to client system parts without losing metadata. Generation and
  countTokens share this rule. Do not replace client global/project/tool instructions wholesale.
- Native GenAI retains JSON bytes and SSE frames; no gateway heartbeat before or between GenAI frames.
  Chat retains its own finalization, keepalive and conversion-error boundary.
- Search follows the selected target's native tools and catalog permissions. Do not document the
  removed Responses web_search adapter as an available endpoint.
