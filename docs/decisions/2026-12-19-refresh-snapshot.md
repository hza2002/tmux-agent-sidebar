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
Collect repository facts for that tick and project them in pane order.
Keep response transitions, cleanup guards, activity publication and rendering
with their current owners. No raw rows or Git results survive
into the next tick. Use one startup selector so each stage includes its tested
prerequisites and has exactly one predecessor.

## Follow-up on 2026-12-25

All modes can share one Git result for sibling directories in a worktree.
Use the nearest worktree marker as a lookup hint only. Git still determines
the repository root and branch. Resolve paths independently when discovery
is ambiguous, an explicit Git environment overrides discovery, or a shared
lookup has no root. Never share across linked worktrees or refresh ticks.
The isolated refresh test checks both the number of processes and the
per-pane branch. Revert this optimization independently if grouping diverges.

Bound input draining by the same 16 ms deadline used for polling and the
earliest pending timer. Continuous input must yield to worker results and
scheduled refreshes. Individual handlers and synchronous refreshes can
still exceed this budget.

## Focus during process discovery

A private-server replay on Linux and macOS switched from pane A to B
during a delayed process scan. The bulk query had already observed A.
When B had a ready reply, bulk focus delayed review until the next tick.
For a window containing ready or reviewing replies, use the existing
targeted focus probes after inventory collection. Keep the one-query
path for ordinary windows and keep atomic guards on all review writes.
This narrows the race without moving process discovery ahead of the pane
inventory or trusting stale process evidence for cleanup.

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

Select a stage with the global tmux option `@sidebar_refresh_mode`.
Set the value and restart the sidebar to advance or roll back. Set `legacy`
and restart for the original path. Require a green isolated verifier at each
step and full verification before integration.

| Value | Exit criterion before promotion | Roll back to |
|---|---|---|
| `snapshot` | Same sessions, title observations and stale candidates with and without process evidence. One decode per input row and at least 25% lower median release time on 256 synthetic rows. | `legacy` |
| `focus` | Same focus and review behavior on private tmux. Reduce normal active-window inventory and focus reads from three clients to one. Exercise ambiguous and malformed fallback. | `snapshot` |
| `parallel` | Same groups and overrides, one lookup per distinct worktree in the fixture, at most four concurrent lookups. At least 20% lower median refresh time than `focus` with 16 distinct repository paths. Check single-path cost separately. | `focus` |

On 2026-12-25, we promoted `parallel` after private Linux and macOS checks.
Unset and unknown values use this default. Keep `legacy` as an explicit
rollback during the first release. After a release without regressions,
remove superseded modes and the redundant decoding path. Keep targeted
focus fallback, serial resolution for small inventories and parity fixtures.

[Private tmux measurements](../maintainers/refresh-measurements.md)
show input stalls with delayed Git. Keep repository resolution synchronous
for now. Ordinary Linux lookups left little input delay and macOS control
timings varied widely. If slow lookups recur in daily use, isolate read-only
resolution, discard superseded results and keep guarded cleanup and review
writes with their current owners.
