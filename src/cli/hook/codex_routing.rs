//! Codex compatibility routing: titles select clients, hooks own lifecycle.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::adapter::codex::identity::{self, TitleIdentity};
use crate::event::AgentEvent;
use crate::pane_lock::PaneHookLock;
use crate::process::ProcessSnapshot;
use crate::tmux;

use crate::adapter::codex::control as transport;

const FORMAT: &str = "#{q:pane_id}|#{q:pane_pid}|#{q:pane_title}|#{q:@pane_session_id}|#{q:@pane_turn_id}|#{q:@pane_completed_turn_id}";

#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneObservation {
    pane: String,
    pid: u32,
    title: String,
    session: String,
    turn: String,
    completed: String,
}

fn parse_observation(line: &str) -> Option<PaneObservation> {
    let fields = tmux::split_tmux_fields(line, '|');
    if fields.len() != 6 || !fields[0].starts_with('%') {
        return None;
    }
    Some(PaneObservation {
        pane: fields[0].clone(),
        pid: fields[1].parse().ok()?,
        title: fields[2].clone(),
        session: fields[3].clone(),
        turn: fields[4].clone(),
        completed: fields[5].clone(),
    })
}

fn tmux_read(socket: &Path, args: &[&str], deadline: Instant) -> Result<String, String> {
    crate::bounded_command::output(
        Command::new("tmux").arg("-S").arg(socket).args(args),
        deadline,
    )
}

fn processes(deadline: Instant) -> Result<ProcessSnapshot, String> {
    crate::bounded_command::output(
        Command::new("ps").args(["-ww", "-eo", "pid=,ppid=,comm=,args="]),
        deadline,
    )
    .map(|text| ProcessSnapshot::from_ps_output(&text))
}

fn event_session(event: &AgentEvent) -> Option<&str> {
    match event {
        AgentEvent::SessionStart { session_id, .. }
        | AgentEvent::UserPromptSubmit { session_id, .. }
        | AgentEvent::Stop { session_id, .. }
        | AgentEvent::PermissionRequest { session_id, .. }
        | AgentEvent::ActivityLog { session_id, .. } => session_id.as_deref(),
        _ => None,
    }
}

fn selected(title: &str, session: &str, ids: Option<&[String]>) -> bool {
    match identity::title_identity(title) {
        Some(TitleIdentity::Full(id)) => id == session,
        Some(TitleIdentity::Prefix(prefix)) => ids.is_some_and(|ids| {
            let mut matches = ids.iter().filter(|id| id.starts_with(&prefix));
            matches.next().is_some_and(|id| id == session) && matches.next().is_none()
        }),
        None => false,
    }
}

fn same_session_start_has_turn(event: &AgentEvent, pane: &PaneObservation) -> bool {
    matches!(event, AgentEvent::SessionStart { .. })
        && event_session(event) == Some(pane.session.as_str())
        && (!pane.turn.is_empty() || !pane.completed.is_empty())
}

fn context_unchanged(before: &PaneObservation, after: &PaneObservation) -> bool {
    before.pane == after.pane
        && before.pid == after.pid
        && before.session == after.session
        && before.turn == after.turn
        && before.completed == after.completed
}

/// Separate protocol output from pane writes even when routing fails.
pub(super) fn dispatch(mut event: AgentEvent) -> i32 {
    let response = match &mut event {
        AgentEvent::Stop { response, .. } => response.take(),
        _ => None,
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    let result = match std::env::var_os("SIDEBAR_CODEX_CONTROL_SOCKET") {
        Some(control) => route(&event, PathBuf::from(control), deadline),
        None => legacy(&event, deadline),
    };
    if let Err(error) = result {
        eprintln!("codex sidebar routing: {error}");
    }
    if let Some(response) = response {
        println!("{response}");
    }
    0
}

fn route(event: &AgentEvent, control: PathBuf, deadline: Instant) -> Result<(), String> {
    if !control.is_absolute() {
        return Err("control socket must be absolute; re-run setup codex".into());
    }
    let socket = crate::pane_lock::socket_path(std::env::var("TMUX").ok().as_deref())
        .ok_or("tmux server is not explicitly configured; re-run setup codex")?;
    let session = event_session(event)
        .filter(|id| identity::title_identity(id) == Some(TitleIdentity::Full((*id).into())))
        .ok_or("event has no canonical session UUID")?;
    let output = tmux_read(&socket, &["list-panes", "-a", "-F", FORMAT], deadline)?;
    let snapshot = processes(deadline)?;
    let mut panes: Vec<_> = output
        .lines()
        .filter_map(parse_observation)
        .filter_map(|pane| {
            let clients = identity::interactive_clients(&snapshot, pane.pid);
            (clients.len() == 1).then(|| (pane, clients[0]))
        })
        .collect();
    panes.sort_by(|a, b| a.0.pane.cmp(&b.0.pane));
    panes.dedup_by(|a, b| a.0.pane == b.0.pane);
    // Positive ancestry wins over titles, including when scoped hooks are used
    // by an embedded TUI. Never route that hook to another view of the same ID.
    let origin = identity::hook_origin(&snapshot, std::process::id());
    let embedded = match origin {
        identity::HookOrigin::Interactive(client) => Some(client),
        identity::HookOrigin::Unsupported => return Err("unsupported Codex hook ancestor".into()),
        _ => None,
    };
    panes.retain(|(_, client)| {
        embedded.map_or_else(
            || identity::client_requires_daemon(&snapshot, *client),
            |owner| *client == owner,
        )
    });
    observe_turn(
        event,
        embedded.is_some(),
        (origin == identity::HookOrigin::Server).then_some(control.as_path()),
        deadline,
    );
    let needs_ids = embedded.is_none() && panes.iter().any(|(pane,_)| matches!(identity::title_identity(&pane.title), Some(TitleIdentity::Prefix(ref prefix)) if session.starts_with(prefix)));
    let ids = if needs_ids {
        let lookup_deadline = deadline.min(Instant::now() + Duration::from_millis(250));
        match transport::loaded_thread_ids(&control, lookup_deadline) {
            Ok(ids) => Some(ids),
            Err(error) => {
                eprintln!("codex sidebar routing: loaded thread lookup failed: {error}");
                None
            }
        }
    } else {
        None
    };
    for (pane, client) in panes {
        if Instant::now() >= deadline {
            return Err("routing budget exhausted".into());
        }
        if embedded.is_none() && !selected(&pane.title, session, ids.as_deref()) {
            continue;
        }
        let Ok(_lock) = PaneHookLock::acquire(
            &pane.pane,
            Some(deadline.min(Instant::now() + Duration::from_millis(50))),
        ) else {
            eprintln!("codex sidebar routing: pane {} lock unavailable", pane.pane);
            continue;
        };
        let fresh = tmux_read(
            &socket,
            &["display-message", "-p", "-t", &pane.pane, FORMAT],
            deadline,
        )?;
        let Some(fresh) = parse_observation(fresh.trim_end()) else {
            continue;
        };
        if !context_unchanged(&pane, &fresh)
            || (embedded.is_none() && !selected(&fresh.title, session, ids.as_deref()))
        {
            continue;
        }
        let fresh_processes = processes(deadline)?;
        if identity::interactive_clients(&fresh_processes, fresh.pid) != vec![client] {
            continue;
        }
        if embedded.is_some()
            && !identity::hook_belongs_to_client(&fresh_processes, std::process::id(), client)
        {
            continue;
        }
        apply(
            event,
            &fresh,
            if embedded.is_some() {
                None
            } else {
                Some(client)
            },
        );
    }
    Ok(())
}

/// Legacy hooks remain usable only with positive in-process ancestry proof.
fn legacy(event: &AgentEvent, deadline: Instant) -> Result<(), String> {
    let pane = super::tmux_pane();
    if pane.is_empty() {
        return Err("missing daemon routing configuration".into());
    }
    let socket = crate::pane_lock::socket_path(std::env::var("TMUX").ok().as_deref())
        .ok_or("missing tmux socket")?;
    let output = tmux_read(
        &socket,
        &["display-message", "-p", "-t", &pane, FORMAT],
        deadline,
    )?;
    let observation = parse_observation(output.trim_end()).ok_or("invalid pane observation")?;
    let snapshot = processes(deadline)?;
    let proven = identity::interactive_clients(&snapshot, observation.pid)
        .into_iter()
        .find(|&client| identity::hook_belongs_to_client(&snapshot, std::process::id(), client));
    let Some(client) = proven else {
        return Err("daemon hooks require explicit sockets; re-run setup codex".into());
    };
    let _lock = PaneHookLock::acquire(
        &pane,
        Some(deadline.min(Instant::now() + Duration::from_millis(50))),
    )
    .map_err(|_| "pane lock unavailable")?;
    let fresh = tmux_read(
        &socket,
        &["display-message", "-p", "-t", &pane, FORMAT],
        deadline,
    )?;
    let fresh = parse_observation(fresh.trim_end()).ok_or("pane disappeared")?;
    if !context_unchanged(&observation, &fresh) {
        return Ok(());
    }
    let snapshot = processes(deadline)?;
    if identity::interactive_clients(&snapshot, fresh.pid) != vec![client]
        || !identity::hook_belongs_to_client(&snapshot, std::process::id(), client)
    {
        return Ok(());
    }
    observe_turn(event, true, None, deadline);
    apply(event, &fresh, None);
    Ok(())
}

fn observe_turn(event: &AgentEvent, embedded: bool, control: Option<&Path>, deadline: Instant) {
    let (session, turn) = match event {
        AgentEvent::UserPromptSubmit {
            session_id: Some(session),
            turn_id: Some(turn),
            ..
        }
        | AgentEvent::Stop {
            session_id: Some(session),
            turn_id: Some(turn),
            ..
        } => (session, turn),
        _ => return,
    };
    if tmux::get_option(tmux::SIDEBAR_QUOTA).is_some_and(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0" | "no"
        )
    }) {
        return;
    }
    if let Some(observation) = turn_observation(session, turn, embedded, control, deadline)
        && let Err(error) = crate::usage::attribution::publish(&observation)
    {
        eprintln!("codex usage attribution: {error}");
    }
}

fn turn_observation(
    session: &str,
    turn: &str,
    embedded: bool,
    control: Option<&Path>,
    deadline: Instant,
) -> Option<crate::usage::attribution::Observation> {
    // A failed lookup or unproven server supplies no observation. Publishing
    // daemon/None here would permanently conflict with a successful hook.
    let account = if embedded {
        None
    } else {
        transport::account_id(
            control?,
            deadline.min(Instant::now() + Duration::from_millis(250)),
        )
        .inspect_err(|error| eprintln!("codex usage attribution: {error}"))
        .ok()?
    };
    Some(crate::usage::attribution::Observation {
        session: session.to_owned(),
        turn: turn.to_owned(),
        observed_at: crate::time::now_epoch_secs(),
        runtime: if embedded { "embedded" } else { "daemon" }.into(),
        account,
    })
}

fn v7_timestamp(id: &str) -> Option<&str> {
    (identity::canonical_uuid(id)
        && id.as_bytes()[14] == b'7'
        && matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'))
    .then(|| &id[..13])
}

fn apply(event: &AgentEvent, pane: &PaneObservation, client: Option<u32>) {
    if let AgentEvent::PermissionRequest {
        session_id,
        turn_id,
        ..
    }
    | AgentEvent::ActivityLog {
        session_id,
        turn_id,
        ..
    }
    | AgentEvent::Stop {
        session_id,
        turn_id,
        ..
    } = event
    {
        let bound = !pane.session.is_empty() && session_id.as_deref() == Some(&pane.session);
        if let Some(client) = client
            && (!bound
                || pane.turn.is_empty()
                || turn_id.is_none()
                || tmux::get_pane_option_value(&pane.pane, tmux::PANE_CODEX_ROUTING) != "title-v1"
                || tmux::get_pane_option_value(&pane.pane, tmux::PANE_CODEX_CLIENT_PID)
                    != client.to_string())
        {
            return;
        }
        if let Some(turn) = turn_id
            && !pane.turn.is_empty()
            && turn != &pane.turn
        {
            if !bound
                || pane.completed != pane.turn
                || !v7_timestamp(turn)
                    .zip(v7_timestamp(&pane.turn))
                    .is_some_and(|(next, previous)| next > previous)
            {
                return;
            }
            super::handlers::begin_turn(&pane.pane, Some(turn), false);
        }
    }
    // A delayed prompt must not reclaim a pane after its continuation started.
    if let AgentEvent::UserPromptSubmit {
        session_id,
        turn_id: Some(turn),
        ..
    } = event
        && session_id.as_deref() == Some(&pane.session)
        && v7_timestamp(turn)
            .zip(v7_timestamp(&pane.turn))
            .is_some_and(|(incoming, current)| incoming < current || turn == &pane.completed)
    {
        return;
    }
    if same_session_start_has_turn(event, pane) {
        return;
    }
    super::handle_event(&pane.pane, "codex", event.clone());
    if matches!(
        event,
        AgentEvent::SessionStart { .. } | AgentEvent::UserPromptSubmit { .. }
    ) && event_session(event)
        == Some(tmux::get_pane_option_value(&pane.pane, tmux::PANE_SESSION_ID).as_str())
    {
        if let Some(client) = client {
            tmux::set_pane_option(&pane.pane, tmux::PANE_CODEX_ROUTING, "title-v1");
            tmux::set_pane_option(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, &client.to_string());
        } else {
            tmux::unset_pane_option(&pane.pane, tmux::PANE_CODEX_ROUTING);
            tmux::unset_pane_option(&pane.pane, tmux::PANE_CODEX_CLIENT_PID);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "01a12ada-edfc-75a3-a451-d6312dd93d6d";

    #[test]
    fn failed_or_unproven_daemon_reads_cannot_publish_a_false_signout() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.sock");
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(turn_observation(ID, "t1", false, None, deadline).is_none());
        assert!(turn_observation(ID, "t1", false, Some(&missing), deadline).is_none());
        let embedded = turn_observation(ID, "t1", true, None, deadline).unwrap();
        assert_eq!(embedded.runtime, "embedded");
        assert_eq!(embedded.account, None);
    }

    fn event(name: &str) -> AgentEvent {
        crate::event::resolve_adapter("codex")
            .unwrap()
            .parse(
                name,
                &json!({"session_id":ID,"turn_id":"t1","prompt":"hello","cwd":"/tmp","tool_name":"Bash","tool_input":{"command":"true"}}),
            )
            .unwrap()
    }
    fn pane() -> PaneObservation {
        PaneObservation {
            pane: "%ROUTING_TEST".into(),
            pid: 1,
            title: ID.into(),
            session: ID.into(),
            turn: String::new(),
            completed: String::new(),
        }
    }

    #[test]
    fn successor_requires_a_completed_turn_and_unambiguous_time() {
        let _guard = tmux::test_mock::install();
        let old = "01900000-0001-7000-8000-000000000001";
        let new = "01900000-0002-7000-8000-000000000001";
        for (incoming, completed, session) in [
            (new, "", ID),
            (new, "legacy", ID),
            (new, old, "child"),
            ("01900000-0001-7fff-bfff-ffffffffffff", old, ID),
            ("01900000-0002-4000-8000-000000000001", old, ID),
            ("01900000-0002-7000-c000-000000000001", old, ID),
            ("bad", old, ID),
        ] {
            let mut pane = pane();
            pane.turn = old.into();
            pane.completed = completed.into();
            tmux::test_mock::set(&pane.pane, tmux::PANE_TURN_ID, old);
            let event = crate::event::resolve_adapter("codex")
                .unwrap()
                .parse("stop", &json!({"session_id":session,"turn_id":incoming}))
                .unwrap();
            apply(&event, &pane, None);
            assert_eq!(
                tmux::get_pane_option_value(&pane.pane, tmux::PANE_TURN_ID),
                old
            );
        }
    }

    #[test]
    fn goal_successor_dispatches_first_hook_and_rejects_late_events() {
        let _guard = tmux::test_mock::install();
        let old = "01900000-0001-7000-8000-000000000001";
        let next = "01900000-0002-7000-8000-000000000001";
        let hook = |name: &str, turn: &str| {
            crate::event::resolve_adapter("codex").unwrap()
            .parse(name, &json!({"session_id":ID,"turn_id":turn,"tool_name":"Bash","last_assistant_message":"done"})).unwrap()
        };
        for client in [Some(2), None] {
            for (name, status) in [
                ("activity-log", "running"),
                ("permission-request", "waiting"),
                ("stop", "waiting"),
            ] {
                let mut pane = pane();
                pane.turn = old.into();
                pane.completed = old.into();
                let set = |key, value| tmux::test_mock::set(&pane.pane, key, value);
                set(tmux::PANE_SESSION_ID, ID);
                set(tmux::PANE_TURN_ID, old);
                set(tmux::PANE_COMPLETED_TURN_ID, old);
                set(tmux::PANE_CODEX_ROUTING, "title-v1");
                set(tmux::PANE_CODEX_CLIENT_PID, "2");
                set(tmux::PANE_STATUS, "idle");
                set(tmux::PANE_PROMPT, "prior response");
                apply(&hook(name, next), &pane, client);
                let get = |key| tmux::get_pane_option_value(&pane.pane, key);
                assert_eq!(get(tmux::PANE_STATUS), status, "{name} {client:?}");
                assert_eq!(get(tmux::PANE_TURN_ID), next);
                pane.turn = next.into();
                pane.completed = get(tmux::PANE_COMPLETED_TURN_ID);
                if name == "stop" {
                    assert_eq!(pane.completed, next);
                    assert_eq!(get(tmux::PANE_PROMPT), "done");
                    assert_eq!(get(tmux::PANE_ATTENTION), "notification");
                    apply(&hook("activity-log", next), &pane, client);
                } else {
                    assert!(pane.completed.is_empty());
                    assert_eq!(get(tmux::PANE_PROMPT), "prior response");
                    if name == "permission-request" {
                        assert_eq!(get(tmux::PANE_WAIT_REASON), "permission");
                    }
                }
                apply(&hook("user-prompt-submit", old), &pane, client);
                apply(&hook("stop", old), &pane, client);
                apply(&hook("activity-log", old), &pane, client);
                assert_eq!(get(tmux::PANE_STATUS), status);
                assert_eq!(get(tmux::PANE_COMPLETED_TURN_ID), pane.completed);
            }
        }
    }

    #[test]
    fn selected_client_cannot_bootstrap_permission_activity_or_stop() {
        let _guard = tmux::test_mock::install();
        for name in ["permission-request", "activity-log", "stop"] {
            for (session, turn) in [("", ""), (ID, ""), (ID, "different"), ("other", "t1")] {
                let mut pane = pane();
                pane.session = session.into();
                pane.turn = turn.into();
                tmux::test_mock::set(&pane.pane, tmux::PANE_STATUS, "idle");
                tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_ROUTING, "title-v1");
                tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, "2");
                apply(&event(name), &pane, Some(2));
                assert!(
                    !tmux::test_mock::contains(&pane.pane, tmux::PANE_AGENT),
                    "{name}: {session}/{turn}"
                );
                assert_eq!(
                    tmux::test_mock::get(&pane.pane, tmux::PANE_STATUS).as_deref(),
                    Some("idle")
                );
                assert!(!tmux::test_mock::contains(
                    &pane.pane,
                    tmux::PANE_WAIT_REASON
                ));
                assert!(!tmux::test_mock::contains(
                    &pane.pane,
                    tmux::PANE_COMPLETED_TURN_ID
                ));
            }
            let mut pane = pane();
            pane.turn = "t1".into();
            tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_ROUTING, "title-v1");
            tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, "2");
            let mut without_turn = event(name);
            match &mut without_turn {
                AgentEvent::PermissionRequest { turn_id, .. }
                | AgentEvent::ActivityLog { turn_id, .. }
                | AgentEvent::Stop { turn_id, .. } => *turn_id = None,
                _ => unreachable!(),
            }
            apply(&without_turn, &pane, Some(2));
            assert!(
                !tmux::test_mock::contains(&pane.pane, tmux::PANE_AGENT),
                "{name} without event turn"
            );
        }
    }

    #[test]
    fn selected_client_permission_accepts_established_matching_turn() {
        let _guard = tmux::test_mock::install();
        let mut pane = pane();
        pane.turn = "t1".into();
        tmux::test_mock::set(&pane.pane, tmux::PANE_SESSION_ID, ID);
        tmux::test_mock::set(&pane.pane, tmux::PANE_TURN_ID, "t1");
        tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_ROUTING, "title-v1");
        tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, "2");
        apply(&event("permission-request"), &pane, Some(2));
        assert_eq!(
            tmux::test_mock::get(&pane.pane, tmux::PANE_WAIT_REASON).as_deref(),
            Some("permission")
        );
    }

    #[test]
    fn selected_client_rejects_legacy_or_previous_client_context() {
        let _guard = tmux::test_mock::install();
        let mut pane = pane();
        pane.turn = "t1".into();
        tmux::test_mock::set(&pane.pane, tmux::PANE_SESSION_ID, ID);
        tmux::test_mock::set(&pane.pane, tmux::PANE_TURN_ID, "t1");
        for (marker, pid) in [
            ("", "2"),
            ("unknown", "2"),
            ("title-v1", ""),
            ("title-v1", "3"),
            ("title-v1", "bad"),
        ] {
            tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_ROUTING, marker);
            tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, pid);
            for name in ["permission-request", "activity-log", "stop"] {
                apply(&event(name), &pane, Some(2));
                assert!(!tmux::test_mock::contains(
                    &pane.pane,
                    tmux::PANE_WAIT_REASON
                ));
                assert!(!tmux::test_mock::contains(
                    &pane.pane,
                    tmux::PANE_COMPLETED_TURN_ID
                ));
                assert!(!tmux::test_mock::contains(&pane.pane, tmux::PANE_AGENT));
            }
        }
    }

    #[test]
    fn prefix_collision_and_absence_fail_closed() {
        let title = format!("{}... ⠋", &ID[..29]);
        assert!(selected(&title, ID, Some(&[ID.into()])));
        assert!(!selected(&title, ID, None));
        assert!(!selected(&title, ID, Some(&[])));
        assert!(!selected(
            &title,
            ID,
            Some(&[ID.into(), format!("{}eeeeeee", &ID[..29])])
        ));
        assert!(selected(ID, ID, None));
    }

    #[test]
    fn late_start_preserves_turn_and_review_state() {
        let _guard = tmux::test_mock::install();
        let mut pane = pane();
        pane.turn = "newer".into();
        tmux::test_mock::set(&pane.pane, tmux::PANE_TURN_ID, "newer");
        tmux::test_mock::set(
            &pane.pane,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
        );
        apply(&event("session-start"), &pane, Some(2));
        assert_eq!(
            tmux::test_mock::get(&pane.pane, tmux::PANE_TURN_ID).as_deref(),
            Some("newer")
        );
        assert_eq!(
            tmux::test_mock::get(&pane.pane, tmux::PANE_WAIT_REASON).as_deref(),
            Some(tmux::WAIT_REASON_RESPONSE_REVIEWING)
        );
    }

    #[test]
    fn prompt_establishes_routing_provenance_but_stop_does_not_bootstrap() {
        let _guard = tmux::test_mock::install();
        let pane = pane();
        let mut stop = event("stop");
        if let AgentEvent::Stop { response, .. } = &mut stop {
            *response = None;
        }
        apply(&stop, &pane, Some(2));
        assert!(!tmux::test_mock::contains(
            &pane.pane,
            tmux::PANE_CODEX_ROUTING
        ));
        apply(&event("user-prompt-submit"), &pane, Some(2));
        assert_eq!(
            tmux::test_mock::get(&pane.pane, tmux::PANE_CODEX_ROUTING).as_deref(),
            Some("title-v1")
        );
        assert_eq!(
            tmux::test_mock::get(&pane.pane, tmux::PANE_CODEX_CLIENT_PID).as_deref(),
            Some("2")
        );
    }

    #[test]
    fn locked_dispatch_rejects_changed_lifecycle_context() {
        let pane = pane();
        assert!(context_unchanged(&pane, &pane));
        for field in 0..3 {
            let mut fresh = pane.clone();
            match field {
                0 => fresh.session = "new".into(),
                1 => fresh.turn = "new".into(),
                _ => fresh.completed = "new".into(),
            }
            assert!(!context_unchanged(&pane, &fresh));
        }
    }

    #[test]
    fn legacy_prompt_removes_previous_title_provenance() {
        let _guard = tmux::test_mock::install();
        let pane = pane();
        tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_ROUTING, "title-v1");
        tmux::test_mock::set(&pane.pane, tmux::PANE_CODEX_CLIENT_PID, "2");
        apply(&event("user-prompt-submit"), &pane, None);
        assert!(!tmux::test_mock::contains(
            &pane.pane,
            tmux::PANE_CODEX_ROUTING
        ));
        assert!(!tmux::test_mock::contains(
            &pane.pane,
            tmux::PANE_CODEX_CLIENT_PID
        ));
    }
}

#[cfg(test)]
mod property_codex_continuation {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_later_timestamp_can_succeed_a_completed_turn() {
        let adapter = crate::event::resolve_adapter("codex").unwrap();
        let uuid = |time: u64, tail| {
            format!(
                "{:08x}-{:04x}-7000-8000-{tail:012x}",
                time >> 16,
                time & 0xffff
            )
        };
        for previous in [0xffff, 0x10000, 0x1900000ffff] {
            for incoming in [previous - 1, previous, previous + 1] {
                for completed in [false, true] {
                    let _guard = tmux::test_mock::install();
                    let old = uuid(previous, 1);
                    let new = uuid(incoming, 2);
                    let stamp = if completed { old.as_str() } else { "" };
                    let pane =
                        parse_observation(&format!("%2|1|title|session|{old}|{stamp}")).unwrap();
                    for (key, value) in [
                        (tmux::PANE_TURN_ID, old.as_str()),
                        (tmux::PANE_COMPLETED_TURN_ID, stamp),
                        (tmux::PANE_SESSION_ID, "session"),
                        (tmux::PANE_CODEX_ROUTING, "title-v1"),
                        (tmux::PANE_CODEX_CLIENT_PID, "2"),
                    ] {
                        tmux::test_mock::set(&pane.pane, key, value);
                    }
                    let payload =
                        json!({"session_id": "session", "turn_id": new, "tool_name":"Bash"});
                    apply(
                        &adapter.parse("permission-request", &payload).unwrap(),
                        &pane,
                        Some(2),
                    );
                    let expected = if completed && incoming > previous {
                        &new
                    } else {
                        &old
                    };
                    assert_eq!(
                        tmux::get_pane_option_value(&pane.pane, tmux::PANE_TURN_ID),
                        *expected,
                        "from={old} to={new} completed={completed}"
                    );
                }
            }
        }
    }
}
