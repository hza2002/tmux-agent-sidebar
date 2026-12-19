# Decision: Replay regression properties against historical parents

## Context

A passing test on the current tree alone cannot show whether it detects the
bug that motivated it. The affected code spans several architecture hotspots.

## Chosen Seam

Keep deterministic generated cases in test-only modules beside the behavior
they exercise. Express an invariant over a bounded input domain. Run the same
property in private copies of the fix's first parent and the fix itself,
then on the current tree. Require an assertion failure for the intended
reason or the specific historical panic being tested. Build failures and
missing tests provide no evidence. Record API or dependency differences in
the [replay audit](../maintainers/regression-properties.md).

## Alternatives Rejected

Reverting old patches in the current tree can test a combination that never
shipped. Random sampling adds little for small domains we can enumerate.

## Local Compatibility

Production code, dependencies and public interfaces stay unchanged. Use
synthetic fixtures and isolated runtime directories. Run the ordinary suite
through the repository verifier. Historical replay is a separate audit.

## Migration and Removal Strategy

No runtime migration is needed. Retire a property if its contract goes away
and update its replay record at the same time.
