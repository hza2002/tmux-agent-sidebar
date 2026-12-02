# Decision: in-repository dsh observer

## Context

The owner authorized implementation of the pure-plugin design, with the plugin
maintained in this checkout. dsh-TUI selection is distinct from core session
creation. Preview APIs and request-answerer ordering require explicit tests.

## Chosen Seam

Ship a dependency-free ESM Cordis plugin under integrations/dsh. Normalize
versioned snapshots in adapter/dsh and reconcile them in a dedicated hook leaf
under the existing pane lock. Reuse tmux options and the bulk query. The dsh
snapshot is a separate normalized ingress, not a sequence of fabricated Claude
hooks. Process ownership and selected-session binding are separate; initial
selection is Unknown until a public input or switch event establishes it.

Use core turn/approval events and a transparent legacy-question wrapper. No
model requests, transcripts, quota collection or child rows are required. Child
and parked-session events cannot replace the selected session. Child aggregation
and timed question support remain outside the first release.

## Alternatives Rejected

No TUI fork, private imports, discovery-file polling, terminal capture, permanent
bridge process, or extra hooks framework. Bounded asynchronous command delivery
is adequate for semantic changes. No per-token process spawning.

## Local Compatibility

Preserve all existing agent handlers. New provenance carries live process start,
activation and sequence identity; duplicate snapshots cannot revive reviewed
replies. Cleanup must compare provenance under the pane lock. Installation uses
a local package from this checkout and preserves unrelated profile/grant data.
The user's dsh launcher and Node selection remain unchanged.

## Verification, Migration and Removal

Run dependency-free JS fixtures, Rust regressions, isolated real tmux lifecycle
checks and the full repository verifier. Validate profile loading in a disposable
home without account credentials. Restart TUI instances after plugin installation;
do not interrupt live sessions. Remove only this plugin's row/grant/package to
roll back; no session-log or account migration is involved.

## Follow-up: liveness ownership

The port refresh must not reclassify query-validated dsh panes by executable
name. Node does not match the `dsh` label. The query owns dsh PID/start/ancestry
validation and cleanup; port discovery consumes that decision. Integration tests
must cover `AppState::refresh`, not just `query_sessions`.
