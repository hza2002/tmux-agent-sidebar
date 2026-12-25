//! Durable metering storage. Every cursor advances in the same transaction as
//! its evidence and effective usage; source disappearance never deletes history.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod confirmations;
mod projection;
mod upgrade;
use confirmations::Confirmations;
use projection::{Gap, Projection, ProjectionStats};

use super::evidence::{self, Evidence};
use crate::usage::{DshMeta, Family, Record, RecordId, Tokens, metering};

const APPLICATION_ID: i64 = 0x5441_5355;
const SCHEMA_VERSION: i64 = 2;
const NORMALIZER_VERSION: &str = "1";

const PENDING_RESPONSES: &str = "
    SELECT pending.total, o.source_path, json_extract(o.evidence,'$.offset'),
           json_extract(o.evidence,'$.session'), json_extract(o.evidence,'$.response')
    FROM (
        SELECT id, count(*) OVER () AS total, observed_at
        FROM observations r
        WHERE json_extract(r.evidence,'$.kind')='token_usage_record'
          AND NOT EXISTS (SELECT 1 FROM events e WHERE e.event_key=r.event_key OR e.event_key=r.related_key)
          AND NOT EXISTS (
              WITH RECURSIVE linked(k) AS (
                  SELECT r.event_key
                  UNION
                  SELECT a.related_key FROM linked l JOIN observations a ON a.event_key=l.k
                  WHERE a.related_key IS NOT NULL
                  UNION
                  SELECT a.event_key FROM linked l JOIN observations a ON a.related_key=l.k
              )
              SELECT 1 FROM linked l JOIN events e ON e.event_key=l.k
          )
        ORDER BY observed_at, id LIMIT 20
    ) pending JOIN observations o ON o.id=pending.id
    ORDER BY pending.observed_at,pending.id";

const UNRESOLVED_PARENTS: &str = "
    SELECT count(*) FROM observations o
    WHERE json_extract(o.evidence,'$.kind')='token_count'
      AND json_extract(o.evidence,'$.parent_session') IS NOT NULL
      -- CASE keeps SQLite from decoding evidence before the index-only
      -- lookup. An exact parent resolves the link without reading either row.
      AND CASE WHEN EXISTS (SELECT 1 FROM observations parent WHERE parent.event_key=o.related_key)
               THEN 0
               ELSE json_extract(o.related_key,'$[1]')=json_extract(o.evidence,'$.parent_session')
          END
      AND NOT EXISTS (
          SELECT 1 FROM observations parent WHERE parent.related_key=o.related_key
            AND json_extract(parent.evidence,'$.session')=json_extract(o.evidence,'$.parent_session')
            AND json_extract(parent.evidence,'$.parent_session') IS NOT json_extract(o.evidence,'$.parent_session')
      )";

/// Aggregation reads countable fields only. The ledger has already resolved
/// identity; decoding its large cumulative identity again creates avoidable
/// allocation work. Full identities remain in stored records and exports.
#[derive(Deserialize)]
struct CountedUsage {
    codex: Option<metering::EventMeta>,
    dsh: Option<DshMeta>,
    ts: i64,
    family: Option<Family>,
    tokens: Tokens,
}
const MIN_SQLITE_VERSION: i32 = 3_051_003;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileCheckpoint {
    pub stamp: (u64, u64, i64, i64, u64),
    pub generation: u64,
    pub offset: u64,
    pub context: String,
    pub prefix_len: usize,
    pub prefix_hash: u64,
    pub boundary_hash: u64,
    pub extractor_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_start: Option<super::exec_start::Start>,
}

#[cfg(test)]
mod claude_copy_tests;
#[cfg(test)]
mod spawn_tests;
#[cfg(test)]
mod status_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{Source, history::evidence::Context};

    #[test]
    fn runtime_attribution_overrides_creator_without_rewriting_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let db = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
        let session = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
        let source = Path::new("/synthetic/runtime.jsonl");
        let mut context = Context::default();
        let mut entries = Vec::new();
        evidence::parse_line(
            Source::Codex,
            &json!({"type":"session_meta","payload":{"id":session,"creator_account_id":"creator"}})
                .to_string(),
            source,
            0,
            &mut context,
        )
        .unwrap();
        for (i, turn) in ["historical", "a", "b", "embedded", "missing", "conflict"]
            .iter()
            .enumerate()
        {
            evidence::parse_line(
                Source::Codex,
                &json!({"type":"turn_context","payload":{"model":"gpt-6.1-sol","turn_id":turn}})
                    .to_string(),
                source,
                0,
                &mut context,
            )
            .unwrap();
            entries.extend(evidence::parse_line(Source::Codex,&json!({"type":"event_msg","timestamp":format!("2026-10-28T00:00:0{i}Z"),"payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":100,"output_tokens":10},"total_token_usage":{"input_tokens":100*(i+1),"output_tokens":10*(i+1)}}}}).to_string(),source,i as u64+1,&mut context).unwrap());
        }
        db.apply_batch(source, None, &entries, &checkpoint(100), &[])
            .unwrap();
        let start = crate::usage::parse_timestamp("2026-10-28T00:00:00Z").unwrap();
        db.set_meta("codex_attribution_since", &(start + 1).to_string())
            .unwrap();
        for (turn, runtime, account) in [
            ("a", "daemon", Some("pro")),
            ("b", "daemon", Some("plus")),
            ("embedded", "embedded", None),
            ("conflict", "daemon", Some("pro")),
            ("conflict", "daemon", Some("plus")),
        ] {
            db.store_attribution(&crate::usage::attribution::Observation {
                session: session.into(),
                turn: turn.into(),
                observed_at: (start + 1) as u64,
                runtime: runtime.into(),
                account: account.map(str::to_owned),
            })
            .unwrap();
        }
        let mut accounts = Vec::new();
        db.visit_records(start, start + 10, |r| {
            accounts.push((r.ts, r.codex.unwrap().account))
        })
        .unwrap();
        let data = db.weekly_data(start + 1).unwrap();
        let rows: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["account"], "pro");
        assert_eq!(rows[0]["path"], "/synthetic/runtime.jsonl");
        assert_eq!(rows[0]["offset"], 2);
        assert_eq!(rows[0]["usd"], 0.0003);
        assert!(rows[2]["account"].is_null());
        accounts.sort();
        assert_eq!(
            accounts
                .iter()
                .map(|(_, a)| a.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("creator"), Some("pro"), Some("plus"), None, None, None]
        );
        assert!(
            db.records(start, start + 10).unwrap().iter().all(|r| r
                .codex
                .as_ref()
                .unwrap()
                .account
                .as_deref()
                == Some("creator"))
        );
        // A delayed observation corrects a previously unknown turn; duplicate
        // imports do not change counts. Conflicts remain unknown after reopening.
        let late = crate::usage::attribution::Observation {
            session: session.into(),
            turn: "missing".into(),
            observed_at: (start + 4) as u64,
            runtime: "daemon".into(),
            account: Some("plus".into()),
        };
        let spool = crate::usage::attribution::spool(&db.path);
        fs::create_dir(&spool).unwrap();
        // Interrupted publishers must not consume the ready-file batch limit.
        for i in 0..300 {
            fs::write(spool.join(format!("orphan-{i}.pending")), b"").unwrap();
        }
        let queued = spool.join("late.json");
        fs::write(&queued, serde_json::to_vec(&late).unwrap()).unwrap();
        db.import_attribution((start + 10) as u64).unwrap();
        assert!(!queued.exists());
        db.store_attribution(&late).unwrap();
        let status = db.status().unwrap();
        assert_eq!(status["accounts"]["plus"], 2);
        assert_eq!(status["unattributed_events"], 2);
        let backup = temp.path().join("backup.sqlite3");
        db.backup(&backup).unwrap();
        assert_eq!(
            Store::open_reader(&backup).unwrap().usage_counts().unwrap(),
            db.usage_counts().unwrap()
        );
        let export = temp.path().join("export.jsonl");
        db.export(&export).unwrap();
        assert!(
            fs::read_to_string(export)
                .unwrap()
                .contains("runtime_attribution")
        );
    }

    pub(super) fn checkpoint(offset: u64) -> FileCheckpoint {
        FileCheckpoint {
            stamp: (1, 2, 3, 4, offset),
            generation: 1,
            offset,
            context: "{}".into(),
            prefix_len: 0,
            prefix_hash: 0,
            boundary_hash: 0,
            extractor_version: 1,
            codex_start: None,
        }
    }

    fn item(output: u64) -> Evidence {
        evidence::parse_line(Source::Claude, &json!({
            "timestamp":"2026-10-26T01:02:03.123Z", "sessionId":"session", "requestId":"request",
            "cwd":"/example/project", "message":{"id":"message", "model":"deepseek-flash",
            "usage":{"input_tokens":100,"cache_read_input_tokens":20,"output_tokens":output}}
        }).to_string(), Path::new("/example/source.jsonl"), 0, &mut Context::default()).unwrap().remove(0)
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn property_archived_claude_copies_count_once_per_distinct_message() {
        let temp = tempfile::tempdir().unwrap();
        let db = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        // Three sessions per second. A and B differ only in fractional time,
        // A and C only in the split of the same 110 tokens.
        let variants = [("123", 10), ("124", 10), ("123", 20)];
        let orders = (0..27).map(|n| [n / 9, n / 3 % 3, n % 3]);
        for (second, order) in orders.clone().enumerate() {
            for (index, variant) in order.into_iter().enumerate() {
                let (fraction, output) = variants[variant];
                let session = format!("s-{second}-{index}");
                let path = temp.path().join(format!("{session}.jsonl"));
                let line = json!({
                    "timestamp":format!("2026-10-26T01:02:{second:02}.{fraction}Z"),
                    "sessionId":session, "cwd":"/work",
                    "message":{"id":"00000000-0000-4000-8000-000000000001","model":"deepseek-flash",
                        "usage":{"input_tokens":110-output,"output_tokens":output}}
                })
                .to_string();
                let entries =
                    evidence::parse_line(Source::Claude, &line, &path, 0, &mut Context::default())
                        .unwrap();
                db.apply_batch(&path, None, &entries, &checkpoint(line.len() as u64), &[])
                    .unwrap();
            }
        }
        let backup = temp.path().join("backup.sqlite3");
        db.backup(&backup).unwrap();
        let reader = Store::open_reader(&backup).unwrap();
        let start = crate::usage::parse_timestamp("2026-10-26T01:02:00Z").unwrap();
        for (second, order) in orders.enumerate() {
            let ts = start + second as i64;
            assert_eq!(reader.records(ts, ts + 1).unwrap().len(), 3);
            let mut expected: Vec<_> = variants
                .iter()
                .enumerate()
                .filter(|(i, _)| order.contains(i))
                .map(|(_, (_, output))| *output)
                .collect();
            let mut actual = Vec::new();
            reader
                .visit_records(ts, ts + 1, |r| actual.push(r.tokens.output))
                .unwrap();
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected, "session variants={order:?}");
        }
    }

    #[test]
    fn unmatched_response_evidence_is_status_only_not_history_failure() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let path = Path::new("/source");
        let mut context = Context::default();
        for value in [
            json!({"type":"session_meta","payload":{"id":"s"}}),
            json!({"type":"turn_context","payload":{"turn_id":"t","model":"gpt-6.1-sol"}}),
        ] {
            evidence::parse_line(Source::Codex, &value.to_string(), path, 0, &mut context).unwrap();
        }
        let response = json!({"type":"token_usage_record","timestamp":"2026-10-26T01:00:00.123Z","payload":{"response_id":"r","usage":{"input_tokens":100,"output_tokens":10,"total_tokens":110}}});
        let entries =
            evidence::parse_line(Source::Codex, &response.to_string(), path, 10, &mut context)
                .unwrap();
        store
            .apply_batch(path, None, &entries, &checkpoint(100), &[])
            .unwrap();
        store.set_meta("inventory_complete", "1").unwrap();
        let health =
            || super::super::read_health(&store, "[]", true, &Ok(temp.path().join("log"))).unwrap();
        assert_eq!(store.pending_response_count().unwrap(), 1);
        assert!(health().notice.is_none(), "fresh pairing is not corruption");
        store
            .connection
            .execute("UPDATE observations SET observed_at=0", [])
            .unwrap();
        assert!(
            health().notice.is_none(),
            "an interrupted turn's uncounted response stays status-only"
        );
        // Reopening a reader must not turn retained pending evidence into a failure.
        let reader = Store::open_reader(&temp.path().join("usage.sqlite3")).unwrap();
        assert!(
            super::super::read_health(&reader, "[]", true, &Ok(temp.path().join("log")))
                .unwrap()
                .notice
                .is_none()
        );
        drop(reader);
        assert_eq!(store.pending_responses().unwrap().len(), 1);
        let fresh = json!({"type":"token_usage_record","timestamp":"2026-10-26T01:00:01Z","payload":{"response_id":"fresh","usage":{"input_tokens":200,"output_tokens":20,"total_tokens":220}}});
        let entries =
            evidence::parse_line(Source::Codex, &fresh.to_string(), path, 15, &mut context)
                .unwrap();
        store
            .apply_batch(path, Some((1, 100)), &entries, &checkpoint(150), &[])
            .unwrap();
        assert_eq!(store.pending_response_count().unwrap(), 2);
        assert!(health().notice.is_none());
        // A later compaction partner still reconciles the retained evidence.
        let marker = json!({"type":"compacted","timestamp":"2026-10-26T01:00:00.124Z","payload":{"compaction_response_id":"r"}});
        let entries =
            evidence::parse_line(Source::Codex, &marker.to_string(), path, 20, &mut context)
                .unwrap();
        store
            .apply_batch(path, Some((1, 150)), &entries, &checkpoint(200), &[])
            .unwrap();
        assert_eq!(store.pending_response_count().unwrap(), 1);
        assert!(health().notice.is_none());
    }

    #[test]
    fn bundled_sqlite_has_wal_reset_fix_and_store_is_private() {
        assert!(rusqlite::version_number() >= MIN_SQLITE_VERSION);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private/usage.sqlite3");
        let store = Store::open_writer(&path).unwrap();
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(store.status().unwrap()["events"], 0);
    }

    #[test]
    fn transaction_deduplicates_replays_and_replaces_streaming_usage() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let source = Path::new("/example/source.jsonl");
        store
            .apply_batch(source, None, &[item(10)], &checkpoint(100), &[])
            .unwrap();
        store
            .apply_batch(
                source,
                Some((1, 100)),
                &[item(10), item(30)],
                &checkpoint(200),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "observations"), 2);
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 30);
        assert_eq!(store.checkpoint(source).unwrap().unwrap().offset, 200);
        assert!(store.get_meta("last_success").unwrap().is_some());
    }

    #[test]
    fn failure_before_checkpoint_rolls_back_evidence_and_effective_record() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        store.connection.execute_batch("CREATE TRIGGER fail_cursor BEFORE INSERT ON source_files BEGIN SELECT RAISE(ABORT,'injected checkpoint failure'); END;").unwrap();
        let source = Path::new("/example/source.jsonl");
        assert!(
            store
                .apply_batch(source, None, &[item(10)], &checkpoint(100), &[])
                .is_err()
        );
        assert_eq!(count(&store, "observations"), 0);
        assert_eq!(count(&store, "events"), 0);
        assert!(store.checkpoint(source).unwrap().is_none());
        store
            .connection
            .execute_batch("DROP TRIGGER fail_cursor;")
            .unwrap();
        store
            .apply_batch(source, None, &[item(10)], &checkpoint(100), &[])
            .unwrap();
        assert_eq!(count(&store, "events"), 1);
    }

    #[test]
    fn stale_cursor_and_read_only_writes_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        let store = Store::open_writer(&path).unwrap();
        let source = Path::new("/example/source.jsonl");
        store
            .apply_batch(source, None, &[item(10)], &checkpoint(100), &[])
            .unwrap();
        assert!(
            store
                .apply_batch(source, None, &[item(30)], &checkpoint(200), &[])
                .is_err()
        );
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 10);
        let mut reader = Store::open_reader(&path).unwrap();
        assert!(
            reader
                .apply_batch(source, Some((1, 100)), &[], &checkpoint(200), &[])
                .is_err()
        );
        assert!(reader.set_meta("unauthorized", "value").is_err());
        assert!(reader.purge().is_err());
    }

    #[test]
    fn one_collector_readers_share_commits_and_lock_releases_on_drop() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        let owner = Store::open_writer(&path).unwrap();
        assert!(
            Store::open_writer(&path)
                .err()
                .unwrap()
                .starts_with("collector busy")
        );
        let reader = Store::open_reader(&path).unwrap();
        assert_eq!(count(&reader, "events"), 0);
        owner
            .apply_batch(
                Path::new("/example/source.jsonl"),
                None,
                &[item(10)],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        assert_eq!(count(&reader, "events"), 1);
        drop(owner);
        assert!(Store::open_writer(&path).is_ok());
    }

    #[test]
    fn absent_corrupt_and_future_schema_are_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        assert!(Store::open_reader(&path).is_err());
        assert!(!path.exists());
        fs::write(&path, b"not a database").unwrap();
        assert!(Store::open_writer(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"not a database");
        fs::remove_file(&path).unwrap();
        let owner = Store::open_writer(&path).unwrap();
        owner
            .connection
            .pragma_update(None, "user_version", 99)
            .unwrap();
        drop(owner);
        assert!(
            Store::open_writer(&path)
                .err()
                .unwrap()
                .contains("unsupported")
        );
        let raw = Connection::open(&path).unwrap();
        assert_eq!(
            raw.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            99
        );
        raw.pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
        raw.execute(
            "UPDATE metadata SET value='future-normalizer' WHERE key='normalizer_version'",
            [],
        )
        .unwrap();
        drop(raw);
        assert!(
            Store::open_writer(&path)
                .err()
                .unwrap()
                .contains("normalization version")
        );
        assert!(
            Store::open_reader(&path)
                .err()
                .unwrap()
                .contains("normalization version")
        );
        let raw = Connection::open(&path).unwrap();
        assert_eq!(
            raw.query_row(
                "SELECT value FROM metadata WHERE key='normalizer_version'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "future-normalizer"
        );
        let bad_directory = temp.path().join("bad-directory");
        fs::write(&bad_directory, b"unrelated existing file").unwrap();
        assert!(Store::open_writer(&bad_directory.join("usage.sqlite3")).is_err());
        assert_eq!(fs::read(bad_directory).unwrap(), b"unrelated existing file");
    }

    #[test]
    fn v1_migration_preserves_source_less_history_and_a_verified_v1_backup() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        let old = Store::open_writer(&path).unwrap();
        let deleted = temp.path().join("no-longer-present.jsonl");
        let cursor = checkpoint(123);
        old.apply_batch(&deleted, None, &[item(12)], &cursor, &[])
            .unwrap();
        old.connection
            .pragma_update(None, "user_version", 1)
            .unwrap();
        drop(old);
        let before = Store::open_reader(&path).unwrap();
        assert_eq!(before.status().unwrap()["schema"], 1);
        let historical = before.records(0, i64::MAX).unwrap();
        assert_eq!(historical.len(), 1);
        drop(before);
        // A backup failure leaves v1 readable and eligible for a retry.
        let backups = temp.path().join("backups");
        fs::write(&backups, b"occupied").unwrap();
        assert!(Store::open_writer(&path).is_err());
        assert_eq!(
            Store::open_reader(&path).unwrap().status().unwrap()["schema"],
            1
        );
        fs::remove_file(&backups).unwrap();
        let migrated = Store::open_writer(&path).unwrap();
        assert_eq!(migrated.status().unwrap()["schema"], 2);
        assert_eq!(migrated.records(0, i64::MAX).unwrap(), historical);
        assert_eq!(migrated.checkpoint(&deleted).unwrap(), Some(cursor));
        let backup_path = fs::read_dir(backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let restored = temp.path().join("restore.sqlite3");
        Store::open_reader(&backup_path)
            .unwrap()
            .backup(&restored)
            .unwrap();
        let restored = Store::open_reader(&restored).unwrap();
        assert_eq!(restored.status().unwrap()["schema"], 1);
        assert_eq!(restored.records(0, i64::MAX).unwrap(), historical);
    }

    #[test]
    fn verified_backup_survives_purge_and_export_has_only_selected_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        let mut owner = Store::open_writer(&path).unwrap();
        owner
            .apply_batch(
                Path::new("/example/source.jsonl"),
                None,
                &[item(10)],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        let backup = temp.path().join("manual.sqlite3");
        let reader = Store::open_reader(&path).unwrap();
        reader.backup(&backup).unwrap();
        assert!(reader.backup(&backup).is_err());
        assert_eq!(
            Store::open_reader(&backup)
                .unwrap()
                .records(0, i64::MAX)
                .unwrap()
                .len(),
            1
        );
        let export = temp.path().join("export.jsonl");
        reader.export(&export).unwrap();
        let lines: Vec<Value> = fs::read_to_string(&export)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["version"], 1);
        assert_eq!(lines[1]["type"], "observation");
        assert!(reader.export(&export).is_err());
        let automatic = owner.purge().unwrap();
        assert_eq!(count(&owner, "events"), 0);
        assert_eq!(count(&owner, "source_files"), 0);
        assert_eq!(
            Store::open_reader(&automatic)
                .unwrap()
                .records(0, i64::MAX)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn issue_lifecycle_and_range_bounds_are_explicit() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let issue = StoreIssue {
            category: "source".into(),
            message: "unreadable source".into(),
            path: Some("/example/source.jsonl".into()),
            offset: None,
        };
        store.record_issue(&issue).unwrap();
        store.record_issue(&issue).unwrap();
        assert_eq!(store.issue_count().unwrap(), 1);
        assert_eq!(store.unresolved_issues().unwrap()[0]["occurrences"], 2);
        store
            .resolve_issues("/example/source.jsonl", "source")
            .unwrap();
        assert_eq!(store.issue_count().unwrap(), 0);
        store.record_issue(&issue).unwrap();
        store.clear_issues("/example/source.jsonl").unwrap();
        assert_eq!(store.issue_count().unwrap(), 0);
        let item = item(10);
        let ts = item.record.as_ref().unwrap().ts;
        store
            .apply_batch(
                Path::new("/example/source.jsonl"),
                None,
                &[item],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        assert_eq!(store.records(ts, ts + 1).unwrap().len(), 1);
        assert!(store.records(ts - 1, ts).unwrap().is_empty());
    }

    #[test]
    fn publication_tracks_evidence_and_coverage_but_ignores_cursor_only_writes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        let writer = Store::open_writer(&path).unwrap();
        let follower = Store::open_reader(&path).unwrap();
        let source = Path::new("/example/source.jsonl");
        let initial = writer.publication_version().unwrap();
        assert!(initial.0);
        assert_eq!(follower.publication_version().unwrap(), initial);
        let original_db_version = follower.data_version().unwrap();

        writer
            .apply_batch(source, None, &[], &checkpoint(100), &[])
            .unwrap();
        writer.set_meta("heartbeat", "123").unwrap();
        assert_ne!(follower.data_version().unwrap(), original_db_version);
        assert_eq!(writer.publication_version().unwrap(), initial);
        assert_eq!(follower.publication_version().unwrap(), initial);

        writer
            .apply_batch(source, Some((1, 100)), &[item(10)], &checkpoint(200), &[])
            .unwrap();
        let priced = writer.publication_version().unwrap();
        assert_ne!(priced, initial);
        assert_eq!(follower.publication_version().unwrap(), priced);

        writer.set_meta("importing", "1").unwrap();
        let importing = follower.publication_version().unwrap();
        assert_ne!(importing, priced);
        writer.set_meta("importing", "1").unwrap();
        assert_eq!(follower.publication_version().unwrap(), importing);
        writer
            .record_issue(&StoreIssue {
                category: "source_read".into(),
                message: "test issue".into(),
                path: Some(source.to_string_lossy().into_owned()),
                offset: None,
            })
            .unwrap();
        let damaged = follower.publication_version().unwrap();
        assert_ne!(damaged, importing);
        writer
            .resolve_issues("/example/source.jsonl", "source_read")
            .unwrap();
        let repaired = follower.publication_version().unwrap();
        assert_ne!(repaired, damaged);
        writer
            .resolve_issues("/example/source.jsonl", "source_read")
            .unwrap();
        assert_eq!(follower.publication_version().unwrap(), repaired);
    }

    #[test]
    fn explicit_claude_sidechain_relation_does_not_double_count() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let parent = item(30);
        let mut copy = parent.clone();
        copy.key = "sidechain-request".into();
        copy.request = Some("sidechain-request".into());
        copy.sidechain = Some(true);
        copy.preference -= 1i64 << 60;
        copy.canonical = format!("{}-sidechain", copy.canonical);
        for (index, entry) in [copy, parent].into_iter().enumerate() {
            store
                .apply_batch(
                    Path::new("/source"),
                    (index > 0).then_some((1, index as u64)),
                    &[entry],
                    &checkpoint(index as u64 + 1),
                    &[],
                )
                .unwrap();
        }
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 30);
    }

    #[test]
    fn forked_prefix_is_counted_once_in_both_import_orders() {
        let usage = json!({"input_tokens":100,"cached_input_tokens":20,"output_tokens":10,"total_tokens":110});
        let event = json!({"type":"event_msg","timestamp":"2026-10-26T01:00:00.123Z","payload":{"type":"token_count","info":{"last_token_usage":usage,"total_token_usage":usage}}});
        let parse = |session: &str, parent: Option<&str>| {
            let path = PathBuf::from(format!("/source/{session}.jsonl"));
            let mut context = Context::default();
            for value in [
                json!({"type":"session_meta","timestamp":"2026-10-26T01:00:01Z","payload":{"id":session,"forked_from_id":parent}}),
                json!({"type":"turn_context","payload":{"turn_id":"t","model":"gpt-6.1-sol"}}),
            ] {
                evidence::parse_line(Source::Codex, &value.to_string(), &path, 0, &mut context)
                    .unwrap();
            }
            evidence::parse_line(Source::Codex, &event.to_string(), &path, 100, &mut context)
                .unwrap()
                .remove(0)
        };
        let parent = parse("parent", None);
        let child = parse("child", Some("parent"));
        assert_eq!(child.related_key.as_ref(), Some(&parent.key));
        for order in [
            [parent.clone(), child.clone()],
            [child.clone(), parent.clone()],
        ] {
            let temp = tempfile::tempdir().unwrap();
            let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
            for (index, entry) in order.into_iter().enumerate() {
                store
                    .apply_batch(
                        Path::new("/source"),
                        (index > 0).then_some((1, index as u64)),
                        &[entry],
                        &checkpoint(index as u64 + 1),
                        &[],
                    )
                    .unwrap();
            }
            assert_eq!(count(&store, "events"), 1);
            assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.total(), 110);
        }
    }

    #[test]
    fn conflict_after_alias_discovery_preserves_one_prior_contribution() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut first = item(10);
        first.source = "codex".into();
        first.kind = "token_count".into();
        let mut second = item(30);
        second.source = "codex".into();
        second.kind = "token_count".into();
        second.key = "second".into();
        second.offset = 10;
        store
            .apply_batch(
                Path::new("/source"),
                None,
                &[first.clone(), second.clone()],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 2);
        second.related_key = Some(first.key);
        second.canonical.push_str("-linked");
        store
            .apply_batch(
                Path::new("/source"),
                Some((1, 100)),
                &[second],
                &checkpoint(200),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 10);
        assert_eq!(store.issue_count().unwrap(), 1);
    }

    #[test]
    fn disk_full_rolls_back_batch_and_can_retry_without_losing_history() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let source = Path::new("/source");
        store
            .apply_batch(source, None, &[item(10)], &checkpoint(100), &[])
            .unwrap();
        let pages: i64 = store
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap();
        store
            .connection
            .pragma_update(None, "max_page_count", pages)
            .unwrap();
        let mut larger = item(30);
        larger.canonical.push_str(&"x".repeat(128 * 1024));
        let error = store
            .apply_batch(
                source,
                Some((1, 100)),
                &[larger.clone()],
                &checkpoint(200),
                &[],
            )
            .unwrap_err();
        assert!(error.contains("full"), "{error}");
        assert_eq!(store.checkpoint(source).unwrap().unwrap().offset, 100);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 10);
        assert_eq!(count(&store, "observations"), 1);
        store
            .connection
            .pragma_update(None, "max_page_count", i32::MAX)
            .unwrap();
        store
            .apply_batch(source, Some((1, 100)), &[larger], &checkpoint(200), &[])
            .unwrap();
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 30);
    }

    #[test]
    fn backup_failure_prevents_purge_and_preserves_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        store
            .apply_batch(
                Path::new("/source"),
                None,
                &[item(10)],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        fs::write(temp.path().join("backups"), "existing unrelated file").unwrap();
        assert!(store.purge().is_err());
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(
            fs::read_to_string(temp.path().join("backups")).unwrap(),
            "existing unrelated file"
        );
        assert!(
            store
                .backup(&temp.path().join("missing/backup.sqlite3"))
                .is_err()
        );
        assert_eq!(count(&store, "events"), 1);
    }

    #[test]
    #[ignore = "invoked only by the process-crash recovery test"]
    fn crash_writer_child() {
        let Some(path) = std::env::var_os("TAS_USAGE_TEST_CRASH_DB") else {
            return;
        };
        let store = Store::open_writer(Path::new(&path)).unwrap();
        store
            .apply_batch(
                Path::new("/source"),
                Some((1, 100)),
                &[item(30)],
                &checkpoint(200),
                &[],
            )
            .unwrap();
        panic!("crash failpoint did not terminate child");
    }

    #[test]
    fn abrupt_process_exit_preserves_committed_event_and_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usage.sqlite3");
        {
            let store = Store::open_writer(&path).unwrap();
            store
                .apply_batch(
                    Path::new("/source"),
                    None,
                    &[item(10)],
                    &checkpoint(100),
                    &[],
                )
                .unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "usage::history::store::tests::crash_writer_child",
            ])
            .env("TAS_USAGE_TEST_CRASH_DB", &path)
            .env("TAS_USAGE_TEST_CRASH_BEFORE_CURSOR", "1")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(86),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let store = Store::open_writer(&path).unwrap();
        assert_eq!(
            store
                .checkpoint(Path::new("/source"))
                .unwrap()
                .unwrap()
                .offset,
            100
        );
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 10);
        assert_eq!(count(&store, "observations"), 1);
        store
            .apply_batch(
                Path::new("/source"),
                Some((1, 100)),
                &[item(30)],
                &checkpoint(200),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 30);
    }

    #[test]
    fn expired_maintenance_deadlines_remove_incomplete_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let deadline = std::time::Instant::now() - Duration::from_secs(1);
        let backup = temp.path().join("timeout-backup.sqlite3");
        assert!(
            store
                .backup_until(&backup, deadline)
                .unwrap_err()
                .contains("timed out")
        );
        assert!(!backup.exists());
        let export = temp.path().join("timeout-export.jsonl");
        assert!(
            store
                .export_until(&export, deadline)
                .unwrap_err()
                .contains("timed out")
        );
        assert!(!export.exists());
        assert!(store.status().is_ok());
    }

    #[test]
    fn canonical_dedup_retains_newly_proven_response_association() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut context = Context::default();
        let path = Path::new("/source");
        let parse = |value: Value, offset, context: &mut Context| {
            evidence::parse_line(Source::Codex, &value.to_string(), path, offset, context).unwrap()
        };
        let setup = |context: &mut Context| {
            parse(
                json!({"type":"session_meta","payload":{"id":"s"}}),
                0,
                context,
            );
            parse(
                json!({"type":"turn_context","payload":{"turn_id":"t","model":"gpt-6.1-sol"}}),
                1,
                context,
            );
        };
        let usage = json!({"input_tokens":100,"cached_input_tokens":20,"output_tokens":10,"total_tokens":110});
        let response = json!({"type":"token_usage_record","timestamp":"2026-10-26T01:00:00.123Z","payload":{"response_id":"r","usage":usage,"thread_token_usage":usage}});
        setup(&mut context);
        let first_response = parse(response.clone(), 10, &mut context).remove(0);
        let marker=parse(json!({"type":"compacted","timestamp":"2026-10-26T01:00:00.124Z","payload":{"compaction_response_id":"r"}}),20,&mut context).remove(0);
        store
            .apply_batch(
                path,
                None,
                &[first_response.clone(), marker],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        assert_eq!(store.pending_response_count().unwrap(), 0);
        let mut late_context = Context::default();
        setup(&mut late_context);
        let token=parse(json!({"type":"event_msg","timestamp":"2026-10-26T01:00:00.123Z","payload":{"type":"token_count","info":{"last_token_usage":usage,"total_token_usage":usage}}}),30,&mut late_context).remove(0);
        store
            .apply_batch(path, Some((1, 100)), &[token], &checkpoint(200), &[])
            .unwrap();
        assert_eq!(count(&store, "events"), 2);
        let revised_response = parse(response, 10, &mut late_context).remove(0);
        assert_eq!(first_response.canonical, revised_response.canonical);
        assert!(first_response.related_key.is_none());
        assert!(revised_response.related_key.is_some());
        store
            .apply_batch(
                path,
                Some((1, 200)),
                &[revised_response],
                &checkpoint(300),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(count(&store, "observations"), 3);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.total(), 110);
        assert!(store.pending_responses().unwrap().is_empty());
    }

    #[test]
    fn canonical_hash_collisions_do_not_merge_distinct_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let first = item(10);
        let second = item(30);
        store
            .apply_batch(
                Path::new("/source"),
                None,
                std::slice::from_ref(&first),
                &checkpoint(100),
                &[],
            )
            .unwrap();
        // Force the lookup accelerator to collide; exact canonical comparison
        // must still preserve both distinct versions.
        store
            .connection
            .execute(
                "UPDATE observations SET canonical_hash=?1",
                [canonical_hash(&second.canonical)],
            )
            .unwrap();
        store
            .apply_batch(
                Path::new("/source"),
                Some((1, 100)),
                std::slice::from_ref(&second),
                &checkpoint(200),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "observations"), 2);
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.output, 30);
        store
            .connection
            .execute(
                "UPDATE observations SET canonical_hash=?1 WHERE canonical=?2",
                params![canonical_hash(&first.canonical), first.canonical],
            )
            .unwrap();
        store
            .apply_batch(
                Path::new("/source"),
                Some((1, 200)),
                &[first, second],
                &checkpoint(300),
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "observations"), 2);
        let duplicate: Option<String> = store
            .connection
            .query_row(
                "SELECT json_extract(evidence,'$.canonical') FROM observations LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(duplicate.is_none());
        assert!(
            store.storage_metrics().unwrap()["canonical_bytes"]
                .as_i64()
                .unwrap()
                > 0
        );
    }
    #[test]
    fn rewritten_counter_identity_keeps_prior_usage_once_across_later_batches() {
        let parse = |total: u64, turn: &str| {
            let mut context = Context::default();
            for value in [
                json!({"type":"session_meta","payload":{"id":"session"}}),
                json!({"type":"turn_context","payload":{"turn_id":turn,"model":"gpt-6.1-sol"}}),
            ] {
                evidence::parse_line(
                    Source::Codex,
                    &value.to_string(),
                    Path::new("/source"),
                    0,
                    &mut context,
                )
                .unwrap();
            }
            evidence::parse_line(Source::Codex,&json!({"type":"event_msg","timestamp":"2026-10-26T01:00:00.123Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":100,"output_tokens":10},"total_token_usage":{"input_tokens":total,"output_tokens":10}}}}).to_string(),Path::new("/source"),50,&mut context).unwrap().remove(0)
        };
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        store
            .apply_batch(
                Path::new("/source"),
                None,
                &[parse(100, "turn")],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        // A prior rewrite batch already committed the new generation.
        let mut rewritten = checkpoint(10);
        rewritten.generation = 2;
        store
            .apply_batch(Path::new("/source"), Some((1, 100)), &[], &rewritten, &[])
            .unwrap();
        rewritten.offset = 100;
        store
            .apply_batch(
                Path::new("/source"),
                Some((2, 10)),
                &[parse(200, "turn")],
                &rewritten,
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 1);
        assert_eq!(store.records(0, i64::MAX).unwrap()[0].tokens.total(), 110);
        assert_eq!(store.issue_count().unwrap(), 1);
        // Different turn IDs at that location are distinct usage.
        rewritten.generation = 3;
        store
            .apply_batch(
                Path::new("/source"),
                Some((2, 100)),
                &[parse(300, "different-turn")],
                &rewritten,
                &[],
            )
            .unwrap();
        assert_eq!(count(&store, "events"), 2);
    }
    #[test]
    fn aggregation_projection_preserves_pricing_fields_without_decoding_identity() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        store
            .apply_batch(
                Path::new("/source/ds"),
                None,
                &[item(10)],
                &checkpoint(100),
                &[],
            )
            .unwrap();
        let mut context = Context::default();
        let source = Path::new("/source/codex");
        for value in [
            json!({"type":"session_meta","payload":{"id":"s","creator_account_id":"account"}}),
            json!({"type":"turn_context","payload":{"turn_id":"large-identity".repeat(8000),"model":"gpt-6.1-sol","service_tier":"fast"}}),
        ] {
            evidence::parse_line(Source::Codex, &value.to_string(), source, 0, &mut context)
                .unwrap();
        }
        let entries=evidence::parse_line(Source::Codex,&json!({"type":"event_msg","timestamp":"2026-10-26T01:02:03.123Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10},"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10}}}}).to_string(),source,100,&mut context).unwrap();
        store
            .apply_batch(source, None, &entries, &checkpoint(200), &[])
            .unwrap();
        let full = store.records(0, i64::MAX).unwrap();
        assert_eq!(full.len(), 2);
        assert!(
            full.iter()
                .any(|r| matches!(&r.id,RecordId::Codex{identity,..} if identity.len()>100_000))
        );
        let mut projected = Vec::new();
        store
            .visit_records(0, i64::MAX, |r| projected.push(r))
            .unwrap();
        for original in &full {
            let read = projected
                .iter()
                .find(|r| r.codex == original.codex && r.family == original.family)
                .unwrap();
            assert_eq!(read.tokens, original.tokens);
            assert_eq!(read.ts, original.ts);
            assert!(matches!(&read.id,RecordId::Codex{identity,..} if identity.is_empty()));
        }
        let now = full[0].ts + 60;
        let summarize = |records: &[Record]| {
            let mut codex = metering::empty_snapshot(now, 0, false);
            let mut ds = crate::usage::Spend::default();
            let mut cost = 0;
            for record in records {
                if record.codex.is_some() {
                    metering::add_record(&mut codex, record);
                } else {
                    cost += crate::usage::add_record(&mut ds, record);
                }
            }
            (codex, ds.tokens, cost)
        };
        assert_eq!(summarize(&full), summarize(&projected));
    }
    #[test]
    #[ignore = "explicit synthetic health-query benchmark; temporary data only"]
    fn health_query_scale_benchmark() {
        let count: usize = std::env::var("TAS_USAGE_BENCH_EVENTS")
            .expect("explicit size required")
            .parse()
            .unwrap();
        assert!(count <= 1_500_000);
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let mut sample = serde_json::to_value(item(10)).unwrap();
        sample.as_object_mut().unwrap().remove("canonical");
        sample["source"] = json!("codex");
        sample["session"] = json!("synthetic");
        sample["source_path"] = json!("/synthetic");
        let fixture = serde_json::to_string(&sample).unwrap();
        store.connection.execute("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<?1) INSERT INTO observations(event_key,canonical,canonical_hash,evidence,source_path,source_offset,observed_at,related_key) SELECT 'event-'||n,'facts-'||n,n,json_set(?2,'$.kind',CASE WHEN n%20=0 THEN 'token_usage_record' ELSE 'token_count' END,'$.parent_session',CASE WHEN n%20=1 THEN 'parent' ELSE NULL END),'/synthetic',n,0,CASE WHEN n%20=1 THEN json_array('codex_count','parent','turn',0,n) ELSE NULL END FROM seq",params![count as i64,fixture]).unwrap();
        store.connection.execute("INSERT INTO events(event_key,ts,record,observation_id,preference) SELECT event_key,0,'{}',id,0 FROM observations WHERE id%20<>0",[]).unwrap();
        let plan = |sql: &str| {
            let mut statement = store
                .connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap()
        };
        let pending_plan = plan(PENDING_RESPONSES);
        let parent_plan = plan(UNRESOLVED_PARENTS);
        assert!(
            pending_plan
                .iter()
                .any(|p| p.contains("observations_pending_response"))
        );
        assert!(
            parent_plan
                .iter()
                .any(|p| p.contains("observations_parent_link"))
        );
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            assert_eq!(store.pending_response_count().unwrap(), count as u64 / 20);
            assert_eq!(
                store.unresolved_parent_count().unwrap(),
                (count as u64).div_ceil(20)
            );
            times.push(start.elapsed().as_micros());
        }
        times.sort();
        println!(
            "{}",
            json!({"health_fixture_observations":count,"pending_responses":count/20,"unresolved_parents":count.div_ceil(20),"both_health_queries_p50_us":times[10],"both_health_queries_p95_us":times[19],"pending_plan":pending_plan,"parent_plan":parent_plan})
        );
    }
    #[test]
    fn paired_parent_response_resolves_fork_alias_without_child_self_matching() {
        let usage = json!({"input_tokens":100,"cached_input_tokens":20,"output_tokens":10,"total_tokens":110});
        let parse = |session: &str, parent: Option<&str>, response: bool| {
            let path = PathBuf::from(format!("/source/{session}.jsonl"));
            let mut context = Context::default();
            for value in [
                json!({"type":"session_meta","timestamp":"2026-10-26T01:00:01Z","payload":{"id":session,"forked_from_id":parent}}),
                json!({"type":"turn_context","payload":{"turn_id":"t","model":"gpt-6.1-sol"}}),
            ] {
                evidence::parse_line(Source::Codex, &value.to_string(), &path, 0, &mut context)
                    .unwrap();
            }
            let mut result = Vec::new();
            if response {
                result.extend(evidence::parse_line(Source::Codex,&json!({"type":"token_usage_record","timestamp":"2026-10-26T01:00:00.123Z","payload":{"response_id":"r","usage":usage,"thread_token_usage":usage}}).to_string(),&path,10,&mut context).unwrap());
            }
            result.extend(evidence::parse_line(Source::Codex,&json!({"type":"event_msg","timestamp":"2026-10-26T01:00:00.123Z","payload":{"type":"token_count","info":{"last_token_usage":usage,"total_token_usage":usage}}}).to_string(),&path,20,&mut context).unwrap());
            (path, result)
        };
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        for name in ["child-one", "child-two"] {
            let (path, entries) = parse(name, Some("parent"), false);
            store
                .apply_batch(&path, None, &entries, &checkpoint(100), &[])
                .unwrap();
        }
        assert_eq!(store.unresolved_parent_count().unwrap(), 2);
        // Cache the missing links on both connections before the late parent arrives.
        let reader = Store::open_reader(&store.path).unwrap();
        for db in [&store, &reader] {
            assert_eq!(db.cached_unresolved_parent_count().unwrap(), 2);
        }
        let (path, parent) = parse("parent", None, true);
        store
            .apply_batch(&path, None, &parent, &checkpoint(100), &[])
            .unwrap();
        assert_eq!(store.unresolved_parent_count().unwrap(), 0);
        for db in [&store, &reader] {
            assert_eq!(db.cached_unresolved_parent_count().unwrap(), 0);
        }
        assert_eq!(store.pending_response_count().unwrap(), 0);
        assert_eq!(count(&store, "events"), 1);
    }
}

#[derive(Clone, Debug)]
pub(super) struct StoreIssue {
    pub category: String,
    pub message: String,
    pub path: Option<String>,
    pub offset: Option<u64>,
}

struct CollectorLock(File);

impl CollectorLock {
    fn acquire(path: &Path) -> Result<Self> {
        let file = private_options()
            .read(true)
            .write(true)
            .create(true)
            .open(path)
            .map_err(|e| format!("collector lock: {e}"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                return Err(
                    "collector busy: stop active sidebars before destructive maintenance".into(),
                );
            }
            return Err(format!("collector lock: {error}"));
        }
        Ok(Self(file))
    }
}

impl Drop for CollectorLock {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

struct DeferredObservation {
    stamp: Option<super::schedule::Stamp>,
    retry_at: u64,
}

#[derive(Default)]
struct SpoolState {
    available: Option<bool>,
    deferred: BTreeMap<PathBuf, DeferredObservation>,
}

#[derive(Clone, Copy)]
struct ParentCount {
    publication: (bool, i64),
    data_version: i64,
    count: u64,
}

pub(super) struct Store {
    confirmations: Confirmations,
    spool: std::cell::RefCell<SpoolState>,
    parent_count: std::cell::Cell<Option<ParentCount>>,
    connection: Connection,
    path: PathBuf,
    _lock: Option<CollectorLock>,
    pub(super) snapshot: std::cell::RefCell<Option<super::CachedSnapshot>>,
}

/// Stable FNV-1a is a lookup accelerator only. Equality always compares the
/// complete canonical evidence, so collisions cannot merge distinct usage.
fn canonical_hash(value: &str) -> i64 {
    value.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    }) as i64
}

fn same_source_locator(prior: &Value, incoming: &Evidence) -> bool {
    prior.get("source_path").and_then(Value::as_str) == Some(incoming.source_path.as_str())
        && prior.get("source").and_then(Value::as_str) == Some(incoming.source.as_str())
        && prior.get("kind").and_then(Value::as_str) == Some(incoming.kind.as_str())
        && prior.get("raw_ts").and_then(Value::as_str) == Some(incoming.raw_ts.as_str())
        && [
            ("session", incoming.session.as_deref()),
            ("turn", incoming.turn.as_deref()),
            ("message", incoming.message.as_deref()),
            ("request", incoming.request.as_deref()),
            ("response", incoming.response.as_deref()),
        ]
        .into_iter()
        .all(|(field, value)| prior.get(field).and_then(Value::as_str) == value)
}

fn sql(error: rusqlite::Error) -> String {
    format!("usage database: {error}")
}

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    options
}

fn private_directory(path: &Path) -> Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("usage directory must be a real directory".into());
        }
    } else {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|e| format!("create usage directory: {e}"))?;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("protect usage directory: {e}"))
}

fn validate(connection: &Connection) -> Result<i64> {
    let identity: i64 = connection
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .map_err(sql)?;
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql)?;
    if identity != APPLICATION_ID {
        return Err("unrecognized usage database; original file preserved".into());
    }
    if version != 1 && version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported usage database schema {version}; expected {SCHEMA_VERSION}; original file preserved"
        ));
    }
    let normalizer: Option<String> = connection
        .query_row(
            "SELECT value FROM metadata WHERE key='normalizer_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    if normalizer.as_deref() != Some(NORMALIZER_VERSION) {
        return Err("unsupported usage normalization version; backed-up migration required".into());
    }
    Ok(version)
}

impl Store {
    /// A cursor advance or heartbeat cannot change a usage snapshot.
    pub(super) fn publication_version(&self) -> Result<(bool, i64)> {
        if let Some(revision) = self.get_meta("usage_publication_revision")? {
            Ok((
                true,
                revision
                    .parse()
                    .map_err(|_| "invalid usage publication revision")?,
            ))
        } else {
            // Older writers do not distinguish evidence and cursor writes.
            self.data_version().map(|version| (false, version))
        }
    }

    fn advance_publication(connection: &Connection) -> Result<()> {
        connection
            .execute(
                "INSERT INTO metadata(key,value) VALUES('usage_publication_revision','1')
             ON CONFLICT(key) DO UPDATE SET value=CAST(metadata.value AS INTEGER)+1",
                [],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// Commit a snapshot-relevant mutation and its revision together.
    fn publication_write(&self, write: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        let tx = self.connection.unchecked_transaction().map_err(sql)?;
        let before = tx.total_changes();
        write(&tx)?;
        if tx.total_changes() != before {
            Self::advance_publication(&tx)?;
        }
        tx.commit().map_err(sql)
    }

    /// Changes committed by another connection (used by reader sidebars).
    pub(super) fn data_version(&self) -> Result<i64> {
        self.connection
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .map_err(sql)
    }

    pub(super) fn open_writer(path: &Path) -> Result<Self> {
        if rusqlite::version_number() < MIN_SQLITE_VERSION {
            return Err("SQLite 3.51.3 or newer is required".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or("usage database needs a parent directory")?;
        private_directory(parent)?;
        let lock = CollectorLock::acquire(&path.with_extension("lock"))?;
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Err("usage database must be a regular file".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::create_database(path)?
            }
            Err(error) => return Err(format!("inspect usage database: {error}")),
        }
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(sql)?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(sql)?;
        let version = validate(&connection)?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(sql)?;
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(sql)?;
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .map_err(sql)?;
        let mode: String = connection
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(sql)?;
        let synchronous: i64 = connection
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .map_err(sql)?;
        let foreign_keys: i64 = connection
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .map_err(sql)?;
        if mode != "wal" || synchronous != 2 || foreign_keys != 1 {
            return Err("usage database durability settings were not applied".into());
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        let store = Self {
            connection,
            path: path.to_path_buf(),
            confirmations: Confirmations::load(path),
            spool: Default::default(),
            parent_count: Default::default(),
            _lock: Some(lock),
            snapshot: Default::default(),
        };
        if version == 1 {
            // v2 extends serialized records. Existing rows and checkpoints are
            // already valid; preserve them even when original logs are gone.
            store.maintenance_backup("schema-v2")?;
            let tx = store.connection.unchecked_transaction().map_err(sql)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(sql)?;
            tx.commit().map_err(sql)?;
        }
        // Early v2 writers treated ordinary unmeasured DSH attempts as
        // persistent failures. Keep their observations and window coverage.
        store.connection.execute(
            "INSERT OR IGNORE INTO metadata(key,value) VALUES('usage_publication_revision','0')",
            [],
        ).map_err(sql)?;
        store.publication_write(|tx| {
            tx.execute(
                "UPDATE issues SET resolved=1 WHERE resolved=0 AND category='metering' AND message=?1",
                [super::dsh_event::MISSING_USAGE],
            ).map_err(sql)?;
            Self::repair_provenance(tx)
        })?;
        Ok(store)
    }

    pub(super) fn open_reader(path: &Path) -> Result<Self> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(sql)?;
        validate(&connection)?;
        Ok(Self {
            connection,
            path: path.to_path_buf(),
            confirmations: Confirmations::load(path),
            spool: Default::default(),
            parent_count: Default::default(),
            _lock: None,
            snapshot: Default::default(),
        })
    }

    /// Publish only a complete initial schema. A killed first launch may leave
    /// an unused private staging file, never an empty authoritative database.
    fn create_database(path: &Path) -> Result<()> {
        let temporary = path.with_extension(format!(
            "creating-{}-{}",
            std::process::id(),
            crate::time::now_epoch_millis()
        ));
        drop(
            private_options()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|e| format!("create initial database: {e}"))?,
        );
        let result = (|| {
            let connection =
                Connection::open_with_flags(&temporary, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(sql)?;
            Self::initialize(&connection)?;
            connection.close().map_err(|(_, error)| sql(error))?;
            File::open(&temporary)
                .and_then(|file| file.sync_all())
                .map_err(|e| format!("sync initial database: {e}"))?;
            // hard_link publishes without replacing an independently created file.
            fs::hard_link(&temporary, path)
                .map_err(|e| format!("publish initial database: {e}"))?;
            if let Some(parent) = path.parent() {
                File::open(parent)
                    .and_then(|file| file.sync_all())
                    .map_err(|e| format!("sync database directory: {e}"))?;
            }
            Ok(())
        })();
        let _ = fs::remove_file(temporary);
        result
    }

    fn initialize(connection: &Connection) -> Result<()> {
        connection.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE metadata(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO metadata(key,value) VALUES('normalizer_version','1');
            CREATE TABLE source_files(path TEXT PRIMARY KEY, generation INTEGER NOT NULL, offset INTEGER NOT NULL, checkpoint TEXT NOT NULL);
            CREATE TABLE observations(id INTEGER PRIMARY KEY, event_key TEXT NOT NULL, canonical TEXT NOT NULL, canonical_hash INTEGER NOT NULL, evidence TEXT NOT NULL, source_path TEXT NOT NULL, source_offset INTEGER NOT NULL, observed_at INTEGER NOT NULL, related_key TEXT);
            CREATE INDEX observations_by_event ON observations(event_key);
            CREATE INDEX observations_by_hash ON observations(canonical_hash);
            CREATE INDEX observations_by_locator ON observations(source_path,source_offset);
            CREATE INDEX observations_by_related ON observations(related_key);
            CREATE INDEX observations_pending_response ON observations(event_key,related_key) WHERE json_extract(evidence,'$.kind')='token_usage_record';
            CREATE INDEX observations_parent_link ON observations(related_key) WHERE json_extract(evidence,'$.kind')='token_count' AND json_extract(evidence,'$.parent_session') IS NOT NULL;
            CREATE INDEX observations_by_message_session ON observations(json_extract(evidence,'$.message'),json_extract(evidence,'$.session')) WHERE json_extract(evidence,'$.message') IS NOT NULL;
            CREATE TABLE events(event_key TEXT PRIMARY KEY, ts INTEGER NOT NULL, record TEXT NOT NULL, observation_id INTEGER NOT NULL REFERENCES observations(id), preference INTEGER NOT NULL);
            CREATE INDEX events_by_time ON events(ts);
            CREATE TABLE issues(issue_key TEXT PRIMARY KEY, category TEXT NOT NULL, message TEXT NOT NULL, path TEXT, offset INTEGER, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL, occurrences INTEGER NOT NULL DEFAULT 1, resolved INTEGER NOT NULL DEFAULT 0);
            PRAGMA application_id=1413567317;
            PRAGMA user_version=2;
            COMMIT;") .map_err(sql)?;
        validate(connection).map(|_| ())
    }

    pub(super) fn checkpoint(&self, path: &Path) -> Result<Option<FileCheckpoint>> {
        let raw: Option<String> = self
            .connection
            .query_row(
                "SELECT checkpoint FROM source_files WHERE path=?1",
                [path.to_string_lossy().as_ref()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        raw.map(|v| serde_json::from_str(&v).map_err(|e| format!("invalid stored checkpoint: {e}")))
            .transpose()
    }

    pub(super) fn apply_batch(
        &self,
        path: &Path,
        expected: Option<(u64, u64)>,
        evidence: &[Evidence],
        checkpoint: &FileCheckpoint,
        issues: &[StoreIssue],
    ) -> Result<()> {
        self.apply_dsh_batch(path, expected, evidence, checkpoint, issues, None)
    }

    /// The last inherited seed marker can move forward when a fork carries
    /// another fork's prefix. Retire exactly that session's inherited events.
    /// Keep the cut so an older copy cannot later resurrect those charges.
    fn exclude_inherited(tx: &Connection, session: &str, cut: u64) -> Result<()> {
        let key = format!("dsh_inherited:{session}");
        let cut = i64::try_from(cut).map_err(|_| "invalid DSH inherited sequence")?;
        tx.execute(
            "INSERT INTO metadata(key,value) VALUES(?1,CAST(?2 AS TEXT))
            ON CONFLICT(key) DO UPDATE SET value=excluded.value
            WHERE CAST(metadata.value AS INTEGER) < ?2",
            params![key, cut],
        )
        .map_err(sql)?;
        let mut prefix = json!(["dsh", session]).to_string();
        prefix.pop(); // Strip the closing bracket. A sequence follows the comma.
        let lower = format!("{prefix},");
        let upper = format!("{prefix}-");
        tx.execute("DELETE FROM events WHERE event_key IN
            (SELECT event_key FROM observations WHERE event_key>=?1 AND event_key<?2 AND source_offset<=?3)",
            params![lower, upper, cut]).map_err(sql)?;
        tx.execute("UPDATE issues SET resolved=1 WHERE category='metering' AND (path,offset) IN
            (SELECT source_path,source_offset FROM observations WHERE event_key>=?1 AND event_key<?2 AND source_offset<=?3)",
            params![lower, upper, cut]).map_err(sql)?;
        tx.execute(
            "DELETE FROM observations WHERE event_key>=?1 AND event_key<?2 AND source_offset<=?3",
            params![lower, upper, cut],
        )
        .map_err(sql)?;
        Ok(())
    }

    pub(super) fn apply_dsh_batch(
        &self,
        path: &Path,
        expected: Option<(u64, u64)>,
        evidence: &[Evidence],
        checkpoint: &FileCheckpoint,
        issues: &[StoreIssue],
        inherited_cut: Option<(&str, u64)>,
    ) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        let generation =
            i64::try_from(checkpoint.generation).map_err(|_| "generation exceeds SQLite range")?;
        let offset = i64::try_from(checkpoint.offset).map_err(|_| "offset exceeds SQLite range")?;
        let transaction = self.connection.unchecked_transaction().map_err(sql)?;
        let before = transaction.total_changes();
        let path = path.to_string_lossy();
        let current: Option<(i64, i64)> = transaction
            .query_row(
                "SELECT generation,offset FROM source_files WHERE path=?1",
                [path.as_ref()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        let current = current.map(|(g, o)| (g as u64, o as u64));
        if current != expected {
            return Err("usage checkpoint changed; batch was not applied".into());
        }
        if let Some(super::exec_start::Start::Exec {
            session,
            turn,
            account,
        }) = &checkpoint.codex_start
        {
            // One session has one initial execution. Conflicting starts revoke
            // the inference permanently, irrespective of replay order.
            transaction
                .execute(
                    "INSERT INTO metadata(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value='null'
                 WHERE metadata.value<>excluded.value AND metadata.value<>'null'",
                    params![
                        format!("codex_exec:{session}"),
                        json!([turn, account]).to_string()
                    ],
                )
                .map_err(sql)?;
        }
        if let Some((session, cut)) = inherited_cut {
            Self::exclude_inherited(&transaction, session, cut)?;
        }
        let now = crate::time::now_epoch_secs() as i64;
        if current.is_some_and(|(generation, _)| generation != checkpoint.generation) {
            transaction
                .execute(
                    "UPDATE issues SET resolved=1 WHERE path=?1 AND category='source_parse' AND resolved=0",
                    [path.as_ref()],
                )
                .map_err(sql)?;
        }
        Self::apply_evidence(&transaction, &path, evidence, checkpoint.offset, now)?;
        for issue in issues {
            Self::issue_on(&transaction, issue, now)?;
        }
        if transaction.total_changes() != before {
            Self::advance_publication(&transaction)?;
        }
        #[cfg(test)]
        if std::env::var_os("TAS_USAGE_TEST_CRASH_BEFORE_CURSOR").is_some() {
            // Test only: force dirty pages into WAL, then kill the process
            // without running Rust destructors or SQLite rollback.
            transaction.cache_flush().map_err(sql)?;
            unsafe { libc::_exit(86) };
        }
        let encoded = serde_json::to_string(checkpoint).map_err(|e| e.to_string())?;
        transaction.execute("INSERT INTO source_files(path,generation,offset,checkpoint) VALUES(?1,?2,?3,?4) ON CONFLICT(path) DO UPDATE SET generation=excluded.generation,offset=excluded.offset,checkpoint=excluded.checkpoint", params![path.as_ref(),generation,offset,encoded]).map_err(sql)?;
        transaction.execute("INSERT INTO metadata(key,value) VALUES('last_success',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [now.to_string()]).map_err(sql)?;
        transaction.commit().map_err(sql)
    }

    fn apply_evidence(
        transaction: &Connection,
        path: &str,
        evidence: &[Evidence],
        batch_offset: u64,
        now: i64,
    ) -> Result<()> {
        if evidence.is_empty() {
            return Ok(());
        }
        let mut affected = std::collections::BTreeSet::new();
        let mut revision_keys = std::collections::HashSet::new();
        // A DSH batch belongs to exactly one session file.
        let inherited: Option<u64> = if let Some(session) = evidence
            .first()
            .filter(|e| e.source == "dsh")
            .and_then(|e| e.session.as_deref())
        {
            transaction
                .query_row(
                    "SELECT CAST(value AS INTEGER) FROM metadata WHERE key=?1",
                    [format!("dsh_inherited:{session}")],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(sql)?
                .map(u64::try_from)
                .transpose()
                .map_err(|_| "negative DSH inherited sequence")?
        } else {
            None
        };
        // Compile repeated queries once per batch. Replays can skip the
        // source revision lookup and insert entirely.
        let prepare = |query| transaction.prepare(query).map_err(sql);
        let mut find_existing = prepare(
            "SELECT id,event_key FROM observations
             WHERE canonical_hash=?1 AND canonical=?2 AND (
                ?4 IS NULL OR
                (event_key=?3 AND (related_key IS NULL OR related_key IN (event_key,?4)
                    OR json_extract(evidence,'$.related_key')=?4)) OR
                (event_key=?4 AND (related_key IS NULL OR related_key IN (event_key,?3)))
             ) LIMIT 1",
        )?;
        let mut insert_statements = None;
        for item in evidence {
            if inherited.is_some_and(|cut| item.offset <= cut) {
                continue;
            }
            let mut related_key = item.related_key.clone();
            let hash = canonical_hash(&item.canonical);
            // A repeated observation may now prove a count/response link.
            // Reuse either orientation of the same edge, or fill an empty
            // endpoint. A different proven pair needs its own observation
            // when both endpoints are occupied. Never erase an existing link.
            // A source revision links to its predecessor in the column, but
            // retains the original pair in its encoded evidence on replay.
            let existing: Option<(i64, String)> = find_existing
                .query_row(
                    params![hash, item.canonical, item.key, item.related_key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sql)?;
            if let Some((id, stored_key)) = existing {
                if let Some(link) = &item.related_key {
                    let opposite = if stored_key == *link { &item.key } else { link };
                    transaction
                        .execute(
                            "UPDATE observations SET related_key=?2 WHERE id=?1
                         AND event_key<>?2 AND (related_key IS NULL OR related_key=event_key)",
                            params![id, opposite],
                        )
                        .map_err(sql)?;
                }
            } else {
                let source_offset =
                    i64::try_from(item.offset).map_err(|_| "source offset exceeds SQLite range")?;
                let (candidates, insert_observation) = match &mut insert_statements {
                    Some(statements) => statements,
                    None => insert_statements.insert((
                        prepare(
                            "SELECT event_key,evidence FROM observations
                             WHERE source_path=?1 AND source_offset=?2 AND event_key<>?3 AND canonical<>?4
                             ORDER BY id",
                        )?,
                        prepare(
                            "INSERT INTO observations(event_key,canonical,canonical_hash,evidence,
                                source_path,source_offset,observed_at,related_key)
                             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                        )?,
                    )),
                };
                let rows = candidates
                    .query_map(
                        params![path, source_offset, item.key, item.canonical],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .map_err(sql)?;
                for row in rows {
                    let (prior_key, raw) = row.map_err(sql)?;
                    let prior: Value = serde_json::from_str(&raw)
                        .map_err(|e| format!("invalid stored metering evidence: {e}"))?;
                    if same_source_locator(&prior, item) {
                        related_key = Some(prior_key);
                        revision_keys.insert(item.key.clone());
                        Self::issue_on(transaction,&StoreIssue{category:"source_revision".into(),message:"metering identity changed at the same source location; prior usage retained".into(),path:Some(path.to_string()),offset:Some(item.offset)},now)?;
                        break;
                    }
                }
                let mut encoded = serde_json::to_value(item).map_err(|e| e.to_string())?;
                encoded
                    .as_object_mut()
                    .ok_or("metering evidence is not an object")?
                    .remove("canonical");
                let encoded = serde_json::to_string(&encoded).map_err(|e| e.to_string())?;
                insert_observation
                    .execute(params![
                        item.key,
                        item.canonical,
                        hash,
                        encoded,
                        path,
                        source_offset,
                        now,
                        related_key
                    ])
                    .map_err(sql)?;
            }
            affected.insert(item.key.clone());
            if let Some(key) = &related_key {
                affected.insert(key.clone());
            }
            // A canceled or failed DSH stream can end before the provider
            // reports counters. Its record still marks the window incomplete.
            if let Some(message) = &item.issue
                && !(item.source == "dsh" && message == super::dsh_event::MISSING_USAGE)
            {
                Self::issue_on(
                    transaction,
                    &StoreIssue {
                        category: "metering".into(),
                        message: message.clone(),
                        path: Some(path.to_string()),
                        offset: Some(item.offset),
                    },
                    now,
                )?;
            }
        }
        // Free SQLite's statement buffers before preparing the reconciliation queries.
        drop((find_existing, insert_statements));
        let mut observations = prepare(
            "SELECT id,canonical,evidence,related_key FROM observations
             WHERE event_key=?1 OR related_key=?1 ORDER BY id",
        )?;
        let mut claude_links = None;
        let mut delete_event = prepare("DELETE FROM events WHERE event_key=?1")?;
        let mut insert_event = prepare(
            "INSERT INTO events(event_key,ts,record,observation_id,preference)
             VALUES(?1,?2,?3,?4,?5)",
        )?;
        let mut reconciled = std::collections::HashSet::new();
        for key in affected {
            if reconciled.contains(&key) {
                continue;
            }
            let mut group = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut keys = std::collections::BTreeSet::from([key]);
            let mut loaded = std::collections::HashSet::new();
            loop {
                let pending: Vec<_> = keys
                    .iter()
                    .filter(|key| !loaded.contains(*key))
                    .cloned()
                    .collect();
                if pending.is_empty() {
                    break;
                }
                for key in pending {
                    loaded.insert(key.clone());
                    let rows = observations
                        .query_map([key], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, Option<String>>(3)?,
                            ))
                        })
                        .map_err(sql)?;
                    for row in rows {
                        let (id, canonical, raw, related_key) = row.map_err(sql)?;
                        if !seen.insert(id) {
                            continue;
                        }
                        let mut value: Value = serde_json::from_str(&raw)
                            .map_err(|e| format!("invalid stored metering evidence: {e}"))?;
                        value["canonical"] = Value::String(canonical);
                        let mut item: Evidence = serde_json::from_value(value)
                            .map_err(|e| format!("invalid stored metering evidence: {e}"))?;
                        item.related_key = related_key;
                        if item.source == "claude"
                            && let (Some(message), Some(session)) = (&item.message, &item.session)
                        {
                            let linked = match &mut claude_links {
                                Some(statement) => statement,
                                None => claude_links.insert(prepare(
                                    "SELECT event_key FROM observations
                                     WHERE json_extract(evidence,'$.message')=?1
                                       AND json_extract(evidence,'$.session')=?2
                                       AND (?3 OR json_extract(evidence,'$.sidechain')=1)",
                                )?),
                            };
                            let linked_keys = linked
                                .query_map(
                                    params![message, session, item.sidechain == Some(true)],
                                    |row| row.get::<_, String>(0),
                                )
                                .map_err(sql)?;
                            for linked in linked_keys {
                                keys.insert(linked.map_err(sql)?);
                            }
                        }
                        keys.insert(item.key.clone());
                        if let Some(key) = &item.related_key {
                            keys.insert(key.clone());
                        }
                        group.push((id, item));
                    }
                }
            }
            reconciled.extend(keys.iter().cloned());
            let items: Vec<_> = group.iter().map(|(_, item)| item.clone()).collect();
            let Some(selection) = evidence::reconcile(&items) else {
                continue;
            };
            if selection.issue.is_some() || keys.iter().any(|key| revision_keys.contains(key)) {
                if let Some(message) = &selection.issue {
                    Self::issue_on(
                        transaction,
                        &StoreIssue {
                            category: "conflict".into(),
                            message: message.clone(),
                            path: Some(path.to_string()),
                            offset: Some(batch_offset),
                        },
                        now,
                    )?;
                }
                let mut existing = Vec::new();
                for key in &keys {
                    if let Some(observation) = transaction
                        .query_row(
                            "SELECT observation_id FROM events WHERE event_key=?1",
                            [key],
                            |row| row.get::<_, i64>(0),
                        )
                        .optional()
                        .map_err(sql)?
                    {
                        existing.push((observation, key.clone()));
                    }
                }
                existing.sort();
                if let Some((id, survivor)) = existing.first() {
                    // New evidence can prove that separately accepted keys are
                    // aliases. Preserve the earliest accepted decision while
                    // ensuring their unresolved conflict is still counted once.
                    for key in &keys {
                        if key != survivor {
                            delete_event.execute([key]).map_err(sql)?;
                        }
                    }
                    if let Some((_, item)) = group.iter().find(|(row, _)| row == id) {
                        projection::resolve_turn(transaction, survivor, item, &items)?;
                    }
                    continue;
                }
            }
            if let Some(record) = &selection.record {
                let encoded_record = serde_json::to_string(record).map_err(|e| e.to_string())?;
                let (observation, item) = group
                    .get(selection.selected)
                    .ok_or("invalid evidence selection")?;
                for key in &keys {
                    delete_event.execute([key]).map_err(sql)?;
                }
                insert_event
                    .execute(params![
                        selection.key,
                        record.ts,
                        encoded_record,
                        observation,
                        item.preference
                    ])
                    .map_err(sql)?;
                projection::resolve_turn(transaction, &selection.key, item, &items)?;
            }
        }
        Ok(())
    }

    fn issue_on(connection: &Connection, issue: &StoreIssue, now: i64) -> Result<()> {
        let key =
            serde_json::to_string(&(&issue.category, &issue.path, issue.offset, &issue.message))
                .map_err(|e| e.to_string())?;
        let offset = issue
            .offset
            .map(i64::try_from)
            .transpose()
            .map_err(|_| "issue offset exceeds SQLite range")?;
        connection.execute("INSERT INTO issues(issue_key,category,message,path,offset,first_seen,last_seen) VALUES(?1,?2,?3,?4,?5,?6,?6) ON CONFLICT(issue_key) DO UPDATE SET last_seen=excluded.last_seen,occurrences=issues.occurrences+1,resolved=0", params![key,issue.category,issue.message,issue.path,offset,now]).map_err(sql)?;
        Ok(())
    }

    pub(super) fn record_issue(&self, issue: &StoreIssue) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        self.publication_write(|tx| Self::issue_on(tx, issue, crate::time::now_epoch_secs() as i64))
    }

    pub(super) fn unresolved_issues(&self) -> Result<Vec<Value>> {
        let mut statement = self.connection.prepare("SELECT category,message,path,offset,first_seen,last_seen,occurrences FROM issues WHERE resolved=0 ORDER BY last_seen DESC LIMIT 100").map_err(sql)?;
        statement.query_map([],|r| Ok(json!({"category":r.get::<_,String>(0)?,"message":r.get::<_,String>(1)?,"path":r.get::<_,Option<String>>(2)?,"offset":r.get::<_,Option<i64>>(3)?,"first_seen":r.get::<_,i64>(4)?,"last_seen":r.get::<_,i64>(5)?,"occurrences":r.get::<_,i64>(6)?}))).map_err(sql)?.collect::<std::result::Result<_,_>>().map_err(sql)
    }

    pub(super) fn issue_count(&self) -> Result<u64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM issues WHERE resolved=0", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|count| count as u64)
            .map_err(sql)
    }

    #[cfg(test)]
    pub(super) fn clear_issues(&self, path: &str) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        self.connection
            .execute("UPDATE issues SET resolved=1 WHERE path=?1", [path])
            .map_err(sql)?;
        Ok(())
    }

    pub(super) fn resolve_issues(&self, path: &str, category: &str) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        self.publication_write(|tx| {
            tx.execute(
                "UPDATE issues SET resolved=1 WHERE path=?1 AND category=?2 AND resolved=0",
                params![path, category],
            )
            .map_err(sql)?;
            Ok(())
        })
    }

    pub(super) fn unresolved_issue_locations(
        &self,
        category: &str,
        message: &str,
    ) -> Result<Vec<(String, u64)>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT path,offset FROM issues WHERE resolved=0 AND category=?1 AND message=?2 AND path IS NOT NULL AND offset IS NOT NULL",
            )
            .map_err(sql)?;
        statement
            .query_map(params![category, message], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(sql)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map(|rows| {
                rows.into_iter()
                    .map(|(path, offset)| (path, offset.max(0) as u64))
                    .collect()
            })
            .map_err(sql)
    }

    pub(super) fn resolve_issue_at(&self, path: &str, offset: u64) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        let offset = i64::try_from(offset).map_err(|_| "issue offset exceeds SQLite range")?;
        self.publication_write(|tx| {
            tx.execute(
                "UPDATE issues SET resolved=1 WHERE category='source_parse' AND path=?1 AND offset=?2 AND resolved=0",
                params![path, offset],
            )
            .map_err(sql)?;
            Ok(())
        })
    }

    /// Parent links depend only on stored evidence, independent of time and account.
    /// As with usage totals, check both local publications and external commits.
    /// CLI status always runs the query inside its own read transaction.
    pub(super) fn cached_unresolved_parent_count(&self) -> Result<u64> {
        let publication = self.publication_version()?;
        let data_version = self.data_version()?;
        if let Some(cached) = self.parent_count.get()
            && cached.publication == publication
            && cached.data_version == data_version
        {
            return Ok(cached.count);
        }
        let count = self.unresolved_parent_count()?;
        self.parent_count.set(Some(ParentCount {
            publication,
            data_version,
            count,
        }));
        Ok(count)
    }

    fn unresolved_parent_count(&self) -> Result<u64> {
        self.connection
            .query_row(UNRESOLVED_PARENTS, [], |row| row.get::<_, i64>(0))
            .map(|n| n as u64)
            .map_err(sql)
    }

    // Count and sample the same pending set in one pass. Only the first
    // 20 rows require materializing diagnostic fields from the JSON.
    fn pending_summary(&self) -> Result<(u64, Vec<Value>)> {
        let mut statement = self.connection.prepare(PENDING_RESPONSES).map_err(sql)?;
        let mut rows = statement.query([]).map_err(sql)?;
        let mut count = 0;
        let mut sample = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            count = row.get::<_, i64>(0).map_err(sql)? as u64;
            sample.push(json!({
                "path": row.get::<_,String>(1).map_err(sql)?,
                "offset": row.get::<_,Option<i64>>(2).map_err(sql)?,
                "session": row.get::<_,Option<String>>(3).map_err(sql)?,
                "response": row.get::<_,Option<String>>(4).map_err(sql)?
            }));
        }
        Ok((count, sample))
    }

    #[cfg(test)]
    fn pending_response_count(&self) -> Result<u64> {
        self.pending_summary().map(|(n, _)| n)
    }
    #[cfg(test)]
    fn pending_responses(&self) -> Result<Vec<Value>> {
        self.pending_summary().map(|(_, sample)| sample)
    }

    pub(super) fn get_meta(&self, key: &str) -> Result<Option<String>> {
        self.connection
            .query_row("SELECT value FROM metadata WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)
    }

    pub(super) fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        if matches!(
            key,
            "roots"
                | "inventory_errors"
                | "inventory_complete"
                | "importing"
                | "codex_attribution_since"
        ) {
            self.publication_write(|tx| Self::set_meta_on(tx, key, value))
        } else {
            Self::set_meta_on(&self.connection, key, value)
        }
    }

    fn set_meta_on(connection: &Connection, key: &str, value: &str) -> Result<()> {
        connection.execute("INSERT INTO metadata(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE metadata.value<>excluded.value",params![key,value]).map_err(sql)?;
        Ok(())
    }

    /// Runtime attribution is an additive metadata namespace. Keeping source
    /// evidence unchanged preserves replay/deduplication and schema-v1 readers.
    pub(super) fn import_attribution(&self, now: u64) -> Result<()> {
        use std::io::ErrorKind;
        if self._lock.is_none() {
            return Err("read-only usage database".into());
        }
        if self.get_meta("codex_attribution_since")?.is_none() {
            self.set_meta("codex_attribution_since", &now.to_string())?;
        }
        let directory = crate::usage::attribution::spool(&self.path);
        let report = |path: &Path, error: &std::io::Error| {
            self.record_issue(&StoreIssue {
                category: "attribution".into(),
                message: error.to_string(),
                path: Some(path.to_string_lossy().into_owned()),
                offset: None,
            })
        };
        let mut spool = self.spool.borrow_mut();
        let entries = match crate::usage::attribution::entries(&directory) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                if spool.available != Some(false) {
                    report(&directory, &e)?;
                    spool.available = Some(false);
                }
                return Ok(());
            }
        };
        if spool.available != Some(true) {
            self.resolve_issues(&directory.to_string_lossy(), "attribution")?;
            spool.available = Some(true);
        }
        let Some(entries) = entries else {
            spool.deferred.clear();
            return Ok(());
        };
        // Failed inputs stay available for repair. Skip them before applying
        // the batch limit so a corrupt backlog cannot starve new observations.
        let stamp = |path: &Path| fs::symlink_metadata(path).ok().map(|m| super::stamp(&m));
        spool
            .deferred
            .retain(|path, failure| now < failure.retry_at && stamp(path) == failure.stamp);
        let mut budget = 256;
        for entry in entries {
            let path = entry
                .map_err(|e| format!("read attribution spool: {e}"))?
                .path();
            if path.extension().is_none_or(|s| s != "json") || spool.deferred.contains_key(&path) {
                continue;
            }
            let original = stamp(&path);
            let result = match crate::usage::attribution::read(&path) {
                Ok(incoming) => {
                    self.store_attribution(&incoming)?;
                    self.resolve_issues(&path.to_string_lossy(), "attribution")?;
                    fs::remove_file(&path)
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result
                && error.kind() != ErrorKind::NotFound
            {
                report(&path, &error)?;
                // Invalid data needs a new file revision; I/O errors can recover unaided.
                let retry_at = if error.kind() == ErrorKind::InvalidData {
                    u64::MAX
                } else {
                    now.saturating_add(30)
                };
                spool.deferred.insert(
                    path,
                    DeferredObservation {
                        stamp: original,
                        retry_at,
                    },
                );
            }
            budget -= 1;
            if budget == 0 {
                break;
            }
        }
        Ok(())
    }

    fn store_attribution(&self, incoming: &crate::usage::attribution::Observation) -> Result<()> {
        if !incoming.valid() {
            return Err("invalid runtime observation".into());
        }
        self.publication_write(|tx| {
            let key = incoming.key();
            let mut observation = match self.get_meta(&key)? {
                Some(raw) => serde_json::from_str::<crate::usage::attribution::Observation>(&raw)
                    .map_err(|_| "invalid stored runtime observation")?,
                None => incoming.clone(),
            };
            observation.merge(incoming);
            Self::set_meta_on(
                tx,
                &key,
                &serde_json::to_string(&observation).map_err(|e| e.to_string())?,
            )?;
            let since = self
                .get_meta("codex_attribution_since")?
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(incoming.observed_at);
            Self::set_meta_on(
                tx,
                "codex_attribution_since",
                &since.min(incoming.observed_at).to_string(),
            )?;
            Ok(())
        })
    }

    /// Exact runtime identity only. Quota must always use the candidate's own turn.
    pub(super) fn observed_account(&self, session: &str, turn: &str) -> Result<Option<String>> {
        Ok(self
            .turn_observation(session, turn)?
            .and_then(|obs| obs.account))
    }

    fn turn_observation(
        &self,
        session: &str,
        turn: &str,
    ) -> Result<Option<crate::usage::attribution::Observation>> {
        let key = format!("codex_turn:{}", json!([session, turn]));
        let Some(raw) = self.get_meta(&key)? else {
            return Ok(None);
        };
        let observation: crate::usage::attribution::Observation =
            serde_json::from_str(&raw).map_err(|_| "invalid stored runtime observation")?;
        if !observation.valid() || observation.session != session || observation.turn != turn {
            return Err("invalid stored runtime identity".into());
        }
        Ok(Some(observation))
    }

    /// Indexed probe for records that become visible when the observation
    /// second closes. All usage windows have an exclusive upper bound.
    pub(super) fn has_events_at(&self, second: i64) -> Result<bool> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE ts=?1)",
                [second],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    /// An event on the old boundary changes membership. One exactly on the
    /// new boundary does not. Recompute conservatively if time moved backwards.
    pub(super) fn crossed_events(&self, old: i64, new: i64) -> Result<bool> {
        if new <= old {
            return Ok(new < old);
        }
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE ts>=?1 AND ts<?2)",
                [old, new],
                |row| row.get(0),
            )
            .map_err(sql)
    }

    pub(super) fn visit_records(
        &self,
        start: i64,
        end: i64,
        mut visit: impl FnMut(Record),
    ) -> Result<ProjectionStats> {
        self.visit_rows(start, end, |record, _| {
            visit(record);
            Ok(())
        })
    }

    pub(super) fn weekly_data(&self, start: i64) -> Result<String> {
        let mut output = Vec::new();
        self.visit_rows(start, i64::MAX, |record, row| {
            let Some(meta) = record.codex else {
                return Ok(());
            };
            let mut total = metering::Total::default();
            total.add(&meta, record.ts, record.tokens);
            let item = json!({
                "key": row.get::<_,String>(4).map_err(sql)?,
                "path": row.get::<_,String>(6).map_err(sql)?,
                "offset": row.get::<_,i64>(7).map_err(sql)?,
                "ts":record.ts, "account":meta.account, "model":meta.model, "tier":meta.tier,
                "usd": (total.unpriced == 0).then_some(total.cost as f64 / 1e12),
            });
            serde_json::to_writer(&mut output, &item).map_err(|e| e.to_string())?;
            output.push(b'\n');
            Ok(())
        })?;
        String::from_utf8(output).map_err(|e| e.to_string())
    }

    fn visit_rows(
        &self,
        start: i64,
        end: i64,
        mut visit: impl FnMut(Record, &rusqlite::Row<'_>) -> Result<()>,
    ) -> Result<ProjectionStats> {
        let mut projection = Projection::default();
        // CLI status already holds a wider snapshot covering all diagnostics.
        let transaction = self
            .connection
            .is_autocommit()
            .then(|| self.connection.unchecked_transaction())
            .transpose()
            .map_err(sql)?;
        let since = self
            .get_meta("codex_attribution_since")?
            .and_then(|s| s.parse::<i64>().ok());
        {
            let mut statement = self
                .connection
                .prepare(include_str!("store/usage.sql"))
                .map_err(sql)?;
            let mut rows = statement.query(params![start, end, since]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                let text = |index: usize| {
                    row.get_ref(index)
                        .map_err(sql)?
                        .as_str_or_null()
                        .map_err(|_| "invalid stored metering text".to_owned())
                };
                let raw = text(0)?.ok_or("missing metering record")?;
                let selected = || text(2)?.ok_or_else(|| "missing selected evidence".to_owned());
                let mut usage: CountedUsage = serde_json::from_str(raw)
                    .map_err(|e| format!("invalid stored metering record: {e}"))?;
                if let Some(meta) = usage.codex.as_mut() {
                    let creator = meta.account.take();
                    let assignment = if let Some(raw) = text(1)? {
                        let attribution: crate::usage::attribution::Observation =
                            serde_json::from_str(raw).map_err(|_| "invalid stored attribution")?;
                        projection.stats.codex_direct_events +=
                            u64::from(attribution.account.is_some());
                        attribution
                            .account
                            .ok_or(if attribution.runtime == "conflict" {
                                Gap::Conflict
                            } else {
                                Gap::NonAccount
                            })
                    } else if since.is_some_and(|since| usage.ts >= since) {
                        projection.derived_account(
                            self,
                            selected()?,
                            text(3)?,
                            text(5)?,
                            creator.as_deref(),
                        )?
                    } else {
                        projection.stats.codex_historical_events += u64::from(creator.is_some());
                        creator.clone().ok_or(Gap::MissingCreator)
                    };
                    meta.account = match assignment {
                        Ok(account) => Some(account),
                        Err(reason)
                            if reason.allows_confirmation()
                                && self.confirmations.matches(
                                    text(4)?.ok_or("missing event key")?,
                                    usage.ts,
                                    creator.as_deref(),
                                ) =>
                        {
                            projection.stats.codex_confirmed_events += 1;
                            creator
                        }
                        Err(reason) => {
                            *projection.stats.codex_unassigned.entry(reason).or_default() += 1;
                            None
                        }
                    };
                } else if usage.dsh.is_none() && projection.copied_message(usage.ts, selected()?) {
                    continue;
                }
                visit(
                    Record {
                        codex: usage.codex,
                        dsh: usage.dsh,
                        ts: usage.ts,
                        family: usage.family,
                        tokens: usage.tokens,
                        id: RecordId::Codex {
                            identity: Box::default(),
                            ts: 0,
                            uncached: 0,
                            cached: 0,
                            output: 0,
                        },
                    },
                    row,
                )?;
            }
        }
        if let Some(tx) = transaction {
            tx.commit().map_err(sql)?;
        }
        Ok(projection.stats)
    }

    #[cfg(test)]
    pub(super) fn records(&self, start: i64, end: i64) -> Result<Vec<Record>> {
        let mut statement = self
            .connection
            .prepare("SELECT record FROM events WHERE ts>=?1 AND ts<?2")
            .map_err(sql)?;
        let rows = statement
            .query_map(params![start, end], |row| row.get::<_, String>(0))
            .map_err(sql)?;
        rows.map(|row| {
            let raw = row.map_err(sql)?;
            serde_json::from_str(&raw)
                .map_err(|error| format!("invalid stored metering record: {error}"))
        })
        .collect()
    }

    pub(super) fn status(&self) -> Result<Value> {
        self.status_with(Self::storage_metrics)
    }

    fn status_with(&self, storage_metrics: impl FnOnce(&Self) -> Result<Value>) -> Result<Value> {
        let snapshot = self.connection.unchecked_transaction().map_err(sql)?;
        let schema = validate(&self.connection)?;
        let events: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .map_err(sql)?;
        let observations: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
            .map_err(sql)?;
        let files: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM source_files", [], |r| r.get(0))
            .map_err(sql)?;
        let storage = storage_metrics(self)?;
        let (accounts, unattributed_events, dsh, projection) = self.usage_counts()?;
        let (pending_response_count, pending_responses) = self.pending_summary()?;
        let status = json!({
            "schema":schema, "normalizer_version":NORMALIZER_VERSION, "sqlite":rusqlite::version(),
            "database":self.path, "collector_active":self.collector_active()?,
            "events":events, "projection":projection, "observations":observations,
            "invalid_confirmations":self.confirmations.invalid,
            "files":files, "storage":storage, "last_success":self.get_meta("last_success")?,
            "importing":self.get_meta("importing")?, "roots":self.get_meta("roots")?,
            "heartbeat":self.get_meta("heartbeat")?, "pending_responses":pending_responses,
            "pending_response_count":pending_response_count,
            "unresolved_parent_count":self.unresolved_parent_count()?,
            "unresolved_issues":self.issue_count()?, "issues":self.unresolved_issues()?,
            "accounts":accounts, "unattributed_events":unattributed_events,
            "dsh":dsh, "runtime_attribution":self.attribution_status()?
        });
        snapshot.commit().map_err(sql)?;
        Ok(status)
    }

    fn attribution_status(&self) -> Result<Value> {
        let mut counts = BTreeMap::<String, i64>::new();
        let mut statement = self.connection.prepare(
            "SELECT json_extract(value,'$.runtime'),COUNT(*) FROM metadata WHERE key LIKE 'codex_turn:%' GROUP BY 1"
        ).map_err(sql)?;
        for row in statement
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(sql)?
        {
            let (runtime, count) = row.map_err(sql)?;
            counts.insert(runtime, count);
        }
        Ok(
            json!({"since":self.get_meta("codex_attribution_since")?,"turns":counts,
            "basis":"direct turn, historical creator, verified root or initial exec, or exact local confirmation. See projection for gaps"}),
        )
    }

    /// Effective account counts, including runtime overrides and unknowns.
    fn usage_counts(&self) -> Result<(BTreeMap<String, i64>, i64, Value, ProjectionStats)> {
        let mut accounts = BTreeMap::new();
        let mut unattributed = 0;
        let mut imported = 0_u64;
        let mut unpriced = 0_u64;
        let stats = self.visit_records(i64::MIN, i64::MAX, |record| {
            if record.dsh.is_some() {
                imported += 1;
                unpriced += u64::from(record.deepseek_rates().is_none());
            }
            if let Some(meta) = record.codex {
                if let Some(account) = meta.account {
                    *accounts.entry(account).or_insert(0) += 1;
                } else {
                    unattributed += 1;
                }
            }
        })?;
        let unassigned: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(DISTINCT o.event_key) FROM observations o
             WHERE o.event_key >= '[\"dsh\",' AND o.event_key < '[\"dsh\"-'
             AND NOT EXISTS(SELECT 1 FROM events e WHERE e.event_key=o.event_key)",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        Ok((
            accounts,
            unattributed,
            json!({"imported":imported,"unpriced":unpriced,"unassigned":unassigned}),
            stats,
        ))
    }

    /// Aggregate-only sizing evidence for status and isolated benchmarks. This
    /// intentionally does not run on the periodic health/query path.
    pub(super) fn storage_metrics(&self) -> Result<Value> {
        let (canonical,evidence):(i64,i64)=self.connection.query_row("SELECT COALESCE(SUM(octet_length(canonical)),0),COALESCE(SUM(octet_length(evidence)),0) FROM observations",[],|row|Ok((row.get(0)?,row.get(1)?))).map_err(sql)?;
        let records: i64 = self
            .connection
            .query_row(
                "SELECT COALESCE(SUM(octet_length(record)),0) FROM events",
                [],
                |row| row.get(0),
            )
            .map_err(sql)?;
        let pages: i64 = self
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .map_err(sql)?;
        let page_size: i64 = self
            .connection
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .map_err(sql)?;
        let freelist: i64 = self
            .connection
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))
            .map_err(sql)?;
        let mut statement=self.connection.prepare("SELECT category,CASE WHEN category IN ('metering','source_parse','conflict') THEN message ELSE category END,COUNT(*),SUM(occurrences) FROM issues WHERE resolved=0 GROUP BY 1,2 ORDER BY COUNT(*) DESC").map_err(sql)?;
        let issues:Vec<Value>=statement.query_map([],|row|Ok(json!({"category":row.get::<_,String>(0)?,"reason":row.get::<_,String>(1)?,"count":row.get::<_,i64>(2)?,"occurrences":row.get::<_,i64>(3)?}))).map_err(sql)?.collect::<std::result::Result<_,_>>().map_err(sql)?;
        Ok(
            json!({"database_bytes":pages*page_size,"freelist_bytes":freelist*page_size,"canonical_bytes":canonical,"encoded_evidence_bytes":evidence,"effective_record_bytes":records,"issue_summary":issues}),
        )
    }

    fn collector_active(&self) -> Result<bool> {
        let file = match private_options()
            .read(true)
            .open(self.path.with_extension("lock"))
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(format!("inspect collector lock: {error}")),
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            Ok(false)
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                Ok(true)
            } else {
                Err(format!("inspect collector lock: {error}"))
            }
        }
    }

    pub(super) fn backup(&self, destination: &Path) -> Result<()> {
        self.backup_until(
            destination,
            std::time::Instant::now() + Duration::from_secs(60),
        )
    }

    fn backup_until(&self, destination: &Path, deadline: std::time::Instant) -> Result<()> {
        let file = private_options()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|e| format!("create new backup: {e}"))?;
        drop(file);
        let result = (|| {
            let mut target =
                Connection::open_with_flags(destination, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(sql)?;
            {
                let backup =
                    rusqlite::backup::Backup::new(&self.connection, &mut target).map_err(sql)?;
                loop {
                    if std::time::Instant::now() >= deadline {
                        return Err("backup timed out; incomplete output removed".into());
                    }
                    match backup.step(256).map_err(sql)? {
                        rusqlite::backup::StepResult::Done => break,
                        _ if std::time::Instant::now() >= deadline => {
                            return Err("backup timed out; source preserved".into());
                        }
                        _ => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            }
            validate(&target)?;
            let integrity: String = target
                .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                .map_err(sql)?;
            if integrity != "ok" {
                return Err("backup integrity verification failed".into());
            }
            target.close().map_err(|(_, e)| sql(e))?;
            File::open(destination)
                .and_then(|f| f.sync_all())
                .map_err(|e| format!("sync backup: {e}"))?;
            if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
                File::open(parent)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| format!("sync backup directory: {e}"))?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(destination);
        }
        result
    }

    pub(super) fn export(&self, destination: &Path) -> Result<()> {
        self.export_until(
            destination,
            std::time::Instant::now() + Duration::from_secs(60),
        )
    }

    fn export_until(&self, destination: &Path, deadline: std::time::Instant) -> Result<()> {
        let file = private_options()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|e| format!("create new export: {e}"))?;
        let mut writer = BufWriter::new(file);
        let transaction = self.connection.unchecked_transaction().map_err(sql)?;
        let result = (|| {
            if std::time::Instant::now() >= deadline {
                return Err("export timed out; incomplete output removed".into());
            }
            writeln!(
                writer,
                "{}",
                json!({"format":"tmux-agent-sidebar-usage","version":1,"schema":validate(&transaction)?,"normalizer_version":NORMALIZER_VERSION})
            )
            .map_err(|e| e.to_string())?;
            let mut statement = transaction
                .prepare("SELECT id,json_set(evidence,'$.canonical',canonical,'$.related_key',related_key) FROM observations ORDER BY id")
                .map_err(sql)?;
            let mut rows = statement.query([]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                if std::time::Instant::now() >= deadline {
                    return Err("export timed out; incomplete output removed".into());
                }
                let id: i64 = row.get(0).map_err(sql)?;
                let raw: String = row.get(1).map_err(sql)?;
                let evidence: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                writeln!(
                    writer,
                    "{}",
                    json!({"type":"observation","id":id,"evidence":evidence})
                )
                .map_err(|e| e.to_string())?;
            }
            drop(rows);
            drop(statement);
            let mut statement = transaction
                .prepare("SELECT event_key,record,observation_id FROM events ORDER BY event_key")
                .map_err(sql)?;
            let mut rows = statement.query([]).map_err(sql)?;
            while let Some(row) = rows.next().map_err(sql)? {
                if std::time::Instant::now() >= deadline {
                    return Err("export timed out; incomplete output removed".into());
                }
                let key: String = row.get(0).map_err(sql)?;
                let raw: String = row.get(1).map_err(sql)?;
                let observation: i64 = row.get(2).map_err(sql)?;
                let record: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                writeln!(
                    writer,
                    "{}",
                    json!({"type":"event","key":key,"record":record,"observation":observation})
                )
                .map_err(|e| e.to_string())?;
            }
            let mut attribution = transaction.prepare(
                "SELECT key,value FROM metadata WHERE key='codex_attribution_since' OR key GLOB 'codex_turn:*' OR key GLOB 'codex_exec:*' ORDER BY key"
            ).map_err(sql)?;
            for row in attribution
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(sql)?
            {
                if std::time::Instant::now() >= deadline {
                    return Err("export timed out; incomplete output removed".into());
                }
                let (key, value) = row.map_err(sql)?;
                writeln!(writer, "{}", json!({"type":"runtime_attribution","key":key,"value":serde_json::from_str::<Value>(&value).map_err(|e| e.to_string())?})).map_err(|e| e.to_string())?;
            }
            writer.flush().map_err(|e| e.to_string())?;
            writer.get_ref().sync_all().map_err(|e| e.to_string())?;
            Ok(())
        })();
        if result.is_err() {
            drop(transaction);
            drop(writer);
            let _ = fs::remove_file(destination);
            return result;
        }
        transaction.commit().map_err(sql)
    }

    pub(super) fn purge(&mut self) -> Result<PathBuf> {
        if self._lock.is_none() {
            return Err("collector busy: purge requires the maintenance lock".into());
        }
        let path = self.maintenance_backup("purge")?;
        let transaction = self.connection.unchecked_transaction().map_err(sql)?;
        transaction.execute_batch("DELETE FROM events;DELETE FROM observations;DELETE FROM source_files;DELETE FROM issues;DELETE FROM metadata WHERE key NOT IN ('normalizer_version','usage_publication_revision');").map_err(sql)?;
        Self::advance_publication(&transaction)?;
        transaction.commit().map_err(sql)?;
        Ok(path)
    }

    fn maintenance_backup(&self, operation: &str) -> Result<PathBuf> {
        let backups = self
            .path
            .parent()
            .ok_or("database has no parent")?
            .join("backups");
        private_directory(&backups)?;
        let path = backups.join(format!(
            "usage-before-{operation}-{}-{}.sqlite3",
            crate::time::now_epoch_millis(),
            std::process::id()
        ));
        self.backup(&path)?;
        Ok(path)
    }
}

#[cfg(test)]
mod property_pending_responses {
    use super::super::{Source, SourceFile, read_health, scan_batch};
    use super::*;

    #[test]
    fn only_paired_responses_count_and_waiting_never_changes_health() {
        let temp = tempfile::tempdir().unwrap();
        let db = Store::open_writer(&temp.path().join("usage.sqlite3")).unwrap();
        let file = SourceFile {
            source: Source::Codex,
            path: temp.path().join("session.jsonl"),
            modified: 0,
        };
        let mut log = File::create(&file.path).unwrap();
        writeln!(log, r#"{{"type":"session_meta","payload":{{"id":"s"}}}}"#).unwrap();
        let ts = "2026-10-26T01:00:00Z";
        for id in 0..8 {
            let event = json!({
                "type":"token_usage_record", "timestamp":ts,
                "payload":{"response_id":format!("r{id}"), "model":"gpt-6.1-sol",
                           "usage":{"input_tokens":100, "output_tokens":10, "total_tokens":110}}
            });
            writeln!(log, "{event}").unwrap();
        }
        while !scan_batch(&db, &file).unwrap() {}
        db.set_meta("inventory_complete", "1").unwrap();
        // Age the evidence without sleeping, then pair it in reverse order.
        db.connection
            .execute("UPDATE observations SET observed_at=0", [])
            .unwrap();
        for pending in (0..=8).rev() {
            let health = read_health(&db, "[]", true, &Ok(temp.path().join("log"))).unwrap();
            assert_eq!(db.pending_response_count().unwrap(), pending);
            assert_eq!(db.records(0, i64::MAX).unwrap().len() as u64, 8 - pending);
            assert_eq!(health.notice, None, "pending={pending}");
            if pending > 0 {
                let marker = json!({
                    "type":"compacted", "timestamp":ts,
                    "payload":{"compaction_response_id":format!("r{}", pending - 1)}
                });
                writeln!(log, "{marker}").unwrap();
                while !scan_batch(&db, &file).unwrap() {}
            }
        }
    }
}
