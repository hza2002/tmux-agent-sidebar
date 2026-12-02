# Decision: DSH metering in the local usage ledger

## Context

The DeepSeek row combines locally recorded model usage across clients. DSH persists model attempts in its native session store. Pane snapshots carry the latest selected session state and can coalesce multiple transitions.

## Chosen seam

Extend the elected Rust usage collector with a v4 session reader. Read only verified durable records, skip inherited events in forks, and settle retries separately when they report usage. Store allowlisted metering fields and reuse the existing DeepSeek price book and window queries. API-key and browser-account requests share the same public-rate calculation. The pane plugin and profile need no changes. Metering makes no DeepSeek API calls.

## Compatibility and alternatives

A second plugin transport would still require history replay on installation, downtime or lost notifications. A single collector covers concurrent panes and closed sessions. Keep existing Claude and Codex history, leave unknown prices visible, and exclude balances and payer identity.

## Verification, migration and rollback

Verify native fixtures, exact-once replay, fork boundaries, interrupted writes, mixed-source pricing and the isolated repository suite. Upgrade supported ledgers under the collector lock. A rollback to an older binary requires its compatible pre-upgrade backup; keep the newer ledger separately to preserve subsequently imported history. See the [delivery plan](../plans/2026-12-02-dsh-usage-and-balance.md).
