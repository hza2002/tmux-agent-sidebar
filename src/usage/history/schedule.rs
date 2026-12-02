//! Shared scheduling for durable usage sources. Session activity selects files
//! from inventory and only metadata changes queue incremental reads.
use super::{Source, SourceFile, dsh_file::session_segment, dsh_inventory, stamp};
use crate::adapter::codex::identity::canonical_uuid;
use crate::usage::activity::SessionActivity;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SOURCES: [Source; 3] = [Source::Codex, Source::Claude, Source::Dsh];
const COLD_INTERVALS: [u64; 6] = [30, 60, 120, 240, 480, 900];
const UNKNOWN_INTERVAL: Duration = Duration::from_secs(5);
const POST_STOP: Duration = Duration::from_secs(10);
const FIRST_LOOKUP: Duration = Duration::from_secs(15);
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_PROBES_PER_SOURCE: usize = 16;
const MAX_CHILD_ENTRIES: usize = 128;

pub(super) type Stamp = (u64, u64, i64, i64, u64);

#[derive(Default)]
pub(super) struct Scheduler {
    sources: [Schedule; 3],
}

#[derive(Default)]
struct Schedule {
    activity: HashMap<String, Lease>,
    inventory: Inventory,
    last_discovery: Option<Instant>,
    last_probe: Option<Instant>,
    lookup_until: Option<Instant>,
    idle_level: usize,
    probe_cursor: usize,
}

#[derive(Default)]
struct Inventory {
    stamps: HashMap<PathBuf, Option<Stamp>>,
    sessions: HashMap<String, Vec<SourceFile>>,
    child_dirs: HashMap<PathBuf, Stamp>,
}

impl Inventory {
    fn discover_claude_children(
        &mut self,
        parent: &SourceFile,
        remaining: &mut usize,
        changed: &mut Vec<SourceFile>,
    ) {
        let session = parent.path.with_extension("");
        let directory = session.join("subagents");
        // The parent transcript was admitted by inventory. Check both nested
        // directories before walking and only check an active parent's files.
        if *remaining == 0 || !fs::symlink_metadata(&session).is_ok_and(|meta| meta.is_dir()) {
            return;
        }
        let Some(meta) = fs::symlink_metadata(&directory)
            .ok()
            .filter(|meta| meta.is_dir())
        else {
            self.child_dirs.remove(&directory);
            return;
        };
        let directory_stamp = stamp(&meta);
        if self.child_dirs.get(&directory) == Some(&directory_stamp) {
            return;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            return;
        };
        self.child_dirs.insert(directory, directory_stamp);
        let Some(session) = session_id(parent) else {
            return;
        };
        for entry in entries.take(*remaining) {
            *remaining -= 1;
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "jsonl")
                || !is_claude_child(&path)
                || self.stamps.contains_key(&path)
            {
                continue;
            }
            let Some(meta) = fs::symlink_metadata(&path)
                .ok()
                .filter(|meta| meta.is_file())
            else {
                continue;
            };
            let current = stamp(&meta);
            let file = SourceFile {
                source: Source::Claude,
                path: path.clone(),
                modified: current.2,
            };
            self.stamps.insert(path, Some(current));
            self.sessions
                .entry(session.into())
                .or_default()
                .push(file.clone());
            changed.push(file);
        }
    }
}

struct Lease {
    active: bool,
    expires: Instant,
    lookup_until: Instant,
}

fn source_index(source: Source) -> usize {
    match source {
        Source::Codex => 0,
        Source::Claude => 1,
        Source::Dsh => 2,
    }
}

fn codex_id(name: &str) -> Option<&str> {
    let suffix = name.strip_prefix("rollout-")?;
    let id = suffix.get(suffix.len().checked_sub(36)?..)?;
    let prefix = suffix.get(..suffix.len() - 36)?;
    (!prefix.is_empty() && prefix.ends_with('-') && canonical_uuid(id)).then_some(id)
}

fn is_claude_child(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "subagents")
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("agent-"))
}

fn session_id(file: &SourceFile) -> Option<&str> {
    match file.source {
        Source::Codex => codex_id(file.path.file_stem()?.to_str()?),
        Source::Claude => {
            if is_claude_child(&file.path) {
                return file.path.parent()?.parent()?.file_name()?.to_str();
            }
            file.path.file_stem()?.to_str()
        }
        Source::Dsh => file.path.parent()?.file_name()?.to_str(),
    }
}

fn activity_key(event: &SessionActivity) -> String {
    event
        .session
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| match event.source {
            Source::Dsh => session_segment(id),
            Source::Codex => id.to_ascii_lowercase(),
            Source::Claude => id.to_owned(),
        })
        .unwrap_or_default()
}

impl Scheduler {
    /// Take coalesced start/stop transitions. A second active notification
    /// does not restart discovery for a session with no resolvable artifact.
    pub(super) fn update_activity(&mut self, now: Instant, activity: &[SessionActivity]) {
        for event in activity {
            let state = &mut self.sources[source_index(event.source)];
            let lease = state.activity.entry(activity_key(event)).or_insert(Lease {
                active: false,
                expires: now,
                lookup_until: now,
            });
            if !lease.active || !event.active {
                lease.expires = now + POST_STOP;
                lease.lookup_until = now
                    + if event.active {
                        FIRST_LOOKUP
                    } else {
                        POST_STOP
                    };
            }
            lease.active = event.active;
        }
    }

    /// An activity hint from another sidebar gives the writer a finite watch.
    /// Renew the grace without modifying any local running-session lease.
    pub(super) fn nudge(&mut self, now: Instant, event: &SessionActivity) {
        let state = &mut self.sources[source_index(event.source)];
        let lease = state.activity.entry(activity_key(event)).or_insert(Lease {
            active: false,
            expires: now,
            lookup_until: now + FIRST_LOOKUP,
        });
        lease.expires = now + POST_STOP;
    }

    pub(super) fn reset_inventory(&mut self) {
        for state in &mut self.sources {
            state.inventory = Inventory::default();
            state.last_discovery = None;
            state.last_probe = None;
            state.lookup_until = None;
            state.idle_level = 0;
            state.probe_cursor = 0;
        }
    }

    pub(super) fn discoveries(&mut self, now: Instant) -> Vec<Source> {
        SOURCES
            .into_iter()
            .filter(|source| {
                let state = &mut self.sources[source_index(*source)];
                state
                    .activity
                    .retain(|_, lease| lease.active || now < lease.expires);
                let mut interval = Duration::from_secs(COLD_INTERVALS[state.idle_level]);
                for (id, lease) in &state.activity {
                    if state.inventory.sessions.contains_key(id) {
                        continue;
                    }
                    if now < lease.lookup_until {
                        interval = UNKNOWN_INTERVAL;
                        break;
                    }
                    if !id.is_empty() {
                        interval = Duration::from_secs(COLD_INTERVALS[0]);
                    }
                }
                if state.lookup_until.is_some_and(|until| now < until) {
                    interval = UNKNOWN_INTERVAL;
                }
                state
                    .last_discovery
                    .is_none_or(|last| now.saturating_duration_since(last) >= interval)
            })
            .collect()
    }

    /// Complete one source reconciliation. Modified-time ordering within each
    /// priority group comes from inventory. Missing paths leave the index.
    pub(super) fn observe(
        &mut self,
        source: Source,
        now: Instant,
        files: Vec<(SourceFile, Stamp)>,
    ) -> Vec<SourceFile> {
        let state = &mut self.sources[source_index(source)];
        let mut index = Inventory::default();
        let mut changed = Vec::new();
        let mut active = Vec::new();
        for (file, stamp) in files {
            // Codex file identities already passed the canonical lowercase
            // UUID check. Normalize incoming hints once at admission.
            let id = session_id(&file).map(str::to_owned);
            let watched = id
                .as_ref()
                .is_some_and(|id| state.activity.contains_key(id));
            if let Some(id) = id {
                index.sessions.entry(id).or_default().push(file.clone());
            }
            let dirty = state.inventory.stamps.get(&file.path) != Some(&Some(stamp));
            index.stamps.insert(file.path.clone(), Some(stamp));
            if dirty && watched {
                active.push(file);
            } else if dirty {
                changed.push(file);
            }
        }
        if state.last_discovery.is_none() || !active.is_empty() || !changed.is_empty() {
            state.idle_level = 0;
        } else if state.last_discovery.is_some_and(|last| {
            now.saturating_duration_since(last)
                >= Duration::from_secs(COLD_INTERVALS[state.idle_level])
        }) {
            state.idle_level = (state.idle_level + 1).min(COLD_INTERVALS.len() - 1);
        }
        state.inventory = index;
        state.last_discovery = Some(now);
        active.append(&mut changed);
        active
    }

    pub(super) fn tracks(&self, path: &Path) -> bool {
        self.sources
            .iter()
            .any(|state| state.inventory.stamps.contains_key(path))
    }

    pub(super) fn watches(&self, file: &SourceFile, now: Instant) -> bool {
        session_id(file).is_some_and(|id| {
            self.sources[source_index(file.source)]
                .activity
                .get(id)
                .is_some_and(|lease| lease.active || now < lease.expires)
        })
    }

    pub(super) fn retry(&mut self, file: &SourceFile) {
        if let Some(stamp) = self.sources[source_index(file.source)]
            .inventory
            .stamps
            .get_mut(&file.path)
        {
            *stamp = None;
        }
    }

    pub(super) fn probe(&mut self, now: Instant) -> Vec<SourceFile> {
        let mut claude_parents = Vec::new();
        let mut changed = self.probe_with(now, |file| {
            let meta = fs::symlink_metadata(&file.path)
                .ok()
                .filter(|meta| meta.is_file())?;
            if file.source == Source::Claude && !is_claude_child(&file.path) {
                claude_parents.push(file.clone());
            }
            Some(stamp(&meta))
        });
        changed.retain(|file| {
            if file.source != Source::Dsh || dsh_inventory::is_authoritative(&file.path) {
                return true;
            }
            self.sources[source_index(Source::Dsh)].lookup_until = Some(now + FIRST_LOOKUP);
            self.retry(file);
            false
        });
        let inventory = &mut self.sources[source_index(Source::Claude)].inventory;
        let mut remaining = MAX_CHILD_ENTRIES;
        for parent in claude_parents {
            inventory.discover_claude_children(&parent, &mut remaining, &mut changed);
        }
        changed
    }

    fn probe_with(
        &mut self,
        now: Instant,
        mut metadata: impl FnMut(&SourceFile) -> Option<Stamp>,
    ) -> Vec<SourceFile> {
        let mut changed = Vec::new();
        for state in &mut self.sources {
            if state.last_discovery == Some(now)
                || state
                    .last_probe
                    .is_some_and(|last| now.saturating_duration_since(last) < PROBE_INTERVAL)
            {
                continue;
            }
            state.last_probe = Some(now);
            let paths: BTreeMap<_, _> = state
                .activity
                .iter()
                .filter(|(_, lease)| lease.active || now < lease.expires)
                .filter_map(|(id, _)| state.inventory.sessions.get(id))
                .flatten()
                .map(|file| (&file.path, file))
                .collect();
            if paths.is_empty() {
                continue;
            }
            let begin = state.probe_cursor % paths.len();
            let count = paths.len().min(MAX_PROBES_PER_SOURCE);
            for file in paths.values().cycle().skip(begin).take(count) {
                let previous = state
                    .inventory
                    .stamps
                    .get_mut(&file.path)
                    .expect("indexed in inventory");
                let current = metadata(file);
                if current != *previous {
                    if current.is_none() {
                        state.lookup_until = Some(now + FIRST_LOOKUP);
                    }
                    *previous = current;
                    if let Some(stamp) = current {
                        let mut file = (*file).clone();
                        file.modified = stamp.2;
                        changed.push(file);
                    }
                }
            }
            state.probe_cursor = (begin + count) % paths.len();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity(source: Source, session: Option<&str>, active: bool) -> SessionActivity {
        SessionActivity {
            source,
            session: session.map(str::to_owned),
            active,
        }
    }

    fn file(source: Source, path: &str, len: u64) -> (SourceFile, Stamp) {
        (
            SourceFile {
                source,
                path: path.into(),
                modified: 0,
            },
            (1, 2, 0, 0, len),
        )
    }

    #[test]
    fn all_sources_use_the_same_active_and_post_stop_checks() {
        let now = Instant::now();
        let id = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
        let cases = [
            (
                Source::Codex,
                format!("sessions/rollout-2026-11-04T00-00-10-{id}.jsonl"),
                id,
            ),
            (Source::Claude, format!("projects/example/{id}.jsonl"), id),
            (
                Source::Dsh,
                "sessions/example/session~0020one/session.v4.jsonl.zstd".into(),
                "session one",
            ),
        ];
        for (source, path, session) in cases {
            let mut scheduler = Scheduler::default();
            assert_eq!(
                scheduler
                    .observe(source, now, vec![file(source, &path, 20)])
                    .len(),
                1
            );
            let probe = |_: &SourceFile| panic!("idle files must stay unprobed");
            assert!(
                scheduler
                    .probe_with(now + Duration::from_secs(1), probe)
                    .is_empty()
            );
            scheduler.update_activity(
                now + Duration::from_secs(1),
                &[activity(source, Some(session), true)],
            );
            assert_eq!(
                scheduler.probe_with(now + Duration::from_secs(2), |_| Some((1, 2, 0, 0, 21)))[0]
                    .path,
                PathBuf::from(&path)
            );
            scheduler.update_activity(
                now + Duration::from_secs(3),
                &[activity(source, Some(session), false)],
            );
            assert_eq!(
                scheduler
                    .probe_with(now + Duration::from_secs(5), |_| Some((1, 2, 0, 0, 22)))
                    .len(),
                1,
                "capture a delayed final append"
            );
            assert!(
                scheduler
                    .probe_with(now + Duration::from_secs(13), probe)
                    .is_empty()
            );
            assert_eq!(
                scheduler
                    .observe(
                        source,
                        now + Duration::from_secs(30),
                        vec![file(source, &path, 23)]
                    )
                    .len(),
                1,
                "fallback discovers updates with missing activity"
            );
        }
    }

    #[test]
    fn unknown_activity_wakes_only_its_source_for_a_bounded_time() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        for source in SOURCES {
            scheduler.observe(source, now, vec![]);
        }
        let hint = [activity(Source::Claude, Some("future"), true)];
        scheduler.update_activity(now + Duration::from_secs(1), &hint);
        assert!(
            scheduler
                .discoveries(now + Duration::from_secs(4))
                .is_empty()
        );
        for seconds in [5, 10, 15] {
            let due = now + Duration::from_secs(seconds);
            assert_eq!(scheduler.discoveries(due), vec![Source::Claude]);
            scheduler.observe(Source::Claude, due, vec![]);
            // Duplicate pulse while the first turn is still active.
            scheduler.update_activity(due, &hint);
        }
        assert!(
            scheduler
                .discoveries(now + Duration::from_secs(20))
                .is_empty()
        );
        let later = now + Duration::from_secs(30);
        assert_eq!(
            scheduler.discoveries(later),
            vec![Source::Codex, Source::Dsh]
        );
        scheduler.reset_inventory();
        assert_eq!(scheduler.discoveries(later), SOURCES);
        assert_eq!(
            scheduler
                .observe(
                    Source::Claude,
                    later,
                    vec![file(Source::Claude, "project/future.jsonl", 5)]
                )
                .len(),
            1
        );
        assert_eq!(
            scheduler
                .probe_with(later + Duration::from_secs(1), |_| Some((1, 2, 0, 0, 6)))
                .len(),
            1,
            "collector takeover retains activity"
        );
    }

    #[test]
    fn long_first_turn_discovers_a_late_file_then_returns_to_idle_backoff() {
        for remote in [false, true] {
            let now = Instant::now();
            let tick = |seconds| now + Duration::from_secs(seconds);
            let mut scheduler = Scheduler::default();
            let source = Source::Claude;
            let state = &mut scheduler.sources[source_index(source)];
            state.last_discovery = Some(now);
            state.idle_level = COLD_INTERVALS.len() - 1;
            let hint = activity(source, Some("late"), true);
            let pulse = |scheduler: &mut Scheduler, seconds| {
                if remote {
                    scheduler.nudge(tick(seconds), &hint);
                } else {
                    scheduler.update_activity(tick(seconds), std::slice::from_ref(&hint));
                }
            };
            for seconds in (0..=70).step_by(5) {
                pulse(&mut scheduler, seconds);
                let due = scheduler.discoveries(tick(seconds)).contains(&source);
                assert_eq!(due, [5, 10, 40, 70].contains(&seconds));
                if due {
                    // The first transcript appears after the 40-second scan.
                    let files = if seconds > 45 {
                        vec![file(source, "projects/folder/late.jsonl", 1)]
                    } else {
                        Vec::new()
                    };
                    assert_eq!(
                        scheduler.observe(source, tick(seconds), files).len(),
                        usize::from(seconds > 45)
                    );
                }
            }
            scheduler.update_activity(tick(71), &[activity(source, Some("late"), false)]);
            assert!(scheduler.discoveries(tick(100)).contains(&source));
            scheduler.observe(
                source,
                tick(100),
                vec![file(source, "projects/folder/late.jsonl", 1)],
            );
            assert!(!scheduler.discoveries(tick(130)).contains(&source));
            assert!(scheduler.discoveries(tick(160)).contains(&source));
        }
    }

    #[test]
    fn anonymous_active_hint_does_not_extend_fast_discovery_after_initial_window() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let source = Source::Dsh;
        let state = &mut scheduler.sources[source_index(source)];
        state.last_discovery = Some(now);
        state.idle_level = COLD_INTERVALS.len() - 1;
        scheduler.update_activity(now, &[activity(source, None, true)]);
        let tick = now + UNKNOWN_INTERVAL;
        assert!(scheduler.discoveries(tick).contains(&source));
        scheduler.observe(source, tick, Vec::new());
        assert!(
            !scheduler
                .discoveries(now + Duration::from_secs(45))
                .contains(&source)
        );
    }

    #[test]
    fn fallback_backs_off_and_retries_even_without_activity() {
        let mut time = Instant::now();
        let mut scheduler = Scheduler::default();
        let source = Source::Dsh;
        let log = || file(source, "_no-cwd/example/session.v4.jsonl", 50);
        scheduler.observe(source, time, vec![log()]);
        for seconds in COLD_INTERVALS {
            assert!(
                !scheduler
                    .discoveries(time + Duration::from_secs(seconds - 1))
                    .contains(&source)
            );
            time += Duration::from_secs(seconds);
            assert!(scheduler.discoveries(time).contains(&source));
            assert!(scheduler.observe(source, time, vec![log()]).is_empty());
        }
        let (file, _) = log();
        scheduler.retry(&file);
        assert!(scheduler.tracks(&file.path));
        assert_eq!(scheduler.observe(source, time, vec![log()]).len(), 1);
        scheduler.observe(source, time, vec![]);
        assert!(!scheduler.tracks(&file.path));
    }

    #[test]
    fn active_artifact_disappearance_accelerates_rediscovery() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let source = Source::Dsh;
        let original = "sessions/old/s/session.v4.jsonl";
        let archived = "sessions/moved/s/session.v4.jsonl.zstd";
        scheduler.observe(source, now, vec![file(source, original, 50)]);
        scheduler.update_activity(now, &[activity(source, Some("s"), true)]);

        let missing = now + Duration::from_secs(1);
        assert!(scheduler.probe_with(missing, |_| None).is_empty());
        assert!(scheduler.tracks(Path::new(original)));
        let replacement = now + UNKNOWN_INTERVAL;
        assert!(scheduler.discoveries(replacement).contains(&source));
        let changed = scheduler.observe(source, replacement, vec![file(source, archived, 30)]);
        assert_eq!(changed[0].path, Path::new(archived));
        assert!(!scheduler.tracks(Path::new(original)));
        assert!(
            scheduler
                .probe_with(replacement, |_| panic!("inventory already supplied stamps"))
                .is_empty()
        );
    }

    #[test]
    fn remote_pulses_have_a_finite_watch_and_preserve_local_activity() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let source = Source::Dsh;
        scheduler.observe(
            source,
            now,
            vec![file(source, "_no-cwd/local/session.v4.jsonl", 50)],
        );
        scheduler.update_activity(now, &[activity(source, Some("local"), true)]);
        scheduler.nudge(now, &activity(source, Some("local"), false));
        scheduler.nudge(now, &activity(source, Some("remote"), true));
        for t in [5, 10] {
            let tick = now + Duration::from_secs(t);
            scheduler.nudge(tick, &activity(source, Some("remote"), true));
            assert!(scheduler.discoveries(tick).contains(&source));
            scheduler.observe(
                source,
                tick,
                vec![file(source, "_no-cwd/local/session.v4.jsonl", 50)],
            );
        }
        let tick = now + Duration::from_secs(15);
        scheduler.nudge(tick, &activity(source, Some("remote"), true));
        assert!(!scheduler.discoveries(tick).contains(&source));
        assert_eq!(
            scheduler.probe_with(tick, |_| Some((1, 2, 0, 0, 51))).len(),
            1,
            "the remote stop must not cancel the local running session"
        );
        assert!(!scheduler.discoveries(tick + POST_STOP).contains(&source));
        assert!(
            !scheduler.sources[source_index(source)]
                .activity
                .contains_key("remote")
        );
    }

    #[test]
    fn active_claude_parent_discovers_new_subagent_without_a_tree_walk() {
        use std::os::unix::fs::symlink;

        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let temp = tempfile::tempdir().unwrap();
        let source = Source::Claude;
        let root = temp.path().join("project/parent.jsonl");
        fs::create_dir(root.parent().unwrap()).unwrap();
        fs::write(&root, "fixture").unwrap();
        let meta = fs::metadata(&root).unwrap();
        let parent = SourceFile {
            source,
            path: root,
            modified: 0,
        };
        scheduler.observe(source, now, vec![(parent.clone(), stamp(&meta))]);
        scheduler.update_activity(now, &[activity(source, Some("parent"), true)]);
        assert!(scheduler.probe(now + PROBE_INTERVAL).is_empty());

        let dir = parent.path.with_extension("").join("subagents");
        fs::create_dir_all(&dir).unwrap();
        let child = dir.join("agent-new.jsonl");
        fs::write(&child, "first").unwrap();
        symlink(&parent.path, dir.join("agent-link.jsonl")).unwrap();
        let changes = scheduler.probe(now + 2 * PROBE_INTERVAL);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, child);
        assert!(
            !scheduler
                .discoveries(now + 2 * PROBE_INTERVAL)
                .contains(&source)
        );
        assert!(scheduler.probe(now + 3 * PROBE_INTERVAL).is_empty());
        fs::write(&child, "first second").unwrap();
        assert_eq!(scheduler.probe(now + 4 * PROBE_INTERVAL)[0].path, child);
    }

    #[test]
    fn active_dsh_probe_respects_generation_replaced_after_inventory() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("project/session");
        let artifact = directory.join("session.v4.jsonl");
        fs::create_dir_all(&directory).unwrap();
        fs::write(&artifact, "first").unwrap();
        let roots = [(Source::Dsh, temp.path().to_owned())];
        scheduler.observe(Source::Dsh, now, dsh_inventory::inventory(&roots).0);
        scheduler.update_activity(now, &[activity(Source::Dsh, Some("session"), true)]);

        fs::write(&artifact, "first second").unwrap();
        let replacement = directory.join("session.v5.jsonl");
        fs::write(&replacement, "migrated").unwrap();
        assert!(scheduler.probe(now + PROBE_INTERVAL).is_empty());
        assert!(
            scheduler
                .discoveries(now + UNKNOWN_INTERVAL)
                .contains(&Source::Dsh)
        );
        fs::remove_file(replacement).unwrap();
        assert_eq!(scheduler.probe(now + 2 * PROBE_INTERVAL)[0].path, artifact);
    }

    #[test]
    fn busy_sources_share_bounded_checks_and_rotate_across_active_paths() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        let source = Source::Claude;
        let mut active = Vec::new();
        let mut inventory = Vec::new();
        for index in 0..34 {
            let id = format!("s{index:02}");
            active.push(activity(source, Some(&id), true));
            inventory.push(file(source, &format!("projects/example/{id}.jsonl"), 20));
        }
        // A known Claude child shares its parent wakeup and budget.
        inventory.push(file(
            source,
            "projects/example/s00/subagents/agent-child.jsonl",
            20,
        ));
        // This idle file has no activity, even while all other files change.
        inventory.push(file(source, "projects/example/s99.jsonl", 20));
        scheduler.observe(source, now, inventory);
        scheduler.update_activity(now, &active);
        let mut seen = std::collections::BTreeSet::new();
        for n in 1..=3 {
            let files = scheduler.probe_with(now + Duration::from_secs(n), |file| {
                seen.insert(file.path.clone());
                Some((1, 2, 0, 0, 21))
            });
            assert!(files.len() <= MAX_PROBES_PER_SOURCE);
        }
        assert_eq!(seen.len(), 35);
        assert!(!seen.contains(Path::new("projects/example/s99.jsonl")));
    }

    #[test]
    fn codex_hints_match_only_canonical_rollout_suffixes() {
        let id = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
        let suffix = format!("rollout-2026-11-04T00-00-10-{id}");
        assert_eq!(codex_id(&suffix), Some(id));
        assert_eq!(codex_id(&format!("rollout-{id}")), None);
        assert_eq!(codex_id("rollout-2026-11-04T00-00-10-noid"), None);
        assert_eq!(codex_id(&format!("copied-{suffix}")), None);

        let mut scheduler = Scheduler::default();
        let now = Instant::now();
        scheduler.update_activity(
            now,
            &[activity(
                Source::Codex,
                Some(&id.to_ascii_uppercase()),
                true,
            )],
        );
        let (file, _) = file(Source::Codex, &format!("sessions/{suffix}.jsonl"), 1);
        assert!(scheduler.watches(&file, now));
    }
}
