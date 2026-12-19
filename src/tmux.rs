mod commands;
mod options;
mod panes;
mod query;
mod types;

pub use commands::{
    display_message, kill_window, new_window, pane_session_name, run_tmux, run_tmux_capture,
    select_pane, send_command, set_window_option,
};
pub(crate) use options::{AGENT_STATE_KEYS, clear_agent_options};
pub use options::{
    BG_CMD_PLACEHOLDER, PANE_AGENT, PANE_AGY_STATE, PANE_ATTENTION, PANE_BACKGROUND_PERMISSION,
    PANE_BACKGROUND_TASKS, PANE_BG_CMD, PANE_CODEX_CLIENT_PID, PANE_CODEX_ROUTING,
    PANE_COMPLETED_TURN_ID, PANE_CWD, PANE_DSH_RESPONSE, PANE_DSH_STATE, PANE_NAME,
    PANE_NOTIFICATION_RUN_ID, PANE_OS_NOTIFY_PERMISSION_REQUIRED, PANE_OS_NOTIFY_TASK_COMPLETED,
    PANE_OS_NOTIFY_TASK_FAILED, PANE_PENDING_SESSION_END, PANE_PENDING_WORKTREE_REMOVE,
    PANE_PERMISSION_MODE, PANE_PROMPT, PANE_PROMPT_SOURCE, PANE_ROLE, PANE_SESSION_ID,
    PANE_STARTED_AT, PANE_STATUS, PANE_STATUS_CHANGED_AT, PANE_STOPPED_SUBAGENTS, PANE_SUBAGENTS,
    PANE_TURN_ID, PANE_WAIT_REASON, PANE_WORKTREE_BRANCH, PANE_WORKTREE_NAME, SIDEBAR_BAND,
    SIDEBAR_BOTTOM_HEIGHT, SIDEBAR_COLOR_ACCENT, SIDEBAR_COLOR_ACTIVITY_TIMESTAMP,
    SIDEBAR_COLOR_AGENT_CLAUDE, SIDEBAR_COLOR_AGENT_CODEX, SIDEBAR_COLOR_AGENT_DEEPSEEK,
    SIDEBAR_COLOR_AGENT_KIMI, SIDEBAR_COLOR_AGENT_OPENCODE, SIDEBAR_COLOR_ALL,
    SIDEBAR_COLOR_BACKGROUND, SIDEBAR_COLOR_BORDER, SIDEBAR_COLOR_BRANCH,
    SIDEBAR_COLOR_COMMIT_HASH, SIDEBAR_COLOR_DIFF_ADDED, SIDEBAR_COLOR_DIFF_DELETED,
    SIDEBAR_COLOR_ERROR, SIDEBAR_COLOR_FILE_CHANGE, SIDEBAR_COLOR_FILTER_INACTIVE,
    SIDEBAR_COLOR_IDLE, SIDEBAR_COLOR_PET_BODY, SIDEBAR_COLOR_PET_EYE, SIDEBAR_COLOR_PORT,
    SIDEBAR_COLOR_PR_LINK, SIDEBAR_COLOR_QUOTA_CRITICAL, SIDEBAR_COLOR_QUOTA_GOOD,
    SIDEBAR_COLOR_QUOTA_HEALTHY, SIDEBAR_COLOR_QUOTA_LOW, SIDEBAR_COLOR_QUOTA_SPEND_CACHE,
    SIDEBAR_COLOR_QUOTA_SPEND_OFF_PEAK, SIDEBAR_COLOR_QUOTA_SPEND_PEAK,
    SIDEBAR_COLOR_QUOTA_SPEND_TOKENS, SIDEBAR_COLOR_QUOTA_WARN, SIDEBAR_COLOR_RESPONSE_ARROW,
    SIDEBAR_COLOR_RUNNING, SIDEBAR_COLOR_SECTION_TITLE, SIDEBAR_COLOR_SELECTION,
    SIDEBAR_COLOR_SESSION, SIDEBAR_COLOR_SUBAGENT, SIDEBAR_COLOR_TASK_PROGRESS,
    SIDEBAR_COLOR_TEXT_ACTIVE, SIDEBAR_COLOR_TEXT_INACTIVE, SIDEBAR_COLOR_TEXT_MUTED,
    SIDEBAR_COLOR_WAIT_REASON, SIDEBAR_COLOR_WAITING, SIDEBAR_CURSOR, SIDEBAR_ENABLED,
    SIDEBAR_FILTER, SIDEBAR_HOOK_CHECK_AGENTS, SIDEBAR_ICON_ALL, SIDEBAR_ICON_BACKGROUND,
    SIDEBAR_ICON_ERROR, SIDEBAR_ICON_IDLE, SIDEBAR_ICON_READY, SIDEBAR_ICON_REVIEWING,
    SIDEBAR_ICON_RUNNING, SIDEBAR_ICON_UNKNOWN, SIDEBAR_ICON_WAITING, SIDEBAR_IDLE_COLLAPSED,
    SIDEBAR_NOTIFICATIONS, SIDEBAR_NOTIFICATIONS_EVENTS, SIDEBAR_OWNER, SIDEBAR_PET, SIDEBAR_PID,
    SIDEBAR_POSITION, SIDEBAR_QUOTA, SIDEBAR_QUOTA_KIMI, SIDEBAR_REFRESH_MODE, SIDEBAR_REPO_FILTER,
    SIDEBAR_RETURN_PANE, SIDEBAR_SAVED_LAYOUT, SIDEBAR_SAVED_ZOOM, SIDEBAR_WIDTH,
    get_all_global_options, get_option, get_pane_option_value, mark_response_reviewing,
    park_reviewed_response, set_pane_option, unset_pane_option,
};
pub use panes::{find_active_pane, focused_pane_path, get_pane_path, get_sidebar_pane_info};
pub use query::query_sessions;
pub(crate) use query::split_tmux_fields;
pub(crate) use query::{InventoryQuery, SidebarFocus, query_inventory};
pub use types::{
    AgentType, CLAUDE_AGENT, CODEX_AGENT, KIMI_AGENT, OPENCODE_AGENT, PaneInfo, PaneStatus,
    PermissionMode, SessionInfo, WAIT_REASON_RESPONSE_READY, WAIT_REASON_RESPONSE_REVIEWING,
    WindowInfo, WorktreeMetadata, is_actionable_wait_reason,
};

#[cfg(test)]
pub use options::test_mock;

#[cfg(test)]
pub(crate) fn test_pane(id: &str) -> PaneInfo {
    PaneInfo {
        pane_id: id.into(),
        pane_active: false,
        status: PaneStatus::Running,
        attention: false,
        agent: AgentType::Claude,
        path: "/tmp".into(),
        current_command: String::new(),
        prompt: String::new(),
        prompt_is_response: false,
        started_at: None,
        status_changed_at: None,
        wait_reason: String::new(),
        permission_mode: PermissionMode::Default,
        subagents: vec![],
        pane_pid: None,
        worktree: WorktreeMetadata::default(),
        session_id: None,
        session_name: String::new(),
        sidebar_spawned: false,
        bg_shell_cmd: None,
        background_tasks: vec![],
    }
}
