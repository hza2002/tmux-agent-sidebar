# dsh Integration Reference

Status: research reference. This document records facts and candidate designs.
It is not a runtime contract and does not commit the fork to an implementation.

For subsequent investigation, read the
[pure-plugin feasibility correction](2026-11-11-dsh-plugin-feasibility.md).
The [current integration plan](2026-11-11-dsh-integration-plan.md) recommends a
pure plugin and supersedes the earlier mandatory-TUI-patch proposal. See the
[observer guide](../dsh-integration.md) for the implemented integration.

Date: 2026-11-11

Audience: an integration-design agent evaluating how `tmux-agent-sidebar`
should observe and render DeepSeek Harness (`dsh`) sessions.

Versions observed while writing this reference:

| Component | Version / form |
| --- | --- |
| `@deepseek-ai/dsh` | `0.2.2-rc.1`; Node `>=24.9.0`; developer preview |
| `@deepseek-harness-tui/dsh-tui` | `0.19.0`; public beta; profile `dsh-tui` |
| dsh-TUI portable package | `dsh-tui-standalone-darwin-arm64.tar.gz`, 596,361,190 bytes; one 639,144,796-byte `dsh-tui` executable |
| Official Desktop | Electron shell around the complete dsh Web application |
| Sidebar checkout | `main` at the time of writing; see repository history |

Treat dsh event names and semantics as preview APIs. Re-verify against the
installed dsh version before implementing.

---

## 1. Summary

`dsh` is not a Claude Code clone with a different API. Its first principles are:

1. **Everything is a plugin.** The Web UI, TUI, tools, model adapters, session
   persistence, policy, and agent loop are Cordis plugins.
2. **The session log is the truth.** `session/event` is an append-only,
   replayable, sequence-addressed event stream. `agent/*` events are live
   coordination signals, not durable facts.
3. **Waterfalls are control seams.** `agent/pre-step`, `tools/pre-execute`,
   `tools/post-execute`, `approval/request`, and `user-questions/request` can
   intercept or rewrite behavior. Emit/serial/parallel events are observation.

The sidebar's current integration model is hook-first: each agent writes tmux
pane options from lifecycle hooks, and the Rust adapter normalizes the hook
payload into `AgentEvent`. That model works well for Claude Code, Codex, and
Kimi because those harnesses expose hook catalogs. For dsh, the hook surface is
a compatibility layer; the native event surface is much larger.

Recommended direction:

- Use a **thin native dsh observer plugin** as the event source.
- Define a **dsh-native session projection** (`DshSessionState`) in the sidebar
  instead of forcing dsh into the 14 Claude Code hook events.
- Use the existing pane-option pipeline and UI for the first increment; extend
  the UI only for dsh capabilities that the current row model cannot express.
- Use CC-compatible hook bridges only for a short proof of concept.

The first increment should target Codex-level sidebar behavior. A full
dsh-native experience (turn/step, tool timeline, approval inbox, subagent tree,
goals, jobs, context/compaction, usage) is a larger but well-supported design.

---

## 2. What dsh is

### 2.1 Composition model

A running dsh is a Cordis plugin tree composed from a profile:

```text
dsh-base
  ├─ agent loop, model adapters, tools, session store, persistence
  ├─ approval policy, sandbox, settings, credentials
  └─ UI bundle
       ├─ web      -> dsh-web-app, local HTTP/WS Host (default port 3080)
       ├─ desktop  -> Electron shell around the complete Web app
       └─ dsh-tui  -> terminal UI bundle (community; not official dsh core)
```

- Profiles are named compositions under `$DSH_HOME/profiles/<name>`.
- Bundles are distributable Cordis config rows plus the code they mount.
- Profiles are separate for executable packages/plugin activation, while
  supported product data is shared under `$DSH_HOME`.

### 2.2 Official interfaces vs community TUI

- Official dsh ships `web`, `headless`, `sdk`, `sdk-minimal`, and `acp`
  profiles. It does **not** ship a TUI profile.
- The official Desktop is an Electron shell around the complete dsh Web
  application. It is not a TUI and does not include the community TUI.
- The community TUI ecosystem mounts an alternative UI bundle over the same
  `dsh-base`. The recommended one is `ccch1mneyyy/dsh-TUI`
  (`@deepseek-harness-tui/dsh-tui`). Other implementations use pi-tui,
  OpenTUI/Solid, or custom ANSI renderers.
- `dsh-tui` is a UI sibling of Web, not a wrapper around Web. It consumes dsh
  public exports and has no core patches.
- `dsh-tui` can also use Claude (Agent SDK) and Codex (`codex app-server`) as
  experimental backends. One process runs one backend; `/kernel` switches by
  restarting.

### 2.3 Installation without npm

- Official dsh has no standalone CLI binary. The documented paths are npm/npx
  or a source build.
- The official Desktop app ships a bundled `dsh` CLI and bundled pnpm under
  `resources/runtime/cli/bin/dsh`. It can manage ordinary profiles/plugins while
  Desktop is closed, but it cannot boot the `desktop` profile.
- The community dsh-TUI publishes portable release archives. For macOS arm64,
  `dsh-tui-standalone-darwin-arm64.tar.gz` extracts to a single `dsh-tui`
  executable and needs no npm/Node. Verify `SHA256SUMS`; the artifact is a
  community, unsigned build.
- Plugin installation still goes through the dsh profile manager (pnpm). A
  local plugin directory/copy plus a `cordis.patch.yml` row avoids publishing to
  npm, but not the profile package-manager mechanism.

### 2.4 State ownership and concurrency

- Desktop acquires a process-lifetime single-instance lock and exclusively owns
  `$DSH_HOME/profiles/desktop` plus its package-manager state.
- Desktop and CLI share sessions, settings, credentials, workspaces, and
  storage under `$DSH_HOME`; they never share executable packages, plugin
  activation, lockfiles, or `node_modules`.
- The JSONL session backend allows **one live writer per session**. A kernel
  lock (`flock(2)` on `session.lock`; a named semaphore on Windows) excludes
  every other process. A second writer fails/refuses; it does not interleave
  the append-only log.
- The TUI can run several processes on one machine. `~/.dsh-tui/session-mounts.json`
  is a TUI-to-TUI mount ledger; it is not a global cross-frontend lock. The
  Desktop/Web hosts do not participate in that ledger.
- `~/.dsh/sessions/` is the shared JSONL root for the profile TUI and Web.
  Direct `cordis.yml` TUI runs use `~/.dsh-tui/sessions/`.

### 2.5 Relevant dsh versions and compatibility

- dsh is a developer preview and explicitly warns about breaking changes.
- dsh-TUI v0.19.0 validates against dsh `0.2.2-rc.1`; older validation lines
  remain in its peer range.
- The session format is versioned. Different dsh versions may write formats an
  older build cannot read. Pin the dsh version used for integration testing.

---

## 3. dsh event surface

dsh has three event planes. Do not collapse them into one list.

### 3.1 Plane A: durable session events (`session/event`)

The append-only session log. Events have sequence numbers, are lossless JSON,
and are replayable/forkable. This is the source of truth for transcript,
usage, title, cwd, workspace changes, approvals, goals, jobs, and session
metadata.

Core turn/transcript events:

| Event | Meaning |
| --- | --- |
| `turn/start` | Opens a turn before input is claimed or pre-step runs. |
| `turn/end` | Closes a turn with a `TurnEndReason` (completed, error, aborted, blocked, max-tokens, interrupted, forked, etc.). |
| `step/start` | Opens one model call plus its tool executions. |
| `step/end` | Closes the step. |
| `user/message` | User-role message on the model-visible surface; source distinguishes human prompt, injected context, goal continuation, etc. |
| `developer/message` | Incremental agent-session change admitted at a turn/step. |
| `system/message` | Rendered system prompt on the model-visible surface. |
| `assistant/message` | Assembled assistant message; carries `usage` when reported, plus the compact timed stream. |
| `assistant/attempt` | A model attempt that committed no surface message (failed, retried, cancelled, stream error). |
| `tool/call` | Model requested a tool call; `callId`, `name`, raw `arguments`. |
| `tool/result` | Model-facing tool result; optional `error` identity and tool-private `meta`. |
| `request/header` | Full request header snapshot for the next request. |
| `request/context` | Route metadata for the next request. |
| `session/end-seed` | Separates inherited/restored history from later live work. |

Plugin-owned durable events relevant to a sidebar:

| Domain | Events |
| --- | --- |
| Approvals / permissions | `approval/asked`, `approval/decided`, `approval/policy`, `permission/preset` |
| Modes | `plan/mode`, `sandbox/mode`, `model/selection` |
| Compaction | `compaction/start`, `compaction/end`, `compaction/prune`, `compaction/summary` |
| Retry | `llm/retry`, `llm/retry-started` |
| Goals / todos | `goal/change`, `todo/write` |
| Jobs | `job/registered`, `job/settled` |
| Session metadata | `session/title`, `session/title-llm-request` |
| Subagents | `subagent/catalog`, `subagent/descriptor`, `subagent/model-selection-policy` |
| Teams | `team/member`, `team/mode`, `team/task`, `team/message/queued`, `team/message/delivered` |
| Workflows | `tool-workflow/run-start`, `tool-workflow/run-end`, `tool-workflow/agent-start`, `tool-workflow/agent-end` |
| PTC | `tool/ptc-dispatch`, `tool/ptc-dispatch-start` |
| Workspace / cwd | `working-directory/change`, `workspace/changes`, `deliverables/presented`, `image/offload` |
| Commands / hooks | `command/run`, `command/done`, `hook/invoked`, `hook/result` |
| Queue | `agent/inbox/spliced` |
| Feedback / schedule | `feedback/message-put`, `feedback/message-delete`, `feedback/record`, `schedule/change` |
| Account / web | `session-log-deepseek/delivery-accepted`, `web/deepseek-search-llm-request` |

The authoritative map is
`packages/core/session/src/types.ts` (`SessionEventMap`). The persistence
catalog lists every persisted event type with a schema hash.

### 3.2 Plane B: live Cordis event bus

Ephemeral coordination events. Modes matter:

- `emit`: fire-and-forget observation.
- `serial`: ordered listeners; may participate in a terminal decision.
- `parallel`: parallel listeners; no single decision.
- `waterfall`: interception/rewrite; the listener can change behavior.

Agent lifecycle and control:

| Event | Mode | Use |
| --- | --- | --- |
| `agent/created` | serial | Agent published; initialize observers. |
| `agent/disposed` | emit | Agent leaves the registry. |
| `agent/status` | emit | Live status transition. |
| `agent/assistant-stream` | emit | Transient assistant stream chunks. |
| `agent/error` | emit | Agent-loop error. |
| `agent/inbox/inserted` | emit | A message entered the queue. |
| `agent/inbox/claimed` | emit | A queued message was claimed. |
| `agent/inbox/discarded` | emit | A queued message was discarded. |
| `agent/pre-step` | waterfall | Before a step; can inject/replace context. |
| `agent/request` | waterfall | Model request seam. |
| `agent/request-error` | waterfall | Request error; retry/compaction can participate. |
| `agent/turn-stopping` | serial | Terminal checkpoint before a turn stops; can continue. |
| `agent-preset/selected` | emit | Active agent preset changed. |

Tools and filesystem:

| Event | Mode | Use |
| --- | --- | --- |
| `tools/pre-execute` | waterfall | Before a tool call; hooks/permission/sandbox. |
| `tools/execute` | waterfall | Around tool dispatch; timeout/retry/metrics. |
| `tools/post-execute` | waterfall | After a tool call; accept/block/replace/add context. |
| `tools/result` | emit | Frozen authoritative tool outcome. |
| `tools/change` | emit | Tool registry changed. |
| `tools/ptc-dispatch-log` | waterfall | PTC transport logging. |
| `fs/write-intent` | waterfall | Before a filesystem write. |
| `fs/edit-intent` | waterfall | Before a filesystem edit. |
| `fs/delete-intent` | waterfall | Before a filesystem delete. |
| `fs/observed` | emit | Filesystem observation. |

Approvals and questions:

| Event | Mode | Use |
| --- | --- | --- |
| `approval/request` | waterfall | A tool call requests user approval. |
| `user-questions/request` | waterfall | The agent asks the user a question. |

Subagents, teams, workflows:

| Event | Mode | Use |
| --- | --- | --- |
| `subagent/start` | emit | Child agent starts. |
| `subagent/end` | emit | Child agent ends. |
| `subagent/provider-added` | emit | Subagent provider registration. |
| `subagent/provider-removed` | emit | Subagent provider removal. |
| `workflow/start` | emit | Workflow run starts. |
| `workflow/phase` | emit | Workflow phase changes. |
| `workflow/log` | emit | Workflow log entry. |
| `workflow/agent-start` | emit | Workflow child agent starts. |
| `workflow/agent-end` | emit | Workflow child agent ends. |
| `workflow/end` | emit | Workflow run ends. |

Goals, context, model:

| Event | Mode | Use |
| --- | --- | --- |
| `goal/changed` | emit | Goal lifecycle change. |
| `goal/activation-changed` | emit | Goal activation change. |
| `compaction/summary-error` | waterfall | Compaction summary error. |
| `llm/stream` | waterfall | Model stream seam. |
| `llm/models-updated` | emit | Model catalog changed. |
| `llm/adapters-updated` | emit | Adapter catalog changed. |

Sessions, API, settings, environment:

| Event | Mode | Use |
| --- | --- | --- |
| `session/created` | emit | Session published. |
| `session/disposed` | emit | Session removed. |
| `session/event` | emit | Durable session event feed. |
| `session/flush` | parallel | Session flush. |
| `api-session/added` / `removed` / `status` / `activity` / `error` | emit | Web/API session controller events. |
| `settings/document-updated` | emit | Settings document changed. |
| `app-boot/config-reload` | emit | Profile config reload. |
| `commands/change` | emit | Command registry changed. |
| `skills/change` | emit | Skill registry changed. |
| `plugin-manager/*` | emit/parallel | Plugin operations and state. |
| `plugin-market/changed` | emit | Marketplace state. |
| `mcp-manager/status` | parallel | MCP manager status. |
| `permission-presets/catalog-changed` | emit | Permission preset catalog changed. |
| `theme/change` | emit | UI theme changed. |
| `locale/change` | emit | Locale changed. |
| `slots/changed` | emit | UI render slots changed. |
| `webserver/index-inject` | emit | Web index injection. |
| `connection/request` / `connection/reset` | waterfall/emit | Client connection lifecycle. |

Credentials, account, telemetry, schedule:

| Event | Mode | Use |
| --- | --- | --- |
| `credentials/record-updated` | emit | Credential record changed. |
| `credentials/reference-updated` | emit | Credential reference changed. |
| `deepseek-account/model-sign-in-required` | emit | Sign-in required. |
| `deepseek-account/session-expired` | emit | Account session expired. |
| `deepseek-account/signed-out` | emit | Account signed out. |
| `authorization/settled` | emit | Authorization settled. |
| `session-telemetry/record` | waterfall | Telemetry record. |
| `feedback/committed` | parallel | Feedback committed. |
| `schedule/changed` | emit | Schedule changed. |
| `schedule/resolve-agent` | waterfall | Schedule agent resolution. |
| `forge/providers-changed` | parallel | Forge providers changed. |
| `web/providers-changed` | emit | Web providers changed. |

Cordis-internal events (`internal/config`, `internal/dispatch`,
`internal/plugin`, `internal/service`, `internal/status`,
`loader/volatile-update`, `hmr/change`, `hmr/reload`,
`cordis/dynamic-*`, `cordis/inspect-*`, `cordis/request-run*`) are not agent
semantics and are not a sidebar integration surface.

### 3.3 Plane C: dsh-TUI events

These are TUI-layer, not dsh-core:

- `tui/session-switch` (veto) and `tui/session-switched` (notice).
- `tui/input` decision seam.
- Panel/status/theme contribution seams (`ctx.tuiPanels`, `ctx.tuiStatus`,
  `ctx.tuiThemes`) and the `workingActivity` session projection.

Use these only if the sidebar integrates at the dsh-TUI layer. A dsh-core
observer plugin sees the underlying agent events instead.

### 3.4 Choosing a plane

| Need | Use |
| --- | --- |
| Rebuild state after restart, replay, usage, title, cwd, goals, jobs | Durable `session/event` |
| Live status, active tools, approvals, questions, subagents | Live bus |
| Intercept/approve/steer | Waterfall seams |
| Active vs parked session in dsh-TUI | TUI events |
| Historical spend | Persisted session events / session stats, not live deltas |

---

## 4. Sidebar current integration model

### 4.1 Pipeline

```text
Agent hook JSON
  -> adapter::{claude,codex,kimi,opencode}
  -> AgentEvent / AgentEventKind
  -> cli::hook handlers
  -> tmux @pane_* options + activity logs
  -> tmux::query_sessions
  -> AppState::refresh
  -> group/filter/layout
  -> ui::draw
```

The adapter boundary is explicit; handlers do not parse raw agent JSON. See
`docs/maintainers/architecture-map.md`.

### 4.2 The 14 Claude hooks and their actual effects

`hooks/hooks.json` and `ClaudeAdapter::HOOK_REGISTRATIONS` each define 14
events. They are not all equal:

| Event | Actual sidebar effect |
| --- | --- |
| `SessionStart` | Identity anchor: writes `@pane_agent`, `@pane_cwd`, `@pane_session_id`, permission mode, worktree metadata; clears run state; sets idle/background; sets resume/compact wait reason. |
| `SessionEnd` | Teardown: clears pane metadata/activity log; defers under live subagents; notifies on logout/bypass-permissions-disabled. |
| `UserPromptSubmit` | Sets running, prompt text, turn id, started-at; clears attention/wait reason. |
| `Notification` | Sets waiting + attention for actionable wait reasons (`permission_prompt`, `permission_denied`, `elicitation_dialog`, `idle_prompt`); `meta_only` only updates metadata; sends desktop notification for actionable waits. |
| `Stop` | Sets waiting/response-ready, last message, completion stamp; reconciles background tasks only for the Claude agent; sends completion notification unless `TaskCompleted` already did. |
| `StopFailure` | Sets error status + failure notification; clears started-at. |
| `PermissionDenied` | Sets waiting + attention notification. |
| `CwdChanged` | Updates cwd/session/worktree metadata only; no status change. |
| `SubagentStart` | Appends `agent_type:agent_id` to `@pane_subagents`; idle becomes background. |
| `SubagentStop` | Removes subagent; records stopped; drains pending teardowns; settles background. |
| `PostToolUse` | Writes an activity-log entry; detects background bash; may set running; updates plan-mode badge; extracts tool label. |
| `TaskCreated` | **No-op** in dispatch (`AgentEvent::TaskCreated { .. } => 0`). |
| `TaskCompleted` | Sets attention + sends TaskCompleted desktop notification; suppresses duplicate Stop notification. |
| `TeammateIdle` | Sets `wait_reason=teammate_idle:<name>[:reason]` + attention; does not change status. |

`SessionTitle` exists as an `AgentEvent` and updates `@pane_name`, but only the
OpenCode adapter emits it. Claude's 14 hooks do not include it.

### 4.3 Agent-specific branches that matter for dsh

| Location | Behavior | Implication for dsh |
| --- | --- | --- |
| `src/tmux/query.rs:525` | Permission mode is read only when `agent == AgentType::Claude`. | dsh permission presets will not render as a badge unless this is extended. |
| `src/cli/hook/handlers/run.rs` (`on_stop`) | Background task reconciliation only when `ctx.agent == "claude"`; other agents unset subagents. | dsh jobs/subagents need the Claude-like branch or a capability flag. |
| `src/cli/hook.rs` (`claude_parent_event_allowed`) | Claude-specific parent/child identity filter. | dsh child sessions sharing a pane need equivalent filtering, either in the plugin or the sidebar. |
| `src/tmux/query.rs` (`AgentType::from_label` caller) | Unknown `@pane_agent` labels are ignored. | A dsh pane is invisible until `AgentType::Dsh` exists. |
| `src/usage.rs:503` | Usage roots are `~/.codex/sessions`, `~/.codex/archived_sessions`, `~/.claude/projects`. | dsh usage under `~/.dsh/sessions` is not counted; a zstd JSONL parser or plugin usage emitter is required. |

### 4.4 Existing agent coverage (for comparison)

| Agent | Hook registrations | Notes |
| --- | --- | --- |
| Claude | 14 (`src/adapter/claude/mod.rs:95`) | Richest set: session end, notification, permission denied, cwd, subagents, tasks, teammates. |
| Codex | 5 (`src/adapter/codex.rs:53`) | Session start, prompt, stop, permission request, post-tool; process polling handles cleanup. |
| Kimi | 14 (`src/adapter/kimi.rs:59`) | Includes interrupt, stop failure, tool failure, permission result, task started. |
| OpenCode | Plugin bridge | Emits session title and other events through its own bridge. |

This matters: Codex demonstrates that a small event set plus polling can still
produce a complete sidebar row. A dsh first increment does not need all 14.

---

## 5. Mapping dsh to the current sidebar

### 5.1 Event-by-event

| Sidebar event | dsh source | Fit | Notes |
| --- | --- | --- | --- |
| `SessionStart` | `agent/created` / `agent/session-start` | Good | `source` (startup/resume/compact) must be synthesized; permission mode/worktree are available natively. |
| `SessionEnd` | `session/disposed` / `agent/disposed` | Good | Filter child-session disposal; do not tear down a live parent. |
| `UserPromptSubmit` | `agent/inbox/inserted` / `agent/pre-step` | Good | dsh has steer/followup and multiple steps; filter system/injected messages; define turn/step mapping. |
| `Notification` | `approval/request`, `user-questions/request` | Partial | No generic notification bus; map approval to `permission_prompt` and questions to `elicitation_dialog`. |
| `Stop` | `agent/turn-stopping` / `turn/end` completed | Good | Split `turn/end` by reason into Stop/StopFailure/Interrupt. |
| `StopFailure` | `agent/request-error` / `turn/end` error | Partial | Request errors can be retried/compacted; emit only on final failure. |
| `PermissionDenied` | `approval/decided` deny/reject | Good | Distinguish hook denial from user rejection. |
| `CwdChanged` | Durable `working-directory/change` session event; `working_directory` tool calls | Good | A native plugin can emit `cwd-changed` immediately; without it, cwd still refreshes on the next lifecycle event via `set_agent_meta`. |
| `SubagentStart` | `subagent/start` | Good | Native plugin can read real child type/preset; CC bridge only exposes `general-purpose`. |
| `SubagentStop` | `subagent/end` | Good | `transcript_path` may be absent; the current handler mainly uses `agent_id`. |
| `PostToolUse` | `tools/post-execute` / `tool/result` | Good, with work | dsh tool names and argument keys need aliases; map `isError` to ToolFailure or a failed activity entry. |
| `TaskCreated` | `goal/changed` create / `goal/change` | No effect today | Sidebar dispatch is a no-op; do not invest until the UI consumes task creation. |
| `TaskCompleted` | `goal/changed` complete / `goal/change` | Partial | Only map actual completion; subject comes from the goal, not `task_subject`. |
| `TeammateIdle` | No stable core event; agent-team status | Gap | dsh agent teams are experimental; skip or map TUI/team status. |

### 5.2 Many-to-many splits

The plugin cannot forward dsh events one-to-one. At minimum:

- `turn/end` -> `Stop` (`completed`), `StopFailure` (`error`), `Interrupt`
  (`aborted`/`interrupted`), and possibly a blocked/max-tokens state.
- `approval/request` -> `Notification` (`permission_prompt`), `PermissionRequest`
  (if the sidebar gains a dsh path), and `PermissionDenied` on the decided event.
- `tools/post-execute` -> `ActivityLog` on success, `ToolFailure` on `isError`.
- `goal/changed` -> `TaskCreated` / `TaskCompleted` only for `create` /
  `complete`; other verbs should not fire CC task events.

### 5.3 dsh-only capabilities not represented by the 14 hooks

These are the reason a native projection is worth considering:

- Turn/step progress (`turn/start`, `step/start`, `step/end`).
- Tool call lifecycle with `callId`, raw arguments, result, error, progress.
- Approval inbox (`approval/asked`, `approval/decided`) and questions
  (`user-questions/request`).
- Subagent tree (`subagent/start/end`, `subagent/descriptor`), teams
  (`team/*`), workflows (`workflow/*`).
- Goals, todos, and team tasks (`goal/change`, `todo/write`, `team/task`).
- Background jobs (`job/registered`, `job/settled`, `ctx.jobs` snapshots).
- Context pressure, compaction, retries, token usage, cache hit, cost.
- Model/effort/permission/sandbox/plan modes.
- Workspace changes, deliverables, files edited.
- Session title (`session/title`), which the sidebar can display but Claude's
  14 hooks do not provide.
- Active vs parked sessions in a dsh-TUI process (`tui/session-switched`,
  mount set).
- Usage history from the durable session log.

### 5.4 Specific differences from existing agents

1. **Turn semantics.** dsh has turn and step; Claude's sidebar model is one turn
   per prompt. `turn/end` has many reasons. The stale-event guards
   (`@pane_turn_id`, `@pane_completed_turn_id`) must be adapted carefully.
2. **Tool vocabulary.** dsh tools are not Claude/Codex names. Without aliases,
   activity labels, colors, and plan-mode detection break.
3. **Permission mode.** Only Claude panes read `@pane_permission_mode` today.
4. **Background work.** `on_stop` treats only `agent == "claude"` as having a
   background-task snapshot.
5. **Parent/child identity.** `claude_parent_event_allowed` is Claude-specific;
   dsh child sessions need equivalent protection.
6. **Multiple sessions per TUI.** dsh-TUI can park several sessions; the sidebar
   pane model is one active session. Filter by active session or use one
   session per pane.
7. **Session title.** dsh can provide it; the sidebar handler exists but is
   currently OpenCode-only.
8. **No generic notification.** dsh has approval/question waits, not Claude's
   informational notification stream. The actionable subset is still useful.

---

## 6. Integration options

### A. CC-compatible hook bridge

Use `@deepseek-ai/dsh-hooks-claude-code` or a community bridge, and point the
sidebar's hook config at `hook.sh`.

- Official bridge: 7 events (`SessionStart`, `UserPromptSubmit`, `PreToolUse`,
  `PostToolUse`, `Stop`, `SubagentStart`, `SubagentStop`). The sidebar uses 6 of
  them. It explicitly leaves 23 of 30 CC events unsupported.
- `b2ornot2b/dsh-hooks`: 33-event CC catalogue; 12/14 sidebar events fire, but
  Notification is permission-only, Task payloads differ, SubagentStart is
  generic, and it is not an npm package (build/copy install).
- `KYinCode/dsh-hooks-plugin`: 8 CC-compatible events, npm.
- `PeterBon/dsh-hooks`: npm, native dsh event names (`turn/end`,
  `tool/call/result`, `approval/asked/decided`, `session/title`, `agent/status`)
  but not CC payloads; needs a mapping shim.

Pros: fastest PoC; reuses the existing Claude parser. Cons: coverage is
incomplete; payloads are CC-shaped; reusing the Claude adapter mislabels panes
as Claude; a correct dsh label still requires a new adapter.

### B. Native observer plugin -> existing hook command

A small Cordis plugin listens to dsh events and calls
`tmux-agent-sidebar hook dsh <event>` with a normalized JSON payload.

Pros: reuses pane options, locks, and handler semantics; no new transport; easy
to sandbox; one process per low-frequency event is acceptable for lifecycle and
attention events. Cons: process spawn per event; not ideal for high-frequency
tool progress or stream deltas; the event vocabulary still needs extension.

### C. Native observer plugin -> local stream / state file

The plugin publishes a compact NDJSON stream over a Unix socket or writes atomic
JSON state files; a sidebar worker consumes it and updates pane options/UI.

Pros: handles high-frequency events without process storms; can carry richer
snapshots; keeps the plugin thin. Cons: new transport/lifecycle code; stale
state cleanup; more moving parts than B.

### D. ACP/SDK client

Use `dsh --profile acp` or the SDK JSON-RPC server. ACP supports session
create/list/resume/close, prompts, cancellation, permissions, and semantic
updates.

Pros: standard protocol; out-of-process; good for automation. Cons: ACP
intentionally omits DSH-specific presentation (plans, titles, todos, terminal
views, elicitation); not a full sidebar transport.

### E. Session log parser

Read `~/.dsh/sessions` (zstd JSONL) and derive state/history.

Pros: no plugin; good for usage/history. Cons: not real-time; parsing internals;
no pending approval/question events; zstd/schema coupling. Use only for spend
and historical views.

### Recommendation

- **PoC**: A (official bridge) for a few hours to confirm the sidebar row can
  light up. Do not ship it.
- **First implementation**: B with a dsh-native event vocabulary for lifecycle,
  tools, approval, subagent, title, and session end.
- **Full implementation**: C for high-frequency tool progress/tokens, plus a
  durable session-event consumer for usage/title/cwd/workspace.
- **Not recommended as primary**: D or E. Use E only for the spend row; use D
  only for automation/IDE integration.

---

## 7. Candidate architecture

### 7.1 Signal envelope

The plugin emits a normalized signal:

```json
{
  "session_id": "...",
  "scope": "root | subagent | team | workflow",
  "parent_session_id": "...",
  "seq": 123,
  "turn": 4,
  "step": 2,
  "kind": "status | turn | tool | approval | question | subagent | goal | job | usage | title | cwd | workspace | compaction | model | error | active",
  "payload": {}
}
```

`seq` is present for durable events and absent for live-only events. Consumers
must tolerate out-of-order live signals and duplicate delivery.

### 7.2 Sidebar projection

Maintain `DshSessionState` per session:

- identity: session id, agent/preset, model, cwd, workspace/worktree, title.
- run: turn, step, status, started_at, queued/steering.
- attention: pending approval/question, permission denied, rate limit, auth.
- tools: active calls (call_id, name, input summary, progress, output tail),
  recent results, errors.
- subagents: tree (id, type/preset, parent, depth, status, last message).
- goals/tasks: goal, todos, team tasks.
- jobs: id, kind, label, status, output.
- context: token usage, cache hit, cost, context pressure, compaction.
- changes: files edited, diff stats, deliverables.
- errors: retry attempt, error type, final failure.

Serialize the subset the current UI understands into `@pane_*` options. Keep
richer dsh-only state in memory for future UI panels.

### 7.3 Event selection per capability

| Sidebar capability | Primary events |
| --- | --- |
| Session identity/title | `agent/created`, `session/created`, `session/title`, `working-directory/change` |
| Status | `agent/status`, `turn/start`, `turn/end`, `step/start`, `step/end`, `agent/request-error`, `llm/retry` |
| Attention | `approval/request`, `approval/asked`, `approval/decided`, `user-questions/request`, `turn/end` blocked |
| Tool activity | `tool/call`, `tools/pre-execute`, `tools/post-execute`, `tool/result`, `tools/result` |
| Subagents | `subagent/start`, `subagent/end`, `subagent/descriptor` |
| Teams/workflows | `team/*`, `workflow/*`, `tool-workflow/*` |
| Goals/todos | `goal/changed`, `goal/change`, `todo/write`, `team/task` |
| Jobs | `job/registered`, `job/settled`, `ctx.jobs` snapshot |
| Context/usage | `assistant/message.usage`, `request/context`, `compaction/*`, `session-stats` |
| Model/modes | `model/selection`, `permission/preset`, `plan/mode`, `sandbox/mode` |
| Workspace changes | `working-directory/change`, `workspace/changes`, `deliverables/presented`, `fs/observed` |
| Active/parked session | `tui/session-switched`, mount set |

### 7.4 Transport and lifecycle

- Low-frequency events (session lifecycle, attention, tool start/result):
  existing hook command is acceptable.
- High-frequency events (stream deltas, progress, token updates): aggregate in
  the plugin; do not spawn a process per delta. Use a bounded local stream or
  atomic state file.
- The plugin must be fire-and-forget and never block the agent loop. Bound
  queues and drop/coalesce with counters.
- No tmux pane: skip silently.
- Plugin unload/restart: the sidebar must expire stale dsh state (or rely on
  `session/disposed` plus process polling).

### 7.5 Scoping and idempotency

- Parent vs child: do not let a subagent's cwd, permission mode, or status
  overwrite the root pane. The sidebar already has this instinct in
  `claude_parent_event_allowed`; generalize it.
- Multiple sessions per TUI: project only the active session onto the pane.
  Parked sessions can be listed separately if the UI supports it.
- Durable seq: use it for replay and deduplication.
- Live events: use `(session_id, kind, turn, step, call_id)` where available;
  ignore events older than the last completed turn.
- `turn/end` reason decides Stop vs Error vs Interrupt; do not treat every
  `turn/end` as success.

### 7.6 UI extensions worth designing

- Row: title, model, permission/plan mode, status, attention, elapsed,
  token/cost.
- Detail: current tool with live output tail; recent tool timeline.
- Subagent tree with depth and status.
- Approval/question inbox across panes.
- Goal/todo progress and team tasks.
- Background job list.
- Context/compaction pressure and cache hit.
- Workspace diff/files changed.
- Active/parked session indicator.

### 7.7 Phases

1. Observer plugin + minimal projection: `agent/status`, `turn/start/end`,
   `tool/call`, `tool/result`, `approval/request`, `subagent/start/end`,
   `session/title`, `session/disposed`. Target Codex-level.
2. Durable facts: usage, cwd, workspace, goals, jobs; spend-row parser.
3. Rich UI: tool timeline, approval inbox, subagent tree, goals/jobs,
   context/compaction.
4. Optional control: approve/deny/steer through waterfalls; keep observation
   and control separate.
5. Active/parked sessions with `tui/session-switched`.

### 7.8 Anti-patterns

- Do not map the 14 Claude Code events one-to-one. dsh's valuable concepts
  (turn/step, tool lifecycle, approvals, subagents, goals, jobs, context) are
  not represented in that vocabulary.
- Do not parse the zstd session log for live status. Use the plugin/bus for
  live state and the durable log for history/usage.
- Do not use ACP/SDK as the primary UI transport. ACP intentionally omits
  DSH-specific presentation and interactive surfaces.
- Do not spawn a process per token delta or per progress frame. Aggregate in
  the plugin; use a bounded stream or atomic state for high-frequency data.
- Do not let a child/parked session overwrite the active/root pane state.
- Do not put sidebar state-machine logic in the dsh plugin. The plugin is an
  event source; the sidebar owns projection and UI semantics.
- Do not make `TaskCreated` meaningful in the dsh path until the sidebar UI
  actually consumes task creation.

---

## 8. Required sidebar changes (candidate hotspot list)

This is an inventory, not a commitment. A final design decision should produce
a decision record before production changes.

| Area | Candidate change |
| --- | --- |
| `src/tmux/types.rs` | Add `AgentType::Dsh` and its label parsing. |
| `src/adapter/dsh.rs` | New adapter: `HOOK_REGISTRATIONS`, `parse`, tool aliases, argument aliases, drift tests. |
| `src/event.rs` / `src/event/kind.rs` | Extend `AgentEvent` only where dsh-native semantics do not fit; prefer a separate `DshSignal`/`DshSessionState` path if the model diverges. |
| `src/cli/hook.rs` | Route dsh events; add dsh parent/child filtering; decide whether `TaskCreated` becomes meaningful. |
| `src/cli/hook/handlers/run.rs` | Treat dsh like Claude for background task reconciliation, or introduce a capability flag. |
| `src/tmux/query.rs` | Read permission mode for dsh if the badge should render; add dsh to process teardown if `SessionEnd` can be missed. |
| `src/cli/setup/mod.rs` | Add a dsh setup path (profile patch + local plugin copy/install; print re-install instructions). |
| `src/ui/colors.rs` / `src/tmux/options.rs` | Add dsh agent color (can reuse DeepSeek brand color) and any new pane options. |
| `src/usage.rs` | Add a dsh session source (zstd JSONL) or consume plugin-emitted usage; keep the existing roots intact. |
| UI | Optional dsh detail panels; row summary can reuse existing fields. |
| Tests | Adapter drift, handler lifecycle, frame snapshots; regenerate snapshots through the owning workflow. |
| Docs | Architecture map, state management, verification, decision record. |

---

## 9. Open questions for the design agent

1. **State model**: Should dsh reuse `AgentEvent`/pane options, or introduce a
   separate `DshSessionState` projection? How much of the existing UI can be
   driven by the projection without duplicating state?
2. **Transport**: Hook command per event vs a local NDJSON stream vs atomic
   state files. What event rate requires which transport?
3. **Active session**: How should one dsh-TUI process with multiple parked
   sessions map onto the sidebar's one-session-per-pane model?
4. **Parent/child**: Where should filtering live: the dsh plugin, the adapter,
   or the handlers? How to prove a child event cannot overwrite the parent?
5. **Turn semantics**: How to map dsh turn/step and `turn/end` reasons onto the
   existing `@pane_turn_id` / `@pane_completed_turn_id` guards?
6. **Usage**: Read and parse `~/.dsh/sessions` (zstd) in Rust, or have the plugin
   emit usage records? Which numbers match the sidebar's DeepSeek spend row?
7. **Permission mode**: Extend `AgentType::Claude`-only query behavior, or add a
   capability flag for agents that expose a mode?
8. **Control**: Is observe-only enough for v1, or does the sidebar need
   approve/deny/steer? If yes, which waterfall seams and how to avoid blocking
   the agent?
9. **Setup UX**: How does `setup dsh` install/update a local plugin and profile
   patch without npm? What re-run instructions belong in the handoff?
10. **Event stability**: Which dsh events are stable enough to depend on in a
    preview release? What is the fallback when an event disappears or changes?

### Unverified assumptions

These were not proven on the current machine and should be checked first:

- The portable dsh-TUI binary starts and renders correctly under tmux with the
  current terminal; its bundled runtime covers plugin installation.
- `agent/status` emits frequently enough to drive a live sidebar without
  polling.
- `session/title` is observable in the `dsh-tui` profile, not just Web.
- `tui/session-switched` is available to third-party plugins.
- dsh usage fields (tokens, cache hit, cost) match the sidebar's DeepSeek spend
  row semantics.
- A local plugin can be installed into the `dsh-tui` profile without npm and
  survives profile re-initialization/reinstall instructions.

---

## 10. Suggested research agenda and acceptance criteria

Research:

1. Run dsh-TUI portable on a real repository; capture the actual event order for
   a simple turn, a tool failure, a permission prompt, a subagent, a goal, and a
   job.
2. Verify the exact payload fields of `agent/status`, `turn/end`, `tools/
   post-execute`, `approval/request`, `subagent/start/end`, `session/title`,
   `job/registered/settled`, and `assistant/message.usage` on the pinned dsh
   version.
3. Test parent/child event ordering with a subagent and a parked session.
4. Test the portable TUI's plugin installation path on macOS without npm.
5. Compare dsh tool names/argument keys with the sidebar's `CanonicalTool` and
   label extractors.
6. Measure event rates for a long turn; decide hook-command vs stream.

Acceptance criteria for a first increment:

- A dsh pane appears in the sidebar with the correct label and session title.
- Running/waiting/response-ready/idle/error states match the actual turn.
- Permission and question prompts produce attention and clear on resolution.
- Tool activity entries appear with useful labels.
- Subagents appear and disappear without clobbering the parent.
- Session end clears the pane; a killed TUI does not leave permanent stale state.
- The sidebar's existing Claude/Codex/Kimi behavior is unchanged.
- `./scripts/verify.sh quick` and the relevant tests pass; snapshots are
  regenerated through the owning workflow.

---

## 11. Sources

- [dsh event producer/consumer matrix](https://github.com/deepseek-ai/deepseek-harness/blob/main/docs/event-producer-consumer.md)
- [dsh session event types](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/core/session/src/types.ts)
- [dsh persistence catalog](https://github.com/deepseek-ai/deepseek-harness/blob/main/docs/persistence-catalog.md)
- [dsh agent lifecycle](https://github.com/deepseek-ai/deepseek-harness/blob/main/docs/agent-lifecycle.md)
- [dsh tool execution pipeline](https://github.com/deepseek-ai/deepseek-harness/blob/main/docs/tool-execution-pipeline.md)
- [dsh architecture](https://github.com/deepseek-ai/deepseek-harness/blob/main/docs/architecture.md)
- [dsh Desktop README](https://github.com/deepseek-ai/deepseek-harness/blob/main/apps/desktop/README.md)
- [dsh ACP server](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/acp/acp/README.md)
- [dsh jobs](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/jobs/README.md)
- [dsh workflow](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/workflow/README.md)
- [dsh JSONL persistence and session write lock](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/session/session-persistence-jsonl/README.md)
- [dsh-TUI architecture](https://github.com/ccch1mneyyy/dsh-TUI/blob/main/docs/architecture.en.md)
- [dsh-TUI multi-backend design](https://github.com/ccch1mneyyy/dsh-TUI/blob/main/docs/agent-backend-design.md)
- [dsh-TUI Codex backend / app-server](https://github.com/ccch1mneyyy/dsh-TUI/blob/main/docs/codex-backend-design.md)
- [dsh-TUI session mount runtime](https://github.com/ccch1mneyyy/dsh-TUI/blob/main/docs/session-mount-runtime.en.md)
- [dsh-TUI v0.19.0 release](https://github.com/ccch1mneyyy/dsh-TUI/releases/tag/v0.19.0)
- [Official Claude Code hook bridge](https://github.com/deepseek-ai/deepseek-harness/blob/main/packages/experimental/hooks-claude-code/README.md)
- [b2ornot2b full-parity hook matrix](https://github.com/b2ornot2b/dsh-hooks/blob/main/docs/event-matrix.md)
- [PeterBon config-driven dsh hooks](https://github.com/PeterBon/dsh-hooks)
- [KYinCode dsh hooks plugin](https://github.com/KYinCode/dsh-hooks-plugin)

---

## Appendix A: The 14 Claude hooks in this fork

`hooks/hooks.json` and `ClaudeAdapter::HOOK_REGISTRATIONS`:

`SessionStart`, `SessionEnd`, `UserPromptSubmit`, `Notification`, `Stop`,
`StopFailure`, `PermissionDenied`, `CwdChanged`, `SubagentStart`,
`SubagentStop`, `PostToolUse`, `TaskCreated`, `TaskCompleted`, `TeammateIdle`.

Codex registers 5; Kimi registers 14. The comparison is in section 4.4.

## Appendix B: Trial commands and versions

```sh
# Official dsh Web UI (requires Node >=24.9 at this writing)
npx @deepseek-ai/dsh web

# Community TUI, npm route
npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui
dsh --profile dsh-tui

# Community TUI, no-npm route for macOS arm64
# Download dsh-tui-standalone-darwin-arm64.tar.gz from the v0.19.0 release,
# verify SHA256SUMS, extract the `dsh-tui` executable, and run it.
```

Environment checks: Node 24.14, pnpm 12.18, tmux `allow-passthrough` and
`focus-events` are enabled on the current machine at the time of writing.

## Appendix C: Event naming caution

- `goal/changed` is a live bus event; `goal/change` is a durable session event.
- `approval/request` is a live waterfall; `approval/asked`/`approval/decided`
  are durable session events.
- `session/title` is durable; do not assume a live bus event with the same name.
- `turn/end` is durable; `agent/turn-stopping` is the live terminal checkpoint.
- `tool/call`/`tool/result` are durable; `tools/pre-execute`/`tools/post-execute`
  are live waterfalls.
- `subagent/start`/`subagent/end` are live; `subagent/descriptor` is durable.

Always confirm the plane before wiring an event.
