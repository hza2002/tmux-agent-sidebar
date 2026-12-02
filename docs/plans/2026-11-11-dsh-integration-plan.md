# dsh-TUI integration plan

Implementation authorized and completed in this checkout on 2026-11-11. Current
contracts and setup are documented in [dsh integration](../dsh-integration.md).
The implementation uses a typed snapshot leaf (no `AgentEvent` expansion), a
public abortable session observation rather than deprecated synchronous reads,
and direct local Cordis registration rather than an npm dependency install.
The tested runtime is the normal TUI launcher; direct native CLI profile boot
has a different activation-context boundary and is unsupported. The remaining
provider-driven and arbitrary-plugin coexistence cases are limitations, not
claimed completed acceptance checks. No release/tag/publication was performed.


Historical design below; implementation status is recorded above.
Date: 2026-11-11. Tested cohort: dsh-TUI 0.19.0, dsh 0.2.2-rc.1, Node 24.14.0.

This replaces the earlier mandatory-TUI-patch proposal. The
[feasibility and runtime record](2026-11-11-dsh-plugin-feasibility.md) contains
source references, actual test results, failed attempts and their limits.
The [original reference](2026-11-11-dsh-integration-reference.md) is background.

## Chosen approach

Install one native Cordis observer plugin in the dsh-TUI profile. Keep the
user's `dsh` launcher. Do not modify dsh or dsh-TUI. Publish semantic snapshots
to `tmux-agent-sidebar hook dsh snapshot` through asynchronous short-lived Rust
commands, preserving the existing pane lock, tmux options, bulk query and UI.

Separate four responsibilities inside the plugin; these are small modules,
not separate services:

```text
TUI selection notifications + core session events + question request lifetime
  -> selected-session binding and per-session projection
  -> bounded asynchronous snapshot sender
  -> Rust adapter and locked snapshot handler
  -> tmux options -> existing query / AppState / UI
```

This recommendation borrows native lifecycle and per-session event bookkeeping
from the ecosystem template and dsh-hooks, and deduplicated bounded command
reporting from the TUI's Herdr integration. None of those examples independently
solves every selected-session requirement. No extra hooks framework is needed.

## Identity and initial binding

Process identity is separate from session identity. Each observer activation
has a random token, TUI PID and OS process-start identity. Its pane key includes
the canonical tmux socket and pane ID. Multiple TUIs remain independent even
when cwd and session history overlap.

Publish a process-only snapshot initially: agent dsh, process cwd, selected
session null, status Unknown, no title or completion/attention claims. Use the
existing `PaneStatus::Unknown`; do not silently label the process Idle. This
is the explicit compromise that removes a TUI patch from the first increment.

Bind only on admitted public `tui/input` or `tui/session-switched` callbacks.
The input callback returns `undefined` immediately and never modifies or retains
prompt text. It proves selection at that input decision, not turn start.
Switch receipts invalidate the previous binding epoch even if IDs are equal.
Do not use first/newest agent, cwd matching, injection discovery files or private
channel imports as selection authority.

Register via the host's public admission/DecisionEvents interface with the
package manifest and `session.input.intercept` grant. That grant is required
by the input seam even though our implementation never intercepts behavior.
Probe optional host availability and admission readiness; bound retries to the
host loader's 20-second readiness window, then leave an Unknown process row with
one diagnostic. Dispose subscriptions with the activation. Supported setup
requires restarting TUI; hot attachment to running work is not promised.

A previous input interceptor may consume input before our callback. Missing
binding therefore stays Unknown until another authoritative selection event;
it must never guess. The first increment does not promise an immediately bound
historical session after startup resume. This is a visible compatibility limit.

## State projection

Maintain only live metadata required for the row, keyed by session ID. On
binding, take a core-state baseline after registering listeners; reconcile by
session sequence. Historical events rebuild state without generating fresh
completion notifications. Drop disposed-session projections and release all
state at process exit. Never parse all session files or store transcripts.

Use core turn/start and turn/end for running and final outcomes; agent/status
is supplemental, not a replacement for terminal reason handling. Completed
means a fresh unread reply, error means final failure, aborted/interrupted means
Idle without success notification. Retryable model errors are not final errors.
Unknown terminal reasons yield no success notification. Preserve unknown times
rather than inventing ages.

Observe approval/asked and approval/decided by stable approval ID. For legacy
blocking questions, install a prepended pass-through request wrapper: record
owner/request identity, call `next()` exactly once, preserve its result/error,
and clear pending state on settlement. All reporting failures are contained;
never time out, cancel or answer the underlying request. Timed/continued
questions use their public session projection and explicit call identity; enable
that mode only once its lifecycle fixtures pass. TUI-only authentication modals
are outside this first increment.

Precedence: actionable selected-session attention, then current working state,
then fresh final error/unread completion, otherwise Idle. A blocked turn reason
without a pending request does not prove actionable attention. Replayed ends
and completions from parked independent sessions never notify.

The receiver owns response acknowledgment. Re-sending the same completion ID
must not recreate a reviewed reply. Title/cwd changes do not reset run or wait
ages. A selection change clears the previous title, attention, children,
completion and timer provenance before applying the new baseline. Returning to
a session completed while parked does not create a retrospective notification.

## Parent and child scope

One pane shows the selected session. Independent parked sessions cannot change
its row or notify. A child can contribute work/attention only through explicit
parent/child execution association; it never changes the parent's identity,
cwd, title or completion. Child end does not imply parent end. Selecting a child
makes it the displayed root. Team membership and shared cwd do not prove scope.

The subagent manager can own children at runtime; `agents.isOwnedBy` is not a
universal parent-session traversal. Durable ancestry alone also includes old
children resumed independently. Require explicit execution association plus
live status. If provenance is unavailable, omit child aggregation. First ship
parent-state correctness and child-event exclusion; then add descendant work
and attention with dedicated fixtures. Both increments are independently usable.

## Transport contract

Protocol version 1 carries activation token, PID/start identity, revision,
binding epoch, nullable selected session, cwd/title, current turn identity/start,
status, pending request IDs/kinds, latest live completion ID/outcome and explicit
release. Include no prompt, tool arguments, response body, credential or raw
provider error. Cap JSON at 64 KiB and title at 512 characters.

Use direct spawn with argv and JSON stdin, no shell. One command in flight and
one replaceable latest pending snapshot per TUI; semantic deduplication and
100 ms batching. Event callbacks only update memory. Flush in a later event-loop
turn, after selection callbacks have reconciled binding, and recheck the epoch.
Preserve the latest live completion identity across coalescing. This is a state
channel, not a lossless event log; stalled bursts may yield one notification
for the newest completion.

Use a two-second command deadline, retries at 1/2/5/30 seconds retaining only
the newest snapshot, and stop on permanent schema rejection. Failure never
blocks dsh. No tmux environment means no reporting. Resolve the existing
configured sidebar binary once at activation.

Under the existing pane lock, validate live process ownership of the target
pane, activation token, process-start identity, binding epoch and revision.
Persist ordering provenance alongside owned pane options. Only the current
owner may update or release; stale exit/report processes cannot erase a newer
TUI. Normal unload releases its row. Existing process-liveness cleanup handles
crash/pane reuse with process-start validation, not PID alone.

No new daemon, socket or global registry. Change transport only if measured
process overhead fails the performance acceptance below.

## Hotspots and first increment

This crosses more than eight files. Before implementation, record the decision
under docs/decisions because it changes ingress and snapshot reconciliation.

| Area | Concrete change |
| --- | --- |
| New integrations/dsh package | Manifest, native plugin, bounded sender and fixtures; peer dependencies use the host's core cohort |
| src/adapter/dsh.rs, adapter registration and src/event.rs | Strict snapshot parser and normalized snapshot event |
| src/cli/hook.rs and new handlers/dsh.rs | Locked snapshot reconciliation, owner/revision checks, acknowledged completion preservation |
| src/tmux/options.rs and src/tmux/query.rs | dsh provenance and cleanup, process-only Unknown row; keep one bulk query |
| Agent labels, setup and notices | dsh label, setup dsh, compatibility/readiness diagnostics |
| State/architecture/setup docs and tests | Current behavior, installation/restart and rollback |

First increment: process row, authoritative session binding, title/cwd,
running, approval/verified question waits, completed/error/interrupted, selection
changes and shutdown/crash cleanup. No TUI source changes. Exclude quota/spend,
full tool timelines, goals/jobs panels, Web/Desktop and TUI Claude/Codex backends.

## Verification and release criteria

Evidence already obtained: real Cordis admission and disposal; real TUI plugin
loading; /new selection notification; typed-input identity; real approval UI
reject settlement; real question UI answer settlement through a pass-through
listener. No model was called. Turn boundaries and requests were synthetic.

Required implementation acceptance:

- Normal package install resolves one compatible core dependency cohort without
  the research resolver. Manifest/grant refusal and late-host readiness degrade
  explicitly, never crash dsh. Original input/answer/exception remains unchanged.
- Initial Unknown row; first input; fresh/new/resume/rewind and same-ID rebinding;
  rapid A/B/A; prior interceptor handling input; parked session completion and
  pending asks; no replay notifications. Historical resume remains unverified
  in the current research, not a claimed passed test.
- Model-driven turn success, retry/final failure, cancellation and synchronous
  start/end; overlapping approval/question waits; timed/continued questions;
  unknown reason and missing timestamp. Use fake model/answerer fixtures first.
- Bounded sender queue, duplicates/out-of-order revisions, failed command,
  timeout, restart, stale release, PID reuse, no tmux, malformed payload.
- Isolated tmux servers: two panes, two servers, independent instances, sidebar
  restart, TUI crash and pane reuse. Never use the developer's live server.
- Preserve other agents; use complete inline snapshots for UI changes and
  isolated visual inspection. Run ./scripts/verify.sh full.
- Eight simulated producers at 100 unchanged source updates/second each must
  spawn no reports after initialization. At ten semantic changes/second each,
  queues remain bounded and p95 state visibility stays below one second on the
  target Mac. Record CPU and process counts; no unmeasured claim of optimality.

No production release until these checks pass. Question-wrapper compatibility
with other prepended answerers is a named risk; unsupported modes must remain
unavailable, not display a false Idle. Full arbitrary-plugin coexistence is not
established by the isolated tests.

## Installation, risk and rollback

Install only the observer package/profile row and required grant through
setup dsh. Verify compatible TUI/core versions and dependency resolution first.
Do not alter the fixed Node launcher or copy account credentials. No new account,
API key or model-token cost is introduced. Build the release binary and ask the
user to restart affected TUI instances when convenient; do not stop live work.

The largest compatibility risks are experimental TUI decision events, admission
readiness, question-answerer ordering and dependency skew. Pin the tested
contract and fail to Unknown when identity cannot be established. A future
public initial-selection snapshot would remove the bootstrap limitation; it is
not a prerequisite and does not justify a private TUI fork now.

Rollback removes this observer's profile row/grant and package, then normally
restarts affected TUIs. Token-checked release/dead-owner cleanup removes owned
pane state. No session-log migration, credential change, commit, publication or
push is part of this design task.
