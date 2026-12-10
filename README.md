<h1 align="center">tmux-agent-sidebar</h1>

<p align="center">One tmux sidebar that tracks every Claude Code, Codex, OpenCode, and Kimi Code pane across every session and window. See status, background shells, prompts, Git state, activity, and worktrees without switching windows.</p>

<p align="center"><img src="website/src/assets/captures/hero.png" alt="tmux-agent-sidebar hero" /></p>

<p align="center">
  <a href="https://hza2002.github.io/tmux-agent-sidebar/">Documentation</a> ·
  <a href="https://hza2002.github.io/tmux-agent-sidebar/getting-started/installation/">Getting Started</a> ·
  <a href="https://hza2002.github.io/tmux-agent-sidebar/features/agent-pane/">Features</a>
</p>

## Features

- **Every pane, one view** 
  — tracks Claude Code, Codex, OpenCode, Kimi Code, and dsh-TUI panes across all tmux sessions and windows
- **Live metadata** 
  — session titles (with prompt/response fallback), tool calls, background shell state, wait reasons, task progress, and subagent trees refresh as the agents work
- **Worktrees, included** 
  — spawn a fresh worktree + agent from the sidebar and tear it down — window, worktree, and branch — in one keystroke
- **Desktop notifications** 
  — native alerts when an agent finishes, needs permission, or errors out
- **Subscription quota** 
  — remaining Codex (ChatGPT) and Kimi Code quota for the 5-hour and weekly windows renders in the idle rows below the agent list as bare percentages with reset countdowns, in the spirit of the native Codex status line; each number is colored on a battery-style scale from green to red, and the subscription names carry their agent colors. Set `@sidebar_quota off` to hide it, or `@sidebar_quota_kimi off` to drop just the Kimi row (that also stops the Kimi fetch)
- **Local usage**
  Separate Usage rows show Codex weekly-cycle and rolling 24h/7d/30d tokens with API-equivalent estimates, plus local DeepSeek spend from dsh-TUI and Claude Code, cache hits, and peak/off-peak status. Click the Codex recent row to change its window and the cycle row for model details. Historical price versions preserve event-time rates; unknown prices stay marked. See [usage and pricing](docs/usage-metering.md).
- **Idle-row tab band** 
  — with the bottom panel hidden, the agents panel stacks both tabs (Activity above Git) above the quota block, each sized to its own content and compressed into whatever rows the agent list leaves free, so the footer views stay visible without splitting the window and without squeezing a running agent. `Left`/`Right` move the focus between the two blocks; set `@sidebar_band off` to disable the band
- **Readable activity, copyable commands** 
  — the Activity block keeps one row per entry (`10:32 rg -n "quota" src/ui/…`, no tool name stealing the width) and highlights shell commands with the real bash grammar; the entry under the cursor always wraps in full, focused or not, so a long command can be read while you work in the agent pane. `j`/`k` and the wheel move the cursor, `y` copies its command to the OS clipboard, the tmux paste buffer, and the terminal, and `←`/`→` jump straight into the Activity or Git block from the agent list

OpenCode uses a small local plugin bridge instead of per-event hook config. The plugin lives at `.opencode/plugins/tmux-agent-sidebar.js` and can be symlinked as a single file into `~/.config/opencode/plugins/` so it coexists with any existing plugins.

## Requirements

- tmux 3.0+
- [Rust](https://rustup.rs/)
- [GitHub CLI](https://cli.github.com/) (optional — required only for PR numbers in the Git tab)

## Quick Start

### 1. Install the plugin

Load the maintained working copy directly from `tmux.conf`:

```tmux
run-shell '~/.config/tmux/plugins/tmux-agent-sidebar/tmux-agent-sidebar.tmux'
```

Build the binary from the maintained checkout.

```sh
cargo build --release
```

For a fresh installation, create the plugin link from the checkout root.

```sh
mkdir -p ~/.config/tmux/plugins
ln -s "$PWD" ~/.config/tmux/plugins/tmux-agent-sidebar
```

For an existing installation, verify that the plugin path resolves to the
intended checkout. Then reload the tmux configuration containing the
`run-shell` line, for example with `tmux source ~/.config/tmux/tmux.conf`.

The sidebar never checks GitHub Releases or downloads a runtime binary. The
working copy and `target/release/tmux-agent-sidebar` are the only source and
runtime lane.

### 2. Wire up the agent hooks

- **Claude Code** — register the plugin inside Claude Code:

  ```sh
  /plugin marketplace add ~/.config/tmux/plugins/tmux-agent-sidebar
  /plugin install tmux-agent-sidebar@hiroppy
  ```

- **Codex daemon mode** — follow the fork's [explicit socket and thread-title setup](docs/codex-daemon-routing.md).
- **Codex in-process mode (`--no-daemon`)** — open a Codex pane, press `prefix + A`, click the yellow `ⓘ` badge, copy the setup snippet, paste it into the Codex pane.
- **OpenCode** — symlink just the plugin file so your existing `~/.config/opencode/plugins/` contents stay untouched:

  ```sh
  mkdir -p ~/.config/opencode/plugins
  ln -sf ~/.config/tmux/plugins/tmux-agent-sidebar/.opencode/plugins/tmux-agent-sidebar.js \
    ~/.config/opencode/plugins/tmux-agent-sidebar.js
  ```

- **Kimi Code** — paste the generated `[[hooks]]` block into `~/.kimi-code/config.toml`:

  ```sh
  tmux-agent-sidebar setup kimi
  ```

- **Antigravity CLI (macOS)** — connect the [status-line bridge](docs/agy-integration.md) and start a new TUI.
- **dsh-TUI** — install the native observer with the Node installation that owns dsh, then restart affected TUIs. See [dsh installation and compatibility](docs/dsh-integration.md).

  ```sh
  target/release/tmux-agent-sidebar setup dsh --node /absolute/path/to/node
  ```

Full walkthroughs: [Claude Code setup](https://hza2002.github.io/tmux-agent-sidebar/getting-started/claude-code/) · [Codex setup](https://hza2002.github.io/tmux-agent-sidebar/getting-started/codex/) · [OpenCode setup](https://hza2002.github.io/tmux-agent-sidebar/getting-started/opencode/) · [Kimi Code setup](https://hza2002.github.io/tmux-agent-sidebar/getting-started/kimi/)

### 3. Toggle the sidebar

`prefix + A` opens or summons the single sidebar pane to the current window, and closes it when pressed inside the sidebar. After a window's first visit, a processless tmux slot preserves its sidebar width and position so later switches do not reflow the layout. With one attached client, terminal-driven window resizes restore `@sidebar_width`; zoom defers that restoration until unzoom. Manual pane adjustments remain intact until the next window-size change. `prefix + M-A` closes the sidebar and its slots from any pane. Both bindings are configurable through `@sidebar_key` and `@sidebar_close_key`; the legacy all-window binding is disabled by default.

## Documentation

The [documentation site](https://hza2002.github.io/tmux-agent-sidebar/) covers every feature and option:

- [Agent pane breakdown](https://hza2002.github.io/tmux-agent-sidebar/features/agent-pane/)
- [Worktree lifecycle](https://hza2002.github.io/tmux-agent-sidebar/features/worktree/)
- [Activity log](https://hza2002.github.io/tmux-agent-sidebar/features/activity-log/) · [Git tab](https://hza2002.github.io/tmux-agent-sidebar/features/git-status/) · [Notifications](https://hza2002.github.io/tmux-agent-sidebar/features/notifications/)
- [Agent support matrix](https://hza2002.github.io/tmux-agent-sidebar/agents/)
- [Keybindings](https://hza2002.github.io/tmux-agent-sidebar/reference/keybindings/) · [tmux options](https://hza2002.github.io/tmux-agent-sidebar/reference/tmux-options/) · [Scripting](https://hza2002.github.io/tmux-agent-sidebar/reference/scripting/)

## Maintenance

After changing code, rebuild the local runtime and restart existing sidebars:

```sh
cargo build --release
target/release/tmux-agent-sidebar restart-sidebars
```

This is an independently evolving fork of `hiroppy/tmux-agent-sidebar`.
Push changes to `origin`; use `upstream` as a reference and selectively import
useful fixes or features. Automatic upstream synchronization is disabled.
See [the fork strategy](docs/maintainers/fork-strategy.md) for maintenance policy.

### Picking up local builds for the Claude Code plugin

The marketplace entry above installs the plugin from a **staged copy** of this
working copy: the command it runs copies `.claude-plugin/`, `hooks/`, and
`hook.sh` into `~/.cache/tmux-agent-sidebar/plugin`, and Claude Code copies that
slim directory into its own cache. So `/plugin install` on this fork:

- leaves Claude Code's cache at a few kilobytes — a plain copy-mode install of
  the repository root drags `target/` along and lands in the tens of gigabytes;
- keeps `hook.sh` resolving the same local release binary as the tmux plugin,
  through the tmux plugin directory it falls back to;
- installs and updates from any working directory, this repository included.

The entry stages a copy instead of printing this checkout's path because Claude
Code refuses to load a plugin that is **served in place** (link mode) from a
directory containing the session's working directory — the maintainer's own
Claude Code sessions start here, so a link-mode install of this repository never
loads, and the sidebar shows no Claude panes in it.

The cache holds copies, so an edit to `hook.sh` or `hooks/hooks.json` reaches
Claude Code only after `/plugin update`; the sidebar surfaces the drift as a
Stale notice, comparing the cached files against the copies embedded in the
running binary. Changes to the Rust binary itself need no update.

`TMUX_AGENT_SIDEBAR_SOURCE` overrides the path when your checkout lives
somewhere other than the TPM locations the entry probes.

An install that predates this entry is a link-mode or full-copy one; replace it
with:

```sh
/plugin uninstall tmux-agent-sidebar@hiroppy
/plugin install tmux-agent-sidebar@hiroppy
```

### Keeping hook declarations in sync

Each agent reads its hook declarations from outside this repository: Claude
Code from the installed plugin (the staged copy above), Codex from
`~/.codex/hooks.json`, and Kimi from `~/.kimi-code/config.toml`. After changing
an adapter's `HOOK_REGISTRATIONS` table, re-run

```sh
target/release/tmux-agent-sidebar setup <agent>
```

and replace the block in that agent's config. The sidebar's Missing-hooks notice
reports Codex drift; Kimi is not covered by that check, so its config needs the
re-paste by hand.

## License

[MIT](./LICENSE)
