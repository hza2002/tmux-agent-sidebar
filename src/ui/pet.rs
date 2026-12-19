use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::state::AppState;
use crate::ui::colors::ColorTheme;

/// Pet animation state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetState {
    Idle,
    WalkRight,
    Working,
    WalkLeft,
}

pub const PET_HOME_X: u16 = 1;
pub const DESK_OFFSET: u16 = 0;
pub const DESK_WIDTH: u16 = 4;
pub const CHAIR_WIDTH: u16 = 2;
/// Gap between chair and desk.
pub const CHAIR_DESK_GAP: u16 = 1;
pub const MAX_PAPER_HEIGHT: u16 = 2;
/// Ticks between idle bobs (~8 seconds at 200ms tick).
pub const BOB_INTERVAL: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleMotion {
    Rest,
    Jump,
    Blink,
    Wave,
}

/// Idle and walking poses share a face. Keep spaces unstyled, including the
/// trailing cells that clear the previous stride.
fn front_sprite(
    theme: &ColorTheme,
    ears: &'static str,
    eye: &'static str,
    feet: &'static str,
) -> Vec<Line<'static>> {
    let body = Style::new().fg(theme.pet_body);
    let eyes = Style::new().fg(theme.pet_eye);
    let body_row = |text: &'static str| {
        text.char_indices()
            .map(|(i, ch)| {
                if ch == ' ' {
                    Span::raw(" ")
                } else {
                    Span::styled(&text[i..i + ch.len_utf8()], body)
                }
            })
            .collect::<Line>()
    };
    vec![
        body_row(ears),
        Line::from(vec![
            Span::styled("▄", body),
            Span::styled(eye, eyes),
            Span::styled("▀", Style::new().fg(theme.pet_nose)),
            Span::styled(eye, eyes),
            Span::styled("▄", body),
        ]),
        body_row(feet),
    ]
}

fn idle_sprite(theme: &ColorTheme, motion: IdleMotion) -> Vec<Line<'static>> {
    match motion {
        IdleMotion::Wave => front_sprite(theme, " ▄▘ ▄", "▀", " ▀ ▀"),
        IdleMotion::Blink => front_sprite(theme, " ▄ ▄", "─", " ▀ ▀"),
        IdleMotion::Jump | IdleMotion::Rest => front_sprite(theme, " ▄ ▄", "▀", " ▀ ▀"),
    }
}

fn walking_right(theme: &ColorTheme, frame: usize) -> Vec<Line<'static>> {
    match frame {
        2 => front_sprite(theme, " ▄ ▄", "▀", "▗ ▖  "),
        3 => front_sprite(theme, " ▄▘ ▄", "▀", "▘ ▗  "),
        _ => front_sprite(theme, " ▄ ▄", "▀", "▖ ▗  "),
    }
}

fn walking_left(theme: &ColorTheme, frame: usize) -> Vec<Line<'static>> {
    match frame {
        2 => front_sprite(theme, " ▄ ▄", "▀", "  ▖ ▗ "),
        3 => front_sprite(theme, " ▄▝ ▄", "▀", " ▖ ▗ "),
        _ => front_sprite(theme, " ▄ ▄", "▀", "  ▗ ▖ "),
    }
}

/// Working sprite: pet seated sideways at the desk.
fn working_sprite(theme: &ColorTheme, frame: usize, lifted: bool) -> Vec<Line<'static>> {
    let hand = match frame {
        2 => "─",
        3 => "╶",
        _ if lifted => "╷",
        _ => "╴",
    };
    let body = Style::new().fg(theme.pet_body);
    vec![
        Line::from(vec![Span::raw(" "), Span::styled("▄▄", body)]),
        Line::from(vec![
            Span::raw(" "),
            Span::styled("█", body),
            Span::styled("▀", Style::new().fg(theme.pet_eye)),
            Span::styled(hand, body),
        ]),
        Line::from(vec![
            Span::raw(" "),
            Span::styled("▀▀", body.bg(theme.pet_chair)),
        ]),
    ]
}

/// Desk: top plate + legs.
fn desk_sprite(color: Color) -> Vec<Line<'static>> {
    vec![
        Line::from(Span::styled("████", Style::new().fg(color))),
        Line::from(Span::styled("█  █", Style::new().fg(color))),
    ]
}

/// Chair: full block.
fn chair_sprite(color: Color) -> Vec<Line<'static>> {
    vec![Line::from(Span::styled("██", Style::new().fg(color)))]
}

fn paper_sprite(running_count: usize, color: Color) -> Vec<Line<'static>> {
    let height = match running_count {
        0 => 0,
        1 => 1,
        2..=3 => 2,
        _ => MAX_PAPER_HEIGHT as usize,
    };
    (0..height)
        .map(|_| Line::from(Span::styled("▐█▌", Style::new().fg(color))))
        .collect()
}

fn idle_motion(state: &AppState) -> IdleMotion {
    if state.pet_idle_wave_enabled && state.pet_bob_timer == state.pet_idle_wave_tick {
        IdleMotion::Wave
    } else if state.pet_bob_timer == state.pet_idle_jump_tick {
        IdleMotion::Jump
    } else if state.pet_bob_timer == state.pet_idle_blink_tick {
        IdleMotion::Blink
    } else {
        IdleMotion::Rest
    }
}

fn working_paper_lift(state: &AppState) -> u16 {
    if state.pet_state == PetState::Working
        && state.pet_working_paper_timer > 0
        && state.pet_working_paper_timer < state.pet_working_paper_lift_until
    {
        1
    } else {
        0
    }
}

fn walking_vertical_lift(state: &crate::state::AppState) -> u16 {
    let is_walking = matches!(state.pet_state, PetState::WalkRight | PetState::WalkLeft);
    if is_walking
        && state.pet_walk_bounce_lift_until > 0
        && state.pet_walk_tick < state.pet_walk_bounce_lift_until
    {
        2
    } else {
        0
    }
}

/// Draw pet, desk, chair, and papers.
/// `running_count` controls paper stack height.
///
/// `bottom_area` is the dedicated band between the pane list and the bottom
/// panel. All sprites render inside it, sharing a baseline at its last row
/// (the row directly above the bottom panel's top border). The band must be
/// tall enough to fit the pet scene — see [`super::PET_SCENE_HEIGHT`].
///
/// Working state example:
/// ```text
///                     ▄▄  ▐█▌
///                     █▀╴ ▐█▌
///                     ▀▀ ████
/// ```
/// baseline row: chair ▄▄ + pet feet ▀▀ (pet feet on chair)
/// row above:    pet body + desk ████
/// row above:    pet head/hand
pub fn draw_pet(frame: &mut Frame, state: &AppState, bottom_area: Rect, running_count: usize) {
    if bottom_area.height == 0 || bottom_area.width == 0 {
        return;
    }
    let panel_width = bottom_area.width;
    // Baseline: the bottom-most row for all elements, inside the drawable area.
    let baseline = bottom_area.y + bottom_area.height - 1;

    // --- Positions ---
    let desk_x = bottom_area.x + panel_width.saturating_sub(DESK_OFFSET + DESK_WIDTH + 1);
    let chair_x = desk_x.saturating_sub(CHAIR_WIDTH + CHAIR_DESK_GAP);

    // --- Draw pet first (so desk/chair render on top if overlapping) ---
    let paper_lift = working_paper_lift(state);
    let sprite_lines = match state.pet_state {
        PetState::Idle => idle_sprite(&state.theme, idle_motion(state)),
        PetState::WalkRight => walking_right(&state.theme, state.pet_frame),
        PetState::WalkLeft => walking_left(&state.theme, state.pet_frame),
        PetState::Working => working_sprite(&state.theme, state.pet_frame, paper_lift == 1),
    };

    let sprite_height = sprite_lines.len() as u16;
    let pet_y = match state.pet_state {
        PetState::Working => {
            // Pet sits on top of chair: 1 row above baseline
            baseline.saturating_sub(sprite_height)
        }
        PetState::Idle if matches!(idle_motion(state), IdleMotion::Jump) => {
            baseline.saturating_sub(sprite_height)
        }
        PetState::Idle => baseline.saturating_sub(sprite_height - 1),
        PetState::WalkRight | PetState::WalkLeft => {
            baseline.saturating_sub(sprite_height - 1 + walking_vertical_lift(state))
        }
    };
    let pet_x = bottom_area.x + state.pet_x;
    render_lines(frame, &sprite_lines, pet_x, pet_y);

    // --- Draw chair (always visible) ---
    let chair_lines = chair_sprite(state.theme.pet_chair);
    let chair_height = chair_lines.len() as u16;
    let chair_y = baseline.saturating_sub(chair_height - 1);
    render_lines(frame, &chair_lines, chair_x, chair_y);

    // --- Draw desk (legs on baseline, top plate one row above) ---
    let desk_lines = desk_sprite(state.theme.pet_desk);
    let desk_height = desk_lines.len() as u16;
    let desk_y = baseline.saturating_sub(desk_height - 1);
    render_lines(frame, &desk_lines, desk_x, desk_y);

    // --- Draw papers above desk ---
    if running_count > 0 {
        let papers = paper_sprite(running_count, state.theme.pet_paper);
        if !papers.is_empty() {
            let paper_y = desk_y.saturating_sub(papers.len() as u16 + paper_lift);
            let paper_x = desk_x
                + 1
                + if paper_lift == 1 {
                    state.pet_working_paper_x_offset
                } else {
                    0
                };
            render_lines(frame, &papers, paper_x, paper_y);
        }
    }
}

/// Helper to render a slice of Lines at given position, clipping to frame bounds.
fn render_lines(frame: &mut Frame, lines: &[Line<'_>], x: u16, start_y: u16) {
    for (i, line) in lines.iter().enumerate() {
        let y = start_y + i as u16;
        if y >= frame.area().height {
            continue;
        }
        let line_width: u16 = line.spans.iter().map(|s| s.content.width() as u16).sum();
        let area = frame.area();
        let right = area.x.saturating_add(area.width);
        let available = right.saturating_sub(x);
        if available == 0 {
            continue;
        }
        let w = line_width.min(available);
        let area = Rect::new(x, y, w, 1);
        frame.render_widget(line.clone(), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ratatui::{Terminal, backend::TestBackend};

    /// Convert a sprite (Vec<Line>) to a plain string for visual inspection.
    fn sprite_to_string(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ── Individual sprite pattern tests ──

    #[test]
    fn sprite_sitting() {
        let s = sprite_to_string(&idle_sprite(&ColorTheme::default(), IdleMotion::Rest));
        assert_eq!(s, [" ▄ ▄", "▄▀▀▀▄", " ▀ ▀",].join("\n"));
    }

    #[test]
    fn sprite_walking_right_frame1() {
        let s = sprite_to_string(&walking_right(&ColorTheme::default(), 1));
        assert_eq!(s, [" ▄ ▄", "▄▀▀▀▄", "▖ ▗  ",].join("\n"));
    }

    #[test]
    fn sprite_walking_right_frame2() {
        let s = sprite_to_string(&walking_right(&ColorTheme::default(), 2));
        assert_eq!(s, [" ▄ ▄", "▄▀▀▀▄", "▗ ▖  ",].join("\n"));
    }

    #[test]
    fn sprite_working_frame1() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 1, false));
        assert_eq!(s, [" ▄▄", " █▀╴", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_working_frame2() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 2, false));
        assert_eq!(s, [" ▄▄", " █▀─", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_working_frame3() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 3, false));
        assert_eq!(s, [" ▄▄", " █▀╶", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_working_lifted_frame1() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 1, true));
        assert_eq!(s, [" ▄▄", " █▀╷", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_working_lifted_frame2() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 2, true));
        assert_eq!(s, [" ▄▄", " █▀─", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_working_lifted_frame3() {
        let s = sprite_to_string(&working_sprite(&ColorTheme::default(), 3, true));
        assert_eq!(s, [" ▄▄", " █▀╶", " ▀▀",].join("\n"));
    }

    #[test]
    fn sprite_desk() {
        let s = sprite_to_string(&desk_sprite(Color::Reset));
        assert_eq!(s, ["████", "█  █",].join("\n"));
    }

    #[test]
    fn sprite_chair() {
        let s = sprite_to_string(&chair_sprite(Color::Reset));
        assert_eq!(s, "██");
    }

    #[test]
    fn sprite_paper_0() {
        assert_eq!(sprite_to_string(&paper_sprite(0, Color::Reset)), "");
    }

    #[test]
    fn sprite_paper_1() {
        assert_eq!(sprite_to_string(&paper_sprite(1, Color::Reset)), "▐█▌");
    }

    #[test]
    fn sprite_paper_2() {
        let s = sprite_to_string(&paper_sprite(2, Color::Reset));
        assert_eq!(s, ["▐█▌", "▐█▌",].join("\n"));
    }

    #[test]
    fn all_sprites_have_3_lines() {
        let theme = ColorTheme::default();
        assert_eq!(idle_sprite(&theme, IdleMotion::Rest).len(), 3);
        assert_eq!(idle_sprite(&theme, IdleMotion::Blink).len(), 3);
        assert_eq!(idle_sprite(&theme, IdleMotion::Wave).len(), 3);
        assert_eq!(walking_right(&theme, 1).len(), 3);
        assert_eq!(walking_right(&theme, 2).len(), 3);
        assert_eq!(walking_right(&theme, 3).len(), 3);
        assert_eq!(walking_left(&theme, 1).len(), 3);
        assert_eq!(walking_left(&theme, 2).len(), 3);
        assert_eq!(walking_left(&theme, 3).len(), 3);
        assert_eq!(working_sprite(&theme, 1, false).len(), 3);
        assert_eq!(working_sprite(&theme, 2, false).len(), 3);
        assert_eq!(working_sprite(&theme, 3, false).len(), 3);
        assert_eq!(working_sprite(&theme, 1, true).len(), 3);
        assert_eq!(working_sprite(&theme, 2, true).len(), 3);
        assert_eq!(working_sprite(&theme, 3, true).len(), 3);
    }

    #[test]
    fn sprite_uses_custom_colors_and_keeps_spaces_unstyled() {
        let theme = ColorTheme {
            pet_body: Color::Blue,
            pet_eye: Color::Red,
            pet_nose: Color::Yellow,
            pet_chair: Color::Green,
            ..ColorTheme::default()
        };
        let walking = walking_right(&theme, 3);
        assert_eq!(walking[1].spans[0].style.fg, Some(theme.pet_body));
        assert_eq!(walking[1].spans[1].style.fg, Some(theme.pet_eye));
        assert_eq!(walking[1].spans[2].style.fg, Some(theme.pet_nose));
        assert_eq!(walking[2].spans[4].style, Style::default());
        let seated = working_sprite(&theme, 1, true);
        assert_eq!(seated[2].spans[1].style.bg, Some(theme.pet_chair));
        assert_eq!(seated[2].spans[1].style.fg, Some(theme.pet_body));
    }

    #[test]
    fn desk_sprite_has_lines() {
        let desk = desk_sprite(Color::Reset);
        assert!(!desk.is_empty());
    }

    #[test]
    fn paper_sprite_height_scales_with_count() {
        assert_eq!(paper_sprite(0, Color::Reset).len(), 0);
        assert_eq!(paper_sprite(1, Color::Reset).len(), 1);
        assert_eq!(paper_sprite(3, Color::Reset).len(), 2);
        assert_eq!(paper_sprite(5, Color::Reset).len(), 2);
    }

    #[test]
    fn sprite_sitting_blink() {
        let s = sprite_to_string(&idle_sprite(&ColorTheme::default(), IdleMotion::Blink));
        assert_eq!(s, [" ▄ ▄", "▄─▀─▄", " ▀ ▀",].join("\n"));
    }

    #[test]
    fn sprite_sitting_wave() {
        let s = sprite_to_string(&idle_sprite(&ColorTheme::default(), IdleMotion::Wave));
        assert_eq!(s, [" ▄▘ ▄", "▄▀▀▀▄", " ▀ ▀",].join("\n"));
    }

    #[test]
    fn idle_sprite_cycles_through_idle_poses() {
        let theme = ColorTheme::default();
        assert_eq!(
            sprite_to_string(&idle_sprite(&theme, IdleMotion::Rest)),
            sprite_to_string(&front_sprite(&theme, " ▄ ▄", "▀", " ▀ ▀"))
        );
        assert_eq!(
            sprite_to_string(&idle_sprite(&theme, IdleMotion::Jump)),
            sprite_to_string(&front_sprite(&theme, " ▄ ▄", "▀", " ▀ ▀"))
        );
        assert_eq!(
            sprite_to_string(&idle_sprite(&theme, IdleMotion::Blink)),
            sprite_to_string(&front_sprite(&theme, " ▄ ▄", "─", " ▀ ▀"))
        );
        assert_eq!(
            sprite_to_string(&idle_sprite(&theme, IdleMotion::Wave)),
            sprite_to_string(&front_sprite(&theme, " ▄▘ ▄", "▀", " ▀ ▀"))
        );
    }

    #[test]
    fn idle_motion_schedule_is_sparse_and_non_overlapping() {
        let state = AppState::new("%0".into());
        assert!(state.pet_idle_jump_tick < BOB_INTERVAL);
        assert!(state.pet_idle_blink_tick < BOB_INTERVAL);
        assert_ne!(state.pet_idle_jump_tick, state.pet_idle_blink_tick);
        assert!(state.pet_idle_jump_tick < state.pet_idle_blink_tick);
        assert!(state.pet_idle_wave_tick < BOB_INTERVAL);
        if state.pet_idle_wave_enabled {
            assert!((16..=19).contains(&state.pet_idle_wave_tick));
        } else {
            assert_eq!(state.pet_idle_wave_tick, 0);
        }
    }

    #[test]
    fn walking_vertical_lift_triggers_inside_scheduled_window() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkRight;
        state.pet_walk_tick = 4;
        state.pet_walk_bounce_lift_until = 6;
        assert_eq!(walking_vertical_lift(&state), 2);
    }

    #[test]
    fn walking_vertical_lift_skips_outside_scheduled_window() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkRight;
        state.pet_walk_tick = 6;
        state.pet_walk_bounce_lift_until = 6;
        assert_eq!(walking_vertical_lift(&state), 0);
    }

    #[test]
    fn walking_vertical_lift_skips_when_not_scheduled() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkRight;
        state.pet_walk_tick = 5;
        state.pet_walk_bounce_lift_until = 0;
        assert_eq!(walking_vertical_lift(&state), 0);
    }

    /// Helper: render draw_pet into a buffer and return as string for visual inspection.
    fn render_pet_scene(state: &AppState, running_count: usize, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let bottom_y = height.saturating_sub(10);
        terminal
            .draw(|frame| {
                let bottom_area = Rect::new(0, bottom_y, width, 10);
                draw_pet(frame, state, bottom_area, running_count);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let area = buf.area;
        let mut lines = Vec::new();
        for y in area.y..area.y + area.height {
            let mut line = String::new();
            for x in area.x..area.x + area.width {
                line.push_str(buf[(x, y)].symbol());
            }
            lines.push(line.trim_end().to_string());
        }
        while lines.first().is_some_and(|l| l.is_empty()) {
            lines.remove(0);
        }
        // Remove trailing empty lines
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }

    #[test]
    fn snapshot_idle() {
        let state = AppState::new("%0".into());
        let output = render_pet_scene(&state, 0, 40, 14);
        let expected = [
            "  ▄ ▄",
            " ▄▀▀▀▄                             ████",
            "  ▀ ▀                           ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_working_frame1() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::Working;
        let panel_width = 40u16;
        let working_width = CHAIR_WIDTH + 3;
        let stop_x = panel_width.saturating_sub(DESK_OFFSET + DESK_WIDTH + working_width);
        state.pet_x = stop_x;
        state.pet_frame = 1;
        let output = render_pet_scene(&state, 2, panel_width, 14);
        let expected = [
            "                                ▄▄  ▐█▌",
            "                                █▀╴ ▐█▌",
            "                                ▀▀ ████",
            "                                ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_working_frame2() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::Working;
        let panel_width = 40u16;
        let working_width = CHAIR_WIDTH + 3;
        let stop_x = panel_width.saturating_sub(DESK_OFFSET + DESK_WIDTH + working_width);
        state.pet_x = stop_x;
        state.pet_frame = 2;
        let output = render_pet_scene(&state, 2, panel_width, 14);
        let expected = [
            "                                ▄▄  ▐█▌",
            "                                █▀─ ▐█▌",
            "                                ▀▀ ████",
            "                                ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_working_frame3() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::Working;
        let panel_width = 40u16;
        let working_width = CHAIR_WIDTH + 3;
        let stop_x = panel_width.saturating_sub(DESK_OFFSET + DESK_WIDTH + working_width);
        state.pet_x = stop_x;
        state.pet_frame = 3;
        let output = render_pet_scene(&state, 2, panel_width, 14);
        let expected = [
            "                                ▄▄  ▐█▌",
            "                                █▀╶ ▐█▌",
            "                                ▀▀ ████",
            "                                ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_walking_right() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkRight;
        state.pet_x = 15;
        state.pet_frame = 1;
        state.pet_walk_tick = 2;
        state.pet_walk_seed = 1;
        let output = render_pet_scene(&state, 1, 40, 14);
        let expected = [
            "                ▄ ▄                 ▐█▌",
            "               ▄▀▀▀▄               ████",
            "               ▖ ▗              ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_walking_right_frame3() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkRight;
        state.pet_x = 15;
        state.pet_frame = 3;
        state.pet_walk_tick = 2;
        state.pet_walk_seed = 1;
        let output = render_pet_scene(&state, 1, 40, 14);
        let expected = [
            "                ▄▘ ▄                ▐█▌",
            "               ▄▀▀▀▄               ████",
            "               ▘ ▗              ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_walking_left() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkLeft;
        state.pet_x = 15;
        state.pet_frame = 1;
        state.pet_walk_tick = 2;
        state.pet_walk_seed = 1;
        let output = render_pet_scene(&state, 0, 40, 14);
        let expected = [
            "                ▄ ▄",
            "               ▄▀▀▀▄               ████",
            "                 ▗ ▖            ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn snapshot_walking_left_frame3() {
        let mut state = AppState::new("%0".into());
        state.pet_state = PetState::WalkLeft;
        state.pet_x = 15;
        state.pet_frame = 3;
        state.pet_walk_tick = 2;
        state.pet_walk_seed = 1;
        let output = render_pet_scene(&state, 0, 40, 14);
        let expected = [
            "                ▄▝ ▄",
            "               ▄▀▀▀▄               ████",
            "                ▖ ▗             ██ █  █",
        ]
        .join("\n");
        assert_eq!(output, expected);
    }
}
