# Frontend Quality Guidelines

## Pick checks by impact

- Before editing, identify the closest existing page or component, the control
  positions, and the feedback states to reuse. Compare the actual pages in a
  browser using the same data, theme and viewport. Check narrow widths, long
  values and pending/error states; rerun the affected states after adjustments.
- For copy and layout, compare the actual view with adjacent actions and
  [theme conventions](../../../docs/theme.md). Reuse base buttons, dialogs,
  theme tokens and existing i18n keys where appropriate. Use accessible labels
  and the existing Tooltip or Popover rather than native `title` hints.
- For shared components, inspect affected callers and keyboard focus, hover,
  disabled, loading and close behavior. Check long values and narrow screens.
- Keep wire DTOs and requests in `frontend/src/api`; views and composables
  own page state. Trace server capabilities and platform-specific fields through
  controls and submitted payloads. Do not infer permission from a visible label.
- Prefer inexpensive current-page fields to fetching details per row. Never
  start upstream maintenance as a side effect of rendering a list.

## Verify the interaction

- Separate initial load, refresh and pagination. For single-row and bulk
  actions check selection, confirmation, pending, success, partial failure,
  cancellation and unknown outcome where applicable. Disable only the affected
  actions and prevent duplicate submissions.
- Delay a response, switch rows or close and reopen a dialog. Inspect the
  background as well as the dialog: late results must not overwrite new data
  or leave stale loading states. Reuse request-layer error feedback once.
  See [pagination](./paged-query-and-dashboard.md) and
  [account management](./account-management.md).
- Keep errors scoped to their data source. A background poll failure must not
  hide independently loaded content; clear that error only when its request
  succeeds. Compact row menus must retain eligible single-row operations and
  their confirmation flow, not just reduce visible controls.
- Run affected `frontend/tests` cases. For UI changes, exercise real interactions
  on the approved host, using synthetic data as needed. Record browser, viewport
  and tested states. A screenshot shows layout, not that a click worked; a
  build proves neither. Label mock previews and distinguish user acceptance
  from automated checks. Redact captures before sharing.
- For UI review, link accessible screenshots with the entry point, state and
  revision: before/after for existing views, final state for new views, and
  expanded overlays. Keep the PR in draft until screenshots are available
  unless explicitly waived; still document the actual interaction checks.
