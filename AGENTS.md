<!-- TRELLIS:START -->
# Trellis Instructions

These instructions are for AI assistants working in this project.

This project is managed by Trellis. The working knowledge you need lives under `.trellis/`:

- `.trellis/workflow.md` — development phases, when to create tasks, skill routing
- `.trellis/spec/` — package- and layer-scoped coding guidelines (read before writing code in a given layer)
- `.trellis/workspace/` — per-developer journals and session traces
- `.trellis/tasks/` — active and archived tasks (PRDs, research, jsonl context)

If a Trellis command is available on your platform (e.g. `/trellis:finish-work`, `/trellis:continue`), prefer it over manual steps. Not every platform exposes every command.

If you're using Codex or another agent-capable tool, additional project-scoped helpers may live in:
- `.agents/skills/` — reusable Trellis skills
- `.codex/agents/` — optional custom subagents

Managed by Trellis. Edits outside this block are preserved; edits inside may be overwritten by a future `trellis update`.

<!-- TRELLIS:END -->

## Repository Target

- NewCPR (`Heykode/newcpr`) is the active development and release repository.
  The retired CPR-QX repository is a read-only reference for approved migrations,
  not a destination for new changes.
- Verify the remote, branch and worktree before editing or publishing. Adapt
  legacy behavior to this repository's existing account identity, egress,
  scheduling, managed state and database contracts; do not import the
  retired repository's history or overwrite unrelated worktree changes.
- This target clarification does not authorize deployment or unfreeze excluded
  development branches.

## Scope And Review

- Select specs by behavior as well as file path. Start with the affected
  [backend](.trellis/spec/backend/index.md) or [frontend](.trellis/spec/frontend/index.md)
  guide; check both for a shared API. Use the [cross-layer guides](.trellis/spec/guides/index.md)
  for integration and release work. Follow relevant links on demand rather than
  loading every domain. Recheck the final diff for new callers.
- In a read-only review, distinguish observed facts, hypotheses and proposed
  changes. Trace the first divergence from expected behavior. Do not turn
  review or planning into edits, commits or remote mutations.
- On resuming, verify the worktree, refs and remaining diff before reusing
  results. Match evidence to the actual source, inputs and environment tested.
  Use the [release guide](.trellis/spec/guides/upstream-integration-and-release.md)
  for PR and publication boundaries.

## Upstream Integration Verification

- For upstream merges or parity claims, follow `docs/upstream-integration-checklist.md`.
  Pin the official commit and record every affected entry point, helper, caller,
  error boundary, test and intentional exclusion. Matching converter files alone
  does not establish endpoint equivalence.
- Treat that checklist as the single shared merge policy. Update conflicting
  specs and tests in the same change; retire obsolete rules rather than appending
  exceptions that leave both old and new instructions active. Historical parity
  ledgers are evidence for their recorded baseline, not current requirements.
- Keep a reviewed difference ledger. Any extra precheck, fallback or error mapping
  needs an explicit source and behavioral justification; do not retain it merely
  because it already exists locally. Verify defects with failing-before and
  passing-after regressions on the user-approved validation host.
- Report remaining runtime adaptations and untested cases. Do not describe a
  partial adaptation as a byte-identical service or promise zero defects.

## Privacy Before Writing

Read `tools/privacy/README.md` before writing operational notes, fixtures,
configuration examples, commit messages, PRs or release descriptions.
Never write real server endpoints, account identifiers, credentials, private keys,
personal home paths or raw production traffic into repository files or Git metadata.
Keep raw evidence outside the checkout and use sanitized or synthetic examples.
Trellis tasks and journals are local-only, not tracked public source.
Run the privacy checks on exact staged content and the complete publication history.
Do not bypass hooks or auto-generate exemptions to obtain a pass.
Report only sanitized paths, line numbers and rules, never matching private values.
Install hooks in each new clone before committing. Repository creation, push,
release and deployment require the user's applicable authorization.

## Verified Image Deployment

- Before deployment, fetch `origin/main` and reread this file and
  `deploy/verified-deployment.md`. Do not rely on another window's stale checkout
  or on deployment commands remembered from conversation history.
- Normal application deployment uses `python3 release/deploy.py --profile
  "$HOME/.config/cpr/deploy-production.json" --commit <full-main-commit>`.
  This is a read-only plan. Add `--apply` only when the user authorized deployment.
  The real profile stays outside Git with mode 0600; never put its contents in PRs.
- If approval is required immediately before interruption, use `--prepare` first.
  It stages the verified image, checks egress and creates online backups, then exits
  without switching containers or applying migrations. Wait for separate approval;
  only then use `--apply --staged <returned-directory>` with the same target and plan.
  Apply revalidates evidence and refreshes backups; never leave an apply process
  running while waiting for user approval.
- Reuse only the verified image selected by that command. Do not rebuild on the
  production server, generate a one-off rollout script, skip failed checks, or
  select a different artifact just because a previous deployment was slow.
- Missing, expired, or mismatched artifacts require CI for the exact target
  commit, not an unverified fallback build. If CI is already running, wait for it
  rather than dispatching duplicate runs. Check both CI and Security Scan.
- Only the requested application may be recreated. Preserve configured protected
  services, account identities, network settings, configuration, and graceful
  drain. Keep the old image and backups. Never use `docker compose down` to update.
- The fast path refuses database migration changes and major-version changes.
  Plan those separately; do not force an image rollback across a changed schema.
  A reviewed version-specific plan under `deploy/upgrades/` may be selected with
  `--migration-plan`; it defaults to verified online backups and never automatically
  restores a database or rolls back the image across migrations.
- When the user explicitly requests no backups, use `--skip-backup`. It omits
  configuration, database and runtime backups, preserves all identity, schema,
  image, egress and protected-service checks, and records manual recovery on failure.
- Formal multi-platform releases (`release/publish`) are separate from normal
  deployment. Do not invoke the release workflow merely to update one server.
- Report the actual deployed source/merge commits and measured health gap.
  Preparation time is not downtime; do not promise a fixed zero-downtime window.
- Preserve an instance's explicit IPv6-disabled deployment policy across updates,
  restarts and image rollback. Do not reconnect its IPv6 network, remove disable
  sysctls or re-enable external IPv6 maintenance without new user authorization.
  Follow the persistent IPv6 policy section in `deploy/verified-deployment.md`.
