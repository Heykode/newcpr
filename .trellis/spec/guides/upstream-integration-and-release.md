# Upstream Integration and Release Guide

## Scope and Authority

PR titles use a complete English Conventional Commit title, such as
`fix(openai): preserve replay recovery across transports`. This adopts upstream
`53a09bb` without importing its plugin-specific development workflow.

Use this guide when comparing CPR with the official upstream tree, integrating
an upstream fix, reviewing dependency drift, preparing a PR, or preparing a
release.

- Before drafting or posting a review reply, read the original proposal, the
  target comment and subsequent discussion. Answer the outstanding question,
  state the decision and its practical effect, and distinguish shipped behavior
  from work under review or still to implement. Omit steps already verified.
- `docs/upstream-integration-checklist.md` is the authoritative shared integration
  checklist. Pin the previous integrated upstream SHA, new official target, local
  base and deployed source before editing. Old release ledgers are historical
  evidence, not a moving baseline or authority over new behavior.
- Preserve native NewCPR contracts: smart sticky scheduling, account continuity,
  outbound proxy and IPv6 control, device identity, outbound user agent,
  cumulative account cost, non-streaming routing, and runtime settings.
- Preserving native architecture does not authorize weakening an approved
  upstream behavior. Record a before/after behavior matrix for successful,
  blocked, recovery and timeout paths; map each upstream branch to native code
  and tests. If an existing spec contradicts the requested behavior, resolve and
  update it explicitly instead of treating the old behavior as the acceptance
  criterion. Carry over the upstream negative cases, not just the happy path.
- Apply the test/spec synchronization rules in
  `docs/upstream-integration-checklist.md` on every update. Distinguish stale
  expectations and fixtures from implementation defects before changing code.
- Classify historical comparisons as verified equivalent, missing, deliberately
  excluded, fixed in a later release, or not yet verified. New upstream commits
  after the recorded integration baseline are not past integration omissions.
- Integrate behavior by narrow, reviewable changes. Do not copy the upstream
  `AGENTS.md`, `.agents/`, agent definitions, or GitHub workflows into this
  repository wholesale. Useful development skill/agent rules may be distilled
  into the existing Trellis guides after checking their applicability; never
  import unavailable plugin tooling or replace local authorization boundaries.
- Apply shared fixes to every actual approved caller, including xAI; an old
  task's exclusion is not a permanent exemption for shared error contracts.
  Preserve explicit product exclusions (plugin runtime, upstream API-key accounts
  and their dedicated CPR forwarding, and cancelled functionality). Recheck the
  current user-approved scope rather than treating historical peer_link exclusions
  as a permanent ban. State the actual excluded entry point; missing same-named
  files alone do not justify excluding public fixes.

## Evidence Before Conclusions

Every review or integration report must identify the exact refs it examined:

1. Record the target branch, the fixed upstream SHA, the current `HEAD`, and
   the merge base with `main`.
2. Review the complete PR range, not only the latest commit:
   `git diff "$(git merge-base main HEAD)" HEAD`.
3. Re-check `HEAD` immediately before reporting a review result. If it changed,
   refresh the diff and state that the conclusion applies to the new SHA.
4. Inspect the worktree and index separately. Uncommitted or parallel-session
   changes are not evidence of the committed PR range and must not be silently
   included or reverted.
5. For dependency comparisons, compare both manifests and lockfiles. A
   matching lockfile does not prove that a new direct dependency or feature is
   present, and a lockfile-only change does not prove a behavior change.

Record validation as `passed`, `failed`, `skipped`, or `not run`, together with
the exact command, commit SHA, relevant environment, and a short result.
Skipping because a service or environment variable is unavailable is not a
passing integration test. A build or health check alone is not proof of the
end-to-end business behavior.

Combined sources need a fresh workspace-wide compile and App architecture check:
a clean patch application does not verify renamed session fields, port signatures
or test module layout. Test fixtures must also match the real initialized
provider: terminal-only SSE is not evidence of a canonical completed response.
Preserve matching response-created/terminal events and actual completion
assertions rather than weakening them to make a transplanted fixture pass.

## Security and Data Handling

- Never place passwords, API keys, OAuth tokens, cookies, proxy credentials,
  signing material, real account identifiers, or complete request/response
  dumps in commits, PR text, screenshots, logs, or task research.
- Use synthetic fixtures or redacted excerpts. Mask hostnames, user IDs,
  authorization values, request IDs, and proxy endpoints unless the value is
  explicitly public and needed to reproduce the issue.
- Capture only the log and configuration fragment needed to locate a problem.
  Do not collect real upstream traffic merely to improve a report.
- Integration tests that exercise PostgreSQL, Redis, proxying, or provider
  transport must use isolated test resources and sanitized configuration.
  Never use production databases or real provider credentials.

## PR Review and Authorization Gates

The PR target is `main`. Keep one PR focused on one coherent goal and include
the final behavior, design trade-offs, risks, and actual validation evidence.
For UI changes, include an actual preview or browser evidence for the covered
states; a successful build is not visual acceptance.

The following actions are separate authorizations:

- Local editing and local verification are limited to the approved task scope.
- Creating a commit requires the task's explicit commit authorization.
- Pushing a branch requires explicit push authorization.
- Merging into `main` requires explicit merge authorization after maintainer
  approval and resolved review comments.
- Creating a version commit, tag, GitHub Release, or dispatching release
  automation requires explicit release authorization.
- `release/publish` adds no co-author by default. Only pass `--co-author`
  for an actual contributor with an approved public identity. Repeat it for
  multiple authors and keep `--check` read-only.
- Deploying or restarting a running instance requires explicit deployment
  authorization and is not implied by a successful release.

For a PR description-only request, verify the target and diff, update only the
requested text and read it back. Do not commit, push or edit the title. For
review-only requests, report findings without posting or resolving threads.
Check what a preview or dry run actually writes, uploads or triggers before
using it. If a remote command times out, inspect the authoritative branch, PR,
tag or run before retrying; lack of a reply does not mean nothing changed.

When drafting an issue, use the matching [feedback form](../../../.github/ISSUE_TEMPLATE/)
and look for existing open or closed reports and related PRs. Read the original
discussion before replying. Keep client symptoms distinct from verified gateway
responses. Drafting is not permission to post, upload evidence or close issues.
Confirm the repository and sanitized text before posting, then verify the result.

Before writing release notes, review the complete diff and list upgrade risks
separately. Check user, operator and API impacts. Group related work by outcome
under 新增功能, 优化改进 and 问题修复; aim for eight or fewer highlights, not a
hard cap. Use one short sentence per item, without a final full stop or blank
lines between adjacent items. Omit empty sections, reversions and internal churn.
Pair changes to outbound destinations or data with required actions.
Keep 升级须知 uncapped, leading with downtime or incompatibility. List required
steps in order, one per item. Bold only critical warnings. Recheck affected
versions, defaults, backup order, migration and rollback limits, permissions and
required settings against the risk list. State who must act and the consequence.
Distinguish prepared notes, tags, published assets and verified deployments;
confirm each before reporting it.

For a separate announcement, verify the full tag, channel, date and matching
release/deployment links. Mark unreleased previews and omit inactive links.
Keep backup, migration and downtime warnings visible before any folded text.
Do not rewrite release notes or trigger publishing for an announcement. Sending
or editing needs explicit authorization; check identity, destination and the
original message. Escape markup or use plain text, verify the receipt and
check the destination before retrying an uncertain send.

Do not describe a local check as approval, a pushed branch as merged, or a
generated artifact as a deployed instance. Do not add CI jobs, service
matrices, or new automation merely to increase confidence; reuse the existing
checks because this project does not authorize extra CI quota.

## Upstream Change Compatibility

### Development Guidance Adaptation

Resolve short follow-ups against the current task (`0d588dc6`). When moving
from investigation to implementation, publication or a reply, apply the new
scope's guidance. A reply belongs on the thread where the question was asked:
fixing an Issue in a PR does not move the original question to that PR.
If the target is ambiguous, finish the clear work and confirm before posting.
Draft-only requests never authorize a post.

Official `839054cd` and `530e99e` apply to issue/PR communication. Write as an
individual maintainer, use first person for decisions and describe product behavior
directly. Give the relevant entry point or verified outcome, explain tradeoffs in
the reporter's scenario and offer a usable alternative when one exists. Only ask
for evidence that changes the decision and cannot be gathered independently.
Keep uncertainty and validation limits explicit; never promise an absence of defects.

During review and again before commit (`bbed7db`), identify supported version
combinations and actual callers before retaining compatibility logic. Update the
in-scope contracts, consumers and tests together. Do not treat hypothetical
downgrades or excluded plugins as defects. Explain callers, impact and options
and obtain explicit authorization before expanding compatibility commitments.

The useful review rules from official `abae4a63` are native project guidance:

- Select required specs by both touched files and behavioral impact. Review
  the final diff again because implementation may expand the ownership scope.
- Read the actual owner, callers, cancellation and disposal paths before
  changing a shared API; passing tests do not prove the design is correct.
- Review performance changes against this implementation, not the upstream
  label. Already absent copies, plugin-only adapters and middleware are not
  reasons to add a new native abstraction.
- Do not write release notes or change versions during ordinary integration;
  those belong to the separately authorized release stage.

Before porting an upstream change:

- Locate the owning module, its callers, the nearest existing implementation,
  and the relevant protocol or database contract.
- Preserve request transport selection, account-bound proxy credentials,
  device and UA projections, and downstream versus upstream streaming
  semantics.
- For request decompression, test supported encodings, malformed input,
  stacked encodings, multi-member or multi-frame input, and the post-decode
  size bound. Reject unsafe combinations before JSON parsing.
- For header isolation, test both HTTP and WebSocket requests. Strip
  downstream proxy, Cloudflare, compression-negotiation, and tracing headers
  while retaining protocol-required and intentional business headers.
- For quota and budget display changes, retain cumulative usage, budget
  enforcement, local plan-name mappings, and reset-time semantics. Do not
  claim a performance improvement without measurements.
- For a migration, append a new migration and preserve all applied migration
  bytes. Verify old data semantics, especially cumulative cost and budget
  records, before accepting the change.
- For initial-setting changes, use migrate_schema's lock-protected
  cpr.fresh_install flag for new databases. config_revision=1 alone is not fresh
  installation evidence: earlier migrations can increment it. Separately test
  full production initialization, untouched upgrades and saved/customized values.

### Stability, Diagnostics, and Forecast Integration

- Serialize the full configuration refresh from reading through publication,
  while keeping request-path snapshot reads independent of that lock.
- A cancelled terminal write must be resumable by the existing session cleanup.
  Verify cancellation during finalization, not only before a request begins;
  budget settlement and admission release must each happen exactly once.
- Zero-attempt failures still need a request record and safe diagnostics.
  Observation queue overflow or database failure must not block delivery or
  invent an upstream attempt.
- Preserve each failed request's own upstream ID. A WebSocket connection's
  opening ID must not be substituted for a later failed event's ID. Chat,
  Responses, Compact, images and search retain the same public correlation
  contract without changing their transport or account selection.
- Forecasts are read-only, on-demand reports derived from paired quota
  observations and local usage in the same window. Do not add model calls,
  per-account polling, or a second `cost / percent` estimate. Keep unknown,
  discontinuous, partial and extrapolated samples explicit.
- Confirm prewarm semantics from the provider request, not a client-supplied
  metadata label or zero output tokens. The inference view, health counts,
  immutable cumulative ledger and API-key budgets have different purposes;
  test their interactions before changing a shared usage predicate.
- Central request notifications must support explicitly silent background
  refreshes. Preserve pending-operation ownership across page refreshes and
  account switches, and redact exported diagnostics independently of display.

## Migration, Backup, and Version Notes

Migration directory documentation is still part of the verified image tree.
Do not bypass the fast-path tree check or fabricate a freeze-list change when
only its README changes. Use an exact-version reviewed upgrade with no SQL
additions and only `modified_documentation: ["README.md"]`; all other directory
changes must be rejected. SQL additions still require the freeze-list change.
Keep before/after database checksum checks and the selected backup policy.

Before applying a database migration:

1. Identify the current schema and migration freeze digest.
2. Create a verified logical backup with the repository's PostgreSQL backup
   path, and record where the sanitized backup verification occurred.
3. Test restore or at least checksum and artifact readability before changing
   the live schema. Do not delete, rewrite, or renumber an applied migration.
4. Update the migration freeze list and compatibility documentation in the
   same change when the schema changes.
5. Confirm that upgrade and rollback preserve cumulative account costs,
   budgets, provider credentials, proxy bindings, and scheduling state.

Release notes are part of the release input, not an after-the-fact summary.
Following the release process introduced by upstream commit `9b19cf08`:

- `release/notes.md` must be tracked, non-empty, and start with the exact target
  heading `# vX.Y.Z`. The file may retain older version sections; preflight and
  publication use only the target section before the next version heading.
  Historical sections cannot substitute for an empty target description.
- Notes describe only behavior actually present in the tagged source, in
  Chinese, with upgrade and migration impact stated when applicable. Do not
  list unmerged branches, unverified fixes, or unsupported performance claims.
- Before formal publishing, verify the version file, existing tags, complete
  commit range, clean tracked worktree and index, branch/upstream relationship,
  and remote tag availability.
- Handwritten sections remain Chinese and are committed with the version. The release
  workflow appends installation/documentation links and GitHub-generated notes at
  publication time; experimental releases keep only the handwritten body.
- Release metadata selects a reachable, public, non-draft Release baseline. Stable
  releases compare with the previous stable Release, covering intervening RCs;
  prereleases prefer a prior non-experimental prerelease of the same X.Y.Z, then
  the previous stable Release. Tags without public Releases are not baselines.
  No predecessor means a commits link; experimental releases omit automatic notes.
- Recommend stable versions from the complete diff since the previous stable
  Release: compatible user-facing features increment minor/reset patch, fixes only
  increment patch. Do not use the last RC to hide intermediate changes.
- Read-only preflight validates handwritten notes, refs and metadata without
  generating a changelog or fetching tags. Preserve local published channels;
  upstream releases do not prove NewCPR assets have been published.
- `backend-validation` reports the checked source SHA and CI link. Its success is
  required for publication. Reused main evidence can point to its proven same-tree
  PR source; retain the existing full-backend evidence verifier and other gates.
- `release/publish` creates the version commit and annotated tag, atomically
  pushes them, and dispatches the existing release workflow. It is not a
  dry-run command. Run it only after explicit release authorization.
- Follow the release workflow for quality checks and artifact verification.
  A successful workflow means the release pipeline completed; it does not
  mean a runtime instance was upgraded.

When approval is required at the interruption boundary, run the verified
deployment command with `--prepare`, never `--apply`. Preparation imports the
verified image and validates online backups under the shared deployment lock,
then exits without changing live Compose or database schema. Do not hold a
running apply process open while waiting for approval. After separate approval,
`--apply --staged <returned-directory>` can reuse the uploaded archive, but must
revalidate current evidence and regenerate online backups before switching.
Prepared state is not a deployment result or a permanent recovery guarantee.

## Release Platform Policy

- `release/platforms.yaml` is the only active platform list. The approved default
  is Linux AMD64 (`x86_64-unknown-linux-gnu`, `linux/amd64`).
- Keep cross-platform source/build support; add other release targets only after
  explicit confirmation. Restoration examples live in `deploy/README.md`.
- The optional non-Docker job checks `has_non_docker` before matrix expansion.
  Packaging permits `skipped` only when no such target was requested; required
  jobs must succeed. Publication explicitly checks all direct dependencies.
- Preserve frontend, backend, security, checksum, image verification and signing
  gates. Reuse the existing workflow-lint job for platform regressions.
- Run `ruby release/tests/platforms_test.rb` and actionlint. Tests cover the actual
  metadata/packaging scripts and conditional gates, but do not replace a future
  authorized GitHub release run or native execution tests for restored targets.
- Do not move historical tags or replace historical assets to change platforms.
- The pinned artifact downloader flattens a single matched artifact, including
  pattern downloads. Packaging must accept this root layout only when exactly
  one platform is configured, while retaining named directories for multiple
  platforms. Test both download layouts, not only pre-created named fixtures.

## Minimum Verification Checklist

### 构建复用与发布预检

- 共享 build-binary/build-frontend 动作保留原生检查。普通源码变更以前后端并行
  产物组装 runtime-prebuilt；依赖、工具链、Dockerfile 或 build.rs 变化走源码镜像。
  产物失败必须使容器验证失败，不能把检查变成 skipped。
- Rust nextest 先生成完整二进制清单和 cargo metadata，常规及 Redis ACL 测试复用
  同一清单；按包验证仍执行拥有者、反向依赖和 App 架构检查。
- `release/publish --check` 只读，不 fetch、不改 refs/index/文件、不 dispatch。
  远端对象未同步或读取失败时明确报错，不能猜测远端 tag 不存在。
- 只包含版本和发布说明的单父提交，通过 `verified_image.py release-quality`
  查验其父提交最新一次成功且未过期的 main push CI。若 main 已复用 PR，继续沿
  现有同树镜像证明查验原始 CI，必须找到成功的完整 `quality / backend`。
  局部、跳过、失败、进行中、证明过期或查证失败均完整重跑。
  安全扫描、镜像验证、签名和现有部署证据不能省略。
- 工作流语法和模拟测试不证明 GitHub 实际提速；报告必须区分本地验证服务器、
  真实 GitHub Actions 和生产切换，未执行不能写成通过。

### Affected CI and Deployment Artifacts

- Frontend-only application edits must have a current-tree verified CI image,
  without requiring a separate full backend validation dispatch for deployment.
- `release/ci_plan.py` allows only reviewed local backend surfaces to select
  owning packages plus transitive reverse dependencies and App architecture tests.
  Unknown/shared contracts, dependency or migration edits and missing comparison
  evidence keep full validation. New production surfaces are not narrow by default.
- Run focused development checks for localized changes; reuse successful CI only
  under the existing exact-tree and freshness rules. Do not repeat workspace tests
  on unchanged frontend-only work, or weaken full checks for core contract changes.
- A successful authoritative CI result does not need another local full run merely
  for committing, merging or deploying the same validated source. Infrastructure
  failures on an unchanged commit may rerun failed jobs and their dependents;
  source, workflow or test-input changes require fresh applicable validation.
- Container CI caches release compilation outside ephemeral BuildKit mounts but
  still builds current source/version metadata with the pinned Docker toolchain.
  Keep `build_ci_backend.sh` source staging aligned with `backend-builder` inputs;
  do not silently switch to a host rustup override or reuse a stale binary.
- Quality CI uses upstream's `CARGO_PROFILE_DEV_DEBUG=1`; test assertions, overflow
  checks and release compilation settings are not disabled for build speed.
- Cache misses are normal builds. Same-repository PRs may save dependency caches
  for their own reruns, but those caches do not seed unrelated PRs. `build-cache.yml`
  separately warms missing quality/release dependencies after successful trusted
  main CI. It performs exact-key lookups first, runs no business tests, creates no
  deployment proof and is not a CI or deployment gate. Its profile, toolchain and
  cache namespace must match the corresponding normal build. Cache maintenance
  must not cancel an in-progress cold build for each unrelated main update.
- A cache hit is not validation evidence. Normal image and release builds still
  compile the current workspace and its embedded revision/build metadata. Do not
  promote an old backend binary merely because only frontend files changed.
- Keep image scanning/startup/proof, security, privacy, migration and deployment
  gates. Formal Release defaults to complete quality checks and keeps signing.
- Compare the migration manifest against the PR base or pre-push commit in
  `changes`, before any image reuse decision. Keep current SQL checks in
  `_quality.yml`. A missing required baseline is not a successful comparison.
  Keep all tracked domain guides reachable from `AGENTS.md` through the
  relevant index; the existing workflow tests verify these links.
- For CI-only edits, run planner/build-fixture tests, workflow contracts, actionlint
  and the affected release/deployment tests. Record whether real Linux Docker and
  GitHub execution happened; local mocked tests do not establish build latency.

### Container Egress

- Enrolled single-host deployments keep `strategy: blue-green` in the private
  profile. Use the same verified deploy command, not manual slot selection or
  single-instance replacement. Follow [the rollout contract](../../../deploy/verified-deployment.md#单机蓝绿轮换)
  for enrollment downtime, protocol compatibility, drain and recovery. Review
  new startup writes, queue ownership, pending charges and local state before
  marking future builds handoff-compatible; never overlap incompatible schemas.
- An unchanged/disabled application IPv6 policy means unbound automatic
  dual-stack connections, not IPv4-only. Do not add source binding or change
  provider identity, State or scheduling to repair a missing container route.
- Check the application network namespace rather than just host connectivity.
  Multi-network macvlan endpoints can be preferred for IPv4 even with no IPv4
  gateway. Pin the application's real bridge gateway with Compose `gw_priority`,
  not `priority`; preserve the separate IPv6 gateway and shared services.
- Live route repair and persistent Compose configuration are distinct. Do not
  claim that editing Compose updated a running Docker endpoint. Verify recreation
  on an isolated test project rather than interrupting production connections.
- Optional deployment `egress_checks` test direct address families and saved
  proxies before/after cutover. Resolve proxy URLs from the matched application
  database using read-only SQL and pass credentials over stdin only.
- Network checks do not bypass verified-image or migration gates. Post-migration
  connectivity failure must not trigger an old-image/schema rollback.

- [ ] Exact base, upstream, head, merge base, and complete diff recorded.
- [ ] Worktree and index checked; parallel changes identified separately.
- [ ] Relevant Rust, frontend, migration, container, and security checks
      recorded with command, SHA, environment, and result.
- [ ] Integration tests use isolated services and contain no sensitive data.
- [ ] Migration backup, restore/readability evidence, and freeze digest are
      recorded when schema changes are involved.
- [ ] PR target is `main`; review evidence matches the current head.
- [ ] Push, merge, release, tag, and deployment actions each have their own
      authorization.


## Published Index On Protected Main

- Keep upstream's published channel calculation and complete-asset validation.
  NewCPR's protected main requires Privacy Guard, so its release and index-only
  jobs use `PUBLISHED_CHANNELS_CHECKED_MAIN=true`. Stage the result from an exact
  main commit, dispatch the existing privacy-only workflow on the candidate,
  require that exact SHA to succeed, then fast-forward main without force.
- Do not disable branch protection, forge a check, or treat a workflow on a
  different SHA as proof. Concurrent main updates fail closed; recovery rereads
  current main and revalidates the public assets. A failed candidate is retained
  for diagnosis, while successful temporary branches are removed.
- Empty `published` means no verified downloadable release. A deployment tag or
  CI image alone must not populate it. Local publisher tests do not replace an
  authorized end-to-end GitHub release run.
