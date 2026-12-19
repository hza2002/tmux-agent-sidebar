# Decision: Build one pane inventory per refresh

## Context

Structural refactor starting at `a8f07b0`. The event loop calls
`AppState::refresh` synchronously once a second and on SIGUSR1. The same raw
tmux lines pass through up to three decoders. Separate focus probes can
sample different instants. Grouping starts Git processes serially while
building rows. These costs recur even when no hooks fired.

## Chosen seam

Keep the hook → tmux → state → UI direction. Give each refresh a short-lived
inventory. Decode the bulk response once, observe focus and title prerequisites
before agent filtering, then validate bindings and build the session hierarchy.
Collect repository facts once per distinct path for that tick and project them
in pane order. Keep response transitions, cleanup guards, activity publication
and rendering with their current owners. No raw rows or Git results survive
into the next tick. Use one startup selector so each stage includes its tested
prerequisites and has exactly one predecessor.

## Alternatives rejected

A daemon, new durable store or cross-tick Git cache introduces a second source
of truth or invalidation rules for moves, branch changes and linked worktrees.
Moving the entire refresh to a worker would also move destructive cleanup and
focus transitions across input events. First isolate reads and measure them.
The event loop still waits for this work.

## Local compatibility

Preserve the public query and grouping APIs, pane wire format, one bulk
`list-panes -a`, process evidence, grouped-session PID deduplication, hook
overrides, sort order and all refresh cadences. Use the existing targeted tmux
probes whenever the inventory cannot establish unique focus. Keep normal
behavior on an absent or unknown option. No hook or storage migration.

## Migration and removal strategy

Each row is an opt-in value of the global tmux option `@sidebar_refresh_mode`.
Set the value and restart the sidebar to advance or roll back. Unset the option
and restart for the original path. Require a green isolated verifier at each
step and full verification before integration.

| Value | Exit criterion before promotion | Roll back to |
|---|---|---|
| `snapshot` | Same sessions, title observations and stale candidates with and without process evidence. One decode per input row and at least 25% lower median release time on 256 synthetic rows. | `legacy` |
| `focus` | Same focus and review behavior on private tmux. Reduce normal active-window inventory and focus reads from three clients to one. Exercise ambiguous and malformed fallback. | `snapshot` |
| `parallel` | Same groups and overrides, one lookup per distinct path, at most four concurrent lookups. At least 20% lower median refresh time than `focus` with 16 distinct repository paths. Check single-path cost separately. | `focus` |

Keep legacy as the shipping default. Before changing defaults, repeat on
supported tmux versions and both CI Linux and macOS, including focus churn
and slow filesystems. A regression blocks promotion of that stage and its
successors. After a release with a promoted default and no compatibility
regressions, remove superseded modes and the redundant decoding path. Keep
targeted focus fallback, serial resolution for small inventories and parity
fixtures. Drop any stage that fails to justify its ongoing cost.

[Reproduction, measured costs and outstanding checks](../maintainers/refresh-measurements.md)
cover all three stages. The next decision would be whether to move read-only
repository resolution off the input thread. Require evidence of input stalls
on private tmux first. Any worker must discard superseded results and must
leave guarded cleanup and review writes with their current owners.
