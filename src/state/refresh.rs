use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::activity::{self, TaskProgress};
use crate::cli::sanitize_tmux_value;
use crate::process::ProcessSnapshot;
use crate::tmux::{self, PaneStatus, SessionInfo};

use super::{AppState, PaneRuntimeState};

/// Cumulative rollout stages, selected once at sidebar startup.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum RefreshMode {
    Legacy,
    Snapshot,
    Focus,
    #[default]
    Parallel,
}

impl RefreshMode {
    pub(crate) fn from_option(value: Option<&str>) -> Self {
        match value {
            Some("snapshot") => Self::Snapshot,
            Some("focus") => Self::Focus,
            Some("legacy") => Self::Legacy,
            _ => Self::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskProgressDecision {
    Clear,
    Show,
    Dismiss { total: usize },
    Skip,
}

struct ResponseReviewSnapshot<'a> {
    was_sidebar_focused: bool,
    sidebar_focused: bool,
    window_active: bool,
    previous_pane_id: Option<&'a str>,
    observed_pane_id: Option<&'a str>,
    changed_at: u64,
}

pub(crate) fn classify_task_progress(
    progress: &TaskProgress,
    dismissed_total: Option<usize>,
) -> TaskProgressDecision {
    if progress.is_empty() {
        return TaskProgressDecision::Clear;
    }
    if progress.all_completed() {
        if dismissed_total == Some(progress.total()) {
            TaskProgressDecision::Skip
        } else {
            TaskProgressDecision::Dismiss {
                total: progress.total(),
            }
        }
    } else {
        TaskProgressDecision::Show
    }
}

impl AppState {
    pub(crate) fn refresh_now(&mut self) {
        self.now = crate::time::now_epoch_secs();
    }

    pub(crate) fn apply_session_snapshot(
        &mut self,
        sidebar_focused: bool,
        window_active: bool,
        observed_focused_pane: Option<(String, String)>,
        mut sessions: Vec<SessionInfo>,
    ) {
        if self.quota_enabled {
            // Use hook/plugin state before reply review and grouping adjust
            // the display. This also includes panes outside the focus group.
            self.usage.pane_activity.publish(
                sessions
                    .iter()
                    .flat_map(|session| &session.windows)
                    .flat_map(|window| &window.panes),
                &self.usage.activity,
            );
        }
        let was_sidebar_focused = self.focus_state.sidebar_focused;
        let previous_focused_pane_id = self.focus_state.focused_pane_id.clone();
        if let Some((id, path)) = &observed_focused_pane {
            self.focus_state.focused_pane_id = Some(id.clone());
            self.focus_state.focused_pane_path = Some(path.clone());
        }
        self.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused,
                sidebar_focused,
                window_active,
                previous_pane_id: previous_focused_pane_id.as_deref(),
                observed_pane_id: observed_focused_pane.as_ref().map(|(id, _)| id.as_str()),
                changed_at: crate::time::now_epoch_millis(),
            },
        );
        self.focus_state.sidebar_focused = sidebar_focused;
        self.repo_groups =
            crate::group::group_for_refresh(&sessions, self.refresh_mode == RefreshMode::Parallel);
        // Fresh query panes have no file-scanned title. Reapply the cached map
        // every snapshot, not just once after each 10-second scan.
        self.refresh_session_names();
        self.prune_pane_states_to_current_panes();
        self.rebuild_row_targets();
        self.publish_quota_agent_activity();
    }

    /// Publish a fallback hint, not a source of quota truth. Codex waiting is
    /// normal inactivity; Kimi retains its existing active-state policy.
    fn publish_quota_agent_activity(&self) {
        let mut codex_active = false;
        let mut kimi_active = false;
        for (pane, _) in self.repo_groups.iter().flat_map(|group| group.panes.iter()) {
            if !pane.status.is_active() {
                continue;
            }
            match pane.agent {
                tmux::AgentType::Codex => {
                    codex_active |= matches!(
                        pane.status,
                        tmux::PaneStatus::Running | tmux::PaneStatus::Background
                    );
                }
                tmux::AgentType::Kimi => kimi_active = true,
                _ => {}
            }
        }
        self.quota_activity
            .codex
            .store(codex_active, std::sync::atomic::Ordering::Relaxed);
        self.quota_activity
            .kimi
            .store(kimi_active, std::sync::atomic::Ordering::Relaxed);
    }

    fn update_response_review_flow(
        &self,
        sessions: &mut [SessionInfo],
        snapshot: ResponseReviewSnapshot<'_>,
    ) {
        for session in sessions.iter_mut() {
            for window in &mut session.windows {
                for pane in &mut window.panes {
                    if pane.wait_reason == tmux::WAIT_REASON_RESPONSE_REVIEWING
                        && (!window.window_active || !pane.pane_active)
                    {
                        park_reviewed_pane(pane, snapshot.changed_at);
                    }
                }
            }
        }

        let left_previous = snapshot.previous_pane_id.is_some_and(|previous| {
            !snapshot.window_active
                || (snapshot.sidebar_focused && !snapshot.was_sidebar_focused)
                || snapshot
                    .observed_pane_id
                    .is_some_and(|current| current != previous)
        });

        if left_previous
            && let Some(previous) = snapshot.previous_pane_id
            && let Some(pane) = find_session_pane_mut(sessions, previous)
            && pane.wait_reason == tmux::WAIT_REASON_RESPONSE_REVIEWING
        {
            park_reviewed_pane(pane, snapshot.changed_at);
        }

        if snapshot.window_active
            && !snapshot.sidebar_focused
            && let Some(current) = snapshot.observed_pane_id
            && let Some(pane) = find_session_pane_mut(sessions, current)
            && pane.wait_reason == tmux::WAIT_REASON_RESPONSE_READY
            && tmux::mark_response_reviewing(&pane.pane_id)
        {
            pane.wait_reason = tmux::WAIT_REASON_RESPONSE_REVIEWING.to_string();
        }
    }

    fn clear_dead_agent_metadata(pane_id: &str) {
        for key in &[
            tmux::PANE_AGENT,
            tmux::PANE_STATUS,
            tmux::PANE_STATUS_CHANGED_AT,
            tmux::PANE_TURN_ID,
            tmux::PANE_COMPLETED_TURN_ID,
            tmux::PANE_ATTENTION,
            tmux::PANE_PROMPT,
            tmux::PANE_PROMPT_SOURCE,
            tmux::PANE_SUBAGENTS,
            tmux::PANE_CWD,
            tmux::PANE_PERMISSION_MODE,
            tmux::PANE_WORKTREE_NAME,
            tmux::PANE_WORKTREE_BRANCH,
            tmux::PANE_STARTED_AT,
            tmux::PANE_WAIT_REASON,
            tmux::PANE_SESSION_ID,
            tmux::PANE_BG_CMD,
            tmux::PANE_BACKGROUND_TASKS,
            tmux::PANE_BACKGROUND_PERMISSION,
            tmux::PANE_STOPPED_SUBAGENTS,
        ] {
            tmux::unset_pane_option(pane_id, key);
        }

        let _ = std::fs::remove_file(activity::log_file_path(pane_id));
    }

    fn filter_sessions_to_live_agent_panes(
        sessions: Vec<SessionInfo>,
        live_agent_panes: &HashSet<String>,
    ) -> Vec<SessionInfo> {
        let mut out = Vec::new();
        for mut session in sessions {
            let mut windows = Vec::new();
            for mut window in session.windows {
                window
                    .panes
                    .retain(|pane| live_agent_panes.contains(&pane.pane_id));
                if !window.panes.is_empty() {
                    windows.push(window);
                }
            }
            if !windows.is_empty() {
                session.windows = windows;
                out.push(session);
            }
        }
        out
    }

    fn refresh_activity_data(&mut self) {
        self.refresh_activity_log();
        self.auto_switch_tab();
    }

    /// Fast refresh: tmux state + activity log (called every 1s).
    /// Returns whether the sidebar's window is the active tmux window.
    pub fn refresh(&mut self) -> bool {
        self.refresh_now();
        let probe = || tmux::SidebarFocus::probe(&self.tmux_pane);
        let (query, initial) = match self.refresh_mode {
            RefreshMode::Legacy => (tmux::InventoryQuery::Legacy, Some(probe())),
            RefreshMode::Snapshot => (tmux::InventoryQuery::Snapshot, Some(probe())),
            RefreshMode::Focus | RefreshMode::Parallel => {
                (tmux::InventoryQuery::Focus(&self.tmux_pane), None)
            }
        };
        let mut inventory = tmux::query_inventory(query);
        let mut focus = initial
            .or_else(|| inventory.as_mut()?.focus.take())
            .unwrap_or_else(probe);
        if let Some(inventory) = inventory {
            let mut sessions = inventory.sessions;
            let mut process_snapshot = inventory.processes;
            self.update_codex_title_notice(
                inventory.titles.daemon_client,
                inventory.titles.unavailable,
            );
            self.sweep_dead_bg_shells_if_due(&mut sessions, &mut process_snapshot);
            if let Some(process_snapshot) =
                self.refresh_port_data(&sessions, process_snapshot.as_ref())
            {
                sessions = Self::filter_sessions_to_live_agent_panes(
                    sessions,
                    &process_snapshot.live_agent_panes,
                );
            }
            if focus.window_active && !focus.sidebar_focused && focus.active_pane.is_none() {
                focus.active_pane = tmux::find_active_pane(&self.tmux_pane);
            }
            self.apply_session_snapshot(
                focus.sidebar_focused,
                focus.window_active,
                focus.active_pane,
                sessions,
            );
        }
        self.refresh_activity_data();
        focus.window_active
    }

    /// Cache a completed native-title scan and update the current pane rows.
    pub(crate) fn apply_session_names(&mut self, names: HashMap<String, String>) {
        self.sessions.names = names;
        self.refresh_session_names();
    }

    fn refresh_session_names(&mut self) {
        for group in &mut self.repo_groups {
            for (pane, _) in &mut group.panes {
                // Plugin-owned titles arrive with the pane snapshot.
                if matches!(
                    pane.agent,
                    crate::tmux::AgentType::OpenCode
                        | crate::tmux::AgentType::Dsh
                        | crate::tmux::AgentType::Agy
                ) {
                    continue;
                }
                if let Some(sid) = &pane.session_id
                    && let Some(name) = self.sessions.names.get(sid)
                {
                    pane.session_name.clone_from(name);
                } else {
                    pane.session_name.clear();
                }
            }
        }
    }

    pub(crate) fn refresh_port_data(
        &mut self,
        sessions: &[SessionInfo],
        process_snapshot: Option<&ProcessSnapshot>,
    ) -> Option<crate::port::PaneProcessSnapshot> {
        const PORT_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

        if !self.timers.port_scan_initialized
            || self.timers.last_port_refresh.elapsed() >= PORT_REFRESH_INTERVAL
        {
            let scanned = crate::port::scan_session_process_snapshot(sessions, process_snapshot)?;
            let mut updates: Vec<(String, Vec<u16>, Option<String>)> = Vec::new();
            let mut dead_panes: Vec<String> = Vec::new();
            for session in sessions {
                for window in &session.windows {
                    for pane in &window.panes {
                        if !scanned.live_agent_panes.contains(&pane.pane_id) {
                            dead_panes.push(pane.pane_id.clone());
                        }
                        updates.push((
                            pane.pane_id.clone(),
                            scanned
                                .ports_by_pane
                                .get(&pane.pane_id)
                                .cloned()
                                .unwrap_or_default(),
                            scanned.command_by_pane.get(&pane.pane_id).cloned(),
                        ));
                    }
                }
            }
            for (pane_id, ports, command) in updates {
                let pane_state = self.pane_state_mut(&pane_id);
                pane_state.ports = ports;
                pane_state.command = command;
            }
            for pane_id in dead_panes {
                Self::clear_dead_agent_metadata(&pane_id);
                self.clear_pane_state(&pane_id);
            }
            self.timers.port_scan_initialized = true;
            self.timers.last_port_refresh = std::time::Instant::now();
            return Some(scanned);
        }

        None
    }

    /// Update every pane and pass the focused log on to the activity tab.
    pub(crate) fn refresh_task_progress(&mut self) -> Option<activity::ActivityLog> {
        let paths = activity::LogPaths::current();
        let focus = self.focus_state.focused_pane_id.as_deref();
        let mut focused_log = None;
        for group in &self.repo_groups {
            for (pane, _) in &group.panes {
                let id = pane.pane_id.as_str();
                let state = match self.pane_states.get_mut(id) {
                    Some(state) => state,
                    None => self.pane_states.entry_mut(id),
                };
                let mut log = activity::ActivityLog::new(paths.path(id));
                update_task_progress(state, &mut log, pane.status.is_active(), self.now);
                if focus == Some(id) {
                    focused_log = Some(log);
                }
            }
        }
        // Focus may be on a shell or editor outside the agent groups.
        focus.map(|id| focused_log.unwrap_or_else(|| activity::ActivityLog::new(paths.path(id))))
    }

    /// Run the background-shell liveness sweep at most once per
    /// `BG_SHELL_SWEEP_INTERVAL`. The first call always runs so the
    /// initial pane state is accurate.
    fn sweep_dead_bg_shells_if_due(
        &mut self,
        sessions: &mut [SessionInfo],
        process_snapshot: &mut Option<ProcessSnapshot>,
    ) {
        const BG_SHELL_SWEEP_INTERVAL: Duration = Duration::from_secs(5);
        let should_run = self
            .timers
            .last_bg_shell_sweep
            .is_none_or(|last| last.elapsed() >= BG_SHELL_SWEEP_INTERVAL);
        if !should_run {
            return;
        }
        sweep_dead_bg_shells(sessions, process_snapshot);
        self.timers.last_bg_shell_sweep = Some(std::time::Instant::now());
    }

    pub(crate) fn refresh_activity_log(&mut self) {
        let (Some(mut log), Some(pane_id)) = (
            self.refresh_task_progress(),
            &self.focus_state.focused_pane_id,
        ) else {
            self.activity.replace_entries(Vec::new());
            self.activity.log_cache = None;
            return;
        };
        if let (Some(version), Some((cached_id, cached_version))) =
            (log.version, self.activity.log_cache.as_ref())
            && cached_id == pane_id
            && *cached_version == version
        {
            return;
        }
        // Task-reset markers are internal bookkeeping for parse_task_progress;
        // they should never appear in the user-facing Activity tab.
        let mut entries = log.entries(self.activity.max_entries);
        entries.retain(|e| e.tool != activity::TASK_RESET_MARKER);
        // `replace_entries` re-anchors the cursor: the refresh must not move the
        // copy target onto a different command.
        self.activity.replace_entries(entries);
        self.activity.log_cache = log.version.map(|m| (pane_id.clone(), m));
    }
}

fn update_task_progress(
    state: &mut PaneRuntimeState,
    log: &mut activity::ActivityLog,
    active: bool,
    now: u64,
) {
    const INACTIVE_GRACE_SECS: u64 = 3;

    // A new idle period can show previously timed-out tasks again. Only
    // their count survives dismissal, so recover them from the log.
    let recheck_dismissal =
        !active && state.inactive_since.is_none() && state.task_dismissed_total.is_some();
    state.inactive_since = if active {
        None
    } else {
        Some(state.inactive_since.unwrap_or(now))
    };

    let unchanged = log.version.is_some() && log.version == state.task_progress_log_version;
    if !unchanged || recheck_dismissal {
        let progress = log.task_progress();
        state.task_progress_log_version = log.version;
        match classify_task_progress(&progress, state.task_dismissed_total) {
            TaskProgressDecision::Clear => {
                state.task_progress = None;
                state.task_dismissed_total = None;
            }
            TaskProgressDecision::Show => {
                state.task_progress = Some(progress);
                state.task_dismissed_total = None;
            }
            TaskProgressDecision::Dismiss { total } => {
                state.task_progress = None;
                state.task_dismissed_total = Some(total);
            }
            TaskProgressDecision::Skip => {}
        }
    }

    // The timer advances even when neither the log nor the pane has changed.
    if state
        .inactive_since
        .is_some_and(|since| now.saturating_sub(since) >= INACTIVE_GRACE_SECS)
        && let Some(progress) = state.task_progress.take()
    {
        state.task_dismissed_total = Some(progress.total());
    }
}

fn find_session_pane_mut<'a>(
    sessions: &'a mut [SessionInfo],
    pane_id: &str,
) -> Option<&'a mut tmux::PaneInfo> {
    sessions
        .iter_mut()
        .flat_map(|session| session.windows.iter_mut())
        .flat_map(|window| window.panes.iter_mut())
        .find(|pane| pane.pane_id == pane_id)
}

fn park_reviewed_pane(pane: &mut tmux::PaneInfo, changed_at: u64) {
    let background = pane.has_background_work();
    if !tmux::park_reviewed_response(&pane.pane_id, background, changed_at) {
        return;
    }
    pane.attention = false;
    pane.wait_reason.clear();
    pane.status_changed_at = Some(changed_at);
    pane.status = if background {
        PaneStatus::Background
    } else {
        PaneStatus::Idle
    };
}

pub(crate) fn sweep_dead_bg_shells(
    sessions: &mut [SessionInfo],
    process_snapshot: &mut Option<ProcessSnapshot>,
) {
    let has_any = sessions
        .iter()
        .flat_map(|s| s.windows.iter())
        .flat_map(|w| w.panes.iter())
        .any(|p| p.bg_shell_cmd.is_some());
    if !has_any {
        return;
    }
    if process_snapshot.is_none() {
        *process_snapshot = ProcessSnapshot::scan();
    }
    if let Some(snapshot) = process_snapshot.as_ref() {
        clear_dead_bg_shells(sessions, snapshot);
    }
}

pub(crate) fn clear_dead_bg_shells(
    sessions: &mut [SessionInfo],
    process_snapshot: &ProcessSnapshot,
) {
    for session in sessions.iter_mut() {
        for window in &mut session.windows {
            for pane in &mut window.panes {
                let Some(cmd) = pane.bg_shell_cmd.as_deref() else {
                    continue;
                };
                if cmd == tmux::BG_CMD_PLACEHOLDER {
                    continue;
                }
                let Some(pane_pid) = pane.pane_pid else {
                    continue;
                };
                if process_snapshot
                    .command_lines_for_tree(&[pane_pid])
                    .iter()
                    .map(|line| sanitize_tmux_value(line))
                    .any(|line| ps_line_matches_cmd(&line, cmd))
                {
                    continue;
                }
                tmux::unset_pane_option(&pane.pane_id, tmux::PANE_BG_CMD);
                if pane.status == PaneStatus::Background
                    && pane.subagents.is_empty()
                    && pane.background_tasks.is_empty()
                {
                    tmux::set_pane_option(&pane.pane_id, tmux::PANE_STATUS, "idle");
                    pane.status = PaneStatus::Idle;
                }
                pane.bg_shell_cmd = None;
            }
        }
    }
}

/// Token-boundary substring match against a ps `command=` line that has
/// already been run through [`sanitize_tmux_value`]. Callers must pre-
/// normalize so the match sees the same `|`/`\n` → space canonicalization
/// applied when `@pane_bg_cmd` was stored; otherwise a piped bg command
/// (`tail -f log | grep X`) would miss on its first sweep.
///
/// Boundary rule treats `-`, `_`, `.` as part of the token (alongside
/// alphanumerics) so that a stored `"cargo-watch"` does not falsely
/// match `"cargo-watch-bin"` in ps. `/` is a boundary so a bare cmd
/// still matches when ps emits the full path (`/usr/local/bin/cargo-watch`).
fn ps_line_matches_cmd(normalized_line: &str, cmd: &str) -> bool {
    if cmd.is_empty() {
        return false;
    }
    let bytes = normalized_line.as_bytes();
    normalized_line.match_indices(cmd).any(|(idx, _)| {
        let end = idx + cmd.len();
        let before_ok = idx == 0 || !is_cmd_token_byte(bytes[idx - 1]);
        let after_ok = end == bytes.len() || !is_cmd_token_byte(bytes[end]);
        before_ok && after_ok
    })
}

fn is_cmd_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::{AgentType, PaneInfo, PaneStatus, SessionInfo, WindowInfo, test_pane};

    #[test]
    fn refresh_defaults_to_parallel_and_allows_rollback() {
        assert_eq!(RefreshMode::from_option(Some("focus")), RefreshMode::Focus);
        assert_eq!(
            RefreshMode::from_option(Some("parallel")),
            RefreshMode::Parallel
        );
        assert_eq!(
            RefreshMode::from_option(Some("legacy")),
            RefreshMode::Legacy
        );
        for value in [None, Some(""), Some("snapshots")] {
            assert_eq!(RefreshMode::from_option(value), RefreshMode::Parallel);
        }
        assert_eq!(
            RefreshMode::from_option(Some("snapshot")),
            RefreshMode::Snapshot
        );
    }

    fn test_session(panes: Vec<PaneInfo>) -> Vec<SessionInfo> {
        vec![SessionInfo {
            session_name: "main".into(),
            windows: vec![WindowInfo {
                window_id: "@0".into(),
                window_name: "test".into(),
                window_active: true,
                auto_rename: false,
                panes,
            }],
        }]
    }

    // ─── clear_dead_bg_shells ───────────────────────────────────────

    fn pane_with_bg(id: &str, cmd: &str, status: PaneStatus) -> PaneInfo {
        let mut p = test_pane(id);
        p.bg_shell_cmd = Some(cmd.into());
        p.status = status;
        p.pane_pid = Some(100);
        p
    }

    fn process_snapshot(ps_out: &str) -> ProcessSnapshot {
        ProcessSnapshot::from_ps_output(ps_out)
    }

    #[test]
    fn snapshot_focus_drives_response_review_and_retains_the_raw_git_target() {
        let _guard = tmux::test_mock::install();
        let mut state = AppState::new("%0".into());
        state.refresh_mode = RefreshMode::Focus;
        let mut pane = test_pane("%1");
        pane.pane_active = true;
        pane.status = PaneStatus::Waiting;
        pane.wait_reason = tmux::WAIT_REASON_RESPONSE_READY.into();
        tmux::test_mock::set("%1", tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set("%1", tmux::PANE_WAIT_REASON, &pane.wait_reason);
        state.apply_session_snapshot(
            false,
            true,
            Some(("%1".into(), "/shell".into())),
            test_session(vec![pane]),
        );
        let mut pane = state.pane_by_id("%1").unwrap().clone();
        assert_eq!(pane.wait_reason, tmux::WAIT_REASON_RESPONSE_REVIEWING);
        pane.pane_active = false;
        state.apply_session_snapshot(true, true, None, test_session(vec![pane]));
        assert_eq!(state.pane_by_id("%1").unwrap().status, PaneStatus::Idle);
        assert_eq!(
            state.focus_state.focused_pane_path.as_deref(),
            Some("/shell")
        );
    }

    #[test]
    fn ready_response_stays_in_place_while_reviewing_then_parks_on_leave() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%REVIEW_FLOW";
        let mut ready = test_pane(pane_id);
        ready.status = PaneStatus::Waiting;
        ready.attention = true;
        ready.wait_reason = tmux::WAIT_REASON_RESPONSE_READY.into();
        ready.status_changed_at = Some(10);
        let mut sessions = test_session(vec![ready]);
        let mut state = AppState::new("%SIDEBAR".into());
        state.now = 20;
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_READY,
        );

        state.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused: false,
                sidebar_focused: false,
                window_active: true,
                previous_pane_id: None,
                observed_pane_id: Some(pane_id),
                changed_at: 20,
            },
        );
        let pane = &sessions[0].windows[0].panes[0];
        assert_eq!(pane.status, PaneStatus::Waiting);
        assert_eq!(pane.wait_reason, tmux::WAIT_REASON_RESPONSE_REVIEWING);
        assert_eq!(pane.status_changed_at, Some(10));

        state.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused: false,
                sidebar_focused: true,
                window_active: true,
                previous_pane_id: Some(pane_id),
                observed_pane_id: None,
                changed_at: 20,
            },
        );
        let pane = &sessions[0].windows[0].panes[0];
        assert_eq!(pane.status, PaneStatus::Idle);
        assert!(!pane.attention);
        assert!(pane.wait_reason.is_empty());
        assert_eq!(pane.status_changed_at, Some(20));
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("idle")
        );
    }

    #[test]
    fn reviewed_response_returns_to_background_when_shell_is_live() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%REVIEW_BG";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "cargo watch");
        let mut reviewing = pane_with_bg(pane_id, "cargo watch", PaneStatus::Waiting);
        reviewing.wait_reason = tmux::WAIT_REASON_RESPONSE_REVIEWING.into();
        let mut sessions = test_session(vec![reviewing]);
        let mut state = AppState::new("%SIDEBAR".into());
        state.now = 30;
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
        );

        state.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused: false,
                sidebar_focused: true,
                window_active: true,
                previous_pane_id: Some(pane_id),
                observed_pane_id: None,
                changed_at: 30,
            },
        );

        assert_eq!(
            sessions[0].windows[0].panes[0].status,
            PaneStatus::Background
        );
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("background")
        );
    }

    #[test]
    fn reviewed_response_returns_to_background_when_subagent_is_live() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%REVIEW_SUBAGENT";
        tmux::test_mock::set(pane_id, tmux::PANE_SUBAGENTS, "Explore:sub-1");
        let mut pane = test_pane(pane_id);
        pane.status = PaneStatus::Waiting;
        pane.attention = true;
        pane.wait_reason = tmux::WAIT_REASON_RESPONSE_REVIEWING.into();
        pane.subagents = vec!["Explore #sub-1".into()];
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
        );

        park_reviewed_pane(&mut pane, 30);

        assert_eq!(pane.status, PaneStatus::Background);
        assert!(!pane.attention);
        assert!(pane.wait_reason.is_empty());
        assert_eq!(pane.subagents, vec!["Explore #sub-1"]);
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("background")
        );
    }

    #[test]
    fn reviewed_response_returns_to_background_when_workflow_is_live() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%REVIEW_WORKFLOW";
        let mut pane = test_pane(pane_id);
        pane.status = PaneStatus::Waiting;
        pane.wait_reason = tmux::WAIT_REASON_RESPONSE_REVIEWING.into();
        pane.background_tasks = vec![crate::event::BackgroundTask {
            id: "workflow-1".into(),
            kind: "workflow".into(),
            label: "Build and test".into(),
        }];
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_BACKGROUND_TASKS,
            &crate::event::BackgroundTask::encode_list(&pane.background_tasks),
        );
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
        );

        park_reviewed_pane(&mut pane, 30);

        assert_eq!(pane.status, PaneStatus::Background);
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("background")
        );
    }

    #[test]
    fn inactive_window_does_not_mark_ready_response_as_reviewing() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%INACTIVE_READY";
        let mut ready = test_pane(pane_id);
        ready.status = PaneStatus::Waiting;
        ready.attention = true;
        ready.wait_reason = tmux::WAIT_REASON_RESPONSE_READY.into();
        let mut sessions = test_session(vec![ready]);
        let state = AppState::new("%SIDEBAR".into());

        state.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused: false,
                sidebar_focused: false,
                window_active: false,
                previous_pane_id: None,
                observed_pane_id: Some(pane_id),
                changed_at: 0,
            },
        );

        let pane = &sessions[0].windows[0].panes[0];
        assert_eq!(pane.status, PaneStatus::Waiting);
        assert_eq!(pane.wait_reason, tmux::WAIT_REASON_RESPONSE_READY);
        assert!(!tmux::test_mock::contains(pane_id, tmux::PANE_WAIT_REASON));
    }

    #[test]
    fn inactive_reviewing_response_is_parked_after_sidebar_restart() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%RECOVER_REVIEW";
        let mut reviewing = test_pane(pane_id);
        reviewing.status = PaneStatus::Waiting;
        reviewing.attention = true;
        reviewing.wait_reason = tmux::WAIT_REASON_RESPONSE_REVIEWING.into();
        reviewing.pane_active = false;
        let mut sessions = test_session(vec![reviewing]);
        let state = AppState::new("%SIDEBAR".into());
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "waiting");
        tmux::test_mock::set(
            pane_id,
            tmux::PANE_WAIT_REASON,
            tmux::WAIT_REASON_RESPONSE_REVIEWING,
        );

        state.update_response_review_flow(
            &mut sessions,
            ResponseReviewSnapshot {
                was_sidebar_focused: false,
                sidebar_focused: false,
                window_active: true,
                previous_pane_id: None,
                observed_pane_id: None,
                changed_at: 40,
            },
        );

        let pane = &sessions[0].windows[0].panes[0];
        assert_eq!(pane.status, PaneStatus::Idle);
        assert!(pane.wait_reason.is_empty());
        assert_eq!(pane.status_changed_at, Some(40));
    }

    #[test]
    fn clear_dead_bg_shells_retains_shell_present_in_ps_output() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_ALIVE";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "sleep 300");

        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            "sleep 300",
            PaneStatus::Background,
        )]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh -c eval 'sleep 300' < /dev/null\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        assert_eq!(
            sessions[0].windows[0].panes[0].bg_shell_cmd.as_deref(),
            Some("sleep 300"),
            "a matching ps line must leave the marker intact",
        );
        assert!(tmux::test_mock::contains(pane_id, tmux::PANE_BG_CMD));
    }

    #[test]
    fn clear_dead_bg_shells_ignores_matching_command_in_other_pane_tree() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_OTHER_PANE";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "sleep 300");
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "background");

        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            "sleep 300",
            PaneStatus::Background,
        )]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh\n200 1 zsh /bin/zsh -c 'sleep 300'\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        let pane = &sessions[0].windows[0].panes[0];
        assert!(
            pane.bg_shell_cmd.is_none(),
            "a matching command outside the pane process tree must not keep the marker alive",
        );
        assert_eq!(pane.status, PaneStatus::Idle);
    }

    #[test]
    fn clear_dead_bg_shells_clears_when_shell_missing_and_downgrades_background() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_DEAD";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "sleep 300");
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "background");

        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            "sleep 300",
            PaneStatus::Background,
        )]);
        // ps output contains nothing matching "sleep 300".
        let snapshot = process_snapshot("100 1 zsh /bin/zsh\n200 1 ssh /usr/bin/ssh host\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        let pane = &sessions[0].windows[0].panes[0];
        assert!(
            pane.bg_shell_cmd.is_none(),
            "local pane copy must be cleared so this tick's render reflects it",
        );
        assert_eq!(
            pane.status,
            PaneStatus::Idle,
            "background with a dead shell must downgrade to idle",
        );
        assert!(!tmux::test_mock::contains(pane_id, tmux::PANE_BG_CMD));
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("idle"),
        );
    }

    #[test]
    fn clear_dead_bg_shells_does_not_touch_non_background_status() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_STALE_RUNNING";
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "running");
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "npm run dev");

        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            "npm run dev",
            PaneStatus::Running,
        )]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        let pane = &sessions[0].windows[0].panes[0];
        assert!(pane.bg_shell_cmd.is_none());
        assert_eq!(
            pane.status,
            PaneStatus::Running,
            "non-background status must be left alone",
        );
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("running"),
        );
    }

    #[test]
    fn clear_dead_bg_shells_preserves_background_while_subagent_is_live() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_DEAD_WITH_SUBAGENT";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "sleep 300");
        tmux::test_mock::set(pane_id, tmux::PANE_STATUS, "background");
        let mut pane = pane_with_bg(pane_id, "sleep 300", PaneStatus::Background);
        pane.subagents = vec!["Explore #sub-1".into()];
        let mut sessions = test_session(vec![pane]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        let pane = &sessions[0].windows[0].panes[0];
        assert!(pane.bg_shell_cmd.is_none());
        assert!(!tmux::test_mock::contains(pane_id, tmux::PANE_BG_CMD));
        assert_eq!(pane.status, PaneStatus::Background);
        assert_eq!(
            tmux::test_mock::get(pane_id, tmux::PANE_STATUS).as_deref(),
            Some("background")
        );
    }

    #[test]
    fn clear_dead_bg_shells_preserves_placeholder_cmd() {
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_PLACEHOLDER";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, tmux::BG_CMD_PLACEHOLDER);

        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            tmux::BG_CMD_PLACEHOLDER,
            PaneStatus::Background,
        )]);
        let snapshot = process_snapshot("");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        assert_eq!(
            sessions[0].windows[0].panes[0].bg_shell_cmd.as_deref(),
            Some(tmux::BG_CMD_PLACEHOLDER),
            "placeholder must survive — we cannot prove the shell is dead",
        );
        assert!(tmux::test_mock::contains(pane_id, tmux::PANE_BG_CMD));
    }

    #[test]
    fn clear_dead_bg_shells_treats_prefix_collision_as_dead() {
        // Regression: a naive `str::contains` match kept the marker
        // alive forever when a shorter stored cmd was a prefix of a
        // live longer cmd.
        let _guard = tmux::test_mock::install();
        let pane_id = "%BG_PREFIX_COLLIDE";
        tmux::test_mock::set(pane_id, tmux::PANE_BG_CMD, "sleep 3");
        let mut sessions = test_session(vec![pane_with_bg(
            pane_id,
            "sleep 3",
            PaneStatus::Background,
        )]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh -c 'sleep 30' < /dev/null\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        assert!(
            sessions[0].windows[0].panes[0].bg_shell_cmd.is_none(),
            "the marker for `sleep 3` must clear when only `sleep 30` is running",
        );
    }

    #[test]
    fn clear_dead_bg_shells_no_op_when_no_pane_has_bg_marker() {
        let _guard = tmux::test_mock::install();
        let mut sessions = test_session(vec![test_pane("%1")]);
        let snapshot = process_snapshot("100 1 zsh /bin/zsh\n");

        clear_dead_bg_shells(&mut sessions, &snapshot);

        assert!(sessions[0].windows[0].panes[0].bg_shell_cmd.is_none());
    }

    // ─── ps_line_matches_cmd ────────────────────────────────────────

    #[test]
    fn ps_line_matches_cmd_empty_cmd_never_matches() {
        assert!(!ps_line_matches_cmd("anything", ""));
        assert!(!ps_line_matches_cmd("", ""));
    }

    #[test]
    fn ps_line_matches_cmd_no_occurrence_is_false() {
        assert!(!ps_line_matches_cmd("/bin/zsh", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_full_line_match() {
        assert!(ps_line_matches_cmd("sleep 300", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_match_at_start() {
        assert!(ps_line_matches_cmd("sleep 300 --flag", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_match_at_end() {
        assert!(ps_line_matches_cmd("/bin/zsh -c sleep 300", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_rejects_trailing_alnum() {
        // Stored "sleep 3" must not match a live "sleep 30" process.
        assert!(!ps_line_matches_cmd("sleep 30", "sleep 3"));
        assert!(!ps_line_matches_cmd("/bin/zsh sleep 300 end", "sleep 3"));
    }

    #[test]
    fn ps_line_matches_cmd_rejects_leading_alnum() {
        // `mysleep 300` must not match `sleep 300`.
        assert!(!ps_line_matches_cmd("mysleep 300", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_accepts_non_alnum_boundary_chars() {
        // Quotes, parens, semicolons — all count as word boundaries.
        assert!(ps_line_matches_cmd(
            "/bin/zsh -c 'sleep 300' end",
            "sleep 300"
        ));
        assert!(ps_line_matches_cmd("(sleep 300);", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_multibyte_adjacent_treated_as_boundary() {
        // A non-ASCII char adjacent to the match must not panic and
        // must count as a boundary (the byte is not ASCII-alnum).
        assert!(ps_line_matches_cmd("🚀sleep 300", "sleep 300"));
        assert!(ps_line_matches_cmd("sleep 300🚀", "sleep 300"));
    }

    #[test]
    fn ps_line_matches_cmd_piped_cmd_matches_ps_line_with_pipe() {
        // Regression for Bug A: `sanitize_tmux_value` replaces `|` with
        // a space before writing `@pane_bg_cmd`, so the stored value
        // never contains a pipe. ps, however, emits the raw command line
        // with `|` intact — so callers must pre-normalize ps lines through
        // the same filter before this match can see the two sides as equal.
        let raw_line = "/bin/zsh -c 'tail -f log.txt | grep ERROR'";
        let normalized = sanitize_tmux_value(raw_line);
        let stored = "tail -f log.txt   grep ERROR"; // post-sanitize
        assert!(ps_line_matches_cmd(&normalized, stored));
    }

    #[test]
    fn ps_line_matches_cmd_newline_cmd_matches_ps_line() {
        // Same story for `\n` in the original command.
        let raw_line = "/bin/zsh -c 'echo one\necho two'";
        let normalized = sanitize_tmux_value(raw_line);
        let stored = "echo one echo two";
        assert!(ps_line_matches_cmd(&normalized, stored));
    }

    #[test]
    fn ps_line_matches_cmd_rejects_hyphenated_continuation() {
        // Regression for Bug B: `cargo-watch` must not match
        // `cargo-watch-bin` — `-` is part of the token, not a boundary.
        assert!(!ps_line_matches_cmd(
            "/usr/local/bin/cargo-watch-bin",
            "cargo-watch"
        ));
        assert!(!ps_line_matches_cmd("npm-run-all-ng foo", "npm-run-all"));
    }

    #[test]
    fn ps_line_matches_cmd_rejects_dot_continuation() {
        assert!(!ps_line_matches_cmd("node app.js.bak watch", "node app.js"));
    }

    #[test]
    fn ps_line_matches_cmd_accepts_path_prefixed_cmd() {
        // `/` stays a boundary so a bare `cargo-watch` still matches
        // the full-path form ps typically emits for installed binaries.
        assert!(ps_line_matches_cmd(
            "/usr/local/bin/cargo-watch",
            "cargo-watch"
        ));
        assert!(ps_line_matches_cmd(
            "./cargo-watch --watch src",
            "cargo-watch"
        ));
    }

    #[test]
    fn ps_line_matches_cmd_multiple_occurrences_one_valid_matches() {
        // If any occurrence satisfies the boundary check, return true.
        // First occurrence is glued to `mysleep 3`, second is standalone.
        assert!(ps_line_matches_cmd(
            "mysleep 30 /bin/sh sleep 30",
            "sleep 30"
        ));
    }

    #[test]
    fn filter_sessions_to_live_agent_panes_removes_dead_panes() {
        let sessions = test_session(vec![test_pane("%1"), test_pane("%2")]);
        let live = HashSet::from(["%2".to_string()]);

        let filtered = AppState::filter_sessions_to_live_agent_panes(sessions, &live);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].windows.len(), 1);
        assert_eq!(filtered[0].windows[0].panes.len(), 1);
        assert_eq!(filtered[0].windows[0].panes[0].pane_id, "%2");
    }

    #[test]
    fn filter_sessions_to_live_agent_panes_drops_empty_sessions() {
        let sessions = test_session(vec![test_pane("%1")]);
        let live = HashSet::new();

        let filtered = AppState::filter_sessions_to_live_agent_panes(sessions, &live);

        assert!(filtered.is_empty());
    }

    // ─── refresh_session_names ──────────────────────────────────────
    //
    // refresh_session_names no longer scans the filesystem itself; it
    // only consumes the cached `session_names` map populated by the
    // dedicated polling thread in `main.rs`. These tests pin that
    // contract: the function must apply the cached snapshot to every
    // pane and clear stale labels for panes whose session_id is no
    // longer in the map.

    fn pane_with_session(id: &str, session_id: &str) -> PaneInfo {
        let mut p = test_pane(id);
        p.session_id = Some(session_id.to_string());
        p
    }

    fn state_with_panes(panes: Vec<PaneInfo>) -> AppState {
        let mut state = AppState::new("%99".into());
        state.repo_groups = vec![crate::group::RepoGroup {
            name: "test".into(),
            has_focus: true,
            panes: panes
                .into_iter()
                .map(|p| (p, crate::group::PaneGitInfo::default()))
                .collect(),
        }];
        state
    }

    #[test]
    fn session_snapshot_keeps_cached_titles_between_scans_and_preserves_opencode_metadata() {
        let _guard = tmux::test_mock::install();
        let mut state = state_with_panes(vec![pane_with_session("%1", "sess-a")]);
        state
            .sessions
            .names
            .insert("sess-a".into(), "Cached topic".into());
        let mut opencode = pane_with_session("%2", "sess-b");
        opencode.agent = tmux::AgentType::OpenCode;
        opencode.session_name = "Plugin topic".into();
        for _ in 0..2 {
            state.apply_session_snapshot(
                false,
                true,
                None,
                test_session(vec![pane_with_session("%1", "sess-a"), opencode.clone()]),
            );
            let names: HashMap<_, _> = state
                .repo_groups
                .iter()
                .flat_map(|g| g.panes.iter())
                .map(|(pane, _)| (pane.pane_id.as_str(), pane.session_name.as_str()))
                .collect();
            assert_eq!(names["%1"], "Cached topic");
            assert_eq!(names["%2"], "Plugin topic");
        }
    }

    #[test]
    fn apply_session_names_updates_existing_rows_without_a_new_pane_snapshot() {
        let mut state = state_with_panes(vec![
            pane_with_session("%1", "sess-a"),
            pane_with_session("%2", "sess-b"),
        ]);
        state.apply_session_names(HashMap::from([
            ("sess-a".into(), "alpha".into()),
            ("sess-b".into(), "beta".into()),
        ]));

        let names: Vec<&str> = state.repo_groups[0]
            .panes
            .iter()
            .map(|(p, _)| p.session_name.as_str())
            .collect();
        assert_eq!(names, vec!["alpha", "beta"]);
    }

    #[test]
    fn refresh_session_names_clears_stale_label_when_session_id_missing() {
        // Pane already has a label from a previous tick, but its
        // session_id no longer appears in the cached map (e.g. the
        // session JSON file was deleted). The label must be cleared so
        // the UI does not show a name for a session that is gone.
        let mut state = state_with_panes(vec![pane_with_session("%1", "sess-gone")]);
        state.repo_groups[0].panes[0].0.session_name = "old-label".into();
        // session_names is empty — no entry for sess-gone.

        state.refresh_session_names();

        assert!(
            state.repo_groups[0].panes[0].0.session_name.is_empty(),
            "stale session_name must be cleared when the cache no longer has it"
        );
    }

    #[test]
    fn apply_session_snapshot_uses_the_title_for_the_new_session_id() {
        let mut state = state_with_panes(vec![pane_with_session("%1", "sess-old")]);
        state.apply_session_names(HashMap::from([
            ("sess-old".into(), "Old topic".into()),
            ("sess-new".into(), "New topic".into()),
        ]));
        assert_eq!(state.repo_groups[0].panes[0].0.session_name, "Old topic");

        let next_sessions = test_session(vec![pane_with_session("%1", "sess-new")]);
        state.apply_session_snapshot(false, true, None, next_sessions);

        assert_eq!(state.repo_groups[0].panes[0].0.session_name, "New topic");
    }

    #[test]
    fn refresh_session_names_clears_label_for_pane_with_no_session_id() {
        // Pane has a session_name set but no session_id (e.g. a
        // non-Claude agent or a pane that has not reported one yet).
        // The function must not preserve a label that no longer ties
        // to a known session.
        let mut state = state_with_panes(vec![test_pane("%1")]);
        state.repo_groups[0].panes[0].0.session_name = "stray".into();
        state.sessions.names.insert("sess-a".into(), "alpha".into());

        state.refresh_session_names();

        assert!(
            state.repo_groups[0].panes[0].0.session_name.is_empty(),
            "pane without session_id must end up with an empty session_name"
        );
    }

    // ─── publish_quota_agent_activity ───────────────────────────────

    #[test]
    fn metered_agents_publish_session_activity_without_waking_quota() {
        use crate::usage::{Source, activity::SessionActivity};
        use std::sync::atomic::Ordering::Relaxed;
        let _guard = tmux::test_mock::install();
        for (agent, source) in [
            (AgentType::Codex, Some(Source::Codex)),
            (AgentType::Claude, Some(Source::Claude)),
            (AgentType::Dsh, Some(Source::Dsh)),
            (AgentType::Kimi, None),
            (AgentType::OpenCode, None),
        ] {
            let mut state = AppState::new("%sidebar".into());
            state.quota_enabled = true;
            let mut pane = pane_with_session("%1", "session");
            pane.agent = agent;
            pane.status_changed_at = Some(42);
            state.apply_session_snapshot(false, true, None, test_session(vec![pane.clone()]));
            assert_eq!(
                state.usage.activity.take(),
                source.map(|source| vec![SessionActivity {
                    source,
                    session: Some("session".into()),
                    active: true,
                }])
            );
            state.apply_session_snapshot(false, true, None, test_session(vec![pane.clone()]));
            assert!(state.usage.activity.take().is_none());
            pane.status = PaneStatus::Idle;
            state.apply_session_snapshot(false, true, None, test_session(vec![pane]));
            assert_eq!(
                state.usage.activity.take(),
                source.map(|source| vec![SessionActivity {
                    source,
                    session: Some("session".into()),
                    active: false,
                }])
            );
            assert!(!state.usage.force.load(Relaxed));
            assert!(!state.quota_force_refresh.load(Relaxed));
        }
    }

    #[test]
    fn usage_activity_keeps_final_checks_and_coalesces_duplicate_panes() {
        let _guard = tmux::test_mock::install();
        let mut state = AppState::new("%sidebar".into());
        state.quota_enabled = true;
        let mut active = pane_with_session("%1", "shared");
        let duplicate = pane_with_session("%2", "shared");
        state.apply_session_snapshot(
            false,
            true,
            None,
            test_session(vec![active.clone(), duplicate.clone()]),
        );

        active.status = PaneStatus::Idle;
        state.apply_session_snapshot(
            false,
            true,
            None,
            test_session(vec![duplicate, active.clone()]),
        );
        let updates = state.usage.activity.take().unwrap();
        assert_eq!(updates.len(), 1);
        assert!(updates[0].active);

        // Another session is selected and a short turn finishes while the
        // worker is busy. Both sessions still receive their final check.
        let new = pane_with_session("%1", "new");
        state.apply_session_snapshot(false, true, None, test_session(vec![new.clone()]));
        state.apply_session_snapshot(
            false,
            true,
            None,
            test_session(vec![PaneInfo {
                status: PaneStatus::Idle,
                ..new
            }]),
        );
        let mut updates = state.usage.activity.take().unwrap();
        updates.sort_by(|a, b| a.session.cmp(&b.session));
        assert_eq!(
            updates
                .iter()
                .map(|u| (u.session.as_deref(), u.active))
                .collect::<Vec<_>>(),
            [(Some("new"), false), (Some("shared"), false)]
        );

        // A short turn can begin and end between pane polls. The hook's
        // changed timestamp still requests a check even if status is equal.
        let mut same = pane_with_session("%1", "new");
        same.status = PaneStatus::Idle;
        same.status_changed_at = Some(100);
        state.apply_session_snapshot(false, true, None, test_session(vec![same]));
        let updates = state.usage.activity.take().unwrap();
        assert_eq!(updates.len(), 1);
        assert!(!updates[0].active);
        assert_eq!(updates[0].session.as_deref(), Some("new"));
    }

    #[test]
    fn quota_activity_tracks_each_subscriptions_own_active_agent() {
        let _guard = tmux::test_mock::install();
        let mut codex = test_pane("%C");
        codex.agent = AgentType::Codex;
        codex.status = PaneStatus::Running;
        let mut kimi = test_pane("%K");
        kimi.agent = AgentType::Kimi;
        kimi.status = PaneStatus::Idle;
        let mut claude = test_pane("%A");
        claude.agent = AgentType::Claude;
        claude.status = PaneStatus::Running;
        let mut state = AppState::new("%SIDEBAR".into());

        state.apply_session_snapshot(false, true, None, test_session(vec![codex, kimi, claude]));

        assert!(state.quota_activity.codex_active());
        assert!(
            !state.quota_activity.kimi_active(),
            "an idle kimi pane must not keep the kimi quota on the fast cadence"
        );

        // Claude has no quota subscription, so its activity alone flips
        // both flags off once the codex pane goes idle too.
        let mut idle_codex = test_pane("%C");
        idle_codex.agent = AgentType::Codex;
        idle_codex.status = PaneStatus::Idle;
        state.apply_session_snapshot(false, true, None, test_session(vec![idle_codex]));

        assert!(!state.quota_activity.codex_active());
        let mut waiting = test_pane("%C");
        waiting.agent = AgentType::Codex;
        waiting.status = PaneStatus::Waiting;
        state.apply_session_snapshot(false, true, None, test_session(vec![waiting]));
        assert!(
            !state.quota_activity.codex_active(),
            "waiting uses the long fallback interval"
        );
    }

    fn activity_fixture(tag: &str, contents: &str) -> (String, tempfile::TempPath) {
        use std::io::Write;

        let id = format!("%activity-{tag}-{}", std::process::id());
        let path = activity::log_file_path(&id);
        let mut file = std::fs::File::create_new(&path).unwrap();
        let path = tempfile::TempPath::try_from_path(path).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
        (id, path)
    }

    #[test]
    fn focused_log_limits_raw_lines_but_keeps_older_tasks_and_the_copy_target() {
        use std::io::Write;

        let (id, path) = activity_fixture(
            "window",
            indoc::indoc! {"
                10:00|TaskCreate|#1 stale
                10:01|__task_reset__
                10:02|TaskCreate|#2 build | test
                10:03|Bash|cat a | wc -l

                malformed
                10:04|Read|a
            "},
        );
        let mut state = state_with_panes(vec![test_pane(&id)]);
        state.focus_state.focused_pane_id = Some(id.clone());
        state.activity.max_entries = 5;
        state.refresh_activity_data();
        assert_eq!(state.activity.entries.len(), 3);
        assert_eq!(state.activity.entries[2].tool, "TaskCreate");
        state.activity.selected = 1;

        // Both task creation lines are now outside the display window.
        let mut file = std::fs::File::options().append(true).open(&path).unwrap();
        writeln!(file, "10:05|TaskUpdate|in_progress #2\n10:06|Read|b").unwrap();
        state.refresh_activity_data();
        assert_eq!(state.activity.entries.len(), 4);
        assert_eq!(state.activity.selected, 3);
        assert_eq!(state.activity_copy_text().as_deref(), Some("cat a | wc -l"));
        assert_eq!(
            state.pane_task_progress(&id).unwrap().tasks,
            [("build | test".into(), activity::TaskStatus::InProgress)]
        );
    }

    #[test]
    fn switching_focus_with_equal_versions_and_recreating_a_missing_log() {
        let (a, _path_a) = activity_fixture("a", "10:00|TaskCreate|#1 a\n");
        let (b, path_b) = activity_fixture("b", "10:00|TaskCreate|#1 b\n");
        let mut state = state_with_panes(vec![test_pane(&a), test_pane(&b)]);
        state.focus_state.focused_pane_id = Some(a.clone());
        state.refresh_activity_data();
        assert_eq!(state.activity_copy_text().as_deref(), Some("#1 a"));
        state.focus_state.focused_pane_id = Some(b.clone());
        state.refresh_activity_data();
        assert_eq!(state.activity_copy_text().as_deref(), Some("#1 b"));

        path_b.close().unwrap();
        state.refresh_activity_data();
        assert!(state.activity.log_cache.is_none());
        assert!(state.activity_copy_text().is_none());
        assert!(state.pane_task_progress(&b).is_none());
        assert!(
            state
                .pane_state(&b)
                .unwrap()
                .task_progress_log_version
                .is_none()
        );
        assert!(state.pane_task_progress(&a).is_some());

        let (_, _restored) = activity_fixture("b", "10:00|TaskCreate|#1 c\n");
        state.refresh_activity_data();
        assert_eq!(state.activity_copy_text().as_deref(), Some("#1 c"));
        assert_eq!(state.pane_task_progress(&b).unwrap().tasks[0].0, "c");
    }

    #[test]
    fn idle_and_focused_views_observe_equal_size_log_replacement() {
        let (id, path) = activity_fixture("original", "10:00|TaskCreate|#1 old\n");
        let (_, replacement) = activity_fixture("replacement", "10:00|TaskCreate|#1 new\n");
        let mut state = state_with_panes(vec![test_pane(&id)]);
        state.repo_groups[0].panes[0].0.status = PaneStatus::Idle;
        state.focus_state.focused_pane_id = Some(id.clone());
        state.refresh_activity_data();
        assert_eq!(state.activity_copy_text().as_deref(), Some("#1 old"));

        // Both files have the same length and explicitly fixed modification time.
        replacement.persist(&path).unwrap();
        state.refresh_activity_data();
        assert_eq!(state.pane_task_progress(&id).unwrap().tasks[0].0, "new");
        assert_eq!(state.activity_copy_text().as_deref(), Some("#1 new"));
    }

    #[test]
    fn unchanged_log_preserves_dismissal_until_a_new_idle_grace_period() {
        let (id, _path) = activity_fixture("idle", "10:00|TaskCreate|#1 pending\n");
        let mut state = state_with_panes(vec![test_pane(&id)]);
        state.repo_groups[0].panes[0].0.status = PaneStatus::Idle;
        state.now = 100;
        state.refresh_activity_data();
        assert!(state.pane_task_progress(&id).is_some());
        state.now = 103;
        state.refresh_activity_data();
        assert_eq!(state.pane_task_dismissed_total(&id), Some(1));
        state.repo_groups[0].panes[0].0.status = PaneStatus::Waiting;
        state.now = 104;
        state.refresh_activity_data();
        assert!(state.pane_task_progress(&id).is_none());
        assert!(state.pane_inactive_since(&id).is_none());
        state.repo_groups[0].panes[0].0.status = PaneStatus::Idle;
        state.now = 105;
        state.refresh_activity_data();
        assert_eq!(state.pane_inactive_since(&id), Some(105));
        assert!(state.pane_task_progress(&id).is_some());
        assert!(state.pane_task_dismissed_total(&id).is_none());
    }

    #[test]
    fn property_activity_cache_observes_each_append_with_a_fixed_timestamp() {
        use std::io::Write;

        let mut state = AppState::new("%sidebar".into());
        let id = format!("%fixed-clock-{}", std::process::id());
        state.focus_state.focused_pane_id = Some(id.clone());
        let path = activity::log_file_path(&id);
        let mut file = std::fs::File::create_new(&path).unwrap();
        let _cleanup = scopeguard::guard(path, |path| {
            let _ = std::fs::remove_file(path);
        });
        let fixed = file.metadata().unwrap().modified().unwrap();
        for len in 1..=16 {
            let label = "x".repeat(len);
            writeln!(file, "12:00|Bash|{label}").unwrap();
            file.set_modified(fixed).unwrap();
            state.refresh_activity_log();
            assert_eq!(state.activity.entries[0].label, label, "append {len}");
        }
    }
}
