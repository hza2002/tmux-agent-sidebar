# Antigravity CLI on macOS

Build this checkout with `cargo build --release`. In
`~/.gemini/antigravity-cli/settings.json`, configure the absolute path to the
checkout's status-line bridge. With the standard Antigravity status line:

```json
{
  "statusLine": {
    "type": "command",
    "command": "'/absolute/path/to/tmux-agent-sidebar/scripts/agy-statusline.sh'",
    "stack_with_default": true
  }
}
```

If you have a custom formatter, pass its executable and arguments after the
bridge, retaining your existing stacking and padding settings. For example:

```json
"command": "'/absolute/path/to/tmux-agent-sidebar/scripts/agy-statusline.sh' \"$HOME/.gemini/antigravity-cli/statusline.sh\""
```

Launch a new agy TUI. For a temporary trial, use `agy --settings /path/to/overlay.json`.
Restoring the previous command disables delivery. The bridge forwards the
original input to the formatter, including outside tmux. The sidebar reads up
to 64 KiB per snapshot and stores the selected parent ID, cleaned title,
workflow status and local owner identity. It does not store the raw payload.
Idle, running, pending approval and error use existing pane states. Unknown
states retain the row. Account quota and usage are outside this integration.
