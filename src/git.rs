use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, Instant};

/// How long a PR lookup stays fresh before `PrCache` refetches it. PR numbers
/// change only on branch switches (already keyed) or when a new PR is created
/// for the current branch — the TTL bounds the latency of that second case.
pub const PR_CACHE_TTL: Duration = Duration::from_secs(300);

/// A file entry with its status indicator, name, and per-file diff stats.
#[derive(Debug, Clone, PartialEq)]
pub struct GitFileEntry {
    pub status: char,
    pub name: String,
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

/// All git information gathered in a single background pass
#[derive(Debug, Clone, Default)]
pub struct GitData {
    pub diff_stat: Option<(usize, usize)>,
    pub branch: String,
    pub ahead_behind: Option<(usize, usize)>,
    pub staged_files: Vec<GitFileEntry>,
    pub unstaged_files: Vec<GitFileEntry>,
    pub untracked_files: Vec<String>,
    pub remote_url: String,
    pub pr_number: Option<String>,
}

impl GitData {
    pub fn changed_file_count(&self) -> usize {
        let unstaged_count = self.unstaged_files.len() + self.untracked_files.len();
        let total = self.staged_files.len() + unstaged_count;
        if self.staged_files.is_empty() || unstaged_count == 0 {
            return total;
        }

        // Untracked paths are absent from the index, so only the staged group
        // can overlap another group, including a staged deletion recreated on disk.
        let staged: HashSet<_> = self
            .staged_files
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        let overlaps = self
            .unstaged_files
            .iter()
            .map(|entry| entry.path.as_str())
            .chain(self.untracked_files.iter().map(String::as_str))
            .filter(|path| staged.contains(path))
            .count();
        total - overlaps
    }
}

/// Fetch all git data for a given path. Runs blocking subprocess calls.
/// Designed to be called from a background thread.
pub fn fetch_git_data(path: &str) -> GitData {
    let mut data = GitData::default();

    let Some(status) = run_git(
        path,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--ahead-behind",
            "-z",
        ],
    ) else {
        return data;
    };
    parse_status(&status, &mut data);

    if !data.staged_files.is_empty() {
        file_stats(path, true, &mut data.staged_files);
    }
    if !data.unstaged_files.is_empty() {
        data.diff_stat = file_stats(path, false, &mut data.unstaged_files);
    }

    if let Some(text) = run_git(path, &["remote", "get-url", "origin"]) {
        data.remote_url = normalize_git_url(&text);
    }

    data
}

/// Fetch the PR number for the current branch at `path` via `gh pr view`.
/// Returns `None` when there is no PR, `gh` is missing, or the call fails or
/// times out. Bounded by a 5s deadline so a hung `gh` cannot stall the git
/// polling thread.
pub fn fetch_pr_number(path: &str) -> Option<String> {
    let output = crate::bounded_command::output(
        Command::new("gh")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["pr", "view", "--json", "number", "-q", ".number"])
            .current_dir(path)
            .stdin(std::process::Stdio::null()),
        Instant::now() + Duration::from_secs(5),
    )
    .ok()?;
    let number = output.trim();
    (!number.is_empty()).then(|| number.to_owned())
}

/// Single-slot PR-number cache keyed by `(path, branch)` with a TTL. The git
/// poll thread owns one instance and calls [`PrCache::get_or_fetch`] every
/// tick; same-key repeat calls within `PR_CACHE_TTL` return cached values
/// without hitting `gh`.
#[derive(Debug, Default)]
pub struct PrCache {
    entry: Option<PrCacheEntry>,
}

#[derive(Debug)]
struct PrCacheEntry {
    path: String,
    branch: String,
    pr_number: Option<String>,
    cached_at: Instant,
}

impl PrCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the cached PR number for `(path, branch)` when fresh, otherwise
    /// call `fetcher`, store its result, and return it. Short-circuits to
    /// `None` without invoking the fetcher or touching the cache when the
    /// branch is unset (empty string) or detached (`git rev-parse
    /// --abbrev-ref HEAD` prints the literal `HEAD` in that state) — a PR is
    /// inherently branch-scoped, so there is no meaningful cache key.
    pub fn get_or_fetch<F>(
        &mut self,
        path: &str,
        branch: &str,
        now: Instant,
        fetcher: F,
    ) -> Option<String>
    where
        F: FnOnce(&str) -> Option<String>,
    {
        if branch.is_empty() || branch == "HEAD" {
            return None;
        }
        let fresh = self.entry.as_ref().is_some_and(|e| {
            e.path == path && e.branch == branch && now.duration_since(e.cached_at) < PR_CACHE_TTL
        });
        if fresh {
            return self.entry.as_ref().and_then(|e| e.pr_number.clone());
        }
        let pr = fetcher(path);
        self.entry = Some(PrCacheEntry {
            path: path.to_string(),
            branch: branch.to_string(),
            pr_number: pr.clone(),
            cached_at: now,
        });
        pr
    }
}

/// Porcelain v2 with -z keeps paths repository-relative, unquoted and separate
/// from metadata, even when the pane is in a subdirectory.
fn parse_status(text: &str, data: &mut GitData) {
    let mut records = text.split_terminator('\0');
    let mut unborn = false;
    while let Some(record) = records.next() {
        if let Some(branch) = record.strip_prefix("# branch.head ") {
            data.branch = if branch == "(detached)" {
                "HEAD"
            } else {
                branch
            }
            .into();
            continue;
        }
        if record == "# branch.oid (initial)" {
            unborn = true;
            continue;
        }
        if let Some(counts) = record.strip_prefix("# branch.ab +") {
            data.ahead_behind = counts
                .split_once(" -")
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            data.untracked_files.push(path.into());
            continue;
        }
        // Each tracked record has a fixed number of fields before its path.
        let fields = match record.as_bytes().first() {
            Some(b'1') => 9,
            Some(b'2') => {
                records.next(); // original path, following the destination record
                10
            }
            Some(b'u') => 11,
            _ => continue,
        };
        let mut parts = record.splitn(fields, ' ');
        let Some([index, worktree]) = parts.nth(1).map(str::as_bytes) else {
            continue;
        };
        let Some(path) = parts.last() else {
            continue;
        };
        let entry = |status| GitFileEntry {
            status: match status {
                b'R' | b'C' => 'M',
                other => char::from(other),
            },
            name: display_name(path),
            path: path.into(),
            additions: 0,
            deletions: 0,
        };
        if *index != b'.' {
            data.staged_files.push(entry(*index));
        }
        if *worktree != b'.' {
            data.unstaged_files.push(entry(*worktree));
        }
    }
    // A PR lookup requires an existing commit.
    if unborn {
        data.branch.clear();
    }
}

pub(crate) fn display_name(path: &str) -> String {
    let base = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    let mut name = String::new();
    for ch in base.chars() {
        if ch.is_control() {
            name.extend(ch.escape_default());
        } else {
            name.push(ch);
        }
    }
    if path.ends_with('/') {
        name.push('/');
    }
    name
}

/// Use the same diff for per-file counts and totals. With -z a rename is
/// encoded as an empty path followed by the original and destination paths.
fn file_stats(path: &str, staged: bool, entries: &mut [GitFileEntry]) -> Option<(usize, usize)> {
    let mut args = vec!["diff", "--no-relative", "--numstat", "-z"];
    if staged {
        args.push("--cached");
    }
    let text = run_git(path, &args)?;
    let mut records = text.split_terminator('\0');
    let mut stats = std::collections::HashMap::new();
    let mut total = (0, 0);
    while let Some(record) = records.next() {
        let mut parts = record.splitn(3, '\t');
        let added: usize = parts.next()?.parse().unwrap_or(0);
        let deleted: usize = parts.next()?.parse().unwrap_or(0);
        let path = match parts.next()? {
            "" => {
                records.next()?;
                records.next()?
            }
            path => path,
        };
        stats.insert(path, (added, deleted));
        total.0 += added;
        total.1 += deleted;
    }
    for entry in entries {
        if let Some(counts) = stats.get(entry.path.as_str()) {
            (entry.additions, entry.deletions) = *counts;
        }
    }
    Some(total)
}

pub(crate) fn run_git(path: &str, args: &[&str]) -> Option<String> {
    let mut cmd_args = vec!["-C", path];
    cmd_args.extend_from_slice(args);
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(&cmd_args)
        .output()
        .ok()?;
    if output.status.success() {
        let s = String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string();
        if s.is_empty() { None } else { Some(s) }
    } else {
        None
    }
}

/// Run a git command in `path` and return stderr on non-zero exit. Used by the
/// worktree spawn/remove flow so the UI can show an actionable error message.
pub fn run_git_capture(path: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd_args = vec!["-C", path];
    cmd_args.extend_from_slice(args);
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(&cmd_args)
        .output()
        .map_err(|e| format!("failed to spawn git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("git exited with status {}", output.status)
        } else {
            stderr
        })
    }
}

/// Resolve the top-level directory of the git repository containing `path`.
pub fn repo_root(path: &str) -> Option<String> {
    run_git(path, &["rev-parse", "--show-toplevel"])
}

/// `true` when `<repo>/refs/heads/<branch>` exists, i.e. the branch name is
/// already taken.
pub fn branch_exists(repo: &str, branch: &str) -> bool {
    run_git_capture(
        repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// `git worktree add <worktree_path> -b <branch>` from inside `repo`. Errors
/// bubble up with stderr.
pub fn worktree_add(repo: &str, worktree_path: &str, branch: &str) -> Result<(), String> {
    run_git_capture(repo, &["worktree", "add", worktree_path, "-b", branch]).map(|_| ())
}

/// `git worktree remove --force <worktree_path>`. `--force` is used
/// because the sidebar's remove flow only runs when the user explicitly
/// picks "close window + remove worktree" — agent sessions routinely
/// leave untracked state behind and git would otherwise strand the
/// worktree. Users who want to keep the checkout have `w` (window only).
pub fn worktree_remove(repo: &str, worktree_path: &str) -> Result<(), String> {
    run_git_capture(repo, &["worktree", "remove", "--force", worktree_path]).map(|_| ())
}

/// `git branch -D <branch>`. Used by the spawn rollback path to drop
/// the branch ref that `git worktree add -b` just created — removing
/// only the worktree leaves the branch behind, which later spawns
/// would then collide with via `branch_exists`.
pub fn branch_delete(repo: &str, branch: &str) -> Result<(), String> {
    run_git_capture(repo, &["branch", "-D", branch]).map(|_| ())
}

pub(crate) fn normalize_git_url(url: &str) -> String {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("git@") {
        let converted = rest.replace(':', "/");
        let cleaned = converted.strip_suffix(".git").unwrap_or(&converted);
        format!("https://{cleaned}")
    } else if url.starts_with("https://") || url.starts_with("http://") {
        url.strip_suffix(".git").unwrap_or(url).to_string()
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_git_url_ssh() {
        assert_eq!(
            normalize_git_url("git@github.com:user/repo.git"),
            "https://github.com/user/repo"
        );
    }

    #[test]
    fn normalize_git_url_https_with_git() {
        assert_eq!(
            normalize_git_url("https://github.com/user/repo.git"),
            "https://github.com/user/repo"
        );
    }

    #[test]
    fn normalize_git_url_https_clean() {
        assert_eq!(
            normalize_git_url("https://github.com/user/repo"),
            "https://github.com/user/repo"
        );
    }

    #[test]
    fn normalize_git_url_unknown_format() {
        assert_eq!(normalize_git_url("/local/path/repo"), "/local/path/repo");
    }

    #[test]
    fn git_panel_reads_repository_relative_paths_and_diff_counts_from_a_subdirectory() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let git = |args: &[&str]| run_git_capture(root, args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        assert!(fetch_git_data(root).branch.is_empty());
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        for folder in [dir.path(), sub.as_path()] {
            fs::write(folder.join("文件.txt"), "first\nsecond\nthird\n").unwrap();
        }
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "initial",
        ]);
        git(&["branch", "base"]);
        git(&["branch", "--set-upstream-to=base"]);
        let clean = fetch_git_data(root);
        assert!(clean.unstaged_files.is_empty() && clean.staged_files.is_empty());
        assert!(clean.diff_stat.is_none());

        git(&["mv", "sub/文件.txt", "sub/new -> 文件.txt"]);
        fs::write(
            sub.join("new -> 文件.txt"),
            "first\nsecond\nthird\nstaged\n",
        )
        .unwrap();
        git(&["add", "sub/new -> 文件.txt"]);
        fs::write(dir.path().join("文件.txt"), "changed\n").unwrap();
        fs::write(
            sub.join("new -> 文件.txt"),
            "first\nsecond\nthird\nstaged\nmore\nlines\n",
        )
        .unwrap();
        fs::write(sub.join("untracked\tfile"), "").unwrap();

        let data = fetch_git_data(sub.to_str().unwrap());
        assert_eq!(data.branch, "main");
        assert_eq!(data.ahead_behind, Some((0, 0)));
        assert_eq!(data.untracked_files, ["sub/untracked\tfile"]);
        assert_eq!(data.changed_file_count(), 3);
        assert_eq!(data.staged_files.len(), 1);
        assert_eq!(data.staged_files[0].path, "sub/new -> 文件.txt");
        assert_eq!(data.staged_files[0].status, 'M');
        assert_eq!(data.staged_files[0].additions, 1);
        assert_eq!(data.staged_files[0].deletions, 0);
        assert_eq!(data.unstaged_files.len(), 2);
        for (path, counts) in [("文件.txt", (1, 3)), ("sub/new -> 文件.txt", (2, 0))] {
            let entry = data.unstaged_files.iter().find(|e| e.path == path).unwrap();
            assert_eq!((entry.additions, entry.deletions), counts);
        }
        assert_eq!(data.diff_stat, Some((3, 3)));

        git(&["rm", "--cached", "--", "文件.txt"]);
        let deleted = fetch_git_data(sub.to_str().unwrap());
        assert!(
            deleted
                .untracked_files
                .iter()
                .any(|path| path == "文件.txt")
        );
        assert_eq!(deleted.changed_file_count(), 3);

        git(&["checkout", "--detach", "-q"]);
        assert_eq!(fetch_git_data(root).branch, "HEAD");
    }

    // ─── PrCache tests ───────────────────────────────────────────────

    use std::cell::Cell;

    fn counting_fetcher<'a>(
        count: &'a Cell<usize>,
        result: Option<&'static str>,
    ) -> impl FnOnce(&str) -> Option<String> + 'a {
        move |_path: &str| {
            count.set(count.get() + 1);
            result.map(|s| s.to_string())
        }
    }

    #[test]
    fn pr_cache_first_lookup_invokes_fetcher() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        let pr = cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        assert_eq!(pr.as_deref(), Some("42"));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn pr_cache_same_key_within_ttl_hits() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        let pr = cache.get_or_fetch(
            "/a",
            "main",
            now + Duration::from_secs(1),
            counting_fetcher(&calls, Some("99")),
        );
        assert_eq!(pr.as_deref(), Some("42"), "cached value should be returned");
        assert_eq!(calls.get(), 1, "fetcher must not run on a cache hit");
    }

    #[test]
    fn pr_cache_branch_change_refetches() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        let pr = cache.get_or_fetch("/a", "feature", now, counting_fetcher(&calls, Some("77")));
        assert_eq!(pr.as_deref(), Some("77"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn pr_cache_path_change_refetches() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        let pr = cache.get_or_fetch("/b", "main", now, counting_fetcher(&calls, Some("77")));
        assert_eq!(pr.as_deref(), Some("77"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn pr_cache_ttl_expiry_refetches() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        let pr = cache.get_or_fetch(
            "/a",
            "main",
            now + PR_CACHE_TTL + Duration::from_secs(1),
            counting_fetcher(&calls, Some("77")),
        );
        assert_eq!(pr.as_deref(), Some("77"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn pr_cache_empty_branch_skips_and_does_not_pollute_cache() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        // Empty branch → no fetch, None returned.
        let pr = cache.get_or_fetch(
            "/a",
            "",
            now,
            counting_fetcher(&calls, Some("should-not-run")),
        );
        assert!(pr.is_none());
        assert_eq!(calls.get(), 0);
        // Cache must still be empty: a real branch must invoke the fetcher.
        let pr = cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        assert_eq!(pr.as_deref(), Some("42"));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn pr_cache_detached_head_skips_and_does_not_pollute_cache() {
        // `git rev-parse --abbrev-ref HEAD` prints the literal "HEAD" when the
        // working tree is detached. A PR is always branch-scoped so that case
        // must short-circuit just like an empty branch.
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        let pr = cache.get_or_fetch(
            "/a",
            "HEAD",
            now,
            counting_fetcher(&calls, Some("should-not-run")),
        );
        assert!(pr.is_none());
        assert_eq!(calls.get(), 0);
        // Cache must be untouched: the next real branch still triggers a fetch.
        let pr = cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, Some("42")));
        assert_eq!(pr.as_deref(), Some("42"));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn pr_cache_none_result_is_cached() {
        let mut cache = PrCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        // First call returns None (no PR exists) — that None should be cached.
        cache.get_or_fetch("/a", "main", now, counting_fetcher(&calls, None));
        let pr = cache.get_or_fetch(
            "/a",
            "main",
            now + Duration::from_secs(1),
            counting_fetcher(&calls, Some("should-not-run")),
        );
        assert!(pr.is_none());
        assert_eq!(calls.get(), 1, "second call must hit the cached None");
    }

    // Never inherit a caller's repository, index, templates or hooks when
    // preparing an on-disk fixture. Queries still exercise the real reader.
    fn fixture_git(root: &str, args: &[&str]) {
        for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            assert!(std::env::var_os(key).is_none(), "unset {key} for Git tests");
        }
        let output = std::process::Command::new("git")
            .current_dir(root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    }

    #[test]
    fn property_unstaged_status_keeps_the_empty_index_column() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        fixture_git(root, &["init", "-q"]);
        let names = ["a", "README.md", "two words"];
        for name in names {
            std::fs::write(dir.path().join(name), "base").unwrap();
        }
        fixture_git(root, &["add", "."]);
        fixture_git(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-qm",
                "base",
            ],
        );
        for name in names {
            let file = dir.path().join(name);
            std::fs::write(&file, "modified").unwrap();
            for flag in ["M", "D"] {
                if flag == "D" {
                    std::fs::remove_file(&file).unwrap();
                }
                let status = run_git(root, &["status", "--short", "--", name]).unwrap();
                assert_eq!(
                    status.get(..3),
                    Some(format!(" {flag} ").as_str()),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn property_diff_counts_do_not_alias_across_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        fixture_git(root, &["init", "-q"]);
        let mut counts = Vec::new();
        for i in 0..6 {
            let sub = dir.path().join(format!("d{i}"));
            std::fs::create_dir(&sub).unwrap();
            for j in 0..4 {
                // Git lists these paths in lexicographic order. Every basename
                // occurs in every directory, with a different number of lines.
                let count = (i + j) % 6;
                std::fs::write(sub.join(format!("f{j}.rs")), "line\n".repeat(count)).unwrap();
                counts.push(count);
            }
        }
        fixture_git(root, &["add", "."]);
        let data = fetch_git_data(root);
        let additions: Vec<_> = data
            .staged_files
            .iter()
            .map(|entry| entry.additions)
            .collect();
        assert_eq!(additions, counts);
    }

    #[test]
    fn property_status_polling_leaves_the_index_unchanged() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let file = dir.path().join("tracked");
        fs::write(&file, "same data").unwrap();
        fixture_git(root, &["init", "-q"]);
        fixture_git(root, &["add", "tracked"]);
        let index = dir.path().join(".git/index");
        let before = fs::read(&index).unwrap();
        for seconds in [1_600_000_000, 1_700_000_000, 1_750_000_000] {
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            fs::File::open(&file).unwrap().set_modified(time).unwrap();
            assert!(run_git(root, &["status", "--short"]).is_some());
            assert_eq!(fs::read(&index).unwrap(), before, "mtime={seconds}");
        }
    }
}
