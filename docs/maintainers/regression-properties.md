# Regression properties

## Usage follow-up at `86d84a2`

The Rust runner now maps 64 properties to 56 commits. Of 376 non-merge
subjects at this revision, 68 start with `fix` (case insensitive) and 51 have a mapped property
(75%). The 17 unmatched subjects below are unchanged. This follow-up replayed
only the four new Rust properties. The weekly script first shipped in
`86d84a2`, so its separate Python suite uses that revision as the pre-fix control.

| Rust case | Inputs | First failed assertion on `0ccd031` |
| --- | ---: | --- |
| `4dedd1a` | 27 triples of message variants | Three sessions in a SQLite backup yielded three copies of the same 10 output tokens. |
| `4dedd1a.quota` | 25 pairs of turn signals | A response for another turn left quota attached to turn A. |
| `4dedd1a.compaction` | 18 turn and checkpoint combinations | A matching turn context broke the link between a compaction and its count. |
| `4dedd1a.spawn` | 16 subsets of four root session and turn pairs | The first observed root left its child unassigned. |

On macOS, the locked offline replay confirmed all four assertion failures
on `0ccd031` and all four passes on `4dedd1a`. The tests also passed in the
candidate tree. The parent needed the rollout fixture inside its private
store tests. To reproduce the checks from the repository root, run

```sh
python3 scripts/replay-properties.py 4dedd1a 4dedd1a.quota 4dedd1a.compaction 4dedd1a.spawn
./scripts/verify.sh full
```

Python 3.14.4 reproduced 56 assertion failures on the unmodified script at
`86d84a2`. These comprised 49 of 196 ordered window pairs, 6 of 18 signed
change cases and one mixed six-reading archive batch. In a separate SQLite
check, a list-valued plan caused the old script to roll back all six readings.
The working tree script preserved all six after source deletion and passed
all 11 Python tests. To reproduce the assertion failures, run the following
subshell (expected exit 1), then run `python3 -B tests/weekly_usage_test.py`.
All ledger rows and rollout bytes are synthetic.

```sh
(
  set -eu
  tmp=$(mktemp -d)
  trap 'rm -rf -- "$tmp"' EXIT
  git archive 86d84a2 -- scripts/weekly_usage.py tests/weekly_usage_test.py | tar -xf - -C "$tmp"
  cp tests/weekly_usage_test.py "$tmp/tests/"
  HOME="$tmp" XDG_DATA_HOME="$tmp/data" python3 -B "$tmp/tests/weekly_usage_test.py"
)
```

## Original audit at `a8f07b0`

The audit found **60 properties across 55 historical changes**. Each property
failed on the change's first parent, passed on the change and passed against
the current production code. The 60 parent failures comprised 59 assertion
failures and one reproduced subtraction overflow in the Git header.

### Coverage and limits

The base has 376 reachable commits, including 357 non-merges. A reproducible
inventory is the 67 non-merge subjects starting with `fix`, case insensitive.
**50 of 67 (74.6%)** have at least one reproduced behavior. Five more changes
outside that inventory have properties (`2733e2e`, `4ec6efe`, `6bdd260`,
`68d9037`, `fd91621`). Subject lines cannot establish how many bugs ever
existed. A commit can fix several bugs, and a single behavior can change
multiple times. The percentage measures commit coverage only.

Each property is one Rust test with a deterministic input domain. For
example, the quota row model enumerates all 1,296 four-event histories for
two providers and three outcomes. The GPT-6.2 oracle checks 450 combinations
of event time, model, tier, context size and cache share. The activity test
round-trips all 49 ordered pairs of seven label fragments. These are bounded
checks, with each property counted once.

The 17 unmatched subjects remain in the denominator.

| Reason | Commits |
| --- | --- |
| Release and CI workflows | `449e79e`, `bb1d34e`, `dc914ee` |
| Test, warning or lint cleanup | `8111bf3`, `624bf51`, `1bf90c0` |
| Retired toggle-all and auto-close paths | `f98c5c2`, `739297e`, `0dc6e99` |
| Superseded plugin link mode, usage scan policy, icon or notification rules | `bc6b26e`, `f150d22`, `502e1bc`, `f18f593` |
| No verified cross-version oracle for terminal redraw, movement timing, Git sync or the hero asset | `f2198e6`, `0cdb8b6`, `0dbd926`, `dca2e6d` |

For multi-part fixes, only the listed behavior has evidence. For example,
`28dcfa9` covers preserving state after an inconclusive process scan. Batch
counts remain outside that test. `402d120` covers the setup path, and
`4d00172` covers notification titles. The replay checks synthetic tmux and
desktop command records. Real-server lifecycle checks remain a separate
part of [repository verification](verification.md).

### Reproduction

The audit used macOS, Rust 1.98.0, Git 2.56.1 and Python 3.14.7. The complete
replay requires macOS for `374d91a`, local Git history and cached Cargo
dependencies. Use a private home for the current suite and keep the Rust
toolchain and package cache paths accessible.

```sh
git rev-list --count a8f07b0
git log --no-merges --format='%s' a8f07b0 | grep -ic '^fix'
python3 scripts/replay-properties.py dd5ffe7 6bdd260 68d9037.seconds
python3 scripts/replay-properties.py
./scripts/verify.sh full
```

The script also supports `--parents-only` and `--fixes-only` for independent
runs. It exits unsuccessfully on a compile error, a missing test, unexpected
outcome or an unrecognized failure. Inspect the printed panic for the specific
counterexample below. To count only current properties, run this from the
repository root with the existing toolchain on PATH.

```sh
(
  unset TMUX TMUX_PANE GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
  export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  root=$(mktemp -d) || exit 1
  export HOME="$root" TMPDIR="$root" TMUX_TMPDIR="$root" TMUX_AGENT_ACTIVITY_DIR="$root"
  export CODEX_HOME="$root/codex" DSH_HOME="$root/dsh" XDG_CONFIG_HOME="$root/config"
  export XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state"
  cargo test --locked --offline property_
)
```

### What the replay measures

[The runner](../../scripts/replay-properties.py) extracts each test from
this tree and adds it to private `git archive` copies. In those copies it
disables unrelated Rust unit test registrations, retains their helpers,
redirects early hard-coded activity paths and supplies inert external tools.
It requires exactly one named test per invocation. The only accepted
non-assertion failure is the specific Git header overflow at `fd91621^`.

The runner maps changed paths, field names and signatures in `adapt()`.
Some old interfaces could not accept all the evidence available today.
For example, the old title formatter lacked a branch argument, the old
pane parser lacked a process snapshot and subagent removal used the child
type before IDs existed. Each test keeps the same expected behavior.

**32 cases** use the revisions' own Cargo manifests and locks. **28 cases**
marked B use `a8f07b0`'s Cargo.toml and Cargo.lock on both sides because
older pins or test dependencies were unavailable offline. Those replays
isolate historical source behavior under the baseline dependencies. They
cannot establish behavior with the original dependency graph.

### Observed parent failures

The case key names the fixing commit. A suffix selects a second or third
property for that commit. The runner maps each key to the Rust test.
H means historical dependencies and B means baseline dependencies.

| Case | Parent | Deps | Counterexample |
| --- | --- | --- | --- |
| `3b126b3` | `bc235f3` | B | Tied repositories depended on encounter order. Charlie preceded Bravo. |
| `48249c2` | `6b14cea` | B | The default for project was a sibling named project-worktrees. |
| `9ccaf4e` | `dc914ee` | H | Tab followed by BackTab left the filter at Running instead of All. |
| `9072d6f` | `5f9344d` | H | Running and Background in separate repositories counted as one active pane. |
| `dd5ffe7` | `a1c8a70` | H | Four pipe characters became four spaces. |
| `71f71bc` | `1aafdfa` | H | An unknown MCP tool lost the description “build”. |
| `2e3c373` | `abf9be8` | H | One expanded idle row produced five keyboard targets for four panes. |
| `0e7722b` | `aba2fb7` | H | The second same-timestamp append still returned the one-character label. |
| `95d3b52` | `379c424` | H | The parser dropped a slot with an empty PID instead of treating it like zero. |
| `aba2fb7` | `402d120` | H | A dead flag of 1 disqualified a processless slot without a TTY. |
| `cc7a31e` | `4316057` | B | Reusing a 10-column slot requested a resize to 35. |
| `b15e256` | `f2198e6` | H | A standard Sol event at release was unpriced. |
| `7ccc4e6` | `1bf90c0` | B | SessionStart dropped a top-level session ID. |
| `df2f308` | `d5f2437` | B | An idle prompt in default mode was metadata-only. |
| `2de3e3c` | `3a27a34` | B | The adapter accepted WorktreeCreate and could override Claude's handling. |
| `6d0d696` | `7bfd92a` | H | A newer turn after completion retained the old ID across a timestamp carry. |
| `4f267aa` | `8662557` | H | Parent Stop lost the single running child among three tasks. |
| `3a843d9` | `b249aa2` | B | An empty task registry left child-0 on the pane. |
| `c5dc814` | `65a3335` | B | A space in the hook path split it into two shell arguments. |
| `4d00172` | `f18f593` | B | A notification for main omitted the branch. |
| `d318f02` | `b4d7c5d` | B | A plain bash process still appeared as Codex. |
| `6c43e41` | `e60d462` | B | A prompt containing x < y > z disappeared. |
| `6b1266e` | `417e80b` | B | One unknown PID and two equal positive PIDs produced three owners. |
| `28dcfa9` | `05deca6` | H | An inconclusive shell scan erased the Codex pane marker. |
| `e74bdf7` | `b51bc8d` | B | A live OpenCode child of zsh disappeared. |
| `2e3c373.width` | `abf9be8` | H | An unzoom during a 120×40 resize left both slots at 10 columns instead of 35. |
| `bb7be92` | `fc706ea` | H | An 8,388,609-byte image line opened a metering gap. |
| `d3aa6c7` | `303ae81` | H | Eight unmatched responses raised a history warning. |
| `25d0910` | `19681f2` | H | A first fetch failure reserved zero quota rows. |
| `cd98164` | `d4aadc3` | H | A 1,801-second Retry-After was shortened to 1,800 seconds. |
| `cd98164.network` | `d4aadc3` | H | The first network retry took about 364 seconds with seed zero. |
| `cd98164.cycle` | `d4aadc3` | H | One failed refresh erased a weekly boundary one second in the future. |
| `6d40fd5` | `bc6b26e` | H | A reset one second away still scheduled a 300-second wait. |
| `6bdd260` | `2848bb2` | H | Both providers returned 1,704,067,200,000 instead of 1,704,067,200 seconds. |
| `6bdd260.header` | `2848bb2` | H | The synthetic Kimi request omitted the Authorization header name. |
| `68d9037` | `71f71bc` | H | A secondary 300-minute quota was labeled weekly. |
| `402d120` | `7358276` | H | Setup printed the default hook location despite an explicit Codex home. |
| `374d91a` | `5b34500` | H | Finder in front with pane %7 focused suppressed a needed notification. |
| `7533e59` | `95d3b52` | H | The hook wrote to inherited pane %8 instead of the displayed thread on %7. |
| `abf829c` | `dd7a686` | B | Replaying saved cursor zero undid a local move to row one. |
| `6d2d510` | `eebf111` | B | Changing the Git addition color changed the reply style at width 16. |
| `782bbae` | `0d22cad` | B | Polling rewrote the repository index after only the tracked file mtime changed. |
| `e60d462` | `5b86b7c` | B | Six directories of four files each inherited the last directory's addition counts. |
| `2848bb2` | `6750733` | H | Unstaged file a lost the leading blank index column. |
| `94ddfed` | `0b97475` | H | The truncated branch left five spaces instead of two at width 24. |
| `a696238` | `bb7be92` | H | Enabling the duplicate warning removed all three cache fields at width 35. |
| `2eff156` | `6bdd260` | H | The overlay for PR 1 at width 12 appeared on row one instead of zero. |
| `5b86b7c` | `b81917b` | B | A PATH executable beat the checkout's release binary. |
| `cedb13f` | `3fac01a` | B | A checkout without a build still ran a PATH executable. |
| `1aafdfa` | `6d40fd5` | H | The plugin source returned the checkout itself. |
| `2733e2e` | `e1654d0` | B | Stopping the first Explore child in Explore, Plan, Explore removed the last. |
| `2c2b932` | `02d5583` | B | A one-column split requested horizontal placement without full height. |
| `5ddb98a` | `49532ac` | B | A two-column branch that fit exactly was lost to margins. |
| `fd91621` | `7ccc4e6` | B | A pane narrower than the PR label triggered unsigned subtraction overflow. |
| `4ec6efe` | `5823b8d` | B | Reload removed the whole after-new-window hook array instead of entry zero. |
| `7f8de33` | `1c34d53` | B | A cross-session jump selected a window without first switching clients. |
| `3310303` | `6c43e41` | B | Closing the last pane hid the duplicate-hook notice. |
| `6919535` | `5bfd9d9` | B | An unchanged plugin version concealed stale hook.sh contents. |
| `1d7aca0` | `74c0a41` | B | Ten synthetic notifications reached the recording backend in a unit test. |
| `68d9037.seconds` | `71f71bc` | H | 00:00:01 UTC parsed as midnight. |
