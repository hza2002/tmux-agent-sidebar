# Refresh measurements

The tables compare the previous serial implementation with the current bounded
parallel implementation. Only the latter is available in production.

## Private tmux validation on 2026-12-25

Five synthetic agents ran in separate Git repositories on a private server.
The checks exercised sidebar focus, inactive and linked windows, reply
review and parking. During a 300 ms process scan, focus moved A → B → A → B
with a reply ready on B. The bulk query alone reported A. Rechecking focus
after the scan let the sidebar review B in the same refresh. Focus changes
during Git resolution converged on the next tick.

Median release refresh duration in ms, six ordinary samples and four with
40 ms added to each Git invocation. These small samples include real tmux
and process discovery. The timer excludes rendering and input handling.

| Platform | previous | parallel | previous delayed | parallel delayed |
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

| Platform | parallel | parallel with 40 ms per Git call | previous with 40 ms per Git call |
|---|---:|---:|---:|
| Linux | 4.9 ms | 87.7 ms | 220.4 ms |
| macOS | 34.2 ms | 116.7 ms | unmeasured |

The delayed case shows synchronous blocking. Ordinary Linux lookups left
little delay in this fixture. On macOS even unsynchronized control samples
varied from 19 to 172 ms. Profile the rest of the tick before attributing
ordinary stalls to Git. Revisit a worker if slow storage is common.

## Scripted measurements

Run these from a shell outside tmux. The refresh fixtures use a private
child process with scripted tmux, ps and lsof and disposable Git repositories.
The input fixture simulates a queued selection during Git resolution.

```sh
cargo test --release --lib inventory_projection_benchmark -- --ignored --nocapture
cargo test --release --test refresh_tests refresh_benchmark -- --ignored --nocapture
cargo test --release --test refresh_tests refresh_input_benchmark -- --ignored --nocapture
```
