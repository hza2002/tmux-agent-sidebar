# Weekly quota analysis

The ledger owns deduplication, account projection and historical prices. Expose
those results with selected source offsets through a read-only usage-history
subcommand. Reading creator IDs directly from SQLite would misattribute resumed
threads. Keep optional rollout reads, cross-device merging and estimates in an
offline script so missing files cannot affect collection or the sidebar.
No schema migration is needed. Verify with the isolated suite, script tests and
a local report. Removing the subcommand and script leaves the ledger intact.

The optional local archive supplements the ledger with weekly observations
keyed by event digest and timestamp. It stores no account assignments or
prices so historical corrections remain visible. Scheduling belongs to the
user's OS and does not require a running sidebar process during archival.
Disable scheduled jobs before removing the script or checkout.
