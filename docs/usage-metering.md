# Local usage and historical prices

Quota and Usage share one footer and the ` Usage` header, controlled by
`@sidebar_quota`. Compact mode omits the header entirely to preserve data rows.
Quota reports provider remaining percentages and reset countdowns. Usage reads
local session logs in the existing background worker; it is not a vendor bill
or an account-wide usage report.

## Windows and interaction

Codex has two scope rows. `cx账号` (first) selects the local running daemon's
ChatGPT account via a bounded read-only `account/read`, refreshed every 30s and
on requested refreshes. It never substitutes the current `auth.json` when the
server cannot be read. `cx全部` counts all local Codex metering records.

Runtime prompt/stop observations are matched by exact session and turn IDs.
Before the persisted attribution boundary, unobserved records retain the creator
account as a historical approximation. After it, a spawned request can use
its exact root turn, and a fresh local exec run can use its initial turn
under the checks below. Conflicts remain unresolved by automatic inference.
Control errors supply no observation. An explicit sign-out, API-key login or
embedded runtime supplies an observation with no official account. Account observations
assume one official account in the shared daemon and third-party providers
using `--no-daemon`. They cannot verify provider billing or custom per-thread
routing inside that daemon. Records with no account remain in the all-accounts
row. DeepSeek keeps its model-based spend bucket.

`usage-history status` exposes effective account counts, unassigned counts,
runtime turn counts and the attribution boundary. The `projection` object
separates direct observations, historical estimates, verified daemon children,
initial exec turns, their children and operator confirmations. These counts
sum to the assigned Codex events. `codex_unassigned` breaks the remaining
events down by missing or conflicting evidence, explicit non-account runtimes,
creator mismatches and unverified lineage. `claude_copies_skipped` counts
Claude Code transcript copies excluded from totals.
The top-level `events` count includes all stored events before these checks.
One SQLite read snapshot covers the database fields of a status report. The
pending count includes every unmatched response. The sample shows up to 20.

The account row owns `本期`: the weekly reset timestamp belongs to one account,
so there is no shared cross-account cycle. Its windows are `本期` then
`当天`, `24h`, `7d`, and `30d`. The all-accounts row has rolling windows only.
The DeepSeek row keeps its own window. Today means local midnight through the
scan timestamp; 24h, 7d (168 hours), and 30d (720 hours) are elapsed windows.
A failed quota refresh retains the last known cycle boundary only for the same
account. An expired, missing or differently attributed boundary leaves `本期`
unavailable. A successful response without a weekly window, or a missing
subscription, clears the boundary. Each boundary carries the account selected by
the validated quota projection; the usage worker uses it only for that daemon
account. The subscription quota display shares that daemon identity. Exact-turn
attributed local quota observations normally refresh its percentages; bounded
`account/rateLimits/read` calls on the same daemon supply fallback snapshots.
Both local observations and active responses can establish the weekly cycle.
Only an account or boundary change requests a cycle recomputation. See
[quota recovery policy](state-management.md#quota-failure-recovery).

Click a provider's window label to advance only that row. The header keeps a
static `Usage` title and a right-aligned control group. Its interval control is
`󰬁当天`, `󰬁24h`, `󰬁7d`, or `󰬁30d`: the `t` glyph and the shared window label
share that window's color and both advance every usage row when clicked. The
control cycles through `本期` (account row = 本期, both other rows = 当天),
`当天`, `24h`, `7d`, `30d`, then back. A custom row combination shows `󰬁混选`
in a neutral color; the next interval click returns to `本期`. A dim leader
line connects the title to the control. Clicking `󰫮日均` toggles the row-level daily mode for
every eligible row. The plain `t` and `a` keys perform the same two actions;
`本期` is selected by clicking the account row's label, and the `Usage` title
itself is not clickable. The `󰬁` / `󰫮` glyphs are the Nerd Font Material
Design `alpha_t` / `alpha_a` icons.

Click an amount or token to toggle that row between total and daily rate. The
mode is row-level: amount and tokens switch together. Rows add no marker; the
header's `日均` control brightens while any eligible row is in daily mode,
including scopes temporarily hidden by height pressure, and is hidden when none
supports it, so numbers carry no `均` suffix. Compact
mode omits the header and therefore has no daily indicator. Daily mode is
available on `本期`, `7d`, and `30d`. `当天` is a partial day and `24h` would
equal the total itself, so both stay total-only. Missing prices leave the
amount in total mode while its tokens can still switch.

Daily rate is observed usage multiplied by 86,400 seconds and divided by the
observed interval. `7d` and `30d` use their fixed durations; `本期` uses the
elapsed part of the seven-day cycle, so early in a cycle it is a partial-window
normalization, not a forecast. Stale snapshots retain their original
denominator. Zero-duration windows stay in total mode until data is available.

Usage rows align on fixed field budgets: name/window 6 cells, amount 4–8
(growing only for unusually large daily rates), tokens 6, cache 6, and a
right-aligned 4-cell tail (`账号`/`全部`/`高峰`/`低谷`). Row amounts omit
thousands separators so the normal budget is eight cells (`¥9999.99`); the
`usage-history` output keeps grouping. Columns do not expand token precision or
stretch with value changes; the only elastic space is the gap before the tail.
Narrow views drop the optional warning, then cache, then shorten `cx本期` to
`cx周` and `ds当天` to `ds天`. The scope tail is never dropped. Missing values
use `--`; real zero usage uses `0`, with no invented unit.

The DeepSeek row ends with the current price period (`高峰` or `低谷`), without
an icon or `ds` prefix. The signal describes the current instant, never the
historical window's rate. Reset countdowns live on the subscription quota rows,
not on usage rows.

Only rendered label, amount, and token text is clickable, including complete
wide characters; padding, cache, the daily control, and the tail are
informational. Clicking them neither switches windows nor refreshes quotas or
selects a pane behind the footer. Targets are rebuilt and cleared every frame.

Usage only occupies spare agent-list space. Height pressure drops the
all-accounts row before the account row; subscription quota remains available.
Codex rows follow the DeepSeek field order: name/window, amount, tokens, cache
hit rate, then the scope or period tail. Existing subscription rows keep their
manual quota-refresh action, including when a subscription has only a weekly
window. `cx24h`, `cx7d`, and `cx30d` name rolling windows.
The database glyph `` identifies cache-hit rate in both full and narrow modes.
Codex amounts are bold and indicate subscription utilization: daily average USD
up to 25 is muted, up to 75 blue, up to 150 aqua, and above 150 green. These fixed
bands were calibrated once from ten complete active days: median about USD 58
and upper quartile about USD 151. They do not drift with each refresh. Cycle
averages use elapsed days rounded up, with a one-day minimum. Colors indicate
API-equivalent usage, not actual profit or subscription charges. DeepSeek retains
its separate spend-warning ladder. Incomplete amounts remain muted. The
estimation assumptions are documented below and inspectable with
`usage-history status`.

## Coverage and unavailable costs

The DeepSeek row combines recognized models in local Claude Code, Codex and
native DSH sessions. For dsh-TUI the source is `$DSH_HOME/sessions`, defaulting
to `~/.dsh/sessions`. Changing DeepSeek logins or API keys keeps these
contributions in the same row. Each request uses the published price for its
recorded model and time. A custom endpoint may bill differently. Metering
requires no DeepSeek credentials or account requests.

Claude Code sidechains contribute their own usage. Missing, null and empty
request IDs are equivalent. Without a request ID, two sessions can contain
copies of the same DeepSeek response. The projection
counts one copy only when the message UUID, timestamp at millisecond precision
or better, working directory, sidechain flag, model and all other canonical
fields apart from session ID agree. A shared token count alone has no effect.
Wrappers such as `dst` that launch DSH and use its session files contribute
through that same DSH source.

DSH v4 sessions can be plain JSONL or checksummed Zstandard frames. The reader
counts each settled model attempt once, including measured retries. It skips
inherited fork history and includes the child's own requests. A reported token
total can remain known when its cache split is missing. Incomplete amounts
carry `?`, unavailable cache percentages show `--`, and an unpriced model
still contributes its known tokens. An interrupted call with no counters marks
its window incomplete. Persistent history warnings cover malformed input and
unresolved model attribution. `usage-history status` reports effective DSH records, unpriced
records and attempts with unassigned models. See the [DSH metering decision](decisions/2026-12-02-dsh-usage-history.md).

For Codex, a direct child observation always takes precedence, including
an unknown or conflicting one. Otherwise the selected event must have one
unambiguous response with matching child thread, turn and parent thread.
Both must follow the creation of the child. The collector preserves a newly
proven response link when the same count reappears. Competing responses
linked through one count block inherited attribution. Pre-fork copies cannot
replace the original. The response must name that parent as the root session
and identify a distinct root turn. A different child creator account blocks
this fallback. A compaction response uses its explicit turn even if the
preceding turn context has yet to change.

Local `codex exec` runs do not own interactive panes. The collector checks
the first two records within a 128 KiB prefix, including a one-time check
on older checkpoints. The initial root task must start within one second
of a new account-scoped exec header, with matching session, thread and
turn identities, explicit exec origin and trigger, and no fork or parent.
The creator must agree with the event. This is a local inference limited to
the initial turn and verified children. It never extends to a later resume.
Conflicting starts invalidate the inference. Ordinary forks and ambiguous
responses remain unassigned. Quota still requires a direct observation for
the candidate's own turn. See the
[usage provenance decision](decisions/2026-12-20-usage-provenance.md).
No view claims account-wide billing completeness.

### Explicit local confirmations

When independent evidence resolves an otherwise missing or conflicting
response, a local operator can add `usage.confirmations.json` next to
`usage.sqlite3` (mode 0600). It contains a JSON array of objects with
`session`, `response`, `ts` (event epoch seconds) and `account`. All four
fields must match the exact stored response key, event time and creator.
There are no wildcard or date-wide assignments. Known observations, explicit
non-account runtimes, mismatched accounts and unverified lineage take priority.
`codex_confirmed_events` counts matches separately. A malformed, duplicate,
symlinked, nonregular or oversized file (over 4 MiB) is ignored as a whole and reported
through `invalid_confirmations`. Reopen the reader after changing or removing
the file. Store it separately from SQLite backups and evidence exports.
Confirmations never change raw observations, quota, prices or aggregate usage.

### Persistence

Hooks spool allowlisted observations beside `usage.sqlite3` in the private
`usage.attribution/` directory. Only the existing collector writes SQLite; it
imports at most 256 spool entries per pass, commits before deleting each input,
and retains conflicting observations as unknown. An observation must include
the `account` field, including an explicit `null` when no account applies.
Malformed entries stay in place and raise an `attribution` issue. Changed files
can be retried on the next pass. Unchanged invalid data does not consume a
batch slot. Correcting and successfully importing the file clears its issue.

The ledger uses additive `codex_turn:` and `codex_exec:` metadata with
`codex_attribution_since`. Late observations affect the next query without
transcript replay. SQLite backups retain the overlay. JSONL exports include
`runtime_attribution` entries alongside the original evidence and events.
An optional `codex_turn` on an effective event records a corrected turn or
an explicit null when the evidence conflicts. Quota never uses this field.

On first writer open, a one-time transaction repairs provable fork links,
resolves outdated turn selections and reselects repeated Claude messages
shared across sessions. A large history can delay the first usage update.
The transaction preserves source cursors, earlier observations and schema
compatibility. Missing evidence cannot be recreated from matching counters.
Use a binary with the current projection for account reporting.
See the [runtime decision](decisions/2026-10-28-codex-runtime-attribution.md).

`?` marks unpriced records; a displayed amount with `?` is only the priced
subtotal. If none of those records can be priced, show `$--?`, not zero. Explicit
unrecognized service tiers, unsupported cache-write semantics, unknown models, and missing
historical prices remain unpriced. Image generation charges are not inferred
from text-model usage. `!` indicates an observed source-read or parsing failure.
An idle source is not stale solely because no new event appeared.

Tier selection follows historical `thread_settings_applied` events and explicit
`turn_context.service_tier` fields. A context that omits the field preserves the
last settings event; an explicit null clears it. `default` maps to Standard.
When no tier is recorded, use the Standard API-equivalent baseline and disclose
how many records used that assumption in `usage-history status`, without an unpriced marker.
Model and event time determine the price version; provider routing and account
identity do not gate this estimate. Explicit Fast/Ultrafast settings retain their
versioned factors, and explicit unsupported tiers remain unpriced.
These events record the selected mode, not proof of the server-served tier;
Fast downgrades can therefore differ from this API-equivalent estimate.

## Historical price maintenance

`src/usage/pricing.rs` is the single production price book. Each `PriceVersion`
has a model, half-open effective interval, base rates, optional peak schedule,
optional long-context rates, and service-tier factors. A peak schedule owns weekday bits, local hour
intervals, and its UTC offset. Current DeepSeek schedules use UTC. Do not use a
fixed-offset schedule for a timezone with daylight-saving transitions without
adding explicit transition support and tests.

Choose the version by event time first, then apply its schedule. Append normal
price changes and close the previous interval at the new boundary. Never
rewrite old rates or peak hours to represent a new commercial price. Explicit
historical corrections increment `REVISION`, document the reason, and retain
the previous revision in repository history so estimates remain reproducible.
Reject overlapping intervals; missing intervals remain unpriced. All token/rate
products use integer arithmetic, with rounding after aggregation. The existing
DeepSeek presentation converts the final sum to its established CNY view model.

OpenAI sources checked on 2026-10-26:

- [GPT-6 Astra](https://developers.openai.com/api/docs/models/gpt-6-astra):
  Standard rates and long-context threshold. The initial version starts on the
  release date (2026-09-03). Before the verification date, this is an explicit
  baseline assumption that the published rates were unchanged, not a verified
  historical price. Details disclose this whenever the selected window uses it.
- [GPT-6.1 Sol](https://developers.openai.com/api/docs/models/gpt-6.1-sol):
  Standard and long-context rates.
- [Fast mode](https://developers.openai.com/api/docs/guides/fast-mode):
  selected mode can differ from the actual served tier.
- [API changelog](https://developers.openai.com/api/docs/changelog): Sol's
  2026-09-29 release establishes its initial Standard short-context rates.

Revision `2026-12-12.1` adds [GPT-6.3 Astra](https://developers.openai.com/api/docs/models/gpt-6.3-astra)
from its [2026-12-11 release](https://developers.openai.com/api/docs/changelog).
Standard input, cached input and output cost $8, $0.40 and $40 per million
tokens. Above 272K input tokens the entire request uses $16, $0.80 and $60.
Fast doubles these rates. Ultrafast is unsupported and remains unpriced.

OpenAI sources checked on 2026-11-18:

- [GPT-6.2 Astra](https://developers.openai.com/api/docs/models/gpt-6.2-astra):
  Standard $8 input / $0.40 cached input / $40 output per 1M tokens. Above
  272K input tokens, input and cache rates double and output costs 1.5x.
- [GPT-6.2 Sol](https://developers.openai.com/api/docs/models/gpt-6.2-sol):
  Standard $2 / $0.10 / $10 with the same long-context rule.
- Both start at the 2026-11-18 release; no historical backfill applies.
  Ultrafast is 3x Standard through 2027-02-28 Pacific time and 6x from
  2027-03-01, so the book closes the first interval at that boundary.

Revision `2026-10-26.2` corrects the initial Astra coverage: verification time
is provenance, not an effective date. This approved initial baseline backfill
does not permit filling future gaps or overwriting historical versions with
new prices. Unknown models and records before model release remain unpriced.
The row amount's `?` marks an incomplete total; `usage-history status` reports
missing prices, unknown tiers, and unsupported cache writes. The shared footer
title is ` Usage`; local-log scope is documented above and in that status output.

## Runtime and recovery

Codex, Claude Code and DSH share the usage scheduler. Existing hooks and
plugins publish pane activity. The collector checks known active session files
about once per second and keeps a ten-second watch after completion to catch
late writes. Only changed files enter the incremental reader. Activity for an
unknown session can bring forward discovery for that source. While a named
session is active and its file has yet to appear, that source reconciles at
least every 30 seconds. Fallback discovery starts at 30 seconds and backs off
to fifteen minutes while the source stays
unchanged, which recovers missed signals and work outside tmux.

`@sidebar_quota off` stops collection. Layout-driven footer hiding keeps it
running. One collector owns the history lock. Sidebars using the same ledger
and roots can forward advisory activity across tmux servers, and only the
collector reads those hints into its usage schedule and writes the ledger.
Different roots are reported as a coverage difference.
The collector and its readers recompute window totals promptly when recorded
usage, attribution, quota or coverage changes. Cursor and heartbeat writes
leave totals cached until the normal refresh advances the rolling windows.

Window queries use an exclusive end timestamp. If a record is written during
the observation second, the worker schedules the next snapshot one second
later so the record appears as soon as that second is inside the window.

Codex passive quota also runs in read-only sidebars. Changed known files can
trigger prompt checks. A separate 30-second recovery tick checks a bounded set
of recent rollouts and checks today's and yesterday's live rollout directories
for new files. Startup quota recovery requires explicit session and turn
context and retains the original observation time.

The worker imports every available supported JSONL file, including old-mtime
files and archived Codex sessions. Recent files are prioritized; historical
backfill resumes at complete-line or verified-frame checkpoints and interleaves
recent refreshes. Incomplete final lines or frames wait for more bytes.
Verified frames preceding a damaged tail remain usable. Sources are read only.

History lives at `$XDG_DATA_HOME/tmux-agent-sidebar/usage.sqlite3`, or
`~/.local/share/tmux-agent-sidebar/usage.sqlite3` when XDG is unset or relative.
The private store retains allowlisted metering evidence and effective events
without automatic expiry. Source deletion does not delete history. No prompts,
responses, tools, credentials, or project contents are archived. Original cwd
is context only; directory renames are not matched into a project identity.

Counters, model/tier context, and event identities remain available for
historical repricing. Same-event supplements update one effective contribution;
conflicting evidence preserves the prior selection and raises an issue. Weak
identities and unavailable fork parents raise issues. Unmatched response usage
stays excluded from totals and visible in `usage-history status`; it does not
raise an incomplete-history notice. An unmatched response usually means an
interrupted turn or killed subagent whose count can never arrive, so the
evidence remains pending for a later count or compaction partner without
presenting an unactionable persistent warning. Storage and parsing failures
still surface immediately.
Price-only changes recompute from retained records without original transcripts.
Future normalization changes require a deliberate backed-up migration; the current
binary refuses unknown schema or normalizer versions rather than guessing.
The first v2 writer creates a verified `backups/usage-before-schema-v2-*.sqlite3`
next to the ledger and upgrades it transactionally, preserving v1 events and
checkpoints. Restart older sidebar readers when adopting the new binary.

Unchanged files require only metadata checks. Appends validate prefix and cursor
boundary fingerprints; detected replacement/truncation/same-size rewrites reparse
the source without deleting retained history. Arbitrary middle edits followed by
growth can evade these bounded checks. The 8 MiB raw-line limit prevents unbounded
allocations. An oversized line raises the persistent incomplete-source warning
only when it contains a field the extractor could use; a line that cannot carry
metering evidence, such as an inline screenshot, is skipped without claiming
incomplete coverage. There is no full-transcript archive or integrity scan.

The Usage header marks imports and failures. Persistent failures also appear in
the existing header notices indicator and popup, even when the footer cannot fit.
A failed first read does not display zero usage; later failures retain the last
usable snapshot with an error. Diagnostics are independent of SQLite and live at
`$XDG_STATE_HOME/tmux-agent-sidebar/usage-history.log` (fallback
`~/.local/state/tmux-agent-sidebar/usage-history.log`), with one rotated 5 MiB log.
Diagnostics include locations and sanitized causes, never complete source lines.

Inspect and maintain history using the installed binary:

```bash
tmux-agent-sidebar usage-history status
tmux-agent-sidebar usage-history backup /absolute/new-backup.sqlite3
tmux-agent-sidebar usage-history export /absolute/new-evidence.jsonl
```

Backup/export refuse to overwrite an existing destination. Backup uses SQLite's
consistent backup API; copying only a live database file can miss WAL contents.
Export contains versioned evidence and selected interpretations, not a supported
restore format. Long operations have a cooperative 60-second deadline and remove
only their own incomplete output on failure.

To explicitly clear history, stop every collector first, then run:

```bash
tmux-agent-sidebar usage-history purge --all --confirm
```

Purge makes and validates a private backup before clearing records and cursors.
If backup fails, purge stops. Existing source logs will be imported again when
collection resumes. Source files are never deleted. Ordinary cache cleanup must
not delete this database, which may be the only surviving usage history.

For offline restoration: stop all collectors and CLI readers; preserve the old
database and any matching `-wal`/`-shm` sidecars together in a separate directory;
install a verified backup at the original database path with private permissions
and no unrelated sidecars; run `usage-history status` before resuming collection.
Never delete a WAL as a generic repair step. Corrupt/unknown-version files are
preserved, not automatically rebuilt. Cloud backup/synchronization is external
to this project; do not synchronize an actively opened SQLite database as one file.

Import completion covers available sources, not an account-wide completeness
claim. Logs deleted while no enabled sidebar ran cannot be recovered. See the
[durable history decision](decisions/2026-10-26-durable-usage-history.md).

## Verification fixture

Build `cargo build --release --example usage_preview`, then run
`fixtures/scenarios/usage-focus/scenario.sh <temporary-output-directory>`.
The fixture uses the real renderer with deterministic in-memory state, no
workers, credentials, network, or developer session logs. It captures full, narrow, wide (7d), daily-average, compact, and off-peak views
on an isolated tmux server. The existing HTML capture
parser drops RGB colors and treats wide characters as single cells; use the
raw `.ansi`/`.txt` captures and inline Ratatui snapshots to verify color and
column alignment rather than interpreting those export artifacts as UI defects.

Quota errors retain their existing short marker position. When known, the
marker distinguishes DNS, connection, TLS, certificate, timeout, local-process,
and HTTP 5xx failures. Narrow layouts omit the age before clipping the reason.
The isolated Usage fixture also captures quota errors, history errors (including narrow and popup views), and history import state.

## Weekly Codex estimates

Run from the checkout with Python 3.10+ after building the release binary.
The script reads the local sidebar ledger and original rollout offsets.
It never queries a remote machine or changes the ledger. Preserve a snapshot
before removing rollouts. The sidebar must have collected usage on each device.

```sh
./scripts/weekly_usage.py                         # last 35 days, all accounts
./scripts/weekly_usage.py --days 90 --csv > weekly.csv
./scripts/weekly_usage.py --account 1234abcd      # use the displayed tag
./scripts/weekly_usage.py --save laptop.jsonl     # on the laptop
./scripts/weekly_usage.py --merge laptop.jsonl    # after copying the file here
./scripts/weekly_usage.py --offline --merge laptop.jsonl --merge desktop.jsonl
python3 -B tests/weekly_usage_test.py
```

Each row groups one projected account and weekly reset timestamps within five
minutes of the earliest in the group to tolerate clock jitter. The displayed
reset is the median in local time. Nearby resets may be merged. Early resets
can produce overlapping windows. Treat each row as a set of observations,
without assuming the account reached 100% or the advertised reset occurred.
The first window can be truncated by `--days`, which applies only to local reads.

- `used%` shows the observed range. `seen_USD` sums priced, assigned events
  with weekly snapshots, including partial blocks. `unpriced` counts events
  without a usable historical price. Missing accounts and missing snapshots
  are excluded and counted on stderr. Those categories can overlap.
- `jump_pp` sums jumps over one percentage point. After a jump or an unpriced
  request, sampling restarts at the next observed advance. Stale readings below
  the running maximum do not count as new progress. A jump can reflect missing
  data, concurrent work or a single expensive request. Other devices can also
  consume quota gradually without causing a visible jump.
- `blocks` counts complete nonoverlapping five-point samples between observed
  advances. Each sample divides recorded USD by the percentage change and
  multiplies by 100. `est100_USD` is their median. `astra63_USD` uses only
  blocks entirely on standard GPT-6.3 Astra. Each estimate requires at least
  three eligible blocks and no known plan conflict. Missing activity can bias
  both estimates low. These figures describe API-equivalent value for this
  workload, not subscription payments or a guaranteed allowance.

The internal `usage-history weekly-data <unix-start>` stream contains private
IDs and paths. Use the script's `--save` for transfers. It creates a new
owner-only file containing hashed account and event keys, timestamps, model,
tier, cost and quota observations. Keep these files private. `--account` also
filters saved events. Merging deduplicates identical event keys and drops
conflicts. Distinct keys for the same work cannot be reconciled automatically.

### Reading the estimates

- `left_USD` uses the unrounded whole-window estimate and highest observed
  percentage for the latest observed window per account, only before reset.
  Offline data can be stale. A newer window supersedes an earlier one even if
  the new sample is too small for an estimate.
- `confidence` grades the consistency of `est100_USD`. It is a heuristic.
  High requires ten blocks, no jumps and median absolute deviation (MAD)
  within 10% of the median. Medium requires five blocks. Unpriced events,
  a zero median, jumps totaling at least five points or MAD above 20% force
  low. Smaller eligible samples are low. Even high cannot rule out steady
  activity on another device.
- `change%` compares medium or high estimates against the previous qualifying
  window in the report with the same account, known plan and single known
  model and tier. An absolute change of 20% or more adds `!`. Changes in
  caching, task mix or device coverage can cause the same signal as a change
  in provider limits.

### Automatic local archiving

Run `./scripts/weekly_usage.py --archive` once, then schedule the same command
with `--days 8` daily using a user scheduler such as launchd. Use absolute
paths for Python and the script. Set the same XDG data home as the sidebar.
The eight-day overlap catches late arrivals and missed runs. For longer gaps,
increase the lookback while the original rollouts still exist.

The archive under `$XDG_DATA_HOME/tmux-agent-sidebar/weekly-reports/quota.sqlite3`
(default data home `~/.local/share`) keeps hashed event keys, timestamps and
weekly readings. Repeated runs insert only missing keys. Local reports read
it automatically and still require the ledger for accounts and prices. Keep
a separate `--save` snapshot for standalone offline analysis or transfer.
No archive is copied to another machine automatically. The archive persists
independently of ledger purges. To remove it, stop the scheduled task first,
then remove the archive file while no reports are running.
