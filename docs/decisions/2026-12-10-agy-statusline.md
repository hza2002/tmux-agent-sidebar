# Antigravity pane state on macOS

Accept the interactive CLI's foreground statusLine callback as a snapshot of
its selected parent conversation. Bind to the tmux socket, pane and actual
foreground Antigravity ancestor (PID and kernel process start time). macOS
libproc permits targeted ancestry checks without spawning ps. Recheck a stale
binding under the shared pane lock before cleanup. Keep that lock alive in
the final synchronous tmux writer even when Antigravity cancels the receiver.

Only workflow changes update attention and time. Selection changes reset the
old conversation. Idle does not identify a completed reply. Keep account data
and child sessions out of pane options. The same callback can forward stdin
to the user's formatter. Restoring the original statusLine command disables
the integration. The [research reference](../plans/2026-12-03-agy-integration-reference.md)
documents hook alternatives, cancellation tests and the signed-in trial.

## macOS acceptance

On CLI 1.5.27 two signed-in TUIs in the same directory appeared as independent
rows in a real sidebar on a private socket. Verified empty startup, a model
reply, rename, new/resume, both tool approval decisions, normal exit, forced
termination and a fresh owner in the same shell pane. A private-tmux regression
in the full verifier kills the receiver with a pending write, then exercises
both a surviving and a killed final client. Oversized input still reaches the
custom formatter unchanged.

Four freshly launched idle TUIs produced 31 callbacks in a 30-second sample
starting four seconds after binding. In a second trial, after 50 seconds of
warm-up, four idle TUIs produced zero callbacks over 30 seconds. Both resize
trials produced 52 callbacks and preserved the status timestamps. Median
bridge-plus-formatter times were 23.8 and 28.6 ms, with p95 of 28.6 and
51.2 ms respectively. A separate paired trial compared the same 34 resize
payloads with the existing formatter alone and with the bridge: median paired
overhead was 9.3 ms. Timings are local elapsed time per invocation, excluding
the provider's scheduling and the sidebar refresh interval.
