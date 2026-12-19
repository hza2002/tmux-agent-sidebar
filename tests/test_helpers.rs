#[allow(unused_imports)]
use ratatui::style::{Color, Modifier};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use tmux_agent_sidebar::state::AppState;
use tmux_agent_sidebar::tmux::{AgentType, PaneInfo, PaneStatus, WorktreeMetadata};
use tmux_agent_sidebar::ui;

pub const FIXED_NOW: u64 = 1_700_000_000;

/// Convert buffer to a human-readable UI snapshot WITHOUT style annotations.
/// This keeps the visible UI structure but drops empty spacer rows so snapshots
/// read more like a compact screenshot than a full terminal-sized cell dump.
pub fn buffer_to_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::new();
    for y in area.y..area.y + area.height {
        let mut line = String::new();
        let mut has_content = false;
        let mut has_border_cap = false;

        for x in area.x..area.x + area.width {
            let cell = &buf[(x, y)];
            let symbol = cell.symbol();
            if symbol != " " {
                if !matches!(symbol, "│" | "╭" | "╮" | "╰" | "╯") {
                    has_content = true;
                }
                if matches!(symbol, "╭" | "╮" | "╰" | "╯") {
                    has_border_cap = true;
                }
            }
            line.push_str(symbol);
        }

        if has_content || has_border_cap {
            lines.push(line.trim_end().to_string());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Convert buffer to string WITH style annotations for color/modifier verification
/// Format: each cell's symbol is followed by style info if non-default
/// e.g., "○[fg:250]" or " [rev]" or "c[fg:174,bold]"
pub fn buffer_to_styled_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut lines = Vec::new();
    for y in area.y..area.y + area.height {
        let mut line = String::new();
        for x in area.x..area.x + area.width {
            let cell = &buf[(x, y)];
            line.push_str(cell.symbol());

            let mut attrs = Vec::new();
            if let Color::Indexed(n) = cell.fg {
                attrs.push(format!("fg:{n}"));
            } else if let Color::Rgb(r, g, b) = cell.fg {
                attrs.push(format!("fg:#{r:02x}{g:02x}{b:02x}"));
            }
            if let Color::Indexed(n) = cell.bg {
                attrs.push(format!("bg:{n}"));
            } else if let Color::Rgb(r, g, b) = cell.bg {
                attrs.push(format!("bg:#{r:02x}{g:02x}{b:02x}"));
            }
            if let Color::Indexed(n) = cell.underline_color {
                attrs.push(format!("ul:{n}"));
            } else if let Color::Rgb(r, g, b) = cell.underline_color {
                attrs.push(format!("ul:#{r:02x}{g:02x}{b:02x}"));
            }
            if cell.modifier.contains(Modifier::BOLD) {
                attrs.push("bold".into());
            }
            if cell.modifier.contains(Modifier::REVERSED) {
                attrs.push("rev".into());
            }
            if cell.modifier.contains(Modifier::UNDERLINED) {
                attrs.push("underline".into());
            }
            if !attrs.is_empty() {
                line.push_str(&format!("[{}]", attrs.join(",")));
            }
        }
        lines.push(line.trim_end().to_string());
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

pub fn render_to_string(state: &mut AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| ui::draw(frame, state)).unwrap();
    let buf = terminal.backend().buffer().clone();
    buffer_to_string(&buf)
}

pub fn render_to_styled_string(state: &mut AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| ui::draw(frame, state)).unwrap();
    let buf = terminal.backend().buffer().clone();
    buffer_to_styled_string(&buf)
}

pub fn make_pane(agent: AgentType, status: PaneStatus) -> PaneInfo {
    PaneInfo {
        pane_id: "%1".into(),
        pane_active: true,
        status,
        attention: false,
        agent,
        path: "/home/user/project".into(),
        current_command: String::new(),
        prompt: String::new(),
        prompt_is_response: false,
        started_at: None,
        status_changed_at: None,
        wait_reason: String::new(),
        permission_mode: tmux_agent_sidebar::tmux::PermissionMode::Default,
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

pub fn make_repo_group(name: &str, panes: Vec<PaneInfo>) -> tmux_agent_sidebar::group::RepoGroup {
    tmux_agent_sidebar::group::RepoGroup {
        name: name.into(),
        has_focus: true,
        panes: panes
            .into_iter()
            .map(|p| (p, tmux_agent_sidebar::group::PaneGitInfo::default()))
            .collect(),
    }
}

pub fn make_state_with_groups(groups: Vec<tmux_agent_sidebar::group::RepoGroup>) -> AppState {
    let mut state = make_state();
    state.repo_groups = groups;
    state.rebuild_row_targets();
    state
}

pub fn make_activity(
    timestamp: &str,
    tool: &str,
    label: &str,
) -> tmux_agent_sidebar::activity::ActivityEntry {
    tmux_agent_sidebar::activity::ActivityEntry {
        timestamp: timestamp.into(),
        tool: tool.into(),
        label: label.into(),
    }
}

pub fn make_git_file(
    status: char,
    name: &str,
    additions: usize,
    deletions: usize,
) -> tmux_agent_sidebar::git::GitFileEntry {
    tmux_agent_sidebar::git::GitFileEntry {
        status,
        name: name.into(),
        additions,
        deletions,
        path: String::new(),
    }
}

/// Build a baseline AppState for UI and state tests.
pub fn make_state() -> AppState {
    let mut state = AppState::new("%99".into());
    // Freeze the broad UI snapshots. Dedicated running-state snapshots opt
    // back into animation so unrelated visual contracts stay focused.
    let mut icon_options = std::collections::HashMap::new();
    icon_options.insert(
        tmux_agent_sidebar::tmux::SIDEBAR_ICON_RUNNING.into(),
        "".into(),
    );
    state.icons = tmux_agent_sidebar::ui::icons::StatusIcons::from_options(&icon_options);
    // Keep the bottom-panel render surface covered even though the fork hides
    // it by default in production.
    state.bottom_panel_height = 20;
    // Snapshot fixtures represent a sidebar whose first quota fetch already
    // came back empty, not one that is still waiting for it: the pending state
    // paints placeholder rows and only its own tests should see them.
    state.quota.received_first_result = true;
    state.now = FIXED_NOW;
    state.focus_state.sidebar_focused = true;
    state.focus_state.focused_pane_id = Some("%1".into());
    state.notices.missing_hook_groups = vec![tmux_agent_sidebar::state::NoticesMissingHookGroup {
        agent: "claude".into(),
        hooks: vec!["Stop".into()],
    }];
    state
}

/// Select a pane by identity so selectable repository headers do not change a
/// fixture's intended pane-selection coverage.
pub fn select_pane(state: &mut AppState, pane_id: &str) {
    state.global.selected_pane_row = state
        .layout
        .pane_row_targets
        .iter()
        .position(|target| target.pane_id() == Some(pane_id))
        .expect("fixture pane must be visible");
}

pub fn assert_right_border_intact(output: &str) {
    for (i, line) in output.lines().enumerate() {
        if line.starts_with('│') || line.starts_with('╭') || line.starts_with('╰') {
            let trimmed = line.trim_end();
            assert!(
                trimmed.ends_with('│') || trimmed.ends_with('╮') || trimmed.ends_with('╯'),
                "Line {} missing right border: {:?}",
                i + 1,
                trimmed,
            );
        }
    }
}
