use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn tmux(root: &Path, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .arg("-S")
        .arg(root.join("tmux.sock"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}
fn wait_file(path: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(v) = serde_json::from_str(&text)
        {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out: {}", path.display());
        std::thread::sleep(Duration::from_millis(15));
    }
}
fn report(channel: &Path, change: Value) -> Value {
    let out = channel.with_extension("result");
    let _ = std::fs::remove_file(&out);
    std::fs::write(channel, serde_json::to_vec(&change).unwrap()).unwrap();
    wait_file(&out)
}
#[test]
#[ignore = "requires local tmux and Node"]
fn independent_owners_revisions_acknowledgement_and_crash_cleanup() {
    // Ensure lsof has a listening socket, so the port/liveness scan executes
    // even on a machine without development servers.
    let _listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut servers = Vec::new();
    for _ in 0..2 {
        let root = tempfile::Builder::new()
            .prefix("sidebar-dsh-test.")
            .tempdir_in("/tmp")
            .unwrap();
        let binary = env!("CARGO_BIN_EXE_tmux-agent-sidebar");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsh_owner.mjs");
        let command = format!(
            "node '{}' '{}' '{}'",
            script.display(),
            binary,
            root.path().join("owner").display()
        );
        tmux(
            root.path(),
            &[
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                "dsh-test",
                &command,
            ],
        );
        let cleanup = scopeguard::guard(root, |root| {
            let _ = Command::new("tmux")
                .arg("-S")
                .arg(root.path().join("tmux.sock"))
                .args(["kill-session", "-t", "dsh-test"])
                .output();
        });
        tmux(
            cleanup.path(),
            &["set-option", "-g", "@sidebar_notifications", "off"],
        );
        wait_file(&cleanup.path().join("owner.ready"));
        servers.push(cleanup);
    }
    for (i, root) in servers.iter().enumerate() {
        let socket = tmux(
            root.path(),
            &["display-message", "-p", "#{socket_path},#{pid},0"],
        );
        // This test binary has a single test and only private servers.
        unsafe {
            std::env::set_var("TMUX", &socket);
        }
        let activity = tmux_agent_sidebar::activity::log_file_path("%0");
        std::fs::create_dir_all(activity.parent().unwrap()).unwrap();
        std::fs::write(&activity, "old agent activity").unwrap();
        let channel = root.path().join("owner");
        assert_eq!(report(&channel, json!({"nonce":1,"change":{}}))["code"], 0);
        assert_eq!(
            tmux(
                root.path(),
                &["show-options", "-pqv", "-t", "dsh-test:0", "@pane_status"]
            ),
            "unknown"
        );
        assert!(!activity.exists(), "new owner clears previous activity");
        let done = report(
            &channel,
            json!({"nonce":2,"change":{"binding":1,"session_id":format!("session-{i}"),"status":"completed","turn_id":"1","completion_id":"1","title":"a | b;"}}),
        );
        assert_eq!(done["code"], 0);
        assert_eq!(
            tmux(
                root.path(),
                &["show-options", "-pqv", "-t", "dsh-test:0", "@pane_name"]
            ),
            "a | b;"
        );
        tmux(
            root.path(),
            &[
                "set-option",
                "-p",
                "-t",
                "dsh-test:0",
                "@pane_status",
                "idle",
            ],
        );
        tmux(
            root.path(),
            &["set-option", "-pu", "-t", "dsh-test:0", "@pane_attention"],
        );
        report(&channel, json!({"nonce":3,"change":{"title":"Renamed"}}));
        assert_eq!(
            tmux(
                root.path(),
                &["show-options", "-pqv", "-t", "dsh-test:0", "@pane_status"]
            ),
            "idle"
        );
        // Older completion cannot resurrect the row after a newer binding.
        report(
            &channel,
            json!({"nonce":4,"change":{"binding":2,"session_id":"other","status":"idle","completion_id":null}}),
        );
        report(&channel, json!({"nonce":5,"raw":done["report"]}));
        assert_eq!(
            tmux(
                root.path(),
                &[
                    "show-options",
                    "-pqv",
                    "-t",
                    "dsh-test:0",
                    "@pane_session_id"
                ]
            ),
            "other"
        );
    }
    // Both servers use %0; their ordering/ownership must remain independent.
    for root in &servers {
        let socket = tmux(
            root.path(),
            &["display-message", "-p", "#{socket_path},#{pid},0"],
        );
        // This test binary has one test. No other thread mutates these variables.
        unsafe {
            std::env::set_var("TMUX", &socket);
        }
        let panes = tmux_agent_sidebar::tmux::query_sessions();
        assert_eq!(
            panes[0].windows[0].panes[0].agent,
            tmux_agent_sidebar::tmux::AgentType::Dsh
        );
        // Exercise the full refresh path, including its second (port) liveness
        // sweep. Query-only tests missed the Node-owned dsh misclassification.
        let mut app = tmux_agent_sidebar::state::AppState::new("%999".into());
        app.refresh();
        assert!(
            app.repo_groups.iter().any(|g| g
                .panes
                .iter()
                .any(|(p, _)| p.agent == tmux_agent_sidebar::tmux::AgentType::Dsh)),
            "port refresh must retain the query-validated Node-owned dsh pane"
        );
        assert_eq!(
            tmux(
                root.path(),
                &["show-options", "-pqv", "-t", "dsh-test:0", "@pane_agent"]
            ),
            "dsh"
        );
        tmux(
            root.path(),
            &["respawn-pane", "-k", "-t", "dsh-test:0", "sleep 60"],
        );
        assert!(
            tmux_agent_sidebar::tmux::query_sessions()
                .iter()
                .all(|s| s.windows.iter().all(|w| w.panes.is_empty()))
        );
        assert_eq!(
            tmux(
                root.path(),
                &["show-options", "-pqv", "-t", "dsh-test:0", "@pane_agent"]
            ),
            ""
        );
    }
    unsafe {
        std::env::remove_var("TMUX");
    }
}
