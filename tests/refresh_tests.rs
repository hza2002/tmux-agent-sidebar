//! Run the production refresh against scripted tmux and ps output. The child
//! has private data roots and PATH, without process-wide environment mutation.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use tmux_agent_sidebar::state::{AppState, RefreshMode};

fn isolated(test: &str, run: impl FnOnce()) {
    if std::env::var("REFRESH_FIXTURE").as_deref() == Ok(test) {
        run();
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (tool, script) in [
        ("ps", "exit 0"),
        ("lsof", "exit 0"),
        (
            "tmux",
            r#"
if [ -f reads ]; then echo "$1 $2" >> reads; fi
case "$1 $2" in
  "list-panes -a") [ -f panes ] || exit 1; cat panes ;;
  "display-message -t") cat sidebar ;;
  "list-panes -t") cat window ;;
  *) echo "$@" >> unexpected; exit 1 ;;
esac"#,
        ),
    ] {
        let path = root.join(tool);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", test, "--nocapture"])
        .current_dir(root)
        .env_clear()
        .env("REFRESH_FIXTURE", test)
        .env("HOME", root)
        .env("TMUX_TMPDIR", root)
        .env("TMUX_AGENT_ACTIVITY_DIR", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "PATH",
            format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
        )
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!root.join("unexpected").exists());
}

fn state(mode: RefreshMode) -> AppState {
    let mut state = AppState::new("%0".into());
    state.refresh_mode = mode;
    state.quota_enabled = false;
    state
}

fn row(id: usize, active: bool, window_active: bool, repo: &str) -> String {
    let mut fields = vec![String::new(); 37];
    fields[0] = "main".into();
    fields[1] = "@0".into();
    fields[4] = u8::from(window_active).to_string();
    fields[6] = u8::from(active).to_string();
    fields[11] = r"/path\ \|\ space".into();
    fields[14] = format!("%{id}");
    fields[19] = (100 + id).to_string();
    if id == 0 {
        fields[13] = "sidebar".into();
    } else if !repo.is_empty() {
        fields[7] = "running".into();
        fields[9] = "claude".into();
        fields[21] = repo.into();
    }
    fields.join("|")
}

#[test]
fn refresh_focus() {
    isolated("refresh_focus", || {
        fs::write("window", "%0|0|/sidebar\n%1|1|/path | space\n").unwrap();
        for mode in [
            RefreshMode::Legacy,
            RefreshMode::Snapshot,
            RefreshMode::Focus,
        ] {
            let mut state = state(mode);
            for (focused, active) in [(false, true), (true, true), (false, false)] {
                fs::write(
                    "sidebar",
                    format!("{} {} 28 24", u8::from(focused), u8::from(active)),
                )
                .unwrap();
                fs::write(
                    "panes",
                    [row(0, focused, active, ""), row(1, !focused, active, "")].join("\n"),
                )
                .unwrap();
                fs::write("reads", "").unwrap();
                assert_eq!(state.refresh(), active);
                assert_eq!(state.focus_state.focused_pane_id.as_deref(), Some("%1"));
                assert_eq!(state.focus_state.sidebar_focused, focused);
                assert!(state.repo_groups.is_empty());
                let expected = if mode == RefreshMode::Focus {
                    "list-panes -a\n"
                } else if active && !focused {
                    "display-message -t\nlist-panes -a\nlist-panes -t\n"
                } else {
                    "display-message -t\nlist-panes -a\n"
                };
                assert_eq!(fs::read_to_string("reads").unwrap(), expected);
            }
        }
        // Linked windows can disagree about window_active. A malformed row
        // or missing sidebar must not turn a partial inventory into a guess.
        let sidebar = row(0, false, true, "");
        let shell = row(2, true, true, "");
        fs::write("sidebar", "0 1 28 24").unwrap();
        for panes in [
            format!("{sidebar}\n{shell}\n{}", sidebar.replace("main", "linked")),
            format!("{sidebar}\n{shell}\nshort"),
            shell,
        ] {
            fs::write("panes", panes).unwrap();
            fs::write("reads", "").unwrap();
            let mut state = state(RefreshMode::Focus);
            assert!(state.refresh());
            assert_eq!(state.focus_state.focused_pane_id.as_deref(), Some("%1"));
            assert_eq!(
                fs::read_to_string("reads").unwrap(),
                "list-panes -a\ndisplay-message -t\nlist-panes -t\n"
            );
        }
        fs::remove_file("panes").unwrap();
        fs::write("reads", "").unwrap();
        assert!(state(RefreshMode::Focus).refresh());
        assert_eq!(
            fs::read_to_string("reads").unwrap(),
            "list-panes -a\ndisplay-message -t\n"
        );
    });
}
