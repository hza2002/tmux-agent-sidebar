//! Durable, local metering history. All source/database work stays in the usage worker.
mod activity_relay;
mod diagnostics;
mod dsh_event;
mod dsh_file;
mod dsh_inventory;
mod evidence;
mod exec_start;
mod hot;
mod schedule;
pub(crate) mod store;

use super::{Source, Update, Window, metering};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Health is delivered independently of whether a usable numeric snapshot exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    pub notice: Option<String>,
    pub details: Vec<String>,
    pub importing: bool,
    pub durable: bool,
    pub available: bool,
    pub last_success: Option<u64>,
}
impl Default for Health {
    fn default() -> Self {
        Self {
            notice: None,
            details: Vec::new(),
            importing: false,
            durable: false,
            available: true,
            last_success: None,
        }
    }
}

pub fn database_path() -> Result<PathBuf, String> {
    xdg_path("XDG_DATA_HOME", ".local/share").map(|p| p.join("tmux-agent-sidebar/usage.sqlite3"))
}
pub fn diagnostic_path() -> Result<PathBuf, String> {
    xdg_path("XDG_STATE_HOME", ".local/state")
        .map(|p| p.join("tmux-agent-sidebar/usage-history.log"))
}
fn xdg_path(variable: &str, fallback: &str) -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(path);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(fallback))
        .ok_or_else(|| "HOME must be an absolute directory for usage history".into())
}

const MAX_LINE: usize = 8 * 1024 * 1024;
const MAX_BATCH: usize = 1_000;
const MAX_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;
const EXTRACTOR_VERSION: u32 = 1;
const OVERSIZED_ISSUE: &str = "Source line exceeds 8 MiB; history coverage incomplete";

/// Byte sequences that every evidence-bearing record contains. All accepted
/// counter names end in `_tokens`; the remaining markers cover the record type
/// and usage-object keys. None can occur inside base64, so an oversized line
/// without a marker cannot contribute metering evidence.
const METERING_MARKERS: [&[u8]; 4] = [
    b"_tokens\"",
    b"token_count\"",
    b"token_usage\"",
    b"\"usage\"",
];
/// Longest marker length minus one: enough to catch a marker split across reads.
const MARKER_WINDOW: usize = 16;

struct LineScan {
    consumed: u64,
    terminated: bool,
    oversized: bool,
    metering: bool,
}

fn contains_metering(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(index, byte)| {
        let rest = &bytes[index..];
        match byte {
            b'_' => rest.starts_with(METERING_MARKERS[0]),
            b't' => rest.starts_with(METERING_MARKERS[1]) || rest.starts_with(METERING_MARKERS[2]),
            b'"' => rest.starts_with(METERING_MARKERS[3]),
            _ => false,
        }
    })
}

/// Bounded raw reader. An oversized line is consumed to its newline without
/// retaining the tail; an unfinished line is retried from its original offset.
/// While consuming, the line is classified by whether it could carry metering
/// evidence, so an oversized image record does not claim incomplete coverage.
fn read_line_bounded(reader: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<LineScan> {
    line.clear();
    let mut consumed = 0u64;
    let mut oversized = false;
    let mut metering = false;
    let mut tail = [0u8; MARKER_WINDOW - 1];
    let mut tail_len = 0usize;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(LineScan {
                consumed,
                terminated: false,
                oversized,
                metering,
            });
        }
        let end = buf.iter().position(|&b| b == b'\n').map(|i| i + 1);
        let n = end.unwrap_or(buf.len());
        consumed += n as u64;
        let was_oversized = oversized;
        if line.len().saturating_add(n) > MAX_LINE {
            oversized = true;
        }
        if !oversized {
            line.extend_from_slice(&buf[..n]);
        }
        // Only oversized lines need classification; normal lines are parsed.
        if !metering && oversized {
            if !was_oversized {
                metering = contains_metering(line);
                if !metering {
                    let keep = line.len().min(MARKER_WINDOW - 1);
                    tail[..keep].copy_from_slice(&line[line.len() - keep..]);
                    tail_len = keep;
                }
            }
            if !metering {
                metering = contains_metering(&buf[..n]);
                if !metering && tail_len > 0 {
                    let head = n.min(MARKER_WINDOW - 1);
                    let mut boundary = [0u8; MARKER_WINDOW * 2];
                    boundary[..tail_len].copy_from_slice(&tail[..tail_len]);
                    boundary[tail_len..tail_len + head].copy_from_slice(&buf[..head]);
                    metering = contains_metering(&boundary[..tail_len + head]);
                }
                if !metering {
                    let keep = n.min(MARKER_WINDOW - 1);
                    tail[..keep].copy_from_slice(&buf[n - keep..n]);
                    tail_len = keep;
                }
            }
        }
        reader.consume(n);
        if end.is_some() {
            return Ok(LineScan {
                consumed,
                terminated: true,
                oversized,
                metering,
            });
        }
    }
}

fn stamp(metadata: &fs::Metadata) -> (u64, u64, i64, i64, u64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.len(),
    )
}

fn open_source(path: &Path) -> std::io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn fingerprint(file: &mut File, start: u64, len: usize) -> Result<u64, String> {
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    // Stable FNV-1a; bounded change detector, not cryptographic identity.
    Ok(bytes.into_iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    }))
}

#[derive(Clone)]
struct SourceFile {
    source: Source,
    path: PathBuf,
    modified: i64,
}
fn inventory(roots: &[(Source, PathBuf)]) -> (Vec<(SourceFile, schedule::Stamp)>, Vec<String>) {
    fn walk(
        source: Source,
        path: &Path,
        depth: usize,
        out: &mut Vec<(SourceFile, schedule::Stamp)>,
        errors: &mut Vec<String>,
    ) {
        if depth > 32 {
            errors.push(format!(
                "Source traversal depth exceeded: {}",
                path.display()
            ));
            return;
        }
        let entries = match fs::read_dir(path) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!(
                    "Source unreadable: {} ({})",
                    path.display(),
                    e.kind()
                ));
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(v) => v,
                Err(e) => {
                    errors.push(format!(
                        "Source directory entry unreadable: {} ({})",
                        path.display(),
                        e.kind()
                    ));
                    continue;
                }
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(format!(
                        "Source metadata unavailable: {} ({})",
                        path.display(),
                        e.kind()
                    ));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(source, &path, depth + 1, out, errors);
            } else if meta.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
                out.push((
                    SourceFile {
                        source,
                        path,
                        modified: meta.mtime(),
                    },
                    stamp(&meta),
                ));
            }
        }
    }
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for (source, root) in roots {
        // An unused optional source is normal; disappearance after import is
        // surfaced by persisted root coverage in the collector.
        if !root.exists() {
            continue;
        }
        walk(*source, root, 0, &mut files, &mut errors);
    }
    files.sort_by(|(a, a_stamp), (b, b_stamp)| {
        (b_stamp.2, b_stamp.3)
            .cmp(&(a_stamp.2, a_stamp.3))
            .then_with(|| a.path.cmp(&b.path))
    });
    (files, errors)
}

const QUOTA_CANDIDATE_TTL_MS: u64 = 5 * 60 * 1000;
const MAX_QUOTA_CANDIDATES: usize = 256;

/// Pending identities expire; the latest accepted window survives idle periods in memory.
#[derive(Default)]
struct QuotaCandidates {
    pending: Vec<evidence::QuotaCandidate>,
    retained: Vec<evidence::QuotaCandidate>,
}

impl QuotaCandidates {
    fn accept(&mut self, candidates: Vec<evidence::QuotaCandidate>, now: u64) {
        self.pending.retain(|candidate| {
            candidate.observed_at <= now && now - candidate.observed_at <= QUOTA_CANDIDATE_TTL_MS
        });
        for candidate in candidates {
            if candidate.observed_at <= now
                && now - candidate.observed_at <= QUOTA_CANDIDATE_TTL_MS
                && !self.pending.contains(&candidate)
            {
                self.pending.push(candidate);
            }
        }
        self.pending.sort_by_key(|candidate| candidate.observed_at);
        if self.pending.len() > MAX_QUOTA_CANDIDATES {
            self.pending
                .drain(..self.pending.len() - MAX_QUOTA_CANDIDATES);
        }
    }

    fn observations(
        &mut self,
        store: &store::Store,
        account: Option<&str>,
        now: u64,
    ) -> Result<Vec<crate::quota::passive::Observation>, String> {
        self.accept(Vec::new(), now);
        let Some(account) = account else {
            // An unavailable daemon probe cannot adopt new sources or change the
            // selected account. Existing sources still need conflict revalidation.
            let mut retained = Vec::new();
            let mut observations = Vec::new();
            for candidate in &self.retained {
                let Some(identity) = store.observed_account(&candidate.session, &candidate.turn)?
                else {
                    continue;
                };
                observations.push(crate::quota::passive::Observation {
                    session: candidate.session.clone(),
                    turn: candidate.turn.clone(),
                    observed_at: candidate.observed_at,
                    account: identity,
                    windows: candidate.windows.clone(),
                });
                retained.push(candidate.clone());
            }
            self.retained = retained;
            return Ok(observations);
        };
        let mut latest: std::collections::BTreeMap<_, (evidence::QuotaCandidate, bool)> =
            std::collections::BTreeMap::new();
        for candidate in self.retained.iter().chain(&self.pending) {
            let Some(identity) = store.observed_account(&candidate.session, &candidate.turn)?
            else {
                continue;
            };
            if identity != account {
                continue;
            }
            for window in &candidate.windows {
                let selected = evidence::QuotaCandidate {
                    windows: vec![window.clone()],
                    ..candidate.clone()
                };
                let entry = latest
                    .entry(window.label.clone())
                    .or_insert((selected.clone(), false));
                if candidate.observed_at > entry.0.observed_at {
                    *entry = (selected, false);
                } else if candidate.observed_at == entry.0.observed_at
                    && Some(window) != entry.0.windows.first()
                {
                    // No ordering exists between disagreeing snapshots at the same
                    // timestamp. Revoke this overlay until a newer observation arrives.
                    entry.1 = true;
                }
            }
        }
        self.retained = latest
            .into_values()
            .filter_map(|(candidate, ambiguous)| (!ambiguous).then_some(candidate))
            .collect();
        Ok(self
            .retained
            .iter()
            .map(|candidate| crate::quota::passive::Observation {
                session: candidate.session.clone(),
                turn: candidate.turn.clone(),
                observed_at: candidate.observed_at,
                account: account.into(),
                windows: candidate.windows.clone(),
            })
            .collect())
    }
}

fn scan_batch(store: &store::Store, source: &SourceFile) -> Result<bool, String> {
    let metadata = fs::symlink_metadata(&source.path)
        .map_err(|e| format!("Cannot stat source {}: {}", source.path.display(), e.kind()))?;
    if !metadata.is_file() {
        return Err("Invalid usage source artifact".into());
    }
    let current = stamp(&metadata);
    let previous = store.checkpoint(&source.path)?;
    let expected = previous.as_ref().map(|p| (p.generation, p.offset));
    let mut checkpoint = previous.clone().unwrap_or(store::FileCheckpoint {
        stamp: current,
        generation: 0,
        offset: 0,
        context: "{}".into(),
        prefix_len: 0,
        prefix_hash: 0,
        boundary_hash: 0,
        extractor_version: EXTRACTOR_VERSION,
        codex_start: None,
    });
    if checkpoint.stamp == current
        && checkpoint.offset == current.4
        && checkpoint.extractor_version == EXTRACTOR_VERSION
        && previous.is_some()
        && (source.source != Source::Codex || checkpoint.codex_start.is_some())
    {
        store.resolve_issues(&source.path.to_string_lossy(), "source_read")?;
        return Ok(true);
    }
    let mut file = open_source(&source.path)
        .map_err(|e| format!("Cannot read source {}: {}", source.path.display(), e.kind()))?;
    if stamp(&file.metadata().map_err(|e| e.to_string())?) != current {
        return Err("Source changed while opening; will retry".into());
    }
    let append = previous.is_some()
        && checkpoint.extractor_version == EXTRACTOR_VERSION
        && current.0 == checkpoint.stamp.0
        && current.1 == checkpoint.stamp.1
        && current.4 >= checkpoint.offset
        && current.4 >= checkpoint.stamp.4
        && (current.4 > checkpoint.stamp.4 || current == checkpoint.stamp)
        && fingerprint(&mut file, 0, checkpoint.prefix_len)? == checkpoint.prefix_hash
        && fingerprint(
            &mut file,
            checkpoint.offset.saturating_sub(512),
            checkpoint.offset.min(512) as usize,
        )? == checkpoint.boundary_hash;
    if !append {
        checkpoint.generation = previous
            .as_ref()
            .map_or(0, |p| p.generation.saturating_add(1));
        checkpoint.offset = 0;
        checkpoint.context = "{}".into();
        checkpoint.codex_start = None;
    }
    // An older checkpoint can be upgraded without replaying its metering events.
    if source.source == Source::Codex && checkpoint.codex_start.is_none() {
        file.rewind().map_err(|e| e.to_string())?;
        checkpoint.codex_start = exec_start::read(&mut file).map_err(|e| e.to_string())?;
    }
    let mut context: evidence::Context = serde_json::from_str(&checkpoint.context)
        .map_err(|_| "Stored parser context is invalid; history preserved".to_string())?;
    file.seek(SeekFrom::Start(checkpoint.offset))
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut entries = Vec::new();
    let mut issues = Vec::new();
    let mut bytes = 0;
    let mut complete = false;
    let started = Instant::now();
    loop {
        let offset = checkpoint.offset;
        let scan = read_line_bounded(&mut reader, &mut line)
            .map_err(|e| format!("Source read failed: {}", e.kind()))?;
        if !scan.terminated {
            complete = true;
            break;
        }
        checkpoint.offset = checkpoint
            .offset
            .checked_add(scan.consumed)
            .ok_or("Source cursor overflow")?;
        // An oversized line that cannot contain metering evidence is skipped
        // without a coverage claim; only possible evidence loss is reported.
        if !(scan.oversized && !scan.metering) {
            let parsed = if scan.oversized {
                Err(OVERSIZED_ISSUE.to_string())
            } else {
                match std::str::from_utf8(&line) {
                    Ok(text) => evidence::parse_line(
                        source.source,
                        text,
                        &source.path,
                        offset,
                        &mut context,
                    ),
                    Err(_) => Err("Source line is not valid UTF-8".into()),
                }
            };
            match parsed {
                Ok(found) => {
                    bytes += found.iter().map(|e| e.canonical.len()).sum::<usize>();
                    entries.extend(found);
                }
                Err(message) => issues.push(store::StoreIssue {
                    category: "source_parse".into(),
                    message,
                    path: Some(source.path.to_string_lossy().into_owned()),
                    offset: Some(offset),
                }),
            }
        }
        if entries.len() + issues.len() >= MAX_BATCH
            || bytes >= MAX_EVIDENCE_BYTES
            || started.elapsed() >= Duration::from_millis(100)
        {
            break;
        }
    }
    let mut file = reader.into_inner();
    let after = stamp(&file.metadata().map_err(|e| e.to_string())?);
    // Appending during a batch is normal, but a replacement/truncation is not.
    let path_stamp = stamp(&fs::symlink_metadata(&source.path).map_err(|e| e.to_string())?);
    if after.0 != current.0
        || after.1 != current.1
        || path_stamp.0 != current.0
        || path_stamp.1 != current.1
        || after.4 < current.4
        || (after.4 == current.4 && after != current)
    {
        return Err("Source changed during parsing; batch discarded and will retry".into());
    }
    checkpoint.stamp = current;
    checkpoint.extractor_version = EXTRACTOR_VERSION;
    checkpoint.context = serde_json::to_string(&context).map_err(|e| e.to_string())?;
    checkpoint.prefix_len = checkpoint.offset.min(512) as usize;
    checkpoint.prefix_hash = fingerprint(&mut file, 0, checkpoint.prefix_len)?;
    checkpoint.boundary_hash = fingerprint(
        &mut file,
        checkpoint.offset.saturating_sub(512),
        checkpoint.offset.min(512) as usize,
    )?;
    store.apply_batch(&source.path, expected, &entries, &checkpoint, &issues)?;
    store.resolve_issues(&source.path.to_string_lossy(), "source_read")?;
    Ok(complete || checkpoint.offset >= current.4)
}

// Keep only the last aggregate, before live_snapshot overlays ephemeral quota.
// The publication revision covers local writes. data_version also catches
// external commits from writers that predate the revision protocol.
struct CachedSnapshot {
    publication: (bool, i64),
    data_version: i64,
    update: Update,
}

impl CachedSnapshot {
    fn covers(
        &self,
        store: &store::Store,
        current: &metering::Snapshot,
        account: Option<&str>,
    ) -> Result<bool, String> {
        let old = &self.update.codex_all;
        if self.update.codex_account_id.as_deref() != account
            || old.cycle_end != current.cycle_end
            || old.cycle.is_some() != current.cycle.is_some()
            || store.crossed_events(old.observed_at, current.observed_at)?
        {
            return Ok(false);
        }
        // Both providers use the same four lower bounds. A live cycle has
        // a fixed start determined by cycle_end.
        for (before, after) in old.recent.iter().zip(&current.recent) {
            if store.crossed_events(before.start, after.start)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn snapshot(
    store: &store::Store,
    now: i64,
    cycle: u64,
    account: Option<&str>,
    health: Health,
) -> Result<Update, String> {
    let mut spends = std::array::from_fn(|_| super::Spend::default());
    let mut costs = [0u128; 4];
    let incomplete = health.notice.is_some() || health.importing;
    let mut codex_all = metering::empty_snapshot(now, cycle, incomplete);
    let mut codex_account = metering::empty_snapshot(now, cycle, incomplete);
    let publication = store.publication_version()?;
    let data_version = store.data_version()?;
    if let Some(cached) = store.snapshot.borrow().as_ref()
        && cached.publication == publication
        && cached.data_version == data_version
        && cached.covers(store, &codex_all, account)?
        // A writer can retire an event between the version and boundary reads.
        && store.data_version()? == data_version
    {
        let mut update = cached.update.clone();
        update.history = health;
        for view in [&mut update.codex_all, &mut update.codex_account] {
            view.observed_at = now;
            view.incomplete = incomplete;
            for (summary, bounds) in view.recent.iter_mut().zip(&codex_all.recent) {
                summary.start = bounds.start;
                summary.end = now;
            }
            if let Some(summary) = &mut view.cycle {
                summary.end = now;
            }
        }
        return Ok(update);
    }
    let windows = Window::ALL.map(|w| (w.code() as usize, w.start(now)));
    let start = windows
        .iter()
        .map(|&(_, start)| start)
        .min()
        .unwrap_or(now)
        .min(codex_all.cycle.as_ref().map_or(now, |s| s.start));
    store.visit_records(start, now, |r| {
        if let Some(meta) = r.codex.as_ref() {
            metering::add_record(&mut codex_all, &r);
            if let Some(id) = account
                && meta.account.as_deref() == Some(id)
            {
                metering::add_record(&mut codex_account, &r);
            }
        } else {
            for (i, start) in windows {
                if r.ts >= start {
                    costs[i] = costs[i].saturating_add(super::add_record(&mut spends[i], &r));
                }
            }
        }
    })?;
    for (s, cost) in spends.iter_mut().zip(costs) {
        s.cost_cny = cost as f64 / 1_000_000_000_000.0;
    }
    let update = Update {
        history: health,
        spends,
        codex_all,
        codex_account,
        codex_account_id: account.map(str::to_owned),
        codex_observed_at: 0,
        codex_quota: Vec::new(),
    };
    store.snapshot.replace(Some(CachedSnapshot {
        publication,
        data_version,
        update: update.clone(),
    }));
    Ok(update)
}

fn live_snapshot(
    store: &store::Store,
    now: i64,
    cycle: u64,
    account: Option<&str>,
    health: Health,
    account_observed_at: u64,
    quota: &mut QuotaCandidates,
) -> Result<Update, String> {
    let mut update = snapshot(store, now, cycle, account, health)?;
    update.codex_observed_at = account_observed_at;
    update.codex_quota = quota.observations(store, account, crate::time::now_epoch_millis())?;
    Ok(update)
}

fn unavailable(health: Health) -> Update {
    Update {
        history: health,
        spends: Default::default(),
        codex_all: Default::default(),
        codex_account: Default::default(),
        codex_account_id: None,
        codex_observed_at: 0,
        codex_quota: Vec::new(),
    }
}

/// The previous classifier treated every oversized line as possible metering
/// evidence. Re-read those exact offsets once so a notice created by the old
/// rule does not outlive the classifier that produced it.
fn reclassify_oversized_issues(store: &store::Store) -> Result<(), String> {
    for (path, offset) in store.unresolved_issue_locations("source_parse", OVERSIZED_ISSUE)? {
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let scan = read_line_bounded(&mut BufReader::new(file), &mut Vec::new());
        if scan.is_ok_and(|scan| scan.terminated && scan.oversized && !scan.metering) {
            store.resolve_issue_at(&path, offset)?;
        }
    }
    Ok(())
}

fn read_health(
    db: &store::Store,
    roots_json: &str,
    owner: bool,
    log: &Result<PathBuf, String>,
) -> Result<Health, String> {
    let mut health = Health {
        durable: true,
        available: true,
        ..Health::default()
    };
    if !owner && db.get_meta("roots")?.as_deref() != Some(roots_json) {
        health.notice = Some("用量采集目录不一致".into());
        health.details.push("Another sidebar collects different source roots; this view does not establish coverage of your configured logs.".into());
    }
    health.importing = db.get_meta("importing")?.as_deref() == Some("1")
        || db.get_meta("inventory_complete")?.as_deref() != Some("1");
    let issues = db.unresolved_issues()?;
    let inventory_errors: Vec<String> = db
        .get_meta("inventory_errors")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if !issues.is_empty() || !inventory_errors.is_empty() {
        health.notice = Some("用量历史不完整".into());
        health.details.extend(inventory_errors.into_iter().take(10));
        health.details.extend(issues.iter().take(10).map(|i| {
            format!(
                "{}: {} ({} @ {})",
                i["category"].as_str().unwrap_or("usage"),
                i["message"].as_str().unwrap_or("source error"),
                i["path"].as_str().unwrap_or("store"),
                i["offset"]
            )
        }));
    }
    health.last_success = db.get_meta("last_success")?.and_then(|s| s.parse().ok());
    health.available = !health.importing || health.last_success.is_some();
    if !health.importing {
        let parents = db.cached_unresolved_parent_count()?;
        if parents > 0 {
            health.notice = Some("用量历史不完整".into());
            health.details.push(format!("{parents} fork replay record(s) have no available parent evidence; totals may contain duplicates."));
        }
        // An unmatched response is normally an interrupted turn whose count
        // can never arrive. It stays excluded from totals and visible in
        // `usage-history status`, but it is not an actionable failure: the
        // pairing opportunity is gone, so a persistent notice only repeats it.
    }
    if let Ok(log) = &log {
        health
            .details
            .push(format!("Diagnostics: {}", log.display()));
    }
    health
        .details
        .push("Inspect: tmux-agent-sidebar usage-history status".into());
    Ok(health)
}

fn merge_inventory(queue: &mut VecDeque<SourceFile>, files: Vec<SourceFile>) {
    let pending: std::collections::HashSet<_> = queue.iter().map(|f| f.path.clone()).collect();
    let fresh: Vec<_> = files
        .into_iter()
        .filter(|f| !pending.contains(&f.path))
        .collect();
    // Preserve pending round-robin progress. On startup an empty queue still
    // receives the inventory's newest-first ordering.
    queue.extend(fresh);
}

/// Hot files get a separate bounded budget; ordinary history keeps its round-robin turn.
fn enqueue_hot(
    queue: &mut VecDeque<SourceFile>,
    urgent: &mut VecDeque<SourceFile>,
    files: Vec<SourceFile>,
) {
    for file in files {
        if urgent.iter().any(|pending| pending.path == file.path) {
            continue;
        }
        if urgent.len() == hot::MAX_FILES {
            if !queue.iter().any(|pending| pending.path == file.path) {
                queue.push_back(file);
            }
            continue;
        }
        queue.retain(|pending| pending.path != file.path);
        urgent.push_back(file);
    }
}

#[derive(Default)]
struct DshLane {
    queue: VecDeque<SourceFile>,
    decoder: dsh_file::ActiveScan,
}

#[derive(Default)]
struct DshQueues {
    live: DshLane,
    backfill: DshLane,
}

impl DshQueues {
    fn is_empty(&self) -> bool {
        self.live.queue.is_empty() && self.backfill.queue.is_empty()
    }

    fn retain_known(&mut self, scheduler: &schedule::Scheduler) {
        for lane in [&mut self.live, &mut self.backfill] {
            if lane
                .queue
                .front()
                .is_some_and(|file| !scheduler.tracks(&file.path))
            {
                lane.decoder = dsh_file::ActiveScan::default();
            }
            lane.queue.retain(|file| scheduler.tracks(&file.path));
        }
    }

    fn enqueue(&mut self, files: Vec<SourceFile>, scheduler: &mut schedule::Scheduler, live: bool) {
        if !live {
            let pending: std::collections::HashSet<_> = self
                .live
                .queue
                .iter()
                .chain(&self.backfill.queue)
                .map(|file| &file.path)
                .collect();
            let fresh: Vec<_> = files
                .into_iter()
                .filter(|file| {
                    if self.live.decoder.holds(&file.path)
                        || self.backfill.decoder.holds(&file.path)
                    {
                        scheduler.retry(file);
                    }
                    !pending.contains(&file.path)
                })
                .collect();
            self.backfill.queue.extend(fresh);
            return;
        }
        for file in files {
            if self.live.decoder.holds(&file.path) || self.backfill.decoder.holds(&file.path) {
                // An open decoder is pinned to an earlier file size. Keep the
                // new stamp discoverable until that snapshot is done.
                scheduler.retry(&file);
                continue;
            }
            if self
                .live
                .queue
                .iter()
                .any(|existing| existing.path == file.path)
            {
                continue;
            }
            if let Some(index) = self
                .backfill
                .queue
                .iter()
                .position(|queued| queued.path == file.path)
            {
                self.backfill.queue.remove(index);
            }
            self.live.queue.push_back(file);
        }
    }

    fn scan(
        &mut self,
        db: &store::Store,
        scheduler: &mut schedule::Scheduler,
        budget: Duration,
    ) -> Result<(), String> {
        // A large frame or seeded prepass can run without a restart boundary.
        // Keep one decoder in each lane and service both on every worker pass.
        for lane in [&mut self.live, &mut self.backfill] {
            scan_dsh_queue(db, &mut lane.queue, &mut lane.decoder, scheduler, budget)?;
        }
        Ok(())
    }
}

fn scan_queue(
    db: &store::Store,
    queue: &mut VecDeque<SourceFile>,
    scheduler: &mut schedule::Scheduler,
    budget: Duration,
) -> Result<(), String> {
    let began = Instant::now();
    while let Some(file) = queue.pop_front() {
        match scan_batch(db, &file) {
            Ok(false) => queue.push_back(file),
            Ok(true) => {}
            Err(message) => {
                scheduler.retry(&file);
                db.record_issue(&store::StoreIssue {
                    category: "source_read".into(),
                    message,
                    path: Some(file.path.to_string_lossy().into_owned()),
                    offset: None,
                })?;
            }
        }
        if began.elapsed() >= budget {
            break;
        }
    }
    Ok(())
}

fn scan_dsh_queue(
    db: &store::Store,
    queue: &mut VecDeque<SourceFile>,
    active: &mut dsh_file::ActiveScan,
    scheduler: &mut schedule::Scheduler,
    budget: Duration,
) -> Result<(), String> {
    let began = Instant::now();
    while let Some(file) = queue.pop_front() {
        match dsh_file::scan_batch(db, &file.path, active) {
            Ok(false) => {
                if queue.is_empty() || !active.yield_at_checkpoint() {
                    queue.push_front(file);
                    break;
                }
                queue.push_back(file);
            }
            Ok(true) => {}
            Err(message) => {
                *active = dsh_file::ActiveScan::default();
                scheduler.retry(&file);
                db.record_issue(&store::StoreIssue {
                    category: "source_read".into(),
                    message,
                    path: Some(file.path.to_string_lossy().into_owned()),
                    offset: None,
                })?;
            }
        }
        if began.elapsed() >= budget {
            break;
        }
    }
    Ok(())
}

fn check_roots(
    db: &store::Store,
    roots: &[(Source, PathBuf)],
    errors: &mut Vec<String>,
    discovered_dsh_files: bool,
) -> Result<(), String> {
    for (source, root) in roots {
        let key = format!("root_seen:{}", root.display());
        let present = if *source == Source::Dsh {
            fs::symlink_metadata(root).is_ok_and(|m| m.is_dir())
        } else {
            root.is_dir()
        };
        if present {
            if (*source != Source::Dsh || discovered_dsh_files) && db.get_meta(&key)?.is_none() {
                db.set_meta(&key, "1")?;
            }
        } else if db.get_meta(&key)?.is_some() {
            errors.push(format!(
                "Previously imported root unavailable: {}",
                root.display()
            ));
        }
    }
    Ok(())
}

fn finish_inventory(
    db: &store::Store,
    discovered: bool,
    had_backlog: bool,
    drained: bool,
    errors: &[String],
) -> Result<(), String> {
    if (discovered || had_backlog) && drained {
        db.set_meta("importing", "0")?;
        db.set_meta("inventory_complete", "1")?;
    }
    if discovered {
        db.set_meta(
            "inventory_errors",
            &serde_json::to_string(errors).unwrap_or_default(),
        )?;
    }
    Ok(())
}

pub(super) fn run(
    tx: &Sender<Update>,
    force: &AtomicBool,
    cycle: &std::sync::Mutex<super::QuotaCycle>,
    activity: &super::activity::ActivityMailbox,
) {
    let path = database_path();
    let log = diagnostic_path();
    let mut diagnostics = diagnostics::Diagnostics::default();
    let roots = super::roots();
    let roots_json = serde_json::to_string(
        &roots
            .iter()
            .map(|(_, p)| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default();
    let codex_live_root = roots
        .iter()
        .find(|(source, path)| *source == Source::Codex && path.ends_with("sessions"))
        .map(|(_, path)| path.as_path());
    let mut store: Option<store::Store> = None;
    let mut owner = false;
    let mut warm_publish_pending = false;
    let mut queue = VecDeque::<SourceFile>::new();
    let mut urgent = VecDeque::<SourceFile>::new();
    let mut dsh_queue = DshQueues::default();
    let mut scheduler = schedule::Scheduler::default();
    let mut relay = activity_relay::Relay::default();
    let mut scan_errors = std::collections::HashMap::<Source, Vec<String>>::new();
    let mut last_publish = Instant::now() - Duration::from_secs(1);
    let mut account = None;
    let mut account_observed_at = 0;
    let mut quota_candidates = QuotaCandidates::default();
    let mut last_account_read = Instant::now() - super::REFRESH_INTERVAL;
    let mut account_refresh_pending = false;
    let mut last_owner_attempt = Instant::now() - super::REFRESH_INTERVAL;
    let mut last_hot = Instant::now() - Duration::from_secs(1);
    let mut last_quota_recovery = Instant::now();
    let mut hot_files = hot::HotFiles::default();
    let mut last_heartbeat = Instant::now() - super::REFRESH_INTERVAL;
    let mut last_cycle = 0;
    let mut last_publication_version = None;
    let mut dirty = false;
    let mut last_observations = Vec::new();
    let mut cached_health = Health::default();
    let mut reclassified = false;
    loop {
        account_refresh_pending |= force.swap(false, Ordering::Relaxed);
        let tick = Instant::now();
        let activity_changes = activity.take();
        if let Some(changes) = &activity_changes {
            scheduler.update_activity(tick, changes);
            relay.observe(changes);
        }
        let now = crate::time::now_epoch_secs();
        let mut health = cached_health.clone();
        let opened = if store.is_none()
            || (!owner && last_owner_attempt.elapsed() >= super::REFRESH_INTERVAL)
        {
            last_owner_attempt = Instant::now();
            match &path {
                Ok(path) => match store::Store::open_writer(path) {
                    Ok(db) => {
                        owner = true;
                        store = Some(db);
                        scheduler.reset_inventory();
                        warm_publish_pending = true;
                        Ok(())
                    }
                    Err(error) if error.starts_with("collector busy") => {
                        owner = false;
                        if store.is_some() {
                            // data_version is only comparable on one live connection.
                            Ok(())
                        } else {
                            match store::Store::open_reader(path) {
                                Ok(db) => {
                                    store = Some(db);
                                    warm_publish_pending = true;
                                    Ok(())
                                }
                                Err(e) => Err(e),
                            }
                        }
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e.clone()),
            }
        } else {
            Ok(())
        };
        let operation = (|| -> Result<Option<Update>, String> {
            opened?;
            if last_account_read.elapsed() >= super::REFRESH_INTERVAL || account_refresh_pending {
                account_observed_at = crate::time::now_epoch_millis();
                let next_account = super::attribution::daemon_account();
                dirty |= next_account != account;
                account = next_account;
                last_account_read = Instant::now();
                account_refresh_pending = false;
            }
            // Pair the numerator only with a boundary fetched for this account.
            // A stale/error-retained quota from the previous login stays excluded.
            let serving_cycle = cycle
                .lock()
                .ok()
                .map_or(0, |cycle| cycle.for_account(account.as_deref()));
            let db = store.as_ref().ok_or("Usage history unavailable")?;
            relay.tick(
                owner,
                path.as_deref().ok(),
                &roots_json,
                activity_changes.as_deref().unwrap_or_default(),
                tick,
                &mut scheduler,
            );
            if owner {
                db.import_attribution(now)?;
                if !reclassified {
                    reclassified = true;
                    reclassify_oversized_issues(db)?;
                }
            }
            let due: Vec<_> = scheduler
                .discoveries(tick)
                .into_iter()
                .filter(|source| owner || *source == Source::Codex)
                .collect();
            // Publish persisted windows before doing a potentially large inventory.
            if warm_publish_pending {
                last_publication_version = Some(db.publication_version()?);
                health = read_health(db, &roots_json, owner, &log)?;
                cached_health = health.clone();
                let warm = health.clone();
                if tx
                    .send(live_snapshot(
                        db,
                        now as i64,
                        serving_cycle,
                        account.as_deref(),
                        warm,
                        account_observed_at,
                        &mut quota_candidates,
                    )?)
                    .is_err()
                {
                    return Err("usage receiver closed".into());
                }
                last_publish = Instant::now();
                last_cycle = serving_cycle;
                warm_publish_pending = false;
                dirty = db.has_events_at(now as i64)?;
            }
            let discovered = !due.is_empty();
            for source in due {
                let roots: Vec<_> = roots
                    .iter()
                    .filter(|entry| entry.0 == source)
                    .cloned()
                    .collect();
                let (files, mut errors) = if source == Source::Dsh {
                    dsh_inventory::inventory(&roots)
                } else {
                    inventory(&roots)
                };
                if source == Source::Codex {
                    hot_files.discover(files.iter().map(|(file, _)| file), now);
                }
                if owner {
                    check_roots(db, &roots, &mut errors, !files.is_empty())?;
                }
                let (watched, files): (Vec<_>, Vec<_>) = scheduler
                    .observe(source, tick, files)
                    .into_iter()
                    .partition(|file| scheduler.watches(file, tick));
                if source == Source::Codex {
                    hot_files.mark_changed(&watched, true);
                    hot_files.mark_changed(&files, false);
                }
                if owner {
                    if source == Source::Dsh {
                        dsh_queue.retain_known(&scheduler);
                        dsh_queue.enqueue(watched, &mut scheduler, true);
                        dsh_queue.enqueue(files, &mut scheduler, false);
                    } else {
                        queue.retain(|file| file.source != source || scheduler.tracks(&file.path));
                        urgent.retain(|file| file.source != source || scheduler.tracks(&file.path));
                        enqueue_hot(&mut queue, &mut urgent, watched);
                        let files = files
                            .into_iter()
                            .filter(|file| !urgent.iter().any(|pending| pending.path == file.path))
                            .collect();
                        merge_inventory(&mut queue, files);
                    }
                    scan_errors.insert(source, errors);
                }
            }
            let changed = scheduler.probe(tick);
            hot_files.mark_changed(&changed, true);
            if owner {
                let (dsh, regular) = changed
                    .into_iter()
                    .partition(|file| file.source == Source::Dsh);
                enqueue_hot(&mut queue, &mut urgent, regular);
                dsh_queue.enqueue(dsh, &mut scheduler, true);
            }
            if last_hot.elapsed() >= Duration::from_secs(1) {
                if last_quota_recovery.elapsed() >= super::REFRESH_INTERVAL {
                    hot_files.recover(codex_live_root, now);
                    last_quota_recovery = Instant::now();
                }
                let files = hot_files.poll(&mut quota_candidates);
                if owner {
                    enqueue_hot(&mut queue, &mut urgent, files);
                }
                last_hot = Instant::now();
            }
            if owner {
                if last_heartbeat.elapsed() >= super::REFRESH_INTERVAL {
                    db.set_meta("heartbeat", &now.to_string())?;
                    last_heartbeat = Instant::now();
                }
                let had_backlog = !queue.is_empty() || !urgent.is_empty() || !dsh_queue.is_empty();
                if discovered {
                    db.set_meta("roots", &roots_json)?;
                    if had_backlog {
                        db.set_meta("importing", "1")?;
                    }
                }
                // Each pass guarantees ordinary backlog service even if hot files
                // keep growing. A batch may use up to its existing 100ms limit.
                scan_queue(db, &mut urgent, &mut scheduler, Duration::from_millis(100))?;
                scan_queue(db, &mut queue, &mut scheduler, Duration::from_millis(200))?;
                dsh_queue.scan(db, &mut scheduler, Duration::from_millis(100))?;
                let errors = if discovered {
                    let mut errors: Vec<_> = scan_errors.values().flatten().cloned().collect();
                    errors.sort_unstable();
                    errors
                } else {
                    Vec::new()
                };
                finish_inventory(
                    db,
                    discovered,
                    had_backlog,
                    queue.is_empty() && urgent.is_empty() && dsh_queue.is_empty(),
                    &errors,
                )?;
            }
            let observations = quota_candidates.observations(
                db,
                account.as_deref(),
                crate::time::now_epoch_millis(),
            )?;
            let version = db.publication_version()?;
            dirty |= last_publication_version != Some(version)
                || observations != last_observations
                || serving_cycle != last_cycle;
            last_publication_version = Some(version);
            last_observations = observations;
            let cadence_due = last_publish.elapsed() >= super::REFRESH_INTERVAL;
            let live_due = last_publish.elapsed() >= Duration::from_secs(1) && dirty;
            if cadence_due || live_due {
                health = read_health(db, &roots_json, owner, &log)?;
                cached_health = health.clone();
                let observed_at = crate::time::now_epoch_secs() as i64;
                // A turn committed in this second is just outside [start, end).
                // Keep one publication pending so it appears on the next tick.
                dirty = db.has_events_at(observed_at)?;
                last_cycle = serving_cycle;
                Ok(Some(live_snapshot(
                    db,
                    observed_at,
                    serving_cycle,
                    account.as_deref(),
                    health.clone(),
                    account_observed_at,
                    &mut quota_candidates,
                )?))
            } else {
                Ok(None)
            }
        })();
        let mut update = match operation {
            Ok(update) => update,
            Err(error) => {
                if error == "usage receiver closed" {
                    return;
                }
                health.available = false;
                health.durable = false;
                health.notice = Some("用量历史保存失败".into());
                health.details = vec![
                    error,
                    "History has been preserved. Inspect: tmux-agent-sidebar usage-history status"
                        .into(),
                ];
                // Keep the last usable UI snapshot; never replace it with zeros.
                store = None;
                owner = false;
                relay.disconnect();
                queue.clear();
                urgent.clear();
                dsh_queue = DshQueues::default();
                Some(unavailable(health.clone()))
            }
        };
        if let Some(ref mut update) = update {
            if let Ok(log) = &log {
                if let Err(error) = diagnostics.transition(
                    log,
                    update.history.notice.as_deref(),
                    &update.history.details,
                ) {
                    update
                        .history
                        .notice
                        .get_or_insert_with(|| "用量诊断日志写入失败".into());
                    update.history.details.push(error.clone());
                }
            } else if let Err(error) = &log {
                update
                    .history
                    .notice
                    .get_or_insert_with(|| "用量诊断日志不可用".into());
                update.history.details.push(error.clone());
            }
        }
        if let Some(update) = update {
            if tx.send(update).is_err() {
                return;
            }
            last_publish = Instant::now();
        }
        if (queue.is_empty() && urgent.is_empty() && dsh_queue.is_empty())
            || store.is_none()
            || !owner
        {
            super::sleep_until_due(Duration::from_secs(1), force);
        } else {
            std::thread::yield_now();
        }
    }
}

/// Maintenance is explicit; ordinary status/backup/export never starts a collector.
pub fn command(args: &[String]) -> Result<String, String> {
    let path = database_path()?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["weekly-data", since] => {
            let start = since.parse::<i64>()
                .ok()
                .filter(|s| *s >= 0)
                .ok_or("expected Unix start seconds")?;
            store::Store::open_reader(&path)?.weekly_data(start)
        }
        ["status"] => {
            if !path.exists() {
                return Ok(serde_json::json!({
                    "database": path,
                    "state": "not initialized",
                    "note": "Collection runs only while an enabled sidebar is running."
                }).to_string());
            }
            let db = store::Store::open_reader(&path)?;
            serde_json::to_string_pretty(&db.status()?).map_err(|e| e.to_string())
        }
        ["backup", destination] => {
            let db = store::Store::open_reader(&path)?;
            db.backup(Path::new(destination))?;
            Ok(format!("Usage history backup created: {destination}"))
        }
        ["export", destination] => {
            let db = store::Store::open_reader(&path)?;
            db.export(Path::new(destination))?;
            Ok(format!("Usage history evidence exported: {destination}"))
        }
        ["purge", "--all", "--confirm"] => {
            if !path.exists() {
                return Err("Usage history has not been initialized; nothing to purge".into());
            }
            let mut db = store::Store::open_writer(&path)?;
            let backup = db.purge()?;
            Ok(format!(
                "Usage history cleared. Backup: {}\nExisting source logs will be imported again when collection resumes.",
                backup.display()
            ))
        }
        _ => Err("usage: tmux-agent-sidebar usage-history status | weekly-data <unix-start> | backup <new-path> | export <new-path> | purge --all --confirm (stop collectors first)".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn passive_quota_waits_for_attribution_retains_idle_values_and_revokes_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let session = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
        let candidate = evidence::QuotaCandidate {
            session: session.into(),
            turn: "turn-a".into(),
            observed_at: 1_000_000,
            windows: vec![crate::quota::QuotaWindow {
                label: "wk".into(),
                remaining_percent: 80,
                resets_at: Some(2_000),
            }],
        };
        let mut cache = QuotaCandidates::default();
        cache.accept(vec![candidate.clone()], 1_000_001);
        assert!(
            cache
                .observations(&db, Some("account-a"), 1_000_002)
                .unwrap()
                .is_empty()
        );
        let key = format!("codex_turn:{}", serde_json::json!([session, "turn-a"]));
        let observation = crate::usage::attribution::Observation {
            session: session.into(),
            turn: "turn-a".into(),
            observed_at: 1000,
            runtime: "daemon".into(),
            account: Some("account-a".into()),
        };
        db.set_meta(&key, &serde_json::to_string(&observation).unwrap())
            .unwrap();
        let first = cache
            .observations(&db, Some("account-a"), 1_000_003)
            .unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].account, "account-a");
        assert_eq!(first[0].observed_at, 1_000_000);
        let retained = cache
            .observations(&db, Some("account-a"), 2_000_000)
            .unwrap();
        assert_eq!(retained, first);
        assert_eq!(cache.observations(&db, None, 2_000_001).unwrap(), first);
        assert_eq!(
            cache
                .observations(&db, Some("account-a"), 2_000_002)
                .unwrap(),
            first
        );
        let mut conflict = observation;
        conflict.runtime = "conflict".into();
        conflict.account = None;
        db.set_meta(&key, &serde_json::to_string(&conflict).unwrap())
            .unwrap();
        assert!(cache.observations(&db, None, 2_000_003).unwrap().is_empty());
        assert!(cache.retained.is_empty());
        assert!(
            cache
                .observations(&db, Some("account-a"), 2_000_004)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn passive_quota_equal_timestamp_disagreement_waits_for_newer_observation() {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let session = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
        let candidate = evidence::QuotaCandidate {
            session: session.into(),
            turn: "a".into(),
            observed_at: 1_000_000,
            windows: vec![crate::quota::QuotaWindow {
                label: "wk".into(),
                remaining_percent: 80,
                resets_at: None,
            }],
        };
        for turn in ["a", "b"] {
            let key = format!("codex_turn:{}", serde_json::json!([session, turn]));
            db.set_meta(
                &key,
                &serde_json::to_string(&crate::usage::attribution::Observation {
                    session: session.into(),
                    turn: turn.into(),
                    observed_at: 1000,
                    runtime: "daemon".into(),
                    account: Some("account".into()),
                })
                .unwrap(),
            )
            .unwrap();
        }
        let mut cache = QuotaCandidates::default();
        cache.accept(vec![candidate.clone()], 1_000_001);
        assert!(cache.observations(&db, None, 1_000_001).unwrap().is_empty());
        assert!(cache.retained.is_empty());
        assert_eq!(
            cache
                .observations(&db, Some("account"), 1_000_001)
                .unwrap()
                .len(),
            1
        );
        let mut other = candidate.clone();
        other.turn = "b".into();
        other.windows[0].remaining_percent = 70;
        cache.accept(vec![other.clone()], 1_000_002);
        assert!(
            cache
                .observations(&db, Some("account"), 1_000_002)
                .unwrap()
                .is_empty()
        );
        other.observed_at += 1;
        cache.accept(vec![other], 1_000_003);
        let recovered = cache.observations(&db, Some("account"), 1_000_003).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].windows[0].remaining_percent, 70);
        assert_eq!(recovered[0].observed_at, 1_000_001);
    }

    #[test]
    fn passive_quota_rejects_old_future_and_unmatched_accounts_and_bounds_pending() {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let candidate = evidence::QuotaCandidate {
            session: "01a12ada-edfc-75a3-a451-d6312dd93d6d".into(),
            turn: "a".into(),
            observed_at: 1,
            windows: vec![crate::quota::QuotaWindow {
                label: "5h".into(),
                remaining_percent: 80,
                resets_at: None,
            }],
        };
        let mut cache = QuotaCandidates::default();
        cache.accept(vec![candidate.clone()], QUOTA_CANDIDATE_TTL_MS + 2);
        assert!(cache.pending.is_empty());
        cache.accept(
            vec![evidence::QuotaCandidate {
                observed_at: 2_000_000,
                ..candidate.clone()
            }],
            1_000_000,
        );
        assert!(cache.pending.is_empty());
        cache.accept(
            (0..300)
                .map(|i| evidence::QuotaCandidate {
                    turn: i.to_string(),
                    observed_at: 1_000_000 + i,
                    ..candidate.clone()
                })
                .collect(),
            1_000_300,
        );
        assert_eq!(cache.pending.len(), MAX_QUOTA_CANDIDATES);
        assert!(cache.observations(&db, None, 1_000_301).unwrap().is_empty());
        let key = format!(
            "codex_turn:{}",
            serde_json::json!([candidate.session, "299"])
        );
        db.set_meta(
            &key,
            &serde_json::to_string(&crate::usage::attribution::Observation {
                session: candidate.session,
                turn: "299".into(),
                observed_at: 1000,
                runtime: "daemon".into(),
                account: Some("other".into()),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(
            cache
                .observations(&db, Some("current"), 1_000_302)
                .unwrap()
                .is_empty()
        );
    }

    fn setup() -> (tempfile::TempDir, store::Store, SourceFile) {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("data/usage.sqlite3")).unwrap();
        let path = temp.path().join("session.jsonl");
        fs::write(&path,concat!("{\"type\":\"session_meta\",\"payload\":{\"id\":\"s\"}}\n","{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6.1-sol\",\"turn_id\":\"t\"}}\n")).unwrap();
        (
            temp,
            db,
            SourceFile {
                source: Source::Codex,
                path,
                modified: 0,
            },
        )
    }
    fn event(total: u64) -> String {
        format!(
            "{{\"timestamp\":\"2026-10-26T01:00:00.123Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"last_token_usage\":{{\"input_tokens\":100,\"cached_input_tokens\":60,\"output_tokens\":10}},\"total_token_usage\":{{\"input_tokens\":{total},\"output_tokens\":10,\"total_tokens\":{}}}}}}}}}\n",
            total + 10
        )
    }
    fn append(path: &Path, text: &str) {
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    #[test]
    fn durable_import_restarts_resumes_partial_tail_and_survives_deleted_source() {
        let (temp, db, file) = setup();
        let value = event(100);
        let cut = value.len() / 2;
        append(&file.path, &value[..cut]);
        assert!(scan_batch(&db, &file).unwrap());
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 0);
        let path = temp.path().join("data/usage.sqlite3");
        drop(db);
        append(&file.path, &value[cut..]);
        let db = store::Store::open_writer(&path).unwrap();
        assert!(scan_batch(&db, &file).unwrap());
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 1);
        assert!(scan_batch(&db, &file).unwrap());
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 1);
        fs::remove_file(&file.path).unwrap();
        drop(db);
        assert_eq!(
            store::Store::open_reader(&path)
                .unwrap()
                .records(0, i64::MAX)
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn all_history_inventory_ignores_old_mtime_and_skips_symlinks() {
        let (temp, _, file) = setup();
        File::open(&file.path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let link = temp.path().join("copy.jsonl");
        std::os::unix::fs::symlink(&file.path, link).unwrap();
        let (files, errors) = inventory(&[(Source::Codex, temp.path().to_path_buf())]);
        assert!(errors.is_empty());
        assert_eq!(files.len(), 1);
    }
    #[test]
    fn bounded_reader_consumes_oversize_without_retaining_tail() {
        let mut bytes = vec![b'x'; MAX_LINE + 100];
        bytes.extend_from_slice(b"\n{}\n");
        let mut reader = BufReader::new(bytes.as_slice());
        let mut line = Vec::new();
        let scan = read_line_bounded(&mut reader, &mut line).unwrap();
        assert_eq!(scan.consumed, MAX_LINE as u64 + 101);
        assert!(scan.terminated && scan.oversized && !scan.metering);
        assert!(line.len() <= MAX_LINE);
        let scan = read_line_bounded(&mut reader, &mut line).unwrap();
        assert_eq!(
            (
                scan.consumed,
                scan.terminated,
                scan.oversized,
                scan.metering
            ),
            (3, true, false, false)
        );
        assert_eq!(line, b"{}\n");
    }
    #[test]
    fn bounded_reader_detects_metering_markers_across_read_boundaries() {
        let mut bytes = vec![b'x'; MAX_LINE];
        bytes.extend_from_slice(b"\"cached_inp");
        bytes.extend_from_slice(b"ut_tokens\":1}\n");
        // Small reads force the marker to span buffer boundaries.
        let mut reader = BufReader::with_capacity(8, bytes.as_slice());
        let scan = read_line_bounded(&mut reader, &mut Vec::new()).unwrap();
        assert!(scan.terminated && scan.oversized && scan.metering);
    }
    #[test]
    fn rewritten_truncated_and_replaced_sources_restart_without_erasing_history() {
        let (temp, db, file) = setup();
        let header = fs::read_to_string(&file.path).unwrap();
        append(&file.path, &event(100));
        while !scan_batch(&db, &file).unwrap() {}
        let initial = db.checkpoint(&file.path).unwrap().unwrap();
        fs::write(&file.path, format!("{header}{}", event(200))).unwrap();
        File::open(&file.path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        while !scan_batch(&db, &file).unwrap() {}
        let rewritten = db.checkpoint(&file.path).unwrap().unwrap();
        assert_eq!(rewritten.generation, initial.generation + 1);
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 1);
        assert!(
            db.unresolved_issues()
                .unwrap()
                .iter()
                .any(|i| i["category"] == "source_revision")
        );

        fs::write(&file.path, &header).unwrap();
        while !scan_batch(&db, &file).unwrap() {}
        let truncated = db.checkpoint(&file.path).unwrap().unwrap();
        assert_eq!(truncated.generation, rewritten.generation + 1);
        assert_eq!(truncated.offset, header.len() as u64);
        append(&file.path, &event(100));
        while !scan_batch(&db, &file).unwrap() {}
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 1);

        let replacement = temp.path().join("replacement.jsonl");
        fs::write(
            &replacement,
            format!("{}{}", header.replace("\"s\"", "\"q\""), event(100)),
        )
        .unwrap();
        fs::rename(replacement, &file.path).unwrap();
        while !scan_batch(&db, &file).unwrap() {}
        let replaced = db.checkpoint(&file.path).unwrap().unwrap();
        assert_eq!(replaced.generation, truncated.generation + 1);
        assert_ne!(replaced.stamp.1, truncated.stamp.1);
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 2);
    }

    #[test]
    fn oversized_source_line_is_persistently_visible_until_source_is_repaired() {
        let (_temp, db, file) = setup();
        let header = fs::read_to_string(&file.path).unwrap();
        append(
            &file.path,
            &format!("{}\"input_tokens\":1", "x".repeat(MAX_LINE)),
        );
        append(&file.path, "\n");
        while !scan_batch(&db, &file).unwrap() {}
        db.set_meta("inventory_complete", "1").unwrap();
        let log = Ok(PathBuf::from("/tmp/log"));
        assert_eq!(db.issue_count().unwrap(), 1);
        assert!(read_health(&db, "[]", true, &log).unwrap().notice.is_some());
        assert!(scan_batch(&db, &file).unwrap());
        assert_eq!(db.issue_count().unwrap(), 1);
        fs::write(&file.path, header).unwrap();
        while !scan_batch(&db, &file).unwrap() {}
        assert_eq!(db.issue_count().unwrap(), 0);
        assert!(read_health(&db, "[]", true, &log).unwrap().notice.is_none());
    }
    #[test]
    fn oversized_image_line_is_skipped_without_incomplete_coverage() {
        let (_temp, db, file) = setup();
        append(
            &file.path,
            &format!(
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"custom_tool_call_output\",\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{}\"}}]}}}}\n",
                "A".repeat(MAX_LINE)
            ),
        );
        append(&file.path, &event(100));
        while !scan_batch(&db, &file).unwrap() {}
        db.set_meta("inventory_complete", "1").unwrap();
        assert_eq!(db.issue_count().unwrap(), 0);
        assert!(
            read_health(&db, "[]", true, &Ok(PathBuf::from("/tmp/log")))
                .unwrap()
                .notice
                .is_none()
        );
        assert_eq!(db.records(0, i64::MAX).unwrap().len(), 1);
    }
    #[test]
    fn reclassification_clears_only_non_metering_oversized_issues() {
        let (temp, db, _file) = setup();
        let issue = |path: &Path, offset: u64| store::StoreIssue {
            category: "source_parse".into(),
            message: OVERSIZED_ISSUE.into(),
            path: Some(path.to_string_lossy().into_owned()),
            offset: Some(offset),
        };
        let prefix = "{\"kind\":\"header\"}\n";
        let image = temp.path().join("image.jsonl");
        fs::write(
            &image,
            format!("{prefix}{{\"data\":\"{}\"}}\n", "A".repeat(MAX_LINE)),
        )
        .unwrap();
        db.record_issue(&issue(&image, prefix.len() as u64))
            .unwrap();
        let metering = temp.path().join("metering.jsonl");
        fs::write(
            &metering,
            format!(
                "{prefix}{{\"input_tokens\":1,\"data\":\"{}\"}}\n",
                "A".repeat(MAX_LINE)
            ),
        )
        .unwrap();
        db.record_issue(&issue(&metering, prefix.len() as u64))
            .unwrap();
        assert_eq!(db.issue_count().unwrap(), 2);
        reclassify_oversized_issues(&db).unwrap();
        assert_eq!(db.issue_count().unwrap(), 1);
        let issues = db.unresolved_issues().unwrap();
        assert_eq!(issues[0]["path"], serde_json::json!(metering));
    }

    #[test]
    fn unavailable_history_keeps_last_snapshot_and_does_not_create_zero() {
        let mut state = super::super::UsageState::default();
        let health = Health {
            available: false,
            notice: Some("failure".into()),
            ..Health::default()
        };
        state.apply(unavailable(health.clone()));
        assert!(!state.received);
        state.apply(Update {
            history: Health::default(),
            spends: std::array::from_fn(|_| super::super::Spend {
                cost_cny: 42.0,
                ..Default::default()
            }),
            codex_all: Default::default(),
            codex_account: Default::default(),
            codex_account_id: None,
            codex_observed_at: 0,
            codex_quota: Vec::new(),
        });
        state.apply(unavailable(health));
        assert_eq!(state.snapshot.unwrap().cost_cny, 42.0);
        assert!(state.history.notice.is_some());
    }
    #[test]
    fn persisted_query_reprices_without_source_files() {
        let (_temp, db, file) = setup();
        append(&file.path, &event(100));
        scan_batch(&db, &file).unwrap();
        fs::remove_file(&file.path).unwrap();
        let now = super::super::parse_timestamp("2026-10-26T02:00:00Z").unwrap();
        let update = snapshot(&db, now, 0, None, Health::default()).unwrap();
        assert_eq!(update.codex_all.recent[0].total.tokens.total(), 110);
        assert!(update.codex_all.recent[0].total.cost > 0);
    }

    #[test]
    fn current_second_schedules_another_publication_and_preserves_window_bounds() {
        let (temp, db, codex) = setup();
        append(&codex.path, &event(100));
        assert!(scan_batch(&db, &codex).unwrap());
        let claude = SourceFile {
            source: Source::Claude,
            path: temp.path().join("claude.jsonl"),
            modified: 0,
        };
        fs::write(
            &claude.path,
            concat!(
                "{\"timestamp\":\"2026-10-26T01:00:00.999Z\",\"sessionId\":\"s\",\"message\":{\"id\":\"now\",\"model\":\"deepseek-flash\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n",
                "{\"timestamp\":\"2026-10-26T01:00:01.000Z\",\"sessionId\":\"s\",\"message\":{\"id\":\"future\",\"model\":\"deepseek-flash\",\"usage\":{\"input_tokens\":20,\"output_tokens\":2}}}\n"
            ),
        )
        .unwrap();
        assert!(scan_batch(&db, &claude).unwrap());
        let now = super::super::parse_timestamp("2026-10-26T01:00:00Z").unwrap();
        assert!(db.has_events_at(now).unwrap());
        let first = snapshot(&db, now, 0, None, Health::default()).unwrap();
        assert_eq!(
            first.spends[Window::Last24Hours.code() as usize].total_tokens(),
            0
        );
        assert_eq!(first.codex_all.recent[0].total.tokens.total(), 0);
        let update = snapshot(&db, now + 1, 0, None, Health::default()).unwrap();
        assert!(db.has_events_at(now + 1).unwrap());
        assert!(!db.has_events_at(now + 2).unwrap());
        assert_eq!(
            update.spends[Window::Last24Hours.code() as usize].total_tokens(),
            11
        );
        assert_eq!(
            update.codex_all.recent[metering::Recent::Day.index()]
                .total
                .tokens
                .total(),
            110
        );
    }
    #[test]
    fn account_scope_splits_records_by_creator_account() {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("data/usage.sqlite3")).unwrap();
        let now = super::super::parse_timestamp("2026-10-26T02:00:00Z").unwrap();
        for (name, account, total) in [("a", "acct-a", 100), ("b", "acct-b", 300)] {
            let path = temp.path().join(format!("{name}.jsonl"));
            fs::write(
                &path,
                format!(
                    "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{name}\",\"creator_account_id\":\"{account}\"}}}}\n\
                     {{\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-6.1-sol\",\"turn_id\":\"{name}-t\"}}}}\n{}",
                    event(total)
                ),
            )
            .unwrap();
            let source = SourceFile {
                source: Source::Codex,
                path,
                modified: 0,
            };
            assert!(scan_batch(&db, &source).unwrap());
        }
        // An unattributed record belongs to the all-accounts row only.
        let path = temp.path().join("c.jsonl");
        fs::write(
            &path,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"c\"}}}}\n\
                 {{\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-6.1-sol\",\"turn_id\":\"c-t\"}}}}\n{}",
                event(500)
            ),
        )
        .unwrap();
        let source = SourceFile {
            source: Source::Codex,
            path,
            modified: 0,
        };
        assert!(scan_batch(&db, &source).unwrap());
        let update = snapshot(&db, now, 0, Some("acct-a"), Health::default()).unwrap();
        assert_eq!(update.codex_all.recent[0].total.tokens.total(), 330);
        assert_eq!(update.codex_account.recent[0].total.tokens.total(), 110);
        let update = snapshot(&db, now, 0, None, Health::default()).unwrap();
        assert_eq!(update.codex_all.recent[0].total.tokens.total(), 330);
        assert_eq!(update.codex_account.recent[0].total.tokens.total(), 0);
    }

    #[test]
    fn unchanged_source_resolves_transient_read_issue() {
        let (_temp, db, file) = setup();
        append(&file.path, &event(100));
        scan_batch(&db, &file).unwrap();
        db.record_issue(&store::StoreIssue {
            category: "source_read".into(),
            message: "temporarily unreadable".into(),
            path: Some(file.path.to_string_lossy().into_owned()),
            offset: None,
        })
        .unwrap();
        assert_eq!(db.issue_count().unwrap(), 1);
        scan_batch(&db, &file).unwrap();
        assert_eq!(db.issue_count().unwrap(), 0);
    }
    #[test]
    fn warm_health_preserves_errors_and_does_not_confuse_owner_with_importing() {
        let (_temp, db, _file) = setup();
        db.set_meta("inventory_complete", "1").unwrap();
        db.record_issue(&store::StoreIssue {
            category: "disk".into(),
            message: "failure".into(),
            path: None,
            offset: None,
        })
        .unwrap();
        let health = read_health(&db, "[]", true, &Ok(PathBuf::from("/tmp/log"))).unwrap();
        assert!(health.notice.is_some());
        assert!(!health.importing);
    }
    #[test]
    fn empty_inventory_completes_history() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("empty");
        fs::create_dir(&root).unwrap();
        let db = store::Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let (files, errors) = inventory(&[(Source::Codex, root)]);
        assert!(files.is_empty());
        assert!(errors.is_empty());
        db.set_meta("importing", "1").unwrap();
        finish_inventory(&db, true, false, true, &errors).unwrap();
        let health = read_health(&db, "[]", true, &Ok(temp.path().join("log"))).unwrap();
        assert!(!health.importing);
        assert!(health.available);
        assert_eq!(
            db.get_meta("inventory_complete").unwrap().as_deref(),
            Some("1")
        );
    }

    #[test]
    fn empty_inventory_preserves_discovery_errors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("not-a-directory");
        fs::write(&root, "").unwrap();
        let db = store::Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let (files, errors) = inventory(&[(Source::Codex, root)]);
        assert!(files.is_empty());
        assert_eq!(errors.len(), 1);
        db.set_meta("importing", "1").unwrap();
        finish_inventory(&db, true, false, true, &errors).unwrap();
        let stored: Vec<String> =
            serde_json::from_str(&db.get_meta("inventory_errors").unwrap().unwrap_or_default())
                .unwrap();
        assert_eq!(stored, errors);
        let health = read_health(&db, "[]", true, &Ok(temp.path().join("log"))).unwrap();
        assert!(!health.importing);
        assert!(health.notice.is_some());
    }

    #[test]
    fn idle_inventory_does_not_write_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.sqlite3");
        let db = store::Store::open_writer(&path).unwrap();
        finish_inventory(&db, true, false, true, &[]).unwrap();
        let reader = store::Store::open_reader(&path).unwrap();
        let version = reader.data_version().unwrap();
        finish_inventory(&db, false, false, true, &[]).unwrap();
        assert_eq!(reader.data_version().unwrap(), version);
    }

    #[test]
    fn inventory_preserves_pending_backfill_order() {
        let file = |path: &str| SourceFile {
            source: Source::Codex,
            path: path.into(),
            modified: 0,
        };
        let mut queue = VecDeque::from([file("old")]);
        merge_inventory(&mut queue, vec![file("active"), file("old")]);
        assert_eq!(
            queue
                .iter()
                .map(|f| f.path.to_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["old", "active"]
        );
    }
    #[test]
    fn uninitialized_store_does_not_publish_complete_zero_usage() {
        let (_temp, db, _file) = setup();
        let health = read_health(&db, "[]", true, &Ok(PathBuf::from("/tmp/log"))).unwrap();
        assert!(health.importing);
        assert!(!health.available);
    }
}

#[cfg(test)]
mod dsh_integration_tests;

#[cfg(test)]
mod benchmarks {
    use super::*;
    pub(super) fn peak_rss_bytes() -> u64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
            return 0;
        }
        let rss = unsafe { usage.assume_init() }.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            rss
        } else {
            rss.saturating_mul(1024)
        }
    }
    #[test]
    #[ignore = "explicit synthetic scale benchmark; creates only a temporary store"]
    fn synthetic_history_scale_benchmark() {
        let n: usize = std::env::var("TAS_USAGE_BENCH_EVENTS")
            .expect("explicit size required")
            .parse()
            .unwrap();
        assert!(n <= 1_500_000);
        let baseline_rss = peak_rss_bytes();
        let temp = tempfile::tempdir().unwrap();
        let dbpath = temp.path().join("data/usage.sqlite3");
        let db = store::Store::open_writer(&dbpath).unwrap();
        let source = Path::new("/synthetic/usage.jsonl");
        let now = crate::time::now_epoch_secs();
        let mut cp = store::FileCheckpoint {
            stamp: (1, 1, 0, 0, 0),
            generation: 0,
            offset: 0,
            context: "{}".into(),
            prefix_len: 0,
            prefix_hash: 0,
            boundary_hash: 0,
            extractor_version: EXTRACTOR_VERSION,
            codex_start: None,
        };
        let mut ctx = evidence::Context::default();
        for line in [
            r#"{"type":"session_meta","payload":{"id":"synthetic-session","cwd":"/synthetic/project"}}"#,
            r#"{"type":"turn_context","payload":{"model":"gpt-6.1-sol","turn_id":"synthetic-turn"}}"#,
        ] {
            evidence::parse_line(Source::Codex, line, source, 0, &mut ctx).unwrap();
        }
        let ts = metering::format_time(now as i64 - 60).replace(' ', "T") + ":00Z";
        let import_start = Instant::now();
        for start in (0..n).step_by(1000) {
            let mut records = Vec::new();
            for i in start..(start + 1000).min(n) {
                let line=serde_json::json!({"timestamp":ts,"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10},"total_token_usage":{"input_tokens":(i+1)*100,"cached_input_tokens":(i+1)*60,"output_tokens":(i+1)*10,"total_tokens":(i+1)*110}}}}).to_string();
                records.extend(
                    evidence::parse_line(Source::Codex, &line, source, i as u64, &mut ctx).unwrap(),
                );
            }
            let expected = if start == 0 {
                None
            } else {
                Some((0, cp.offset))
            };
            cp.offset = (start + records.len()) as u64;
            db.apply_batch(source, expected, &records, &cp, &[])
                .unwrap();
        }
        let import_ms = import_start.elapsed().as_millis();
        let mut times = Vec::new();
        for _ in 0..20 {
            let t = Instant::now();
            let update = snapshot(&db, now as i64, 0, None, Health::default()).unwrap();
            assert_eq!(
                update.codex_all.recent[0].total.tokens.total(),
                n as u64 * 110
            );
            times.push(t.elapsed().as_micros());
        }
        times.sort();
        println!(
            "{}",
            serde_json::json!({"synthetic_events":n,"import_ms":import_ms,"query_p50_us":times[10],"query_p95_us":times[19],"peak_rss_bytes":peak_rss_bytes(),"additional_peak_rss_bytes":peak_rss_bytes().saturating_sub(baseline_rss),"db_bytes":fs::metadata(dbpath).unwrap().len()})
        );
    }
    /// Explicit opt-in, read-only source benchmark. The derived store is private
    /// and ephemeral. Only aggregate measurements are printed.
    #[test]
    #[ignore = "requires explicit TAS_USAGE_BENCH_ROOTS JSON paths; source-read only"]
    fn live_history_import_benchmark() {
        let raw = std::env::var("TAS_USAGE_BENCH_ROOTS").expect("explicit source roots required");
        let paths: Vec<(String, PathBuf)> = serde_json::from_str(&raw).unwrap();
        let roots: Vec<_> = paths
            .into_iter()
            .map(|(s, p)| {
                (
                    if s == "codex" {
                        Source::Codex
                    } else {
                        assert_eq!(s, "claude");
                        Source::Claude
                    },
                    p,
                )
            })
            .collect();
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("data/usage.sqlite3");
        let db = store::Store::open_writer(&db_path).unwrap();
        let baseline_rss = peak_rss_bytes();
        let started = Instant::now();
        let (files, errors) = inventory(&roots);
        assert!(errors.is_empty());
        let n = files.len();
        let source_bytes: u64 = files.iter().map(|(_, stamp)| stamp.4).sum();
        for (file, _) in &files {
            while !scan_batch(&db, file).unwrap() {}
        }
        let import_ms = started.elapsed().as_millis();
        let now = crate::time::now_epoch_secs() as i64;
        let mut queries = Vec::new();
        for _ in 0..20 {
            let t = Instant::now();
            let _ = snapshot(&db, now, 0, None, Health::default()).unwrap();
            queries.push(t.elapsed().as_micros());
        }
        let first_query_us = queries[0];
        queries.sort();
        db.set_meta("inventory_complete", "1").unwrap();
        let health_started = Instant::now();
        let _health =
            read_health(&db, "[]", true, &Ok(temp.path().join("diagnostic.log"))).unwrap();
        let health_us = health_started.elapsed().as_micros();
        let idle = Instant::now();
        for (f, _) in &files {
            assert!(scan_batch(&db, f).unwrap());
        }
        let idle_ms = idle.elapsed().as_millis();
        let status = db.status().unwrap();
        println!(
            "{}",
            serde_json::json!({"files":n,"source_bytes":source_bytes,"import_ms":import_ms,"idle_scan_ms":idle_ms,"first_query_us":first_query_us,"health_us":health_us,"query_p50_us":queries[10],"query_p95_us":queries[18],"query_max_us":queries[19],"events":status["events"],"observations":status["observations"],"storage":status["storage"],"pending_response_count":status["pending_response_count"],"unresolved_parent_count":status["unresolved_parent_count"],"issues":db.issue_count().unwrap(),"db_bytes":fs::metadata(&db_path).unwrap().len(),"wal_bytes":fs::metadata(db_path.with_extension("sqlite3-wal")).map(|m|m.len()).unwrap_or(0),"sqlite":rusqlite::version(),"peak_rss_bytes":peak_rss_bytes(),"additional_peak_rss_bytes":peak_rss_bytes().saturating_sub(baseline_rss)})
        );
    }
}

#[cfg(test)]
mod property_oversized_evidence {
    use super::*;

    #[test]
    fn only_lost_metering_evidence_opens_a_coverage_gap() {
        let temp = tempfile::tempdir().unwrap();
        let db = store::Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut issues = 0;
        for key in ["image", "usage"] {
            // Move the key from inside the retained prefix through the read
            // boundary and into the discarded tail. Include an exact-fit control.
            let prefix = r#"{"data":""#;
            let suffix = format!("\",\"{key}\":{{}}}}\n");
            for len in [MAX_LINE, MAX_LINE + 1, MAX_LINE + 8, MAX_LINE + 20] {
                let file = SourceFile {
                    source: Source::Codex,
                    path: temp.path().join(format!("{key}-{len}.jsonl")),
                    modified: 0,
                };
                let data = "A".repeat(len - prefix.len() - suffix.len());
                fs::write(&file.path, format!("{prefix}{data}{suffix}")).unwrap();
                assert!(scan_batch(&db, &file).unwrap());
                if len > MAX_LINE && key == "usage" {
                    issues += 1;
                }
                assert_eq!(db.issue_count().unwrap(), issues, "key={key} len={len}");
                let cursor = db.checkpoint(&file.path).unwrap().unwrap();
                assert_eq!(cursor.offset, len as u64);
            }
        }
    }
}
