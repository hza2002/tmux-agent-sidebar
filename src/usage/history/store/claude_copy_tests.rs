use super::{tests::checkpoint, *};
use crate::usage::{Source, history::evidence::Context};

pub(super) fn message(session: &str) -> Value {
    json!({
        "sessionId": session, "cwd": "/example/project", "isSidechain": false,
        "timestamp": "2026-10-26T01:02:03.123Z",
        "message": {
            "id": "00000000-0000-4000-8000-000000000001",
            "model": "deepseek-flash",
            "usage": {"input_tokens": 100, "cache_read_input_tokens": 20, "output_tokens": 10}
        }
    })
}

fn projected_totals(messages: &[&Value]) -> Vec<u64> {
    project(messages, messages.len())
}

fn project(messages: &[&Value], stored: usize) -> Vec<u64> {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    for (index, message) in messages.iter().enumerate() {
        let path = temp.path().join(format!("{index}.jsonl"));
        let line = message.to_string();
        let entries =
            evidence::parse_line(Source::Claude, &line, &path, 0, &mut Context::default()).unwrap();
        store
            .apply_batch(&path, None, &entries, &checkpoint(line.len() as u64), &[])
            .unwrap();
    }
    let mut totals = Vec::new();
    store
        .visit_records(0, i64::MAX, |record| totals.push(record.tokens.total()))
        .unwrap();
    assert_eq!(store.records(0, i64::MAX).unwrap().len(), stored);
    assert_eq!(
        store.status().unwrap()["projection"]["claude_copies_skipped"],
        stored - totals.len()
    );
    totals.sort_unstable();
    totals
}

#[test]
fn equal_usage_replays_select_the_same_original_in_every_order() {
    let original = message("original");
    let copy = message("copy");
    let mut later = original.clone();
    later["timestamp"] = json!("2026-10-26T01:02:03.124Z");
    let mut sidechain = original.clone();
    sidechain["isSidechain"] = json!(true);
    sidechain["timestamp"] = json!("2026-10-26T01:02:02.122Z");
    let mut empty = later.clone();
    empty["requestId"] = json!("");
    let mut null = later.clone();
    null["requestId"] = Value::Null;
    for replay in [&later, &empty, &null, &sidechain] {
        for [a, b] in [[&original, replay], [replay, &original]] {
            for order in [[a, b, &copy], [a, &copy, b], [&copy, a, b]] {
                assert_eq!(project(&order, 2), [130]);
            }
        }
    }
}

#[test]
fn malformed_request_ids_cannot_prove_a_copy_or_leak_payloads() {
    let original = message("original");
    for (parent, field) in [("", "requestId"), ("/message", "request_id")] {
        for invalid in [
            json!({"secret":1}),
            json!(["secret"]),
            json!(4),
            json!(false),
        ] {
            let mut other = message("copy");
            other.pointer_mut(parent).unwrap()[field] = invalid;
            let entries = evidence::parse_line(
                Source::Claude,
                &other.to_string(),
                Path::new("copy.jsonl"),
                0,
                &mut Context::default(),
            )
            .unwrap();
            assert!(!entries[0].canonical.contains("secret"));
            assert_eq!(projected_totals(&[&original, &other]), [130, 130]);
        }
    }
}

#[test]
fn copied_messages_count_once_in_either_order_without_losing_child_usage() {
    let original = message("original");
    let copy = message("copy");
    let mut child = message("original");
    child["isSidechain"] = json!(true);
    child["message"]["id"] = json!("00000000-0000-4000-8000-000000000002");
    child["message"]["usage"]["output_tokens"] = json!(15);
    assert_eq!(projected_totals(&[&original, &child, &copy]), [130, 135]);
    assert_eq!(projected_totals(&[&copy, &child, &original]), [130, 135]);
}

#[test]
fn matching_uuid_and_totals_do_not_override_distinct_evidence() {
    let original = message("original");
    for (field, value) in [
        ("/timestamp", json!("2026-10-26T01:02:03.124Z")),
        ("/cwd", json!("/example/other")),
        ("/isSidechain", json!(true)),
        ("/message/model", json!("deepseek-v4-pro")),
        ("/message/usage/cache_creation_input_tokens", json!(0)),
        ("/requestId", json!("request")),
    ] {
        let mut other = message("other");
        let (parent, key) = field.rsplit_once('/').unwrap();
        other.pointer_mut(parent).unwrap()[key] = value;
        assert_eq!(
            projected_totals(&[&original, &other]),
            [130, 130],
            "{field}"
        );
    }
}

#[test]
fn weak_or_imprecise_evidence_cannot_prove_a_copy() {
    for (field, value) in [
        ("/message/id", json!("reused-id")),
        ("/message/id", Value::Null),
        ("/sessionId", Value::Null),
        ("/cwd", Value::Null),
        ("/timestamp", json!("2026-10-26T01:02:03Z")),
    ] {
        let mut a = message("one");
        let mut b = message("two");
        for row in [&mut a, &mut b] {
            *row.pointer_mut(field).unwrap() = value.clone();
        }
        assert_eq!(projected_totals(&[&a, &b]), [130, 130], "{field}");
    }
}

#[test]
fn empty_request_ids_have_the_same_meaning_as_absent_ids() {
    let absent = message("original");
    let mut empty = message("copy");
    empty["requestId"] = json!("");
    let mut nested = message("nested");
    nested["message"]["request_id"] = json!("");
    let mut null = message("null");
    null["requestId"] = Value::Null;
    assert_eq!(projected_totals(&[&absent, &empty, &nested, &null]), [130]);

    let mut actual = empty.clone();
    actual["message"]["request_id"] = json!("real-id");
    assert_eq!(projected_totals(&[&absent, &actual]), [130, 130]);
}
#[test]
fn upgrade_reselects_equal_claude_replays_across_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.sqlite3");
    let db = Store::open_writer(&path).unwrap();
    let mut later = message("a");
    later["timestamp"] = json!("2026-10-26T01:02:03.124Z");
    for (i, value) in [later, message("a"), message("b")].into_iter().enumerate() {
        let source = temp.path().join(format!("{i}.jsonl"));
        let entries = evidence::parse_line(
            Source::Claude,
            &value.to_string(),
            &source,
            0,
            &mut Context::default(),
        )
        .unwrap();
        db.apply_batch(&source, None, &entries, &checkpoint(100), &[])
            .unwrap();
    }
    // The earlier selector retained whichever equal-usage observation arrived first.
    db.connection.execute("UPDATE events SET observation_id=1 WHERE event_key=(SELECT event_key FROM observations WHERE id=1)", []).unwrap();
    db.connection
        .execute("DELETE FROM metadata WHERE key='usage_provenance_v1'", [])
        .unwrap();
    assert_eq!(
        db.status().unwrap()["projection"]["claude_copies_skipped"],
        0
    );
    drop(db);
    let db = Store::open_writer(&path).unwrap();
    assert_eq!(
        db.status().unwrap()["projection"]["claude_copies_skipped"],
        1
    );
    assert_eq!(db.records(0, i64::MAX).unwrap().len(), 2);
}
