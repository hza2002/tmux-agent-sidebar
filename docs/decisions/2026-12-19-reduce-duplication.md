# Decision to consolidate repeated fixtures and presentation logic

## Context

Test fixtures still construct window trees that the sidebar no longer stores.
Several renderers also repeat whole widget definitions to vary individual
fields or animation frames. A field change can require many synchronized edits.

## Chosen Seam

Keep pane fixtures test-only. Build integration states from the repository groups
they display. Share the default unit-test pane across state, grouping and UI
tests, with explicit overrides at each call site. Keep drawing and hit testing
together in the existing renderers. Reuse the usage window rules where different
providers describe the same time span.

## Alternatives Rejected

Dropping scenarios, shortening snapshots or hiding code in generated files
would obscure compatibility checks. Changing the persisted state or public
types to match internal fixtures would impose a migration on users.

## Local Compatibility

Keep the existing public API, query path, settings, stored window codes, row
order and styled output. Compare test names and snapshots against a8f07b0.
Run the full isolated verifier and check all Rust targets and features.

## Migration and Removal Strategy

No stored data changes. Revert individual refactors independently if a fixture
or a renderer needs different behavior.
