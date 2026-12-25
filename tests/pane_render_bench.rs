//! Run in isolation with cargo test --release --test pane_render_bench -- --ignored --nocapture
#[allow(dead_code, unused_imports)]
mod test_helpers;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

use ratatui::{Terminal, backend::TestBackend};
use test_helpers::{buffer_to_string, make_pane, make_state};
use tmux_agent_sidebar::{
    group::{PaneGitInfo, RepoGroup},
    state::AppState,
    tmux::{AgentType, PaneStatus},
    ui,
};

// Only this test binary uses the counter. Measure requests on the drawing
// thread separately from timing, including the new size of each realloc.
struct Counter;

#[global_allocator]
static ALLOCATOR: Counter = Counter;

thread_local! {
    static COUNTS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

fn record(size: usize) {
    if let Some((calls, bytes)) = COUNTS.get() {
        COUNTS.set(Some((calls + 1, bytes + size)));
    }
}

// SAFETY: Each operation forwards the original pointer and layout to System.
// The const-initialized thread-local counters need no heap allocation.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn fixture(count: usize) -> AppState {
    let mut state = make_state();
    state.bottom_panel_height = 0;
    for repo in 0..count / 10 {
        let mut panes = Vec::new();
        for i in 0..10 {
            let status = match i {
                0 | 5 => PaneStatus::Waiting,
                3 | 7 => PaneStatus::Idle,
                _ => PaneStatus::Running,
            };
            let mut pane = make_pane(AgentType::Codex, status);
            pane.pane_id = format!("%{}", repo * 10 + i);
            pane.prompt = format!(
                "任务 {i} · review rendering changes and verify Unicode widths in the sidebar"
            );
            pane.sidebar_spawned = i % 3 == 0;
            match i {
                0 | 5 => pane.wait_reason = "permission_prompt".into(),
                2 => pane.subagents = vec!["Explore".into(), "Review".into()],
                4 => pane.session_name = "编译与测试".into(),
                6 => pane.bg_shell_cmd = Some("cargo test".into()),
                8 => state.set_pane_ports(&pane.pane_id, vec![3000, 5173]),
                _ => {}
            }
            let git = PaneGitInfo {
                repo_root: Some(format!("/repo/{repo}")),
                branch: Some(format!("feature/分支-{i}")),
                is_worktree: pane.sidebar_spawned,
                worktree_name: None,
            };
            panes.push((pane, git));
        }
        state.repo_groups.push(RepoGroup {
            name: format!("project-{repo:03}"),
            has_focus: false,
            panes,
        });
    }
    state.rebuild_row_targets();
    state.focus_state.focused_pane_id = Some(format!("%{}", count - 2));
    state.global.selected_pane_row = count - 1;
    state
}

#[test]
#[ignore = "release full-frame benchmark"]
fn pane_frames() {
    let mut snapshots = Vec::new();
    for count in [10, 100, 1000] {
        let mut state = fixture(count);
        let mut terminal = Terminal::new(TestBackend::new(35, 24)).unwrap();
        let mut draw = || {
            terminal.draw(|frame| ui::draw(frame, &mut state)).unwrap();
        };
        for _ in 0..25 {
            draw();
        }
        let mut samples = [0; 301];
        for sample in &mut samples {
            let start = Instant::now();
            draw();
            *sample = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        COUNTS.set(Some((0, 0)));
        for _ in 0..16 {
            draw();
        }
        let (calls, bytes) = COUNTS.replace(None).unwrap();
        println!(
            "{count} panes: p50={} ns p95={} ns allocs={} bytes={} per frame",
            samples[150],
            samples[285],
            calls / 16,
            bytes / 16
        );
        snapshots.push(buffer_to_string(terminal.backend().buffer()));
    }
    insta::assert_snapshot!(snapshots.join("\n---\n"), @"
       10   6   0   2   2     — ▾
        任 务  1 · review rendering chan…
       codex            feature/分 支 -2
        ├ Explore #1
        └ Review #2
        任 务  2 · review rendering chan…
       codex        + feature/分 支 -3 ×
        任 务  3 · review rendering chan…
       codex            feature/分 支 -4
        编 译 与 测 试
       codex            feature/分 支 -5
        permission required
        任 务  5 · review rendering chan…
       codex        + feature/分 支 -6 ×
        $ cargo test
        任 务  6 · review rendering chan…
       codex            feature/分 支 -7
        任 务  7 · review rendering chan…
    ┃  codex  feature/分 支 … :3000,5173
    ┃   任 务  8 · review rendering chan…
       codex        + feature/分 支 -9 ×
        任 务  9 · review rendering
        changes and verify Unicode
        widths in the sidebar
    ---
       100   60   0   20   20 — ▾
        任 务  1 · review rendering chan…
       codex            feature/分 支 -2
        ├ Explore #1
        └ Review #2
        任 务  2 · review rendering chan…
       codex        + feature/分 支 -3 ×
        任 务  3 · review rendering chan…
       codex            feature/分 支 -4
        编 译 与 测 试
       codex            feature/分 支 -5
        permission required
        任 务  5 · review rendering chan…
       codex        + feature/分 支 -6 ×
        $ cargo test
        任 务  6 · review rendering chan…
       codex            feature/分 支 -7
        任 务  7 · review rendering chan…
    ┃  codex  feature/分 支 … :3000,5173
    ┃   任 务  8 · review rendering chan…
       codex        + feature/分 支 -9 ×
        任 务  9 · review rendering
        changes and verify Unicode
        widths in the sidebar
    ---
       1000   600   0   200    — ▾
        任 务  1 · review rendering chan…
       codex            feature/分 支 -2
        ├ Explore #1
        └ Review #2
        任 务  2 · review rendering chan…
       codex        + feature/分 支 -3 ×
        任 务  3 · review rendering chan…
       codex            feature/分 支 -4
        编 译 与 测 试
       codex            feature/分 支 -5
        permission required
        任 务  5 · review rendering chan…
       codex        + feature/分 支 -6 ×
        $ cargo test
        任 务  6 · review rendering chan…
       codex            feature/分 支 -7
        任 务  7 · review rendering chan…
    ┃  codex  feature/分 支 … :3000,5173
    ┃   任 务  8 · review rendering chan…
       codex        + feature/分 支 -9 ×
        任 务  9 · review rendering
        changes and verify Unicode
        widths in the sidebar
    ");
}
