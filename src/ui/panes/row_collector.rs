use std::ops::Range;

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use super::{SPAWN_BUTTON, row};
use crate::group::{PaneGitInfo, RepoGroup};
use crate::state::{AppState, Focus};
use crate::tmux::PaneInfo;
use crate::ui::text::{display_width, truncate_to_width};

enum Row<'a> {
    Header(&'a RepoGroup, usize),
    Pane(&'a PaneInfo, &'a PaneGitInfo),
}

/// Frame-local references and absolute line numbers, before viewport clipping.
pub(super) struct RowPlan<'a> {
    state: &'a AppState,
    width: usize,
    // Absolute first line of each header or pane, in display order.
    rows: Vec<(usize, Row<'a>)>,
    pub line_to_row: Vec<Option<usize>>,
    repo_fold_lines: Vec<(usize, String)>,
    pub selected: Option<Range<usize>>,
    expanded_prompt: Vec<String>,
}

pub(super) fn measure(
    state: &AppState,
    width: u16,
    mut line_to_row: Vec<Option<usize>>,
) -> RowPlan<'_> {
    line_to_row.clear();
    let mut rows =
        Vec::with_capacity(state.layout.pane_row_targets.len() + state.repo_groups.len());
    let mut repo_fold_lines = Vec::new();
    let cursor = (state.focus_state.sidebar_focused && state.focus_state.focus == Focus::Panes)
        .then_some(state.global.selected_pane_row);
    let mut selected = None;
    let mut expanded_prompt = Vec::new();
    let mut row_index = 0;
    let width = usize::from(width);

    for group in state.ordered_visible_repo_groups() {
        let start = line_to_row.len();
        let idle_count = state.repo_idle_count(group);
        let collapsed = if idle_count > 0 {
            let repo_id = group.id();
            repo_fold_lines.push((start, repo_id.to_string()));
            state.repo_idle_collapsed(repo_id)
        } else {
            false
        };
        rows.push((
            start,
            Row::Header(group, if collapsed { idle_count } else { 0 }),
        ));
        line_to_row.push(collapsed.then_some(row_index));
        if collapsed {
            if cursor == Some(row_index) {
                selected = Some(start..line_to_row.len());
            }
            row_index += 1;
        }

        for (pane, git) in &group.panes {
            if !state.pane_visible_in_repo(pane, collapsed) {
                continue;
            }
            let start = line_to_row.len();
            let is_selected = cursor == Some(row_index);
            let progress = state.pane_task_progress(&pane.pane_id);
            if is_selected {
                expanded_prompt = row::expanded_prompt(pane, width);
            }
            let expanded = is_selected.then_some(expanded_prompt.as_slice());
            let height = row::logical_lines(pane, progress, width, expanded).count();
            rows.push((start, Row::Pane(pane, git)));
            line_to_row.resize(start + height, Some(row_index));
            if is_selected {
                selected = Some(start..line_to_row.len());
            }
            row_index += 1;
        }
    }

    RowPlan {
        state,
        width,
        rows,
        line_to_row,
        repo_fold_lines,
        selected,
        expanded_prompt,
    }
}

#[derive(Debug, Default)]
pub(super) struct CollectedRows {
    pub lines: Vec<Line<'static>>,
    pub line_to_row: Vec<Option<usize>>,
    pub repo_fold_lines: Vec<(usize, String)>,
    pub pending_spawn: Vec<(usize, String, String)>,
    pub pending_remove: Vec<(usize, u16, String)>,
}

impl RowPlan<'_> {
    pub(super) fn render(self, viewport: Range<usize>) -> CollectedRows {
        let state = self.state;
        let total = self.line_to_row.len();
        let mut collected = CollectedRows {
            line_to_row: self.line_to_row,
            repo_fold_lines: self.repo_fold_lines,
            ..CollectedRows::default()
        };
        if viewport.is_empty() || viewport.start >= total {
            return collected;
        }
        // The first visible line can be in the middle of a multi-line pane.
        let first = self
            .rows
            .partition_point(|(start, _)| *start <= viewport.start)
            - 1;
        let width = self.width;
        collected
            .lines
            .reserve(viewport.len().min(total - viewport.start));
        for &(start, ref row) in &self.rows[first..] {
            if start >= viewport.end {
                break;
            }
            let selected = self.selected.as_ref().is_some_and(|s| s.start == start);
            let (pane, git_info) = match *row {
                Row::Header(group, folded) => {
                    collected.header(state, group, folded, selected, start, width);
                    continue;
                }
                Row::Pane(pane, git) => (pane, git),
            };

            let pane_state = state.pane_state(&pane.pane_id);
            let visible = viewport.start.saturating_sub(start)..viewport.end - start;
            row::PaneRow {
                pane,
                git_info,
                ports: pane_state.map(|s| s.ports.as_slice()),
                task_progress: pane_state.and_then(|s| s.task_progress.as_ref()),
                selected_prompt: selected.then_some(self.expanded_prompt.as_slice()),
                active: state.focus_state.focused_pane_id.as_ref() == Some(&pane.pane_id),
                width,
                icons: &state.icons,
                theme: &state.theme,
                now: state.now,
            }
            .render(visible, &mut collected.lines);

            // Only a visible status row owns a remove target.
            if start >= viewport.start
                && pane.sidebar_spawned
                && git_info.is_worktree
                && let Some(x) =
                    row::sidebar_remove_marker_col(git_info, true, width.saturating_sub(2))
            {
                collected
                    .pending_remove
                    .push((start, x, pane.pane_id.clone()));
            }
        }
        collected
    }
}

impl CollectedRows {
    fn header(
        &mut self,
        state: &AppState,
        group: &RepoGroup,
        idle_count: usize,
        header_selected: bool,
        start: usize,
        width: usize,
    ) {
        let theme = &state.theme;
        let group_has_focused_pane = state
            .focus_state
            .focused_pane_id
            .as_ref()
            .is_some_and(|fid| group.panes.iter().any(|(p, _)| p.pane_id == *fid));

        // Plain repo header at column 0, with a `[+]` spawn button
        // right-aligned on the same row. Only rendered when the group
        // has a resolved repo_root — panes outside a git repo get a
        // plain title.
        let title = &group.name;
        let title_color = if group_has_focused_pane {
            theme.accent
        } else {
            theme.session_header
        };
        let repo_root = group
            .panes
            .iter()
            .find_map(|(_, git)| git.repo_root.as_ref());
        let suffix = if idle_count > 0 {
            format!(
                " ▸ {} {idle_count}",
                state.icons.status_icon(&crate::tmux::PaneStatus::Idle)
            )
        } else {
            String::new()
        };
        let button_width = usize::from(repo_root.is_some()) * SPAWN_BUTTON.len();
        let button_reserve = button_width + usize::from(repo_root.is_some());
        let title_budget = width
            .saturating_sub(button_reserve)
            .saturating_sub(display_width(&suffix));
        let title = truncate_to_width(title, title_budget);
        let title_style = if header_selected {
            Style::default()
                .fg(theme.text_active)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(title_color)
        };
        let mut spans = vec![Span::styled(title, title_style)];
        // A complete fold count is more useful than a clipped arrow/number.
        if display_width(&suffix) + button_reserve <= width {
            spans.push(Span::styled(suffix, title_style));
        }
        let used = spans
            .iter()
            .map(|span| display_width(&span.content))
            .sum::<usize>();
        if let Some(root) = repo_root {
            self.pending_spawn
                .push((start, group.name.clone(), root.clone()));
            spans.push(Span::styled(
                " ".repeat(width.saturating_sub(used + button_width)),
                title_style,
            ));
            spans.push(Span::styled(
                SPAWN_BUTTON,
                Style::default().fg(if group_has_focused_pane {
                    theme.accent
                } else {
                    theme.text_active
                }),
            ));
        } else if header_selected {
            spans.push(Span::styled(
                " ".repeat(width.saturating_sub(used)),
                title_style,
            ));
        }
        self.lines.push(Line::from(spans));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::{PaneGitInfo, RepoGroup};
    use crate::state::{AppState, StatusFilter};
    use crate::tmux::{PaneInfo, PaneStatus};

    fn collect(state: &AppState, width: u16) -> CollectedRows {
        measure(state, width, Vec::new()).render(0..usize::MAX)
    }

    fn make_pane(id: &str, status: PaneStatus) -> PaneInfo {
        PaneInfo {
            status,
            path: "/tmp/repo".into(),
            ..crate::tmux::test_pane(id)
        }
    }

    #[test]
    fn collect_empty_repo_groups_produces_no_lines() {
        let state = AppState::new("%0".into());
        let collected = collect(&state, 40);
        assert!(collected.lines.is_empty());
        assert!(collected.line_to_row.is_empty());
        assert!(collected.pending_spawn.is_empty());
        assert!(collected.pending_remove.is_empty());
    }

    #[test]
    fn collect_skips_group_when_status_filter_excludes_all_panes() {
        let mut state = AppState::new("%0".into());
        // The group has only Running panes, so filter to Waiting to drop them all.
        state.global.status_filter = StatusFilter::Waiting;
        state.repo_groups = vec![RepoGroup {
            name: "repo".into(),
            has_focus: false,
            panes: vec![(make_pane("%1", PaneStatus::Running), PaneGitInfo::default())],
        }];
        let collected = collect(&state, 40);
        assert!(collected.lines.is_empty());
        assert!(collected.pending_spawn.is_empty());
    }

    #[test]
    fn collect_records_pending_spawn_when_repo_root_present() {
        let mut state = AppState::new("%0".into());
        let git_info = PaneGitInfo {
            repo_root: Some("/tmp/repo".into()),
            branch: None,
            is_worktree: false,
            worktree_name: None,
        };
        state.repo_groups = vec![RepoGroup {
            name: "repo".into(),
            has_focus: false,
            panes: vec![(make_pane("%1", PaneStatus::Running), git_info)],
        }];
        let collected = collect(&state, 40);
        assert_eq!(
            collected.pending_spawn.len(),
            1,
            "groups with a repo_root should emit a spawn target"
        );
        assert_eq!(collected.pending_spawn[0].1, "repo");
        assert_eq!(collected.pending_spawn[0].2, "/tmp/repo");
        // At least the header plus one pane row should have been pushed.
        assert!(!collected.lines.is_empty());
    }

    #[test]
    fn collect_no_pending_spawn_without_repo_root() {
        let mut state = AppState::new("%0".into());
        state.repo_groups = vec![RepoGroup {
            name: "raw-path".into(),
            has_focus: false,
            panes: vec![(make_pane("%1", PaneStatus::Running), PaneGitInfo::default())],
        }];
        let collected = collect(&state, 40);
        assert!(
            collected.pending_spawn.is_empty(),
            "groups without repo_root must not produce spawn targets"
        );
    }

    #[test]
    fn collect_pending_spawn_grows_with_repo_root_bearing_groups() {
        let mut state = AppState::new("%0".into());
        let with_root = |root: &str, name: &str, pane_id: &str| RepoGroup {
            name: name.into(),
            has_focus: false,
            panes: vec![(
                make_pane(pane_id, PaneStatus::Running),
                PaneGitInfo {
                    repo_root: Some(root.into()),
                    branch: None,
                    is_worktree: false,
                    worktree_name: None,
                },
            )],
        };
        state.repo_groups = vec![
            with_root("/repo/a", "a", "%1"),
            with_root("/repo/b", "b", "%2"),
            with_root("/repo/c", "c", "%3"),
        ];
        let collected = collect(&state, 40);
        assert_eq!(collected.pending_spawn.len(), 3);
    }

    #[test]
    fn non_git_fold_preserves_selection_and_click_targets_across_filters() {
        use crate::state::{RepoFilter, RowTarget};

        let mut state = AppState::new("%0".into());
        state.repo_groups = vec![RepoGroup {
            name: "tmp/repo".into(),
            has_focus: false,
            panes: vec![
                (make_pane("%1", PaneStatus::Running), PaneGitInfo::default()),
                (make_pane("%2", PaneStatus::Idle), PaneGitInfo::default()),
                (make_pane("%3", PaneStatus::Idle), PaneGitInfo::default()),
            ],
        }];
        state.focus_state.sidebar_focused = true;
        state.global.repo_filter = RepoFilter::Repo("/tmp/repo".into());
        state.rebuild_row_targets();
        state.global.selected_pane_row = 2;
        state.toggle_selected_repo_idle();

        let plan = measure(&state, 20, Vec::new());
        assert_eq!(plan.selected, Some(0..1));
        let rows = plan.render(0..20);
        let lines: Vec<_> = rows
            .lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        insta::assert_snapshot!(lines.join("\n"), @"
        tmp/repo ▸  2
           claude
        ");
        assert_eq!(
            state.layout.pane_row_targets,
            [
                RowTarget::Repo {
                    repo_id: "/tmp/repo".into()
                },
                RowTarget::Pane {
                    pane_id: "%1".into()
                },
            ]
        );
        assert_eq!(rows.line_to_row, [Some(0), Some(1)]);
        assert_eq!(rows.repo_fold_lines, [(0, "/tmp/repo".into())]);
        assert!(rows.pending_spawn.is_empty());

        state.global.status_filter = StatusFilter::Running;
        state.rebuild_row_targets();
        let plan = measure(&state, 20, Vec::new());
        assert_eq!(plan.selected, Some(1..2));
        assert_eq!(plan.line_to_row, [None, Some(0)]);
        assert!(plan.repo_fold_lines.is_empty());
        assert_eq!(state.layout.pane_row_targets[0].pane_id(), Some("%1"));
    }

    #[test]
    fn idle_folds_keep_mixed_work_visible_and_all_idle_repos_on_one_row() {
        let mut state = AppState::new("%0".into());
        let group = |name: &str, panes: Vec<PaneInfo>| RepoGroup {
            name: name.into(),
            has_focus: false,
            panes: panes
                .into_iter()
                .map(|pane| {
                    (
                        pane,
                        PaneGitInfo {
                            repo_root: Some(format!("/repo/{name}")),
                            ..PaneGitInfo::default()
                        },
                    )
                })
                .collect(),
        };
        state.repo_groups = vec![
            group(
                "active-project-with-long-name",
                vec![
                    make_pane("%1", PaneStatus::Running),
                    make_pane("%2", PaneStatus::Idle),
                ],
            ),
            group(
                "archive",
                vec![
                    make_pane("%3", PaneStatus::Idle),
                    make_pane("%4", PaneStatus::Idle),
                ],
            ),
        ];
        state.global.idle_collapsed = true;
        state.focus_state.sidebar_focused = true;
        state.rebuild_row_targets();
        let folded = collect(&state, 28);
        let text = |rows: &CollectedRows| {
            rows.lines
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        insta::assert_snapshot!(text(&folded), @"
        active-project-with… ▸  1 +
           claude                  
        archive ▸  2              +
        ");
        assert_eq!(folded.line_to_row, vec![Some(0), Some(1), Some(2)]);
        assert_eq!(folded.pending_spawn.len(), 2);
        assert!(
            folded.lines[0]
                .spans
                .iter()
                .any(|span| span.style.bg == Some(state.theme.selection_bg))
        );
        state.toggle_repo_idle("/repo/archive");
        let expanded = collect(&state, 28);
        insta::assert_snapshot!(text(&expanded), @"
        active-project-with… ▸  1 +
           claude                  
        archive                    +
           claude                  
           claude
        ");
        assert_eq!(
            expanded.line_to_row,
            vec![Some(0), Some(1), None, Some(2), Some(3)]
        );
    }
}
