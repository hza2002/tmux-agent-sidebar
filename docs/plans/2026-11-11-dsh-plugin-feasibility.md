# dsh pure-plugin feasibility correction

Date: 2026-11-11. Status: source investigation, composed-host tests and an
isolated real-TUI diagnostic plugin. No production sidebar integration.

This corrects the earlier assertion that a TUI patch is necessarily required.
The [current plan](2026-11-11-dsh-integration-plan.md) has now been rewritten
around the pure-plugin recommendation. Earlier sections below preserve research
history; the final runtime-verification section records the latest evidence. Absence of one convenient snapshot API
does not establish that the available events cannot support an integration.

## Result

Keep a pure plugin as the preferred direction. Existing TUI events can identify
the selected session at an input decision and after a successful switch. Core
events can then be filtered by that identity. This is materially more capable
than observing global agent creation alone.

It is not yet evidence that an unmodified TUI supports every guarantee in the
previous plan: immediate idle bootstrap, transparent hot attachment, exact UI
authentication waits, and atomic binding generations were overpromised.
Do not modify or fork the TUI merely to satisfy that overextended first scope.

## Verified paths

### Input identifies its originating session

Installed `dsh-adapter/channel/input-delivery.js` passes `sessionId` and `cwd`
to `tui/input` before model delivery. The source validates the originating
session before dispatch and again afterward; stale queued text is dropped.
The published [versioned source](https://github.com/ccch1mneyyy/dsh-TUI/blob/v0.19.0/src/dsh-adapter/channel/input-delivery.ts)
matches this behavior.

A plugin must use the admitted `tuiPluginHost.subscribeDecision` interface,
declare the event contract, and receive its matching intercept grant. Raw
`ctx.on('tui/input')` is not the supported path. A listener used for observation
returns `undefined` immediately and schedules transport outside the callback.
It must never alter, consume or retain the prompt text.

Limit: this is an intercept chain, not guaranteed broadcast. A preceding
handler can handle/cancel/transform the input and terminate dispatch. Receipt
identifies the session at that decision; it does not prove that a turn started.
Only the actual core turn event establishes running. Do not call this a
zero-permission read-only subscription: its required permission is stronger.

### Successful switches identify the target

Installed `channel/core/session-switch.js` emits `tui/session-switched` with
`kind`, `sessionId`, `previousSessionId` and `cwd`. Actual callers include
`background` and `agent-view`, beyond the narrow declaration union. Consumers
must use the identity fields rather than exhaustively rejecting unknown kinds.

Ran the installed `createSessionSwitch` emitter with a synthetic host, invoking
new A, background B, agent-view A, and same-ID resume A. Assertions passed:
no initial notification, exact target IDs for all four calls, expected event
name/cwd, and no generation field. No agents, sessions or model calls were
created. This tests the emitter, not real navigation or component admission.

Direct import initially failed because the profile package does not resolve
the core Cordis peer standalone. The successful test used a process-local Node
resolver to obtain `@deepseek-ai/*` peers from the installed native dsh package.
No installed files or package links were modified. A production plugin must
use normal profile composition, not this research-only resolver.

Listeners must update their binding synchronously on callback entry, before
awaiting anything. The host dispatches notifications asynchronously and the
payload has no revision/generation. A plugin's receipt counter prevents its
own queued work from applying after a newer receipt; it does not prove atomic
ordering with every other event source. Real rapid-switch fixtures remain
necessary. Same-ID switch receipts must invalidate the previous binding epoch.

### Initial discovery exists, but is not authoritative

`plugin.js` opens an editor injection endpoint for the currently bound channel,
closes the previous endpoint on session-ID change, and subscribes this binding
to channel updates. Its discovery record includes PID and session ID.

However, [the writer](https://github.com/ccch1mneyyy/dsh-TUI/blob/v0.19.0/src/dsh-adapter/inject-channel.ts)
uses best-effort whole-file read/modify/write without a cross-process lock or
atomic replacement. Concurrent TUI instances can lose records. A binding can
exist while endpoint creation or publication fails. The discovery file also
does not supply a same-ID generation. PID matching is better than cwd guessing,
but it does not repair these properties.

Therefore do not make `servers.json` a required bootstrap authority or connect
to its input socket to probe identity. No such file or socket was changed in
this investigation. Internal channel registry imports, hidden panels and
intercepting terminal output remain rejected approaches.

### Core state and TUI state remain distinct

Core `session/event` supplies turn lifecycle and approval asked/decided audit
events. The installed user-question package also exposes a session projection
for timed active/settled questions, but its declaration explicitly excludes
legacy blocking calls. A listener around a request waterfall is not automatically
a passive observer: an earlier answerer may terminate the chain.

These facts invalidate both extremes: neither "plugins see no useful state"
nor "every UI wait is available through global events" is justified. Exact
question-mode coverage and TUI-only authentication prompts need separate tests;
they must not be silently represented as fully supported.

## Recommended first scope

Prefer a pure-plugin first implementation with explicit degraded behavior:

1. Start unbound. Do not label the newest agent or only same-cwd agent as the
   selected session. Remain unbound until a supported TUI input/switch event
   establishes identity. An initial idle TUI may consequently have no sidebar
   session row yet. This is a proposed scope reduction, not an already accepted
   change to the original immediate-bootstrap requirement.
2. On an identity event, bind that session and read its available core state;
   historical records establish a baseline and never create fresh completion
   notifications. Unknown or unavailable state stays unknown.
3. Use core turn events for running/completed/final error/interruption and
   approval audit events for tool approval lifecycle. Only display question
   waits for modes whose pending/settled identity is verified. Do not advertise
   TUI authentication-modal coverage in this increment.
4. Filter all events by selected identity and explicit descendant relationships.
   Keep the previous plan's parked-session isolation, per-pane ownership,
   token-checked cleanup, and short-process snapshot transport.
5. Missing grants, unsupported event contract or missed bootstrap must degrade
   to unavailable observation, not guessed state. Plugin installation requires
   a normal TUI restart; seamless attachment to already-running work is outside
   this first scope.

Before calling this implementation-ready, run a disposable composed-plugin
test for admission/grants, listener installation order, command-line initial
input, real new/resume/rapid A/B/A navigation, and approval/question resolution.
The synthetic emitter test is not a substitute. No such integration was
installed as part of this research.

A small TUI observation API remains an optional solution if immediate initial
binding and complete UI attention fidelity are required. It is not the default
prerequisite. Do not maintain a patched TUI until the product benefit of those
additional guarantees justifies that maintenance cost.

## Best-practice survey

Reviewed on 2026-11-11. The TUI sources below are pinned to 0.19.0; external
plugin examples use their current default branches and are design references,
not validated compatibility dependencies. No surveyed implementation establishes
the complete selected-session tmux contract on behalf of an external plugin.

| Source inspected | Transferable practice | Boundary |
| --- | --- | --- |
| [Harness extension cookbook](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/cookbook/extension-cookbook.md) | Ordinary Cordis plugins consume lifecycle events; immutable result observation is distinct from policy waterfalls | A generic harness extension does not identify the selected TUI session |
| [TUI ecosystem template](https://github.com/dsh-tui-ecosystem/plugin-template/blob/main/src/index.ts) | Consume session events with per-session state; treat optional host services as optional | Its optional prompt-slot integration is not evidence that our installed TUI exposes that service |
| [PeterBon/dsh-hooks implementation](https://github.com/PeterBon/dsh-hooks/blob/main/src/index.ts) | Normalize durable events, keep session/turn bookkeeping separate, dispose resources | Observes the session firehose, not the selected TUI binding |
| [PeterBon/dsh-hooks runner](https://github.com/PeterBon/dsh-hooks/blob/main/src/runner.ts) | Bound concurrent commands, execution time, retry delay and diagnostic capture; clean up children | Its general command runner is broader than our fixed Rust receiver; no need to install it as another layer |
| [TUI Herdr integration](https://github.com/ccch1mneyyy/dsh-TUI/blob/v0.19.0/src/herdr.ts) | Derive pane status from a channel and blocking stores; deduplicate asynchronous reports; release on disposal | Host-integrated code receives objects that external plugins are not automatically given |
| [DSH Notifications host entry](https://github.com/AlonDan/dsh-notifications/blob/main/src/index.ts) and [package](https://github.com/AlonDan/dsh-notifications/blob/main/package.json) | Check execution surface before treating a notification plugin as a precedent | The host entry publishes settings; observation lives in the Web client. This is not a TUI observer solution |

The TUI's [versioned admission guide](https://github.com/ccch1mneyyy/dsh-TUI/blob/v0.19.0/tui-profile/docs/plugin-admission-and-development.md)
requires lifecycle cleanup, defaulted configuration and optional-service probing.
Its [seam reference](https://github.com/ccch1mneyyy/dsh-TUI/blob/v0.19.0/docs/plugins.en.md)
classifies decision events as experimental. Follow the public admission path
and pin tested compatibility; a types-only export or internal port is not a
promise of a runtime plugin capability. The guide's working-activity reference
points at an [archived repository](https://github.com/ccch1mneyyy/dsh-working-activity),
so do not install a package solely because that guide calls it a reference.

One useful scoping warning from PeterBon's implementation: runtime
`agents.isOwnedBy` is not necessarily the durable parent/child relationship;
the subagent manager may be the runtime owner. Its implementation consults
`subagents.listDescendants`, then checks live agent status. For our sidebar,
durable ancestry alone is still insufficient to count old, separately resumed
children as current work. Require live execution association as well; unknown
association must not change the parent's status.

### Recommendation from the survey

Adopt the native plugin lifecycle and bounded command sender. Keep three
responsibilities explicit inside the plugin: TUI selection binding, per-session
core-state projection, and asynchronous reporting. They need no new service or
extra installed hooks framework. Do not change model prompts or session logs to
support sidebar observation.

Do not promote "first input binds the row" to a community best practice: it is
our proposed degraded behavior for a missing bootstrap contract. Likewise,
the surveyed projects provide no proof that initial active-session discovery
is impossible. The remaining acceptance work is a composed-plugin test of the
actual public event/admission path, with startup, switching and pending asks;
neither another wrapper nor a TUI fork should precede that evidence.


## Isolated composed-host and real-TUI verification

This section supersedes the earlier statement that no composed-plugin test had
been performed. Research artifacts are in the temporary directory
`/var/folders/vw/b1t4_ycn6rxdjyjt_4wjdwd80000gn/T/dsh-plugin-research-wmkj0seg`:
`probe.mjs`, `observer/`, `launch.py`, `resolve-peers.mjs`, and `events.jsonl`.
These are diagnostic fixtures, not production plugin scaffolding.

### Isolation and dependency qualification

Used a temporary HOME, USERPROFILE, DSH_HOME, profile and workspace; removed
TMUX/TMUX_PANE and credential-bearing API-key/auth-token environment entries.
No user credential files were copied. Installed code was reused read-only.
All test TUI processes were exited normally; no live sidebar was restarted.

The initial temporary profile failed because peer packages were resolved from
inconsistent installation locations. The successful runs used a process-local
Node resolver to select the installed native dsh package's `@deepseek-ai/*`
cohort consistently. No installed source or package links were changed. This
qualifies the result: the actual TUI/plugin contract ran, but production setup
must verify normal peer resolution without relying on the research resolver.
The test is not a claim that the user's ordinary launcher is broken.

### Observations

| Probe | Result | What it proves |
| --- | --- | --- |
| Real Cordis host, admitted test component, actual dispatch functions | Passed input grant, switch receipts including A/B/A/same-ID, and disposal assertions | Host mediation works; dispatch inputs here were synthetic |
| Temporary profile with package-root manifest and normal admission loader | Plugin loaded and subscribed in a real TUI | An external plugin can use the mediated path without a TUI patch |
| Fresh TUI boot | Observer registered before core session-created/agent-created; no initial session-switched receipt | Startup events are observable, but creation alone does not prove selection |
| Actual `/new` interaction | New core session events followed by session-switched with exact old/new IDs | Selection changes reach the external plugin |
| Actual typed diagnostic input | Input callback received the displayed session ID | First-input binding path works through real UI delivery |
| Approval requested outside an open turn | Rejected locally before audit publication | Approval fixture must respect the real turn contract |
| Synthetic turn boundaries enclosing a real approval service request | UI displayed approval; Esc yielded asked, decided(rejected), then turn/end | Core audit events can observe real TUI approval settlement |
| Real question service request with a prepended pass-through listener | UI displayed question; listener observed request and settlement; answer returned | Legacy blocking question observation can work without taking over the answerer |
| Normal exit | Plugin disposer recorded | Normal teardown reached the diagnostic plugin |

Diagnostic input was deliberately consumed by the test plugin to prevent any
model request; production input observation must return no decision. Approval
and question requests were fabricated locally, no real tool executed. Approval
turn boundaries were appended only to disposable test sessions. This validates
service/UI observation, not model-loop completion or live tool integration.

The question listener used the public Cordis request waterfall with
`prepend: true`, invoked `next()` exactly once, returned its original answer,
and recorded settlement in `finally`. Production bookkeeping must be contained
so a reporting error cannot replace the answer or exception. It must never race
a timeout against `next()`, cancel the caller, or resolve a question itself.
This is a pass-through wrapper, not a strictly observational broadcast API.
Competing prepended answerers and timed/continued question modes remain explicit
compatibility tests; do not promise coverage of every third-party answerer.

The composed-host fixture initially attempted subscription from inside its test
activation callback and was rejected as not live; registration after activation
passed. The real profile probe registered through a bounded delayed probe after
admission and succeeded. This is evidence for readiness-aware registration, not
a recommendation to use arbitrary sleep as a production lifecycle contract.

### Final recommendation

Use a pure external Cordis plugin; separate process ownership, selected-session
binding, per-session projection and asynchronous reporting. Register before
normal user work, publish an unbound process snapshot, and reconcile sessions
only when public TUI selection evidence is available. Existing sidebar
`PaneStatus::Unknown` can represent this honestly: show dsh with no session
identity and no attention/completion claims, rather than hiding the process or
pretending it is idle. Input/switch receipts establish binding. Mere session
creation is not a selection signal even though it was observable in the probe.

Retain the snapshot-to-short-Rust-command transport and existing tmux state
pipeline. Use core turn and approval events, plus a narrowly scoped pass-through
wrapper for legacy question lifecycle. Keep login-modal state out of the first
increment. No TUI fork, hidden panel, terminal capture, discovery-file polling,
additional hooks framework or new daemon is recommended.

Remaining release acceptance includes normal package installation without the
test resolver, real resume/rewind and rapid switching, multiple panes, timed
questions, child execution scoping, crash cleanup and model-driven turn outcomes.
A `/resume <id>` attempt in this version opened the supervisor; it did not
establish a successful historical resume and is not counted as a passed test.
These are concrete acceptance cases, not evidence that the basic plugin path
is unavailable. The prior full-fidelity TUI-patch design remains withdrawn.

## Implementation validation (2026-11-11)

The implemented package is `integrations/dsh`, maintained with the sidebar.
The supported installation registers its absolute entry in the normal Cordis
profile patch; no npm dependency install or research resolver is needed. The
setup command preserves unrelated profile/grant content and leaves the pinned
Node launcher intact.

A disposable HOME/profile, copied installed TUI dependencies, normal dsh-TUI
launcher, private tmux socket and no credentials were used for the real-TUI
smoke. The production observer loaded and reported Unknown, `/new` selected the
correct session, real approval UI rejection cleared the wait, real question UI
answering passed through unchanged, and synthetic turn completion/failure
produced response-ready/Error. A separate test-only interceptor consumed fixture
input before model execution. No provider request was made. That fixture included a companion plugin and did not establish standalone
admission compatibility; the follow-up below supersedes that conclusion.
Direct native CLI `dsh --profile dsh-tui` boot did not supply the same activation
context; it is explicitly unsupported. Symlinking the entire profile dependency
tree also invalidated the native resolver's path boundary; copying the disposable
profile removed that test-artifact failure without runtime patches.

Automated coverage includes schema rejection, owner/PID-start/activation checks,
stale revision/binding/release rejection, receiver-owned acknowledgement and
question overlays, rapid A/B/A and same-ID switching, late/failed/bounded baseline
reads, child/parked isolation, exact question result/error passthrough, bounded
sender retries/timeouts, install preservation/removal, and two separate real tmux
servers with the same pane id. The real-tmux fixture also checks literal pipe and
trailing-semicolon titles, pane reuse and crash cleanup. It found and drove a fix
for tmux's argv-level trailing-semicolon parsing.

A manual load test used eight isolated producer panes. Each sent 100 unchanged
updates over one second, then 30 semantic updates at 10 Hz. After optimizing the
receiver to read only process identity and combine tmux reads, results were:

| Metric | Result |
| --- | --- |
| Reports caused by unchanged updates | 0 |
| Peak in-flight + pending queue per producer | 2 |
| Total reports, excluding final releases | 248 (8 initial + 240 changes) |
| Change-to-successful-hook-exit p95 / max | 156 / 174 ms |
| Aggregate receiver user / system CPU | approximately 2.48 / 4.99 seconds |
| Aggregate producer Node CPU | approximately 375 ms |

The receiver timings include its waited-on child processes, measured with
`/usr/bin/time -p` at coarse 10 ms precision. The timing wrapper itself adds a
process, so round-trip latency is a conservative upper bound for pane writes.
This deliberately extreme 80 semantic changes/second load consumes significant
CPU; it is not a claim of optimality. Normal unchanged/token events start no
reporters. The earlier unoptimized run was 335 ms p95 and consumed approximately
12.75 aggregate receiver CPU seconds for 136 coalesced reports.

The full repository verifier passed, including existing agents, isolated sidebar
lifecycle, Codex routing, dsh tmux tests, strict Clippy, formatting and release
build. The independent-fork release-policy test was aligned with the already
approved removal of automatic upstream-sync releases. No commit/tag/publication
was performed. Actual provider-driven retry/final-failure behavior, untouched
initial resume selection, timed questions and arbitrary third-party answerer
coexistence are not claimed verified; see `docs/dsh-integration.md` for boundaries.

### Follow-up: port-refresh liveness regression

The first live-use report exposed a second liveness classifier that the original
query-only integration test did not execute. `port::scan_session_process_snapshot`
matched the agent label against executable names. A valid dsh owner runs under
Node, so the ten-second port refresh marked it dead and
`AppState::clear_dead_agent_metadata` erased the row while leaving dsh provenance.
The live owner was still present; the remaining options matched this cleanup path.

The regression fixture now executes `AppState::refresh` with a real listening
socket, ensuring the port scan actually runs. It failed on the original code
(`port refresh must retain the query-validated Node-owned dsh pane`) before the
fix. The port scan now retains dsh panes already validated by the query's
PID/start/ancestry contract. Dead-owner cleanup remains in that query. The other
name-based call site is restricted to Codex/OpenCode and does not classify dsh.

The same regression passed after the fix. A real sidebar TUI on a private tmux
server also retained and rendered the dsh row through initial → first-running
snapshots and twelve seconds of refresh, crossing the ten-second port sweep.
The test still verifies that actual owner termination removes the pane.

## Follow-up: standalone component admission

A live standalone installation stayed Unknown with binding zero after input.
An isolated reproduction found that static `inject = ['tuiPluginHost']` caused
component admission to reject the calling activation, so selection subscriptions
never registered. Removing that declaration allowed public host lookup and
subscription after admission. Normal first input contains its session ID; no
`/new` prerequisite or fallback session discovery is needed.

`tests/dsh_tui_smoke.py` exercises the normal launcher with only the observer, a
copied dependency tree, a fresh HOME and a private tmux socket. No account config
or credentials are copied. Its normal first input must bind and reach a real
credentialless turn error. Successful completion and Running are covered by
semantic-event fixtures; this smoke does not claim a successful provider call.
Restart after host-service replacement; automatic reload is not supported.

The standalone smoke was run red/green against the declaration change: before
the fix, the TUI completed its credentialless turn while the pane stayed at
revision 1, binding 0 and Unknown; after removal, binding 1 and the real turn
error/completion identity were observed. The full verifier, release build and
fork-delta inspection also completed. No installed TUI files were patched.
