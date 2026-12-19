use std::collections::{HashMap, HashSet};
#[cfg(target_os = "macos")]
use std::io::Read;
use std::process::Command;
use std::process::Stdio;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::time::now_epoch_secs;
use crate::tmux;

pub(crate) const DESKTOP_NOTIFICATION_COOLDOWN_SECS: u64 = 120;
#[cfg(not(test))]
const DESKTOP_NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(3);
const DESKTOP_NOTIFICATION_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesktopNotificationKind {
    TaskCompleted,
    TaskFailed,
    PermissionRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesktopNotificationEvent {
    Stop,
    Notification,
    TaskCompleted,
    StopFailure,
    PermissionDenied,
}

impl DesktopNotificationEvent {
    pub const ALL: [Self; 5] = [
        Self::Stop,
        Self::Notification,
        Self::TaskCompleted,
        Self::StopFailure,
        Self::PermissionDenied,
    ];

    /// Events that require user attention by default. Completion events are
    /// opt-in because background and sub-agent turns can otherwise be noisy.
    pub const DEFAULT: [Self; 3] = [
        Self::Notification,
        Self::StopFailure,
        Self::PermissionDenied,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Notification => "notification",
            Self::TaskCompleted => "task_completed",
            Self::StopFailure => "stop_failure",
            Self::PermissionDenied => "permission_denied",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "stop" => Some(Self::Stop),
            "notification" => Some(Self::Notification),
            "task_completed" => Some(Self::TaskCompleted),
            "stop_failure" => Some(Self::StopFailure),
            "permission_denied" => Some(Self::PermissionDenied),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotificationSettings {
    pub enabled: bool,
    pub events: HashSet<DesktopNotificationEvent>,
}

pub struct DesktopNotification<'a> {
    pub kind: DesktopNotificationKind,
    pub event: DesktopNotificationEvent,
    pub fingerprint: &'a str,
    pub agent: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub body: &'a str,
}

impl Default for DesktopNotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            events: DesktopNotificationEvent::DEFAULT.iter().copied().collect(),
        }
    }
}

impl DesktopNotificationSettings {
    pub fn from_tmux_options(opts: &HashMap<String, String>) -> Self {
        Self::from_tmux_options_with_backend(opts, notification_backend_available())
    }

    fn from_tmux_options_with_backend(
        opts: &HashMap<String, String>,
        backend_available: bool,
    ) -> Self {
        let enabled = read_bool(opts, tmux::SIDEBAR_NOTIFICATIONS).unwrap_or(true);
        let enabled = enabled && backend_available;
        let events = opts
            .get(tmux::SIDEBAR_NOTIFICATIONS_EVENTS)
            .map_or_else(|| Self::default().events, |raw| parse_events(raw));

        Self { enabled, events }
    }

    pub fn from_tmux() -> Self {
        Self::from_tmux_options(&tmux::get_all_global_options())
    }

    pub fn event_enabled(&self, event: DesktopNotificationEvent) -> bool {
        self.events.contains(&event)
    }
}

fn parse_events(raw: &str) -> HashSet<DesktopNotificationEvent> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return HashSet::new();
    }
    if trimmed.eq_ignore_ascii_case("all") {
        return DesktopNotificationEvent::ALL.iter().copied().collect();
    }
    trimmed
        .split(',')
        .filter_map(DesktopNotificationEvent::from_token)
        .collect()
}

pub fn format_title(repo: Option<&str>, branch: Option<&str>, agent: &str) -> String {
    let repo = repo.map(str::trim).filter(|s| !s.is_empty());
    let branch = branch.map(str::trim).filter(|s| !s.is_empty());
    match (repo, branch) {
        (Some(repo), Some(branch)) => format!("{repo} ({branch}) / {agent}"),
        (Some(repo), None) => format!("{repo} / {agent}"),
        _ => agent.to_string(),
    }
}

pub fn format_context(repo: Option<&str>, branch: Option<&str>) -> String {
    let repo = repo.map(str::trim).filter(|s| !s.is_empty());
    let branch = branch.map(str::trim).filter(|s| !s.is_empty());
    match (repo, branch) {
        (Some(repo), Some(branch)) => format!("{repo} · {branch}"),
        (Some(repo), None) => repo.to_string(),
        _ => String::new(),
    }
}

pub fn run_scoped_fingerprint(started_at: Option<u64>, fingerprint: &str) -> String {
    match started_at {
        Some(started_at) => format!("{started_at}:{fingerprint}"),
        None => fingerprint.to_string(),
    }
}

/// Returns true if a notification of `kind` has already fired for the
/// current `run_id` on this pane. Use to dedupe events that share a kind
/// but use distinct fingerprints (e.g. `Stop` vs explicit `TaskCompleted`
/// in the same run).
pub fn has_run_scoped_stamp(
    pane_id: &str,
    kind: DesktopNotificationKind,
    run_id: Option<u64>,
) -> bool {
    let Some(run_id) = run_id else { return false };
    if pane_id.is_empty() {
        return false;
    }
    let raw = tmux::get_pane_option_value(pane_id, stamp_option_key(kind));
    let Some(stamp) = parse_stamp(&raw) else {
        return false;
    };
    stamp.fingerprint.starts_with(&format!("{run_id}:"))
}

pub fn notify_if_allowed(
    settings: &DesktopNotificationSettings,
    pane_id: &str,
    notification: DesktopNotification<'_>,
) -> bool {
    if !settings.enabled || pane_id.is_empty() || !settings.event_enabled(notification.event) {
        return false;
    }
    // Tmux focus alone does not prove desktop visibility on macOS. There,
    // suppress only when Ghostty is actually the frontmost app; another Space
    // or app fails open and still receives the notification. Other platforms
    // retain the original tmux-focused behavior.
    if target_pane_is_foreground(pane_id) {
        return false;
    }
    let key = stamp_option_key(notification.kind);
    let normalized_fingerprint = normalize_fingerprint(notification.fingerprint);
    let now = now_epoch_secs();
    let current = tmux::get_pane_option_value(pane_id, key);
    if let Some(stamp) = parse_stamp(&current)
        && stamp.fingerprint == normalized_fingerprint
        && now.saturating_sub(stamp.timestamp) < DESKTOP_NOTIFICATION_COOLDOWN_SECS
    {
        return false;
    }

    match send_desktop_notification(
        notification.event,
        notification.agent,
        notification.title,
        notification.subtitle,
        notification.body,
    ) {
        Ok(()) => {
            tmux::set_pane_option(pane_id, key, &encode_stamp(now, &normalized_fingerprint));
            true
        }
        Err(err) => {
            eprintln!("desktop notification failed: {err}");
            false
        }
    }
}

fn target_pane_is_foreground(pane_id: &str) -> bool {
    let Some(output) = tmux::run_tmux(&["list-clients", "-F", "#{client_flags}|#{pane_id}"]) else {
        return false;
    };
    let focused = focused_client_is_viewing_pane(&output, pane_id);
    #[cfg(target_os = "macos")]
    {
        focused
            && macos_frontmost_application()
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("Ghostty"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        focused
    }
}

fn focused_client_is_viewing_pane(output: &str, pane_id: &str) -> bool {
    output.lines().any(|line| {
        let Some((flags, client_pane)) = line.split_once('|') else {
            return false;
        };
        client_pane == pane_id && flags.split(',').any(|flag| flag == "focused")
    })
}

#[cfg(target_os = "macos")]
fn macos_frontmost_application() -> Option<String> {
    let mut command = Command::new("osascript");
    command
        .args(["-e", "tell application \"System Events\" to get name of first application process whose frontmost is true"])
        .stdout(std::process::Stdio::piped())
        .stderr(Stdio::null());
    run_command_capture(
        &mut command,
        "osascript",
        DESKTOP_NOTIFICATION_PROBE_TIMEOUT,
    )
    .ok()
}

fn read_bool(opts: &HashMap<String, String>, key: &str) -> Option<bool> {
    let raw = opts.get(key)?.trim().to_ascii_lowercase();
    match raw.as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

struct NotificationStamp {
    timestamp: u64,
    fingerprint: String,
}

fn stamp_option_key(kind: DesktopNotificationKind) -> &'static str {
    match kind {
        DesktopNotificationKind::TaskCompleted => tmux::PANE_OS_NOTIFY_TASK_COMPLETED,
        DesktopNotificationKind::TaskFailed => tmux::PANE_OS_NOTIFY_TASK_FAILED,
        DesktopNotificationKind::PermissionRequired => tmux::PANE_OS_NOTIFY_PERMISSION_REQUIRED,
    }
}

fn encode_stamp(timestamp: u64, fingerprint: &str) -> String {
    format!("{}|{}", timestamp, fingerprint)
}

fn parse_stamp(raw: &str) -> Option<NotificationStamp> {
    let (ts, fingerprint) = raw.split_once('|')?;
    Some(NotificationStamp {
        timestamp: ts.parse().ok()?,
        fingerprint: fingerprint.to_string(),
    })
}

fn normalize_fingerprint(value: &str) -> String {
    value.replace(['|', '\n', '\r'], " ")
}

#[cfg(test)]
fn send_desktop_notification(
    event: DesktopNotificationEvent,
    agent: &str,
    title: &str,
    subtitle: &str,
    body: &str,
) -> Result<(), String> {
    let _ = (event, agent, title, subtitle, body);
    Ok(())
}

#[cfg(not(test))]
fn send_desktop_notification(
    event: DesktopNotificationEvent,
    agent: &str,
    title: &str,
    subtitle: &str,
    body: &str,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = title;
        let script = macos_notification_script(event, agent, subtitle, body);
        let mut command = Command::new("osascript");
        command
            .args(["-e", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run_notification_command(&mut command, "osascript", DESKTOP_NOTIFICATION_TIMEOUT)
    }

    #[cfg(target_os = "linux")]
    {
        let _ = (event, agent, subtitle);
        let mut command = Command::new("notify-send");
        command
            .args([
                "--app-name=tmux-agent-sidebar",
                "--urgency=normal",
                title,
                body,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run_notification_command(&mut command, "notify-send", DESKTOP_NOTIFICATION_TIMEOUT)
    }

    #[cfg(target_os = "windows")]
    {
        let _ = (event, agent, title, subtitle, body);
        Err("desktop notifications are not supported on Windows yet".into())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (event, agent, title, subtitle, body);
        Err("desktop notifications are not supported on this platform".into())
    }
}

#[cfg(target_os = "macos")]
fn localized_title(event: DesktopNotificationEvent, agent: &str) -> String {
    let agent = match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "kimi" => "Kimi Code",
        "opencode" => "OpenCode",
        other => other,
    };
    match event {
        DesktopNotificationEvent::Stop => format!("🟢 {agent} 已完成"),
        DesktopNotificationEvent::Notification => format!("🟡 {agent} 需要操作"),
        DesktopNotificationEvent::TaskCompleted => format!("🟢 {agent} 子任务已完成"),
        DesktopNotificationEvent::StopFailure => format!("🔴 {agent} 执行失败"),
        DesktopNotificationEvent::PermissionDenied => format!("🔴 {agent} 权限被拒绝"),
    }
}

#[cfg(target_os = "macos")]
fn macos_notification_script(
    event: DesktopNotificationEvent,
    agent: &str,
    subtitle: &str,
    body: &str,
) -> String {
    let title = escape_applescript(&localized_title(event, agent));
    let subtitle = escape_applescript(subtitle);
    let body = escape_applescript(body);
    if subtitle.is_empty() {
        format!("display notification \"{body}\" with title \"{title}\" sound name \"default\"")
    } else {
        format!(
            "display notification \"{body}\" with title \"{title}\" subtitle \"{subtitle}\" sound name \"default\""
        )
    }
}

fn notification_backend_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("osascript");
        command
            .args(["-e", "return 0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run_notification_command(
            &mut command,
            "osascript",
            DESKTOP_NOTIFICATION_PROBE_TIMEOUT,
        )
        .is_ok()
    }

    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new("notify-send");
        command
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        run_notification_command(
            &mut command,
            "notify-send",
            DESKTOP_NOTIFICATION_PROBE_TIMEOUT,
        )
        .is_ok()
    }

    #[cfg(target_os = "windows")]
    {
        false
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn escape_applescript(value: &str) -> String {
    value
        .replace(['\n', '\r'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn run_notification_command(
    command: &mut Command,
    command_name: &str,
    timeout: Duration,
) -> Result<(), String> {
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to spawn {command_name}: {err}"))?;
    let start = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!("{command_name} exited with status {status}"));
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{command_name} timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(format!("failed to wait on {command_name}: {err}")),
        }
    }
}

#[cfg(target_os = "macos")]
fn run_command_capture(
    command: &mut Command,
    command_name: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to spawn {command_name}: {err}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut output = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    stdout
                        .read_to_string(&mut output)
                        .map_err(|err| format!("failed to read {command_name}: {err}"))?;
                }
                return Ok(output.trim().to_string());
            }
            Ok(Some(status)) => {
                return Err(format!("{command_name} exited with status {status}"));
            }
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{command_name} timed out after {}s",
                    timeout.as_secs()
                ));
            }
            Ok(None) => sleep(Duration::from_millis(25)),
            Err(err) => return Err(format!("failed to wait on {command_name}: {err}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_parse_bool_and_numbers() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_NOTIFICATIONS.into(), "on".into());

        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        assert!(settings.enabled);
    }

    #[test]
    fn settings_default_when_invalid() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_NOTIFICATIONS.into(), "maybe".into());

        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        assert!(settings.enabled);
    }

    #[test]
    fn settings_disable_when_off() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_NOTIFICATIONS.into(), "off".into());

        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        assert!(!settings.enabled);
    }

    #[test]
    fn settings_disable_when_backend_missing() {
        let opts = HashMap::new();
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, false);
        assert!(!settings.enabled);
    }

    #[test]
    fn format_title_variants() {
        assert_eq!(
            format_title(Some("repo"), Some("feat/xyz"), "claude"),
            "repo (feat/xyz) / claude"
        );
        assert_eq!(format_title(Some("repo"), None, "claude"), "repo / claude");
        assert_eq!(
            format_title(Some("repo"), Some(""), "claude"),
            "repo / claude"
        );
        assert_eq!(format_title(None, Some("feat"), "claude"), "claude");
        assert_eq!(format_title(None, None, "claude"), "claude");
    }

    #[test]
    fn format_context_variants() {
        assert_eq!(
            format_context(Some("repo"), Some("feat/xyz")),
            "repo · feat/xyz"
        );
        assert_eq!(format_context(Some("repo"), None), "repo");
        assert_eq!(format_context(None, Some("feat/xyz")), "");
        assert_eq!(format_context(None, None), "");
    }

    #[test]
    fn focused_client_visibility_requires_same_pane() {
        let clients = "attached,focused,UTF-8|%7\nattached,UTF-8|%8\n";
        assert!(focused_client_is_viewing_pane(clients, "%7"));
        assert!(!focused_client_is_viewing_pane(clients, "%8"));
        assert!(!focused_client_is_viewing_pane(clients, "%9"));
    }

    #[test]
    fn malformed_client_rows_are_not_treated_as_visible() {
        assert!(!focused_client_is_viewing_pane(
            "focused-without-pane",
            "%7"
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_script_uses_system_default_notification_sound() {
        let script = macos_notification_script(
            DesktopNotificationEvent::Stop,
            "codex",
            "dotfiles · main",
            "修复完成",
        );
        assert_eq!(
            script,
            "display notification \"修复完成\" with title \"🟢 Codex 已完成\" subtitle \"dotfiles · main\" sound name \"default\""
        );
    }

    #[test]
    fn stamp_round_trip() {
        let stamp = encode_stamp(123, "foo bar");
        let parsed = parse_stamp(&stamp).unwrap();
        assert_eq!(parsed.timestamp, 123);
        assert_eq!(parsed.fingerprint, "foo bar");
    }

    #[test]
    fn fingerprint_is_normalized() {
        assert_eq!(
            normalize_fingerprint("foo|bar\nbaz\rqux"),
            "foo bar baz qux"
        );
    }

    #[test]
    fn events_default_to_default_set_when_unset() {
        let opts = HashMap::new();
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        for event in DesktopNotificationEvent::DEFAULT {
            assert!(settings.event_enabled(event), "expected {event:?} enabled");
        }
        assert!(
            !settings.event_enabled(DesktopNotificationEvent::Stop),
            "stop should be opt-in to avoid completion noise"
        );
        assert!(
            !settings.event_enabled(DesktopNotificationEvent::TaskCompleted),
            "task_completed should be opt-in"
        );
    }

    #[test]
    fn events_parse_explicit_subset() {
        let mut opts = HashMap::new();
        opts.insert(
            tmux::SIDEBAR_NOTIFICATIONS_EVENTS.into(),
            "stop, permission_denied".into(),
        );
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        assert!(settings.event_enabled(DesktopNotificationEvent::Stop));
        assert!(settings.event_enabled(DesktopNotificationEvent::PermissionDenied));
        assert!(!settings.event_enabled(DesktopNotificationEvent::Notification));
        assert!(!settings.event_enabled(DesktopNotificationEvent::TaskCompleted));
        assert!(!settings.event_enabled(DesktopNotificationEvent::StopFailure));
    }

    #[test]
    fn events_all_keyword_enables_every_event() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_NOTIFICATIONS_EVENTS.into(), "all".into());
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        for event in DesktopNotificationEvent::ALL {
            assert!(settings.event_enabled(event));
        }
    }

    #[test]
    fn events_empty_value_disables_every_event() {
        let mut opts = HashMap::new();
        opts.insert(tmux::SIDEBAR_NOTIFICATIONS_EVENTS.into(), "".into());
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        for event in DesktopNotificationEvent::ALL {
            assert!(!settings.event_enabled(event));
        }
    }

    #[test]
    fn events_unknown_tokens_are_ignored() {
        let mut opts = HashMap::new();
        opts.insert(
            tmux::SIDEBAR_NOTIFICATIONS_EVENTS.into(),
            "stop,bogus, task_completed".into(),
        );
        let settings = DesktopNotificationSettings::from_tmux_options_with_backend(&opts, true);
        assert!(settings.event_enabled(DesktopNotificationEvent::Stop));
        assert!(settings.event_enabled(DesktopNotificationEvent::TaskCompleted));
        assert!(!settings.event_enabled(DesktopNotificationEvent::Notification));
    }

    #[test]
    fn has_run_scoped_stamp_returns_false_without_stamp() {
        let _guard = tmux::test_mock::install();
        let pane = "%PANE_NO_STAMP";
        assert!(!has_run_scoped_stamp(
            pane,
            DesktopNotificationKind::TaskCompleted,
            Some(1_700_000_000_000),
        ));
    }

    #[test]
    fn has_run_scoped_stamp_matches_current_run() {
        let _guard = tmux::test_mock::install();
        let pane = "%PANE_CURRENT_RUN";
        let run_id = 1_700_000_000_000_u64;
        let stamp = encode_stamp(42, &format!("{run_id}:task-xyz"));
        tmux::test_mock::set(
            pane,
            stamp_option_key(DesktopNotificationKind::TaskCompleted),
            &stamp,
        );
        assert!(has_run_scoped_stamp(
            pane,
            DesktopNotificationKind::TaskCompleted,
            Some(run_id),
        ));
    }

    #[test]
    fn has_run_scoped_stamp_rejects_stale_run() {
        let _guard = tmux::test_mock::install();
        let pane = "%PANE_STALE_RUN";
        let old_run = 1_600_000_000_000_u64;
        let new_run = 1_700_000_000_000_u64;
        let stamp = encode_stamp(42, &format!("{old_run}:task-xyz"));
        tmux::test_mock::set(
            pane,
            stamp_option_key(DesktopNotificationKind::TaskCompleted),
            &stamp,
        );
        assert!(!has_run_scoped_stamp(
            pane,
            DesktopNotificationKind::TaskCompleted,
            Some(new_run),
        ));
    }

    #[test]
    fn has_run_scoped_stamp_requires_run_id() {
        let _guard = tmux::test_mock::install();
        let pane = "%PANE_NO_RUN_ID";
        let stamp = encode_stamp(42, "1700000000000:task-xyz");
        tmux::test_mock::set(
            pane,
            stamp_option_key(DesktopNotificationKind::TaskCompleted),
            &stamp,
        );
        assert!(!has_run_scoped_stamp(
            pane,
            DesktopNotificationKind::TaskCompleted,
            None,
        ));
    }
}

#[cfg(test)]
mod property_notification_branch {
    use super::*;

    #[test]
    fn nonempty_branches_distinguish_worktrees_of_the_same_repo() {
        for repo in ["repo", "my project", "工作"] {
            for agent in ["claude", "codex", "opencode"] {
                let title = |branch: &str| format_title(Some(repo), Some(branch), agent);
                let base = title("");
                assert_eq!(title(" \t "), base);
                for branch in ["main", "feature/topic", "修正"] {
                    assert_eq!(
                        title(&format!(" {branch} ")),
                        format!("{repo} ({branch}) / {agent}")
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod property_inert_notifications {
    use super::*;

    #[test]
    fn unit_tests_never_dispatch_to_a_desktop_backend() {
        // Re-enter with only recording shims on PATH. A regression must never
        // actually display a notification, even when run outside verify.sh.
        if std::env::var_os("SIDEBAR_TEST_NOTIFICATION_CHILD").is_some() {
            assert_eq!(std::env::var("PATH").unwrap(), ".");
            for event in DesktopNotificationEvent::ALL {
                for agent in ["claude", "codex"] {
                    send_desktop_notification(event, agent, "title", "subtitle", "body").unwrap();
                }
            }
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let calls = dir.path().join("calls");
        std::fs::write(&calls, "").unwrap();
        for backend in ["osascript", "notify-send"] {
            let script = dir.path().join(backend);
            std::fs::write(&script, "#!/bin/sh\necho sent >> calls\n").unwrap();
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .current_dir(dir.path())
            .env_clear()
            .env("PATH", ".")
            .env("SIDEBAR_TEST_NOTIFICATION_CHILD", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(calls).unwrap(), "");
    }
}
