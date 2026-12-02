use super::*;
use serde_json::{Value, json};
use std::io::Write;

// 06:00 UTC on Friday, within the price book's peak interval.
const EVENT_TIME: i64 = 1_789_711_200;
const API_KEY: &str = "deepseek-official";
const ACCOUNT: &str = "deepseek-account";
const FLASH: &str = "deepseek-flash";
const PRO: &str = "deepseek-v4-pro";

fn jsonl(records: impl IntoIterator<Item = Value>) -> String {
    records
        .into_iter()
        .map(|row| row.to_string() + "\n")
        .collect()
}

// Physical row shape cross-checked against DSH's released v4 encoder.
fn header(id: &str) -> String {
    jsonl([json!({
        "type": "session", "version": 4, "id": id, "createdAt": EVENT_TIME * 1000,
        "isSeeded": false, "delegationDepth": 0,
    })])
}

fn turn(index: u64, provider: &str, model: &str) -> String {
    let starting_seq = index * 5;
    let turn = index + 1;
    let event = |offset, kind: &str, data: Value| {
        json!({
            "type": kind, "seq": starting_seq + offset, "time": EVENT_TIME * 1000, "data": data
        })
    };
    let mut final_message = event(
        2,
        "assistant/message",
        json!({
            "turn": turn, "step": 0,
            "message": {
                "id": format!("message-{turn}"), "role": "assistant",
                "content": [{"type": "text", "text": "private transcript marker"}],
                "source": {"kind": "model", "provider": provider, "model": model},
            },
            "usage": {
                "inputTokens": 100, "cacheReadTokens": 80, "cacheWriteTokens": 0,
                "outputTokens": 20, "reasoningTokens": 5, "totalTokens": 200,
            },
            "stream": [],
        }),
    );
    final_message["surfaceOp"] = json!("append");
    jsonl([
        event(0, "turn/start", json!({"turn": turn})),
        event(1, "step/start", json!({"turn": turn, "step": 0})),
        final_message,
        event(3, "step/end", json!({"turn": turn, "step": 0})),
        event(
            4,
            "turn/end",
            json!({"turn": turn, "reason": {"kind": "completed"}}),
        ),
    ])
}

fn session_path(root: &Path, project: &str, id: &str, compressed: bool) -> PathBuf {
    let path = root.join(project).join(id);
    fs::create_dir_all(&path).unwrap();
    path.join(if compressed {
        "session.v4.jsonl.zstd"
    } else {
        "session.v4.jsonl"
    })
}

fn scan_all(db: &store::Store, discovery: &mut schedule::Scheduler, files: Vec<SourceFile>) {
    let mut active = dsh_file::ActiveScan::default();
    let mut queue = VecDeque::from(files);
    while !queue.is_empty() {
        scan_dsh_queue(db, &mut queue, &mut active, discovery, Duration::MAX).unwrap();
    }
}

fn collect(
    db: &store::Store,
    discovery: &mut schedule::Scheduler,
    root: &Path,
    now: Instant,
) -> usize {
    let (files, errors) = dsh_inventory::inventory(&[(Source::Dsh, root.to_owned())]);
    assert!(errors.is_empty(), "{errors:?}");
    let files = discovery.observe(Source::Dsh, now, files);
    let count = files.len();
    scan_all(db, discovery, files);
    count
}

#[test]
fn combines_deepseek_clients_and_deduplicates_copied_session_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("data/usage.sqlite3");
    let db = store::Store::open_writer(&db_path).unwrap();
    let root = temp.path().join("sessions");
    let session = session_path(&root, "_no-cwd", "s", false);
    let copied = session_path(&root, "backup", "s", false);
    fs::write(&session, header("s") + &turn(0, API_KEY, FLASH)).unwrap();
    fs::copy(&session, copied).unwrap();
    let claude = SourceFile {
        source: Source::Claude,
        path: temp.path().join("claude.jsonl"),
        modified: 0,
    };
    fs::write(
        &claude.path,
        jsonl([json!({
            "timestamp":"2026-09-18T06:00:00Z", "type":"assistant",
            "sessionId":"claude-session-1",
            "message":{"id":"claude-1", "model":FLASH, "usage":{
                "input_tokens":200, "cache_creation_input_tokens":0,
                "cache_read_input_tokens":10, "output_tokens":40
            }}
        })]),
    )
    .unwrap();
    assert!(scan_batch(&db, &claude).unwrap());
    let mut discovery = schedule::Scheduler::default();
    let start = Instant::now();
    assert_eq!(collect(&db, &mut discovery, &root, start), 2);
    assert!(
        db.unresolved_issues().unwrap().is_empty(),
        "{:?}",
        db.unresolved_issues().unwrap()
    );
    assert_eq!(db.records(0, i64::MAX).unwrap().len(), 2);
    drop(db);

    let mut file = fs::OpenOptions::new().append(true).open(&session).unwrap();
    // Another login issues a new request in the resumed session.
    file.write_all(turn(1, ACCOUNT, PRO).as_bytes()).unwrap();
    file.write_all(turn(2, "openai", "gpt-test").as_bytes())
        .unwrap();
    drop(file);
    let db = store::Store::open_writer(&db_path).unwrap();
    let mut discovery = schedule::Scheduler::default();
    assert_eq!(collect(&db, &mut discovery, &root, start), 2);
    let update = snapshot(&db, EVENT_TIME + 1, 0, None, Health::default()).unwrap();
    let spend = &update.spends[Window::Last24Hours.code() as usize];
    let claude_flash = 200u64 * 2_000_000 + 10 * 40_000 + 40 * 8_000_000;
    let dsh_flash = 100 * 2_000_000 + 80 * 40_000 + 20 * 8_000_000;
    let dsh_pro = 100 * 9_000_000 + 80 * 300_000 + 20 * 27_000_000;
    assert_eq!(
        spend.cost_cny,
        (claude_flash + dsh_flash + dsh_pro) as f64 / 1e12
    );
    assert_eq!(spend.total_tokens(), 650);
    assert_eq!(spend.tokens.cached, 170);
    assert!(!spend.unpriced);
    assert_eq!(collect(&db, &mut discovery, &root, start), 0);
    assert!(
        !serde_json::to_string(&db.records(0, i64::MAX).unwrap())
            .unwrap()
            .contains("private transcript marker")
    );

    file = fs::OpenOptions::new().append(true).open(&session).unwrap();
    file.write_all(turn(3, API_KEY, "deepseek-unknown").as_bytes())
        .unwrap();
    assert_eq!(collect(&db, &mut discovery, &root, start), 1);
    let update = snapshot(&db, EVENT_TIME + 1, 0, None, Health::default()).unwrap();
    let spend = &update.spends[Window::Last24Hours.code() as usize];
    assert!(spend.unpriced);
    assert_eq!(spend.total_tokens(), 850);
    assert_eq!(
        spend.cost_cny,
        (claude_flash + dsh_flash + dsh_pro) as f64 / 1e12
    );
}

#[test]
fn missing_attempt_usage_marks_window_without_permanent_warning() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("data/usage.sqlite3");
    let db = store::Store::open_writer(&path).unwrap();
    let root = temp.path().join("sessions");
    let log = Ok(temp.path().join("diagnostics.log"));
    let mut discovery = schedule::Scheduler::default();
    let now = Instant::now();
    let scan = |id, route, stream| {
        let session = session_path(&root, "_no-cwd", id, false);
        let event =
            |seq, kind, data| json!({"seq":seq,"time":EVENT_TIME * 1000,"type":kind,"data":data});
        let lines = jsonl([
            event(0, "turn/start", json!({"turn":1})),
            event(1, "step/start", json!({"turn":1,"step":0})),
            event(2, "request/context", route),
            event(
                3,
                "assistant/attempt",
                json!({"turn":1,"step":0,"stream":stream}),
            ),
            event(4, "step/end", json!({"turn":1,"step":0})),
            event(
                5,
                "turn/end",
                json!({"turn":1,"reason":{"kind":"cancelled"}}),
            ),
        ]);
        fs::write(&session, header(id) + &lines).unwrap();
        session
    };
    let known_route = json!({"provider":API_KEY,"model":FLASH});
    let missing = scan("interrupted", known_route.clone(), json!([]));
    assert_eq!(collect(&db, &mut discovery, &root, now), 1);
    db.set_meta("inventory_complete", "1").unwrap();
    let health = read_health(&db, "[]", true, &log).unwrap();
    assert!(health.notice.is_none());
    let current = snapshot(&db, EVENT_TIME + 1, 0, None, health.clone()).unwrap();
    let spend = &current.spends[Window::Last24Hours.code() as usize];
    assert!(spend.unpriced && spend.incomplete_tokens);
    assert_eq!(spend.total_tokens(), 0);
    let aged = snapshot(&db, EVENT_TIME + 31 * 86_400, 0, None, health).unwrap();
    assert!(aged.spends.iter().all(|spend| !spend.unpriced));
    assert_eq!(db.status().unwrap()["dsh"]["unpriced"], 1);

    scan("unknown-route", json!({"provider":API_KEY}), json!([]));
    scan(
        "invalid-usage",
        known_route,
        json!([
            {"type":"chunk","chunk":{"type":"usage","usage":{"inputTokens":-1}}}
        ]),
    );
    assert_eq!(collect(&db, &mut discovery, &root, now), 2);

    // A v2 ledger written before this policy already contains the observation
    // and might also contain the old sticky diagnostic. Reopening corrects it
    // without touching its retained evidence or the unrelated warnings.
    db.record_issue(&store::StoreIssue {
        category: "metering".into(),
        message: dsh_event::MISSING_USAGE.into(),
        path: Some(missing.to_string_lossy().into_owned()),
        offset: Some(3),
    })
    .unwrap();
    assert_eq!(db.issue_count().unwrap(), 3);
    drop(db);
    let db = store::Store::open_writer(&path).unwrap();
    let issues = db.unresolved_issues().unwrap();
    assert_eq!(issues.len(), 2);
    assert!(
        issues
            .iter()
            .any(|i| i["message"] == "DSH attempt has no recorded model")
    );
    assert!(
        issues
            .iter()
            .any(|i| i["message"] == "invalid DSH token counter")
    );
    assert_eq!(
        read_health(&db, "[]", true, &log)
            .unwrap()
            .notice
            .as_deref(),
        Some("用量历史不完整")
    );
    let status = db.status().unwrap();
    assert_eq!(status["observations"], 3);
    assert_eq!(
        status["dsh"],
        json!({"imported":2,"unpriced":2,"unassigned":1})
    );
}

#[test]
fn missing_or_previously_empty_dsh_root_does_not_warn() {
    let dir = tempfile::tempdir().unwrap();
    let db = store::Store::open_writer(&dir.path().join("data/usage.sqlite3")).unwrap();
    let root = dir.path().join("sessions");
    let roots = [(Source::Dsh, root.clone())];
    let mut errors = Vec::new();
    check_roots(&db, &roots, &mut errors, false).unwrap();
    fs::create_dir(&root).unwrap();
    check_roots(&db, &roots, &mut errors, false).unwrap();
    fs::remove_dir(&root).unwrap();
    check_roots(&db, &roots, &mut errors, false).unwrap();
    assert!(errors.is_empty());

    fs::create_dir(&root).unwrap();
    check_roots(&db, &roots, &mut errors, true).unwrap();
    fs::remove_dir(&root).unwrap();
    check_roots(&db, &roots, &mut errors, false).unwrap();
    assert_eq!(errors.len(), 1);
    db.set_meta("inventory_errors", &serde_json::to_string(&errors).unwrap())
        .unwrap();
    // A backlog pass leaves directory diagnostics for the next inventory.
    finish_inventory(&db, false, true, true, &[]).unwrap();
    assert!(
        db.get_meta("inventory_errors")
            .unwrap()
            .unwrap()
            .contains("Previously imported root")
    );
    finish_inventory(&db, true, false, true, &[]).unwrap();
    assert_eq!(
        db.get_meta("inventory_errors").unwrap().as_deref(),
        Some("[]")
    );
}

fn write_frame(target: &mut File, data: &str) {
    let mut encoder = zstd::stream::Encoder::new(target, 1).unwrap();
    encoder.include_checksum(true).unwrap();
    encoder.write_all(data.as_bytes()).unwrap();
    encoder.finish().unwrap();
}

#[test]
fn live_append_imports_while_a_large_backfill_frame_is_in_progress() {
    let temp = tempfile::tempdir().unwrap();
    let db = store::Store::open_writer(&temp.path().join("data/usage.sqlite3")).unwrap();
    let root = temp.path().join("sessions");
    let backfill_path = session_path(&root, "_no-cwd", "backfill", true);
    let live_path = session_path(&root, "_no-cwd", "live", true);
    let source = |path: &Path| SourceFile {
        source: Source::Dsh,
        path: path.to_owned(),
        modified: EVENT_TIME,
    };
    let mut historical = File::create(&backfill_path).unwrap();
    write_frame(&mut historical, &header("backfill"));
    let history_turns = MAX_BATCH as u64 * 2 + 1;
    let data: String = (0..history_turns)
        .map(|index| turn(index, API_KEY, FLASH))
        .collect();
    write_frame(&mut historical, &data);
    let mut live = File::create(&live_path).unwrap();
    write_frame(&mut live, &header("live"));

    let mut scheduler = schedule::Scheduler::default();
    scan_all(&db, &mut scheduler, vec![source(&live_path)]);
    let checkpoint_before = db.checkpoint(&live_path).unwrap().unwrap().offset;
    let mut queues = DshQueues::default();
    queues.enqueue(vec![source(&backfill_path)], &mut scheduler, false);
    queues.scan(&db, &mut scheduler, Duration::ZERO).unwrap();
    assert!(queues.backfill.decoder.holds(&backfill_path));
    write_frame(&mut live, &turn(0, ACCOUNT, PRO));
    let live_len = live.metadata().unwrap().len();
    assert!(live_len > checkpoint_before);
    queues.enqueue(
        vec![source(&backfill_path), source(&live_path)],
        &mut scheduler,
        true,
    );
    assert_eq!(
        queues.live.queue.len(),
        1,
        "an open path stays in its original lane"
    );
    queues.scan(&db, &mut scheduler, Duration::ZERO).unwrap();
    assert_eq!(db.checkpoint(&live_path).unwrap().unwrap().offset, live_len);
    assert!(queues.live.queue.is_empty());
    assert!(queues.backfill.decoder.holds(&backfill_path));

    while !queues.is_empty() {
        queues.scan(&db, &mut scheduler, Duration::ZERO).unwrap();
    }
    assert_eq!(
        db.records(0, i64::MAX).unwrap().len() as u64,
        history_turns + 1
    );
}

#[test]
#[ignore = "synthetic DSH collector benchmark using a temporary ledger and pane activity hints"]
fn dsh_discovery_benchmark() {
    const SESSIONS: usize = 64;
    const TURNS_PER_SESSION: u64 = 32;
    for panes in [1, 8] {
        let baseline_rss = benchmarks::peak_rss_bytes();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let roots = [(Source::Dsh, root.clone())];
        let db = store::Store::open_writer(&temp.path().join("data/usage.sqlite3")).unwrap();
        let mut append_path = None;
        for index in 0..SESSIONS {
            let id = format!("session-{index}");
            let path = session_path(&root, "_no-cwd", &id, true);
            let mut file = File::create(&path).unwrap();
            write_frame(&mut file, &header(&id));
            for turn_index in 0..TURNS_PER_SESSION {
                write_frame(&mut file, &turn(turn_index, API_KEY, FLASH));
            }
            append_path = Some(path);
        }
        let mut discovery = schedule::Scheduler::default();
        let mut active = dsh_file::ActiveScan::default();
        let mut phase_metrics = Vec::new();
        let mut now = Instant::now();
        for phase in ["cold_import", "unchanged", "one_append"] {
            let mut appended_bytes = 0;
            if phase == "one_append" {
                let path = append_path.as_ref().unwrap();
                let before = fs::metadata(path).unwrap().len();
                let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
                write_frame(&mut log, &turn(TURNS_PER_SESSION, ACCOUNT, PRO));
                appended_bytes = log.metadata().unwrap().len() - before;
            }
            // Model simultaneous pane transitions without starting any model.
            if phase == "one_append" {
                let activity = (SESSIONS - panes..SESSIONS)
                    .map(|index| crate::usage::activity::SessionActivity {
                        source: Source::Dsh,
                        session: Some(format!("session-{index}")),
                        active: true,
                    })
                    .collect::<Vec<_>>();
                discovery.update_activity(now, &activity);
            }
            let before = active.metrics();
            let start = Instant::now();
            let inventory_due = discovery.discoveries(now).contains(&Source::Dsh);
            let files = if inventory_due {
                let (files, errors) = dsh_inventory::inventory(&roots);
                assert!(errors.is_empty());
                discovery.observe(Source::Dsh, now, files)
            } else {
                discovery.probe(now)
            };
            let mut queue = VecDeque::from(files);
            let queued = queue.len();
            while !queue.is_empty() {
                scan_dsh_queue(&db, &mut queue, &mut active, &mut discovery, Duration::MAX)
                    .unwrap();
            }
            let after = active.metrics();
            let opens = after.0 - before.0;
            let verified_bytes = after.1 - before.1;
            match phase {
                "cold_import" => assert_eq!(queued, SESSIONS),
                "unchanged" => assert_eq!((queued, opens, verified_bytes), (0, 0, 0)),
                _ => {
                    assert!(
                        !inventory_due,
                        "active append should bypass directory inventory"
                    );
                    assert_eq!((queued, opens, verified_bytes), (1, 1, appended_bytes));
                }
            }
            phase_metrics.push(json!({
                "phase": phase, "inventories": usize::from(inventory_due), "queued": queued, "opens": opens,
                "verified_compressed_bytes": verified_bytes, "elapsed_us": start.elapsed().as_micros(),
            }));
            now += Duration::from_secs(30);
        }
        let spend = snapshot(&db, EVENT_TIME + 1, 0, None, Health::default()).unwrap();
        assert_eq!(
            spend.spends[Window::Last24Hours.code() as usize].total_tokens(),
            (SESSIONS as u64 * TURNS_PER_SESSION + 1) * 200,
        );
        println!(
            "{}",
            json!({
                "synthetic_panes": panes, "sessions": SESSIONS, "turns_per_session": TURNS_PER_SESSION,
                "phases": phase_metrics, "peak_rss_bytes": benchmarks::peak_rss_bytes(),
                "additional_peak_rss_bytes": benchmarks::peak_rss_bytes().saturating_sub(baseline_rss),
            })
        );
    }
}
