//! Session activity hints from the existing tmux pane snapshot.
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::tmux::{AgentType, PaneInfo, PaneStatus};

use super::Source;

type Session = (Source, Option<String>);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SessionActivity {
    pub(crate) source: Source,
    pub(crate) session: Option<String>,
    pub(crate) active: bool,
}

/// The worker takes coalesced edges on its next tick. A short turn whose start
/// and end both precede that tick still leaves one final check.
#[derive(Debug, Default)]
pub(crate) struct ActivityMailbox(Mutex<HashMap<Session, bool>>);

impl ActivityMailbox {
    pub(crate) fn take(&self) -> Option<Vec<SessionActivity>> {
        let mut pending = self.0.lock().ok()?;
        if pending.is_empty() {
            return None;
        }
        Some(
            pending
                .drain()
                .map(|((source, session), active)| SessionActivity {
                    source,
                    session,
                    active,
                })
                .collect(),
        )
    }
}

#[derive(Debug, Default)]
pub(crate) struct PaneActivity {
    panes: HashMap<String, Activity>,
}

#[derive(Debug)]
struct Activity {
    session: Session,
    status: PaneStatus,
    started_at: Option<u64>,
    changed_at: Option<u64>,
    seen: bool,
}

impl PaneActivity {
    pub(crate) fn publish<'a>(
        &mut self,
        panes: impl IntoIterator<Item = &'a PaneInfo>,
        mailbox: &ActivityMailbox,
    ) {
        let mut changed = HashSet::new();
        for pane in panes {
            let source = match pane.agent {
                AgentType::Codex => Source::Codex,
                AgentType::Claude => Source::Claude,
                AgentType::Dsh => Source::Dsh,
                _ => continue,
            };
            if let Some(previous) = self.panes.get_mut(&pane.pane_id) {
                previous.seen = true;
                if previous.session.0 == source && previous.session.1 == pane.session_id {
                    if previous.status != pane.status
                        || previous.started_at != pane.started_at
                        || previous.changed_at != pane.status_changed_at
                    {
                        previous.status.clone_from(&pane.status);
                        previous.started_at = pane.started_at;
                        previous.changed_at = pane.status_changed_at;
                        changed.insert(previous.session.clone());
                    }
                    continue;
                }
                changed.insert(previous.session.clone());
            }
            let session = (source, pane.session_id.clone());
            changed.insert(session.clone());
            self.panes.insert(
                pane.pane_id.clone(),
                Activity {
                    session,
                    status: pane.status.clone(),
                    started_at: pane.started_at,
                    changed_at: pane.status_changed_at,
                    seen: true,
                },
            );
        }
        self.panes.retain(|_, pane| {
            let present = std::mem::take(&mut pane.seen);
            if !present {
                changed.insert(pane.session.clone());
            }
            present
        });
        if changed.is_empty() {
            return;
        }
        // Two panes may share a session. Keep watching until all are inactive.
        let active: HashSet<_> = self
            .panes
            .values()
            .filter(|pane| matches!(pane.status, PaneStatus::Running | PaneStatus::Background))
            .map(|pane| &pane.session)
            .collect();
        if let Ok(mut pending) = mailbox.0.lock() {
            pending.extend(changed.into_iter().map(|id| {
                let active = active.contains(&id);
                (id, active)
            }));
        }
    }
}
