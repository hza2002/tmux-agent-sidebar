//! Resolve turn identity on ingestion and account eligibility at query time.
use super::{Connection, Evidence, Result, Store, evidence, params, sql};
use crate::adapter::codex::identity::canonical_uuid;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};

#[derive(Default, Debug, PartialEq, Eq, serde::Serialize)]
pub(in crate::usage::history) struct ProjectionStats {
    pub(super) codex_direct_events: u64,
    pub(super) codex_historical_events: u64,
    pub(super) codex_root_events: u64,
    pub(super) codex_exec_events: u64,
    pub(super) codex_exec_child_events: u64,
    pub(super) codex_confirmed_events: u64,
    pub(super) codex_unassigned: BTreeMap<Gap, u64>,
    pub(super) claude_copies_skipped: u64,
}

#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Gap {
    MissingCreator,
    MissingTurn,
    MissingRoot,
    Conflict,
    RootConflict,
    NonAccount,
    AccountMismatch,
    UnverifiedLineage,
}

// Missing evidence is an ordinary outcome. Only storage failures abort a query.
type Assignment = std::result::Result<String, Gap>;

impl Gap {
    pub fn allows_confirmation(self) -> bool {
        matches!(
            self,
            Self::MissingTurn | Self::MissingRoot | Self::Conflict | Self::RootConflict
        )
    }
}

/// Reconciliation already has every alias in memory. Persist only turn
/// corrections on the effective event, never on canonical observations.
/// An explicit JSON null marks a conflict and blocks stale-context fallback.
pub(super) fn resolve_turn(
    tx: &Connection,
    key: &str,
    selected: &Evidence,
    items: &[Evidence],
) -> Result<()> {
    if selected.source != "codex" {
        return Ok(());
    }
    // Match the direct owner used by usage.sql even when the response
    // key fell back to a root session because thread_id was absent.
    let owner = selected
        .parent_session
        .as_ref()
        .and_then(|_| serde_json::from_str::<LocalEvent>(&selected.canonical).ok())
        .filter(|e| e.context.parent_thread_id.is_some())
        .map(|e| e.context.id)
        .or(selected.session.as_deref());
    let mut turn: Option<String> = None;
    let mut matched = false;
    let mut owned = false;
    for response in items
        .iter()
        .filter(|e| e.kind == "token_usage_record" && !e.is_fork_copy())
    {
        let facts: Value = serde_json::from_str(&response.canonical)
            .map_err(|_| "invalid stored Codex response")?;
        if facts["context"]["id"].as_str() != owner
            || facts["payload_thread_id"]
                .as_str()
                .is_some_and(|id| Some(id) != owner)
        {
            continue;
        }
        matched = true;
        owned |= response.key == key;
        let explicit = match facts.get("payload_turn_id") {
            None => selected.turn.as_deref(),
            Some(value) => value
                .as_str()
                .filter(|t| crate::usage::attribution::valid_turn(t)),
        };
        if explicit.is_none() || turn.is_some() && turn.as_deref() != explicit {
            turn = None;
            break;
        }
        turn = explicit.map(str::to_owned);
    }
    if !matched {
        return Ok(());
    }
    // A rejected source revision cannot choose a new account for the survivor.
    if !owned {
        turn = None;
    }
    if turn.is_none() || turn != selected.turn {
        tx.execute(
            "UPDATE events SET record=json_set(record,'$.codex_turn',?2) WHERE event_key=?1",
            params![key, turn],
        )
        .map_err(sql)?;
    }
    Ok(())
}

#[derive(Deserialize, PartialEq)]
struct Child<'a> {
    id: &'a str,
    parent_thread_id: &'a str,
    session_timestamp: &'a str,
    forked_from_id: Option<&'a str>,
    creator_account_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct Event<'a> {
    #[serde(borrow)]
    context: Child<'a>,
    timestamp: &'a str,
    payload_thread_id: Option<&'a str>,
    payload_turn_id: Option<&'a str>,
    payload_session_id: Option<&'a str>,
    payload_root_turn_id: Option<&'a str>,
}

fn root_turn<'a>(selected: &str, response: &'a str) -> Option<(&'a str, &'a str)> {
    let event: Event = serde_json::from_str(selected).ok()?;
    let response: Event = serde_json::from_str(response).ok()?;
    let child = response.context;
    let turn = response.payload_turn_id?;
    let root = response.payload_root_turn_id?;
    let created = evidence::timestamp_order(child.session_timestamp)?;
    (event.context == child
        && child.id != child.parent_thread_id
        && canonical_uuid(child.id)
        && child
            .forked_from_id
            .is_none_or(|id| id == child.parent_thread_id)
        && response.payload_session_id? == child.parent_thread_id
        && response.payload_thread_id? == child.id
        && crate::usage::attribution::valid_turn(turn)
        && crate::usage::attribution::valid_turn(root)
        && root != turn
        && evidence::timestamp_order(event.timestamp)? > created
        && evidence::timestamp_order(response.timestamp)? > created)
        .then_some((child.parent_thread_id, root))
}

#[derive(Deserialize)]
struct LocalTurn<'a> {
    id: &'a str,
    parent_thread_id: Option<&'a str>,
    parent_session_id: Option<&'a str>,
    forked_from_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct LocalEvent<'a> {
    #[serde(borrow)]
    context: LocalTurn<'a>,
    payload_thread_id: Option<&'a str>,
}

fn local_turn<'a>(selected: &'a str, turn: Option<&'a str>) -> Option<(&'a str, &'a str)> {
    let event: LocalEvent = serde_json::from_str(selected).ok()?;
    let c = event.context;
    let turn = turn?;
    (c.parent_thread_id.is_none()
        && c.parent_session_id.is_none()
        && c.forked_from_id.is_none()
        && event.payload_thread_id.is_none_or(|id| id == c.id)
        && canonical_uuid(c.id)
        && crate::usage::attribution::valid_turn(turn))
    .then_some((c.id, turn))
}

enum Origin {
    Daemon(String),
    Exec(String),
    Unknown(Gap),
}

impl Origin {
    fn lookup(db: &Store, session: &str, turn: &str) -> Result<Self> {
        if let Some(observation) = db.turn_observation(session, turn)? {
            return Ok(match observation.account {
                Some(account) => Self::Daemon(account),
                None if observation.runtime == "conflict" => Self::Unknown(Gap::RootConflict),
                None => Self::Unknown(Gap::NonAccount),
            });
        }
        let Some(raw) = db.get_meta(&format!("codex_exec:{session}"))? else {
            return Ok(Self::Unknown(Gap::MissingTurn));
        };
        let initial: Option<(String, String)> =
            serde_json::from_str(&raw).map_err(|_| "invalid stored exec start".to_owned())?;
        Ok(match initial {
            Some((first, account))
                if first == turn && crate::usage::attribution::valid_account(&account) =>
            {
                Self::Exec(account)
            }
            None => Self::Unknown(Gap::Conflict),
            _ => Self::Unknown(Gap::MissingTurn),
        })
    }
}

#[derive(Default)]
pub(super) struct Projection {
    pub stats: ProjectionStats,
    // Many responses refer to one root turn. Cache only within this read
    // transaction so late observations and conflicts are visible next time.
    roots: HashMap<(String, String), Origin>,
    copy_second: Option<i64>,
    first_message: String,
    copies: HashSet<Value>,
}

impl Projection {
    pub fn derived_account(
        &mut self,
        db: &Store,
        selected: &str,
        response: Option<&str>,
        turn: Option<&str>,
        creator: Option<&str>,
    ) -> Result<Assignment> {
        let identity = match response {
            Some(response) => root_turn(selected, response),
            None => local_turn(selected, turn),
        };
        let Some((session, turn)) = identity else {
            return Ok(Err(Gap::UnverifiedLineage));
        };
        // All-history status also uses this cache. Eviction only costs a new
        // indexed lookup within the same read transaction.
        if self.roots.len() >= 1024 {
            self.roots.clear();
        }
        let account = match self.roots.entry((session.to_owned(), turn.to_owned())) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Origin::lookup(db, session, turn)?),
        };
        Ok(match account {
            Origin::Daemon(id) if response.is_some() && creator.is_none_or(|c| c == id) => {
                self.stats.codex_root_events += 1;
                Ok(id.clone())
            }
            Origin::Exec(id) if creator == Some(id.as_str()) => {
                if response.is_some() {
                    self.stats.codex_exec_child_events += 1;
                } else {
                    self.stats.codex_exec_events += 1;
                }
                Ok(id.clone())
            }
            Origin::Unknown(Gap::MissingTurn) if response.is_some() => Err(Gap::MissingRoot),
            Origin::Unknown(reason) => Err(*reason),
            _ => Err(Gap::AccountMismatch),
        })
    }

    pub fn copied_message(&mut self, second: i64, canonical: &str) -> bool {
        // Copies retain the exact timestamp. Read in second order and only
        // decode identities if a second message lands in that same second.
        if self.copy_second != Some(second) {
            self.copy_second = Some(second);
            self.copies.clear();
            self.first_message.clear();
            self.first_message.push_str(canonical);
            return false;
        }
        if !self.first_message.is_empty() {
            if let Some(first) = copy_identity(&self.first_message) {
                self.copies.insert(first);
            }
            self.first_message.clear();
        }
        let copied = copy_identity(canonical).is_some_and(|key| !self.copies.insert(key));
        self.stats.claude_copies_skipped += u64::from(copied);
        copied
    }
}

fn copy_identity(canonical: &str) -> Option<Value> {
    let mut event: Value = serde_json::from_str(canonical).ok()?;
    if event["source"] != "claude"
        || !event["message"]["id"].as_str().is_some_and(canonical_uuid)
        || evidence::claude_request_id(&event).is_some()
        || event["sessionId"].as_str().is_none_or(str::is_empty)
        || event["cwd"].as_str().is_none_or(|s| s.trim().is_empty())
        // The parser accepts UTC only. Require at least millisecond precision.
        || event["timestamp"].as_str().is_none_or(|ts| ts.len() < 24)
    {
        return None;
    }
    // Normalize missing, null and empty request IDs, preserving all other
    // evidence. A malformed non-string ID cannot establish a safe copy.
    for id in [&event["requestId"], &event["message"]["request_id"]] {
        if !id.is_null() && !id.is_string() {
            return None;
        }
    }
    let fields = event.as_object_mut()?;
    fields.remove("sessionId");
    fields.remove("requestId");
    fields
        .get_mut("message")?
        .as_object_mut()?
        .remove("request_id");
    Some(event)
}
