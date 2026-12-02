# Decision: Activity-driven local usage collection

## Context

The Usage worker reads retained Codex, Claude Code and DSH records into one ledger.
Separate discovery loops made a DSH completion wait for a directory scan while
recent Codex files remained on a one-second poll even after the session went idle.
Hooks and plugins already publish pane state, but a process can exit, a file can
be appended after its completion signal, or a client can work outside tmux.

## Chosen seam

Use one session activity mailbox and one source-aware file scheduler inside
the existing Usage pipeline. Treat a session transition as a hint to check local
files. Prioritize known active and just-finished sessions, coalesce repeated
hints, allow late writes, and reconcile each supported source on a slower
deadline even if all signals are lost. File identity, stamps and the durable
cursor decide what to read. Only the elected collector writes metering records.
Codex's separate read-only local quota projection may also operate on followers.
Keep its provider state and the account refresh signal separate from usage hints.

The sidebar already samples pane state once per second. Feed session IDs and
state changes through that path. Probe up to 16 known files per source per
second during activity and for ten seconds after completion. A missing file
gets a short five-second retry cadence. While a named session is still active,
its source remains eligible for discovery every thirty seconds. With no hints,
unchanged inventories back off from thirty seconds to fifteen minutes.
Readers checkpoint complete lines or frames and leave partial tails for the
next append. DSH serves live files and historical backfill every worker pass.
Each queue can retain one decoder across batches so a large compressed frame
in one historical file cannot block live appends to another session.

When separate tmux servers share the same database and history roots, the
read-only sidebar forwards session hints over a nonblocking Unix datagram in
the private ledger directory. It renews active hints every five seconds. Only
the writer resolves paths. If a follower exits, its hints expire. If a packet
is dropped or the private ledger path exceeds the platform's Unix socket path
limit, ordinary inventory still recovers the records. Each sidebar can read
Codex quota observations locally.

The ledger records a publication revision in its existing metadata table.
Usage, attribution and coverage mutations advance the revision in the same
transaction. Cursor-only commits keep the previous revision, so progress-only
appends do not cause every sidebar to reprice its windows. A periodic
publication still ages the windows and refreshes health.

Coalescing several changes to one unit of pending work follows the
[client-go workqueue](https://pkg.go.dev/k8s.io/client-go/util/workqueue)
model. Periodic reconciliation also covers gaps a filesystem watcher would
have to handle, including dropped events documented by
[inotify](https://man7.org/linux/man-pages/man7/inotify.7.html).

## Compatibility

The source-specific readers retain ownership of their log formats, validation,
pricing evidence and checkpoint semantics. A source without a metering reader
can still supply pane or subscription state. No hook registrations, provider
requests, account schema or footer controls are added. Existing file formats
and the v2 ledger remain readable when deploying or rolling back this change.

## Verification

Exercise concurrent sessions, late and missing notifications, newly created
files, partial appends, reader takeover, idle I/O and Codex passive quota in
isolated stores. Run the full repository verifier and check release behavior
with a private tmux server and synthetic histories.
