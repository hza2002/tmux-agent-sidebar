//! Pet animation state transitions driven by the per-spinner tick.
//! Holds the `tick_pet` state machine (Idle → WalkRight → Working →
//! WalkLeft → Idle) plus the LCG-based reseed helpers that stagger the
//! idle-bob / walk-bounce / working-paper sub-animations so they don't
//! all fire in lockstep.

use super::AppState;
use crate::ui::pet::{self, PetState};

pub(crate) fn reseed_pet_idle_motion(state: &mut AppState) {
    const A: usize = 1664525;
    const C: usize = 1013904223;
    state.pet_idle_seed = state.pet_idle_seed.wrapping_mul(A).wrapping_add(C);
    let interval = crate::ui::pet::BOB_INTERVAL;
    let first_window = (interval / 3).max(1);
    let second_window = (interval / 3).max(1);
    state.pet_idle_jump_tick = 3 + (state.pet_idle_seed % first_window);
    state.pet_idle_blink_tick = (interval / 2) + ((state.pet_idle_seed / 7) % second_window);
    if state.pet_idle_blink_tick >= interval {
        state.pet_idle_blink_tick = interval.saturating_sub(1);
    }
    if state.pet_idle_blink_tick == state.pet_idle_jump_tick {
        state.pet_idle_blink_tick = (state.pet_idle_blink_tick + 1) % interval;
    }
    if state.pet_idle_blink_tick == state.pet_idle_jump_tick {
        state.pet_idle_blink_tick = (state.pet_idle_blink_tick + 2) % interval;
    }
    state.pet_idle_wave_enabled = (state.pet_idle_seed & 3) == 0;
    state.pet_idle_wave_tick = if state.pet_idle_wave_enabled {
        16 + ((state.pet_idle_seed / 11) % 4)
    } else {
        0
    };
}

pub(crate) fn reseed_pet_working_paper_motion(state: &mut AppState) {
    const A: usize = 1103515245;
    const C: usize = 12345;
    state.pet_working_paper_seed = state.pet_working_paper_seed.wrapping_mul(A).wrapping_add(C);
    let delay = 10 + (state.pet_working_paper_seed % 18);
    state.pet_working_paper_next_lift_tick = state.pet_working_paper_timer + delay;
}

pub(crate) fn reseed_pet_walk_bounce(state: &mut AppState) {
    const A: usize = 1664525;
    const C: usize = 1013904223;
    state.pet_walk_seed = state.pet_walk_seed.wrapping_mul(A).wrapping_add(C);
    let delay = 3 + (state.pet_walk_seed % 5);
    state.pet_walk_bounce_next_tick = state.pet_walk_tick + delay;
}

impl AppState {
    /// Count the agents the pet should treat as working across all repo
    /// groups. Uses [`PaneStatus::is_active`] so the fork-added `Background`
    /// and `Waiting` statuses (both mean "still working") keep the pet at its
    /// desk instead of sending it home.
    pub fn running_count(&self) -> usize {
        self.repo_groups
            .iter()
            .flat_map(|g| &g.panes)
            .filter(|(p, _)| p.status.is_active())
            .count()
    }

    fn change_pose(&mut self, pose: PetState) {
        // A mid-stride reversal keeps the walk clock and seed.
        let reversing = matches!(
            (self.pet_state, pose),
            (PetState::WalkRight, PetState::WalkLeft) | (PetState::WalkLeft, PetState::WalkRight)
        );
        if !reversing {
            self.pet_walk_tick = 0;
            self.pet_walk_seed = 1;
        }
        self.pet_state = pose;
        self.pet_frame = 0;
        self.pet_working_frame_tick = 0;
        self.pet_walk_bounce_next_tick = 0;
        self.pet_walk_bounce_lift_until = 0;
    }

    fn advance_frame(&mut self) {
        self.pet_frame = match self.pet_frame {
            1 => 2,
            2 => 3,
            _ => 1,
        };
    }

    fn clear_paper(&mut self) {
        self.pet_working_paper_timer = 0;
        self.pet_working_paper_next_lift_tick = 0;
        self.pet_working_paper_lift_until = 0;
        self.pet_working_paper_x_offset = 0;
    }

    /// Advance pet animation state. Called every spinner tick (200ms).
    pub fn tick_pet(&mut self, panel_width: u16) {
        let working = self.running_count() > 0;
        match self.pet_state {
            PetState::Idle if working => {
                self.change_pose(PetState::WalkRight);
                self.pet_x = self.pet_x.saturating_add(1);
            }
            PetState::Idle => {
                self.pet_bob_timer = (self.pet_bob_timer + 1) % pet::BOB_INTERVAL;
                if self.pet_bob_timer == 0 {
                    reseed_pet_idle_motion(self);
                }
            }
            PetState::WalkRight if !working => self.change_pose(PetState::WalkLeft),
            PetState::WalkLeft if working => self.change_pose(PetState::WalkRight),
            PetState::WalkLeft | PetState::WalkRight => {
                // Leave one column between the seated sprite and the desk.
                let desk = panel_width
                    .saturating_sub(pet::DESK_OFFSET + pet::DESK_WIDTH + pet::CHAIR_WIDTH + 3);
                let target = if working { desk } else { pet::PET_HOME_X };
                let distance = if working {
                    target.saturating_sub(self.pet_x)
                } else {
                    self.pet_x.saturating_sub(target)
                };
                let step = if distance > 8 { 2 } else { 1 };
                self.pet_walk_tick = self.pet_walk_tick.saturating_add(1);
                if self.pet_walk_bounce_next_tick == 0 {
                    reseed_pet_walk_bounce(self);
                }
                if self.pet_walk_tick >= self.pet_walk_bounce_next_tick {
                    self.pet_walk_bounce_lift_until = self.pet_walk_tick + 2;
                    reseed_pet_walk_bounce(self);
                }
                self.advance_frame();
                if distance > step {
                    if working {
                        self.pet_x += step;
                    } else {
                        self.pet_x -= step;
                    }
                } else if working {
                    self.pet_x = target;
                    self.change_pose(PetState::Working);
                    self.pet_working_paper_timer = 0;
                    reseed_pet_working_paper_motion(self);
                } else {
                    self.pet_x = target;
                    self.change_pose(PetState::Idle);
                    self.pet_bob_timer = 0;
                    self.clear_paper();
                    reseed_pet_idle_motion(self);
                }
            }
            PetState::Working => {
                if self.pet_working_paper_next_lift_tick == 0 {
                    reseed_pet_working_paper_motion(self);
                }
                self.pet_working_paper_timer = self.pet_working_paper_timer.saturating_add(1);
                if self.pet_working_paper_timer >= self.pet_working_paper_next_lift_tick {
                    self.pet_working_paper_lift_until = self.pet_working_paper_timer + 2;
                    self.pet_working_paper_x_offset = (self.pet_working_paper_seed & 1) as u16;
                    reseed_pet_working_paper_motion(self);
                }
                self.pet_working_frame_tick = self.pet_working_frame_tick.saturating_add(1);
                if self.pet_working_frame_tick.is_multiple_of(2) {
                    self.advance_frame();
                }
                if !working {
                    self.change_pose(PetState::WalkLeft);
                    self.clear_paper();
                    self.pet_working_paper_seed = 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::{PaneGitInfo, RepoGroup};
    use crate::tmux::{PaneInfo, PaneStatus};

    fn test_pane(id: &str) -> PaneInfo {
        PaneInfo {
            status: PaneStatus::Idle,
            ..crate::tmux::test_pane(id)
        }
    }

    fn state_with_agent(status: PaneStatus) -> AppState {
        let mut state = AppState::new("%0".into());
        let mut pane = test_pane("1");
        pane.status = status;
        state.repo_groups = vec![RepoGroup {
            name: "repo".into(),
            has_focus: false,
            panes: vec![(pane, PaneGitInfo::default())],
        }];
        state
    }

    #[test]
    fn reversal_resets_bounce_but_preserves_walk_clock() {
        let mut state = state_with_agent(PaneStatus::Idle);
        state.pet_state = PetState::WalkRight;
        state.pet_walk_tick = 7;
        state.pet_walk_seed = 42;
        state.pet_walk_bounce_next_tick = 10;
        state.pet_walk_bounce_lift_until = 8;

        state.tick_pet(60);
        assert_eq!(state.pet_walk_tick, 7);
        assert_eq!(state.pet_walk_seed, 42);
        assert_eq!(state.pet_walk_bounce_next_tick, 0);
        assert_eq!(state.pet_walk_bounce_lift_until, 0);
    }

    #[test]
    fn pet_state_defaults() {
        let state = AppState::new("%0".into());
        assert!(matches!(state.pet_state, crate::ui::pet::PetState::Idle));
        assert_eq!(state.pet_x, crate::ui::pet::PET_HOME_X);
        assert_eq!(state.pet_frame, 0);
        assert_eq!(state.pet_working_frame_tick, 0);
        assert_eq!(state.pet_bob_timer, 0);
        assert_eq!(state.pet_walk_bounce_next_tick, 0);
        assert_eq!(state.pet_walk_bounce_lift_until, 0);
        assert_eq!(state.pet_working_paper_timer, 0);
        assert_eq!(state.pet_working_paper_next_lift_tick, 0);
        assert_eq!(state.pet_working_paper_lift_until, 0);
        assert_eq!(state.pet_working_paper_x_offset, 0);
        assert!(state.pet_idle_jump_tick < crate::ui::pet::BOB_INTERVAL);
        assert!(state.pet_idle_blink_tick < crate::ui::pet::BOB_INTERVAL);
        assert_ne!(state.pet_idle_jump_tick, state.pet_idle_blink_tick);
        assert!(state.pet_idle_wave_tick < crate::ui::pet::BOB_INTERVAL);
        if state.pet_idle_wave_enabled {
            assert!((16..=19).contains(&state.pet_idle_wave_tick));
        } else {
            assert_eq!(state.pet_idle_wave_tick, 0);
        }
    }

    #[test]
    fn tick_pet_idle_to_walk_right_on_running() {
        let mut state = state_with_agent(PaneStatus::Running);
        state.tick_pet(60);
        assert!(matches!(
            state.pet_state,
            crate::ui::pet::PetState::WalkRight
        ));
        assert!(state.pet_x > crate::ui::pet::PET_HOME_X);
    }

    #[test]
    fn running_count_treats_active_statuses_as_working() {
        let mut state = AppState::new("%0".into());
        let mut running = test_pane("1");
        running.status = PaneStatus::Running;
        let mut background = test_pane("2");
        background.status = PaneStatus::Background;
        let mut waiting = test_pane("3");
        waiting.status = PaneStatus::Waiting;
        let mut idle = test_pane("4");
        idle.status = PaneStatus::Idle;
        let mut error = test_pane("5");
        error.status = PaneStatus::Error;
        state.repo_groups = vec![RepoGroup {
            name: "repo".into(),
            has_focus: false,
            panes: vec![
                (running, PaneGitInfo::default()),
                (background, PaneGitInfo::default()),
                (waiting, PaneGitInfo::default()),
                (idle, PaneGitInfo::default()),
                (error, PaneGitInfo::default()),
            ],
        }];
        assert_eq!(state.running_count(), 3);
    }

    #[test]
    fn tick_pet_walks_to_work_for_a_background_only_agent() {
        // Regression: fork-added `Background` panes are still working, so a
        // Background-only sidebar must not send the pet home.
        let mut state = state_with_agent(PaneStatus::Background);
        state.tick_pet(60);
        assert!(matches!(
            state.pet_state,
            crate::ui::pet::PetState::WalkRight
        ));
        assert!(state.pet_x > crate::ui::pet::PET_HOME_X);
    }

    #[test]
    fn tick_pet_works_for_a_waiting_only_agent() {
        let mut state = state_with_agent(PaneStatus::Waiting);
        state.pet_state = crate::ui::pet::PetState::Working;
        state.pet_x = 40;
        state.tick_pet(60);
        assert!(matches!(state.pet_state, crate::ui::pet::PetState::Working));
    }

    #[test]
    fn tick_pet_walk_right_to_working_at_desk() {
        let mut state = state_with_agent(PaneStatus::Running);
        let panel_width = 60u16;
        let working_width = crate::ui::pet::CHAIR_WIDTH + 3;
        let stop_x = panel_width.saturating_sub(
            crate::ui::pet::DESK_OFFSET + crate::ui::pet::DESK_WIDTH + working_width,
        );
        state.pet_state = crate::ui::pet::PetState::WalkRight;
        state.pet_x = stop_x - 1;
        state.tick_pet(panel_width);
        assert!(matches!(state.pet_state, crate::ui::pet::PetState::Working));
    }

    #[test]
    fn tick_pet_walk_right_schedules_bounce() {
        let mut state = state_with_agent(PaneStatus::Running);
        state.pet_state = crate::ui::pet::PetState::WalkRight;
        state.pet_x = 20;

        state.tick_pet(60);

        assert!(state.pet_walk_bounce_next_tick > 0);
        assert!(state.pet_walk_bounce_next_tick > state.pet_walk_tick);
    }

    #[test]
    fn tick_pet_walk_right_returns_to_walk_left_when_running_stops() {
        let mut state = state_with_agent(PaneStatus::Idle);
        state.pet_state = crate::ui::pet::PetState::WalkRight;
        state.pet_x = 20;

        state.tick_pet(60);

        assert!(matches!(
            state.pet_state,
            crate::ui::pet::PetState::WalkLeft
        ));
        assert_eq!(state.pet_frame, 0);
        assert_eq!(state.pet_x, 20);
    }

    #[test]
    fn tick_pet_working_to_walk_left_when_no_running() {
        let mut state = state_with_agent(PaneStatus::Idle);
        state.pet_state = crate::ui::pet::PetState::Working;
        state.pet_x = 40;
        state.tick_pet(60);
        assert!(matches!(
            state.pet_state,
            crate::ui::pet::PetState::WalkLeft
        ));
    }

    #[test]
    fn tick_pet_working_holds_hand_frame_for_two_ticks() {
        let mut state = state_with_agent(PaneStatus::Running);
        state.pet_state = crate::ui::pet::PetState::Working;
        state.pet_x = 40;
        state.pet_frame = 1;

        state.tick_pet(60);
        assert_eq!(state.pet_frame, 1);

        state.tick_pet(60);
        assert_eq!(state.pet_frame, 2);
    }

    #[test]
    fn tick_pet_walk_left_returns_to_walk_right_when_running_resumes() {
        let mut state = state_with_agent(PaneStatus::Running);
        state.pet_state = crate::ui::pet::PetState::WalkLeft;
        state.pet_x = 20;

        state.tick_pet(60);

        assert!(matches!(
            state.pet_state,
            crate::ui::pet::PetState::WalkRight
        ));
        assert_eq!(state.pet_frame, 0);
        assert_eq!(state.pet_x, 20);
    }

    #[test]
    fn tick_pet_walk_left_to_idle_at_home() {
        let mut state = AppState::new("%0".into());
        state.pet_state = crate::ui::pet::PetState::WalkLeft;
        state.pet_x = crate::ui::pet::PET_HOME_X + 1;
        state.tick_pet(60);
        assert_eq!(state.pet_x, crate::ui::pet::PET_HOME_X);
        state.tick_pet(60);
        assert!(matches!(state.pet_state, crate::ui::pet::PetState::Idle));
    }

    #[test]
    fn tick_pet_idle_bob() {
        let mut state = AppState::new("%0".into());
        for _ in 0..crate::ui::pet::BOB_INTERVAL {
            state.tick_pet(60);
        }
        assert_eq!(state.pet_bob_timer, 0);
    }

    #[test]
    fn property_pet_counts_active_panes_across_repositories() {
        use PaneStatus::{Background, Error, Idle, Running, Unknown, Waiting};
        let statuses = [Running, Background, Waiting, Idle, Error, Unknown];
        let group = |id: &str, status: &PaneStatus| {
            let mut pane = test_pane(id);
            pane.status = status.clone();
            RepoGroup {
                name: id.into(),
                has_focus: false,
                panes: vec![(pane, PaneGitInfo::default())],
            }
        };
        let mut state = AppState::new("%sidebar".into());
        for a in &statuses {
            for b in &statuses {
                state.repo_groups = vec![group("%1", a), group("%2", b)];
                let expected = [a, b].iter().filter(|s| s.is_active()).count();
                assert_eq!(state.running_count(), expected, "{a:?}, {b:?}");
            }
        }
    }
}
