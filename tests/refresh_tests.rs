//! Run the production refresh against scripted tmux and ps output. The child
//! has private data roots and PATH, without process-wide environment mutation.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use tmux_agent_sidebar::state::{AppState, RefreshMode};

fn isolated(test: &str, run: impl FnOnce()) {
    if std::env::var("REFRESH_FIXTURE").as_deref() == Ok(test) {
        // A matching variable inherited from the outside must never cause
        // fixture writes or tmux probes in the caller's working directory.
        let cwd = std::env::current_dir().unwrap();
        for key in ["HOME", "TMUX_TMPDIR", "TMUX_AGENT_ACTIVITY_DIR"] {
            assert_eq!(std::env::var_os(key).as_deref(), Some(cwd.as_os_str()));
        }
        assert!(std::env::var_os("TMUX").is_none() && std::env::var_os("TMUX_PANE").is_none());
        let path = std::env::var_os("PATH").unwrap();
        assert_eq!(std::env::split_paths(&path).next().as_ref(), Some(&cwd));
        assert!(cwd.join("tmux").is_file());
        run();
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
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
    let output = Command::new(std::env::current_exe().unwrap())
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
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in stdout.lines().filter(|line| line.contains("paths=")) {
        println!("{line}");
    }
    assert!(root.join("sidebar").is_file(), "fixture did not run");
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
            RefreshMode::Parallel,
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
                let expected = if matches!(mode, RefreshMode::Focus | RefreshMode::Parallel) {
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

/// Measures AppState::refresh only. Keep Git real, with no remote, network,
/// tmux server, user data, or ten-second port sweep in the timed region.
#[test]
#[ignore = "release measurement of scripted refresh with local Git"]
fn refresh_benchmark() {
    use std::time::Instant;
    isolated("refresh_benchmark", || {
        for id in 0..16 {
            let dir = format!("repo{id}");
            fs::create_dir(&dir).unwrap();
            for args in [
                &["init", "-q"][..],
                &["commit", "--allow-empty", "-qm", "fixture"],
            ] {
                assert!(
                    Command::new("git")
                        .current_dir(&dir)
                        .args([
                            "-c",
                            "user.name=Fixture",
                            "-c",
                            "user.email=f@example.invalid",
                            "-c",
                            "core.hooksPath=/dev/null"
                        ])
                        .args(args)
                        .status()
                        .unwrap()
                        .success()
                );
            }
        }
        fs::write("sidebar", "0 1 28 24").unwrap();
        fs::write("window", "%0|0|/sidebar\n%1|1|/path | space\n").unwrap();
        for count in [1, 16] {
            let mut rows = vec![row(0, false, true, "")];
            for id in 1..=16 {
                let dir = fs::canonicalize(format!("repo{}", id % count)).unwrap();
                rows.push(row(id, id == 1, true, dir.to_str().unwrap()));
            }
            fs::write("panes", rows.join("\n")).unwrap();
            let mut runs = [
                RefreshMode::Legacy,
                RefreshMode::Snapshot,
                RefreshMode::Focus,
                RefreshMode::Parallel,
            ]
            .map(|mode| (state(mode), Vec::new()));
            let mut expected = None;
            for round in 0..44 {
                runs.rotate_left(1);
                for (state, times) in &mut runs {
                    state.timers.port_scan_initialized = true;
                    state.timers.last_port_refresh = Instant::now();
                    let start = Instant::now();
                    let active = state.refresh();
                    let elapsed = start.elapsed();
                    assert!(active);
                    assert_eq!(state.focus_state.focused_pane_id.as_deref(), Some("%1"));
                    assert_eq!(state.repo_groups.len(), count);
                    assert_eq!(
                        state
                            .repo_groups
                            .iter()
                            .map(|g| g.panes.len())
                            .sum::<usize>(),
                        16
                    );
                    assert_eq!(
                        expected.get_or_insert_with(|| state.repo_groups.clone()),
                        &state.repo_groups
                    );
                    if round >= 4 {
                        times.push(elapsed);
                    }
                }
            }
            for (state, mut times) in runs {
                times.sort_unstable();
                println!(
                    "{:?} paths={count} panes=16 n=40 median={:?} p95={:?}",
                    state.refresh_mode, times[19], times[37]
                );
            }
        }
    });
}
