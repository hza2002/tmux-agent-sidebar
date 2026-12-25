# Measuring the staged refresh

See the [decision and rollback table](../decisions/2026-12-19-refresh-snapshot.md).
The default is now `parallel`. The intended
steady state has one observation per tick, explicit validation before
effects, and a deterministic projection from repository facts to rows.
The first three stages cut repeated work. They leave the scheduling and
durable write boundaries in place.

## Private tmux validation on 2026-12-25

Five synthetic agents ran in separate Git repositories on a private server.
Each mode exercised sidebar focus, inactive and linked windows, and reply
review and parking. During a 300 ms process scan, switch A → B → A → B
with a reply ready on B. Before the targeted recheck, `focus` and `parallel`
still reported A. All four modes now review B in the same refresh. With no
reply transitions, focus changes after inventory can wait until the next
tick. Switching during Git resolution converged on the next tick in all modes.

Median release refresh duration in ms, six ordinary samples and four with
40 ms added to each Git invocation. These small samples include real tmux
and process discovery. The timer excludes rendering and input handling.

| Platform | legacy | parallel | legacy delayed | parallel delayed |
|---|---:|---:|---:|---:|
| macOS 3.8a | 130.03 | 89.31 | 379.36 | 189.22 |
| macOS 3.8 fork | 128.63 | 96.02 | 374.83 | 192.67 |
| Linux 3.8a | 21.94 | 16.98 | 236.81 | 103.47 |
| Linux 3.6 | 23.93 | 19.15 | 244.72 | 106.35 |

### Input during Git resolution

In the release sidebar on private tmux 3.8a, open the spawn input with
`n`. Have the Git wrapper touch a marker at lookup start. As soon as the
marker appears, use `send-keys -l` to type a unique four-character string
and poll `capture-pane -p` until it appears. Clear the string without
submitting. Medians over five trials include tmux client and polling costs.
They measure screen contents in tmux, excluding terminal display latency.

| Platform | parallel | parallel with 40 ms per Git call | legacy with 40 ms per Git call |
|---|---:|---:|---:|
| Linux | 4.9 ms | 87.7 ms | 220.4 ms |
| macOS | 34.2 ms | 116.7 ms | unmeasured |

The delayed case shows synchronous blocking. Ordinary Linux lookups left
little delay in this fixture. On macOS even unsynchronized control samples
varied from 19 to 172 ms. Profile the rest of the tick before attributing
ordinary stalls to Git. Revisit a worker if slow storage is common.

## Reproduction and limits

Run in this worktree with Rust, Git, Node and tmux available. The release
measurements use only generated input. The refresh fixture spawns its own
test process with private HOME, activity and tmux roots. Its PATH supplies
scripted tmux, ps and lsof. It creates disposable local Git repositories
and linked worktrees. The query measurement uses no subprocesses. Run the
commands sequentially on an otherwise idle host. The input experiment
requires a `sleep` that accepts fractional seconds.

```sh
./scripts/verify.sh full
env -u TMUX -u TMUX_PANE cargo test --release --lib inventory_projection_benchmark -- --ignored --nocapture
env -u TMUX -u TMUX_PANE cargo test --release --test refresh_tests refresh_focus
for run in 1 2 3; do
  env -u TMUX -u TMUX_PANE cargo test --release --test refresh_tests refresh_benchmark -- --ignored --nocapture
done
env -u TMUX -u TMUX_PANE cargo test --release --test refresh_tests refresh_input_benchmark -- --ignored --nocapture
```

### Linux x86-64, round 3 at `d138a3b`

Core Ultra 7 265K, Linux 7.0, Rust 1.99.1, Git 2.53.0, repositories on
tmpfs. Before changing the fixture, the original 16-pane release test
gave the following p50 / p95 in ms with empty ps output (40 samples).

| Paths | legacy | snapshot | focus | parallel |
|---:|---:|---:|---:|---:|
| 1 | 7.35 / 8.33 | 7.04 / 7.73 | 3.21 / 3.73 | 3.19 / 3.73 |
| 16 | 17.98 / 20.63 | 18.31 / 20.49 | 14.22 / 15.15 | 5.77 / 6.22 |

#### Whole refresh

The expanded fixture supplies one synthetic Claude process per agent pane,
plus a separate sidebar row. The first mode rotates each round, starting
with the historical default `legacy`. The timer covers `AppState::refresh`.
Every tick checks the active window, focus, pane and group counts, Git roots
and linked worktree count. The full ordered groups must match `legacy`.
Scan rows force the ten-second port sweep and verify the synthetic listener.
Other rows exclude it. The TUI background workers and renderer stay off.

Each cell is the median of three runs' nearest-rank p50 / p95 in ms,
computed separately after four warmups and 40 samples per mode per run.
Compare modes within a row. The scripts, file reads and host load affect
absolute times. Linked rows use the main checkout plus 4 or 15 detached
worktrees of the same repository.

| Panes | Repos / paths | legacy | snapshot | focus | parallel |
|---:|:---|---:|---:|---:|---:|
| 5 | 1 / 1 | 6.62 / 7.11 | 6.59 / 6.98 | 2.97 / 3.28 | 2.96 / 3.27 |
| 5 | 2 / 2 | 7.85 / 8.62 | 7.94 / 8.70 | 3.93 / 4.48 | 3.30 / 3.64 |
| 5 | 5 / 5 | 9.65 / 10.15 | 9.58 / 10.21 | 5.79 / 6.23 | 3.84 / 4.16 |
| 5 | 1 / 5 linked | 9.18 / 10.27 | 9.18 / 9.96 | 5.67 / 6.18 | 3.64 / 4.19 |
| 5 | 1 / 1 scan | 6.76 / 7.36 | 6.70 / 7.25 | 3.25 / 3.50 | 3.26 / 3.60 |
| 16 | 1 / 1 | 6.51 / 8.26 | 6.63 / 8.12 | 3.04 / 3.74 | 2.98 / 3.56 |
| 16 | 2 / 2 | 7.17 / 8.18 | 7.23 / 8.37 | 3.70 / 4.27 | 3.06 / 3.36 |
| 16 | 16 / 16 | 16.94 / 18.06 | 17.11 / 18.14 | 13.35 / 14.29 | 5.52 / 6.18 |
| 16 | 1 / 16 linked | 17.77 / 18.95 | 17.94 / 20.45 | 14.20 / 15.15 | 5.64 / 6.21 |
| 16 | 1 / 1 scan | 6.68 / 7.41 | 6.67 / 7.56 | 3.28 / 3.61 | 3.31 / 3.60 |

**Direct child commands per refresh.** The first warmup records and checks
each tool invocation. For P distinct checkout paths with a valid HEAD,
`legacy` and `snapshot` issued 3 tmux, 1 ps, 0 lsof and P Git commands.
`focus` and `parallel` issued 1 tmux, 1 ps, 0 lsof and P Git commands.
Totals fell from 5 to 3 for one path, 9 to 7 for five and 20 to 18 for
sixteen, including linked worktrees.
Forced scans added one lsof and reused ps. The separate `refresh_focus`
test confirmed the three-client fallback for ambiguous active focus.
Counts exclude setup and script helpers such as cat and sleep. Logging
stops after the first warmup. The table above uses unwrapped Git.

#### Slow Git and input

The input test wraps each real Git lookup in the same script with either
0 or 20 ms of sleep. Compare against the wrapped control, since launching
the shell and sleep has a measurable cost. A producer checks for the first
Git marker every 100 µs and sends a timestamped down action over a channel.
The refresh thread receives it after the call, moves the selection from
row 0 to 1 and queues cursor persistence. The interval starts at send and
ends after that state change. The test reports the number sent during
refresh separately, excluding late arrivals.

Measured queue-to-selection p50 / p95 in ms, one run with four warmups
and 40 overlapping samples per cell. Each distinct path here is a separate
repository. This models an input arriving during grouping. It excludes
terminal input, event dispatch, the rest of the loop and the next frame.

| Panes / paths | Sleep per lookup | legacy | snapshot | focus | parallel |
|---:|---:|---:|---:|---:|---:|
| 5 / 1 | 0 ms | 2.35 / 2.71 | 2.32 / 2.79 | 2.37 / 2.80 | 2.39 / 2.75 |
| 5 / 1 | 20 ms | 22.99 / 23.38 | 23.01 / 23.73 | 23.00 / 23.75 | 23.04 / 23.57 |
| 5 / 5 | 0 ms | 13.58 / 15.75 | 13.71 / 15.33 | 13.41 / 15.22 | 5.27 / 5.92 |
| 5 / 5 | 20 ms | 117.92 / 119.73 | 117.93 / 119.43 | 117.99 / 119.97 | 46.72 / 47.57 |
| 16 / 1 | 0 ms | 2.45 / 3.10 | 2.43 / 3.04 | 2.50 / 3.05 | 2.53 / 2.88 |
| 16 / 1 | 20 ms | 23.10 / 24.55 | 23.17 / 24.15 | 23.19 / 24.30 | 23.19 / 29.43 |
| 16 / 16 | 0 ms | 40.68 / 48.47 | 39.93 / 63.92 | 40.77 / 52.93 | 10.46 / 13.79 |
| 16 / 16 | 20 ms | 374.79 / 390.01 | 375.27 / 387.64 | 374.90 / 385.86 | 93.57 / 95.21 |

For 16 paths the injected delay added 334.1 ms to the median wait in
`legacy` and 83.1 ms in `parallel`. The latter runs up to four lookups at
once. For a shared checkout it added about 21 ms in either mode.

**Inferred bound.** The event loop polls before synchronous refresh. For a
particular call lasting D, an action arriving t into that call waits D − t
for refresh alone, at most D. With 16 slow paths, measured whole-call
p50 / p95 were 381.62 / 396.59 ms for `legacy` and 96.77 / 99.10 ms for
`parallel`. These describe that per-call bound. Individual calls can
exceed p95 and end-to-end latency includes other work. A single stalled
path can still block every mode.

#### Acceptance and rollback

* Validate `focus` first for the common shared checkout. It saves two
  clients and about 3.6 ms at the median versus `snapshot`. The 256-row
  projection benchmark cut the median by 35.6%, passing the 25% gate
  (334.9 / 392.6 → 215.8 / 243.3 µs, 100 samples each). In the table,
  `snapshot` alone moved whole-refresh medians by less than 2%.
  Further decoder tuning has low priority.
* For many paths, `parallel` cut the 16-repository median versus `focus`
  by 58.6–59.7% across runs, clearing the 20% gate. Linked worktrees
  gained 59.0–60.3%. One path uses the serial resolver in both modes.
  Preserve per-path branch identity and avoid a cross-tick cache. If slow
  Git remains a problem, measure key-to-frame latency on private servers
  before considering a worker for read-only Git resolution.
* To roll back, set `@sidebar_refresh_mode` to `legacy` and restart the
  sidebar. Unsetting the option restores `parallel` on restart.

**Verification.** The focused tests, benchmarks and a separate release build
passed. `./scripts/verify.sh full` passed formatting, strict Clippy and 11
Python tests, then stopped in the library suite before the private tmux
suites. An isolated `cargo test --no-fail-fast` recorded 2,131 passes, 35
ignored and the same 13 failures in Codex control and activity relay.
Ten reported Unix socket permission errors directly. The other three
reported an unexpected transport error, a reset and a missing relay watch.
The sandbox restrictions stayed in place.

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
