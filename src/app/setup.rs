use crate::cli::plugin_state;
use crate::session;
use crate::state::AppState;
use crate::ui;

/// Construct and prime the initial [`AppState`] before the event loop starts.
///
/// Equivalent to the original `run_app` prelude in `src/main.rs`: installs the
/// color theme/icons from tmux options, loads global filter state, resolves
/// the Claude plugin install version once at startup, seeds session names
/// synchronously so native titles render on the first frame, and performs
/// the first refresh pass.
pub(super) fn init_state(tmux_pane: String) -> AppState {
    let mut state = AppState::new(tmux_pane);
    let options = crate::tmux::get_all_global_options();
    state.theme = ui::colors::ColorTheme::from_options(&options);
    state.icons = ui::icons::StatusIcons::from_options(&options);
    state.bottom_panel_height = ui::bottom_panel_height_from_options(&options);
    state.pet_enabled = ui::pet_enabled_from_options(&options);
    state.quota_enabled = ui::quota_enabled_from_options(&options);
    state.quota.kimi_enabled = ui::quota_kimi_enabled_from_options(&options);
    state.band_enabled = ui::band_enabled_from_options(&options);
    state.notices.hook_check_agents = crate::state::hook_check_agents_from_options(&options);
    state.refresh_mode = crate::state::RefreshMode::from_option(
        options
            .get(crate::tmux::SIDEBAR_REFRESH_MODE)
            .map(String::as_str),
    );
    state.global.apply_all(&options);

    // Resolve the installed Claude Code plugin status only when Claude
    // hook checks are enabled. Restart the sidebar after changing this
    // option or after a /plugin install, /plugin uninstall, or /plugin
    // update to pick up the new state.
    let check_claude = state
        .notices
        .hook_check_agents
        .iter()
        .any(|agent| agent == crate::tmux::CLAUDE_AGENT);
    if check_claude {
        state.notices.claude_plugin_status = plugin_state::installed_plugin_status();
        state.notices.claude_settings_has_residual_hooks =
            plugin_state::claude_settings_has_residual_hooks();
    }
    // Notice inputs are static after the two lines above, so compute
    // them once here instead of from the per-tick refresh loop. This
    // also decouples the status indicator from `focused_pane_id`, so killing
    // the last agent pane no longer drops outstanding setup warnings.
    state.refresh_notices();
    // Populate session names synchronously before the first draw so
    // native titles show up without waiting for the first
    // background scan tick.
    state.apply_session_names(session::scan_session_names());
    state.refresh();
    let can_show_git = if state.bottom_panel_height > 0 {
        state.bottom_tab == crate::state::BottomTab::GitStatus
    } else {
        state.band_enabled
    };
    if can_show_git && let Some(path) = &state.focus_state.focused_pane_path {
        state.apply_git_data(crate::git::fetch_git_data(path));
    }

    state
}
