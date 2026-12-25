# Share activity reads and render visible pane lines

## Context

Task progress needs the whole log while the Activity tab needs a bounded tail.
Parsing a full list twice wastes work. Drawing offscreen text also scales with
the entire pane inventory even when the viewport stays small.

## Decision

Share the focused log within one refresh. Keep independent cache keys for
tasks and the visible tail. Include inode and change time in the existing
metadata check so a replacement with the same length and mtime invalidates
both views. Run the idle grace timer even on a cache hit.

Keep the complete ordered line map for navigation. Measure and draw from
the same logical line iterator, formatting only the viewport. Mouse events
use the drawn height until a resize arrives. Hook handlers retain ownership
of turn state and notification IDs independently of refresh and drawing.

## Checks and rollback

Compare release frames and allocations at 10, 100 and 1,000 panes. Exercise
log replacement, dismissal, scrolling, clipping, click targets and hook replay.
Run the full verifier against the combined tree. No configuration or data
migration is needed. Revert the affected change if parity fails. A second
user-selectable implementation would double the paths to verify.
