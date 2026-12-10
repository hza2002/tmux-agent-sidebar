use std::collections::{BTreeSet, HashMap, HashSet};
use std::process::{Command, Output};

use crate::process::{ProcessSnapshot, command_basename, process_matches_agent};
use crate::tmux::SessionInfo;

#[derive(Debug, Default, Clone)]
pub struct PaneProcessSnapshot {
    pub ports_by_pane: HashMap<String, Vec<u16>>,
    pub command_by_pane: HashMap<String, String>,
    pub live_agent_panes: HashSet<String>,
}

fn listening_ports(output: &Output) -> Option<Vec<(u32, u16)>> {
    if output.status.success() {
        return Some(parse_lsof_listening_ports(&String::from_utf8_lossy(
            &output.stdout,
        )));
    }
    // lsof returns 1 without output when the selection matches no files.
    // Keep the previous snapshot on errors or partial reads.
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Some(Vec::new());
    }
    None
}

fn parse_pane_pids(sessions: &[SessionInfo]) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    for session in sessions {
        for window in &session.windows {
            for pane in &window.panes {
                if let Some(pid) = pane.pane_pid {
                    out.insert(pane.pane_id.clone(), pid);
                }
            }
        }
    }
    out
}

fn is_shell_command(basename: &str) -> bool {
    matches!(
        basename,
        "bash" | "sh" | "zsh" | "fish" | "tmux" | "login" | "sudo"
    )
}

fn best_command_for_pane(
    descendants: &HashSet<u32>,
    process_snapshot: &ProcessSnapshot,
) -> Option<String> {
    let mut leaf_candidates: Vec<(usize, String)> = Vec::new();
    let mut fallback_candidates: Vec<(usize, String)> = Vec::new();

    for &pid in descendants {
        let Some(info) = process_snapshot.info_by_pid.get(&pid) else {
            continue;
        };
        let basename = command_basename(&info.comm);
        if basename.is_empty() || is_shell_command(basename) {
            continue;
        }
        let candidate = if info.args.is_empty() {
            info.comm.clone()
        } else {
            info.args.trim().to_string()
        };
        let len = candidate.len();
        let is_leaf = process_snapshot
            .children_of
            .get(&pid)
            .is_none_or(|children| children.is_empty());
        if is_leaf {
            leaf_candidates.push((len, candidate));
        } else {
            fallback_candidates.push((len, candidate));
        }
    }

    leaf_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if let Some((_, command)) = leaf_candidates.into_iter().next() {
        return Some(command);
    }

    fallback_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    fallback_candidates
        .into_iter()
        .next()
        .map(|(_, command)| command)
}

fn extract_port(name: &str) -> Option<u16> {
    let trimmed = name.trim();
    let (_, tail) = trimmed.rsplit_once(':')?;
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u16>().ok()
}

fn parse_lsof_listening_ports(lsof_output: &str) -> Vec<(u32, u16)> {
    let mut current_pid: Option<u32> = None;
    let mut out = Vec::new();

    for line in lsof_output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.parse::<u32>().ok();
            continue;
        }
        if let Some(rest) = line.strip_prefix('n')
            && let (Some(pid), Some(port)) = (current_pid, extract_port(rest))
        {
            out.push((pid, port));
        }
    }

    out
}

/// Scan per-pane process state for the provided sessions.
/// The lookup starts from each pane's PID and walks the process tree, so it can
/// pick up child dev servers spawned by an agent shell and detect when the
/// agent process itself has exited.
pub(crate) fn scan_session_process_snapshot(
    sessions: &[SessionInfo],
    process_snapshot: Option<&ProcessSnapshot>,
) -> Option<PaneProcessSnapshot> {
    let pane_pids = parse_pane_pids(sessions);
    if pane_pids.is_empty() {
        return None;
    }

    let owned_snapshot;
    let process_snapshot = match process_snapshot {
        Some(snapshot) => snapshot,
        None => {
            owned_snapshot = ProcessSnapshot::scan()?;
            &owned_snapshot
        }
    };

    let mut pid_to_panes: HashMap<u32, Vec<String>> = HashMap::new();
    let mut live_agent_panes: HashSet<String> = HashSet::new();
    let mut command_by_pane: HashMap<String, String> = HashMap::new();
    for session in sessions {
        for window in &session.windows {
            for pane in &window.panes {
                let Some(&pane_pid) = pane_pids.get(&pane.pane_id) else {
                    continue;
                };
                let descendant_set = process_snapshot.descendants(&[pane_pid]);
                // dsh ownership (PID + start time + pane ancestry) was already
                // validated by the bulk tmux query. Its executable is Node, so
                // a second name-based classifier would erase a live owner.
                if matches!(
                    pane.agent,
                    crate::tmux::AgentType::Dsh | crate::tmux::AgentType::Agy
                ) || descendant_set
                    .iter()
                    .filter_map(|pid| process_snapshot.info_by_pid.get(pid))
                    .any(|info| process_matches_agent(info, pane.agent.as_str()))
                {
                    live_agent_panes.insert(pane.pane_id.clone());
                }
                if let Some(command) = best_command_for_pane(&descendant_set, process_snapshot) {
                    command_by_pane.insert(pane.pane_id.clone(), command);
                }
                for pid in descendant_set {
                    pid_to_panes
                        .entry(pid)
                        .or_default()
                        .push(pane.pane_id.clone());
                }
            }
        }
    }

    let output = Command::new("lsof")
        .args(["-iTCP", "-sTCP:LISTEN", "-nP", "-F", "pn"])
        .output()
        .ok()?;
    let listening = listening_ports(&output)?;

    let mut ports_by_pane: HashMap<String, BTreeSet<u16>> = HashMap::new();
    for (pid, port) in listening {
        if let Some(panes) = pid_to_panes.get(&pid) {
            for pane_id in panes {
                ports_by_pane
                    .entry(pane_id.clone())
                    .or_default()
                    .insert(port);
            }
        }
    }

    Some(PaneProcessSnapshot {
        ports_by_pane: ports_by_pane
            .into_iter()
            .map(|(pane_id, ports)| (pane_id, ports.into_iter().collect()))
            .collect(),
        command_by_pane,
        live_agent_panes,
    })
}

/// Scan listening TCP ports for panes in the provided sessions.
/// The lookup starts from each pane's PID and walks the process tree, so it can
/// pick up child dev servers spawned by an agent shell.
pub fn scan_session_ports(sessions: &[SessionInfo]) -> HashMap<String, Vec<u16>> {
    scan_session_process_snapshot(sessions, None)
        .map(|snapshot| snapshot.ports_by_pane)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_port_handles_common_lsof_names() {
        assert_eq!(extract_port("127.0.0.1:3000"), Some(3000));
        assert_eq!(extract_port("*:5173"), Some(5173));
        assert_eq!(extract_port("localhost:http"), None);
    }

    #[test]
    fn parse_lsof_listening_ports_pairs_pid_and_port() {
        let sample = "p123\nn127.0.0.1:3000\np456\nn*:5173\n";
        assert_eq!(
            parse_lsof_listening_ports(sample),
            vec![(123, 3000), (456, 5173)]
        );
    }

    #[test]
    fn lsof_distinguishes_no_matches_from_failure() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;

        let mut output = Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        assert_eq!(listening_ports(&output), Some(Vec::new()));

        output.stderr = b"lsof: cannot read process information".to_vec();
        assert_eq!(listening_ports(&output), None);

        output.stderr.clear();
        output.stdout = b"p123\nn*:3000\n".to_vec();
        assert_eq!(listening_ports(&output), None);

        output.status = ExitStatus::from_raw(0);
        assert_eq!(listening_ports(&output), Some(vec![(123, 3000)]));
    }

    #[test]
    fn best_command_for_pane_prefers_leaf_non_shell_command() {
        let snapshot = ProcessSnapshot::from_ps_output(
            "10 1 zsh zsh\n11 10 node /usr/bin/node /tmp/server.js --port 3000\n12 10 git /usr/bin/git status\n",
        );

        let command = best_command_for_pane(&snapshot.descendants(&[10]), &snapshot).unwrap();
        assert_eq!(command, "/usr/bin/node /tmp/server.js --port 3000");
    }
}
