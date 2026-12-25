---
title: tmux options
description: Every @sidebar_* / @agent-sidebar-* option the plugin reads.
---

Most options must be set **before** loading the plugin in your `tmux.conf`. Color values can be xterm 256-color numbers (`0`-`255`) or six-digit hex colors (`#RRGGBB` or `RRGGBB`); icons can be any Unicode glyph.

## Sidebar behavior

| Option                           | Default | Description                                                                             |
| -------------------------------- | ------- | --------------------------------------------------------------------------------------- |
| `@sidebar_key`                   | `A`     | Prefix-triggered keybinding to open, summon, focus, or close the singleton sidebar; `off` disables it |
| `@sidebar_key_all`               | `off`   | Legacy alias keybinding for the singleton toggle; `off` disables it                       |
| `@sidebar_close_key`             | `M-A`   | Prefix-triggered keybinding that closes the singleton sidebar from any pane; empty or `off` disables it |
| `@sidebar_width`                 | `35`    | Target width in columns or as a percentage; applied at slot creation and after window-size changes                |
| `@sidebar_position`              | `left`  | Initial placement (`left` or `right`) when creating a sidebar slot                      |
| `@sidebar_idle_collapsed`        | `off`   | Remembered global idle-fold mode, toggled with `z`; read on startup and focus synchronization |
| `@sidebar_refresh_mode` | `parallel` | Resolve up to four Git lookups concurrently. `focus` uses serial Git. Both reuse bulk focus unless replies or ambiguous rows require a fresh probe. `snapshot` always probes focus separately. `legacy` restores the original query path. Restart the sidebar after changing this option. |
| `@sidebar_bottom_height`         | `0`     | Bottom panel height in lines (`0` hides it)                                              |
| `@sidebar_auto_create`           | `off`   | Create the singleton sidebar when a new window opens and none exists (set `on` to enable) |
| `@sidebar_auto_create_delay`     | `0`     | Seconds to defer auto-create after a window opens, so a declaratively-built window (e.g. tmuxinator's `select-layout`) finishes before the sidebar pane is injected; accepts fractional seconds. `0` keeps the create synchronous |
| `@sidebar_notifications`         | `on`    | Master switch for desktop notifications                                                 |
| `@sidebar_notifications_events`  | unset   | Restrict events — see [Notifications](/tmux-agent-sidebar/features/notifications/)       |
| `@sidebar_quota`                 | `on`    | Show remaining Codex (ChatGPT) / Kimi Code subscription quota in the idle rows below the agent list |
| `@sidebar_quota_kimi`            | `on`    | Show the Kimi Code row inside the quota block; `off` hides it, reserves no placeholder row, and skips the Kimi fetch |
| `@sidebar_band`                  | `on`    | With the bottom panel hidden, host both tabs (Activity above Git) in the idle rows above the quota block |
| `@sidebar_pet`                   | `off`   | Show the animated pet in the idle rows above the tab band                               |
| `@sidebar_hook_check_agents`     | `codex` | Comma-separated agents whose hook setup is checked; add `claude` when that integration is used |

## Worktree spawn defaults

| Option                         | Default      | Description                                                        |
| ------------------------------ | ------------ | ------------------------------------------------------------------ |
| `@agent-sidebar-default-agent` | `codex`      | Agent launched by `n`&nbsp;(`codex`, `claude`, or `opencode`)      |
| `@agent-sidebar-branch-prefix` | `agent/`     | Branch prefix for new worktrees                                    |
| `@agent-sidebar-worktree-dir`  | `.worktrees` | Repo-relative directory for sidebar-spawned worktrees; absolute paths and `..` are rejected |

## Status and filter colors

| Option                            | Default         | What it paints                                                    |
| --------------------------------- | --------------- | ----------------------------------------------------------------- |
| `@sidebar_color_all`              | `#d3869b` | Selected "all" filter icon                                      |
| `@sidebar_color_running`          | `#b8bb26` | Running filter icon and pane status                              |
| `@sidebar_color_background`       | `#8ec07c` | Background-shell filter icon and pane status                     |
| `@sidebar_color_waiting`          | `#fabd2f` | Selected waiting filter icon, waiting pane status, version banner |
| `@sidebar_color_idle`             | `#83a598` | Idle filter icon and pane status                                 |
| `@sidebar_color_error`            | `#fb4934` | Selected error filter icon and error pane status                 |
| `@sidebar_color_filter_inactive`  | `#7c6f64` | Unselected icons and zero counts                                 |

## Structural colors

| Option                     | Default              | What it paints                                                                                          |
| -------------------------- | -------------------- | ------------------------------------------------------------------------------------------------------- |
| `@sidebar_color_border`    | `#504945` | Unfocused panel borders and tab separators                                                              |
| `@sidebar_color_accent`    | `#fabd2f` | Active pane marker, focused repo header, focused bottom panel border, repo popup border, and focused repo `+` |
| `@sidebar_color_session`   | `#bdae93` | Unfocused repository and session headers                                                                |
| `@sidebar_color_selection` | `#504945` | Selected row background                                                                                 |

## Agent colors

| Option                          | Default            | What it paints       |
| ------------------------------- | ------------------ | -------------------- |
| `@sidebar_color_agent_claude`   | `#e78a4e` | Claude brand color   |
| `@sidebar_color_agent_codex`    | `#7daea3` | Codex brand color    |
| `@sidebar_color_agent_kimi`     | `#d3869b` | Kimi Code brand color |
| `@sidebar_color_agent_deepseek` | `#7aa2f7` | DeepSeek spend-row name (`ds`) |
| `@sidebar_color_agent_opencode` | `#89b482` | OpenCode brand color |

The DeepSeek spend row's *amount* uses the quota scale below, applied to the
average daily spend (`¥5` or less healthy, `¥15` warn, `¥30` low, above that
critical).

## Subscription quota colors

The quota block colors each percentage by how much of the window is left, the
way a battery indicator does. Each step is its own option, so the scale can be
re-tuned without touching the others.

| Option                              | Default   | What it paints                                      |
| ----------------------------------- | --------- | --------------------------------------------------- |
| `@sidebar_color_quota_healthy`      | `#b8bb26` | Percentage with most of the window remaining        |
| `@sidebar_color_quota_good`         | `#8ec07c` | Percentage with plenty left                         |
| `@sidebar_color_quota_warn`         | `#fabd2f` | Percentage worth watching                           |
| `@sidebar_color_quota_low`          | `#e78a4e` | Percentage running low                              |
| `@sidebar_color_quota_critical`     | `#fb4934` | Percentage nearly spent                             |

## DeepSeek spend row colors

The row under `Quota` (`ds ¥1.47 12.3M 缓存98% 空闲`) keeps one hue per field,
and only the amount's color tracks its value:

| Option                                | Default   | What it paints                                       |
| ------------------------------------- | --------- | ---------------------------------------------------- |
| `@sidebar_color_quota_spend_tokens`   | `#a89984` | Token total for the window                           |
| `@sidebar_color_quota_spend_cache`    | `#83a598` | Share of input served from DeepSeek's cache          |
| `@sidebar_color_quota_spend_off_peak` | `#8ec07c` | `空闲` — off-peak pricing applies right now          |
| `@sidebar_color_quota_spend_peak`     | `#fabd2f` | `高峰` — peak pricing applies right now (also bold)  |

## Pet colors

| Option                    | Default   | What it paints |
| ------------------------- | --------- | -------------- |
| `@sidebar_color_pet_body` | `#e78a4e` | Pet body       |
| `@sidebar_color_pet_eye`  | `#b8bb26` | Pet eyes       |

## Text colors

| Option                         | Default          | What it paints                                                                                   |
| ------------------------------ | ---------------- | ------------------------------------------------------------------------------------------------ |
| `@sidebar_color_text_active`   | `#ebdbb2` | Primary text, active rows, nonzero counts, filtered repo label                                    |
| `@sidebar_color_text_muted`    | `#928374` | Secondary text, tree branches, empty-state messages, inactive bottom tabs, activity log labels   |
| `@sidebar_color_text_inactive` | `#7c6f64` | Body text of unfocused pane rows, prompt / response, idle hint                                    |
| `@sidebar_color_port`          | `#7daea3` | Port numbers                                                                                     |
| `@sidebar_color_wait_reason`   | `#fabd2f` | Wait reason text                                                                                 |
| `@sidebar_color_response_arrow`| `#89b482` | Response arrow                                                                                   |

## Task and sub-agent colors

| Option                          | Default           | What it paints        |
| ------------------------------- | ----------------- | --------------------- |
| `@sidebar_color_task_progress`  | `#d8a657` | Task progress summary |
| `@sidebar_color_subagent`       | `#7daea3` | Sub-agent tree        |

## Git tab colors

| Option                          | Default            | What it paints      |
| ------------------------------- | ------------------ | ------------------- |
| `@sidebar_color_branch`         | `#8ec07c` | Git branch name     |
| `@sidebar_color_commit_hash`    | `#928374` | Commit hash         |
| `@sidebar_color_diff_added`     | `#a9b665` | Added diff lines    |
| `@sidebar_color_diff_deleted`   | `#ea6962` | Deleted diff lines  |
| `@sidebar_color_file_change`    | `#d8a657` | File change stats   |
| `@sidebar_color_pr_link`        | `#7daea3` | PR link / number    |

## Section titles and timestamps

| Option                                | Default      | What it paints      |
| ------------------------------------- | ------------ | ------------------- |
| `@sidebar_color_section_title`        | `#bdae93` | Section titles      |
| `@sidebar_color_activity_timestamp`   | `#7c6f64` | Activity timestamps |

## Status icons

Any Unicode glyph works. The defaults use Nerd Font glyphs.

The default `@sidebar_icon_running` glyph cycles through four frames; setting
the option to your own glyph freezes it on that glyph.

| Option                     | Default | Meaning                       |
| -------------------------- | ------- | ----------------------------- |
| `@sidebar_icon_all`        | ``      | Status filter bar "all" icon  |
| `@sidebar_icon_running`    | ``      | Running status icon           |
| `@sidebar_icon_background` | ``      | Background shell status icon  |
| `@sidebar_icon_waiting`    | ``      | Waiting status icon           |
| `@sidebar_icon_idle`       | ``      | Idle status icon              |
| `@sidebar_icon_ready`      | ``      | Completed response to review  |
| `@sidebar_icon_reviewing`  | ``      | Response currently reviewing  |
| `@sidebar_icon_error`      | ``      | Error status icon             |
| `@sidebar_icon_unknown`    | ``      | Unknown status icon           |

## Example config

```bash
# Behavior
set -g @sidebar_key T
set -g @sidebar_close_key M-A
set -g @sidebar_width 32
set -g @sidebar_position right
set -g @sidebar_bottom_height 25
set -g @sidebar_notifications_events "stop,notification"
set -g @sidebar_hook_check_agents "codex,claude" # opt into Claude checks when used
set -g @agent-sidebar-default-agent codex

# Colors
set -g @sidebar_color_accent 117
set -g @sidebar_color_agent_claude "#d97757"
set -g @sidebar_color_agent_opencode 39

# Icons
set -g @sidebar_icon_running '▶'
set -g @sidebar_icon_error   '⚠'

run-shell ~/.config/tmux/plugins/tmux-agent-sidebar/tmux-agent-sidebar.tmux
```

### Width after terminal resizing

With one attached client, actual window-size changes restore `@sidebar_width`
for existing owned sidebar panes and slots. Manual pane resizing, layout edits,
and ordinary navigation preserve the current width until a window-size change.
Zoom keeps the full window; a resize during zoom is repaired only after unzoom.
Ordinary zoom/unzoom does not reset a manual width. With multiple clients,
automatic width correction is disabled. Tmux's normal size constraints apply in
very narrow windows; the sidebar is not automatically hidden.

Reload the tmux plugin configuration after upgrading to register the observer
hook. Configuration reload initializes missing dimension baselines without
resizing existing panes. No Claude plugin update or agent hook setup is needed.
