# State Management Architecture

## State Scope & Update Frequency

Every piece of state belongs to one of three scopes: **Global** (stored in tmux
variables), **Per-pane** (keyed by tmux pane ID), or **Local** (owned by the
singleton sidebar process). The table below shows where each field lives, how
often it updates, and what triggers the update.

### Global State (synced via tmux global variables)

Stored in `GlobalState`. Written to tmux on change, with the cursor save
debounced briefly so selection changes do not block redraw/input handling;
reloaded on SIGUSR1.

| Field | Tmux Variable | Update Trigger | Description |
|-------|--------------|----------------|-------------|
| `status_filter` | `@sidebar_filter` | User input (left/right key) | Active status filter (All/Running/Background/Waiting/Idle/Error) |
| `selected_pane_row` | `@sidebar_cursor` | User input (j/k key); tmux write flushed after a short debounce | Cursor position in agent list |
| `repo_filter` | `@sidebar_repo_filter` | User input (repo popup) | Repository filter (All or specific repo) |
| `idle_collapsed` | `@sidebar_idle_collapsed` | User input (`z`) | Global idle-fold preference, expanded by default; repository exceptions are process-local and cleared by a global toggle |
| sidebar lifecycle intent | `@agent_sidebar_enabled` | Explicit open/close | Durable policy used by event-driven lifecycle reconciliation; live pane and empty-slot topology remain derived from tmux pane inventory |

Each field has a corresponding `last_saved_*` to prevent sync conflicts — only overwrites tmux if the local write succeeded.

### Window geometry observation

The lifecycle width observer stores `@agent_sidebar_width_state` as
`width,height,pending,revision` on each window containing an owned sidebar or empty slot.
This is derived geometry bookkeeping, not a manual width override. Slot creation
seeds it; plugin configuration reload initializes missing values without changing
geometry. The async `window-layout-changed` hook carries captured event dimensions
so rapid shrink/grow cycles remain observable after the window returns to its
original size. Captured revisions reject old callbacks after an accepted resize,
so they cannot overwrite a later manual width adjustment.

Actual dimension changes restore configured width with one attached client and
enabled sidebar intent. While zoomed, only the pending bit is set; unzoom consumes
it. Pane-only edits leave the desired width unchanged. State is written before
repair, and the final zoom check and resize share a tmux command queue so a
concurrent user zoom is deferred instead of undone. Zero/multiple clients and
disabled intent discard pending repair. Loss of ownership or sidebar shutdown
clears the window metadata. The TUI does not poll or mutate this state.

### Per-pane State (keyed by pane ID)

Written by `cli/hook.rs` on agent events, read by `query_sessions()` every **1 second**.

Each pane's runtime data is split into two buckets:

| Source | Update Trigger | Description |
|--------|----------------|-------------|
| tmux pane options | Event-driven + cleanup on agent exit | Agent type, status, cwd, permission mode, prompt, subagents, worktree, etc. |
| `PaneRuntimeState` in `AppState` | Refresh cycle + cleanup on agent exit | `ports`, `command`, `task_progress`, `task_dismissed_total`, `inactive_since` |

Pane options written to tmux:

| Tmux Option | Update Trigger | Description |
|-------------|----------------|-------------|
| `@pane_name` | OpenCode title event, session change / teardown (clear) | Native OpenCode session title, owned by the bound session; read by the existing bulk query |
| `@pane_agent` | SessionStart | Agent type ("claude" / "codex" / "kimi" / "opencode") |
| `@pane_status` | Every event | Status ("running" / "background" / "waiting" / "idle" / "error") |
| `@pane_status_changed_at` | Workflow status or waiting/error reason changes | Unix epoch milliseconds used for repository ordering and current waiting, unread reply, or error age; duplicate events preserve it |
| `@pane_cwd` | SessionStart, CwdChanged | Working directory |
| `@pane_permission_mode` | SessionStart, hook event | Permission mode |
| `@pane_prompt` | UserPromptSubmit, Stop | Latest prompt or response text |
| `@pane_prompt_source` | UserPromptSubmit, Stop | "user" or "response" |
| `@pane_started_at` | UserPromptSubmit, admitted Codex continuation, activity recovery | Unix epoch when the sidebar first observed the run |
| `@pane_attention` | SessionStart, UserPromptSubmit, Interrupt, StopFailure, PermissionResult, response-review transitions (clear); Stop, TaskCompleted, actionable Notification, PermissionRequest/Denied, TeammateIdle (set) | "notification" or "clear". Any status write of `running`/`idle` also unsets it |
| `@pane_wait_reason` | Stop, StopFailure, PermissionRequest, PermissionDenied, TeammateIdle, focus review transition (set); UserPromptSubmit, PermissionResult, Interrupt (clear) | Reason for waiting/error, including internal `response_ready` / `response_reviewing` lifecycle markers |
| `@pane_bg_cmd` | ActivityLog (bg Bash), Refresh sweep (clear), SessionEnd (clear) | Latest sanitized command of a Bash tool started with `run_in_background`. It persists across turns and remains visible while a completed response is awaiting review. After review, the pane returns to `background` while this marker is live. The refresh loop runs a `ps`-based liveness sweep at most every 5 seconds (the first sweep is immediate) and clears the marker when no process matches the stored command. This legacy marker tracks only the most recent background Bash. A Claude registry snapshot replaces it with individually displayed shell entries in `@pane_background_tasks`; registry entries remain until a later hook snapshot updates them, since process absence cannot prove pending work ended. |
| `@pane_subagents` | SubagentStart/Stop, parent Stop registry reconciliation | Comma-separated active subagent list; duplicate starts upsert by ID. Missing registry snapshots preserve known work. |
| `@pane_stopped_subagents` | SubagentStop (record), SubagentStart or child activity after continued Stop (forget), session cleanup | Session-scoped stopped child IDs prevent delayed snapshots from resurrecting ended work. |
| `@pane_background_permission` | Child permission notification, child activity/stop, parent prompt/reply, session cleanup | Saved parent workflow plus pending child IDs/reasons. New parent replies and prompts rebase the saved state without silently approving children. The last child to resume restores it. Authoritative empty parent snapshots discard permissions for children no longer present. |
| `@pane_background_tasks` | Parent Stop registry reconciliation; session cleanup | JSON array of normalized non-subagent background tasks (`id`, `kind`, `label`). Includes running/pending shells and other work; excludes monitors and scheduled future wakeups. Snapshots describe observed work, not a final completion guarantee. |
| `@pane_worktree_name` | SessionStart | Worktree name (if applicable) |
| `@pane_worktree_branch` | SessionStart | Worktree branch (if applicable) |
| `@pane_codex_routing` | Accepted routed SessionStart/UserPromptSubmit; teardown or legacy start (clear) | `title-v1` provenance: enables title/process rejection before response review; legacy panes are exempt |
| `@pane_codex_client_pid` | Accepted routed SessionStart/UserPromptSubmit; teardown or legacy start (clear) | Unique qualified TUI PID; refresh rejects replacement clients even when the pane shell PID remains alive |
| `@pane_session_id` | SessionStart, UserPromptSubmit, Notification, Stop, StopFailure, PermissionDenied, CwdChanged | Agent-reported parent session id; child lifecycle identities are filtered before dispatch, and identified parent events remain writable while children run |
| `@pane_role` | Sidebar lifecycle only | `sidebar` marks the live TUI pane only with `@agent_sidebar_owner=tmux-agent-sidebar` or a matching pane/`@sidebar_pid`; `sidebar-slot` marks a strictly validated processless layout placeholder. Both valid roles are excluded from agent state. |
| `@pane_turn_id` | UserPromptSubmit or an admitted Codex continuation (set when the hook reports a turn id), SessionStart / teardown (clear) | Upstream turn id currently allowed to mutate the pane's workflow state; lifecycle hooks reject events from another turn |
| `@pane_completed_turn_id` | Stop, StopFailure, Interrupt (completion stamp), UserPromptSubmit / admitted Codex continuation / SessionStart / teardown (clear) | Last turn whose completion transition was applied, so late PostToolUse or permission events from a finished turn are ignored |
| `@pane_notification_run_id` | SessionStart, UserPromptSubmit, admitted Codex continuation | Per-pane run identifier based on epoch milliseconds. New runs advance past the previous value even after clock rollback. Repeated input in the same identified Codex turn retains the identifier. |
| `@pane_os_notify_task_completed` / `@pane_os_notify_task_failed` / `@pane_os_notify_permission_required` | Each fired desktop notification of that kind | `timestamp\|fingerprint` stamp that suppresses duplicate notifications inside the cooldown |
| `@pane_pending_worktree_remove` | WorktreeRemove while subagents are active (set); SubagentStop draining to empty, SessionStart (clear) | Defers worktree teardown until the last subagent exits the shared pane |

In-memory per-pane runtime state. Every field lives inside
`PaneRuntimeState` so the whole record is dropped together when its
pane disappears (`prune_pane_states_to_current_panes`).

| Field | Update Frequency | Description |
|-------|-----------------|-------------|
| `pane_states.map[...].ports` | Every 10s (port scan) | Listening localhost ports detected from the pane process tree |
| `pane_states.map[...].command` | Every 10s (port scan) | Best-effort commandline for the pane process tree, with tmux command fallback in the UI |
| `pane_states.map[...].task_progress` | Every 1s (refresh cycle) | Parsed from activity log — task list per pane |
| `pane_states.map[...].task_dismissed_total` | On task completion | Tracks dismissed completed-task counts |
| `pane_states.map[...].inactive_since` | On status change | Debounce timestamp (3s grace before hiding tasks) |
| `pane_states.map[...].tab_pref` | On user tab switch | Remembered bottom tab choice per pane (cleared on relaunch) |
| `pane_states.map[...].task_progress_log_version` | Every 1s (refresh cycle) | Inode, change time, modification time and length of the last parsed log. Unchanged logs skip parsing while the idle grace timer advances. |

Per-pane file-based state:

| File | Update Trigger | Read Frequency | Description |
|------|---------------|----------------|-------------|
| `/tmp/tmux-agent-activity-{server_hash}_{pane_id}.log` | Each ActivityLog event | Every 1s | Tool usage log (`HH:MM\|tool\|label`), max 200 lines. Readers split each line on its first two `\|`, so a label keeps its own pipes — only newlines are replaced — and a shell command arrives at the Activity block exactly as the agent ran it. The tool name and label are canonical before the write: adapters map each agent's own tool names and argument keys, the label strategy table extracts one field per tool, and a tool with no strategy row falls back to its first describing argument or its key list |

### Local State (single sidebar process only)

| Field | Update Frequency | Description |
|-------|-----------------|-------------|
| `refresh_mode` | Once at startup | Global option `@sidebar_refresh_mode` selects a [refresh stage](decisions/2026-12-19-refresh-snapshot.md). Unset and unknown values use `parallel`. Set `legacy` for rollback. |
| `repo_groups` | Every 1s | Panes grouped by git repo root and ordered by workflow tier: urgent, unread completion, active work, reviewed/parked. Each tier is newest-first. |
| `focus_state.focused_pane_id`, `focus_state.focused_pane_path` | Every 1s and on tmux focus signals | Last observed active pane and working directory in the sidebar's window. Includes plain shell panes and is retained while the sidebar has focus |
| `focus_state.sidebar_focused` | Every 1s | Whether sidebar pane itself has focus |
| `focus_state.focus` | On user input | UI focus: `Filter` / `Panes` / `ActivityLog`; input also triggers an immediate redraw so focus changes appear without waiting for the next poll tick |
| `focus_state.pending_g` | On input | Local Vim `gg` prefix with a one-second lifetime, bound to its starting focus; consumed or cancelled by subsequent input, never persisted |
| `focus_state.prev_focused_pane_id` | Every 1s | Previous focused pane ID (for detecting focus changes) |
| `now` | Every 1s | Current Unix epoch |
| `scrolls.panes` | On user input / render | Agent list scroll position |
| `scrolls.git` | On user input / render | Git status scroll position |
| `activity.scroll` | On user input / render | Activity log scroll position |
| `activity.entries` | Every 1s | Focused pane's activity entries (max 50) |
| `activity.selected` | On user input / render | Cursor into `activity.entries`: the entry the block highlights and the one `y` copies (`0` = newest = top row). Re-anchored by `replace_entries` on every refresh, and scrolled into view each frame |
| `activity.max_entries` | Once at startup | Max activity log entries to display |
| `activity.log_cache` | Every 1s | `(focused_pane_id, log_version)` of the last-rendered activity log; skips re-reads when unchanged |
| `git` | Every 2s (bg thread) | Branch, diff stats, ahead/behind, PR number |
| `bottom_tab` | On user input / auto-switch | Current bottom panel tab |
| `theme` | Once at startup | Color theme from tmux `@sidebar_color_*` variables |
| `flash` | On spawn / remove / copy feedback | Transient one-line status banner (`message`, expiry) cleared once its deadline passes |
| `popup` | On user input / render | `PopupState` enum: `None` / `Repo { selected, query, area }` / `Notices { area }` / `SpawnInput { input, target_repo, target_repo_root, agent_idx, mode_idx, field, anchor_y, error, area }` / `RemoveConfirm { pane_id, branch, error, area }`. Enforces "at most one popup open" via the type system |
| `layout` | Every frame (render) | `FrameLayout` sub-struct bundling the ephemeral fields the UI rewrites every frame for click hit-testing: `pane_row_targets`, `line_to_row`, `header_width`, `repo_button_col`, `repo_spawn_targets`, `spawn_remove_targets`, `hyperlink_overlays`, `quota_block_rows`, `usage_rows`, `usage_targets`, `band_blocks` |
| `notices` | Once at startup / on copy | `NoticesState` sub-struct: `button_col`, `hook_check_agents`, `missing_hook_groups`, `claude_plugin_status`, `claude_settings_has_residual_hooks`, `claude_plugin_notice`, `copy_targets`, `copied_at` |
| `timers` | Refresh cycle / on user input | `RefreshTimers` sub-struct gating periodic work: `last_filter_click` (debounce), `last_port_refresh`, `port_scan_initialized`, `last_bg_shell_sweep` |
| `pending_osc52_copy` | On copy / frame flush | OSC 52 clipboard payload queued for terminal forwarding — set by both the notices copy and the Activity command copy |
| `pending_clipboard_copy` | On copy / frame flush | Payload for the clipboard sinks that need a process or a platform call (`arboard`, `tmux set-buffer`). Queued by input and flushed after the next frame so a key press never blocks the render path on a clipboard round trip |
| `pet_state` | Every 200ms (animation) | `Idle` / `WalkRight` / `Working` / `WalkLeft`. Working is driven by any `PaneStatus::is_active()` pane (running, background, or waiting), so a background-only sidebar keeps the pet at its desk |
| `pet_x` / `pet_frame` | Every 200ms (animation) | Pet X position and sprite frame |
| `pet_bob_timer`, `pet_working_frame_tick`, `pet_walk_*`, `pet_idle_*`, `pet_working_paper_*` | Every 200ms (animation) | Animation clocks and LCG seeds the pet state machine advances: the idle bob/blink/wave schedule, the walk-bounce pacing, and the working paper shuffle. Each motion keeps its own counter and seed so they do not fire in lockstep |
| `pet_enabled` | Once at startup | Whether the pet is drawn and ticked (from `@sidebar_pet`, default `off`). The pet renders in the agents-panel filler band above the tab band and the quota block; it no longer requires the bottom panel to be visible. It is funded last, so it is the first thing to lose its rows when vertical space runs out |
| `icons` | Once at startup | `StatusIcons` theme (overridable via tmux options) |
| `tmux_pane` | Once at startup | This sidebar's own tmux pane ID |
| `bottom_panel_height` | Once at startup | Bottom-panel height in lines from `@sidebar_bottom_height` (`0` hides the panel) |
| `pane_states.seen` | Every 1s | Set of pane IDs that have been seen as agents (bundled with `pane_states.map` under the `PaneRuntimeMap` wrapper) |
| `version_notice` | Test/debug fixtures only | Optional version-notice rendering state; production never performs a remote update check |
| `sessions.names` | Every 10s (background thread) | `session_id → native title` map for Claude, Codex, and Kimi; scanned by `session_poll_loop` in `app/workers.rs` and applied when either the title map or a pane snapshot arrives. Claude transcript offsets stay in the worker; OpenCode titles come from `@pane_name` |
| `quota.codex` / `quota.kimi` | Codex: passive observations from the usage worker, with adaptive fallback; Kimi: existing 60s–5min active / 5min+jitter idle polling | Codex quota and account usage share the running daemon identity. Ephemeral exact-turn attributed rollout windows update the display independently of API failures. Active reads use the existing daemon control socket, not disk credentials or a spawned server. The passive state retains an API baseline for conflict revocation and rejects obsolete account deliveries. Kimi behavior is unchanged. Missing daemon is a fetch failure; an explicitly nonofficial daemon login is unavailable. Reset stamps are Unix seconds. See Quota failure recovery below for fallback deadlines and error semantics |
| `quota_enabled` | Once at startup | Whether the quota block renders (from `@sidebar_quota`, default `on`). The renderer reserves rows only from the space the agent list does not use, collapsing full (header + one row per subscription: both windows with percentages and reset countdowns) → compact (same rows without the header and countdowns) → hidden. Percentages are colored on a configurable battery scale (`@sidebar_color_quota_*`) and the subscription name uses its agent identity color |
| `quota.kimi_enabled` | Once at startup | Whether the Kimi row exists at all (from `@sidebar_quota_kimi`, default `on`). `off` swaps the Kimi fetcher for the `Unavailable` stub — no HTTP request, no credentials read, no refresh-token rotation against `~/.kimi-code/credentials/kimi-code.json` — and drops the row including its first-result placeholder; Codex is unaffected |
| `band_enabled` | Once at startup | Whether the agents panel hosts the bottom tabs in its idle rows while the bottom panel is hidden (from `@sidebar_band`, default `on`). The band stacks **both** tabs as separate blocks (Activity above Git) directly above the quota block, sizes each to its own content, and compresses the pair row by row into whatever rows the list leaves free — a block only disappears when even its title bar plus one content row does not fit. `Left`/`Right` (or `h`/`l`) move the keyboard focus between the blocks while the band has it. The border has three levels: accent for the block the keys are driving, `text_muted` for the block they would land on while the keyboard is still in the agent list, `border_inactive` for the rest. `@sidebar_bottom_height > 0` takes precedence: the tabs stay in the bottom panel and the band stays hidden |
| `quota_force_refresh` | On a subscription-row or quota-only-header click | Shared `AtomicBool` the input handler sets and `quota_poll_loop` consumes to request a refetch, subject to provider `Retry-After` minimums; the input path never performs the fetch itself |
| `quota_activity` | Every 1s, plus quota/usage result application | Shared activity flags and a mutex-protected Codex source projection. Codex running/background selects a five-minute first fallback; idle/waiting selects fifteen minutes. Status changes never erase accumulated unchanged backoff. The source projection carries daemon account, visible windows and the oldest local event time covering every visible window. Kimi retains its running/background/waiting activity policy |
| `usage` | Active and recently completed sessions: about 1s. Fallback source discovery: 30s to 15min | The usage worker receives coalesced pane activity for Codex, Claude Code and DSH and publishes cached window snapshots. The shared footer retains independent DeepSeek and Codex windows, row-level total/daily display, and the daemon account cycle mailbox. Window clicks select cached results. The private SQLite ledger commits evidence and line/frame checkpoints together. Source disappearance preserves history. `usage.history` reports import, durability, and error health, and keeps the prior snapshot on a failed read. See [Local usage and historical prices](usage-metering.md) for coverage, pricing and interaction contracts |

Activity storage uses the same canonical tmux socket hash as pane serialization,
ignoring the server PID and client-index suffix in `TMUX`. All log readers,
writers, and cleanup therefore remain server-scoped. `TMUX_AGENT_ACTIVITY_DIR`
still overrides the directory. Old unscoped logs are left untouched and are
not migrated, since their originating server is unknown. Codex daemon routing
requires explicit endpoints and titles; see [setup and limits](codex-daemon-routing.md).

### Activity block rendering

The Activity block keeps one row per entry, with one exception: the **cursor
entry** wraps as far as its label needs, so the command being read is shown in
full. That does not depend on focus — the cursor marks what is being read, and
reading the log is not something that only happens while the block owns the
keyboard. Every other entry stays on one row, clipped with an ellipsis, which is
also what `content_height` counts.

| Row | Content |
| --- | --- |
| Command entry | `HH:MM command…` — no tool column: the label *is* the command |
| File/agent entry | `HH:MM Tool label…` — the tool name is what separates a filename from a pattern |
| Continuation | Flush at the gutter and full width — the first row is the only one that pays for `HH:MM` |

Every row starts with a one-column gutter: `┃` in the accent color on the cursor
entry's rows, a blank for the rest. The guide line is the whole cursor — no
background behind the entry, because a background across wrapped, syntax-colored
text costs more legibility than it buys. `activity.scroll` is derived: the cursor
anchors the viewport every frame, and `scroll_bottom`'s Activity arm moves the
cursor rather than an offset, so `j`/`k`, `Ctrl-D`/`Ctrl-U`, `gg`/`G`, and the
wheel all move the selection.

Shell commands (Bash, PowerShell, Monitor labels, which the hook stores as the
command line) are parsed with the `tree-sitter-bash` grammar and its
`HIGHLIGHT_QUERY`; the grammar's highlight names map onto existing theme slots
(command word `text_active` + bold, options `activity_interaction`, strings
`activity_edit`, operators/keywords/comments `text_inactive`, numbers and
properties `activity_read`). Everything the grammar leaves unlabelled — a bare
word, a glob, a path — keeps the plain body color, and so does a non-command
label (a basename, a glob, a URL, a subagent paragraph).

`y` copies the **cursor** entry's label through
`AppState::request_activity_copy`: the input path only queues the payload, and
the frame loop writes it to the OS clipboard, the tmux paste buffer
(`tmux set-buffer`), and the terminal (OSC 52). It answers whenever the footer
owns the keyboard (`Focus::ActivityLog`) — not only while the movement keys
happen to drive the Activity block — so the binding has no invisible
precondition.

---

## Update Cycle Summary

```
┌─────────────────────────────────────────────────────────────┐
│  Every frame (redraw on demand)                             │
│  layout.* (rebuilt by ui::draw), pet animation              │
├─────────────────────────────────────────────────────────────┤
│  Every 1s (refresh cycle)                                   │
│  repo_groups, focus_state, activity.entries,                │
│  layout.pane_row_targets, task_progress                     │
├─────────────────────────────────────────────────────────────┤
│  Every 10s (port scan, background)                          │
│  pane_states.map[..].ports, agent liveness cleanup          │
├─────────────────────────────────────────────────────────────┤
│  Every 10s (session_names background thread)                │
│  sessions.names map populated by session_poll_loop          │
├─────────────────────────────────────────────────────────────┤
│  Every 5s (bg-shell liveness sweep)                         │
│  @pane_bg_cmd cleared when no process matches               │
├─────────────────────────────────────────────────────────────┤
│  Codex: passive logs + missing-data/reset fallback         │
│  Kimi: adaptive 60s–5min active / 5min+jitter idle          │
│  Codex unchanged fallback doubles up to 4h                │
│  Failures back off; Retry-After remains binding            │
│  quota.codex / quota.kimi subscription snapshots            │
│  (countdown text itself is recomputed every 1s tick)        │
├─────────────────────────────────────────────────────────────┤
│  Once at startup                                            │
│  theme, icons, bottom_panel_height, quota_enabled,          │
│  pet_enabled, band_enabled, hook_check_agents,              │
│  notices.claude_plugin_*, global filter state,              │
│  notices.claude_settings_has_residual_hooks,                │
│  notices.claude_plugin_notice, notices.missing_hook_groups  │
├─────────────────────────────────────────────────────────────┤
│  Every 2s (git background thread)                           │
│  git (branch, diff, ahead/behind, PR)                       │
├─────────────────────────────────────────────────────────────┤
│  On SIGUSR1 (tmux focus change)                             │
│  GlobalState reloaded from tmux variables                   │
│  (also re-read after 2 inactive refresh ticks)              │
├─────────────────────────────────────────────────────────────┤
│  Event-driven (agent hooks)                                 │
│  @pane_* tmux options, activity log files                   │
├─────────────────────────────────────────────────────────────┤
│  On user input                                              │
│  focus_state.focus, scrolls.*, activity.scroll,             │
│  bottom_tab, GlobalState fields,                            │
│  popup (PopupState enum), timers.last_filter_click,         │
│  immediate selection / active-pane redraw                   │
├─────────────────────────────────────────────────────────────┤
│  Every frame (render)                                       │
│  layout.line_to_row, popup.area, notices.button_col,        │
│  notices.copy_targets, layout.hyperlink_overlays            │
└─────────────────────────────────────────────────────────────┘
```

---

## Data Flow

```
Agent hooks (hook.sh)
  → CLI `hook` subcommand (cli/hook.rs)
    → resolve_adapter() (event/adapter.rs) → adapter.parse() → AgentEvent
    → handle_event() writes @pane_* tmux options + /tmp activity log files
                        ↓
TUI main loop (app::run in app.rs; submodules app/{setup,workers,input,render})
  → startup plugin-state reads (cli/plugin_state.rs)
    → installed_plugins.json / ~/.claude/settings.json
    → initializes Claude notices state once
                        ↓
  → refresh() every 1s
    → query_sessions() (tmux.rs)     ← reads @pane_* via `tmux list-panes -a`
    → group_panes_by_repo() (group.rs)
    → rebuild_row_targets()          ← applies GlobalState filters
    → refresh_activity_data()        ← reads /tmp activity logs
    → refresh_task_progress()        ← updates PaneRuntimeState.task_progress
    → refresh_port_data()            ← updates PaneRuntimeState.ports
    → scan_session_process_snapshot() ← detects dead panes and clears stale tmux metadata
                        ↓
  → Git worker                       ← target is the focused path while Git is visible
    → path-tagged GitData            ← applied only for the current target
  → notices popup render/copy state  ← derived from AppState plugin fields
                        ↓
  → ui::draw() renders frame         ← reads all AppState fields
```

---

## Key Types

```rust
enum Focus { Filter, Panes, ActivityLog }
enum StatusFilter { All, Running, Background, Waiting, Idle, Error }
enum RepoFilter { All, Repo(String) }
enum BottomTab { Activity, GitStatus }
enum PaneStatus { Running, Background, Waiting, Idle, Error, Unknown }
enum AgentType { Claude, Codex, Kimi, OpenCode, Unknown }
enum PermissionMode { Default, Plan, AcceptEdits, Auto, DontAsk, BypassPermissions, Defer }

/// At-most-one popup state. The enum encodes both which popup is open
/// and its per-popup data so the invariant is checked by the type system.
enum PopupState {
    None,
    Repo { selected: usize, query: String, area: Option<Rect> },
    Notices { area: Option<Rect> },
    /// Modal text input shown when the user spawns a new worktree.
    SpawnInput {
        input: String,
        target_repo: String,
        target_repo_root: String,
        agent_idx: usize,
        mode_idx: usize,
        field: SpawnField,
        anchor_y: Option<u16>,
        error: Option<String>,
        area: Option<Rect>,
    },
    /// Confirmation prompt shown when the user removes a sidebar-spawned pane.
    RemoveConfirm {
        pane_id: String,
        branch: String,
        error: Option<String>,
        area: Option<Rect>,
    },
}

struct ScrollState {
    offset: usize,
    total_lines: usize,
    visible_height: usize,
}

struct HyperlinkOverlay {
    x: u16,
    y: u16,
    text: String,
    url: String,
}

struct PaneRuntimeState {
    ports: Vec<u16>,
    command: Option<String>,
    task_progress: Option<TaskProgress>,
    task_dismissed_total: Option<usize>,
    inactive_since: Option<u64>,
    tab_pref: Option<BottomTab>,
    task_progress_log_version: Option<LogVersion>,
}

/// Wraps `PaneRuntimeState` per pane plus the set of pane IDs that
/// have been seen as agents. Methods delegate to the underlying
/// `HashMap`; `seen` is read/written alongside `map` during refresh.
struct PaneRuntimeMap {
    map: HashMap<String, PaneRuntimeState>,
    seen: HashSet<String>,
}

/// Focus-related fields grouped so UI code can pass them as a single
/// sub-struct rather than juggling five flat fields.
struct FocusState {
    sidebar_focused: bool,
    /// Pending normal-mode `g` prefix, scoped to the focus where it started.
    pending_g: Option<(Instant, Focus)>,
    focus: Focus,
    focused_pane_id: Option<String>,
    focused_pane_path: Option<String>,
    prev_focused_pane_id: Option<String>,
}

/// Non-activity scrolls (the agent list and the git bottom panel).
/// Activity's scroll lives inside `ActivityState` because it pairs
/// with the activity entries buffer.
struct ScrollStates {
    panes: ScrollState,
    git: ScrollState,
}

/// Activity-log snapshot for the focused pane plus cache metadata so
/// the polling tick can skip redundant file reads.
struct ActivityState {
    entries: Vec<ActivityEntry>,
    scroll: ScrollState,
    selected: usize,
    max_entries: usize,
    log_cache: Option<(String, LogVersion)>,
}

/// Session-name map scanned by a background thread so the TUI thread
/// never blocks on `~/.claude/sessions/*.json` reads.
struct SessionNamesState {
    names: HashMap<String, String>,
}

/// Frame-scoped render output cached for click hit-testing. Rewritten
/// every frame by the UI layer; consumed by mouse/keyboard handlers
/// before the next render.
struct FrameLayout {
    pane_row_targets: Vec<RowTarget>,
    line_to_row: Vec<Option<usize>>,
    header_width: u16,
    repo_button_col: Option<u16>,
    repo_spawn_targets: Vec<RepoSpawnTarget>,
    spawn_remove_targets: Vec<SpawnRemoveTarget>,
    hyperlink_overlays: Vec<HyperlinkOverlay>,
    /// Screen rows the quota block covers, as an inclusive `(first, last)`
    /// pair; `None` when the block is hidden.
    quota_block_rows: Option<(u16, u16)>,
    /// Screen rects of the stacked band blocks, top-first, paired with the
    /// tab each one shows; empty when the band is hidden.
    band_blocks: Vec<(Rect, BottomTab)>,
}

/// Periodic-refresh bookkeeping. session_names refresh is intentionally
/// NOT here — it lives in a dedicated background thread so the TUI
/// thread never performs blocking filesystem I/O.
struct RefreshTimers {
    last_filter_click: Instant,
    last_port_refresh: Instant,
    port_scan_initialized: bool,
    last_bg_shell_sweep: Option<Instant>,
}

/// All fields for the header status indicator and its popup.
struct NoticesState {
    button_col: Option<u16>,
    missing_hook_groups: Vec<NoticesMissingHookGroup>,
    claude_plugin_status: ClaudePluginStatus,
    claude_settings_has_residual_hooks: bool,
    claude_plugin_notice: Option<ClaudePluginNotice>,
    copy_targets: Vec<NoticesCopyTarget>,
    copied_at: Option<(String, Instant)>,
}
```

---

## State Invariants

1. `selected_pane_row` is always < `layout.pane_row_targets.len()` — clamped in `rebuild_row_targets()`
2. `activity.entries` contains only the focused pane's entries — cleared on focus change
3. Tab preferences persist per pane in `PaneRuntimeState.tab_pref` and are restored on focus change. They vanish together with the rest of `PaneRuntimeState` when the pane is pruned, so a relaunched agent starts on the default tab
4. Background Git polling runs when Git is selected in the bottom panel or rendered in the band.
5. Task progress has a 3-second debounce — prevents flicker when agent briefly pauses
6. Global state persists via tmux variables across sidebar pane moves and restarts
7. Scroll positions are independent per panel — agents, activity, git each have their own `ScrollState`
8. `layout.line_to_row` is rebuilt every frame — ensures accurate click routing
9. Pane runtime state is pruned when the pane disappears — prevents stale per-pane ports, task progress, and tab preferences from surviving after the agent is gone
10. At most one popup is open at a time — enforced structurally by the `PopupState` enum, not by parallel boolean flags
11. Hook-based cleanup wins when available; pid-based cleanup is a slower fallback that removes panes when the agent process is gone but the hook did not fire

## Session Topic Row

The status row always keeps the agent label and permission badge. Its
right-aligned metadata block (ports, branch, elapsed time, remove marker) takes
every remaining column past a two-column gutter: ports outrank the branch, and
running duration is dropped first when the row cannot hold everything. Waiting,
unread reply, and error ages take precedence over branch metadata. The preview
row prefers the native session title, with one line normally and up to three
when selected in the sidebar. With no title, it retains the latest prompt or
response preview (including the response arrow). Title display does not alter
prompt storage, status, attention, or response-review transitions.

Claude titles come from live-session names and persisted transcript title
records; explicit names take precedence over generated titles and derived
registry labels. Codex uses `session_index.jsonl` under `CODEX_HOME` (or
`~/.codex`). Kimi uses its session index and matching `state.json` under
`KIMI_CODE_HOME` (or `~/.kimi-code`). OpenCode publishes native titles through
the bundled plugin on session creation, updates, and prompt submission. Restart
OpenCode after updating the bridge. Other agents need no hook re-registration.

Readers normalize whitespace and remove control characters. Missing, malformed,
or unmatched metadata leaves the prompt/response fallback available. Native
automatic titles describe a session and may lag behind a change of topic; the
sidebar does not generate summaries or rename sessions.

### Claude background work and reply review

A parent Stop makes its response available without asserting that background
work ended. The adapter distinguishes missing or malformed registry snapshots
(unknown) from explicit empty arrays. Parent Stop reconciles the child list;
SubagentStop removes its own ID and merges other reported children, preserving
foreground siblings that the background registry omits. It never creates a
parent completion or consumes an unread reply. Reviewing a response parks the
pane as Background while any child, shell, or other background task remains.
The review transition checks current work markers before committing, so a stale
refresh snapshot cannot overwrite a concurrent child drain.

Child lifecycle and activity events cannot replace parent identity. Child
permission notifications still request user attention. Parent prompts, including
background-result wakeups, reopen the existing run flow while children remain.
Parent notifications and tool activity rebase pending child permissions without
consuming them. Same-session compact/resume retains background status and child
permissions. Only parent Stop reconciles shell/workflow snapshots, so an older
child-stop observation cannot resurrect generic work. Stop notification content
describes the available reply, even when background work is active. No additional hooks or user configuration are needed.

### Quota failure recovery

Codex uses official local quota snapshots as its normal display source. The
usage collector extracts quota-only token-count events as well as metering
records. Candidates are bounded and ephemeral: five-minute admission/pending
age, at most 256 pending records, plus retained latest attributed window sources.
Attribution is resolved again at publication, so late metadata can enable an
observation and conflicts can revoke it. No quota fields enter canonical evidence,
SQLite or parser checkpoints. Already committed log lines are not reread at
startup; new appended observations or the startup fallback populate the display.

The running daemon owns both quota and the account usage row. A verified root
turn can supply an account for spawned usage only. Initial exec attribution
and explicit response confirmations also affect usage only. Quota always
requires the candidate's own runtime observation. Quota fallback
connects to its existing control WebSocket and validates the account before,
in and after `account/rateLimits/read`. It has a 30-second total deadline and
never reads or rotates Codex disk credentials or launches an extra server.
Unknown identity preserves the last display without admitting new observations;
a confirmed account switch invalidates old account-scoped data.

The user accepts rollout event time as an approximation of quota snapshot time:
Codex can re-emit cached official values. New records with unchanged values count
as observations; replaying the same record does not renew freshness. A slow API
response cannot overwrite local events newer than its request start. Missing
local windows do not delete other windows, and missing reset timestamps preserve
an API reset. A successful complete API response calibrates the window set.

Without data startup waits 60 seconds. After the last complete local observation,
the first fallback is five minutes for running/background panes, fifteen minutes
for idle/waiting or exhausted quota. A successful unchanged request doubles the
wait up to four hours, even if a pane remains active. Reset timestamps tolerate
two seconds of drift. A reset receives a request 30–60 seconds after the boundary
and at most one further boundary retry two minutes later; a newly reported window
cancels the old boundary. Failure backoff takes priority.

Codex failures back off for 5, 10, 20, then 30 minutes, plus up to 30 seconds of
jitter. New local observations cancel unnecessary failure retries. The current
Codex RPC wraps backend failures as generic errors without HTTP status or
Retry-After; those unavailable hints cannot be honored or inferred from text.
The scheduler still honors structured hints if a future transport supplies them.
Manual refresh bypasses local waits. There is only one quota worker, and triggers
coalesce rather than queue requests. Background reads request
`excludeResetCreditDetails: true` because the sidebar does not use reset credits.

A recent complete local projection keeps the quota display healthy even if the
API failed. When local data ages beyond five minutes, a retained API error is
shown again. The weekly cycle derives from the same validated account/window
projection as the quota display, including local observations. It remains
available only while its account matches and its boundary has not expired.
Changing the account or boundary requests a usage recomputation; changing only
the percentage does not. Local recovery never clears accumulated API backoff.

Kimi retains the existing decorrelated failure jitter: transient failures retry
from 30 seconds to five minutes; other failures use a five-minute floor and
thirty-minute cap. Its refresh/usage HTTP operations share a 30-second budget,
with each request capped at ten seconds. Its credentials and token rotation are
unchanged. Raw provider bodies and transport errors never appear in quota labels.
On narrow sidebars, the error reason takes priority over its age marker.

### Status-row time semantics

Running panes show the current turn age from `@pane_started_at`. A duplicate
prompt with the same bound session and active nonempty turn ID preserves this
age; without a turn ID, matching prompt text is not evidence of a duplicate. Actionable
waiting panes, unread replies, and errors show age from
`@pane_status_changed_at`; their time takes precedence over branch metadata on
narrow rows. Idle panes, reviewed replies, and reviewed background work omit the
timer. Missing transition timestamps remain unknown and do not fall back to a
previous run's start.

Child permissions save the parent's transition timestamp in
`@pane_background_permission` (`since`) and each child's original wait age
(`pending_since`). Repeated requests and parent workflow rebases preserve these
ages. Resolving the last child restores the parent's original reply age rather
than restarting it. Legacy saved permissions without these timestamps restore an
unknown age.

### Idle session folding

`z` in the pane list toggles the persisted global idle-fold mode and clears
process-local repository exceptions. `Shift+Z` toggles only the repository that
owns the selected row—its pane's repository, or the selected collapsed
header—and leaves the global mode and other repository exceptions untouched.
Only collapsed repository headers with eligible idle
sessions are keyboard navigation targets: `Enter` expands that repository and
selects its first visible pane. Header clicks toggle local folding in either
state; expanded headers remain clickable without adding a keyboard stop. A header shows the compact hidden-session count `▸ <idle icon> N` only
when folded. Expanded headers omit the indicator, and folding does not display a
flash banner. Moving keyboard or tmux focus does not expand a group. A repository
whose sessions are all folded keeps its single header row.

Only Idle sessions without attention, unread response markers, or background
work are eligible. The known informational resume/compact markers are also
eligible; unknown wait markers remain visible conservatively. Filters and
workflow ordering still use the complete repository inventory. New activity is
visible automatically because folding only removes eligible idle sessions.

The navigation target list contains explicit pane or repository identities.
Rebuilding it preserves the selected identity; folding a selected idle session
moves selection to its repository header. Screen-to-row mappings are invalidated
together with header-click line mappings when targets change so queued mouse events cannot activate a different session
before the next frame. Local repository exceptions are pruned when repositories
disappear and do not survive a sidebar process restart; the global mode does.

### dsh selected-session snapshots

The in-repository native plugin sends bounded semantic snapshots through
`hook dsh snapshot`. `@pane_dsh_state` stores the process/start identity,
activation, revision, binding epoch and last accepted snapshot. It is queried
in the existing bulk pane read. `@pane_dsh_response` temporarily saves the
receiver-owned read/review state while a question overlays a completed reply;
it is not a second session store. Both options clear with agent state.
The existing bulk process scan includes process start times so a dead/reused
owner is removed without a per-pane process probe. See [dsh integration](dsh-integration.md).

### Antigravity selected conversation (macOS)

The official status line sends the selected parent state to `hook agy snapshot`.
The receiver compares the semantic selection and kernel owner in
`@pane_agy_state` before writing. Resize, quota and child-only changes leave
the pane untouched. Approval marks the pane waiting until the explicit flag
clears. Idle does not create an unread reply. Refresh validates the bound
process and removes stale rows under the pane lock. See [Antigravity
integration](agy-integration.md).
