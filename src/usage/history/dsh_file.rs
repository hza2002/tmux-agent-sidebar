//! Read native v4 events from immutable append frames. Only the event
//! projector's allowlisted state and evidence can enter the usage ledger.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Cursor, Read},
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    MAX_BATCH, MAX_EVIDENCE_BYTES, MAX_LINE, dsh_event,
    evidence::Evidence,
    stamp,
    store::{FileCheckpoint, Store, StoreIssue},
};

const EXTRACTOR_VERSION: u32 = 1;
const FRAME_BUFFER: usize = 512 * 1024;
const PROBE: u64 = 512;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
type FileStamp = (u64, u64, i64, i64, u64);

#[derive(Clone, Copy)]
enum Encoding {
    Plain,
    Zstd,
}

impl Encoding {
    fn for_path(path: &Path) -> Result<Self, String> {
        match path.file_name().and_then(|name| name.to_str()) {
            Some("session.v4.jsonl") => Ok(Self::Plain),
            Some("session.v4.jsonl.zstd") => Ok(Self::Zstd),
            _ => Err("Unsupported DSH session generation".into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Header {
    id: String,
    seeded: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Context {
    header: Option<Header>,
    next_seq: u64,
    inherited_cut: Option<u64>,
    event: dsh_event::Context,
}

/// One append snapshot and at most one active decoder per worker lane.
/// Resuming at a durable checkpoint may replay part of a verified frame.
#[derive(Default)]
pub(super) struct ActiveScan {
    scan: Option<Scan>,
    #[cfg(test)]
    files_opened: usize,
    #[cfg(test)]
    verified_bytes: u64,
}

impl ActiveScan {
    pub(super) fn holds(&self, path: &Path) -> bool {
        self.scan.as_ref().is_some_and(|scan| scan.path == path)
    }

    /// Reopen from a later durable boundary when another job is waiting.
    /// A seeded prepass or the first large frame can need the current decoder
    /// to make progress.
    pub(super) fn yield_at_checkpoint(&mut self) -> bool {
        let advanced = self.scan.as_ref().is_some_and(|scan| {
            scan.checkpoint.offset > scan.opened_offset
                && scan.context.header.as_ref().is_some_and(|h| !h.seeded)
        });
        if advanced {
            self.scan = None;
        }
        advanced
    }
}

#[cfg(test)]
impl ActiveScan {
    pub(super) fn metrics(&self) -> (usize, u64) {
        (self.files_opened, self.verified_bytes)
    }
}

struct Scan {
    path: PathBuf,
    file: File,
    source_stamp: FileStamp,
    source_probe: (u64, u64),
    checkpoint: FileCheckpoint,
    opened_offset: u64,
    expected: Option<(u64, u64)>,
    context: Context,
    boundary_context: Context,
    stream: Stream,
    seed_search: Option<SeedSearch>,
    apply_cut: bool,
    #[cfg(test)]
    completed_pass_bytes: u64,
}

struct SeedSearch {
    // Original physical boundary and parser context, before the prepass.
    resume_at: u64,
    resume_context: Context,
    cut: Option<u64>,
}

#[derive(Default)]
struct Batch {
    evidence: Vec<Evidence>,
    issues: Vec<StoreIssue>,
    evidence_bytes: usize,
}

pub(super) fn scan_batch(
    store: &Store,
    path: &Path,
    active: &mut ActiveScan,
) -> Result<bool, String> {
    let mut scan = match active.scan.take() {
        Some(scan) if scan.path == path => scan,
        _ => match Scan::open(store, path)? {
            Some(scan) => {
                #[cfg(test)]
                {
                    active.files_opened += 1;
                }
                scan
            }
            None => {
                store.resolve_issues(&path.to_string_lossy(), "source_read")?;
                return Ok(true);
            }
        },
    };
    #[cfg(test)]
    let before = scan.stream.verified_bytes;
    let done = scan.advance(store)?;
    #[cfg(test)]
    {
        active.verified_bytes += scan.completed_pass_bytes + scan.stream.verified_bytes - before;
        scan.completed_pass_bytes = 0;
    }
    if !done {
        active.scan = Some(scan);
    }
    Ok(done)
}

impl Scan {
    fn open(store: &Store, path: &Path) -> Result<Option<Self>, String> {
        let encoding = Encoding::for_path(path)?;
        let current = path_stamp(path)?;
        let previous = store.checkpoint(path)?;
        let saved = previous
            .as_ref()
            .filter(|checkpoint| checkpoint.extractor_version == EXTRACTOR_VERSION)
            .map(|checkpoint| {
                serde_json::from_str::<SavedContext>(&checkpoint.context)
                    .map_err(|_| "Stored DSH parser context is invalid; history preserved")
            })
            .transpose()?;
        if previous
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.stamp == current)
            && saved.as_ref().is_some_and(|saved| saved.dsh_complete)
        {
            // A torn tail waits here too. Growth or replacement changes the stamp.
            return Ok(None);
        }

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(read_error)?;
        if stamp(&file.metadata().map_err(read_error)?) != current {
            return Err("DSH source changed while opening; will retry".into());
        }
        let source_probe = probe(&file, current.4)?;
        let append = if let Some(checkpoint) = &previous {
            checkpoint.extractor_version == EXTRACTOR_VERSION
                && current.0 == checkpoint.stamp.0
                && current.1 == checkpoint.stamp.1
                && current.4 >= checkpoint.stamp.4
                && (current.4 > checkpoint.stamp.4 || current == checkpoint.stamp)
                && probe(&file, checkpoint.offset)?
                    == (checkpoint.prefix_hash, checkpoint.boundary_hash)
                && (checkpoint.stamp.4 == checkpoint.offset
                    || saved.as_ref().and_then(|context| context.observed_probe)
                        == Some(probe(&file, checkpoint.stamp.4)?))
        } else {
            false
        };
        let expected = previous
            .as_ref()
            .map(|checkpoint| (checkpoint.generation, checkpoint.offset));
        let checkpoint = if append {
            previous.ok_or("Missing DSH append checkpoint")?
        } else {
            let (prefix_hash, boundary_hash) = probe(&file, 0)?;
            FileCheckpoint {
                stamp: current,
                generation: expected.map_or(0, |(generation, _)| generation.saturating_add(1)),
                offset: 0,
                context: String::new(),
                prefix_len: 0,
                prefix_hash,
                boundary_hash,
                extractor_version: EXTRACTOR_VERSION,
                codex_start: None,
            }
        };
        let context = if append {
            saved.ok_or("Missing DSH append context")?.state
        } else {
            Context::default()
        };
        let mut scan = Self {
            path: path.to_owned(),
            stream: Stream::new(&file, encoding, checkpoint.offset, current.4)?,
            file,
            source_stamp: current,
            source_probe,
            opened_offset: checkpoint.offset,
            checkpoint,
            expected,
            boundary_context: context.clone(),
            context,
            seed_search: None,
            apply_cut: false,
            #[cfg(test)]
            completed_pass_bytes: 0,
        };
        if scan
            .context
            .header
            .as_ref()
            .is_some_and(|header| header.seeded)
        {
            scan.start_seed_search();
        }
        Ok(Some(scan))
    }

    fn start_seed_search(&mut self) {
        self.seed_search = Some(SeedSearch {
            resume_at: self.checkpoint.offset,
            resume_context: self.context.clone(),
            cut: self.context.inherited_cut,
        });
    }

    fn replay_after_seed_search(&mut self) -> Result<bool, String> {
        let Some(search) = self.seed_search.take() else {
            return Ok(false);
        };
        let Some(cut) = search.cut else {
            return Ok(false);
        };
        self.apply_cut = search.resume_context.inherited_cut != Some(cut);
        self.context = search.resume_context;
        self.context.inherited_cut = Some(cut);
        if self.apply_cut {
            dsh_event::invalidate_payload("turn/start", &mut self.context.event);
        }
        #[cfg(test)]
        {
            self.completed_pass_bytes += self.stream.verified_bytes;
        }
        self.stream = Stream::new(
            &self.file,
            self.stream.encoding,
            search.resume_at,
            self.source_stamp.4,
        )?;
        self.set_boundary(search.resume_at);
        Ok(true)
    }

    fn set_boundary(&mut self, offset: u64) {
        self.checkpoint.offset = offset;
        self.boundary_context = self.context.clone();
    }

    fn advance(&mut self, store: &Store) -> Result<bool, String> {
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut batch = Batch::default();
        let mut done = false;
        let mut plain_boundary = None;
        while Instant::now() < deadline
            && batch.evidence.len() + batch.issues.len() < MAX_BATCH
            && batch.evidence_bytes < MAX_EVIDENCE_BYTES
        {
            match self.stream.next(deadline)? {
                ReadState::Row(offset) => {
                    if let Err(message) = self.row(&mut batch) {
                        if self.replay_after_seed_search()? {
                            continue;
                        }
                        self.issue(&mut batch, offset, message);
                        // No suffix of a malformed sequence is authoritative.
                        done = true;
                        break;
                    }
                    if matches!(self.stream.encoding, Encoding::Plain) && self.seed_search.is_none()
                    {
                        plain_boundary = Some(self.stream.offset);
                    }
                }
                ReadState::Boundary(offset) if self.seed_search.is_none() => {
                    self.set_boundary(offset);
                }
                ReadState::Boundary(_) => {}
                ReadState::Yield => break,
                ReadState::End | ReadState::Torn => {
                    let searching = self.seed_search.is_some();
                    if self.replay_after_seed_search()? {
                        continue;
                    }
                    if searching {
                        self.issue(
                            &mut batch,
                            self.stream.offset,
                            "DSH seeded session lacks an inherited end-seed marker",
                        );
                    }
                    done = true;
                    break;
                }
                ReadState::Corrupt(message) => {
                    if self.replay_after_seed_search()? {
                        continue;
                    }
                    self.issue(&mut batch, self.stream.offset, message);
                    done = true;
                    break;
                }
            }
        }

        if self.seed_search.is_some() && !done {
            return Ok(false);
        }
        if let Some(offset) = plain_boundary {
            self.set_boundary(offset);
        }
        if !done
            && !self.apply_cut
            && batch.evidence.is_empty()
            && batch.issues.is_empty()
            && self.expected == Some((self.checkpoint.generation, self.checkpoint.offset))
        {
            return Ok(false);
        }
        // Check the opened file and the path before publishing. Normal appends
        // preserve the byte snapshot and are picked up on the next discovery.
        let after = path_stamp(&self.path)?;
        if after.0 != self.source_stamp.0
            || after.1 != self.source_stamp.1
            || after.4 < self.source_stamp.4
            || (after.4 == self.source_stamp.4 && after != self.source_stamp)
            || probe(&self.file, self.source_stamp.4)? != self.source_probe
        {
            return Err("DSH source changed during parsing; batch discarded and will retry".into());
        }
        let offset = self.checkpoint.offset;
        (self.checkpoint.prefix_hash, self.checkpoint.boundary_hash) = probe(&self.file, offset)?;
        self.checkpoint.prefix_len = offset.min(PROBE) as usize;
        self.checkpoint.context = serde_json::to_string(&SavedContext {
            dsh_complete: done,
            state: self.boundary_context.clone(),
            observed_probe: Some(self.source_probe),
        })
        .map_err(|e| e.to_string())?;
        self.checkpoint.stamp = self.source_stamp;
        let inherited_cut = self.context.header.as_ref().and_then(|header| {
            if self.apply_cut {
                self.context
                    .inherited_cut
                    .map(|cut| (header.id.as_str(), cut))
            } else {
                None
            }
        });
        store.apply_dsh_batch(
            &self.path,
            self.expected,
            &batch.evidence,
            &self.checkpoint,
            &batch.issues,
            inherited_cut,
        )?;
        if inherited_cut.is_some() {
            self.apply_cut = false;
        }
        self.expected = Some((self.checkpoint.generation, self.checkpoint.offset));
        store.resolve_issues(&self.path.to_string_lossy(), "source_read")?;
        Ok(done)
    }

    fn issue(&self, batch: &mut Batch, offset: u64, message: impl Into<String>) {
        batch.issues.push(StoreIssue {
            category: "source_parse".into(),
            message: message.into(),
            path: Some(self.path.to_string_lossy().into_owned()),
            offset: Some(offset),
        });
    }

    fn row(&mut self, batch: &mut Batch) -> Result<(), &'static str> {
        if self.context.header.is_none() && self.stream.large_line.is_some() {
            return Err("DSH session header exceeds 8 MiB");
        }
        let line = self.stream.framing()?;
        if self.context.header.is_none() {
            let header = serde_json::from_slice::<PhysicalHeader>(line)
                .map_err(|_| "Invalid DSH v4 session header")?
                .validated(&self.path)?;
            let seeded = header.seeded;
            self.context.header = Some(header);
            if seeded && self.context.inherited_cut.is_none() {
                self.seed_search = Some(SeedSearch {
                    resume_at: 0,
                    resume_context: Context::default(),
                    cut: None,
                });
            }
            return Ok(());
        }
        let (seq, kind, inherited) = event_header(line, self.context.next_seq)?;
        if inherited {
            if let Some(search) = &mut self.seed_search {
                search.cut = Some(seq);
            } else if self.context.inherited_cut.is_none_or(|cut| seq > cut) {
                return Err("Unexpected inherited end-seed marker in DSH session");
            }
        }
        self.context.next_seq += 1;
        if self.seed_search.is_some() {
            return Ok(());
        }
        let eligible = self.context.inherited_cut.is_none_or(|cut| seq > cut);
        if self.stream.large_line.is_some() {
            if eligible && needs_payload(&kind) {
                self.issue(
                    batch,
                    seq,
                    "DSH metering event exceeds 8 MiB; history coverage incomplete",
                );
                dsh_event::invalidate_payload(&kind, &mut self.context.event);
            } else if kind == "request/context" {
                dsh_event::invalidate_payload(&kind, &mut self.context.event);
            }
            return Ok(());
        }
        if !needs_payload(&kind) {
            return Ok(());
        }
        let value = match serde_json::from_slice::<Value>(line) {
            Ok(value) => value,
            Err(_) => {
                if eligible {
                    self.issue(batch, seq, "Malformed DSH event payload");
                }
                if eligible || kind == "request/context" {
                    dsh_event::invalidate_payload(&kind, &mut self.context.event);
                }
                return Ok(());
            }
        };
        if !eligible {
            dsh_event::observe_inherited(&value, &mut self.context.event);
            return Ok(());
        }
        let session = self
            .context
            .header
            .as_ref()
            .ok_or("Missing DSH session header")?;
        match dsh_event::parse_event(&self.path, &session.id, &value, &mut self.context.event) {
            Ok(Some(evidence)) => {
                batch.evidence_bytes += evidence.canonical.len();
                batch.evidence.push(evidence);
            }
            Ok(None) => {}
            Err(message) => self.issue(batch, seq, message),
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct SavedContext {
    dsh_complete: bool,
    state: Context,
    observed_probe: Option<(u64, u64)>,
}

struct Stream {
    file: File,
    encoding: Encoding,
    limit: u64,
    offset: u64,
    reader: Option<Box<dyn BufRead>>,
    frame_end: u64,
    verifying: Option<Verification>,
    line: Vec<u8>,
    line_start: u64,
    large_line: Option<LargeLine>,
    complete_line: bool,
    #[cfg(test)]
    verified_bytes: u64,
}

enum ReadState {
    Row(u64),
    Boundary(u64),
    Yield,
    End,
    Torn,
    Corrupt(&'static str),
}

impl Stream {
    fn new(file: &File, encoding: Encoding, offset: u64, limit: u64) -> Result<Self, String> {
        let reader = if matches!(encoding, Encoding::Plain) {
            Some(Box::new(BufReader::new(Snapshot::new(file, offset, limit)?)) as Box<dyn BufRead>)
        } else {
            None
        };
        Ok(Self {
            file: file.try_clone().map_err(read_error)?,
            encoding,
            limit,
            offset,
            reader,
            frame_end: offset,
            verifying: None,
            line: Vec::new(),
            line_start: offset,
            large_line: None,
            complete_line: false,
            #[cfg(test)]
            verified_bytes: 0,
        })
    }

    fn next(&mut self, deadline: Instant) -> Result<ReadState, String> {
        if self.complete_line {
            self.line.clear();
            self.line_start = self.offset;
            self.large_line = None;
            self.complete_line = false;
        }
        if self.reader.is_none() {
            if self.offset == self.limit {
                return Ok(ReadState::End);
            }
            if self.verifying.is_none() {
                if self.limit - self.offset < 5 {
                    return Ok(ReadState::Torn);
                }
                let mut descriptor = [0; 5];
                self.file
                    .read_exact_at(&mut descriptor, self.offset)
                    .map_err(read_error)?;
                if descriptor[..4] != [0x28, 0xb5, 0x2f, 0xfd] || descriptor[4] & 0x04 == 0 {
                    return Ok(ReadState::Corrupt(
                        "Invalid DSH Zstandard frame or missing checksum",
                    ));
                }
                self.verifying = Some(Verification::new(&self.file, self.offset, self.limit)?);
            }
            let verification = self
                .verifying
                .as_mut()
                .ok_or("No active DSH frame verifier")?;
            match verification.advance(deadline) {
                Ok(false) => return Ok(ReadState::Yield),
                Ok(true) => {
                    let verification = self.verifying.take().ok_or("No verified DSH frame")?;
                    if verification.last != Some(b'\n') {
                        return Ok(ReadState::Corrupt(
                            "DSH Zstandard frame does not end with a newline",
                        ));
                    }
                    let input = verification.decoder.finish();
                    self.frame_end = input.get_ref().position - input.buffer().len() as u64;
                    #[cfg(test)]
                    {
                        self.verified_bytes += self.frame_end - self.offset;
                    }
                    self.reader = Some(match verification.small {
                        Some(bytes) => Box::new(Cursor::new(bytes)),
                        None => Box::new(BufReader::new(decoder(
                            &self.file,
                            self.offset,
                            self.frame_end,
                        )?)),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(ReadState::Torn);
                }
                Err(_) => {
                    return Ok(ReadState::Corrupt(
                        "DSH Zstandard frame failed checksum or decoding",
                    ));
                }
            }
        }
        let reader = self.reader.as_mut().ok_or("No active DSH log reader")?;
        while Instant::now() < deadline {
            let bytes = reader.fill_buf().map_err(read_error)?;
            if bytes.is_empty() {
                if matches!(self.encoding, Encoding::Plain) {
                    return Ok(if self.line.is_empty() {
                        ReadState::End
                    } else {
                        ReadState::Torn
                    });
                }
                if !self.line.is_empty() || self.large_line.is_some() {
                    return Ok(ReadState::Corrupt(
                        "DSH Zstandard frame ended inside an event",
                    ));
                }
                self.reader = None;
                self.offset = self.frame_end;
                self.line_start = self.offset;
                return Ok(ReadState::Boundary(self.offset));
            }
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let count = end.map_or(bytes.len(), |index| index + 1);
            if let Some(large) = &mut self.large_line {
                large.push(&bytes[..count]);
            } else if self.line.len() + count > MAX_LINE {
                let mut large = LargeLine::new(&self.line);
                large.push(&bytes[..count]);
                self.large_line = Some(large);
            } else {
                self.line.extend_from_slice(&bytes[..count]);
            }
            reader.consume(count);
            if matches!(self.encoding, Encoding::Plain) {
                self.offset += count as u64;
            }
            if end.is_some() {
                self.complete_line = true;
                return Ok(ReadState::Row(self.line_start));
            }
        }
        Ok(ReadState::Yield)
    }

    fn framing(&self) -> Result<&[u8], &'static str> {
        match &self.large_line {
            Some(large) if large.done && !large.invalid => Ok(&large.envelope),
            Some(_) => Err("Oversized DSH event framing exceeds its coverage limit"),
            None => Ok(&self.line),
        }
    }
}

/// Once a line exceeds the budget, retain its envelope and elide its large
/// JSON data value. Count depth and quoted escapes so payload text cannot
/// supply the sequence or timestamp, even when those fields follow data.
struct LargeLine {
    envelope: Vec<u8>,
    depth: usize,
    quoted: bool,
    escaped: bool,
    done: bool,
    invalid: bool,
}

impl LargeLine {
    fn new(prefix: &[u8]) -> Self {
        let mut line = Self {
            envelope: Vec::new(),
            depth: 0,
            quoted: false,
            escaped: false,
            done: false,
            invalid: false,
        };
        let position = prefix
            .windows(7)
            .take(4096)
            .position(|part| part == b"\"data\":");
        let Some(position) = position
            .filter(|position| *position > 0 && matches!(prefix[position - 1], b'{' | b','))
        else {
            line.invalid = true;
            return line;
        };
        let start = position + 7;
        line.envelope.extend_from_slice(&prefix[..start]);
        line.envelope.extend_from_slice(b"null");
        line.push(&prefix[start..]);
        line
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.invalid {
            return;
        }
        let mut rest = bytes;
        if !self.done {
            for (i, &byte) in bytes.iter().enumerate() {
                if self.quoted {
                    if self.escaped {
                        self.escaped = false;
                    } else if byte == b'\\' {
                        self.escaped = true;
                    } else if byte == b'"' {
                        self.quoted = false;
                    }
                } else {
                    match byte {
                        b'"' => self.quoted = true,
                        b'{' | b'[' => self.depth += 1,
                        b'}' | b']' if self.depth > 0 => self.depth -= 1,
                        _ if self.depth == 0 && byte.is_ascii_whitespace() => continue,
                        _ if self.depth == 0 => {
                            self.invalid = true;
                            return;
                        }
                        _ => {}
                    }
                }
                if self.depth == 0 && !self.quoted {
                    self.done = true;
                    rest = &bytes[i + 1..];
                    break;
                }
            }
        }
        if self.done {
            if self.envelope.len() + rest.len() <= 8192 {
                self.envelope.extend_from_slice(rest);
            } else {
                self.invalid = true;
            }
        }
    }
}

type Decoder = zstd::stream::read::Decoder<'static, BufReader<Snapshot>>;

fn decoder(file: &File, start: u64, end: u64) -> Result<Decoder, String> {
    let mut decoder = zstd::stream::read::Decoder::new(Snapshot::new(file, start, end)?)
        .map_err(read_error)?
        .single_frame();
    // The native writer uses a much smaller window. Cap decoder allocation
    // independently of the declared decoded length of any source frame.
    decoder.window_log_max(23).map_err(read_error)?;
    Ok(decoder)
}

struct Verification {
    decoder: Decoder,
    small: Option<Vec<u8>>,
    last: Option<u8>,
}

impl Verification {
    fn new(file: &File, start: u64, end: u64) -> Result<Self, String> {
        Ok(Self {
            decoder: decoder(file, start, end)?,
            small: Some(Vec::new()),
            last: None,
        })
    }

    fn advance(&mut self, deadline: Instant) -> io::Result<bool> {
        let mut buf = [0; 32 * 1024];
        while Instant::now() < deadline {
            let read = self.decoder.read(&mut buf)?;
            if read == 0 {
                return Ok(true);
            }
            self.last = Some(buf[read - 1]);
            if let Some(small) = &mut self.small {
                if small.len() + read > FRAME_BUFFER {
                    self.small = None;
                } else {
                    small.extend_from_slice(&buf[..read]);
                }
            }
        }
        Ok(false)
    }
}

/// A bounded view of the file, unaffected by later appends and with an
/// independent position even when the descriptor is duplicated.
struct Snapshot {
    file: File,
    position: u64,
    end: u64,
}

impl Snapshot {
    fn new(file: &File, position: u64, end: u64) -> Result<Self, String> {
        Ok(Self {
            file: file.try_clone().map_err(read_error)?,
            position,
            end,
        })
    }
}

impl Read for Snapshot {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let length = out.len().min(
            self.end
                .saturating_sub(self.position)
                .try_into()
                .unwrap_or(usize::MAX),
        );
        let read = self.file.read_at(&mut out[..length], self.position)?;
        self.position += read as u64;
        Ok(read)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PhysicalHeader {
    #[serde(rename = "type")]
    kind: String,
    version: u64,
    id: String,
    created_at: u64,
    is_seeded: bool,
    delegation_depth: u64,
    cwd: Option<String>,
    #[serde(rename = "parentSession")]
    _parent_session: Option<String>,
    origin: Option<String>,
    #[serde(rename = "agentPreset")]
    _agent_preset: Option<String>,
}

impl PhysicalHeader {
    fn validated(self, path: &Path) -> Result<Header, &'static str> {
        let Self {
            kind,
            version,
            id,
            created_at,
            is_seeded: seeded,
            delegation_depth,
            cwd,
            origin,
            _parent_session: _,
            _agent_preset: _,
        } = self;
        if kind != "session"
            || version != 4
            || id.is_empty()
            || created_at > MAX_SAFE_INTEGER
            || delegation_depth > MAX_SAFE_INTEGER
            || cwd
                .as_deref()
                .is_some_and(|cwd| !Path::new(cwd).is_absolute())
            || origin.as_deref().is_some_and(|origin| origin != "subagent")
            || path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                != Some(&session_segment(&id))
        {
            return Err("DSH v4 header does not match the session artifact");
        }
        Ok(Header { id, seeded })
    }
}

pub(super) fn session_segment(id: &str) -> String {
    use std::fmt::Write;
    if id == "." || id == ".." {
        return "~002E".repeat(id.len());
    }
    let mut component = String::new();
    for unit in id.encode_utf16() {
        if unit <= 0x7f {
            let ch = char::from(unit as u8);
            if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
                component.push(ch);
                continue;
            }
        }
        let _ = write!(component, "~{unit:04X}");
    }
    component
}

#[derive(Deserialize)]
struct SeedRow {
    data: SeedMarker,
}

#[derive(Deserialize)]
struct SeedMarker {
    #[serde(default)]
    inherited: bool,
}

#[derive(Deserialize)]
struct EventEnvelope<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    seq: u64,
    time: i64,
    #[serde(rename = "data")]
    _data: serde::de::IgnoredAny,
}

fn event_header(line: &[u8], expected_seq: u64) -> Result<(u64, String, bool), &'static str> {
    let envelope: EventEnvelope<'_> =
        serde_json::from_slice(line).map_err(|_| "Invalid DSH v4 event envelope")?;
    if envelope.seq != expected_seq
        || expected_seq > MAX_SAFE_INTEGER
        || envelope.time.unsigned_abs() > MAX_SAFE_INTEGER
        || envelope.kind.is_empty()
    {
        return Err("DSH v4 event sequence or timestamp is invalid");
    }
    let inherited = if envelope.kind == "session/end-seed" {
        let row: SeedRow =
            serde_json::from_slice(line).map_err(|_| "Invalid DSH end-seed event")?;
        row.data.inherited
    } else {
        false
    };
    Ok((envelope.seq, envelope.kind.into(), inherited))
}

fn path_stamp(path: &Path) -> Result<FileStamp, String> {
    // Resolve the same directory levels that inventory admits. Refuse a
    // replaced symlink at any of those levels before publishing results.
    for directory in path.ancestors().skip(1).take(3) {
        if !fs::symlink_metadata(directory)
            .map_err(read_error)?
            .is_dir()
        {
            return Err("Invalid DSH session directory".into());
        }
    }
    let metadata = fs::symlink_metadata(path).map_err(read_error)?;
    if !metadata.is_file() {
        return Err("Invalid DSH session artifact".into());
    }
    Ok(stamp(&metadata))
}

fn read_error(error: io::Error) -> String {
    format!("DSH source I/O failed: {}", error.kind())
}

fn probe(file: &File, end: u64) -> Result<(u64, u64), String> {
    let len = end.min(PROBE);
    let mut prefix = [0; PROBE as usize];
    let mut tail = [0; PROBE as usize];
    let prefix = &mut prefix[..len as usize];
    let tail = &mut tail[..len as usize];
    file.read_exact_at(prefix, 0).map_err(read_error)?;
    file.read_exact_at(tail, end - len).map_err(read_error)?;
    let hash = |bytes: &[u8]| {
        bytes.iter().fold(0xcbf29ce484222325u64, |h, byte| {
            (h ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
    };
    Ok((hash(prefix), hash(tail)))
}

fn needs_payload(kind: &str) -> bool {
    matches!(
        kind,
        "request/context"
            | "turn/start"
            | "turn/end"
            | "step/start"
            | "step/end"
            | "assistant/attempt"
            | "assistant/message"
            | "llm/retry"
            | "llm/retry-started"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    const TIME: i64 = 1_796_169_600_000;

    fn artifact(root: &Path, project: &str, id: &str, compressed: bool) -> PathBuf {
        let directory = root
            .join("sessions")
            .join(project)
            .join(session_segment(id));
        fs::create_dir_all(&directory).unwrap();
        directory.join(if compressed {
            "session.v4.jsonl.zstd"
        } else {
            "session.v4.jsonl"
        })
    }

    fn header(id: &str, seeded: bool) -> Value {
        json!({"type":"session","version":4,"id":id,"createdAt":TIME,
            "isSeeded":seeded,"delegationDepth":0})
    }

    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"type":kind,"seq":seq,"time":TIME,"data":data})
    }

    fn attempt(start: u64, turn: u64) -> [Value; 5] {
        [
            event(start, "turn/start", json!({"turn":turn})),
            event(start + 1, "step/start", json!({"turn":turn,"step":1})),
            event(
                start + 2,
                "assistant/message",
                json!({
                    "turn":turn,"step":1,
                    "message":{"source":{"provider":"deepseek-official","model":"deepseek-flash"},
                        "content":[{"type":"text","text":"private transcript fixture"}]},
                    "usage":{"inputTokens":100,"cacheReadTokens":80,"cacheWriteTokens":0,
                        "outputTokens":20,"totalTokens":200,"reasoningTokens":5},"stream":[]
                }),
            ),
            event(start + 3, "step/end", json!({"turn":turn,"step":1})),
            event(start + 4, "turn/end", json!({"turn":turn})),
        ]
    }

    fn lines(values: impl IntoIterator<Item = Value>) -> Vec<u8> {
        values
            .into_iter()
            .flat_map(|v| format!("{v}\n").into_bytes())
            .collect()
    }

    fn frame(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
        encoder.include_checksum(true).unwrap();
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn append(path: &Path, bytes: &[u8]) {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn drain(store: &Store, path: &Path, active: &mut ActiveScan) {
        for _ in 0..100 {
            if scan_batch(store, path, active).unwrap() {
                return;
            }
        }
        panic!("DSH source scan did not drain");
    }

    fn records(store: &Store) -> usize {
        store
            .records(TIME / 1_000 - 1, TIME / 1_000 + 1)
            .unwrap()
            .len()
    }

    #[test]
    fn official_encoder_fixture_imports_each_settlement_once() {
        let temp = tempfile::tempdir().unwrap();
        let id = "native-dsh-usage-fixture";
        let compressed = artifact(temp.path(), "_no-cwd", id, true);
        let copied_plain = artifact(temp.path(), "--copied--", id, false);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let fixture = include_bytes!("../../../tests/fixtures/dsh-usage-v4.jsonl");
        let header_end = fixture.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        append(&compressed, &frame(&fixture[..header_end]));
        append(&compressed, &frame(&fixture[header_end..]));
        let mut active = ActiveScan::default();
        drain(&store, &compressed, &mut active);
        assert_eq!(
            store.records(1_789_659_000, 1_789_659_001).unwrap().len(),
            3
        );
        fs::write(&copied_plain, fixture).unwrap();
        drain(&store, &copied_plain, &mut active);
        assert_eq!(
            store.records(1_789_659_000, 1_789_659_001).unwrap().len(),
            3
        );
        let export = temp.path().join("export.jsonl");
        store.export(&export).unwrap();
        assert!(
            !fs::read_to_string(export)
                .unwrap()
                .contains("fixture response")
        );
    }

    #[test]
    fn compressed_events_resume_after_torn_tail_and_reject_bad_checksum() {
        let temp = tempfile::tempdir().unwrap();
        let file = artifact(temp.path(), "_no-cwd", "session-a", true);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut active = ActiveScan::default();

        append(&file, &frame(&lines([header("session-a", false)])));
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 0);

        let mut first = attempt(0, 1).to_vec();
        first.extend(attempt(5, 2));
        let encoded = frame(&lines(first));
        append(&file, &encoded);
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 2, "distinct events in one frame");
        let good = fs::metadata(&file).unwrap().len();
        assert_eq!(store.checkpoint(&file).unwrap().unwrap().offset, good);

        let encoded = frame(&lines(attempt(10, 3)));
        append(&file, &encoded[..encoded.len() - 1]);
        drain(&store, &file, &mut active);
        assert_eq!(
            records(&store),
            2,
            "decoder plaintext cannot commit without checksum"
        );
        assert_eq!(store.checkpoint(&file).unwrap().unwrap().offset, good);
        let warm = active.metrics();
        drain(&store, &file, &mut active);
        assert_eq!(active.metrics(), warm);

        append(&file, &encoded[encoded.len() - 1..]);
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 3);
        assert_eq!(active.metrics().1 - warm.1, encoded.len() as u64);
        let good = fs::metadata(&file).unwrap().len();

        let mut damaged = frame(&lines(attempt(15, 4)));
        *damaged.last_mut().unwrap() ^= 0x80;
        append(&file, &damaged);
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 3);
        assert_eq!(store.checkpoint(&file).unwrap().unwrap().offset, good);
        assert_eq!(store.issue_count().unwrap(), 1);
        let repaired = frame(&lines(attempt(15, 4)));
        OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .write_all_at(&repaired, good)
            .unwrap();
        append(&file, &frame(&lines(attempt(20, 5))));
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 5);
        assert_eq!(store.issue_count().unwrap(), 0);
    }

    #[test]
    fn nested_seed_prepass_and_moved_copy_admit_only_new_calls() {
        let temp = tempfile::tempdir().unwrap();
        let parent = artifact(temp.path(), "_no-cwd", "parent", false);
        let child = artifact(temp.path(), "_no-cwd", "child", true);
        let copied = artifact(temp.path(), "--copied--", "child", true);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut active = ActiveScan::default();

        append(&parent, &lines([header("parent", false)]));
        append(&parent, &lines(attempt(0, 1)));

        append(&child, &frame(&lines([header("child", true)])));
        let mut events = attempt(0, 1).to_vec();
        events.push(event(5, "session/end-seed", json!({"inherited":true})));
        events.extend(attempt(6, 2));
        events.push(event(11, "session/end-seed", json!({"inherited":true})));
        events.extend(attempt(12, 3));
        append(&child, &frame(&lines(events)));
        drain(&store, &child, &mut active);
        assert_eq!(records(&store), 1, "only suffix from final cut counts");

        drain(&store, &parent, &mut active);
        assert_eq!(records(&store), 2);
        fs::copy(&child, &copied).unwrap();
        drain(&store, &copied, &mut active);
        assert_eq!(records(&store), 2);
        fs::remove_file(parent).unwrap();
        assert_eq!(records(&store), 2, "source loss retains prior usage");

        // A new trusted marker changes which already-seen child events were
        // inherited. Replace old child evidence in the same transaction.
        let mut events = vec![event(17, "session/end-seed", json!({"inherited":true}))];
        events.extend(attempt(18, 4));
        append(&child, &frame(&lines(events)));
        // Corruption after the verified cut cannot keep the old child charge.
        let mut damaged = frame(&lines(attempt(23, 5)));
        *damaged.last_mut().unwrap() ^= 0x80;
        append(&child, &damaged);
        drain(&store, &child, &mut active);
        assert_eq!(records(&store), 2);
        let record_keys: Vec<_> = store
            .records(TIME / 1_000 - 1, TIME / 1_000 + 1)
            .unwrap()
            .into_iter()
            .map(|record| match record.id {
                crate::usage::RecordId::Dsh { identity } => identity,
                _ => panic!("unexpected usage source"),
            })
            .collect();
        assert!(
            record_keys
                .iter()
                .any(|key| &**key == r#"["dsh","child",20]"#)
        );
        assert!(
            !record_keys
                .iter()
                .any(|key| &**key == r#"["dsh","child",14]"#)
        );
        let stale = artifact(temp.path(), "--stale--", "child", true);
        fs::copy(&copied, &stale).unwrap();
        drain(&store, &stale, &mut active);
        assert_eq!(
            records(&store),
            2,
            "older copy cannot resurrect inherited usage"
        );
    }

    #[test]
    fn plain_tail_and_in_place_replacement_replay_without_duplicate_usage() {
        let temp = tempfile::tempdir().unwrap();
        let file = artifact(temp.path(), "_no-cwd", "plain", false);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut active = ActiveScan::default();
        let bytes = lines(std::iter::once(header("plain", false)).chain(attempt(0, 1)));
        append(&file, &bytes);

        let encoded = lines(attempt(5, 2));
        let last_newline = encoded.iter().rposition(|byte| *byte == b'\n').unwrap();
        append(&file, &encoded[..last_newline]);
        drain(&store, &file, &mut active);
        assert_eq!(
            records(&store),
            2,
            "settled attempt survives incomplete turn"
        );
        assert!(
            store.checkpoint(&file).unwrap().unwrap().offset < fs::metadata(&file).unwrap().len()
        );

        append(&file, b"\n");
        drain(&store, &file, &mut active);
        assert_eq!(records(&store), 2);
        fs::write(&file, &bytes).unwrap();
        drain(&store, &file, &mut active);
        assert_eq!(
            records(&store),
            2,
            "truncation replays without discarding observations"
        );
    }

    #[test]
    fn large_frame_can_restart_from_a_verified_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let file = artifact(temp.path(), "_no-cwd", "large", true);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut active = ActiveScan::default();
        let head = frame(&lines([header("large", false)]));
        append(&file, &head);
        let batch = lines((0..1_012).flat_map(|turn| attempt(turn * 5, turn + 1)));
        assert!(batch.len() > FRAME_BUFFER);
        append(&file, &frame(&batch));

        assert!(!scan_batch(&store, &file, &mut active).unwrap());
        assert_eq!(
            store.checkpoint(&file).unwrap().unwrap().offset,
            head.len() as u64
        );
        drop(active);

        drain(&store, &file, &mut ActiveScan::default());
        assert_eq!(records(&store), 1_012);
    }

    #[test]
    fn dense_envelopes_and_directory_identity_gate_import() {
        let temp = tempfile::tempdir().unwrap();
        let owned = artifact(temp.path(), "_no-cwd", "owned", false);
        let mismatched = artifact(temp.path(), "_no-cwd", "mismatched", false);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut active = ActiveScan::default();
        append(
            &mismatched,
            &lines(std::iter::once(header("owned", false)).chain(attempt(0, 1))),
        );
        drain(&store, &mismatched, &mut active);
        assert_eq!(records(&store), 0);

        append(
            &owned,
            &lines(std::iter::once(header("owned", false)).chain(attempt(1, 1))),
        );
        drain(&store, &owned, &mut active);
        assert_eq!(records(&store), 0);
        assert_eq!(store.issue_count().unwrap(), 2);
    }

    #[test]
    fn oversized_payload_does_not_hide_later_meters_or_supply_a_false_sequence() {
        let temp = tempfile::tempdir().unwrap();
        let file = artifact(temp.path(), "_no-cwd", "large-data", true);
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        append(&file, &frame(&lines([header("large-data", false)])));

        let payload = format!("{}\\\"seq\\\":17,\\\"time\\\":0", "x".repeat(MAX_LINE));
        // JSON map order starts with data, unlike native non-migrated writes.
        let oversized = event(0, "user/message", json!({"fixture":payload}));
        append(&file, &frame(&lines([oversized])));
        append(&file, &frame(&lines(attempt(1, 1))));
        drain(&store, &file, &mut ActiveScan::default());
        assert_eq!(records(&store), 1);
        assert_eq!(store.issue_count().unwrap(), 0);
    }
}
