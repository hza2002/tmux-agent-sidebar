# Decision: Reuse unchanged usage totals

## Context

Every periodic publication decodes and prices up to 30 days of records, even
when no event entered or left a window. Quota and health still need fresh
publication while usage is idle.

## Chosen Seam

Keep one aggregate on the worker's open store. Require the same publication
revision, SQLite external data version, account and cycle. Check both ends of
the moving windows against the existing timestamp index. Recheck the external
data version after the boundary reads so concurrent deletions cannot hide a
window crossing. A crossed event, a
cycle transition or a clock reversal triggers the ordinary full query.
Rebuild the window bounds and health on every publication. Resolve passive
quota observations after aggregation as before.

## Alternatives Rejected

A time-based expiry can retain expired charges. Caching all records increases
memory with history size. Persistent rollups would require schema changes and
an invalidation protocol for attribution and pricing.

## Local Compatibility

Keep existing transaction boundaries, exclusive upper bounds, attribution,
pricing, publication cadence and read-only fallback. External commits also
invalidate the aggregate for compatibility with older writers.

## Migration and Removal Strategy

No migration is needed. Closing the connection drops the aggregate. Removing
the reuse check and store field restores unconditional aggregation. Compare
moving-window results with a fresh connection and run the synthetic scale,
history, recovery and isolated verifier suites.
