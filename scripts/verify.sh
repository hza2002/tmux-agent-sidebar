#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode="${1:-full}"

case "$mode" in
  quick | test | full) ;;
  *)
    echo "usage: $0 [quick|test|full]" >&2
    exit 2
    ;;
esac

cd "$repo_root"

echo "==> cargo fmt --check"
cargo fmt --check

echo "==> cargo clippy"
cargo clippy --all-targets --all-features -- -D warnings

if [[ "$mode" == "quick" ]]; then
  exit 0
fi

tmp_base="${TMPDIR:-/tmp}"
test_prefix="${tmp_base%/}/tmux-agent-sidebar-test."
test_tmux_dir="$(mktemp -d "${test_prefix}XXXXXX")"

cleanup() {
  case "$test_tmux_dir" in
    "$test_prefix"*)
      rm -rf -- "$test_tmux_dir"
      ;;
    *)
      echo "refusing to remove unexpected temporary path: $test_tmux_dir" >&2
      ;;
  esac
}
trap cleanup EXIT

mkdir -p "$test_tmux_dir/activity" "$test_tmux_dir/tmp" "$test_tmux_dir/data" "$test_tmux_dir/state"
(
  unset TMUX TMUX_PANE
  export TMPDIR="$test_tmux_dir/tmp"
  export TMUX_TMPDIR="$test_tmux_dir"
  export TMUX_AGENT_ACTIVITY_DIR="$test_tmux_dir/activity"
  # Keep child sidebar usage history, DSH sessions and Codex sockets private.
  export XDG_DATA_HOME="$test_tmux_dir/data"
  export XDG_STATE_HOME="$test_tmux_dir/state"
  export CODEX_HOME="$test_tmux_dir/codex"
  export DSH_HOME="$test_tmux_dir/dsh"

  python3 -B tests/weekly_usage_test.py

  echo "==> cargo test (isolated tmux: $test_tmux_dir)"
  cargo test

  echo "==> cargo test (real-tmux lifecycle, Codex routing, and dsh snapshots)"
  # These private servers share the host process table. Run one scenario at a
  # time so unrelated fixtures do not consume the routing deadline.
  cargo test --test sidebar_lifecycle_tests --test codex_daemon_routing_tests \
    --test dsh_tmux_tests -- --ignored --test-threads=1
  if [[ "$(uname -s)" == Darwin ]]; then
    echo "==> Antigravity callback cancellation (private tmux)"
    python3 tests/agy_tmux_smoke.py target/debug/tmux-agent-sidebar
  fi
)

if [[ "$mode" == "full" ]]; then
  echo "==> cargo build --release"
  cargo build --release
fi
