//! Replay normalized Codex hooks against the same pane through a whole turn.
use super::{context::make_ctx, handle_event, handlers};
use crate::desktop_notification::{DesktopNotificationEvent as Event, DesktopNotificationSettings};
use crate::{event::resolve_adapter, tmux};
use serde_json::json;

fn replay(pane: &str, name: &str, session: &str, turn: &str) {
    let event = resolve_adapter("codex")
        .unwrap()
        .parse(
            name,
            &json!({
                "session_id": session, "turn_id": turn, "prompt": "question",
                "tool_name": "Bash", "tool_input": {"command": "true"},
                "last_assistant_message": "answer",
            }),
        )
        .unwrap();
    assert_eq!(handle_event(pane, "codex", event), 0);
}

fn option(pane: &str, key: &str) -> String {
    tmux::test_mock::get(pane, key).unwrap()
}

fn assert_ignored(pane: &str, name: &str, session: &str, turn: &str) {
    let before: Vec<_> = tmux::AGENT_STATE_KEYS
        .iter()
        .copied()
        .chain([
            tmux::PANE_NOTIFICATION_RUN_ID,
            tmux::PANE_OS_NOTIFY_PERMISSION_REQUIRED,
            tmux::PANE_OS_NOTIFY_TASK_COMPLETED,
        ])
        .map(|key| (key, option(pane, key)))
        .collect();
    let log = crate::activity::log_version(pane);
    replay(pane, name, session, turn);
    let case = format!("{name} session={session:?} turn={turn:?}");
    for (key, value) in before {
        assert_eq!(option(pane, key), value, "{case} changed {key}");
    }
    assert_eq!(crate::activity::log_version(pane), log, "{case}");
}

#[test]
fn stale_and_incomplete_hooks_are_inert_at_every_transition() {
    let pane = "%CODEX_TRANSITIONS";
    let _guard = tmux::test_mock::install();
    scopeguard::defer! { std::fs::remove_file(crate::activity::log_file_path(pane)).ok(); }
    let send = |name| replay(pane, name, "session", "B");
    let get = |key| option(pane, key);
    replay(pane, "user-prompt-submit", "session", "A");
    for (event, status, reason, completed) in [
        ("user-prompt-submit", "running", "", false),
        ("permission-request", "waiting", "permission", false),
        ("activity-log", "running", "", false),
        ("stop", "waiting", tmux::WAIT_REASON_RESPONSE_READY, true),
        (
            "review",
            "waiting",
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
            true,
        ),
        ("park", "idle", "", true),
    ] {
        match event {
            "review" => assert!(tmux::mark_response_reviewing(pane)),
            "park" => assert!(tmux::park_reviewed_response(pane, false, 900)),
            _ => send(event),
        }
        assert_eq!(get(tmux::PANE_STATUS), status, "{event}");
        assert_eq!(get(tmux::PANE_WAIT_REASON), reason, "{event}");
        assert_eq!(
            get(tmux::PANE_ATTENTION),
            if status == "waiting" {
                "notification"
            } else {
                ""
            }
        );
        assert_eq!(get(tmux::PANE_TURN_ID), "B");
        assert_eq!(
            get(tmux::PANE_COMPLETED_TURN_ID),
            if completed { "B" } else { "" }
        );
        assert_eq!(get(tmux::PANE_STARTED_AT).is_empty(), completed);
        assert_eq!(
            get(tmux::PANE_PROMPT),
            if completed { "answer" } else { "question" }
        );
        assert_eq!(
            get(tmux::PANE_PROMPT_SOURCE),
            if completed { "response" } else { "user" }
        );

        for name in ["stop", "permission-request", "activity-log"] {
            for (session, turn) in [
                ("session", "A"),
                ("foreign", "B"),
                ("", "B"),
                ("session", ""),
            ] {
                assert_ignored(pane, name, session, turn);
            }
            if completed {
                assert_ignored(pane, name, "session", "B");
            }
        }
        if !completed {
            // Make a run-id reset observable even if two hooks share a millisecond.
            tmux::test_mock::set(pane, tmux::PANE_NOTIFICATION_RUN_ID, "42");
            assert_ignored(pane, "user-prompt-submit", "session", "B");
        }
    }
}

#[test]
fn same_turn_input_can_update_the_prompt_without_restarting_the_run() {
    let pane = "%CODEX_MORE_INPUT";
    let session = Some("session".into());
    let ctx = make_ctx("codex", "", "", &None, &session);
    for waiting in [false, true] {
        let _guard = tmux::test_mock::install();
        replay(pane, "user-prompt-submit", "session", "A");
        if waiting {
            replay(pane, "permission-request", "session", "A");
        }
        tmux::test_mock::set(pane, tmux::PANE_NOTIFICATION_RUN_ID, "42");
        handlers::on_user_prompt_submit(pane, &ctx, "more details", Some("A"));
        assert_eq!(option(pane, tmux::PANE_PROMPT), "more details");
        assert_eq!(option(pane, tmux::PANE_NOTIFICATION_RUN_ID), "42");
        assert_eq!(
            option(pane, tmux::PANE_STATUS),
            if waiting { "waiting" } else { "running" }
        );
    }
}

#[test]
fn replayed_submissions_preserve_completed_replies_through_review() {
    let pane = "%CODEX_REPLAY_DONE";
    scopeguard::defer! { std::fs::remove_file(crate::activity::log_file_path(pane)).ok(); }
    for turn in ["opaque", "01900000-0001-7000-8000-000000000001"] {
        let _guard = tmux::test_mock::install();
        replay(pane, "user-prompt-submit", "session", turn);
        replay(pane, "stop", "session", turn);
        let duplicate = || assert_ignored(pane, "user-prompt-submit", "session", turn);
        duplicate();
        assert!(tmux::mark_response_reviewing(pane));
        duplicate();
        assert!(tmux::park_reviewed_response(pane, false, 123));
        duplicate();
    }
}

fn notifications() -> DesktopNotificationSettings {
    DesktopNotificationSettings {
        enabled: true,
        events: [Event::Notification, Event::Stop].into_iter().collect(),
    }
}

#[test]
fn duplicate_submit_does_not_answer_permission_or_reset_its_cooldown() {
    let pane = "%CODEX_REPLAY_WAIT";
    let session = Some("session".into());
    let ctx = make_ctx("codex", "", "", &None, &session);
    for turn in ["opaque", "01900000-0001-7000-8000-000000000001"] {
        let _guard = tmux::test_mock::install();
        let request = || handlers::on_permission_request(pane, &ctx, Some(turn), &notifications());
        replay(pane, "user-prompt-submit", "session", turn);
        tmux::test_mock::set(pane, tmux::PANE_NOTIFICATION_RUN_ID, "42");
        request();
        let key = tmux::PANE_OS_NOTIFY_PERMISSION_REQUIRED;
        assert!(option(pane, key).ends_with("|42:permission"));
        // Backdate by one second so an accidental second send cannot look identical.
        let stamp = format!(
            "{}|42:permission",
            crate::time::now_epoch_secs().saturating_sub(1)
        );
        tmux::test_mock::set(pane, key, &stamp);
        tmux::test_mock::set(pane, tmux::PANE_STATUS_CHANGED_AT, "123");
        assert_ignored(pane, "user-prompt-submit", "session", turn);
        request();
        assert_eq!(option(pane, key), stamp);
        assert_eq!(option(pane, tmux::PANE_STATUS_CHANGED_AT), "123");
    }
}

#[test]
fn distinct_runs_notify_independently_even_if_the_clock_moves_back() {
    let pane = "%CODEX_RUN_SCOPE";
    scopeguard::defer! { std::fs::remove_file(crate::activity::log_file_path(pane)).ok(); }
    for (session, turn) in [("session", "B"), ("different", "A"), ("session", "")] {
        let _guard = tmux::test_mock::install();
        let get = |key| option(pane, key);
        let mut previous = crate::time::now_epoch_millis() + 60_000;
        tmux::test_mock::set(pane, tmux::PANE_NOTIFICATION_RUN_ID, &previous.to_string());
        for (sid, id) in [("session", "A"), (session, turn), (session, "C")] {
            replay(pane, "user-prompt-submit", sid, id);
            let run = get(tmux::PANE_NOTIFICATION_RUN_ID).parse::<u64>().unwrap();
            assert!(run > previous, "{sid}/{id}: {previous} -> {run}");
            previous = run;
            let session_id = Some(sid.to_string());
            let ctx = make_ctx("codex", "", "", &None, &session_id);
            let turn_id = (!id.is_empty()).then_some(id);
            handlers::on_permission_request(pane, &ctx, turn_id, &notifications());
            assert!(
                get(tmux::PANE_OS_NOTIFY_PERMISSION_REQUIRED)
                    .ends_with(&format!("|{run}:permission"))
            );
            let stop =
                |reply| handlers::on_stop(pane, &ctx, reply, None, turn_id, &notifications());
            stop("answer");
            let key = tmux::PANE_OS_NOTIFY_TASK_COMPLETED;
            let stamp = get(key);
            assert!(stamp.ends_with(&format!("|{run}:stop")));
            stop("late");
            assert_eq!(get(key), stamp);
            assert_eq!(get(tmux::PANE_PROMPT), "answer");
        }
    }
}
