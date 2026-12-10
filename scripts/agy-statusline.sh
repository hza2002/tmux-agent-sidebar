#!/bin/sh
# Optional arguments are the existing formatter executable and its arguments.
case "${OSTYPE:-$(uname -s)}" in
    darwin*|Darwin) supported=true ;;
    *) supported=false ;;
esac
if [ "$supported" = true ] && [ -n "${TMUX:-}" ] && [ -n "${TMUX_PANE:-}" ]; then
    receiver="${0%/*}/../target/release/tmux-agent-sidebar"
    if [ -x "$receiver" ]; then
        if [ "$#" -gt 0 ]; then
            "$receiver" hook agy snapshot --forward 2>/dev/null | "$@"
        else
            "$receiver" hook agy snapshot 2>/dev/null
        fi
        exit 0
    fi
fi
if [ "$#" -gt 0 ]; then exec "$@"; fi
exit 0
