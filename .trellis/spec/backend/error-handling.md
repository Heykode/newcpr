# Error Handling

Use the [error and diagnostics contract](../../../docs/architecture.md#错误与诊断三层边界).
Follow the error from its owner through Provider classification, Core policy
and the actual HTTP, SSE, WebSocket or background-task consumer. Keep these
three responsibilities separate:

| Boundary | Contract |
| --- | --- |
| Local public errors | Use concise Chinese for administration and sentence-case English for model APIs. Identify the object or constraint and give an action only when it is safe and known. |
| Upstream facts | Preserve the status, structured fields and original message allowed by the [protocol contract](./protocol-compatibility.md). Apply required redaction; do not turn internal causes or arbitrary upstream bytes into public errors. |
| Internal diagnostics | Keep the typed cause and source chain for diagnosis. Omit credentials, identifiers, proxy addresses and raw payloads from routine logs and feedback. |

- Provide safe messages where the cause is known. Avoid a blanket rewrite at
  the response boundary or a second explanation in the frontend.
- Before changing wording, check consumers of the text. Preserve machine codes,
  retry eligibility, account handling and response commitment. Test observable
  behavior and redaction, not a snapshot of every message.
- Distinguish a definite rejection from an unknown result. For example, after
  an ambiguous [credit redemption](./reset-credits.md), reconcile the existing
  operation first; never suggest starting a fresh operation blindly.
- Check pre- and post-commit failures separately. After a stream is committed,
  preserve its error and terminal framing; do not try to replace its HTTP status
  or report a successful completion.
