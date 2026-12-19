#![cfg(target_os = "macos")]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

#[test]
fn permission_hook_notifies_even_when_tmux_reports_a_focused_client() {
    let root = tempfile::tempdir().unwrap();
    let notification_log = root.path().join("notification.log");
    // A focused tmux client can still be on another macOS Space. Stub both
    // external commands so this regression never touches live tmux or the OS.
    for (name, script) in [
        (
            "tmux",
            r#"#!/bin/sh
if [ "$1" = '-S' ]; then shift 2; fi
case "$1 $2" in
  'list-panes -a') printf '%%7|100|01a12ada-edfc-75a3-a451-d6312dd93d6d|01a12ada-edfc-75a3-a451-d6312dd93d6d|test-turn|\n' ;;
  'display-message -p')
    case "$*" in
      *pane_title*) printf '%%7|100|01a12ada-edfc-75a3-a451-d6312dd93d6d|01a12ada-edfc-75a3-a451-d6312dd93d6d|test-turn|\n' ;;
    esac ;;
  'show -t')
    case "$*" in
      *pane_codex_routing*) printf 'title-v1\n' ;;
      *pane_codex_client_pid*) printf '100\n' ;;
    esac ;;
  'show -g') printf '@sidebar_notifications_events notification\n' ;;
  'list-clients -F') printf 'attached,focused,UTF-8|%%7\n' ;;
esac
exit 0
"#,
        ),
        ("ps", "#!/bin/sh\nprintf '100 1 codex codex\\n'\n"),
        (
            "osascript",
            r#"#!/bin/sh
case "$2" in
  'return 0') exit 0 ;;
  *frontmost*) printf '%s\n' "${SIDEBAR_TEST_FRONTMOST:-Finder}" ;;
  *) printf 'sent\n' >> "$SIDEBAR_TEST_NOTIFICATION_LOG" ;;
esac
"#,
        ),
    ] {
        let path = root.path().join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_tmux-agent-sidebar"))
        .args(["hook", "codex", "permission-request"])
        .env_clear()
        .env("PATH", root.path())
        .env("TMPDIR", root.path())
        .env("TMUX", root.path().join("unused-test-socket"))
        .env("TMUX_PANE", "%7")
        .env(
            "SIDEBAR_CODEX_CONTROL_SOCKET",
            root.path().join("unused-control-socket"),
        )
        .env("SIDEBAR_TEST_NOTIFICATION_LOG", &notification_log)
        .env("SIDEBAR_TEST_FRONTMOST", "Finder")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"01a12ada-edfc-75a3-a451-d6312dd93d6d","turn_id":"test-turn","tool_name":"shell"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(notification_log).unwrap_or_default(),
        "sent\n",
        "a background Ghostty/Space must not suppress an actionable notification"
    );
}

#[test]
fn permission_hook_stays_silent_when_focused_in_frontmost_ghostty() {
    let root = tempfile::tempdir().unwrap();
    let notification_log = root.path().join("notification.log");
    for (name, script) in [
        (
            "tmux",
            r#"#!/bin/sh
if [ "$1" = '-S' ]; then shift 2; fi
case "$1 $2" in
  'list-panes -a') printf '%%7|100|01a12ada-edfc-75a3-a451-d6312dd93d6d|01a12ada-edfc-75a3-a451-d6312dd93d6d|test-turn|\n' ;;
  'display-message -p')
    case "$*" in
      *pane_title*) printf '%%7|100|01a12ada-edfc-75a3-a451-d6312dd93d6d|01a12ada-edfc-75a3-a451-d6312dd93d6d|test-turn|\n' ;;
    esac ;;
  'show -t')
    case "$*" in
      *pane_codex_routing*) printf 'title-v1\n' ;;
      *pane_codex_client_pid*) printf '100\n' ;;
    esac ;;
  'show -g') printf '@sidebar_notifications_events notification\n' ;;
  'list-clients -F') printf 'attached,focused,UTF-8|%%7\n' ;;
esac
exit 0
"#,
        ),
        ("ps", "#!/bin/sh\nprintf '100 1 codex codex\\n'\n"),
        (
            "osascript",
            r#"#!/bin/sh
case "$2" in
  'return 0') exit 0 ;;
  *frontmost*) printf 'Ghostty\n' ;;
  *) printf 'sent\n' >> "$SIDEBAR_TEST_NOTIFICATION_LOG" ;;
esac
"#,
        ),
    ] {
        let path = root.path().join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_tmux-agent-sidebar"))
        .args(["hook", "codex", "permission-request"])
        .env_clear()
        .env("PATH", root.path())
        .env("TMPDIR", root.path())
        .env("TMUX", root.path().join("unused-test-socket"))
        .env("TMUX_PANE", "%7")
        .env(
            "SIDEBAR_CODEX_CONTROL_SOCKET",
            root.path().join("unused-control-socket"),
        )
        .env("SIDEBAR_TEST_NOTIFICATION_LOG", &notification_log)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"01a12ada-edfc-75a3-a451-d6312dd93d6d","turn_id":"test-turn","tool_name":"shell"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(notification_log).unwrap_or_default(),
        "",
        "the focused pane in frontmost Ghostty should not notify"
    );
}

#[cfg(test)]
mod property_ghostty_visibility {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    #[test]
    fn suppression_requires_both_foreground_ghostty_and_the_focused_pane() {
        let root = tempfile::tempdir().unwrap();
        for (program, script) in [
            (
                "tmux",
                r#"#!/bin/sh
case "$1" in
  list-clients) printf 'attached,focused|%s\n' "$FOCUSED" ;;
esac
"#,
            ),
            (
                "osascript",
                r#"#!/bin/sh
case "$2" in
  'return 0') exit 0 ;;
  *frontmost*) printf '%s\n' "$APP" ;;
  *) printf 'sent\n' >> "$TMPDIR/sent" ;;
esac
"#,
            ),
        ] {
            let file = root.path().join(program);
            fs::write(&file, script).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let log = root.path().join("sent");
        for app in ["Finder", "Ghostty", "gHoStTy", ""] {
            for focused in ["%7", "%8"] {
                fs::write(&log, "").unwrap();
                let mut child = Command::new(env!("CARGO_BIN_EXE_tmux-agent-sidebar"))
                    .args(["hook", "claude", "notification"])
                    .env_clear()
                    .env("PATH", root.path())
                    .env("TMUX_AGENT_ACTIVITY_DIR", root.path())
                    .env("HOME", root.path())
                    .env("TMPDIR", root.path())
                    .env("TMUX", root.path().join("unused-socket"))
                    .env("TMUX_PANE", "%7")
                    .env("FOCUSED", focused)
                    .env("APP", app)
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(br#"{"notification_type":"permission_prompt"}"#)
                    .unwrap();
                assert!(child.wait().unwrap().success());
                let visible = focused == "%7" && app.eq_ignore_ascii_case("Ghostty");
                assert_eq!(
                    fs::read_to_string(&log).unwrap(),
                    if visible { "" } else { "sent\n" },
                    "frontmost={app:?} focused={focused}"
                );
            }
        }
    }
}
