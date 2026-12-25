use super::tests::checkpoint;
use super::*;
use crate::usage::{Source, attribution::Observation, history::evidence::Context, parse_timestamp};

const ROOT: &str = "01a12ada-edfc-75a3-a451-d6312dd93d6d";
const CHILD: &str = "01a12ada-edfc-75a3-a451-d6312dd93d6e";
const START: &str = "2026-12-19T00:00:00Z";

fn rollout() -> Vec<Value> {
    let usage = json!({"input_tokens":100, "cached_input_tokens":20, "output_tokens":10});
    vec![
        json!({"type":"session_meta","timestamp":"2026-12-19T00:00:01Z","payload":{
            "id":CHILD, "parent_thread_id":ROOT, "creator_account_id":"pro"
        }}),
        json!({"type":"turn_context","payload":{"model":"gpt-6.1-sol","turn_id":"child"}}),
        json!({"type":"token_usage_record","timestamp":"2026-12-19T00:00:02Z","payload":{
            "response_id":"response", "session_id":ROOT, "thread_id":CHILD,
            "turn_id":"child", "root_turn_id":"root", "usage":usage, "thread_token_usage":usage
        }}),
        json!({"type":"event_msg","timestamp":"2026-12-19T00:00:03Z","payload":{
            "type":"token_count", "info":{"last_token_usage":usage, "total_token_usage":usage}
        }}),
    ]
}

fn observe(db: &Store, session: &str, turn: &str, account: Option<&str>) {
    db.store_attribution(&Observation {
        session: session.into(),
        turn: turn.into(),
        observed_at: parse_timestamp(START).unwrap() as u64,
        runtime: if account.is_some() {
            "daemon"
        } else {
            "embedded"
        }
        .into(),
        account: account.map(str::to_owned),
    })
    .unwrap();
}

fn replay(lines: &[Value]) -> (tempfile::TempDir, Store) {
    let temp = tempfile::tempdir().unwrap();
    let db = Store::open_writer(&temp.path().join("history.sqlite3")).unwrap();
    // Start attribution collection with an unrelated turn on the same root.
    observe(&db, ROOT, "nearby", Some("pro"));
    import(&db, "child.jsonl", lines);
    (temp, db)
}

fn import(db: &Store, file: &str, lines: &[Value]) {
    let source = Path::new("/synthetic").join(file);
    let mut context = Context::default();
    let mut entries = Vec::new();
    let mut offset = 0;
    for line in lines {
        let line = line.to_string();
        entries.extend(
            evidence::parse_line(Source::Codex, &line, &source, offset, &mut context).unwrap(),
        );
        offset += line.len() as u64 + 1;
    }
    let old = db.checkpoint(&source).unwrap();
    let mut next = checkpoint(offset);
    if let Some(previous) = &old {
        next.generation = previous.generation + 1;
    }
    db.apply_batch(
        &source,
        old.map(|c| (c.generation, c.offset)),
        &entries,
        &next,
        &[],
    )
    .unwrap();
}

fn pair_orders(mut lines: Vec<Value>) -> [Vec<Value>; 2] {
    let response_first = lines.clone();
    lines.swap(2, 3);
    [response_first, lines]
}

#[track_caller]
fn assert_usage(db: &Store, account: Option<&str>) {
    let start = parse_timestamp(START).unwrap();
    let mut rows = Vec::new();
    db.visit_records(start, start + 10, |record| {
        rows.push((record.codex.unwrap().account, record.tokens.total()));
    })
    .unwrap();
    assert_eq!(rows, [(account.map(str::to_owned), 110)]);
}

#[test]
fn late_root_observations_update_spawned_usage_without_granting_quota() {
    let (_temp, db) = replay(&rollout());
    assert_usage(&db, None);
    observe(&db, ROOT, "root", Some("pro"));
    assert_usage(&db, Some("pro"));
    assert_eq!(db.status().unwrap()["accounts"]["pro"], 1);
    assert_eq!(db.observed_account(CHILD, "child").unwrap(), None);

    observe(&db, ROOT, "root", Some("plus"));
    assert_usage(&db, None);
    let status = db.status().unwrap();
    assert_eq!(status["unattributed_events"], 1);
    assert_eq!(
        status["projection"]["codex_unassigned"],
        json!({"root_conflict":1})
    );
}

#[test]
fn property_spawned_usage_is_scoped_to_the_exact_root_and_turn() {
    let other = "01a12ada-edfc-75a3-a451-d6312dd93d70";
    let roots = [(ROOT, "a"), (ROOT, "b"), (other, "a"), (other, "b")];
    let start = parse_timestamp(START).unwrap();
    // Every subset of observed roots. All four children share a turn name
    // and token counts, and each query resolves them in the same transaction.
    for mask in 0..16 {
        let (_temp, db) = replay(&[]);
        let mut expected = Vec::new();
        for (i, (session, turn)) in roots.iter().copied().enumerate() {
            let child = format!("01a12ada-edfc-75a3-a451-d6312dd93d8{i}");
            let mut lines = rollout();
            lines[0]["payload"] = json!({"id":child, "parent_thread_id":session});
            lines[2]["payload"]["thread_id"] = json!(child);
            lines[2]["payload"]["session_id"] = json!(session);
            lines[2]["payload"]["root_turn_id"] = json!(turn);
            lines[3]["timestamp"] = json!(format!("2026-12-19T00:00:0{}Z", i + 3));
            import(&db, &child, &lines);
            let account = (mask & (1 << i) != 0).then(|| format!("account-{i}"));
            if let Some(id) = &account {
                observe(&db, session, turn, Some(id));
            }
            expected.push((start + 3 + i as i64, account));
        }
        let mut actual = Vec::new();
        db.visit_records(start, start + 10, |record| {
            actual.push((record.ts, record.codex.unwrap().account));
        })
        .unwrap();
        actual.sort();
        assert_eq!(actual, expected, "observed roots={mask:04b}");
    }
}

#[test]
fn direct_child_observations_override_the_root_even_when_unknown() {
    for account in [Some("plus"), None] {
        let (_temp, db) = replay(&rollout());
        observe(&db, ROOT, "root", Some("pro"));
        observe(&db, CHILD, "child", account);
        assert_usage(&db, account);
        assert_eq!(
            db.observed_account(CHILD, "child").unwrap().as_deref(),
            account
        );
        observe(&db, CHILD, "child", Some("pro"));
        assert_usage(&db, None);
        assert_eq!(db.observed_account(CHILD, "child").unwrap(), None);
    }
}

#[test]
fn spawn_requires_consistent_post_spawn_response_evidence() {
    #[track_caller]
    fn reject(change: impl FnOnce(&mut Vec<Value>)) {
        let mut lines = rollout();
        change(&mut lines);
        let (_temp, db) = replay(&lines);
        observe(&db, ROOT, "root", Some("pro"));
        assert_usage(&db, None);
    }

    reject(|lines| lines[0]["payload"]["creator_account_id"] = json!("plus"));
    reject(|lines| {
        lines[0]["payload"] =
            json!({"id":CHILD, "forked_from_id":ROOT, "creator_account_id":"pro"});
    });
    reject(|lines| lines[0]["timestamp"] = json!("2026-12-19T00:00:04Z"));
    reject(|lines| {
        lines.remove(2);
    });
    reject(|lines| lines[2]["payload"]["turn_id"] = json!("another-child-turn"));
    reject(|lines| lines[2]["payload"]["session_id"] = json!(CHILD));
    reject(|lines| {
        let mut conflicting = lines[2].clone();
        conflicting["payload"]["root_turn_id"] = json!("other-root-turn");
        lines.insert(3, conflicting);
    });
    reject(|lines| {
        let mut other = lines[2].clone();
        other["payload"]["response_id"] = json!("different");
        other["payload"]["root_turn_id"] = json!("other-root-turn");
        lines.push(other);
    });
    reject(|lines| {
        let mut header = lines[0].clone();
        header["payload"]["creator_account_id"] = json!("plus");
        lines.insert(2, header);
        lines.insert(4, lines[0].clone());
    });
}

#[test]
fn either_response_order_and_submillisecond_spawn_times_are_supported() {
    let mut lines = rollout();
    lines[0]["timestamp"] = json!("2026-12-19T00:00:01.000100Z");
    lines[2]["timestamp"] = json!("2026-12-19T00:00:01.000200Z");
    for lines in pair_orders(lines) {
        let (_temp, db) = replay(&lines);
        observe(&db, ROOT, "root", Some("pro"));
        assert_usage(&db, Some("pro"));
        assert_eq!(db.status().unwrap()["projection"]["codex_root_events"], 1);
    }
}

#[test]
fn competing_responses_for_one_cumulative_count_revoke_inheritance_in_any_order() {
    let mut original = rollout();
    original[0]["payload"] = json!({"id":CHILD, "parent_thread_id":ROOT});
    let mut other = original.clone();
    other[2]["payload"]["response_id"] = json!("other-response");
    other[2]["payload"]["root_turn_id"] = json!("other-root");
    other[3]["timestamp"] = json!("2026-12-19T00:00:03.001Z");

    let others = pair_orders(other);
    for a in pair_orders(original) {
        for b in &others {
            for (first, second, account) in [(&a, b, "pro"), (b, &a, "plus")] {
                let (_temp, db) = replay(first);
                observe(&db, ROOT, "root", Some("pro"));
                observe(&db, ROOT, "other-root", Some("plus"));
                assert_usage(&db, Some(account));
                import(&db, "other.jsonl", second);
                assert_usage(&db, None);
            }
        }
    }
}

#[test]
fn replaying_an_identical_count_with_its_response_completes_the_pair_once() {
    let mut count_only = rollout();
    count_only.remove(2);
    for complete in pair_orders(rollout()) {
        for (first, second) in [(&count_only, &complete), (&complete, &count_only)] {
            let (_temp, db) = replay(first);
            observe(&db, ROOT, "root", Some("pro"));
            import(&db, "other.jsonl", second);
            assert_usage(&db, Some("pro"));
            assert_eq!(db.pending_response_count().unwrap(), 0);
            import(&db, "copy.jsonl", &complete);
            assert_usage(&db, Some("pro"));
            assert_eq!(db.pending_response_count().unwrap(), 0);
        }
    }
}

const FORK: &str = "01a12ada-edfc-75a3-a451-d6312dd93d6f";

fn copied_rollout() -> Vec<Value> {
    let mut lines = rollout();
    lines[0] = json!({"type":"session_meta","timestamp":"2026-12-19T00:00:04Z",
        "payload":{"id":FORK,"forked_from_id":CHILD,"creator_account_id":"plus"}});
    lines
}

#[test]
fn nested_fork_counts_once_regardless_of_file_and_response_order() {
    let original = rollout();
    let mut nested = copied_rollout();
    nested[0]["payload"]["id"] = json!("01a12ada-edfc-75a3-a451-d6312dd93d70");
    nested[0]["payload"]["forked_from_id"] = json!(FORK);
    nested.remove(2);
    for copy in pair_orders(copied_rollout()) {
        let files = [&original, &copy, &nested];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let (_temp, db) = replay(&[]);
            observe(&db, ROOT, "root", Some("pro"));
            for i in order {
                import(&db, &format!("file-{i}"), files[i]);
            }
            assert_usage(&db, Some("pro"));
            assert_eq!(db.unresolved_parent_count().unwrap(), 0);
            assert_eq!(db.pending_response_count().unwrap(), 0);
            let before = db.status().unwrap()["observations"].clone();
            import(&db, "again", &copy);
            assert_eq!(db.status().unwrap()["observations"], before);
            assert_usage(&db, Some("pro"));
        }
    }
}

#[test]
fn direct_child_turn_survives_a_missing_response_thread_in_both_orders() {
    let mut lines = rollout();
    lines[2]["payload"]
        .as_object_mut()
        .unwrap()
        .remove("thread_id");
    for context in ["child", "older"] {
        lines[1]["payload"]["turn_id"] = json!(context);
        for input in pair_orders(lines.clone()) {
            let (_temp, db) = replay(&input);
            observe(&db, ROOT, "root", Some("pro"));
            // A root session ID cannot establish the child account.
            observe(&db, ROOT, "child", Some("wrong"));
            observe(&db, CHILD, "older", Some("stale"));
            assert_usage(&db, None);
            observe(&db, CHILD, "child", Some("plus"));
            assert_usage(&db, Some("plus"));
            observe(&db, CHILD, "child", None);
            assert_usage(&db, None);
        }
    }
}

#[test]
fn fork_response_missing_thread_cannot_displace_its_owner() {
    let original = rollout();
    let mut copy = copied_rollout();
    copy[2]["payload"]
        .as_object_mut()
        .unwrap()
        .remove("thread_id");
    for copy in pair_orders(copy) {
        for (a, b) in [(&original, &copy), (&copy, &original)] {
            let (_temp, db) = replay(a);
            observe(&db, ROOT, "root", Some("pro"));
            import(&db, "other.jsonl", b);
            assert_usage(&db, Some("pro"));
            assert_eq!(db.pending_response_count().unwrap(), 0);
        }
    }
}

fn reopen_legacy(db: Store) -> Store {
    db.connection
        .execute("DELETE FROM metadata WHERE key='usage_provenance_v1'", [])
        .unwrap();
    let path = db.path.clone();
    drop(db);
    Store::open_writer(&path).unwrap()
}

#[test]
fn upgrade_reselects_compaction_only_forks_without_replaying_sources() {
    let mut copy = copied_rollout();
    let mut original = rollout();
    for lines in [&mut copy, &mut original] {
        lines[3] = json!({"type":"compacted","timestamp":"2026-12-19T00:00:03Z",
            "payload":{"compaction_response_id":"response"}});
    }
    let (_temp, db) = replay(&copy);
    observe(&db, ROOT, "root", Some("pro"));
    // A prior writer retained the first copy when its creator differed.
    let old: (i64, String) = db
        .connection
        .query_row("SELECT observation_id,record FROM events", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    import(&db, "original", &original);
    db.connection
        .execute("UPDATE events SET observation_id=?1,record=?2", old)
        .unwrap();
    assert_usage(&db, None);
    let db = reopen_legacy(db);
    assert_usage(&db, Some("pro"));
}

#[test]
fn upgrade_reconnects_a_mixed_response_key_before_replay() {
    let (_temp, db) = replay(&rollout());
    observe(&db, ROOT, "root", Some("pro"));
    // An old writer could combine the thread and response from separate
    // observations into a key that no observation can reach.
    let detached = json!(["codex_response", ROOT, "response"]).to_string();
    db.connection
        .execute(
            "UPDATE events SET event_key=?1, record=json_set(record,'$.id.Codex.identity',?1)",
            [detached],
        )
        .unwrap();
    let db = reopen_legacy(db);
    assert_usage(&db, Some("pro"));
    import(&db, "again", &rollout());
    assert_usage(&db, Some("pro"));
}

#[test]
fn old_fork_links_upgrade_once_even_without_source_files() {
    let mut parent = rollout();
    parent.remove(2);
    let (_temp, db) = replay(&parent);
    // Older writers retained only the response-to-local edge of a fork
    // count. Construct that exact input independently of today's parser.
    let path = Path::new("/synthetic/removed.jsonl");
    let mut context = Context::default();
    let mut old = Vec::new();
    for (offset, value) in copied_rollout().into_iter().enumerate() {
        let items = evidence::parse_line(
            Source::Codex,
            &value.to_string(),
            path,
            offset as u64,
            &mut context,
        )
        .unwrap();
        for mut item in items {
            if item.kind == "token_count" {
                if item.related_response.is_none() {
                    continue;
                }
                let mut key: Value =
                    serde_json::from_str(item.related_key.as_ref().unwrap()).unwrap();
                key[1] = json!(FORK);
                item.related_key = Some(key.to_string());
            }
            old.push(item);
        }
    }
    db.apply_batch(path, None, &old, &checkpoint(128), &[])
        .unwrap();
    let file = db.path.clone();
    let prior = db.checkpoint(path).unwrap();
    assert_eq!(db.records(0, i64::MAX).unwrap().len(), 2);
    let db = reopen_legacy(db);
    assert_usage(&db, None);
    assert_eq!(db.checkpoint(path).unwrap(), prior);
    assert_eq!(db.unresolved_parent_count().unwrap(), 0);
    let version = db.publication_version().unwrap();
    drop(db);
    let db = Store::open_writer(&file).unwrap();
    assert_eq!(db.publication_version().unwrap(), version);
    assert_usage(&db, None);
}

#[test]
fn a_pre_fork_copy_does_not_conflict_with_the_original_spawned_response() {
    let original = rollout();
    let mut fork = original.clone();
    fork[0] = json!({"type":"session_meta","timestamp":"2026-12-19T00:00:04Z","payload":{
        "id":"01a12ada-edfc-75a3-a451-d6312dd93d6f", "forked_from_id":CHILD,
        "creator_account_id":"pro"
    }});
    for (first, second) in [(&original, &fork), (&fork, &original)] {
        let (_temp, db) = replay(first);
        observe(&db, ROOT, "root", Some("pro"));
        import(&db, "other.jsonl", second);
        assert_usage(&db, Some("pro"));
    }
}

#[test]
fn child_turn_inheritance_limits_are_measured_in_bytes() {
    let limit = "é".repeat(128);
    for (turn, account) in [(limit.clone(), Some("pro")), (format!("{limit}x"), None)] {
        let mut lines = rollout();
        lines[1]["payload"]["turn_id"] = json!(turn);
        lines[2]["payload"]["turn_id"] = json!(turn);
        let (_temp, db) = replay(&lines);
        observe(&db, ROOT, "root", Some("pro"));
        assert_usage(&db, account);
    }
}

#[test]
fn cached_cycle_and_account_follow_late_corrections_while_all_usage_is_stable() {
    use crate::usage::history::{Health, snapshot};
    let (_temp, db) = replay(&rollout());
    let now = parse_timestamp(START).unwrap() + 10;
    let totals = |account| {
        let update = snapshot(&db, now, now as u64 + 10, Some(account), Health::default()).unwrap();
        [update.codex_all, update.codex_account].map(|view| {
            let total = view.cycle.unwrap().total;
            assert_eq!(total.tokens, view.recent[0].total.tokens);
            total.tokens.total()
        })
    };
    assert_eq!(totals("pro"), [110, 0]);
    observe(&db, ROOT, "root", Some("pro"));
    assert_eq!(totals("pro"), [110, 110]);
    assert_eq!(totals("plus"), [110, 0]);
    observe(&db, ROOT, "root", Some("plus"));
    assert_eq!(totals("pro"), [110, 0]);
}

#[test]
fn a_fork_creator_cannot_override_the_original_or_duplicate_an_unpaired_count() {
    let original = rollout();
    let mut unpaired = original.clone();
    unpaired.remove(2);
    let mut fork = original.clone();
    fork[0] = json!({"type":"session_meta","timestamp":"2026-12-19T00:00:04Z","payload":{
        "id":"01a12ada-edfc-75a3-a451-d6312dd93d6f", "forked_from_id":CHILD,
        "creator_account_id":"plus"
    }});
    let mut sibling = fork.clone();
    sibling[0]["payload"]["id"] = json!("01a12ada-edfc-75a3-a451-d6312dd93d70");
    sibling[0]["payload"]["creator_account_id"] = json!("another");
    let (_temp, db) = replay(&fork);
    observe(&db, ROOT, "root", Some("pro"));
    import(&db, "sibling.jsonl", &sibling);
    assert_usage(&db, None);
    assert_eq!(db.unresolved_parent_count().unwrap(), 2);
    import(&db, "original.jsonl", &original);
    assert_usage(&db, Some("pro"));
    assert_eq!(db.unresolved_parent_count().unwrap(), 0);

    for (source, expected) in [(&original, Some("pro")), (&unpaired, None)] {
        for (first, second) in [(source, &fork), (&fork, source)] {
            let (_temp, db) = replay(first);
            observe(&db, ROOT, "root", Some("pro"));
            import(&db, "other.jsonl", second);
            assert_usage(&db, expected);
            assert_eq!(db.unresolved_parent_count().unwrap(), 0);
        }
    }
}

#[test]
fn a_second_response_to_the_identical_count_cannot_hide_behind_deduplication() {
    let mut a = rollout();
    a[0]["payload"] = json!({"id":CHILD, "parent_thread_id":ROOT});
    let mut b = a.clone();
    b[2]["payload"]["response_id"] = json!("second");
    b[2]["payload"]["root_turn_id"] = json!("second-root");
    for (first, second) in [(&a, &b), (&b, &a)] {
        let (_temp, db) = replay(first);
        observe(&db, ROOT, "root", Some("pro"));
        observe(&db, ROOT, "second-root", Some("plus"));
        import(&db, "other.jsonl", second);
        assert_usage(&db, None);
    }
}

#[test]
fn replay_never_combines_an_owner_and_response_id_from_different_observations() {
    let first = rollout();
    let mut other = first.clone();
    other[2]["payload"]["thread_id"] = json!(ROOT);
    other[2]["payload"]["response_id"] = json!("other");
    other[3]["timestamp"] = json!("2026-12-19T00:00:03.001Z");
    for (a, b) in [(&first, &other), (&other, &first)] {
        let (_temp, db) = replay(a);
        observe(&db, ROOT, "root", Some("pro"));
        import(&db, "other.jsonl", b);
        import(&db, "replay.jsonl", b);
        assert_usage(&db, None);
    }
}

#[test]
fn replay_preserves_both_cumulative_keys_of_one_response() {
    let mut complete = rollout();
    complete[3]["payload"]["info"]["total_token_usage"] =
        json!({"input_tokens":200, "cached_input_tokens":40, "output_tokens":20});
    let mut bare = complete.clone();
    bare.remove(2);
    let reverse = pair_orders(rollout())[1].clone();
    for files in [
        [&bare, &reverse, &complete],
        [&complete, &reverse, &bare],
        [&bare, &complete, &reverse],
        [&reverse, &bare, &complete],
        [&reverse, &complete, &bare],
        [&complete, &bare, &reverse],
    ] {
        let (_temp, db) = replay(files[0]);
        observe(&db, ROOT, "root", Some("pro"));
        import(&db, "second.jsonl", files[1]);
        import(&db, "third.jsonl", files[2]);
        assert_usage(&db, Some("pro"));
    }
}

#[test]
fn an_unpaired_count_and_a_timestamped_copy_share_the_same_proven_response() {
    let mut bare = rollout();
    bare.remove(2);
    let mut paired = rollout();
    paired[3]["timestamp"] = json!("2026-12-19T00:00:04.001Z");
    for (first, second) in [(&bare, &paired), (&paired, &bare)] {
        let (_temp, db) = replay(first);
        observe(&db, ROOT, "root", Some("pro"));
        import(&db, "copy.jsonl", second);
        assert_usage(&db, Some("pro"));
        let start = parse_timestamp(START).unwrap();
        assert_eq!(db.records(start, start + 4).unwrap().len(), 1);
    }
}

#[test]
fn a_rejected_source_revision_is_idempotent_and_cannot_lend_its_account() {
    let (_temp, db) = replay(&rollout());
    let mut revised = rollout();
    revised[2]["payload"]["response_id"] = json!("revision");
    let usage = json!({"input_tokens":200, "cached_input_tokens":40, "output_tokens":20});
    for key in ["usage", "thread_token_usage"] {
        revised[2]["payload"][key] = usage.clone();
    }
    for key in ["last_token_usage", "total_token_usage"] {
        revised[3]["payload"]["info"][key] = usage.clone();
    }
    observe(&db, ROOT, "root", Some("pro"));
    for _ in 0..3 {
        import(&db, "child.jsonl", &revised);
        assert_usage(&db, None);
        let status = db.status().unwrap();
        assert_eq!(status["observations"], 4);
        assert_eq!(status["events"], 1);
    }
}

fn exec_lines() -> Vec<Value> {
    let mut lines = rollout();
    lines[0]["payload"] = json!({
        "id": ROOT, "session_id":ROOT, "originator":"codex_exec",
        "account_scoped":true, "source":"exec", "creator_account_id":"pro"
    });
    lines[1]["payload"]["turn_id"] = json!("root");
    lines[2]["payload"]["turn_id"] = json!("root");
    lines[2]["payload"]["thread_id"] = json!(ROOT);
    lines.insert(
        1,
        json!({"type":"event_msg","timestamp":"2026-12-19T00:00:01.010Z","payload":{
            "type":"task_started","turn_id":"root","root_turn_id":"root",
            "turn_attribution":{"turn_trigger":"exec","turn_id":"root","root_turn_id":"root"}
        }}),
    );
    lines
}

fn scan(db: &Store, lines: &[Value], file: &str) -> PathBuf {
    use crate::usage::history::{SourceFile, scan_batch};
    let path = db.path.parent().unwrap().join(file);
    let contents = lines.iter().map(|v| format!("{v}\n")).collect::<String>();
    fs::write(&path, contents).unwrap();
    let source = SourceFile {
        source: Source::Codex,
        path: path.clone(),
        modified: 0,
    };
    while !scan_batch(db, &source).unwrap() {}
    path
}

#[test]
fn fresh_exec_and_children_recover_without_inheriting_quota_or_later_turns() {
    let (_temp, db) = replay(&rollout());
    assert_usage(&db, None);
    scan(&db, &exec_lines(), "exec.jsonl");
    let status = db.status().unwrap();
    assert_eq!(status["accounts"]["pro"], 2);
    assert_eq!(status["projection"]["codex_exec_events"], 1);
    assert_eq!(status["projection"]["codex_exec_child_events"], 1);
    assert_eq!(db.observed_account(ROOT, "root").unwrap(), None);
    let mut resumed = exec_lines();
    resumed[2]["payload"]["turn_id"] = json!("later");
    resumed[3]["payload"]["turn_id"] = json!("later");
    resumed[3]["payload"]["root_turn_id"] = json!("later");
    resumed[3]["payload"]["response_id"] = json!("later");
    scan(&db, &resumed, "resume.jsonl");
    assert_eq!(db.status().unwrap()["unattributed_events"], 1);
    observe(&db, ROOT, "root", None);
    assert_eq!(db.status().unwrap()["unattributed_events"], 3);
}

#[test]
fn old_checkpoints_upgrade_once_without_replaying_counts() {
    use crate::usage::history::{SourceFile, scan_batch};
    let (_temp, db) = replay(&[]);
    let path = scan(&db, &exec_lines(), "exec.jsonl");
    assert_usage(&db, Some("pro"));
    let old = db.checkpoint(&path).unwrap().unwrap();
    db.connection
        .execute("DELETE FROM metadata WHERE key GLOB 'codex_exec:*'", [])
        .unwrap();
    db.connection.execute("UPDATE source_files SET checkpoint=json_remove(checkpoint,'$.codex_start') WHERE path=?1",[path.to_string_lossy().as_ref()]).unwrap();
    assert_usage(&db, None);
    let file = SourceFile {
        source: Source::Codex,
        path: path.clone(),
        modified: 0,
    };
    assert!(scan_batch(&db, &file).unwrap());
    assert_eq!(db.checkpoint(&path).unwrap().unwrap(), old);
    assert_usage(&db, Some("pro"));
    let writes = db.connection.total_changes();
    assert!(scan_batch(&db, &file).unwrap());
    assert_eq!(writes, db.connection.total_changes());
    fs::remove_file(path).unwrap();
    let reader = Store::open_reader(&db.path).unwrap();
    assert_usage(&reader, Some("pro"));
}

#[test]
fn exec_start_requires_an_unambiguous_fresh_local_root() {
    for (line, pointer, invalid) in [
        (0, "/payload/source", json!("vscode")),
        (0, "/payload/account_scoped", json!(false)),
        (0, "/payload/session_id", json!(CHILD)),
        (0, "/payload/originator", json!("other")),
        (1, "/timestamp", json!("2026-12-19T00:01:01Z")),
        (1, "/payload/turn_attribution/turn_trigger", json!("user")),
        (
            1,
            "/payload/turn_attribution/root_turn_id",
            json!("another"),
        ),
    ] {
        let (_temp, db) = replay(&[]);
        let mut lines = exec_lines();
        *lines[line].pointer_mut(pointer).unwrap() = invalid;
        scan(&db, &lines, "exec.jsonl");
        assert_usage(&db, None);
    }
    let (_temp, db) = replay(&[]);
    let mut lines = exec_lines();
    lines[0]["payload"]["forked_from_id"] = json!(CHILD);
    scan(&db, &lines, "fork.jsonl");
    assert_usage(&db, None);
    let mut other = exec_lines();
    other[0]["payload"]["creator_account_id"] = json!("another");
    scan(&db, &exec_lines()[..2], "initial.jsonl");
    scan(&db, &other[..2], "other.jsonl");
    scan(&db, &exec_lines()[..2], "again.jsonl");
    assert_eq!(
        db.get_meta(&format!("codex_exec:{ROOT}"))
            .unwrap()
            .as_deref(),
        Some("null")
    );
}

#[test]
fn compaction_uses_the_response_turn_even_before_its_context_arrives() {
    let mut lines = exec_lines();
    lines[2]["payload"]["turn_id"] = json!("old");
    lines[4] = json!({"type":"compacted","timestamp":"2026-12-19T00:00:03Z","payload":{"compaction_response_id":"response"}});
    let (_temp, db) = replay(&lines);
    observe(&db, ROOT, "old", Some("old-account"));
    assert_usage(&db, None);
    assert_eq!(
        db.status().unwrap()["projection"]["codex_unassigned"],
        json!({"missing_turn":1})
    );
    observe(&db, ROOT, "root", Some("new-account"));
    assert_usage(&db, Some("new-account"));
}

#[test]
fn user_confirmations_are_reversible_exact_and_cannot_supply_quota() {
    let (_temp, db) = replay(&rollout());
    let path = db.path.with_extension("confirmations.json");
    let ts = parse_timestamp(START).unwrap() + 3;
    let confirmed = json!({"session":CHILD,"response":"response","ts":ts,"account":"pro"});
    let reader = |v: Value| {
        fs::write(&path, v.to_string()).unwrap();
        Store::open_reader(&db.path).unwrap()
    };
    for (field, value) in [
        ("ts", json!(ts + 1)),
        ("account", json!("other")),
        ("response", json!("other")),
        ("session", json!(ROOT)),
    ] {
        let mut wrong = confirmed.clone();
        wrong[field] = value;
        assert_usage(&reader(json!([wrong])), None);
    }
    let invalid = reader(json!([confirmed, confirmed]));
    assert_eq!(invalid.status().unwrap()["invalid_confirmations"], true);
    assert_usage(&invalid, None);
    let corrected = reader(json!([confirmed]));
    assert_usage(&corrected, Some("pro"));
    assert_eq!(
        corrected.status().unwrap()["projection"]["codex_confirmed_events"],
        1
    );
    assert_eq!(corrected.observed_account(CHILD, "child").unwrap(), None);
    observe(&db, CHILD, "child", Some("another"));
    assert_usage(&corrected, Some("another"));
    observe(&db, CHILD, "child", Some("pro"));
    assert_usage(&corrected, Some("pro"));
    fs::remove_file(path).unwrap();
    assert_usage(&Store::open_reader(&db.path).unwrap(), None);
}

#[test]
fn explicit_embedded_identity_blocks_user_confirmation() {
    let (_temp, db) = replay(&rollout());
    observe(&db, CHILD, "child", None);
    fs::write(db.path.with_extension("confirmations.json"),json!([{
        "session":CHILD,"response":"response","ts":parse_timestamp(START).unwrap()+3,"account":"pro"
    }]).to_string()).unwrap();
    assert_usage(&Store::open_reader(&db.path).unwrap(), None);
}

#[test]
fn a_later_response_never_charges_the_previous_turn_or_initial_exec_account() {
    for count_first in [false, true] {
        let mut lines = exec_lines();
        // Existing ledgers retain only the response and count. Simulate a
        // newer explicit turn with the older context still on both records.
        lines[3]["payload"]["turn_id"] = json!("later");
        lines[3]["payload"]["root_turn_id"] = json!("later");
        if count_first {
            lines.swap(3, 4);
        }
        for account in [None, Some("new-account")] {
            let (_temp, db) = replay(&[]);
            scan(&db, &lines, "exec.jsonl");
            assert_usage(&db, None);
            observe(&db, ROOT, "root", Some("old-account"));
            assert_usage(&db, None);
            observe(&db, ROOT, "later", account);
            assert_usage(&db, account);
            assert_eq!(db.status().unwrap()["projection"]["codex_exec_events"], 0);
            // Simulate the effective record written before turn corrections.
            db.connection
                .execute(
                    "UPDATE events SET record=json_remove(record,'$.codex_turn')",
                    [],
                )
                .unwrap();
            assert_usage(&reopen_legacy(db), account);
        }
    }
}

#[test]
fn task_start_prevents_a_bare_count_or_quota_from_using_a_stale_turn() {
    let mut lines = exec_lines();
    lines[3] = json!({"type":"event_msg","timestamp":"2026-12-19T00:00:02Z",
        "payload":{"type":"task_started","turn_id":"later","root_turn_id":"later"}});
    lines[4]["payload"]["rate_limits"] =
        json!({"limit_id":"codex","primary":{"used_percent":20,"window_minutes":300}});
    let (_temp, db) = replay(&[]);
    scan(&db, &lines, "exec.jsonl");
    assert_usage(&db, None);
    observe(&db, ROOT, "later", Some("plus"));
    assert_usage(&db, Some("plus"));

    let mut hot = evidence::quota_header(&lines[0].to_string()).unwrap();
    let mut durable = Context::default();
    for line in &lines {
        let line = line.to_string();
        assert!(evidence::quota_line(&line, &mut hot).is_none());
        let (_, quota) = evidence::parse_line_with_quota(
            Source::Codex,
            &line,
            Path::new("/synthetic"),
            0,
            &mut durable,
        )
        .unwrap();
        assert!(quota.is_none());
    }
    let new_context = json!({"type":"turn_context","payload":{"turn_id":"later"}}).to_string();
    evidence::quota_line(&new_context, &mut hot);
    assert_eq!(
        evidence::quota_line(&lines[4].to_string(), &mut hot)
            .unwrap()
            .turn,
        "later"
    );
}

#[test]
fn task_start_cuts_both_pairing_directions_without_changing_cumulative_keys() {
    for count_first in [false, true] {
        let mut lines = exec_lines();
        if count_first {
            lines.swap(3, 4);
        }
        lines.insert(
            4,
            json!({"type":"event_msg","payload":{
                "type":"task_started","turn_id":"later"
            }}),
        );
        let mut context = Context::default();
        let mut entries = Vec::new();
        for (offset, line) in lines.iter().enumerate() {
            entries.extend(
                evidence::parse_line(
                    Source::Codex,
                    &line.to_string(),
                    Path::new("/synthetic"),
                    offset as u64,
                    &mut context,
                )
                .unwrap(),
            );
        }
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].turn.as_deref(), Some("later"));
        assert!(
            entries
                .iter()
                .all(|e| e.related_key.is_none() && e.related_response.is_none())
        );
        let count = &entries[usize::from(!count_first)];
        let key: Value = serde_json::from_str(&count.key).unwrap();
        assert_eq!(key[2], "root");
    }
}

#[test]
fn child_compaction_uses_its_explicit_turn_with_or_without_a_later_count() {
    for stale_turn in [json!("old"), Value::Null] {
        let mut lines = rollout();
        lines[1]["payload"]["turn_id"] = stale_turn;
        lines.insert(
            3,
            json!({"type":"compacted","timestamp":"2026-12-19T00:00:02.100Z",
            "payload":{"compaction_response_id":"response"}}),
        );
        for end in [4, 5] {
            let (_temp, db) = replay(&lines[..end]);
            observe(&db, CHILD, "old", Some("old-account"));
            observe(&db, ROOT, "root", Some("pro"));
            assert_usage(&db, Some("pro"));
            observe(&db, CHILD, "child", None);
            assert_usage(&db, None);
        }
    }
}

#[test]
fn conflicting_response_turns_cannot_charge_the_first_exec_or_direct_account() {
    let mut original = exec_lines();
    original[3]["payload"]["response_id"] = json!("a");
    let mut later = original.clone();
    later[3]["payload"]["response_id"] = json!("b");
    later[3]["payload"]["turn_id"] = json!("later");
    later[3]["payload"]["root_turn_id"] = json!("later");
    for (first, second) in [(&original, &later), (&later, &original)] {
        let (_temp, db) = replay(&[]);
        scan(&db, first, "exec.jsonl");
        scan(&db, second, "copy.jsonl");
        observe(&db, ROOT, "later", None);
        assert_usage(&db, None);
        observe(&db, ROOT, "root", Some("direct"));
        assert_usage(&db, None);
    }
}

#[test]
fn conflicting_compaction_turns_without_context_cannot_borrow_direct_identity() {
    let mut lines = rollout();
    lines[1]["payload"]["turn_id"] = Value::Null;
    lines[3] = json!({"type":"compacted","timestamp":"2026-12-19T00:00:03Z",
        "payload":{"compaction_response_id":"response"}});
    let (_temp, db) = replay(&lines);
    observe(&db, CHILD, "child", Some("direct"));
    assert_usage(&db, Some("direct"));
    lines[2]["payload"]["turn_id"] = json!("later");
    import(&db, "other.jsonl", &lines);
    assert_usage(&db, None);
}

#[test]
fn compaction_count_stays_paired_across_its_delayed_turn_context() {
    let mut lines = rollout();
    let current = lines[1].clone();
    lines[1]["payload"]["turn_id"] = json!("old");
    lines.insert(
        2,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"child"}}),
    );
    lines.insert(
        4,
        json!({"type":"compacted","timestamp":"2026-12-19T00:00:02.100Z",
        "payload":{"compaction_response_id":"response"}}),
    );
    lines.insert(5, current);
    let reversed = [0, 1, 2, 6, 5, 3, 4].map(|i| lines[i].clone());
    for input in [&lines[..], &reversed[..]] {
        let (_temp, db) = replay(input);
        observe(&db, ROOT, "root", Some("pro"));
        assert_usage(&db, Some("pro"));
    }
}

#[test]
fn replayed_task_start_supersedes_an_old_bare_counts_stale_context() {
    let mut lines = exec_lines();
    lines.remove(3);
    let (_tmp, db) = replay(&lines);
    observe(&db, ROOT, "root", Some("pro"));
    assert_usage(&db, Some("pro"));
    lines.insert(
        3,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"later"}}),
    );
    observe(&db, ROOT, "later", None);
    import(&db, "child.jsonl", &lines);
    assert_usage(&db, None);
    import(&db, "again", &lines);
    assert_usage(&db, None);
}

#[test]
fn repeated_context_after_compaction_keeps_the_pending_response() {
    let mut lines = rollout();
    lines.insert(
        3,
        json!({"type":"compacted","timestamp":"2026-12-19T00:00:02.100Z",
        "payload":{"compaction_response_id":"response"}}),
    );
    lines.insert(4, lines[1].clone());
    let (_temp, db) = replay(&lines);
    observe(&db, ROOT, "root", Some("pro"));
    assert_usage(&db, Some("pro"));
}

#[test]
fn upgrade_assigns_a_repeated_count_to_its_earliest_day_and_retries_atomically() {
    for paired in [false, true] {
        check_repeated_count_upgrade(paired);
    }
}

fn check_repeated_count_upgrade(paired: bool) {
    let mut earlier = rollout();
    earlier[0]["payload"] = json!({"id":CHILD,"creator_account_id":"pro"});
    let mut later = earlier.clone();
    earlier.remove(2);
    later[3]["timestamp"] = json!("2026-12-20T00:00:03Z");
    if paired {
        later[2]["timestamp"] = json!("2026-12-20T00:00:02Z");
        later[2]["payload"]["session_id"] = json!(CHILD);
    } else {
        later.remove(2);
    }
    let (_temp, db) = replay(&later);
    let path = db.path.clone();
    let original = db.records(0, i64::MAX).unwrap().remove(0);
    let old_id: i64 = db
        .connection
        .query_row("SELECT observation_id FROM events", [], |r| r.get(0))
        .unwrap();
    import(&db, "earlier", &earlier);
    let boundary = parse_timestamp("2026-12-20T00:00:00Z").unwrap();
    assert_eq!(db.records(0, boundary).unwrap().len(), 1);
    db.connection
        .execute(
            "UPDATE events SET ts=?1,record=?2,observation_id=?3",
            params![
                original.ts,
                serde_json::to_string(&original).unwrap(),
                old_id
            ],
        )
        .unwrap();
    db.connection
        .execute_batch(
            "DELETE FROM metadata WHERE key='usage_provenance_v1';
        CREATE TRIGGER fail_repair BEFORE INSERT ON events BEGIN
          SELECT RAISE(ABORT,'repair interrupted');
        END;",
        )
        .unwrap();
    let before = db.publication_version().unwrap();
    let cursor = db.checkpoint(Path::new("/synthetic/earlier")).unwrap();
    drop(db);
    assert!(matches!(Store::open_writer(&path), Err(e) if e.contains("repair interrupted")));
    let db = Store::open_reader(&path).unwrap();
    assert_eq!(db.get_meta("usage_provenance_v1").unwrap(), None);
    assert_eq!(db.publication_version().unwrap(), before);
    assert_eq!(
        db.checkpoint(Path::new("/synthetic/earlier")).unwrap(),
        cursor
    );
    assert_eq!(db.records(0, i64::MAX).unwrap(), [original]);
    drop(db);
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TRIGGER fail_repair")
        .unwrap();
    let db = Store::open_writer(&path).unwrap();
    assert_eq!(db.records(0, boundary).unwrap().len(), 1);
    assert!(db.records(boundary, i64::MAX).unwrap().is_empty());
}
