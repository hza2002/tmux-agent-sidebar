use super::{Store, claude_copy_tests::message, evidence, tests::checkpoint};
use crate::usage::{Source, attribution, history::evidence::Context};
use std::fs;

#[test]
fn confirmation_fifo_without_a_writer_is_invalid_and_never_blocks() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.sqlite3");
    let fifo = path.with_extension("confirmations.json");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let invalid = super::Confirmations::load(&path).invalid;
        let _ = tx.send(invalid);
    });
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(2)), Ok(true));
}

#[test]
fn corrupt_spool_entry_keeps_evidence_without_blocking_later_imports() {
    let temp = tempfile::tempdir().unwrap();
    let db = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    let spool = attribution::spool(&db.path);
    fs::create_dir(&spool).unwrap();
    let broken = spool.join("broken.json");
    fs::write(&broken, b"{secret").unwrap();
    db.import_attribution(10).unwrap();
    assert_eq!(fs::read(&broken).unwrap(), b"{secret");
    let issues = db.unresolved_issues().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["category"], "attribution");
    assert_eq!(issues[0]["path"], broken.to_str().unwrap());
    assert!(!issues[0].to_string().contains("secret"));
    let version = db.publication_version().unwrap();
    db.import_attribution(11).unwrap();
    assert_eq!(db.publication_version().unwrap(), version);

    let session = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
    let publish = |path: &std::path::Path, turn: &str| {
        let observation = serde_json::json!({
            "session":session, "turn":turn, "runtime":"daemon","observed_at":10,"account":"pro"
        });
        fs::write(path, observation.to_string()).unwrap();
    };
    let good = spool.join("next.json");
    publish(&good, "next");
    db.import_attribution(12).unwrap();
    assert!(!good.exists());
    assert_eq!(
        db.observed_account(session, "next").unwrap().as_deref(),
        Some("pro")
    );
    assert_eq!(db.issue_count().unwrap(), 1);

    publish(&broken, "fixed");
    db.import_attribution(13).unwrap();
    assert!(!broken.exists());
    assert_eq!(
        db.observed_account(session, "fixed").unwrap().as_deref(),
        Some("pro")
    );
    assert_eq!(db.issue_count().unwrap(), 0);
}

#[test]
fn rejected_spool_files_cannot_exhaust_the_next_batch() {
    let temp = tempfile::tempdir().unwrap();
    let db = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    let spool = attribution::spool(&db.path);
    fs::create_dir(&spool).unwrap();
    for i in 0..257 {
        fs::write(spool.join(format!("{i}.json")), b"{}").unwrap();
    }
    db.import_attribution(10).unwrap();
    assert_eq!(db.issue_count().unwrap(), 256);
    db.import_attribution(11).unwrap();
    assert_eq!(db.issue_count().unwrap(), 257);
    let version = db.publication_version().unwrap();
    db.import_attribution(100).unwrap();
    assert_eq!(db.publication_version().unwrap(), version);
}

#[test]
fn linked_spool_cannot_consume_files_from_another_directory() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.sqlite3");
    let db = Store::open_writer(&path).unwrap();
    let target = temp.path().join("other");
    fs::create_dir(&target).unwrap();
    let spool = attribution::spool(&path);
    std::os::unix::fs::symlink(&target, &spool).unwrap();
    let outside = target.join("outside.json");
    let observation = serde_json::json!({
        "session":"01a12ada-edfc-75a3-a451-d6312dd93d6d",
        "turn":"t","runtime":"embedded","observed_at":10
    });
    fs::write(&outside, observation.to_string()).unwrap();
    db.import_attribution(10).unwrap();
    assert!(outside.exists());
    assert_eq!(db.issue_count().unwrap(), 1);
    drop(db);
    fs::remove_file(&spool).unwrap();
    fs::create_dir(&spool).unwrap();
    let reopened = Store::open_writer(&path).unwrap();
    reopened.import_attribution(11).unwrap();
    assert_eq!(reopened.issue_count().unwrap(), 0);
}

#[test]
fn status_reads_event_count_and_projection_from_one_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.sqlite3");
    let writer = Store::open_writer(&path).unwrap();
    let reader = Store::open_reader(&path).unwrap();
    let append = |session: &str| {
        let source = temp.path().join(format!("{session}.jsonl"));
        let line = message(session).to_string();
        let entries =
            evidence::parse_line(Source::Claude, &line, &source, 0, &mut Context::default())
                .unwrap();
        writer
            .apply_batch(&source, None, &entries, &checkpoint(line.len() as u64), &[])
            .unwrap();
    };
    append("original");

    let status = reader
        .status_with(|snapshot| {
            // Commit the copy after the event count but before the projection.
            append("copy");
            snapshot.storage_metrics()
        })
        .unwrap();
    assert_eq!(status["events"], 1);
    assert_eq!(status["projection"]["claude_copies_skipped"], 0);

    let next = reader.status().unwrap();
    assert_eq!(next["events"], 2);
    assert_eq!(next["projection"]["claude_copies_skipped"], 1);
}

#[test]
fn status_limits_the_sample_without_truncating_the_pending_count() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    let source = temp.path().join("pending.jsonl");
    let mut context = Context::default();
    let mut entries = Vec::new();
    for i in 0..25 {
        let line = json!({
            "type":"token_usage_record", "timestamp":"2026-12-19T00:00:01Z",
            "payload":{"response_id":format!("r{i}"),"thread_id":"thread",
                       "model":"gpt-6.3-astra","usage":{"input_tokens":100,"output_tokens":10}}
        });
        entries.extend(
            evidence::parse_line(Source::Codex, &line.to_string(), &source, i, &mut context)
                .unwrap(),
        );
    }
    store
        .apply_batch(&source, None, &entries, &checkpoint(100), &[])
        .unwrap();
    let status = store.status().unwrap();
    assert_eq!(status["pending_response_count"], 25);
    let sample = status["pending_responses"].as_array().unwrap();
    assert_eq!(sample.len(), 20);
    assert_eq!(sample[0]["response"], "r0");
    assert_eq!(sample[19]["response"], "r19");
}

#[test]
fn missing_spool_account_is_not_an_explicit_signout() {
    let temp = tempfile::tempdir().unwrap();
    let db = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    let spool = attribution::spool(&db.path);
    fs::create_dir(&spool).unwrap();
    let path = spool.join("event.json");
    let session = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
    let mut observation = serde_json::json!({
        "session":session, "turn":"t", "runtime":"daemon","observed_at":10,"account":"pro"
    });
    fs::write(&path, observation.to_string()).unwrap();
    db.import_attribution(10).unwrap();
    observation.as_object_mut().unwrap().remove("account");
    fs::write(&path, observation.to_string()).unwrap();
    db.import_attribution(11).unwrap();
    assert_eq!(
        db.observed_account(session, "t").unwrap().as_deref(),
        Some("pro")
    );
    assert_eq!(db.issue_count().unwrap(), 1);
    observation["account"] = serde_json::Value::Null;
    fs::write(&path, observation.to_string()).unwrap();
    db.import_attribution(12).unwrap();
    assert_eq!(db.observed_account(session, "t").unwrap(), None);
    assert_eq!(db.issue_count().unwrap(), 0);
}
