use indexmap::IndexMap;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::git::{repo_root, run_git};
use crate::tmux::{PaneInfo, SessionInfo};

/// Per-pane git metadata resolved from the pane's working directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaneGitInfo {
    pub repo_root: Option<String>,
    pub branch: Option<String>,
    pub is_worktree: bool,
    pub worktree_name: Option<String>,
}

/// A group of panes working in the same repository (or directory).
#[derive(Debug, Clone, PartialEq)]
pub struct RepoGroup {
    /// Display name: repo directory basename, or raw path for non-git
    pub name: String,
    /// Whether any pane in the group belongs to the focused (active) window
    pub has_focus: bool,
    /// Panes in this group, with their git info
    pub panes: Vec<(PaneInfo, PaneGitInfo)>,
}

impl RepoGroup {
    /// Stable identity used by filters. Display names may be disambiguated.
    pub fn id(&self) -> &str {
        if let Some(root) = self
            .panes
            .iter()
            .find_map(|(_, git)| git.repo_root.as_deref())
        {
            return root;
        }
        let Some((pane, _)) = self.panes.first() else {
            return &self.name;
        };
        let basename = std::path::Path::new(&pane.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !basename.is_empty()
            && (self.name == basename
                || self.name == pane.path
                || self.name.ends_with(&format!("/{basename}")))
        {
            &pane.path
        } else {
            &self.name
        }
    }
}

/// Resolve git info for a single pane path.
pub fn resolve_pane_git_info(path: &str) -> PaneGitInfo {
    if path.is_empty() {
        return PaneGitInfo::default();
    }

    // Ask for the directories first. With --revs-only an unborn HEAD
    // omits the last line, while a non-repository fails the command.
    let Some(output) = run_git(
        path,
        &[
            "rev-parse",
            "--git-common-dir",
            "--git-dir",
            "--abbrev-ref",
            "--revs-only",
            "HEAD",
        ],
    ) else {
        return PaneGitInfo::default();
    };
    let mut lines = output.lines();
    let (Some(common), Some(dir), Some(branch)) = (lines.next(), lines.next(), lines.next()) else {
        // Keep the original top-level fallback for a checkout without a commit.
        return PaneGitInfo {
            repo_root: repo_root(path),
            ..Default::default()
        };
    };

    // Linked worktrees share the parent of the common Git directory.
    let common_path = resolve_git_path(path, common);
    PaneGitInfo {
        repo_root: common_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| repo_root(path)),
        branch: Some(branch.to_owned()),
        is_worktree: common != dir && common_path != resolve_git_path(path, dir),
        worktree_name: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WorkflowPriority {
    Urgent,
    Ready,
    Working,
    Parked,
}

fn pane_workflow_priority(pane: &PaneInfo) -> WorkflowPriority {
    if pane.status == crate::tmux::PaneStatus::Error
        || (pane.status == crate::tmux::PaneStatus::Waiting
            && crate::tmux::is_actionable_wait_reason(&pane.wait_reason)
            && (!pane.wait_reason.is_empty() || pane.attention))
    {
        WorkflowPriority::Urgent
    } else if matches!(
        pane.wait_reason.as_str(),
        crate::tmux::WAIT_REASON_RESPONSE_READY | crate::tmux::WAIT_REASON_RESPONSE_REVIEWING
    ) {
        WorkflowPriority::Ready
    } else if matches!(
        pane.status,
        crate::tmux::PaneStatus::Running
            | crate::tmux::PaneStatus::Background
            | crate::tmux::PaneStatus::Waiting
    ) {
        WorkflowPriority::Working
    } else {
        WorkflowPriority::Parked
    }
}

fn pane_sort_key(pane: &PaneInfo) -> (WorkflowPriority, Reverse<u64>, u64) {
    let pane_id = pane
        .pane_id
        .strip_prefix('%')
        .and_then(|id| id.parse().ok())
        .unwrap_or(u64::MAX);
    (
        pane_workflow_priority(pane),
        Reverse(pane_transition_at_millis(pane)),
        pane_id,
    )
}

fn pane_transition_at_millis(pane: &PaneInfo) -> u64 {
    pane.status_changed_at
        .or_else(|| pane.started_at.map(|seconds| seconds.saturating_mul(1000)))
        .unwrap_or(0)
}

fn group_sort_key<F>(
    group: &RepoGroup,
    include: &F,
) -> (bool, WorkflowPriority, Reverse<u64>, String, String)
where
    F: Fn(&PaneInfo) -> bool,
{
    let priority = group
        .panes
        .iter()
        .filter(|(pane, _)| include(pane))
        .map(|(pane, _)| pane_workflow_priority(pane))
        .min();
    let latest_transition = group
        .panes
        .iter()
        .filter(|(pane, _)| {
            include(pane) && priority.is_some_and(|rank| pane_workflow_priority(pane) == rank)
        })
        .map(|(pane, _)| pane_transition_at_millis(pane))
        .max()
        .unwrap_or(0);
    (
        priority.is_none(),
        priority.unwrap_or(WorkflowPriority::Parked),
        Reverse(latest_transition),
        group.name.to_lowercase(),
        group.id().to_string(),
    )
}

/// Order a filtered view of repository groups without exposing workflow ranks
/// outside this module. Groups with no included pane sort last.
pub(crate) fn sort_groups_by_workflow<F>(groups: &mut [&RepoGroup], include: F)
where
    F: Fn(&PaneInfo) -> bool,
{
    groups.sort_by_cached_key(|group| group_sort_key(group, &include));
}

/// A hint for sharing a lookup, never the group ID. Stop at the closest
/// .git directory or gitfile, including nested repos and linked worktrees.
/// Leave possible bare repos, mount boundaries and I/O errors to Git.
fn worktree_key(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    let device = path.metadata().ok()?.dev();
    for dir in path.ancestors() {
        if dir != path && dir.metadata().ok()?.dev() != device {
            return None;
        }
        if dir.join(".git").try_exists().ok()? {
            return Some(dir.to_owned());
        }
        // A bare repository's symbolic HEAD may point at an unborn ref.
        match dir.join("HEAD").symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    None
}

/// Resolve each worktree once per refresh. Preserve encounter order even when
/// multiple workers finish out of order. Hook overrides belong to panes.
fn repo_facts(
    sessions: &[SessionInfo],
    parallel: bool,
    resolve: impl Fn(&str) -> PaneGitInfo + Sync,
) -> IndexMap<&str, PaneGitInfo> {
    let mut facts = IndexMap::new();
    for pane in sessions
        .iter()
        .flat_map(|s| &s.windows)
        .flat_map(|w| &w.panes)
    {
        facts.entry(pane.path.as_str()).or_default();
    }
    // Explicit Git discovery settings can make the answer depend on the cwd.
    let share = facts.len() > 1
        && [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_CEILING_DIRECTORIES",
        ]
        .iter()
        .all(|key| std::env::var_os(key).is_none());
    let mut first_path = HashMap::new();
    let mut aliases = Vec::new();
    let mut jobs = Vec::new();
    for (&path, info) in &mut facts {
        if share && let Some(key) = worktree_key(path) {
            let first = *first_path.entry(key).or_insert(path);
            if first != path {
                aliases.push((path, first));
                continue;
            }
        }
        jobs.push((path, info));
    }
    resolve_paths(jobs, parallel, &resolve);
    for (path, first) in aliases {
        facts[path] = if facts[first].repo_root.is_some() {
            facts[first].clone()
        } else {
            resolve(path)
        };
    }
    facts
}

fn resolve_paths(
    jobs: Vec<(&str, &mut PaneGitInfo)>,
    parallel: bool,
    resolve: &(impl Fn(&str) -> PaneGitInfo + Sync),
) {
    let workers = jobs.len().min(4);
    if !parallel || workers < 2 {
        for (path, info) in jobs {
            *info = resolve(path);
        }
        return;
    }

    let queue = std::sync::Mutex::new(jobs.into_iter());
    std::thread::scope(|scope| {
        let worker = || loop {
            // Release the lock before invoking Git.
            let Some((path, info)) = queue.lock().unwrap().next() else {
                break;
            };
            *info = resolve(path);
        };
        for _ in 1..workers {
            if std::thread::Builder::new()
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break; // The caller can always drain the remaining paths.
            }
        }
        worker();
    });
}

pub fn group_panes_by_repo(sessions: &[SessionInfo]) -> Vec<RepoGroup> {
    group_for_refresh(sessions, false)
}

pub(crate) fn group_for_refresh(sessions: &[SessionInfo], parallel: bool) -> Vec<RepoGroup> {
    let facts = repo_facts(sessions, parallel, resolve_pane_git_info);
    group_with_facts(sessions, &facts)
}

/// Project groups in pane order. The sort puts urgent prompts first, then
/// completed responses, ongoing work and parked panes, newest first per tier.
fn group_with_facts(
    sessions: &[SessionInfo],
    facts: &IndexMap<&str, PaneGitInfo>,
) -> Vec<RepoGroup> {
    let mut groups: IndexMap<String, RepoGroup> = IndexMap::new();
    for session in sessions {
        for window in &session.windows {
            for pane in &window.panes {
                let mut git_info = facts[pane.path.as_str()].clone();

                // Override with hook-provided worktree info (Claude Code
                // provides this; Codex does not, so the git-command base
                // remains as fallback).
                if !pane.worktree.name.is_empty() {
                    git_info.worktree_name = Some(pane.worktree.name.clone());
                    git_info.is_worktree = true;
                }
                if !pane.worktree.branch.is_empty() {
                    git_info.branch = Some(pane.worktree.branch.clone());
                    git_info.is_worktree = true;
                }

                let group_key = match &git_info.repo_root {
                    Some(root) => root.clone(),
                    None => pane.path.clone(),
                };

                let display_name = group_key
                    .rsplit('/')
                    .next()
                    .unwrap_or(&group_key)
                    .to_string();

                let has_focus = window.window_active && pane.pane_active;

                let group = groups.entry(group_key).or_insert_with(|| RepoGroup {
                    name: display_name,
                    has_focus: false,
                    panes: Vec::new(),
                });

                if has_focus {
                    group.has_focus = true;
                }

                group.panes.push((pane.clone(), git_info));
            }
        }
    }

    let mut result: Vec<RepoGroup> = groups.into_values().collect();
    disambiguate_group_names(&mut result);
    for group in &mut result {
        group.panes.sort_by_key(|(pane, _)| pane_sort_key(pane));
    }
    result.sort_by_cached_key(|group| group_sort_key(group, &|_| true));
    result
}

fn disambiguate_group_names(groups: &mut [RepoGroup]) {
    let mut counts = std::collections::HashMap::new();
    for group in groups.iter() {
        *counts.entry(group.name.clone()).or_insert(0usize) += 1;
    }
    for group in groups.iter_mut() {
        if counts.get(&group.name).copied().unwrap_or(0) > 1 {
            let path = std::path::Path::new(group.id());
            let parts: Vec<_> = path
                .components()
                .rev()
                .take(2)
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            group.name = parts.into_iter().rev().collect::<Vec<_>>().join("/");
        }
    }
    let mut expanded_counts = std::collections::HashMap::new();
    for group in groups.iter() {
        *expanded_counts.entry(group.name.clone()).or_insert(0usize) += 1;
    }
    for group in groups.iter_mut() {
        if expanded_counts.get(&group.name).copied().unwrap_or(0) > 1 {
            group.name = group.id().to_string();
        }
    }
}

/// Resolve a possibly-relative git path to an absolute canonical path.
fn resolve_git_path(base: &str, git_path: &str) -> std::path::PathBuf {
    let p = if std::path::Path::new(git_path).is_absolute() {
        std::path::PathBuf::from(git_path)
    } else {
        std::path::PathBuf::from(base).join(git_path)
    };
    p.canonicalize().unwrap_or(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_git_info_returns_none_for_empty_path() {
        let info = resolve_pane_git_info("");
        assert!(info.branch.is_none());
        assert!(!info.is_worktree);
        assert!(info.repo_root.is_none());
    }

    fn fixture_git(path: &std::path::Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn fixture_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fixture_git(dir.path(), &["init", "-q"]);
        fixture_git(dir.path(), &["commit", "--allow-empty", "-qm", "fixture"]);
        dir
    }

    #[test]
    fn resolve_git_info_for_real_repo() {
        let repo = fixture_repo();
        let info = resolve_pane_git_info(repo.path().to_str().unwrap());
        assert!(info.branch.is_some(), "should detect branch");
        assert_eq!(
            std::fs::canonicalize(info.repo_root.unwrap()).unwrap(),
            repo.path().canonicalize().unwrap()
        );
        assert!(!info.is_worktree);
    }

    #[test]
    fn worktree_and_main_share_same_repo_root() {
        let repo = fixture_repo();
        let linked = repo.path().join("linked");
        fixture_git(
            repo.path(),
            &["worktree", "add", "--detach", linked.to_str().unwrap()],
        );
        let main = resolve_pane_git_info(repo.path().to_str().unwrap());
        let worktree = resolve_pane_git_info(linked.to_str().unwrap());
        assert!(!main.is_worktree);
        assert!(worktree.is_worktree);
        assert_eq!(worktree.branch.as_deref(), Some("HEAD"));
        assert!(main.repo_root.is_some());
        assert_eq!(main.repo_root, worktree.repo_root);
    }

    // ─── resolve_git_path tests ─────────────────────────────────────

    #[test]
    fn resolve_git_path_absolute() {
        let result = resolve_git_path("/base", "/absolute/path");
        assert_eq!(result, std::path::PathBuf::from("/absolute/path"));
    }

    #[test]
    fn resolve_git_path_relative() {
        let result = resolve_git_path("/base/dir", "relative");
        assert_eq!(result, std::path::PathBuf::from("/base/dir/relative"));
    }

    // ─── group_panes_by_repo tests ──────────────────────────────────

    fn test_pane(id: &str, path: &str) -> PaneInfo {
        PaneInfo {
            path: path.into(),
            ..crate::tmux::test_pane(id)
        }
    }

    fn test_window(panes: Vec<PaneInfo>, active: bool) -> crate::tmux::WindowInfo {
        crate::tmux::WindowInfo {
            window_id: "@0".into(),
            window_name: "test".into(),
            window_active: active,
            auto_rename: false,
            panes,
        }
    }

    fn test_session(windows: Vec<crate::tmux::WindowInfo>) -> crate::tmux::SessionInfo {
        crate::tmux::SessionInfo {
            session_name: "main".into(),
            windows,
        }
    }

    #[test]
    fn parallel_resolution_is_bounded_and_deduplicates_paths() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let panes = (0..64)
            .map(|i| test_pane(&format!("%{i}"), &format!("/repo/{}", i % 16)))
            .collect();
        let sessions = [test_session(vec![test_window(panes, true)])];
        let calls = AtomicUsize::new(0);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let facts = repo_facts(&sessions, true, |path| {
            calls.fetch_add(1, SeqCst);
            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::yield_now();
            active.fetch_sub(1, SeqCst);
            PaneGitInfo {
                repo_root: Some(path.into()),
                ..Default::default()
            }
        });
        assert_eq!(calls.load(SeqCst), 16);
        assert!((1..=4).contains(&peak.load(SeqCst)));
        assert_eq!(facts.len(), 16);
        for (path, fact) in facts {
            assert_eq!(fact.repo_root.as_deref(), Some(path));
        }
    }

    #[test]
    fn lookups_follow_nested_repos_created_between_refreshes() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

        let repo = fixture_repo();
        let root = repo.path().canonicalize().unwrap();
        let nested = root.join("nested");
        let sub = nested.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let main = root.to_str().unwrap();
        let child = nested.to_str().unwrap();
        let src = sub.to_str().unwrap();
        let sessions = [test_session(vec![test_window(
            vec![
                test_pane("%1", src),
                test_pane("%2", main),
                test_pane("%3", child),
            ],
            true,
        )])];
        let refresh = |parallel, lookups| {
            let calls = AtomicUsize::new(0);
            let facts = repo_facts(&sessions, parallel, |path| {
                calls.fetch_add(1, Relaxed);
                resolve_pane_git_info(path)
            });
            assert_eq!(calls.into_inner(), lookups);
            assert_eq!(facts[main].repo_root.as_deref(), Some(main));
            assert!(facts[main].branch.is_some());
            assert_eq!(facts[src], facts[child]);
            facts
        };
        for parallel in [false, true] {
            let facts = refresh(parallel, 1);
            assert_eq!(facts[src], facts[main]);
        }

        fixture_git(&nested, &["init", "-q", "-b", "initial"]);
        for parallel in [false, true] {
            let facts = refresh(parallel, 2);
            assert_eq!(facts[src].repo_root.as_deref(), Some(child));
            assert_eq!(facts[src].branch, None);
            assert!(!facts[src].is_worktree);
        }
    }

    #[test]
    fn nested_bare_repo_with_dangling_head_stops_worktree_discovery() {
        let repo = fixture_repo();
        fixture_git(repo.path(), &["init", "--bare", "-q", "bare"]);
        let bare = repo.path().join("bare");
        std::fs::remove_file(bare.join("HEAD")).unwrap();
        std::os::unix::fs::symlink("refs/heads/initial", bare.join("HEAD")).unwrap();
        assert_eq!(worktree_key(bare.to_str().unwrap()), None);
    }

    #[test]
    fn non_repositories_and_missing_paths_keep_their_own_identity() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().to_str().unwrap();
        let missing = format!("{plain}/missing");
        let sessions = [test_session(vec![test_window(
            vec![test_pane("%1", plain), test_pane("%2", &missing)],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);
        assert_eq!(groups.len(), 2);
        for group in groups {
            let (pane, info) = &group.panes[0];
            assert_eq!(group.id(), pane.path);
            assert_eq!(*info, PaneGitInfo::default());
        }
    }

    #[test]
    fn parallel_grouping_preserves_worktrees_and_refreshes_branch_changes() {
        let repo = fixture_repo();
        let main = repo.path().to_str().unwrap();
        let linked = repo.path().join("linked");
        let linked = linked.to_str().unwrap();
        fixture_git(repo.path(), &["worktree", "add", "--detach", linked]);
        std::fs::create_dir(format!("{main}/src")).unwrap();
        std::fs::create_dir(format!("{linked}/src")).unwrap();
        let mut override_pane = test_pane("%1", main);
        override_pane.worktree.name = "hook".into();
        override_pane.worktree.branch = "override".into();
        let sessions = [test_session(vec![test_window(
            vec![
                override_pane,
                test_pane("%2", &format!("{main}/src")),
                test_pane("%3", linked),
                test_pane("%4", ""),
                test_pane("%5", &format!("{main}/missing")),
                test_pane("%6", &format!("{linked}/src")),
            ],
            true,
        )])];
        for branch in ["first", "second"] {
            fixture_git(repo.path(), &["checkout", "-qb", branch]);
            let groups = group_for_refresh(&sessions, true);
            assert_eq!(groups, group_panes_by_repo(&sessions));
            let panes = &groups.iter().find(|g| g.panes.len() == 4).unwrap().panes;
            assert_eq!(panes[0].1.worktree_name.as_deref(), Some("hook"));
            assert_eq!(panes[0].1.branch.as_deref(), Some("override"));
            assert_eq!(panes[1].1.branch.as_deref(), Some(branch));
            assert!(!panes[1].1.is_worktree);
            assert!(panes[2].1.is_worktree);
            assert_eq!(panes[2].1.branch.as_deref(), Some("HEAD"));
            assert_eq!(panes[3].1, panes[2].1);
        }
    }

    #[test]
    fn group_panes_empty_sessions() {
        let groups = group_panes_by_repo(&[]);
        assert!(groups.is_empty());
    }

    #[test]
    fn group_panes_same_repo() {
        // Two panes in the same real repo should be grouped together
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let pane1 = test_pane("%1", manifest_dir);
        let pane2 = test_pane("%2", manifest_dir);

        let sessions = vec![test_session(vec![test_window(vec![pane1, pane2], true)])];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(groups.len(), 1, "same repo path should produce one group");
        assert_eq!(groups[0].panes.len(), 2);
        assert_eq!(groups[0].panes[0].0.pane_id, "%1");
        assert_eq!(groups[0].panes[1].0.pane_id, "%2");
    }

    #[test]
    fn panes_within_a_repo_follow_workflow_priority_and_recency() {
        let path = env!("CARGO_MANIFEST_DIR");
        let mut parked = test_pane("%1", path);
        parked.status = crate::tmux::PaneStatus::Idle;

        let mut older_working = test_pane("%2", path);
        older_working.status_changed_at = Some(10);

        let mut ready = test_pane("%3", path);
        ready.status = crate::tmux::PaneStatus::Waiting;
        ready.wait_reason = crate::tmux::WAIT_REASON_RESPONSE_READY.into();
        ready.status_changed_at = Some(20);

        let mut urgent = test_pane("%4", path);
        urgent.status = crate::tmux::PaneStatus::Waiting;
        urgent.wait_reason = "permission".into();
        urgent.status_changed_at = Some(5);

        let mut newer_working = test_pane("%5", path);
        newer_working.status_changed_at = Some(30);

        let sessions = vec![test_session(vec![test_window(
            vec![parked, older_working, ready, urgent, newer_working],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);
        let pane_ids: Vec<&str> = groups[0]
            .panes
            .iter()
            .map(|(pane, _)| pane.pane_id.as_str())
            .collect();

        assert_eq!(pane_ids, vec!["%4", "%3", "%5", "%2", "%1"]);
    }

    #[test]
    fn pane_id_is_a_numeric_stable_tie_breaker() {
        let path = env!("CARGO_MANIFEST_DIR");
        let pane_10 = test_pane("%10", path);
        let pane_2 = test_pane("%2", path);
        let sessions = vec![test_session(vec![test_window(vec![pane_10, pane_2], true)])];

        let groups = group_panes_by_repo(&sessions);
        let pane_ids: Vec<&str> = groups[0]
            .panes
            .iter()
            .map(|(pane, _)| pane.pane_id.as_str())
            .collect();

        assert_eq!(pane_ids, vec!["%2", "%10"]);
    }

    #[test]
    fn started_at_seconds_are_normalized_before_pane_recency_comparison() {
        let path = env!("CARGO_MANIFEST_DIR");
        let mut changed_first = test_pane("%1", path);
        changed_first.status_changed_at = Some(1_700_000_001_000);
        let mut started_later = test_pane("%2", path);
        started_later.started_at = Some(1_700_000_002);

        let sessions = vec![test_session(vec![test_window(
            vec![changed_first, started_later],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);
        let pane_ids: Vec<&str> = groups[0]
            .panes
            .iter()
            .map(|(pane, _)| pane.pane_id.as_str())
            .collect();

        assert_eq!(pane_ids, vec!["%2", "%1"]);
    }

    fn direct_group(name: &str, panes: Vec<PaneInfo>) -> RepoGroup {
        RepoGroup {
            name: name.into(),
            has_focus: false,
            panes: panes
                .into_iter()
                .map(|pane| {
                    (
                        pane,
                        PaneGitInfo {
                            repo_root: Some(format!("/tmp/{name}")),
                            ..PaneGitInfo::default()
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn filtered_group_order_ignores_hidden_higher_priority_panes() {
        let mut old_running = test_pane("%1", "/tmp/a");
        old_running.status_changed_at = Some(10);
        let mut hidden_error = test_pane("%2", "/tmp/a");
        hidden_error.status = crate::tmux::PaneStatus::Error;
        hidden_error.status_changed_at = Some(30);
        let group_a = direct_group("a", vec![old_running, hidden_error]);

        let mut new_running = test_pane("%3", "/tmp/b");
        new_running.status_changed_at = Some(20);
        let group_b = direct_group("b", vec![new_running]);

        let mut groups = vec![&group_a, &group_b];
        sort_groups_by_workflow(&mut groups, |pane| {
            pane.status == crate::tmux::PaneStatus::Running
        });

        assert_eq!(groups[0].name, "b");
        assert_eq!(groups[1].name, "a");
    }

    #[test]
    fn started_at_seconds_are_normalized_before_group_recency_comparison() {
        let mut changed_first = test_pane("%1", "/tmp/a");
        changed_first.status_changed_at = Some(1_700_000_001_000);
        let group_a = direct_group("a", vec![changed_first]);

        let mut started_later = test_pane("%2", "/tmp/b");
        started_later.started_at = Some(1_700_000_002);
        let group_b = direct_group("b", vec![started_later]);

        let mut groups = vec![&group_a, &group_b];
        sort_groups_by_workflow(&mut groups, |_| true);

        assert_eq!(groups[0].name, "b");
        assert_eq!(groups[1].name, "a");
    }

    #[test]
    fn waiting_filter_preserves_urgent_ready_working_subtiers() {
        let mut ordinary = test_pane("%1", "/tmp/ordinary");
        ordinary.status = crate::tmux::PaneStatus::Waiting;
        ordinary.status_changed_at = Some(30);
        let ordinary_group = direct_group("ordinary", vec![ordinary]);

        let mut ready = test_pane("%2", "/tmp/ready");
        ready.status = crate::tmux::PaneStatus::Waiting;
        ready.wait_reason = crate::tmux::WAIT_REASON_RESPONSE_READY.into();
        ready.status_changed_at = Some(20);
        let ready_group = direct_group("ready", vec![ready]);

        let mut urgent = test_pane("%3", "/tmp/urgent");
        urgent.status = crate::tmux::PaneStatus::Waiting;
        urgent.wait_reason = "permission".into();
        urgent.status_changed_at = Some(10);
        let urgent_group = direct_group("urgent", vec![urgent]);

        let mut groups = vec![&ordinary_group, &ready_group, &urgent_group];
        sort_groups_by_workflow(&mut groups, |pane| {
            pane.status == crate::tmux::PaneStatus::Waiting
        });

        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["urgent", "ready", "ordinary"]);
    }

    #[test]
    fn group_panes_non_git_path_uses_raw_path() {
        // A non-git path should use the raw path as the group key
        let pane = test_pane("%1", "/tmp/no-git-here");

        let sessions = vec![test_session(vec![test_window(vec![pane], true)])];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "no-git-here");
    }

    #[test]
    fn group_panes_display_name_is_basename() {
        let repo = fixture_repo();
        let pane = test_pane("%1", repo.path().to_str().unwrap());

        let sessions = vec![test_session(vec![test_window(vec![pane], true)])];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(groups.len(), 1);
        let expected_name = repo.path().file_name().unwrap().to_string_lossy();
        assert_eq!(
            groups[0].name, expected_name,
            "display name should be repo basename"
        );
    }

    #[test]
    fn duplicate_repo_names_include_parent_directory() {
        let make_group = |id: &str, root: &str| RepoGroup {
            name: "app".into(),
            has_focus: false,
            panes: vec![(
                test_pane(id, root),
                PaneGitInfo {
                    repo_root: Some(root.into()),
                    ..PaneGitInfo::default()
                },
            )],
        };
        let mut groups = vec![
            make_group("%1", "/work/client/app"),
            make_group("%2", "/work/server/app"),
        ];

        disambiguate_group_names(&mut groups);

        assert_eq!(groups[0].name, "client/app");
        assert_eq!(groups[1].name, "server/app");
        assert_eq!(groups[0].id(), "/work/client/app");
    }

    #[test]
    fn duplicate_non_git_names_fall_back_to_distinct_full_paths() {
        let make_group = |id: &str, path: &str| RepoGroup {
            name: "app".into(),
            has_focus: false,
            panes: vec![(test_pane(id, path), PaneGitInfo::default())],
        };
        let mut groups = vec![
            make_group("%1", "/work/client/app"),
            make_group("%2", "/tmp/client/app"),
        ];

        disambiguate_group_names(&mut groups);

        assert_eq!(groups[0].name, "/work/client/app");
        assert_eq!(groups[1].name, "/tmp/client/app");
        assert_ne!(groups[0].id(), groups[1].id());
    }

    #[test]
    fn group_panes_has_focus_from_active_window_and_pane() {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let mut pane = test_pane("%1", manifest_dir);
        pane.pane_active = true;

        let sessions = vec![test_session(vec![test_window(vec![pane], true)])];
        let groups = group_panes_by_repo(&sessions);

        assert!(
            groups[0].has_focus,
            "active pane in active window should set has_focus"
        );
    }

    #[test]
    fn group_panes_no_focus_when_window_inactive() {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let mut pane = test_pane("%1", manifest_dir);
        pane.pane_active = true;

        let sessions = vec![test_session(vec![test_window(vec![pane], false)])]; // window_active=false
        let groups = group_panes_by_repo(&sessions);

        assert!(
            !groups[0].has_focus,
            "active pane in inactive window should not set has_focus"
        );
    }

    #[test]
    fn group_panes_empty_path_pane() {
        let pane = test_pane("%1", "");

        let sessions = vec![test_session(vec![test_window(vec![pane], true)])];
        let groups = group_panes_by_repo(&sessions);

        // Empty path pane should still be grouped (by empty key)
        assert_eq!(groups.len(), 1);
    }

    #[test]
    fn group_panes_multiple_sessions() {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let pane1 = test_pane("%1", manifest_dir);
        let pane2 = test_pane("%2", "/tmp/other-project");

        let sessions = vec![
            test_session(vec![test_window(vec![pane1], true)]),
            crate::tmux::SessionInfo {
                session_name: "other".into(),
                windows: vec![test_window(vec![pane2], false)],
            },
        ];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(
            groups.len(),
            2,
            "different repos across sessions should produce separate groups"
        );
    }

    #[test]
    fn group_panes_same_repo_across_sessions_merge_into_one_group() {
        // Regression for the `state.sessions` field removal: panes that
        // live in different tmux sessions but share the same repo path
        // must still collapse into a single `RepoGroup`. This is what
        // makes the sidebar usable across multi-session workflows.
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let pane_session_a = test_pane("%1", manifest_dir);
        let pane_session_b = test_pane("%2", manifest_dir);

        let sessions = vec![
            crate::tmux::SessionInfo {
                session_name: "alpha".into(),
                windows: vec![test_window(vec![pane_session_a], true)],
            },
            crate::tmux::SessionInfo {
                session_name: "beta".into(),
                windows: vec![test_window(vec![pane_session_b], false)],
            },
        ];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(
            groups.len(),
            1,
            "panes in the same repo across sessions must merge into one group"
        );
        assert_eq!(groups[0].panes.len(), 2);
        let pane_ids: Vec<&str> = groups[0]
            .panes
            .iter()
            .map(|(p, _)| p.pane_id.as_str())
            .collect();
        assert!(pane_ids.contains(&"%1"));
        assert!(pane_ids.contains(&"%2"));
    }

    #[test]
    fn group_panes_sorted_by_name_case_insensitive() {
        // Groups in the same activity bucket should be sorted alphabetically
        // regardless of encounter order.
        let pane1 = test_pane("%1", "/tmp/zzz");
        let pane2 = test_pane("%2", "/tmp/Aaa");
        let pane3 = test_pane("%3", "/tmp/mmm");
        let pane4 = test_pane("%4", "/tmp/zzz");

        let sessions = vec![test_session(vec![test_window(
            vec![pane1, pane2, pane3, pane4],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].name, "Aaa");
        assert_eq!(groups[1].name, "mmm");
        assert_eq!(groups[2].name, "zzz");
        assert_eq!(groups[2].panes.len(), 2, "zzz should have 2 panes");
    }

    #[test]
    fn group_panes_sorts_by_workflow_priority() {
        let mut idle = test_pane("%1", "/tmp/Aaa");
        idle.status = crate::tmux::PaneStatus::Idle;
        let mut waiting = test_pane("%2", "/tmp/zzz");
        waiting.status = crate::tmux::PaneStatus::Waiting;
        let running = test_pane("%3", "/tmp/mmm");
        let mut error = test_pane("%4", "/tmp/Bbb");
        error.status = crate::tmux::PaneStatus::Error;

        let sessions = vec![test_session(vec![test_window(
            vec![idle, waiting, running, error],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);

        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["Bbb", "mmm", "zzz", "Aaa"]);
    }

    #[test]
    fn group_is_active_when_any_pane_is_active() {
        let mut idle = test_pane("%1", "/tmp/zzz");
        idle.status = crate::tmux::PaneStatus::Idle;
        let background = {
            let mut pane = test_pane("%2", "/tmp/zzz");
            pane.status = crate::tmux::PaneStatus::Background;
            pane
        };
        let mut inactive = test_pane("%3", "/tmp/Aaa");
        inactive.status = crate::tmux::PaneStatus::Unknown;

        let sessions = vec![test_session(vec![test_window(
            vec![idle, inactive, background],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);

        assert_eq!(groups[0].name, "zzz");
        assert_eq!(groups[0].panes.len(), 2);
        assert_eq!(groups[1].name, "Aaa");
    }

    #[test]
    fn ready_repos_sort_above_working_and_newest_first() {
        let mut older_ready = test_pane("%1", "/tmp/older-ready");
        older_ready.status = crate::tmux::PaneStatus::Waiting;
        older_ready.wait_reason = crate::tmux::WAIT_REASON_RESPONSE_READY.into();
        older_ready.status_changed_at = Some(10);

        let mut newer_ready = test_pane("%2", "/tmp/newer-ready");
        newer_ready.status = crate::tmux::PaneStatus::Waiting;
        newer_ready.wait_reason = crate::tmux::WAIT_REASON_RESPONSE_REVIEWING.into();
        newer_ready.status_changed_at = Some(20);

        let mut working = test_pane("%3", "/tmp/working");
        working.status_changed_at = Some(30);

        let sessions = vec![test_session(vec![test_window(
            vec![older_ready, working, newer_ready],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);

        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["newer-ready", "older-ready", "working"]);
    }

    #[test]
    fn empty_permission_notification_sorts_as_urgent() {
        let mut permission = test_pane("%1", "/tmp/permission");
        permission.status = crate::tmux::PaneStatus::Waiting;
        permission.attention = true;

        let mut ready = test_pane("%2", "/tmp/ready");
        ready.status = crate::tmux::PaneStatus::Waiting;
        ready.wait_reason = crate::tmux::WAIT_REASON_RESPONSE_READY.into();

        let sessions = vec![test_session(vec![test_window(
            vec![ready, permission],
            true,
        )])];
        let groups = group_panes_by_repo(&sessions);

        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["permission", "ready"]);
    }

    #[test]
    fn reviewed_repos_form_a_newest_first_parked_stack() {
        let mut older = test_pane("%1", "/tmp/older");
        older.status = crate::tmux::PaneStatus::Idle;
        older.status_changed_at = Some(10);

        let mut newer = test_pane("%2", "/tmp/newer");
        newer.status = crate::tmux::PaneStatus::Idle;
        newer.status_changed_at = Some(20);

        let sessions = vec![test_session(vec![test_window(vec![older, newer], true)])];
        let groups = group_panes_by_repo(&sessions);

        let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["newer", "older"]);
    }

    #[test]
    fn property_repo_order_is_independent_of_encounter_order_for_tied_priorities() {
        let root = tempfile::tempdir().unwrap();
        let names = ["alpha", "Bravo", "charlie"];
        for first in 0..3 {
            for step in [1, 2] {
                let panes = (0..3)
                    .map(|i| {
                        let name = names[(first + i * step) % 3];
                        test_pane(&format!("%{i}"), root.path().join(name).to_str().unwrap())
                    })
                    .collect();
                let session = test_session(vec![test_window(panes, true)]);
                let groups = group_panes_by_repo(&[session]);
                let order: Vec<_> = groups.iter().map(|g| g.name.as_str()).collect();
                assert_eq!(order, names, "first={first}, step={step}");
            }
        }
    }
}
