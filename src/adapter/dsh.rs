//! Versioned state snapshots from the in-repository native dsh plugin.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub version: u8,
    pub instance: String,
    pub pid: u32,
    pub process_start: String,
    pub activation: u64,
    pub revision: u64,
    pub binding: u64,
    pub session_id: Option<String>,
    pub cwd: String,
    pub title: String,
    pub status: Status,
    pub turn_id: Option<String>,
    pub started_at: Option<u64>,
    pub completion_id: Option<String>,
    pub wait_id: Option<String>,
    pub wait_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Unknown,
    Idle,
    Running,
    Waiting,
    Completed,
    Error,
    Release,
}

impl Snapshot {
    pub(crate) fn owner_alive(&self, ps: &crate::process::ProcessSnapshot, root: u32) -> bool {
        root != 0
            && ps.starts.get(&self.pid) == Some(&self.process_start)
            && ps.descendants(&[root]).contains(&self.pid)
    }

    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 65536 {
            return None;
        }
        let value: Self = serde_json::from_slice(bytes).ok()?;
        let scalar = |s: &str, max: usize| s.len() <= max && !s.chars().any(char::is_control);
        if value.version != 1
            || value.pid == 0
            || value.revision == 0
            || value.instance.is_empty()
            || !scalar(&value.instance, 128)
            || value.process_start.is_empty()
            || !scalar(&value.process_start, 64)
            || !scalar(&value.cwd, 4096)
            || !std::path::Path::new(&value.cwd).is_absolute()
            || !scalar(&value.title, 2048)
            || [
                &value.session_id,
                &value.turn_id,
                &value.completion_id,
                &value.wait_id,
            ]
            .iter()
            .any(|s| s.as_ref().is_some_and(|s| s.is_empty() || !scalar(s, 256)))
            || value
                .wait_reason
                .as_deref()
                .is_some_and(|s| !matches!(s, "permission" | "question"))
            || (value.session_id.is_none()
                && !matches!(value.status, Status::Unknown | Status::Release))
            || (value.status == Status::Waiting
                && (value.wait_id.is_none() || value.wait_reason.is_none()))
            || (matches!(value.status, Status::Completed | Status::Error)
                && value.completion_id.is_none())
        {
            return None;
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_incompatible_or_incoherent_reports() {
        let mut v = serde_json::json!({"version":1,"instance":"test","pid":1,"process_start":"start","activation":1,"revision":1,"binding":0,"session_id":null,"cwd":"/tmp","title":"","status":"unknown","turn_id":null,"started_at":null,"completion_id":null,"wait_id":null,"wait_reason":null});
        assert!(Snapshot::parse(v.to_string().as_bytes()).is_some());
        for (key, value) in [
            ("version", serde_json::json!(2)),
            ("status", serde_json::json!("running")),
            ("cwd", serde_json::json!("relative")),
            ("title", serde_json::json!("bad\nvalue")),
        ] {
            let old = v[key].clone();
            v[key] = value;
            assert!(Snapshot::parse(v.to_string().as_bytes()).is_none(), "{key}");
            v[key] = old;
        }
        assert!(Snapshot::parse(&vec![b' '; 65537]).is_none());
    }
}
