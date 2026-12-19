//! One-time repairs using retained metering evidence. No source cursor moves.
use super::{Evidence, Result, Store, sql};
use rusqlite::Connection;

impl Store {
    pub(super) fn repair_provenance(tx: &Connection) -> Result<()> {
        if tx
            .execute(
                "INSERT OR IGNORE INTO metadata(key,value) VALUES('usage_provenance_v1','1')",
                [],
            )
            .map_err(sql)?
            == 0
        {
            return Ok(());
        }

        // Older writers could combine a thread and response ID from two
        // observations. Reattach such an unreachable key to its own selected
        // observation before reconciling the group under its real response.
        let mut detached = tx
            .prepare(
                "SELECT o.id,e.event_key,o.event_key FROM events e
             JOIN observations o ON o.id=e.observation_id
             WHERE e.event_key<>o.event_key AND e.event_key LIKE '[\"codex_response\",%'
               AND NOT EXISTS (SELECT 1 FROM observations a
                               WHERE a.event_key=e.event_key OR a.related_key=e.event_key)",
            )
            .map_err(sql)?;
        let repairs = detached
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        let mut ids = std::collections::BTreeSet::new();
        for (id, old, key) in repairs {
            tx.execute(
                "UPDATE OR IGNORE events SET event_key=?1, record=json_set(record,'$.id.Codex.identity',?1)
                 WHERE event_key=?2", [&key, &old],
            ).map_err(sql)?;
            // A replay may already have recreated the real event.
            tx.execute(
                "DELETE FROM events WHERE event_key=?1 AND EXISTS
                       (SELECT 1 FROM events WHERE event_key=?2)",
                [&old, &key],
            )
            .map_err(sql)?;
            ids.insert(id);
        }

        // Finish the scan before touching observations in the same transaction.
        let mut candidates = tx.prepare(include_str!("upgrade.sql")).map_err(sql)?;
        for id in candidates
            .query_map([], |r| r.get::<_, i64>(0))
            .map_err(sql)?
        {
            ids.insert(id.map_err(sql)?);
        }
        let now = crate::time::now_epoch_secs() as i64;
        for id in ids {
            let raw: String = tx
                .query_row(
                    "SELECT json_set(evidence,'$.canonical',canonical,'$.related_key',related_key)
                 FROM observations WHERE id=?1",
                    [id],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            let item: Evidence = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid stored metering evidence: {e}"))?;
            // Paired counts need a second link. Other groups only need to
            // reselect the original owner or resolve a stale turn.
            let mut link = item.fork_link().unwrap_or(item);
            link.issue = None;
            Self::apply_evidence(
                tx,
                &link.source_path,
                std::slice::from_ref(&link),
                link.offset,
                now,
            )?;
        }
        Ok(())
    }
}
