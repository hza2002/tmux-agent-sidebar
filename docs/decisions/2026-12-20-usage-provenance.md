# Decision on usage attribution and transcript copies

## Context

The [runtime account policy](2026-10-28-codex-runtime-attribution.md)
left spawned Codex requests without their own hooks unassigned. The paired
response already records the child thread and turn, root session and root
turn. The ledger also contains Claude Code sessions with copied DeepSeek
message sequences. Their session IDs differ even when the original UUIDs,
timestamps and all other metering evidence match.

## Decision

The collector reconciles identities when importing evidence. The existing
usage worker resolves account and copy eligibility when reading effective
events. The same projection serves status and all windows. The canonical
facts, counter semantics, export format, checkpoint format and database
schema stay compatible.

- Direct Codex observations always win, including explicit unknowns. Preserve
  the historical creator approximation before collection began. After that
  boundary, allow an unobserved spawned child to use the daemon account for
  the exact root turn only with unambiguous, post-spawn response evidence.
  Match the paired count in either arrival order. Resolve a direct child
  observation using the thread from its session header. A response that
  lacks a thread ID can still identify a duplicate, but cannot authorize
  inheritance. A spawned thread can also
  carry a fork marker, which must agree with the explicit parent thread.
  Require agreement with the child creator when available. A creator alone,
  a fork, a nearby timestamp or the current login cannot establish an account.
  Never use inherited identity for quota. Late observations and conflicts
  take effect on the next published query.
- For Claude Code messages without request IDs, count only one copy across
  sessions when a UUID, precise timestamp, working directory and the entire
  canonical metering evidence apart from session ID agree. Leave independent
  session identities intact in storage. Break equal-usage ties by main-chain
  preference, then the full timestamp and canonical evidence. Preserve malformed ID
  types with a scalar marker that disqualifies copies without retaining any
  object contents. Avoid deduplicating by token counts or message ID alone.
- Keep DeepSeek grouped by model. Read DSH v4 only once even when launched
  via a wrapper. Do not add new providers or private database dependencies.
  Antigravity transcript variants and shards overlap. Kimi step counters and
  subagent summaries overlap with turn records. Any future integration should
  choose a single request source and use other representations for validation.

## Replay and consistency

A logical request can have a cumulative count key and a response key. Replaying
the same count with a newly discovered response must preserve the association
between those keys, even if the old observation had no partner. Reuse either
direction of the same association. If an observation already has a different
partner, retain the new association separately. Never link an observation
to itself. Both ingestion and attribution must consider links in
both directions. Competing responses for one count prevent inheritance,
regardless of input order. A proven pre-fork copy cannot displace the original
or add a competing response. Take the event key from one real observation
and prefer the earliest of equally ranked Codex copies for window membership.
Use the same turn validation for hooks, quota and
inherited usage. Treat empty request IDs like missing IDs in Claude Code copies.

Read all database-backed status fields in one SQLite snapshot. Keep the
existing evidence format and indexes. New links commit with the checkpoint.
For a paired pre-fork count, retain both the link from the response to
the local counter and the link from that counter to its parent's counter.
These are separate associations of the same observation. Choose the
original response ahead of any copied response. On first writer open, use
stored thread, parent, boundary, turn, epoch and cumulative evidence to
repair proven pre-fork associations and reconcile the affected groups in
one transaction. This works even when no transcript survives. Leave
checkpoints and unrelated events intact. Replaying source data can recover
additional links an earlier writer discarded. Never invent a link from
equal token counts. The same transaction repairs unreachable legacy response
keys using the selected observation and revisits repeated Claude messages
that share an identity across sessions. Record `usage_provenance_v1` in
metadata only as part of this transaction. Rollback leaves the repair eligible
for retry.

## Noninteractive runs and corrections

The hook router rejects noninteractive ancestors to protect interactive panes.
Keep that boundary. A new local Codex exec rollout has another source of
evidence. Its first two records identify the account at creation and the
initial exec turn. Have the collector check this bounded prefix once, including
for previously checkpointed files. Store the exact session and turn separately
from runtime observations. Only use this inference for a matching fresh exec
turn or its verified children. Never carry it into a resumed turn. A creator
ID alone is stale on many resumed threads. See the Codex 0.179.0
[session metadata](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/protocol/src/protocol.rs#L3626-L3636)
and [exec turn](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/exec/src/lib.rs#L1459-L1469).

An explicit response turn takes precedence over stale turn context even
when the selected metering record is a count. A new task invalidates the
previous turn. Keep the historical cumulative key stable while recording
the new task in count evidence when it differs from the parser context.
Optional checkpoint fields retain a pending task and a response's declared
turn across batch boundaries. Reconciliation checks every linked response
from the owning thread once at ingestion. Record only exceptions as
`codex_turn` on the effective event, with JSON null for unresolved conflicts.
This avoids a second lookup of every linked response on each window query.
Only verified compactions may use a different child turn for inherited
attribution. Failed control reads do not establish a logout or a change of
account. Preserve explicit sign-outs, embedded execution and genuine conflicts.
Older writers collapsed these cases and discarded the individual observations.
No automatic rule can reconstruct a lost account in such a conflict.

Allow a local operator to confirm exact response identities and timestamps
with a matching creator in a separate optional file next to the ledger.
Keep these corrections visible in diagnostics and separate from automatic
inference, raw evidence, account observations, backups and quota. Ignore them
when a known account or an explicit non-account runtime wins. Removing the file
and reopening the reader reverses the corrections. No active-login fallback,
blanket date rule, private Codex database, or new hook registration is needed.

Read local confirmations without blocking on special files. Isolate malformed
hook observations, retain the faulty evidence and surface a diagnostic while
the worker continues to process other observations and usage sources.

## Verification and rollback

Use isolated replay fixtures for late and conflicting observations, ordinary
forks, ambiguous responses, and overlapping transcripts. Compare account
coverage and totals on a fixed read-only time range. The prior binary can
still open this ledger. Rolling back the reader removes inherited attribution
and copy filtering. It does not undo link repairs committed by the collector.
