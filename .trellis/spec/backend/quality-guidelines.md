# Backend Quality Guidelines

## Review the execution path

- Start with the [workspace boundaries](../../../docs/architecture.md). Trace the
  actual input to the first difference between expected and observed behavior,
  then follow it through delivery, cancellation, cleanup and accounting.
- Identify who supplies the fact, who decides and who executes. For example,
  a Provider can identify a replaceable prelude; only Core decides whether
  to retry. The API must not choose another account to repair a stream.
- Reuse the existing owner and check every affected caller, including alternate
  transports. Do not add speculative compatibility, duplicate defaults or a
  second state machine. Explain why a new shared contract is needed.
- Follow provider-specific facts through capture, persistence, readback, display
  and export. Only the owning provider interprets its private fields. Shared
  code dispatches typed results; missing or ambiguous evidence stays unknown.
- Follow adjacent Rust modules: short Chinese `//!` file descriptions for new
  modules and tests, local comments for reasons and invariants, not change logs.

## Upstream version and transport checks

- Trace each client entry to the actual SDK, lockfile revision, enabled features
  and resolved dependency graph. Prefer the same dependency when applicable.
  Record why reuse is blocked before replacing it. Check patch releases and
  reversions between the previous baseline and the target.
- Identify the producer, availability, priority and fallback of protocol fields.
  Fixtures, gateway build metadata and individual deployment preferences are not
  upstream facts. Document values synthesized before an upstream response exists.
- Compare equivalent inputs against the same isolated loopback service when
  available. Check HTTP pooling, TLS, HTTP/2, proxy and DNS boundaries; WS
  handshake, warmup, first frame, heartbeat and recovery; stream delivery,
  termination, cancellation and cleanup. Check encoding in both directions,
  serialization, trimmed fields, history deltas, retry budgets and replay safety.
- Exercise cross-layer state through creation, persistence, readback and use.
  A seeded intermediate fixture proves only its downstream behavior. Verify
  renamed cases still run, check affected callers and state untested boundaries.

## Transparent forwarding

- Assess request and response forwarding independently. Conversion in one
  direction does not justify conversion in the other. Preserve unknown fields,
  repeated parameters, metadata and stream event order. For multipart keep
  the boundary, field order, filenames and bytes. Do not synthesize a response
  format from a requested option. Leave business validation to the upstream.
- Distinguish client usage, SDK declarations and server behavior. Missing SDK
  fields do not justify filtering; success does not prove an option took effect.
  With incomplete evidence, forward new inputs and honor existing contracts.
- For authentication, isolation, scheduling or a verified protocol difference,
  explain what would fail under direct forwarding. Change only the affected
  fragments. Partial inspection alone never justifies rebuilding a message,
  allowlisting fields, dropping extensions or filling defaults.
- Compare direct forwarding and the proposed adaptation on identical inputs.
  Check both ends of each direction. Account for every rejection,
  addition, omission and rewrite. Test a valid request or response with unknown
  fields at the receiving end and check that permissions and isolation still hold.

## Verify behavior

- Default to the owning package's `tests/main.rs` suite. Keep private unit
  tests within the [architecture exceptions](../../../docs/architecture.md#31-rust-模块组织约定);
  never expose a production API just for tests. Prefer a matrix of
  meaningful inputs over duplicate fixtures. Keep tests in different layers
  when they prove different facts: a converter test cannot prove wire delivery.
- For a rejected input, start with a valid request, change one field and check
  the actual rejection. For a retry, inspect outbound attempts and downstream
  frames; a successful final status can hide a full replay or duplicated output.
- Exercise positive and negative paths. Do not remove assertions to turn a
  failure green. Check the original failure and retained coverage before
  replacing a stale test. Update filters, subprocess names and test entry
  points after moves; require the intended cases to run, not just exit code 0.
- Preserve architecture checks and [migration checks](../../../backend/migrations/README.md).
  Verify persistence against the complete schema with isolated PostgreSQL and
  Redis as applicable. A missing service or ignored case is not a pass.
- Use the [validation commands](../../../docs/architecture.md#12-修改与验收)
  on the approved host. Recheck the diff, lockfiles, errors and documentation
  against the same source. Report the scope and any unverified paths.
