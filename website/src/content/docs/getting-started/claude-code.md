---
title: Claude Code setup
description: Install the Claude Code plugin that ships with the sidebar.
---

The repository ships as a Claude Code plugin. Once you install and reload the plugin (steps below), the hooks wire up automatically.

## Plugin

### Register the marketplace and install

Complete the [local installation](/tmux-agent-sidebar/getting-started/installation/) first. Then run these commands inside Claude Code.

```text
/plugin marketplace add ~/.config/tmux/plugins/tmux-agent-sidebar
/plugin install tmux-agent-sidebar@hiroppy
```

The local marketplace uses the name `hiroppy`. The installer stages the plugin
files in Claude Code's cache. The hooks use the release binary from your local
sidebar checkout.

### Reload the plugin

Run `/reload-plugins` inside Claude Code or restart it to activate the hooks.
After changes to `hooks/hooks.json` or `hook.sh`, run `/plugin update` and reload
again. For Rust-only changes, rebuild with `cargo build --release` to update the
binary used by the hooks.

## Manual setup

If your environment can't use the plugin, you can register hooks in `settings.json` directly. Paste this prompt into Claude Code:

```text
Run ~/.config/tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup claude
From the command output, take the `hooks` object and merge it into the `hooks`
key of ~/.claude/settings.json — create the key if it does not exist and
preserve any entries already there.
```
