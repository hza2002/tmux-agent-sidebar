//! Forward activity from a read-only sidebar to the elected collector.
//! Datagrams are advisory. Only the collector's own inventory supplies paths.
use std::collections::VecDeque;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::schedule::Scheduler;
use crate::usage::{Source, activity::SessionActivity};

const RENEW: Duration = Duration::from_secs(5);
const MAX_PACKETS: usize = 64;
const MAX_PACKET_BYTES: usize = 1024;

#[derive(Default)]
pub(super) struct Relay {
    owner: Option<bool>,
    socket: Option<UnixDatagram>,
    address: PathBuf,
    scope: u64,
    active: VecDeque<(Source, Option<String>)>,
    renewed: Option<Instant>,
    received: Option<Instant>,
}

impl Relay {
    // Track local sessions even while the ledger is temporarily unavailable.
    pub(super) fn observe(&mut self, changes: &[SessionActivity]) {
        for change in changes {
            if !valid_session(change.session.as_deref()) {
                continue;
            }
            let key = (change.source, change.session.clone());
            if change.active {
                if !self.active.contains(&key) {
                    self.active.push_back(key);
                }
            } else {
                self.active.retain(|old| old != &key);
            }
        }
    }

    pub(super) fn tick(
        &mut self,
        owner: bool,
        database: Option<&Path>,
        roots: &str,
        changes: &[SessionActivity],
        now: Instant,
        scheduler: &mut Scheduler,
    ) {
        let Some(database) = database else { return };
        if self.owner != Some(owner) {
            self.address = database.with_extension("activity.sock");
            let mut hash = DefaultHasher::new();
            roots.hash(&mut hash);
            self.scope = hash.finish();
            self.socket = if owner {
                // Only the lock holder binds this name, inside the ledger's
                // private directory. Recover a socket left after process exit.
                if fs::symlink_metadata(&self.address).is_ok_and(|m| m.file_type().is_socket()) {
                    let _ = fs::remove_file(&self.address);
                }
                UnixDatagram::bind(&self.address)
            } else {
                UnixDatagram::unbound()
            }
            .and_then(|s| {
                s.set_nonblocking(true)?;
                Ok(s)
            })
            .ok();
            self.owner = Some(owner);
            self.received = None;
            self.renewed = None;
        }
        let Some(socket) = &self.socket else { return };
        if owner {
            if self
                .received
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
            {
                return;
            }
            self.received = Some(now);
            let mut buf = [0u8; MAX_PACKET_BYTES + 1];
            for _ in 0..MAX_PACKETS {
                let Ok(n) = socket.recv(&mut buf) else { break };
                if n > MAX_PACKET_BYTES {
                    continue;
                }
                if let Ok((scope, source, session)) =
                    serde_json::from_slice::<(u64, Source, Option<String>)>(&buf[..n])
                    && scope == self.scope
                    && valid_session(session.as_deref())
                {
                    scheduler.nudge(
                        now,
                        &SessionActivity {
                            source,
                            session,
                            active: false,
                        },
                    );
                }
            }
        } else {
            let send = |source, session: Option<&str>| {
                if let Ok(data) = serde_json::to_vec(&(self.scope, source, session)) {
                    let _ = socket.send_to(&data, &self.address);
                }
            };
            let renew = self
                .renewed
                .is_none_or(|last| now.duration_since(last) >= RENEW);
            for change in changes.iter().take(MAX_PACKETS) {
                if (!renew || !change.active) && valid_session(change.session.as_deref()) {
                    send(change.source, change.session.as_deref());
                }
            }
            // A dead follower stops renewing. Another sidebar's stop can never
            // deactivate a still-running session on the collector's server.
            if renew {
                self.renewed = Some(now);
                for _ in 0..self.active.len().min(MAX_PACKETS) {
                    let (source, session) = self.active.front().expect("nonempty active set");
                    send(*source, session.as_deref());
                    self.active.rotate_left(1);
                }
            }
        }
    }

    /// The database lock was lost. Rebind on the next successful election.
    pub(super) fn disconnect(&mut self) {
        self.owner = None;
        self.socket = None;
    }
}

fn valid_session(session: Option<&str>) -> bool {
    session.is_none_or(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::history::SourceFile;

    #[test]
    fn follower_wakes_same_scope_writer_and_stops_renewing_after_completion() {
        // sockaddr_un paths are short on both macOS and Linux.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let database = dir.path().join("usage.sqlite3");
        let database = Some(database.as_path());
        let file = SourceFile {
            source: Source::Claude,
            path: "example/session.jsonl".into(),
            modified: 0,
        };
        let now = Instant::now();
        let mut writer = Relay::default();
        let mut history = Scheduler::default();
        writer.tick(true, database, "roots", &[], now, &mut history);

        let mut follower = Relay::default();
        let mut foreign = Relay::default();
        let mut local = Scheduler::default();
        let mut event = [SessionActivity {
            source: Source::Claude,
            session: Some("session".into()),
            active: true,
        }];
        foreign.observe(&event);
        foreign.tick(false, database, "other roots", &event, now, &mut local);
        let at = |s| now + Duration::from_secs(s);
        writer.tick(true, database, "roots", &[], at(1), &mut history);
        assert!(!history.watches(&file, at(1)));

        follower.observe(&event);
        follower.tick(false, database, "roots", &event, at(2), &mut local);
        writer.tick(true, database, "roots", &[], at(3), &mut history);
        assert!(history.watches(&file, at(3)));
        // No further local edge. Renewal keeps the remote turn visible.
        follower.tick(false, database, "roots", &[], at(7), &mut local);
        writer.tick(true, database, "roots", &[], at(8), &mut history);
        assert!(history.watches(&file, at(14)));
        event[0].active = false;
        follower.observe(&event);
        follower.tick(false, database, "roots", &event, at(15), &mut local);
        writer.tick(true, database, "roots", &[], at(16), &mut history);
        assert!(history.watches(&file, at(24)), "late writes after stop");
        follower.tick(false, database, "roots", &[], at(24), &mut local);
        writer.tick(true, database, "roots", &[], at(25), &mut history);
        assert!(!history.watches(&file, at(26)), "idle follower is silent");
    }

    #[test]
    fn election_recovers_stale_socket_and_preserves_an_unrelated_file() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let database = dir.path().join("usage.sqlite3");
        let address = database.with_extension("activity.sock");
        let mut relay = Relay::default();
        let mut scheduler = Scheduler::default();
        let now = Instant::now();
        fs::write(&address, "keep").unwrap();
        relay.tick(true, Some(&database), "", &[], now, &mut scheduler);
        assert!(relay.socket.is_none());
        assert_eq!(fs::read_to_string(&address).unwrap(), "keep");
        fs::remove_file(&address).unwrap();
        drop(UnixDatagram::bind(&address).unwrap());
        relay.disconnect();
        relay.tick(true, Some(&database), "", &[], now, &mut scheduler);
        assert!(relay.socket.is_some());
    }
}
