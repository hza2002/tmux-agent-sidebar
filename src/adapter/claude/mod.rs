use crate::event::{AgentEvent, AgentEventKind, BackgroundTask, EventAdapter, WorktreeInfo};
use crate::tmux::CLAUDE_AGENT;
use serde_json::Value;

use super::{HookRegistration, json_str};

/// Parse optional worktree object from hook payload.
/// Returns None if the "worktree" field is missing or not an object.
fn parse_worktree(input: &Value) -> Option<WorktreeInfo> {
    let obj = input.get("worktree")?;
    if !obj.is_object() {
        return None;
    }
    let name = json_str(obj, "name");
    let path = json_str(obj, "path");
    let branch = json_str(obj, "branch");
    let original = json_str(obj, "originalRepoDir");
    if name.is_empty() && path.is_empty() && branch.is_empty() && original.is_empty() {
        return None;
    }
    Some(WorktreeInfo {
        name: name.into(),
        path: path.into(),
        branch: branch.into(),
        original_repo_dir: original.into(),
    })
}

use super::optional_str;

/// Claude sends these payload fields as either an object or a JSON-encoded
/// string. Parsing is shared with the other adapters
/// (`super::tool_input_value`), which also keeps a string that is *not* JSON —
/// dropping it to `Null` would discard a payload the label extractors can read.
fn parse_json_field(input: &Value, field: &str) -> Value {
    super::tool_input_value(input, field)
}

/// Missing or malformed snapshots are unknown, never authoritative emptiness.
fn parse_background_tasks(input: &Value) -> Option<Vec<BackgroundTask>> {
    let entries = input.get("background_tasks")?.as_array()?;
    let mut tasks = Vec::new();
    for entry in entries {
        let object = entry.as_object()?;
        let id = object.get("id")?.as_str()?.trim();
        let kind = object.get("type")?.as_str()?.trim();
        if id.is_empty() || kind.is_empty() {
            return None;
        }
        let status = match object.get("status") {
            None => "",
            Some(value) => value.as_str()?,
        };
        if kind == "monitor"
            || matches!(
                status,
                "completed" | "failed" | "cancelled" | "canceled" | "stopped"
            )
        {
            continue;
        }
        // The registry includes running and pending work. Preserve unknown
        // statuses conservatively so an upstream addition cannot imply idle.
        let preferred = match kind {
            "subagent" => "agent_type",
            "shell" => "command",
            _ => "description",
        };
        let label = [preferred, "description", "name"]
            .into_iter()
            .map(|field| json_str(entry, field))
            .find(|label| !label.is_empty())
            .unwrap_or(kind);
        tasks.push(BackgroundTask {
            id: id.into(),
            kind: kind.into(),
            label: label.into(),
        });
    }
    Some(tasks)
}

pub struct ClaudeAdapter;

impl ClaudeAdapter {
    /// Single source of truth for Claude Code hook wiring. Each entry pairs
    /// a real Claude Code trigger (verified against the official hooks
    /// reference at code.claude.com/docs/en/hooks) with the internal
    /// `AgentEventKind` the sidebar produces. Drift against `parse()` is
    /// caught by `hook_registrations_match_parse_arms` below.
    ///
    /// Note: `PostToolUse` maps to `AgentEventKind::ActivityLog` — the only
    /// entry where the upstream trigger and the internal kind have
    /// different names.
    pub const HOOK_REGISTRATIONS: &'static [HookRegistration] = &[
        HookRegistration {
            trigger: "SessionStart",
            matcher: None,
            kind: AgentEventKind::SessionStart,
        },
        HookRegistration {
            trigger: "SessionEnd",
            matcher: None,
            kind: AgentEventKind::SessionEnd,
        },
        HookRegistration {
            trigger: "UserPromptSubmit",
            matcher: None,
            kind: AgentEventKind::UserPromptSubmit,
        },
        HookRegistration {
            trigger: "Notification",
            matcher: None,
            kind: AgentEventKind::Notification,
        },
        HookRegistration {
            trigger: "Stop",
            matcher: None,
            kind: AgentEventKind::Stop,
        },
        HookRegistration {
            trigger: "StopFailure",
            matcher: None,
            kind: AgentEventKind::StopFailure,
        },
        HookRegistration {
            trigger: "PermissionDenied",
            matcher: None,
            kind: AgentEventKind::PermissionDenied,
        },
        HookRegistration {
            trigger: "CwdChanged",
            matcher: None,
            kind: AgentEventKind::CwdChanged,
        },
        HookRegistration {
            trigger: "SubagentStart",
            matcher: None,
            kind: AgentEventKind::SubagentStart,
        },
        HookRegistration {
            trigger: "SubagentStop",
            matcher: None,
            kind: AgentEventKind::SubagentStop,
        },
        HookRegistration {
            trigger: "PostToolUse",
            matcher: None,
            kind: AgentEventKind::ActivityLog,
        },
        HookRegistration {
            trigger: "TaskCreated",
            matcher: None,
            kind: AgentEventKind::TaskCreated,
        },
        HookRegistration {
            trigger: "TaskCompleted",
            matcher: None,
            kind: AgentEventKind::TaskCompleted,
        },
        HookRegistration {
            trigger: "TeammateIdle",
            matcher: None,
            kind: AgentEventKind::TeammateIdle,
        },
    ];
}

impl EventAdapter for ClaudeAdapter {
    fn parse(&self, event_name: &str, input: &Value) -> Option<AgentEvent> {
        match event_name {
            "session-start" => Some(AgentEvent::SessionStart {
                agent: CLAUDE_AGENT.into(),
                cwd: json_str(input, "cwd").into(),
                permission_mode: json_str(input, "permission_mode").into(),
                source: json_str(input, "source").into(),
                worktree: parse_worktree(input),
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
            }),
            "session-end" => Some(AgentEvent::SessionEnd {
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
                end_reason: json_str(input, "end_reason").into(),
            }),
            "user-prompt-submit" => Some(AgentEvent::UserPromptSubmit {
                agent: CLAUDE_AGENT.into(),
                cwd: json_str(input, "cwd").into(),
                permission_mode: json_str(input, "permission_mode").into(),
                prompt: json_str(input, "prompt").into(),
                worktree: parse_worktree(input),
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
                turn_id: None,
            }),
            "notification" => {
                let wait_reason = json_str(input, "notification_type");
                // An idle prompt means the turn is blocked on the user's next
                // text input, so it is actionable just like a permission
                // prompt and must update status/attention.
                let meta_only = false;
                Some(AgentEvent::Notification {
                    agent: CLAUDE_AGENT.into(),
                    cwd: json_str(input, "cwd").into(),
                    permission_mode: json_str(input, "permission_mode").into(),
                    wait_reason: wait_reason.into(),
                    meta_only,
                    worktree: parse_worktree(input),
                    agent_id: optional_str(input, "agent_id"),
                    session_id: optional_str(input, "session_id"),
                })
            }
            "stop" => Some(AgentEvent::Stop {
                background_tasks: parse_background_tasks(input),
                agent: CLAUDE_AGENT.into(),
                cwd: json_str(input, "cwd").into(),
                permission_mode: json_str(input, "permission_mode").into(),
                last_message: json_str(input, "last_assistant_message").into(),
                response: None,
                worktree: parse_worktree(input),
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
                turn_id: None,
            }),
            "stop-failure" => {
                // Upstream fields: error_type (category), error_message (detail)
                // Legacy fields: error, error_details
                let error_type = json_str(input, "error_type");
                let error_legacy = json_str(input, "error");
                let error_message = json_str(input, "error_message");
                let error_details = json_str(input, "error_details");
                let error = if !error_type.is_empty() {
                    error_type
                } else if !error_legacy.is_empty() {
                    error_legacy
                } else if !error_message.is_empty() {
                    error_message
                } else {
                    error_details
                };
                Some(AgentEvent::StopFailure {
                    agent: CLAUDE_AGENT.into(),
                    cwd: json_str(input, "cwd").into(),
                    permission_mode: json_str(input, "permission_mode").into(),
                    error: error.into(),
                    worktree: parse_worktree(input),
                    agent_id: optional_str(input, "agent_id"),
                    session_id: optional_str(input, "session_id"),
                })
            }
            "permission-denied" => Some(AgentEvent::PermissionDenied {
                agent: CLAUDE_AGENT.into(),
                cwd: json_str(input, "cwd").into(),
                permission_mode: json_str(input, "permission_mode").into(),
                worktree: parse_worktree(input),
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
            }),
            "cwd-changed" => Some(AgentEvent::CwdChanged {
                cwd: json_str(input, "cwd").into(),
                worktree: parse_worktree(input),
                agent_id: optional_str(input, "agent_id"),
                session_id: optional_str(input, "session_id"),
            }),
            "subagent-start" => {
                let agent_type = json_str(input, "agent_type");
                if agent_type.is_empty() {
                    return None;
                }
                Some(AgentEvent::SubagentStart {
                    session_id: optional_str(input, "session_id"),
                    agent_type: agent_type.into(),
                    agent_id: optional_str(input, "agent_id"),
                })
            }
            "subagent-stop" => {
                let agent_type = json_str(input, "agent_type");
                if agent_type.is_empty() {
                    return None;
                }
                Some(AgentEvent::SubagentStop {
                    session_id: optional_str(input, "session_id"),
                    background_tasks: parse_background_tasks(input),
                    agent_type: agent_type.into(),
                    agent_id: optional_str(input, "agent_id"),
                    last_message: json_str(input, "last_assistant_message").into(),
                    transcript_path: json_str(input, "agent_transcript_path").into(),
                })
            }
            "activity-log" => {
                let tool_name = json_str(input, "tool_name");
                if tool_name.is_empty() {
                    return None;
                }
                Some(AgentEvent::ActivityLog {
                    agent_id: optional_str(input, "agent_id"),
                    tool_name: tool_name.into(),
                    tool_input: parse_json_field(input, "tool_input"),
                    tool_response: parse_json_field(input, "tool_response"),
                    session_id: optional_str(input, "session_id"),
                    turn_id: optional_str(input, "turn_id"),
                })
            }
            "task-created" => Some(AgentEvent::TaskCreated {
                task_id: json_str(input, "task_id").into(),
                task_subject: json_str(input, "task_subject").into(),
            }),
            "task-completed" => Some(AgentEvent::TaskCompleted {
                task_id: json_str(input, "task_id").into(),
                task_subject: json_str(input, "task_subject").into(),
            }),
            "teammate-idle" => Some(AgentEvent::TeammateIdle {
                teammate_name: json_str(input, "teammate_name").into(),
                team_name: json_str(input, "team_name").into(),
                idle_reason: json_str(input, "idle_reason").into(),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod property_claude_prompts {
    use super::*;
    use serde_json::json;

    #[test]
    fn prompts_requiring_input_are_actionable_in_every_permission_mode() {
        for reason in ["permission_prompt", "idle_prompt"] {
            for mode in ["default", "acceptEdits", "plan", "bypassPermissions"] {
                for child in [None, Some("worker")] {
                    let payload = json!({
                        "notification_type": reason, "permission_mode": mode, "agent_id": child
                    });
                    let event = ClaudeAdapter.parse("notification", &payload).unwrap();
                    let AgentEvent::Notification {
                        meta_only,
                        wait_reason,
                        ..
                    } = event
                    else {
                        panic!("unexpected event for {payload}");
                    };
                    assert_eq!(
                        (meta_only, wait_reason.as_str()),
                        (false, reason),
                        "{payload}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod property_claude_worktree {
    use super::*;
    use serde_json::json;

    #[test]
    fn worktree_management_stays_with_claude_for_any_payload() {
        // Registering an observer here would replace Claude's built-in worktree operations.
        for action in ["Create", "Remove"] {
            let trigger = format!("Worktree{action}");
            let name = format!("worktree-{}", action.to_ascii_lowercase());
            for path in ["", "dir", "/repo/.worktrees/my task", "/repo/工作"] {
                let payload = json!({"worktree_path": path, "hook_event_name": trigger});
                assert_eq!(
                    ClaudeAdapter.parse(&name, &payload),
                    None,
                    "{name} {payload}"
                );
            }
            assert!(
                ClaudeAdapter::HOOK_REGISTRATIONS
                    .iter()
                    .all(|reg| reg.trigger != trigger),
                "unexpected {trigger} override"
            );
        }
    }
}
