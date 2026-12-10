# Antigravity CLI pane integration

Research reference opened 2026-12-03. Signed-in trials completed 2026-12-08
on macOS with Antigravity CLI 1.5.25. The macOS receiver was implemented
and exercised on 1.5.27 on December 10. See the [decision](../decisions/2026-12-10-agy-statusline.md)
and [configuration guide](../agy-integration.md). The original proposal and
pre-implementation measurements follow.

## Recommendation

Show one row per tmux pane running the interactive Google Antigravity CLI.
Follow the conversation selected in that TUI. Receive the official
`statusLine` JSON on stdin in a small Rust adapter and project it onto the
existing pane fields. The first increment covers presence, title, running,
tool approval, idle, error, and cleanup. It requires no plugin, daemon,
transcript reader, account lookup, or additional Google request.

The existing [DSH observer decision](../decisions/2026-11-11-dsh-observer.md)
provides the local precedent for an agent that supplies snapshots. Two
differences matter here. Google starts a command to deliver each snapshot,
and the documented payload has no producer sequence, process identity, or
turn-completion ID. DSH's ordering and notification rules depend on fields
supplied by its plugin.

## Why this interface

| Candidate | Consequence for this fork |
| --- | --- |
| Official `statusLine` command | Direct evidence of the selected conversation, current state and visible tool confirmation. Uses the single custom status-line slot. Preferred for interactive panes. [Status line](https://antigravity.google/docs/cli/statusline/) |
| Lifecycle hooks | Useful evidence about individual invocations and tools. The documented hooks do not identify every TUI selection or approval dialog change. Even `Stop` can fire with background work outstanding. Revisit a specific hook only for a demonstrated missing signal. [Hooks](https://antigravity.google/docs/hooks) |
| Custom terminal title | Receives the same state but takes ownership of another visible user preference. Little benefit as a second transport. [Terminal title](https://antigravity.google/docs/cli/title) |
| Process or terminal inspection, transcript polling | Reuse process presence for liveness. Inferring current selection or approval from logs, pane text or window titles adds ambiguity and compatibility work. |

## What the evidence establishes

Google delivers status-line state on changes and caps execution at one call
per 300 ms per TUI. Commands time out after five seconds and repeated failures
can disable the command for the session. Resizing can change the payload even
when the workflow is unchanged. This is a current-state interface and can
coalesce short-lived transitions. [Status line](https://antigravity.google/docs/cli/statusline/)

Earlier isolated, signed-out observations on macOS with CLI 1.5.21:

- Two TUIs inherited distinct tmux pane identities. A startup snapshot could
  have no conversation. An empty command output with `stack_with_default`
  preserved the built-in line on the onboarding screen.
- Four settled TUIs produced zero callbacks in a 30-second idle sample. Under
  80 rapid resizes per TUI over eight seconds, each produced 28 callbacks,
  including the trailing observation. These measurements cover onboarding,
  not streaming responses or long authenticated sessions.

### Signed-in results on CLI 1.5.25

Four interactive TUIs shared an empty workspace on a private tmux socket.
A session-only settings file replaced the status-line command with a probe.
It passed the JSON on to the installed formatter, which continued to render
the user's single line. The probe compared callbacks with the actual TUI
and wrote test-only pane options. It made no network requests of its own.

| Exercise | Observed result |
| --- | --- |
| Start and complete a real text turn | The pane reported `idle` with an empty ID before input. The first request acquired a conversation ID, reported `working`, and returned to `idle` after the reply. The title was initially absent. |
| Approve and deny a terminal command with session-local strict permissions | Both visible dialogs reported `tool_use` and `tool_confirmation_pending: true`. Denial cleared the flag and settled at idle. Approval cleared the flag, returned to working, executed the command, and settled at idle. The denied file was absent and the approved file existed. |
| Create, rename and resume | `/new` issued a different ID before the next model request. `/rename` updated the title. Repeated `/resume <id>` switches matched the visible thread, including its title. |
| Delegate one real subagent | The child went from `running` to `completed` inside `subagents`. Every callback kept the selected parent's ID. The parent remained working after child completion, then returned to idle. |
| Exit and reuse a pane with a persistent shell | A normal `/exit` produced an idle snapshot during exit. A forced exit produced no callback. Both left a test pane option behind. Three launches in the same shell pane had three separate `antigravity` owner PIDs. |
| Startup failure | One launch displayed a transient eligibility network error while reporting idle. Relaunch succeeded. Map an explicit `error` snapshot when present. Visible diagnostic banners can have a different workflow state. |

**Idle and resize cost.** Across four signed-in panes, a 30-second idle
window shortly after launch had one callback in total. A second, settled
30-second window had zero. When each pane received 80 resizes over eight
seconds, each delivered 28 callbacks and the final width. Across 112
callbacks the probe did 112 pane reads and zero projection writes. The
local tmux read/compare section took 6.7 ms median and 7.4 ms at p95. These
timings exclude command startup and formatting. Production CPU, end-to-end
sidebar latency and longer idle intervals still need measurement.

**Cancellation and publication.** A deliberately delayed 1.4-second callback
lost its process before it could finish in three switches. A newer selection
arrived about 0.31 seconds after the old callback began. An ordinary foreground
child of a canceled callback survived long enough to write a private tmux
option. Waiting synchronously in the receiver alone leaves that write exposed.

To test the actual write boundary, start at A, select B, and pause B's tmux
client inside its command batch. Resume A while B is paused, then release B.
With the receiver alone holding the pane lock, the pane option finished at B
while the TUI showed A. When the final tmux client inherited the same locked
file descriptor, both repeat trials finished at A. The same local tmux fork
used for the sidebar ran these trials (`3.8-fork+392782ae02ac`). This
establishes a regression case for the proposed receiver. The provider gives
no general callback ordering guarantee.

A separate macOS test killed the final tmux client itself. Its command list
had reached a test-only `wait-for` immediately before the write of B. While
the client was alive, a second process could not acquire the inherited lock.
After killing the client, the second process acquired the lock and published
A. Releasing the gate then left A intact in three trials on the local fork
and three on Homebrew tmux 3.8. A live-client control on each build wrote B
when released. Keep the production write batch synchronous. Replay this
case against the real receiver and on Linux before release.

## Pane and conversation state

Route by canonical tmux server and pane ID. Bind that row to the live TUI
process instance. Use `conversation_id` within the binding to select the
conversation. A directory, title or conversation ID can be shared by multiple
panes. None of them grants ownership of a pane.

| Observed snapshot | First-increment behavior |
| --- | --- |
| Startup, empty conversation ID | Show the live agent with no selected conversation. Clear session-specific fields. |
| Conversation selected, resumed, or replaced | Replace ID and title together. Clear previous conversation state, attention and timestamps before applying the new snapshot. |
| `tool_confirmation_pending` is true | Show waiting for permission, taking precedence over the agent state. When the flag clears, apply the current state. |
| `working` or `tool_use` | Show running. Render repeated snapshots without advancing the state-change timestamp. |
| `idle` or `error` | Show idle or error. Idle alone cannot establish a new unread reply. |
| `reviewing`, `initializing`, `authenticating`, or an unfamiliar state | Retain the row and use unknown workflow status unless the explicit approval flag is present. Refine a mapping only with signed-in evidence. |
| Subagent or background-task metadata | Keep one row for the selected conversation. A child's activity alone cannot rebind the pane or signal parent completion. |

Accept missing optional fields and ignore new ones. Keep only fields used by
the projection. The full payload may contain an email, usage and quota. Keep
it out of pane options, activity logs and fixtures. Usage and quota need a
separate decision on attribution and counter semantics.

## Delivery and cost

Proposed command: `tmux-agent-sidebar hook agy snapshot`. It is a receiver
for Google's status-line command, following the existing sidebar CLI naming.
Read bounded stdin, emit no visible output and return success outside tmux.
Use a single tmux read to compare the last accepted projection and owner
under the existing pane lock. Keep the lock held through completion of the
final tmux write, including if the callback is canceled. On the tested Unix
path, pass the open lock descriptor explicitly to that client at spawn
and scope inheritance to that command. Wait for the tmux client to exit
before dropping the guard. The existing guard explicitly unlocks the
shared open file description on drop. An early return while the client is
alive would release its lock too. Skip duplicate writes, notifications
and timestamp changes. Batch genuine changes in one write. Compare the
last agent projection separately from sidebar-owned attention and read state.

Establish the TUI owner from the callback ancestry and the actual pane on
bind or replacement. The installed executable may appear as `antigravity`.
Validate the process instance using PID and start identity. Keep routine
callbacks free of full process-table scans. The existing bulk refresh already
collects process starts and ancestry. Use it to detect exit, then confirm the
same stale owner under the pane lock before clearing its options. A callback
from a previous owner must never overwrite the new one. A lock serializes
writes but cannot establish the order in which the TUI observed two states.
Validate the live owner after lock acquisition and test replacement and
cancellation together, including an A → B → A return to the stored value.

Start with an opt-in `agy --settings` overlay using a safely quoted receiver
path and `stack_with_default: true`. Exiting the trial and launching normally
restores the prior setup. For persistent use, document the same snippet for
users of the built-in line. For a custom formatter, compose explicitly in
the single foreground command. Deliver the original JSON to the formatter,
preserve its stdout, and keep sidebar failures silent. Outside tmux, run
only the formatter. Keep its padding and stacking preferences. A receiver
can discard its private copy of the payload after projection. Verify both
paths with the user's actual formatter. The installed 1.5.25 help confirms
that `--settings` takes inline JSON or a file. [Status line](https://antigravity.google/docs/cli/statusline/)

## Repository touchpoints

- Add the bounded parser under `src/adapter/` and dispatch a dedicated snapshot
  handler from [hook.rs](../../src/cli/hook.rs). Use the
  [DSH handler](../../src/cli/hook/dsh.rs) for projection conventions and the
  [pane lock](../../src/pane_lock.rs) for serialization.
- Extend agent identity in [types.rs](../../src/tmux/types.rs), process matching
  in [process.rs](../../src/process.rs), and bulk validation in
  [query.rs](../../src/tmux/query.rs). Register new provenance fields in the
  shared cleanup list in [options.rs](../../src/tmux/options.rs).
- Include agy in the callback-owned title paths in query and
  [refresh](../../src/state/refresh.rs). Keep stale-owner cleanup in the
  locked query path so generic [port discovery](../../src/port.rs) cannot
  clear a newly rebound pane. Reuse existing row layout, filters and status
  colors. Keep agent-specific field parsing and external commands out of rendering.
- Before implementing the new ingress, record the validated ownership and
  ordering contract in a short ADR per the [architecture map](../maintainers/architecture-map.md).

## First increment and release gates

Implement the interactive pane projection and formatter coexistence together.
Start with a regression on a private tmux socket that pauses a real write
across cancellation and pane reuse. Also kill a final client whose mutation
has already been queued. Run these cases with the project's supported tmux
on macOS and Linux. Then wire the parser and receiver through the existing
bulk query, refresh, and renderer. The trial covered real agent input and
test pane options. The following checks apply to the sidebar implementation.

| Exercise | Acceptance evidence |
| --- | --- |
| Start empty, send a message, stream a reply, return to idle | Row persists from startup. The completed reply leaves a stable idle state. No startup or duplicate unread notification. |
| Open, approve and deny a tool confirmation | The row waits while the dialog is visible and leaves waiting when it closes. Check `reviewing` separately. |
| Switch A → B → A, resume, and run a subagent | The final row matches the selected conversation and title. Background or child work cannot overwrite it. Delay one callback deliberately and check overlap and final ordering. |
| Run two TUIs in the same directory, quit or kill one, restart in the same pane | Both rows update independently. Late delivery or deferred cleanup cannot alter the replacement instance. |
| Leave four panes idle, then stream and resize | Measure callbacks, receiver time, process scans and tmux reads/writes. Compare with the overlay disabled. Identical projections cause zero writes, routine callbacks cause zero full process scans, and stable changes appear by the next sidebar refresh after delivery. |
| Return malformed or oversized input, omit optional fields, use a custom status line, launch outside tmux | Invalid input cannot corrupt a row. Existing custom settings and TUI display survive. No tmux work outside tmux. |

If stable selection or approval changes never reach the callback, or delayed
callbacks can revert a selection and the receiver cannot distinguish their
order, do not ship that behavior as reliable. Capture the smallest reproducer
and reconsider only the affected signal. A second transport, continuous poller
or unread-reply heuristic requires separate evidence.

Replay sanitized fixtures for the observed cases and sparse or unfamiliar
payloads. Run isolated real-tmux lifecycle and refresh tests, add the
required inline UI snapshots, and run `./scripts/verify.sh full`. A final
live smoke should compare actual sidebar rows with the signed-in TUI.
