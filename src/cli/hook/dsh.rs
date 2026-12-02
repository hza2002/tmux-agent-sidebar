//! Reconcile a selected-session snapshot without replaying an agent event log.
use std::io::Read;
use std::time::{Duration, Instant};

use crate::adapter::dsh::{Snapshot, Status};
use crate::{pane_lock::PaneHookLock, process::ProcessSnapshot, tmux};

pub(super) fn dispatch(event: &str) -> i32 {
    if event != "snapshot" {
        return 2;
    }
    let mut bytes = Vec::new();
    if std::io::stdin()
        .take(65537)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return 2;
    }
    let Some(report) = Snapshot::parse(&bytes) else {
        return 2;
    };
    let pane = super::tmux_pane();
    if pane.is_empty() || std::env::var_os("TMUX").is_none() {
        return 0;
    }
    let Ok(_lock) = PaneHookLock::acquire(&pane, Some(Instant::now() + Duration::from_millis(500)))
    else {
        return 1;
    };
    let Some(processes) = ProcessSnapshot::scan_identities() else {
        return 1;
    };
    let current = tmux::display_message(&pane, "#{pane_pid}|#{q:@pane_dsh_state}");
    let fields = tmux::split_tmux_fields(&current, '|');
    let Some(root) = fields.first().and_then(|pid| pid.parse::<u32>().ok()) else {
        return 1;
    };
    if !report.owner_alive(&processes, root)
        || !processes
            .descendants(&[report.pid])
            .contains(&std::process::id())
    {
        return 2;
    }
    let old_raw = fields.get(1).map(String::as_str).unwrap_or("");
    let old = Snapshot::parse(old_raw.as_bytes());
    if !accept(&report, old.as_ref(), &processes, root) {
        return 0;
    }
    if report.status == Status::Release
        || old
            .as_ref()
            .is_none_or(|s| s.instance != report.instance || s.binding != report.binding)
    {
        // A reused pane must not show the previous agent/session's tool history.
        let _ = std::fs::remove_file(crate::activity::log_file_path(&pane));
    }
    let changes = project(&pane, &report, old.as_ref());
    if !write(&pane, changes) {
        return 1;
    }
    notify(&pane, &report, old.as_ref());
    0
}

fn accept(next: &Snapshot, old: Option<&Snapshot>, ps: &ProcessSnapshot, root: u32) -> bool {
    let Some(old) = old else {
        return next.status != Status::Release;
    };
    if next.instance == old.instance {
        return next.pid == old.pid
            && next.process_start == old.process_start
            && next.activation == old.activation
            && next.revision > old.revision
            && next.binding >= old.binding
            && old.status != Status::Release
            && (next.binding > old.binding || next.session_id == old.session_id);
    }
    if next.status == Status::Release {
        return false;
    }
    if next.pid == old.pid && next.process_start == old.process_start {
        next.activation > old.activation
    } else {
        !old.owner_alive(ps, root)
    }
}

type Changes = Vec<(&'static str, Option<String>)>;

fn project(pane: &str, next: &Snapshot, old: Option<&Snapshot>) -> Changes {
    let rebound = old.is_none_or(|s| s.instance != next.instance || s.binding != next.binding);
    let mut changes = Vec::new();
    if rebound || next.status == Status::Release {
        for &key in tmux::AGENT_STATE_KEYS {
            changes.push((key, None));
        }
    }
    if next.status != Status::Release {
        changes.extend([
            (tmux::PANE_AGENT, Some("dsh".into())),
            (tmux::PANE_CWD, Some(next.cwd.clone())),
            (tmux::PANE_NAME, Some(next.title.clone())),
            (tmux::PANE_SESSION_ID, next.session_id.clone()),
            (tmux::PANE_TURN_ID, next.turn_id.clone()),
            (
                tmux::PANE_STARTED_AT,
                next.started_at.map(|t| t.to_string()),
            ),
        ]);
        // A question may temporarily cover a reply the user has already read.
        // Save the receiver-owned state, not the plugin's completion assertion.
        let saved = if rebound
            || !matches!(next.status, Status::Completed | Status::Error)
            || old.is_none_or(|s| s.status != Status::Waiting)
        {
            None
        } else {
            serde_json::from_str::<Vec<String>>(&tmux::get_pane_option_value(
                pane,
                tmux::PANE_DSH_RESPONSE,
            ))
            .ok()
            .filter(|fields| matches!(fields.len(), 4 | 5))
        };
        if !rebound
            && next.status == Status::Waiting
            && let Some(previous) = old.filter(|s| {
                matches!(s.status, Status::Completed | Status::Error)
                    && s.completion_id == next.completion_id
            })
        {
            let value = [
                previous.completion_id.clone().unwrap_or_default(),
                tmux::get_pane_option_value(pane, tmux::PANE_STATUS),
                tmux::get_pane_option_value(pane, tmux::PANE_WAIT_REASON),
                tmux::get_pane_option_value(pane, tmux::PANE_ATTENTION),
                tmux::get_pane_option_value(pane, tmux::PANE_STATUS_CHANGED_AT),
            ];
            changes.push((
                tmux::PANE_DSH_RESPONSE,
                Some(serde_json::to_string(&value).unwrap()),
            ));
        }
        let restore = saved.filter(|s| {
            matches!(next.status, Status::Completed | Status::Error)
                && next.completion_id.as_deref() == Some(s[0].as_str())
        });
        // The sidebar owns read/review acknowledgement. A title update or retry
        // carrying the same terminal state must not make an old reply unread.
        let same_terminal = !rebound
            && matches!(next.status, Status::Completed | Status::Error)
            && old
                .is_some_and(|s| s.status == next.status && s.completion_id == next.completion_id);
        if !same_terminal && restore.is_none() {
            let (status, reason, attention) = match next.status {
                Status::Unknown => ("unknown", "", false),
                Status::Idle => ("idle", "", false),
                Status::Running => ("running", "", false),
                Status::Waiting => (
                    "waiting",
                    if next.wait_reason.as_deref() == Some("question") {
                        "elicitation_dialog"
                    } else {
                        "permission"
                    },
                    true,
                ),
                Status::Completed => ("waiting", tmux::WAIT_REASON_RESPONSE_READY, true),
                Status::Error => ("error", "error", true),
                Status::Release => unreachable!(),
            };
            let changed = rebound
                || old.is_none_or(|s| {
                    s.status != next.status
                        || s.wait_id != next.wait_id
                        || s.completion_id != next.completion_id
                });
            changes.extend([
                (tmux::PANE_STATUS, Some(status.into())),
                (
                    tmux::PANE_WAIT_REASON,
                    (!reason.is_empty()).then(|| reason.into()),
                ),
                (
                    tmux::PANE_ATTENTION,
                    attention.then(|| "notification".into()),
                ),
                (tmux::PANE_COMPLETED_TURN_ID, next.completion_id.clone()),
                (
                    tmux::PANE_PROMPT_SOURCE,
                    (next.status == Status::Completed).then(|| "response".into()),
                ),
            ]);
            if changed {
                changes.push((
                    tmux::PANE_STATUS_CHANGED_AT,
                    Some(crate::time::now_epoch_millis().to_string()),
                ));
            }
        }
        if let Some(saved) = restore {
            changes.extend([
                (tmux::PANE_STATUS, Some(saved[1].clone())),
                (
                    tmux::PANE_WAIT_REASON,
                    (!saved[2].is_empty()).then(|| saved[2].clone()),
                ),
                (
                    tmux::PANE_ATTENTION,
                    (!saved[3].is_empty()).then(|| saved[3].clone()),
                ),
                (
                    tmux::PANE_STATUS_CHANGED_AT,
                    saved
                        .get(4)
                        .filter(|timestamp| !timestamp.is_empty())
                        .cloned(),
                ),
                (
                    tmux::PANE_PROMPT_SOURCE,
                    (next.status == Status::Completed).then(|| "response".into()),
                ),
                (tmux::PANE_DSH_RESPONSE, None),
            ]);
        } else if next.status != Status::Waiting {
            changes.push((tmux::PANE_DSH_RESPONSE, None));
        }
    }
    // Last command is the ordering marker. Failed batches can be retried.
    changes.push((
        tmux::PANE_DSH_STATE,
        Some(serde_json::to_string(next).expect("snapshot serializes")),
    ));
    changes
}

fn write(pane: &str, changes: Changes) -> bool {
    #[cfg(test)]
    {
        for (key, value) in changes {
            if let Some(value) = value {
                tmux::set_pane_option(pane, key, &value);
            } else {
                tmux::unset_pane_option(pane, key);
            }
        }
        true
    }
    #[cfg(not(test))]
    {
        let mut args = Vec::<String>::new();
        for (key, value) in changes {
            if !args.is_empty() {
                args.push(";".into());
            }
            args.extend(["set-option".into(), "-p".into(), "-t".into(), pane.into()]);
            if value.is_none() {
                args.push("-u".into());
            }
            args.push(key.into());
            if let Some(value) = value {
                // tmux parses a trailing semicolon even in a distinct argv.
                args.push(if let Some(prefix) = value.strip_suffix(';') {
                    format!("{prefix}\\;")
                } else {
                    value
                });
            }
        }
        tmux::run_tmux(&args.iter().map(String::as_str).collect::<Vec<_>>()).is_some()
    }
}

fn notify(pane: &str, next: &Snapshot, old: Option<&Snapshot>) {
    use super::notifications::{
        NotifyLabels, NotifyPayload, notification_settings, notify_lifecycle,
    };
    use crate::desktop_notification::{
        DesktopNotificationEvent as Event, DesktopNotificationKind as Kind,
    };
    // Baselines on a selection change never generate notifications.
    if old.is_none_or(|s| s.instance != next.instance || s.binding != next.binding) {
        return;
    }
    let (kind, event, id, body) = match next.status {
        Status::Completed | Status::Error
            if old.is_some_and(|s| s.completion_id != next.completion_id) =>
        {
            if next.status == Status::Completed {
                (
                    Kind::TaskCompleted,
                    Event::Stop,
                    next.completion_id.as_deref(),
                    "有回复可查看",
                )
            } else {
                (
                    Kind::TaskFailed,
                    Event::StopFailure,
                    next.completion_id.as_deref(),
                    "任务失败",
                )
            }
        }
        Status::Waiting if old.is_some_and(|s| s.wait_id != next.wait_id) => (
            Kind::PermissionRequired,
            Event::Notification,
            next.wait_id.as_deref(),
            "等待授权或回答",
        ),
        _ => return,
    };
    let fingerprint = format!("{}:{}:{}", next.instance, next.binding, id.unwrap_or(""));
    notify_lifecycle(
        pane,
        NotifyLabels::FromPane { agent: "dsh" },
        &notification_settings(),
        None,
        NotifyPayload {
            kind,
            event,
            fingerprint_suffix: &fingerprint,
            body,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report() -> Snapshot {
        Snapshot::parse(br#"{"version":1,"instance":"one","pid":10,"process_start":"start","activation":1,"revision":1,"binding":1,"session_id":"a","cwd":"/tmp","title":"A","status":"completed","turn_id":"1","started_at":null,"completion_id":"1","wait_id":null,"wait_reason":null}"#).unwrap()
    }
    #[test]
    fn rejects_old_revision_binding_and_release() {
        let ps = ProcessSnapshot::from_ps_output("");
        let old = report();
        let mut next = old.clone();
        assert!(!accept(&next, Some(&old), &ps, 1));
        next.revision += 1;
        assert!(accept(&next, Some(&old), &ps, 1));
        next.session_id = Some("b".into());
        assert!(!accept(&next, Some(&old), &ps, 1));
        next.binding += 1;
        assert!(accept(&next, Some(&old), &ps, 1));
        next.instance = "new".into();
        next.status = Status::Release;
        assert!(!accept(&next, Some(&old), &ps, 1));
    }
    #[test]
    fn question_overlay_restores_receiver_acknowledgement() {
        let _guard = tmux::test_mock::install();
        let pane = "%DSH_OVERLAY";
        let complete = report();
        write(pane, project(pane, &complete, None));
        tmux::set_pane_option(pane, tmux::PANE_STATUS, "idle");
        tmux::unset_pane_option(pane, tmux::PANE_ATTENTION);
        tmux::unset_pane_option(pane, tmux::PANE_WAIT_REASON);
        tmux::set_pane_option(pane, tmux::PANE_STATUS_CHANGED_AT, "123");
        let mut question = complete.clone();
        question.status = Status::Waiting;
        question.wait_id = Some("ask".into());
        question.wait_reason = Some("question".into());
        write(pane, project(pane, &question, Some(&complete)));
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_WAIT_REASON),
            "elicitation_dialog"
        );
        write(pane, project(pane, &complete, Some(&question)));
        assert_eq!(tmux::get_pane_option_value(pane, tmux::PANE_STATUS), "idle");
        assert_eq!(tmux::get_pane_option_value(pane, tmux::PANE_ATTENTION), "");
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_STATUS_CHANGED_AT),
            "123"
        );
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_DSH_RESPONSE),
            ""
        );
    }

    #[test]
    fn question_covering_a_new_completion_does_not_inherit_old_acknowledgement() {
        let _guard = tmux::test_mock::install();
        let pane = "%DSH_NEW_REPLY";
        let old = report();
        write(pane, project(pane, &old, None));
        tmux::set_pane_option(pane, tmux::PANE_STATUS, "idle");
        tmux::unset_pane_option(pane, tmux::PANE_ATTENTION);
        tmux::unset_pane_option(pane, tmux::PANE_WAIT_REASON);

        let mut next = old.clone();
        next.turn_id = Some("2".into());
        next.completion_id = Some("2".into());
        let mut question = next.clone();
        question.status = Status::Waiting;
        question.wait_id = Some("ask".into());
        question.wait_reason = Some("question".into());
        write(pane, project(pane, &question, Some(&old)));
        write(pane, project(pane, &next, Some(&question)));

        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_WAIT_REASON),
            tmux::WAIT_REASON_RESPONSE_READY
        );
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_ATTENTION),
            "notification"
        );
    }

    #[test]
    fn owner_start_and_activation_prevent_pid_reuse_and_hot_reload_replays() {
        let mut ps = ProcessSnapshot::from_ps_output(
            "1 0 init init\n10 1 node node dsh\n20 1 node node dsh",
        );
        ps.starts.insert(10, "start".into());
        ps.starts.insert(20, "other".into());
        let old = report();
        assert!(old.owner_alive(&ps, 1));
        assert!(!old.owner_alive(&ps, 0));
        assert!(!old.owner_alive(&ps, 2));
        let mut next = old.clone();
        next.instance = "two".into();
        assert!(!accept(&next, Some(&old), &ps, 1));
        next.activation = 2;
        assert!(accept(&next, Some(&old), &ps, 1));
        assert!(!accept(&old, Some(&next), &ps, 1));
        next.pid = 20;
        next.process_start = "other".into();
        assert!(!accept(&next, Some(&old), &ps, 1));
        ps.starts.insert(10, "reused".into());
        assert!(!old.owner_alive(&ps, 1));
        assert!(accept(&next, Some(&old), &ps, 1));
    }

    #[test]
    fn title_and_duplicate_completion_preserve_reviewed_reply_but_rebind_resets() {
        let _guard = tmux::test_mock::install();
        let pane = "%DSH";
        let old = report();
        write(pane, project(pane, &old, None));
        tmux::set_pane_option(pane, tmux::PANE_STATUS, "idle");
        tmux::unset_pane_option(pane, tmux::PANE_ATTENTION);
        let mut next = old.clone();
        next.revision += 1;
        next.title = "Renamed".into();
        write(pane, project(pane, &next, Some(&old)));
        assert_eq!(tmux::get_pane_option_value(pane, tmux::PANE_STATUS), "idle");
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_NAME),
            "Renamed"
        );
        assert_eq!(tmux::get_pane_option_value(pane, tmux::PANE_ATTENTION), "");
        next.binding += 1;
        next.status = Status::Unknown;
        next.session_id = None;
        next.completion_id = None;
        write(pane, project(pane, &next, Some(&old)));
        assert_eq!(tmux::get_pane_option_value(pane, tmux::PANE_SESSION_ID), "");
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_STATUS),
            "unknown"
        );
        assert_eq!(
            tmux::get_pane_option_value(pane, tmux::PANE_COMPLETED_TURN_ID),
            ""
        );
    }
}
