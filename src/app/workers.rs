use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use crate::git::{self, GitData};
use crate::session;
use crate::state::{AppState, BottomTab};

/// Channels between the main event loop and its background workers.
pub(super) struct Workers {
    pub git_rx: Receiver<(String, GitData)>,
    pub git_target_tx: Sender<Option<String>>,
    pub session_rx: Receiver<HashMap<String, String>>,
    pub quota_rx: Receiver<crate::quota::QuotaFetchResult>,
    pub usage_rx: Receiver<crate::usage::Update>,
}

/// Spawn the background threads (git polling and session-name polling) that
/// feed the event loop.
pub(super) fn spawn(state: &AppState) -> Workers {
    let (git_tx, git_rx) = mpsc::channel();
    let (git_target_tx, git_target_rx) = mpsc::channel();
    let (session_tx, session_rx) = mpsc::channel::<HashMap<String, String>>();
    let (quota_tx, quota_rx) = mpsc::channel::<crate::quota::QuotaFetchResult>();
    let (usage_tx, usage_rx) = mpsc::channel::<crate::usage::Update>();
    std::thread::spawn(move || git_poll_loop(git_target_rx, git_tx));
    std::thread::spawn(move || {
        session_poll_loop(&session_tx);
    });
    if state.quota_enabled {
        let quota_force = Arc::clone(&state.quota_force_refresh);
        let quota_activity = Arc::clone(&state.quota_activity);
        let kimi_enabled = state.quota.kimi_enabled;
        std::thread::spawn(move || {
            crate::quota::quota_poll_loop(
                &quota_tx,
                &quota_force,
                &quota_activity,
                crate::quota::codex::fetch_scoped_quota,
                move || {
                    if kimi_enabled {
                        crate::quota::kimi::fetch_quota()
                    } else {
                        // `@sidebar_quota_kimi off`: `Unavailable` is the state
                        // machine's "this subscription does not exist" outcome,
                        // so no Kimi request runs and no row can render.
                        Ok(crate::quota::QuotaFetch::Unavailable)
                    }
                },
            );
        });
        // Local usage shares the footer's runtime switch. Its worker owns
        // session discovery, file cursors and the SQLite connection.
        let usage_force = Arc::clone(&state.usage.force);
        let usage_cycle = Arc::clone(&state.usage.cycle);
        let usage_activity = Arc::clone(&state.usage.activity);
        std::thread::spawn(move || {
            crate::usage::poll_loop(&usage_tx, &usage_force, &usage_cycle, &usage_activity);
        });
    }

    Workers {
        git_rx,
        git_target_tx,
        session_rx,
        quota_rx,
        usage_rx,
    }
}

/// Native title polling thread. File I/O stays off the TUI thread; the scanner
/// retains Claude transcript offsets between the 10-second polls.
pub(super) fn session_poll_loop(tx: &mpsc::Sender<HashMap<String, String>>) {
    let mut scanner = session::SessionNameScanner::default();
    loop {
        std::thread::sleep(Duration::from_secs(10));
        let names = scanner.scan();
        if tx.send(names).is_err() {
            return;
        }
    }
}

/// The bottom panel shows the selected tab. The band shows whatever blocks
/// fit in the last rendered layout, independently of keyboard focus.
pub(super) fn git_panel_visible(state: &AppState) -> bool {
    if state.bottom_panel_height > 0 {
        state.bottom_tab == BottomTab::GitStatus
    } else {
        state
            .layout
            .band_blocks
            .iter()
            .any(|(_, tab)| *tab == BottomTab::GitStatus)
    }
}

/// Wait for a visible target, then refresh every two seconds or on a change.
fn git_poll_loop(targets: Receiver<Option<String>>, results: Sender<(String, GitData)>) {
    let mut pr_cache = git::PrCache::new();
    poll_git_targets(targets, |path| {
        publish_git_data(
            path,
            git::fetch_git_data(path),
            &mut pr_cache,
            git::fetch_pr_number,
            |data| results.send((path.to_owned(), data)).is_ok(),
        )
    });
}

fn publish_git_data(
    path: &str,
    mut data: GitData,
    pr_cache: &mut git::PrCache,
    fetch_pr: impl FnOnce(&str) -> Option<String>,
    mut publish: impl FnMut(GitData) -> bool,
) -> bool {
    let mut sent_before_lookup = None;
    data.pr_number = pr_cache.get_or_fetch(path, &data.branch, std::time::Instant::now(), |path| {
        // A network lookup must not delay painting local Git status.
        let sent = publish(data.clone());
        sent_before_lookup = Some(sent);
        sent.then(|| fetch_pr(path)).flatten()
    });
    match sent_before_lookup {
        Some(false) => false,
        Some(true) if data.pr_number.is_none() => true,
        _ => publish(data),
    }
}

fn poll_git_targets(targets: Receiver<Option<String>>, mut collect: impl FnMut(&str) -> bool) {
    let mut target: Option<String> = None;
    loop {
        let received = if target.is_some() {
            targets.recv_timeout(Duration::from_secs(2))
        } else {
            targets.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match received {
            Ok(next) => target = targets.try_iter().last().unwrap_or(next),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if target.as_deref().is_some_and(|path| !collect(path)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_worker_coalesces_pending_targets_and_tags_results() {
        let (target_tx, targets) = mpsc::channel();
        let (results, result_rx) = mpsc::channel();
        target_tx.send(Some("/prior".into())).unwrap();
        target_tx.send(None).unwrap();
        target_tx.send(Some("/current".into())).unwrap();
        let worker = std::thread::spawn(move || {
            poll_git_targets(targets, |path| {
                let data = GitData {
                    branch: path.into(),
                    ..GitData::default()
                };
                results.send((path.to_owned(), data)).is_ok()
            });
        });
        let (path, data) = result_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(path, "/current");
        assert_eq!(data.branch, "/current");
        drop(target_tx);
        worker.join().unwrap();
    }

    #[test]
    fn git_worker_skips_a_target_hidden_before_collection() {
        let (target_tx, targets) = mpsc::channel();
        target_tx.send(Some("/prior".into())).unwrap();
        target_tx.send(None).unwrap();
        drop(target_tx);

        poll_git_targets(targets, |_| panic!("Git panel is hidden"));
    }

    #[test]
    fn local_git_status_is_published_while_pr_lookup_is_blocked() {
        let (result_tx, results) = mpsc::channel();
        let (release_lookup, lookup) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            publish_git_data(
                "/repo",
                GitData {
                    branch: "feature".into(),
                    ..GitData::default()
                },
                &mut git::PrCache::new(),
                |_| {
                    lookup.recv().unwrap();
                    Some("12".into())
                },
                |data| result_tx.send(data).is_ok(),
            )
        });

        let local = results.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(local.branch, "feature");
        assert_eq!(local.pr_number, None);
        release_lookup.send(()).unwrap();
        let complete = results.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(complete.pr_number.as_deref(), Some("12"));
        assert!(worker.join().unwrap());
    }

    #[test]
    fn git_polling_follows_the_rendered_band() {
        let mut state = AppState::new("%1".into());
        let block = ratatui::layout::Rect::new(0, 0, 40, 3);
        state.bottom_panel_height = 0;
        state.bottom_tab = BottomTab::Activity;
        state.layout.band_blocks =
            vec![(block, BottomTab::Activity), (block, BottomTab::GitStatus)];
        assert!(git_panel_visible(&state));

        state.layout.band_blocks.pop();
        state.bottom_tab = BottomTab::GitStatus;
        assert!(!git_panel_visible(&state));
    }

    #[test]
    fn git_polling_follows_the_selected_bottom_tab() {
        let mut state = AppState::new("%1".into());
        state.bottom_panel_height = 5;
        state.bottom_tab = BottomTab::Activity;
        assert!(!git_panel_visible(&state));

        state.bottom_tab = BottomTab::GitStatus;
        assert!(git_panel_visible(&state));
    }
}
