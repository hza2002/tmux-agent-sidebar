# Measuring the staged refresh

See the [decision and rollback table](../decisions/2026-12-19-refresh-snapshot.md).
Keep the default at `legacy` until the promotion checks pass. The intended
steady state has one observation per tick, explicit validation before
effects, and a deterministic projection from repository facts to rows.
The first three stages cut repeated work. They leave the scheduling and
durable write boundaries in place.

## Reproduction and limits

Run in this worktree with Rust, Git, Node and tmux available. The release
measurements use only generated input. The refresh fixture spawns its own
test process with private HOME, activity and tmux roots. Its PATH supplies
scripted tmux, ps and lsof. It creates disposable local Git repositories.
The query measurement uses no subprocesses.

```sh
./scripts/verify.sh full
env -u TMUX -u TMUX_PANE cargo test --release --lib inventory_projection_benchmark -- --ignored --nocapture
env -u TMUX -u TMUX_PANE cargo test --test refresh_tests refresh_focus
env -u TMUX -u TMUX_PANE cargo test --release --test refresh_tests refresh_benchmark -- --ignored --nocapture
```

### Measurements on macOS 26.7.1 arm64

Rust 1.98.0 and Git 2.56.1. Compare modes in the same executable. The
`legacy` comparator preserves the original query passes and serial Git
resolution. All modes share validation, grouping and ordering code. The
historical checkout supplied the test baseline only.

* **Decode.** 256 synthetic registered OpenCode rows with escaped prompts
  and synthetic process evidence. Ten warmups then 100 alternating pairs.
  Three runs at the snapshot step gave median 651–655 µs for legacy and
  293–294 µs for snapshot (about 55% lower). p95 varied from 8.51 to
  39.84 ms and 0.32 to 8.33 ms respectively. This measures in-memory
  projection, including output destruction. Holding all decoded rows trades
  transient memory for fewer passes. Peak memory was not measured.
* **Focus.** The scripted integration test counted inventory and focus
  commands. An active shell took 3 → 1, the sidebar or inactive window
  2 → 1, and linked or ambiguous input with an active shell 3 → 3.
  A failed bulk read still probes window state. These counts exclude
  cleanup, response writes and other consumers.
* **Grouping.** The unit fixture resolved 16 distinct paths for 64 panes
  with a concurrency ceiling of four. A lookup can still need a second Git
  command for an unborn or missing repository. The refresh benchmark times
  the synchronous `AppState::refresh` call with 16 Claude panes, local
  Git, empty process output, and no port sweep or quota worker. It rotates
  the four modes, discards four warmups per mode and compares full groups
  and focused ID on every iteration. Values below are nearest-rank p50 / p95
  for 40 samples each.

| Mode | 1 repository, ms | 16 repositories, ms |
|---|---:|---:|
| `legacy` | 168.9 / 319.7 | 911.1 / 1503.1 |
| `snapshot` | 185.3 / 387.4 | 908.3 / 1596.7 |
| `focus` | 122.7 / 270.9 | 861.2 / 1305.5 |
| `parallel` | 114.7 / 246.4 | 302.6 / 571.3 |

The 16-path median fell 64.9% from `focus` to `parallel`, clearing the
20% performance threshold in this fixture. Both use the serial resolver
for one path. The shared-path `snapshot` median was 9.7% **higher** than
`legacy`. Its microbenchmark improvement did not reliably carry over to
a whole tick. The final 16-path median of 303 ms still blocks input for
a perceptible interval.

The script fixtures include the cost of shell and file reads. Absolute
timings depend on host load. They do not predict end-to-end key latency or
performance with real tmux, ps, lsof, hooks, rendering or network filesystems.
The concurrency limit covers grouping alone. Git can still stall a tick.
Focus is sampled at bulk read time, which can be earlier than a targeted
probe. The guarded review writes are unchanged.

### Verification boundary

The initial macOS sandbox blocked Unix socket creation even in private temporary
directories. At `a8f07b0` and after the changes, `./scripts/verify.sh full`
passed formatting and strict Clippy, then stopped on the same eight Codex
control and two usage relay tests. A separate isolated `cargo test --no-fail-fast`
covered the remaining test binaries. Baseline had 1,991 passes, 10 failures
and 29 ignored. The final run had 1,998 passes, 10 failures and 31 ignored
(two new opt-in measurements). All 171 targeted tests and a separate
`cargo build --release` passed.

During the first stage, the dsh sender test also missed its wall-clock
deadline. The failure reproduced in two of three runs of the unmodified
Node test and integration from a private archive of `a8f07b0`. The separate
test-only change checks just before and at timeout, then checks disposal
and retry cancellation with Node's test clock. Three consecutive runs
passed all 15 Node cases on v24.14.0.

With private sockets available, the full verifier passed on the baseline
(2,020 tests), the refresh branch (2,027) and the integrated tree (2,089).
These counts include the separate real-tmux suites. The macOS callback
smoke and release build also passed. Concurrent builds caused intermittent
routing deadline failures on the baseline and branches. The successful
runs used stock tmux 3.8a and a short PATH without changing deadlines.

An additional private-server check compared all four modes on stock tmux
3.8a and the local 3.8 fork. Shell and sidebar focus, inactive windows,
paths containing spaces and pipes, and ready → reviewing → parked
transitions agreed. Linked windows exercised the targeted focus fallback.
The check used synthetic process output. Before default promotion, repeat
with live process evidence on Linux and macOS, including rapid focus
changes during a slow scan. Compare rendered selection and durable wait
reasons. Keep the preceding mode if any differ.
