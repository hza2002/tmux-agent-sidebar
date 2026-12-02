"""Opt-in installed-TUI regression; no user config, credentials, or live tmux.

Run with the pinned Node on PATH:
  python3 tests/dsh_tui_smoke.py --profile ~/.dsh/profiles/dsh-tui
Requires a release build and the supported installed dsh/TUI versions.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profile', type=Path, required=True)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    node = Path(shutil.which('node')).resolve()
    binary = repo / 'target/release/tmux-agent-sidebar'
    with tempfile.TemporaryDirectory(prefix='sidebar-dsh-tui-') as directory:
        root = Path(directory).resolve()
        home = root / 'home'
        profile = home / '.dsh/profiles/dsh-tui'
        profile.mkdir(parents=True)
        # Copy only installed code. Never copy profile config or account state.
        shutil.copytree(args.profile / 'node_modules', profile / 'node_modules', symlinks=True)
        (profile / 'package.json').write_text(json.dumps({
            'name': 'sidebar-smoke', 'private': True,
            'dsh': {'profile': {'bundles': ['@deepseek-ai/dsh-base', '@deepseek-harness-tui/dsh-tui']}}
        }))
        (profile / 'cordis.yml').write_text('[]\n')
        observer = root / 'observer'
        shutil.copytree(repo / 'integrations/dsh', observer)
        # Construct a clean environment, rather than attempting to enumerate secret names.
        env = {'PATH': f'{node.parent}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin',
               'HOME': str(home), 'USERPROFILE': str(home),
               'DSH_HOME': str(home / '.dsh'), 'XDG_DATA_HOME': str(root / 'data'),
               'XDG_STATE_HOME': str(root / 'state'), 'TERM': 'xterm-256color',
               'LANG': 'en_US.UTF-8'}
        subprocess.run([str(node), str(observer / 'install.mjs'), '--binary', str(binary),
                        '--home', str(home), '--dsh-home', str(home / '.dsh')],
                       env=env, check=True, capture_output=True)
        launcher = node.parent.parent / 'lib/node_modules/@deepseek-harness-tui/dsh-tui/bin/dsh-tui.js'
        socket = str(root / 'tmux.sock')

        def tmux(*arguments, check=True):
            return subprocess.run(['tmux', '-S', socket, *arguments], env=env,
                                  check=check, capture_output=True, text=True).stdout.strip()

        def snapshot():
            raw = tmux('show-options', '-pqv', '-t', 'smoke:0', '@pane_dsh_state', check=False)
            return json.loads(raw) if raw else {}

        def wait_for(predicate, seconds=30):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                state = snapshot()
                if predicate(state):
                    return state
                time.sleep(.05)
            print(tmux('capture-pane', '-p', '-t', 'smoke:0', check=False))
            raise AssertionError(f'TUI observer did not reach expected state: {snapshot()}')

        try:
            # Multiple argv entries are passed directly, without a shell.
            tmux('-f', '/dev/null', 'new-session', '-d', '-s', 'smoke', '-x', '100', '-y', '35',
                 '-c', str(root), str(node), str(launcher))
            tmux('set-option', '-g', '@sidebar_notifications', 'off')
            wait_for(lambda state: state.get('status') == 'unknown')
            time.sleep(3)  # Let the fresh-profile welcome screen and admission settle.
            tmux('send-keys', '-t', 'smoke:0', 'Escape')
            time.sleep(.5)
            tmux('send-keys', '-t', 'smoke:0', '-l', 'Reply with OK')
            tmux('send-keys', '-t', 'smoke:0', 'Enter')
            # No /new, helper plugin, credentials, or synthetic session events.
            state = wait_for(lambda state: state.get('session_id') and state.get('status') == 'error')
            assert state['binding'] == 1, state
            assert state['completion_id'], state
            print('PASS: standalone first input binds and real credentialless turn ends in error')
        finally:
            tmux('kill-session', '-t', 'smoke', check=False)
            time.sleep(2)  # Allow TUI exit persistence before removing its disposable HOME.


if __name__ == '__main__':
    main()
