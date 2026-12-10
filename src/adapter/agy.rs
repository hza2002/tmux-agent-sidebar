//! Selected conversation and live macOS TUI identity. Discard unused provider fields.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Payload {
    conversation_id: Option<String>,
    conversation_title: Option<String>,
    agent_state: String,
    #[serde(default)]
    tool_confirmation_pending: bool,
}

#[derive(Deserialize, Serialize, PartialEq, Debug)]
pub(crate) struct Selection {
    pub id: Option<String>,
    pub title: Option<String>,
    pub status: String,
}

impl Selection {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let p: Payload = serde_json::from_slice(bytes).ok()?;
        let id = p.conversation_id.filter(|s| !s.is_empty());
        if id
            .as_ref()
            .is_some_and(|s| s.len() > 256 || s.chars().any(char::is_control))
        {
            return None;
        }
        let title = id
            .as_ref()
            .and(p.conversation_title.as_deref())
            .and_then(crate::session::clean_title)
            .map(|s| s.chars().take(512).collect());
        let status = if p.tool_confirmation_pending {
            "waiting"
        } else {
            match p.agent_state.as_str() {
                "working" | "tool_use" => "running",
                "idle" => "idle",
                "error" => "error",
                _ => "unknown",
            }
        };
        Some(Self {
            id,
            title,
            status: status.into(),
        })
    }
}

#[derive(Deserialize, Serialize, PartialEq, Debug)]
pub(crate) struct Owner {
    pid: u32,
    start: (u64, u64),
}

#[derive(Deserialize, Serialize, PartialEq, Debug)]
pub(crate) struct Binding {
    pub owner: Owner,
    pub selection: Selection,
}

fn process(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // libproc initializes the entire fixed-size record on a full read.
    let n = unsafe {
        libc::proc_pidinfo(
            pid.try_into().ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    (n == size).then(|| unsafe { info.assume_init() })
}

fn find_owner(mut pid: u32, root: u32, require_foreground: bool) -> Option<Owner> {
    let mut owner = None;
    for _ in 0..64 {
        let info = process(pid)?;
        let name = info.pbi_name.split(|&c| c == 0).next()?;
        let name = name.iter().map(|&c| c as u8);
        if name.clone().eq(*b"agy") || name.eq(*b"antigravity") {
            if owner.is_some() || (require_foreground && info.e_tpgid != info.pbi_pgid) {
                return None;
            }
            owner = Some(Owner {
                pid,
                start: (info.pbi_start_tvsec, info.pbi_start_tvusec),
            });
        }
        if pid == root {
            return owner;
        }
        if info.pbi_ppid <= 1 {
            break;
        }
        pid = info.pbi_ppid;
    }
    None
}

pub fn callback_owner(root: u32) -> Option<Owner> {
    find_owner(std::process::id(), root, true)
}

pub fn owner_alive(raw: &str, root: Option<u32>) -> bool {
    let Ok(binding) = serde_json::from_str::<Binding>(raw) else {
        return false;
    };
    root.and_then(|root| find_owner(binding.owner.pid, root, false)) == Some(binding.owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_wins_and_children_do_not_select_a_conversation() {
        let selection = Selection::parse(br#"{"agent_state":"idle","tool_confirmation_pending":true,"subagents":[{"conversation_id":"child"}],"conversation_title":"old"}"#).unwrap();
        assert_eq!(
            selection,
            Selection {
                id: None,
                title: None,
                status: "waiting".into()
            }
        );
        assert!(Selection::parse(b"{}").is_none());
    }
}
