use std::collections::HashMap;

use crate::tmux::{self, PaneStatus};

const DEFAULT_RUNNING_ICON: &str = "";
const RUNNING_FRAMES: [&str; 4] = ["", "", "", ""];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusIcons {
    /// Icon for the "All" filter in the top filter bar.
    all: String,
    running: String,
    background: String,
    waiting: String,
    idle: String,
    ready: String,
    reviewing: String,
    error: String,
    unknown: String,
    animate_running: bool,
}

impl Default for StatusIcons {
    fn default() -> Self {
        Self::from_options(&HashMap::new())
    }
}

impl StatusIcons {
    /// Only the built-in running icon animates. Even an explicit override
    /// equal to the default glyph selects a static icon.
    pub fn from_options(opts: &HashMap<String, String>) -> Self {
        let read = |key: &str| opts.get(key).map(|s| s.trim()).filter(|s| !s.is_empty());
        let running = read(tmux::SIDEBAR_ICON_RUNNING);
        Self {
            all: read(tmux::SIDEBAR_ICON_ALL).unwrap_or("").into(),
            running: running.unwrap_or(DEFAULT_RUNNING_ICON).into(),
            background: read(tmux::SIDEBAR_ICON_BACKGROUND).unwrap_or("").into(),
            waiting: read(tmux::SIDEBAR_ICON_WAITING).unwrap_or("").into(),
            idle: read(tmux::SIDEBAR_ICON_IDLE).unwrap_or("").into(),
            ready: read(tmux::SIDEBAR_ICON_READY).unwrap_or("").into(),
            reviewing: read(tmux::SIDEBAR_ICON_REVIEWING).unwrap_or("").into(),
            error: read(tmux::SIDEBAR_ICON_ERROR).unwrap_or("").into(),
            unknown: read(tmux::SIDEBAR_ICON_UNKNOWN).unwrap_or("").into(),
            animate_running: running.is_none(),
        }
    }

    /// Icon used for the "All" filter (not tied to any PaneStatus).
    pub fn all_icon(&self) -> &str {
        self.all.as_str()
    }

    pub fn status_icon(&self, status: &PaneStatus) -> &str {
        match status {
            PaneStatus::Running => self.running.as_str(),
            PaneStatus::Background => self.background.as_str(),
            PaneStatus::Waiting => self.waiting.as_str(),
            PaneStatus::Idle => self.idle.as_str(),
            PaneStatus::Error => self.error.as_str(),
            PaneStatus::Unknown => self.unknown.as_str(),
        }
    }

    pub fn pane_icon(&self, status: &PaneStatus, wait_reason: &str) -> &str {
        match wait_reason {
            crate::tmux::WAIT_REASON_RESPONSE_READY => self.ready.as_str(),
            crate::tmux::WAIT_REASON_RESPONSE_REVIEWING => self.reviewing.as_str(),
            _ => self.status_icon(status),
        }
    }

    /// Return the pane icon for this second, animating only the default running icon.
    /// User-configured running icons remain static.
    pub fn pane_icon_at(&self, status: &PaneStatus, wait_reason: &str, now: u64) -> &str {
        if now > 0
            && *status == PaneStatus::Running
            && wait_reason.is_empty()
            && self.animate_running
        {
            let phase = (now % RUNNING_FRAMES.len() as u64) as usize;
            RUNNING_FRAMES[phase]
        } else {
            self.pane_icon(status, wait_reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_icons_match_current_glyphs() {
        let icons = StatusIcons::default();
        assert_eq!(icons.all_icon(), "");
        assert_eq!(icons.status_icon(&PaneStatus::Running), "");
        assert_eq!(icons.status_icon(&PaneStatus::Background), "");
        assert_eq!(icons.status_icon(&PaneStatus::Waiting), "");
        assert_eq!(icons.status_icon(&PaneStatus::Idle), "");
        assert_eq!(icons.status_icon(&PaneStatus::Error), "");
        assert_eq!(icons.status_icon(&PaneStatus::Unknown), "");
        assert_eq!(
            icons.pane_icon(&PaneStatus::Waiting, tmux::WAIT_REASON_RESPONSE_READY),
            ""
        );
    }

    #[test]
    fn tmux_options_override_defaults() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_ICON_ALL.into(), "∀".into());
        opts.insert(tmux::SIDEBAR_ICON_RUNNING.into(), "◉".into());
        opts.insert(tmux::SIDEBAR_ICON_BACKGROUND.into(), "⊙".into());
        opts.insert(tmux::SIDEBAR_ICON_UNKNOWN.into(), "∎".into());

        let icons = StatusIcons::from_options(&opts);
        assert_eq!(icons.all_icon(), "∀");
        assert_eq!(icons.status_icon(&PaneStatus::Running), "◉");
        assert_eq!(icons.status_icon(&PaneStatus::Background), "⊙");
        assert_eq!(icons.status_icon(&PaneStatus::Unknown), "∎");
        assert_eq!(icons.status_icon(&PaneStatus::Waiting), "");
    }

    #[test]
    fn default_running_icon_animates_at_one_second_phases() {
        let icons = StatusIcons::default();

        assert_eq!(
            icons.pane_icon_at(&PaneStatus::Running, "", 0),
            DEFAULT_RUNNING_ICON
        );

        for (phase, expected) in RUNNING_FRAMES.iter().enumerate() {
            let now = phase as u64 + RUNNING_FRAMES.len() as u64;
            assert_eq!(icons.pane_icon_at(&PaneStatus::Running, "", now), *expected);
            assert_eq!(crate::ui::text::display_width(expected), 1);
        }
        assert_eq!(
            icons.pane_icon_at(&PaneStatus::Running, "", 8),
            RUNNING_FRAMES[0]
        );
    }

    #[test]
    fn custom_or_overridden_icons_remain_static() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_ICON_RUNNING.into(), "◆".into());
        let icons = StatusIcons::from_options(&opts);

        assert_eq!(icons.pane_icon_at(&PaneStatus::Running, "", 2), "◆");
        opts.insert(
            tmux::SIDEBAR_ICON_RUNNING.into(),
            DEFAULT_RUNNING_ICON.into(),
        );
        assert_eq!(
            StatusIcons::from_options(&opts).pane_icon_at(&PaneStatus::Running, "", 2),
            DEFAULT_RUNNING_ICON
        );
        assert_eq!(
            StatusIcons::default().pane_icon_at(
                &PaneStatus::Running,
                tmux::WAIT_REASON_RESPONSE_READY,
                2,
            ),
            ""
        );
    }
}
