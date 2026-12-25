//! Main application orchestration: prime the [`AppState`], spawn background
//! workers, and run the crossterm event loop. Split out from `src/main.rs` so
//! the binary entry point only handles CLI arg parsing, signal wiring, and
//! TUI session setup.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{self};
use ratatui::{Terminal, backend::CrosstermBackend};

mod input;
mod render;
mod setup;
mod workers;

// Waiting for input and draining ready events share one deadline. Even a
// continuously readable terminal must yield to signals and worker results.
fn input_deadline(now: Instant, refresh: Instant, pet_tick: Option<Instant>) -> Instant {
    let deadline = (now + Duration::from_millis(16)).min(refresh);
    pet_tick.map_or(deadline, |tick| deadline.min(tick))
}

/// Run the TUI event loop. Returns when the loop exits (currently only on
/// fatal I/O error, since the loop is `loop { ... }`).
///
/// `needs_refresh` is the process-wide SIGUSR1 flag owned by `main.rs` — the
/// signal handler must reference a static visible at signal-handler time,
/// so the static stays with the `extern "C"` handler in the binary crate and
/// we just borrow it here.
pub fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    tmux_pane: String,
    needs_refresh: &'static AtomicBool,
) -> io::Result<()> {
    let mut state = setup::init_state(tmux_pane);
    let mut window_inactive_count: u32 = 0;

    let workers = workers::spawn(&state);
    let workers::Workers {
        git_rx,
        git_target_tx,
        session_rx,
        quota_rx,
        usage_rx,
    } = workers;

    let mut last_refresh = Instant::now();
    let mut last_pet_tick = Instant::now();
    let refresh_interval = Duration::from_secs(1);
    let pet_interval = Duration::from_millis(200);
    let mut git_target: Option<String> = None;
    let mut needs_redraw = true;
    let mut needs_full_redraw = false;

    loop {
        if needs_redraw {
            if needs_full_redraw {
                terminal.clear()?;
                needs_full_redraw = false;
            }
            render::render_frame(terminal, &mut state)?;
            needs_redraw = false;
        }

        let now = Instant::now();
        let deadline = input_deadline(
            now,
            last_refresh + refresh_interval,
            state.pet_enabled.then_some(last_pet_tick + pet_interval),
        );
        let timeout = if needs_refresh.load(Ordering::Relaxed) {
            Duration::ZERO
        } else {
            deadline.saturating_duration_since(now)
        };
        if event::poll(timeout)? {
            // Start with the height used for the current hit targets. A resize
            // in this batch changes the panel boundary for subsequent events.
            let mut input_height = terminal.get_frame().area().height;
            loop {
                let ev = event::read()?;
                if render::requires_full_redraw(&ev) {
                    if let event::Event::Resize(_, height) = ev {
                        input_height = height;
                    }
                    needs_full_redraw = true;
                    needs_redraw = true;
                } else if input::handle_event(ev, &mut state, input_height) {
                    needs_redraw = true;
                }
                if Instant::now() >= deadline || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }

        if state.pet_enabled && last_pet_tick.elapsed() >= pet_interval {
            let term_width = terminal.size().map(|s| s.width).unwrap_or(60);
            state.tick_pet(term_width);
            last_pet_tick = Instant::now();
            needs_redraw = true;
        }

        let sigusr1 = needs_refresh.swap(false, Ordering::Relaxed);
        if sigusr1 || last_refresh.elapsed() >= refresh_interval {
            let previous_focused_path = state.focus_state.focused_pane_path.clone();
            let is_window_active = state.refresh();
            state.refresh_codex_quota();
            if state.focus_state.focused_pane_path != previous_focused_path {
                state.apply_git_data(crate::git::GitData::default());
            }
            needs_redraw = true;
            if is_window_active {
                if window_inactive_count >= 2 {
                    state.global.load_from_tmux();
                    state.rebuild_row_targets();
                }
                window_inactive_count = 0;
            } else {
                window_inactive_count = window_inactive_count.saturating_add(1);
            }
            last_refresh = Instant::now();
        }

        let next_target = if workers::git_panel_visible(&state) {
            state.focus_state.focused_pane_path.as_deref()
        } else {
            None
        };
        if next_target != git_target.as_deref() {
            git_target = next_target.map(str::to_owned);
            let _ = git_target_tx.send(git_target.clone());
        }
        for (path, data) in git_rx.try_iter() {
            if Some(path.as_str()) == git_target.as_deref() {
                state.apply_git_data(data);
                needs_redraw = true;
            }
        }

        if let Ok(names) = session_rx.try_recv() {
            state.apply_session_names(names);
            needs_redraw = true;
        }

        if let Ok(result) = quota_rx.try_recv() {
            state.apply_quota_result(result);
            needs_redraw = true;
        }

        if let Ok(update) = usage_rx.try_recv() {
            state.apply_usage_update(update);
            needs_redraw = true;
        }

        state
            .global
            .flush_pending_cursor_save(std::time::Duration::from_millis(120));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_wait_and_drain_share_the_worker_poll_budget() {
        let start = Instant::now();
        let deadline = input_deadline(start, start + Duration::from_secs(1), None);
        let first_input = start + Duration::from_millis(13);
        assert_eq!(deadline - first_input, Duration::from_millis(3));
    }

    #[test]
    fn input_yields_to_the_earliest_timer_even_if_already_due() {
        let start = Instant::now();
        let early = start + Duration::from_millis(2);
        let late = start + Duration::from_millis(8);
        assert_eq!(input_deadline(start, early, Some(late)), early);
        assert_eq!(input_deadline(start, late, Some(early)), early);
        assert_eq!(input_deadline(late, early, None), early);
    }
}
