use super::commands::run_tmux;

// ─── Pane-scoped option keys ─────────────────────────────────────────
//
// Single source of truth for every `@pane_*` tmux option the sidebar
// writes or reads. Hooks, the TUI refresh path, and the query layer
// all go through these constants so a typo can't silently corrupt
// pane state. Add agent workflow fields to `AGENT_STATE_KEYS` for teardown.

/// Agent name the hooks identified for the pane (`claude` / `codex`
/// / `opencode`). Drives the sidebar's per-row icon.
pub const PANE_CODEX_ROUTING: &str = "@pane_codex_routing";
pub const PANE_CODEX_CLIENT_PID: &str = "@pane_codex_client_pid";
pub const PANE_DSH_RESPONSE: &str = "@pane_dsh_response";
pub const PANE_AGY_STATE: &str = "@pane_agy_state";
pub const PANE_DSH_STATE: &str = "@pane_dsh_state";
pub const PANE_AGENT: &str = "@pane_agent";
/// Optional human-readable pane label. Currently queried to preserve
/// the `list-panes` field layout, but not rendered.
pub const PANE_NAME: &str = "@pane_name";
/// Visual attention flag (`notification` / `clear`) that lights up
/// the row when a hook wants the user's eye.
pub const PANE_ATTENTION: &str = "@pane_attention";
/// Hook-reported working directory, preferred over tmux's
/// `pane_current_path` for repo grouping.
pub const PANE_CWD: &str = "@pane_cwd";
/// Latest backgrounded Bash command (sanitized). Presence is the
/// legacy live-shell signal. Reviewed replies park as Background while set;
/// Claude registry snapshots replace it with individual background tasks.
pub const PANE_BG_CMD: &str = "@pane_bg_cmd";
/// JSON array of normalized registry tasks other than subagents.
pub const PANE_BACKGROUND_TASKS: &str = "@pane_background_tasks";
/// Value written to [`PANE_BG_CMD`] when the hook payload omits the real
/// command. The ps liveness sweep matches on this to skip its own entries
/// (placeholder has no process to verify against).
pub const BG_CMD_PLACEHOLDER: &str = "(background shell)";
/// Epoch-ms identifier regenerated on every SessionStart so
/// notification fingerprints stay scoped to the current run and
/// don't dedupe across restarts.
pub const PANE_NOTIFICATION_RUN_ID: &str = "@pane_notification_run_id";
/// Last fingerprint we fired a `PermissionRequired` desktop
/// notification for — used to suppress duplicates.
pub const PANE_OS_NOTIFY_PERMISSION_REQUIRED: &str = "@pane_os_notify_permission_required";
/// Same dedup stamp for `TaskCompleted` notifications.
pub const PANE_OS_NOTIFY_TASK_COMPLETED: &str = "@pane_os_notify_task_completed";
/// Same dedup stamp for `TaskFailed` notifications.
pub const PANE_OS_NOTIFY_TASK_FAILED: &str = "@pane_os_notify_task_failed";
/// Legacy marker — see
/// `cli/hook/context/pending.rs::PENDING_SESSION_END` for the
/// rationale for keeping it defined but never set.
pub const PANE_PENDING_SESSION_END: &str = "@pane_pending_session_end";
/// Pending WorktreeRemove marker drained by `on_subagent_stop`
/// when the last subagent exits.
pub const PANE_PENDING_WORKTREE_REMOVE: &str = "@pane_pending_worktree_remove";
/// Permission mode in use by the agent (e.g. `plan`,
/// `acceptEdits`, `bypassPermissions`).
pub const PANE_PERMISSION_MODE: &str = "@pane_permission_mode";
/// Last user prompt the agent received. Shown in the bottom tab
/// as activity context.
pub const PANE_PROMPT: &str = "@pane_prompt";
/// Where the prompt came from (e.g. `UserPromptSubmit` vs
/// resumed session) — drives rendering nuance.
pub const PANE_PROMPT_SOURCE: &str = "@pane_prompt_source";
/// Pane role marker set by the setup flow (`sidebar` for the
/// sidebar pane itself) so the TUI can exclude itself from the
/// agent list.
pub const PANE_ROLE: &str = "@pane_role";
pub const SIDEBAR_OWNER: &str = "@agent_sidebar_owner";
/// Agent-provided session id, surfaced in the status line for
/// quick reference.
pub const PANE_SESSION_ID: &str = "@pane_session_id";
/// Epoch-seconds timestamp of the current run's start — drives
/// the "running for Xs" label.
pub const PANE_STARTED_AT: &str = "@pane_started_at";
/// High-level status (`idle` / `running` / `waiting` / `clear`).
pub const PANE_STATUS: &str = "@pane_status";
/// Epoch-milliseconds timestamp of the latest workflow-state transition.
/// Used to keep Ready and Parked repository stacks stable across sidebar
/// refreshes and restarts.
pub const PANE_STATUS_CHANGED_AT: &str = "@pane_status_changed_at";
/// Upstream turn currently allowed to mutate the pane workflow state.
pub const PANE_TURN_ID: &str = "@pane_turn_id";
/// Last turn whose completion transition was applied.
pub const PANE_COMPLETED_TURN_ID: &str = "@pane_completed_turn_id";
/// Child IDs already stopped in this session; stale snapshots cannot revive them.
pub const PANE_STOPPED_SUBAGENTS: &str = "@pane_stopped_subagents";
/// Saved parent workflow and pending child permissions that own attention.
pub const PANE_BACKGROUND_PERMISSION: &str = "@pane_background_permission";
/// Comma-separated `Type:id` list of currently active subagents.
pub const PANE_SUBAGENTS: &str = "@pane_subagents";
/// Reason the pane is in `waiting` status (`permission`,
/// `session_resumed`, etc.).
pub const PANE_WAIT_REASON: &str = "@pane_wait_reason";
/// Branch name when the pane is attached to a git worktree.
pub const PANE_WORKTREE_BRANCH: &str = "@pane_worktree_branch";
/// Worktree slug (directory basename) for the attached worktree.
pub const PANE_WORKTREE_NAME: &str = "@pane_worktree_name";

// ─── Sidebar global option keys ─────────────────────────────────────

pub const SIDEBAR_PID: &str = "@sidebar_pid";
pub const SIDEBAR_WIDTH: &str = "@sidebar_width";
pub const SIDEBAR_POSITION: &str = "@sidebar_position";
pub const SIDEBAR_FILTER: &str = "@sidebar_filter";
pub const SIDEBAR_CURSOR: &str = "@sidebar_cursor";
pub const SIDEBAR_REPO_FILTER: &str = "@sidebar_repo_filter";
pub const SIDEBAR_IDLE_COLLAPSED: &str = "@sidebar_idle_collapsed";
pub const SIDEBAR_REFRESH_MODE: &str = "@sidebar_refresh_mode";
pub const SIDEBAR_BOTTOM_HEIGHT: &str = "@sidebar_bottom_height";
pub const SIDEBAR_PET: &str = "@sidebar_pet";
/// Show remaining subscription quota in the idle rows below the agent list.
pub const SIDEBAR_QUOTA: &str = "@sidebar_quota";
/// Show the Kimi row inside the quota block. `off` hides it, reserves no
/// placeholder row, and skips the Kimi fetch entirely.
pub const SIDEBAR_QUOTA_KIMI: &str = "@sidebar_quota_kimi";
/// Host the active bottom tab in the agents panel's idle rows when the bottom
/// panel is hidden.
pub const SIDEBAR_BAND: &str = "@sidebar_band";
pub const SIDEBAR_HOOK_CHECK_AGENTS: &str = "@sidebar_hook_check_agents";
pub const SIDEBAR_NOTIFICATIONS: &str = "@sidebar_notifications";
pub const SIDEBAR_NOTIFICATIONS_EVENTS: &str = "@sidebar_notifications_events";
/// Durable user intent. Topology is repaired from tmux state while this is `on`.
pub const SIDEBAR_ENABLED: &str = "@agent_sidebar_enabled";
/// Legacy per-window layout state cleared while migrating old sidebar panes.
pub const SIDEBAR_SAVED_LAYOUT: &str = "@agent_sidebar_saved_layout";
/// Whether the caller pane was zoomed immediately before the sidebar split.
pub const SIDEBAR_SAVED_ZOOM: &str = "@agent_sidebar_saved_zoom";
/// Pane to focus after closing the sidebar.
pub const SIDEBAR_RETURN_PANE: &str = "@agent_sidebar_return_pane";

pub const SIDEBAR_COLOR_ACCENT: &str = "@sidebar_color_accent";
pub const SIDEBAR_COLOR_BORDER: &str = "@sidebar_color_border";
pub const SIDEBAR_COLOR_ALL: &str = "@sidebar_color_all";
pub const SIDEBAR_COLOR_RUNNING: &str = "@sidebar_color_running";
pub const SIDEBAR_COLOR_BACKGROUND: &str = "@sidebar_color_background";
pub const SIDEBAR_COLOR_WAITING: &str = "@sidebar_color_waiting";
pub const SIDEBAR_COLOR_IDLE: &str = "@sidebar_color_idle";
pub const SIDEBAR_COLOR_ERROR: &str = "@sidebar_color_error";
pub const SIDEBAR_COLOR_FILTER_INACTIVE: &str = "@sidebar_color_filter_inactive";
pub const SIDEBAR_COLOR_AGENT_CLAUDE: &str = "@sidebar_color_agent_claude";
pub const SIDEBAR_COLOR_AGENT_CODEX: &str = "@sidebar_color_agent_codex";
pub const SIDEBAR_COLOR_AGENT_KIMI: &str = "@sidebar_color_agent_kimi";
/// DeepSeek brand blue. The spend row's `ds` name uses it so it cannot be
/// mistaken for the Codex blue it sits next to.
pub const SIDEBAR_COLOR_AGENT_DEEPSEEK: &str = "@sidebar_color_agent_deepseek";
pub const SIDEBAR_COLOR_AGENT_OPENCODE: &str = "@sidebar_color_agent_opencode";
pub const SIDEBAR_COLOR_PET_BODY: &str = "@sidebar_color_pet_body";
pub const SIDEBAR_COLOR_PET_EYE: &str = "@sidebar_color_pet_eye";
pub const SIDEBAR_COLOR_TEXT_ACTIVE: &str = "@sidebar_color_text_active";
pub const SIDEBAR_COLOR_TEXT_MUTED: &str = "@sidebar_color_text_muted";
pub const SIDEBAR_COLOR_TEXT_INACTIVE: &str = "@sidebar_color_text_inactive";
pub const SIDEBAR_COLOR_SESSION: &str = "@sidebar_color_session";
pub const SIDEBAR_COLOR_PORT: &str = "@sidebar_color_port";
pub const SIDEBAR_COLOR_WAIT_REASON: &str = "@sidebar_color_wait_reason";
pub const SIDEBAR_COLOR_SELECTION: &str = "@sidebar_color_selection";
pub const SIDEBAR_COLOR_BRANCH: &str = "@sidebar_color_branch";
pub const SIDEBAR_COLOR_TASK_PROGRESS: &str = "@sidebar_color_task_progress";
pub const SIDEBAR_COLOR_SUBAGENT: &str = "@sidebar_color_subagent";
pub const SIDEBAR_COLOR_COMMIT_HASH: &str = "@sidebar_color_commit_hash";
pub const SIDEBAR_COLOR_DIFF_ADDED: &str = "@sidebar_color_diff_added";
pub const SIDEBAR_COLOR_DIFF_DELETED: &str = "@sidebar_color_diff_deleted";
pub const SIDEBAR_COLOR_FILE_CHANGE: &str = "@sidebar_color_file_change";
pub const SIDEBAR_COLOR_PR_LINK: &str = "@sidebar_color_pr_link";
pub const SIDEBAR_COLOR_SECTION_TITLE: &str = "@sidebar_color_section_title";
pub const SIDEBAR_COLOR_ACTIVITY_TIMESTAMP: &str = "@sidebar_color_activity_timestamp";
pub const SIDEBAR_COLOR_RESPONSE_ARROW: &str = "@sidebar_color_response_arrow";
pub const SIDEBAR_COLOR_QUOTA_HEALTHY: &str = "@sidebar_color_quota_healthy";
pub const SIDEBAR_COLOR_QUOTA_GOOD: &str = "@sidebar_color_quota_good";
pub const SIDEBAR_COLOR_QUOTA_WARN: &str = "@sidebar_color_quota_warn";
pub const SIDEBAR_COLOR_QUOTA_LOW: &str = "@sidebar_color_quota_low";
pub const SIDEBAR_COLOR_QUOTA_CRITICAL: &str = "@sidebar_color_quota_critical";
pub const SIDEBAR_COLOR_QUOTA_SPEND_TOKENS: &str = "@sidebar_color_quota_spend_tokens";
pub const SIDEBAR_COLOR_QUOTA_SPEND_CACHE: &str = "@sidebar_color_quota_spend_cache";
pub const SIDEBAR_COLOR_QUOTA_SPEND_OFF_PEAK: &str = "@sidebar_color_quota_spend_off_peak";
pub const SIDEBAR_COLOR_QUOTA_SPEND_PEAK: &str = "@sidebar_color_quota_spend_peak";

pub const SIDEBAR_ICON_ALL: &str = "@sidebar_icon_all";
pub const SIDEBAR_ICON_RUNNING: &str = "@sidebar_icon_running";
pub const SIDEBAR_ICON_BACKGROUND: &str = "@sidebar_icon_background";
pub const SIDEBAR_ICON_WAITING: &str = "@sidebar_icon_waiting";
pub const SIDEBAR_ICON_IDLE: &str = "@sidebar_icon_idle";
pub const SIDEBAR_ICON_READY: &str = "@sidebar_icon_ready";
pub const SIDEBAR_ICON_REVIEWING: &str = "@sidebar_icon_reviewing";
pub const SIDEBAR_ICON_ERROR: &str = "@sidebar_icon_error";
pub const SIDEBAR_ICON_UNKNOWN: &str = "@sidebar_icon_unknown";

pub fn get_option(name: &str) -> Option<String> {
    run_tmux(&["show", "-gv", name])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Fetch all global tmux options in a single subprocess call.
/// Returns a map of option name → value.
pub fn get_all_global_options() -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    if let Some(output) = run_tmux(&["show", "-g"]) {
        for line in output.lines() {
            // Format: "option-name value" or "@user_option value"
            if let Some((key, value)) = line.split_once(' ') {
                map.insert(key.to_string(), value.trim_matches('"').to_string());
            }
        }
    }
    map
}

pub fn set_pane_option(pane: &str, key: &str, value: &str) {
    #[cfg(test)]
    if test_mock::intercept_set(pane, key, value) {
        return;
    }
    let _ = run_tmux(&["set", "-t", pane, "-p", key, value]);
}

pub fn unset_pane_option(pane: &str, key: &str) {
    #[cfg(test)]
    if test_mock::intercept_unset(pane, key) {
        return;
    }
    let _ = run_tmux(&["set", "-t", pane, "-p", "-u", key]);
}

/// Remove agent workflow state with one tmux client. Notification stamps
/// still deduplicate repeated teardown hooks.
pub(crate) fn clear_agent_options(pane: &str) {
    #[cfg(test)]
    for &key in AGENT_STATE_KEYS {
        unset_pane_option(pane, key);
    }
    #[cfg(not(test))]
    {
        let mut args = Vec::with_capacity(AGENT_STATE_KEYS.len() * 8);
        for &key in AGENT_STATE_KEYS {
            if !args.is_empty() {
                args.push(";");
            }
            args.extend(["set-option", "-q", "-p", "-t", pane, "-u", key]);
        }
        let _ = run_tmux(&args);
    }
}

pub fn get_pane_option_value(pane: &str, key: &str) -> String {
    #[cfg(test)]
    if let Some(value) = test_mock::intercept_get(pane, key) {
        return value;
    }
    run_tmux(&["show", "-t", pane, "-pv", key])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Atomically mark an unread response as being reviewed. The status check
/// prevents a stale sidebar snapshot from restoring review state after a new
/// prompt has already moved the pane back to running.
pub fn mark_response_reviewing(pane: &str) -> bool {
    #[cfg(test)]
    {
        if get_pane_option_value(pane, PANE_WAIT_REASON) != super::types::WAIT_REASON_RESPONSE_READY
            || get_pane_option_value(pane, PANE_STATUS) != "waiting"
        {
            return false;
        }
        set_pane_option(
            pane,
            PANE_WAIT_REASON,
            super::types::WAIT_REASON_RESPONSE_REVIEWING,
        );
        true
    }

    #[cfg(not(test))]
    {
        let condition = format!(
            "#{{&&:#{{window_active}},#{{pane_active}},#{{==:#{{{PANE_WAIT_REASON}}},{}}},#{{==:#{{{PANE_STATUS}}},waiting}}}}",
            super::types::WAIT_REASON_RESPONSE_READY
        );
        let command = format!(
            "set-option -t {pane} -p {PANE_WAIT_REASON} {} ; \
             display-message -p transitioned",
            super::types::WAIT_REASON_RESPONSE_REVIEWING
        );
        run_tmux(&[
            "if-shell",
            "-F",
            "-t",
            pane,
            &condition,
            &command,
            "display-message -p skipped",
        ])
        .is_some_and(|out| out.trim() == "transitioned")
    }
}

/// Atomically park a reviewed response. Returns false when a hook changed the
/// pane after the sidebar snapshot was read.
pub fn park_reviewed_response(pane: &str, background: bool, changed_at: u64) -> bool {
    let status = if background { "background" } else { "idle" };

    #[cfg(test)]
    {
        if get_pane_option_value(pane, PANE_WAIT_REASON)
            != super::types::WAIT_REASON_RESPONSE_REVIEWING
            || get_pane_option_value(pane, PANE_STATUS) != "waiting"
            || background
                != [PANE_BG_CMD, PANE_SUBAGENTS, PANE_BACKGROUND_TASKS]
                    .iter()
                    .any(|key| {
                        let value = get_pane_option_value(pane, key);
                        !value.is_empty() && value != "[]"
                    })
        {
            return false;
        }
        unset_pane_option(pane, PANE_ATTENTION);
        unset_pane_option(pane, PANE_WAIT_REASON);
        set_pane_option(pane, PANE_STATUS, status);
        set_pane_option(pane, PANE_STATUS_CHANGED_AT, &changed_at.to_string());
        true
    }

    #[cfg(not(test))]
    {
        let live_background = format!(
            "#{{||:#{{||:#{{!=:#{{{PANE_BG_CMD}}},}},#{{!=:#{{{PANE_SUBAGENTS}}},}}}},#{{&&:#{{!=:#{{{PANE_BACKGROUND_TASKS}}},}},#{{!=:#{{{PANE_BACKGROUND_TASKS}}},[]}}}}}}"
        );
        let condition = format!(
            "#{{&&:#{{&&:#{{||:#{{!=:#{{window_active}},1}},#{{!=:#{{pane_active}},1}}}},#{{==:#{{{PANE_WAIT_REASON}}},{}}}}},#{{&&:#{{==:#{{{PANE_STATUS}}},waiting}},#{{==:{live_background},{}}}}}}}",
            super::types::WAIT_REASON_RESPONSE_REVIEWING,
            u8::from(background),
        );
        let command = format!(
            "set-option -t {pane} -p -u {PANE_ATTENTION} ; \
             set-option -t {pane} -p -u {PANE_WAIT_REASON} ; \
             set-option -t {pane} -p {PANE_STATUS} {status} ; \
             set-option -t {pane} -p {PANE_STATUS_CHANGED_AT} {changed_at} ; \
             display-message -p transitioned"
        );
        run_tmux(&[
            "if-shell",
            "-F",
            "-t",
            pane,
            &condition,
            &command,
            "display-message -p skipped",
        ])
        .is_some_and(|out| out.trim() == "transitioned")
    }
}

/// Per-thread in-memory tmux pane store used by tests. Activated by
/// installing a mock with [`test_mock::install`]. Without a mock, unit-test
/// tmux calls are inert so they cannot mutate the developer's live server.
/// The whole module is `cfg(test)` so it has zero cost in release builds.
#[cfg(test)]
pub mod test_mock {
    use std::cell::RefCell;
    use std::collections::HashMap;

    type Store = HashMap<(String, String), String>;

    thread_local! {
        static MOCK: RefCell<Option<Store>> = const { RefCell::new(None) };
    }

    /// Install a fresh mock store for the current thread. Returns a guard
    /// that uninstalls the mock on drop so concurrent tests don't leak
    /// state across each other.
    pub fn install() -> MockGuard {
        MOCK.with(|m| *m.borrow_mut() = Some(Store::new()));
        MockGuard
    }

    pub struct MockGuard;

    impl Drop for MockGuard {
        fn drop(&mut self) {
            MOCK.with(|m| *m.borrow_mut() = None);
        }
    }

    /// Pre-populate a pane option in the mock store. Call after `install`.
    pub fn set(pane: &str, key: &str, value: &str) {
        MOCK.with(|m| {
            if let Some(store) = m.borrow_mut().as_mut() {
                store.insert((pane.to_string(), key.to_string()), value.to_string());
            }
        });
    }

    /// Read a pane option from the mock store. Returns `None` if no mock
    /// is installed (so production code paths still hit real tmux).
    pub fn get(pane: &str, key: &str) -> Option<String> {
        MOCK.with(|m| {
            m.borrow().as_ref().map(|store| {
                store
                    .get(&(pane.to_string(), key.to_string()))
                    .cloned()
                    .unwrap_or_default()
            })
        })
    }

    /// Returns true if a key exists in the mock store. Useful for
    /// asserting that a teardown DID NOT remove a key.
    pub fn contains(pane: &str, key: &str) -> bool {
        MOCK.with(|m| {
            m.borrow()
                .as_ref()
                .is_some_and(|store| store.contains_key(&(pane.to_string(), key.to_string())))
        })
    }

    pub(super) fn intercept_set(pane: &str, key: &str, value: &str) -> bool {
        MOCK.with(|m| {
            if let Some(store) = m.borrow_mut().as_mut() {
                store.insert((pane.to_string(), key.to_string()), value.to_string());
                true
            } else {
                false
            }
        })
    }

    pub(super) fn intercept_unset(pane: &str, key: &str) -> bool {
        MOCK.with(|m| {
            if let Some(store) = m.borrow_mut().as_mut() {
                store.remove(&(pane.to_string(), key.to_string()));
                true
            } else {
                false
            }
        })
    }

    pub(super) fn intercept_get(pane: &str, key: &str) -> Option<String> {
        MOCK.with(|m| {
            m.borrow().as_ref().map(|store| {
                store
                    .get(&(pane.to_string(), key.to_string()))
                    .cloned()
                    .unwrap_or_default()
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::types::{WAIT_REASON_RESPONSE_READY, WAIT_REASON_RESPONSE_REVIEWING};

    #[test]
    fn mock_install_round_trips_pane_option() {
        let _guard = test_mock::install();
        set_pane_option("%1", PANE_STATUS, "running");
        assert_eq!(get_pane_option_value("%1", PANE_STATUS), "running");
        assert!(test_mock::contains("%1", PANE_STATUS));
        unset_pane_option("%1", PANE_STATUS);
        assert!(!test_mock::contains("%1", PANE_STATUS));
        // `get` on missing key returns empty string (mock semantics).
        assert!(get_pane_option_value("%1", PANE_STATUS).is_empty());
    }

    #[test]
    fn mock_helpers_get_and_contains_when_installed() {
        let _guard = test_mock::install();
        test_mock::set("%9", "@foo", "bar");
        assert_eq!(test_mock::get("%9", "@foo").as_deref(), Some("bar"));
        assert_eq!(test_mock::get("%9", "@missing").as_deref(), Some(""));
    }

    #[test]
    fn mock_guard_uninstalls_on_drop() {
        {
            let _guard = test_mock::install();
            test_mock::set("%7", "@x", "y");
            assert!(test_mock::contains("%7", "@x"));
        }
        // No mock installed now — `contains` returns false.
        assert!(!test_mock::contains("%7", "@x"));
    }

    #[test]
    fn response_transitions_reject_stale_running_state() {
        let _guard = test_mock::install();
        let pane = "%STALE";
        test_mock::set(pane, PANE_WAIT_REASON, WAIT_REASON_RESPONSE_READY);
        test_mock::set(pane, PANE_STATUS, "running");

        assert!(!mark_response_reviewing(pane));
        assert_eq!(
            test_mock::get(pane, PANE_WAIT_REASON).as_deref(),
            Some(WAIT_REASON_RESPONSE_READY)
        );

        test_mock::set(pane, PANE_WAIT_REASON, WAIT_REASON_RESPONSE_REVIEWING);
        assert!(!park_reviewed_response(pane, false, 42));
        assert_eq!(
            test_mock::get(pane, PANE_STATUS).as_deref(),
            Some("running")
        );
    }

    #[test]
    fn response_parking_rejects_changed_background_work() {
        let _guard = test_mock::install();
        let pane = "%STALE_BACKGROUND";
        test_mock::set(pane, PANE_WAIT_REASON, WAIT_REASON_RESPONSE_REVIEWING);
        test_mock::set(pane, PANE_STATUS, "waiting");

        // The final child ended after the sidebar fetched its pane snapshot.
        assert!(!park_reviewed_response(pane, true, 42));
        assert_eq!(
            test_mock::get(pane, PANE_STATUS).as_deref(),
            Some("waiting")
        );

        // New work can also start after a snapshot that looked idle.
        test_mock::set(pane, PANE_SUBAGENTS, "Explore:sub-1");
        assert!(!park_reviewed_response(pane, false, 42));
        assert_eq!(
            test_mock::get(pane, PANE_STATUS).as_deref(),
            Some("waiting")
        );

        assert!(park_reviewed_response(pane, true, 43));
        assert_eq!(
            test_mock::get(pane, PANE_STATUS).as_deref(),
            Some("background")
        );
    }
}

pub(crate) const AGENT_STATE_KEYS: &[&str] = &[
    PANE_CODEX_ROUTING,
    PANE_CODEX_CLIENT_PID,
    PANE_AGY_STATE,
    PANE_DSH_STATE,
    PANE_DSH_RESPONSE,
    PANE_AGENT,
    PANE_NAME,
    PANE_PROMPT,
    PANE_PROMPT_SOURCE,
    PANE_BG_CMD,
    PANE_BACKGROUND_TASKS,
    PANE_BACKGROUND_PERMISSION,
    PANE_STOPPED_SUBAGENTS,
    PANE_SUBAGENTS,
    PANE_CWD,
    PANE_PERMISSION_MODE,
    PANE_WORKTREE_NAME,
    PANE_WORKTREE_BRANCH,
    PANE_SESSION_ID,
    PANE_PENDING_SESSION_END,
    PANE_PENDING_WORKTREE_REMOVE,
    PANE_STARTED_AT,
    PANE_WAIT_REASON,
    PANE_ATTENTION,
    PANE_STATUS,
    PANE_STATUS_CHANGED_AT,
    PANE_TURN_ID,
    PANE_COMPLETED_TURN_ID,
];
