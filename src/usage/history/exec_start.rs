//! An exec process has no interactive pane. Only the first turn of a fresh
//! local run can use the account selected at creation.
use super::evidence::timestamp_order;
use crate::adapter::codex::identity::canonical_uuid;
use crate::usage::attribution::{valid_account, valid_turn};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Start {
    Other,
    Exec {
        session: String,
        turn: String,
        account: String,
    },
}

// Never rescan a large transcript for provenance. None means a partial prefix,
// eligible for another look when the writer appends the missing newline.
pub(super) fn read(file: impl Read) -> std::io::Result<Option<Start>> {
    let mut reader = BufReader::new(file.take(128 * 1024));
    let mut lines = [Vec::new(), Vec::new()];
    for line in &mut lines {
        reader.read_until(b'\n', line)?;
        if line.last() != Some(&b'\n') {
            return Ok((reader.get_ref().limit() == 0).then_some(Start::Other));
        }
    }
    Ok(Some(parse(&lines[0], &lines[1]).unwrap_or(Start::Other)))
}

fn parse(header: &[u8], first: &[u8]) -> Option<Start> {
    let header: Value = serde_json::from_slice(header).ok()?;
    let first: Value = serde_json::from_slice(first).ok()?;
    let h = &header["payload"];
    let t = &first["payload"];
    let a = &t["turn_attribution"];
    let session = h["id"].as_str()?;
    let account = h["creator_account_id"].as_str()?;
    let turn = t["turn_id"].as_str()?;
    let created = timestamp_order(header["timestamp"].as_str()?)?;
    let started = timestamp_order(first["timestamp"].as_str()?)?;
    (header["type"] == "session_meta"
        && h["source"] == "exec"
        && h["originator"] == "codex_exec"
        && h["account_scoped"] == true
        && canonical_uuid(session)
        && h["session_id"] == session
        && valid_account(account)
        && ["parent_thread_id", "parent_session_id", "forked_from_id", "history_base"]
            .iter().all(|key| h[*key].is_null())
        && first["type"] == "event_msg"
        && t["type"] == "task_started"
        && valid_turn(turn)
        && t["root_turn_id"] == turn
        && a["turn_trigger"] == "exec"
        && a["turn_id"] == turn
        && a["root_turn_id"] == turn
        && a["parent_turn_id"].is_null()
        // A later resume of an empty thread is not an initial execution.
        && started >= created && started <= (created.0.checked_add(1)?, created.1))
        .then(|| Start::Exec {
            session: session.into(),
            turn: turn.into(),
            account: account.into(),
        })
}
