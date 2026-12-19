//! Optional, reversible operator corrections for individual unresolved responses.
//! Keep them out of runtime observations, raw evidence, and quota.
use super::{Path, Result, json};
use crate::usage::attribution::valid_account;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{ErrorKind, Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    session: String,
    response: String,
    ts: i64,
    account: String,
}

#[derive(Default)]
pub(super) struct Confirmations {
    entries: HashMap<String, (i64, String)>,
    pub invalid: bool,
}

impl Confirmations {
    pub fn load(path: &Path) -> Self {
        Self::read(path).unwrap_or_else(|_| Self {
            invalid: true,
            ..Self::default()
        })
    }

    fn read(path: &Path) -> Result<Self> {
        // Open without following links or waiting on a FIFO before fstat.
        let file = match super::super::open_source(&path.with_extension("confirmations.json")) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        const LIMIT: u64 = 4 * 1024 * 1024;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err("invalid confirmation file".into());
        }
        let mut data = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() as u64 > LIMIT {
            return Err("oversized confirmation file".into());
        }
        let records: Vec<Confirmation> =
            serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        let mut result = Self::default();
        for record in records {
            if !crate::adapter::codex::identity::canonical_uuid(&record.session)
                || record.response.is_empty()
                || !valid_account(&record.account)
            {
                return Err("invalid confirmation".into());
            }
            let key = json!(["codex_response", record.session, record.response]).to_string();
            if result
                .entries
                .insert(key, (record.ts, record.account))
                .is_some()
            {
                return Err("duplicate confirmation".into());
            }
        }
        Ok(result)
    }

    pub fn matches(&self, key: &str, ts: i64, creator: Option<&str>) -> bool {
        self.entries
            .get(key)
            .is_some_and(|(stamp, id)| *stamp == ts && Some(id.as_str()) == creator)
    }
}
