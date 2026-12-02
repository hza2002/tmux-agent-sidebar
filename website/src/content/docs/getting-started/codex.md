---
title: Codex setup
description: Configure Codex hooks for a daemon-backed or in-process tmux pane.
---

## Daemon-backed Codex

The shared Codex daemon can run a hook outside the pane displaying its thread.
Configure the target tmux socket, the daemon control socket, and the thread ID
in terminal titles. Follow the [daemon setup guide](https://github.com/hza2002/tmux-agent-sidebar/blob/main/docs/codex-daemon-routing.md)
for the discovery commands, configuration, hook trust, and restart steps.

## In-process Codex

For a TUI launched with `codex --no-daemon`, enable hooks in your Codex home's
`config.toml`. Add the key to the existing features table if it already exists.

```toml
[features]
hooks = true
```

Generate the hook entries from the local checkout.

```sh
~/.config/tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup codex
```

Merge the entries into `hooks.json` in the same Codex home, keeping other
hooks. Trust the commands in Codex and restart the TUI to load the settings.
