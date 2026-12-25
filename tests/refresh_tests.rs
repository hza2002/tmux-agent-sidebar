//! Run the production refresh against scripted tmux, ps and lsof. The child
//! has private data roots and PATH, without process-wide environment mutation.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tmux_agent_sidebar::state::{AppState, RefreshMode};

const MODES: [RefreshMode; 4] = [
    RefreshMode::Legacy,
    RefreshMode::Snapshot,
    RefreshMode::Focus,
    RefreshMode::Parallel,
];

fn script(path: &Path, body: &str) {
    let count = r#"if [ -f calls ]; then echo "${0##*/}" >> calls; fi"#;
    fs::write(path, format!("#!/bin/sh\n{count}\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn isolated(test: &str, run: impl FnOnce()) {
    if std::env::var("REFRESH_FIXTURE").as_deref() == Ok(test) {
        // A matching variable inherited from the outside must never cause
        // fixture writes or tmux probes in the caller's working directory.
        let cwd = std::env::current_dir().unwrap();
        for key in ["HOME", "TMPDIR", "TMUX_TMPDIR", "TMUX_AGENT_ACTIVITY_DIR"] {
            assert_eq!(std::env::var_os(key).as_deref(), Some(cwd.as_os_str()));
        }
        assert!(std::env::var_os("TMUX").is_none() && std::env::var_os("TMUX_PANE").is_none());
        let path = std::env::var_os("PATH").unwrap();
        assert_eq!(std::env::split_paths(&path).next().as_ref(), Some(&cwd));
        for tool in ["tmux", "ps", "lsof"] {
            assert!(cwd.join(tool).is_file());
        }
        run();
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
    for (tool, body) in [
        ("ps", "exit 0"),
        ("lsof", r"printf 'p101\nn*:3000\n'"),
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
        script(&root.join(tool), body);
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", test, "--nocapture"])
        .current_dir(root)
        .env_clear()
        .env("REFRESH_FIXTURE", test)
        .env("HOME", root)
        .env("TMPDIR", root)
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
    row_fields(id, active, window_active, repo).join("|")
}

fn row_fields(id: usize, active: bool, window_active: bool, repo: &str) -> Vec<String> {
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
    fields
}

#[test]
fn refresh_focus() {
    isolated("refresh_focus", || {
        fs::write("window", "%0|0|/sidebar\n%1|1|/path | space\n").unwrap();
        for mode in MODES {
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

#[test]
fn refresh_rechecks_focus_before_reviewing_or_parking_replies() {
    isolated(
        "refresh_rechecks_focus_before_reviewing_or_parking_replies",
        || {
            fs::write("sidebar", "0 1 28 24").unwrap();
            // The inventory saw %1. While ps ran the user switched to %2.
            fs::write("window", "%0|0|/sidebar\n%1|0|/old\n%2|1|/new\n").unwrap();
            for reason in ["response_ready", "response_reviewing"] {
                let mut fields = row_fields(2, false, true, "");
                fields[7] = "waiting".into();
                fields[18] = reason.into();
                fs::write(
                    "panes",
                    [
                        row(0, false, true, ""),
                        row(1, true, true, ""),
                        fields.join("|"),
                    ]
                    .join("\n"),
                )
                .unwrap();
                for mode in [RefreshMode::Focus, RefreshMode::Parallel] {
                    let mut state = state(mode);
                    assert!(state.refresh());
                    assert_eq!(state.focus_state.focused_pane_id.as_deref(), Some("%2"));
                }
            }
        },
    );
}

fn fixture_git(dir: &str, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=f@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn refresh_shares_git_queries_only_within_each_worktree() {
    isolated(
        "refresh_shares_git_queries_only_within_each_worktree",
        || {
            fs::create_dir("repo").unwrap();
            fixture_git("repo", &["init", "-q", "-b", "main"]);
            fixture_git("repo", &["commit", "--allow-empty", "-qm", "fixture"]);
            fixture_git(
                "repo",
                &["worktree", "add", "-q", "-b", "topic", "../linked"],
            );
            fs::write("sidebar", "0 1 28 24").unwrap();
            fs::write("window", "%0|0|/sidebar\n%1|1|/path | space\n").unwrap();
            inventory(16, |id| {
                let root = if id % 2 == 0 { "repo" } else { "linked" };
                let dir = format!("{root}/sub{id}");
                fs::create_dir(&dir).unwrap();
                dir
            });
            script(Path::new("git"), r#"PATH=${PATH#*:} exec git "$@""#);
            for mode in MODES {
                fs::write("calls", "").unwrap();
                let mut state = state(mode);
                assert!(state.refresh());
                let calls = fs::read_to_string("calls").unwrap();
                assert_eq!(calls.lines().filter(|line| *line == "git").count(), 2);
                assert_eq!(state.repo_groups.len(), 1);
                let panes = &state.repo_groups[0].panes;
                assert_eq!(panes.len(), 16);
                for (pane, git) in panes {
                    let linked = pane.path.contains("/linked/");
                    assert_eq!(git.is_worktree, linked);
                    assert_eq!(
                        git.branch.as_deref(),
                        Some(if linked { "topic" } else { "main" })
                    );
                }
            }
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum Tick {
    Regular,
    PortScan,
    // Same Git shim and input producer for control (0) and injected delay.
    Input(u64),
}

fn percentiles(samples: &mut [Duration]) -> String {
    samples.sort_unstable();
    let ms = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    format!(
        "n={} p50_ms={:.3} p95_ms={:.3}",
        samples.len(),
        ms(50),
        ms(95)
    )
}

// Queue a down action when the first Git process starts. The refresh thread
// can apply it only after refresh returns. This excludes polling and drawing.
fn queue_down() -> std::sync::mpsc::Receiver<(Instant, isize)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        while !Path::new("git-started").exists() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "Git did not start"
            );
            std::thread::sleep(Duration::from_micros(100));
        }
        tx.send((Instant::now(), 1)).unwrap();
    });
    rx
}

fn inventory(panes: usize, directory: impl Fn(usize) -> String) {
    let mut rows = vec![row(0, false, true, "")];
    let mut processes = String::new();
    for id in 1..=panes {
        let dir = fs::canonicalize(directory(id)).unwrap();
        rows.push(row(id, id == 1, true, dir.to_str().unwrap()));
        processes.push_str(&format!(
            "{} 1 Wed Nov 11 22:00:01 2026 claude claude\n",
            100 + id
        ));
    }
    script(Path::new("ps"), &format!("printf '%s' '{processes}'"));
    fs::write("panes", rows.join("\n")).unwrap();
}

fn refresh_sample(state: &mut AppState, tick: Tick) -> (Duration, Option<Duration>) {
    state.timers.port_scan_initialized = !matches!(tick, Tick::PortScan);
    state.timers.last_port_refresh = Instant::now();
    state.global.selected_pane_row = 0;
    let pending = matches!(tick, Tick::Input(_)).then(queue_down);
    let start = Instant::now();
    let active = state.refresh();
    let end = Instant::now();
    let wait = pending.and_then(|rx| {
        let (sent, delta) = rx.recv().unwrap();
        assert!(state.move_pane_selection(delta));
        state.global.queue_cursor_save();
        let wait = sent.elapsed();
        assert_eq!(state.global.selected_pane_row, 1);
        fs::remove_file("git-started").unwrap();
        // A descheduled producer can miss the refresh. Report the actual n.
        (start..=end).contains(&sent).then_some(wait)
    });
    assert!(active && !state.focus_state.sidebar_focused);
    (end - start, wait)
}

fn measure(panes: usize, repos: usize, paths: usize, tick: Tick) {
    inventory(panes, |id| {
        let index = (id - 1) % paths;
        let prefix = if index < repos { "repo" } else { "linked" };
        format!("{prefix}{index}")
    });
    // Only the first warmup counts commands. Remove the Git wrapper for
    // normal timings so each extra lookup costs a real Git invocation.
    let probe = match tick {
        Tick::Input(ms) => format!(": >git-started\nsleep 0.{ms:03} || exit 1"),
        _ => String::new(),
    };
    script(
        Path::new("git"),
        &format!("{probe}\nPATH=${{PATH#*:}}\nexec git \"$@\""),
    );
    let scan = matches!(tick, Tick::PortScan);
    let input = matches!(tick, Tick::Input(_));
    let mut runs = MODES.map(|mode| (state(mode), Vec::new(), Vec::new(), [0; 4]));
    let mut expected = None;
    for round in 0..44 {
        for (state, times, waits, counts) in &mut runs {
            if round == 0 {
                fs::write("calls", "").unwrap();
            }
            let (elapsed, wait) = refresh_sample(state, tick);
            if round == 0 {
                let calls = fs::read_to_string("calls").unwrap();
                *counts = ["tmux", "ps", "lsof", "git"]
                    .map(|tool| calls.lines().filter(|line| *line == tool).count());
                let probes = match state.refresh_mode {
                    RefreshMode::Legacy | RefreshMode::Snapshot => 3,
                    _ => 1,
                };
                assert_eq!(*counts, [probes, 1, usize::from(scan), paths]);
                fs::remove_file("calls").unwrap();
            }
            assert_eq!(state.focus_state.focused_pane_id.as_deref(), Some("%1"));
            assert_eq!(state.repo_groups.len(), repos);
            let all = state.repo_groups.iter().flat_map(|g| &g.panes);
            assert_eq!(all.clone().count(), panes);
            assert!(all.clone().all(|(_, git)| git.repo_root.is_some()));
            assert_eq!(
                all.filter(|(_, git)| git.is_worktree).count(),
                paths - repos
            );
            if scan {
                assert_eq!(state.pane_ports("%1"), Some([3000].as_slice()));
            }
            assert_eq!(
                expected.get_or_insert_with(|| state.repo_groups.clone()),
                &state.repo_groups
            );
            if round >= 4 {
                times.push(elapsed);
                waits.extend(wait);
            }
        }
        if round == 0 && !input {
            fs::remove_file("git").unwrap();
        }
        runs.rotate_left(1);
    }
    if input {
        fs::remove_file("git").unwrap();
    }
    for (state, mut times, mut waits, counts) in runs {
        let wait = if input {
            assert!(!waits.is_empty(), "no inputs during refresh");
            format!(" queue_to_selection {}", percentiles(&mut waits))
        } else {
            String::new()
        };
        println!(
            "{:?} {tick:?} panes={panes} repos={repos} paths={paths} tmux/ps/lsof/git={counts:?} refresh {}{wait}",
            state.refresh_mode,
            percentiles(&mut times)
        );
    }
}

fn benchmark_fixture() {
    assert_eq!(RefreshMode::default(), RefreshMode::Parallel);
    for id in 0..16 {
        let dir = format!("repo{id}");
        fs::create_dir(&dir).unwrap();
        fixture_git(&dir, &["init", "-q"]);
        fixture_git(&dir, &["commit", "--allow-empty", "-qm", "fixture"]);
        if id > 0 {
            fixture_git(
                "repo0",
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    &format!("../linked{id}"),
                ],
            );
        }
    }
    fs::write("sidebar", "0 1 28 24").unwrap();
    fs::write("window", "%0|0|/sidebar\n%1|1|/path | space\n").unwrap();
}

#[test]
#[ignore = "release measurement of scripted refresh with local Git"]
fn refresh_benchmark() {
    isolated("refresh_benchmark", || {
        benchmark_fixture();
        for n in [5, 16] {
            measure(n, 1, 1, Tick::Regular);
            measure(n, 2, 2, Tick::Regular);
            measure(n, n, n, Tick::Regular);
            measure(n, 1, n, Tick::Regular);
            measure(n, 1, 1, Tick::PortScan);
        }
    });
}

#[test]
#[ignore = "release measurement of synthetic input during Git lookups"]
fn refresh_input_benchmark() {
    isolated("refresh_input_benchmark", || {
        benchmark_fixture();
        for n in [5, 16] {
            for paths in [1, n] {
                measure(n, paths, paths, Tick::Input(0));
                measure(n, paths, paths, Tick::Input(20));
            }
        }
    });
}
