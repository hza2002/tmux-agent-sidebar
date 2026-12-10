use crate::adapter::agy::{Binding, Selection, callback_owner};
use crate::{pane_lock::PaneHookLock, tmux};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

pub(super) fn dispatch(args: &[String]) -> i32 {
    let forward = matches!(args, [cmd, flag] if cmd == "snapshot" && flag == "--forward");
    if !forward && !matches!(args, [cmd] if cmd == "snapshot") {
        return 2;
    }
    let pane = super::tmux_pane();
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    if !pane
        .strip_prefix('%')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        || crate::pane_lock::socket_path(std::env::var("TMUX").ok().as_deref()).is_none()
    {
        if forward {
            let _ = std::io::copy(&mut input, &mut output);
        }
        return 0;
    }
    const LIMIT: usize = 65536;
    let mut bytes = Vec::new();
    if input
        .by_ref()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return 0;
    }
    if bytes.len() <= LIMIT
        && let Some(selection) = Selection::parse(&bytes)
    {
        reconcile(&pane, selection);
    }
    if forward && output.write_all(&bytes).is_ok() {
        let _ = std::io::copy(&mut input, &mut output);
    }
    0
}

fn reconcile(pane: &str, selection: Selection) {
    let Ok(lock) = PaneHookLock::acquire(pane, Some(Instant::now() + Duration::from_secs(2)))
    else {
        return;
    };
    let current = tmux::display_message(pane, "#{pane_pid}|#{@pane_agent}|#{q:@pane_agy_state}");
    let fields = tmux::split_tmux_fields(&current, '|');
    let [root, agent, raw] = fields.as_slice() else {
        return;
    };
    let Some(owner) = root.parse().ok().and_then(callback_owner) else {
        return;
    };
    let next = Binding { owner, selection };
    let old = (agent == "agy")
        .then(|| serde_json::from_str::<Binding>(raw).ok())
        .flatten();
    if old.as_ref() == Some(&next) {
        return;
    }
    let rebound = old
        .as_ref()
        .is_none_or(|b| b.owner != next.owner || b.selection.id != next.selection.id);
    let mut changes = Vec::new();
    if rebound {
        changes.extend(tmux::AGENT_STATE_KEYS.iter().map(|&key| (key, None)));
        changes.push((tmux::PANE_AGENT, Some("agy".into())));
        changes.push((tmux::PANE_SESSION_ID, next.selection.id.clone()));
        let _ = std::fs::remove_file(crate::activity::log_file_path(pane));
    }
    changes.push((tmux::PANE_NAME, next.selection.title.clone()));
    if rebound
        || old
            .as_ref()
            .is_none_or(|b| b.selection.status != next.selection.status)
    {
        let status = next.selection.status.as_str();
        let reason = match status {
            "waiting" => Some("permission"),
            "error" => Some("error"),
            _ => None,
        };
        changes.extend([
            (tmux::PANE_STATUS, Some(status.into())),
            (tmux::PANE_WAIT_REASON, reason.map(String::from)),
            (tmux::PANE_ATTENTION, reason.map(|_| "notification".into())),
            (
                tmux::PANE_STARTED_AT,
                (status == "running").then(|| crate::time::now_epoch_secs().to_string()),
            ),
            (
                tmux::PANE_STATUS_CHANGED_AT,
                Some(crate::time::now_epoch_millis().to_string()),
            ),
        ]);
    }
    changes.push((
        tmux::PANE_AGY_STATE,
        Some(serde_json::to_string(&next).unwrap()),
    ));
    lock.publish(&super::pane_option_batch(pane, changes));
}
