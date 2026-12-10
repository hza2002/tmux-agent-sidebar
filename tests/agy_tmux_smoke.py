"""macOS private-tmux regression for cancellation at the final write boundary."""
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time


def wait(read, expected):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if read() == expected:
            return
        time.sleep(0.025)
    raise AssertionError(f"expected {expected!r}, got {read()!r}")


def exercise(root, binary, real_tmux):
    socket = str(root / "socket")
    env = {k: v for k, v in os.environ.items() if k not in ("TMUX", "TMUX_PANE")}
    # Invalid input, even above the admission cap, must reach the formatter
    # byte-for-byte. Use an explicit private socket for the in-tmux path.
    for inside in (False, True):
        callback_env = dict(env)
        if inside:
            callback_env.update(TMUX=f"{socket},0,0", TMUX_PANE="%0")
        payload = b"not JSON" + b"x" * 70000 + b"\n"
        assert subprocess.check_output(
            [binary, "hook", "agy", "snapshot", "--forward"],
            input=payload, env=callback_env,
        ) == payload

    def tmux(*args):
        return subprocess.check_output([real_tmux, "-S", socket, *args], env=env, text=True).strip()

    # An interactive foreground shell named agy supplies the same kernel
    # ancestry as the TUI while requiring neither an account nor a model.
    shutil.copy("/bin/zsh", root / "agy")
    wrapper = root / "tmux"
    wrapper.write_text("""#!/bin/sh
if [ "$1" = set-option ] && [ -f "$PROBE/gate" ]; then
    rm "$PROBE/gate"
    echo "$PPID $$" > "$PROBE/pids"
    exec "$REAL_TMUX" set-option -p @arrived yes ';' wait-for release ';' "$@"
fi
exec "$REAL_TMUX" "$@"
""")
    wrapper.chmod(0o700)
    tmux("-f", "/dev/null", "new-session", "-d", "-s", "agy-test",
         "-e", f"PROBE={root}", "-e", f"REAL_TMUX={real_tmux}",
         str(root / "agy") + " -f")
    def option(key):
        return tmux("show-option", "-pqv", "-t", "%0", key)

    def send(session, pending=False, state="idle"):
        payload = json.dumps(dict(agent_state=state, conversation_id=session,
                                  conversation_title="test | title;", tool_confirmation_pending=pending))
        line = (f"print -rn -- {shlex.quote(payload)} | PATH={shlex.quote(str(root))}:$PATH "
                f"{shlex.quote(str(binary))} hook agy snapshot")
        tmux("send-keys", "-t", "%0", "-l", line)
        tmux("send-keys", "-t", "%0", "Enter")

    try:
        tmux("send-keys", "-t", "%0", "unsetopt monitor", "Enter")
        for state, status in [("tool_use", "running"), ("error", "error"), ("reviewing", "unknown")]:
            send("A", state=state)
            wait(lambda: option("@pane_status"), status)
        send("A", True)
        wait(lambda: option("@pane_status"), "waiting")
        send("A")
        wait(lambda: option("@pane_status"), "idle")
        stamp = option("@pane_status_changed_at")
        send("A")
        tmux("send-keys", "-t", "%0", "touch $PROBE/duplicate-finished", "Enter")
        wait((root / "duplicate-finished").exists, True)
        assert option("@pane_status_changed_at") == stamp
        assert option("@pane_name") == "test | title;"
        for kill_client in [False, True]:
            tmux("set-option", "-pu", "-t", "%0", "@arrived")
            (root / "gate").touch()
            send("B")
            wait(lambda: option("@arrived"), "yes")
            receiver, client = map(int, (root / "pids").read_text().split())
            os.kill(receiver, 9)
            if kill_client:
                os.kill(client, 9)
            send("A")

            # A shell barrier proves A has completed before checking the row.
            (root / "finished").unlink(missing_ok=True)
            tmux("send-keys", "-t", "%0", "touch $PROBE/finished", "Enter")
            if kill_client:
                wait((root / "finished").exists, True)
            else:
                time.sleep(0.15)
                assert not (root / "finished").exists(), "A bypassed the outstanding writer"
            tmux("wait-for", "-S", "release")
            wait((root / "finished").exists, True)
            assert option("@pane_session_id") == "A"
    finally:
        tmux("kill-session", "-t", "agy-test")


if __name__ == "__main__" and sys.platform == "darwin":
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="agy-regression-", dir="/tmp") as directory:
        exercise(Path(directory), binary, shutil.which("tmux"))
