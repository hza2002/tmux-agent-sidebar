# Git collection follows the sidebar's focused path

The TUI used to fetch Git status on focus changes while the Git worker
independently resolved focus and polled. Synchronous Git subprocesses delayed
input, and a worker result from the prior path could replace newer data.

Startup still primes status for the first paint. After startup the TUI reuses
the working directory from its existing tmux focus observation and sends the
worker a target only while the Git panel is visible. The worker wakes on a
target change, coalesces pending changes, and polls an unchanged target every
two seconds. Results carry their source path, and the TUI applies them only to
the current visible target. The worker publishes local status before a PR cache
miss starts an optional network lookup. Sidebar
focus preserves the last observed working directory, including for plain shell
panes.

No user configuration or persisted state changes. Verification covers
target changes, idle polling when hidden, and stale results. Reverting the
event loop and worker together restores the previous polling flow.
