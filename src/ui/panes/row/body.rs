use ratatui::{
    style::Style,
    text::{Line, Span},
};

use super::ctx::RowCtx;
use crate::event::BackgroundTask;
use crate::tmux::{PaneInfo, PaneStatus};
use crate::ui::text::{
    display_width, truncate_to_width, wait_reason_label, wrap_text, wrap_text_char,
};

pub(super) fn task_progress_row(
    progress: &crate::activity::TaskProgress,
    ctx: &RowCtx,
) -> Line<'static> {
    use crate::activity::TaskStatus;
    let mut icons = String::with_capacity(progress.tasks.len() * 3);
    for (_, status) in &progress.tasks {
        let ch = match status {
            TaskStatus::Completed => "✔",
            TaskStatus::InProgress => "◼",
            TaskStatus::Pending => "◻",
        };
        icons.push_str(ch);
    }
    let summary = format!(
        "  {} {}/{}",
        icons,
        progress.completed_count(),
        progress.total()
    );
    let summary_dw = display_width(&summary);
    let task_color = ctx.theme.task_progress;
    ctx.row_line(
        vec![Span::styled(
            summary,
            ctx.apply_bg(Style::default().fg(task_color)),
        )],
        summary_dw,
    )
}

pub(super) fn subagent_row(subagents: &[String], i: usize, ctx: &RowCtx) -> Line<'static> {
    let sa = &subagents[i];
    let theme = ctx.theme;
    let subagent_color = theme.subagent;
    let tree_color = theme.text_muted;
    let last_idx = subagents.len() - 1;

    let connector = if i == last_idx { "└ " } else { "├ " };
    let numbered = if sa.contains('#') {
        sa.clone()
    } else {
        format!("{} #{}", sa, i + 1)
    };
    let prefix = format!("  {}", connector);
    let prefix_dw = display_width(&prefix);
    let max_sa_w = ctx.inner_width.saturating_sub(prefix_dw);
    let truncated_sa = truncate_to_width(&numbered, max_sa_w);
    let text_dw = prefix_dw + display_width(&truncated_sa);
    ctx.row_line(
        vec![
            Span::styled(prefix, ctx.apply_bg(Style::default().fg(tree_color))),
            Span::styled(
                truncated_sa,
                ctx.apply_bg(Style::default().fg(subagent_color)),
            ),
        ],
        text_dw,
    )
}

pub(super) fn background_task_row(task: &BackgroundTask, ctx: &RowCtx) -> Line<'static> {
    let label = if task.label.is_empty() {
        task.kind.clone()
    } else {
        format!("{} · {}", task.kind, task.label)
    };
    let text = truncate_to_width(&format!("  ↳ {label}"), ctx.inner_width);
    let width = display_width(&text);
    ctx.row_line(
        vec![Span::styled(
            text,
            ctx.apply_bg(Style::default().fg(ctx.theme.status_background)),
        )],
        width,
    )
}

pub(super) fn shows_wait_reason(wait_reason: &str) -> bool {
    !wait_reason.is_empty()
        && !matches!(
            wait_reason,
            crate::tmux::WAIT_REASON_RESPONSE_READY | crate::tmux::WAIT_REASON_RESPONSE_REVIEWING
        )
}

pub(super) fn wait_reason_row(
    wait_reason: &str,
    status: &PaneStatus,
    ctx: &RowCtx,
) -> Line<'static> {
    let reason = wait_reason_label(wait_reason);
    let text = format!("  {}", reason);
    let text_dw = display_width(&text);
    let reason_color = if matches!(status, PaneStatus::Error) {
        ctx.theme.status_error
    } else {
        ctx.theme.wait_reason
    };
    ctx.row_line(
        vec![Span::styled(
            text,
            ctx.apply_bg(Style::default().fg(reason_color)),
        )],
        text_dw,
    )
}

pub(super) fn background_hint_row(ctx: &RowCtx, cmd: &str) -> Line<'static> {
    const PREFIX: &str = "  $ ";
    let room = ctx.inner_width.saturating_sub(display_width(PREFIX));
    let shown = truncate_to_width(cmd.trim(), room);
    let text = format!("{PREFIX}{shown}");
    let text_dw = display_width(&text);
    ctx.row_line(
        vec![Span::styled(
            text,
            ctx.apply_bg(Style::default().fg(ctx.theme.status_running)),
        )],
        text_dw,
    )
}

pub(super) fn wrap_prompt(pane: &PaneInfo, width: usize, max_lines: usize) -> Vec<String> {
    if !pane.session_name.is_empty() {
        wrap_text_char(&pane.session_name, width, max_lines)
    } else if pane.prompt_is_response {
        wrap_text_char(&pane.prompt, width, max_lines)
    } else {
        wrap_text(&pane.prompt, width, max_lines)
    }
}

pub(super) fn prompt_row(pane: &PaneInfo, ctx: &RowCtx, index: usize, text: &str) -> Line<'static> {
    let theme = ctx.theme;
    let prompt_color = if ctx.active {
        theme.text_active
    } else {
        theme.text_inactive
    };
    let style = ctx.apply_bg(Style::default().fg(prompt_color));
    if pane.session_name.is_empty() && pane.prompt_is_response && index == 0 {
        ctx.row_line(
            vec![
                Span::styled(
                    "› ",
                    ctx.apply_bg(Style::default().fg(theme.response_arrow)),
                ),
                Span::styled(text.to_owned(), style),
            ],
            2 + display_width(text),
        )
    } else {
        let text = format!("  {text}");
        let width = display_width(&text);
        ctx.row_line(vec![Span::styled(text, style)], width)
    }
}
