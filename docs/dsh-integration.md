# dsh-TUI Integration

The native Cordis plugin is maintained in `integrations/dsh` in this checkout.
It uses public dsh session events and dsh-TUI decision subscriptions. No TUI
source patch, bridge daemon, model request, or additional runtime dependency is
required.

## Install and remove

Tested contract: dsh-TUI **0.19.0**, native dsh **0.2.2-rc.1**, Node **24.14.0**.
The TUI requires Node >=24.9. Use the same Node installation that owns native
dsh when running setup, especially with fnm:

```sh
./target/release/tmux-agent-sidebar setup dsh --node /absolute/path/to/node
```

Setup registers the absolute `integrations/dsh/index.mjs` entry in the existing
`dsh-tui/cordis.patch.yml` profile and grants this component only
`session.input.intercept` scoped to `tui/input`. This grant is required even
though the observer always returns `undefined` and never intercepts input.
The runtime imports only Node builtins, so registration does not install or
upgrade any npm packages or core peers. The installer uses native dsh's existing
`js-yaml` dependency to validate the profile patch. It refuses unsupported TUI
versions, malformed documents, custom YAML tags it cannot parse, unmanaged
sidebar entries, and explicit grant denials. It preserves unrelated entries and
comments and writes `.before-sidebar` backups once. Do not concurrently edit
these files while setup is running.

Start a new TUI through the normal **dsh-TUI launcher** (the owner's `dsh`
command). The underlying native `dsh --profile dsh-tui` path does not provide
the same activation context in the tested versions and is unsupported for this
observer. Setup does not change the launcher's pinned Node version, authentication,
provider settings, session logs, or existing TUI processes.

The checkout must remain at this path. Run setup again after moving it. JS changes
require restarting affected TUI instances; Rust changes require a release build.
An already-running sidebar needs its usual explicit restart to recognize a newly
added agent type. Building does not restart it.

```sh
./target/release/tmux-agent-sidebar setup dsh --node /absolute/path/to/node --remove
```

Removal deletes the managed profile block and its persistent
`session.input.intercept` grant for `tui/input`. Other rules stay in place.
Running removal without a prior install leaves the files untouched.
Restart affected TUIs when convenient. There is no session-data migration.

## State and scope

Each TUI process owns its pane. Its selected session owns that pane's metadata;
other panes, parked sessions and children cannot overwrite it. An explicitly
selected child session is treated as the selected session. No child aggregation
is performed.

- Startup has an **Unknown** process row until public `tui/input` or
  `tui/session-switched` establishes selection. Creating an agent is not proof
  of selection. An untouched initial `--resume` can remain Unknown.
- Every switch increments a binding epoch, including same-ID rewind/resume.
  An abortable public `sessionQuery.observeSession` read restores metadata and
  turn/approval state. Live events also present in the observation are folded
  at their recorded sequence position. Old asynchronous reads are discarded.
  Historical completions restore Idle and do not generate completion notifications.
- Live turn boundaries drive Running, completion, Error or Idle on cancellation.
  Unknown future end reasons remain Unknown. Approval requests and the legacy
  question request/answer chain drive actionable waits. The question observer
  calls the original answer chain exactly once and preserves its result/error.
- Only metadata is retained and sent: identity, cwd/title, turn/wait identifiers,
  timestamps and normalized state. Prompt text, model responses, tool arguments,
  credentials and error bodies are not forwarded. Historical restoration walks
  the public event observation but copies only these metadata fields.
- The sidebar owns read/review acknowledgement. Duplicate completion snapshots
  and title changes do not revive a read reply. A temporary question overlay
  preserves the acknowledgement and transition time of the completion it covers.

Timed/continued questions, TUI authentication dialogs, account quotas, tool history,
goals/jobs and child rows are outside this increment. Another plugin that handles
input before this observer or bypasses the legacy question chain can hide that
signal. No inference from terminal text or private registry compensates for it.

## Usage

The sidebar's Usage collector reads native DSH v4 session history independently
of the pane plugin. Its existing `ds` row includes DSH and Claude Code DeepSeek
usage at the published model rates. This works with API keys and account login,
requires no additional setup, and sends no DeepSeek requests. The selected
window and cache indicators follow the [local metering rules](usage-metering.md).

Pane activity from the existing plugin selects session files for prompt local
metadata checks. After completion the collector keeps watching for ten seconds
so it can pick up delayed writes. Periodic discovery covers missed hints and
sessions outside tmux.

## Transport and lifecycle

The plugin sends a versioned JSON snapshot to the configured absolute sidebar
binary: `hook dsh snapshot`, stdin only, no shell. It coalesces changes over
100 ms, deduplicates unchanged state, permits one in-flight child and one latest
pending snapshot, kills the delivery process group after two seconds, and retries at 1/2/5/30 seconds.
Permanent protocol rejection stops reporting until restart. It logs fixed
readiness/failure diagnostics through the Cordis logger. No tmux environment
means no plugin work.

The receiver bounds input at 64 KiB and validates the schema, owner process
start time and ancestry, activation generation, revision and binding epoch under
the existing server-specific pane lock. A batch writes pane options with the
ordering marker last. Old releases cannot erase a replacement activation.
The bulk process scan supplies start times for crash cleanup; it adds no
per-pane polling process. Cleanup compares current provenance under the lock.
The observer resolves the public TUI host after component admission, using a
bounded startup retry. Restart dsh after host-service reload; automatic host
replacement is not supported. Plugin unload attempts one best-effort release.
Process liveness handles cleanup after exit.

This is a latest-state channel, not a lossless event history. During a stall,
intermediate waits/completions may coalesce. Desktop notifications are best
effort after state commit, deduplicated and suppressed for selection baselines.

## Verification

`./scripts/verify.sh full` runs the JS observer/transport/install fixtures, Rust
protocol/reconciliation tests, and isolated tmux ownership/crash tests, alongside
all existing-agent regressions. Tests never connect to the developer's tmux
server. See `docs/plans/2026-11-11-dsh-plugin-feasibility.md` for exploratory
evidence and the implementation validation section for current results.
