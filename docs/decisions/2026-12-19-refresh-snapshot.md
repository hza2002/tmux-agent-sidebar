# Decision: One refresh path and one sidebar toggle

## Decision updated 2026-12-25

The private Linux and macOS checks established parity for reply transitions
after adding a focus recheck. Maintaining selectable stages would require
testing multiple decoders and grouping paths for a single workflow.

Decode the bulk pane query once. Observe raw focus and titles before binding
validation and PID deduplication. If focus is ambiguous or replies can change
review state, probe after process discovery. Keep guarded cleanup and review
writes on the input thread. A failed scan cannot justify deleting pane state.

Resolve independent Git lookups with at most four workers including the caller.
A single job runs directly. Use the nearest worktree marker as a hint, leave
ambiguous paths to Git and discard all results after each refresh. Project
groups in pane order. Input draining yields at the next timer or 16 ms.
Slow Git can still block a tick. See [measurements](../maintainers/refresh-measurements.md).

## Migration

Remove `@sidebar_refresh_mode` from tmux configuration. Replace
`@sidebar_key_all` with `@sidebar_key` and `toggle-all` with `toggle`.
Remove any obsolete `auto-close` hook. Only an empty argument list starts
the TUI. Unknown commands exit with status 2. No stored user data changes.
