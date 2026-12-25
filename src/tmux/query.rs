use std::collections::HashSet;
use std::path::Path;

use crate::process::ProcessSnapshot;

use super::commands::run_tmux;
use super::options::{
    PANE_AGENT, PANE_ATTENTION, PANE_BACKGROUND_TASKS, PANE_BG_CMD, PANE_COMPLETED_TURN_ID,
    PANE_CWD, PANE_NAME, PANE_PERMISSION_MODE, PANE_PROMPT, PANE_PROMPT_SOURCE, PANE_ROLE,
    PANE_SESSION_ID, PANE_STARTED_AT, PANE_STATUS, PANE_STATUS_CHANGED_AT, PANE_SUBAGENTS,
    PANE_TURN_ID, PANE_WAIT_REASON, PANE_WORKTREE_BRANCH, PANE_WORKTREE_NAME, clear_agent_options,
};
use super::types::{
    AgentType, PaneInfo, PaneStatus, PermissionMode, SessionInfo, WindowInfo, WorktreeMetadata,
};
use crate::worktree::SPAWNED_OPTION;

// Field indices in `tmux list-panes -F` output. Keep in lock-step with
// the `pane_format()` field list. When adding a new field, update both
// this module and the format string together.
mod session_line_field {
    pub const SESSION_NAME: usize = 0;
    pub const WINDOW_ID: usize = 1;
    pub const WINDOW_NAME: usize = 3;
    pub const WINDOW_ACTIVE: usize = 4;
    pub const AUTOMATIC_RENAME: usize = 5;
    /// Index where the per-pane field suffix consumed by `parse_pane_line` begins.
    pub const PANE_LINE_OFFSET: usize = 6;
    /// Minimum number of fields a valid `pane_format()` line must contain.
    pub const MIN_FIELDS: usize = 28;
}

// Indices into the pane-line suffix that `parse_pane_line` operates on.
// Each value = (absolute index in the full format string) - 6, because
// `build_session_hierarchy` strips the leading 6 window-level fields
// before joining the remainder back into `pane_line`.
pub(super) mod pane_line_field {
    pub const PANE_ACTIVE: usize = 0; // absolute 6
    pub const PANE_STATUS: usize = 1; // absolute 7  (@pane_status)
    pub const PANE_ATTENTION: usize = 2; // absolute 8  (@pane_attention)
    pub const NAME: usize = 4; // absolute 10 (@pane_name)
    pub const AGENT: usize = 3; // absolute 9  (@pane_agent)
    pub const PANE_CURRENT_PATH: usize = 5; // absolute 11 (pane_current_path)
    pub const PANE_CURRENT_COMMAND: usize = 6; // absolute 12
    pub const PANE_ROLE: usize = 7; // absolute 13 (@pane_role)
    pub const PANE_ID: usize = 8; // absolute 14
    pub const PROMPT: usize = 9; // absolute 15 (@pane_prompt)
    pub const PROMPT_SOURCE: usize = 10; // absolute 16 (@pane_prompt_source)
    pub const STARTED_AT: usize = 11; // absolute 17 (@pane_started_at)
    pub const WAIT_REASON: usize = 12; // absolute 18 (@pane_wait_reason)
    pub const PANE_PID: usize = 13; // absolute 19
    pub const SUBAGENTS: usize = 14; // absolute 20 (@pane_subagents)
    pub const PANE_CWD: usize = 15; // absolute 21 (@pane_cwd)
    pub const PERMISSION_MODE: usize = 16; // absolute 22 (@pane_permission_mode)
    pub const WORKTREE_NAME: usize = 17; // absolute 23 (@pane_worktree_name)
    pub const WORKTREE_BRANCH: usize = 18; // absolute 24 (@pane_worktree_branch)
    pub const SESSION_ID: usize = 19; // absolute 25 (@pane_session_id)
    pub const SIDEBAR_SPAWNED: usize = 20; // absolute 26 (@agent-sidebar-spawned)
    pub const BG_CMD: usize = 21; // absolute 27 (@pane_bg_cmd)
    pub const TITLE: usize = 23;
    pub const CODEX_ROUTING: usize = 24;
    pub const CODEX_CLIENT_PID: usize = 25;
    pub const TURN_ID: usize = 26;
    pub const COMPLETED_TURN_ID: usize = 27;
    pub const BACKGROUND_TASKS: usize = 28;
    pub const DSH_STATE: usize = 29;
    #[cfg(target_os = "macos")]
    pub const AGY_STATE: usize = 30;
    pub const STATUS_CHANGED_AT: usize = 22; // absolute 28 (@pane_status_changed_at)
    /// Minimum number of fields the pane-line suffix must contain.
    /// Equals `session_line_field::MIN_FIELDS - PANE_LINE_OFFSET`.
    pub const MIN_FIELDS: usize = 22;
}

/// Build the tmux `list-panes -F` format used by [`query_sessions`].
/// Every field is quoted with `#{q:...}` so embedded pipes in user content
/// survive the split.
fn pane_format() -> String {
    [
        q("session_name"),
        q("window_id"),
        q("window_index"),
        q("window_name"),
        q("window_active"),
        q("automatic-rename"),
        q("pane_active"),
        q(PANE_STATUS),
        q(PANE_ATTENTION),
        q(PANE_AGENT),
        q(PANE_NAME),
        q("pane_current_path"),
        q("pane_current_command"),
        q(PANE_ROLE),
        q("pane_id"),
        q(PANE_PROMPT),
        q(PANE_PROMPT_SOURCE),
        q(PANE_STARTED_AT),
        q(PANE_WAIT_REASON),
        q("pane_pid"),
        q(PANE_SUBAGENTS),
        q(PANE_CWD),
        q(PANE_PERMISSION_MODE),
        q(PANE_WORKTREE_NAME),
        q(PANE_WORKTREE_BRANCH),
        q(PANE_SESSION_ID),
        q(SPAWNED_OPTION),
        q(PANE_BG_CMD),
        q(PANE_STATUS_CHANGED_AT),
        q("pane_title"),
        q(super::PANE_CODEX_ROUTING),
        q(super::PANE_CODEX_CLIENT_PID),
        q(PANE_TURN_ID),
        q(PANE_COMPLETED_TURN_ID),
        q(PANE_BACKGROUND_TASKS),
        q(super::PANE_DSH_STATE),
        q(super::PANE_AGY_STATE),
    ]
    .join("|")
}

fn q(field: &str) -> String {
    format!("#{{q:{field}}}")
}

type SessionMap = indexmap::IndexMap<String, indexmap::IndexMap<String, WindowInfo>>;

#[derive(Debug, Clone, PartialEq)]
struct StaleCodexBinding {
    pane: String,
    pid: String,
    session: String,
    turn: String,
    completed: String,
    client: String,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct CodexTitleObservation {
    pub(crate) daemon_client: bool,
    pub(crate) unavailable: bool,
}

fn codex_title_unavailable(
    rows: impl Iterator<Item = impl AsRef<[String]>>,
    processes: Option<&ProcessSnapshot>,
) -> CodexTitleObservation {
    let Some(processes) = processes else {
        return CodexTitleObservation::default();
    };
    let mut observed = CodexTitleObservation::default();
    for parts in rows {
        let fields = parts
            .as_ref()
            .get(session_line_field::PANE_LINE_OFFSET..)
            .unwrap_or_default();
        let Some(pid) = fields
            .get(pane_line_field::PANE_PID)
            .and_then(|pid| pid.parse().ok())
        else {
            continue;
        };
        let needs_daemon = crate::adapter::codex::identity::interactive_clients(processes, pid)
            .into_iter()
            .any(|client| {
                crate::adapter::codex::identity::client_requires_daemon(processes, client)
            });
        if needs_daemon {
            observed.daemon_client = true;
            observed.unavailable |= fields.get(pane_line_field::TITLE).is_none_or(|title| {
                crate::adapter::codex::identity::title_identity(title).is_none()
            });
        }
    }
    observed
}

fn binding_valid(fields: &[String], processes: Option<&ProcessSnapshot>) -> bool {
    let Some(pid) = fields
        .get(pane_line_field::PANE_PID)
        .and_then(|pid| pid.parse().ok())
    else {
        return false;
    };
    let Some(client) = fields
        .get(pane_line_field::CODEX_CLIENT_PID)
        .and_then(|pid| pid.parse::<u32>().ok())
    else {
        return false;
    };
    let Some(title) = fields.get(pane_line_field::TITLE) else {
        return false;
    };
    let Some(session) = fields.get(pane_line_field::SESSION_ID) else {
        return false;
    };
    crate::adapter::codex::identity::title_matches_session(title, session)
        && processes.is_some_and(|snapshot| {
            crate::adapter::codex::identity::interactive_clients(snapshot, pid) == vec![client]
        })
}

/// The new title check is pure. Only explicitly routed projections participate.
fn reject_stale_codex_bindings(
    output: &str,
    processes: Option<&ProcessSnapshot>,
) -> (String, Vec<StaleCodexBinding>) {
    let mut kept = Vec::new();
    let mut stale = Vec::new();
    for line in output.lines() {
        let parts = split_tmux_fields(line, '|');
        if keep_binding(&parts, processes, &mut stale) {
            kept.push(line);
        }
    }
    (kept.join("\n"), stale)
}

fn keep_binding(
    parts: &[String],
    processes: Option<&ProcessSnapshot>,
    stale: &mut Vec<StaleCodexBinding>,
) -> bool {
    let fields = parts
        .get(session_line_field::PANE_LINE_OFFSET..)
        .unwrap_or_default();
    if fields
        .get(pane_line_field::AGENT)
        .is_some_and(|agent| agent == "codex")
        && fields
            .get(pane_line_field::CODEX_ROUTING)
            .is_some_and(|mode| mode == "title-v1")
        && !binding_valid(fields, processes)
    {
        if fields.len() > pane_line_field::COMPLETED_TURN_ID && processes.is_some() {
            stale.push(StaleCodexBinding {
                pane: fields[pane_line_field::PANE_ID].clone(),
                pid: fields[pane_line_field::PANE_PID].clone(),
                session: fields[pane_line_field::SESSION_ID].clone(),
                turn: fields[pane_line_field::TURN_ID].clone(),
                completed: fields[pane_line_field::COMPLETED_TURN_ID].clone(),
                client: fields[pane_line_field::CODEX_CLIENT_PID].clone(),
            });
        }
        false
    } else {
        true
    }
}

fn cleanup_stale_codex_binding(candidate: &StaleCodexBinding) {
    use std::process::Command;
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_millis(150);
    let Ok(_lock) = crate::pane_lock::PaneHookLock::acquire(
        &candidate.pane,
        Some(Instant::now() + Duration::from_millis(10)),
    ) else {
        return;
    };
    let Some(socket) = crate::pane_lock::socket_path(std::env::var("TMUX").ok().as_deref()) else {
        return;
    };
    let format = pane_format();
    // cfg(test) command shim must stay inert; cleanup tests exercise the pure guard.
    #[cfg(test)]
    let output = {
        let _ = (&socket, &format, deadline);
        None::<String>
    };
    #[cfg(not(test))]
    let output = crate::bounded_command::output(
        Command::new("tmux").arg("-S").arg(&socket).args([
            "display-message",
            "-p",
            "-t",
            &candidate.pane,
            &format,
        ]),
        deadline,
    )
    .ok();
    let Some(output) = output else {
        return;
    };
    let parts = split_tmux_fields(output.trim_end(), '|');
    let Some(fields) = parts.get(session_line_field::PANE_LINE_OFFSET..) else {
        return;
    };
    if !cleanup_context_unchanged(candidate, fields) {
        return;
    }
    let Ok(ps) = crate::bounded_command::output(
        Command::new("ps").args(["-ww", "-eo", "pid=,ppid=,comm=,args="]),
        deadline,
    ) else {
        return;
    };
    let snapshot = ProcessSnapshot::from_ps_output(&ps);
    if !binding_valid(fields, Some(&snapshot)) {
        clear_agent_pane_state(&candidate.pane);
    }
}

fn cleanup_context_unchanged(candidate: &StaleCodexBinding, fields: &[String]) -> bool {
    fields.len() > pane_line_field::COMPLETED_TURN_ID
        && fields[pane_line_field::PANE_ID] == candidate.pane
        && fields[pane_line_field::PANE_PID] == candidate.pid
        && fields[pane_line_field::SESSION_ID] == candidate.session
        && fields[pane_line_field::TURN_ID] == candidate.turn
        && fields[pane_line_field::COMPLETED_TURN_ID] == candidate.completed
        && fields[pane_line_field::CODEX_CLIENT_PID] == candidate.client
        && fields[pane_line_field::CODEX_ROUTING] == "title-v1"
        && fields[pane_line_field::AGENT] == "codex"
}

/// Query all sessions, windows, and panes in a single `tmux list-panes -a` call
/// (plus one optional `ps` call for process-backed agent checks), instead of
/// N+1 subprocess invocations.
pub fn query_sessions() -> Vec<SessionInfo> {
    query_inventory(InventoryQuery::Legacy)
        .map(|inventory| inventory.sessions)
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
pub(crate) enum InventoryQuery<'a> {
    Legacy,
    Snapshot,
    Focus(&'a str),
}

#[derive(Debug, PartialEq)]
pub(crate) struct SidebarFocus {
    pub(crate) sidebar_focused: bool,
    pub(crate) window_active: bool,
    pub(crate) active_pane: Option<(String, String)>,
}

impl SidebarFocus {
    pub(crate) fn probe(sidebar: &str) -> Self {
        let (sidebar_focused, window_active, _, _) = super::get_sidebar_pane_info(sidebar);
        Self {
            sidebar_focused,
            window_active,
            active_pane: None,
        }
    }

    // Use raw rows before agent filtering and PID deduplication. Linked
    // windows can have multiple session-relative window_active values.
    fn from_rows(rows: &[Vec<String>], sidebar: &str) -> Option<Self> {
        use session_line_field::{PANE_LINE_OFFSET as OFFSET, WINDOW_ACTIVE, WINDOW_ID};
        const ID: usize = OFFSET + pane_line_field::PANE_ID;
        const ACTIVE: usize = OFFSET + pane_line_field::PANE_ACTIVE;
        if sidebar.is_empty()
            || rows
                .iter()
                .any(|row| row.len() < session_line_field::MIN_FIELDS)
        {
            return None;
        }
        let mut matches = rows.iter().filter(|row| row[ID] == sidebar);
        let target = matches.next()?;
        if matches.next().is_some() || target[WINDOW_ID].is_empty() {
            return None;
        }
        let window_active = match target[WINDOW_ACTIVE].as_str() {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        let mut active = None;
        for row in rows
            .iter()
            .filter(|row| row[WINDOW_ID] == target[WINDOW_ID])
        {
            if row[WINDOW_ACTIVE] != target[WINDOW_ACTIVE] {
                return None;
            }
            // A process scan can outlast a focus change. Probe again before updating replies.
            if matches!(
                row[OFFSET + pane_line_field::WAIT_REASON].as_str(),
                super::types::WAIT_REASON_RESPONSE_READY
                    | super::types::WAIT_REASON_RESPONSE_REVIEWING
            ) {
                return None;
            }
            match row[ACTIVE].as_str() {
                "0" => (),
                "1" if active.is_none() => active = Some(row),
                _ => return None,
            }
        }
        let active = active?;
        let sidebar_focused = active[ID] == sidebar;
        let active_pane = if window_active && !sidebar_focused {
            let path = &active[OFFSET + pane_line_field::PANE_CURRENT_PATH];
            if active[ID].is_empty() || path.is_empty() {
                return None;
            }
            Some((active[ID].clone(), path.clone()))
        } else {
            None
        };
        Some(Self {
            sidebar_focused,
            window_active,
            active_pane,
        })
    }
}

pub(crate) struct PaneInventory {
    pub(crate) focus: Option<SidebarFocus>,
    pub(crate) sessions: Vec<SessionInfo>,
    pub(crate) processes: Option<ProcessSnapshot>,
    pub(crate) titles: CodexTitleObservation,
}

pub(crate) fn query_inventory(query: InventoryQuery<'_>) -> Option<PaneInventory> {
    let output = run_tmux(&["list-panes", "-a", "-F", &pane_format()])?;
    let processes = ProcessSnapshot::scan();
    let (sessions, titles, focus) = project_inventory(
        &output,
        processes.as_ref(),
        query,
        cleanup_stale_codex_binding,
    );
    Some(PaneInventory {
        focus,
        sessions,
        processes,
        titles,
    })
}

fn decode_rows(output: &str) -> impl Iterator<Item = Vec<String>> {
    output.lines().map(|line| split_tmux_fields(line, '|'))
}

fn project_inventory(
    output: &str,
    processes: Option<&ProcessSnapshot>,
    query: InventoryQuery<'_>,
    cleanup: impl FnMut(&StaleCodexBinding),
) -> (
    Vec<SessionInfo>,
    CodexTitleObservation,
    Option<SidebarFocus>,
) {
    if matches!(query, InventoryQuery::Legacy) {
        let titles = codex_title_unavailable(decode_rows(output), processes);
        let (kept, stale) = reject_stale_codex_bindings(output, processes);
        stale.iter().for_each(cleanup);
        return (
            finalize_sessions(build_session_hierarchy(decode_rows(&kept), processes)),
            titles,
            None,
        );
    }

    // Observe even unregistered clients. Reject routed bindings before PID
    // deduplication, and finish their guarded cleanup before pane parsing.
    let mut rows: Vec<_> = decode_rows(output).collect();
    let focus = match query {
        InventoryQuery::Focus(sidebar) => SidebarFocus::from_rows(&rows, sidebar),
        _ => None,
    };
    let titles = codex_title_unavailable(rows.iter(), processes);
    let mut stale = Vec::new();
    rows.retain(|row| keep_binding(row, processes, &mut stale));
    stale.iter().for_each(cleanup);
    (
        finalize_sessions(build_session_hierarchy(rows.into_iter(), processes)),
        titles,
        focus,
    )
}

/// Build the indexed session → window → pane hierarchy in tmux order.
fn build_session_hierarchy(
    rows: impl Iterator<Item = Vec<String>>,
    process_snapshot: Option<&ProcessSnapshot>,
) -> SessionMap {
    let mut sessions_map: SessionMap = indexmap::IndexMap::new();
    let mut seen_pids: HashSet<u32> = HashSet::new();

    for parts in rows {
        if parts.len() < session_line_field::MIN_FIELDS {
            continue;
        }

        let session_name = parts[session_line_field::SESSION_NAME].as_str();
        let window_id = parts[session_line_field::WINDOW_ID].as_str();
        // Pass the unescaped pane fields directly instead of re-joining
        // with `|` and re-splitting, which would turn any literal pipe
        // inside a pane field (cwd, prompt, branch) back into a field
        // separator and shift every downstream index.
        let pane_fields = &parts[session_line_field::PANE_LINE_OFFSET..];

        // Deduplicate panes shared across grouped sessions:
        // same pane_pid may appear in multiple sessions, keep only
        // the first occurrence. pane_pid is at index 13 in pane_fields.
        if let Some(pid_str) = pane_fields.get(pane_line_field::PANE_PID)
            && let Ok(pid) = pid_str.parse::<u32>()
            && pid != 0
            && !seen_pids.insert(pid)
        {
            continue;
        }

        let sessions_entry = sessions_map.entry(session_name.to_string()).or_default();

        let window = sessions_entry
            .entry(window_id.to_string())
            .or_insert_with(|| WindowInfo {
                window_id: window_id.to_string(),
                window_name: parts[session_line_field::WINDOW_NAME].to_string(),
                window_active: parts[session_line_field::WINDOW_ACTIVE] == "1",
                auto_rename: parts[session_line_field::AUTOMATIC_RENAME] == "1",
                panes: Vec::new(),
            });

        if let Some(pane) = parse_pane_fields_with_processes(pane_fields, process_snapshot) {
            window.panes.push(pane);
        }
    }

    sessions_map
}

/// Flatten the session→window hierarchy into a `Vec<SessionInfo>`, dropping
/// any windows whose `parse_pane_line` filtering left them empty, and any
/// sessions whose windows are all empty as a result.
fn finalize_sessions(sessions_map: SessionMap) -> Vec<SessionInfo> {
    let mut sessions = Vec::new();
    for (session_name, windows) in sessions_map {
        let windows: Vec<WindowInfo> = windows
            .into_values()
            .filter(|w| !w.panes.is_empty())
            .collect();
        if !windows.is_empty() {
            sessions.push(SessionInfo {
                session_name,
                windows,
            });
        }
    }
    sessions
}

/// Parse a single pane line from `tmux list-panes -F`.
/// Returns None if the line has too few fields, is a sidebar, or has no agent.
/// Thin wrapper used by the unit tests, which still construct a raw
/// `|`-joined fixture line. Production callers go through
/// `parse_pane_fields_with_processes` directly to avoid re-joining and re-splitting
/// fields that may themselves contain literal `|` characters (cwd,
/// prompt, branch) — see `build_session_hierarchy`.
#[cfg(test)]
pub(crate) fn parse_pane_line(line: &str) -> Option<PaneInfo> {
    let parts = split_tmux_fields(line, '|');
    parse_pane_fields_with_processes(&parts, None)
}

fn parse_pane_fields_with_processes(
    parts: &[String],
    process_snapshot: Option<&ProcessSnapshot>,
) -> Option<PaneInfo> {
    if parts.len() < pane_line_field::MIN_FIELDS {
        return None;
    }

    if matches!(
        parts[pane_line_field::PANE_ROLE].as_str(),
        "sidebar" | "sidebar-slot"
    ) {
        return None;
    }

    let agent = AgentType::from_label(&parts[pane_line_field::AGENT])?;
    let current_command = parts[pane_line_field::PANE_CURRENT_COMMAND].as_str();
    let pane_pid: Option<u32> = parts[pane_line_field::PANE_PID].parse().ok();

    // Codex / OpenCode panes can leave stale tmux metadata behind after the
    // agent exits and the pane falls back to the user's shell. Neither
    // agent exposes a reliable "process exit" hook (Codex has no such
    // hook, OpenCode runs under Bun where `process.on("exit")` does not
    // fire our handlers), so the Rust polling side must own teardown:
    // wipe pane options + activity log the first poll after the agent
    // is gone. Subsequent polls short-circuit at the `AgentType::from_label`
    // check above once `@pane_agent` has been cleared. Claude and Kimi are
    // excluded because their SessionEnd hook drives cleanup instead.
    if matches!(agent, AgentType::Codex | AgentType::OpenCode) && is_shell_command(current_command)
    {
        // Hide unverified rows without deleting state if the process scan
        // failed or did not observe the pane's root process.
        let pid = pane_pid?;
        let processes = process_snapshot?;
        processes.info_by_pid.get(&pid)?;
        if !processes.tree_has_agent(&[pid], &agent) {
            clear_agent_pane_state(&parts[pane_line_field::PANE_ID]);
            return None;
        }
    }

    #[cfg(target_os = "macos")]
    if agent == AgentType::Agy {
        let pane = &parts[pane_line_field::PANE_ID];
        let raw = parts.get(pane_line_field::AGY_STATE)?;
        let owner_alive = || crate::adapter::agy::owner_alive(raw, pane_pid);
        if !owner_alive() {
            if let Ok(_guard) =
                crate::pane_lock::PaneHookLock::acquire(pane, Some(std::time::Instant::now()))
                && super::get_pane_option_value(pane, super::PANE_AGY_STATE) == *raw
                && super::get_pane_option_value(pane, PANE_AGENT) == "agy"
                && !owner_alive()
            {
                clear_agent_pane_state(pane);
            }
            return None;
        }
    }

    if agent == AgentType::Dsh
        && let Some(processes) = process_snapshot
    {
        let pid = pane_pid?;
        processes.info_by_pid.get(&pid)?;
        let raw = parts
            .get(pane_line_field::DSH_STATE)
            .map(String::as_str)
            .unwrap_or("");
        let valid = crate::adapter::dsh::Snapshot::parse(raw.as_bytes())
            .is_some_and(|s| s.owner_alive(processes, pid));
        if !valid {
            let pane = &parts[pane_line_field::PANE_ID];
            if let Ok(_lock) =
                crate::pane_lock::PaneHookLock::acquire(pane, Some(std::time::Instant::now()))
                && super::get_pane_option_value(pane, super::PANE_DSH_STATE) == raw
                && super::get_pane_option_value(pane, PANE_AGENT) == "dsh"
            {
                clear_agent_pane_state(pane);
            }
            return None;
        }
    }

    // Prefer @pane_cwd (set by hook from agent's cwd) over pane_current_path
    let pane_cwd = &parts[pane_line_field::PANE_CWD];
    let path = if !pane_cwd.is_empty() {
        pane_cwd.to_string()
    } else {
        parts[pane_line_field::PANE_CURRENT_PATH].to_string()
    };

    // Claude supplies the mode in hooks. Codex exposes it in process arguments.
    // Kimi drops its CLI flags after startup, so it keeps the default.
    let permission_mode = match (&agent, pane_pid, process_snapshot) {
        (AgentType::Claude, _, _) => {
            PermissionMode::from_label(&parts[pane_line_field::PERMISSION_MODE])
        }
        (AgentType::Codex, Some(pid), Some(snapshot)) => probe_codex_permission_mode(pid, snapshot),
        _ => PermissionMode::Default,
    };

    let prompt_source = &parts[pane_line_field::PROMPT_SOURCE];
    let prompt_is_response = prompt_source == "response";

    // Sanitize prompt: replace pipes/newlines, filter system-injected messages, truncate
    let prompt = sanitize_prompt(&parts[pane_line_field::PROMPT]);

    let session_id = if parts[pane_line_field::SESSION_ID].is_empty() {
        None
    } else {
        Some(parts[pane_line_field::SESSION_ID].to_string())
    };

    Some(PaneInfo {
        pane_active: parts[pane_line_field::PANE_ACTIVE] == "1",
        status: PaneStatus::from_label(&parts[pane_line_field::PANE_STATUS]),
        attention: !parts[pane_line_field::PANE_ATTENTION].is_empty(),
        session_name: if matches!(agent, AgentType::OpenCode | AgentType::Dsh | AgentType::Agy)
            && session_id.is_some()
        {
            crate::session::clean_title(&parts[pane_line_field::NAME]).unwrap_or_default()
        } else {
            String::new()
        },
        agent,
        path,
        current_command: parts[pane_line_field::PANE_CURRENT_COMMAND].to_string(),
        pane_id: parts[pane_line_field::PANE_ID].to_string(),
        prompt,
        prompt_is_response,
        started_at: parts[pane_line_field::STARTED_AT].parse().ok(),
        status_changed_at: parts
            .get(pane_line_field::STATUS_CHANGED_AT)
            .and_then(|value| value.parse().ok()),
        wait_reason: parts[pane_line_field::WAIT_REASON].to_string(),
        permission_mode,
        subagents: parse_subagents(&parts[pane_line_field::SUBAGENTS]),
        background_tasks: parts
            .get(pane_line_field::BACKGROUND_TASKS)
            .and_then(|value| crate::event::BackgroundTask::decode_list(value))
            .unwrap_or_default(),
        pane_pid,
        worktree: WorktreeMetadata {
            name: parts[pane_line_field::WORKTREE_NAME].to_string(),
            branch: parts[pane_line_field::WORKTREE_BRANCH].to_string(),
        },
        session_id,
        sidebar_spawned: parts[pane_line_field::SIDEBAR_SPAWNED] == "1",
        bg_shell_cmd: {
            let raw = &parts[pane_line_field::BG_CMD];
            if raw.is_empty() {
                None
            } else {
                Some(raw.to_string())
            }
        },
    })
}

/// Wipe all agent-tracked tmux pane options and the activity log file for
/// `pane_id`. Triggered by `parse_pane_fields` when it detects a Codex or
/// OpenCode pane that has dropped back to the user's shell, since neither
/// CLI fires a reliable process-exit hook. Claude panes are never routed
/// here because Claude has its own SessionEnd hook.
fn clear_agent_pane_state(pane_id: &str) {
    clear_agent_options(pane_id);
    let log_path = crate::activity::log_file_path(pane_id);
    let _ = std::fs::remove_file(log_path);
}

fn is_shell_command(command: &str) -> bool {
    const SHELL_COMMANDS: &[&str] = &[
        "ash",
        "bash",
        "csh",
        "dash",
        "elvish",
        "fish",
        "ksh",
        "mksh",
        "nu",
        "oksh",
        "pdksh",
        "posh",
        "powershell",
        "powershell.exe",
        "pwsh",
        "sh",
        "tcsh",
        "xonsh",
        "zsh",
    ];

    let Some(token) = command.split_whitespace().next() else {
        return false;
    };
    let executable = Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(token)
        .to_ascii_lowercase();

    SHELL_COMMANDS.contains(&executable.as_str())
}

/// Detect Codex permission mode from process args (--full-auto, --yolo, etc.)
fn detect_codex_permission_mode(args: &str) -> PermissionMode {
    if args.contains("dangerously-bypass-approvals-and-sandbox") || args.contains("--yolo") {
        return PermissionMode::BypassPermissions;
    }
    if args.contains("--full-auto") {
        return PermissionMode::Auto;
    }
    PermissionMode::Default
}

fn probe_codex_permission_mode(
    pane_pid: u32,
    process_snapshot: &ProcessSnapshot,
) -> PermissionMode {
    process_snapshot
        .descendants(&[pane_pid])
        .into_iter()
        .filter_map(|pid| process_snapshot.info_by_pid.get(&pid))
        .filter(|info| crate::process::process_matches_agent(info, "codex"))
        .map(|info| detect_codex_permission_mode(&info.args))
        .find(|mode| *mode != PermissionMode::Default)
        .unwrap_or(PermissionMode::Default)
}

/// Sanitize prompt text from tmux variable so it's safe for display.
fn sanitize_prompt(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    // Filter known system-injected messages. Avoid the old broad angle-bracket
    // check so legitimate prompts containing comparisons or code snippets
    // still render.
    if raw.contains("<task-notification>")
        || raw.contains("<system-reminder>")
        || raw.contains("<task-status>")
    {
        return String::new();
    }
    if raw.chars().count() > 200 {
        raw.chars().take(200).collect()
    } else {
        raw.to_string()
    }
}

/// Parse subagent list from tmux variable.
/// Format: comma-separated "type" entries, e.g. "Explore,Explore,Plan"
/// Parse the comma-separated `@pane_subagents` value into display strings.
///
/// Each entry is either `agent_type` (legacy) or `agent_type:agent_id`
/// (current). When an `agent_id` is present, the entry is rendered as
/// `"agent_type #<id-prefix>"` where `<id-prefix>` is the first 4 characters
/// of the id — stable per instance, so the UI label does not shift when
/// sibling subagents stop. The `#` embedding is recognized by the `#`-based
/// numbering branch in `subagent_rows`, which keeps it verbatim.
fn parse_subagents(raw: &str) -> Vec<String> {
    const ID_PREFIX_LEN: usize = 4;
    if raw.is_empty() {
        return vec![];
    }
    raw.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|entry| match entry.split_once(':') {
            Some((ty, id)) if !id.is_empty() => {
                let prefix: String = id.chars().take(ID_PREFIX_LEN).collect();
                format!("{} #{}", ty, prefix)
            }
            _ => entry.to_string(),
        })
        .collect()
}

/// Split a tmux format line while honoring tmux `#{q:...}` backslash escapes.
pub(crate) fn split_tmux_fields(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }

        if ch == '\\' {
            escaped = true;
            continue;
        }

        if ch == delimiter {
            fields.push(current);
            current = String::new();
            continue;
        }

        current.push(ch);
    }

    if escaped {
        current.push('\\');
    }

    fields.push(current);
    fields
}

#[cfg(test)]
mod tests {
    use super::super::options::test_mock;
    use super::*;

    #[test]
    fn opencode_title_uses_the_existing_bulk_query_field_and_requires_a_session() {
        let mut fields = vec![String::new(); pane_line_field::MIN_FIELDS];
        fields[pane_line_field::AGENT] = "opencode".into();
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "opencode".into();
        fields[pane_line_field::SESSION_ID] = "ses-1".into();
        fields[pane_line_field::NAME] = "Native topic".into();
        assert_eq!(
            parse_pane_fields_with_processes(&fields, None)
                .unwrap()
                .session_name,
            "Native topic"
        );
        fields[pane_line_field::SESSION_ID].clear();
        assert!(
            parse_pane_fields_with_processes(&fields, None)
                .unwrap()
                .session_name
                .is_empty()
        );
        fields[pane_line_field::AGENT] = "claude".into();
        assert!(
            parse_pane_fields_with_processes(&fields, None)
                .unwrap()
                .session_name
                .is_empty()
        );
    }

    #[test]
    fn detect_codex_permission_mode_variants() {
        assert_eq!(
            detect_codex_permission_mode("codex"),
            PermissionMode::Default
        );
        assert_eq!(
            detect_codex_permission_mode("codex --full-auto"),
            PermissionMode::Auto
        );
        assert_eq!(
            detect_codex_permission_mode("codex --dangerously-bypass-approvals-and-sandbox"),
            PermissionMode::BypassPermissions
        );
        assert_eq!(
            detect_codex_permission_mode("codex --full-auto --yolo"),
            PermissionMode::BypassPermissions
        );
    }

    #[test]
    fn codex_permission_probe_follows_shell_wrappers_and_path_commands() {
        let snapshot = ProcessSnapshot::from_ps_output(
            "101 1 bash /bin/bash\n102 101 sh -c wrapper\n103 102 /opt/bin/codex /opt/bin/codex --yolo\n",
        );

        assert_eq!(
            probe_codex_permission_mode(101, &snapshot),
            PermissionMode::BypassPermissions
        );
    }

    #[test]
    fn hierarchy_probes_permissions_only_for_the_matching_codex_pane() {
        let codex_line = make_full_pane_line("primary", 101).replace("|opencode|", "|codex|");
        // Linked windows share a window ID. A missing PID bypasses deduplication.
        let kimi_line = make_full_pane_line("linked", 0).replace("|opencode|", "|kimi|");
        let snapshot = ProcessSnapshot::from_ps_output(
            "101 1 bash /bin/bash\n102 101 node node --yolo\n103 101 codex codex --full-auto\n",
        );

        let sessions = finalize_sessions(build_session_hierarchy(
            decode_rows(&format!("{codex_line}\n{kimi_line}")),
            Some(&snapshot),
        ));

        assert_eq!(sessions.len(), 2);
        assert_eq!(
            sessions[0].windows[0].panes[0].permission_mode,
            PermissionMode::Auto
        );
        assert_eq!(
            sessions[1].windows[0].panes[0].permission_mode,
            PermissionMode::Default
        );
    }

    #[test]
    fn parse_ps_processes_preserves_spaced_args() {
        let snapshot = ProcessSnapshot::from_ps_output(
            "100 1 codex /Applications/Codex App/bin/codex --full-auto\n101 100 sh sh -c wrapper\n",
        );

        assert_eq!(snapshot.children_of.get(&1).cloned(), Some(vec![100]));
        let info = snapshot.info_by_pid.get(&100).expect("process info");
        assert_eq!(info.comm, "codex");
        assert_eq!(info.args, "/Applications/Codex App/bin/codex --full-auto");
    }

    #[test]
    fn process_tree_has_agent_matches_descendant_process_name() {
        let snapshot = ProcessSnapshot::from_ps_output(
            "100 1 fish fish -c opencode\n101 100 opencode opencode\n",
        );

        assert!(snapshot.tree_has_agent(&[100], &AgentType::OpenCode));
        assert!(!snapshot.tree_has_agent(&[100], &AgentType::Codex));
    }

    // ─── sanitize_prompt tests ──────────────────────────────────────

    #[test]
    fn sanitize_prompt_filters_system_injected() {
        assert_eq!(
            sanitize_prompt("<system-reminder>noise</system-reminder>"),
            ""
        );
        assert_eq!(
            sanitize_prompt("hello <task-notification>abc</task-notification> world"),
            ""
        );
    }

    #[test]
    fn sanitize_prompt_passes_normal_text() {
        assert_eq!(sanitize_prompt("fix the bug"), "fix the bug");
    }

    #[test]
    fn sanitize_prompt_keeps_legitimate_angle_brackets() {
        assert_eq!(sanitize_prompt("1 < 2 and 3 > 1"), "1 < 2 and 3 > 1");
    }

    #[test]
    fn sanitize_prompt_truncates_long_text() {
        let long = "a".repeat(300);
        let result = sanitize_prompt(&long);
        assert_eq!(result.chars().count(), 200);
    }

    #[test]
    fn sanitize_prompt_empty() {
        assert_eq!(sanitize_prompt(""), "");
    }

    // ─── parse_subagents tests ──────────────────────────────────────

    #[test]
    fn parse_subagents_empty() {
        assert_eq!(parse_subagents(""), Vec::<String>::new());
    }

    #[test]
    fn parse_subagents_single() {
        assert_eq!(parse_subagents("Explore"), vec!["Explore"]);
    }

    #[test]
    fn parse_subagents_multiple() {
        assert_eq!(
            parse_subagents("Explore,Plan,Bash"),
            vec!["Explore", "Plan", "Bash"]
        );
    }

    #[test]
    fn parse_subagents_duplicates() {
        assert_eq!(
            parse_subagents("Explore,Explore,Plan"),
            vec!["Explore", "Explore", "Plan"]
        );
    }

    #[test]
    fn parse_subagents_renders_id_prefix() {
        // Current format: `type:id`. The id prefix is used as a stable
        // `#<prefix>` label so surviving siblings do not renumber when
        // another subagent stops.
        assert_eq!(
            parse_subagents("Explore:sub123456,Plan:abc987654"),
            vec!["Explore #sub1", "Plan #abc9"]
        );
    }

    #[test]
    fn parse_subagents_id_prefix_distinguishes_parallel_same_type() {
        // Two subagents of the same type get distinct labels from their ids,
        // which is the whole point of id-based tagging.
        assert_eq!(
            parse_subagents("Explore:aaaa1111,Explore:bbbb2222"),
            vec!["Explore #aaaa", "Explore #bbbb"]
        );
    }

    #[test]
    fn parse_subagents_id_shorter_than_prefix_len_uses_full_id() {
        // Short ids (e.g. test fixtures like "s1") render in full rather
        // than being padded or truncated to nothing.
        assert_eq!(parse_subagents("Plan:s1"), vec!["Plan #s1"]);
    }

    #[test]
    fn parse_subagents_legacy_without_id_renders_type_only() {
        // Stale entry written before id tracking (or by an older build)
        // falls back to the bare type name.
        assert_eq!(
            parse_subagents("Explore,Plan:sub-999"),
            vec!["Explore", "Plan #sub-"]
        );
    }

    // ─── parse_pane_line tests ──────────────────────────────────────

    fn make_pane_line(fields: &[&str]) -> String {
        fields.join("|")
    }

    fn full_fields() -> Vec<&'static str> {
        vec![
            "1",                  // 0: pane_active
            "running",            // 1: @pane_status
            "",                   // 2: @pane_attention
            "claude",             // 3: @pane_agent
            "my-agent",           // 4: @pane_name
            "/home/user/project", // 5: pane_current_path
            "fish",               // 6: pane_current_command
            "",                   // 7: @pane_role
            "%1",                 // 8: pane_id
            "fix the bug",        // 9: @pane_prompt
            "user",               // 10: @pane_prompt_source
            "1700000000",         // 11: @pane_started_at
            "",                   // 12: @pane_wait_reason
            "12345",              // 13: pane_pid
            "Explore,Plan",       // 14: @pane_subagents
            "/custom/cwd",        // 15: @pane_cwd
            "auto",               // 16: @pane_permission_mode
            "",                   // 17: @pane_worktree_name
            "",                   // 18: @pane_worktree_branch
            "",                   // 19: @pane_session_id
            "",                   // 20: @agent-sidebar-spawned
            "",                   // 21: @pane_bg_cmd
        ]
    }

    fn process_snapshot(ps_out: &str) -> ProcessSnapshot {
        ProcessSnapshot::from_ps_output(ps_out)
    }

    fn field_strings(fields: &[&str]) -> Vec<String> {
        fields.iter().map(|field| (*field).to_string()).collect()
    }

    #[test]
    fn parse_pane_line_full_fields() {
        let line = make_pane_line(&full_fields());
        let pane = parse_pane_line(&line).expect("should parse 22 fields");
        assert!(pane.pane_active);
        assert_eq!(pane.status, PaneStatus::Running);
        assert_eq!(pane.agent, AgentType::Claude);
        assert_eq!(pane.path, "/custom/cwd"); // pane_cwd preferred
        assert_eq!(pane.current_command, "fish");
        assert_eq!(pane.pane_id, "%1");
        assert_eq!(pane.prompt, "fix the bug");
        assert!(!pane.prompt_is_response);
        assert_eq!(pane.started_at, Some(1700000000));
        assert_eq!(pane.pane_pid, Some(12345));
        assert_eq!(pane.subagents, vec!["Explore", "Plan"]);
        assert_eq!(pane.permission_mode, PermissionMode::Auto);
    }

    #[test]
    fn parse_pane_line_background_tasks_accepts_valid_json_and_ignores_invalid_json() {
        let mut fields = full_fields();
        fields.resize(pane_line_field::BACKGROUND_TASKS + 1, "");
        fields[pane_line_field::BACKGROUND_TASKS] =
            r#"[{"id":"workflow-1","kind":"workflow","label":"Review build"}]"#;
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert_eq!(pane.background_tasks.len(), 1);
        assert_eq!(pane.background_tasks[0].id, "workflow-1");
        assert!(pane.has_background_work());

        fields[pane_line_field::BACKGROUND_TASKS] = "invalid";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert!(pane.background_tasks.is_empty());
    }

    #[test]
    fn parse_pane_line_sidebar_spawned_field() {
        let mut fields = full_fields();
        fields[20] = "1";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert!(pane.sidebar_spawned);

        fields[20] = "";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert!(!pane.sidebar_spawned);

        fields[20] = "0";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert!(
            !pane.sidebar_spawned,
            "any value other than `1` is treated as false"
        );
    }

    #[test]
    fn parse_pane_line_response_prompt_source() {
        let mut fields = full_fields();
        fields[10] = "response"; // @pane_prompt_source
        let line = make_pane_line(&fields);
        let pane = parse_pane_line(&line).unwrap();
        assert!(pane.prompt_is_response);
    }

    #[test]
    fn parse_pane_line_rejects_fewer_than_min_fields() {
        // Only 15 fields — should be rejected
        let fields_15 =
            "1|running||claude|name|/path|fish||%1|prompt|1700000000||12345|Explore|/cwd";
        assert!(
            parse_pane_line(fields_15).is_none(),
            "15 fields should be rejected"
        );

        // 21 fields — still rejected (need 22 including @pane_bg_cmd).
        let fields_21 = "1|running||claude|name|/path|fish||%1|prompt|user|1700000000||12345|Explore|/cwd|auto||||";
        assert!(
            parse_pane_line(fields_21).is_none(),
            "21 fields should be rejected"
        );
    }

    #[test]
    fn parse_pane_line_reads_bg_cmd_field() {
        let mut fields = full_fields();
        fields[pane_line_field::BG_CMD] = "cargo build --release";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert_eq!(
            pane.bg_shell_cmd.as_deref(),
            Some("cargo build --release"),
            "bg_shell_cmd should surface the @pane_bg_cmd value"
        );

        fields[pane_line_field::BG_CMD] = "";
        let pane = parse_pane_line(&make_pane_line(&fields)).unwrap();
        assert!(
            pane.bg_shell_cmd.is_none(),
            "empty @pane_bg_cmd should parse as None"
        );
    }

    #[test]
    fn parse_pane_line_rejects_sidebar_role() {
        let mut fields = full_fields();
        fields[7] = "sidebar";
        let line = make_pane_line(&fields);
        assert!(
            parse_pane_line(&line).is_none(),
            "sidebar role should be filtered out"
        );
    }

    #[test]
    fn parse_pane_line_rejects_unknown_agent() {
        let mut fields = full_fields();
        fields[3] = ""; // no agent type
        let line = make_pane_line(&fields);
        assert!(
            parse_pane_line(&line).is_none(),
            "empty agent should be rejected"
        );
    }

    #[test]
    fn parse_pane_line_falls_back_to_pane_current_path() {
        let mut fields = full_fields();
        fields[15] = ""; // empty pane_cwd
        let line = make_pane_line(&fields);
        let pane = parse_pane_line(&line).unwrap();
        assert_eq!(
            pane.path, "/home/user/project",
            "should fall back to pane_current_path when pane_cwd is empty"
        );
    }

    #[test]
    fn parse_pane_line_preserves_pipe_in_path() {
        let mut fields = full_fields();
        fields[5] = "/home/user/a\\|b";
        fields[15] = "";
        let line = make_pane_line(&fields);
        let pane = parse_pane_line(&line).unwrap();
        assert_eq!(pane.path, "/home/user/a|b");
    }

    #[test]
    fn split_tmux_fields_unescapes_delimiter() {
        let fields = split_tmux_fields("one|two\\|still-two|three", '|');
        assert_eq!(fields, vec!["one", "two|still-two", "three"]);
    }

    #[test]
    fn parse_pane_line_codex_ignores_permission_mode_field() {
        let mut fields = full_fields();
        fields[3] = "codex";
        fields[6] = "node";
        fields[16] = "auto"; // should be ignored for codex
        let line = make_pane_line(&fields);
        let pane = parse_pane_line(&line).unwrap();
        assert_eq!(
            pane.permission_mode,
            PermissionMode::Default,
            "codex should not read permission_mode from tmux variable"
        );
    }

    #[test]
    fn parse_pane_line_rejects_stale_codex_shell_pane() {
        let mut fields = full_fields();
        fields[3] = "codex";
        fields[6] = "zsh";
        let line = make_pane_line(&fields);
        assert!(
            parse_pane_line(&line).is_none(),
            "codex metadata on a shell pane should be treated as stale"
        );
    }

    #[test]
    fn parse_pane_line_rejects_stale_codex_shell_pane_with_path_and_args() {
        let mut fields = full_fields();
        fields[3] = "codex";
        fields[6] = "/usr/local/bin/PwSh -l";
        let line = make_pane_line(&fields);
        assert!(
            parse_pane_line(&line).is_none(),
            "shell detection should handle paths, args, and case differences"
        );
    }

    #[test]
    fn parse_pane_line_does_not_wipe_claude_on_shell_command() {
        // Claude owns its own SessionEnd hook, so Rust must NOT sweep its
        // pane state even when `current_command` is a shell — otherwise
        // we race with the hook and lose legitimate prompt/status.
        let _guard = test_mock::install();
        let pane = "%CLAUDE_SHELL";
        test_mock::set(pane, PANE_AGENT, "claude");
        test_mock::set(pane, PANE_PROMPT, "keep me");
        test_mock::set(pane, PANE_STATUS, "running");

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "claude";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "bash";
        let _ = parse_pane_line(&make_pane_line(&fields));

        assert!(test_mock::contains(pane, PANE_AGENT));
        assert!(test_mock::contains(pane, PANE_PROMPT));
        assert_eq!(
            test_mock::get(pane, PANE_PROMPT).as_deref(),
            Some("keep me"),
            "claude prompt must survive — SessionEnd hook is the clear path",
        );
    }

    #[test]
    fn parse_pane_fields_keeps_opencode_shell_pane_when_process_is_alive() {
        let _guard = test_mock::install();
        let pane = "%OPENCODE_LIVE";
        test_mock::set(pane, PANE_AGENT, "opencode");
        test_mock::set(pane, PANE_PROMPT, "keep me");

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "opencode";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "fish";
        fields[pane_line_field::PANE_PID] = "100";
        let fields = field_strings(&fields);
        let snapshot = process_snapshot("100 1 fish fish -c opencode\n101 100 opencode opencode\n");

        let pane_info = parse_pane_fields_with_processes(&fields, Some(&snapshot))
            .expect("live OpenCode child process should keep pane visible");

        assert_eq!(pane_info.agent, AgentType::OpenCode);
        assert!(test_mock::contains(pane, PANE_AGENT));
        assert_eq!(
            test_mock::get(pane, PANE_PROMPT).as_deref(),
            Some("keep me"),
            "live OpenCode panes must not be swept just because tmux reports a shell"
        );
    }

    #[test]
    fn parse_pane_fields_keeps_codex_shell_pane_when_process_is_alive() {
        let _guard = test_mock::install();
        let pane = "%CODEX_LIVE";
        test_mock::set(pane, PANE_AGENT, "codex");
        test_mock::set(pane, PANE_PROMPT, "keep me");

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "codex";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "zsh";
        fields[pane_line_field::PANE_PID] = "200";
        let fields = field_strings(&fields);
        let snapshot = process_snapshot(
            "200 1 zsh zsh -c codex\n201 200 codex /opt/homebrew/bin/codex --full-auto\n",
        );

        let pane_info = parse_pane_fields_with_processes(&fields, Some(&snapshot))
            .expect("live Codex child process should keep pane visible");

        assert_eq!(pane_info.agent, AgentType::Codex);
        assert!(test_mock::contains(pane, PANE_AGENT));
        assert_eq!(
            test_mock::get(pane, PANE_PROMPT).as_deref(),
            Some("keep me"),
            "live Codex panes must not be swept just because tmux reports a shell"
        );
    }

    #[test]
    fn shell_fallback_preserves_state_without_process_evidence() {
        let _guard = test_mock::install();
        let pane = "%UNVERIFIED_SHELL";
        test_mock::set(pane, PANE_AGENT, "codex");
        let log = crate::activity::log_file_path(pane);
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "1234|Bash|pytest\n").unwrap();

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "codex";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "zsh";
        fields[pane_line_field::PANE_PID] = "123";
        let unrelated = process_snapshot("100 1 zsh zsh\n");
        assert!(parse_pane_fields_with_processes(&field_strings(&fields), None).is_none());
        assert!(
            parse_pane_fields_with_processes(&field_strings(&fields), Some(&unrelated)).is_none()
        );
        fields[pane_line_field::PANE_PID] = "";
        assert!(
            parse_pane_fields_with_processes(&field_strings(&fields), Some(&unrelated)).is_none()
        );

        let agent = test_mock::get(pane, PANE_AGENT);
        let content = std::fs::read_to_string(&log);
        let _ = std::fs::remove_file(log);
        assert_eq!(agent.as_deref(), Some("codex"));
        assert_eq!(content.unwrap(), "1234|Bash|pytest\n");
    }

    #[test]
    fn shell_fallback_wipes_stale_state_for_codex_shell_pane() {
        // Codex shares the same shell-fallback sweep path as OpenCode —
        // neither fires a reliable process-exit hook, so the Rust poller
        // must clear @pane_* keys and the activity log when the pane
        // reverts to a shell. Mirrors the OpenCode regression test below.
        let _guard = test_mock::install();
        let pane = "%CODEX_STALE";
        test_mock::set(pane, PANE_AGENT, "codex");
        test_mock::set(pane, PANE_PROMPT, "previous codex prompt");
        test_mock::set(pane, PANE_PROMPT_SOURCE, "user");
        test_mock::set(pane, PANE_STATUS, "waiting");
        test_mock::set(pane, PANE_STARTED_AT, "1700000000");
        test_mock::set(pane, PANE_CWD, "/repo/codex");
        test_mock::set(pane, PANE_WAIT_REASON, "permission");
        let log = crate::activity::log_file_path(pane);
        let _ = std::fs::create_dir_all(log.parent().unwrap());
        std::fs::write(&log, "1234|Bash|pytest\n").unwrap();

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "codex";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "zsh";
        fields[pane_line_field::PANE_PID] = "100";
        let snapshot = process_snapshot("100 1 zsh zsh\n");
        assert!(
            parse_pane_fields_with_processes(&field_strings(&fields), Some(&snapshot)).is_none()
        );
        for key in &[
            PANE_AGENT,
            PANE_PROMPT,
            PANE_PROMPT_SOURCE,
            PANE_STATUS,
            PANE_STARTED_AT,
            PANE_CWD,
            PANE_WAIT_REASON,
        ] {
            assert!(
                !test_mock::contains(pane, key),
                "{key} must be cleared when a codex pane falls back to shell"
            );
        }
        assert!(
            !log.exists(),
            "codex activity log must be removed once the agent process is gone"
        );
    }

    #[test]
    fn shell_fallback_wipes_stale_state_for_opencode_shell_pane() {
        // When an OpenCode pane falls back to the user's shell, the Rust
        // polling side owns teardown because OpenCode has no reliable
        // process-exit hook. The detector must unset every @pane_* key it
        // seeded and remove the activity log so the next launch starts
        // from a clean slate without flashing stale prompt/status.
        let _guard = test_mock::install();
        let pane = "%OPENCODE_STALE";
        test_mock::set(pane, PANE_AGENT, "opencode");
        test_mock::set(pane, PANE_PROMPT, "previous run");
        test_mock::set(pane, PANE_PROMPT_SOURCE, "user");
        test_mock::set(pane, PANE_STATUS, "running");
        test_mock::set(pane, PANE_STARTED_AT, "1700000000");
        test_mock::set(pane, PANE_CWD, "/repo");
        test_mock::set(pane, PANE_SESSION_ID, "ses-1");
        let log = crate::activity::log_file_path(pane);
        let _ = std::fs::create_dir_all(log.parent().unwrap());
        std::fs::write(&log, "1234|Bash|ls\n").unwrap();

        let mut fields = full_fields();
        fields[pane_line_field::PANE_ID] = pane;
        fields[pane_line_field::AGENT] = "opencode";
        fields[pane_line_field::PANE_CURRENT_COMMAND] = "fish";
        fields[pane_line_field::PANE_PID] = "100";
        let snapshot = process_snapshot("100 1 fish fish\n");
        assert!(
            parse_pane_fields_with_processes(&field_strings(&fields), Some(&snapshot)).is_none()
        );
        for key in &[
            PANE_AGENT,
            PANE_PROMPT,
            PANE_PROMPT_SOURCE,
            PANE_STATUS,
            PANE_STARTED_AT,
            PANE_CWD,
            PANE_SESSION_ID,
        ] {
            assert!(
                !test_mock::contains(pane, key),
                "{key} must be cleared after shell fallback sweep"
            );
        }
        assert!(
            !log.exists(),
            "activity log must be removed when the agent process is gone"
        );
    }

    // ─── finalize_sessions ─────────────────────────────────────────

    #[test]
    fn finalize_sessions_drops_windows_with_no_panes() {
        // Regression: build_session_hierarchy() creates a WindowInfo as
        // soon as it sees a tmux row, but parse_pane_line() may then
        // reject every pane in that window (sidebar / shell / unknown).
        // finalize_sessions must filter out the resulting empty windows
        // so downstream code never has to special-case them.
        let mut sessions_map: SessionMap = indexmap::IndexMap::new();
        let entry = sessions_map.entry("main".to_string()).or_default();
        entry.insert(
            "@1".to_string(),
            WindowInfo {
                window_id: "@1".into(),
                window_name: "with-pane".into(),
                window_active: true,
                auto_rename: false,
                panes: vec![PaneInfo {
                    pane_id: "%1".into(),
                    pane_active: true,
                    status: PaneStatus::Running,
                    attention: false,
                    agent: AgentType::Claude,
                    path: "/repo".into(),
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
                }],
            },
        );
        entry.insert(
            "@2".to_string(),
            WindowInfo {
                window_id: "@2".into(),
                window_name: "empty".into(),
                window_active: false,
                auto_rename: false,
                panes: vec![],
            },
        );

        let sessions = finalize_sessions(sessions_map);

        assert_eq!(sessions.len(), 1, "session should survive");
        assert_eq!(
            sessions[0].windows.len(),
            1,
            "empty window must be filtered out"
        );
        assert_eq!(sessions[0].windows[0].window_id, "@1");
    }

    #[test]
    fn finalize_sessions_drops_session_when_all_windows_are_empty() {
        let mut sessions_map: SessionMap = indexmap::IndexMap::new();
        let entry = sessions_map.entry("dead".to_string()).or_default();
        entry.insert(
            "@9".to_string(),
            WindowInfo {
                window_id: "@9".into(),
                window_name: "ghost".into(),
                window_active: false,
                auto_rename: false,
                panes: vec![],
            },
        );

        let sessions = finalize_sessions(sessions_map);

        assert!(sessions.is_empty(), "session with no panes must be dropped");
    }

    // ─── build_session_hierarchy dedup ─────────────────────────────

    /// Construct a minimal valid pane line for `build_session_hierarchy`
    /// with the given session name and pane_pid. All other fields are
    /// empty/defaults — enough to survive parsing as an opencode pane.
    fn make_full_pane_line(session_name: &str, pane_pid: u32) -> String {
        // Field layout (pane_format):
        // 0:session_name|1:window_id|2:window_index|3:window_name|
        // 4:window_active|5:automatic-rename|6:pane_active|7:@pane_status|
        // 8:@pane_attention|9:@pane_agent|10:@pane_name|
        // 11:pane_current_path|12:pane_current_command|13:@pane_role|
        // 14:pane_id|15:@pane_prompt|16:@pane_prompt_source|
        // 17:@pane_started_at|18:@pane_wait_reason|19:pane_pid|
        // 20:@pane_subagents|21:@pane_cwd|22:@pane_permission_mode|
        // 23:@pane_worktree_name|24:@pane_worktree_branch|
        // 25:@pane_session_id|26:@agent-sidebar-spawned|27:@pane_bg_cmd
        // 28 total fields (MIN_FIELDS = 28)
        let mut fields: Vec<&str> = vec![""; 28];
        fields[0] = session_name;
        fields[1] = "@0"; // window_id
        fields[3] = "win"; // window_name
        fields[4] = "1"; // window_active
        fields[9] = "opencode"; // @pane_agent
        fields[11] = "/tmp"; // pane_current_path
        fields[14] = "%0"; // pane_id
        fields[21] = "/tmp"; // @pane_cwd
        let pid_str = pane_pid.to_string();
        fields[19] = &pid_str; // pane_pid
        fields.join("|")
    }

    #[test]
    fn build_session_hierarchy_dedups_nonzero_pane_pid_only() {
        // Two rows with same non-zero pane_pid: only the first is retained.
        let line_a = make_full_pane_line("primary", 42);
        let line_b = make_full_pane_line("grouped", 42);
        // Two more rows with pane_pid = 0: both retained (no dedup on zero).
        let line_c = make_full_pane_line("primary", 0);
        let line_d = make_full_pane_line("grouped", 0);

        let input = format!("{line_a}\n{line_b}\n{line_c}\n{line_d}");
        let sessions_map = build_session_hierarchy(decode_rows(&input), None);
        let sessions = finalize_sessions(sessions_map);

        // Should produce two sessions: "primary" and "grouped"
        assert_eq!(sessions.len(), 2);

        let primary = sessions
            .iter()
            .find(|s| s.session_name == "primary")
            .unwrap();
        let grouped = sessions
            .iter()
            .find(|s| s.session_name == "grouped")
            .unwrap();

        // primary: non-zero pane (42) + zero pane (0) — both retained
        assert_eq!(
            primary.windows[0].panes.len(),
            2,
            "primary session should have both pane 42 and pane 0"
        );

        // grouped: panes with pane_pid 42 and 42 are duplicates,
        // so 42 is skipped. Only pane 0 is retained (no dedup on zero).
        assert_eq!(
            grouped.windows[0].panes.len(),
            1,
            "grouped session should only have pane 0 (pane 42 was deduped)"
        );
        assert_eq!(
            grouped.windows[0].panes[0].pane_pid,
            Some(0),
            "retained pane should be the zero-pid one"
        );
    }

    #[test]
    fn build_session_hierarchy_excludes_sidebar_slots() {
        let line = make_full_pane_line("primary", 0);
        let mut fields: Vec<&str> = line.split('|').collect();
        fields[13] = "sidebar-slot";

        let sessions = build_session_hierarchy(decode_rows(&fields.join("|")), None);
        let sessions = finalize_sessions(sessions);

        assert!(sessions.is_empty());
    }
    const ROUTED_ID: &str = "01a12ada-edfc-75a3-a451-d6312dd93d6d";

    fn routed_line(title: &str, mode: &str) -> String {
        let mut fields = vec![String::new(); 34];
        fields[0] = "session".into();
        fields[1] = "@0".into();
        fields[9] = "codex".into();
        fields[12] = "codex".into();
        fields[14] = "%R".into();
        fields[19] = "100".into();
        fields[25] = ROUTED_ID.into();
        fields[29] = title.into();
        fields[30] = mode.into();
        fields[31] = "101".into();
        fields[32] = "turn".into();
        fields.join("|")
    }

    fn routed_processes() -> ProcessSnapshot {
        ProcessSnapshot::from_ps_output(
            "100 1 zsh zsh\n101 100 codex codex\n102 101 codex codex app-server daemon run\n",
        )
    }

    #[test]
    fn routed_projection_invalidates_before_review_but_legacy_is_retained() {
        let processes = routed_processes();
        let old = routed_line("another title", "title-v1");
        let legacy = routed_line("another title", "");
        let valid = routed_line(ROUTED_ID, "title-v1");
        let (kept, stale) =
            reject_stale_codex_bindings(&format!("{old}\n{legacy}\n{valid}"), Some(&processes));
        assert_eq!(stale.len(), 1);
        assert_eq!(kept, format!("{legacy}\n{valid}"));
        let (hidden, cleanup) = reject_stale_codex_bindings(&valid, None);
        assert!(hidden.is_empty());
        assert!(
            cleanup.is_empty(),
            "failed process scan must not clear durable state"
        );
    }

    #[test]
    fn focus_uses_the_raw_pane_path_before_rejection_or_deduplication() {
        let mut sidebar = split_tmux_fields(&make_full_pane_line("main", 1), '|');
        sidebar[6] = "0".into();
        sidebar[13] = "sidebar".into();
        let mut stale = split_tmux_fields(&routed_line("stale", "title-v1"), '|');
        stale[0] = "main".into();
        stale[4] = "1".into();
        stale[6] = "1".into();
        stale[11] = r"/shell\ \|\ space".into();
        stale[21] = "/hook".into();
        let input = format!("{}\n{}", stale.join("|"), sidebar.join("|"));
        let (sessions, _, focus) =
            project_inventory(&input, None, InventoryQuery::Focus("%0"), |_| {
                panic!("missing ps")
            });
        assert!(sessions.is_empty());
        assert_eq!(
            focus.unwrap().active_pane,
            Some(("%R".into(), "/shell | space".into()))
        );

        let mut rows: Vec<_> = decode_rows(&input).collect();
        for (index, value) in [(6, "0"), (6, "?"), (4, "0"), (11, ""), (14, "")] {
            let old = std::mem::replace(&mut rows[0][index], value.into());
            assert_eq!(SidebarFocus::from_rows(&rows, "%0"), None);
            rows[0][index] = old;
        }
        rows[1][6] = "1".into();
        assert_eq!(SidebarFocus::from_rows(&rows, "%0"), None);
    }

    #[test]
    fn inventory_matches_legacy_before_and_after_binding_rejection() {
        let valid = routed_line(ROUTED_ID, "title-v1");
        let escaped = make_full_pane_line("other", 0).replace("/tmp", r"/repo\ with\ \|\\pipe");
        let input = [
            "short|row".into(),
            routed_line("stale", "title-v1"),
            valid.clone(),
            valid.replace("session|", "linked|"),
            routed_line("unknown", "").replace("|codex|", "||"),
            escaped,
            make_full_pane_line("other", 0),
        ]
        .join("\n");
        for processes in [Some(&routed_processes()), None] {
            let run = |query| {
                let mut stale = Vec::new();
                let projection =
                    project_inventory(&input, processes, query, |row| stale.push(row.clone()));
                (projection, stale)
            };
            let result = run(InventoryQuery::Snapshot);
            assert_eq!(result, run(InventoryQuery::Legacy));
            let ((sessions, titles, _), stale) = result;
            assert_eq!(titles.unavailable, processes.is_some());
            assert_eq!(stale.len(), usize::from(processes.is_some()));
            assert_eq!(sessions.len(), if processes.is_some() { 2 } else { 1 });
            let panes = &sessions.last().unwrap().windows[0].panes;
            assert_eq!(panes.len(), 2);
            assert_eq!(panes[0].path, r"/repo with |\pipe");
        }
    }

    #[test]
    #[ignore = "release measurement of inventory projection"]
    fn inventory_projection_benchmark() {
        use std::hint::black_box;
        use std::time::Instant;

        let mut ps = String::new();
        let mut output = String::new();
        for pid in 1..=256 {
            ps.push_str(&format!("{pid} 0 opencode opencode\n"));
            let mut row = split_tmux_fields(&make_full_pane_line("main", pid), '|');
            row.resize(37, String::new());
            row[14] = format!("%{pid}");
            row[15] = r"review\ a\ change\ \|\ check\ the\ tests".into();
            output.push_str(&row.join("|"));
            output.push('\n');
        }
        let processes = ProcessSnapshot::from_ps_output(&ps);
        let run = |once| {
            project_inventory(
                &output,
                Some(&processes),
                if once {
                    InventoryQuery::Snapshot
                } else {
                    InventoryQuery::Legacy
                },
                |_| panic!("stale"),
            )
        };
        assert_eq!(run(false), run(true));
        assert_eq!(run(true).0[0].windows[0].panes.len(), 256);
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..110 {
            for once in [round % 2 == 0, round % 2 != 0] {
                let start = Instant::now();
                black_box(run(once));
                if round >= 10 {
                    times[usize::from(once)].push(start.elapsed());
                }
            }
        }
        for (mode, mut samples) in ["legacy", "snapshot"].into_iter().zip(times) {
            samples.sort_unstable();
            println!(
                "{mode} rows=256 n=100 median={:?} p95={:?}",
                samples[49], samples[94]
            );
        }
    }

    #[test]
    fn cleanup_cannot_erase_new_session_turn_or_client() {
        let line = routed_line("other", "title-v1");
        let (_, stale) = reject_stale_codex_bindings(&line, Some(&routed_processes()));
        let fields = split_tmux_fields(&line, '|')[6..].to_vec();
        assert!(cleanup_context_unchanged(&stale[0], &fields));
        for index in [
            pane_line_field::SESSION_ID,
            pane_line_field::TURN_ID,
            pane_line_field::COMPLETED_TURN_ID,
            pane_line_field::PANE_PID,
            pane_line_field::CODEX_CLIENT_PID,
            pane_line_field::CODEX_ROUTING,
        ] {
            let mut newer = fields.clone();
            newer[index] = "new".into();
            assert!(!cleanup_context_unchanged(&stale[0], &newer));
        }
    }

    #[test]
    fn title_notice_includes_unregistered_clients_and_excludes_daemons() {
        let mut fields = split_tmux_fields(&routed_line("missing", ""), '|');
        fields[9] = String::new();
        assert!(
            codex_title_unavailable(decode_rows(&fields.join("|")), Some(&routed_processes()))
                .unavailable
        );
        fields[29] = format!("{}... ⠋", &ROUTED_ID[..29]);
        assert!(
            !codex_title_unavailable(decode_rows(&fields.join("|")), Some(&routed_processes()))
                .unavailable
        );
        fields[29] = String::new();
        fields[19] = "102".into();
        assert!(
            !codex_title_unavailable(decode_rows(&fields.join("|")), Some(&routed_processes()))
                .unavailable
        );
    }
}

#[cfg(test)]
mod property_grouped_panes {
    use super::*;

    #[test]
    fn first_session_owns_each_known_pid_and_unknown_pids_stay_separate() {
        let domain = ["", "0", "101", "102"];
        for a in domain {
            for b in domain {
                for c in domain {
                    let pids = [a, b, c];
                    let mut rows = Vec::new();
                    let mut expected = Vec::new();
                    for (i, pid) in pids.iter().enumerate() {
                        let name = format!("group-{i}");
                        let mut fields = [""; session_line_field::MIN_FIELDS];
                        fields[session_line_field::SESSION_NAME] = &name;
                        fields[session_line_field::WINDOW_ID] = "@1";
                        let pane = &mut fields[session_line_field::PANE_LINE_OFFSET..];
                        pane[pane_line_field::AGENT] = "claude";
                        pane[pane_line_field::PANE_PID] = pid;
                        rows.push(fields.join("|"));
                        if matches!(*pid, "" | "0") || !pids[..i].contains(pid) {
                            expected.push(name);
                        }
                    }
                    let sessions = build_session_hierarchy(decode_rows(&rows.join("\n")), None);
                    let owners: Vec<_> = finalize_sessions(sessions)
                        .into_iter()
                        .map(|s| s.session_name)
                        .collect();
                    assert_eq!(owners, expected, "pids={pids:?}");
                }
            }
        }
    }
}

#[cfg(test)]
mod property_codex_shell {
    use super::*;

    #[test]
    fn executable_identity_controls_shell_fallback_without_process_evidence() {
        for shell in ["bash", "zsh", "fish", "pwsh", "powershell.exe"] {
            for prefix in ["", "/usr/local/bin/"] {
                for suffix in ["", " -l"] {
                    for name in [shell.to_string(), shell.to_uppercase()] {
                        let command = format!("{prefix}{name}{suffix}");
                        let parse = |cmd: &str| {
                            let mut fields = [""; 22];
                            fields[3] = "codex";
                            fields[6] = cmd;
                            fields[8] = "%test";
                            parse_pane_line(&fields.join("|")).map(|pane| pane.agent)
                        };
                        assert_eq!(parse(&command), None, "{command}");
                        assert_eq!(
                            parse(&format!("codex {command}")),
                            Some(AgentType::Codex),
                            "{command}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod property_prompt_brackets {
    use super::*;

    #[test]
    fn comparisons_survive_up_to_the_character_limit() {
        for prefix in ["", "Rust", "比較"] {
            for repeats in 1..=32 {
                let prompt = format!("{prefix} {}", "x < y > z ".repeat(repeats));
                let expected: String = prompt.chars().take(200).collect();
                assert_eq!(sanitize_prompt(&prompt), expected, "{prompt:?}");
                for tag in ["task-notification", "system-reminder", "task-status"] {
                    assert!(sanitize_prompt(&format!("{prompt}<{tag}>")).is_empty());
                }
            }
        }
    }
}

#[cfg(test)]
mod property_shell_teardown {
    use super::super::options::test_mock;
    use super::*;

    #[test]
    fn inconclusive_scans_hide_the_row_but_preserve_workflow_state() {
        let pane = "%UNVERIFIED_PROPERTY";
        let unrelated = ProcessSnapshot::from_ps_output("101 1 sh sh\n");
        for agent in ["codex", "opencode"] {
            for shell in ["zsh", "/bin/sh -l", "fish"] {
                for pid in ["", "invalid", "100"] {
                    for snapshot in [None, Some(&unrelated)] {
                        let _guard = test_mock::install();
                        test_mock::set(pane, PANE_AGENT, agent);
                        test_mock::set(pane, PANE_STATUS, "waiting");
                        let mut fields = vec![String::new(); pane_line_field::MIN_FIELDS];
                        fields[pane_line_field::PANE_ID] = pane.into();
                        fields[pane_line_field::AGENT] = agent.into();
                        fields[pane_line_field::PANE_CURRENT_COMMAND] = shell.into();
                        fields[pane_line_field::PANE_PID] = pid.into();
                        let row = parse_pane_fields_with_processes(&fields, snapshot);
                        let case =
                            format!("{agent} {shell} pid={pid:?} scan={}", snapshot.is_some());
                        assert!(row.is_none(), "{case}");
                        assert_eq!(
                            test_mock::get(pane, PANE_AGENT).as_deref(),
                            Some(agent),
                            "{case}"
                        );
                        assert_eq!(
                            test_mock::get(pane, PANE_STATUS).as_deref(),
                            Some("waiting"),
                            "{case}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod property_live_shell_agent {
    use super::super::options::test_mock;
    use super::*;

    fn parse(fields: &[String], ps: &str) -> Option<PaneInfo> {
        parse_pane_fields_with_processes(fields, Some(&ProcessSnapshot::from_ps_output(ps)))
    }

    #[test]
    fn inserting_shell_wrappers_preserves_live_agent_visibility() {
        let _guard = test_mock::install();
        for (agent, expected) in [
            ("opencode", AgentType::OpenCode),
            ("codex", AgentType::Codex),
        ] {
            for shell in ["zsh", "fish", "bash"] {
                let mut fields = vec![String::new(); pane_line_field::MIN_FIELDS];
                fields[pane_line_field::AGENT] = agent.into();
                fields[pane_line_field::PANE_ID] = "%LIVE_PROPERTY".into();
                fields[pane_line_field::PANE_CURRENT_COMMAND] = shell.into();
                fields[pane_line_field::PANE_PID] = "100".into();
                let mut tree = format!("100 1 {shell} {shell}\n");
                for parent in 100..=108 {
                    let pid = parent + 1;
                    let ps = format!("{tree}{pid} {parent} {agent} /usr/bin/{agent}\n");
                    assert_eq!(
                        parse(&fields, &ps).as_ref().map(|pane| &pane.agent),
                        Some(&expected),
                        "{ps}"
                    );
                    tree.push_str(&format!("{pid} {parent} sh sh -c wrapper\n"));
                }
            }
        }
    }
}
