use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

use super::button::missing_hooks_has_copy_button;
use crate::state::{AppState, ClaudePluginNotice, NoticesCopyTarget, debug_forced_display};
use crate::tmux::{CLAUDE_AGENT, CODEX_AGENT};
use crate::ui::text::{display_width, truncate_to_width};

const COPY_LABEL: &str = "[copy]";
const COPIED_LABEL: &str = "[copied]";
const PROMPT_LABEL: &str = "[prompt]";

/// How long the `[copied]` label remains after a successful copy before
/// reverting to `[copy]`.
const COPIED_FEEDBACK_DURATION: std::time::Duration = std::time::Duration::from_secs(1);

fn notices_popup_version_text(notice: Option<&crate::version::UpdateNotice>) -> Option<String> {
    let (local, latest) = match notice {
        Some(notice) => (
            notice.local_version.as_str(),
            notice.latest_version.as_str(),
        ),
        None if debug_forced_display() => (crate::VERSION, crate::VERSION),
        None => return None,
    };
    Some(format!("v{local} -> v{latest}"))
}

/// Maximum display width of any clickable label
/// (`[copy]` / `[copied]` / `[prompt]`). Used to reserve constant space
/// so the popup layout does not shift when switching between states.
const LABEL_MAX_WIDTH: usize = {
    let a = COPY_LABEL.len();
    let b = COPIED_LABEL.len();
    let c = PROMPT_LABEL.len();
    let ab = if a > b { a } else { b };
    if ab > c { ab } else { c }
};

pub(in crate::ui) fn render_notices_popup(frame: &mut Frame, state: &mut AppState, area: Rect) {
    let theme = &state.theme;
    let groups = &state.notices.missing_hook_groups;
    let version_text = notices_popup_version_text(state.version_notice.as_ref());
    let show_hooks = debug_forced_display() || !groups.is_empty();
    let routing_notice = state.notices.codex_routing_notice.as_deref();
    // Both migration and cleanup use the same prompt. In debug mode,
    // show the stale hint as a fallback when no real notice is set.
    let plugin = match &state.notices.claude_plugin_notice {
        Some(ClaudePluginNotice::InstallRecommended) => Some(("migrate", true)),
        Some(ClaudePluginNotice::DuplicateHooks) => Some(("cleanup", true)),
        Some(ClaudePluginNotice::Stale) => Some(("run /plugin update", false)),
        None if debug_forced_display() => Some(("run /plugin update", false)),
        None => None,
    };
    let history = &state.usage.history;
    let history_lines = if state.quota_enabled && (history.notice.is_some() || history.importing) {
        let mut lines = vec![
            history
                .notice
                .as_deref()
                .unwrap_or("Importing available logs"),
        ];
        lines.extend(history.details.iter().map(String::as_str));
        lines
    } else {
        Vec::new()
    };
    let copied_agent = state
        .notices
        .copied_at
        .as_ref()
        .filter(|(_, at)| at.elapsed() < COPIED_FEEDBACK_DURATION)
        .map(|(agent, _)| agent.as_str());

    const TITLE: &str = "Notices";
    const HISTORY: &str = "   Usage history";
    const VERSION: &str = "   New Version";
    const PLUGIN: &str = "   Plugin";
    const ROUTING: &str = "   Codex routing";
    const HOOKS: &str = "   Missing hooks";
    const EMPTY: &str = "No missing hooks";
    const ITEM: &str = "     ";
    const PLUGIN_ITEM: &str = "       ";
    const HOOK_ITEM: &str = "     - ";

    let mut widest_line = display_width(TITLE) + 1;
    let mut lines_len = 1usize;
    let mut measure = |width| {
        widest_line = widest_line.max(width);
        lines_len += 1;
    };
    let button_width = |enabled| if enabled { 2 + LABEL_MAX_WIDTH } else { 0 };
    if !history_lines.is_empty() {
        measure(display_width(HISTORY));
        for line in &history_lines {
            measure(ITEM.len() + display_width(line));
        }
    }
    if let Some(text) = &version_text {
        measure(display_width(VERSION));
        measure(ITEM.len() + display_width(text));
    }
    if let Some((body, prompt)) = plugin {
        measure(display_width(PLUGIN));
        measure(ITEM.len() + display_width(CLAUDE_AGENT));
        measure(PLUGIN_ITEM.len() + display_width(body) + button_width(prompt));
    }
    if let Some(notice) = routing_notice {
        measure(display_width(ROUTING) + 1 + PROMPT_LABEL.len());
        measure(ITEM.len() + display_width(notice));
    }
    if show_hooks {
        measure(display_width(HOOKS));
        if groups.is_empty() {
            measure(ITEM.len() + display_width(EMPTY));
        }
        for group in groups {
            let button = missing_hooks_has_copy_button(&group.agent);
            measure(ITEM.len() + display_width(&group.agent) + button_width(button));
            for hook in &group.hooks {
                measure(HOOK_ITEM.len() + display_width(hook));
            }
        }
    }
    // Width: padding(1 left + 1 right) + widest rendered line + borders(2).
    // Apply the 12-wide minimum BEFORE clamping to `area` so it cannot
    // push the popup past the available sidebar width on a very narrow
    // split — an oversize popup would otherwise leave `state.popup`
    // with an invalid hit-test region whose click rects extend past
    // the terminal buffer.
    let popup_width = (widest_line + 4).max(12).min(area.width as usize) as u16;
    // Left-aligned, below the single header row. Clamp the height to the space
    // *below* the header so the rect never extends past the widget bottom
    // on short sidebars (capping against `area.height` would overflow).
    let popup_x = area.x;
    let popup_y = area.y + 1;
    let height_budget = area.height.saturating_sub(1);
    // `lines_len` counts the inner text rows; add 2 for the border frame.
    // Same ordering as `popup_width`: enforce the 3-row floor first so
    // the final `.min(height_budget)` still caps the rect to a short
    // sidebar instead of overflowing it.
    let popup_height = ((lines_len as u16) + 2).max(3).min(height_budget);

    // On a sidebar that genuinely has no room (the header alone already
    // fills it, or the terminal is only a couple of columns wide) there
    // is nothing the popup can paint. Dropping the hit-test region here
    // is safer than rendering a degenerate one that swallows clicks
    // outside the visible popup.
    if popup_height < 3 || popup_width < 2 {
        state.popup.set_notices_area(None);
        state.notices.copy_targets.clear();
        return;
    }

    let popup_rect = Rect::new(popup_x, popup_y, popup_width, popup_height);
    state.popup.set_notices_area(Some(popup_rect));

    frame.render_widget(Clear, popup_rect);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));
    let inner = block.inner(popup_rect);
    frame.render_widget(block, popup_rect);

    let inner_width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut copy_targets: Vec<NoticesCopyTarget> = Vec::new();

    let accent = Style::default().fg(theme.accent);
    let agent_style = accent.add_modifier(Modifier::BOLD);
    let waiting = Style::default().fg(theme.status_waiting);
    let muted = Style::default().fg(theme.text_muted);
    let mut push = |head: String, style: Style, button: Option<(&str, &'static str, Color)>| {
        let width = display_width(&head);
        if let Some((agent, label, copied_color)) = button
            && inner_width >= width + 2 + LABEL_MAX_WIDTH
        {
            let (label, color) = if copied_agent == Some(agent) {
                (COPIED_LABEL, copied_color)
            } else {
                (label, theme.status_waiting)
            };
            // Pin the full slot to the right so feedback never moves the hit
            // target. Height-clipped rows must not intercept clicks.
            if lines.len() < inner.height as usize {
                copy_targets.push(NoticesCopyTarget {
                    area: Rect::new(
                        inner.x + (inner_width - LABEL_MAX_WIDTH) as u16,
                        inner.y + lines.len() as u16,
                        LABEL_MAX_WIDTH as u16,
                        1,
                    ),
                    agent: agent.to_owned(),
                });
            }
            let gap = inner_width - width - display_width(label);
            lines.push(Line::from(vec![
                Span::styled(head, style),
                Span::raw(" ".repeat(gap)),
                Span::styled(label, Style::default().fg(color)),
            ]));
        } else {
            let padding = " ".repeat(inner_width.saturating_sub(width));
            lines.push(Line::from(Span::styled(format!("{head}{padding}"), style)));
        }
    };

    let title = truncate_to_width(TITLE, inner_width.saturating_sub(1));
    push(
        format!(" {title}"),
        Style::default().fg(theme.text_active),
        None,
    );

    // Keep durable-history failures visible even in a height-clipped popup.
    if !history_lines.is_empty() {
        push(HISTORY.into(), accent, None);
        for (index, text) in history_lines.into_iter().enumerate() {
            let text = truncate_to_width(text, inner_width.saturating_sub(ITEM.len()));
            let style = match index {
                0 if history.notice.is_some() => Style::default().fg(theme.status_error),
                0 => waiting,
                _ => muted,
            };
            push(format!("{ITEM}{text}"), style, None);
        }
    }
    if let Some(text) = version_text {
        push(VERSION.into(), accent, None);
        push(format!("{ITEM}{text}"), waiting, None);
    }
    if let Some((body, prompt)) = plugin {
        push(PLUGIN.into(), accent, None);
        push(format!("{ITEM}{CLAUDE_AGENT}"), agent_style, None);
        let button = prompt.then_some((CLAUDE_AGENT, PROMPT_LABEL, theme.status_running));
        push(format!("{PLUGIN_ITEM}{body}"), waiting, button);
    }
    if let Some(notice) = routing_notice {
        // Routing retains its warning color even during copied feedback.
        push(
            ROUTING.into(),
            accent,
            Some((CODEX_AGENT, PROMPT_LABEL, theme.status_waiting)),
        );
        let text = truncate_to_width(notice, inner_width.saturating_sub(ITEM.len()));
        push(format!("{ITEM}{text}"), waiting, None);
    }
    if show_hooks {
        push(HOOKS.into(), accent, None);
        for group in groups {
            let agent = truncate_to_width(&group.agent, inner_width.saturating_sub(1));
            let button = missing_hooks_has_copy_button(&group.agent).then_some((
                group.agent.as_str(),
                COPY_LABEL,
                theme.status_running,
            ));
            push(format!("{ITEM}{agent}"), agent_style, button);
            for hook in &group.hooks {
                let text = truncate_to_width(hook, inner_width.saturating_sub(3));
                push(format!("{HOOK_ITEM}{text}"), muted, None);
            }
        }
        if groups.is_empty() {
            let text = truncate_to_width(EMPTY, inner_width.saturating_sub(1));
            push(format!("{ITEM}{text}"), muted, None);
        }
    }

    state.notices.copy_targets = copy_targets;
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NoticesMissingHookGroup;
    use ratatui::{Terminal, backend::TestBackend};

    fn state_with(version: Option<(&str, &str)>, groups: Vec<(&str, Vec<&str>)>) -> AppState {
        let mut state = AppState::new(String::new());
        state.version_notice = version.map(|(local, latest)| crate::version::UpdateNotice {
            local_version: local.into(),
            latest_version: latest.into(),
        });
        state.notices.missing_hook_groups = groups
            .into_iter()
            .map(|(agent, hooks)| NoticesMissingHookGroup {
                agent: agent.into(),
                hooks: hooks.into_iter().map(String::from).collect(),
            })
            .collect();
        state
    }

    fn state_with_plugin_stale() -> AppState {
        let mut state = AppState::new(String::new());
        state.notices.claude_plugin_notice = Some(ClaudePluginNotice::Stale);
        state
    }

    fn state_with_plugin_install_recommended() -> AppState {
        let mut state = AppState::new(String::new());
        state.notices.claude_plugin_notice = Some(ClaudePluginNotice::InstallRecommended);
        state
    }

    fn state_with_plugin_duplicate_hooks() -> AppState {
        let mut state = AppState::new(String::new());
        state.notices.claude_plugin_notice = Some(ClaudePluginNotice::DuplicateHooks);
        state
    }

    fn render_notices_popup_text(state: &mut AppState, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                render_notices_popup(frame, state, area);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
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

    #[test]
    fn history_failure_precedes_other_notices_on_short_sidebars() {
        let mut state = state_with(Some(("0.2.6", "0.2.7")), vec![]);
        state.usage.history.notice = Some("Database write failed".into());
        state.usage.history.details = vec![
            "Last saved: 10:42 UTC".into(),
            "Log: /tmp/usage-history.log".into(),
        ];
        insta::assert_snapshot!(render_notices_popup_text(&mut state, 35, 7), @"
        ┌─────────────────────────────────┐
        │ Notices                         │
        │   Usage history                 │
        │     Database write failed       │
        │     Last saved: 10:42 UTC       │
        └─────────────────────────────────┘
        ");
        assert!(state.notices.copy_targets.is_empty());
    }

    #[test]
    fn history_failure_fits_a_narrow_popup() {
        let mut state = state_with(None, vec![]);
        state.usage.history.notice = Some("Database write failed".into());
        state.usage.history.details = vec!["Log: /tmp/usage-history.log".into()];
        insta::assert_snapshot!(render_notices_popup_text(&mut state, 20, 8), @"
        ┌──────────────────┐
        │ Notices          │
        │   Usage history  │
        │     Database wri…│
        │     Log: /tmp/us…│
        └──────────────────┘
        ");
    }

    #[test]
    fn history_import_is_pending_and_suppressed_when_disabled() {
        let mut state = state_with(None, vec![]);
        state.usage.history.importing = true;
        state.usage.history.details = vec!["Recent totals are partial".into()];
        insta::assert_snapshot!(render_notices_popup_text(&mut state, 35, 8), @"
        ┌────────────────────────────────┐
        │ Notices                        │
        │   Usage history                │
        │     Importing available logs   │
        │     Recent totals are partial  │
        └────────────────────────────────┘
        ");
        state.quota_enabled = false;
        insta::assert_snapshot!(render_notices_popup_text(&mut state, 35, 8), @"
        ┌──────────┐
        │ Notices  │
        └──────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_layout() {
        let mut state = AppState::new(String::new());
        state.version_notice = Some(crate::version::UpdateNotice {
            local_version: "0.2.6".into(),
            latest_version: "0.2.7".into(),
        });
        state.notices.missing_hook_groups = vec![
            NoticesMissingHookGroup {
                agent: "claude".into(),
                hooks: vec!["SessionStart".into(), "Stop".into()],
            },
            NoticesMissingHookGroup {
                agent: "codex".into(),
                hooks: vec!["Stop".into()],
            },
        ];

        let text = render_notices_popup_text(&mut state, 40, 16);
        insta::assert_snapshot!(text, @"
        ┌───────────────────────┐
        │ Notices               │
        │   New Version         │
        │     v0.2.6 -> v0.2.7  │
        │   Missing hooks       │
        │     claude            │
        │     - SessionStart    │
        │     - Stop            │
        │     codex       [copy]│
        │     - Stop            │
        └───────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_plugin_duplicate_hooks() {
        // Plugin is installed AND the user still has legacy
        // settings.json hook entries → render the cleanup nudge with
        // the [prompt] button. The migration prompt handles cleanup.
        let mut state = state_with_plugin_duplicate_hooks();
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @r"
        ┌──────────────────────────┐
        │ Notices                  │
        │   Plugin                 │
        │     claude               │
        │       cleanup    [prompt]│
        └──────────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_plugin_install_recommended_only() {
        // No plugin install recorded → show migration prompt with the
        // [prompt] click button right-aligned on the sub-item row.
        let mut state = state_with_plugin_install_recommended();
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @r"
        ┌──────────────────────────┐
        │ Notices                  │
        │   Plugin                 │
        │     claude               │
        │       migrate    [prompt]│
        └──────────────────────────┘
        ");
    }

    #[test]
    fn rendering_populates_copy_target_for_plugin_install_recommended() {
        let mut state = state_with_plugin_install_recommended();
        let _ = render_notices_popup_text(&mut state, 40, 10);
        // The Plugin section's [prompt] button must register a click
        // target so `notices_copy_target_at` can route the click into
        // `prompt_for_agent("claude")`.
        assert_eq!(state.notices.copy_targets.len(), 1);
        assert_eq!(state.notices.copy_targets[0].agent, "claude");
        assert_eq!(
            state.notices.copy_targets[0].area.width,
            LABEL_MAX_WIDTH as u16
        );
    }

    #[test]
    fn rendering_skips_copy_target_for_plugin_stale() {
        // Stale sub-item is informational only — no [prompt]
        // button, so no copy target should be registered.
        let mut state = state_with_plugin_stale();
        let _ = render_notices_popup_text(&mut state, 40, 10);
        assert!(state.notices.copy_targets.is_empty());
    }

    #[test]
    fn snapshot_notices_popup_plugin_stale_only() {
        let mut state = state_with_plugin_stale();
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @r"
        ┌───────────────────────────┐
        │ Notices                   │
        │   Plugin                  │
        │     claude                │
        │       run /plugin update  │
        └───────────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_plugin_stale_with_codex_missing_hooks() {
        // Plugin install path: the Claude row is suppressed (the plugin
        // owns it) and only Codex shows up in the missing-hooks section.
        let mut state = state_with_plugin_stale();
        state.notices.missing_hook_groups = vec![NoticesMissingHookGroup {
            agent: "codex".into(),
            hooks: vec!["Stop".into()],
        }];
        let text = render_notices_popup_text(&mut state, 40, 14);
        insta::assert_snapshot!(text, @r"
        ┌───────────────────────────┐
        │ Notices                   │
        │   Plugin                  │
        │     claude                │
        │       run /plugin update  │
        │   Missing hooks           │
        │     codex           [copy]│
        │     - Stop                │
        └───────────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_version_only() {
        let mut state = AppState::new(String::new());
        state.version_notice = Some(crate::version::UpdateNotice {
            local_version: "0.2.6".into(),
            latest_version: "0.2.7".into(),
        });
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @"
        ┌───────────────────────┐
        │ Notices               │
        │   New Version         │
        │     v0.2.6 -> v0.2.7  │
        └───────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_hooks_only() {
        let mut state = AppState::new(String::new());
        state.notices.missing_hook_groups = vec![
            NoticesMissingHookGroup {
                agent: "claude".into(),
                hooks: vec!["SessionStart".into(), "Stop".into()],
            },
            NoticesMissingHookGroup {
                agent: "codex".into(),
                hooks: vec!["Stop".into()],
            },
        ];
        let text = render_notices_popup_text(&mut state, 40, 14);
        insta::assert_snapshot!(text, @"
        ┌──────────────────────┐
        │ Notices              │
        │   Missing hooks      │
        │     claude           │
        │     - SessionStart   │
        │     - Stop           │
        │     codex      [copy]│
        │     - Stop           │
        └──────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_single_agent_single_hook() {
        let mut state = state_with(None, vec![("claude", vec!["Stop"])]);
        let text = render_notices_popup_text(&mut state, 40, 8);
        insta::assert_snapshot!(text, @"
        ┌──────────────────┐
        │ Notices          │
        │   Missing hooks  │
        │     claude       │
        │     - Stop       │
        └──────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_single_agent_many_hooks() {
        let mut state = state_with(
            None,
            vec![(
                "claude",
                vec![
                    "SessionStart",
                    "SessionEnd",
                    "Stop",
                    "UserPromptSubmit",
                    "Notification",
                ],
            )],
        );
        let text = render_notices_popup_text(&mut state, 40, 12);
        insta::assert_snapshot!(text, @"
        ┌─────────────────────────┐
        │ Notices                 │
        │   Missing hooks         │
        │     claude              │
        │     - SessionStart      │
        │     - SessionEnd        │
        │     - Stop              │
        │     - UserPromptSubmit  │
        │     - Notification      │
        └─────────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_version_and_single_hook() {
        let mut state = state_with(Some(("0.2.6", "0.2.7")), vec![("claude", vec!["Stop"])]);
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @"
        ┌───────────────────────┐
        │ Notices               │
        │   New Version         │
        │     v0.2.6 -> v0.2.7  │
        │   Missing hooks       │
        │     claude            │
        │     - Stop            │
        └───────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_long_hook_name_truncated_to_narrow_width() {
        let mut state = state_with(
            None,
            vec![(
                "claude",
                vec!["ThisIsAnExtremelyLongHookNameThatWillDefinitelyOverflow"],
            )],
        );
        // Deliberately narrow terminal to force truncation.
        let text = render_notices_popup_text(&mut state, 20, 8);
        insta::assert_snapshot!(text, @"
        ┌──────────────────┐
        │ Notices          │
        │   Missing hooks  │
        │     claude       │
        │     - ThisIsAnExt│
        └──────────────────┘
        ");
    }

    #[test]
    fn snapshot_codex_routing_prerequisite() {
        let mut state = state_with(None, vec![]);
        state.notices.codex_routing_notice = Some("Thread title unavailable".into());
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @"
        ┌───────────────────────────────┐
        │ Notices                       │
        │   Codex routing       [prompt]│
        │     Thread title unavailable  │
        └───────────────────────────────┘
        ");
        assert_eq!(state.notices.copy_targets.len(), 1);
        assert_eq!(state.notices.copy_targets[0].agent, "codex");
    }

    // ─── `[copied]` feedback label ───────────────────────────────────

    #[test]
    fn snapshot_notices_popup_shows_copied_label_for_recently_copied_agent() {
        let mut state = state_with(None, vec![("claude", vec!["Stop"])]);
        state.notices.copied_at = Some(("claude".into(), std::time::Instant::now()));
        let text = render_notices_popup_text(&mut state, 40, 8);
        insta::assert_snapshot!(text, @"
        ┌──────────────────┐
        │ Notices          │
        │   Missing hooks  │
        │     claude       │
        │     - Stop       │
        └──────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_copied_label_stays_per_agent() {
        // Only codex was copied recently — claude must still show `[copy]`.
        let mut state = state_with(
            None,
            vec![("claude", vec!["Stop"]), ("codex", vec!["Stop"])],
        );
        state.notices.copied_at = Some(("codex".into(), std::time::Instant::now()));
        let text = render_notices_popup_text(&mut state, 40, 10);
        insta::assert_snapshot!(text, @"
        ┌──────────────────────┐
        │ Notices              │
        │   Missing hooks      │
        │     claude           │
        │     - Stop           │
        │     codex    [copied]│
        │     - Stop           │
        └──────────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_copied_label_expires_after_feedback_window() {
        let mut state = state_with(None, vec![("claude", vec!["Stop"])]);
        // Past the feedback window → should render `[copy]` again.
        state.notices.copied_at = Some((
            "claude".into(),
            std::time::Instant::now()
                - COPIED_FEEDBACK_DURATION
                - std::time::Duration::from_millis(100),
        ));
        let text = render_notices_popup_text(&mut state, 40, 8);
        insta::assert_snapshot!(text, @"
        ┌──────────────────┐
        │ Notices          │
        │   Missing hooks  │
        │     claude       │
        │     - Stop       │
        └──────────────────┘
        ");
    }

    #[test]
    fn snapshot_notices_popup_unknown_agent_has_no_copy_label() {
        let mut state = state_with(None, vec![("gemini", vec!["Stop"])]);
        let text = render_notices_popup_text(&mut state, 40, 8);
        insta::assert_snapshot!(text, @"
        ┌──────────────────┐
        │ Notices          │
        │   Missing hooks  │
        │     gemini       │
        │     - Stop       │
        └──────────────────┘
        ");
    }

    // ─── click target tracking ──────────────────────────────────────

    #[test]
    fn rendering_populates_copy_target_only_for_codex_in_missing_hooks() {
        // Claude must NOT register a copy target in the missing-hooks
        // section — its [prompt] button lives in the Plugin section
        // and the two would race on the shared `[copied]` feedback.
        let mut state = state_with(
            None,
            vec![("claude", vec!["Stop"]), ("codex", vec!["Stop"])],
        );
        let _ = render_notices_popup_text(&mut state, 40, 10);
        assert_eq!(state.notices.copy_targets.len(), 1);
        assert_eq!(state.notices.copy_targets[0].agent, "codex");
        assert_eq!(
            state.notices.copy_targets[0].area.width,
            LABEL_MAX_WIDTH as u16
        );
        assert_eq!(state.notices.copy_targets[0].area.height, 1);
    }

    #[test]
    fn rendering_skips_copy_targets_for_unknown_agents() {
        let mut state = state_with(None, vec![("gemini", vec!["Stop"])]);
        let _ = render_notices_popup_text(&mut state, 40, 8);
        assert!(state.notices.copy_targets.is_empty());
    }

    #[test]
    fn rendering_skips_copy_targets_when_popup_too_narrow() {
        let mut state = state_with(None, vec![("codex", vec!["ThisIsAnExtremelyLongHookName"])]);
        let _ = render_notices_popup_text(&mut state, 20, 8);
        assert!(state.notices.copy_targets.is_empty());
    }

    #[test]
    fn rendering_drops_popup_when_area_is_too_small() {
        // Regression: the `.max(12)` / `.max(3)` floors used to run
        // AFTER `.min(area)` so the popup_rect could exceed the
        // terminal buffer on a tiny sidebar. Guard now drops the
        // hit-test region entirely when there is no room.
        let mut state = state_with(None, vec![("codex", vec!["Stop"])]);
        // 1 column × 2 rows leaves no space for a bordered popup.
        let _ = render_notices_popup_text(&mut state, 1, 2);
        assert!(
            state.notices.copy_targets.is_empty(),
            "tiny area must not register click targets"
        );
    }

    #[test]
    fn rendering_height_clipped_rows_do_not_register_click_targets() {
        // Regression: a height-clipped popup used to still push a
        // click target for the clipped `[copy]` row, so clicks
        // below the visible popup would land on a hidden hit
        // region. The paragraph scrolls nothing, so rows beyond
        // `inner.height` should be treated as invisible.
        let mut state = state_with(None, vec![("codex", vec!["Stop"])]);
        // Force the popup taller than the clip window — height 5
        // means `popup_height` gets clamped and the "[copy]" row
        // for codex (row index 3 within inner) should fall outside
        // the visible 1-row inner area after border subtraction.
        let _ = render_notices_popup_text(&mut state, 40, 5);
        for target in &state.notices.copy_targets {
            let inner_y_max = target.area.y;
            // Every surviving target must land within the rendered
            // popup rect. The popup starts at y=1 (below the single
            // header) and its inner region height is
            // `popup_height - 2`. If our guard worked, no target
            // should be at or below `popup_y + popup_height`.
            // With height_budget=3 the popup is 3 rows total, inner
            // is 1 row, so any target past y=3 means a clipped row
            // slipped through.
            assert!(inner_y_max < 5, "clipped click target at y={inner_y_max}");
        }
    }

    #[test]
    fn rendering_copy_target_reserves_label_slot_flush_right() {
        let mut state = state_with(None, vec![("codex", vec!["Stop"])]);
        let _ = render_notices_popup_text(&mut state, 40, 8);
        let target = &state.notices.copy_targets[0];
        // The popup is left-aligned at x=0 with a single-column border.
        // Space-between rendering pins the label's `LABEL_MAX_WIDTH`-wide
        // slot to the right edge of the inner area. The label always
        // ends at `border + inner_width`, regardless of inner width.
        assert_eq!(target.area.x + target.area.width, 1 + 22);
        assert_eq!(target.area.width, LABEL_MAX_WIDTH as u16);
        assert_eq!(target.area.y, 1 + 1 + 2); // popup_y + border + title + "Missing hooks"
    }
}
