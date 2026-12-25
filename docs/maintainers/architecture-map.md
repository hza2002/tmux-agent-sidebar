# Architecture and Hotspot Map

## Stable Data Flow

```text
Agent hook JSON
  -> adapter::{claude,codex,kimi,opencode}
  -> AgentEvent / AgentEventKind
  -> cli::hook handlers
  -> tmux @pane_* options + activity logs
  -> tmux::query_sessions
  -> AppState::refresh
  -> group/filter/layout derivation
  -> ui::draw
```

Keep normalization at the adapter boundary. Handlers consume `AgentEvent`, not
raw JSON or agent-specific field names. The TUI reads tmux state through the
query layer; renderers consume state and only record ephemeral layout targets.

## Extension Seams

| Need | Preferred seam | Avoid |
|---|---|---|
| New agent event | Adapter `HOOK_REGISTRATIONS` + `AgentEvent` + one handler | Parsing agent JSON in handlers |
| New pane metadata | Constant in `tmux/options.rs`, query field, typed consumer | Ad hoc `tmux show` calls in UI |
| New workflow state | Existing `PaneStatus`/wait-reason lifecycle and state submodule | A parallel status model in rendering |
| New repository ordering/filter | `group.rs` and `state/filter.rs` | Sorting independently in row rendering |
| New interaction | `app/input.rs` -> `AppState` method -> layout target | Running tmux commands from renderer code |
| New visual preference | Theme/icon option and leaf renderer | Forking the top-level draw pipeline |
| New CLI behavior | Thin dispatch in `cli/mod.rs`, implementation in a focused module | Expanding `main.rs` orchestration |

## Hotspots

### `src/cli/toggle.rs`

Owns singleton sidebar intent, creation, focus, zoom restoration, close,
duplicate consolidation, restart, and lifecycle request routing. The private
`src/cli/toggle/topology.rs` leaf owns strict empty-slot discovery, lazy slot
creation, layout-preserving reuse, and cleanup. `toggle::move_sidebar` owns
cross-window `swap-pane` orchestration and rollback. Automatic following remains
client-aware and may recover an enabled missing live pane, but never enables a
sidebar on its own.

Invariants:

- target panes are resolved explicitly;
- enabled intent is the only durable lifecycle policy; pane topology is derived;
- slots require the owned role, zero or absent PID, and empty TTY. Tmux
  versions report different dead flags for command-less slots;
- existing slot geometry is authoritative during navigation and pane-only edits;
  a window-local observer restores configured width after actual window-size
  changes, deferring while zoomed and acting only with a sole attached client;
- the width observer uses the existing lifecycle lock and strict ownership checks;
  it neither creates nor moves panes, and captured event dimensions preserve
  rapid shrink/grow notifications;
- live sidebars require the owned role plus a lifecycle token or matching PID;
- windows without a materialized slot are valid until first follow;
- restart does not change attached clients' current session, window, or pane;
- saved layout/zoom state is restored or cleared coherently;
- executable paths passed through tmux are shell-quoted;
- tests use the `TmuxClient` fixture, never a live server.

Minimum checks: toggle unit tests, `cargo clippy`, and an isolated tmux smoke for
changes to live pane lifecycle.

### `src/state.rs` and `src/state/refresh.rs`

Own central state composition and periodic synchronization.

Invariants:

- global, per-pane, and local state retain their documented ownership;
- refresh derives state and prunes stale panes without rendering side effects;
- background work stays off the input/render path;
- cursor/filter persistence cannot overwrite newer external state;
- new fields are placed in an existing topical sub-structure where possible.

Minimum checks: state unit tests plus relevant `tests/state_tests.rs` coverage.
Update `docs/state-management.md` when scope or cadence changes.

### `src/tmux/query.rs`

Owns the single bulk tmux query and conversion into typed pane/session data.
The [staged refresh](../decisions/2026-12-19-refresh-snapshot.md) shares one
decoded inventory among title observation, binding validation and grouping
into sessions. The legacy rollout path shares the same validation rules.
In `focus` and `parallel` modes the unfiltered rows also supply window and active pane
observations. Ambiguous, incomplete and linked inventories retain targeted
probes. Windows with ready or reviewing replies also recheck focus after
process discovery. The active path for Git is always the raw pane path.

Invariants:

- preserve one `list-panes -a` query for the main refresh path;
- keep field indexes and format construction synchronized;
- reject stale agent metadata conservatively;
- parsing remains independent of the rendering layer.

Minimum checks: query parser tests and any stale-process regression tests.

### `src/cli/hook.rs` and `src/cli/hook/handlers/`

Own event dispatch and durable pane-state transitions.

Invariants:

- serialize writes per pane with canonical socket identity in `pane_lock.rs`;
- Codex daemon routing is a hook leaf; shared title/process identity stays in
  `adapter/codex/identity.rs`, bounded control transport in
  `adapter/codex/control.rs`, and query rejection only applies to owned routing
  provenance; daemon inventory never supplies workflow state;
- activity storage shares server identity with serialization;
- session and turn identifiers reject stale or duplicate completion events;
- teardown clears the shared `tmux::AGENT_STATE_KEYS` workflow options in one
  tmux command batch and retains notification stamps for deduplication;
- adapter-specific payload details do not leak into handlers;
- notifications do not define workflow state independently.

Minimum checks: adapter drift tests, handler lifecycle regressions, and option
cleanup tests.

### `src/group.rs`, `src/state/filter.rs`, and `src/state/popup.rs`

Own repository identity, workflow priority, filtering, and repo selection.
Resolve Git facts within a single tick. Paths with the same nearest
worktree marker can share a lookup. Linked worktrees keep separate branch
facts even though they share a repository group. Only `parallel`
allows concurrent grouping lookups (up to four, including the caller).
Project groups in original pane order and apply hook overrides per pane.

Invariants:

- display names may change, stable repository identity may not;
- urgent, ready, working, and parked tiers remain explicit;
- status and repository filters compose rather than overwrite one another;
- popup selection stores the stable ID, not a disambiguated label.

Minimum checks: group ordering/identity tests, filter tests, and popup tests.

### `src/ui/` and snapshot tests

Own presentation only.

Invariants:

- fixed-format controls have stable widths;
- icons/colors come from the theme surface;
- click targets are generated from the same layout that was rendered;
- visual tests use complete inline snapshots;
- narrow layouts keep complete controls or intentionally omit them.

Minimum checks: relevant inline snapshots and styled color assertions. For
visual changes, inspect a real capture in addition to accepting snapshots.

### `src/usage.rs` and `src/usage/history/`

Own local metering extraction, durable history and snapshot queries. The existing
worker is the sole integration seam; `@sidebar_quota` still controls collection.
The evidence leaf allowlists fields and reconciles source identities. The store
leaf owns SQLite transactions, schema validation, collector locking, backup and
explicit maintenance. The history worker owns inventory and bounded line/batch
reading; independent diagnostics must remain available if the store fails.

Invariants:

- original transcript files are read only, and source loss never deletes history;
- runtime account observations are imported by the same collector and overlaid
  at query time. The store's `usage.sql` and `projection.rs` resolve verified
  spawned turns and copied Claude Code messages without changing stored facts.
  `exec_start.rs` verifies the bounded initial exec prefix. The collector saves
  that identity separately from observed daemon accounts. Optional exact
  response confirmations affect only the local reader. The collector retains
  both directions of count/response associations. The store's `upgrade.rs`
  reuses reconciliation to repair older associations once per database.
  The status command reads all database fields in one transaction. Quota always
  requires direct turn evidence. No hook writes SQLite or guesses
  from current auth files;
- cursor, parser context, evidence and effective events commit together;
- unknown database/normalizer versions never trigger destructive rebuilding;
- prices are derived from retained counters and event-time price books;
- render/input threads receive snapshots and health, never query SQLite;
- tests and captures use private data/state roots, never the user's history;
- changes to extraction, identity or canonical equality require replay fixtures.

The pane refresh publishes coalesced session activity through
`src/usage/activity.rs`. The usage scheduler in `src/usage/history/schedule.rs`
maps hints to discovered files, checks active and recently stopped sessions,
and schedules fallback discovery per source. The elected writer consumes
advisory hints from matching read-only sidebars. DSH inventory, its v4 decoder,
and attempt projection live in `src/usage/history/dsh_*.rs`.

Codex quota observations are ephemeral outputs of this same collector, not
metering evidence. Exact runtime attribution is revalidated on publication;
quota fields never enter canonical equality or parser checkpoints. The quota
leaf owns projection and fallback cadence; active reads reuse the adapter's
bounded daemon control transport. Both usage and quota select the daemon account.
The validated weekly quota window also supplies the account usage cycle.
Known active Codex files share the usage scheduler's metadata checks. The
bounded quota tail also recovers recent rollouts every 30 seconds. Startup
recovery requires explicit session and turn context. Read-only history followers
share quota extraction, and the elected collector writes checkpoints and
evidence. See the [usage scheduling decision](../decisions/2026-12-02-usage-activity-scheduling.md).

Minimum checks: synthetic extraction/store/collector tests, isolated crash and
maintenance checks, full verifier, and real UI captures for health changes.
Benchmarks are explicit ignored tests with temporary stores and aggregate output.

## Cross-File Contracts

| Contract | Files that must move together |
|---|---|
| Hook registration | adapter table/parser, `hooks/hooks.json`, setup output, adapter/setup tests, `tests/plugin_hooks_tests.rs` |
| Pane option | `tmux/options.rs`, hook writer/cleanup, query parser, state docs |
| Status/icon | tmux type, state filter/counts, UI icon/theme, snapshots, tmux option docs |
| CLI command | `cli/mod.rs`, implementation, README/docs when public, command tests |
| Version | `Cargo.toml`, `Cargo.lock`, `.claude-plugin/plugin.json`, tag |

## Decision Records

Create `docs/decisions/YYYY-MM-DD-topic.md` for changes to entry points, core
data flow, module ownership, or three or more hotspots, as specified in the
[fork strategy](fork-strategy.md). Use this minimal structure:

```markdown
# Decision: Topic

## Context
## Chosen Seam
## Alternatives Rejected
## Local Compatibility
## Migration and Removal Strategy
```

### Native dsh snapshot ingress

`integrations/dsh` observes public TUI selection and core session metadata.
`adapter::dsh::Snapshot` validates the protocol; `cli::hook::dsh` owns locked
ordering, process attribution and snapshot reconciliation. It does not fabricate
Claude-style events. The existing tmux query and refresh loop render the result.
`tmux::AGENT_STATE_KEYS` shares the full reset list between snapshot rebind and
stale-process cleanup. `process::ProcessSnapshot` includes process start identity
in its single bulk scan. See [the decision](../decisions/2026-11-11-dsh-observer.md)
and [installation and limitations](../dsh-integration.md).
